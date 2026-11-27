//! Set the Wayland clipboard to a text string, with no wl-clipboard.
//!
//! Speaks the Wayland wire protocol directly over the compositor's socket and uses the
//! data-control protocol (`ext-data-control-v1`, or `wlr-data-control-unstable-v1` as the
//! older spelling of it). That protocol lets a client own the clipboard without a window
//! or keyboard focus. Compositors without it (GNOME's Mutter, at the time of writing)
//! make [`copy`] return [`Unsupported`].
//!
//! A clipboard owner has to stay alive to hand out the data, so [`copy`] starts a small
//! background copy of this same executable (see [`OWNER_FLAG`] and [`run_owner`]) that
//! serves paste requests until something else takes the clipboard.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::fs::File;
use std::io::{IoSliceMut, Read, Write};
use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use rustix::net::{RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, recvmsg};

const MIME_TYPES: [&str; 5] = [
    "text/plain;charset=utf-8",
    "text/plain",
    "UTF8_STRING",
    "STRING",
    "TEXT",
];
const MANAGERS: [&str; 2] = ["ext_data_control_manager_v1", "zwlr_data_control_manager_v1"];

/// First argument of the background clipboard-owner process. Not for users.
pub const OWNER_FLAG: &str = "--clipboard-owner";

/// No way to set the clipboard natively in this session.
#[derive(Debug)]
pub struct Unsupported(pub String);

impl fmt::Display for Unsupported {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Unsupported {}

type Result<T> = std::result::Result<T, Unsupported>;

fn unsupported<T>(message: impl Into<String>) -> Result<T> {
    Err(Unsupported(message.into()))
}

/// A Wayland string argument: length including the NUL, the bytes, the NUL, padding to 4.
fn encode_string(s: &str) -> Vec<u8> {
    let len = s.len() + 1;
    let mut out = Vec::with_capacity(4 + len + 3);
    out.extend((len as u32).to_ne_bytes());
    out.extend(s.as_bytes());
    out.push(0);
    out.resize(4 + len.next_multiple_of(4), 0);
    out
}

fn u32_at(payload: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(payload.get(offset..offset + 4)?.try_into().ok()?))
}

fn decode_string(payload: &[u8], offset: usize) -> Option<(String, usize)> {
    let len = u32_at(payload, offset)? as usize;
    let start = offset + 4;
    let bytes = payload.get(start..start + len.checked_sub(1)?)?;
    Some((
        String::from_utf8_lossy(bytes).into_owned(),
        start + len.next_multiple_of(4),
    ))
}

fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_ne_bytes()).collect()
}

struct Message {
    object: u32,
    opcode: u16,
    payload: Vec<u8>,
}

struct Connection {
    sock: UnixStream,
    buffer: Vec<u8>,
    fds: VecDeque<OwnedFd>,
    last_id: u32,
}

impl Connection {
    const DISPLAY: u32 = 1;

    fn open() -> Result<Self> {
        let Some(name) = std::env::var_os("WAYLAND_DISPLAY").filter(|n| !n.is_empty()) else {
            return unsupported("not a Wayland session (WAYLAND_DISPLAY is unset)");
        };
        let mut path = PathBuf::from(&name);
        if path.is_relative() {
            path = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_default()).join(name);
        }
        let sock = UnixStream::connect(&path)
            .or_else(|e| unsupported(format!("cannot connect to {}: {e}", path.display())))?;
        Ok(Self {
            sock,
            buffer: Vec::new(),
            fds: VecDeque::new(),
            last_id: Self::DISPLAY,
        })
    }

    fn new_id(&mut self) -> u32 {
        self.last_id += 1;
        self.last_id
    }

    fn request(&mut self, object: u32, opcode: u16, args: &[u8]) -> Result<()> {
        let mut message = Vec::with_capacity(8 + args.len());
        message.extend(object.to_ne_bytes());
        message.extend((((8 + args.len()) as u32) << 16 | opcode as u32).to_ne_bytes());
        message.extend(args);
        self.sock
            .write_all(&message)
            .or_else(|e| unsupported(format!("cannot write to the compositor: {e}")))
    }

    /// Block until the compositor sends something, keeping both its bytes and any fds.
    fn fill(&mut self) -> Result<()> {
        let mut data = [0u8; 4096];
        let mut space = [MaybeUninit::<u8>::uninit(); rustix::cmsg_space!(ScmRights(16))];
        let mut ancillary = RecvAncillaryBuffer::new(&mut space);
        let received = recvmsg(
            &self.sock,
            &mut [IoSliceMut::new(&mut data)],
            &mut ancillary,
            RecvFlags::CMSG_CLOEXEC,
        )
        .or_else(|e| unsupported(format!("cannot read from the compositor: {e}")))?;
        for message in ancillary.drain() {
            if let RecvAncillaryMessage::ScmRights(fds) = message {
                self.fds.extend(fds);
            }
        }
        if received.bytes == 0 {
            return unsupported("the compositor closed the connection");
        }
        self.buffer.extend(&data[..received.bytes]);
        Ok(())
    }

    /// Every complete message received so far. A `wl_display.error` becomes an `Unsupported`.
    fn messages(&mut self) -> Result<Vec<Message>> {
        let mut out = Vec::new();
        while self.buffer.len() >= 8 {
            let object = u32_at(&self.buffer, 0).unwrap_or_default();
            let word = u32_at(&self.buffer, 4).unwrap_or_default();
            let (size, opcode) = ((word >> 16) as usize, (word & 0xFFFF) as u16);
            if size < 8 {
                return unsupported("malformed message from the compositor");
            }
            if self.buffer.len() < size {
                break;
            }
            let payload = self.buffer[8..size].to_vec();
            self.buffer.drain(..size);
            if object == Self::DISPLAY && opcode == 0 {
                let bad = u32_at(&payload, 0).unwrap_or_default();
                let message = decode_string(&payload, 8).map(|(m, _)| m).unwrap_or_default();
                return unsupported(format!("compositor error on object {bad}: {message}"));
            }
            out.push(Message {
                object,
                opcode,
                payload,
            });
        }
        Ok(out)
    }

    /// Round trip: returns once the compositor has answered a `wl_display.sync`, so any
    /// error caused by earlier requests has surfaced. Messages seen on the way go to `on_message`.
    fn sync(&mut self, mut on_message: impl FnMut(&Message)) -> Result<()> {
        let callback = self.new_id();
        self.request(Self::DISPLAY, 0, &words(&[callback]))?;
        loop {
            self.fill()?;
            let mut done = false;
            for message in self.messages()? {
                done = done || (message.object == callback && message.opcode == 0);
                on_message(&message);
            }
            if done {
                return Ok(());
            }
        }
    }
}

/// Connect, bind the data-control manager and take the selection. Returns the connection
/// and the data source's object id, which must then be served.
fn setup() -> Result<(Connection, u32)> {
    let mut conn = Connection::open()?;
    let registry = conn.new_id();
    conn.request(Connection::DISPLAY, 1, &words(&[registry]))?; // wl_display.get_registry

    let mut globals: HashMap<String, (u32, u32)> = HashMap::new();
    conn.sync(|m| {
        if m.object == registry && m.opcode == 0 {
            // wl_registry.global
            if let (Some(name), Some((interface, off))) = (u32_at(&m.payload, 0), decode_string(&m.payload, 4)) {
                let version = u32_at(&m.payload, off).unwrap_or(1);
                globals.entry(interface).or_insert((name, version));
            }
        }
    })?;

    let manager_interface = MANAGERS.iter().find(|m| globals.contains_key(**m));
    let (Some(manager_interface), true) = (manager_interface, globals.contains_key("wl_seat")) else {
        return unsupported("this compositor offers no data-control protocol, so a client cannot set the clipboard");
    };

    let bind = |conn: &mut Connection, interface: &str| -> Result<u32> {
        let (name, _) = globals[interface];
        let obj = conn.new_id();
        let mut args = words(&[name]);
        args.extend(encode_string(interface));
        args.extend(words(&[1, obj]));
        conn.request(registry, 0, &args)?;
        Ok(obj)
    };

    let manager = bind(&mut conn, manager_interface)?;
    let seat = bind(&mut conn, "wl_seat")?;
    let (source, device) = (conn.new_id(), conn.new_id());
    conn.request(manager, 0, &words(&[source]))?; // create_data_source
    for mime in MIME_TYPES {
        conn.request(source, 0, &encode_string(mime))?; // offer
    }
    conn.request(manager, 1, &words(&[device, seat]))?; // get_data_device
    conn.request(device, 0, &words(&[source]))?; // set_selection
    conn.sync(|_| {})?; // so errors surface now
    Ok((conn, source))
}

/// Answer paste requests until another client takes the clipboard.
fn serve(mut conn: Connection, source: u32, data: &[u8]) -> Result<()> {
    loop {
        conn.fill()?;
        for message in conn.messages()? {
            if message.object != source {
                continue;
            }
            match message.opcode {
                0 => {
                    // send(mime_type, fd)
                    if let Some(fd) = conn.fds.pop_front() {
                        let _ = File::from(fd).write_all(data); // the reader may have gone away
                    }
                }
                1 => return Ok(()), // cancelled
                _ => {}
            }
        }
    }
}

/// Put text on the clipboard. Returns `Unsupported` if this session cannot do it natively.
///
/// The connection is made by a detached copy of this executable, so that the process
/// serving pastes outlives the caller. It reports `ok` or the reason on its stdout once the
/// clipboard is set, then detaches.
pub fn copy(text: &str) -> Result<()> {
    let exe = std::env::current_exe().or_else(|e| unsupported(format!("cannot find own executable: {e}")))?;
    let mut owner = Command::new(exe)
        .arg(OWNER_FLAG)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .or_else(|e| unsupported(format!("cannot start the clipboard owner process: {e}")))?;
    if let Some(mut stdin) = owner.stdin.take() {
        let _ = stdin.write_all(text.as_bytes()); // dropped here: the owner sees EOF
    }
    let mut status = String::new();
    if let Some(mut stdout) = owner.stdout.take() {
        let _ = stdout.read_to_string(&mut status);
    }
    match status.trim_end() {
        "ok" => Ok(()),
        "" => unsupported("the clipboard owner process exited without a word"),
        reason => unsupported(reason.to_owned()),
    }
}

/// Entry point of the background process started by [`copy`]: text on stdin, status on stdout.
pub fn run_owner() -> i32 {
    let mut text = Vec::new();
    if std::io::stdin().read_to_end(&mut text).is_err() {
        return 1;
    }
    let (conn, source) = match setup() {
        Ok(ready) => ready,
        Err(e) => {
            println!("{e}");
            return 1;
        }
    };
    println!("ok");
    let _ = std::io::stdout().flush();

    // Detach: new session, and no terminal or pipe left on the standard streams.
    let _ = rustix::process::setsid();
    if let Ok(null) = std::fs::OpenOptions::new().read(true).write(true).open("/dev/null") {
        let _ = rustix::stdio::dup2_stdin(&null);
        let _ = rustix::stdio::dup2_stdout(&null);
        let _ = rustix::stdio::dup2_stderr(&null);
    }
    if serve(conn, source, &text).is_ok() { 0 } else { 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_are_nul_terminated_and_padded() {
        // "ab" -> length 3 (with NUL), bytes, NUL, one pad byte
        assert_eq!(encode_string("ab"), [3, 0, 0, 0, b'a', b'b', 0, 0]);
        // "abc" -> length 4, exactly aligned, no pad
        assert_eq!(encode_string("abc"), [4, 0, 0, 0, b'a', b'b', b'c', 0]);
        assert_eq!(encode_string("").len(), 8);
    }

    #[test]
    fn strings_round_trip_and_report_the_next_offset() {
        for s in ["", "a", "ab", "abc", "text/plain;charset=utf-8"] {
            let mut payload = encode_string(s);
            let end = payload.len();
            payload.extend([9, 9, 9, 9]);
            assert_eq!(decode_string(&payload, 0), Some((s.to_owned(), end)));
        }
    }

    #[test]
    fn truncated_strings_do_not_panic() {
        assert_eq!(decode_string(&[], 0), None);
        assert_eq!(decode_string(&[200, 0, 0, 0, b'a'], 0), None);
    }
}
