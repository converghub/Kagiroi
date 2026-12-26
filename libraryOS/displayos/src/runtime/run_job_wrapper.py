import errno, os, select, signal, subprocess, sys, time, _socket
def connect(path):
    # A full queue (EAGAIN) or a moment without a listener is retried for 2 s
    # on a new socket: another program that floods the socket must not make
    # this start fail at once.
    for n in range(40):
        s = _socket.socket(1, 1)
        try:
            s.connect(path)
            return s
        except OSError as e:
            s.close()
            if e.errno not in (errno.EINTR, errno.EAGAIN, errno.ECONNREFUSED) or n == 39:
                raise
            time.sleep(0.05)
s = connect(sys.argv[1])
frames, panels = b"", ""
def said():
    # The next thing the desktop sent, once it is all here.
    global frames
    end = 3 + int.from_bytes(frames[1:3], "big")
    if len(frames) < 3 or len(frames) < end:
        return None
    one, frames = (frames[:1], frames[3:end]), frames[end:]
    return one
# A program that draws starts with the window size of its terminal: the
# system gives a child the size of its parent, and the runner sets its own.
if len(sys.argv) > 2 and sys.argv[2][:1] == "#":
    size, _, panels = sys.argv.pop(2)[1:].partition("/")
    try:
        import termios
        termios.tcsetwinsize(0, tuple(map(int, size.split("x"))))
    except Exception:
        pass
# Where the terminal is, and whether these words are a line of its shell.
folder, shell = None, False
def tell(kind, data=b""):
    s.sendall(kind + len(data).to_bytes(2, "big") + data)
def failed(kind, value, trace):
    tell(b"E", ("the runner failed: %s" % value).encode()[:200])
sys.excepthook = failed
# The person lets this program ask for panels. What it asks with comes from
# the desktop, before anything else, and stands among the commands.
if panels:
    while not (tool := said()):
        data = s.recv(65536)
        if not data:
            os._exit(129)
        frames += data
    place = "/usr/bin/kagiroi-panel"
    with open(place + ".new", "wb") as file:
        file.write(tool[1])
    os.chmod(place + ".new", 0o755)
    os.replace(place + ".new", place)
# What the program is not to reach is given up here, before it starts: the
# system gives it back neither to this process nor to any that comes of it.
# The data of a program are kept as they were when another version of it last
# ran: a version that is gone back to may not read what a later one wrote. The
# answer is for the desktop: a sign, the program's name and a version or a
# reason. Every step leaves what a start that is cut off there can go on from.
def keep(name, version, back, folders="/home/.apps/"):
    home, kept = folders + name, folders + ".kept/" + name
    state, out, new = kept + "/versions", kept + "/.out", kept + "/.new"
    slot = lambda version: kept + "/=" + version
    says = lambda sign, what: "%s%s %s" % (sign, name, what)
    os.makedirs(kept, exist_ok=True)
    try:
        with open(state) as file:
            order = file.read().split()
    except FileNotFoundError:
        order = []
    if os.path.isdir(out):
        os.rename(out, slot(order[0]) if os.path.isdir(home) else home)
    answer = ""
    if order[:1] != [version]:
        import filecmp, shutil
        # What a program can make anew is no data of the person's.
        spare = [".cache"]
        if order and os.path.isdir(home) and os.listdir(home):
            count = size = 0
            for at, inside, files in os.walk(home):
                inside[:] = [name for name in inside if name not in spare]
                count += len(inside) + len(files)
                size += sum(os.lstat(at + "/" + file).st_size for file in files)
            try:
                if count > 2000 or size > 32 << 20:
                    raise OSError("%d files, %d bytes" % (count, size))
                shutil.rmtree(new, ignore_errors=True)
                shutil.copytree(home, new, symlinks=True, ignore=lambda at, names: spare)
                shutil.rmtree(slot(order[0]), ignore_errors=True)
                os.rename(new, slot(order[0]))
            except OSError as error:
                shutil.rmtree(new, ignore_errors=True)
                # A copy says for each file what went wrong: one is enough.
                many = isinstance(error, shutil.Error)
                answer = says("!", error.args[0][0][2] if many else error)
        order = [version] + [other for other in order if other != version]
        for other in order[4:]:
            shutil.rmtree(slot(other), ignore_errors=True)
        with open(state + ".new", "w") as file:
            file.write("\n".join(order[:4]))
        os.replace(state + ".new", state)
        same = lambda both: not (both.left_only or both.right_only or both.diff_files
            or both.common_funny or both.funny_files) and all(map(same, both.subdirs.values()))
        if not answer and os.path.isdir(slot(version)) and os.path.isdir(home):
            if not same(filecmp.dircmp(home, slot(version), spare)):
                answer = says("=", version)
    if back and os.path.isdir(slot(version)):
        os.makedirs(home, exist_ok=True)
        os.rename(home, out)
        os.rename(slot(version), home)
        os.rename(out, slot(version))
        answer = says("<", version)
    elif back:
        answer = says("?", version)
    return answer
data = ""
if len(sys.argv) > 2 and sys.argv[2][:1] == "!":
    import ctypes
    bits, _, name = sys.argv.pop(2)[1:].partition("/")
    name, _, version = name.partition("@")
    if version:
        try:
            data = keep(name, version.rstrip("<"), version.endswith("<"))
        except OSError as error:
            data = "!%s %s" % (name, error)
    bits = int(bits)
    if name:
        # The folder that is this program's own, the only one of all the
        # programs' it will see. Twelve of these bits tell the system which,
        # by its number on the disk (abi::withheld::own); all of them, that
        # there is none.
        home = "/home/.apps/" + name
        os.makedirs(home, exist_ok=True)
        own, left, number = 0xffffff << 7, 12, os.stat(home).st_ino
        choose = lambda n, k: choose(n - 1, k - 1) * n // k if k else 1
        if number >> 48 == 1 and number - (1 << 48) < choose(24, 12):
            own, number = 0, number - (1 << 48)
            for place in reversed(range(24)):
                if left and choose(place, left) <= number:
                    number -= choose(place, left)
                    own, left = own | 1 << place + 7, left - 1
            os.environ["HOME"] = home
        bits |= own
    give = [ctypes.c_long(n) for n in (674, 25, bits, 0, 0, 0, 0)]
    # It answers with all that is given up now.
    held = ctypes.CDLL(None).syscall(*give)
    if held < 0 or bits & ~held:
        raise OSError("the system did not take the limits of this program")
# A request to end this process is one to end its program: gone alone, it
# would leave the program running with nobody to answer for it.
p, ending, end_by, below, gone_by = None, 0, 0.0, set(), 0.0
def family(pid):
    # What the program started, and that in turn: a shell that ends leaves
    # the command it waits for behind.
    parents = {}
    for name in filter(str.isdigit, os.listdir("/proc")):
        try:
            with open("/proc/%s/status" % name) as file:
                parents[int(name)] = int(file.read().split("\nPPid:")[1].split()[0])
        except (OSError, ValueError, IndexError):
            pass
    found = [pid]
    for one in found:
        found += [child for child, parent in parents.items() if parent == one and child not in found]
    return found[1:]
def pass_on(sig):
    global gone_by
    gone_by = time.monotonic() + 1
    try:
        below.update(family(p.pid))
    except OSError:
        pass
    if p.poll() is None:
        p.send_signal(sig)
    for pid in below:
        try:
            os.kill(pid, sig)
        except OSError:
            pass
def end(sig, frame):
    global ending, end_by
    if not ending:
        ending, end_by = sig, time.monotonic() + 1.5
        if p is not None:
            pass_on(sig)
for sig in (1, 2, 15):
    signal.signal(sig, end)
if len(sys.argv) > 2 and sys.argv[2][:1] == "@":
    folder = sys.argv.pop(2)[1:]
    shell, folder = folder[:1] == "@", folder.lstrip("@")
words = [a[1:] for a in sys.argv[2:]]
if data:
    tell(b"K", data.encode()[:200])
official_codex = bool(words) and words[0] == "/opt/kagiroi/codex/aarch64-unknown-linux-musl/bin/codex"
hello = official_codex and words[1:] == ["--guest-hello"] and "KAGIROI_CODEX_RUN_SHA256" in os.environ
if hello:
    words.pop()
interactive = official_codex and len(words) == 1
project = "/workspace/kagiroi"
cwd = project if official_codex and os.path.isdir(project) else None
# A program starts in the folder the terminal is in. A line of the terminal's
# own shell says at its end which one it left it in.
moved, basic = None, "/opt/kagiroi/pkg/commands/bin"
if not official_codex and "PATH" in os.environ:
    os.environ["PATH"] += ":" + basic
if folder is not None and not official_codex:
    if os.environ.get("HOME", "/root") == "/root":
        os.environ["HOME"] = "/home"
    cwd = folder
    if not os.path.isdir(cwd):
        cwd = "/home" if os.path.isdir("/home") else "/"
        if folder != "/home":
            tell(b"O", ("%s はもうありません。%s に戻りました\n" % (folder, cwd)).encode())
if shell:
    moved = os.pipe()
    os.environ["KAGIROI_FOLDER_FD"] = "%d" % moved[1]
    if not os.path.isdir(basic):
        tell(b"O", "基本の命令（ls など）がまだ入っていません。Mac で desktop を起動し直すと入ります\n".encode())
# What lies in a folder, and in the folders there, for Tab.
def lying(place):
    names, look = [], [""]
    for at in look[:]:
        look += [name for name in scan(place, at, names) if name[-1] == "/" and name[0] != "."][:40]
    for at in look[1:]:
        scan(place, at, names)
    return names
def scan(place, at, names):
    found = []
    try:
        with os.scandir(os.path.join(place, at)) as things:
            for thing in things:
                name = at + thing.name + "/" * thing.is_dir()
                if name.isprintable() and len(names) + len(found) < 800:
                    found.append(name)
    except OSError:
        pass
    found.sort()
    names += found
    return found
stage = None
try:
    if interactive:
        import fcntl, struct
        stage = "open /dev/ptmx"
        master = os.open("/dev/ptmx", os.O_RDWR | os.O_NOCTTY)
        stage = "unlock PTY"
        fcntl.ioctl(master, 0x40045431, bytes(4))
        stage = "open PTY peer"
        slave = fcntl.ioctl(master, 0x5441, os.O_RDWR | os.O_NOCTTY)
        stage = "size PTY"
        fcntl.ioctl(slave, 0x5414, struct.pack("HHHH", int(os.getenv("LINES",24)), int(os.getenv("COLUMNS",80)), 0, 0))
        os.environ["TERM"] = "xterm-256color"
        # Each runtime otherwise creates a worker per vCPU, including the
        # onboarding runtime. Leave threads available for input and rendering.
        os.environ["TOKIO_WORKER_THREADS"] = "1"
        # Keep the server with the foreground job and its network grant.
        # Older bundled versions (e.g. 0.137) reject --no-daemon.
        stage = "read Codex package version"
        import json
        root = os.path.dirname(os.path.dirname(words[0]))
        with open(root + "/codex-package.json", "rb") as info:
            version = json.load(info)["version"]
        if tuple(map(int, version.split(".")[:2])) >= (0, 159):
            words.append("--no-daemon")
        if hello:
            if cwd is None:
                raise ValueError("missing guest workspace")
            # Pin the helper to this wrapper. Do not load Python from the project.
            editor = ("import hashlib,sys;p='/opt/kagiroi/s2a-source/libraryOS/common/src/dawn_build/hello_tool.py';"
                      "s=open(p,'rb').read(16385);hashlib.sha256(s).hexdigest()=="
                      "'8c5aa156f229f9e98b4e7d5872ea29d3c2a03e812ff750f11f9209db969e616a' or sys.exit(78);"
                      "exec(compile(s,p,'exec'))")
            words.extend(["-c", 'mcp_servers.kagiroi_hello={command="/usr/bin/python3.11",args='
                          + json.dumps(["-I", "-S", "-B", "-c", editor]) +
                          ',cwd="/workspace/kagiroi",required=true,enabled_tools=["set_greeting"]}'])
        stage = None
        p = subprocess.Popen(words, cwd=cwd, stdin=slave, stdout=slave, stderr=slave)
        stage = "close PTY peer"
        os.close(slave)
    else:
        p = subprocess.Popen(words, cwd=cwd, stdin=-1, stdout=-1, stderr=-2, bufsize=0,
                             pass_fds=moved[1:] if moved else ())
except OSError as e:
    stage = stage or ("exec" if e.filename else "child creation")
    tell(b"E", ("%s: %s" % (stage, e.strerror or str(e))).encode()[:200])
    os._exit(127)
if ending:
    pass_on(ending)
tell(b"P", b"%d" % p.pid)
out, inp = (master, os.dup(master)) if interactive else (p.stdout.fileno(), p.stdin.fileno())
typed, eof, code, waits = b"", False, None, True
def ready(read, write, ms):
    global waits
    if waits:
        q = select.poll()
        for fd in read:
            q.register(fd, 1)
        for fd in write:
            q.register(fd, 4)
        try:
            return [fd for fd, _ in q.poll(ms)]
        except OSError:
            waits = False
    time.sleep(min(ms, 10) / 1000)
    try:
        got = select.select(read, write, [], 0)
        return got[0] + got[1]
    except OSError:
        return []
while True:
    if code is None:
        code = p.poll()
    if ending and code is None and time.monotonic() > end_by:
        pass_on(9)
    if code is not None:
        held = out is not None
        while out is not None and ready([out], [], 0):
            data = os.read(out, 32768)
            if not data:
                out, held = None, False
            else:
                tell(b"O", data)
        # What it had started was asked to end with it, and needs a moment.
        if held and time.monotonic() < gone_by:
            time.sleep(0.01)
            continue
        if moved:
            os.set_blocking(moved[0], False)
            try:
                left = os.read(moved[0], 4096).splitlines()
                if left and len(left[-1]) <= 512:
                    tell(b"F", left[-1])
                    some = b""
                    for name in lying(os.fsdecode(left[-1])):
                        name = name.encode() + b"\n"
                        if len(some) + len(name) > 512:
                            tell(b"N", some)
                            some = b""
                        some += name if len(name) <= 512 else b""
                    if some:
                        tell(b"N", some)
            except OSError:
                pass
        tell(b"X", b"%d %d" % (code, held))
        os._exit(code if code >= 0 else 128 - code)
    # Stop consuming the control socket when a slow reader fills the PTY.
    # Closing the origin still tears down the job via its process owner.
    want = ([s.fileno()] if len(typed) < 32768 else []) + ([out] if out is not None else [])
    got = ready(want, [inp] if typed and inp is not None else [], 20 if out is None else 200)
    if out in got:
        data = os.read(out, 32768)
        if data:
            tell(b"O", data)
        else:
            out = None
    if s.fileno() in got:
        data = s.recv(8192)
        if not data:
            p.kill()
            os._exit(129)
        frames += data
    while one := said():
        kind, body = one
        if kind == b"I":
            typed += body
        elif kind == b"W" and interactive and len(body) == 4:
            rows, cols = struct.unpack(">HH", body)
            fcntl.ioctl(master, 0x5414, struct.pack("HHHH", rows, cols, 0, 0))
            os.kill(p.pid, 28)
        elif kind == b"D":
            eof = True
        elif kind == b"S":
            pass_on(int(body))
        elif kind == b"Q":
            # Whether a process that asks is this program, or came of it.
            own = p.poll() is None and int(body) in [p.pid, *family(p.pid)]
            tell(b"V", b"%s %d" % (body, own))
    if inp is not None and (typed and inp in got or eof and not typed):
        try:
            if typed:
                n = os.write(inp, typed[:4096])
                typed = typed[n:]
        except OSError as error:
            if error.errno not in (errno.EINTR, errno.EAGAIN):
                tell(b"E", b"the child closed its input before accepting the remaining bytes")
                p.kill()
                os._exit(1)
        if eof and not typed:
            os.close(inp)
            inp = None
