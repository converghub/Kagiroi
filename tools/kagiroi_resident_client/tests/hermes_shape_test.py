#!/usr/bin/env python3
"""Tests of the client that asks the residents' entrance as Hermes does.

Standard library only. Run with
`/usr/bin/python3 -I -S tools/kagiroi_resident_client/tests/hermes_shape_test.py`.
The stand-in entrance keeps the rules of docs/specs/external_resident_v1.md
that Hermes meets (an unknown field, scope, audience or protocol version is
refused) and approves at once where a person would. `WIRE` is what the MCP
Python SDK 2.3.0 sent it when set up the way Hermes Agent 364f658202 does.
"""

from __future__ import annotations

import base64
import hashlib
import http.client
import http.server
import importlib.util
import io
import json
import os
import re
import sys
import threading
import unittest
import urllib.parse

sys.dont_write_bytecode = True

_PATH = os.path.join(os.path.dirname(os.path.abspath(__file__)), "hermes_shape_client.py")
_spec = importlib.util.spec_from_file_location("kagiroi_hermes_shape_client", _PATH)
shape = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(shape)

TASK = "task-" + "b" * 64
CODE = "kac_" + "C" * 43
KEYS = (("kra_" + "A" * 43, "krr_" + "R" * 43), ("kra_" + "B" * 43, "krr_" + "S" * 43))
VERSIONS = ("2025-03-26", "2025-06-18", "2025-11-25", "2026-07-28")
SCOPES = {"resident", "offline_access"}

# method and path, the names of the fields, and the headers that say something.
JSON_POST = {"accept": "application/json, text/event-stream", "content-type": "application/json"}
FORM = {"content-type": "application/x-www-form-urlencoded"}
MODERN = {"mcp-protocol-version": "2026-07-28"}
DISCOVER = {**JSON_POST, **MODERN, "mcp-method": "server/discover"}
SPOKEN = {**JSON_POST, "mcp-protocol-version": "2025-11-25"}
RPC = ["id", "jsonrpc", "method", "params"]
WIRE = [
    ("POST /mcp", "server/discover", RPC, DISCOVER),
    ("GET /.well-known/oauth-protected-resource/mcp", None, [], MODERN),
    ("GET /.well-known/oauth-authorization-server", None, [], MODERN),
    ("POST /oauth/register", None, ["application_type", "client_name", "grant_types", "redirect_uris",
                                    "response_types", "scope", "token_endpoint_auth_method"],
     {"content-type": "application/json"}),
    ("GET /oauth/authorize", None, ["client_id", "code_challenge", "code_challenge_method", "prompt",
                                    "redirect_uri", "resource", "response_type", "scope", "state"], None),
    ("POST /oauth/token", None, ["client_id", "code", "code_verifier", "grant_type", "redirect_uri", "resource"], FORM),
    ("POST /mcp", "server/discover", RPC, DISCOVER),
    ("POST /mcp", "initialize", RPC, JSON_POST),
    ("POST /mcp", "notifications/initialized", ["jsonrpc", "method"], SPOKEN),
    ("POST /mcp", "tools/list", ["id", "jsonrpc", "method"], SPOKEN),
]


class Entrance:
    """The rules of the real one that a client on this Mac meets."""

    def __init__(self, **changed):
        self.changed, self.seen = changed, []
        self.redirect = self.challenge = self.client = None
        self.issued = 0
        stand_in = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *args):
                pass

            def serve(self):
                body = self.rfile.read(int(self.headers.get("content-length") or 0))
                status, answer, headers = stand_in.answer(self.command, self.path, self.headers, body)
                data = b"" if answer is None else json.dumps(answer).encode("utf-8")
                self.send_response(status)
                for name, value in {"content-type": "application/json", **headers}.items():
                    self.send_header(name, value)
                self.send_header("content-length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            do_GET = do_POST = do_DELETE = do_HEAD = serve

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.base = "http://127.0.0.1:%d" % self.server.server_address[1]
        self.url = self.base + "/mcp"
        threading.Thread(target=self.server.serve_forever, args=(0.01,), daemon=True).start()

    def close(self):
        self.server.shutdown()
        self.server.server_close()

    def answer(self, method, target, headers, body):
        path, _, query = target.partition("?")
        form = headers.get("content-type", "").startswith("application/x-www-form-urlencoded")
        fields = (dict(urllib.parse.parse_qsl(query or body.decode("ascii"), strict_parsing=True)) if query or form
                  else json.loads(body) if body else {})
        kept = {name: headers[name] for name in ("accept", "content-type", "mcp-protocol-version", "mcp-method", "mcp-session-id",
                                                 "origin", "last-event-id") if headers.get(name) not in (None, "*/*")}
        rpc = path == "/mcp" and method == "POST"
        self.seen.append((method + " " + path, fields.get("method") if rpc else None, sorted(fields), kept, fields))
        if path == "/.well-known/oauth-protected-resource/mcp":
            return 200, {"resource": self.url, "authorization_servers": [self.changed.get("issuer", self.base)],
                         "bearer_methods_supported": ["header"], "scopes_supported": ["resident"],
                         "resource_name": "Kagiroi resident entrance"}, {}
        if path == "/.well-known/oauth-authorization-server":
            return 200, {"issuer": self.base, "authorization_endpoint": self.base + "/oauth/authorize",
                         "token_endpoint": self.base + "/oauth/token", "registration_endpoint": self.base + "/oauth/register",
                         "response_types_supported": ["code"], "response_modes_supported": ["query"],
                         "grant_types_supported": ["authorization_code", "refresh_token"],
                         "code_challenge_methods_supported": ["S256"], "token_endpoint_auth_methods_supported": ["none"],
                         "scopes_supported": sorted(SCOPES, reverse=True),
                         "authorization_response_iss_parameter_supported": True,
                         "client_id_metadata_document_supported": False}, {}
        if path == "/oauth/register":
            return self.register(fields)
        if path == "/oauth/authorize":
            return self.authorize(fields)
        if path == "/oauth/token":
            return self.token(fields)
        if path == "/mcp":
            return self.mcp(method, headers, fields)
        return 404, {"error": "not_found"}, {}

    def register(self, asked):
        redirects = asked.get("redirect_uris") or []
        if len(redirects) != 1 or not re.fullmatch(r"http://127\.0\.0\.1:\d+/callback", redirects[0]):
            return 400, {"error": "invalid_redirect_uri"}, {}
        if (asked.get("token_endpoint_auth_method") != "none" or not set(asked.get("scope", "").split()) <= SCOPES
                or not set(asked.get("grant_types", [])) <= {"authorization_code", "refresh_token"}):
            return 400, {"error": "invalid_client_metadata"}, {}
        self.redirect, self.client = redirects[0], "kcl-" + "e" * 32
        return 201, {"client_id": self.client, "client_id_issued_at": 1, "client_name": asked["client_name"],
                     "redirect_uris": redirects, "grant_types": ["authorization_code", "refresh_token"],
                     "response_types": ["code"], "token_endpoint_auth_method": "none"}, {}

    def authorize(self, asked):
        wanted = {"client_id": self.client, "redirect_uri": self.redirect, "response_type": "code",
                  "code_challenge_method": "S256", "resource": self.url}
        if any(asked.get(name) != value for name, value in wanted.items()) or not set(asked["scope"].split()) <= SCOPES:
            return 400, {"error": "a page"}, {}
        self.challenge = asked["code_challenge"]
        # A person enters the code here and the owner approves; the stand-in goes straight back.
        back = urllib.parse.urlencode({"code": CODE, "state": asked["state"], "iss": self.changed.get("iss", self.base)})
        return 302, None, {"location": self.redirect + "?" + back}

    def token(self, asked):
        refused = 400, {"error": "invalid_grant"}, {}
        if asked.get("resource") != self.url or asked.get("client_id") != self.client:
            return refused
        if asked["grant_type"] == "authorization_code":
            digest = base64.urlsafe_b64encode(hashlib.sha256(asked["code_verifier"].encode("ascii")).digest())
            if (asked["code"], asked["redirect_uri"], digest.rstrip(b"=").decode()) != (CODE, self.redirect, self.challenge):
                return refused
        elif asked["refresh_token"] != KEYS[self.issued - 1][1]:
            return refused
        access, renewal = KEYS[self.issued]
        self.issued += 1
        answer = {"token_type": "Bearer", "access_token": access, "refresh_token": renewal, "expires_in": 600,
                  "scope": "resident offline_access"}
        if self.changed.get("no_renewal"):
            answer.pop("refresh_token")
        return 200, answer, {}

    def mcp(self, method, headers, message):
        if method != "POST":
            return 405, {"error": "method_not_allowed"}, {}
        if not self.issued or headers.get("authorization") != "Bearer " + KEYS[self.issued - 1][0]:
            place = 'Bearer resource_metadata="%s/.well-known/oauth-protected-resource/mcp"' % self.changed.get("name", self.base)
            return 401, {"error": "unauthenticated"}, {"www-authenticate": place}
        if headers.get("mcp-protocol-version") not in (None,) + VERSIONS:
            return 400, {"jsonrpc": "2.0", "id": None, "error": {"code": -32600, "message": "unsupported"}}, {}
        if "id" not in message:
            return 202, None, {}
        asked, params = message["method"], message.get("params") or {}
        if asked == "initialize":
            version = params["protocolVersion"] if params["protocolVersion"] in VERSIONS else VERSIONS[-1]
            result = {"protocolVersion": self.changed.get("version", version), "capabilities": {"tools": {"listChanged": False}},
                      "serverInfo": {"name": "kagiroi-resident", "title": "Kagiroi", "version": "0"},
                      "instructions": "作業: " + TASK}
        elif asked == "tools/list":
            result = {"tools": [{"name": "kagiroi_describe", "title": "Kagiroi describe", "description": "d",
                                 "inputSchema": self.changed.get("schema", {
                                     "type": "object", "properties": {"task_id": {"enum": [TASK]}, "request_id": {"type": "string"}},
                                     "required": ["task_id", "request_id"]}), "annotations": {"readOnlyHint": True}}]}
        elif asked == "tools/call" and params["name"] == "kagiroi_describe" and params["arguments"]["task_id"] == TASK:
            result = {"content": [{"type": "text", "text": "{}"}], "structuredContent": {}, "isError": False}
        else:
            return 200, {"jsonrpc": "2.0", "id": message["id"], "error": {"code": -32601, "message": "method not found"}}, {}
        return 200, {"jsonrpc": "2.0", "id": message["id"], "result": result}, {}


def browse(page):
    """The browser: the authorization page, then where it sends us."""
    for _ in range(2):
        parsed = urllib.parse.urlsplit(page)
        connection = http.client.HTTPConnection("127.0.0.1", parsed.port, timeout=5)
        connection.request("GET", parsed.path + "?" + parsed.query)
        page = connection.getresponse().getheader("location")
        connection.close()
        if page is None:
            break
    return True


class HermesShapeTest(unittest.TestCase):
    def run_shape(self, **changed):
        entrance = Entrance(**changed)
        self.addCleanup(entrance.close)
        out = io.StringIO()
        shape.rehearsal.DECISION_WAIT_S = 0.3
        status = shape.main(["--url", entrance.url], out=out, opener=browse)
        return entrance, status, out.getvalue()

    def test_it_sends_what_hermes_sends(self):
        entrance, status, said = self.run_shape()
        self.assertEqual(status, 0, said)
        for sent, wanted in zip(entrance.seen, WIRE):
            self.assertEqual(sent[:3], wanted[:3])
            if wanted[3] is not None:
                self.assertEqual(sent[3], wanted[3], wanted[0])
        # Then its own: one read, one renewal of the key, one read with the new one.
        self.assertEqual([sent[:2] for sent in entrance.seen[len(WIRE):]],
                         [("POST /mcp", "tools/call"), ("POST /oauth/token", None), ("POST /mcp", "tools/call")])
        self.assertEqual(entrance.seen[-2][2], ["client_id", "grant_type", "refresh_token", "resource"])
        fields = [sent[4] for sent in entrance.seen]
        self.assertEqual((fields[3]["application_type"], fields[3]["scope"], fields[4]["prompt"]),
                         ("native", "resident offline_access", "consent"))
        self.assertEqual(fields[7]["params"]["protocolVersion"], "2025-11-25")
        self.assertEqual(len(fields[5]["code_verifier"]), 128)
        self.assertNotIn("Muse", fields[3]["client_name"])
        for secret in (CODE,) + KEYS[0] + KEYS[1]:
            self.assertNotIn(secret, said)

    def test_each_mismatch_is_named_and_stops_the_run(self):
        for changed, text in (
                ({"name": "https://kagiroi.example"}, "--public-url"), ({"issuer": "http://127.0.0.1:1"}, "許可のサーバー"),
                ({"iss": "http://127.0.0.1:1"}, "許可されませんでした"), ({"no_renewal": True}, "更新の鍵がありません"),
                ({"version": "2026-07-28"}, "話し方の版"), ({"schema": {"type": "object", "properties": {}, "required": ["x"]}}, "required x"),
                ({"schema": {"type": "object", "properties": {"x": {"$ref": "#/a"}}}}, "$ref")):
            entrance, status, said = self.run_shape(**changed)
            self.assertEqual(status, 1, said)
            self.assertIn(text, said)
            self.assertFalse([sent for sent in entrance.seen if sent[1] == "tools/call"], text)

    def test_only_this_mac_is_asked(self):
        for url in ("https://127.0.0.1:1/mcp", "http://localhost:1/mcp", "http://192.168.0.5:1/mcp", "http://127.0.0.1:1/",
                    "http://127.0.0.1.example:1/mcp", "http://127.0.0.1:99999/mcp"):
            out = io.StringIO()
            self.assertEqual(shape.main(["--url", url], out=out, opener=self.fail), 1, url)
            self.assertIn("このMacの", out.getvalue())


if __name__ == "__main__":
    unittest.main()
