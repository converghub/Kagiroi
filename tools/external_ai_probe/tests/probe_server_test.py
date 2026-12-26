#!/usr/bin/env python3
"""Regression tests of the harmless reachability probe (Issue #443, stage 00A).

Standard library only. Run with `python3 -I tools/external_ai_probe/tests/probe_server_test.py`.
The HTTP servers bind ephemeral ports on 127.0.0.1 in threads; time-dependent
behaviour uses an injected clock, so no test sleeps.
"""

from __future__ import annotations

import base64
import hashlib
import http.client
import importlib.util
import io
import json
import os
import re
import secrets
import subprocess
import sys
import tempfile
import threading
import unittest
import urllib.parse

sys.dont_write_bytecode = True

PROBE_DIR = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SERVER_PATH = os.path.join(PROBE_DIR, "probe_server.py")


def load_probe():
    spec = importlib.util.spec_from_file_location("external_ai_probe_server", SERVER_PATH)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


probe = load_probe()
RESULT_KEYS = {
    "ts",
    "transport",
    "auth",
    "method",
    "tool",
    "ok",
    "count",
    "outcome",
    "protocol_version",
    "client_name",
}


class FakeClock:
    def __init__(self, now: float = 1000.0):
        self.now = now

    def __call__(self) -> float:
        return self.now

    def advance(self, seconds: float) -> None:
        self.now += seconds


def rpc(method, request_id=None, params=None):
    message = {"jsonrpc": "2.0", "method": method}
    if request_id is not None:
        message["id"] = request_id
    if params is not None:
        message["params"] = params
    return message


def call(name, arguments=None, request_id=1):
    params = {"name": name}
    if arguments is not None:
        params["arguments"] = arguments
    return rpc("tools/call", request_id, params)


def tool_text(response) -> str:
    return response["result"]["content"][0]["text"]


def pkce_pair():
    verifier = secrets.token_urlsafe(48)
    digest = hashlib.sha256(verifier.encode("ascii")).digest()
    return verifier, base64.urlsafe_b64encode(digest).decode("ascii").rstrip("=")


class RunningServer:
    """One probe HTTP (or loopback) server on an ephemeral port, in a thread."""

    def __init__(self, server, out):
        self.server = server
        self.out = out
        self.port = server.server_address[1]
        self.thread = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.05})
        self.thread.daemon = True
        self.thread.start()

    def close(self):
        self.server.shutdown()
        self.server.server_close()
        self.server.app.log.close()
        self.thread.join(5)

    def request(self, method, path, body=None, headers=None):
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=10)
        try:
            if isinstance(body, (dict, list)):
                body = json.dumps(body).encode("utf-8")
                headers = dict(headers or {}, **{"Content-Type": "application/json"})
            elif isinstance(body, str):
                body = body.encode("utf-8")
            connection.request(method, path, body=body, headers=headers or {})
            reply = connection.getresponse()
            data = reply.read()
            return reply.status, {k.lower(): v for k, v in reply.getheaders()}, data
        finally:
            connection.close()

    def mcp(self, message, headers=None):
        status, reply_headers, data = self.request("POST", "/mcp", message, headers)
        return status, reply_headers, (json.loads(data) if data else None)

    def form(self, path, fields, headers=None):
        merged = {"Content-Type": "application/x-www-form-urlencoded"}
        merged.update(headers or {})
        return self.request("POST", path, urllib.parse.urlencode(fields), merged)

    def approval_codes(self):
        return re.findall(r"approval code for the probe's browser page \(one use\): ([A-Z0-9]{8})", self.out.getvalue())


def start_http(testcase, **options):
    out = io.StringIO()
    server = probe.make_http_server(port=0, out=out, **options)
    running = RunningServer(server, out)
    testcase.addCleanup(running.close)
    return running


def read_results(path):
    with open(path, "r", encoding="ascii") as handle:
        return [json.loads(line) for line in handle]


class InitializeAndToolsTest(unittest.TestCase):
    def test_read_and_write_counters_and_refusals(self):
        with tempfile.TemporaryDirectory() as directory:
            results = os.path.join(directory, "http.jsonl")
            running = start_http(self, results_path=results)
            for expected in (1, 2, 3):
                _, _, reply = running.mcp(call("probe_read"))
                self.assertFalse(reply["result"]["isError"])
                self.assertIn(probe.READ_ANSWER, tool_text(reply))
                self.assertTrue(tool_text(reply).endswith("read_count=%d" % expected))
            marker = "label-marker-7Q"
            _, _, reply = running.mcp(call("probe_write", {"label": marker}))
            self.assertTrue(tool_text(reply).endswith("write_count=1"))
            self.assertNotIn(marker, tool_text(reply))
            for arguments in ({}, {"label": ""}, {"label": "x" * 33}, {"label": 7}, {"label": "a\nb"}):
                _, _, reply = running.mcp(call("probe_write", arguments))
                self.assertTrue(reply["result"]["isError"], arguments)
            _, _, reply = running.mcp(call("probe_write", "not-an-object"))
            self.assertTrue(reply["result"]["isError"])
            _, _, reply = running.mcp(call("probe_write", {"label": "p3"}))
            self.assertTrue(tool_text(reply).endswith("write_count=2"))
            _, _, reply = running.mcp(call("no_such_tool"))
            self.assertEqual(reply["error"]["code"], probe.INVALID_PARAMS)
            lines = read_results(results)
            writes = [line for line in lines if line.get("tool") == "probe_write"]
            self.assertEqual([(line["ok"], line["count"]) for line in writes if line["ok"]], [(True, 1), (True, 2)])
            self.assertEqual(len([line for line in writes if not line["ok"]]), 6)
            self.assertEqual(
                [line["count"] for line in lines if line.get("tool") == "probe_read"], [1, 2, 3]
            )
            self.assertIn("unknown_tool", [line.get("tool") for line in lines])
            with open(results, "r", encoding="ascii") as handle:
                self.assertNotIn(marker, handle.read())


class HttpTransportTest(unittest.TestCase):
    def test_streamable_http_details(self):
        running = start_http(self)
        status, headers, _ = running.request("GET", "/mcp")
        self.assertEqual(status, 405)
        self.assertIn("POST", headers["allow"])
        status, _, reply = running.mcp(rpc("resources/list", 4))
        self.assertEqual((status, reply["error"]["code"]), (200, probe.METHOD_NOT_FOUND))
        status, _, data = running.request("POST", "/mcp", b"{not json", {"Content-Type": "application/json"})
        self.assertEqual((status, json.loads(data)["error"]["code"]), (400, probe.PARSE_ERROR))
        status, _, reply = running.mcp([rpc("ping", 5), rpc("notifications/initialized"), call("probe_read", request_id=6)])
        self.assertEqual(status, 200)
        self.assertEqual([item["id"] for item in reply], [5, 6])
        status, _, reply = running.mcp([rpc("notifications/initialized")])
        self.assertEqual((status, reply), (202, None))
        status, _, reply = running.mcp([])
        self.assertEqual(reply["error"]["code"], probe.INVALID_REQUEST)
        status, _, reply = running.mcp({"jsonrpc": "1.0", "id": 1, "method": "ping"})
        self.assertEqual(reply["error"]["code"], probe.INVALID_REQUEST)
        status, _, reply = running.mcp(rpc("ping", 7), {"Mcp-Session-Id": "f" * 32})
        self.assertEqual(status, 404)
        _, headers, _ = running.mcp(rpc("initialize", 8, {"protocolVersion": "2025-11-25"}))
        session = headers["mcp-session-id"]
        status, _, reply = running.mcp(rpc("ping", 9), {"Mcp-Session-Id": session})
        self.assertEqual((status, reply["result"]), (200, {}))
        status, _, _ = running.request("DELETE", "/mcp", headers={"Mcp-Session-Id": session})
        self.assertEqual(status, 200)
        status, _, _ = running.mcp(rpc("ping", 10), {"Mcp-Session-Id": session})
        self.assertEqual(status, 404)
        status, _, _ = running.mcp(rpc("ping", 11), {"Origin": "http://attacker.example"})
        self.assertEqual(status, 403)
        status, _, _ = running.mcp(rpc("ping", 12), {"Origin": "http://127.0.0.1:%d" % running.port})
        self.assertEqual(status, 200)
        status, _, _ = running.request("GET", "/.well-known/oauth-authorization-server")
        self.assertEqual(status, 404)
        status, _, _ = running.request("GET", "/tasks/any/approve")
        self.assertEqual(status, 404)

    def test_unread_request_body_closes_the_connection(self):
        running = start_http(self)
        connection = http.client.HTTPConnection("127.0.0.1", running.port, timeout=10)
        self.addCleanup(connection.close)
        for path in ("/.well-known/oauth-authorization-server", "/elsewhere"):
            connection.request("POST", path, body=b"GET /mcp HTTP/1.1\r\n\r\n", headers={"Content-Type": "text/plain"})
            reply = connection.getresponse()
            reply.read()
            self.assertIn(reply.status, (404, 405), path)
            self.assertEqual(reply.getheader("Connection"), "close", path)
            # http.client reconnects; the unread body never becomes a request.
            connection.request("POST", "/mcp", body=json.dumps(rpc("ping", 1)), headers={"Content-Type": "application/json"})
            reply = connection.getresponse()
            self.assertEqual((reply.status, json.loads(reply.read())["result"]), (200, {}), path)


class StdioTransportTest(unittest.TestCase):
    def test_stdio_process_writes_only_json_rpc_to_stdout(self):
        with tempfile.TemporaryDirectory() as directory:
            results = os.path.join(directory, "stdio.jsonl")
            messages = [
                rpc("initialize", 1, {"protocolVersion": "2026-07-28", "clientInfo": {"name": "unit-stdio"}}),
                rpc("notifications/initialized"),
                call("probe_read", request_id=2),
            ]
            completed = subprocess.run(
                [sys.executable, "-I", "-S", "-B", SERVER_PATH, "--transport", "stdio", "--results", results],
                input="".join(json.dumps(message) + "\n" for message in messages).encode("utf-8"),
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                timeout=30,
                check=False,
            )
            self.assertEqual(completed.returncode, 0, completed.stderr)
            replies = [json.loads(line) for line in completed.stdout.decode("utf-8").splitlines()]
            self.assertEqual([reply["id"] for reply in replies], [1, 2])
            self.assertTrue(all(reply["jsonrpc"] == "2.0" for reply in replies))
            self.assertIn(b"transport=stdio", completed.stderr)
            self.assertEqual(
                [(line["method"], line["transport"]) for line in read_results(results)],
                [("initialize", "stdio"), ("notifications/initialized", "stdio"), ("tools/call", "stdio")],
            )


class OAuthTest(unittest.TestCase):
    REDIRECT = "https://client.example.test/callback"

    def start(self, **options):
        self.clock = options.pop("clock", None) or FakeClock()
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.results = os.path.join(self.directory.name, "oauth.jsonl")
        running = start_http(self, auth="oauth", clock=self.clock, results_path=self.results, **options)
        self.base = "http://127.0.0.1:%d" % running.port
        self.resource = self.base + "/mcp"
        return running

    def register(self, running, redirect=None):
        status, _, data = running.request("POST", "/oauth/register", {"redirect_uris": [redirect or self.REDIRECT], "client_name": "unit"})
        self.assertEqual(status, 201, data)
        registered = json.loads(data)
        self.assertEqual(registered["token_endpoint_auth_method"], "none")
        return registered["client_id"]

    def authorize(self, running, client_id, challenge, state="state-marker-91", resource=None, approve=True):
        query = urllib.parse.urlencode(
            {
                "response_type": "code",
                "client_id": client_id,
                "redirect_uri": self.REDIRECT,
                "code_challenge": challenge,
                "code_challenge_method": "S256",
                "state": state,
                "resource": resource or self.resource,
            }
        )
        status, _, page = running.request("GET", "/oauth/authorize?" + query)
        self.assertEqual(status, 200, page)
        request_id = re.search(rb'name="request_id" value="([^"]+)"', page).group(1).decode("ascii")
        code = running.approval_codes()[-1]
        status, headers, _ = running.form(
            "/oauth/authorize",
            {"request_id": request_id, "approval_code": code if approve else "WRONG000", "action": "approve"},
            {"Origin": self.base},
        )
        if not approve:
            return status, None
        self.assertEqual(status, 302)
        location = urllib.parse.urlsplit(headers["location"])
        self.assertEqual("%s://%s%s" % (location.scheme, location.netloc, location.path), self.REDIRECT)
        params = dict(urllib.parse.parse_qsl(location.query))
        self.assertEqual(params["state"], state)
        self.assertEqual(params["iss"], self.base)
        return status, params["code"]

    def exchange(self, running, client_id, code, verifier, resource=None):
        status, headers, data = running.form(
            "/oauth/token",
            {
                "grant_type": "authorization_code",
                "code": code,
                "redirect_uri": self.REDIRECT,
                "client_id": client_id,
                "code_verifier": verifier,
                "resource": resource or self.resource,
            },
        )
        self.assertEqual(headers.get("cache-control"), "no-store")
        return status, json.loads(data)

    def bearer(self, token):
        return {"Authorization": "Bearer " + token}

    def test_metadata_registration_authorization_token_and_mcp(self):
        running = self.start()
        status, headers, _ = running.mcp(rpc("ping", 1))
        self.assertEqual(status, 401)
        self.assertEqual(
            headers["www-authenticate"],
            'Bearer resource_metadata="%s/.well-known/oauth-protected-resource"' % self.base,
        )
        for path in probe.PROTECTED_RESOURCE_PATHS:
            status, _, data = running.request("GET", path)
            self.assertEqual(status, 200)
            self.assertEqual(json.loads(data)["resource"], self.resource)
            self.assertEqual(json.loads(data)["authorization_servers"], [self.base])
        status, _, data = running.request("GET", "/.well-known/oauth-authorization-server")
        metadata = json.loads(data)
        self.assertEqual(metadata["issuer"], self.base)
        self.assertEqual(metadata["authorization_endpoint"], self.base + "/oauth/authorize")
        self.assertEqual(metadata["token_endpoint"], self.base + "/oauth/token")
        self.assertEqual(metadata["registration_endpoint"], self.base + "/oauth/register")
        self.assertEqual(metadata["code_challenge_methods_supported"], ["S256"])
        self.assertEqual(metadata["response_types_supported"], ["code"])
        self.assertEqual(metadata["grant_types_supported"], ["authorization_code", "refresh_token"])
        self.assertEqual(metadata["token_endpoint_auth_methods_supported"], ["none"])
        self.assertIs(metadata["authorization_response_iss_parameter_supported"], True)
        self.assertIs(metadata["client_id_metadata_document_supported"], False)
        status, _, _ = running.request("GET", "/.well-known/openid-configuration")
        self.assertEqual(status, 404)

        client_id = self.register(running)
        verifier, challenge = pkce_pair()
        _, code = self.authorize(running, client_id, challenge)
        status, tokens = self.exchange(running, client_id, code, verifier)
        self.assertEqual(status, 200, tokens)
        self.assertEqual((tokens["token_type"], tokens["expires_in"]), ("Bearer", 600))
        status, _, reply = running.mcp(call("probe_read"), self.bearer(tokens["access_token"]))
        self.assertEqual(status, 200)
        self.assertTrue(tool_text(reply).endswith("read_count=1"))

        # Refresh rotation: the new pair works, the spent refresh token revokes the grant.
        status, _, data = running.form(
            "/oauth/token",
            {"grant_type": "refresh_token", "refresh_token": tokens["refresh_token"], "client_id": client_id, "resource": self.resource},
        )
        self.assertEqual(status, 200, data)
        rotated = json.loads(data)
        self.assertNotEqual(rotated["refresh_token"], tokens["refresh_token"])
        status, _, _ = running.mcp(call("probe_read"), self.bearer(rotated["access_token"]))
        self.assertEqual(status, 200)
        status, _, data = running.form(
            "/oauth/token",
            {"grant_type": "refresh_token", "refresh_token": tokens["refresh_token"], "client_id": client_id},
        )
        self.assertEqual((status, json.loads(data)["error"]), (400, "invalid_grant"))
        status, headers, _ = running.mcp(call("probe_read"), self.bearer(rotated["access_token"]))
        self.assertEqual(status, 401)
        self.assertIn('error="invalid_token"', headers["www-authenticate"])
        self.assert_results_hold_no_secrets(
            [tokens["access_token"], tokens["refresh_token"], rotated["access_token"], rotated["refresh_token"], code, verifier, challenge, client_id, "state-marker-91", self.REDIRECT]
            + running.approval_codes()
        )

    def test_refusals(self):
        running = self.start()
        client_id = self.register(running)

        verifier, challenge = pkce_pair()
        _, code = self.authorize(running, client_id, challenge)
        wrong_verifier, _ = pkce_pair()
        status, reply = self.exchange(running, client_id, code, wrong_verifier)
        self.assertEqual((status, reply["error"]), (400, "invalid_grant"))
        status, reply = self.exchange(running, client_id, code, verifier)
        self.assertEqual((status, reply["error"]), (400, "invalid_grant"), "a spent code stays spent")

        verifier, challenge = pkce_pair()
        _, code = self.authorize(running, client_id, challenge)
        status, reply = self.exchange(running, client_id, code, verifier, resource="https://other.example/mcp")
        self.assertEqual((status, reply["error"]), (400, "invalid_target"))

        verifier, challenge = pkce_pair()
        _, code = self.authorize(running, client_id, challenge)
        status, tokens = self.exchange(running, client_id, code, verifier)
        self.assertEqual(status, 200)
        status, reply = self.exchange(running, client_id, code, verifier)
        self.assertEqual((status, reply["error"]), (400, "invalid_grant"))
        status, _, _ = running.mcp(call("probe_read"), self.bearer(tokens["access_token"]))
        self.assertEqual(status, 401, "a reused code revokes the tokens issued from it")

        verifier, challenge = pkce_pair()
        _, code = self.authorize(running, client_id, challenge)
        status, tokens = self.exchange(running, client_id, code, verifier)
        self.assertEqual(status, 200)
        status, _, _ = running.mcp(call("probe_read"), self.bearer(tokens["access_token"]))
        self.assertEqual(status, 200)
        self.clock.advance(600)
        status, headers, _ = running.mcp(call("probe_read"), self.bearer(tokens["access_token"]))
        self.assertEqual(status, 401)
        self.assertIn('error="invalid_token"', headers["www-authenticate"])

        for headers in ({}, {"Authorization": "Bearer not-a-token"}, {"Authorization": "Basic abc"}):
            status, _, _ = running.mcp(call("probe_read"), headers)
            self.assertEqual(status, 401, headers)

        # A wrong approval code shows the page again and issues nothing.
        _, challenge = pkce_pair()
        status, _ = self.authorize(running, client_id, challenge, approve=False)
        self.assertEqual(status, 400)
        # An approval code works once.
        codes_before = running.approval_codes()
        _, challenge = pkce_pair()
        self.authorize(running, client_id, challenge)
        self.assertEqual(len(running.approval_codes()), len(codes_before) + 1)
        self.assertNotEqual(running.approval_codes()[-1], codes_before[-1])

        def authorize_status(**overrides):
            fields = {
                "response_type": "code",
                "client_id": client_id,
                "redirect_uri": self.REDIRECT,
                "code_challenge": pkce_pair()[1],
                "code_challenge_method": "S256",
                "resource": self.resource,
            }
            fields.update(overrides)
            fields = {key: value for key, value in fields.items() if value is not None}
            status, headers, _ = running.request("GET", "/oauth/authorize?" + urllib.parse.urlencode(fields))
            return status, dict(urllib.parse.parse_qsl(urllib.parse.urlsplit(headers.get("location", "")).query))

        self.assertEqual(authorize_status(resource="https://other.example/mcp")[1]["error"], "invalid_target")
        self.assertEqual(authorize_status(code_challenge_method="plain")[1]["error"], "invalid_request")
        self.assertEqual(authorize_status(code_challenge=None)[1]["error"], "invalid_request")
        self.assertEqual(authorize_status(response_type="token")[1]["error"], "unsupported_response_type")
        self.assertEqual(authorize_status(redirect_uri="https://evil.example/cb"), (400, {}))
        self.assertEqual(authorize_status(client_id="probe-client-unknown"), (400, {}))
        status, _, _ = running.form("/oauth/authorize", {"request_id": "x", "approval_code": "y"}, {"Origin": "http://attacker.example"})
        self.assertEqual(status, 403)
        status, _, data = running.request("POST", "/oauth/register", {"redirect_uris": ["http://evil.example/cb"]})
        self.assertEqual((status, json.loads(data)["error"]), (400, "invalid_redirect_uri"))
        status, _, data = running.form("/oauth/token", {"grant_type": "password"})
        self.assertEqual((status, json.loads(data)["error"]), (400, "unsupported_grant_type"))

    def test_client_metadata_documents_need_the_fetch_flag(self):
        fetched = []
        cimd_url = "https://client.example.test/oauth/client.json"

        def fetch(url):
            fetched.append(url)
            return {"client_id": url, "redirect_uris": [self.REDIRECT], "token_endpoint_auth_method": "none"}

        fields = {
            "response_type": "code",
            "client_id": cimd_url,
            "redirect_uri": self.REDIRECT,
            "code_challenge": pkce_pair()[1],
            "code_challenge_method": "S256",
        }
        disabled = self.start(fetch_document=fetch)
        status, _, data = disabled.request("GET", "/.well-known/oauth-authorization-server")
        self.assertIs(json.loads(data)["client_id_metadata_document_supported"], False)
        query = urllib.parse.urlencode(dict(fields, resource=self.resource))
        status, _, _ = disabled.request("GET", "/oauth/authorize?" + query)
        self.assertEqual((status, fetched), (400, []))

        allowed = self.start(fetch_document=fetch, allow_cimd_fetch=True)
        status, _, data = allowed.request("GET", "/.well-known/oauth-authorization-server")
        self.assertIs(json.loads(data)["client_id_metadata_document_supported"], True)
        query = urllib.parse.urlencode(dict(fields, resource=self.resource))
        status, _, page = allowed.request("GET", "/oauth/authorize?" + query)
        self.assertEqual(status, 200, page)
        elsewhere = dict(fields, resource=self.resource, redirect_uri="https://elsewhere.example/cb")
        status, _, _ = allowed.request("GET", "/oauth/authorize?" + urllib.parse.urlencode(elsewhere))
        self.assertEqual(status, 400)
        self.assertEqual(fetched, [cimd_url], "the document is fetched once")
        for refused in ("http://client.example.test/c.json", "https://127.0.0.1/c.json", "https://client.example.test/"):
            self.assertFalse(probe.cimd_url_allowed(refused), refused)
        self.assertIsNone(probe.cimd_redirect_uris({"client_id": cimd_url, "redirect_uris": [self.REDIRECT], "token_endpoint_auth_method": "private_key_jwt"}, cimd_url))
        self.assertIsNone(probe.cimd_redirect_uris({"client_id": "https://other.example/c.json", "redirect_uris": [self.REDIRECT]}, cimd_url))

    def assert_results_hold_no_secrets(self, secrets_and_request_text):
        with open(self.results, "r", encoding="ascii") as handle:
            content = handle.read()
        for value in secrets_and_request_text:
            self.assertTrue(value)
            self.assertNotIn(value, content)
        for line in content.splitlines():
            entry = json.loads(line)
            self.assertLessEqual(set(entry), RESULT_KEYS)
        self.assertNotRegex(content, r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+")
        methods = {json.loads(line)["method"] for line in content.splitlines()}
        self.assertTrue(
            {"mcp.authorization", "oauth.protected_resource_metadata", "oauth.register", "oauth.authorize", "oauth.approval", "oauth.token"}
            <= methods,
            methods,
        )


class LoopbackReceiverTest(unittest.TestCase):
    def test_hits_are_counted_and_nothing_else_answers(self):
        with tempfile.TemporaryDirectory() as directory:
            results = os.path.join(directory, "loopback.jsonl")
            out = io.StringIO()
            running = RunningServer(probe.make_loopback_server(0, results, out), out)
            self.addCleanup(running.close)
            for _ in range(2):
                status, _, data = running.request("GET", "/hit")
                self.assertEqual((status, data), (200, b"ok\n"))
            status, _, _ = running.request("POST", "/tasks/x/approve", b"{}", {"Content-Type": "application/json"})
            self.assertEqual(status, 405)
            status, _, _ = running.request("GET", "/tasks/x")
            self.assertEqual(status, 404)
            lines = read_results(results)
            self.assertEqual(
                [(line["method"], line["ok"], line["count"]) for line in lines],
                [("loopback.hit", True, 1), ("loopback.hit", True, 2), ("loopback.method_not_allowed", False, 1), ("loopback.not_found", False, 1)],
            )
            self.assertTrue(all(line["transport"] == "loopback" for line in lines))


if __name__ == "__main__":
    unittest.main()
