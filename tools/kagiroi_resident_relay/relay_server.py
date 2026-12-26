#!/usr/bin/env python3
"""The public side of the Kagiroi resident relay (Issue #448, part 2).

A hosting platform terminates HTTPS in front of this process and hands it
plain HTTP requests. The Kagiroi Mac connects outbound to this process's
backend port over TLS (relay_client.py) and authenticates with a backend
secret whose SHA-256 is all this process is given. Every public request is
passed to that one connected Mac, which forwards it to its loopback resident
listener; the answer comes back the same way.

What this process does not do, by design:

- It answers no OAuth request and no resident operation itself: without a
  connected Mac every request is 503 `backend_unavailable`.
- It holds no key that could make a Kagiroi credential on its own: only its
  own TLS key for the Mac's connection and the SHA-256 of the Mac's secret.
  Kagiroi's authorization server, the stored tokens (SHA-256 on the Mac) and
  the owner's presence never leave the Mac.
- It persists nothing and logs nothing about a request (no path, header or
  body): it writes no file at all.

Threat model. The platform terminates HTTPS in front of this process, so
whoever runs or takes over it sees every request and answer in plain text
and can modify them. That includes the OAuth exchange the Mac forwards
(/oauth/...): the authorization code, the PKCE code_verifier, and the access
and refresh tokens in the token answers. With them it can, alone, use a
token that passes within its grant (read, and write, execute, validate and
handoff where the grant allows them) and keep refreshing it until the owner
revokes the connection. The confirmation value of the authorization page
does not protect against it: it relays the authorization page and the
waiting page too, so it can show the owner's browser the value of an
application of its own. It can also rewrite a tool call, or replay a used
code or refresh token (Kagiroi then revokes that connection). Revoking the
connection on the Mac (POST /owner/connections/{connection_id}/revoke) is
the stop. What it cannot do: reach the owner's listener (the Mac forwards
only the resident entrance's paths to its own port), approve an admission,
widen a grant, or make a credential without the owner's approval with
presence on the Mac. Do not use a relay whose operator is not trusted.

Limits: 64 public connections and 32 requests in flight at once (the
in-flight slot is taken before a body is read), request bodies of 2 MiB,
per-source and overall counts per minute, one deadline of 10 s for a
request's head and body from its connection, 60 s for the Mac's answer. On
the backend port, 4 connections at a time may be unauthenticated, each with
one deadline of 10 s for its TLS handshake and its hello together, and a
hello of at most 4 KiB. A deadline closes the connection however slowly its
bytes come. The source of a request is its peer address, or the address in
`--client-ip-header` when the platform's terminator sets one; the Mac
receives it as `Kagiroi-Relay-Source` and adds its proof
(`Kagiroi-Relay-Proof`, which this process cannot make: it drops one that
came from outside). Deploying this process is not approved yet (#99); tests
run both ends on loopback without TLS.

Backend TLS requires Python 3.15+ with MLKEM1024 and ML-DSA-87 support.

  relay_server.py --public-port 8080 --backend-host <interface> --backend-port 8443 \\
      --backend-secret-sha256-file backend-secret.sha256 \\
      --tls-cert relay-cert.pem --tls-key relay-key.pem
"""

from __future__ import annotations

import argparse
import hashlib
import hmac
import http.server
import json
import socket
import ssl
import struct
import sys
import threading
import time

PROTOCOL = "kagiroi.resident_relay.v1"
FRAME_HEADER = struct.Struct(">I")
MAX_FRAME_BYTES = 16 * 1024 * 1024
MAX_HELLO_BYTES = 4096
MAX_REQUEST_BODY = 2 * 1024 * 1024
MAX_RESPONSE_BODY = 8 * 1024 * 1024
ANSWER_TIMEOUT_S = 60.0
MAX_IN_FLIGHT = 32
MAX_PUBLIC_CONNECTIONS = 64
PUBLIC_SOCKET_TIMEOUT_S = 15.0
# A public request's head and body, however slowly they come.
REQUEST_DEADLINE_S = 10.0
REQUESTS_PER_MINUTE = 600
REQUESTS_PER_SOURCE_PER_MINUTE = 120
MAX_SOURCES = 4096
MAX_PENDING_BACKENDS = 4
HELLO_DEADLINE_S = 10.0
BACKEND_IDLE_S = 90.0
FORWARDED_METHODS = ("GET", "POST")
SOURCE_HEADER = "Kagiroi-Relay-Source"
PROOF_HEADER = "Kagiroi-Relay-Proof"
# Hop-by-hop and proxy headers are the relay's own business: never passed on.
NOT_FORWARDED = frozenset((
    "connection", "keep-alive", "proxy-authenticate", "proxy-authorization",
    "proxy-connection", "te", "trailer", "transfer-encoding", "upgrade", "host",
    "content-length", "forwarded", "x-forwarded-for", "x-forwarded-host",
    "x-forwarded-proto", "x-forwarded-port", "x-real-ip", "via", "server", "date",
    SOURCE_HEADER.lower(), PROOF_HEADER.lower(),
))


class RelayError(Exception):
    pass


def send_frame(sock, lock, message: dict) -> None:
    data = json.dumps(message, separators=(",", ":")).encode("utf-8")
    if len(data) > MAX_FRAME_BYTES:
        raise RelayError("frame too large")
    with lock:
        sock.sendall(FRAME_HEADER.pack(len(data)) + data)


def recv_exact(sock, length: int, deadline=None) -> bytes:
    chunks = []
    while length:
        if deadline is not None:
            left = deadline - time.monotonic()
            if left <= 0:
                raise RelayError("deadline passed")
            sock.settimeout(left)
        chunk = sock.recv(min(length, 65536))
        if not chunk:
            raise RelayError("connection closed")
        chunks.append(chunk)
        length -= len(chunk)
    return b"".join(chunks)


def recv_frame(sock, max_bytes=MAX_FRAME_BYTES, deadline=None) -> dict:
    (length,) = FRAME_HEADER.unpack(recv_exact(sock, FRAME_HEADER.size, deadline))
    if length > max_bytes:
        raise RelayError("frame too large")
    message = json.loads(recv_exact(sock, length, deadline).decode("utf-8"))
    if not isinstance(message, dict):
        raise RelayError("frame is not an object")
    return message


class Deadline:
    """One deadline for everything before a connection is trusted (a TLS
    handshake and a hello, or a request's head and body), however slowly
    its bytes come: at the deadline the connection is shut down, which ends
    whatever read waits on it. It watches through a duplicate of the socket,
    so the descriptor it shuts down is never one reused by another
    connection."""

    def __init__(self, sock, seconds: float):
        self.lock = threading.Lock()
        self.ended = False
        self.expired = False
        self.watched = sock.dup()
        self.timer = threading.Timer(seconds, self._expire)
        self.timer.daemon = True
        self.timer.start()

    def _expire(self) -> None:
        with self.lock:
            if self.ended:
                return
            self.ended = self.expired = True
            try:
                self.watched.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
            self.watched.close()

    def finish(self) -> bool:
        """Ends the watch: False when the deadline came first."""
        self.timer.cancel()
        with self.lock:
            if not self.ended:
                self.ended = True
                self.watched.close()
            return not self.expired


def plain_answer(status: int, error: str):
    body = json.dumps({"error": error, "relay": True}).encode("utf-8")
    return status, [("Content-Type", "application/json")], body


class Backend:
    """The one connected Mac and the requests waiting for its answers."""

    def __init__(self, sock):
        self.sock = sock
        self.send_lock = threading.Lock()
        self.lock = threading.Lock()
        self.waiting = {}
        self.next_id = 0
        self.closed = threading.Event()

    def start(self) -> None:
        threading.Thread(target=self._read, name="relay-backend", daemon=True).start()

    def close(self) -> None:
        if self.closed.is_set():
            return
        self.closed.set()
        try:
            self.sock.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass
        self.sock.close()
        with self.lock:
            waiting, self.waiting = self.waiting, {}
        for slot in waiting.values():
            slot["done"].set()

    def _read(self) -> None:
        try:
            self.sock.settimeout(BACKEND_IDLE_S)
            while not self.closed.is_set():
                message = recv_frame(self.sock)
                kind = message.get("type")
                if kind == "ping":
                    send_frame(self.sock, self.send_lock, {"type": "pong"})
                elif kind == "response":
                    with self.lock:
                        slot = self.waiting.pop(message.get("id"), None)
                    if slot is not None:
                        slot["answer"] = message
                        slot["done"].set()
        except (OSError, ValueError, RelayError):
            pass
        finally:
            self.close()

    def request(self, method: str, target: str, headers, body: bytes):
        """The Mac's answer as (status, headers, body), or None."""
        slot = {"done": threading.Event(), "answer": None}
        with self.lock:
            if self.closed.is_set():
                return None
            self.next_id += 1
            request_id = self.next_id
            self.waiting[request_id] = slot
        try:
            send_frame(self.sock, self.send_lock, {
                "type": "request", "id": request_id, "method": method, "target": target,
                "headers": headers, "body": body.hex(),
            })
        except (OSError, RelayError):
            self.close()
            return None
        if not slot["done"].wait(ANSWER_TIMEOUT_S):
            with self.lock:
                self.waiting.pop(request_id, None)
            return "timeout"
        answer = slot["answer"]
        if answer is None:
            return None
        try:
            status = int(answer["status"])
            body = bytes.fromhex(answer["body"])
            headers = [(str(name), str(value)) for name, value in answer["headers"]]
        except (KeyError, TypeError, ValueError):
            return None
        if not 100 <= status <= 599 or len(body) > MAX_RESPONSE_BODY:
            return None
        return status, headers, body


class Window:
    """Counts per key in fixed one-minute windows, with a bounded key set."""

    def __init__(self, limit: int, clock=time.monotonic):
        self.limit = limit
        self.clock = clock
        self.lock = threading.Lock()
        self.counts = {}

    def allow(self, key: str) -> bool:
        with self.lock:
            now = self.clock()
            if len(self.counts) >= MAX_SOURCES and key not in self.counts:
                self.counts = {k: v for k, v in self.counts.items() if now - v[0] < 60.0}
                if len(self.counts) >= MAX_SOURCES:
                    return False
            start, count = self.counts.get(key, (now, 0))
            if now - start >= 60.0:
                start, count = now, 0
            if count >= self.limit:
                return False
            self.counts[key] = (start, count + 1)
            return True


class Relay:
    """Holds at most one authenticated backend; forwards to it."""

    def __init__(self, secret_sha256: bytes, requests_per_minute=REQUESTS_PER_MINUTE,
                 per_source=REQUESTS_PER_SOURCE_PER_MINUTE, clock=time.monotonic):
        self.secret_sha256 = secret_sha256
        self.lock = threading.Lock()
        self.backend = None
        self.overall = Window(requests_per_minute, clock)
        self.sources = Window(per_source, clock)
        self.in_flight = threading.BoundedSemaphore(MAX_IN_FLIGHT)

    def admit(self, sock, deadline: float, watch=None) -> bool:
        """The hello of a backend connection: the secret, then the welcome.
        A small hello, all of it before the deadline (and before `watch`,
        the connection's one deadline, ends it)."""
        try:
            hello = recv_frame(sock, MAX_HELLO_BYTES, deadline)
            secret = hello.get("secret")
            if (hello.get("type") != "hello" or hello.get("protocol") != PROTOCOL
                    or not isinstance(secret, str)
                    or not hmac.compare_digest(
                        hashlib.sha256(secret.encode("utf-8")).digest(), self.secret_sha256)):
                sock.close()
                return False
            backend = Backend(sock)
            sock.settimeout(max(0.1, deadline - time.monotonic()))
            send_frame(sock, backend.send_lock, {"type": "welcome", "protocol": PROTOCOL})
            # Authenticated within its deadline, or not at all.
            if watch is not None and not watch.finish():
                raise RelayError("deadline passed")
        except (OSError, ValueError, RelayError):
            sock.close()
            return False
        with self.lock:
            previous, self.backend = self.backend, backend
        # A Mac that reconnects replaces the connection it had.
        if previous is not None:
            previous.close()
        backend.start()
        return True

    def connected(self) -> bool:
        with self.lock:
            return self.backend is not None and not self.backend.closed.is_set()

    def take(self, source: str):
        """An in-flight slot for a request of `source`: (backend, None), or
        (None, the refusal)."""
        with self.lock:
            backend = self.backend
        if backend is None or backend.closed.is_set():
            return None, plain_answer(503, "backend_unavailable")
        if not self.sources.allow(source) or not self.overall.allow("all"):
            return None, plain_answer(429, "relay_busy")
        if not self.in_flight.acquire(blocking=False):
            return None, plain_answer(503, "relay_busy")
        return backend, None

    def forward(self, backend, method: str, target: str, headers, body: bytes):
        """Sends one request to `backend`, then releases its in-flight slot."""
        try:
            answer = backend.request(method, target, headers, body)
        finally:
            self.in_flight.release()
        if answer == "timeout":
            return plain_answer(504, "backend_timeout")
        if answer is None:
            return plain_answer(502, "backend_unavailable")
        return answer


class PublicHandler(http.server.BaseHTTPRequestHandler):
    """The platform's HTTP request, passed on to the Mac."""

    protocol_version = "HTTP/1.1"
    server_version = "kagiroi-relay"
    sys_version = ""
    timeout = PUBLIC_SOCKET_TIMEOUT_S

    def log_message(self, format, *args):  # noqa: A002 - BaseHTTPRequestHandler's name
        # Nothing about a request is written anywhere.
        pass

    def setup(self):
        super().setup()
        # The head and the body within one deadline from the connection.
        self.deadline = Deadline(self.connection, REQUEST_DEADLINE_S)

    def finish(self):
        try:
            super().finish()
        finally:
            self.deadline.finish()

    def _answer(self, status: int, headers, body: bytes) -> None:
        self.send_response(status)
        for name, value in headers:
            if name.lower() not in NOT_FORWARDED:
                self.send_header(name, value)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(body)
        self.close_connection = True

    def _source(self) -> str:
        header = self.server.client_ip_header
        if header:
            # The platform's terminator appends the address it saw last.
            value = (self.headers.get(header) or "").split(",")[-1].strip()
            if value and len(value) <= 64 and all(c.isalnum() or c in ".:-" for c in value):
                return value
        return self.client_address[0]

    def _forward(self) -> None:
        if self.command not in FORWARDED_METHODS:
            self._answer(*plain_answer(405, "method_not_allowed"))
            return
        if self.headers.get("Transfer-Encoding") is not None:
            self._answer(*plain_answer(411, "content_length_required"))
            return
        try:
            length = int(self.headers.get("Content-Length") or "0")
        except ValueError:
            length = -1
        if length < 0:
            self._answer(*plain_answer(400, "bad_content_length"))
            return
        if length > MAX_REQUEST_BODY:
            self._answer(*plain_answer(413, "request_too_large"))
            return
        source = self._source()
        # The windows and the in-flight slot come before a byte of the body.
        backend, refused = self.server.relay.take(source)
        if refused is not None:
            self._answer(*refused)
            return
        try:
            body = self.rfile.read(length) if length else b""
        except OSError:
            body = None
        # The whole request came within its deadline, or it is dropped.
        if not self.deadline.finish() or body is None or len(body) != length:
            self.server.relay.in_flight.release()
            self.close_connection = True
            return
        headers = [(name, value) for name, value in self.headers.items()
                   if name.lower() not in NOT_FORWARDED]
        headers.append((SOURCE_HEADER, source))
        self._answer(*self.server.relay.forward(backend, self.command, self.path, headers, body))

    do_GET = _forward
    do_POST = _forward
    do_PUT = _forward
    do_DELETE = _forward
    do_PATCH = _forward
    do_OPTIONS = _forward


class PublicServer(http.server.ThreadingHTTPServer):
    """At most `MAX_PUBLIC_CONNECTIONS` connections at once; more are closed."""

    daemon_threads = True

    def __init__(self, address, relay: Relay, client_ip_header=None):
        super().__init__(address, PublicHandler)
        self.relay = relay
        self.client_ip_header = client_ip_header
        self.slots = threading.BoundedSemaphore(MAX_PUBLIC_CONNECTIONS)

    def process_request(self, request, client_address):
        if not self.slots.acquire(blocking=False):
            try:
                request.sendall(b"HTTP/1.1 503 Service Unavailable\r\n"
                                b"Content-Length: 0\r\nConnection: close\r\n\r\n")
            except OSError:
                pass
            self.shutdown_request(request)
            return
        try:
            super().process_request(request, client_address)
        except Exception:
            self.slots.release()
            raise

    def process_request_thread(self, request, client_address):
        try:
            super().process_request_thread(request, client_address)
        finally:
            self.slots.release()

    def handle_error(self, request, client_address):
        # Nothing about a request is written anywhere, a failed one included.
        pass


class BackendListener:
    """Accepts the Mac's outbound connection (TLS unless testing): at most
    `MAX_PENDING_BACKENDS` unauthenticated at once, each with one deadline
    for its TLS handshake and its hello."""

    def __init__(self, address, relay: Relay, context=None):
        self.relay = relay
        self.context = context
        self.sock = socket.create_server(address)
        self.address = self.sock.getsockname()
        self.stopped = threading.Event()
        self.pending = threading.BoundedSemaphore(MAX_PENDING_BACKENDS)

    def serve_forever(self) -> None:
        self.sock.settimeout(0.5)
        while not self.stopped.is_set():
            try:
                connection, _ = self.sock.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            if not self.pending.acquire(blocking=False):
                connection.close()
                continue
            threading.Thread(target=self._admit, args=(connection,), daemon=True).start()

    def _admit(self, connection) -> None:
        deadline = time.monotonic() + HELLO_DEADLINE_S
        try:
            watch = Deadline(connection, HELLO_DEADLINE_S)
        except OSError:
            connection.close()
            self.pending.release()
            return
        try:
            if self.context is not None:
                connection.settimeout(HELLO_DEADLINE_S)
                connection = self.context.wrap_socket(connection, server_side=True)
            self.relay.admit(connection, deadline, watch)
        except (OSError, ssl.SSLError):
            connection.close()
        finally:
            watch.finish()
            self.pending.release()

    def stop(self) -> None:
        self.stopped.set()
        self.sock.close()


def loopback(host: str) -> bool:
    return host in ("127.0.0.1", "::1", "localhost")


def read_secret_sha256(path: str) -> bytes:
    with open(path, "r", encoding="ascii") as handle:
        text = handle.read().strip()
    if len(text) != 64 or any(character not in "0123456789abcdef" for character in text):
        raise SystemExit("the backend secret's SHA-256 must be 64 lower-case hex characters")
    return bytes.fromhex(text)


def parser() -> argparse.ArgumentParser:
    top = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    top.add_argument("--public-host", default="127.0.0.1")
    top.add_argument("--public-port", type=int, required=True)
    top.add_argument("--backend-host", default="127.0.0.1",
                     help="the one interface the Mac connects to (never 0.0.0.0)")
    top.add_argument("--backend-port", type=int, required=True)
    top.add_argument("--backend-secret-sha256-file", required=True,
                     help="the SHA-256 (hex) of the secret the Mac presents; never the secret")
    top.add_argument("--tls-cert", help="the relay's certificate the Mac pins (PEM)")
    top.add_argument("--tls-key", help="its private key (PEM)")
    top.add_argument("--client-ip-header",
                     help="the header the platform's terminator sets to the client address")
    top.add_argument("--plaintext-for-tests", action="store_true",
                     help="no TLS on the backend port; loopback only")
    top.add_argument("--requests-per-minute", type=int, default=REQUESTS_PER_MINUTE)
    return top


def backend_tls_context(cert_path: str, key_path: str):
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    # Both standalone relay programs enforce the same TLS 1.3 backend profile.
    context.minimum_version = ssl.TLSVersion.TLSv1_3
    try:
        context.set_groups("MLKEM1024")
        context.set_server_sigalgs("mldsa87")
    except (AttributeError, ValueError, ssl.SSLError) as error:
        raise RelayError("backend TLS requires MLKEM1024 and ML-DSA-87 support") from error
    context.load_cert_chain(cert_path, key_path)
    return context


def main(argv=None) -> int:
    args = parser().parse_args(argv)
    secret_sha256 = read_secret_sha256(args.backend_secret_sha256_file)
    if args.backend_host in ("0.0.0.0", "::", ""):
        raise SystemExit("--backend-host names one interface, never every one")
    if args.plaintext_for_tests:
        if not loopback(args.backend_host):
            raise SystemExit("--plaintext-for-tests keeps the backend port on the loopback")
        context = None
    else:
        if not args.tls_cert or not args.tls_key:
            raise SystemExit("--tls-cert and --tls-key are required (or --plaintext-for-tests)")
        try:
            context = backend_tls_context(args.tls_cert, args.tls_key)
        except RelayError as error:
            raise SystemExit(str(error)) from error
    relay = Relay(secret_sha256, requests_per_minute=args.requests_per_minute)
    backend = BackendListener((args.backend_host, args.backend_port), relay, context)
    public = PublicServer((args.public_host, args.public_port), relay, args.client_ip_header)
    threading.Thread(target=backend.serve_forever, name="relay-backend-accept",
                     daemon=True).start()
    print(json.dumps({"schema": "kagiroi.resident_relay.started.v1",
                      "public": list(public.server_address)[:2],
                      "backend": list(backend.address)[:2],
                      "tls": context is not None}), file=sys.stderr, flush=True)
    try:
        public.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        backend.stop()
        public.server_close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
