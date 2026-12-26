#!/usr/bin/env python3
"""A stand-in for the Mac's work server that answers `GET /owner/desktop-view`
from a fixed script, for recording the desktop's copy of the external AIs.

The script (`desktop_view_script.json` next to this file) is a list of steps:
what to answer and for how many seconds. The clock starts at the first GET,
so the time the desktop takes to boot does not use up the steps. After the
last step the last answer stays. Listens on 127.0.0.1 only and holds no
secret; times written as 0 are filled with the time of the answer.

    python3 -I -S scripts/tests/fixtures/desktop_view_fixture_server.py --port 12081
    python3 -I -S scripts/kagiroi_dawn_record.py record --workbench 127.0.0.1:12081 ...
"""

import argparse
import copy
import http.server
import json
import pathlib
import sys
import threading
import time

SCRIPT = pathlib.Path(__file__).with_name("desktop_view_script.json")
SOURCE_PATH = "/owner/desktop-view"
EXPIRES_AFTER_MS = 41 * 60 * 1000
GENERATION_MS = 60 * 60 * 1000


def load_steps(path):
    script = json.loads(pathlib.Path(path).read_text(encoding="utf-8"))
    if script.get("format") != "kagiroi.desktop.host_view.fixture_script.v1":
        raise SystemExit(f"{path}: not a desktop view fixture script")
    steps = script["steps"]
    if not steps or any(step["seconds"] <= 0 for step in steps):
        raise SystemExit(f"{path}: every step lasts a positive number of seconds")
    return steps


def step_at(steps, elapsed_s):
    """The step the script stands at `elapsed_s` seconds after it began."""
    at = 0.0
    for step in steps:
        at += step["seconds"]
        if elapsed_s < at:
            return step
    return steps[-1]


def filled(body, now_ms):
    body = copy.deepcopy(body)
    if body["observed_unix_ms"] == 0:
        body["observed_unix_ms"] = now_ms
    if body["generation_ends_unix_ms"] == 0:
        body["generation_ends_unix_ms"] = now_ms + GENERATION_MS
    for row in body["rows"]:
        if row["expires_unix_ms"] == 0:
            row["expires_unix_ms"] = now_ms + EXPIRES_AFTER_MS
    return body


class Script:
    def __init__(self, steps):
        self.steps = steps
        self.began = None
        self.told = None
        self.lock = threading.Lock()

    def answer(self):
        with self.lock:
            now = time.monotonic()
            if self.began is None:
                self.began = now
            step = step_at(self.steps, now - self.began)
            if step["name"] != self.told:
                self.told = step["name"]
                print(f"{now - self.began:6.1f}s  {step['name']}: {step.get('about', '')}", flush=True)
        if step["body"] is None:
            return step["status"], b""
        body = filled(step["body"], int(time.time() * 1000))
        return step["status"], json.dumps(body, ensure_ascii=False).encode("utf-8")


def handler_for(script):
    class Handler(http.server.BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def do_GET(self):
            if self.path != SOURCE_PATH:
                status, body = 404, b""
            else:
                status, body = script.answer()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(body)
            self.close_connection = True

        def log_message(self, *_):
            pass

    return Handler


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--port", type=int, default=12081, help="the loopback port to listen on")
    parser.add_argument("--script", default=str(SCRIPT), help="the steps to answer")
    arguments = parser.parse_args(argv)
    script = Script(load_steps(arguments.script))
    server = http.server.ThreadingHTTPServer(("127.0.0.1", arguments.port), handler_for(script))
    total = sum(step["seconds"] for step in script.steps)
    print(f"desktop view fixture on 127.0.0.1:{server.server_address[1]} ({len(script.steps)} steps, {total}s from the first GET)", flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
