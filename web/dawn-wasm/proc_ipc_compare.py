#!/usr/bin/env python3
"""Compare the process IPC launch records of the two targets (#101 PR 1).

The browser target writes one `kagiroi.proc_ipc_run.v1` record per step
(`scripts/dawn_web_browser_test.mjs` prints them under `proc_ipc`). The
AArch64 guest writes `kagiroi.initial_export.proc_ipc_window_diagnostic.v1`
(`xtask run --initial-export-hello-probe` with the process IPC workload).

Both describe the same exchange. This reduces each launch of each target to
what the exchange means and requires the two lists to be equal:

- the Kernel recorded the app's own notification,
- the parent adopted the reply to the registered request exactly once,
- the reply bytes,
- the exit status taken twice (the status, then "not there").

What a target does beyond that (the browser scenario delivers a notification
twice and replays one from an ended generation) is reported, not compared.
The result is a local development diagnostic, never acceptance evidence.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

WEB_SCHEMA = "kagiroi.proc_ipc_run.v1"
NATIVE_SCHEMA = "kagiroi.initial_export.proc_ipc_window_diagnostic.v1"
SCHEMA = "kagiroi.proc_ipc_comparison.v1"


class Mismatch(Exception):
    pass


def _web_launches(document: dict) -> tuple[list[dict], list[dict]]:
    runs = document.get("proc_ipc", {}).get("runs")
    if not isinstance(runs, list) or not runs:
        raise Mismatch("web: no proc_ipc runs")
    meaning, detail = [], []
    seen = set()
    for steps in runs:
        if not steps or any(step.get("schema") != WEB_SCHEMA for step in steps):
            raise Mismatch("web: not a kagiroi.proc_ipc_run.v1 run")
        last = steps[-1]
        identity = (last["pid"], last["request"])
        if any(step["pid"] != last["pid"] or step["request"] != last["request"] for step in steps):
            raise Mismatch("web: a run changed its process or its request")
        if identity[0] in {pid for pid, _ in seen} or identity[1] in {tag for _, tag in seen}:
            raise Mismatch("web: two runs share a process or a request")
        seen.add(identity)
        exit_record = last.get("exit") or {}
        if exit_record.get("reaped") is not True:
            raise Mismatch("web: exit status was not taken")
        meaning.append(
            {
                # Every accepted notification was taken up by the parent, and
                # at least one was: the app sends exactly one of its own.
                "notification_recorded_by_kernel": last["kernel_accepted"] >= 1
                and last["receiver_acknowledged"] == last["kernel_accepted"],
                "replies_adopted_by_parent": last["receiver_adopted"],
                "reply_hex": (last["reply"] or "").encode().hex(),
                "exit_status_taken_twice": [exit_record.get("code"), exit_record.get("reaped_again")],
            }
        )
        detail.append(
            {
                "pid": last["pid"],
                "pid_slot": last["slot"],
                "pid_generation": last["pid_generation"],
                "request": last["request"],
                "notifications_delivered": last["signals"],
                "kernel_accepted": last["kernel_accepted"],
                "kernel_refused": last["kernel_refused"],
            }
        )
    return meaning, detail


def _native_launches(document: dict) -> tuple[list[dict], list[dict]]:
    capture = document.get("capture", document)
    if capture.get("schema") != NATIVE_SCHEMA:
        raise Mismatch("native: not a proc_ipc window diagnostic")
    launches = capture.get("proc_ipc_launches")
    if not isinstance(launches, list) or not launches:
        raise Mismatch("native: no launches")
    meaning, detail = [], []
    for launch in launches:
        parent, child = launch["parent"], launch["child"]
        if parent.get("same_launch") is not True:
            raise Mismatch("native: the parent's record names another launch")
        if parent["reply_bytes"] > 8:
            raise Mismatch("native: the reply is longer than the record shows")
        meaning.append(
            {
                "notification_recorded_by_kernel": child["notification_recorded"] is True
                and parent["notifications_counted_by_kernel"] >= 1,
                "replies_adopted_by_parent": parent["replies_adopted"],
                "reply_hex": parent["reply_head_hex"],
                "exit_status_taken_twice": parent["exit_status_taken_twice"],
            }
        )
        detail.append(
            {
                "pid": launch["pid"],
                "pid_slot": launch["pid_slot"],
                "pid_generation": launch["pid_generation"],
                "request_tag": parent["request_tag"],
                "notifications_counted_by_kernel": parent["notifications_counted_by_kernel"],
            }
        )
    return meaning, detail


def compare(web: dict, native: dict) -> dict:
    web_meaning, web_detail = _web_launches(web)
    native_meaning, native_detail = _native_launches(native)
    launches = min(len(web_meaning), len(native_meaning))
    expected = {
        "notification_recorded_by_kernel": True,
        "replies_adopted_by_parent": 1,
    }
    rows = []
    for index in range(launches):
        left, right = web_meaning[index], native_meaning[index]
        rows.append(
            {
                "launch": index + 1,
                "web": left,
                "aarch64": right,
                "equal": left == right
                and all(left[key] == value for key, value in expected.items())
                and left["exit_status_taken_twice"][0] == 0
                and left["exit_status_taken_twice"][1] < 0,
            }
        )
    return {
        "schema": SCHEMA,
        "role": "diagnostic_fallback",
        "acceptance_eligible": False,
        "release_proof": False,
        "equal": len(web_meaning) == len(native_meaning) and all(row["equal"] for row in rows),
        "launches_compared": launches,
        "launches": rows,
        "not_compared": {
            "web": web_detail,
            "aarch64": native_detail,
            "note": "Process ids, request values and how many notifications each scenario "
            "delivers are the targets' own; the browser scenario repeats and replays "
            "notifications on purpose.",
        },
    }


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--web", required=True, type=Path, help="output of dawn_web_browser_test.mjs")
    parser.add_argument("--aarch64", required=True, type=Path, help="initial-export-capture.json")
    parser.add_argument("--out", type=Path)
    args = parser.parse_args(argv)
    try:
        result = compare(json.loads(args.web.read_text()), json.loads(args.aarch64.read_text()))
    except (Mismatch, KeyError, TypeError, ValueError) as error:
        print(f"PROC_IPC_COMPARISON_INVALID: {error}", file=sys.stderr)
        return 2
    text = json.dumps(result, indent=2, ensure_ascii=False) + "\n"
    if args.out:
        args.out.write_text(text)
    sys.stdout.write(text)
    return 0 if result["equal"] else 1


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
