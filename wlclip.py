"""Set the Wayland clipboard to a text string. Standard library only, no wl-clipboard.

Speaks the Wayland wire protocol directly over the compositor's socket and uses the
data-control protocol (ext-data-control-v1, or wlr-data-control-unstable-v1 as the
older spelling of it). That protocol lets a client own the clipboard without a window
or keyboard focus. Compositors without it (GNOME's Mutter, at the time of writing)
raise Unsupported.

A clipboard owner has to stay alive to hand out the data, so copy() forks a small
background process that serves paste requests until something else takes the clipboard.
"""
import array
import os
import select
import socket
import struct

MIME_TYPES = ("text/plain;charset=utf-8", "text/plain", "UTF8_STRING", "STRING", "TEXT")
MANAGERS = ("ext_data_control_manager_v1", "zwlr_data_control_manager_v1")


class Unsupported(Exception):
    """No way to set the clipboard natively in this session."""


def _string(s: str) -> bytes:
    raw = s.encode() + b"\0"
    return struct.pack("=I", len(raw)) + raw + b"\0" * (-len(raw) % 4)


def _read_string(payload: bytes, offset: int) -> tuple[str, int]:
    (length,) = struct.unpack_from("=I", payload, offset)
    start = offset + 4
    return payload[start:start + length - 1].decode(), start + (length + 3 & ~3)


class _Connection:
    DISPLAY = 1

    def __init__(self) -> None:
        name = os.environ.get("WAYLAND_DISPLAY")
        if not name:
            raise Unsupported("not a Wayland session (WAYLAND_DISPLAY is unset)")
        path = name if os.path.isabs(name) else os.path.join(os.environ.get("XDG_RUNTIME_DIR", ""), name)
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        try:
            self.sock.connect(path)
        except OSError as e:
            raise Unsupported(f"cannot connect to {path}: {e}") from e
        self.buffer = b""
        self.fds: list[int] = []
        self.last_id = self.DISPLAY

    def new_id(self) -> int:
        self.last_id += 1
        return self.last_id

    def request(self, obj: int, opcode: int, args: bytes = b"") -> None:
        self.sock.sendall(struct.pack("=II", obj, (8 + len(args)) << 16 | opcode) + args)

    def fill(self) -> None:
        data, ancillary, _, _ = self.sock.recvmsg(4096, socket.CMSG_LEN(16 * 4))
        for level, kind, raw in ancillary:
            if level == socket.SOL_SOCKET and kind == socket.SCM_RIGHTS:
                fds = array.array("i")
                fds.frombytes(raw[:len(raw) - len(raw) % fds.itemsize])
                self.fds.extend(fds)
        if not data:
            raise Unsupported("the compositor closed the connection")
        self.buffer += data

    def messages(self):
        """Yield (object, opcode, payload) for each complete message received so far."""
        while len(self.buffer) >= 8:
            obj, word = struct.unpack_from("=II", self.buffer)
            size, opcode = word >> 16, word & 0xFFFF
            if len(self.buffer) < size:
                return
            payload, self.buffer = self.buffer[8:size], self.buffer[size:]
            if obj == self.DISPLAY and opcode == 0:  # wl_display.error
                (bad,) = struct.unpack_from("=I", payload)
                message, _ = _read_string(payload, 8)
                raise Unsupported(f"compositor error on object {bad}: {message}")
            yield obj, opcode, payload


def _setup(text_mimes=MIME_TYPES):
    conn = _Connection()
    registry = conn.new_id()
    conn.request(conn.DISPLAY, 1, struct.pack("=I", registry))  # wl_display.get_registry
    callback = conn.new_id()
    conn.request(conn.DISPLAY, 0, struct.pack("=I", callback))  # wl_display.sync

    globals_: dict[str, tuple[int, int]] = {}
    done = False
    while not done:
        conn.fill()
        for obj, opcode, payload in conn.messages():
            if obj == registry and opcode == 0:  # wl_registry.global
                (name,) = struct.unpack_from("=I", payload)
                interface, off = _read_string(payload, 4)
                (version,) = struct.unpack_from("=I", payload, off)
                globals_.setdefault(interface, (name, version))
            elif obj == callback and opcode == 0:
                done = True

    manager_interface = next((m for m in MANAGERS if m in globals_), None)
    if manager_interface is None or "wl_seat" not in globals_:
        raise Unsupported("this compositor offers no data-control protocol, so a client cannot set the clipboard")

    def bind(interface: str) -> int:
        name, _ = globals_[interface]
        obj = conn.new_id()
        conn.request(registry, 0, struct.pack("=I", name) + _string(interface) + struct.pack("=II", 1, obj))
        return obj

    manager, seat = bind(manager_interface), bind("wl_seat")
    source, device = conn.new_id(), conn.new_id()
    conn.request(manager, 0, struct.pack("=I", source))  # create_data_source
    for mime in text_mimes:
        conn.request(source, 0, _string(mime))  # offer
    conn.request(manager, 1, struct.pack("=II", device, seat))  # get_data_device
    conn.request(device, 0, struct.pack("=I", source))  # set_selection

    check = conn.new_id()
    conn.request(conn.DISPLAY, 0, struct.pack("=I", check))  # sync, so errors surface now
    done = False
    while not done:
        conn.fill()
        for obj, opcode, _ in conn.messages():
            done = done or (obj == check and opcode == 0)
    return conn, source


def _serve(conn: _Connection, source: int, data: bytes) -> None:
    """Answer paste requests until another client takes the clipboard."""
    while True:
        select.select([conn.sock], [], [])
        conn.fill()
        for obj, opcode, _ in conn.messages():
            if obj != source:
                continue
            if opcode == 0 and conn.fds:  # send(mime_type, fd)
                try:
                    with os.fdopen(conn.fds.pop(0), "wb") as pipe:
                        pipe.write(data)
                except OSError:
                    pass  # the reader went away
            elif opcode == 1:  # cancelled
                return


def copy(text: str) -> None:
    """Put text on the clipboard. Raises Unsupported if this session cannot do it natively."""
    conn, source = _setup()
    try:
        pid = os.fork()
    except OSError as e:
        raise Unsupported(f"cannot start the clipboard owner process: {e}") from e
    if pid:
        conn.sock.close()
        return
    code = 0
    try:
        os.setsid()
        devnull = os.open(os.devnull, os.O_RDWR)
        for fd in (0, 1, 2):
            os.dup2(devnull, fd)
        _serve(conn, source, text.encode())
    except BaseException:
        code = 1
    finally:
        os._exit(code)
