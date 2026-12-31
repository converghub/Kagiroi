#!/usr/bin/env python3
"""Tests of the setup of a Hermes profile for the residents' entrance.

Standard library only. Run with
`/usr/bin/python3 -I -S tools/kagiroi_resident_client/tests/local_ai_setup_test.py`.
A stand-in `hermes` in a temporary directory keeps profiles and settings the
way Hermes does and writes down every call; the installed one is never run.
One case starts it as a program; the others run its text in this process.
"""

from __future__ import annotations

import contextlib
import http.server
import importlib.util
import io
import json
import os
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest import mock

sys.dont_write_bytecode = True

TOOL = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "local_ai_setup.py")
spec = importlib.util.spec_from_file_location("kagiroi_local_ai_setup", TOOL)
setup = importlib.util.module_from_spec(spec)
spec.loader.exec_module(setup)

URL = "http://127.0.0.1:12082/mcp"
SECRET = "sk-never-shown-0123456789"

STAND_IN = '''#!/usr/bin/python3 -IS
import json, os, sys
root = os.environ.get("HERMES_HOME") or os.path.join(os.environ["HOME"], ".hermes")
args = sys.argv[1:]
with open(os.path.join(root, "calls.jsonl"), "a") as log:
    log.write(json.dumps({"args": args, "env": sorted(os.environ)}) + "\\n")
def path(name):
    return root if name == "default" else os.path.join(root, "profiles", name)
def load(name):
    try:
        return json.load(open(os.path.join(path(name), "settings.json")))
    except FileNotFoundError:
        return {}
if os.path.exists(os.path.join(root, "refuse")) and open(os.path.join(root, "refuse")).read() in " ".join(args):
    print("SECRET-IN-OUTPUT")
    sys.stderr.write("SECRET-IN-OUTPUT")
    sys.exit(1)
if args[:2] == ["profile", "create"]:
    os.makedirs(path(args[2]))
    with open(os.path.join(path(args[2]), "profile.yaml"), "w") as handle:
        handle.write("description: " + args[args.index("--description") + 1] + "\\n")
    print("Profile created")
elif args[0] == "-p" and args[2:4] == ["config", "set"]:
    kept = load(args[1])
    try:
        kept[args[4]] = json.loads(args[5])
    except ValueError:
        kept[args[4]] = args[5]
    json.dump(kept, open(os.path.join(path(args[1]), "settings.json"), "w"))
    print("Set " + args[4])
elif args[0] == "-p" and args[2:5] == ["config", "get", "--json"]:
    kept = load(args[1])
    if args[5] not in kept:
        sys.exit(1)
    print("notice")
    print(json.dumps(kept[args[5]]))
elif args[0] == "-p" and args[2:4] == ["tools", "list"]:
    # As Hermes: a plugin of its own is on until someone turned it off.
    off = load(args[1]).get("off", [])
    print("Built-in toolsets (cli):\\n  \\x1b[31m✗ disabled\\x1b[0m  terminal  Terminal & Processes\\n\\nPlugin toolsets (cli):")
    for name in ("a2a", "mobile_device"):
        print("  " + ("✗ disabled" if name == "a2a" or name in off else "\\x1b[32m✓ enabled\\x1b[0m") + "  " + name + "  Plugin")
    print("\\nMCP servers:\\n  kagiroi  all tools enabled")
elif args[0] == "-p" and args[2:4] == ["tools", "disable"]:
    kept = load(args[1])
    if not os.path.exists(os.path.join(root, "stubborn")):
        kept["off"] = kept.get("off", []) + [args[4]]
    json.dump(kept, open(os.path.join(path(args[1]), "settings.json"), "w"))
else:
    sys.exit(64)
'''


def in_process(command, stdin, stdout, stderr, env, timeout):
    """subprocess.run of the stand-in, without a process."""
    said, code = io.StringIO(), 0
    with mock.patch.dict(os.environ, env, clear=True), mock.patch.object(sys, "argv", command), \
            contextlib.redirect_stdout(said), contextlib.redirect_stderr(io.StringIO()):
        try:
            exec(compile(STAND_IN, "hermes", "exec"), {})
        except SystemExit as end:
            code = end.code
    return subprocess.CompletedProcess(command, code, said.getvalue().encode("utf-8"))


class LocalAiSetupTest(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.home = os.path.join(self.directory.name, ".hermes")
        os.makedirs(os.path.join(self.home, "profiles", "daily"))
        self.write("settings.json", {"model.default": "Muse-Glimmer", "model.base_url": "http://127.0.0.1:8080/v1",
                                     "model.api_key": SECRET})
        self.write("profiles/daily/settings.json", {"model.default": "everyday"})
        self.program = os.path.join(self.directory.name, "hermes")
        with open(self.program, "w", encoding="utf-8") as handle:
            handle.write(STAND_IN)
        os.chmod(self.program, 0o700)
        environment = {"HOME": self.directory.name, "PATH": "/usr/bin:/bin", "OPENAI_API_KEY": SECRET,
                       "HERMES_TUI_GATEWAY_URL": "http://127.0.0.1:1", "HERMES_PROFILE": "daily"}
        patch = mock.patch.dict(os.environ, environment, clear=True)
        patch.start()
        self.addCleanup(patch.stop)

    def write(self, name, value):
        with open(os.path.join(self.home, name), "w", encoding="utf-8") as handle:
            handle.write(value if isinstance(value, str) else json.dumps(value))

    def read(self, name):
        with open(os.path.join(self.home, name), "r", encoding="utf-8") as handle:
            return json.load(handle)

    def run_tool(self, *arguments, profiles=("kagiroi-muse",), url=URL, run=in_process):
        out = io.StringIO()
        argv = ["hermes", "--hermes", self.program, "--url", url]
        for profile in profiles:
            argv += ["--profile", profile]
        status = setup.main(argv + list(arguments), out=out, run=run)
        return status, out.getvalue()

    def calls(self):
        try:
            with open(os.path.join(self.home, "calls.jsonl"), "r", encoding="utf-8") as handle:
                return [json.loads(line) for line in handle]
        except FileNotFoundError:
            return []

    def tree(self):
        kept = {}
        for directory, _, names in os.walk(self.home):
            for name in names:
                with open(os.path.join(directory, name), "rb") as handle:
                    kept[os.path.relpath(os.path.join(directory, name), self.home)] = handle.read()
        return kept

    def test_without_apply_nothing_runs_and_nothing_is_written(self):
        before = self.tree()
        status, said = self.run_tool()
        self.assertEqual((status, self.calls(), self.tree()), (0, [], before))
        self.assertIn("hermes profile create kagiroi-muse --no-alias --no-skills --no-credentials", said)
        self.assertIn("hermes -p kagiroi-muse config set mcp_servers.kagiroi.url " + URL, said)
        self.assertIn("まだ何も変えていません", said)

    def test_apply_makes_a_profile_of_its_own_with_the_entrance_and_the_local_model(self):
        before = self.tree()
        status, said = self.run_tool("--apply", run=subprocess.run)
        self.assertEqual(status, 0, said)
        self.assertEqual(self.read("profiles/kagiroi-muse/settings.json"), {
            "model.provider": "custom", "model.base_url": "http://127.0.0.1:8080/v1", "model.default": "Muse-Glimmer",
            "mcp_servers.kagiroi.url": URL, "mcp_servers.kagiroi.auth": "oauth",
            "mcp_servers.kagiroi.oauth.client_name": "Hermes (kagiroi-muse)",
            "mcp_servers.kagiroi.oauth.timeout": 1800, "platform_toolsets.cli": ["kagiroi"], "off": ["mobile_device"]})
        after = self.tree()
        self.assertEqual({name: after[name] for name in before}, before)
        calls = [call["args"] for call in self.calls()]
        self.assertEqual(calls[2], ["profile", "create", "kagiroi-muse", "--no-alias", "--no-skills",
                                    "--no-credentials", "--description", setup.MARK])
        # Two settings of the everyday profile are read, none of it is written, and nothing logs in.
        self.assertEqual([args for args in calls if "default" in args[:2]],
                         [["-p", "default", "config", "get", "--json", key] for key in ("model.default", "model.base_url")])
        self.assertFalse([args for args in calls if "mcp" in args or "auth" in args[:3]])
        self.assertIn("hermes -p kagiroi-muse mcp login kagiroi", said)
        self.assertIn("hermes profile delete kagiroi-muse", said)
        self.assertNotIn(SECRET, said)

    def test_no_key_and_no_hermes_setting_of_this_shell_reaches_hermes(self):
        self.run_tool("--apply")
        for call in self.calls():
            self.assertFalse([name for name in call["env"] if name.startswith("HERMES_") or name.endswith("_KEY")])

    def test_a_second_run_changes_nothing(self):
        self.run_tool("--apply")
        first, before = len(self.calls()), self.tree()
        status, said = self.run_tool("--apply")
        self.assertEqual(status, 0, said)
        self.assertFalse([call for call in self.calls()[first:] if {"create", "set", "disable"} & set(call["args"])])
        after = self.tree()
        after.pop("calls.jsonl"), before.pop("calls.jsonl")
        self.assertEqual(after, before)

    def test_a_tool_that_stays_on_beside_the_entrance_stops_the_setup(self):
        self.write("stubborn", "")
        status, said = self.run_tool("--apply")
        self.assertEqual(status, 1)
        self.assertIn("mobile_device", said)
        self.assertNotIn("mcp login", said)
        # A list it cannot read is no proof that nothing else is on.
        os.unlink(os.path.join(self.home, "stubborn"))
        self.write("refuse", "tools list")
        status, said = self.run_tool("--apply")
        self.assertEqual(status, 1)
        self.assertIn("使える道具を確かめられません", said)
        self.assertNotIn("SECRET-IN-OUTPUT", said)

    def test_a_model_that_reads_too_little_is_told_before_the_login(self):
        answers = []

        class Models(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                self.send_response(200)
                self.end_headers()
                self.wfile.write(answers[-1] if self.path == "/v1/models" else b"")

            def log_message(self, *_):
                pass

        server = http.server.HTTPServer(("127.0.0.1", 0), Models)
        self.addCleanup(server.server_close)
        threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.01}, daemon=True).start()
        self.addCleanup(server.shutdown)
        model = ("--apply", "--model", "Muse-Glimmer", "--model-url", f"http://127.0.0.1:{server.server_port}/v1")
        for size, told in ((32768, True), (65536, False), (None, False)):
            answers.append(json.dumps({"data": [{"id": "Muse-Glimmer", "meta": {"n_ctx": size}}]}).encode())
            status, said = self.run_tool(*model)
            self.assertEqual((status, "--ctx-size" in said), (0, told), said)
        self.assertIn("mcp login", said)
        for answer in (b"", b"[]", b'{"data": []}', b"<html>"):
            answers.append(answer)
            self.assertEqual(self.run_tool(*model)[0], 0, answer)

    def test_several_ais_get_a_profile_each_and_one_refusal_makes_none(self):
        status, said = self.run_tool("--apply", profiles=("kagiroi-muse", "kagiroi-muse-2"))
        self.assertEqual(status, 0, said)
        names = [self.read("profiles/" + name + "/settings.json")["mcp_servers.kagiroi.oauth.client_name"]
                 for name in ("kagiroi-muse", "kagiroi-muse-2")]
        self.assertEqual(names, ["Hermes (kagiroi-muse)", "Hermes (kagiroi-muse-2)"])
        os.makedirs(os.path.join(self.home, "profiles", "kagiroi-mine"))
        count = len(self.calls())
        status, said = self.run_tool("--apply", profiles=("kagiroi-new", "kagiroi-mine"))
        self.assertEqual((status, len(self.calls())), (1, count))
        self.assertFalse(os.path.exists(os.path.join(self.home, "profiles", "kagiroi-new")))
        self.assertIn("この道具が作ったものではない", said)

    def test_a_profile_it_did_not_make_is_never_changed(self):
        for name, text in (("kagiroi-other", "description: my notes\n"), ("kagiroi-near", "description: not kagiroi local_ai_setup v1 at all\n")):
            os.makedirs(os.path.join(self.home, "profiles", name))
            self.write("profiles/" + name + "/profile.yaml", text)
        # Even a marked directory is not taken through a link: it lies somewhere else.
        elsewhere = os.path.join(self.home, "elsewhere")
        os.makedirs(elsewhere)
        self.write("elsewhere/profile.yaml", "description: " + setup.MARK + "\n")
        os.symlink(elsewhere, os.path.join(self.home, "profiles", "kagiroi-link"))
        before = self.tree()
        for name in ("kagiroi-other", "kagiroi-near", "kagiroi-link", "daily", "default", "kagiroi-", "kagiroi-../daily"):
            self.assertEqual(self.run_tool("--apply", profiles=(name,))[0], 1, name)
        self.assertEqual(self.run_tool("--apply", profiles=("kagiroi-a", "kagiroi-a"))[0], 1)
        self.assertEqual((self.calls(), self.tree()), ([], before))

    def test_only_an_entrance_on_this_mac_is_taken(self):
        for url in ("https://127.0.0.1:12082/mcp", "http://localhost:12082/mcp", "http://192.168.0.5:12082/mcp",
                    "http://127.0.0.1.example:12082/mcp", "http://127.0.0.1:12082/mcp?x=1", "http://127.0.0.1:12082/mcp\n",
                    "http://user@127.0.0.1:12082/mcp", "http://127.0.0.1:70000/mcp", "http://127.0.0.1/mcp",
                    "http://0.0.0.0:12082/mcp", "https://kagiroi.example/mcp"):
            self.assertEqual(self.run_tool("--apply", url=url)[0], 1, url)
        self.assertEqual(self.calls(), [])

    def test_a_model_elsewhere_is_refused_before_anything_is_made(self):
        for address in ("https://api.example/v1", "http://127.0.0.1.example:8080/v1", "http://me:" + SECRET + "@127.0.0.1:8080/v1",
                        "http://10.0.0.2:8080/v1", "http://127.0.0.1/v1", "http://127.0.0.1:x/v1"):
            self.write("settings.json", {"model.default": "Muse-Glimmer", "model.base_url": address})
            status, said = self.run_tool("--apply")
            self.assertEqual(status, 1, address)
            self.assertNotIn(SECRET, said)
            self.assertEqual(self.run_tool("--apply", "--model", "m", "--model-url", address)[0], 1, address)
        self.assertFalse(os.path.exists(os.path.join(self.home, "profiles", "kagiroi-muse")))
        for address in ("http://localhost:8080/v1", "http://[::1]:8080/v1"):
            self.assertEqual(self.run_tool("--model", "Muse-Glimmer", "--model-url", address)[0], 0, address)

    def test_a_failure_stops_there_says_which_line_and_repeats_nothing_hermes_said(self):
        self.write("refuse", "mcp_servers.kagiroi.auth oauth")
        status, said = self.run_tool("--apply")
        self.assertEqual(status, 1)
        self.assertIn("hermes -p kagiroi-muse config set mcp_servers.kagiroi.auth oauth", said)
        self.assertNotIn("SECRET-IN-OUTPUT", said)
        self.assertNotIn("mcp login", said)
        os.unlink(os.path.join(self.home, "refuse"))
        status, said = self.run_tool("--apply")
        self.assertEqual(status, 0, said)
        self.assertEqual(sum("create" in call["args"] for call in self.calls()), 1)

    def test_an_isolated_home_is_named_in_every_line(self):
        other = os.path.join(self.directory.name, "trial home")
        os.makedirs(other)
        before = self.tree()
        status, said = self.run_tool("--apply", "--hermes-home", other, "--model", "Muse-Glimmer",
                                     "--model-url", "http://127.0.0.1:8080/v1")
        self.assertEqual(status, 0, said)
        self.assertTrue(os.path.isdir(os.path.join(other, "profiles", "kagiroi-muse")))
        self.assertEqual(self.tree(), before)
        lines = [line for line in said.splitlines() if "hermes " in line and line.startswith("  ")]
        self.assertTrue(lines)
        self.assertTrue(all("HERMES_HOME='" + other + "' hermes " in line for line in lines if "使う道具" not in line), said)
        with mock.patch.dict(os.environ, {"HERMES_HOME": self.home}):
            self.assertEqual(self.run_tool("--apply")[0], 1)


if __name__ == "__main__":
    unittest.main()
