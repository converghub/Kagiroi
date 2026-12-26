# Kagiroi term-vt check: the program `ansi vt` runs in the guest, as
# `run --tty` runs one. It writes control sequences in a fixed order, asks
# the terminal where its cursor is after each part, and says which answers
# were as expected. Then it redraws lines in place on the main screen, as a
# progress display does. What it draws is fixed sample data. Development
# diagnostic only: a screenshot of it is no live or release evidence.
import os, queue, sys, threading, time

OUT = sys.stdout.buffer
results = []


def w(*parts):
    for part in parts:
        OUT.write(part.encode() if isinstance(part, str) else part)
    OUT.flush()


# What the terminal answers is read by a thread of its own with plain
# blocking reads: waiting on the input with select or poll is not what is
# checked here.
INBOX = queue.Queue()


def reader():
    while True:
        chunk = os.read(0, 256)
        if not chunk:
            return
        INBOX.put(chunk)


threading.Thread(target=reader, daemon=True).start()


def answer(question, end, wait=3.0):
    w(question)
    got, until = b"", time.time() + wait
    while time.time() < until and end not in got:
        try:
            got += INBOX.get(timeout=0.05)
        except queue.Empty:
            pass
    return got


def key(wait):
    try:
        return INBOX.get(timeout=wait)
    except queue.Empty:
        return b""


def where(name, row, col):
    got = answer("\x1b[6n", b"R")
    want = ("\x1b[%d;%dR" % (row, col)).encode()
    results.append((name, got.endswith(want), got))


def at(row, col, *text):
    w("\x1b[%d;%dH" % (row, col), *text)


size = answer("\x1b[18t", b"t")
try:
    rows, cols = [int(n) for n in size.split(b"[8;")[1].rstrip(b"t").split(b";")]
except (IndexError, ValueError):
    rows, cols = 24, 80
results.append(("size", rows >= 22 and cols >= 64, size))

w("\x1b[?1049h\x1b[H\x1b[2J")
at(2, 3, "\x1b[1mKagiroi term-vt check\x1b[0m  確認用の固定の並び (sample data)")
at(4, 3, "16:  ")
for n in range(8):
    w("\x1b[4%dm  \x1b[10%dm  " % (n, n))
w("\x1b[0m  ")
for n in range(8):
    w("\x1b[3%dmA\x1b[9%dma" % (n, n))
w("\x1b[0m")
at(5, 3, "256: ")
for n in range(16, 232, 6):
    w("\x1b[48;5;%dm " % n)
w("\x1b[0m ")
for n in range(232, 256):
    w("\x1b[48;5;%dm " % n)
w("\x1b[0m")
at(6, 3, "24b: ")
for n in range(48):
    w("\x1b[48;2;%d;%d;%dm " % (n * 5, 255 - n * 5, 128))
w("\x1b[0m")
at(7, 3, "\x1b[1mbold\x1b[0m \x1b[2mdim\x1b[0m \x1b[4munder\x1b[0m \x1b[7mreverse\x1b[0m ",
   "\x1b[9mstrike\x1b[0m \x1b[38;5;255;48;5;0medge255\x1b[0m \x1b[38;5;256mno-color\x1b[0m")
at(8, 3, "全角: 日本語テキスト|")
where("wide", 8, 3 + 6 + 14 + 1)
at(9, 3, "結合: é ä |")
where("combining", 9, 3 + 6 + 5)
at(10, 3, "tab:\tA\tB\tC")
where("tab", 10, 26)
# A scroll region of four rows: six lines written into it keep the last
# four, and the row below it stays.
at(15, 3, "below the region")
w("\x1b[11;14r")
at(11, 3)
for n in range(1, 7):
    w("\x1b[2K\x1b[3Gregion line %d" % n, "\r\n" if n < 6 else "")
w("\x1b[r")
where("region", 1, 1)
# Insert and delete characters.
at(16, 3, "abcdef\x1b[4D\x1b[2@")
at(16, 3 + 10, "|")
at(17, 3, "abcdef\x1b[4D\x1b[1P")
where("delete", 17, 5)
# Wrapping at the right edge.
at(18, cols - 2, "WRAP!")
where("wrap", 19, 3)
w("\x1b[K")
# A sequence cut into parts across writes.
at(20, 3)
for part in (b"\x1b", b"[3", b"2;1", b"m", b"split\xe2\x9c", b"\x93", b"\x1b[0m"):
    w(part)
    time.sleep(0.01)
# What the terminal is, and a mode it knows.
da = answer("\x1b[c", b"c")
results.append(("da1", da.startswith(b"\x1b[?"), da))
rqm = answer("\x1b[?2026$p", b"y")
results.append(("decrqm", rqm == b"\x1b[?2026;2$y", rqm))
# A box over the whole screen in DEC's line-drawing characters.
w("\x1b(0")
at(1, 1, "l", "q" * (cols - 2), "k")
for r in range(2, rows):
    # The rows of the wrapping show its two halves at the edges.
    if r not in (18, 19):
        at(r, 1, "x")
        at(r, cols, "x")
at(rows, 1, "m", "q" * (cols - 2), "j")
w("\x1b(B")
passed = sum(1 for _, ok, _ in results if ok)
at(21, 3, "answers: %d/%d as expected  " % (passed, len(results)))
for name, ok, got in results:
    w("\x1b[%dm%s\x1b[0m " % (32 if ok else 31, name))
at(rows - 1, 3, "Press a key to go on (キーを押すと次へ)")
key(600)
w("\x1b[?1049l")
# On the main screen: a line rewritten in place, then three lines drawn
# again in place, as a progress display and an interactive list do.
w("inline redraw (sample data)\r\n")
for n in range(0, 101, 20):
    w("\rprogress %3d%% [%-10s]\x1b[K" % (n, "#" * (n // 10)))
    time.sleep(0.05)
w("\r\n")
for step in range(4):
    if step:
        w("\x1b[3A")
    for line in range(3):
        w("\x1b[2K\rtask %d: %s\r\n" % (line + 1, "done" if line < step else "waiting"))
    time.sleep(0.05)
w("term-vt check: %d/%d answers as expected\r\n" % (passed, len(results)))
for name, ok, got in results:
    if not ok:
        w("  %s: got %r\r\n" % (name, got))
sys.exit(0 if passed == len(results) else 1)
