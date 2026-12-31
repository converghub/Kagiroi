# Works on the person's files for the desktop's window "ファイル": lists a
# folder, makes its pictures small, copies, moves, and keeps what is thrown
# away. The desktop starts it with the window, hands it this text
# (`files_start.py`) and asks for one thing after another. It ends with the
# connection, after the copy that is under way then.
#
# Whatever takes long is a generator that does a little at each step, so what
# is asked meanwhile is heard in between. At rest it waits for the socket and
# for changes of the folders on show, without a clock.
#
# Nothing is lost by a request: no name is taken from another file, a copy has
# its name once it is whole, and what is thrown away lies in the bin of its
# disk, laid out as freedesktop.org has it, with the place it came from.
#
# Frames go both ways: the length of the rest (u32), a letter, the number of
# the request (u32), and fields, each behind its length (u32). Names are bytes,
# as the disk has them. What the letters mean is told in `files_core.rs`.
import ctypes, errno, os, select, stat, struct, sys, time
from collections import deque
PIECE = 1 << 20
BIN = b"/.Trash-0"
# The most that is told of one folder, and found by one search.
MOST, FOUND = 10000, 500
PICTURES = tuple(b".png .jpg .jpeg .tif .tiff .gif .bmp .webp".split())
# What such a file begins with says no more than its name does.
TOLD = PICTURES + tuple(b".pdf .mp3 .m4a .wav .flac .ogg .mp4 .mov .mkv .webm .zip .gz .xz .bz2 .7z .tar".split())
WHY = {
    errno.ENOSPC: "空きが足りません",
    errno.EACCES: "ここには触れられません",
    errno.EROFS: "ここは読むだけで、変えられません",
    errno.ENOENT: "もうそこにありません",
    errno.ENAMETOOLONG: "名前が長すぎます",
    errno.EEXIST: "同じ名前の物がもうあります",
}
libc = ctypes.CDLL(None, use_errno=True)
going, lists, looks, works, stopped = deque(), deque(), deque(), deque(), set()
class No(Exception):
    "What was asked cannot be done: why, for the person."
def words(error):
    if isinstance(error, OSError):
        return WHY.get(error.errno) or error.strerror or str(error)
    return str(error) or type(error).__name__
def shown(name):
    return name.decode("utf-8", "replace")
def cut(name, most):
    return name if len(name) <= most else name[:most].decode("utf-8", "ignore").encode()
def human(size):
    for unit in ("バイト", "KB", "MB"):
        if size < 1000:
            return "%d %s" % (size, unit)
        size /= 1000
    return "%.1f GB" % size
def say(kind, who, *fields):
    body = b"".join(struct.pack("<I", len(one)) + one for one in fields)
    going.append(memoryview(struct.pack("<I", 5 + len(body)) + kind + struct.pack("<I", who) + body))
# ---- What lies there.
def text(head):
    "`head` as text, whose last letter may be cut in two; None when it is none."
    for end in range(len(head), max(len(head) - 4, -1), -1):
        try:
            return head[:end].decode()
        except UnicodeDecodeError:
            pass
def beginning(path, size):
    with open(path, "rb", 0) as file:
        return file.read(size) or b""
def by_head(path):
    try:
        head = beginning(path, 4096)
    except OSError:
        return b"f"
    if head[:4] == b"\x7fELF" or head[:2] == b"#!":
        return b"x"
    return b"t" if head and b"\0" not in head and text(head) is not None else b"f"
def inside(folder):
    "How many things lie in a folder, and the last three files, pictures first."
    try:
        names = [name for name in os.listdir(folder) if name[:1] != b"."]
    except OSError:
        return 0, []
    drawn = lambda name: name.lower().endswith(PICTURES)
    seen = []
    for name in sorted(names, key=drawn, reverse=True)[:60]:
        try:
            one = os.lstat(folder + b"/" + name)
        except OSError:
            continue
        if stat.S_ISREG(one.st_mode):
            seen.append((drawn(name), one.st_mtime_ns, name))
    return len(names), [one[2] for one in sorted(seen, reverse=True)[:3]]
def entry(folder, name, place=b"", note=b""):
    path = folder + b"/" + name
    seen, letter, count, held = os.lstat(path), b"o", 0, []
    if stat.S_ISDIR(seen.st_mode):
        letter = b"d"
        count, held = inside(path)
    elif stat.S_ISLNK(seen.st_mode):
        letter, note = b"l", note or os.readlink(path)
    elif stat.S_ISREG(seen.st_mode):
        letter = b"f" if name.lower().endswith(TOLD) else by_head(path)
    numbers = b"%s %d %d %d" % (letter, seen.st_size, seen.st_mtime_ns // 1000000, count)
    return numbers, name, place, note, b"/".join(held)
def told(who, asked):
    "Says what each of `asked` is, a hundred at a time."
    said = []
    for one in asked:
        try:
            said += entry(*one)
        except OSError:
            continue
        if len(said) >= 500:
            say(b"l", who, *said)
            said = []
            yield
    if said:
        say(b"l", who, *said)
def listed(who, folder):
    names = [name for name in os.listdir(folder) if name[:1] != b"."]
    yield from told(who, ((folder, name) for name in names[:MOST]))
    say(b"z", who, b"%d" % max(len(names) - MOST, 0))
def found(who, top, asked):
    "What below `top` is called so, or has written in it what its name lacks."
    import unicodedata
    plain = lambda text: unicodedata.normalize("NFKC", text).casefold()
    wanted, folders, many = plain(shown(asked)).split(), deque([top]), 0
    def line_of(path, missing):
        try:
            head = beginning(path, 65536)
        except OSError:
            return None
        written = "" if b"\0" in head else head.decode("utf-8", "replace")
        if not written or not all(word in plain(written) for word in missing):
            return None
        return next((line.strip()[:200] for line in written.splitlines() if missing[0] in plain(line)), "")
    while folders and wanted and many < FOUND:
        folder, said = folders.popleft(), []
        try:
            names = sorted(name for name in os.listdir(folder) if name[:1] != b".")
        except OSError:
            continue
        for name in names:
            path, called = folder + b"/" + name, plain(shown(name))
            missing, line = [word for word in wanted if word not in called], ""
            try:
                mode = os.lstat(path).st_mode
                if stat.S_ISDIR(mode):
                    folders.append(path)
                if missing:
                    read = stat.S_ISREG(mode) and not name.lower().endswith(TOLD)
                    line = line_of(path, missing) if read else None
                if line is not None:
                    said += entry(folder, name, folder, line.encode())
                    many += 1
            except OSError:
                pass
            if missing:
                yield
        if said:
            say(b"l", who, *said)
        yield
    say(b"z", who, b"%d" % (len(folders) if wanted else 0))
def newest(who, many, top):
    "The files below `top` that were written last."
    folders, seen, left = deque([top]), [], 20000
    while folders and left > 0:
        folder = folders.popleft()
        try:
            names = [name for name in os.listdir(folder) if name[:1] != b"."]
        except OSError:
            continue
        for at, name in enumerate(names, 1):
            left -= 1
            try:
                one = os.lstat(folder + b"/" + name)
            except OSError:
                continue
            if stat.S_ISDIR(one.st_mode):
                folders.append(folder + b"/" + name)
            elif stat.S_ISREG(one.st_mode):
                seen.append((one.st_mtime_ns, folder, name))
            if at % 300 == 0:
                yield
        seen = sorted(seen, reverse=True)[:int(many)]
        yield
    yield from told(who, ((folder, name, folder) for _, folder, name in seen))
    say(b"z", who, b"0")
def room(who, folder):
    told = os.statvfs(folder)
    say(b"v", who, b"%d %d" % (told.f_blocks * told.f_frsize, told.f_bavail * told.f_frsize))
def head(who, size, path):
    had = beginning(path, int(size))
    read = None if b"\0" in had else text(had)
    if read is None:
        raise No("文字として読めません")
    say(b"h", who, read.encode())
# ---- Names.
def free(folder, name, whole=False):
    "`name`, or that with a number when something in `folder` is called so."
    stem, ending = (name, b"") if whole else os.path.splitext(name)
    if stem.lower().endswith(b".tar"):
        stem, ending = stem[:-4], stem[-4:] + ending
    base, _, number = stem.rpartition(b" (")
    if base and number[:-1].isdigit() and number[-1:] == b")":
        stem = base
    for at in range(1, 10000):
        more = b" (%d)" % at + ending
        made = folder + b"/" + (name if at == 1 else cut(stem, 255 - len(more)) + more)
        if not os.path.lexists(made):
            return made
    raise No("「%s」という名前の物が多すぎます" % shown(name))
def is_folder(path):
    return stat.S_ISDIR(os.lstat(path).st_mode)
def renamed(one, to):
    "Gives a thing another name, never the one of another."
    give = getattr(libc, "renameat2", None)
    if give is None:
        if os.path.lexists(to):
            raise OSError(errno.EEXIST, "")
        os.rename(one, to)
    elif give(-100, one, -100, to, 1):
        code = ctypes.get_errno()
        raise OSError(code, os.strerror(code))
def named(who, path, name):
    folder, old = os.path.split(path)
    if not name.strip() or b"/" in name or b"\0" in name:
        raise No("その名前は使えません")
    if name[:1] == b".":
        raise No("「.」で始まる名前は、ここに出なくなります")
    if len(name) > 255:
        raise No("名前が長すぎます")
    made = folder + b"/" + name
    if name != old:
        if os.path.lexists(made):
            raise No("「%s」はもうあります" % shown(name))
        renamed(path, made)
    say(b"d", who, b"", path, made)
def new_folder(who, folder, name):
    made = free(folder, name, True)
    os.mkdir(made)
    say(b"d", who, b"", b"", made)
# ---- Copies, moves, and the bin. Each says at its end what became of what,
# and first why it went no further, when it did not.
def gone(path):
    "Takes a thing away for good."
    if is_folder(path):
        for name in os.listdir(path):
            yield from gone(path + b"/" + name)
        os.rmdir(path)
    else:
        os.unlink(path)
    yield
def grown(one, to):
    "Copies `one` piece by piece; gives how many bytes came with each."
    seen = os.lstat(one)
    if stat.S_ISLNK(seen.st_mode):
        os.symlink(os.readlink(one), to)
        return
    if stat.S_ISDIR(seen.st_mode):
        os.mkdir(to, 0o700)
        for name in os.listdir(one):
            yield from grown(one + b"/" + name, to + b"/" + name)
    elif stat.S_ISREG(seen.st_mode):
        with open(one, "rb", 0) as source, open(to, "xb", 0) as copy:
            while True:
                piece = memoryview(source.read(PIECE) or b"")
                if not piece:
                    break
                rest = piece
                while rest:
                    rest = rest[copy.write(rest):]
                yield len(piece)
    else:
        raise No("「%s」はコピーできない種類の物です" % shown(os.path.basename(one)))
    os.chmod(to, stat.S_IMODE(seen.st_mode))
    os.utime(to, ns=(seen.st_atime_ns, seen.st_mtime_ns))
    yield 0
def copied(one, to):
    "Copies `one` under a name nobody sees, which it changes once it is whole."
    folder, name = os.path.split(to)
    half = folder + b"/." + name[:240] + b".half"
    def clear():
        for _ in gone(half) if os.path.lexists(half) else ():
            pass
    clear()
    try:
        yield from grown(one, half)
        renamed(half, to)
    except BaseException:
        clear()
        raise
def weight(one):
    "How many bytes a copy of it takes."
    paths, size = [one], 0
    while paths:
        path = paths.pop()
        seen = os.lstat(path)
        if stat.S_ISDIR(seen.st_mode):
            paths += [path + b"/" + name for name in os.listdir(path)]
            yield
        else:
            size += seen.st_size
    return size
def over(who, job, made):
    "Runs `job`, which adds to `made`, and says how it ended."
    why = ""
    try:
        yield from job
    except (OSError, No) as error:
        why = words(error)
    say(b"d", who, why.encode(), *[name for pair in made for name in pair])
def put(who, moves, asked, made):
    full = done = again = 0
    if not moves:
        for one, _ in asked:
            full += yield from weight(one)
        told = os.statvfs(os.path.dirname(asked[0][1]))
        left = told.f_bavail * told.f_frsize
        if full > left:
            raise No("空きが足りません。あと %s 空けると入ります" % human(full - left))
    for at, (one, to) in enumerate(asked):
        (home, _), (folder, name) = os.path.split(one), os.path.split(to)
        if moves and one == to:
            continue
        if (folder + b"/").startswith(one + b"/"):
            raise No("「%s」を、その中には入れられません" % shown(os.path.basename(one)))
        to, crosses = free(folder, name, is_folder(one)), not moves
        if moves:
            try:
                renamed(one, to)
            except OSError as error:
                if error.errno != errno.EXDEV:
                    raise
                crosses = True
        for size in copied(one, to) if crosses else ():
            done += size
            if time.monotonic() > again:
                again = time.monotonic() + 0.04
                say(b"p", who, b"%d %d %d %d" % (done, full, at, len(asked)), name)
            yield
        for _ in gone(one) if crosses and moves else ():
            yield
        made.append((one, to))
        yield
def quoted(path):
    plain = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789/-_.~"
    return b"".join(b"%c" % one if one in plain else b"%%%02X" % one for one in path)
def unquoted(line):
    first, *rest = line.split(b"%")
    return first + b"".join(bytes([int(one[:2], 16)]) + one[2:] for one in rest)
def origin(top, key):
    "Where a thing in the bin came from, and when it was thrown away."
    path, when = key, b""
    try:
        for line in beginning(top + BIN + b"/info/" + key + b".trashinfo", 65536).split(b"\n"):
            if line[:5] == b"Path=":
                path = unquoted(line[5:].strip())
            elif line[:13] == b"DeletionDate=":
                when = line[13:].strip()
    except (OSError, ValueError):
        pass
    path = path if path[:1] == b"/" else top + b"/" + path
    if not path.startswith(top + b"/") or b".." in path.split(b"/") or not os.path.basename(path):
        path = top + b"/" + key
    return path, when
def forgotten(top, key):
    try:
        os.unlink(top + BIN + b"/info/" + key + b".trashinfo")
    except FileNotFoundError:
        pass
def thrown(top, asked, made):
    files, info = top + BIN + b"/files", top + BIN + b"/info"
    os.makedirs(files, 0o700, exist_ok=True)
    os.makedirs(info, 0o700, exist_ok=True)
    now = time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime(time.time() + 60 * AHEAD)).encode()
    for one in asked:
        to = free(files, cut(os.path.basename(one), 230), is_folder(one))
        key = os.path.basename(to)
        # Written down first, in place of what is told of a thing that is no
        # longer there: nothing lies in the bin without its place.
        with open(info + b"/" + key + b".trashinfo", "wb") as note:
            note.write(b"[Trash Info]\nPath=" + quoted(one[len(top) + 1:]) + b"\nDeletionDate=" + now + b"\n")
        try:
            renamed(one, to)
        except OSError:
            forgotten(top, key)
            raise
        made.append((one, to))
        yield
def given_back(top, asked, made):
    for key in asked:
        held = top + BIN + b"/files/" + key
        folder, name = os.path.split(origin(top, key)[0])
        to = free(folder if os.path.isdir(folder) else top, name, is_folder(held))
        renamed(held, to)
        forgotten(top, key)
        made.append((held, to))
        yield
def destroyed(top, asked, made):
    for key in asked:
        yield from gone(top + BIN + b"/files/" + key)
        forgotten(top, key)
        made.append((top + BIN + b"/files/" + key, b""))
def binned(who, top):
    files = top + BIN + b"/files"
    try:
        keys = os.listdir(files)
    except FileNotFoundError:
        keys = []
    yield from told(who, ((files, key, files, b"\n".join(origin(top, key))) for key in keys[:MOST]))
    say(b"z", who, b"%d" % max(len(keys) - MOST, 0))
# ---- Pictures.
pix = obj = fits = None
def libraries():
    global pix, obj, fits
    P, I, S, D, Z = ctypes.c_void_p, ctypes.c_int, ctypes.c_char_p, ctypes.c_double, ctypes.c_size_t
    fits = ctypes.CFUNCTYPE(None, P, I, I, P)
    obj = ctypes.CDLL("libgobject-2.0.so.0")
    obj.g_object_unref.argtypes = [P]
    obj.g_signal_connect_data.argtypes = [P, S, fits, P, P, I]
    calls = ctypes.CDLL("libgdk_pixbuf-2.0.so.0")
    for name, gives, *takes in (
        ("loader_new_with_type", P, S, P),
        ("loader_set_size", None, P, I, I),
        ("loader_write", I, P, S, Z, P),
        ("loader_close", I, P, P),
        ("loader_get_pixbuf", P, P),
        ("apply_embedded_orientation", P, P),
        ("new", P, I, I, I, I, I),
        ("scale", None, P, P, I, I, I, I, D, D, D, D, I),
        ("get_width", I, P),
        ("get_height", I, P),
        ("get_pixels", P, P),
    ):
        call = getattr(calls, "gdk_pixbuf_" + name)
        call.restype, call.argtypes = gives, takes
    pix = calls
def small(who, asked, path):
    "A picture made to fill a place, or whole within it, turned as it was taken."
    pix or libraries()
    wide, high, whole = map(int, asked.split())
    kind, seen, held = os.path.splitext(path)[1][1:].lower(), [0, 0], []
    def fitted(loader, w, h, _):
        # It may be turned after this: large enough for either way.
        both = min if whole else max
        by = min(1, max(both(wide / w, high / h), both(wide / h, high / w)))
        seen[:] = w, h
        if w * h > 100000000:
            by = 0
        pix.gdk_pixbuf_loader_set_size(loader, *(by and max(1, round(side * by)) for side in (w, h)))
    call, read = fits(fitted), True
    loader = pix.gdk_pixbuf_loader_new_with_type({b"jpg": b"jpeg", b"tif": b"tiff"}.get(kind, kind), None)
    if not loader:
        raise No("この形式の絵は、まだ見られません")
    try:
        obj.g_signal_connect_data(loader, b"size-prepared", call, None, None, 0)
        with open(path, "rb", 0) as file:
            while read:
                piece = file.read(PIECE // 4)
                if not piece:
                    break
                read = pix.gdk_pixbuf_loader_write(loader, piece, len(piece), None)
                yield
        read = pix.gdk_pixbuf_loader_close(loader, None) and read
        made = pix.gdk_pixbuf_loader_get_pixbuf(loader) if read else None
        if not made:
            raise No("大きすぎて開けません" if seen[0] * seen[1] > 100000000 else "絵として読めません")
        held.append(pix.gdk_pixbuf_apply_embedded_orientation(made))
        w, h = pix.gdk_pixbuf_get_width(held[0]), pix.gdk_pixbuf_get_height(held[0])
        if (w > h) != (seen[0] > seen[1]):
            seen.reverse()
        by = min(1, (min if whole else max)(wide / w, high / h))
        if whole:
            wide, high = max(1, round(w * by)), max(1, round(h * by))
        else:
            wide, high = min(wide, max(1, round(w * by))), min(high, max(1, round(h * by)))
        held.append(pix.gdk_pixbuf_new(0, 1, 8, wide, high))
        by = max(wide / w, high / h)
        pix.gdk_pixbuf_scale(held[0], held[1], 0, 0, wide, high, (wide - w * by) / 2, (high - h * by) / 2, by, by, 2)
        pixels = ctypes.string_at(pix.gdk_pixbuf_get_pixels(held[1]), wide * high * 4)
        say(b"t", who, b"%d %d %d %d" % (wide, high, *seen), pixels)
    finally:
        pix.gdk_pixbuf_loader_close(loader, None)
        for one in held + [loader]:
            obj.g_object_unref(one)
# ---- Being asked, and what changes by itself.
eyes, watcher = None, 0
def watch(who, *folders):
    global eyes, watcher
    if eyes is not None:
        poll.unregister(eyes)
        os.close(eyes)
        eyes = None
    start = getattr(libc, "inotify_init1", None)
    fd = start(0x80800) if start and folders else -1
    if fd >= 0:
        eyes, watcher = fd, who
        for folder in folders:
            libc.inotify_add_watch(fd, folder, 0xfc8)
        poll.register(eyes, select.POLLIN)
def changes():
    "Whether something a person sees changed in what is watched."
    seen = False
    while True:
        try:
            told = os.read(eyes, 65536)
        except BlockingIOError:
            return seen
        while told:
            size = struct.unpack_from("<I", told, 12)[0]
            seen = seen or not size or told[16:17] != b"."
            told = told[16 + size:]
def ask(kind, who, had):
    made = []
    if kind == b"q":
        stopped.add(int(had[0]))
    elif kind in b"lgsy":
        lists.append((who, {b"l": listed, b"g": binned, b"s": found, b"y": newest}[kind](who, *had)))
    elif kind == b"t":
        looks.append((who, small(who, *had)))
    elif kind in b"cm":
        pairs = list(zip(had[::2], had[1::2]))
        works.append((who, over(who, put(who, kind == b"m", pairs, made), made)))
    elif kind in b"brk":
        job = {b"b": thrown, b"r": given_back, b"k": destroyed}[kind]
        works.append((who, over(who, job(had[0], had[1:], made), made)))
    else:
        {b"v": room, b"h": head, b"n": named, b"f": new_folder, b"w": watch}[kind](who, *had)
def step(queue):
    who, job = queue[0]
    try:
        if who in stopped:
            stopped.discard(who)
            job.throw(No("止めました"))
        else:
            next(job)
    except StopIteration:
        queue.popleft()
    except Exception as error:
        queue.popleft()
        say(b"e", who, words(error).encode())
def hear():
    "Takes the whole frames out of what was heard."
    at = 0
    while len(heard) - at >= 4:
        size = struct.unpack_from("<I", heard, at)[0]
        if len(heard) - at - 4 < size:
            break
        frame, had, field = bytes(heard[at + 4:at + 4 + size]), [], 5
        at += 4 + size
        while field < size:
            many = struct.unpack_from("<I", frame, field)[0]
            had.append(frame[field + 4:field + 4 + many])
            field += 4 + many
        who = struct.unpack_from("<I", frame, 1)[0]
        try:
            ask(frame[:1], who, had)
        except Exception as error:
            say(b"e", who, words(error).encode())
    del heard[:at]
def met(what):
    "Sends and takes what the socket has room for. False when the desktop is gone."
    try:
        while going and what & select.POLLOUT:
            going[0] = going[0][desk.send(going[0][:PIECE]):]
            if not going[0]:
                going.popleft()
    except BlockingIOError:
        pass
    except OSError:
        return False
    if what & ~select.POLLOUT:
        try:
            more = desk.recv(65536)
        except BlockingIOError:
            return True
        except OSError:
            return False
        heard.extend(more)
        hear()
        return bool(more)
    return True
AHEAD = int(sys.argv[4][1:])
poll, heard, since = select.poll(), bytearray(), 0
desk.setblocking(False)
while desk or works:
    if desk:
        poll.register(desk, select.POLLIN | (select.POLLOUT if going else 0))
    # It does not run far ahead of a desktop that takes nothing meanwhile.
    busy = [queue for queue in (lists, looks, works) if queue and sum(map(len, going)) < 8 * PIECE]
    ready = poll.poll(0 if busy else 80 if since else None)
    for fd, what in ready:
        if fd == eyes:
            if changes():
                since = since or time.monotonic()
        elif desk and not met(what):
            # The window is gone. What it asked to be done is done to its end.
            poll.unregister(desk)
            desk = since = None
            lists.clear()
            looks.clear()
            watch(0)
    if since and (not ready or time.monotonic() - since > 0.4):
        since = 0
        say(b"w", watcher)
    for queue in busy:
        if queue:
            step(queue)
    if not desk:
        going.clear()
