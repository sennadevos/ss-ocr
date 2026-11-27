//! Select a region, read it with a local vision model, put the text on the clipboard.
//!
//! Host side of the PoC. Bind it to a key in your compositor.

mod record;
mod wlclip;

use std::fs::DirBuilder;
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use record::Record;
use serde::Serialize;
use serde_json::Value;

const USAGE: &str = "\
Select a region, read it with a local vision model, put the text on the clipboard.

Usage: shot2text [options]

Options:
  --file PATH     use this image instead of taking a screenshot
  --no-clipboard  do not touch the clipboard
  --no-notify     do not send a notification
  --json          print the model's raw record
  -h, --help      show this help

Environment:
  SS_OCR_RUNTIME  container CLI to use (default: podman, else docker)
  SS_OCR_IMAGE    image tag to run (default: ss-ocr)
";

// Tried only when the compositor has no data-control protocol (GNOME) or the session is X11.
const CLIPBOARD_FALLBACKS: [&[&str]; 3] =
    [&["wl-copy"], &["xclip", "-selection", "clipboard"], &["xsel", "--clipboard", "--input"]];

#[derive(Default)]
struct Args {
    file: Option<PathBuf>,
    no_clipboard: bool,
    no_notify: bool,
    json: bool,
}

enum Parsed {
    Run(Args),
    Help,
    Bad(String),
}

fn parse_args(mut argv: impl Iterator<Item = String>) -> Parsed {
    let mut args = Args::default();
    while let Some(arg) = argv.next() {
        match arg.as_str() {
            "-h" | "--help" => return Parsed::Help,
            "--no-clipboard" => args.no_clipboard = true,
            "--no-notify" => args.no_notify = true,
            "--json" => args.json = true,
            "--file" => match argv.next() {
                Some(path) => args.file = Some(path.into()),
                None => return Parsed::Bad("--file needs a path".into()),
            },
            _ => match arg.strip_prefix("--file=") {
                Some(path) => args.file = Some(path.into()),
                None => return Parsed::Bad(format!("unrecognised argument: {arg}")),
            },
        }
    }
    Parsed::Run(args)
}

/// Whether `name` is an executable file in some directory on `PATH`.
fn on_path(name: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|dir| {
            std::fs::metadata(dir.join(name)).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
    })
}

/// A private directory that is removed again when dropped.
struct TempDir(PathBuf);

impl TempDir {
    /// Under `$XDG_RUNTIME_DIR` when set, so screenshots never land on disk proper.
    fn new() -> io::Result<Self> {
        let base = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
        let path = base.join(format!("shot2text-{}-{nanos}", std::process::id()));
        DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Select a region with slurp and grab it with grim. `Ok(false)` if cancelled (Esc).
///
/// Works on any compositor slurp and grim support. Compositor screenshot UIs
/// tend to copy the picture to the clipboard and give no signal on cancel.
fn capture(path: &Path) -> Result<bool, String> {
    let run = |name: &str, e: io::Error| match e.kind() {
        io::ErrorKind::NotFound => format!("{name} not found: install it to take screenshots"),
        _ => format!("cannot run {name}: {e}"),
    };
    let region = Command::new("slurp").stderr(Stdio::null()).output().map_err(|e| run("slurp", e))?;
    if !region.status.success() {
        return Ok(false);
    }
    let region = String::from_utf8_lossy(&region.stdout).trim().to_owned();
    let grim = Command::new("grim").arg("-g").arg(&region).arg(path).status().map_err(|e| run("grim", e))?;
    if grim.success() { Ok(true) } else { Err(format!("grim failed: {grim}")) }
}

fn copy_to_clipboard(text: &str) -> bool {
    use std::io::Write;
    match wlclip::copy(text) {
        Ok(()) => return true,
        Err(e) => eprintln!("native clipboard unavailable: {e}"),
    }
    for cmd in CLIPBOARD_FALLBACKS {
        if !on_path(cmd[0]) {
            continue;
        }
        let Ok(mut child) = Command::new(cmd[0]).args(&cmd[1..]).stdin(Stdio::piped()).spawn() else { continue };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(text.as_bytes());
        }
        if child.wait().is_ok_and(|s| s.success()) {
            return true;
        }
    }
    false
}

enum InferError {
    /// Neither podman nor docker is installed, and `SS_OCR_RUNTIME` is unset.
    NoRuntime,
    /// The container CLI could not be started.
    RuntimeMissing(String),
    /// The container ran and failed; carries its stderr.
    Failed(String),
    /// The container's output was not the record we expect.
    BadRecord(String),
}

/// Container CLI to use: `$SS_OCR_RUNTIME`, else podman, else docker.
///
/// Anything with a docker-compatible `run` command works.
fn runtime() -> Option<String> {
    if let Some(wanted) = std::env::var("SS_OCR_RUNTIME").ok().filter(|w| !w.is_empty()) {
        return Some(wanted);
    }
    ["podman", "docker"].into_iter().find(|n| on_path(n)).map(String::from)
}

fn infer(path: &Path) -> Result<Value, InferError> {
    let runtime = runtime().ok_or(InferError::NoRuntime)?;
    let image = std::env::var("SS_OCR_IMAGE").ok().filter(|i| !i.is_empty()).unwrap_or_else(|| "ss-ocr".into());
    let out = Command::new(&runtime)
        .args(["run", "--rm", "--network=none", "--security-opt", "label=disable", "-v"])
        .arg(format!("{}:/shot.png:ro", path.display()))
        .args([image.as_str(), "/shot.png"])
        .output()
        .map_err(|_| InferError::RuntimeMissing(runtime))?;
    if !out.status.success() {
        return Err(InferError::Failed(String::from_utf8_lossy(&out.stderr).into_owned()));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| InferError::BadRecord(format!("unreadable model output: {e}")))
}

/// The last `n` characters of `s`.
fn tail(s: &str, n: usize) -> &str {
    s.char_indices().rev().nth(n.saturating_sub(1)).map_or(s, |(i, _)| &s[i..])
}

/// The first `n` characters of `s`.
fn head(s: &str, n: usize) -> &str {
    s.char_indices().nth(n).map_or(s, |(i, _)| &s[..i])
}

fn pretty(value: &Value) -> String {
    let mut out = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b" ");
    let mut serializer = serde_json::Serializer::with_formatter(&mut out, formatter);
    value.serialize(&mut serializer).expect("a JSON value always serializes");
    String::from_utf8(out).expect("serde_json writes UTF-8")
}

fn run(args: Args) -> ExitCode {
    let notify = |title: &str, body: &str| {
        if !args.no_notify && on_path("notify-send") {
            let _ = Command::new("notify-send").args(["-a", "shot2text", title, body]).status();
        }
    };

    // Kept alive until the model has read the file.
    let mut _tmp = None;
    let shot = match &args.file {
        Some(file) => std::fs::canonicalize(file).or_else(|_| std::path::absolute(file)).unwrap_or_else(|_| file.clone()),
        None => {
            let tmp = match TempDir::new() {
                Ok(tmp) => tmp,
                Err(e) => {
                    eprintln!("cannot create a temporary directory: {e}");
                    return ExitCode::from(2);
                }
            };
            let shot = tmp.0.join("shot.png");
            _tmp = Some(tmp);
            match capture(&shot) {
                Ok(true) => shot,
                Ok(false) => return ExitCode::from(1), // cancelled, nothing to say
                Err(e) => {
                    notify("shot2text failed", &e);
                    eprintln!("{e}");
                    return ExitCode::from(2);
                }
            }
        }
    };

    let value = match infer(&shot) {
        Ok(value) => value,
        Err(InferError::NoRuntime) => {
            eprintln!("no container runtime found: install podman or docker, or set SS_OCR_RUNTIME");
            return ExitCode::from(1);
        }
        Err(InferError::RuntimeMissing(program)) => {
            notify("shot2text failed", &format!("container runtime not found: {program}"));
            eprintln!("container runtime not found: {program}");
            return ExitCode::from(2);
        }
        Err(InferError::Failed(stderr)) => {
            notify("shot2text failed", tail(&stderr, 300));
            eprintln!("{stderr}");
            return ExitCode::from(2);
        }
        Err(InferError::BadRecord(message)) => {
            notify("shot2text failed", &message);
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    drop(_tmp);

    if args.json {
        println!("{}", pretty(&value));
        return ExitCode::SUCCESS;
    }

    let record = match Record::from_value(value) {
        Ok(record) => record,
        Err(e) => {
            notify("shot2text failed", &format!("unexpected model output: {e}"));
            eprintln!("unexpected model output: {e}");
            return ExitCode::from(2);
        }
    };
    let (text, description) = (record.text(), record.describe());
    println!("--- text\n{text}\n--- description\n{description}");
    if text.is_empty() {
        notify("No text found", head(&description, 300));
    } else if args.no_clipboard || copy_to_clipboard(&text) {
        notify("Text copied", head(&text, 300));
    } else {
        notify("Could not copy text", "No clipboard method worked; the text is on stdout");
        return ExitCode::from(3);
    }
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let mut argv = std::env::args().skip(1).peekable();
    if argv.peek().is_some_and(|a| a == wlclip::OWNER_FLAG) {
        return ExitCode::from(wlclip::run_owner() as u8);
    }
    match parse_args(argv) {
        Parsed::Run(args) => run(args),
        Parsed::Help => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        Parsed::Bad(message) => {
            eprintln!("shot2text: {message}\n\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn head_and_tail_count_characters_not_bytes() {
        assert_eq!(head("héllo wörld", 5), "héllo");
        assert_eq!(tail("héllo wörld", 5), "wörld");
        assert_eq!(head("abc", 10), "abc");
        assert_eq!(tail("abc", 10), "abc");
        assert_eq!(tail("abc", 3), "abc");
        assert_eq!(tail("abcd", 3), "bcd");
        assert_eq!(head("", 3), "");
    }

    #[test]
    fn json_is_indented_by_one_space_and_keeps_key_order() {
        let v: Value = serde_json::from_str(r#"{"b": [1, 2], "a": {"c": null}}"#).unwrap();
        assert_eq!(pretty(&v), "{\n \"b\": [\n  1,\n  2\n ],\n \"a\": {\n  \"c\": null\n }\n}");
    }

    fn parse(args: &[&str]) -> Parsed {
        parse_args(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn arguments() {
        let Parsed::Run(a) = parse(&["--file", "x.png", "--json", "--no-notify"]) else { panic!() };
        assert_eq!(a.file.as_deref(), Some(Path::new("x.png")));
        assert!(a.json && a.no_notify && !a.no_clipboard);
        let Parsed::Run(a) = parse(&["--file=y.png", "--no-clipboard"]) else { panic!() };
        assert_eq!(a.file.as_deref(), Some(Path::new("y.png")));
        assert!(a.no_clipboard);
        assert!(matches!(parse(&["--help"]), Parsed::Help));
        assert!(matches!(parse(&["--file"]), Parsed::Bad(_)));
        assert!(matches!(parse(&["--nope"]), Parsed::Bad(_)));
    }
}
