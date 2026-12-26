"""What lies in a folder, and what can be done with it. No window here.

Nothing is lost by a press: what is thrown away lies in the bin with where it
came from, and no name is ever taken from another file.
"""
from dataclasses import dataclass
import json
import os
from pathlib import Path
import shutil
import time
import unicodedata

PICTURES = {".png", ".jpg", ".jpeg", ".tif", ".tiff"}
TEXTS = {".txt", ".md", ".py", ".rs", ".toml", ".json", ".csv", ".log", ".sh", ".c", ".h", ".html", ".css", ".yaml",
         ".yml", ".ini", ".conf"}
SHOWN = 400          # of one folder
READ = 4096          # of a text, to look at
SEARCHED = 65_536    # of a text, to find words in
PATIENCE = 0.6       # seconds one search may take
WRITTEN = 1_000_000  # of a text, to write on it here


class Refused(Exception):
    """What was asked cannot be done, in words."""


@dataclass(frozen=True)
class Entry:
    name: str
    path: Path
    kind: str        # folder, picture, text, program, other
    size: int        # of a folder: how many things lie in it
    when: float
    key: str = ""    # in the bin
    home: str = ""   # in the bin: the folder it came from
    line: str = ""   # found by what is written in it: that line


def shown(name):
    """A name as it can be drawn: one may hold bytes that are no text."""
    return os.fsencode(name).decode("utf-8", "replace")


def kind_of(path):
    if path.is_dir():
        return "folder"
    ending = path.suffix.lower()
    if ending in PICTURES:
        return "picture"
    try:
        with open(path, "rb") as file:
            head = file.read(READ)
    except OSError:
        return "other"
    if head[:4] == b"\x7fELF" or head[:2] == b"#!":
        return "program"
    if ending in TEXTS or (head and b"\0" not in head and _text(head) is not None):
        return "text"
    return "other"


def _text(head):
    """`head` as text; its last character may be cut in two."""
    for end in range(len(head), max(len(head) - 4, -1), -1):
        try:
            return head[:end].decode()
        except UnicodeDecodeError:
            continue
    return None


def beginning(path):
    """The first lines of a text."""
    with open(path, "rb") as file:
        head = file.read(READ)
    text = _text(head)
    return head.decode("utf-8", "replace") if text is None else text


def _stamp(stat):
    return stat.st_ino, stat.st_mtime_ns, stat.st_size


def taken(path):
    """The whole of a text to write on, and the stamp `written` wants back."""
    with open(path, "rb") as file:
        stat, held = os.fstat(file.fileno()), file.read(WRITTEN + 1)
    if len(held) > WRITTEN:
        raise Refused("大きいので、ここでは書き直せません")
    try:
        text = held.decode()
    except UnicodeDecodeError:
        text = "\0"
    # What a window cannot give back as it was is not taken.
    if "\0" in text:
        raise Refused("文字として読めない所があるので、ここでは書き直せません")
    return text, _stamp(stat)


def written(path, text, stamp):
    """Saves `text`: whole, or as it was before. Refused when `path` is no
    longer what was taken; without a `stamp`, it takes the place of anything."""
    try:
        before = path.stat()
    except FileNotFoundError:
        before = None
    if stamp and (before is None or _stamp(before) != stamp):
        raise Refused("開いたあとで、ほかから書き換えられました。もう一度「保存する」を押すと、いまの文で置き換えます")
    target = path.resolve()
    new = target.with_name(f".{target.name[:60]}.new")
    try:
        with open(new, "w", encoding="utf-8", newline="") as out:
            out.write(text)
            out.flush()
            os.fsync(out.fileno())
        if before is not None:
            os.chmod(new, before.st_mode & 0o7777)
        os.replace(new, target)
    except OSError:
        new.unlink(missing_ok=True)
        raise
    return _stamp(path.stat())


def new_text(folder):
    made = free(folder, "新しい文書.txt")
    made.touch(exist_ok=False)
    return made


def entry(path, **more):
    stat = path.lstat()
    kind = "other" if path.is_symlink() else kind_of(path)
    size = stat.st_size
    if kind == "folder":
        try:
            size = sum(not name.startswith(".") for name in os.listdir(path))
        except OSError:
            size = 0
    return Entry(more.pop("name", path.name), path, kind, size, stat.st_mtime, **more)


def listed(folder):
    """The entries of `folder`, folders first, and how many more there are."""
    names = sorted((n for n in os.listdir(folder) if not n.startswith(".")), key=lambda n: (shown(n).lower(), n))
    out = []
    for name in names[:SHOWN]:
        try:
            out.append(entry(folder / name))
        except OSError:
            continue  # gone since
    out.sort(key=lambda one: one.kind != "folder")
    return out, max(len(names) - SHOWN, 0)


def _plain(text):
    """Without what a person does not type: case, and wide or narrow letters."""
    return unicodedata.normalize("NFKC", text).casefold()


def _line(path, words):
    """The line of a text that holds the first word, when it holds them all."""
    try:
        with open(path, "rb") as file:
            head = file.read(SEARCHED)
    except OSError:
        return None
    if b"\0" in head:
        return None
    text = head.decode("utf-8", "replace")
    if not all(word in _plain(text) for word in words):
        return None
    return next((line.strip() for line in text.splitlines() if words[0] in _plain(line)), "")


def found(top, asked, now=time.monotonic):
    """What under `top` is called so, then what has it written in it, and
    whether that is all: a search ends when a person would stop waiting."""
    words, end = _plain(asked).split(), now() + PATIENCE
    called, written, folders = [], [], [top]

    def given(whole):
        called.sort(key=lambda one: not _plain(shown(one.name)).startswith(words[0]))
        return called + written, whole

    if not words:
        return [], True
    while folders:
        try:
            with os.scandir(folders.pop(0)) as lying:
                here = sorted((one for one in lying if not one.name.startswith(".")), key=lambda one: one.name)
        except OSError:
            continue
        for one in here:
            if now() > end or len(called) >= SHOWN:
                return given(False)
            path, name = Path(one.path), _plain(shown(one.name))
            link, folder = one.is_symlink(), one.is_dir(follow_symlinks=False)
            missing = [word for word in words if word not in name]
            try:
                if not missing:
                    called.append(entry(path, home=os.fspath(path.parent)))
                elif not folder and not link and one.is_file() and len(written) < SHOWN:
                    line = _line(path, missing)
                    if line is not None:
                        written.append(entry(path, home=os.fspath(path.parent), line=line))
            except OSError:
                pass  # gone since
            if folder:
                folders.append(path)
    return given(True)


def signature(folder):
    """Changes when what is listed does."""
    try:
        with os.scandir(folder) as found:
            return sorted((one.name, one.stat(follow_symlinks=False).st_mtime_ns, one.stat(follow_symlinks=False).st_size)
                          for one in found if not one.name.startswith("."))
    except OSError:
        return None


def human(size):
    for unit in ("バイト", "KB", "MB"):
        if size < 1000:
            return f"{size:.0f} {unit}" if unit == "バイト" or size >= 10 else f"{size:.1f} {unit}"
        size /= 1000
    return f"{size:.1f} GB"


def room(folder, ask=os.statvfs):
    """How much the disk holds and how much of that is free; `None` when it does not say."""
    try:
        told = ask(folder)
    except OSError:
        return None
    return (told.f_blocks * told.f_frsize, told.f_bavail * told.f_frsize) if told.f_blocks else None


def free(folder, name):
    """`name`, or with a number when something is called so in `folder`."""
    stem, ending = os.path.splitext(name)
    for at in range(1, 10_000):
        made = name if at == 1 else f"{stem} ({at}){ending}"
        if not os.path.lexists(folder / made):
            return folder / made
    raise Refused(f"{shown(name)} という名前の物が多すぎます")


def new_folder(folder):
    made = free(folder, "新しいフォルダー")
    made.mkdir()
    return made


def renamed(path, name):
    name = name.strip()
    if name == path.name:
        return path
    if not name or "/" in name or "\0" in name:
        raise Refused("その名前は使えません")
    if name.startswith("."):
        raise Refused("「.」で始まる名前は、ここに出なくなります")
    if len(os.fsencode(name)) > 255:
        raise Refused("名前が長すぎます")
    made = path.with_name(name)
    if os.path.lexists(made):
        raise Refused(f"{name} はもうあります")
    path.rename(made)
    return made


class Bin:
    """What was thrown away: `index.json` says where each thing came from."""

    def __init__(self, folder):
        self.folder = folder
        folder.mkdir(parents=True, exist_ok=True)
        try:
            known = json.loads((folder / "index.json").read_text(encoding="utf-8"))
        except (OSError, ValueError):
            known = {}
        # One that is not in the index came here and was not written down yet:
        # it is shown, and goes back to the top folder.
        self.known = known if isinstance(known, dict) else {}

    def _write(self):
        new = self.folder / "index.json.new"
        new.write_text(json.dumps(self.known, ensure_ascii=False), encoding="utf-8")
        os.replace(new, self.folder / "index.json")

    def throw(self, path):
        """Puts it in the bin; gives the key that takes it out."""
        at = 1 + max((int(name) for name in os.listdir(self.folder) if name.isdecimal()), default=0)
        key = str(at)
        held = self.folder / key
        held.mkdir()
        # Written first: what is on its way is never without its place.
        self.known[key] = os.fsdecode(path.parent)
        self._write()
        try:
            shutil.move(os.fspath(path), os.fspath(held / path.name))
        except OSError:
            if not os.listdir(held):
                held.rmdir()
                del self.known[key]
                self._write()
            raise
        return key

    def _held(self, key):
        names = os.listdir(self.folder / key)
        if len(names) != 1:
            raise Refused("ゴミ箱の中が、思っていた形ではありません")
        return self.folder / key / names[0]

    def listed(self):
        """What lies in it, the last thrown away first."""
        out = []
        for key in sorted((name for name in os.listdir(self.folder) if name.isdecimal()), key=int, reverse=True):
            try:
                out.append(entry(self._held(key), key=key, home=self.known.get(key, "")))
            except (OSError, Refused):
                continue
        return out

    def give_back(self, key, top):
        """Puts it back where it came from, or in `top` when that is gone."""
        held = self._held(key)
        home = Path(self.known.get(key, "") or top)
        home = home if home.is_dir() else top
        made = free(home, held.name)
        shutil.move(os.fspath(held), os.fspath(made))
        self._forget(key)
        return made

    def destroy(self, key):
        held = self._held(key)
        shutil.rmtree(held) if held.is_dir() and not held.is_symlink() else held.unlink()
        self._forget(key)

    def _forget(self, key):
        (self.folder / key).rmdir()
        self.known.pop(key, None)
        self._write()
