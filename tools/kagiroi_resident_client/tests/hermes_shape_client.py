#!/usr/bin/env python3
"""A test client that asks the residents' entrance exactly as Hermes does.

Hermes Agent (v364f658202) connects with the MCP Python SDK 2.3.0. This
program sends the same requests in the same order, with the same headers and
fields: `server/discover` first, both metadata documents, dynamic registration
of a native loopback client, the authorization page with `prompt=consent`,
the code, `initialize` with 2025-11-25, `tools/list`, one read, and one
renewal of the key. It names itself a test client, not Muse, and records
nothing in the 作業.

It is for an ISOLATED run of the entrance, before a real Hermes is let near
it. Like the rehearsal client it keeps every secret in memory and asks only
http://127.0.0.1:<port>. Python 3.9 standard library only:

  /usr/bin/python3 -I -S hermes_shape_client.py --url http://127.0.0.1:12082/mcp
"""

from __future__ import annotations

import argparse
import http.client
import importlib.util
import json
import os
import re
import secrets
import sys
import urllib.parse
import webbrowser

sys.dont_write_bytecode = True

_PATH = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "rehearsal_client.py")
_spec = importlib.util.spec_from_file_location("kagiroi_rehearsal_client", _PATH)
rehearsal = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(rehearsal)
Stop = rehearsal.Stop

CLIENT_NAME = "Hermesの形の試験クライアント"
CLIENT_INFO = {"name": "mcp", "version": "0.1.0"}
NEWEST, HANDSHAKE = "2026-07-28", "2025-11-25"
SCOPE = "resident offline_access"
URL = re.compile(r"http://127\.0\.0\.1:([1-9][0-9]{0,4})/mcp")
UNRESERVED = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~"
# JSON Schema words Hermes and the model servers behind it are given.
SCHEMA_TYPES = {"object", "array", "string", "integer", "number", "boolean", "null"}


def need(condition, text):
    if not condition:
        raise Stop("食い違い: " + text)


def schema_faults(schema, at="inputSchema"):
    """What Hermes would have to repair, or a model server refuse."""
    if not isinstance(schema, dict):
        return [at + " is not an object"]
    faults = []
    kinds = schema.get("type")
    kinds = kinds if isinstance(kinds, list) else [kinds]
    if any(kind is not None and kind not in SCHEMA_TYPES for kind in kinds):
        faults.append(at + ".type")
    if "$ref" in schema:
        faults.append(at + ".$ref")
    properties = schema.get("properties", {})
    if not isinstance(properties, dict):
        return faults + [at + ".properties"]
    faults += [at + ".required " + name for name in schema.get("required", []) if name not in properties]
    for name, inner in properties.items():
        faults += schema_faults(inner, at + "." + name)
    if isinstance(schema.get("items"), dict):
        faults += schema_faults(schema["items"], at + "[]")
    for word in ("anyOf", "oneOf", "allOf"):
        for index, inner in enumerate(schema.get(word, [])):
            faults += schema_faults(inner, f"{at}.{word}[{index}]")
    return faults


class HermesShape:
    def __init__(self, url, opener=webbrowser.open):
        match = URL.fullmatch(url)
        if not match or int(match.group(1)) > 65535:
            raise Stop("このMacの http://127.0.0.1:<番号>/mcp だけを使えます")
        self.url, self.port = url, int(match.group(1))
        self.base = url[:-len("/mcp")]
        self.opener = opener
        self.token = self.renewal = None
        self.request = 0

    def send(self, method, path, headers, body=None):
        sent = {"accept": "*/*", "accept-encoding": "gzip, deflate", "connection": "keep-alive",
                "user-agent": "python-httpx2/2.0", **headers}
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=rehearsal.TIMEOUT_S)
        try:
            connection.putrequest(method, path, skip_accept_encoding=True)
            for name, value in sent.items():
                connection.putheader(name, value)
            if body is not None:
                connection.putheader("content-length", str(len(body)))
            connection.endheaders(body)
            response = connection.getresponse()
            data = response.read(rehearsal.MAX_ANSWER_BYTES + 1)
            answered = {name.lower(): value for name, value in response.getheaders()}
        finally:
            connection.close()
        try:
            answer = json.loads(data.decode("utf-8")) if data else {}
        except ValueError:
            answer = {}
        return response.status, answer if isinstance(answer, dict) else {}, answered

    def rpc(self, method, params=None, version=None, notify=False):
        message = {"jsonrpc": "2.0"}
        if not notify:
            self.request += 1
            message["id"] = self.request
        message["method"] = method
        if params is not None:
            message["params"] = params
        headers = {"accept": "application/json, text/event-stream", "content-type": "application/json"}
        if version:
            headers["mcp-protocol-version"] = version
        if version == NEWEST:
            headers["mcp-method"] = method
        if self.token:
            headers["authorization"] = "Bearer " + self.token
        body = json.dumps(message, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
        return self.send("POST", "/mcp", headers, body)

    def discover(self):
        return self.rpc("server/discover", {"_meta": {
            "io.modelcontextprotocol/protocolVersion": NEWEST,
            "io.modelcontextprotocol/clientInfo": CLIENT_INFO,
            "io.modelcontextprotocol/clientCapabilities": {}}}, version=NEWEST)

    def find(self):
        status, _, headers = self.discover()
        named = re.search(r'resource_metadata="([^"]+)"', headers.get("www-authenticate", ""))
        need(status == 401 and named, "鍵のない要求に、401と許可の案内が返りません")
        need(named.group(1).startswith(self.base + "/"), "入口が、別の名前を名乗っています（--public-url なしで起動してください）")
        asked = {"mcp-protocol-version": NEWEST}
        status, resource, _ = self.send("GET", named.group(1)[len(self.base):], asked)
        need(status == 200 and resource.get("resource") == self.url, "resource が、つないだURLと同じではありません")
        self.issuer = (resource.get("authorization_servers") or [None])[0]
        need(self.issuer == self.base, "許可のサーバーが、この入口ではありません")
        status, server, _ = self.send("GET", "/.well-known/oauth-authorization-server", asked)
        need(status == 200 and server.get("issuer") == self.issuer, "issuer が一致しません")
        need("S256" in server.get("code_challenge_methods_supported", []), "PKCE（S256）がありません")
        need("offline_access" in server.get("scopes_supported", []), "続けて使う許可がありません")
        need(server.get("client_id_metadata_document_supported") is False, "登録のしかたが違います")
        self.paths = {}
        for name in ("registration", "authorization", "token"):
            place = server.get(name + "_endpoint") or ""
            need(place.startswith(self.base + "/"), name + " の行き先が、この入口ではありません")
            self.paths[name] = place[len(self.base):]

    def register(self):
        self.landing = rehearsal.Landing(secrets.token_urlsafe(32), self.issuer)
        asked = {"redirect_uris": [self.landing.redirect_uri], "token_endpoint_auth_method": "none",
                 "grant_types": ["authorization_code", "refresh_token"], "response_types": ["code"],
                 "application_type": "native", "scope": SCOPE, "client_name": CLIENT_NAME}
        body = json.dumps(asked, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
        status, answer, _ = self.send("POST", self.paths["registration"],
                                      {"content-type": "application/json"}, body)
        self.client = answer.get("client_id")
        need(status == 201 and rehearsal.CLIENT_ID.fullmatch(str(self.client or "")), f"登録を断られました（{status}）")
        need(answer.get("redirect_uris") == asked["redirect_uris"], "戻り先が、登録したものと違います")
        need(answer.get("token_endpoint_auth_method") == "none", "クライアントの秘密を求められました")

    def open_page(self):
        self.verifier = "".join(secrets.choice(UNRESERVED) for _ in range(128))
        digest = rehearsal.hashlib.sha256(self.verifier.encode("ascii")).digest()
        page = self.base + self.paths["authorization"] + "?" + urllib.parse.urlencode({
            "response_type": "code", "client_id": self.client, "redirect_uri": self.landing.redirect_uri,
            "state": self.landing.state, "code_challenge": rehearsal.base64url(digest),
            "code_challenge_method": "S256", "resource": self.url, "scope": SCOPE, "prompt": "consent"})
        need(self.opener(page), "ブラウザを開けませんでした")

    def wait_for_decision(self):
        done = self.landing.done.wait(rehearsal.DECISION_WAIT_S)
        self.landing.close()
        if not done or self.landing.refused:
            raise Stop("許可されませんでした")

    def take_key(self, grant):
        form = {"grant_type": grant, "client_id": self.client, "resource": self.url}
        if grant == "authorization_code":
            form.update(code=self.landing.code, redirect_uri=self.landing.redirect_uri, code_verifier=self.verifier)
            self.landing.code = self.verifier = None
        else:
            form["refresh_token"] = self.renewal
        status, answer, _ = self.send("POST", self.paths["token"],
                                      {"content-type": "application/x-www-form-urlencoded"},
                                      urllib.parse.urlencode(form).encode("ascii"))
        need(status == 200, f"鍵を受け取れませんでした（{status}）")
        need(str(answer.get("token_type", "")).lower() == "bearer", "鍵の種類が違います")
        need(set(str(answer.get("scope", SCOPE)).split()) <= set(SCOPE.split()), "頼んでいない許可が付いています")
        old, self.token, self.renewal = self.token, answer.get("access_token"), answer.get("refresh_token")
        need(isinstance(self.token, str) and self.token != old, "鍵がありません")
        need(isinstance(self.renewal, str), "続けて使う許可を頼んだのに、更新の鍵がありません")
        need(isinstance(answer.get("expires_in"), int), "鍵の期限が分かりません")

    def talk(self):
        status, answer, _ = self.discover()
        need(status == 200 and (answer.get("error") or {}).get("code") == -32601,
             "server/discover を知らないことが、伝わりません")
        status, answer, _ = self.rpc("initialize", {
            "protocolVersion": HANDSHAKE, "capabilities": {}, "clientInfo": CLIENT_INFO})
        hello = answer.get("result") or {}
        need(status == 200 and hello.get("protocolVersion") == HANDSHAKE, "話し方の版が合いません")
        need("tools" in (hello.get("capabilities") or {}), "道具があると名乗りません")
        status, _, _ = self.rpc("notifications/initialized", version=HANDSHAKE, notify=True)
        need(status == 202, "始めの知らせを断られました")
        status, answer, _ = self.rpc("tools/list", version=HANDSHAKE)
        result = answer.get("result") or {}
        tools = result.get("tools") or []
        need(status == 200 and tools and not result.get("nextCursor"), "道具の一覧がありません")
        for tool in tools:
            need(re.fullmatch(r"kagiroi_[a-z_]{1,48}", str(tool.get("name"))), "道具の名前が合いません")
            faults = schema_faults(tool.get("inputSchema"))
            need(not faults, str(tool.get("name")) + " の入力の形: " + ", ".join(faults[:3]))
        named = rehearsal.TASK_ID.search(str(hello.get("instructions") or ""))
        need(named, "この接続には、任された作業がありません")
        self.task = named.group(0)
        return len(tools)

    def read(self):
        """`describe` is answered from what is there and is never recorded."""
        status, answer, _ = self.rpc("tools/call", {
            "name": "kagiroi_describe", "arguments": {
                "task_id": self.task, "request_id": "hermes-shape-" + secrets.token_hex(16)}}, version=HANDSHAKE)
        result = answer.get("result") or {}
        need(status == 200 and not result.get("isError") and result.get("content"), "読み取りを断られました")


def run(shape, say):
    say("Hermesの形の試験クライアント（このMacの中だけ・Museではありません）")
    shape.find()
    say("1/7 案内と、2つの説明を読めました")
    shape.register()
    say("2/7 登録できました")
    shape.open_page()
    say("3/7 許可の画面を開きました。招待コードと、作業画面の許可を待っています")
    shape.wait_for_decision()
    shape.take_key("authorization_code")
    say("4/7 鍵を受け取りました")
    say(f"5/7 話し方が合いました（道具 {shape.talk()} 個、入力の形に食い違いなし）")
    shape.read()
    say("6/7 作業の説明を読めました（記録は残りません）")
    shape.take_key("refresh_token")
    shape.read()
    say("7/7 鍵を更新して、もう一度読めました")
    say("食い違いはありませんでした。作業画面で、この接続の鍵を無効にしてください")


def main(argv=None, out=None, opener=webbrowser.open):
    out = sys.stdout if out is None else out
    parser = argparse.ArgumentParser(description="Hermesと同じ形で外部AIの入口に話しかけ、食い違いを探します")
    parser.add_argument("--url", required=True, help="隔離して起動した入口の http://127.0.0.1:<番号>/mcp")
    options = parser.parse_args(argv)

    def say(text):
        print(text, file=out, flush=True)

    try:
        run(HermesShape(options.url, opener), say)
    except Stop as stop:
        say(str(stop))
        return 1
    except KeyboardInterrupt:
        say("終わりました")
        return 1
    except (OSError, http.client.HTTPException):
        say("入口に届きません")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
