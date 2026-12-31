#!/usr/bin/env python3
"""Send updates to the running desktop.

    kagiroi_update.py prepare            give the desktop's disk a package store (before it starts)
    kagiroi_update.py push <folder>      put a package's new version on the running desktop's disk
    kagiroi_update.py desktop            build the desktop itself from the sources as they are and send it
    kagiroi_update.py kernel             the same for the Kernel
    kagiroi_update.py watch [what…]      send what is saved, as often as it is saved: `desktop`, `kernel`,
                                         or package folders (the first two when nothing is named)
    kagiroi_update.py remove <name>      propose the desktop without a package
    kagiroi_update.py status             what the disk holds

A package is a folder with `kagiroi-package.toml` and its files. `push` writes
behind the part of the disk that is in use and proposes it; the desktop says
that an update arrived, and `update apply` there makes it current. Services
change to the new version while they run, programs at their next start. The
desktop decides: nothing here changes what it uses.

The packages in `apps/shelf` lie on the desktop's shelf: `prepare` puts them on
the disk, and the person takes from there what they want.

The desktop itself and the Kernel go on with new code too: windows, terminals
and programs stay as they are (`tools/kagiroi_pkg_tool`, `live_core`). The run
that started them builds that code (`xtask/src/cmd/live_core.rs`). When what
they keep in memory changed its form, this says what it was, and the new code
comes with the next start. The Kernel takes code only from the run that
started it, which signs it: the next start has the sources of its own time.

`watch` goes by what Cargo says each build read. While a new version is made,
and when none could be, the desktop shows it: a note on its disk says so.

The disk is `out/desktop/disk.img` and its host store is kept beside it. The
guest sees the disk's size from its start, so `prepare` adds the room (sparse)
that updates are written to. Development diagnostic, no release evidence.
"""
import argparse
import calendar
from contextlib import contextmanager
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import runpy
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from typing import NamedTuple

ROOT = Path(__file__).resolve().parents[1]
DISK = Path("out/desktop/disk.img")
TOOL = Path("out/cargo/debug/kagiroi-pkg")
SUPERVISOR = Path("apps/live_swap")
SUPERVISOR_PROGRAM = "bin/kagiroi-live-swap"
# The basic commands of the terminal: one program that goes by many names.
COMMANDS = Path("apps/commands")
COMMANDS_PROGRAM = Path("out/cargo/aarch64-unknown-linux-musl/release/commands")
MANIFEST = "kagiroi-package.toml"
# A folder for each package of the shelf, and in `lib` what they all bring.
SHELF = Path("apps/shelf")
SHELF_FONT = Path("libraryOS/displayos/assets/fonts")
SHELF_FONT_FILES = ("NotoSansJP-Regular.otf", "NotoSansJP-LICENSE.txt")
# The disk without a store (`desktop_home.rs`): 8 MiB and the home volume.
STORELESS_BYTES = 72 << 20
SUPERBLOCKS_BYTES = 2 * 4096
SPARE_BYTES = 1 << 30
# The desktop looks at the store every 2 s; a proposal taken back is out of
# its hands after that.
WITHDRAW_SECS = 3
VERSION_MAX = 32
# How often the desktop is told that a version is still being made.
BEAT_SECS = 3
# `watch` looks at the sources this often, and builds once they rest.
POLL_SECS = 0.4
REST_SECS = 0.8
# Not written by people, or not read by a build that goes on in place.
MADE = ("out", "gen", "target", ".git")
SKIPPED = ("__pycache__", ".DS_Store")
# What the run and this script give each other.
LIVE = Path("out/desktop/live-core")


class Core(NamedTuple):
    """Code that goes on in place, and where new versions of it can go to."""
    say: str
    package: str
    file: str
    started: str  # the ELF that runs, in LIVE
    tool: str  # before `script` and `pack`
    kind: str
    slots: int

    def slot(self, number):
        return number


class Desktop(Core):
    def slot(self, number):  # `live_code::SLOTS`
        return hex(0x1000_0000 + number * (32 << 20))


CORES = {
    "desktop": Desktop("デスクトップ本体", "kagiroi-desktop", "desktop.live", "started.elf", "",
                       'kind = "libos"\nprovides = "native"', 24),
    # `abi::kernel_code`
    "kernel": Core("カーネル", "kagiroi-kernel", "kernel.live", "started-kernel.elf", "kernel-",
                   'kind = "kernel"', 6),
}


class Failed(Exception):
    """What a person is told; `short` is what fits the desktop's screen."""

    def __init__(self, text, short=None):
        super().__init__(text)
        self.short = short or text


def build_tool():
    """Builds the package tool. Needs the checkout's broker, which a running
    desktop holds: `push` uses what `prepare` built."""
    # It reads the debug information of whole images each time something is sent.
    done = cargo_build(TOOL, "kagiroi_pkg_tool", CARGO_PROFILE_DEV_OPT_LEVEL="2")
    if done.returncode:
        raise Failed("パッケージの道具を作れません:\n" + done.stdout[-2000:])


def cargo_build(output, *package, **environment):
    """Builds `package`, whose program is `output`. For a request it has
    completed before, the broker answers with that result and runs nothing,
    even when the build output was reclaimed since. The scope is part of what
    makes a request the same, so one of its own builds again."""
    for scope in ("desktop-packages", f"desktop-packages-{time.time_ns()}"):
        done = subprocess.run(
            ["out/broker/bin/kagiroi-broker", "--scope", scope, "--execution-class",
             "authority-free-local-diagnostic", "--timeout-secs", "900", "--",
             "cargo", "build", "--package", *package],
            cwd=ROOT, env=dict(os.environ, **environment),
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        if done.returncode or (ROOT / output).is_file():
            return done
    raise Failed(f"ビルドは成功と返りましたが、{output} がありません:\n" + done.stdout[-2000:])


def build_commands():
    """Builds the terminal's basic commands; whether they can go on the disk.
    The desktop starts without them too, with those of the last time."""
    done = cargo_build(COMMANDS_PROGRAM, "kagiroi_commands", "--release", "--target", "aarch64-unknown-linux-musl")
    if done.returncode:
        print("kagiroi_update: 端末の基本の命令（ls など）を作れません:\n" + done.stdout[-2000:], file=sys.stderr)
    return done.returncode == 0


def tool(*words):
    path = ROOT / TOOL
    if not path.is_file():
        raise Failed("パッケージの道具がまだありません。先に kagiroi_update.py prepare を流してください")
    done = subprocess.run([path, *map(str, words)], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    if done.returncode:
        raise Failed((done.stderr or done.stdout).strip())
    return json.loads(done.stdout)


def store_of(disk):
    return disk.with_suffix(".packages")


@contextmanager
def alone(disk):
    """One host-side writer of a disk at a time."""
    disk.parent.mkdir(parents=True, exist_ok=True)
    with open(disk.with_suffix(".packages.lock"), "a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        yield


def described(folder):
    """The name, version, kind and layout a package folder's manifest gives."""
    path = Path(folder) / MANIFEST
    try:
        text = path.read_text(encoding="utf-8")
    except OSError as error:
        raise Failed(f"{path} を読めません: {error.strerror}") from None
    top = text.split("\n[", 1)[0]
    found = dict(re.findall(r'^(name|version|kind|layout)\s*=\s*"([^"]*)"', top, re.M))
    missing = {"name", "version", "kind"} - found.keys()
    if missing:
        raise Failed(f"{path} に {', '.join(sorted(missing))} がありません")
    return found, text


def with_version(text, version):
    return re.sub(r'^version\s*=\s*"[^"]*"', f'version = "{version}"', text, count=1, flags=re.M)


def packages(listing, profile=None):
    """(profile, package) of every generation in the image."""
    for generation in listing["generation_list"]:
        if profile in (None, generation["profile"]):
            for package in generation["packages"]:
                yield generation, package


def current(listing, name):
    """The package the desktop uses as `name`; what only lies on the shelf is not used."""
    for generation, package in packages(listing):
        if generation["current"] and generation["profile"] != "shelf" and package["name"] == name:
            return generation["profile"], package
    return None


def free_version(listing, name, version):
    """`version`, or the first of `version+2`, `version+3`… no generation has:
    different files never go by the version of others."""
    used = {package["version"] for _, package in packages(listing) if package["name"] == name}
    number, candidate = 1, version
    while candidate in used:
        number += 1
        candidate = f"{version}+{number}"
    if len(candidate) > VERSION_MAX:
        raise Failed(f"版の名前が長すぎます: {candidate}")
    return candidate


def pack(folder, text, out):
    """Packs `folder` with the manifest `text` and gives the package's id."""
    manifest = out.with_suffix(".toml")
    manifest.write_text(text, encoding="utf-8")
    files = out.with_suffix(".files")
    subprocess.run(["/bin/cp", "-R", str(folder), str(files)], check=True)
    (files / MANIFEST).unlink()
    for path in sorted(files.rglob("*"), reverse=True):
        if path.name in SKIPPED:
            subprocess.run(["/bin/rm", "-r", str(path)], check=True)
    program = files / SUPERVISOR_PROGRAM
    if program.is_file():
        # The supervisor tells its successor's version from its own by this line.
        version = re.search(r'^version\s*=\s*"([^"]*)"', text, re.M)[1]
        source, count = re.subn(r'^SUPERVISOR_VERSION = "[^"]*"', f'SUPERVISOR_VERSION = "{version}"',
                                program.read_text(encoding="utf-8"), count=1, flags=re.M)
        if count != 1:
            raise Failed(f"{program.name} に SUPERVISOR_VERSION がありません")
        program.write_text(source, encoding="utf-8")
    return tool("pack", "--manifest", manifest, "--from-dir", files, "--out", out)["id"]


def packed(folder, listing, scratch):
    """The package in `folder` under a version of its own, or None when it is
    what the desktop already has."""
    package = sealed(folder, listing, scratch)
    now = current(listing, package["name"])
    if now and now[1]["id"] == package["id"]:
        return None
    return {**package, "from": now[1]["version"] if now else None}


def sealed(folder, listing, scratch):
    """The package in `folder` under a version no other files go by."""
    found, text = described(folder)
    if found.get("layout") == "fhs":
        raise Failed(f"{found['name']} のファイルは / に重ねる形（layout = \"fhs\"）なので、動いているデスクトップには入りません。"
                     "layout = \"prefix\" にするか、イメージを作り直してください")
    old = {package["id"]: package["version"] for _, package in packages(listing)
           if package["name"] == found["name"]}
    # The same files keep the version they were given before.
    tries = [version for version in dict.fromkeys(old.values())
             if version == found["version"] or version.startswith(found["version"] + "+")]
    tries.append(free_version(listing, found["name"], found["version"]))
    for number, version in enumerate(tries):
        out = scratch / f"{found['name']}-{number}.kpkg"
        package = pack(folder, with_version(text, version), out)
        if package in old or number == len(tries) - 1:
            return {**found, "version": version, "id": package, "path": out}


def supervisor_folder(scratch):
    """The supervisor of the running services as a package folder."""
    folder = scratch / "supervisor"
    (folder / "bin").mkdir(parents=True)
    (folder / MANIFEST).write_text((ROOT / SUPERVISOR / "kagiroi-live-swap.toml").read_text(encoding="utf-8"),
                                   encoding="utf-8")
    program = folder / SUPERVISOR_PROGRAM
    program.write_text((ROOT / SUPERVISOR / "swapd.py").read_text(encoding="utf-8"), encoding="utf-8")
    program.chmod(0o755)
    return folder


def commands_folder(scratch):
    """The basic commands as a package folder: the program, and a link to it
    for every name it goes by."""
    folder = scratch / "commands"
    (folder / "bin").mkdir(parents=True)
    shutil.copy(ROOT / COMMANDS / MANIFEST, folder)
    shutil.copy(ROOT / COMMANDS_PROGRAM, folder / "bin/commands")
    for row in (ROOT / COMMANDS / "names.txt").read_text(encoding="utf-8").splitlines():
        (folder / "bin" / row.split("\t")[0]).symlink_to("commands")
    return folder


def shelf_folder(folder, scratch):
    """A package of the shelf as it is packed: with the library and the font
    that all of them bring, since the image has neither."""
    made = scratch / "shelf" / folder.name
    shutil.copytree(folder, made, ignore=shutil.ignore_patterns(*SKIPPED))
    (made / "lib").mkdir(exist_ok=True)
    for path in [*sorted((ROOT / SHELF / "lib").iterdir()), *(ROOT / SHELF_FONT / name for name in SHELF_FONT_FILES)]:
        if path.is_file():
            shutil.copy(path, made / "lib")
    return made


def shelf_source(folder, scratch):
    """Normal launches never fetch or build the optional x86-64 reader."""
    if folder.name != "assemblium":
        return shelf_folder(folder, scratch)
    try:
        payload = runpy.run_path(str(ROOT / "scripts/kagiroi_assemblium.py"))["shelf_payload"]()
        if not payload:
            return None
        made = shelf_folder(folder, scratch)
        for name, (data, mode) in payload.items():
            target = made / name
            with target.open("xb") as out:
                out.write(data)
            target.chmod(mode)
        return made
    except (ValueError, OSError) as error:
        print(f"kagiroi_update: Assemblium を棚から除外しました。再準備してください。{error}", file=sys.stderr)
        return None


def shelve(store, listing, scratch):
    """Lays the packages of `apps/shelf` on the shelf of `store`; whether that
    changed it. A shelf that cannot be laid out stays as it is: the desktop
    starts all the same."""
    try:
        folders = sorted(path.parent for path in (ROOT / SHELF).glob(f"*/{MANIFEST}"))
        made = [sealed(source, listing, scratch) for folder in folders
                if (source := shelf_source(folder, scratch)) is not None]
        return bool(made) and tool("store", "shelve", "--store", store, *(one["path"] for one in made))["changed"]
    except (Failed, OSError) as error:
        print(f"kagiroi_update: 棚はそのままです: {error}", file=sys.stderr)
        return False


def follow_disk(store, disk):
    """Makes the host store what the disk is: the person may have gone back
    there, or a service's trial failed, and an update that was taken back
    before it went in is not kept."""
    tool("image", "follow", "--store", store, "--disk", disk)


def note(disk, package=None, work=None, text="", beat=0, usual=0):
    """Tells the running desktop what this side does, or nothing any more.
    It is only told: what goes wrong here changes no update."""
    told = ["--work", work, "--package", package, "--text", text, "--beat", beat, "--usual-secs", usual] if work else []
    try:
        with alone(disk):
            tool("image", "note", "--disk", disk, *told)
    except (Failed, OSError):
        pass


class Making:
    """While a version is made, the desktop shows that it is; when it cannot
    be, why. `done` before the version goes to the disk. `usual` is how many
    seconds the last one took."""

    def __init__(self, disk, package, text="", usual=0):
        self.told, self.usual = (disk, package, "making", text), usual
        self.rest = threading.Event()
        self.thread = threading.Thread(target=self.beat, daemon=True)

    def beat(self):
        number = 1
        while not self.rest.wait(BEAT_SECS):
            note(*self.told, number, self.usual)
            number += 1

    def done(self):
        if not self.rest.is_set():
            self.rest.set()
            self.thread.join()
            note(self.told[0])

    def __enter__(self):
        note(*self.told, 0, self.usual)
        self.thread.start()
        return self

    def __exit__(self, kind, why, _):
        self.done()
        if isinstance(why, Failed):
            note(*self.told[:2], "failed", why.short)


def in_use(disk):
    """Whether a running machine has the disk open."""
    done = subprocess.run(["/usr/sbin/lsof", "-t", "--", str(disk)], stdout=subprocess.PIPE,
                          stderr=subprocess.DEVNULL, text=True)
    return bool(done.stdout.split())


def prepare(disk):
    """Gives `disk` a package store with the current supervisor and room for
    updates. Of what the disk already holds, versions of long ago go."""
    build_tool()
    done = set_up(disk, build_commands())
    if done not in ("created", "old"):
        short = SPARE_BYTES - tool("image", "list", "--disk", disk)["free_bytes"]
        if short > 0:
            os.truncate(disk, disk.stat().st_size + short)
        note(disk)  # what the last session was told
    return done


def set_up(disk, with_commands):
    with alone(disk), tempfile.TemporaryDirectory(prefix="kagiroi-update-") as scratch:
        scratch, store = Path(scratch), store_of(disk)
        if disk.exists() and in_use(disk):
            raise Failed(f"{disk} は動いているデスクトップが使っています")
        if disk.exists() and disk.stat().st_size < STORELESS_BYTES:
            return "old"  # xtask adds the home volume at the next start
        folders = [supervisor_folder(scratch), *([commands_folder(scratch)] if with_commands else [])]
        if not disk.exists() or not has_store(disk):
            if store.exists():
                # Of a disk that is gone. Kept, not reused: it names versions
                # this disk never had.
                store.rename(store.with_name(f"{store.name}.old-{time.time_ns()}"))
            files = [scratch / f"{folder.name}.kpkg" for folder in folders]
            for folder, file in zip(folders, files):
                pack(folder, described(folder)[1], file)
            tool("store", "init", "--store", store, *(word for file in files for word in ("--system", file)))
            shelve(store, {"generation_list": []}, scratch)
            if disk.exists():
                tool("image", "build", "--store", store, "--disk", disk)
                os.truncate(disk, max(disk.stat().st_size, STORELESS_BYTES) + SPARE_BYTES)
            else:
                tool("disk", "create", "--out", disk, "--store", store, "--spare-bytes", SPARE_BYTES)
            return "created"
        listing = tool("image", "list", "--disk", disk)
        restore(store, disk)
        updates = [update for update in (packed(folder, listing, scratch) for folder in folders) if update]
        names = {update["name"] for update in updates}
        waits = [change for change in waiting(disk, listing) if change["name"] not in names]
        tidied = tool("image", "tidy", "--store", store, "--disk", disk)["dropped_generations"]
        follow_disk(store, disk)
        if updates:
            tool("store", "add", "--store", store, "--profile", "system", *(update["path"] for update in updates))
        shelf = shelve(store, listing, scratch)
        if updates or shelf:
            tool("image", "update", "--store", store, "--disk", disk)
        if waits and (updates or shelf or tidied):
            propose(disk, store, waits)
        return "updated" if updates else "current"


def has_store(disk):
    """Whether anything is written where a store begins. A store that cannot be
    read is an error further on, never a reason to write over it."""
    with open(disk, "rb") as image:
        image.seek(STORELESS_BYTES)
        return any(image.read(SUPERBLOCKS_BYTES))


def restore(store, disk):
    if not store.is_dir():
        raise Failed(f"{disk} の置き場の控え {store} がありません。ディスクの中身はそのままです。"
                     "控えを戻すか、別のディスクを使ってください")


def waiting(disk, listing):
    """The changes that are on the disk but not in use yet. Each has a name, a
    profile, the versions `from` and `version` (None: taken away) and the
    package's `file` among the kept ones."""
    if not listing["staged"]:
        return []
    try:
        return json.loads((kept(disk) / "list.json").read_text(encoding="utf-8"))
    except OSError:
        return []


def kept(disk):
    return disk.with_suffix(".packages.waiting")


def propose(disk, store, changes):
    """Puts `changes` behind what the disk uses, as one proposal for it."""
    follow_disk(store, disk)
    for profile in ("system", "user"):
        mine = [change for change in changes if change["profile"] == profile]
        if mine:
            gone = [word for change in mine if change["version"] is None for word in ("--remove", change["name"])]
            tool("store", "add", "--store", store, "--profile", profile, *gone,
                 *(kept(disk) / change["file"] for change in mine if change["version"] is not None))
    kept(disk).mkdir(exist_ok=True)
    (kept(disk) / "list.json").write_text(json.dumps(changes, ensure_ascii=False), encoding="utf-8")
    tool("image", "stage", "--store", store, "--disk", disk)
    files = {change.get("file") for change in changes}
    for package in kept(disk).glob("*.kpkg"):
        if package.name not in files:
            shutil.rmtree(package)


def change(disk, name, make, say):
    """Adds what `make(listing, scratch)` gives for package `name` to the changes
    waiting on the disk. None from it: the desktop is as wanted already. Gives
    the listing it went by, the new change and those it goes in with, or None
    when there is nothing to put on the disk."""
    if not disk.exists():
        raise Failed(f"{disk} がありません。先にデスクトップを起動してください")
    with alone(disk), tempfile.TemporaryDirectory(prefix="kagiroi-update-") as scratch:
        store = store_of(disk)
        restore(store, disk)
        while True:
            listing = tool("image", "list", "--disk", disk)
            waits = waiting(disk, listing)
            old = next((change for change in waits if change["name"] == name), None)
            new = make(listing, Path(scratch))
            if new is None and old is None:
                say(f"{name}: デスクトップと同じ中身です。送るものはありません")
                return None
            if new and old and new["id"] == old["id"]:
                say(f"{name}: もう届いています")
                return None
            # The waiting proposal is taken back first, so that the desktop
            # cannot take it while its files are written over.
            if tool("image", "withdraw", "--disk", disk)["withdrawn"] and in_use(disk):
                time.sleep(WITHDRAW_SECS)
            if tool("image", "list", "--disk", disk)["sequence"] == listing["sequence"]:
                break
            # It was taken in that moment: what is left to do has changed.
        others = [change for change in waits if change["name"] != name]
        if new and new["version"] is not None:
            kept(disk).mkdir(exist_ok=True)
            package = kept(disk) / new["file"]
            if not package.is_dir():
                shutil.copytree(new["path"], package.with_suffix(".part"), dirs_exist_ok=True)
                package.with_suffix(".part").rename(package)
            del new["path"]
        if new or others:
            propose(disk, store, others + ([new] if new else []))
        if new is None:
            say(f"{name}: 待っていた更新を取り下げました")
            return None
        return listing, new, others


def name_of(folder):
    """The package in `folder`."""
    if Path(folder).resolve() == (ROOT / SUPERVISOR).resolve():
        return "kagiroi-live-swap"
    return described(folder)[0]["name"]


def push(disk, folder, profile=None, wait=0, say=print):
    """Puts the package in `folder` on the disk as a proposal, and waits up to
    `wait` seconds for the desktop to take it."""
    supervisor = Path(folder).resolve() == (ROOT / SUPERVISOR).resolve()
    shelf = Path(folder).resolve().parent == (ROOT / SHELF).resolve()
    name = name_of(folder)

    def make(listing, scratch):
        scratch = Path(tempfile.mkdtemp(dir=scratch))
        source = supervisor_folder(scratch) if supervisor else folder
        if shelf:
            # A push or watch of the checkout's recipe needs exactly the same
            # runtime, fonts and optional inputs as the desktop's shelf.
            source = shelf_source(Path(folder).resolve(), scratch)
            if source is None:
                raise Failed(f"{name} の実行に必要なファイルを準備してから、もう一度試してください")
        update = packed(source, listing, scratch)
        if update is None:
            return None
        held = current(listing, name)
        of = profile or (held[0] if held else "system" if update["kind"] in ("server", "libos", "kernel") else "user")
        return {"name": name, "profile": of, "from": update["from"], "version": update["version"],
                "id": update["id"], "file": update["id"].rpartition(":")[2] + ".kpkg", "path": update["path"]}

    done = change(disk, name, make, say)
    if done is None:
        return None
    listing, new, others = done
    came = f"{new['from']} → {new['version']}" if new["from"] else f"{new['version']}（新しい）"
    say(f"{name} {came} を届けました")
    told(disk, listing, others, wait, say)
    return new


def serving(folder):
    """The run of a desktop that is there to build for it, or None."""
    try:
        run = json.loads((folder / "serving.json").read_text(encoding="utf-8"))
        os.kill(run["pid"], 0)
    except (OSError, ValueError, KeyError):
        return None
    return run


class Places:
    """Which version of a core has which place, for the code that was started.

    A place is free again only when nothing can run what is in it: the version
    never went in. One that did stays in memory as long as the desktop runs,
    and the disk may bring it back at the next start."""

    def __init__(self, core, folder, disk):
        self.core, self.path = core, folder / f"{core.package}-slots.json"
        # The Kernel's places are all free again with each start.
        seen = (folder / core.started).read_bytes()
        if core is CORES["kernel"]:
            seen += str(serving(folder)["since"]).encode()
        self.started = hashlib.sha256(seen).hexdigest()
        self.taken, self.sent, self.took = {}, 0, 0
        # The statics new code brings itself, as `live-core pack` found last.
        self.moved = []
        try:
            told = json.loads(self.path.read_text(encoding="utf-8"))
            self.took = told.get("took", 0)
            if told["started"] == self.started:
                self.taken, self.sent = told["taken"], told["sent"]
                self.moved = told.get("moved", [])
        except (OSError, ValueError, KeyError):
            pass
        listing = tool("image", "list", "--disk", disk)
        there = {package["version"] for _, package in packages(listing) if package["name"] == core.package}
        there |= {change["version"] for change in waiting(disk, listing) if change["name"] == core.package}
        self.taken = {version: number for version, number in self.taken.items() if version in there}

    def free(self):
        return [number for number in range(self.core.slots) if number not in self.taken.values()]

    def next(self):
        free = self.free()
        if not free:
            raise Failed(f"{self.core.say}の新しい版を置ける場所を使い切りました。次に起動すると、今のソースで始まります")
        return free[0]

    def take(self, version, number, began):
        self.taken[version] = number
        self.path.write_text(json.dumps({"started": self.started, "taken": self.taken, "sent": began,
                                         "took": round(time.time() - began / 1000),
                                         "moved": self.moved}), encoding="utf-8")


def ask(folder, word, kind, name):
    """Has the run build with, or sign, the file `name`; gives what came of it."""
    (folder / "answer.json").unlink(missing_ok=True)
    part = folder / "request.part"
    part.write_text(json.dumps({"id": word, "kind": kind, "file": name}), encoding="utf-8")
    part.rename(folder / "request.json")
    while True:
        try:
            answer = json.loads((folder / "answer.json").read_text(encoding="utf-8"))
            if answer["id"] == word:
                break
        except FileNotFoundError:
            pass
        if not serving(folder):
            raise Failed("作っている間にデスクトップが終わりました")
        time.sleep(0.2)
    log = folder / answer["log"]
    if not answer["ok"]:
        text = log.read_text(encoding="utf-8", errors="replace") if log.exists() else ""
        errors = re.findall(r"^error.*?(?=^\S|\Z)", text, re.M | re.S)
        raise Failed("作れませんでした:\n" + ("".join(errors[:3]) or text[-2000:]).rstrip(), first(errors))
    log.unlink(missing_ok=True)
    return folder / answer["file"]


def first(errors):
    """The first of the compiler's errors in two lines, and how many more."""
    if not errors:
        return None
    said = errors[0].splitlines()[0].partition(": ")[2]
    at = re.search(r"--> (\S+?):(\d+)", errors[0])
    more = f"、ほか {len(errors) - 1} か所" if len(errors) > 1 else ""
    return said + (f"\n{at[1]} の {at[2]} 行目{more}" if at else "")


def send_core(kind, disk, wait=0, say=print, text="", news=None):
    """Sends the desktop or the Kernel its own code, built from the sources as
    they are. `text` is what the desktop shows meanwhile, `news` what it shows
    of the version that came."""
    folder, core = ROOT / LIVE, CORES[kind]
    if not serving(folder) or not in_use(disk):
        raise Failed("動いているデスクトップがありません。次に起動すると、今のソースで始まります")
    with alone(folder / "build"):
        places = Places(core, folder, disk)
        number, began = places.next(), time.time_ns() // 1_000_000
        with Making(disk, core.package, text or news or "", places.took) as making:
            new = build_and_send(kind, core.slot(number), places, disk, wait, say, making, news)
        if new:
            places.take(new["version"], number, began)
        return new


def build_and_pack(kind, slot, places, word, packed_file):
    """Newer code that goes on with what runs now, as the file the desktop
    reads. Gives what `live-core pack` told of it."""
    core, folder = CORES[kind], ROOT / LIVE
    moved, left = folder / f"{word}.moved", []
    try:
        # Only a build tells which statics outgrew their place, and one that
        # gives them another may show some more. Each has a script of its own
        # name: Cargo links again for another name, not for another content.
        for turn in range(4):
            script, words = folder / f"{word}-{turn}.ld", []
            left.append(script)
            if places.moved:
                moved.write_text("".join(f"{name}\n" for name in places.moved), encoding="utf-8")
                words = ["--moved", moved]
            tool("live-core", f"{core.tool}script", "--base", folder / core.started, "--slot", slot,
                 *words, "--out", script)
            elf = ask(folder, f"{word}-{turn}", kind, script.name)
            left.append(elf)
            told = tool("live-core", f"{core.tool}pack", "--base", folder / core.started, "--live", elf,
                        "--out", packed_file)
            if told["file"]:
                return told
            places.moved = sorted({*places.moved, *told["moved"]})
        raise Failed("データの置き場所が決まりません。次に起動すると、今のソースで始まります")
    finally:
        for path in (moved, *left):
            path.unlink(missing_ok=True)


def one_line(text):
    """`text` as the desktop takes it in one line of a package."""
    text = " ".join("".join(c if c.isprintable() else " " for c in text).split())
    return text if len(text) <= 60 else text[:59].rstrip() + "…"


def core_package(core, packed_file, word, package, news=None):
    """Makes the folder `package` of the code in `packed_file`, which goes
    there. `word` is the version."""
    package.mkdir()
    shutil.move(packed_file, package / core.file)
    (package / MANIFEST).write_text(f'''format = "kagiroi-package-v1"
name = "{core.package}"
version = "{word.replace("-", ".")}"
{core.kind}
arch = "aarch64"
runtime = "native"
apply = "live-swap"
layout = "prefix"
{f"news = {json.dumps(one_line(news), ensure_ascii=False)}" if news and one_line(news) else ""}

[source]
type = "local-dev"

[[entry]]
path = "{core.file}"
''', encoding="utf-8")
    return package


def build_and_send(kind, slot, places, disk, wait, say, making, news=None):
    core, folder = CORES[kind], ROOT / LIVE
    # In UTC: the desktop shows it on its own clock.
    word = time.strftime("%Y%m%d-%H%M%S", time.gmtime())
    packed_file = folder / f"{word}.live"
    try:
        say(f"{core.say}を、今のソースで作っています")
        told = build_and_pack(kind, slot, places, word, packed_file)
        for line in told.get("news", []):
            say(f"  {line}")
        if kind == "kernel":
            ask(folder, word, "sign", packed_file.name)
        with tempfile.TemporaryDirectory(prefix="kagiroi-update-") as scratch:
            package = core_package(core, packed_file, word, Path(scratch) / core.package, news)
            making.done()
            new = push(disk, package, "system", wait, say)
            return new and {**new, "news": told.get("news", [])}
    finally:
        packed_file.unlink(missing_ok=True)


def remove(disk, name, wait=0, say=print):
    """Proposes a desktop without the package `name`."""
    def make(listing, _):
        held = current(listing, name)
        if held is None:
            if any(change["name"] == name for change in waiting(disk, listing)):
                return None
            raise Failed(f"{name} は入っていません")
        return {"name": name, "profile": held[0], "from": held[1]["version"], "version": None, "id": None}

    done = change(disk, name, make, say)
    if done:
        listing, new, others = done
        say(f"{name} {new['from']} を外す更新を届けました")
        told(disk, listing, others, wait, say)


def told(disk, listing, others, wait, say):
    if others:
        say("先に届けた " + "、".join(change["name"] for change in others) + " と一緒に入ります")
    if not in_use(disk):
        say("デスクトップは動いていません。次に起動したときに知らせます")
        return
    say("デスクトップの「入れる」で入ります（知らせか「更新」の画面。端末なら update apply）")
    until = time.monotonic() + wait
    while time.monotonic() < until:
        if tool("image", "list", "--disk", disk)["sequence"] != listing["sequence"]:
            say("入りました")
            return
        time.sleep(0.5)
    if wait:
        say("まだ入っていません")


def read_by(told):
    """What a build read, by the file Cargo writes beside what it made: the
    files people write, and the manifests of the crates they are in."""
    names = told.read_text(encoding="utf-8").partition(": ")[2]
    found = set()
    for name in re.split(r"(?<!\\)\s+", names.strip()):
        path = Path(name.replace("\\ ", " "))
        if path.is_relative_to(ROOT) and path.relative_to(ROOT).parts[0] not in MADE:
            found.add(path)
    for folder in {path.parent for path in found}:
        while folder != ROOT and not (folder / "Cargo.toml").is_file():
            folder = folder.parent
        found.add(folder / "Cargo.toml")
    return found


def named(paths):
    """One of `paths` as a person knows it, and how many more."""
    paths = sorted(paths)
    name = paths[0].relative_to(ROOT) if paths[0].is_relative_to(ROOT) else paths[0].name
    return f"{name}" + (f" ほか {len(paths) - 1} 個" if len(paths) > 1 else "")


class Watched:
    """Something that is sent when one of its files changed."""

    def __init__(self, what, disk, run):
        self.what, self.disk, self.run = what, disk, run
        self.core = CORES.get(what)
        self.say = self.core.say if self.core else name_of(what)
        self.list, self.listed = set(), None
        self.seen, self.changed, self.sent = {}, set(), None
        # A package counts as changed at first: `push` knows whether the
        # desktop has it.
        self.look()
        if self.core is None:
            return
        since = max(run["began"], Places(self.core, ROOT / LIVE, disk).sent) * 1_000_000
        self.changed = {path for path, (mark, _) in self.seen.items() if mark and mark[0] > since}
        self.sent = None if self.changed else self.held()

    def files(self):
        if self.core is None:
            return {path for path in Path(self.what).resolve().rglob("*")
                    if path.is_file() and not set(SKIPPED) & set(path.parts)}
        try:
            told = Path(self.run["read"][self.what])
            if (when := told.stat().st_mtime_ns) != self.listed:
                self.list, self.listed = read_by(told), when
        except FileNotFoundError:
            pass  # a build is writing it
        return self.list

    def look(self):
        """Whether anything changed since the last look. A file counts by what
        is in it: saved as it was, it did not change."""
        paths, changed = self.files(), set()
        for path in paths:
            try:
                now = path.stat()
                mark = (now.st_mtime_ns, now.st_size, now.st_ino)
                old = self.seen.get(path)
                if old and old[0] == mark:
                    continue
                held = hashlib.sha256(path.read_bytes()).digest()
            except OSError:
                old, mark, held = self.seen.get(path), None, None
            # A source the build had not told of before was read by it.
            if old[1] != held if old else self.core is None:
                changed.add(path)
            self.seen[path] = (mark, held)
        for path in self.seen.keys() - paths:
            del self.seen[path]
            if self.core is None:
                changed.add(path)
        self.changed |= changed
        return bool(changed)

    def held(self):
        return {path: held for path, (_, held) in self.seen.items()}

    def send(self, say):
        changed, self.changed = self.changed, set()
        text, began = named(changed), time.monotonic()
        say(f"{time.strftime('%H:%M:%S')} {self.say}: {text}")
        if self.held() == self.sent:
            note(self.disk)
            say("  最後に送った版と同じ中身に戻りました")
            return
        try:
            if self.core:
                new = send_core(self.what, self.disk, say=lambda _: None, text=text,
                                news="直した所: " + re.sub(r"\S*/", "", text))
            else:
                with Making(self.disk, self.say, text) as making:
                    making.done()
                    new = push(self.disk, self.what, say=lambda _: None)
        except Failed as why:
            say("  " + str(why).replace("\n", "\n  "))
            return
        say(f"  {time.monotonic() - began:.0f} 秒で届けました" if new else "  デスクトップと同じ中身です")
        for line in (new or {}).get("news", []):
            say(f"  {line}")
        self.look()
        self.sent = None if self.changed else self.held()


def spoken(version):
    """A version that is the time it was built at, as the time of day here."""
    made = re.fullmatch(r"(\d{8}\.\d{6})(\+\d+)?", version)
    if not made:
        return version + " "
    when = time.localtime(calendar.timegm(time.strptime(made[1], "%Y%m%d.%H%M%S")))
    today = when[:3] == time.localtime()[:3]
    return time.strftime("%H:%M:%S" if today else "%m/%d %H:%M", when) + (made[2] or "") + " の版"


class Arrivals:
    """Tells what became of the updates that were sent."""

    def __init__(self, disk):
        self.disk, self.next = disk, 0
        self.now, self.marks = self.state()

    def state(self):
        listing = tool("image", "list", "--disk", self.disk)
        trials = {trial["id"]: (trial["state"], trial["why"]) for trial in listing.get("trials", [])}
        return ({package["name"]: (package["version"], self.became(package, trials))
                 for generation, package in packages(listing)
                 if generation["current"] and generation["profile"] != "shelf"},
                {(mark["name"], mark["version"]) for mark in listing["rollbacks"]})

    @staticmethod
    def became(package, trials):
        """How far a version in use has come, with why it did not go in. The
        store's word is not enough for the desktop and the Kernel: they say
        themselves whether they took it."""
        if package["name"] not in {core.package for core in CORES.values()}:
            return "kept", ""
        return trials.get(package["id"], ("asked", ""))

    def look(self, say):
        if time.monotonic() < self.next:
            return
        self.next = time.monotonic() + 2
        now, marks = self.state()
        for name, version in marks - self.marks:
            say(f"{time.strftime('%H:%M:%S')} {self.name(name)} の {spoken(version)}は動かず、前の版に戻りました")
        if marks == self.marks:
            for name, (version, (state, why)) in now.items():
                if self.now.get(name) == (version, (state, why)):
                    continue
                what = f"{time.strftime('%H:%M:%S')} {self.name(name)}"
                if state == "refused":
                    say(f"{what}の {spoken(version)}は入れられませんでした。前の版がそのまま動いています: {why}")
                elif state == "trying":
                    say(f"{what}の {spoken(version)}を試しています")
                elif state == "kept":
                    say(f"{what} は {spoken(version)}になりました")
        self.now, self.marks = now, marks

    @staticmethod
    def name(package):
        return next((core.say for core in CORES.values() if core.package == package), package)


def watch(disk, what, say=print, starts=None):
    """Sends what is saved, over every start of the desktop (or the next
    `starts`). The Kernel goes before the desktop, which may call it."""
    folder, told = ROOT / LIVE, False
    order = [name for name in ("kernel", "desktop") if name in what] + [
        Path(one).resolve() for one in what if one not in CORES]
    for one in order:
        if one not in CORES:
            name_of(one)
    while starts is None or starts > 0:
        run = serving(folder)
        if run is None or not in_use(disk):
            if not told:
                say("デスクトップの起動を待っています")
                told = True
            time.sleep(1)
            continue
        if "read" not in run:
            raise Failed("動いているデスクトップは、この道具より前に起動したものです。起動し直してください")
        told = False
        watch_run(disk, run, order, say)
        say("デスクトップが終わりました")
        starts = None if starts is None else starts - 1


def watch_run(disk, run, what, say):
    things = [Watched(one, disk, run) for one in what]
    arrivals = Arrivals(disk)
    say("、".join(thing.say for thing in things) + " を見張っています。保存すると作って届けます（Ctrl+C で終わり）")
    say("デスクトップの「更新」で「届いたらそのまま入れる」を入にしておくと、届いた物がそのまま動きます")
    moved = 0
    while (now := serving(ROOT / LIVE)) and now["since"] == run["since"]:
        if any([thing.look() for thing in things]):
            moved = time.monotonic()
        thing = next((thing for thing in things if thing.changed), None)
        if thing and time.monotonic() - moved >= REST_SECS:
            thing.send(say)
            continue
        arrivals.look(say)
        time.sleep(POLL_SECS)


def status(disk, say=print):
    listing = tool("image", "list", "--disk", disk)
    for generation in listing["generation_list"]:
        if generation["current"]:
            where = "棚: " if generation["profile"] == "shelf" else ""
            for package in generation["packages"]:
                say(f"{where}{package['name']} {package['version']}")
    for change in waiting(disk, listing):
        say(f"待っている更新: {change['name']} " + (f"→ {change['version']}" if change["version"] else "を外す"))
    for mark in listing["rollbacks"]:
        say(f"{mark['name']} {mark['version']} は動かず、{mark['back_to']} に戻りました")


def main(argv=None):
    parser = argparse.ArgumentParser(description="動いているデスクトップに更新を届ける")
    parser.add_argument("action", choices=["prepare", "push", *CORES, "watch", "remove", "status"])
    parser.add_argument("what", nargs="*",
                        help="push: kagiroi-package.toml のあるフォルダー。remove: パッケージの名前。"
                             "watch: desktop、kernel、フォルダー（いくつでも。無ければ desktop と kernel）")
    parser.add_argument("--disk", type=Path, default=ROOT / DISK)
    parser.add_argument("--profile", choices=["system", "user"],
                        help="push: 新しいパッケージを入れる所（既定は server なら system、ほかは user）")
    parser.add_argument("--wait", type=int, default=0, metavar="秒",
                        help="push、desktop、kernel、remove: 入るまで待つ長さ")
    parser.add_argument("--news", metavar="文",
                        help="desktop、kernel: 何が変わったかを 1 行で。届いた知らせに出る（パッケージは説明書きの news に書く）")
    args = parser.parse_args(argv)
    if args.news and args.action not in CORES:
        parser.error("--news は desktop と kernel だけに付けます")
    if args.action != "watch" and len(args.what) != (args.action in ("push", "remove")):
        parser.error("push にはフォルダー、remove には名前が 1 つ要ります。ほかの操作には付けません")
    disk = args.disk.absolute()
    sys.stdout.reconfigure(line_buffering=True)
    try:
        if args.action == "prepare":
            print({"created": "デスクトップのディスクに、更新の置き場を作りました",
                   "updated": "デスクトップが使う道具（サービスの監督と端末の命令）を新しい版にしました",
                   "current": "更新の置き場はそのまま使えます",
                   "old": "古い形のディスクです。一度起動してからもう一度流すと、更新の置き場を作ります"}[prepare(disk)])
        elif args.action == "push":
            push(disk, Path(args.what[0]), args.profile, args.wait)
        elif args.action in CORES:
            send_core(args.action, disk, args.wait, news=args.news)
        elif args.action == "watch":
            watch(disk, args.what or list(CORES))
        elif args.action == "remove":
            remove(disk, args.what[0], args.wait)
        else:
            status(disk)
    except Failed as error:
        print(f"kagiroi_update: {error}", file=sys.stderr)
        return 1
    except KeyboardInterrupt:
        print()
    return 0


if __name__ == "__main__":
    sys.exit(main())
