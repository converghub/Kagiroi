"""Ordinary terminal launch of two reviewed stateless filters (debug image).

The child is the unmodified program. At most one private request is in
flight. Publish actual child bytes only. A matching response leaves no
history to replay. A long, incomplete or invalid line switches permanently
to direct streaming; a terminal stop always disables replacements.
"""
import errno
import hashlib
import importlib.util
import json
import mmap
import os
import select
import struct
import subprocess


LIMIT = 4096
RETRIES = 3
OPTIONS = ["-I", "-S", "-B", "-u", "-m", "json.tool", "--json-lines", "--compact"]


def answer(line, sort):
    """A guard on private responses, never an output generator."""
    if len(line) > LIMIT or not line.endswith(b"\n") or b"\r" in line:
        return None
    try:
        value = json.loads(line.decode("utf-8"))
        text = json.dumps(value, sort_keys=sort, separators=(",", ":"))
        return text.encode("ascii") + b"\n"
    except (ValueError, RecursionError, UnicodeError):
        return None


def streaming_tool():
    # Two Python releases can expose the very same command and differ
    # on whether they read all input before the first response. A source
    # change or an additional bytecode file must not cause a circular wait.
    spec = importlib.util.find_spec("json.tool")
    if spec is None or spec.origin != "/usr/lib/python3.11/json/tool.py":
        return False
    try:
        if spec.cached and os.path.exists(spec.cached):
            return False
        with open(spec.origin, "rb") as source:
            value = hashlib.sha256(source.read()).hexdigest()
    except OSError:
        return False
    return value == "d5174b728b376a12cff3f17472d6b9b609c1d3926f7ee02d74d60c80afd60c77"


def run(peer, argv, digest, *, streaming):
    if argv[1:] not in (OPTIONS, OPTIONS+["--sort-keys"]):
        raise ValueError("unexpected filter")

    def send(tag, data):
        peer.sendall(tag + len(data).to_bytes(2, "big") + data)

    def launch():
        with open(argv[0], "rb") as f:
            if hashlib.sha256(f.read()).hexdigest() != digest:
                raise ValueError("program changed")
        return subprocess.Popen(argv, stdin=-1, stdout=-1, stderr=-2, bufsize=0)

    # No text, input digests, credentials, or saved results. A reader of
    # the diagnostic page must also check the independent process table.
    page = mmap.mmap(-1, 4096, flags=mmap.MAP_PRIVATE)
    losses = commits = retries = 0
    failed = 0
    pending = sent = b""
    response = b""
    guard = None
    typed = frames = b""
    direct = not streaming
    eof = stop = False
    child = None

    def report():
        page[:64] = struct.pack("<8s7Q", b"KGJSON01", os.getpid(), child.pid, losses+1,
                                commits, failed, int(direct), int(stop))

    def release(data):
        for i in range(0, len(data), 16384):
            send(b"O", data[i:i+16384])

    try:
        while True:
            if child is None:
                child = launch()
                send(b"P", str(child.pid).encode())
                report()
            if not direct and not pending and typed:
                end = typed.find(b"\n")+1
                if end or len(typed)>LIMIT or b"\r" in typed or eof:
                    guard = answer(typed[:end], argv[-1] == "--sort-keys") if end else None
                    if guard is None:
                        direct = True
                        report()
                    else:
                        pending, typed = typed[:end], typed[end:]
            if not child.stdin.closed and eof and not typed and not pending:
                child.stdin.close()
            write = typed if direct else pending[len(sent):]
            reads = [child.stdout]
            if len(typed) < 32768 or stop or frames.startswith(b"S"):
                reads.append(peer)
            writes = [child.stdin] if write and not child.stdin.closed and not stop else []
            readable, writable, _ = select.select(reads, writes, [])
            # Consume controls before output or a simultaneous pipe close.
            if peer in readable:
                chunk = peer.recv(8192)
                if not chunk:
                    raise EOFError("terminal disconnected")
                frames += chunk
                while len(frames) >= 3:
                    length = int.from_bytes(frames[1:3], "big")
                    if length > 1024:
                        raise ValueError("oversized input")
                    if len(frames) < 3+length:
                        break
                    kind, body, frames = frames[:1], frames[3:3+length], frames[3+length:]
                    if kind == b"S":
                        stop = True
                        report()
                        sig = int(body)
                        if sig not in (2, 9, 15):
                            raise ValueError("unexpected stop")
                        try:
                            child.send_signal(sig)
                        except ProcessLookupError:
                            pass
                    elif kind == b"D" and not body:
                        eof = True
                    elif kind == b"I" and not eof:
                        if not stop:
                            typed += body
                    else:
                        raise ValueError("invalid terminal frame")
                # Seeing the tag is sufficient to veto replacement. Only
                # the complete request can cause a signal to be delivered.
                if frames.startswith(b"S"):
                    stop = True
            if child.stdout in readable:
                output = os.read(child.stdout.fileno(), 16384)
                if output:
                    if direct or stop:
                        release(response+output)
                        response = b""
                    else:
                        response += output
                        if guard is None or not guard.startswith(response):
                            # An unmodelled diagnostic must never be hidden or
                            # retried. Preserve any unconsumed bytes as well.
                            direct = True
                            typed = pending[len(sent):]+typed
                            pending = sent = b""
                            release(response)
                            response = b""
                            report()
                        elif response == guard:
                            if pending != sent:
                                raise ValueError("premature response")
                            release(response)
                            commits += 1
                            pending = sent = response = b""
                            guard = None
                            retries = 0
                            report()
                else:
                    code = child.wait()
                    if code == -9 and not (direct or stop) and retries < RETRIES:
                        # Read controls arriving alongside the EOF first.
                        # Backpressure cannot justify ignoring a possible
                        # stop or disconnect behind queued input.
                        if select.select([peer], [], [], 0)[0]:
                            if len(typed) >= 32768:
                                send(b"E", b"input backlog prevented a safe restart")
                                return code
                            continue
                        # The pipe has reached EOF. Its prefix is still
                        # private. Retry only the single uncommitted record.
                        failed = child.pid
                        retries += 1
                        losses += 1
                        child.stdin.close()
                        child.stdout.close()
                        child = None
                        sent = response = b""
                        continue
                    if not (direct or stop) and (pending or typed or response):
                        # No End::Exit for a truncated transaction. DisplayOS
                        # rejects both redirection and save-output on E.
                        send(b"E", b"the filter ended with an incomplete record")
                        return code
                    release(response)
                    send(b"X", b"%d 0" % code)
                    return code
            if writable and not stop:
                try:
                    n = os.write(child.stdin.fileno(), write[:1024])
                    if direct:
                        typed = typed[n:]
                    else:
                        sent += write[:n]
                except OSError as e:
                    if e.errno not in (errno.EINTR, errno.EAGAIN, errno.EPIPE):
                        raise
                    if e.errno == errno.EPIPE:
                        if direct:
                            send(b"E", b"the child closed its input before accepting the remaining bytes")
                            return 1
                        child.stdin.close()
    finally:
        if child is not None:
            if child.poll() is None:
                child.kill()
            child.wait()
            child.stdin.close()
            child.stdout.close()
        page.close()


def observe(peer, args):
    digest, *argv = args
    try:
        if argv[0] != "/usr/bin/python3.11":
            raise ValueError("unexpected image")
        status = run(peer, argv, digest, streaming=streaming_tool())
    except (EOFError, ConnectionError):
        status = 129
    except Exception as err:
        text = ("the runner failed: %s" % err).encode()[:200]
        peer.sendall(b"E" + len(text).to_bytes(2, "big") + text)
        status = 127
    os._exit(status if status >= 0 else 128-status)
