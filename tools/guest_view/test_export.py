"""Owner-selected disclosure and life cycle. Local stdio fixtures only. No guest is started."""

import contextlib
import io
import json
import os
import shutil
from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parents[1] / "apps/abi_resolver")]
import capture
import guest_sampler as guest
import guest_view
import owner
import sampling
import view_client
from test_guest_mcp import INIT, READY, call, data, exchange, rpc
from test_observer import RUN, disk, sample, view


class Export(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.work = self.root / "out/review/fixture"
        self.work.mkdir(mode=0o700, parents=True)
        self.sha = owner.put(self.work, "view.json", view())

    def install(self, **kw):
        policy = owner.descriptor(RUN, False, samples=1, screen=False, **kw)
        self.export = owner.put(self.work, "export.json", policy, replace=True)
        return policy

    def connect(self):
        return owner.Provider(self.work, RUN, self.sha, 900, export_sha=self.export)

    def test_default_shares_overview_only_across_both_routes(self):
        self.install()
        uri = f"kagiroi://guest/{RUN}/2/processes"
        response = exchange(call("overview"), call("section", section="processes"),
                            call("list"), call("search", query="12"),
                            call("read_file", path="/etc/debian_version"), call("screen"),
                            rpc("resources/list"), rpc("resources/read", uri=uri),
                            provider=self.connect())
        overview, section, listing, search, text, screen = map(data, response[:6])
        self.assertEqual(overview["sections"], ["overview"])
        self.assertEqual(overview["file_count"], 0)
        self.assertNotIn("observer_pid", overview["overview"])
        self.assertNotIn("partial_or_unavailable", overview["overview"])
        self.assertEqual(section["error"], "section_unavailable")
        self.assertEqual(listing["entries"], [])
        self.assertEqual(search["total"], 0)
        self.assertEqual(text["error"], "text_unavailable")
        self.assertEqual(screen["error"], "screen_unavailable")
        self.assertEqual([r["name"] for r in response[6]["result"]["resources"]], ["overview"])
        self.assertEqual(response[7]["error"]["code"], -32002)
        self.assertNotIn("/etc/", str(response))

    def test_metadata_grant_cannot_query_file_content_via_search(self):
        self.install(share=["files"])
        rows = list(map(data, exchange(call("list", path="/etc"), call("search", query="12"),
                                       call("read_file", path="/etc/debian_version"),
                                       provider=self.connect())))
        self.assertFalse(rows[0]["entries"][0]["readable"])
        self.assertEqual(rows[1]["total"], 0)
        self.assertEqual(rows[2]["error"], "text_unavailable")
        self.install(share=["text", "files"])
        search, text = map(data, exchange(call("search", query="12"),
                                          call("read_file", path="/etc/debian_version"),
                                          provider=self.connect()))
        self.assertEqual(search["total"], 1)
        self.assertEqual(text["text"], "12\n")

    def test_section_grants_are_independent(self):
        for name in ("resources", "events", "processes", "applications", "services"):
            with self.subTest(name=name):
                self.install(share=[name])
                visible = self.connect()()
                wanted = {"overview"} if name == "services" else {"overview", name}
                self.assertEqual(set(visible["sections"]), wanted)
                self.assertEqual(visible["files"], [])
                self.assertEqual("observer_pid" in visible["sections"]["overview"], name == "processes")
        self.install(share=["all"])
        self.assertEqual(self.connect()(), view())
        self.assertIsNone(self.connect()()["screen"])

    def test_invalid_grants_and_unpinned_replacements_fail_closed(self):
        for share in (["all", "events"], ["files", "files"], ["text"], ["other"], "all", [True]):
            with self.assertRaises(ValueError):
                self.install(share=share)
        for ttl in (True, 0, 901):
            with self.assertRaises(ValueError):
                self.install(ttl=ttl)
        self.install(share=["events"])
        before = self.connect()
        config = owner.client(self.work, RUN, self.export, self.sha)
        args = config["mcpServers"]["kagiroi"]["args"]
        self.assertEqual(args[args.index("--export-sha256") + 1], self.export)
        wider = owner.descriptor(RUN, False, samples=1, screen=False, share=["all"])
        owner.put(self.work, "export.json", wider, replace=True)
        with self.assertRaises(ValueError):
            before()
        with self.assertRaises(ValueError):
            self.connect()

    def test_reconnect_does_not_renew_the_original_deadline(self):
        policy = self.install(ttl=9)
        provider = self.connect()
        issued = policy["issued_unix_ns"]
        self.assertEqual(provider.wall_end, issued + 9 * owner.NS)
        with patch.object(owner.time, "time_ns", return_value=issued + 8 * owner.NS):
            later = self.connect()
            self.assertEqual(later.wall_end, provider.wall_end)
            self.assertEqual(later()["sequence"], 2)
        with patch.object(owner.time, "time_ns", return_value=issued + 9 * owner.NS):
            for action in (provider, later, self.connect):
                with self.assertRaises(owner.Expired):
                    action()
            report = {"session": RUN, "view_sha256": self.sha, "export_sha256": self.export}
            self.assertEqual(owner.local_status(self.work, report), "expired")
            self.assertFalse(owner.active(self.work, RUN, self.export))

    def test_revoke_while_projecting_wins_before_reply(self):
        self.install(share=["all"])
        source = self.connect()
        project = owner.selected_view

        def revoke_during_projection(value, policy):
            owner.revoke(self.work, RUN)
            return project(value, policy)

        with patch.object(owner, "selected_view", side_effect=revoke_during_projection):
            result, = exchange(call("read_file", path="/etc/debian_version"), provider=source)
        self.assertEqual(data(result), {"error": "view_unavailable"})
        self.assertFalse(owner.active(self.work, RUN, self.export))
        with self.assertRaises(owner.Revoked):
            self.connect()

    def test_cli_serves_only_the_pinned_local_export(self):
        self.install(share=["events"])
        argv = owner.client(self.work, RUN, self.export, self.sha)["mcpServers"]["kagiroi"]["args"]
        self.assertEqual(argv[:3], ["-I", "-S", "-B"])
        self.assertEqual(Path(argv[3]), HERE / "guest_view.py")
        packets = [INIT, READY, call("overview"), call("section", section="events")]
        incoming = io.BytesIO(b"".join(owner.encode(p) + b"\n" for p in packets))
        outgoing = io.BytesIO()
        self.addCleanup(os.umask, os.umask(0o077))
        with patch.object(guest_view, "ROOT", self.root), \
             patch.object(sys, "stdin", SimpleNamespace(buffer=incoming)), \
             patch.object(sys, "stdout", SimpleNamespace(buffer=outgoing)):
            self.assertEqual(guest_view.main(argv[4:]), 0)
            owner.revoke(self.work, RUN)
            with contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(guest_view.main(argv[4:]), 1)
        init, overview, events = map(json.loads, outgoing.getvalue().splitlines())
        self.assertEqual(init["result"]["serverInfo"]["name"], "kagiroi-guest-view")
        self.assertEqual(data(overview)["sections"], ["events", "overview"])
        self.assertEqual(len(data(events)["data"]), 1)


class Inspect(unittest.TestCase):
    """Use a clean fixture with only the stdio server and synthetic observations."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.addCleanup(os.umask, os.umask(0o077))
        self.root = Path(tmp.name).resolve()
        self.work = self.root / "out/review/synthetic local capture"
        self.work.mkdir(mode=0o700, parents=True)
        src = self.root / "tools/guest_view"
        src.mkdir(parents=True)
        helpers = self.root / "apps/abi_resolver"
        helpers.mkdir(parents=True)
        for name in ("guest_view.py", "guest_mcp.py", "owner.py", "scope.py", "sampling.py", "view_client.py"):
            shutil.copyfile(HERE / name, src / name)
        for name in ("probe.py", "journal.py"):
            shutil.copyfile(HERE.parents[1] / "apps/abi_resolver" / name, helpers / name)
        self.enterContext(patch.object(guest_view, "ROOT", self.root))
        self.enterContext(patch.object(owner, "__file__", str(src / "owner.py")))
        self.enterContext(patch.object(view_client, "__file__", str(src / "view_client.py")))

    def publish(self, *, share=(), saved=True, count=1, samples=1, screen=None, issued=None):
        policy = owner.descriptor(RUN, not saved, samples=samples, screen=screen is not None,
                                  share=share, issued=issued)
        export = owner.put(self.work, "export.json", policy, replace=True)
        observation = view(count, saved)
        if screen is not None:
            observation["screen"] = screen
            observation["sections"]["overview"]["has_screen"] = True
        sha = owner.put(self.work, "view.json", observation, replace=True)
        cfg = owner.client(self.work, RUN, export, sha if saved else None)
        owner.put(self.work, "client.json" if saved else "follow.json", cfg, replace=True)
        return cfg

    def inspect(self, *args, error=None):
        output = io.StringIO()
        message = io.StringIO()
        with contextlib.redirect_stdout(output), contextlib.redirect_stderr(message):
            code = guest_view.main(["inspect", str(self.work), *args])
        self.assertEqual(code, int(error is not None))
        self.assertEqual(message.getvalue(), "")
        self.assertEqual(output.getvalue().count("\n"), 1)
        reply = json.loads(output.getvalue())
        self.assertEqual(reply.get("error"), error)
        self.assertIs(reply["acceptance_eligible"], False)
        self.assertIs(reply["release_proof"], False)
        self.assertEqual(reply["role"], "diagnostic_fallback")
        if error == "view_unavailable":
            self.assertEqual(set(reply), {"error", "role", "acceptance_eligible", "release_proof"})
        return reply

    def test_default_and_explicit_sections(self):
        self.publish()
        before = {p.name: owner.stamp(p.stat()) for p in self.work.iterdir()}
        overview = self.inspect()
        self.assertEqual(overview["sections"], ["overview"])
        self.assertEqual(overview["file_count"], 0)
        self.assertNotIn("observer_pid", overview["overview"])
        self.assertFalse(overview["screen_available"])
        self.inspect("--section", "processes", error="section_unavailable")
        self.inspect("--screen", error="screen_unavailable")
        self.assertEqual(before, {p.name: owner.stamp(p.stat()) for p in self.work.iterdir()})
        self.publish(share=["events"])
        events = self.inspect("--section", "events", "--session", RUN, "--sequence", "2")
        self.assertEqual(events["data"][0]["sample"], 1)
        self.assertEqual(events["section"], "events")
        self.assertNotIn("files", events)

    def test_text_and_paging_follow_owner_scope(self):
        self.publish(share=["files"])
        page = self.inspect("--list", "/", "--offset", "0", "--limit", "1")
        self.assertEqual((page["entries"][0]["path"], page["next_offset"]), ("/etc", 1))
        self.assertEqual(self.inspect("--list", "/", "--offset", "1")["entries"][0]["path"], "/usr")
        self.inspect("--list", "/", "--offset", "10", error="offset_out_of_range")
        self.assertEqual(self.inspect("--search", "12")["entries"], [])
        self.inspect("--read-file", "/etc/debian_version", error="text_unavailable")
        self.publish(share=["files", "text"])
        hit, = self.inspect("--search", "12")["entries"]
        self.assertEqual(hit["matches"], ["text"])
        self.assertNotIn("text", hit)
        body = self.inspect("--read-file", hit["path"], "--offset", "1", "--limit", "1")
        self.assertEqual((body["text"], body["next_offset"]), ("2", 2))
        out = self.inspect("--read-file", hit["path"], "--offset", "9", error="offset_out_of_range")
        self.assertFalse({"path", "size", "kind", "text", "readable"} & out.keys())

    def test_follow_one_revision_only(self):
        self.publish(share=["events"], saved=False, samples=2)
        first = self.inspect("--follow")
        self.assertEqual((first["sequence"], first["mode"]), (1, "sampling"))
        owner.put(self.work, "view.json", view(2, False), replace=True)
        stale = self.inspect("--follow", "--sequence", "1", "--section", "events", error="sequence_changed")
        self.assertEqual(stale["sequence"], 2)
        self.assertNotIn("data", stale)
        second = self.inspect("--follow", "--sequence", "2", "--section", "events")
        self.assertEqual(len(second["data"]), 2)
        self.inspect(error="view_unavailable")
        owner.put(self.work, "view.json", view(2, True), replace=True)
        self.inspect("--follow", error="view_unavailable")

    def test_screen_bytes_are_explicit_and_pinned(self):
        png = sampling.screen_of(bytes(1280 * 720 * 3))
        self.publish(screen=png)
        self.assertNotIn("screen", self.inspect())
        self.assertEqual(self.inspect("--screen", "--sequence", "2")["screen"], png)
        stale = self.inspect("--screen", "--sequence", "1", error="sequence_changed")
        self.assertNotIn("screen", stale)

    def test_invalid_settings_expiry_session_and_arguments_prevent_launch(self):
        with patch.object(view_client.subprocess, "Popen") as start:
            cfg = self.publish()
            self.inspect("--session", "0" * 64, error="view_unavailable")
            for flags in [("--limit", "2"), ("--list", "/.."), ("--sequence", "0"),
                          ("--search", "x", "--limit", "65"), ("--read-file", "/etc", "--offset", "-1")]:
                self.inspect(*flags, error="invalid_query")
            cfg["mcpServers"]["kagiroi"]["command"] = "unexpected"
            owner.put(self.work, "client.json", cfg, replace=True)
            self.inspect(error="view_unavailable")
            self.publish(issued=1)
            self.inspect(error="view_unavailable")
            self.publish()
            owner.revoke(self.work, RUN)
            self.inspect(error="view_unavailable")
            start.assert_not_called()

    def test_revoke_before_display_discards_received_value(self):
        self.publish(share=["text", "files"])
        exchange = view_client._exchange

        def withdraw(*args):
            result = exchange(*args)
            self.assertEqual(result["structuredContent"]["text"], "12\n")
            owner.revoke(self.work, RUN)
            return result

        with patch.object(view_client, "_exchange", side_effect=withdraw):
            self.inspect("--read-file", "/etc/debian_version", error="view_unavailable")

    def test_replacing_settings_or_saved_bytes_is_not_a_new_grant(self):
        cfg = self.publish()
        exchange = view_client._exchange

        def replace(*args):
            result = exchange(*args)
            owner.put(self.work, "client.json", cfg, replace=True)
            return result

        with patch.object(view_client, "_exchange", side_effect=replace):
            self.inspect(error="view_unavailable")
        changed = view()
        changed["sections"]["overview"]["kernel"] = "6.2.0-kagiroi"
        owner.put(self.work, "view.json", changed, replace=True)
        self.inspect(error="view_unavailable")

    def test_child_deadline_exits_without_reusing_an_earlier_observation(self):
        self.publish()
        self.assertEqual(self.inspect()["sequence"], 2)
        with patch.object(view_client.select, "select", return_value=([], [], [])):
            self.inspect(error="view_unavailable")

    def test_wrong_response_rejected(self):
        self.publish()
        bad = {"isError": False, "structuredContent": {"session": RUN},
               "content": [{"type": "text", "text": "untrusted"}]}
        with patch.object(view_client, "_exchange", return_value=bad):
            self.inspect(error="view_unavailable")
        packet = owner.encode({"id": 1, "jsonrpc": "2.0", "result": {}}) + b"\n"
        for invalid in (packet[:-1], packet + packet, packet.replace(b'"id":1', b'"id":1,"id":1')):
            with self.assertRaises(ValueError):
                view_client._result(invalid, 1, 65536)
        with self.assertRaises(ValueError):
            view_client._result(packet, 2, 65536)


class Probes(unittest.TestCase):
    def test_probes_exercise_the_exact_packaged_guest_source_even_after_bundle_import(self):
        self.assertEqual(capture.PAYLOAD["guest.py"].resolve(), Path(guest.__file__).resolve())
        self.assertNotEqual(capture.PAYLOAD["guest.py"].resolve(), capture.bundle.HERE / "guest.py")

    def test_overview_avoids_unselected_probes(self):
        with patch.object(guest.os, "getpid", return_value=51), \
             patch.object(guest, "fields") as fields, patch.object(guest, "numbers") as numbers, \
             patch.object(guest, "services") as services:
            info = guest.sample(set())
            services.assert_not_called()
            numbers.assert_not_called()
            fields.assert_not_called()
        self.assertEqual(info["memory_kib"], {})
        self.assertIsNone(info["services"])
        self.assertEqual([row["pid"] for row in info["tasks"]], [51])
        self.assertTrue(all(v is None for k, v in info["tasks"][0].items() if k != "pid"))

    def test_events_only_want_counts_and_free_memory(self):
        def fields(path, labels):
            if path == "/proc/meminfo":
                self.assertEqual(labels, ("MemFree",))
                return {"MemFree": 123}
            self.assertEqual(labels, ("Pid",))
            return {"Pid": 51 if "self" in path else 12}

        with patch.object(guest.os, "getpid", return_value=51), \
             patch.object(guest, "fields", side_effect=fields), \
             patch.object(guest, "numbers", return_value=[12]) as numbers, \
             patch.object(guest, "services") as services:
            info = guest.sample({"events"})
            numbers.assert_called_once_with("/proc", 63)
            services.assert_not_called()
        self.assertEqual([row["pid"] for row in info["tasks"]], [12, 51])
        self.assertEqual(info["memory_kib"], {"MemFree": 123})

    def test_sampler_receipt_must_match_the_selected_probes(self):
        cfg = capture.settings(RUN, "d" * 64, 1, False, True, [], 30)
        rows = sample(1)
        with self.assertRaises(ValueError):
            capture.scoped_view(cfg, [rows], None, finished=True)
        rows[0].update(memory_kib={}, observer_fds=None, observer_tids=None)
        rows[1]["tasks"] = [{k: v if k == "pid" else None for k, v in rows[1]["tasks"][0].items()}]
        with self.assertRaises(ValueError):
            capture.scoped_view(cfg, [rows], None, finished=True)
        del rows[-1]["files"][2]["text"]
        self.assertEqual(capture.scoped_view(cfg, [rows], None, finished=True)["sequence"], 2)
        rows[0]["services"] = {"rows": [], "scheduler_ticks": 1, "truncated": 0}
        with self.assertRaises(ValueError):
            capture.scoped_view(cfg, [rows], None, finished=True)


class Publication(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.work = Path(tmp.name).resolve()
        self.cfg = capture.settings(RUN, "d" * 64, 3, False, True, ["all"], 30)

    def test_no_access_before_complete_sample_and_no_extension_on_save(self):
        observer = capture.Observer(self.work, self.cfg)
        raw = disk(incomplete=True)
        with patch.object(capture, "read_home", side_effect=[b"", raw, disk()]), \
             patch.object(capture.time, "monotonic", side_effect=[0, 1, 2]), \
             contextlib.redirect_stdout(io.StringIO()):
            observer(False, None)
            self.assertFalse((self.work / "export.json").exists())
            observer(False, None)
            self.assertTrue((self.work / "follow.json").exists())
            self.assertEqual(json.loads((self.work / "view.json").read_bytes())["sequence"], 2)
            policy = (self.work / "export.json").read_bytes()
            observer(True, None)
            observer.start_export(follow=False)
            self.assertEqual((self.work / "export.json").read_bytes(), policy)
            self.assertEqual(observer.final["sequence"], 4)
            self.assertEqual(observer.final["mode"], "saved")
            self.assertFalse((self.work / "client.json").exists())

    def test_invalidated_sample_history_never_gets_a_saved_view(self):
        observer = capture.Observer(self.work, self.cfg)
        with patch.object(capture, "read_home", side_effect=[disk(incomplete=True), b""]), \
             patch.object(capture.time, "monotonic", side_effect=[0, 1]), \
             contextlib.redirect_stdout(io.StringIO()):
            observer(False, None)
            with self.assertRaises(ValueError):
                observer(False, None)
        self.assertIsNone(observer.final)
        self.assertFalse((self.work / "client.json").exists())

    def test_failed_capture_revokes_a_previously_published_sample(self):
        def interrupt(work, cfg, *, observe, **kwargs):
            observe(False, None)
            raise RuntimeError("interrupted")

        with patch.object(capture, "prepare", return_value=self.cfg), \
             patch.object(capture, "file_sha", return_value="d" * 64), \
             patch.object(capture.session, "run_disk", side_effect=interrupt), \
             patch.object(capture, "read_home", return_value=disk(incomplete=True)), \
             contextlib.redirect_stdout(io.StringIO()):
            with self.assertRaisesRegex(RuntimeError, "interrupted"):
                capture.capture(self.work, 3, False, True, ["all"], 30)
        self.assertTrue((self.work / "revoked.json").exists())
        self.assertFalse((self.work / "client.json").exists())
        self.assertFalse((self.work / "capture.json").exists())

    def test_recorder_rejects_mismatched_sources_before_launch(self):
        with patch.object(capture.session, "preflight", side_effect=AssertionError("should not start")):
            for cfg, frozen, screen, prior in [
                ({**self.cfg, "role": "learn"}, None, False, "e" * 64),
                (self.cfg, {}, False, "e" * 64),
                (self.cfg, None, True, "e" * 64),
                (self.cfg, None, False, None),
            ]:
                with self.assertRaisesRegex(ValueError, "observer only allowed"):
                    capture.session.run_disk(self.work, cfg, frozen=frozen, prior=prior,
                                             observe=lambda *args: None, screen=screen)


if __name__ == "__main__":
    unittest.main()
