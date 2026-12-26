# Keeps a picture of the screen in the person's files. The desktop hands the
# picture over its socket (it knows this program by its process) and is told
# where it lies, or why it could not be kept.
import _socket, os, struct, sys, time, zlib
FOLDER = "/home/画面の写し"
def take(desk, size):
    got = bytearray(size)
    room = memoryview(got)
    while room:
        n = desk.recv_into(room)
        if not n:
            raise EOFError
        room = room[n:]
    return got
def meet():
    for _ in range(60):
        desk = _socket.socket(1, 1)
        desk.settimeout(20)
        try:
            desk.connect(sys.argv[1])
            return desk, struct.unpack("<4sII", take(desk, 12))
        except (OSError, EOFError):
            desk.close()
            time.sleep(0.1)
    sys.exit(1)
def part(kind, *data):
    code = zlib.crc32(kind)
    for piece in data:
        code = zlib.crc32(piece, code)
    return b"".join((struct.pack(">I", sum(map(len, data))), kind, *data, struct.pack(">I", code)))
def keep(desk, w, h, to):
    os.makedirs(FOLDER, exist_ok=True)
    half = FOLDER + "/.half"
    with open(half, "wb") as out:
        out.write(b"\x89PNG\r\n\x1a\n" + part(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)))
        press, left = zlib.compressobj(3), h
        while left:
            rows = min(left, 64)
            left -= rows
            seen = take(desk, w * 4 * rows)
            told = bytearray(w * 3 * rows)
            told[0::3], told[1::3], told[2::3] = seen[2::4], seen[1::4], seen[0::4]
            pressed = b"".join(press.compress(b"\0" + told[at:at + w * 3]) for at in range(0, len(told), w * 3))
            if not left:
                pressed += press.flush()
            if pressed:
                out.write(part(b"IDAT", pressed))
        out.write(part(b"IEND"))
        out.flush()
        os.fsync(out.fileno())
    name, more = FOLDER + "/" + to, 1
    while os.path.exists(name + ".png"):
        more += 1
        name = "%s/%s (%d)" % (FOLDER, to, more)
    os.rename(half, name + ".png")
    return name + ".png"
desk, (_, w, h) = meet()
now = time.gmtime(time.time() + 60 * int(sys.argv[2][1:]))
try:
    said = "=" + keep(desk, w, h, time.strftime("%Y-%m-%d %H.%M.%S", now))
except OSError as error:
    said = "!" + (error.strerror or str(error))
try:
    os.unlink(FOLDER + "/.half")
except OSError:
    pass
desk.sendall(said.encode())
desk.shutdown(1)
