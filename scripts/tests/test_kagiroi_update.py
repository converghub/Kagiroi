#!/usr/bin/env python3
"""The host side of a live update, against a store kept in memory."""
import calendar
import datetime
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import kagiroi_update as update


class Store:
    """`kagiroi-pkg` for one store and the image of it on a disk."""

    def __init__(self):
        self.held = {("system", 1): {}, ("user", 1): {}}
        self.host = {"system": 1, "user": 1}
        self.generations, self.disk = dict(self.held), dict(self.host)
        self.sequence, self.staged, self.calls, self.live = 1, None, [], []
        self.notes, self.rollbacks, self.free, self.old = [], [], update.SPARE_BYTES, 0
        # Statics that need a place of their own, and what `pack` tells.
        self.grown, self.moved, self.news = [], [], []
        self.trials = []

    def __call__(self, *words):
        words = [str(word) for word in words]
        self.calls.append(" ".join(words[:2]))
        options = dict(zip(words[1:], words[2:]))
        if words[0] == "pack":
            files = Path(options["--from-dir"])
            text = Path(options["--manifest"]).read_text(encoding="utf-8")
            seal = hashlib.sha256(text.encode())
            for path in sorted(p for p in files.rglob("*") if p.is_file()):
                seal.update(path.relative_to(files).as_posix().encode() + b"\0" + path.read_bytes())
            top = dict(line.split(" = ") for line in text.splitlines() if " = " in line)
            package = {"id": seal.hexdigest(), "version": top["version"].strip('"'), "name": top["name"].strip('"')}
            self.said = json.loads(top.get("news", "null"))
            Path(options["--out"]).mkdir()
            (Path(options["--out"]) / "package.json").write_text(json.dumps(package), encoding="utf-8")
            return package
        if words[0] == "live-core":
            options = dict(zip(words[2::2], words[3::2]))
            if words[1].endswith("script"):
                self.live.append((options["--slot"], Path(options["--base"]).name))
                moved = Path(options["--moved"]).read_text(encoding="utf-8") if "--moved" in options else ""
                self.moved = moved.split()
            elif grown := [name for name in self.grown if name not in self.moved]:
                return {"file": None, "moved": grown[:1]}
            Path(options["--out"]).write_text(f"{words[1]} {len(self.live)}", encoding="utf-8")
            return {"file": options["--out"], "news": self.news}
        profile = options.get("--profile")
        if words[:2] == ["image", "follow"]:
            self.host, self.held = dict(self.disk), dict(self.generations)
        elif words[:2] == ["image", "update"]:
            self.last = dict(self.host)
            self.take()
        elif words[:2] == ["image", "tidy"]:
            tidied, self.old = self.old, 0
            if tidied:
                self.staged = None
            return {"dropped_generations": tidied}
        elif words[:2] == ["image", "note"]:
            self.notes.append((options.get("--work"), options.get("--package"), options.get("--text")))
        elif words[:2] == ["store", "add"]:
            held = dict(self.held[profile, self.host[profile]])
            rest = words[words.index("--profile") + 2:]
            while rest:
                word = rest.pop(0)
                if word == "--remove":
                    del held[rest.pop(0)]
                else:
                    package = json.loads((Path(word) / "package.json").read_text(encoding="utf-8"))
                    held[package["name"]] = package
            self.host[profile] = 1 + max(number for p, number in self.held if p == profile)
            self.held[profile, self.host[profile]] = held
        elif words[:2] == ["store", "shelve"]:
            held = {package["name"]: package for package in
                    (json.loads((Path(word) / "package.json").read_text(encoding="utf-8")) for word in words[4:])}
            number = self.host.get("shelf", 0)
            if self.held.get(("shelf", number)) == held:
                return {"changed": False}
            self.host["shelf"] = number + 1
            self.held["shelf", number + 1] = held
            return {"changed": True}
        elif words[:2] == ["image", "stage"]:
            self.staged = self.last = dict(self.host)
        elif words[:2] == ["image", "withdraw"]:
            withdrawn, self.staged = self.staged is not None, None
            return {"withdrawn": withdrawn}
        elif words[:2] == ["image", "list"]:
            return {"free_bytes": self.free, "sequence": self.sequence, "staged": self.staged is not None, "rollbacks": self.rollbacks,
                    "trials": self.trials,
                    "current": {p: {"number": n} for p, n in self.disk.items()},
                    "generation_list": [{"profile": p, "number": n, "current": self.disk[p] == n,
                                         "packages": list(held.values())}
                                        for (p, n), held in self.generations.items()]}
        return {}

    def apply(self):
        """What `update apply` does in the guest."""
        self.staged = None
        self.take()

    def take(self):
        """The desktop had read the proposal just before it was taken back."""
        self.disk, self.generations = dict(self.last), dict(self.held)
        self.sequence += 1

    def undo(self, profile, number):
        self.disk[profile] = number
        self.sequence += 1


class UpdateTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.disk = self.root / "disk.img"
        self.disk.touch()
        update.store_of(self.disk).mkdir()
        self.store = Store()
        self.running = True
        for name, value in (("tool", self.store), ("in_use", lambda disk: self.running)):
            patcher = patch.object(update, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)
        self.slept = []
        patcher = patch.object(update.time, "sleep", self.slept.append)
        patcher.start()
        self.addCleanup(patcher.stop)

    def package(self, version, body, name="clock", kind="elf"):
        folder = self.root / name
        folder.mkdir(exist_ok=True)
        (folder / update.MANIFEST).write_text(
            f'# a clock\nname = "{name}"\nversion = "{version}"\nkind = "{kind}"\n\n[source]\ntype = "local-dev"\n',
            encoding="utf-8")
        (folder / "clock.py").write_text(body, encoding="utf-8")
        (folder / "__pycache__").mkdir(exist_ok=True)
        (folder / "__pycache__/clock.pyc").write_text(str(len(self.slept)) + body, encoding="utf-8")
        return folder

    def push(self, *package, **options):
        said = []
        pushed = update.push(self.disk, self.package(*package, **options), say=said.append)
        return pushed, "\n".join(said)

    def test_changed_files_get_a_version_of_their_own_and_the_same_files_are_not_sent(self):
        pushed, said = self.push("1.0", "one")
        self.assertEqual((pushed["version"], pushed["from"]), ("1.0", None))
        self.assertIn("clock 1.0（新しい） を届けました", said)
        self.store.apply()
        self.assertIsNone(self.push("1.0", "one")[0])
        self.assertIsNone(self.store.staged)

        pushed, said = self.push("1.0", "two")
        self.assertEqual((pushed["version"], pushed["from"]), ("1.0+2", "1.0"))
        self.assertIn("1.0 → 1.0+2", said)
        self.store.apply()
        # Back to the first files: the version they had.
        self.assertEqual(self.push("1.0", "one")[0]["version"], "1.0")
        self.store.apply()
        self.assertEqual(self.push("1.0", "three")[0]["version"], "1.0+3")

    def test_pushing_a_shelf_recipe_requires_the_same_complete_files_as_install(self):
        folder = update.ROOT / update.SHELF / "assemblium"
        with patch.object(update.runpy, "run_path", return_value={"shelf_payload": dict}):
            with self.assertRaisesRegex(update.Failed, "準備"):
                update.push(self.disk, folder, say=lambda _: None)
            self.assertIsNone(self.store.staged)
        payload = {"lib/kapp": (b"arm", 0o755), "lib/assemblium.x64": (b"elf", 0o444)}
        with patch.object(update.runpy, "run_path", return_value={"shelf_payload": lambda: payload}):
            complete = update.shelf_source(folder, self.root)
            expected = update.sealed(complete, self.store("image", "list"), self.root)
            pushed = update.push(self.disk, folder, say=lambda _: None)
            self.assertEqual(pushed["id"], expected["id"])

    def test_an_update_starts_from_what_the_desktop_uses_now(self):
        self.push("1.0", "one")
        self.store.apply()
        self.push("2.0", "two")
        self.store.apply()
        self.store.undo("user", 2)  # `update undo`, or a trial that failed
        self.push("3.0", "three")
        self.assertEqual(self.store.staged["user"], 4)
        self.assertEqual(self.names("user"), {"clock": "3.0"})

    def test_a_build_answered_from_an_earlier_one_whose_output_is_gone_runs_again(self):
        for builds_on, asked in ((1, 1), (2, 2), (3, 2)):
            scopes, output = [], self.root / f"program-{builds_on}"

            def broker(words, **_):
                scopes.append(words[words.index("--scope") + 1])
                if len(scopes) == builds_on:
                    output.touch()
                return SimpleNamespace(returncode=0, stdout="")
            with patch.object(update, "ROOT", self.root), patch.object(update.subprocess, "run", broker):
                if output.name == "program-3":
                    with self.assertRaises(update.Failed):
                        update.cargo_build(output.name, "tool")
                else:
                    self.assertEqual(update.cargo_build(output.name, "tool").returncode, 0)
            self.assertEqual((len(scopes), len(set(scopes))), (asked, asked))

    def test_a_start_tidies_the_disk_and_leaves_room_for_updates(self):
        os.truncate(self.disk, update.STORELESS_BYTES)
        self.running = False

        def supervisor(_):
            return self.package("0.1", "run", name="kagiroi-live-swap", kind="server")
        program = self.root / "commands-program"
        program.write_text("ls and more", encoding="utf-8")
        with patch.object(update, "build_tool"), patch.object(update, "has_store", return_value=True), \
                patch.object(update, "build_commands", return_value=True), patch.object(update, "COMMANDS_PROGRAM", program), \
                patch.object(update, "supervisor_folder", supervisor), patch.object(update, "SHELF", self.root / "none"):
            self.assertEqual(update.prepare(self.disk), "updated")
            self.assertEqual(set(self.store.held["system", self.store.disk["system"]]), {"kagiroi-live-swap", "commands"})
            made = update.commands_folder(self.root / "made")
            self.assertEqual((made / "bin/ls").resolve().read_text(encoding="utf-8"), "ls and more")
            self.assertEqual(self.disk.stat().st_size, update.STORELESS_BYTES)
            self.push("1.0", "one")
            # Generations of long ago go, and the update that waits still does.
            self.store.old, self.store.free = 30, update.SPARE_BYTES - 4096
            self.assertEqual(update.prepare(self.disk), "current")
        self.assertEqual(self.names("user"), {"clock": "1.0"})
        self.assertEqual(self.store.disk, {"system": 2, "user": 1})
        self.assertEqual(self.disk.stat().st_size, update.STORELESS_BYTES + 4096)
        self.assertEqual(self.store.notes, [(None, None, None)] * 2)

    def lies(self):
        return {name: package["version"] for name, package in self.store.held["shelf", self.store.disk["shelf"]].items()}

    def test_a_start_lays_out_the_shelf_and_what_waits_goes_on_waiting(self):
        self.running = False
        shelf, font = self.root / "shelf", self.root / "fonts"
        for folder in (shelf / "lib", shelf / "memo/bin", font):
            folder.mkdir(parents=True)
        (shelf / "lib/common.py").write_text("shared", encoding="utf-8")
        for name in update.SHELF_FONT_FILES:
            (font / name).write_text("letters", encoding="utf-8")
        (shelf / "memo" / update.MANIFEST).write_text('name = "memo"\nversion = "1.0"\nkind = "elf"\n', encoding="utf-8")
        program = shelf / "memo/bin/memo"
        program.write_text("one", encoding="utf-8")
        os.truncate(self.disk, update.STORELESS_BYTES)

        def supervisor(_):
            return self.package("0.1", "run", name="kagiroi-live-swap", kind="server")
        with patch.object(update, "build_tool"), patch.object(update, "has_store", return_value=True), \
                patch.object(update, "build_commands", return_value=False), \
                patch.object(update, "supervisor_folder", supervisor), patch.object(update, "SHELF", shelf), \
                patch.object(update, "SHELF_FONT", font):
            update.prepare(self.disk)
            self.assertEqual(self.lies(), {"memo": "1.0"})
            self.push("1.0", "one")
            self.assertEqual(update.prepare(self.disk), "current")
            self.assertEqual(self.store.disk["shelf"], 1)
            self.assertIsNotNone(self.store.staged)

            # Other files under the same version get a version of their own.
            (shelf / "lib/common.py").write_text("better", encoding="utf-8")
            update.prepare(self.disk)
            self.assertEqual(self.lies(), {"memo": "1.0+2"})
            self.assertEqual(self.names("user"), {"clock": "1.0"})
            self.assertIsNotNone(self.store.staged)
            # On the shelf is not in use: the same package still goes in.
            self.assertIsNone(update.current(self.store("image", "list"), "memo"))

            # A package that is no package leaves the shelf as it was.
            (shelf / "memo" / update.MANIFEST).write_text("", encoding="utf-8")
            with patch.object(sys, "stderr"):
                self.assertEqual(update.prepare(self.disk), "current")
            self.assertEqual(self.lies(), {"memo": "1.0+2"})

    def test_a_version_named_by_its_time_is_spoken_of_as_the_time_here(self):
        with patch.dict(update.os.environ, TZ="Asia/Tokyo"):
            update.time.tzset()
            try:
                now = update.time.strftime("%Y%m%d.", update.time.localtime())
                self.assertRegex(update.spoken("20200101.153001+2"), r"^01/02 00:30\+2 の版$")
                made = update.time.strftime("%Y%m%d.%H%M%S", update.time.gmtime())
                self.assertRegex(update.spoken(made), r"^\d\d:\d\d:\d\d の版$")
                self.assertEqual(update.spoken("1.1"), "1.1 ")
                self.assertEqual(update.spoken(now + "12"), now + "12 ")
            finally:
                del update.os.environ["TZ"]
                update.time.tzset()
        self.assertEqual(update.Arrivals.name("kagiroi-desktop"), "デスクトップ本体")
        self.assertEqual(update.Arrivals.name("clock"), "clock")

    def test_what_became_of_a_desktop_is_what_it_says_itself(self):
        said = []
        arrivals = update.Arrivals(self.disk)
        def after(change):
            change()
            arrivals.next = 0
            said.clear()
            arrivals.look(said.append)
            return [line.split(" ", 1)[1] for line in said]
        fake, one = self.store, {"name": "kagiroi-desktop", "version": "2.0", "id": "sha256:aa"}
        def goes_in():
            fake.generations["system", 9] = {"kagiroi-desktop": one}
            fake.disk["system"] = 9
        # The store has it, and the desktop has said nothing yet.
        self.assertEqual(after(goes_in), [])
        note = {"id": "sha256:aa", "generation": 9, "state": "trying", "why": ""}
        self.assertEqual(after(lambda: fake.trials.append(note)), ["デスクトップ本体の 2.0 を試しています"])
        note = note | {"state": "refused", "why": "形が違う"}
        self.assertEqual(after(lambda: fake.trials.__setitem__(0, note)), [
            "デスクトップ本体の 2.0 は入れられませんでした。前の版がそのまま動いています: 形が違う"])
        self.assertEqual(after(lambda: None), [])
        note = note | {"state": "kept", "why": ""}
        self.assertEqual(after(lambda: fake.trials.__setitem__(0, note)), ["デスクトップ本体 は 2.0 になりました"])

    def test_the_desktop_is_told_how_long_the_last_build_took(self):
        folder = self.root / "live"
        folder.mkdir()
        (folder / "started.elf").write_bytes(b"started")
        with patch.object(update, "serving", lambda _: {"since": 1}):
            places = update.Places(update.CORES["desktop"], folder, self.disk)
            self.assertEqual(places.took, 0)
            places.take("20261223.023552", 0, (update.time.time_ns() // 1_000_000) - 12_000)
            # It holds for a desktop started from another image too.
            (folder / "started.elf").write_bytes(b"started again")
            places = update.Places(update.CORES["desktop"], folder, self.disk)
        self.assertEqual((places.took, places.taken), (12, {}))
        told = []
        with patch.object(update, "tool", lambda *words: told.append(words) or {}):
            with update.Making(self.disk, "kagiroi-desktop", "a.rs", places.took):
                pass
        self.assertEqual(told[0][-2:], ("--usual-secs", 12))
        self.assertNotIn("--work", told[-1])

    def test_a_proposal_nobody_took_is_taken_back_before_it_is_written_over(self):
        self.push("1.0", "one")
        self.assertEqual(self.slept, [])
        self.push("1.1", "two")
        self.assertEqual(self.slept, [update.WITHDRAW_SECS])
        calls = self.store.calls
        self.assertLess(len(calls) - 1 - calls[::-1].index("image withdraw"),
                        len(calls) - 1 - calls[::-1].index("image stage"))

    def test_updates_that_wait_go_in_together(self):
        self.push("1.0", "one")
        pushed, said = self.push("1.0", "a", name="memo")
        self.assertIn("先に届けた clock と一緒に入ります", said)
        self.assertEqual(self.push("1.0", "a", name="memo")[0], None)  # it is there
        self.push("1.1", "two")
        self.assertEqual(self.names("user"), {"clock": "1.1", "memo": "1.0"})
        self.store.apply()
        # The generation before the proposal is the one in use: undo stays one step.
        self.push("2.0", "b", name="memo")
        said = []
        update.remove(self.disk, "clock", say=said.append)
        self.assertEqual(self.names("user"), {"memo": "2.0"})
        said = []
        update.status(self.disk, say=said.append)
        self.assertEqual(said, ["memo 1.0", "clock 1.1", "待っている更新: memo → 2.0", "待っている更新: clock を外す"])
        # A change of mind takes back that change alone.
        self.assertIsNone(self.push("1.1", "two")[0])
        self.assertEqual(self.names("user"), {"clock": "1.1", "memo": "2.0"})
        self.assertIsNone(self.push("1.0", "a", name="memo")[0])
        self.assertIsNone(self.store.staged)

    def test_an_update_taken_while_another_is_sent_is_not_undone(self):
        self.push("1.0", "one")
        self.slept.clear()
        with patch.object(update.time, "sleep", lambda secs: self.store.take()):
            self.push("1.0", "a", name="memo")
        self.assertEqual(self.names("user"), {"clock": "1.0", "memo": "1.0"})
        self.assertEqual(self.store.disk["user"], 2)

    def names(self, profile):
        return {name: package["version"]
                for name, package in self.store.held[profile, self.store.staged[profile]].items()}

    def test_servers_are_the_systems_and_the_rest_the_users_until_told_otherwise(self):
        self.push("1", "a", name="net", kind="server")
        self.assertEqual(self.store.staged, {"system": 2, "user": 1})
        self.store.apply()
        self.push("1", "b")
        self.assertEqual(self.store.staged, {"system": 2, "user": 2})
        self.store.apply()
        update.remove(self.disk, "net", say=lambda text: None)
        self.assertEqual(self.store.staged, {"system": 3, "user": 2})
        self.assertEqual(self.names("system"), {})
        with self.assertRaises(update.Failed):
            update.remove(self.disk, "nosuch")

    def send(self, kind="desktop", ok=True, log="", since=1, news=None):
        """`desktop` or `kernel` with the run's side played by the sleeps."""
        folder = self.root / update.LIVE
        folder.mkdir(parents=True, exist_ok=True)
        for core in update.CORES.values():
            (folder / core.started).write_bytes(b"started")
        (folder / "serving.json").write_text(json.dumps({"pid": os.getpid(), "since": since}), encoding="utf-8")
        asked, said = [], []

        def build(_):
            request = folder / "request.json"
            if not request.exists():
                return
            asked.append(json.loads(request.read_text(encoding="utf-8")))
            request.unlink()
            word, name = asked[-1]["id"], asked[-1]["file"]
            self.assertTrue((folder / name).is_file())
            if asked[-1]["kind"] == "sign":
                (folder / name).write_bytes((folder / name).read_bytes() + b" signed")
            else:
                name = f"{word}.elf"
                (folder / name).write_bytes(b"new")
            (folder / f"{word}.log").write_text(log, encoding="utf-8")
            (folder / "answer.json").write_text(
                json.dumps({"id": word, "ok": ok, "file": name if ok else None, "log": f"{word}.log"}),
                encoding="utf-8")

        with patch.object(update, "ROOT", self.root), patch.object(update.time, "sleep", build):
            try:
                return update.send_core(kind, self.disk, say=said.append, news=news), asked, "\n".join(said)
            finally:
                self.left = sorted(path.name for path in folder.iterdir())

    def test_the_running_desktop_builds_its_own_new_code(self):
        pushed, asked, said = self.send()
        self.assertEqual((pushed["name"], pushed["from"]), ("kagiroi-desktop", None))
        self.assertEqual([one["kind"] for one in asked], ["desktop"])
        self.assertIn("kagiroi-desktop ", said)
        self.assertEqual(self.store.staged["system"], 2)
        self.assertEqual(self.store.notes, [("making", "kagiroi-desktop", ""), (None, None, None)])
        self.assertIsNone(self.store.said)
        # Each version lies somewhere else: the one before it still runs.
        self.store.apply()
        self.send()
        # One that waits and is replaced never ran: its place is used again.
        self.send()
        self.send()
        self.store.apply()
        self.send()
        self.assertEqual([slot for slot, _ in self.store.live],
                         ["0x10000000", "0x12000000", "0x14000000", "0x12000000", "0x14000000"])
        self.assertFalse([name for name in self.left
                          if name.endswith((".elf", ".ld", ".log", ".live")) and not name.startswith("started")])
        self.send(news='速く "なった"\n' + "字" * 60)
        self.assertEqual(self.store.said, '速く "なった" ' + "字" * 50 + "…")

    def test_statics_that_outgrew_their_place_cost_one_more_build_once(self):
        self.store.grown, self.store.news = ["CLOCK", "MENU"], ["Clock に欄 zone が増えます（0 から始まります）"]
        pushed, asked, said = self.send()
        self.assertEqual([one["kind"] for one in asked], ["desktop"] * 3)
        # The same name again would be no work for Cargo.
        self.assertEqual(len({one["file"] for one in asked}), 3)
        self.assertEqual({slot for slot, _ in self.store.live}, {"0x10000000"})
        self.assertIn("Clock に欄 zone が増えます", said)
        self.assertEqual(pushed["news"], self.store.news)
        self.store.apply()
        _, asked, _ = self.send()
        self.assertEqual((len(asked), self.store.moved), (1, ["CLOCK", "MENU"]))
        self.assertFalse([name for name in self.left if name.endswith((".elf", ".ld", ".log", ".live", ".moved"))
                          and not name.startswith("started")])
        # One that never settles ends, and says how to go on.
        self.store.grown = [f"S{number}" for number in range(9)]
        with self.assertRaisesRegex(update.Failed, "次に起動すると"):
            self.send()

    def test_new_kernel_code_is_signed_by_the_run_and_has_six_places(self):
        pushed, asked, _ = self.send("kernel")
        self.assertEqual((pushed["name"], pushed["from"]), ("kagiroi-kernel", None))
        self.assertEqual([one["kind"] for one in asked], ["kernel", "sign"])
        self.store.apply()
        with self.assertRaises(update.Failed):
            self.send("kernel", ok=False)
        for _ in range(5):
            self.send("kernel")
            self.store.apply()
        # The version that was not built left its place to the next.
        self.assertEqual([slot for slot, _ in self.store.live], ["0", "1", "1", "2", "3", "4", "5"])
        with self.assertRaisesRegex(update.Failed, "使い切りました"):
            self.send("kernel")
        self.send("kernel", since=2)
        self.assertEqual(self.store.live[-1], ("0", "started-kernel.elf"))

    def test_the_compilers_errors_are_shown_and_nothing_is_sent(self):
        log = "   Compiling displayos\nerror[E0425]: cannot find value `x`\n --> a.rs:1:1\n\nwarning: unused\n"
        with self.assertRaisesRegex(update.Failed, "E0425.*\n.*a.rs:1:1") as caught:
            self.send(ok=False, log=log)
        self.assertNotIn("unused", str(caught.exception))
        self.assertIsNone(self.store.staged)
        # The desktop says so too.
        self.assertEqual(self.store.notes[-1],
                         ("failed", "kagiroi-desktop", "cannot find value `x`\na.rs の 1 行目"))

    def watch(self, acts, what=("desktop", "kernel")):
        """What `watch` sends while the files change as `acts` say, one after
        each time everything rests."""
        folder = self.root / update.LIVE
        folder.mkdir(parents=True, exist_ok=True)
        (self.root / "out/build").mkdir(parents=True, exist_ok=True)
        for core in update.CORES.values():
            (folder / core.started).write_bytes(b"started")
        read = {}
        for kind, names in (("desktop", ["ui/a b.rs", "ui/b.rs", "abi/lib.rs"]), ("kernel", ["abi/lib.rs"])):
            for name in names:
                path = self.root / name
                path.parent.mkdir(exist_ok=True)
                if not path.exists():
                    path.write_text(name, encoding="utf-8")
                    os.utime(path, (1, 1))
            made = self.root / "out/build/made.rs"
            made.touch()
            read[kind] = str(self.root / f"out/build/{kind}.d")
            listed = " ".join(str(path).replace(" ", "\\ ") for path in [*(self.root / name for name in names), made])
            Path(read[kind]).write_text(f"{self.root}/out/build/{kind}: {listed}\n", encoding="utf-8")
        for name in ("Cargo.toml", "abi/Cargo.toml"):
            (self.root / name).touch()
            os.utime(self.root / name, (1, 1))
        serving = folder / "serving.json"
        serving.write_text(json.dumps({"pid": os.getpid(), "since": 1, "began": 2_000, "read": read}), encoding="utf-8")
        sent, said, clock, acts = [], [], [0.0], list(acts)

        def rest(secs):
            clock[0] += secs
            if clock[0] >= rest.next:
                rest.next = clock[0] + 2
                if acts:
                    acts.pop(0)()
                else:
                    serving.unlink(missing_ok=True)
        rest.next = 2

        def send(kind, disk, say, text, news):
            self.assertEqual(news, "直した所: " + text.rpartition("/")[2])
            sent.append((kind, text))
            if text.startswith("ui/b.rs") and "broken" in (self.root / "ui/b.rs").read_text(encoding="utf-8"):
                raise update.Failed("作れませんでした:\n  b.rs")
            return {"version": "x"}

        with patch.object(update, "ROOT", self.root), patch.object(update, "send_core", send), \
                patch.object(update.time, "sleep", rest), patch.object(update.time, "monotonic", lambda: clock[0]):
            update.watch(self.disk, list(what), say=said.append, starts=1)
        return sent, said

    def test_what_is_saved_is_sent_and_only_when_it_says_something_else(self):
        def save(name, text):
            return lambda: (self.root / name).write_text(text, encoding="utf-8")

        sent, said = self.watch([
            save("ui/a b.rs", "new"),
            save("ui/a b.rs", "new"),  # saved again as it was
            save("abi/lib.rs", "new"),  # both read it, and the Kernel goes first
            save("ui/b.rs", "broken"),
            save("ui/b.rs", "ui/b.rs"),  # as it was before that
            save("out/build/made.rs", "new"),
        ])
        self.assertEqual(sent, [("desktop", "ui/a b.rs"), ("kernel", "abi/lib.rs"), ("desktop", "abi/lib.rs"),
                                ("desktop", "ui/b.rs")])
        self.assertIn("  作れませんでした:\n    b.rs", said)
        self.assertIn("  最後に送った版と同じ中身に戻りました", said)
        self.assertEqual(said[-1], "デスクトップが終わりました")

    def test_what_was_saved_since_the_desktop_was_built_is_sent_at_once(self):
        (self.root / "ui").mkdir()
        (self.root / "ui/b.rs").write_text("later", encoding="utf-8")
        self.assertEqual(self.watch([])[0], [("desktop", "ui/b.rs")])

    def test_what_cannot_be_updated_live_is_refused_before_anything_is_written(self):
        folder = self.package("1.0", "one")
        manifest = folder / update.MANIFEST
        manifest.write_text(manifest.read_text(encoding="utf-8").replace("\n\n", '\nlayout = "fhs"\n\n', 1), encoding="utf-8")
        with self.assertRaisesRegex(update.Failed, "fhs"):
            update.push(self.disk, folder, say=lambda _: None)
        self.assertIsNone(self.store.staged)
        self.running = False
        with self.assertRaisesRegex(update.Failed, "次に起動すると"):
            self.send()
        self.running = True
        self.store.calls.clear()
        update.store_of(self.disk).rmdir()
        with self.assertRaises(update.Failed):
            self.push("1.0", "one")
        self.assertEqual(self.store.calls, [])

    def test_a_package_is_sent_as_its_folder_changes(self):
        folder = self.package("1.0", "one")

        def look():
            versions.append(self.names("user") if self.store.staged else None)
        versions = []
        self.watch([look, self.store.apply, lambda: self.package("1.0", "two"), look], what=[folder])
        self.assertEqual(versions, [{"clock": "1.0"}, {"clock": "1.0+2"}])

def shelf_part(path):
    spec = importlib.util.spec_from_file_location(Path(path).stem, update.ROOT / update.SHELF / path)
    module = sys.modules[spec.name] = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class AssembliumShelfTests(unittest.TestCase):
    def setUp(self):
        self.reader = shelf_part("assemblium/lib/reader.py")
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.home = Path(self.temp.name)
        self.folder = update.ROOT / update.SHELF / "assemblium"

    def test_shelf_skips_missing_or_invalid_inputs_and_preserves_other_apps(self):
        with patch.object(update.runpy, "run_path", return_value={"shelf_payload": dict}):
            self.assertIsNone(update.shelf_source(self.folder, self.home))
        with patch.object(update.runpy, "run_path", side_effect=ValueError("not valid")), \
                patch.object(update.sys, "stderr"):
            self.assertIsNone(update.shelf_source(self.folder, self.home))
            self.assertTrue((update.shelf_source(self.folder.parent / "memo", self.home) / "bin/memo").is_file())

    def test_runner_is_executable_and_upstream_is_data(self):
        raw = {"lib/kapp": (b"arm", 0o755), "lib/assemblium.x64": (b"elf", 0o444)}
        with patch.object(update.runpy, "run_path", return_value={"shelf_payload": lambda: raw}):
            path = update.shelf_source(self.folder, self.home)
        for name, (content, mode) in raw.items():
            self.assertEqual((path / name).read_bytes(), content)
            self.assertEqual((path / name).stat().st_mode & 0o777, mode)
        self.assertTrue(os.access(path / "bin/assemblium", os.X_OK))
        self.assertIn(b"border-radius", (path / "lib/layout.html").read_bytes())

    def test_css_sample_returns_to_the_original_input_and_view(self):
        r = self.reader
        for text in ("", "  <h1>夜明け</h1> ", "/home/fixture/test.html", "/workspace/test.html"):
            for view in r.VIEWS:
                value, mode, saved = r.toggle_example(text, view, ("", "本文"))
                self.assertEqual((value, mode), (r.LAYOUT, r.PREVIEW))
                self.assertEqual(r.toggle_example(value, "リンク", saved), (text, view, ("", "本文")))

    def test_input_is_selected_by_the_reader(self):
        for value in ("https://example.org/", "file:///home/fixture/page.html", "../a.html", "/home/../a.html",
                      "/tmp/out.html", "/home/fixture/a.txt", "--mcp", "<p>" + "x" * 1048576):
            with self.assertRaises(ValueError):
                self.reader.document(value)
        self.assertEqual(self.reader.document(" <p>夜</p> ")[1], "<p>夜</p>".encode())
        self.assertNotEqual(self.reader.document("")[1], self.reader.document("kagiroi:layout")[1])

    def test_one_fixed_input_per_view_even_if_the_page_contains_options(self):
        reader = self.reader
        html = "<p>--help --mcp --header</p>"
        with patch.object(Path, "home", return_value=self.home), \
                patch.object(reader.subprocess, "run") as run:
            def command(argv, **opts):
                self.assertEqual(Path(argv[3]).read_bytes(), html.encode())
                self.assertEqual(argv[:3], [reader.HERE / "kapp", reader.HERE / "assemblium.x64", "--file"])
                self.assertEqual(argv[4:7], ["--no-input", "--", "--headless"])
                self.assertEqual(argv[-1], "file:///input/page.html")
                self.assertNotIn("--header", argv)
                self.assertNotIn("--mcp", argv)
                return SimpleNamespace(stdout=b"output", stderr=b"", returncode=0)
            run.side_effect = command
            for view in ("本文", "リンク", "Markdown", "読み上げ構造"):
                self.assertEqual(reader.render(html, view)[1], "output")
                self.assertIn(reader.VIEWS[view], run.call_args.args[0])
            self.assertEqual(list(self.home.iterdir()), [])

    def test_preview_allows_only_one_local_render_and_rejects_a_wrong_reply(self):
        r = self.reader
        with patch.object(Path, "home", return_value=self.home), \
                patch.object(r.subprocess, "run") as run:
            run.return_value = SimpleNamespace(stdout=b"{}", stderr=b"", returncode=0)
            self.assertEqual(r.render('<a href="https://example.org/">web</a>', r.PREVIEW)[2], 0)
            msg = json.loads(run.call_args.kwargs["input"])
            self.assertEqual(msg["method"], "tools/call")
            self.assertEqual(msg["params"], {"name": "assemblium_screenshot", "arguments": {
                "url": "file:///input/page.html", "width": r.WIDTH, "height": r.HEIGHT}})
            self.assertEqual(list(self.home.iterdir()), [])
        png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR" + r.WIDTH.to_bytes(4, "big") + r.HEIGHT.to_bytes(4, "big")
        for data in (b"no", png[:-1], png[:19] + b"\0" + png[20:]):
            item = {"type": "image", "mimeType": "image/png", "data": r.base64.b64encode(data).decode()}
            with self.assertRaises(ValueError):
                r.screenshot(json.dumps({"jsonrpc": "2.0", "id": 1, "result": {"content": [item]}}))

    def test_timeout_and_child_failure_do_not_display_partial_results(self):
        r = self.reader
        with patch.object(Path, "home", return_value=self.home), \
                patch.object(r.subprocess, "run") as run:
            run.side_effect = r.subprocess.TimeoutExpired("kapp", 15)
            self.assertEqual(r.render("", "本文")[0], "時間切れ")
            run.side_effect = None
            run.return_value = SimpleNamespace(returncode=1, stdout=b"partial", stderr=b"")
            self.assertEqual(r.render("", "本文")[2], 0)
            self.assertEqual(list(self.home.iterdir()), [])


class ShelfTests(unittest.TestCase):
    """What the programs of the shelf reckon with; their windows are tried in the guest."""

    def test_a_line_of_sums(self):
        sums = shelf_part("sums/lib/sums.py")
        for line, value in (("0.1 + 0.2", "0.3"), ("（1", None), ("(120 + 80) × 1.1", "220"), ("（1 + 2）× 3", "9"), ("7 ÷ 0", None),
                            ("1,200 − 200", "1000"), ("50%", "0.5"), ("-3 × -2", "6"), ("1 ÷ 3", "0.333333333333"),
                            ("2 ** 9", None), ("open('x')", None), ("9 × ", None), ("", None),
                            ("0.0000001 × 1", "0.0000001"), ("9" * 40, None), ("(" * 150, None)):
            found = sums.reckon(line)
            self.assertEqual(None if found is None else sums.shown(found), value, line)

    def test_a_line_of_the_calendar(self):
        plans = shelf_part("calendar/lib/plans.py")
        for line, each, at, what in (
            ("歯医者", "", "", "歯医者"), ("9:05 散歩", "", "09:05", "散歩"), ("１０：３０　歯医者", "", "10:30", "歯医者"),
            ("毎週 10時半 会議 と 昼", "week", "10:30", "会議 と 昼"), ("7時 毎日 薬", "day", "07:00", "薬"),
            ("18時5分 迎え", "", "18:05", "迎え"), ("25:00 夜", "", "", "25:00 夜"), ("10:75 謎", "", "", "10:75 謎"),
            ("毎年", *[None] * 3), ("10:30 ", *[None] * 3), ("", *[None] * 3)):
            found = plans.written(line)
            self.assertEqual(found, None if what is None else {"each": each, "at": at, "what": what}, line)

    def test_the_days_a_plan_falls_on(self):
        plans, date = shelf_part("calendar/lib/plans.py"), datetime.date
        def days(on, each, *seen):
            plan = {"on": on, "each": each, "at": "", "what": "x"}
            return [day.isoformat()[5:] for day in seen if plans.falls(plan, day)]
        def month(year, number):
            return [date(year, number, day) for day in range(1, calendar.monthrange(year, number)[1] + 1)]
        self.assertEqual(days("2026-12-24", "", *month(2026, 12)), ["12-24"])
        self.assertEqual(days("2026-12-24", "week", *month(2026, 12), *month(2027, 1)),
                         ["12-24", "12-31", "01-07", "01-14", "01-21", "01-28"])
        self.assertEqual(days("2026-12-30", "day", *month(2026, 12)), ["12-30", "12-31"])
        # The last day of a month that is too short.
        self.assertEqual(days("2027-01-31", "month", *month(2027, 1), *month(2027, 2), *month(2027, 3)),
                         ["01-31", "02-28", "03-31"])
        self.assertEqual(days("2028-02-29", "year", *month(2029, 2), *month(2032, 2)), ["02-28", "02-29"])
        self.assertEqual(plans.moved(date(2027, 1, 31), 1), date(2027, 2, 28))
        self.assertEqual(plans.moved(date(2027, 1, 31), -1), date(2026, 12, 31))
        shown = plans.shown_days(2026, 12)
        self.assertEqual((shown[0], shown[-1], len(shown)), (date(2026, 11, 29), date(2027, 1, 9), 42))

    def test_what_comes_next(self):
        plans, today = shelf_part("calendar/lib/plans.py"), datetime.date(2026, 12, 24)
        held = [{"on": "2026-12-24", "each": "", "at": at, "what": what}
                for at, what in (("09:00", "past"), ("18:00", "late"), ("", "all day"))]
        held.append({"on": "2026-12-18", "each": "week", "at": "10:00", "what": "weekly"})
        found = [(plans.far(day, today), plan["what"]) for day, plan in plans.ahead(held, today, "12:00", 4)]
        self.assertEqual(found, [("今日", "all day"), ("今日", "late"), ("明日", "weekly"), ("8 日後", "weekly")])
        held = []
        # The same name looks the same; another takes the color used least.
        for what, color in (("a", 0), ("b", 1), ("a", 0), ("c", 2), ("d", 1)):
            self.assertEqual(plans.color_for(held, what, 3), color, what)
            held.append({"what": what, "color": color})
        self.assertEqual(plans.short("歯医者の予約", 8), "歯医者…")
        self.assertEqual(plans.short("歯医者", 6), "歯医者")


PLACE = shelf_part("files/lib/place.py")


class ShelfFilesTests(unittest.TestCase):
    """`apps/shelf/files`: nothing a person keeps is lost by it."""

    def setUp(self):
        held = tempfile.TemporaryDirectory()
        self.addCleanup(held.cleanup)
        self.top = Path(held.name) / "home"
        self.top.mkdir()
        self.own = Path(held.name) / "own" / "bin"

    def write(self, name, what=b"x"):
        path = self.top / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(what)
        return path

    def test_a_folder_is_listed_by_what_lies_in_it(self):
        self.write("b.txt", "あいう".encode())
        self.write("絵/one.png")
        self.write("絵/.half.new")
        self.write("run", b"#!/bin/sh\n")
        self.write("tool", b"\x7fELF\0")
        self.write("data", b"\0\1\2")
        self.write("plain", "書いた".encode())
        self.write(".hidden")
        os.symlink("/nowhere", self.top / "a-link")
        seen = [(one.name, one.kind) for one in PLACE.listed(self.top)[0]]
        self.assertEqual(seen, [("絵", "folder"), ("a-link", "other"), ("b.txt", "text"), ("data", "other"),
                                ("plain", "text"), ("run", "program"), ("tool", "program")])
        self.assertEqual(PLACE.listed(self.top)[0][0].size, 1, "what is hidden is not counted")
        # A character cut at the end of what is read is no reason to call it something else.
        long = self.write("long", "あ".encode() * 3000)
        self.assertEqual((PLACE.kind_of(long), set(PLACE.beginning(long))), ("text", {"あ"}))

    def test_what_is_thrown_away_comes_back_beside_what_took_its_name(self):
        thrown = PLACE.Bin(self.own)
        first = self.write("notes/a.txt", b"one")
        key = thrown.throw(first)
        self.assertFalse(first.exists())
        self.write("notes/a.txt", b"two")
        again = thrown.throw(self.top / "notes/a.txt")
        self.write("notes/a.txt", b"three")
        # The bin is what the disk holds: a program started anew knows it too.
        thrown = PLACE.Bin(self.own)
        self.assertEqual([one.key for one in thrown.listed()], [again, key], "the last one first")
        self.assertEqual(thrown.give_back(key, self.top).name, "a (2).txt")
        self.assertEqual({p.name: p.read_bytes() for p in (self.top / "notes").iterdir()},
                         {"a.txt": b"three", "a (2).txt": b"one"})
        # Its folder is gone: it comes to the top.
        for path in (self.top / "notes").iterdir():
            path.unlink()
        (self.top / "notes").rmdir()
        self.assertEqual(thrown.give_back(again, self.top), self.top / "a.txt")
        self.assertEqual(thrown.listed(), [])
        # A thing whose place was not written down whole is not lost.
        thrown.throw(self.top / "a.txt")
        (self.own / "index.json").write_text("{ half")
        thrown = PLACE.Bin(self.own)
        [one] = thrown.listed()
        self.assertEqual(thrown.give_back(one.key, self.top).read_bytes(), b"two")

    def test_a_text_is_written_whole_and_never_over_what_another_wrote(self):
        path = self.write("a.sh", "#!/bin/sh\r\nあ\n".encode())
        path.chmod(0o750)
        text, stamp = PLACE.taken(path)
        self.assertEqual(text, "#!/bin/sh\r\nあ\n")
        stamp = PLACE.written(path, text + "い", stamp)
        self.assertEqual((path.read_bytes(), path.stat().st_mode & 0o777), ((text + "い").encode(), 0o750))
        path.write_text("another")
        with self.assertRaises(PLACE.Refused):
            PLACE.written(path, "mine", stamp)
        self.assertEqual(path.read_text(), "another")
        PLACE.written(path, "mine", None)
        self.assertEqual(path.read_text(), "mine")
        # A link leads to what is written, and stays one.
        link = self.top / "link.txt"
        link.symlink_to(path)
        PLACE.written(link, "through", PLACE.taken(link)[1])
        self.assertEqual((link.is_symlink(), path.read_text()), (True, "through"))
        # Nothing is left of what could not be saved.
        with patch.object(PLACE.os, "replace", side_effect=OSError(28, "No space")), self.assertRaises(OSError):
            PLACE.written(path, "lost", None)
        self.assertEqual((path.read_text(), sorted(os.listdir(self.top))), ("through", ["a.sh", "link.txt"]))
        for held in (b"\xff\xfe", b"a\0b", b"x" * (PLACE.WRITTEN + 1)):
            with self.assertRaises(PLACE.Refused):
                PLACE.taken(self.write("other", held))
        made = [PLACE.new_text(self.top).name for _ in range(2)]
        self.assertEqual(made, ["新しい文書.txt", "新しい文書 (2).txt"])

    def test_destroying_a_link_leaves_what_it_points_to(self):
        folder = self.write("kept/a.txt").parent
        link = self.top / "link"
        os.symlink(folder, link)
        thrown = PLACE.Bin(self.own)
        # What cannot be moved stays and leaves nothing in the bin.
        with self.assertRaises(OSError):
            thrown.throw(self.top / "gone")
        self.assertEqual((thrown.listed(), PLACE.Bin(self.own).known), ([], {}))
        thrown.destroy(thrown.throw(link))
        thrown.destroy(thrown.throw(self.write("old/deep/b.txt").parents[1]))
        self.assertTrue((folder / "a.txt").exists())
        self.assertEqual([one.name for one in PLACE.listed(self.top)[0]], ["kept"])
        self.assertEqual(os.listdir(self.own), ["index.json"])

    def test_a_name_never_takes_another_files_place(self):
        one, two = self.write("one", b"1"), self.write("two", b"2")
        for name in ("two", "", "  ", "a/b", "..", ".hidden", "a\0b", "長" * 86):
            with self.assertRaises(PLACE.Refused, msg=name):
                PLACE.renamed(one, name)
        self.assertEqual((one.read_bytes(), two.read_bytes()), (b"1", b"2"))
        self.assertEqual(PLACE.renamed(one, " 三 ").read_bytes(), b"1")
        made = [PLACE.new_folder(self.top).name for _ in range(2)]
        self.assertEqual(made, ["新しいフォルダー", "新しいフォルダー (2)"])

    def test_a_search_finds_names_first_and_then_what_is_written(self):
        self.write("メモ/買い物.txt", "牛乳\nＡＢＣ のパン\n".encode())
        self.write("メモ/xabc.md")
        self.write("abc.txt")
        self.write("絵/ABC.png", b"\0abc")
        self.write("data", b"\0abc")
        self.write(".hidden/abc.txt")
        os.symlink(self.top, self.top / "loop")
        found = lambda asked: [(one.name, one.line) for one in PLACE.found(self.top, asked)[0]]
        self.assertEqual(found("abc"), [("abc.txt", ""), ("ABC.png", ""), ("xabc.md", ""), ("買い物.txt", "ＡＢＣ のパン")])
        self.assertEqual(found("買い　牛乳"), [("買い物.txt", "牛乳")], "a word of the name and one of the text")
        self.assertEqual((found("絵"), found("ない"), found("  ")), ([("絵", "")], [], []))
        self.assertEqual(PLACE.found(self.top, "牛乳")[0][0].home, str(self.top / "メモ"))
        # It ends when a person would stop waiting, and says that it is not all.
        clock = iter(range(100))
        self.assertEqual(PLACE.found(self.top, "abc", now=lambda: next(clock)), ([], False))
        self.assertTrue(PLACE.found(self.top, "abc")[1])

if __name__ == "__main__":
    unittest.main()
