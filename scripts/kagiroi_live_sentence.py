#!/usr/bin/env python3
"""Change the desktop's version in the middle of a sentence, and finish the sentence.

    kagiroi_live_sentence.py build                make the desktop and the versions it changes to
    kagiroi_live_sentence.py trial plain          write the document without a change of version
    kagiroi_live_sentence.py trial change         the same keys; two versions come in meanwhile
    kagiroi_live_sentence.py trial fall           the same keys; versions come in that fall
    kagiroi_live_sentence.py trial hang           ... that never answer again, and one that only takes long
    kagiroi_live_sentence.py trial large          keys in a document as long as one may be
    kagiroi_live_sentence.py all [--runs 5]       `plain`, `change` as often as told, and the others
    kagiroi_live_sentence.py report               tell once more what the trials so far showed
    kagiroi_live_sentence.py film change|hang     one of them with the screen recorded

The desktop is the ordinary one with the feature `live-sentence-trial`, which
notes what every key did (`libraryOS/displayos/src/runtime/live_trial.rs`).
The guest's counter and the host's clock are one counter with two starts, so a
key sent here and a frame shown there have a time between them.

Everything is under `out/review/live-sentence` (`--out`). QEMU has no window;
its control socket is a Unix socket only this user reaches. Development
diagnostic, no release evidence.

See docs/ops/runbooks/qemu-input-runbook.md, 「変換の途中で版を替える試験」.
"""
import argparse
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import re
import runpy
import shutil
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from types import SimpleNamespace

ROOT = Path(__file__).resolve().parents[1]


def module(name):
    return SimpleNamespace(**runpy.run_path(str(Path(__file__).with_name(name + ".py"))))


dawn, update, storage = map(module, ("kagiroi_dawn_record", "kagiroi_update", "kagiroi_native_continuity_storage"))
ROLE = {"role": "development_diagnostic", "acceptance_eligible": False, "release_proof": False}
FEATURE = "live-sentence-trial"
LAB = Path("out/review/live-sentence")
SERIAL = ROOT / "serial.log"
HZ = 24_000_000
# Both are built into the image: every start has the same.
SIZE, SCALE = "1920x1080", "1.25"

TRIAL = Path("libraryOS/displayos/src/runtime/live_trial.rs")
COMPOSER = Path("libraryOS/displayos/src/ui/ime/composer.rs")
NUMBER = "pub(crate) const NUMBER: u32 = 1;\n"
FAULT = "const FAULT: Option<(Place, Fault)> = None;\n"
# The conversion under way gets another field: what the desktop holds is
# rebuilt, with the sentence in it.
FIELD = [(COMPOSER, "    origin: Vec<char>,\n}\n", "    origin: Vec<char>,\n    _trial: u64,\n}\n"),
         (COMPOSER, "            origin: Vec::new(),\n        }\n",
          "            origin: Vec::new(),\n            _trial: 0,\n        }\n")]


def version(number, fault=None, more=()):
    made = [(TRIAL, NUMBER, NUMBER.replace("1", str(number))), *more]
    if fault:
        made.append((TRIAL, FAULT, FAULT.replace("None", "Some((Place::%s, Fault::%s))" % fault)))
    return made


# What the versions with a fault do, and how far the key is then: the Enter
# that ends the conversion they came into, or the save. 9 only takes long.
FAULTS = {"4": ("Converted", "Panics"), "5": ("Taken", "Reads"), "6": ("Done", "Digs"), "7": ("Asked", "Eats"),
          "8": ("Converted", "Spins"), "9": ("Taken", "Lags"), "10": ("Done", "Waits"), "11": ("Answered", "Locks")}
# 2 has another form of the conversion and 3 the old one again.
VERSIONS = {"2": version(2, more=FIELD), "3": version(3), **{name: version(name, FAULTS[name]) for name in FAULTS}}
FALLS = {name for name, (_, how) in FAULTS.items() if how != "Lags"}


class Failed(Exception):
    pass


def require(condition, reason):
    if not condition:
        raise Failed(reason)


def uptime():
    return subprocess.run(["uptime"], stdout=subprocess.PIPE, text=True).stdout.strip()


def host_ns():
    """The counter the guest reads, in nanoseconds, with the host's start."""
    return time.clock_gettime_ns(time.CLOCK_UPTIME_RAW)


@contextmanager
def patched(edits):
    """The sources with `edits` in them, and as they were afterwards."""
    kept = {}
    try:
        for path, old, new in edits:
            text = (ROOT / path).read_text(encoding="utf-8")
            require(text.count(old) == 1, f"{path} no longer has one {old.strip()!r}")
            kept.setdefault(path, text)
            (ROOT / path).write_text(text.replace(old, new), encoding="utf-8")
        yield
    finally:
        for path, text in kept.items():
            (ROOT / path).write_text(text, encoding="utf-8")


def clone(source, target):
    """A copy that shares its blocks where the volume can."""
    subprocess.run(["cp", "-cR" if source.is_dir() else "-c", source, target], check=True)


class Notes:
    """What the guest says of the trial on the serial line, as it comes."""

    def __init__(self):
        self.lock, self.offset, self.rest = threading.Lock(), 0, b""
        self.text, self.changes, self.lines, self.lost = "", [], [], []

    def take(self, data):
        """Whether new code was read, and waits for one key more."""
        ready = False
        *lines, self.rest = (self.rest + data).split(b"\n")
        with self.lock:
            for line in lines:
                line = line.rstrip(b"\r").decode("ascii", "replace")
                # A word of the kernel's may stand before it on the line.
                if line.endswith("[TRIAL] ready"):
                    ready = True
                elif part := re.search(r"\[TRIAL\] (\d+) (.*)", line):
                    if int(part[1]) != len(self.text):
                        self.lost.append(line)
                    self.text += part[2]
                elif "kagiroi.update.v1" in line or "[PANIC]" in line or "[UPDATE]" in line:
                    self.lines.append(line)
        return ready

    def rows(self):
        with self.lock:
            require(not self.lost, "a line of the notes is missing")
            return [json.loads(row) for row in self.text.split("~")[:-1]]

    def said(self, state):
        """What the desktop said of its own versions, in this state."""
        found = []
        with self.lock:
            for line in self.lines:
                if '"kagiroi.update.v1"' in line:
                    row = json.loads(line[line.index("{"):])
                    if row["what"] == "core" and row["state"] == state:
                        found.append(row["detail"])
        return found


class Desktop:
    """One start of the desktop on `disk`, without a window."""

    def __init__(self, out, disk, build=False):
        self.out, self.disk, self.build = out, disk, build
        self.notes, self.ready = Notes(), threading.Event()
        self.replayed, self.sent, self.ended = 0, [], False

    def __enter__(self):
        self.out.mkdir(parents=True)
        dawn.use_size(SIZE)
        self.private = Path(tempfile.mkdtemp(prefix="dawn-", dir=os.environ.get("TMPDIR") or "/tmp"))
        endpoint = self.private / "qmp.sock"
        environment = dict(os.environ, DISPLAYOS_FEATURES=FEATURE, KAGIROI_QEMU_ACCEL="hvf")
        command = [dawn.BROKER, "--scope", "live-sentence", "--execution-class", "authority-free-local-diagnostic",
                   "--timeout-secs", "1700", "--", "cargo", "run", "--package", "xtask", "--", "--arch", "aarch64",
                   "run", "--desktop", "--desktop-renderer", "cpu", "--headless", "--res", SIZE,
                   "--scale", SCALE, *([] if self.build else ["--no-build"]),
                   "--desktop-disk", str(self.disk), "--qemu-extra=-qmp",
                   "--qemu-extra=unix:%s,server=on,wait=off" % endpoint]
        self.log = (self.out / "run.log").open("w+b")
        self.flight = subprocess.Popen(command, cwd=ROOT, env=environment, stdout=self.log, stderr=subprocess.STDOUT)
        try:
            self.until(endpoint.exists, 1700, "the machine did not start: see run.log")
            self.qmp = dawn.Qmp(endpoint)
            # The run writes the line anew for each start.
            self.reader = threading.Thread(target=self.read, daemon=True)
            self.reader.start()
            self.until(lambda: b"post-ack settle 500ms command=storage bootstrap" in
                       (self.out / "run.log").read_bytes(), 120, "the desktop did not come up: see run.log")
            time.sleep(3)
            # A desktop with a disk starts at its home. The trial counts the
            # tabs of the one with panels.
            dawn.type_line(self.qmp, "shell frame bench")
            time.sleep(1)
        except BaseException:
            self.__exit__(None, None, None)
            raise
        return self

    def __exit__(self, *_):
        self.ended = True
        try:
            if self.flight.poll() is None:
                self.qmp.command("quit")
        except (AttributeError, dawn.RecordError, OSError, ValueError):
            pass
        try:
            self.flight.wait(timeout=60)
        except subprocess.TimeoutExpired:
            self.flight.terminate()
            self.flight.wait()
        self.log.close()
        shutil.rmtree(self.private, ignore_errors=True)
        if SERIAL.is_file():
            shutil.copyfile(SERIAL, self.out / "serial.log")

    def until(self, there, secs, reason):
        end = time.monotonic() + secs
        while not there():
            require(self.flight.poll() is None and time.monotonic() < end, reason)
            time.sleep(0.2)

    def read(self):
        with SERIAL.open("rb") as line:
            while not self.ended:
                data = line.read()
                if not data:
                    time.sleep(0.001)
                elif self.notes.take(data):
                    self.ready.set()

    def send(self, events, name=None, gap=0.09):
        """One report of the keyboard or the pointer. `name` is the key the
        document gets."""
        path = dawn.KEYBOARD if events[0]["type"] == "key" else dawn.POINTER
        before, first = self.qmp.used(path), None
        while True:
            at = host_ns()
            first = first or at
            self.qmp.command("input-send-event", events=events)
            came = (self.qmp.used(path) - before) & 0xFFFF
            if came == len(events) + 1:
                break
            # The device had no room for the report; nothing of it came in.
            require(came == 0 and host_ns() - first < 15e9, "a key came in part or not at all")
            self.replayed += 1
            time.sleep(0.002)
        if name:
            self.sent.append({"key": name, "ns": at})
        time.sleep(gap)

    def type(self, text, gap=0.03):
        """Typed where the document is not."""
        for batch in dawn.text_events(text):
            self.send(batch, gap=gap)

    def chord(self, *codes, name=None, gap=0.09):
        key = dawn.key
        self.send([key(code, True) for code in codes] + [key(code, False) for code in reversed(codes)], name, gap)

    def mark(self, text):
        """What is seen from here on, for a film."""

    def screen(self, name):
        shot = self.out / f"{name}.ppm"
        self.qmp.command("screendump", filename=str(shot), device="video0", head=0)
        if shutil.which("ffmpeg"):
            subprocess.run(["ffmpeg", "-y", "-loglevel", "error", "-i", shot, shot.with_suffix(".png")], check=True)
            shot.unlink()


class Filmed(Desktop):
    """The same with the screen recorded, which makes everything slower."""

    def __enter__(self):
        super().__enter__()
        # The recorder and the keys share the one connection.
        lock, command = threading.Lock(), self.qmp.command

        def one_at_a_time(*words, **more):
            with lock:
                return command(*words, **more)

        self.qmp.command = one_at_a_time
        self.contents, self.began, self.over = [], time.monotonic(), False
        # The recorder plays one long wait, which ends when its clock says so.
        clock = lambda: 1e9 if self.over else time.monotonic()
        self.recorder = threading.Thread(target=lambda: self.rows.extend(
            dawn.record(self.qmp, [("wait", 6e5)], self.out, fps=20, clock=clock)))
        self.rows = []
        self.recorder.start()
        return self

    def mark(self, text):
        at = int(time.monotonic() - self.began)
        self.contents.append(f"{at // 60}:{at % 60:02} {text}")

    def __exit__(self, *trouble):
        if hasattr(self, "recorder"):
            self.over = True
            self.recorder.join()
        super().__exit__(*trouble)
        if getattr(self, "rows", None):
            write_json(self.out / "index.json", {"size": SIZE, "fps_limit": 20, "frames": self.rows[:-1]})
            print(dawn.summary(dawn.analyze(self.out)))
            shutil.rmtree(self.out / "frames")
            (self.out / "contents.txt").write_text("\n".join(self.contents) + "\n", encoding="utf-8")


def started():
    """The desktop that was started last. The versions go on with its code only."""
    return hashlib.sha256((ROOT / update.LIVE / update.CORES["desktop"].started).read_bytes()).hexdigest()


def build(lab):
    """The desktop as the sources are, and the versions it changes to."""
    dirty = subprocess.run(["git", "status", "--porcelain", "--", str(TRIAL), str(COMPOSER)], cwd=ROOT,
                           stdout=subprocess.PIPE, text=True, check=True).stdout
    require(not [line for line in dirty.splitlines() if line[1] == "M"] or os.environ.get("KAGIROI_TRIAL_DIRTY"),
            "commit or stage the sources the versions are made of first")
    lab.mkdir(parents=True, exist_ok=True)
    disk = lab / "disk.img"
    for old in lab.glob("disk.*"):
        shutil.rmtree(old) if old.is_dir() else old.unlink()
    print("the disk:", update.prepare(disk))
    base = lab / "base"
    clone(disk, lab / "build.img")
    clone(update.store_of(disk), update.store_of(lab / "build.img"))
    shutil.rmtree(lab / "versions", ignore_errors=True)
    shutil.rmtree(base, ignore_errors=True)
    (lab / "versions").mkdir()
    made = {}
    with Desktop(base, lab / "build.img", build=True):
        base = started()
        core, folder = update.CORES["desktop"], ROOT / update.LIVE
        for number, name in enumerate(VERSIONS):
            places = update.Places(core, folder, lab / "build.img")
            word, packed = time.strftime("%Y%m%d-%H%M%S", time.gmtime()), lab / f"{name}.live"
            began = time.monotonic()
            with patched(VERSIONS[name]):
                told = update.build_and_pack("desktop", core.slot(number), places, word, packed)
            package = update.core_package(core, packed, word, lab / "versions" / name)
            made[name] = {"version": word.replace("-", "."), "bytes": (package / core.file).stat().st_size,
                          "took_s": round(time.monotonic() - began), "news": told.get("news", [])}
            print("version", name, made[name])
    for old in lab.glob("build.*"):
        shutil.rmtree(old) if old.is_dir() else old.unlink()
    (lab / "built.json").write_text(json.dumps({"started": base, "versions": made}, indent=1) + "\n")


TITLE = "bunsho"
# What the disk has to hold in the end: the second line is the sentence, and
# the first got another day while it was selected.
TEXT = "予定：今日の昼\n前の世代で書き始めた一文を、次の世代で書き終える。"
NAMES = {"spc": "Char(' ')", "ret": "Enter", "up": "Up", "down": "Down", "end": "End", "alt i": "ImeToggle",
         "shift left": "Left", "right": "Right", "ctrl a": "CtrlA", "ctrl c": "CtrlC", "ctrl v": "CtrlV",
         "ctrl z": "CtrlZ", "ctrl y": "CtrlY", "ctrl s": "CtrlS"}
# A program that answers with a number only it knows, and one that counts until
# it is told to stop.
ANSWERS = ("import os,hashlib;s=os.urandom(16);print('pre',os.getpid(),hashlib.sha256(s).hexdigest());"
           "[print('got',os.getpid(),x) for x in iter(input,'end')];print('post',os.getpid(),s.hex())")
COUNTS = ("import os,select as s,itertools as t;print('pid',os.getpid());"
          "[print(i) for i in t.takewhile(lambda _:not s.select([0],[],[],.1)[0],t.count())];print('end')")
# What makes a document as long as one may be, doubled ten times, and is then
# typed into it.
LINE, WORD = "0123456789" * 6 + "012", "abcdefghijklmnopqrst"
PLANS = {"plain": {}, "change": {"A": "2", "C": "3"}, "fall": {"A": "4", "B": "5", "C": "6", "S": "7"},
         "hang": {"A": "8", "B": "9", "C": "10", "S": "11"}, "large": {"A": "3"}}
# So much of it is filmed.
SHORT = {"hang": {"A": "10"}}


class Run:
    """The document is written once. `plan` names the version that comes at
    each place."""

    def __init__(self, desktop, lab, plan):
        self.desktop, self.lab, self.plan, self.mark = desktop, lab, plan, desktop.mark
        self.told, self.asked, self.phases = [], [], {}

    def keys(self, *words, gap=0.06):
        """Keys for the document."""
        for word in words:
            if word in NAMES:
                self.desktop.chord(*word.split(), name=NAMES[word], gap=gap)
            else:
                for char, batch in zip(word, dawn.text_events(word)):
                    self.desktop.send(batch, f"Char('{char}')", gap)

    def drag(self, tab, to):
        """Takes the tab there: the window gets that part of the work area."""
        rel, send = dawn.rel, self.desktop.send
        button = lambda down: [{"type": "btn", "data": {"down": down, "button": "left"}}]
        send(rel(-16000, -16000))
        send(rel(*tab), gap=0.3)
        send(button(True), gap=0.2)
        for step in range(12):
            send(rel(*((b - a) * (step + 1) // 12 - (b - a) * step // 12 for a, b in zip(tab, to))), gap=0.03)
        time.sleep(0.6)
        send(button(False), gap=1)

    def set_up(self):
        """Two programs in two terminals on the left, the document on the right."""
        self.mark("端末で、版が替わっても続くはずのプログラムを2つ動かす")
        for line, wait in (("update auto on", 1),
                           (f'run --save-output answers.txt python3 -I -S -u -c "{ANSWERS}"', 3), ("!term new", 1),
                           (f'run --save-output counts.txt python3 -I -S -u -c "{COUNTS}"', 3), (f"!memo {TITLE}", 1.5)):
            self.desktop.type(line + "\n")
            time.sleep(wait)
        self.drag((270, 25), (1300, 560))
        self.desktop.chord("alt", "2", gap=0.6)
        self.drag((185, 25), (350, 960))

    def ask(self, word):
        """The program in the first terminal answers, and the document has the
        keyboard again."""
        self.asked.append(word)
        self.desktop.chord("alt", "1", gap=0.4)
        self.desktop.type(word + "\n")
        time.sleep(0.6)
        self.desktop.chord("alt", "3", gap=0.4)

    def moment(self, place, slow, fast):
        """`slow` is typed while a version is read, and `fast` straight through
        the change, which comes with its first key."""
        desktop, name = self.desktop, self.plan.get(place)
        if name is None:
            return self.keys(*slow, *fast)
        falls = name in FALLS
        state = "failed" if falls else "changed"
        before, load = len(desktop.notes.said(state)), uptime()
        desktop.ready.clear()
        update.push(desktop.disk, self.lab / "versions" / name, "system", say=lambda text: None)
        self.mark(f"変換の途中で、第{name}版が届く")
        # The desktop looks at the store when no key came for half a second.
        self.keys(*slow, gap=0.75)
        desktop.until(desktop.ready.is_set, 90, f"version {name} was not read")
        first = len(desktop.sent)
        self.keys(*fast, gap=0.002)
        self.told.append({"place": place, "name": name, "uptime": load, "fast": [first, len(desktop.sent)]})
        self.mark(f"第{name}版に替わる。その間も打ち続ける" + "（画面が5秒ほど止まる）" * (falls and int(name) > 7))
        desktop.until(lambda: len(desktop.notes.said(state)) > before, 60, f"version {name} did not say {state}")
        if falls:
            self.mark(f"第{name}版が{'倒れ' if int(name) < 8 else '固まっ'}たので、前の版へ自動で戻った")
        # The bars are drawn anew once a second, and only when nobody types.
        time.sleep(2)
        desktop.screen(f"{place}-{name}")
        if falls:
            version = json.loads((self.lab / "built.json").read_text())["versions"][name]["version"]
            desktop.until(lambda: any(mark["version"] == version for mark in
                                      update.tool("image", "list", "--disk", desktop.disk)["rollbacks"]),
                          30, "the store does not say that the version fell")

    def kept(self):
        """The versions so far that do not fall have proved themselves."""
        if count := sum(told["name"] not in FALLS for told in self.told):
            self.desktop.until(lambda: len(self.desktop.notes.said("kept")) >= count, 40, "the trial did not end")
            self.mark("20秒の試用が終わり、新しい版が「使える」になる")

    def write(self):
        self.mark("Memo で1行目を書く")
        self.keys("alt i", "yotei:ashitanoasa", "spc", "ret", "ret")
        self.mark("2行目に、同じ一文を書き始める")
        self.keys("maenosedaide", "spc", "ret", "kakihajimeta", "spc", "ret", "ichibunnwo,", "spc")
        self.moment("A", ["down", "down", "up", "down"], ["up", "down", "up", "down", "up", "ret", "tsuginosedaide"])
        self.keys("spc", "ret")
        self.ask("one")
        self.keys("kakioeru.", "spc")
        self.moment("B", ["down", "down"], [*["up", "down"] * 7, "up", "ret"])
        self.mark("同じ一文を書き終えた")
        self.kept()
        self.ask("two")
        self.mark("1行目の一部を選び、そこへ別の言葉を変換する")
        self.keys("up", "end", *["shift left"] * 4, "kyounohiru", "spc")
        self.moment("C", ["down", "down"], ["up", "up", "down", "up", "ret", *["ctrl z"] * 12])
        self.mark("すべて元に戻し、すべてやり直して、保存する")
        self.keys(*["ctrl y"] * 12, gap=0.12)
        self.moment("S", ["up", "down"], [*["end", "up"] * 5, "end", "ctrl s"])
        time.sleep(1.5)
        self.ask("three")
        self.kept()
        self.desktop.screen("saved")
        self.mark("2つのプログラムを終える。数は抜けず、もう一方は同じ pid で答える")
        self.desktop.chord("alt", "2", gap=0.4)
        self.desktop.type("stop\n")
        self.desktop.chord("alt", "1", gap=0.4)
        self.desktop.type("end\n")
        time.sleep(2.5)
        self.desktop.screen("end")

    def write_long(self):
        """The longest document, and keys in it before, on and after a trial."""
        self.keys(LINE, gap=0.03)
        self.keys(*["ctrl a", "ctrl c", "right", "ctrl v"] * 10, gap=0.4)

        def type_on(when):
            first = len(self.desktop.sent)
            self.keys(WORD, gap=0.25)
            self.phases[when] = [first, len(self.desktop.sent)]

        type_on("試用の前")
        self.moment("A", ["u"], ["v", "w"])
        type_on("試用中")
        self.kept()
        type_on("試用の後")
        self.keys("ctrl s")
        time.sleep(3)

    def notes(self):
        """All of them: they go out in a pause."""
        last, there = None, lambda: len(self.desktop.notes.text)
        while last != there():
            last = there()
            time.sleep(4)
        return self.desktop.notes.rows()


def trial(lab, case, out, desktop=Desktop):
    """Writes the document once. What came of it is in `out/run.json`."""
    plan = SHORT.get(case, PLANS[case]) if desktop is Filmed else PLANS[case]
    built = json.loads((lab / "built.json").read_text())
    out.mkdir(parents=True)
    disk = out / "disk.img"
    clone(lab / "disk.img", disk)
    clone(update.store_of(lab / "disk.img"), update.store_of(disk))
    before = uptime()
    with desktop(out / "run", disk) as machine:
        require(built["started"] == started(), "this desktop is not the one the versions were made for: build again")
        run = Run(machine, lab, plan)
        if case == "large":
            machine.type(f"update auto on\nmemo {TITLE}\n")
            time.sleep(1.5)
            run.write_long()
        else:
            run.set_up()
            run.write()
        rows = run.notes()
        said = {state: machine.notes.said(state) for state in ("changed", "kept", "failed", "refused")}
    with disk.open("rb") as image:
        raw = image.read(8 << 20)
    files = storage.newest_files(raw, ("answers.txt", "counts.txt"))
    result = {"case": case, "uptime": [before, uptime()], "told": run.told, "sent": machine.sent,
              "replayed": machine.replayed, "said": said, "asked": run.asked, "phases": run.phases, "rows": rows,
              "starts": (out / "run/serial.log").read_bytes().count(b"[INIT] Kagiroi aarch64 entry"),
              "saved": storage.saved_note(raw, TITLE, storage.newest_files).decode(),
              "files": {name: body.decode() for name, body in files.items()}}
    names = set(plan.values())
    if FALLS & names:
        result["again"] = start_again(out / "again", disk, names - FALLS)
    write_json(out / "run.json", result)
    for old in out.glob("disk.*"):
        shutil.rmtree(old) if old.is_dir() else old.unlink()


def start_again(out, disk, stayed):
    """What the next start does with a disk on which versions fell."""
    with Desktop(out, disk) as machine:
        machine.type("update auto on\n")
        time.sleep(1)
        machine.type(f"memo {TITLE}\n")
        # Several looks at the store.
        time.sleep(8)
        if stayed:
            machine.until(machine.ready.is_set, 90, "the version that stayed was not read")
        machine.chord("up")
        time.sleep(4)
        machine.screen("desktop")
        return {"said": {state: machine.notes.said(state) for state in ("changed", "failed", "refused")},
                "turns": [row for row in machine.notes.rows() if row["k"] in ("turn", "reads")]}


def write_json(path, value):
    path.write_text(json.dumps(value, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")


def waits(result):
    """When each key was sent, as the guest counts, and how many milliseconds
    later the frame came that shows what it did."""
    rows, sent = result["rows"], [key["ns"] * HZ / 1e9 for key in result["sent"]]
    # The host's clock starts elsewhere; the key that came soonest tells where.
    start = min(key["t"] - at for key, at in zip((row for row in rows if row["k"] == "key"), sent))
    shown = [row for row in rows if row["k"] == "shown"]
    return [(at + start, (next(row["t"] for row in shown if row["n"] > n) - at - start) * 1000 / HZ)
            for n, at in enumerate(sent)]


def judge_long(result):
    """The same of the longest document, with the waits before, on and after the trial."""
    asked, turn = (next(row for row in result["rows"] if row["k"] == kind) for kind in ("asked", "turn"))
    length, waited = len(result["saved"]), waits(result)
    return {"交代の前後で、選択・本文が同じ": (asked["page"] == turn["page"], None),
            "ディスクの文は期待どおり": (result["saved"] == LINE * 1024 + WORD + "uvw" + WORD * 2, length)}, [
        {"what": f"{length} バイトの文書で、打ってから画面に出るまで（{when}）",
         "ms": [round(ms, 1) for _, ms in waited[first:end]]} for when, (first, end) in result["phases"].items()]


def judge(result, plain):
    """What the trial has to show, as `{what: (whether, detail)}`, and what
    each change of version took."""
    rows, sent, said, checks, went = result["rows"], result["sent"], result["said"], {}, []
    of = lambda kind: [row for row in rows if row["k"] == kind]
    after = lambda kind, at: next(row for row in of(kind) if row["t"] > at)
    ms = lambda ticks: round(ticks * 1000 / HZ, 1)

    def check(what, true, detail=None):
        checks[what] = (bool(true), detail)

    keys, done = of("key"), of("did")
    pages, others = ({row["n"]: row["page"] for row in one["rows"] if row["k"] == "did"} for one in (result, plain))
    lost = sorted({key["n"] for key in keys} - set(pages))
    apart = [n for n in others if pages.get(n) != others[n]]
    check("起動は1回だけ", result["starts"] == 1, result["starts"])
    check("キーは打った順に1度ずつ届いた", [(key["n"], key["key"]) for key in keys]
          == [(n, key["key"]) for n, key in enumerate(sent, 1)], f"{len(keys)}/{len(sent)}")
    check("打ち直したキーはない", result["replayed"] == 0, result["replayed"])
    check("どのキーも1度だけ効いた", not lost and len(done) == len(keys), {"消えたキー": lost})
    check("どのキーの後も、替えなかった場合と同じ文・変換・選択・Undo の数", not apart and len(pages) == len(others),
          {"違うキー": apart[:8]})
    check("変換は画面に出ている", all(page["shown"] for page in pages.values()))
    check("ディスクの文は期待どおり", result["saved"] == TEXT, result["saved"])
    counts = result["files"]["counts.txt"].split()
    check("数えるコマンドに抜けがない", counts[0] == "pid" and counts[-1] == "end"
          and counts[2:-1] == [str(n) for n in range(len(counts) - 3)], len(counts) - 3)
    first, *answers, last = (line.split() for line in result["files"]["answers.txt"].splitlines())
    check("Linux アプリは同じ pid で答え続けた", {line[1] for line in answers + [last]} == {first[1]}
          and [line[2] for line in answers] == result["asked"]
          and hashlib.sha256(bytes.fromhex(last[2])).hexdigest() == first[2], first[1])
    turns, waited = of("turn"), waits(result)
    for told, asked in zip(result["told"], of("asked")):
        place, name = told["place"], told["name"]
        turn = after("turn", asked["t"])
        frame, read = after("shown", turn["t"]), [row for row in of("read") if row["t"] <= asked["t"]][-1]
        fast = waited[told["fast"][0]:told["fast"][1]]
        inside = sum(asked["t"] <= at <= frame["t"] for at, _ in fast)
        check(f"{place}: 第{name}版への交代の前後で、読み・候補・選択・本文・窓が同じ",
              turn["v"] == int(name) and [asked[key] for key in ("page", "windows")]
              == [turn[key] for key in ("page", "windows")],
              {key: asked["page"][key] for key in ("pre", "at", "chosen", "list", "selected")})
        check(f"{place}: 交代の間に打ったキーがある", inside, inside)
        row = {"place": place, "version": name, "uptime": told["uptime"], "keys_inside": inside,
               "last_key_to_frame_ms": ms(frame["t"] - [key for key in keys if key["t"] < asked["t"]][-1]["t"]),
               "stopped_ms": ms(frame["t"] - turn["ended"]), "rebuild_ms": ms(turn["t"] - turn["ended"]),
               "longest_key_to_frame_ms": round(max(ms for _, ms in fast), 1),
               "longest_step_reading_ms": read["reading"]["longest_us"] / 1000, "reading_steps": read["reading"]["steps"]}
        for fell in (one for one in of("fault") if one["v"] == int(name) and name in FALLS):
            back = after("turn", fell["t"])
            row["fell"] = {"key": fell["n"], "name": keys[fell["n"] - 1]["key"], "at": fell["place"], "how": fell["how"],
                           "stopped_ms": ms(after("shown", back["t"])["t"] - fell["t"]),
                           "back_ms": ms(back["t"] - fell["t"]), "key_lost": fell["n"] in lost}
        went.append(row)
    fell, stayed = [row for row in went if "fell" in row], [row for row in went if row["version"] not in FALLS]
    check("倒れない版は、20秒の試用のあと「使える」になった", len(said["changed"]) == len(went)
          and len(said["kept"]) == len(stayed), said["kept"])
    check("倒れる版は倒れて、前の版へ自動で戻った", len(said["failed"]) == len(fell) == len(went) - len(stayed)
          and (not turns or turns[-1]["v"] not in map(int, FALLS)), said["failed"])
    check("保存は1度だけ済んだ", [row["what"] for row in of("heard")] == ["saved 1"], [row["what"] for row in of("heard")])
    if fell:
        came = [(row["k"], row["v"]) for row in result["again"]["turns"]]
        check("次の起動では、倒れた版は読まれず、残った版だけで始まる",
              came == [one for row in stayed[-1:] for one in (("reads", 1), ("turn", int(row["version"])))], came)
    return checks, went


def report(lab):
    """Tells what the trials showed; true when all of it is as it has to be."""
    results = {path.parent.name: json.loads(path.read_text()) for path in sorted((lab / "runs").glob("*/run.json"))}
    plain = next((result for result in results.values() if result["case"] == "plain"), None)
    require(plain, "there is no trial `plain` to compare with")
    judged = {name: judge_long(result) if result["case"] == "large" else judge(result, plain)
              for name, result in results.items()}
    for name, (checks, _) in judged.items():
        print(f"{name}: {sum(true for true, _ in checks.values())}/{len(checks)}", results[name]["uptime"][0])
        for what, (true, detail) in checks.items():
            if not true:
                print("  NO", what, json.dumps(detail, ensure_ascii=False)[:600])
    went = [row for _, rows in judged.values() for row in rows if "place" in row]
    stays, fell = [row for row in went if row["version"] not in FAULTS], [row["fell"] for row in went if "fell" in row]
    table = {}
    for words, values in (
            ("交代で画面が止まった時間", [row["stopped_ms"] for row in stays]),
            ("うち、データの組み替え", [row["rebuild_ms"] for row in stays]),
            ("交代前の最後の入力から、交代後の最初の表示まで", [row["last_key_to_frame_ms"] for row in stays]),
            ("交代の間に打ったキーが画面に出るまで（最長）", [row["longest_key_to_frame_ms"] for row in stays]),
            ("読み込み中の1ステップの最長", [row["longest_step_reading_ms"] for row in went]),
            *((f"{how}: 倒れてから、前の版の最初の表示まで", [row["stopped_ms"] for row in fell if row["how"] == how])
              for how in dict.fromkeys(row["how"] for row in fell)),
            *((row["what"], row["ms"]) for _, rows in judged.values() for row in rows if "what" in row)):
        if values:
            table[words] = {"count": len(values), "median": round(statistics.median(values), 1), "max": max(values)}
            print(f"  {table[words]['median']:8.1f} {max(values):8.1f} ms  {words}（{len(values)}回の中央値と最大）")
    for row in fell:
        print(f"  倒れたキー {row['name']}（{row['at']}、{row['how']}）:", "消えた" if row["key_lost"] else "消えなかった")
    write_json(lab / "report.json", {**ROLE, "display": f"{SIZE}, scale {SCALE}, CPU renderer", "times_ms": table, "runs": {
        name: {"checks": {what: {"ok": true, "detail": detail} for what, (true, detail) in checks.items()},
               "uptime": results[name]["uptime"], "changes": rows} for name, (checks, rows) in judged.items()}})
    return all(true for checks, _ in judged.values() for true, _ in checks.values())


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("action", choices=["build", "trial", "all", "report", "film"])
    parser.add_argument("case", nargs="?", choices=list(PLANS))
    parser.add_argument("--out", type=Path, default=ROOT / LAB)
    parser.add_argument("--runs", type=int, default=5)
    arguments = parser.parse_args(argv)
    lab = Path(os.path.abspath(arguments.out))
    require(ROOT / "out/review" in lab.parents, "--out has to be under out/review")
    require(arguments.case or arguments.action not in ("trial", "film"), "which one: " + ", ".join(PLANS))
    if arguments.action == "build":
        return build(lab)
    if arguments.action == "film":
        return trial(lab, arguments.case, lab / f"film-{arguments.case}", Filmed)
    cases = {"trial": [arguments.case], "all": ["plain", *["change"] * arguments.runs, "fall", "hang", "large"], "report": []}
    for case in cases[arguments.action]:
        trial(lab, case, lab / "runs" / f"{case}-{len(list((lab / 'runs').glob(case + '-*'))) + 1}")
    return 0 if report(lab) else 1


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (Failed, update.Failed, dawn.RecordError) as problem:
        sys.exit(f"kagiroi_live_sentence: {problem}")
