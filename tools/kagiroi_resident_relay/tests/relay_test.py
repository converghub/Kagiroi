#!/usr/bin/env python3
"""Regression tests of the resident relay (Issue #448, part 2; A38).

Standard library only. Run with
`python3 -I -S tools/kagiroi_resident_relay/tests/relay_test.py`.
Both ends run on 127.0.0.1 without TLS (one test makes a throwaway
certificate with a PQ-capable openssl when it is there). A fake resident
listener stands in for Kagiroi and records what reaches it.
"""

from __future__ import annotations

import contextlib
import hashlib
import http.client
import http.server
import importlib.util
import json
import os
import shutil
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from unittest.mock import patch

sys.dont_write_bytecode = True

RELAY_DIR = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SECRET = "relay-test-secret-0123456789-abcdefghijklmnop"
SECRET_SHA256 = hashlib.sha256(SECRET.encode("ascii")).digest()
TOKEN = "kra_relay-test-token-must-never-be-logged"
# How often a fixture server looks for its stop request; the default of half a
# second was most of the time these cases took.
STOP_POLL = 0.01


def load(name):
    spec = importlib.util.spec_from_file_location(
        "kagiroi_" + name, os.path.join(RELAY_DIR, name + ".py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


relay_server = load("relay_server")
relay_client = load("relay_client")
# Quick pings so that a test's Mac notices a closed relay at once.
relay_client.PING_EVERY_S = 0.2
relay_client.SILENCE_LIMIT_S = 5.0


def wait_until(predicate, timeout=5.0):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if predicate():
            return True
        time.sleep(0.02)
    return False


class FakeEntrance(http.server.BaseHTTPRequestHandler):
    """Kagiroi's resident listener, as far as the relay can tell."""

    protocol_version = "HTTP/1.1"

    def log_message(self, format, *args):  # noqa: A002
        pass

    def _record(self):
        length = int(self.headers.get("Content-Length") or "0")
        body = self.rfile.read(length) if length else b""
        self.server.records.append({
            "method": self.command, "target": self.path,
            "headers": {name.lower(): value for name, value in self.headers.items()},
            "body": body,
        })
        if self.path == "/oauth/token":
            status, answer = 400, {"error": "invalid_grant"}
        else:
            status, answer = 200, {"seen": self.path, "bytes": len(body)}
        data = json.dumps(answer, separators=(",", ":")).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("X-Kagiroi-Test", "passed-through")
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(data)
        self.close_connection = True

    do_GET = _record
    do_POST = _record


class Ends:
    """A relay, a fake Kagiroi and (once connected) a Mac, on the loopback."""

    def __init__(self, requests_per_minute=600, context=None, per_source=600):
        self.fake = http.server.ThreadingHTTPServer(("127.0.0.1", 0), FakeEntrance)
        self.fake.records = []
        self.relay = relay_server.Relay(SECRET_SHA256, requests_per_minute=requests_per_minute,
                                        per_source=per_source)
        self.backend = relay_server.BackendListener(("127.0.0.1", 0), self.relay, context)
        self.public = relay_server.PublicServer(("127.0.0.1", 0), self.relay)
        self.threads = [
            threading.Thread(target=self.fake.serve_forever, args=(STOP_POLL,), daemon=True),
            threading.Thread(target=self.backend.serve_forever, daemon=True),
            threading.Thread(target=self.public.serve_forever, args=(STOP_POLL,), daemon=True),
        ]
        for thread in self.threads:
            thread.start()
        self.macs = []

    def mac(self, secret=SECRET, tls=None):
        mac = relay_client.Client("127.0.0.1", self.backend.address[1], secret,
                                  self.fake.server_address[1], tls)
        failure = {}

        def run():
            try:
                mac.run_once()
            except Exception as error:  # noqa: BLE001 - the test reads it
                failure["error"] = error

        thread = threading.Thread(target=run, daemon=True)
        thread.start()
        self.macs.append((mac, thread))
        return mac, thread, failure

    def request(self, method, target, headers=(), body=b""):
        connection = http.client.HTTPConnection("127.0.0.1", self.public.server_address[1],
                                                timeout=10)
        try:
            connection.request(method, target, body=body or None, headers=dict(headers))
            reply = connection.getresponse()
            return reply.status, dict(reply.getheaders()), reply.read()
        finally:
            connection.close()

    def close(self):
        for mac, _ in self.macs:
            mac.stopped.set()
        with self.relay.lock:
            backend = self.relay.backend
        if backend is not None:
            backend.close()
        for mac, thread in self.macs:
            thread.join(5)
        self.public.shutdown()
        self.public.server_close()
        self.backend.stop()
        self.fake.shutdown()
        self.fake.server_close()


class RelayTest(unittest.TestCase):
    def setUp(self):
        self.ends = Ends()

    def tearDown(self):
        self.ends.close()

    def connected(self):
        mac, thread, failure = self.ends.mac()
        self.assertTrue(wait_until(self.ends.relay.connected), failure)
        return mac

    def test_without_a_mac_every_request_is_503_and_nothing_answers_oauth(self):
        # A38: the relay alone has no endpoint that makes a token and no key.
        for method, target in [("POST", "/oauth/token"), ("POST", "/oauth/register"),
                               ("POST", "/mcp"), ("GET", "/oauth/authorize?client_id=x"),
                               ("GET", "/.well-known/oauth-authorization-server"),
                               ("POST", "/resident/v1/operations")]:
            status, _, body = self.ends.request(
                method, target, {"Authorization": "Bearer " + TOKEN}, b"{}")
            self.assertEqual(status, 503, target)
            self.assertEqual(json.loads(body)["error"], "backend_unavailable")
        self.assertEqual(self.ends.fake.records, [])

    def test_a_wrong_secret_never_becomes_the_backend(self):
        _, thread, failure = self.ends.mac(secret="another-secret-0123456789-abcdefghij")
        thread.join(5)
        self.assertIsInstance(failure.get("error"), (relay_client.RelayError, OSError))
        self.assertFalse(self.ends.relay.connected())
        status, _, _ = self.ends.request("POST", "/mcp", {}, b"{}")
        self.assertEqual(status, 503)

    def test_an_unauthenticated_backend_gets_a_small_hello_and_one_deadline(self):
        address = ("127.0.0.1", self.ends.backend.address[1])
        # Too large a hello is refused at once, one that stays short at the deadline.
        for length, deadline in ((relay_server.MAX_HELLO_BYTES + 1, 60), (64, 0.2)):
            with self.subTest(length=length), \
                    patch.object(relay_server, "HELLO_DEADLINE_S", deadline), \
                    socket.create_connection(address) as peer:
                peer.settimeout(5)
                peer.sendall(relay_server.FRAME_HEADER.pack(length))
                self.assertEqual(peer.recv(1), b"")
        self.assertFalse(self.ends.relay.connected())

    def test_requests_and_answers_pass_unchanged(self):
        self.connected()
        body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "ping"}).encode("utf-8")
        status, headers, answer = self.ends.request("POST", "/mcp", {
            "Authorization": "Bearer " + TOKEN, "Content-Type": "application/json",
            "X-Forwarded-For": "203.0.113.9", "MCP-Protocol-Version": "2025-06-18",
            "Kagiroi-Relay-Source": "198.51.100.7", "Kagiroi-Relay-Proof": "f" * 64,
        }, body)
        self.assertEqual(status, 200)
        self.assertEqual(json.loads(answer), {"seen": "/mcp", "bytes": len(body)})
        self.assertEqual(headers.get("X-Kagiroi-Test"), "passed-through")
        (record,) = self.ends.fake.records
        self.assertEqual((record["method"], record["target"], record["body"]),
                         ("POST", "/mcp", body))
        self.assertEqual(record["headers"]["authorization"], "Bearer " + TOKEN)
        self.assertEqual(record["headers"]["mcp-protocol-version"], "2025-06-18")
        self.assertNotIn("x-forwarded-for", record["headers"])
        # The source is the relay's own observation, never the client's claim,
        # and the Mac proves it with a key of the secret (a proof that came
        # from outside is dropped).
        self.assertEqual(record["headers"]["kagiroi-relay-source"], "127.0.0.1")
        self.assertEqual(record["headers"]["kagiroi-relay-proof"],
                         relay_client.source_proof(relay_client.proof_key(SECRET), "127.0.0.1"))
        self.assertTrue(record["headers"]["host"].startswith("127.0.0.1:"))
        # Kagiroi's refusal comes back as it is: the relay answers nothing.
        status, _, answer = self.ends.request(
            "POST", "/oauth/token", {"Content-Type": "application/x-www-form-urlencoded"},
            b"grant_type=authorization_code&code=x")
        self.assertEqual((status, json.loads(answer)), (400, {"error": "invalid_grant"}))
        status, _, _ = self.ends.request("GET", "/oauth/authorize?client_id=kcl-1&state=a%20b")
        self.assertEqual(status, 200)
        self.assertEqual(self.ends.fake.records[-1]["target"],
                         "/oauth/authorize?client_id=kcl-1&state=a%20b")

    def test_the_mac_forwards_only_the_resident_entrance(self):
        self.connected()
        for target in ["/owner/admissions", "/tasks", "/", "/mcpx"]:
            status, _, answer = self.ends.request("GET", target)
            self.assertEqual(status, 404, target)
            self.assertEqual(json.loads(answer)["error"], "not_forwarded")
        self.assertEqual(self.ends.fake.records, [])

    def test_oversized_requests_and_other_methods_are_refused_before_forwarding(self):
        self.connected()
        # Refused on its Content-Length, before a byte of the body is read.
        with socket.create_connection(("127.0.0.1", self.ends.public.server_address[1])) as raw:
            raw.sendall(("POST /mcp HTTP/1.1\r\nHost: relay\r\nContent-Length: %d\r\n\r\n"
                         % (relay_server.MAX_REQUEST_BODY + 1)).encode("ascii"))
            raw.settimeout(10)
            self.assertTrue(raw.recv(64).startswith(b"HTTP/1.1 413"))
        status, _, _ = self.ends.request("DELETE", "/mcp")
        self.assertEqual(status, 405)
        self.assertEqual(self.ends.fake.records, [])


class ProofTest(unittest.TestCase):
    def test_a_source_proof_is_the_vector_kagiroi_checks(self):
        # The same vector as apps/codex_app_server/src/resident_oauth.rs.
        key = relay_client.proof_key(SECRET)
        self.assertEqual(relay_client.source_proof(key, "198.51.100.7"),
                         "15838f725e1e0300bdab8fe4498cc9c6acbb5cb1002dc72524dfe1d425252303")
        # The relay's public side holds the secret's SHA-256 only: not the key.
        self.assertNotEqual(key, SECRET_SHA256)


def trickle(sock, data: bytes, every: float, for_s: float) -> bool:
    """Sends `data` a byte at a time; True when the far end closed first."""
    started = time.monotonic()
    try:
        for byte in data:
            if time.monotonic() - started > for_s:
                return False
            sock.sendall(bytes([byte]))
            time.sleep(every)
    except OSError:
        return True
    sock.settimeout(for_s)
    try:
        return sock.recv(1) == b""
    except ConnectionResetError:
        return True
    except socket.timeout:
        return False


class DeadlineTest(unittest.TestCase):
    """One deadline for a request's head and body, and for a backend's TLS
    handshake and hello, however slowly the bytes come (each comes well
    inside the per-read timeout)."""

    def setUp(self):
        self.saved = (relay_server.REQUEST_DEADLINE_S, relay_server.HELLO_DEADLINE_S)
        relay_server.REQUEST_DEADLINE_S = 0.3
        relay_server.HELLO_DEADLINE_S = 0.3

    def tearDown(self):
        relay_server.REQUEST_DEADLINE_S, relay_server.HELLO_DEADLINE_S = self.saved

    def test_a_slow_head_is_closed_and_frees_its_connection_slot(self):
        bound = relay_server.MAX_PUBLIC_CONNECTIONS
        relay_server.MAX_PUBLIC_CONNECTIONS = 1
        try:
            ends = Ends()
        finally:
            relay_server.MAX_PUBLIC_CONNECTIONS = bound
        try:
            ends.mac()
            self.assertTrue(wait_until(ends.relay.connected))
            port = ends.public.server_address[1]
            with socket.create_connection(("127.0.0.1", port)) as slow:
                started = time.monotonic()
                # The one slot is taken: the next connection is turned away.
                with socket.create_connection(("127.0.0.1", port)) as second:
                    second.settimeout(10)
                    self.assertTrue(second.recv(64).startswith(b"HTTP/1.1 503"))
                closed = trickle(slow, b"GET /mcp HTTP/1.1\r\nHost: relay\r\nX-Slow: "
                                 + b"a" * 200, every=0.05, for_s=5)
                self.assertTrue(closed)
                self.assertLess(time.monotonic() - started, 3)
            # The one connection slot is free again.
            self.assertTrue(wait_until(lambda: ends.request("GET", "/mcp")[0] == 200))
            self.assertEqual([record["target"] for record in ends.fake.records], ["/mcp"])
        finally:
            ends.close()

    def test_a_slow_body_is_closed_and_frees_its_in_flight_slot(self):
        ends = Ends()
        try:
            ends.mac()
            self.assertTrue(wait_until(ends.relay.connected))
            port = ends.public.server_address[1]
            with socket.create_connection(("127.0.0.1", port)) as slow:
                slow.sendall(b"POST /mcp HTTP/1.1\r\nHost: relay\r\nContent-Length: 200\r\n\r\n")
                started = time.monotonic()
                self.assertTrue(trickle(slow, b"x" * 200, every=0.05, for_s=5))
                self.assertLess(time.monotonic() - started, 3)
            # Every in-flight slot is back, and nothing reached Kagiroi.
            self.assertTrue(wait_until(lambda: ends.relay.in_flight._value
                                       == relay_server.MAX_IN_FLIGHT))
            self.assertEqual(ends.fake.records, [])
        finally:
            ends.close()

    @unittest.skipUnless(hasattr(ssl.SSLContext, "set_server_sigalgs"), "needs Python PQ TLS APIs")
    def test_a_slow_tls_handshake_is_closed_at_the_hello_deadline(self):
        directory = tempfile.mkdtemp()
        try:
            cert, key = TlsTest.certificate(None, directory, "relay")
            context = relay_server.backend_tls_context(cert, key)
            ends = Ends(context=context)
            try:
                with socket.create_connection(("127.0.0.1", ends.backend.address[1])) as slow:
                    started = time.monotonic()
                    # A TLS record header and a handshake that never completes.
                    closed = trickle(slow, b"\x16\x03\x01\x00\xc8" + b"\x01" * 200,
                                     every=0.05, for_s=5)
                    self.assertTrue(closed)
                    self.assertLess(time.monotonic() - started, 3)
                # Its pending slot is back: a Mac can still connect.
                self.assertTrue(wait_until(lambda: ends.backend.pending._value
                                           == relay_server.MAX_PENDING_BACKENDS))
                self.assertFalse(ends.relay.connected())
            finally:
                ends.close()
        finally:
            shutil.rmtree(directory)


class LimitTest(unittest.TestCase):
    def test_the_relay_counts_requests_per_minute_overall_and_per_source(self):
        for ends in (Ends(requests_per_minute=2), Ends(per_source=2)):
            try:
                ends.mac()
                self.assertTrue(wait_until(ends.relay.connected))
                statuses = [ends.request("GET", "/mcp")[0] for _ in range(3)]
                self.assertEqual(statuses, [200, 200, 429])
            finally:
                ends.close()

class SecretAndArgumentTest(unittest.TestCase):
    def test_the_secret_file_must_be_private_and_long(self):
        directory = tempfile.mkdtemp()
        try:
            path = os.path.join(directory, "secret")
            with open(path, "w", encoding="ascii") as handle:
                handle.write(SECRET + "\n")
            os.chmod(path, 0o644)
            with self.assertRaises(relay_client.RelayError):
                relay_client.read_secret(path)
            os.chmod(path, 0o600)
            self.assertEqual(relay_client.read_secret(path), SECRET)
            with open(path, "w", encoding="ascii") as handle:
                handle.write("short")
            with self.assertRaises(relay_client.RelayError):
                relay_client.read_secret(path)
        finally:
            shutil.rmtree(directory)

    def test_plaintext_is_for_the_loopback_only(self):
        with self.assertRaises(SystemExit):
            relay_client.main(["--relay-host", "relay.example.net", "--relay-port", "1",
                               "--secret-file", "/nonexistent", "--local-port", "1",
                               "--plaintext-for-tests"])
        with self.assertRaises(SystemExit):
            relay_client.main(["--relay-host", "relay.example.net", "--relay-port", "1",
                               "--secret-file", "/nonexistent", "--local-port", "1"])
        directory = tempfile.mkdtemp()
        try:
            digest = os.path.join(directory, "secret.sha256")
            with open(digest, "w", encoding="ascii") as handle:
                handle.write(SECRET_SHA256.hex())
            with self.assertRaises(SystemExit):
                relay_server.main(["--public-port", "0", "--backend-port", "0",
                                   "--backend-host", "0.0.0.0", "--plaintext-for-tests",
                                   "--backend-secret-sha256-file", digest])
            with self.assertRaises(SystemExit):
                relay_server.main(["--public-port", "0", "--backend-port", "0",
                                   "--backend-secret-sha256-file", digest])
            # The backend port names one interface, never every one.
            with self.assertRaises(SystemExit):
                relay_server.main(["--public-port", "0", "--backend-port", "0",
                                   "--backend-host", "0.0.0.0", "--tls-cert", digest,
                                   "--tls-key", digest, "--backend-secret-sha256-file", digest])
        finally:
            shutil.rmtree(directory)


class ProcessTest(unittest.TestCase):
    def test_the_relay_process_writes_no_file_and_logs_no_request(self):
        state = tempfile.mkdtemp()
        work = tempfile.mkdtemp()
        fake = http.server.ThreadingHTTPServer(("127.0.0.1", 0), FakeEntrance)
        fake.records = []
        threading.Thread(target=fake.serve_forever, args=(STOP_POLL,), daemon=True).start()
        process = None
        try:
            digest = os.path.join(state, "secret.sha256")
            with open(digest, "w", encoding="ascii") as handle:
                handle.write(SECRET_SHA256.hex())
            process = subprocess.Popen(
                [sys.executable, "-I", "-S", os.path.join(RELAY_DIR, "relay_server.py"),
                 "--public-port", "0", "--backend-port", "0", "--plaintext-for-tests",
                 "--backend-secret-sha256-file", digest],
                cwd=work, env={"HOME": work, "PATH": "/usr/bin:/bin"},
                stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            started = json.loads(process.stderr.readline())
            mac = relay_client.Client("127.0.0.1", started["backend"][1], SECRET,
                                      fake.server_address[1])
            threading.Thread(target=lambda: self._run(mac), daemon=True).start()
            marker = b'{"secret_body_marker": "never-logged"}'
            deadline = time.monotonic() + 5
            while True:
                connection = http.client.HTTPConnection("127.0.0.1", started["public"][1],
                                                        timeout=10)
                connection.request("POST", "/mcp?never-logged-query", body=marker,
                                   headers={"Authorization": "Bearer " + TOKEN})
                reply = connection.getresponse()
                reply.read()
                connection.close()
                if reply.status != 503 or time.monotonic() > deadline:
                    break
                time.sleep(0.05)
            self.assertEqual(reply.status, 200)
            mac.stopped.set()
            process.terminate()
            out, err = process.communicate(timeout=10)
            process = None
            for secret in (TOKEN.encode(), marker, b"never-logged-query", b"/mcp"):
                self.assertNotIn(secret, out + err)
            self.assertEqual(os.listdir(work), [])
        finally:
            if process is not None:
                process.kill()
                process.communicate()
            fake.shutdown()
            fake.server_close()
            shutil.rmtree(state)
            shutil.rmtree(work)

    @staticmethod
    def _run(mac):
        try:
            mac.run_once()
        except Exception:  # noqa: BLE001 - the relay process was stopped
            pass


@contextlib.contextmanager
def handshake_server(context):
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        listener.listen(1)
        listener.settimeout(4)

        def serve():
            with listener.accept()[0] as raw:
                raw.settimeout(3)
                try:
                    context.wrap_socket(raw, server_side=True).close()
                except ssl.SSLError:
                    pass  # Expected for incompatible test peers.

        thread = threading.Thread(target=serve)
        thread.start()
        try:
            yield listener.getsockname()
        finally:
            thread.join(5)


@unittest.skipUnless(hasattr(ssl.SSLContext, "set_server_sigalgs"), "needs Python PQ TLS APIs")
class TlsTest(unittest.TestCase):
    def certificate(self, directory, name, algorithm="ML-DSA-87"):
        cert = os.path.join(directory, name + "-cert.pem")
        key = os.path.join(directory, name + "-key.pem")
        subprocess.run(
            ["openssl", "req", "-x509", "-newkey", algorithm, "-nodes",
             "-keyout", key, "-out", cert, "-days", "1", "-subj", "/CN=kagiroi-relay-test"],
            check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        return cert, key

    def test_negotiated_profile_and_incompatible_peers(self):
        with tempfile.TemporaryDirectory() as directory:
            cert, key = self.certificate(directory, "relay")
            rsa_cert, rsa_key = self.certificate(directory, "old", "rsa:2048")
            for mode in ("pqc", "classical-group", "classical-signature", "old-certificate"):
                with self.subTest(mode=mode):
                    server = relay_server.backend_tls_context(cert, key)
                    client, _ = relay_client.pinned_context(cert)
                    if mode == "classical-group":
                        client.set_groups("X25519")
                    elif mode == "classical-signature":
                        client.set_server_sigalgs("rsa_pss_rsae_sha256")
                    elif mode == "old-certificate":
                        server = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
                        server.load_cert_chain(rsa_cert, rsa_key)
                        client, _ = relay_client.pinned_context(rsa_cert)
                    with handshake_server(server) as address:
                        with socket.create_connection(address, timeout=3) as raw:
                            if mode == "pqc":
                                with client.wrap_socket(raw, server_hostname="localhost") as tls:
                                    self.assertEqual(tls.version(), "TLSv1.3")
                                    self.assertEqual(tls.group().lower(), "mlkem1024")
                                    self.assertEqual(tls.server_sigalg().lower(), "mldsa87")
                            else:
                                with self.assertRaises(ssl.SSLError):
                                    client.wrap_socket(raw, server_hostname="localhost")

    def test_the_mac_accepts_the_pinned_relay_certificate_only(self):
        directory = tempfile.mkdtemp()
        try:
            cert, key = self.certificate(directory, "relay")
            other, _ = self.certificate(directory, "other")
            context = relay_server.backend_tls_context(cert, key)
            ends = Ends(context=context)
            try:
                _, thread, failure = ends.mac(tls=relay_client.pinned_context(other))
                thread.join(10)
                self.assertIsNotNone(failure.get("error"))
                self.assertFalse(ends.relay.connected())
                ends.mac(tls=relay_client.pinned_context(cert))
                self.assertTrue(wait_until(ends.relay.connected))
                status, _, _ = ends.request("GET", "/.well-known/oauth-protected-resource")
                self.assertEqual(status, 200)
            finally:
                ends.close()
        finally:
            shutil.rmtree(directory)


if __name__ == "__main__":
    unittest.main()
