"""Repeat one exact external invocation on independent offline guests.

No reference answer, status, or control output travels to Kagiroi. Bind
success to a specific binary, inputs, image and observations.
"""

import json
import re
import shutil
from pathlib import Path

import reference
from evolution import experiment, external, linux, single
from evolution.image import DIAGNOSTIC, check, equal, file_sha, read_json, write_json
from probe import digest, encode

NSEC = 1_000_000_000
DRIVER = Path(__file__).with_name("comparison_linux.py")


def successful(result):
    if not isinstance(result, dict) or set(result) != {"exit", "stdout", "stderr"}:
        return False
    if type(result["exit"]) is not int or result["exit"] != 0:
        return False
    for channel in ("stdout", "stderr"):
        data = result[channel]
        if (not isinstance(data, dict) or set(data) != {"length", "sha256", "truncated"}
                or data["truncated"] is not False or type(data["length"]) is not int
                or not 0 <= data["length"] <= single.LIMIT or type(data["sha256"]) is not str
                or not re.fullmatch("[0-9a-f]{64}", data["sha256"])
                or ((data["length"] == 0) != (data["sha256"] == digest(b"")))):
            return False
    return result["stdout"]["length"] > 0


def measure(lines, fixed, actual):
    check(len(lines) == 1 and lines[0].startswith("CASE "), "missing or repeated control")
    value = json.loads(lines[0][5:])
    check(lines[0][5:] == encode(value).decode("ascii"), "noncanonical Linux measurement")
    equal(value, {"trial": experiment.identity(fixed), "timing": value["timing"],
                  "result": value["result"]}, "wrong control case")
    epoch = fixed["second"]
    same = True
    for item in (actual, value):
        interval = single.timing(item["timing"])
        check(interval["start"] // NSEC == epoch, "wrong reference second")
        same &= interval["finish"] // NSEC == epoch
    matched = (successful(value["result"]) and successful(actual["result"])
               and encode(value["result"]) == encode(actual["result"]))
    return {"linux": value, "matched": matched, "same_second": same}


def manifest(path):
    files = {}
    for p in path.rglob("*"):
        check(not p.is_symlink(), "linked control input")
        files[p.relative_to(path).as_posix()] = None if p.is_dir() else file_sha(p)
    return files


def control(work, cfg, actual, cache, verify):
    directory = work / "control"
    payload = directory / "payload"
    data = {"role": "single-reference", "cases": cfg["cases"], "providers": cfg["providers"],
            "data": cfg.get("data"), "second": actual["timing"]["start"] // NSEC,
            "nonce": cfg["run"], "init": digest(reference.INIT)}
    if "tools" in cfg:
        data["tools"] = cfg["tools"]
    if cfg.get("fallback") is True:
        data["fallback"] = True
    check(set(data["cases"][0]) == {"args", "command", "sha256", "stdin_b64"},
          "unexpected input to reference")
    expected = manifest(work / "payload")
    expected.update({"trial.json": digest(encode(data)), "guest.py": file_sha(DRIVER)})
    if not verify:
        directory.mkdir(mode=0o700)
        shutil.copytree(work / "payload", payload)
        shutil.copyfile(DRIVER, payload / "guest.py")
        (payload / "trial.json").write_bytes(encode(data))
    equal(manifest(payload), expected, "changed reference dependencies")
    if verify:
        linux.verify_inputs(directory)
        lines = linux.lines_from(directory)
    else:
        lines = linux.boot(directory, cache)
    pair = measure(lines, data, actual)
    pins = read_json(directory / "linux/inputs.json")
    equal(pins["rootfs_sha256"], actual["prerequisites"]["rootfs"]["sha256"], "different rootfs")
    return {**pair, "reference": pins, "serial": file_sha(directory / "linux/serial.log")}


def verdict(pairs):
    check(len(pairs) == 2, "two independent pairs required")
    a, b = pairs
    check(a["nonce"] != b["nonce"] and a["kagiroi"]["trial"] != b["kagiroi"]["trial"]
          and a["kagiroi"]["run_witness"] != b["kagiroi"]["run_witness"]
          and a["linux"]["trial"] != b["linux"]["trial"], "reused run")
    equal(a["invocation"], b["invocation"], "different inputs for the repeat")
    equal(a["kagiroi"]["prerequisites"], b["kagiroi"]["prerequisites"],
          "changed prerequisites between executions")
    stable = encode(a["kagiroi"]["result"]) == encode(b["kagiroi"]["result"])
    matched = stable and all(p["matched"] for p in pairs)
    same = all(p["same_second"] for p in pairs)
    return {"stable": stable, "matched": matched, "same_second": same, "strict": matched and same}


def run(args, work, boot, frozen):
    if not args.verify_only:
        work.mkdir(mode=0o700, parents=True)
    pairs = []
    for i in range(2):
        directory = work / ("run-" + str(i))
        actual = external.run(args, directory, boot, frozen)
        report = directory / "report.json"
        if not args.verify_only:
            write_json(report, actual)
        equal(read_json(report), actual, "changed external execution")
        cfg = read_json(directory / "payload/trial.json")
        equal(experiment.identity(cfg), actual["trial"], "changed invocation")
        nonce = cfg.pop("run")
        check(type(nonce) is str and re.fullmatch("[a-f0-9]{64}", nonce), "invalid run nonce")
        invocation = experiment.identity(cfg)
        cfg["run"] = nonce
        test = control(directory, cfg, actual, args.cache, args.verify_only)
        pairs.append({**test, "invocation": invocation, "nonce": nonce, "kagiroi": actual})
    return {**DIAGNOSTIC, "schema": "kagiroi.abi_comparison.v1", "scope": "invocation",
            "boot_image": boot, "learned": experiment.identity(frozen), "pairs": pairs,
            **verdict(pairs)}
