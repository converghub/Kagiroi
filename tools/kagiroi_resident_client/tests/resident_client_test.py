#!/usr/bin/env python3
"""Regression tests of the resident entrance's local test client (Issue #448).

Standard library only. Run with
`/usr/bin/python3 -I -S tools/kagiroi_resident_client/tests/resident_client_test.py`.
A fake entrance on an ephemeral 127.0.0.1 port answers with fixed values and
records every request; nothing here waits on a clock.
"""

from __future__ import annotations

import contextlib
import http.server
import importlib.util
import io
import json
import os
import stat
import sys
import tempfile
import threading
import unittest

sys.dont_write_bytecode = True

CLIENT_DIR = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
CLIENT_PATH = os.path.join(CLIENT_DIR, "resident_client.py")
# How often a fixture server looks for its stop request; the default of half a
# second was most of the time these cases took.
STOP_POLL = 0.01


def load_client():
    spec = importlib.util.spec_from_file_location("kagiroi_resident_client", CLIENT_PATH)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


client = load_client()

INSTALLATION = "inst-" + "a" * 32
ADMISSION = "adm-" + "d" * 32
POLL_SECRET = "krp_" + "P" * 43
ACCESS = ("kra_" + "A" * 43, "kra_" + "B" * 43)
REFRESH = ("krr_" + "R" * 43, "krr_" + "S" * 43)
TASK = "task-" + "b" * 64
OPERATION = "rop-" + "c" * 64
EVERY_SECRET = (POLL_SECRET,) + ACCESS + REFRESH


class FakeEntrance:
    """Fixed answers of a resident entrance; every request recorded."""

    def __init__(self):
        self.requests = []
        self.polls = 0
        self.expired = set()
        self.live_access = {ACCESS[0]}
        self.live_refresh = REFRESH[0]
        fake = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *args):
                pass

            def do_GET(self):
                fake.serve(self, "GET")

            def do_POST(self):
                fake.serve(self, "POST")

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.thread = threading.Thread(target=self.server.serve_forever, args=(STOP_POLL,), daemon=True)
        self.thread.start()
        self.url = "http://127.0.0.1:%d" % self.server.server_address[1]

    def close(self):
        self.server.shutdown()
        self.server.server_close()

    def serve(self, handler, method):
        length = int(handler.headers.get("Content-Length") or 0)
        body = json.loads(handler.rfile.read(length)) if length else None
        authorization = handler.headers.get("Authorization")
        self.requests.append({"method": method, "path": handler.path, "body": body,
                              "authorization": authorization,
                              "content_type": handler.headers.get("Content-Type")})
        status, answer = self.answer(method, handler.path, authorization, body)
        data = json.dumps(answer).encode("utf-8")
        handler.send_response(status)
        handler.send_header("Content-Type", "application/json")
        handler.send_header("Content-Length", str(len(data)))
        handler.send_header("Connection", "close")
        handler.end_headers()
        handler.wfile.write(data)

    def answer(self, method, path, authorization, body):
        bearer = None
        if authorization and authorization.startswith("Bearer "):
            bearer = authorization[len("Bearer "):]
        refused = (401, {"status": "rejected", "error": {"code": "unauthenticated"}})
        if method == "GET" and path == "/.well-known/kagiroi-resident":
            return 200, {"installation_id": INSTALLATION, "runtime_id": "mac-host:" + INSTALLATION,
                         "target_nonce": "ABCD-EFGH"}
        if method == "POST" and path == "/resident/v1/admissions":
            return 202, {"admission_id": ADMISSION, "state": "pending",
                         "poll_secret": POLL_SECRET, "poll_after_ms": 2000}
        if method == "GET" and path == "/resident/v1/admissions/" + ADMISSION:
            if bearer != POLL_SECRET:
                return refused
            self.polls += 1
            if self.polls == 1:
                return 200, {"state": "pending", "poll_after_ms": 2000}
            credential = None
            if self.polls == 2:
                credential = {"token_type": "Bearer", "access_token": ACCESS[0],
                              "refresh_token": REFRESH[0], "expires_in": 600}
            return 200, {"state": "approved", "credential": credential, "task_id": TASK,
                         "subject_id": "subj-" + "e" * 32, "role": "reader",
                         "operations": ["observe", "interact"], "grant_epoch": 3,
                         "writer_epoch": 0}
        if method == "POST" and path == "/resident/v1/token":
            if body.get("refresh_token") != self.live_refresh:
                return refused
            self.live_refresh = REFRESH[1]
            self.live_access.add(ACCESS[1])
            return 200, {"token_type": "Bearer", "access_token": ACCESS[1],
                         "refresh_token": REFRESH[1], "expires_in": 600}
        if bearer not in self.live_access or bearer in self.expired:
            return refused
        if method == "POST" and path == "/resident/v1/operations":
            return 200, {"status": "completed", "request_id": body["request_id"],
                         "operation_id": OPERATION}
        if method == "GET" and (path == "/resident/v1/operations/" + OPERATION
                                or path.startswith("/resident/v1/events?")):
            return 200, {"status": "completed"}
        return 404, {"status": "rejected", "error": {"code": "not_found_or_forbidden"}}


class ResidentClientTest(unittest.TestCase):
    def setUp(self):
        self.entrance = FakeEntrance()
        self.addCleanup(self.entrance.close)
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.directory = os.path.join(temporary.name, "credential")

    def run_client(self, *argv, url=None, stdin=""):
        out = io.StringIO()
        code = client.main(["--dir", self.directory, "--url", url or self.entrance.url, *argv],
                           out=out, stdin=io.StringIO(stdin))
        return code, json.loads(out.getvalue())

    def state(self):
        with open(os.path.join(self.directory, client.STATE_FILE), encoding="utf-8") as handle:
            return json.load(handle)

    def admitted(self):
        self.assertEqual(self.run_client("apply", stdin="INV\nABCDEFGH\n")[0], 0)
        self.assertEqual(self.run_client("poll")[1]["answer"]["state"], "pending")
        code, approved = self.run_client("poll")
        self.assertEqual(code, 0)
        return approved

    def assert_secrets_only_in_headers(self, *printed):
        for request in self.entrance.requests:
            for secret in EVERY_SECRET:
                self.assertNotIn(secret, request["path"])
        for text in printed:
            for secret in EVERY_SECRET:
                self.assertNotIn(secret, text)

    def test_apply_and_poll_keep_the_credential_in_a_private_file(self):
        code, described = self.run_client("describe")
        self.assertEqual(code, 0)
        self.assertEqual(described["answer"]["installation_id"], INSTALLATION)
        code, applied = self.run_client("apply", "--client-name", "test client",
                                        stdin="INV\nABCDEFGH\n")
        self.assertEqual(code, 0)
        self.assertEqual(applied["http_status"], 202)
        self.assertEqual(applied["answer"]["poll_secret"], client.SAVED)
        sent = self.entrance.requests[-1]
        self.assertEqual(sent["body"], {"invitation_id": "INV", "code": "ABCDEFGH",
                                        "client_name": "test client"})
        self.assertIsNone(sent["authorization"])
        self.assertEqual(sent["content_type"], "application/json")
        code, pending = self.run_client("poll")
        self.assertEqual(pending["answer"]["state"], "pending")
        self.assertEqual(self.entrance.requests[-1]["authorization"], "Bearer " + POLL_SECRET)
        code, approved = self.run_client("poll")
        self.assertEqual(approved["answer"]["credential"]["access_token"], client.SAVED)
        self.assertEqual(approved["answer"]["credential"]["refresh_token"], client.SAVED)
        state = self.state()
        self.assertEqual((state["access_token"], state["refresh_token"]), (ACCESS[0], REFRESH[0]))
        self.assertEqual((state["task_id"], state["grant_epoch"]), (TASK, 3))
        self.assertEqual(stat.S_IMODE(os.stat(self.directory).st_mode), 0o700)
        file_mode = os.stat(os.path.join(self.directory, client.STATE_FILE)).st_mode
        self.assertEqual(stat.S_IMODE(file_mode), 0o600)
        # A later poll carries no credential and keeps the saved one.
        self.run_client("poll")
        self.assertEqual(self.state()["access_token"], ACCESS[0])
        self.assertEqual(sorted(os.listdir(self.directory)), [client.STATE_FILE, client.LOCK_FILE])
        lock_mode = os.stat(os.path.join(self.directory, client.LOCK_FILE)).st_mode
        self.assertEqual(stat.S_IMODE(lock_mode), 0o600)
        self.assert_secrets_only_in_headers(json.dumps(applied), json.dumps(approved))

    def test_a_refused_access_token_is_refreshed_once_and_the_same_request_sent_again(self):
        self.admitted()
        self.entrance.expired.add(ACCESS[0])
        message = json.dumps({"panel": "progress", "action": "message", "text": "hello"})
        code, answered = self.run_client("op", "interact", "--input", message,
                                         "--request-id", "same-id")
        self.assertEqual(code, 0, answered)
        self.assertEqual(answered["answer"]["request_id"], "same-id")
        posts = [r for r in self.entrance.requests if r["path"] == "/resident/v1/operations"]
        self.assertEqual(len(posts), 2)
        self.assertEqual(posts[0]["body"], posts[1]["body"])
        self.assertEqual([p["authorization"] for p in posts],
                         ["Bearer " + ACCESS[0], "Bearer " + ACCESS[1]])
        body = posts[0]["body"]
        self.assertEqual(body["schema"], "kagiroi.resident.operation.v1")
        self.assertEqual((body["installation_id"], body["runtime_id"]),
                         (INSTALLATION, "mac-host:" + INSTALLATION))
        self.assertEqual((body["task_id"], body["grant_epoch"], body["boot_id"]), (TASK, 3, None))
        self.assertEqual(body["operation"], "interact")
        self.assertEqual(body["input"]["text"], "hello")
        refreshes = [r for r in self.entrance.requests if r["path"] == "/resident/v1/token"]
        self.assertEqual(len(refreshes), 1)
        self.assertIsNone(refreshes[0]["authorization"])
        self.assertEqual(refreshes[0]["body"], {"grant_type": "refresh_token",
                                                "refresh_token": REFRESH[0]})
        state = self.state()
        self.assertEqual((state["access_token"], state["refresh_token"]), (ACCESS[1], REFRESH[1]))
        self.assert_secrets_only_in_headers(json.dumps(answered))

    def test_a_refused_refresh_token_is_not_kept(self):
        self.admitted()
        self.entrance.live_refresh = "krr_other"
        code, answered = self.run_client("refresh")
        self.assertEqual((code, answered["http_status"]), (1, 401))
        self.assertNotIn("refresh_token", self.state())
        self.assertNotIn("access_token", self.state())

    def test_it_refuses_other_entrances_and_state_it_did_not_write(self):
        for url in ("https://127.0.0.1:1", "http://example.com:80", "http://127.0.0.1",
                    "http://127.0.0.1:1/path", "http://user@127.0.0.1:1", "http://[::1]:1"):
            code, refused = self.run_client("describe", url=url)
            self.assertEqual(code, 2, url)
            self.assertIn("client_error", refused)
        # localhost may reach a process on [::1] first: refused, and said why.
        code, refused = self.run_client("describe", url="http://localhost:1")
        self.assertEqual(code, 2)
        self.assertIn("127.0.0.1", refused["client_error"])
        # No credential yet: an operation sends nothing.
        message = json.dumps({"view": "task"})
        self.assertEqual(self.run_client("op", "observe", "--input", message, "--task", TASK)[0], 2)
        self.assertEqual(self.entrance.requests, [])
        os.makedirs(self.directory, exist_ok=True)
        path = os.path.join(self.directory, client.STATE_FILE)
        with open(path, "w", encoding="utf-8") as handle:
            json.dump({"schema": client.STATE_SCHEMA}, handle)
        os.chmod(path, 0o644)
        code, refused = self.run_client("describe")
        self.assertEqual(code, 2)
        self.assertIn("private", refused["client_error"])
        os.chmod(path, 0o600)
        with open(path, "w", encoding="utf-8") as handle:
            json.dump({"schema": "someone.else.v1"}, handle)
        self.assertEqual(self.run_client("describe")[0], 2)
        self.assertEqual(self.entrance.requests, [])

    def test_the_invitation_is_read_from_stdin_never_from_argv(self):
        with self.assertRaises(SystemExit), contextlib.redirect_stderr(io.StringIO()):
            client.main(["--dir", self.directory, "--url", self.entrance.url, "apply",
                         "--invitation", "INV", "--code", "ABCDEFGH"],
                        out=io.StringIO(), stdin=io.StringIO(""))
        for given in ("", "INV\n", "INV\nCODE\nEXTRA\n", "bad id!\nABCDEFGH\n"):
            code, refused = self.run_client("apply", stdin=given)
            self.assertEqual(code, 2, given)
            self.assertIn("client_error", refused)
        self.assertEqual([r["path"] for r in self.entrance.requests
                          if r["path"] == "/resident/v1/admissions"], [])
        code, applied = self.run_client("apply", stdin="\n  INV  \n\nABCDEFGH\n")
        self.assertEqual(code, 0, applied)
        sent = [r for r in self.entrance.requests if r["path"] == "/resident/v1/admissions"]
        self.assertEqual(sent[0]["body"]["invitation_id"], "INV")
        self.assertEqual(sent[0]["body"]["code"], "ABCDEFGH")


if __name__ == "__main__":
    unittest.main()
