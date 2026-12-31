# The first words of the keeper of the files (`files_keeper.py`), short enough
# for a start's arguments. It gives up everything but the person's files, meets
# the desktop, and runs the text it is handed there when that is the one the
# desktop named when it started this.
import _socket, ctypes, hashlib, sys, time
bits = int(sys.argv[2][1:])
give = [ctypes.c_long(n) for n in (674, 25, bits, 0, 0, 0, 0)]
# It answers with all that is given up now.
held = ctypes.CDLL(None).syscall(*give)
if held < 0 or bits & ~held:
    raise OSError("the system did not take the limits of this program")
def take(size):
    got = b""
    while len(got) < size:
        more = desk.recv(size - len(got))
        if not more:
            raise EOFError
        got += more
    return got
for _ in range(100):
    desk = _socket.socket(1, 1)
    desk.settimeout(20)
    try:
        desk.connect(sys.argv[1])
        code = take(int.from_bytes(take(4), "little"))
        break
    except (OSError, EOFError):
        desk.close()
        time.sleep(0.05)
else:
    sys.exit(1)
if hashlib.sha256(code).hexdigest() != sys.argv[3][1:]:
    sys.exit(2)
exec(compile(code, "files", "exec"))
