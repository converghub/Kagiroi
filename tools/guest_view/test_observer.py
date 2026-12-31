"""No QEMU needed. Offline journal, capability lifetime and process boundary tests."""

import contextlib
import io
import json
import os
from pathlib import Path
import struct
import sys
import tempfile
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parents[1] / "apps/abi_resolver")]
import guest_sampler as guest
import guest_mcp
import guest_view
import owner
import sampling
from journal import Journal
from scope import MAX_PER_DIR, MAX_SAMPLES, sample_id
from test_guest_mcp import call, data, exchange, rpc

RUN = "adef" * 16
FILES = [{"path": "/", "kind": "directory", "size": None},
         {"path": "/etc", "kind": "directory", "size": None},
         {"path": "/etc/debian_version", "kind": "file", "size": 3, "text": "12\n"},
         {"path": "/usr", "kind": "directory", "size": None},
         {"path": "/usr/bin", "kind": "directory", "size": None},
         {"path": "/usr/bin/ps", "kind": "file", "size": 1024}]


def sample(i):
    data = [{"sample": i, "elapsed_ms": i * 5, "observer_pid": 51,
             "memory_kib": {"MemTotal": 64000, "MemAvailable": 32100}, "observer_tids": [51],
             "observer_fds": [0, 1, 2], "services": None},
            {"tasks": [{"pid": 51, "parent": 1, "threads": 1, "name": "ps", "state": "R", "group": 51}]}]
    if i == 1:
        data += [{"kernel": "6.1.0-kagiroi", "partial": ["/usr/share/doc"]},
                 {"files": [dict(f) for f in FILES]}]
    return data


def disk(count=3, *, incomplete=False, bad_root=False):
    raw = io.BytesIO()
    root = Journal(raw, RUN)
    for n in range(1, count + 1):
        batch = Journal(raw, sample_id(RUN, n))
        for item in sample(n):
            batch.add(item)
        if incomplete and n == count:
            break
        batch.close()
        root.add({"sample": n, "chain": "0" * 64 if bad_root else batch.chain})
    if not incomplete:
        root.close()
    return raw.getvalue()


def view(count=1, saved=True):
    return sampling.present(RUN, [sample(i) for i in range(1, count + 1)], None, finished=saved)


class Witness(unittest.TestCase):
    def test_entire_boot_and_selected_projection(self):
        raw = disk()
        complete = sampling.groups(raw, RUN, 3, True)
        value = sampling.present(RUN, complete, None, finished=True)
        self.assertEqual(value, view(3))
        self.assertEqual(value["sequence"], 4)
        self.assertNotIn("services", value["sections"])
        guest_mcp._validate(value)
        info = sampling.summary(value)
        self.assertEqual(info["open_fds"], 3)
        self.assertEqual(info["commands"], ["ps"])
        self.assertEqual(info["files"], 2)
        self.assertEqual(info["directories"], 4)
        self.assertNotIn("/etc/", str(info))
        self.assertNotIn("tasks", info)
        self.assertFalse(info["acceptance_eligible"])
        self.assertFalse(info["release_proof"])

    def test_reject_forged_footer_reordering_duplicate_and_wrong_session(self):
        raw = disk()
        for candidate, session, claimed in [
            (disk(bad_root=True), RUN, 3), (raw, "b" * 64, 3),
            (raw, RUN, 1), (raw, RUN, MAX_SAMPLES + 1),
            (raw[:4096] + raw, RUN, 3), (raw[4096:], RUN, 3),
            (raw.replace(b'"R"', b'"S"'), RUN, 3), (raw[:-4096], RUN, 3),
        ]:
            with self.assertRaises(ValueError):
                sampling.groups(candidate, session, claimed, True)
        one, two = sample(1), sample(2)
        with self.assertRaises(ValueError):
            sampling.unpack([two, one])

    def test_partial_writes_are_never_final(self):
        raw = disk(incomplete=True)
        self.assertEqual(sampling.groups(raw, RUN, 3, False), [sample(1), sample(2)])
        with self.assertRaises(ValueError):
            sampling.groups(raw, RUN, 3, True)
        with self.assertRaises(ValueError):
            sampling.summary(view(saved=False))

    def test_unauthorized_paths_bodies_and_fields(self):
        for row in ({"path": "/usr/bin/.passwd"}, {"path": "/usr/bin/../tmp"},
                    {"path": "/home/other"}, {"path": "/etc/passwd"},
                    {"path": "/usr/bin/ps", "text": "content", "size": 7},
                    {"path": "/usr/bin/ps", "token": "metadata"}):
            with self.assertRaises(ValueError):
                sampling.validate_files([*FILES[:-1], {**FILES[-1], **row}])
        for row in ({"elapsed_ms": False}, {"observer_fds": [0, 1, 1]}, {"observer_pid": 52},
                    {"services": {"unredacted": []}}, {"memory_kib": {"environment": 1}}):
            first, *rest = sample(1)
            with self.assertRaises(ValueError):
                sampling.unpack([[{**first, **row}, *rest]])
        for key, value in (("name", "a/b"), ("cmdline", []), ("state", "injected")):
            batch = sample(1)
            batch[1]["tasks"][0][key] = value
            with self.assertRaises(ValueError):
                sampling.unpack([batch])

    def test_raw_service_records_stay_local(self):
        def header(n, lost, version=1):
            return struct.pack("<6I2Q", version, 1024, n + lost, n, 1, lost, 200, 0)

        entry = lambda pid: struct.pack("<IIhHI4Q", pid, 3, -1, 0, pid, 14, 88, 0xabcde, 0x12345)
        rows = (entry(2) + entry(391)).ljust(64 * 48, b"\0")
        stats = guest.service_rows(header(2, 1), rows, 2)
        self.assertEqual(stats["truncated"], 1)
        self.assertEqual(stats["rows"], [{"pid": 2, "state": 3, "cpu_ms": 14, "last_tick": 88}])
        section = sampling.service_section(stats)["services"]
        self.assertEqual(section["rows"][0]["service"], "DisplayOS")
        self.assertEqual(section["rows"][0]["state"], "dormant")
        self.assertEqual(sampling.service_section(None), {})
        duplicate = (entry(2) * 2).ljust(64 * 48, b"\0")
        self.assertIsNone(guest.service_rows(header(2, 0), duplicate, 2))
        self.assertIsNone(guest.service_rows(header(2, 0), rows, 3))
        self.assertIsNone(guest.service_rows(header(2, 0, 2), rows, 2))
        for key in ("cr3_phys", "entry_point"):
            stats["rows"][0][key] = 0
            with self.assertRaises(ValueError):
                sampling.service_section(stats)
            del stats["rows"][0][key]

    def test_screen_bytes_are_complete_and_opt_in(self):
        self.assertIsNone(sampling.screen_of(None))
        with self.assertRaises(ValueError):
            sampling.screen_of(b"short")
        value = sampling.screen_of(bytes(1280 * 720 * 3))
        guest_mcp._check_png(value)
        self.assertEqual((value["width"], value["height"]), (1280, 720))

    def test_directory_budget_and_probe_packet_limit(self):
        files = [*FILES[:-1], *({"path": f"/usr/bin/c{i:03}", "size": 42, "kind": "file"}
                                for i in range(MAX_PER_DIR + 1))]
        sampling.validate_files(files[:-1])
        with self.assertRaises(ValueError):
            sampling.validate_files(files)
        text = "陽" * 1000
        with self.assertRaises(ValueError):
            sampling.validate_files([*FILES[:2], {**FILES[2], "text": text, "size": len(text.encode())}])


class Attachment(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.folder = Path(tmp.name).resolve()
        self.export = self.folder / "export.json"
        self.file = self.folder / "view.json"
        self.policy()

    def provider(self, run, sha, seconds):
        return owner.Provider(self.folder, run, sha, seconds, export_sha=self.export_sha)

    def saved(self):
        sha = owner.put(self.folder, self.file.name, view())
        return self.provider(RUN, sha, 20)

    def policy(self, *, screen=False, follow=True, samples=1, share=("all",), ttl=owner.MAX_SECONDS):
        policy = owner.descriptor(RUN, follow, screen=screen, samples=samples, share=share, ttl=ttl)
        self.export_sha = owner.put(self.folder, self.export.name, policy, replace=True)
        return policy

    def denied(self, source, sequence=1, section="overview"):
        uri = f"kagiroi://guest/{RUN}/{sequence}/{section}"
        tools, screen, listing, resource = exchange(
            call("section", section=section), call("screen"), rpc("resources/list"),
            rpc("resources/read", uri=uri), provider=source)
        for reply in tools, screen:
            self.assertEqual(data(reply), {"error": "view_unavailable"})
            self.assertEqual(len(reply["result"]["content"]), 1)
        for reply in listing, resource:
            self.assertEqual(reply["error"]["code"], -32002)
            self.assertNotIn("result", reply)

    def test_screen_permission_is_bound_on_every_read_in_both_modes(self):
        frame = sampling.screen_of(bytes(1280 * 720 * 3))
        sampling_view = sampling.present(RUN, [sample(1)], frame, finished=False)
        saved_view = sampling.present(RUN, [sample(1)], frame, finished=True)
        owner.put(self.folder, self.file.name, sampling_view)
        self.denied(self.provider(RUN, None, 20))
        sha = owner.put(self.folder, self.file.name, saved_view, replace=True)
        self.denied(self.provider(RUN, sha, 20), sequence=2)
        self.policy(screen=True)
        saved = self.provider(RUN, sha, 20)
        screen, overview = exchange(call("screen"), call("overview"), provider=saved)
        self.assertEqual(screen["result"]["content"][1]["data"], frame["data"])
        self.assertTrue(data(overview)["overview"]["has_screen"])
        owner.put(self.folder, self.file.name, sampling_view, replace=True)
        live = self.provider(RUN, None, 20)
        self.assertEqual(live()["screen"], frame)
        for bad in (view(saved=False), {**sampling_view, "screen": {**frame, "sha256": "0" * 64}},
                    {**sampling_view, "screen": {**frame, "metadata": "hidden"}}):
            owner.put(self.folder, self.file.name, bad, replace=True)
            self.denied(live)
        sampling_view["sections"]["overview"]["has_screen"] = False
        owner.put(self.folder, self.file.name, sampling_view, replace=True)
        self.denied(live)

    def test_export_requires_explicit_scope_and_does_not_change_after_attachment(self):
        policy = self.policy()
        owner.put(self.folder, self.file.name, view(saved=False))
        source = self.provider(RUN, None, 20)
        self.assertEqual(source()["sequence"], 1)
        changed = {**policy, "samples": 2}  # same length and restored mtime
        mtime = self.export.stat().st_mtime_ns
        self.export.write_bytes(owner.encode(changed))
        os.utime(self.export, ns=(mtime, mtime))
        self.denied(source)
        for bad in ({k: v for k, v in policy.items() if k != "screen"}, {**policy, "screen": 0},
                    {**policy, "samples": True}, {**policy, "samples": MAX_SAMPLES + 1},
                    {**policy, "files": ["*"]}, {**policy, "follow": False}):
            with self.subTest(bad=bad):
                self.export_sha = owner.put(self.folder, self.export.name, bad, replace=True)
                with self.assertRaises(ValueError):
                    self.provider(RUN, None, 20)

    def test_each_exported_section_is_checked_before_tools_and_resources(self):
        self.policy(samples=2)
        source = self.provider(RUN, None, 20)

        def publish():
            batch = sample(2)
            batch[0]["services"] = {"rows": [{"pid": 2, "state": 1, "cpu_ms": 1, "last_tick": 2}],
                                    "scheduler_ticks": 3, "truncated": 0}
            return sampling.present(RUN, [sample(1), batch], None, finished=False)

        owner.put(self.folder, self.file.name, publish())
        self.assertEqual(source(), publish())
        for section, keys, replacement in [
            ("overview", ("entries",), 0),
            ("overview", ("commands",), True),
            ("overview", ("kernel",), "free text"),
            ("overview", ("has_screen",), 0),
            ("overview", ("partial_or_unavailable",), ["/home"]),
            ("overview", ("scope",), "unrestricted"),
            ("services", ("rows", 0, "pid"), 8),
            ("services", ("rows", 0, "service"), "StorageOS"),
            ("services", ("rows", 0, "address"), 3),
            ("services", ("rows", 0, "state"), 2),
            ("services", ("source",), "unexpected"),
            ("services", ("scheduler_ticks",), 3.0),
            ("processes", ("tasks", 0, "environment"), "hidden"),
            ("processes", ("tasks", 0, "name"), "foo/bar"),
            ("processes", ("tasks", 0, "pid"), 102),
            ("processes", ("observer_tids",), [1, True]),
            ("processes", ("observer_fds",), list(range(129))),
            ("applications", ("commands",), ["ps", "secret"]),
            ("applications", ("arguments",), "injected"),
            ("resources", ("memory_kib", "hidden"), 1),
            ("resources", ("memory_kib", "Cached"), 3.5),
            ("events", (0, "processes_visible"), 65),
            ("events", (0, "extra"), "hidden"),
            ("events", (0, "sample"), True),
            ("events", (0, "elapsed_ms"), 15),
            ("events", (1, "free_kib"), 4),
            ("events", (1, "elapsed_ms"), 11),
        ]:
            with self.subTest(section=section, keys=keys):
                bad = publish()
                field = bad["sections"][section]
                for key in keys[:-1]:
                    field = field[key]
                field[keys[-1]] = replacement
                owner.put(self.folder, self.file.name, bad, replace=True)
                self.denied(source, sequence=2, section=section)

    def test_samples_and_final_sequence_match_the_authorized_recording(self):
        self.policy(samples=MAX_SAMPLES)
        live = self.provider(RUN, None, 20)
        owner.put(self.folder, self.file.name, view(MAX_SAMPLES, saved=False))
        self.assertEqual(live()["sequence"], MAX_SAMPLES)
        for bad in (view(1), {**view(MAX_SAMPLES), "sequence": MAX_SAMPLES}):
            sha = owner.put(self.folder, self.file.name, bad, replace=True)
            self.denied(self.provider(RUN, sha, 20), sequence=bad["sequence"])
        self.policy(samples=1)
        owner.put(self.folder, self.file.name, view(2, saved=False), replace=True)
        self.denied(self.provider(RUN, None, 20), sequence=2)

    def test_saved_evidence_and_local_sharing_status_are_separate(self):
        saved = self.saved()
        report = {"session": RUN, "view_sha256": saved.sha, "export_sha256": self.export_sha}

        def output():
            with contextlib.redirect_stdout(io.StringIO()) as stream:
                guest_view.show_verified(self.folder, report)
            first, *lines = stream.getvalue().splitlines()
            self.assertEqual(json.loads(first), report)
            self.assertIn("Saved observation verified.", lines[0])
            self.assertIn("cannot erase copies", lines[-1])
            return "\n".join(lines)

        self.assertIn("unavailable", output())
        owner.put(self.folder, "client.json", owner.client(self.folder, RUN, self.export_sha, saved.sha))
        message = output()
        self.assertIn("client.json", message)
        self.assertIn("Each new connection", message)
        self.assertIn("original export deadline", message)
        owner.revoke(self.folder, RUN)
        message = output()
        self.assertIn("revoked", message)
        self.assertNotIn("client.json", message)
        self.denied(saved, sequence=2)

    def test_withdrawal_takes_effect_on_an_existing_reader(self):
        reader = guest_mcp._Reader(self.saved())
        self.assertEqual(reader.read(), view())
        owner.revoke(self.folder, RUN)
        self.assertIsNone(reader.read())
        with self.assertRaises(PermissionError):
            self.provider(RUN, None, 30)

    def test_bad_session_digest_or_duration(self):
        self.saved()
        for session, ttl in ((RUN, 0), (RUN, 901), ("a" * 64, 60)):
            with self.assertRaises(ValueError):
                self.provider(session, None, ttl)
        with self.assertRaises(ValueError):
            self.provider(RUN, "0" * 64, 20)()

    def test_expiry_uses_both_clocks(self):
        bound = self.saved()
        with patch.object(owner.time, "monotonic", return_value=bound.deadline):
            with self.assertRaises(owner.Expired):
                bound()
        for now in (bound.wall_end, bound.started - 1):
            with patch.object(owner.time, "time_ns", return_value=now):
                with self.assertRaises(owner.Expired):
                    bound()

    def test_live_cannot_silently_change_to_saved_or_lag(self):
        source = self.provider(RUN, None, 20)
        owner.put(self.folder, self.file.name, view(saved=False))
        self.assertEqual(source()["sequence"], 1)
        with patch.object(owner.time, "time_ns", return_value=source.started + 12 * 10**9):
            with self.assertRaises(ValueError):
                source()
        owner.put(self.folder, self.file.name, view(), replace=True)
        with self.assertRaises(ValueError):
            source()

    def test_pin_blocks_replacement_or_a_less_private_view(self):
        reader = guest_mcp._Reader(self.saved())
        self.assertEqual(reader.read(), view())
        self.file.chmod(0o644)
        self.assertIsNone(reader.read())
        self.file.chmod(0o600)
        owner.put(self.folder, self.file.name, view(2), replace=True)
        self.assertIsNone(reader.read())
        owner.put(self.folder, self.file.name, view(), replace=True)
        self.assertIsNone(reader.read())

    def test_authority_and_file_cannot_be_swapped_for_a_link_or_pipe(self):
        source = self.saved()
        target = self.folder / "other.json"
        self.file.rename(target)
        self.file.symlink_to(target)
        with self.assertRaises(OSError):
            source()
        self.file.unlink()
        os.mkfifo(self.file, 0o600)
        with self.assertRaises(ValueError):
            source()
        self.file.unlink()
        target.rename(self.file)
        other = self.folder / "alias"
        other.symlink_to(self.folder, target_is_directory=True)
        with self.assertRaises(ValueError):
            owner.check_dir(self.folder, other / "nested")
        target.hardlink_to(self.export)
        with self.assertRaises(ValueError):
            source()


if __name__ == "__main__":
    unittest.main()
