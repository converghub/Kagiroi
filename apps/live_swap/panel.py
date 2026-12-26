#!/usr/bin/python3.11
"""Sample swappable screen part (stage S7 of docs/plans/live-swap-v1-20261208.md).

`panel.py` is a kagiroi.service.v1 worker that draws a panel of the Dawn
shell by itself: it is a Wayland client whose xdg_toplevel app_id is
`kagiroi.panel.live-swap`, so DisplayOS docks its window in a card of the side
column and does not give it the keyboard (libraryOS/displayos/src/ui/window/
panel_dock.rs). It commits {"count"} as its checkpoint.

There is no stable process of the part any more (stage S6 had `--host`).
While the supervisor replaces this program, DisplayOS keeps the window and its
last picture (dimmed, the card says it has stopped) and gives the panel to the
next client with the same app_id when that one shows its first frame.

bundle.py makes the versions from this file by replacing VERSION, STYLE and
BROKEN. A broken version opens its window but never draws and never commits.
Without a compositor (host tests, or KAGIROI_LIVE_SWAP_PANEL_HEADLESS) the
picture goes to <root>/panel-last.ppm. Development diagnostic only.
"""
import json
import os
import socket
import struct
import sys
import time

VERSION = "1.0.0"
STYLE = "blue"
BROKEN = False

# The narrowest card body of the column is 272 wide (a 1024-wide screen).
WIDTH, HEIGHT = 272, 112
APP_ID = "kagiroi.panel.live-swap"
TITLE = "live-swap"
WAYLAND = "/run/user/0/wayland-0"
KEYS = ("protocol", "job", "generation", "step")
SCHEMA = "kagiroi.live_swap.panel.v1"

STYLES = {
    "blue": {"bg": (24, 44, 92), "fg": (232, 238, 255), "accent": (120, 170, 255)},
    "green": {"bg": (16, 78, 62), "fg": (236, 255, 246), "accent": (120, 236, 180)},
    "red": {"bg": (96, 20, 28), "fg": (255, 236, 236), "accent": (255, 140, 140)},
}

# A 3x5 font for the characters the panel uses. Each glyph is 5 rows of 3 bits.
FONT = {
    "0": "111101101101111", "1": "010110010010111", "2": "111001111100111",
    "3": "111001111001111", "4": "101101111001001", "5": "111100111001111",
    "6": "111100111101111", "7": "111001010010010", "8": "111101111101111",
    "9": "111101111001111", "A": "010101111101101", "B": "110101110101110",
    "C": "011100100100011", "D": "110101101101110", "E": "111100110100111",
    "H": "101101111101101", "I": "111010010010111", "L": "100100100100111",
    "M": "101111111101101", "N": "110101101101101", "O": "010101101101010",
    "P": "110101110100100", "R": "110101110101101", "S": "011100010001110",
    "T": "111010010010010", "U": "101101101101111", "V": "101101101101010",
    "W": "101101111111101", "Q": "010101101110011", "X": "101101010101101",
    ".": "000000000000010", " ": "000000000000000", "-": "000000111000000",
    ":": "000010000010000",
}


class Canvas:
    """XRGB8888 pixels in a bytearray, little-endian (B, G, R, X)."""

    def __init__(self, width, height, color):
        self.w, self.h = width, height
        self.buf = bytearray(self.px(color) * (width * height))

    @staticmethod
    def px(color):
        r, g, b = color
        return bytes((b, g, r, 0))

    def rect(self, x, y, w, h, color):
        x0, y0 = max(0, x), max(0, y)
        x1, y1 = min(self.w, x + w), min(self.h, y + h)
        if x1 <= x0 or y1 <= y0:
            return
        row = self.px(color) * (x1 - x0)
        for yy in range(y0, y1):
            start = (yy * self.w + x0) * 4
            self.buf[start:start + len(row)] = row

    def text(self, x, y, text, scale, color):
        for ch in text.upper():
            bits = FONT.get(ch, FONT[" "])
            for i, bit in enumerate(bits):
                if bit == "1":
                    self.rect(x + (i % 3) * scale, y + (i // 3) * scale, scale, scale, color)
            x += 4 * scale
        return x


def render(count):
    style = STYLES[STYLE]
    canvas = Canvas(WIDTH, HEIGHT, style["bg"])
    canvas.text(10, 8, "PANEL " + VERSION, 3, style["fg"])
    canvas.text(10, 34, str(count), 8, style["accent"])
    if STYLE != "blue":
        # Version 2 adds a bar that fills every 20 counts.
        filled = (count % 20 + 1) * (WIDTH - 20) // 20
        canvas.rect(10, HEIGHT - 16, WIDTH - 20, 8, style["fg"])
        canvas.rect(10, HEIGHT - 16, filled, 8, style["accent"])
    return bytes(canvas.buf)


def message(obj, opcode, *args):
    body = bytearray()
    for arg in args:
        if isinstance(arg, str):
            data = arg.encode() + b"\0"
            body += struct.pack("<I", len(data)) + data + b"\0" * (-len(data) % 4)
        else:
            body += struct.pack("<I", arg & 0xFFFFFFFF)
    return struct.pack("<II", obj, ((8 + len(body)) << 16) | opcode) + bytes(body)


class Window:
    """A minimal Wayland client: one xdg_toplevel with one wl_shm buffer."""
    DISPLAY, REGISTRY, COMPOSITOR, SURFACE, WM_BASE, XDG_SURFACE, TOPLEVEL, SHM, POOL, BUFFER = range(1, 11)

    def __init__(self, width, height, log):
        import mmap
        self.w, self.h, self.log = width, height, log
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.connect(WAYLAND)
        self.incoming = bytearray()
        self.globals = {}
        self.configured = None
        self.sock.sendall(message(self.DISPLAY, 1, self.REGISTRY))
        self.wait(lambda: all(n in self.globals for n in ("wl_compositor", "wl_shm", "xdg_wm_base")))
        name, version = self.globals["wl_compositor"]
        self.sock.sendall(message(self.REGISTRY, 0, name, "wl_compositor", min(version, 4), self.COMPOSITOR))
        name, _ = self.globals["wl_shm"]
        self.sock.sendall(message(self.REGISTRY, 0, name, "wl_shm", 1, self.SHM))
        size = width * height * 4
        self.fd = os.memfd_create("kagiroi-live-swap-panel", os.MFD_CLOEXEC)
        os.ftruncate(self.fd, size)
        self.map = mmap.mmap(self.fd, size, mmap.MAP_SHARED, mmap.PROT_READ | mmap.PROT_WRITE)
        socket.send_fds(self.sock, [message(self.SHM, 0, self.POOL, size)], [self.fd])
        self.sock.sendall(message(self.POOL, 0, self.BUFFER, 0, width, height, width * 4, 1))
        self.sock.sendall(message(self.COMPOSITOR, 0, self.SURFACE))
        name, version = self.globals["xdg_wm_base"]
        # The title and the app_id come before the first commit: the app_id
        # is what makes DisplayOS dock the window as a panel.
        self.sock.sendall(message(self.REGISTRY, 0, name, "xdg_wm_base", min(version, 2), self.WM_BASE)
                          + message(self.WM_BASE, 2, self.XDG_SURFACE, self.SURFACE)
                          + message(self.XDG_SURFACE, 1, self.TOPLEVEL)
                          + message(self.TOPLEVEL, 2, TITLE)
                          + message(self.TOPLEVEL, 3, APP_ID)
                          + message(self.SURFACE, 6))
        self.wait(lambda: self.configured is not None)
        self.sock.setblocking(False)

    def wait(self, ready, seconds=10.0):
        deadline = time.monotonic() + seconds
        while not ready():
            if time.monotonic() >= deadline:
                raise TimeoutError("compositor did not answer")
            self.sock.settimeout(max(0.05, deadline - time.monotonic()))
            try:
                chunk = self.sock.recv(65536)
            except socket.timeout:
                continue
            if not chunk:
                raise ConnectionError("compositor closed the connection")
            self.incoming += chunk
            self.events()

    def pump(self):
        try:
            chunk = self.sock.recv(65536)
        except (BlockingIOError, socket.timeout):
            return
        if not chunk:
            raise ConnectionError("compositor closed the connection")
        self.incoming += chunk
        self.events()

    def events(self):
        while len(self.incoming) >= 8:
            obj, word = struct.unpack_from("<II", self.incoming)
            size, opcode = word >> 16, word & 0xFFFF
            if size < 8 or len(self.incoming) < size:
                return
            body = bytes(self.incoming[8:size])
            del self.incoming[:size]
            if obj == self.REGISTRY and opcode == 0:
                name, length = struct.unpack_from("<II", body)
                interface = body[8:8 + length - 1].decode()
                version, = struct.unpack_from("<I", body, 8 + length + (-length % 4))
                self.globals.setdefault(interface, (name, version))
            elif obj == self.WM_BASE and opcode == 0:
                serial, = struct.unpack_from("<I", body)
                self.sock.sendall(message(self.WM_BASE, 3, serial))
            elif obj == self.XDG_SURFACE and opcode == 0:
                serial, = struct.unpack_from("<I", body)
                self.configured = serial
                self.sock.sendall(message(self.XDG_SURFACE, 4, serial))
            elif obj == self.DISPLAY and opcode == 0:
                self.log({"event": "wayland_error", "body": body.hex()})
                raise ConnectionError("wayland protocol error")

    def present(self, pixels):
        self.map[:len(pixels)] = pixels
        self.sock.setblocking(True)
        self.sock.sendall(message(self.SURFACE, 1, self.BUFFER, 0, 0)
                          + message(self.SURFACE, 2, 0, 0, self.w, self.h)
                          + message(self.SURFACE, 6))
        self.sock.setblocking(False)


class Headless:
    """Where there is no compositor (host tests): the picture goes to a file."""

    def __init__(self, width, height, root):
        self.w, self.h, self.path = width, height, os.path.join(root, "panel-last.ppm")

    def pump(self):
        pass

    def present(self, pixels):
        rgb = bytearray()
        for i in range(0, len(pixels), 4):
            rgb += bytes((pixels[i + 2], pixels[i + 1], pixels[i]))
        with open(self.path + ".part", "wb") as out:
            out.write(b"P6\n%d %d\n255\n" % (self.w, self.h) + bytes(rgb))
        os.replace(self.path + ".part", self.path)


def open_screen(root, log):
    if os.path.exists(WAYLAND) and not os.environ.get("KAGIROI_LIVE_SWAP_PANEL_HEADLESS"):
        return Window(WIDTH, HEIGHT, log)
    return Headless(WIDTH, HEIGHT, root)


def serve(source=sys.stdin, sink=sys.stdout, show=sys.stderr):
    line = source.readline(16384)
    if not line:
        return
    request = json.loads(line)
    if request.get("protocol") != "kagiroi.service.v1" or request.get("op") != "resume":
        raise ValueError("expected a service resume")
    identity = {k: request[k] for k in KEYS}
    work = request.get("input") or {}
    state = request.get("checkpoint") or {}
    count = int(state.get("count", 0))
    period = float(work.get("period", 0.5))
    root = work.get("root") or os.environ.get("KAGIROI_LIVE_SWAP_ROOT", "/tmp/kagiroi-live-swap")
    os.makedirs(root, exist_ok=True)
    log_path = os.path.join(root, "panel.jsonl")

    def log(event):
        # Wall-clock milliseconds, to line up with the supervisor's records;
        # DisplayOS logs its own monotonic times on the serial line.
        event.update(schema=SCHEMA, version=VERSION, pid=os.getpid(),
                     generation=identity["generation"], wall_ms=int(time.time() * 1000),
                     role="diagnostic_fallback", acceptance_eligible=False, release_proof=False)
        with open(log_path, "a") as out:
            out.write(json.dumps(event, separators=(",", ":")) + "\n")

    print("panel %s: 引き継いだ数 %d（世代 %d）" % (VERSION, count, identity["generation"]),
          file=show, flush=True)
    screen = open_screen(root, log)
    log({"event": "window_opened", "app_id": APP_ID, "wayland": isinstance(screen, Window),
         "count": count})
    while BROKEN:
        # The bug: this version never draws and never commits. It still
        # answers the compositor, so the window stays a live client's.
        screen.pump()
        time.sleep(0.2)
    first = True
    while True:
        count += 1
        screen.present(render(count))
        if first:
            log({"event": "first_frame", "count": count})
            first = False
        print(json.dumps(dict(identity, op="checkpoint", state={"count": count, "by": VERSION})),
              file=sink, flush=True)
        identity["step"] += 1
        line = source.readline(16384)
        if not line:
            # Stopped at a committed checkpoint: the next version continues
            # from it, and DisplayOS keeps this picture until it shows.
            log({"event": "last_frame", "count": count})
            return
        if json.loads(line) != dict(identity, op="ack"):
            raise ValueError("checkpoint was not acknowledged")
        deadline = time.monotonic() + period
        while time.monotonic() < deadline:
            screen.pump()
            time.sleep(min(0.05, max(0.0, deadline - time.monotonic())))


if __name__ == "__main__":
    serve()
