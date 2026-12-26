#!/usr/bin/env python3
"""The Mac side of the Kagiroi resident relay (Issue #448, part 2).

It connects outbound to the relay's backend port over TLS, accepts only the
relay certificate the owner pinned (the PEM file the owner made for the
relay), and presents the backend secret from a private file. Then each
request the relay sends is forwarded to this Mac's loopback resident
listener (http://127.0.0.1:<port>) and its answer is sent back unchanged.

It holds no Kagiroi credential and makes none: it passes requests whose
tokens Kagiroi checks. It forwards only the resident entrance's paths
(the OAuth endpoints and their metadata, /mcp, /resident/v1/...), never the
owner's API, which listens on another port anyway. It writes no file and
logs nothing about a request.

The source the relay names for a request (`Kagiroi-Relay-Source`) is passed
on with a proof (`Kagiroi-Relay-Proof`): HMAC-SHA256 of the source under a
key derived from the backend secret, which the relay's public side does not
hold (it has only the secret's SHA-256). Kagiroi, started with
`--resident-relay-secret-file` naming the same file, counts the header for
its per-source windows only with a valid proof; a proof header that came in
from outside is dropped here.

Backend TLS requires Python 3.15+ with MLKEM1024 and ML-DSA-87 support.

  relay_client.py --relay-host relay.example.net --relay-port 8443 \\
      --relay-cert relay-cert.pem --secret-file ~/.kagiroi-relay/backend-secret \\
      --local-port 12082
"""

from __future__ import annotations

import argparse
import hashlib
import hmac
import http.client
import json
import os
import socket
import ssl
import stat
import struct
import sys
import threading
import time

PROTOCOL = "kagiroi.resident_relay.v1"
FRAME_HEADER = struct.Struct(">I")
MAX_FRAME_BYTES = 16 * 1024 * 1024
MAX_RESPONSE_BODY = 8 * 1024 * 1024
LOCAL_TIMEOUT_S = 60.0
PING_EVERY_S = 25.0
SILENCE_LIMIT_S = 60.0
RECONNECT_AFTER_S = 5.0
MAX_WORKERS = 16
FORWARDED_PREFIXES = ("/.well-known/", "/oauth/", "/resident/v1/")
FORWARDED_EXACT = ("/mcp",)
SOURCE_HEADER = "Kagiroi-Relay-Source"
PROOF_HEADER = "Kagiroi-Relay-Proof"
NOT_FORWARDED = frozenset((
    "connection", "keep-alive", "proxy-authenticate", "proxy-authorization",
    "proxy-connection", "te", "trailer", "transfer-encoding", "upgrade", "host",
    "content-length", PROOF_HEADER.lower(),
))


def proof_key(secret: str) -> bytes:
    """The key of the source proofs: from the secret itself, never from its
    SHA-256 (all the relay's public side holds)."""
    return hashlib.sha256(b"kagiroi.resident.relay_proof_key.v1\0" + secret.encode("ascii")).digest()


def source_proof(key: bytes, source: str) -> str:
    """What Kagiroi checks `Kagiroi-Relay-Source: <source>` against."""
    return hmac.new(key, b"kagiroi.resident.relay_source.v1\0" + source.encode("ascii"),
                    hashlib.sha256).hexdigest()


class RelayError(Exception):
    pass


def send_frame(sock, lock, message: dict) -> None:
    data = json.dumps(message, separators=(",", ":")).encode("utf-8")
    if len(data) > MAX_FRAME_BYTES:
        raise RelayError("frame too large")
    with lock:
        sock.sendall(FRAME_HEADER.pack(len(data)) + data)


def recv_exact(sock, length: int) -> bytes:
    chunks = []
    while length:
        chunk = sock.recv(min(length, 65536))
        if not chunk:
            raise RelayError("connection closed")
        chunks.append(chunk)
        length -= len(chunk)
    return b"".join(chunks)


def recv_frame(sock) -> dict:
    (length,) = FRAME_HEADER.unpack(recv_exact(sock, FRAME_HEADER.size))
    if length > MAX_FRAME_BYTES:
        raise RelayError("frame too large")
    message = json.loads(recv_exact(sock, length).decode("utf-8"))
    if not isinstance(message, dict):
        raise RelayError("frame is not an object")
    return message


def forwarded(target: str) -> bool:
    path = target.split("?", 1)[0]
    return path in FORWARDED_EXACT or path.startswith(FORWARDED_PREFIXES)


def read_secret(path: str) -> str:
    """The backend secret: a private file of this user, 32 characters or more."""
    flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_CLOEXEC", 0)
    descriptor = os.open(path, flags)
    with os.fdopen(descriptor, "r", encoding="ascii") as handle:
        info = os.fstat(handle.fileno())
        if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.geteuid()
                or info.st_mode & 0o077):
            raise RelayError("the secret file must be a private file of this user (mode 0600)")
        secret = handle.read(4096).strip()
    if len(secret) < 32 or not secret.isprintable() or " " in secret:
        raise RelayError("the backend secret must be 32 or more visible characters")
    return secret


def pinned_context(cert_path: str):
    """A TLS client context that accepts the pinned certificate only."""
    with open(cert_path, "r", encoding="ascii") as handle:
        pem = handle.read()
    pinned = hashlib.sha256(ssl.PEM_cert_to_DER_cert(pem)).digest()
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    # Both standalone relay programs enforce the same TLS 1.3 backend profile.
    context.minimum_version = ssl.TLSVersion.TLSv1_3
    try:
        context.set_groups("MLKEM1024")
        context.set_server_sigalgs("mldsa87")
    except (AttributeError, ValueError, ssl.SSLError) as error:
        raise RelayError("backend TLS requires MLKEM1024 and ML-DSA-87 support") from error
    # The pinned certificate is its own trust anchor; the name is not what
    # is checked, its exact bytes are (below).
    context.check_hostname = False
    context.verify_mode = ssl.CERT_REQUIRED
    context.load_verify_locations(cadata=pem)
    return context, pinned


class Client:
    def __init__(self, relay_host: str, relay_port: int, secret: str, local_port: int,
                 tls=None):
        self.relay = (relay_host, relay_port)
        self.secret = secret
        self.proof_key = proof_key(secret)
        self.local_port = local_port
        self.tls = tls
        self.stopped = threading.Event()
        self.workers = threading.BoundedSemaphore(MAX_WORKERS)

    def connect(self):
        raw = socket.create_connection(self.relay, timeout=10)
        sock = raw
        try:
            if self.tls is not None:
                context, pinned = self.tls
                sock = context.wrap_socket(raw, server_hostname=self.relay[0])
                presented = sock.getpeercert(binary_form=True) or b""
                if hashlib.sha256(presented).digest() != pinned:
                    raise RelayError("the relay presented another certificate than the pinned one")
            lock = threading.Lock()
            send_frame(sock, lock, {"type": "hello", "protocol": PROTOCOL, "secret": self.secret})
            sock.settimeout(10)
            welcome = recv_frame(sock)
            if welcome.get("type") != "welcome" or welcome.get("protocol") != PROTOCOL:
                raise RelayError("the relay did not accept this Mac")
        except BaseException:
            sock.close()
            raw.close()
            raise
        return sock, lock

    def local(self, request: dict) -> dict:
        """One request on the loopback resident listener; its answer as a frame."""
        answer = {"type": "response", "id": request.get("id")}
        target = request.get("target")
        method = request.get("method")
        if (not isinstance(target, str) or not target.startswith("/")
                or method not in ("GET", "POST") or not forwarded(target)):
            body = json.dumps({"error": "not_forwarded", "relay": True}).encode("utf-8")
            answer.update(status=404, headers=[["Content-Type", "application/json"]],
                          body=body.hex())
            return answer
        try:
            body = bytes.fromhex(request.get("body") or "")
            headers = {str(name): str(value) for name, value in request.get("headers") or []
                       if str(name).lower() not in NOT_FORWARDED}
            # The source the relay names, proved for Kagiroi's windows.
            sources = [value for name, value in headers.items()
                       if name.lower() == SOURCE_HEADER.lower()]
            if len(sources) == 1 and sources[0].isascii():
                headers[PROOF_HEADER] = source_proof(self.proof_key, sources[0])
            connection = http.client.HTTPConnection("127.0.0.1", self.local_port,
                                                    timeout=LOCAL_TIMEOUT_S)
            try:
                connection.request(method, target, body=body if method == "POST" else None,
                                   headers=headers)
                reply = connection.getresponse()
                data = reply.read(MAX_RESPONSE_BODY + 1)
                if len(data) > MAX_RESPONSE_BODY:
                    raise RelayError("answer too large")
                answer.update(
                    status=reply.status,
                    headers=[[name, value] for name, value in reply.getheaders()
                             if name.lower() not in NOT_FORWARDED],
                    body=data.hex(),
                )
            finally:
                connection.close()
        except (OSError, ValueError, RelayError, http.client.HTTPException):
            body = json.dumps({"error": "kagiroi_unreachable", "relay": True}).encode("utf-8")
            answer.update(status=502, headers=[["Content-Type", "application/json"]],
                          body=body.hex())
        return answer

    def _serve(self, sock, lock, request: dict) -> None:
        try:
            send_frame(sock, lock, self.local(request))
        except (OSError, RelayError):
            pass
        finally:
            self.workers.release()

    def run_once(self) -> None:
        """One connection: requests until it ends or goes silent."""
        sock, lock = self.connect()
        heard = time.monotonic()
        sock.settimeout(PING_EVERY_S)
        try:
            while not self.stopped.is_set():
                try:
                    message = recv_frame(sock)
                except socket.timeout:
                    if time.monotonic() - heard >= SILENCE_LIMIT_S:
                        raise RelayError("the relay went silent")
                    send_frame(sock, lock, {"type": "ping"})
                    continue
                heard = time.monotonic()
                if message.get("type") == "request":
                    if not self.workers.acquire(blocking=False):
                        busy = json.dumps({"error": "mac_busy", "relay": True}).encode("utf-8")
                        send_frame(sock, lock, {
                            "type": "response", "id": message.get("id"), "status": 503,
                            "headers": [["Content-Type", "application/json"]],
                            "body": busy.hex()})
                        continue
                    threading.Thread(target=self._serve, args=(sock, lock, message),
                                     daemon=True).start()
        finally:
            sock.close()

    def run(self) -> None:
        while not self.stopped.is_set():
            try:
                self.run_once()
            except (OSError, ValueError, RelayError, ssl.SSLError) as error:
                print(json.dumps({"schema": "kagiroi.resident_relay_client.reconnect.v1",
                                  "reason": type(error).__name__}), file=sys.stderr, flush=True)
            self.stopped.wait(RECONNECT_AFTER_S)


def loopback(host: str) -> bool:
    return host in ("127.0.0.1", "::1", "localhost")


def parser() -> argparse.ArgumentParser:
    top = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    top.add_argument("--relay-host", required=True)
    top.add_argument("--relay-port", type=int, required=True)
    top.add_argument("--relay-cert", help="the relay's certificate the owner made (PEM), pinned")
    top.add_argument("--secret-file", required=True,
                     help="the backend secret, a private file (mode 0600) the owner made")
    top.add_argument("--local-port", type=int, required=True,
                     help="the port of Kagiroi's resident listener on 127.0.0.1")
    top.add_argument("--plaintext-for-tests", action="store_true",
                     help="no TLS to a relay on the loopback (tests only)")
    return top


def main(argv=None) -> int:
    args = parser().parse_args(argv)
    if args.plaintext_for_tests:
        if not loopback(args.relay_host):
            raise SystemExit("--plaintext-for-tests is for a relay on the loopback only")
        tls = None
    elif not args.relay_cert:
        raise SystemExit("--relay-cert is required (or --plaintext-for-tests)")
    else:
        try:
            tls = pinned_context(args.relay_cert)
        except RelayError as error:
            raise SystemExit(str(error)) from error
    try:
        secret = read_secret(args.secret_file)
    except (OSError, RelayError) as error:
        raise SystemExit(str(error))
    client = Client(args.relay_host, args.relay_port, secret, args.local_port, tls)
    try:
        client.run()
    except KeyboardInterrupt:
        client.stopped.set()
    return 0


if __name__ == "__main__":
    sys.exit(main())
