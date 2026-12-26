#!/usr/bin/env python3
"""つなぐ練習の相手: a mock external AI for one rehearsal on this Mac.

It goes through the same entrance, page, code, destination, six characters,
Touch ID, MCP and stop as a real one, and is always a mock: the owner's page
can record it only as a test client. It registers itself, opens the server's
own authorization page in this Mac's browser, waits for the owner's decision,
then talks once and waits to be stopped.

Tokens, the authorization code and the PKCE verifier live in this process's
memory only; they are never printed, written or put on a command line, and an
error never shows what the server sent. Nothing leaves this Mac: only
http://127.0.0.1:<port> is asked, and only its own authorization page is
opened. Python 3.9 standard library only:

  /usr/bin/python3 -I -S rehearsal_client.py --port 12082 --target QG4G-QCZE

Enter leaves the 作業; Ctrl+C ends without leaving.
"""

from __future__ import annotations

import argparse
import base64
import hashlib
import hmac
import http.client
import http.server
import json
import re
import secrets
import select
import sys
import threading
import time
import urllib.parse
import webbrowser

CLIENT_NAME = "練習用の模擬クライアント"
PROTOCOL_VERSION = "2025-06-18"
TIMEOUT_S = 15
MAX_ANSWER_BYTES = 4 * 1024 * 1024
# An application waits for the owner for at most half an hour.
DECISION_WAIT_S = 30 * 60
CHECK_EVERY_S = 5
TASK_ID = re.compile(r"task-[0-9a-f]{64}")
CLIENT_ID = re.compile(r"[A-Za-z0-9_-]{1,128}")
TARGET = re.compile(r"[A-Z0-9]{4}-[A-Z0-9]{4}")

TITLE = "つなぐ練習（模擬クライアント・このMacの中だけ）"
OLD_COMMAND = "前の起動のコマンドです。コピーし直してください"
PUBLIC_NAME = "この起動は公開の名前を名乗っています。練習は、名乗らない起動で行います"
CLOSED = "入口が閉じているか、混み合っています。作業画面で確かめてください"
REVOKED = "断られました（取り消されています）"
EXPIRED = "鍵の期限が切れました。練習はここまでです"
UNREACHABLE = "サーバーに届きません。終わったのか、まだ動いているのかは分かりません"

DONE_PAGE = (
    "<!doctype html><html lang=\"ja\"><meta charset=\"utf-8\">"
    "<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">"
    "<title>練習の相手</title><p>{}</p></html>"
)


class Stop(Exception):
    """One sentence for the person at the terminal; the rehearsal ends."""


class Entrance:
    """This Mac's residents' entrance: 127.0.0.1 and one port, nothing else."""

    def __init__(self, port):
        self.port = port
        self.base = f"http://127.0.0.1:{port}"

    def ask(self, method, path, token=None, body=None, form=None):
        headers = {"Accept": "application/json"}
        payload = None
        if token is not None:
            headers["Authorization"] = "Bearer " + token
        if body is not None:
            payload = json.dumps(body, ensure_ascii=False).encode("utf-8")
            headers["Content-Type"] = "application/json"
        elif form is not None:
            payload = urllib.parse.urlencode(form).encode("ascii")
            headers["Content-Type"] = "application/x-www-form-urlencoded"
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=TIMEOUT_S)
        try:
            connection.request(method, path, body=payload, headers=headers)
            response = connection.getresponse()
            data = response.read(MAX_ANSWER_BYTES + 1)
            challenge = response.getheader("WWW-Authenticate") or ""
            status = response.status
        finally:
            connection.close()
        try:
            answer = json.loads(data.decode("utf-8")) if data else {}
        except ValueError:
            answer = {}
        return status, answer if isinstance(answer, dict) else {}, challenge

    def local(self, url):
        """The path of a URL on this very entrance, or None."""
        parsed = urllib.parse.urlsplit(url if isinstance(url, str) else "")
        if (parsed.scheme, parsed.netloc) != ("http", f"127.0.0.1:{self.port}") or parsed.fragment:
            return None
        return parsed.path + ("?" + parsed.query if parsed.query else "")


def base64url(data):
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode("ascii")


class Landing:
    """Where the browser returns: one path on 127.0.0.1, for one state."""

    def __init__(self, state, issuer):
        self.state, self.issuer = state, issuer
        self.code = None
        self.refused = False
        self.done = threading.Event()
        landing = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, *args):
                # A request line carries the authorization code: never logged.
                pass

            def do_GET(self):
                text = landing.take(self.path)
                page = DONE_PAGE.format(text).encode("utf-8")
                self.send_response(200 if text != UNASKED else 404)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Content-Security-Policy", "default-src 'none'")
                self.send_header("Cache-Control", "no-store")
                self.send_header("Referrer-Policy", "no-referrer")
                self.send_header("Content-Length", str(len(page)))
                self.end_headers()
                self.wfile.write(page)

        self.server = http.server.HTTPServer(("127.0.0.1", 0), Handler)
        self.redirect_uri = f"http://127.0.0.1:{self.server.server_address[1]}/callback"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def take(self, target):
        parsed = urllib.parse.urlsplit(target)
        query = urllib.parse.parse_qs(parsed.query)
        one = lambda name: (query.get(name) or [""])[0]
        if (parsed.path != "/callback" or self.done.is_set()
                or not hmac.compare_digest(one("state").encode(), self.state.encode())
                or one("iss") not in ("", self.issuer)):
            return UNASKED
        self.code = one("code") or None
        self.refused = self.code is None
        self.done.set()
        return LANDED if self.code else DENIED

    def close(self):
        self.server.shutdown()
        self.server.server_close()


UNASKED = "この画面は、練習の相手が開いたものではありません。"
LANDED = "練習の相手に戻りました。この画面は閉じてかまいません。"
DENIED = "許可されませんでした。この画面は閉じてかまいません。"


class Rehearsal:
    def __init__(self, port, target, say, opener=webbrowser.open, clock=time.monotonic):
        self.entrance = Entrance(port)
        self.target = target
        self.say = say
        self.opener = opener
        self.clock = clock
        self.token = None
        self.expires = None
        self.request = 0
        self.task = None
        self.grant_epoch = None

    # 1/6: the same run of the server, and its own loopback addresses.
    def find(self):
        status, about, _ = self.entrance.ask("GET", "/.well-known/kagiroi-resident")
        if status == 503:
            raise Stop(CLOSED)
        if status != 200 or (self.target and about.get("target_nonce") != self.target):
            raise Stop(OLD_COMMAND)
        status, _, challenge = self.entrance.ask("POST", "/mcp", body={
            "jsonrpc": "2.0", "id": 0, "method": "ping"})
        named = re.search(r'resource_metadata="([^"]+)"', challenge)
        if status != 401 or not named:
            raise Stop(CLOSED if status == 503 else OLD_COMMAND)
        path = self.entrance.local(named.group(1))
        if path is None:
            raise Stop(PUBLIC_NAME)
        _, resource, _ = self.entrance.ask("GET", path)
        _, server, _ = self.entrance.ask("GET", "/.well-known/oauth-authorization-server")
        self.resource = resource.get("resource")
        self.issuer = server.get("issuer")
        self.paths = {name: self.entrance.local(server.get(name + "_endpoint"))
                      for name in ("registration", "authorization", "token")}
        if (self.entrance.local(self.resource) is None or self.issuer != self.entrance.base
                or None in self.paths.values()):
            raise Stop(PUBLIC_NAME)

    # 2/6: dynamic registration, returning to this process only.
    def register(self):
        self.landing = Landing(secrets.token_urlsafe(32), self.issuer)
        status, answer, _ = self.entrance.ask("POST", self.paths["registration"], body={
            "client_name": CLIENT_NAME, "redirect_uris": [self.landing.redirect_uri],
            "grant_types": ["authorization_code", "refresh_token"], "response_types": ["code"],
            "token_endpoint_auth_method": "none"})
        self.client_id = answer.get("client_id")
        if status != 201 or not CLIENT_ID.fullmatch(str(self.client_id or "")):
            raise Stop(CLOSED if status in (429, 503) else "登録を断られました")

    # 3/6: the browser, at this server's own authorization page only.
    def open_page(self):
        self.verifier = secrets.token_urlsafe(48)
        challenge = base64url(hashlib.sha256(self.verifier.encode("ascii")).digest())
        url = self.entrance.base + self.paths["authorization"] + "?" + urllib.parse.urlencode({
            "response_type": "code", "client_id": self.client_id,
            "redirect_uri": self.landing.redirect_uri, "code_challenge": challenge,
            "code_challenge_method": "S256", "resource": self.resource,
            "state": self.landing.state, "scope": "resident"})
        if self.entrance.local(url) is None:
            raise Stop(PUBLIC_NAME)
        if not self.opener(url):
            raise Stop("ブラウザを開けませんでした。既定のブラウザを確かめて、もう一度実行してください")

    # 4/6: the owner decides in the workbench. Nothing is asked meanwhile.
    def wait_for_decision(self):
        if not self.landing.done.wait(DECISION_WAIT_S):
            raise Stop("許可の画面の期限が切れました。もう一度、はじめから実行してください")
        self.landing.close()
        if self.landing.refused:
            raise Stop("許可されませんでした")

    # 5/6: the key, then MCP: initialize, tools, describe, observe.
    def take_key(self):
        status, answer, _ = self.entrance.ask("POST", self.paths["token"], form={
            "grant_type": "authorization_code", "code": self.landing.code,
            "code_verifier": self.verifier, "client_id": self.client_id,
            "redirect_uri": self.landing.redirect_uri, "resource": self.resource})
        self.landing.code = self.verifier = None
        token = answer.get("access_token")
        if status != 200 or not isinstance(token, str):
            raise Stop(CLOSED if status in (429, 503) else "鍵を受け取れませんでした。もう一度、はじめから実行してください")
        self.token = token
        self.expires = self.clock() + max(0, int(answer.get("expires_in") or 0) - 5)

    def rpc(self, method, params=None, notify=False):
        message = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            message["params"] = params
        if not notify:
            self.request += 1
            message["id"] = self.request
        status, answer, _ = self.entrance.ask("POST", "/mcp", token=self.token, body=message)
        if status == 401:
            raise Stop(EXPIRED if self.clock() >= self.expires else REVOKED)
        if status == 503:
            raise Stop(CLOSED)
        if status not in (200, 202) or "error" in answer:
            raise Stop("断られました（この要求は受け付けられませんでした）")
        return answer.get("result") or {}

    def tool(self, kind, task_input=None):
        arguments = {"task_id": self.task, "request_id": "rehearsal-" + secrets.token_hex(16)}
        if kind != "describe":
            arguments["grant_epoch"] = self.grant_epoch
            arguments["input"] = task_input if task_input is not None else {}
        answer = self.rpc("tools/call", {"name": "kagiroi_" + kind, "arguments": arguments})
        content = answer.get("structuredContent") or {}
        if answer.get("isError"):
            code = (content.get("error") or {}).get("code")
            if code in ("not_found_or_forbidden", "unauthenticated"):
                raise Stop(REVOKED)
            if code in ("resources_busy", "generation_lifetime_insufficient"):
                raise Stop(CLOSED)
            raise Stop("断られました（この操作は受け付けられませんでした）")
        return content

    def talk(self):
        hello = self.rpc("initialize", {
            "protocolVersion": PROTOCOL_VERSION, "capabilities": {},
            "clientInfo": {"name": "kagiroi-rehearsal", "version": "1"}})
        self.rpc("notifications/initialized", notify=True)
        tools = self.rpc("tools/list").get("tools") or []
        named = TASK_ID.search(str(hello.get("instructions") or ""))
        if not named or not any(tool.get("name") == "kagiroi_interact" for tool in tools):
            raise Stop("この接続には、任された作業がありません")
        self.task = named.group(0)
        task = (self.tool("describe").get("result") or {}).get("participant", {}).get("task", {})
        self.grant_epoch = task.get("grant_epoch")
        self.tool("observe", {"view": "task"})

    # 6/6: one message, the only thing that is recorded.
    def first_operation(self):
        self.tool("interact", {"panel": "progress", "action": "message", "text": "つながりました"})
        seen = (self.tool("observe", {"view": "task"}).get("result") or {}).get("sequence")
        return seen if isinstance(seen, int) else None

    def still_allowed(self):
        self.tool("observe", {"view": "task"})

    def leave(self):
        self.tool("leave", {})


def enter_pressed(stdin, seconds):
    """Whether a line was typed within `seconds`; a closed input never is."""
    try:
        ready, _, _ = select.select([stdin], [], [], seconds)
    except (OSError, ValueError):
        time.sleep(seconds)
        return False
    if not ready:
        return False
    if stdin.readline() == "":
        time.sleep(seconds)
        return False
    return True


def run(rehearsal, say, wait_enter):
    say(TITLE)
    rehearsal.find()
    say("1/6 入口を確かめました")
    rehearsal.register()
    say("2/6 登録しました")
    rehearsal.open_page()
    say("3/6 ブラウザで許可の画面を開きました")
    say("4/6 許可を待っています（コードは作業画面で作り、許可の画面に入れます）")
    rehearsal.wait_for_decision()
    rehearsal.take_key()
    rehearsal.talk()
    say("5/6 鍵を受け取り、話しかけました")
    sequence = rehearsal.first_operation()
    say("6/6 最初の操作を送りました" + (f"（記録 #{sequence}）" if sequence else ""))
    say("作業画面で「鍵を無効にする」を試せます。Enter で退出、Ctrl+C でこのまま終わります")
    while True:
        if wait_enter(CHECK_EVERY_S):
            rehearsal.leave()
            say("退出しました（鍵はまだ使えます。作業画面で無効にできます）")
            return
        rehearsal.still_allowed()


def arguments(argv):
    parser = argparse.ArgumentParser(
        prog="rehearsal_client.py", description="つなぐ練習の相手（模擬クライアント・このMacの中だけ）")
    parser.add_argument("--port", type=int, required=True, help="外部AIの入口のポート（127.0.0.1）")
    parser.add_argument("--target", help="この起動の入口の目印（作業画面のコマンドに入っています）")
    options = parser.parse_args(argv)
    if not 1 <= options.port <= 65535 or (options.target and not TARGET.fullmatch(options.target)):
        parser.error("作業画面のコマンドを、そのまま貼ってください")
    return options


def main(argv=None, out=None, stdin=None, opener=webbrowser.open):
    out = sys.stdout if out is None else out
    stdin = sys.stdin if stdin is None else stdin
    options = arguments(argv)

    def say(text):
        print(text, file=out, flush=True)

    rehearsal = Rehearsal(options.port, options.target, say, opener=opener)
    try:
        run(rehearsal, say, lambda seconds: enter_pressed(stdin, seconds))
    except Stop as stop:
        say(str(stop))
        return 0 if str(stop) in (REVOKED, EXPIRED) else 1
    except KeyboardInterrupt:
        say("終わりました（退出していません。鍵は残っています）")
        return 0
    except (OSError, http.client.HTTPException):
        say(OLD_COMMAND if rehearsal.token is None else UNREACHABLE)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
