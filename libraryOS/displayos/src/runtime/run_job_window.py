# Runs `words`, a program with a window of its own, and ends as it ended. It has
# no terminal: what it writes of errors goes on to the console, and the last
# line of that to the desktop when the program fell, as the reason why.
import _socket, select
def tell(line, kind=b"E"):
    try:
        desk = _socket.socket(1, 1)
        desk.settimeout(1)
        desk.connect("@SOCKET@")
        line = line[:120].encode()
        desk.sendall(kind + len(line).to_bytes(2, "big") + line)
        desk.recv(1) # until the desktop has it: it knows this program by its process
    except OSError:
        pass
if data:
    tell(data, b"K")
try:
    p = subprocess.Popen(words, stdin=-3, stderr=-1)
except OSError as error:
    tell("%s: %s" % (words[0], error.strerror))
    os._exit(127)
if ending:
    pass_on(ending)
errors, last, more, waits = p.stderr.fileno(), b"", True, select.poll()
waits.register(errors, 1)
def hear(ms):
    global last, more
    try:
        if not waits.poll(ms):
            return False
    except OSError:
        if not ms:
            return False
    data = os.read(errors, 4096)
    last, more = (last + data)[-2048:], bool(data)
    try:
        os.write(2, data)
    except OSError:
        pass
    return more
while p.poll() is None:
    if more:
        hear(500)
    else:
        time.sleep(0.5)
    if ending and time.monotonic() > end_by:
        pass_on(9)
code = p.returncode
# What it started may still hold its output: only what is there now is read.
for _ in range(16):
    if not more or not hear(0):
        break
last = [line.strip() for line in last.decode("utf-8", "replace").splitlines() if line.strip()]
if code and last:
    tell(last[-1])
os._exit(code if code >= 0 else 128 - code)
