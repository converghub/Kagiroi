"""Only one selected document reaches the offline x86-64 interpreter."""
import base64
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
MAX_BYTES = 1024 * 1024
PREVIEW = "プレビュー"
WIDTH, HEIGHT = 664, 302
VIEWS = {"本文": "--text", PREVIEW: None, "Markdown": "--markdown", "リンク": "--links", "読み上げ構造": "--a11y"}
LAYOUT = "kagiroi:layout"


def toggle_example(value, view, saved):
    """A round trip to the CSS example preserves even unsubmitted text."""
    if value == LAYOUT:
        return (*saved, ("", "本文"))
    return LAYOUT, PREVIEW, (value, view)


def document(value):
    """An empty field opens the packaged example. No URL or link is followed."""
    value = value.strip()
    if value == LAYOUT:
        title = "CSS 見本"
        data = (HERE / "layout.html").read_bytes()
    elif value.startswith("<"):
        data = value.encode("utf-8")
        title = "入力した HTML"
    else:
        path = HERE / "example.html"
        title = "見本"
        if value:
            if "://" in value:
                raise ValueError("オフライン専用です。保存した HTML のパスを入力してください。")
            path = Path(value)
            if (not path.is_absolute() or ".." in path.parts or len(path.parts) < 3
                    or path.parts[1] not in ("home", "workspace")
                    or path.suffix.lower() not in (".html", ".htm")):
                raise ValueError("/home または /workspace 内の .html か .htm を指定してください。")
            if path.resolve(strict=True) != path:
                raise ValueError("リンクを含まないファイルの場所を入力してください。")
            title = path.name
        fd = os.open(path, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW)
        with os.fdopen(fd, "rb") as source:
            if not stat.S_ISREG(os.fstat(fd).st_mode):
                raise ValueError("通常の HTML ファイルを選んでください。")
            data = source.read(MAX_BYTES + 1)
    if not data:
        raise ValueError("HTML が空です。")
    if len(data) > MAX_BYTES:
        raise ValueError("1 MiB 以内の HTML を選んでください。")
    return title, data


def screenshot(raw):
    try:
        answer = json.loads(raw)
        item, = answer["result"]["content"]
        if (answer["jsonrpc"] != "2.0" or answer["id"] != 1 or answer["result"].get("isError")
                or item["type"] != "image" or item["mimeType"] != "image/png"):
            raise ValueError
        png = base64.b64decode(item["data"], validate=True)
        if (not png.startswith(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")
                or int.from_bytes(png[16:20], "big") != WIDTH
                or int.from_bytes(png[20:24], "big") != HEIGHT):
            raise ValueError
        return png
    except (ValueError, TypeError, KeyError, RecursionError):
        raise ValueError("プレビューを生成できません。本文を選んでください。") from None


def extract(data, view):
    # kapp maps this temporary copy to /input/page.html. Neither the guest
    # file name nor command options come from the document.
    with tempfile.TemporaryDirectory(dir=Path.home()) as stage:
        page = Path(stage) / "page.html"
        page.write_bytes(data)
        command = [HERE / "kapp", HERE / "assemblium.x64", "--file", page]
        url = "file:///input/page.html"
        if view == PREVIEW:
            # One fixed request over private stdin, no listener or remote client.
            args = {"url": url, "width": WIDTH, "height": HEIGHT}
            request = {"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                       "params": {"name": "assemblium_screenshot", "arguments": args}}
            command.extend(["--", "--mcp", "--block-assets", "--width", str(WIDTH), "--height", str(HEIGHT)])
            stream = (json.dumps(request) + "\n").encode()
        else:
            command.extend(["--no-input", "--", "--headless", "--block-assets", VIEWS[view], url])
            stream = b""
        result = subprocess.run(command, input=stream, capture_output=True, timeout=15, close_fds=True)
    if result.stderr:
        print(result.stderr.decode(errors="replace").strip(), file=sys.stderr, flush=True)
    if result.returncode:
        raise ValueError("文書を処理できませんでした。内容や長さを確認してください。")
    if view == PREVIEW:
        return screenshot(result.stdout)
    text = result.stdout.decode("utf-8", errors="replace").replace("\0", "�").strip()
    return text or {"リンク": "リンクはありません。", "読み上げ構造": "読み上げ用の項目はありません。"}.get(
        view, "表示できる本文はありません。")


def render(value, view):
    try:
        title, data = document(value)
        return title, extract(data, view), len(data)
    except subprocess.TimeoutExpired:
        return "時間切れ", "15 秒以内に処理できませんでした。", 0
    except ValueError as error:
        return "開けません", str(error), 0
    except OSError as error:
        print(f"Assemblium: {error}", file=sys.stderr, flush=True)
        return "開けません", "ファイルの場所と読み取り権限を確認してください。", 0
