#!/usr/bin/env python3
"""Offline consultation for Kagiroi's DisplayOS quest, using an installed
llama-completion and a local, trusted, Qwen-compatible GGUF. No installation,
account, server or network access is needed by this script.
Run from its download folder with Python 3.10 or later:
  python3 -I -S kagiroi-advice.py --model "/path/to/your/model.gguf"
Paste the one-line consultation ticket when asked. Paste the resulting
KGA1 reply into the same city. Only the city can test and approve the plan.

With --tool, type a single plain-language arithmetic request into this
terminal. It prints a draft formula, not code. Check the formula and try
your own examples in Dawn before approving. This mode needs no city data.
"""
import argparse
from decimal import Decimal
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory
import time
import unicodedata


def fields(items):
    if len(items) != len(dict(items)):
        raise ValueError("duplicate field")
    return dict(items)


def observation(raw):
    data = json.loads(raw, object_pairs_hook=fields)
    if (type(data) is not dict or set(data) != {"before", "bytes", "samples", "unchanged", "region", "learned"}
            or type(data["before"]) not in (float, int)
            or not 0 < data["before"] <= 60_000
            or any(type(data[k]) is not int for k in data if k != "before")
            or not 1 <= data["bytes"] <= 16_777_216
            or not 1 <= data["samples"] <= 4096
            or not 0 <= data["region"] <= data["samples"]
            or not 0 <= data["unchanged"] <= data["samples"]
            or not 0 <= data["learned"] <= 3):
        raise ValueError("invalid observation")
    return json.dumps(data, allow_nan=False).encode()


def designer_prompt(payload, reply):
    handoff = json.loads(reply, object_pairs_hook=fields)
    if (type(handoff) is not dict or set(handoff) != {"finding", "investigation"}
            or handoff["finding"] not in ("repeated", "localized", "background")
            or type(handoff["investigation"]) is not str or len(handoff["investigation"]) > 161):
        raise ValueError("invalid observation handoff")
    # Pass no model prose to the next model. Even the prompt's field names
    # are local constants, supplied numbers have passed observation().
    facts = json.loads(observation(payload))
    facts["finding"] = handoff["finding"]
    prompt = ("<|im_start|>system\nYou are Kohaku, a display engineer. Return one digit only. "
              "Choose a DisplayOS experiment using Shio's diagnosis and the local history. "
              "1 caches the background but sends full frames. 2 redraws dirty rectangles and sends full frames. "
              "3 also sends only changed rectangles and skips identical frames. "
              "learned gives the best policy estimated from this resident's previous local measurements, "
              "or 0 for no prior observations. Prefer a successful learned policy when applicable. "
              "bytes is the cost of a whole frame. No commands or prose.<|im_end|>\n"
              "<|im_start|>user\n" + json.dumps(facts, sort_keys=True, allow_nan=False) +
              "<|im_end|>\n<|im_start|>assistant\n<think>\n\n</think>\n\n")
    return prompt, handoff, facts["learned"]


def complete(model, prompt, grammar, tokens):
    runner, path, stamp = model
    if model_stamp(path) != stamp:
        raise ValueError("model changed")
    with TemporaryDirectory(prefix="kagiroi-designer-") as directory:
        brief = Path(directory) / "observation.txt"
        brief.write_text(prompt, encoding="utf-8")
        output = subprocess.run(
            [runner, "--offline", "--no-conversation", "--no-display-prompt", "--no-perf",
             "--no-warmup", "--no-escape", "--simple-io", "--color", "off", "-m", str(path), "-f", str(brief),
             "--ctx-size", "1024", "--temp", "0", "--grammar", grammar, "-n", str(tokens)],
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=65,
            check=True, cwd=directory, env={"PATH": "/usr/bin:/bin", "HOME": directory})
    if model_stamp(path) != stamp:
        raise ValueError("model changed")
    return output.stdout


def predict(model, prompt):
    answer = complete(model, prompt, "root ::= [123]", 1).strip()
    if answer not in (b"1", b"2", b"3"):
        raise ValueError("invalid designer response")
    return int(answer)


def design(model, payload, reply):
    prompt, handoff, learned = designer_prompt(payload, reply)
    return json.dumps({**handoff, "received": handoff["finding"], "plan": predict(model, prompt),
                       "learned": learned, "designer": "llama.cpp"}).encode()


def model_stamp(path):
    item = path.stat()
    if (not path.is_file() or path.resolve() != path or path.suffix.lower() != ".gguf"
            or item.st_size < 64):
        raise ValueError("expected a local GGUF file")
    with path.open("rb") as stream:
        if stream.read(4) != b"GGUF":
            raise ValueError("invalid GGUF header")
    return item.st_dev, item.st_ino, item.st_size, item.st_mtime_ns


def local_model(path):
    runner = shutil.which("llama-completion")
    if not runner or not Path(runner).is_absolute() or not path.is_absolute():
        raise ValueError("select an installed llama-completion and an absolute model path")
    model = path.resolve(strict=True)
    return str(Path(runner).resolve(strict=True)), model, model_stamp(model)


def request(raw, now):
    if not 0 < len(raw) <= 512 or not raw.isascii():
        raise ValueError("invalid consultation size")
    data = json.loads(raw, object_pairs_hook=fields)
    if (type(data) is not dict or set(data) != {"schema", "id", "expires", "input"}
            or data["schema"] != "kagiroi.display.v1"
            or type(data["id"]) is not str
            or not re.fullmatch(r"[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}", data["id"])
            or type(data["expires"]) is not int or not now < data["expires"] <= now + 900):
        raise ValueError("expired or invalid ticket")
    payload = observation(json.dumps(data["input"], allow_nan=False))
    return hashlib.sha256(raw).hexdigest(), payload, data["expires"]


def consult(model, raw):
    digest, payload, expires = request(raw, int(time.time()))
    # Nothing supplied by the browser selects files, a model, or instructions.
    # First diagnose the replay, then pass only a bounded label to the designer.
    prompt = ("<|im_start|>system\nYou are Shio. Diagnose redundant display work. "
              "Reply with one digit only. 1 for repeated identical frames, 2 for localized changes, "
              "3 for costly background redraw. No commands or prose.<|im_end|>\n"
              "<|im_start|>user\n" + payload.decode("ascii") +
              "<|im_end|>\n<|im_start|>assistant\n<think>\n\n</think>\n\n")
    finding = ("repeated", "localized", "background")[predict(model, prompt) - 1]
    handoff = json.dumps({"finding": finding, "investigation": ""})
    result = json.loads(design(model, payload, handoff))
    if not expires - 900 <= int(time.time()) < expires:
        raise ValueError("ticket expired during inference")
    return f"KGA1-{digest}-{finding}-{result['plan']}"


# Neither language accepts statements, functions, control flow or file
# access. Even a syntactically valid answer remains an unapproved draft.
FORMULA = r"""
root ::= name "=" term (op term)* "\n#"
op ::= [*/+-]
term ::= value | "(" value (op value)+ ")"
value ::= name
name ::= [あ-んア-ン一-龥a-zA-Z] [あ-んア-ンー一-龥a-zA-Z0-9]{0,11}
""".strip()
LABEL = r"[あ-んア-ン一-龥a-zA-Z][あ-んア-ンー一-龥a-zA-Z0-9]{0,11}"
NUMBER = r"(?:0|[1-9][0-9]{0,8})(?:\.[0-9]{1,6})?"


def formula(text):
    title, eq, rhs = text.partition("=")
    if (not eq or len(text) > 144 or not re.fullmatch(LABEL, title)
            or title.startswith(("更新の", "更新で"))
            or re.search(r"https?|送信|削除|ファイル|接続|ダウンロード|パスワード|アップロード|実行|読み込|書き込", text, re.I)):
        raise ValueError("invalid calculation")
    tokens = re.findall(r"[^()+*/-]+|[()+*/-]", rhs)
    names = set()
    need, depth, ops = True, 0, 0
    for token in tokens:
        if token == "(" and need and not depth:
            depth = 1
        elif token == ")" and not need and depth:
            depth = 0
        elif need and re.fullmatch(NUMBER, token):
            need = False
        elif need and re.fullmatch(LABEL, token):
            names.add(token)
            need = False
        elif not need and token in ("+", "-", "*", "/"):
            ops += 1
            need = True
        else:
            raise ValueError("invalid expression")
    if need or depth or not 1 <= len(names) <= 8 or not 1 <= ops <= 15 or len(tokens) > 61:
        raise ValueError("incomplete expression")
    return text


def tool_constants(request):
    # Never interpolate a raw request into GBNF. Only allow decimal
    # literals the owner supplied and simple conversions of percentages.
    constants = set()
    for match in re.finditer(r"[0-9][0-9.]*%?", request):
        digits = match[0].removesuffix("%")
        if not re.fullmatch(NUMBER, digits):
            raise ValueError("unsupported number")
        constants.add(digits)
        if match[0].endswith("%"):
            constants.update(("1", "100"))
            ratio = Decimal(digits) / 100
            for value in (ratio, 1 + ratio, 1 - ratio):
                token = f"{value:.8f}".rstrip("0").rstrip(".")
                if re.fullmatch(NUMBER, token):
                    constants.add(token)
    if len(constants) > 24:
        raise ValueError("too many numbers")
    return constants


def draft_tool(model, line):
    request = unicodedata.normalize("NFKC", line.decode("utf-8")).strip(" ")
    if not 1 <= len(request) <= 144 or not request.isprintable() or any(c in request for c in "<>|"):
        raise ValueError("invalid request")
    prompt = ("<|im_start|>system\n日本語で頼まれた計算を、短い名前=算術式 の1行で表す。"
              "入力の項目名は依頼にある短い日本語をそのまま使う。数値を勝手に決めない。"
              "単位や空白を書かない。演算子は + - * / のみ。掛け算には必ず * を書く。"
              "例　単価と個数から代金を求めたい → 代金=単価*個数。"
              "例　移動距離を時間で割った速さ → 速さ=移動距離/時間。"
              "説明は不要。<|im_end|>\n<|im_start|>user\n" + request +
              "<|im_end|>\n<|im_start|>assistant\n<think>\n\n</think>\n\n")
    constants = tool_constants(request)
    grammar = FORMULA
    if constants:
        grammar = grammar.replace("value ::= name", "value ::= name | number")
        grammar += "\nnumber ::= " + " | ".join(json.dumps(s) for s in sorted(constants))
    # A CLI can append newlines at a token-limit cutoff, so require
    # a distinct terminator before any optional EOG marker.
    raw = complete(model, prompt, grammar, 96).decode("utf-8")
    line, end, tail = raw.partition("\n#")
    if not end or tail.strip() not in ("", "[end of text]"):
        raise ValueError("incomplete result")
    result = formula(line)
    for item in re.split(r"[()+*/-]", result.partition("=")[2]):
        if re.fullmatch(NUMBER, item) and item not in constants:
            raise ValueError("unexpected number")
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--model", type=Path, required=True, help="Absolute path to a local GGUF")
    parser.add_argument("--tool", action="store_true", help="Draft one arithmetic expression from a local request")
    args = parser.parse_args()
    os.umask(0o077)
    try:
        model = local_model(args.model)
        if args.tool:
            if sys.stdin.isatty():
                print("作りたい計算アプリを1行で頼んでください。入力欄の名前も書くと伝わります。", file=sys.stderr)
            line = sys.stdin.buffer.readline(579)
            if len(line) > 578:
                raise ValueError("request too long")
            print(draft_tool(model, line.rstrip(b"\r\n")))
            return
        if sys.stdin.isatty():
            print("街の相談票を1行で貼り付けてください。", file=sys.stderr)
        line = sys.stdin.buffer.readline(515)
        if len(line) > 514:
            raise ValueError("ticket too large")
        print(consult(model, line.rstrip(b"\r\n")))
    except (OSError, ValueError, RecursionError, subprocess.SubprocessError):
        if args.tool:
            parser.exit(1, "式を作れませんでした。依頼を短くし、手元のモデルと llama-completion を確認してください。\n")
        parser.exit(1, "相談を完了できませんでした。相談票の有効期限、llama-completion、GGUF を確認してください。\n")


if __name__ == "__main__":
    main()
