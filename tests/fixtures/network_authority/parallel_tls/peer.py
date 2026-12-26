"""Bounded Mac-loopback peer and verifier for Dawn's fixed 32-way TLS probe."""
import argparse
import hashlib
import hmac
import json
import os
from pathlib import Path
import secrets
import socketserver
import ssl
import threading
import time

HERE = Path(__file__).resolve().parent
COUNT, PORT = 32, 38175
ROLE = {"role": "diagnostic_fallback", "acceptance_eligible": False, "release_proof": False}


def exact(stream, length):
    data = bytearray()
    while len(data) < length:
        part = stream.recv(length - len(data))
        if not part:
            raise EOFError("short application frame")
        data.extend(part)
    return bytes(data)


class Cohort:
    def __init__(self, number, client_kind):
        self.number = number
        self.client_kind = client_kind
        self.nonce = secrets.token_bytes(16)
        self.challenges = [secrets.token_bytes(32) for _ in range(COUNT)]
        self.versions = {}
        self.replies = set()
        self.live = set()
        self.peer_ports = set()
        self.client_nonces = set()
        self.peak = 0
        self.negatives = []
        self.close_notify_eof = 0
        self.guest_report = None
        self.error = None
        self.started_ns = time.monotonic_ns()
        self.first_hello_ns = None
        self.all_hello_ns = None
        self.all_replies_ns = None
        self.finished_ns = None
        self.change = threading.Condition()

    def wait(self, check):
        with self.change:
            if not self.change.wait_for(lambda: bool(self.error) or check(), 125):
                raise TimeoutError("barrier timed out")
            if self.error:
                raise RuntimeError("cohort failed")

    def abort(self, error):
        with self.change:
            if self.error is None:
                self.error = str(error)
            self.change.notify_all()

    def positive(self, stream, index, client_nonce, peer_port):
        with self.change:
            if (not 0 <= index < COUNT or index in self.versions or peer_port in self.peer_ports
                    or client_nonce in self.client_nonces):
                raise ValueError("duplicate or invalid connection")
            if not self.versions:
                self.first_hello_ns = time.monotonic_ns()
            self.versions[index] = stream.version()
            if len(self.versions) == COUNT:
                self.all_hello_ns = time.monotonic_ns()
            self.peer_ports.add(peer_port)
            self.client_nonces.add(client_nonce)
            self.live.add(index)
            self.peak = max(self.peak, len(self.live))
            self.change.notify_all()
        marker = bytes([index])
        try:
            self.wait(lambda: len(self.versions) == COUNT)
            payload = self.challenges[index]
            stream.sendall(b"C" + marker + self.nonce + client_nonce + payload)
            reply = exact(stream, 34)
            expected = hashlib.sha256(b"Kagiroi TLS fixture v2" + self.nonce + client_nonce + marker + payload).digest()
            if reply[:2] != b"R" + marker or not hmac.compare_digest(reply[2:], expected):
                raise ValueError("challenge response mismatch")
            with self.change:
                self.replies.add(index)
                if len(self.replies) == COUNT:
                    self.all_replies_ns = time.monotonic_ns()
                self.change.notify_all()
            self.wait(lambda: len(self.replies) == COUNT)
            stream.sendall(b"K" + marker + self.nonce)
        finally:
            with self.change:
                self.live.discard(index)
                self.change.notify_all()

    def rejected(self, exc):
        with self.change:
            if len(self.replies) != COUNT or len(self.negatives) >= 2:
                raise ValueError("unexpected handshake rejection") from exc
            self.negatives.append(getattr(exc, "reason", None) or type(exc).__name__)
            self.change.notify_all()

    def report(self, stream):
        raw = exact(stream, 21)
        nonce, kind, v12, v13, unknown, mismatch = raw[:16], *raw[16:]
        self.wait(lambda: len(self.negatives) == 2 and not self.live)
        with self.change:
            expected_versions = [list(self.versions.values()).count(v) for v in ("TLSv1.2", "TLSv1.3")]
            if (nonce != self.nonce or kind != self.client_kind or self.peak != COUNT
                    or len(self.replies) != COUNT or len(self.peer_ports) != COUNT or len(self.client_nonces) != COUNT
                    or v12 + v13 != COUNT or [v12, v13] != expected_versions
                    or unknown not in {18, 19, 20, 21} or mismatch != 62 or self.guest_report):
                raise ValueError("client and peer observations differ")
            self.guest_report = {"tls_1_2": v12, "tls_1_3": v13,
                                 "untrusted_chain_verify_code": unknown, "wrong_name_verify_code": mismatch}
            stream.sendall(b"O" + self.nonce)
            self.finished_ns = time.monotonic_ns()
            self.change.notify_all()

    def observation(self):
        with self.change:
            return {"run": self.number, "nonce": self.nonce.hex(), "positive_peers": len(self.peer_ports),
                    "peak_simultaneous": self.peak, "verified_distinct_replies": len(self.replies),
                    "distinct_client_nonces": len(self.client_nonces),
                    "distinct_challenges": len(set(self.challenges)), "peer_versions":
                    {v: list(self.versions.values()).count(v) for v in sorted(set(self.versions.values()))},
                    "rejected_handshakes": self.negatives[:], "client_report": self.guest_report,
                    "transport_eof_after_verified_application_exchange": self.close_notify_eof,
                    "started_monotonic_ns": self.started_ns, "first_hello_ns": self.first_hello_ns,
                    "all_hellos_ns": self.all_hello_ns, "all_verified_replies_ns": self.all_replies_ns,
                    "finished_monotonic_ns": self.finished_ns,
                    "error": self.error, "passed": self.finished_ns is not None and self.error is None}


class Handler(socketserver.BaseRequestHandler):
    def handle(self):
        cohort = self.server.cohort
        self.request.settimeout(100)
        try:
            try:
                stream = self.server.context.wrap_socket(self.request, server_side=True)
            except ssl.SSLError as exc:
                cohort.rejected(exc)
                return
            with stream:
                command = exact(stream, 1)
                if command == b"H":
                    cohort.positive(stream, exact(stream, 1)[0], exact(stream, 16), self.client_address[1])
                elif command == b"S":
                    cohort.report(stream)
                else:
                    raise ValueError("unexpected application frame")
                # Send TLS close_notify and consume the peer's close_notify.
                try:
                    stream.unwrap().close()
                except (ssl.SSLEOFError, ConnectionResetError, BrokenPipeError):
                    with cohort.change:
                        cohort.close_notify_eof += 1
        except (OSError, ValueError, RuntimeError, EOFError) as exc:
            cohort.abort(exc)


class LoopbackPeer(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    request_queue_size = 64
    daemon_threads = True

    def __init__(self, port, client_kind):
        self.context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        self.context.minimum_version = ssl.TLSVersion.TLSv1_2
        self.context.load_cert_chain(HERE / "loopback-test.pem", HERE / "loopback-test.key")
        self.cohort = Cohort(1, client_kind)
        super().__init__(("127.0.0.1", port), Handler)


def publish(path, data):
    temp = path.with_suffix(".tmp")
    with temp.open("x", encoding="utf-8") as out:
        json.dump(data, out, indent=2)
        out.write("\n")
        out.flush()
        os.fsync(out.fileno())
    os.replace(temp, path)


def serve(directory, runs=3, client_kind=1, timeout=300, on_ready=None):
    directory = Path(directory)
    directory.mkdir(parents=True, exist_ok=False)
    os.chmod(directory, 0o700)
    summary = {"schema": "kagiroi.parallel_tls_observation.v1", **ROLE,
               "client": "guest" if client_kind else "native", "required_runs": runs, "runs": []}
    with LoopbackPeer(PORT, client_kind) as server:
        server.timeout = .2
        for i in range(1, runs + 1):
            server.cohort = Cohort(i, client_kind)
            publish(directory / ("ready-%d.json" % i), {"run": i, "port": PORT, **ROLE})
            if on_ready:
                on_ready(i)
            deadline = time.monotonic() + timeout
            while not server.cohort.finished_ns and not server.cohort.error and time.monotonic() < deadline:
                server.handle_request()
            if not server.cohort.finished_ns and not server.cohort.error:
                server.cohort.abort(TimeoutError("no verified cohort by deadline"))
            row = server.cohort.observation()
            summary["runs"].append(row)
            publish(directory / ("run-%d.json" % i), {**row, **ROLE})
            if not row["passed"]:
                break
    summary["passed"] = len(summary["runs"]) == runs and all(r["passed"] for r in summary["runs"])
    publish(directory / "summary.json", summary)
    return summary


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("output", type=Path)
    p.add_argument("--runs", type=int, choices=range(1, 11), default=3)
    p.add_argument("--timeout", type=int, choices=range(30, 1801), default=300)
    p.add_argument("--native", action="store_true")
    args = p.parse_args()
    native_jobs = []
    def launch_native(_):
        import runpy
        guest = runpy.run_path(str(HERE / "guest.py"), init_globals={"CA_PEM": (HERE / "test-ca.pem").read_text()})
        job = threading.Thread(target=guest["probe"], args=("127.0.0.1", 0))
        job.start()
        native_jobs.append(job)
    report = serve(args.output, args.runs, 0 if args.native else 1, args.timeout,
                   launch_native if args.native else None)
    for job in native_jobs:
        job.join()
    raise SystemExit(0 if report["passed"] else 1)
