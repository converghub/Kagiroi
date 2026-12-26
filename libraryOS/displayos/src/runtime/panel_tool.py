#!/usr/bin/python3.11 -ISB
"""kagiroi-panel: how to make a panel, to show one, and what came of it.

Only a program a person started with `run --panels` is listened to
(`runtime::panel_asks`). The desktop decides; this carries words.
"""
import json
import socket
import sys
import time

USE = """使い方:
  kagiroi-panel guide
      パネルの作り方を、短い文章で出します。初めてなら、ここから読みます。
  kagiroi-panel sources
      パネルに出せる値、定義の書き方、いまのパネルを JSON で出します。
  kagiroi-panel try <id> <定義> [--program <ファイル>]
      パネルを試しに出し、約 2 秒後の表示を JSON で返します。
      計算を使うなら WebAssembly のファイルも渡します。
  kagiroi-panel result [--wait <秒>]
      最後に出したパネルの表示と、画面の前の人の答えを JSON で返します。
      --wait を付けると、答えが出るまで、書いた秒数だけ待ちます。
残すか、捨てるか、直してもらうか、保存するかは、画面の前の人が決めます。
終了コード: 0 できた、1 断られた（理由を直す）、2 書き方、75 待ってからもう一度、77 許されていない
"""
ONLY = "頼めるのは、人が端末で run --panels を付けて始めたプログラムだけです"
CODES = {b"0": 0, b"1": 1, b"2": 75, b"3": 77}


def leave(code, text, out=None):
    out = (out or (sys.stderr if code else sys.stdout)).buffer
    out.write(text.encode("utf-8", "surrogateescape") + b"\n")
    out.flush()
    sys.exit(code)


def module(path):
    try:
        with open(path, "rb") as file:
            data = file.read(1 << 20)
    except OSError as error:
        leave(2, "%s を読めません: %s" % (path, error.strerror))
    if not data.startswith(b"\0asm"):
        try:
            data = bytes.fromhex(data.decode())
        except ValueError:
            leave(1, "%s は WebAssembly でも、その 16 進表記でもありません" % path)
    return data


def words(args):
    if args in (["guide"], ["sources"]):
        return args[0][:1].encode(), b"", b""
    file = b""
    if len(args) >= 2 and args[-2] == "--program":
        file, args = module(args[-1]), args[:-2]
    if len(args) != 3 or args[0] != "try":
        leave(2, USE.rstrip())
    return b"t", "\n".join(args[1:]).encode("utf-8", "surrogateescape"), file


def ask(kind, text, file, path="/run/user/0/kagi-run"):
    desktop = None

    def take(count):
        data = b""
        while len(data) < count:
            part = desktop.recv(min(count - len(data), 65536))
            if not part:
                raise ConnectionError
            data += part
        return data

    def heard():
        """None to go on, or the answer."""
        if take(1) == b"G":
            return None
        head = take(5)
        return CODES[head[:1]], take(int.from_bytes(head[1:], "big")).decode()

    try:
        for again in range(9, -1, -1):
            desktop = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            desktop.settimeout(3)
            try:
                desktop.connect(path)
                answer = heard()
                break
            except (BlockingIOError, ConnectionError):
                # It takes one at a time.
                desktop.close()
                if not again:
                    raise
                time.sleep(0.2)
        desktop.settimeout(6)
        if answer is None:
            head = min(len(text), 65535).to_bytes(2, "big") + len(file).to_bytes(4, "big")
            desktop.sendall(kind + head)
            answer = heard()
        if answer is None:
            desktop.sendall(text + file)
            answer = heard()
    except (TimeoutError, FileNotFoundError, ConnectionRefusedError):
        return 77, "デスクトップが応えません。" + ONLY
    except OSError:
        return 75, "デスクトップはいま応えられません。少し待ってから頼んでください。" + ONLY
    return answer


def result(until):
    """What became of the panel. Asks on while nothing is decided, as long as
    there is time left."""
    while True:
        code, text = ask(b"r", b"", b"")
        left = until - time.monotonic()
        waits = code == 75 or code == 0 and json.loads(text)["state"] == "on_trial"
        if not waits or left <= 0:
            return (75 if waits else code), text
        time.sleep(min(left, 2))


def main(args):
    if args[:1] == ["result"]:
        wait = args[2] if len(args) == 3 and args[1] == "--wait" else "0"
        if len(args) == 2 or len(args) > 3 or not wait.isdecimal():
            leave(2, USE.rstrip())
        code, text = result(time.monotonic() + int(wait))
        leave(code, text, sys.stdout if text[:1] == "{" else None)
    kind, text, file = words(args)
    code, said = ask(kind, text, file)
    if kind == b"t" and code == 0:
        # The values are there after the next sample.
        time.sleep(2)
        shown = result(0)[1]
        said += "\n" + shown if shown[:1] == "{" else ""
    leave(code, said)


if __name__ == "__main__":
    main(sys.argv[1:])
