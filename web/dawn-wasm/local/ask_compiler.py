"""Consult a running Qwen4 for one isolated compiler experiment."""
import json
from pathlib import Path
import runpy
import sys


def main():
    q = runpy.run_path(str(Path(__file__).with_name("kagiroi_qwen4.py")))
    if len(sys.argv) != 2 or sys.argv[1] not in q["ENGINES"]:
        raise SystemExit("choose an installed Qwen4 engine")
    data = sys.stdin.buffer.read(513)
    if not 0 < len(data) <= 512:
        raise SystemExit("invalid observation")
    try:
        answer, report = q["consult"](sys.argv[1], data)
    except (ValueError, OSError) as error:
        raise SystemExit("Qwen4 did not return a valid local proposal") from error
    print(json.dumps(dict(idea=json.loads(answer), receipt=report), separators=(",", ":")))


if __name__ == "__main__":
    main()
