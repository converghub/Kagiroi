import ctypes
import errno
import hashlib
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import time


def read_regular(path, limit):
    # No editable helper import, symlink traversal or blocking on a FIFO.
    flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_DIRECTORY
    directory = os.open("/", flags)
    try:
        for component in path.parts[1:-1]:
            child = os.open(component, flags, dir_fd=directory)
            os.close(directory)
            directory = child
        fd = os.open(path.name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=directory)
        with os.fdopen(fd, "rb") as source:
            st = os.fstat(fd)
            if not stat.S_ISREG(st.st_mode) or not 0 <= st.st_size <= limit:
                raise ValueError("invalid guest input")
            data = source.read(st.st_size + 1)
            if len(data) != st.st_size:
                raise ValueError("unstable guest input")
            return data
    finally:
        os.close(directory)


def workspace_digest(root=Path("/workspace/kagiroi"),
                     inventory=Path("/opt/kagiroi/s2a-source/app-files.json")):
    # The shared inventory is data only. After attachment the builder uses
    # its own trusted inventory and must independently reproduce this digest.
    entries = json.loads(read_regular(inventory, 65536))
    if not isinstance(entries, list) or not 0 < len(entries) <= 1024:
        raise ValueError("invalid inventory")
    names = [Path("Cargo.lock"), Path("Cargo.toml"), Path(".cargo/config.toml")]
    for raw in entries:
        path = Path(raw)
        if (not path.parts or path.is_absolute() or ".." in path.parts
                or path.as_posix() != raw or "\0" in raw):
            raise ValueError("invalid inventory path")
        names.append(Path("apps/hello_world") / path)
    if len(set(names)) != len(names):
        raise ValueError("duplicate input")
    remaining = 64 << 20  # Shared files mount capacity.
    digest = hashlib.sha256()
    for path in sorted(names):
        data = read_regular(root / path, remaining)
        remaining -= len(data)
        digest.update(path.as_posix().encode() + b"\0" + hashlib.sha256(data).digest())
    return digest.hexdigest()


def attach():
    channel = ctypes.CDLL(None, use_errno=True).syscall
    channel.restype = ctypes.c_long
    deadline = time.monotonic() + 30
    while channel(654, 1, 0, 0, 0, 0, 0) < 0:
        error = ctypes.get_errno()
        if error != errno.EAGAIN or time.monotonic() >= deadline:
            raise OSError(error, "could not attach the guest build workspace")
        time.sleep(0.02)


def shared_greeting(root=Path("/workspace/kagiroi"), seed=Path("/opt/kagiroi/s2a-source")):
    import re
    main = "apps/hello_world/src/main.rs"
    before, match, after = read_regular(seed / main, 65536).partition(b"Hello from Kagiroi User Space!")
    data = read_regular(root / main, 65536)
    if not match or not after or not data.startswith(before) or not data.endswith(after):
        raise ValueError("unexpected source")
    text = data[len(before):-len(after)]
    if not re.fullmatch(rb"[A-Za-z][A-Za-z0-9 ,.!?-]{0,63}", text):
        raise ValueError("unexpected greeting")
    return text


def live():
    import runpy
    import socket
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as peer:
        peer.connect("/run/user/0/kagi-run")

        def send(kind, data):
            peer.sendall(kind + len(data).to_bytes(2, "big") + data)

        def say(line):
            send(b"O", (line + "\n").encode())

        send(b"P", str(os.getpid()).encode())
        # Only this PID is nominated. The reader stays in the original view
        # and only reports a digest or a bounded literal, never a path or code.
        here, there = socket.socketpair()
        reader = os.fork()
        if not reader:
            try:
                here.close()
                peer.close()
                while (op := there.recv(1)) in (b"?", b"G"):
                    try:
                        result = workspace_digest().encode() if op == b"?" else shared_greeting()
                    except (ValueError, OSError, TypeError):
                        result = b""
                    there.sendall(result.ljust(64, b"\0"))
            finally:
                os._exit(0)
        there.close()

        def shared(op):
            data = b""
            try:
                here.sendall(op)
                while len(data) < 64:
                    chunk = here.recv(64 - len(data))
                    if not chunk:
                        raise OSError("workspace reader stopped")
                    data += chunk
            except OSError:
                here.close()
                raise
            if data[0] == 0:
                raise ValueError("unexpected workspace input")
            return data.rstrip(b"\0").decode("ascii")

        status = 1
        try:
            here.settimeout(5)
            attach()
            path = "/opt/kagiroi/s2a-source/libraryOS/common/src/dawn_build/live.py"
            status = runpy.run_path(path)["terminal"](peer, say, shared)
        except (OSError, ValueError, RuntimeError) as error:
            say("Live build stopped: " + str(error)[:180])
        finally:
            here.close()
            os.waitpid(reader, 0)
        send(b"X", ("%d 0" % status).encode())
        return status


def launch(args):
    if args == ["--live"]:
        return live()
    single = args and args[0] in ("--check-edit", "--try-greeting")
    if single and len(args) != 2:
        raise ValueError("expected one greeting")
    frozen = [*args, workspace_digest()] if single else []
    attach()
    python = ["/usr/bin/python3.11", "-I", "-S"]
    code = subprocess.call(python + ["/usr/local/bin/kagiroi-build-hello", *frozen])
    if not code and args:
        check = ["--expect", args[1]] if single else args
        code = subprocess.call(python + ["/usr/local/bin/kagiroi-test-hello", *check])
    return code


if __name__ == "__main__":
    os.dup2(1, 2)
    sys.exit(launch(sys.argv[1:]))
