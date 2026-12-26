# SPDX-License-Identifier: Apache-2.0
"""Offline desktop diagnostic for the pinned Windows Chrome builds.

Run measure on Windows with native Python or on Dawn with Linux Python. --platform
and --machine are operator declarations. Use the same machine ID only for the
same hardware, RAM, power settings and load. Browser switches alone cannot
ensure network isolation. Kagiroi measurement requires Windows process and
browser support still under development. compare never launches Chrome.
"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import statistics
import subprocess
import sys
import tempfile
import time
import uuid

# Windows Enterprise ARM64 and Chrome for Testing win64, respectively.
BUILDS = (
    {"pe_arch": "arm64", "version": "159.0.8154.108",
     "chrome_elf.dll": "1ced7f93d169ccfb84b815ea457bc5c250512b51e55209eb28bfaac926ff5e88",
     "chrome.exe": "7f3d3e85bd77374409140990e581c3a78858e84c432c15ceb5d041adca3af6f8",
     "chrome.dll": "ac25d0d599edc8edbc954bc486802edb52b4631a9e589eba672fb15c645a5e48"},
    {"pe_arch": "x86_64", "version": "159.0.8154.107",
     "chrome_elf.dll": "6749f569f86aed6fc8c8041c52fedfe0f64cc996cb9a140be31f77126d8c6171",
     "chrome.exe": "0cdd53152248d7fab50a9f0135ccb0b676a8d97570f8f870c3d4b523afa756d4",
     "chrome.dll": "94f8accbf96e39b46a1a974deeeee87aa11a7abd0c483d9397fa831c7e82ab30"},
)
GUEST_CHROME = Path("/opt/kagiroi/windows-arm64/chrome.exe")
LOADER = Path("/usr/lib/wine/wine64-pie")
LOADER_HASH = "d1267a3cc0810c62730e2557033fd7ae906ba2e23f806b00881e428802b02eda"
DIAGNOSTIC = {"role": "diagnostic_fallback", "acceptance_eligible": False, "release_proof": False}
COUNT = 5
TIMEOUT = 60
FLAGS = (
    "--headless", "--dump-dom", "--no-first-run", "--no-default-browser-check",
    "--disable-sync", "--disable-background-networking", "--host-resolver-rules=MAP * ~NOTFOUND",
)
PAGE = """<!DOCTYPE html><html><head><title>Local DOM</title></head><body><script>
document.addEventListener("DOMContentLoaded", () => {
  const start = performance.now();
  const list = document.createElement("div");
  document.body.append(list);
  let sum = 0;
  for (let n = 0; n < 16; n++) {
    list.replaceChildren();
    for (let i = 0; i < 512; i++) {
      const row = document.createElement("div");
      row.style.height = "2px";
      row.textContent = String(n * 512 + i);
      list.append(row);
    }
    sum += list.offsetHeight + Number(list.lastChild.textContent);
  }
  const end = performance.now();
  document.body.textContent = [location.hash.slice(1), sum, Math.round(performance.timeOrigin * 1000),
                               Math.round(start * 1000),
                               Math.round((end - start) * 1000)].join("/");
});
</script></body></html>"""
WORKLOAD = hashlib.sha256("\n".join((*FLAGS, PAGE)).encode()).hexdigest()
CHECKSUM = sum(1024 + (i + 1) * 512 - 1 for i in range(16))
DUMP = re.compile(
    r"<!DOCTYPE html>\s*<html><head><title>Local DOM</title></head><body>"
    rf"([0-9a-f]{{32}})/{CHECKSUM}/([0-9]{{16}})/([0-9]{{1,8}})/([0-9]{{1,8}})</body></html>\s*"
)


def file_hash(path):
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def check_bundle(chrome):
    if chrome.name.lower() != "chrome.exe" or str(chrome).startswith("\\\\"):
        raise ValueError("expected a local chrome.exe")
    digest = file_hash(chrome)
    build = next((b for b in BUILDS if b["chrome.exe"] == digest), None)
    if not build:
        raise ValueError("unexpected chrome.exe SHA-256")
    for name in ("chrome.dll", "chrome_elf.dll"):
        dlls = [d / name for d in (chrome.parent, chrome.parent / build["version"])
                if (d / name).is_file()]
        if len(dlls) != 1 or file_hash(dlls[0]) != build[name]:
            raise ValueError(f"missing, ambiguous or unexpected {name}")
    return build


def timings(sample, seen, expected=None):
    if type(sample) is not dict or set(sample) != {"process_us", "launch_epoch_us", "dump"}:
        raise ValueError("invalid sample")
    elapsed = sample["process_us"]
    if type(elapsed) is not int or not 0 < elapsed < TIMEOUT * 1_000_000:
        raise ValueError("invalid process time or timeout")
    if type(sample["dump"]) is not str or len(sample["dump"]) > 4096:
        raise ValueError("invalid Chrome output")
    if not (match := DUMP.fullmatch(sample["dump"])):
        raise ValueError("missing, invalid or multiple DOM results")
    launch = sample["launch_epoch_us"]
    if type(launch) is not int:
        raise ValueError("invalid launch timestamp")
    token, origin, dom, work = match.groups()
    if token in seen or (expected is not None and token != expected):
        raise ValueError("stale or replayed DOM result")
    # Align the page timeline to launch using the shared epoch. The independent
    # monotonic process timer includes DOM serialization and shutdown as well.
    startup = int(origin) - launch
    if min(startup, int(dom), int(work)) <= 0 or startup + int(dom) + int(work) > elapsed:
        raise ValueError("invalid page timing")
    seen.add(token)
    return startup + int(dom), int(work), elapsed


def measure(chrome, system, machine):
    guest = system == "kagiroi"
    if sys.platform != ("linux" if guest else "win32"):
        raise ValueError("use native Windows Python or the offline Dawn ARM64 desktop, respectively")
    if str(chrome).startswith("\\\\") or not machine.strip():
        raise ValueError("expected a local path and a machine identifier")
    chrome = chrome.resolve(strict=True)
    build = check_bundle(chrome)
    if guest and (chrome != GUEST_CHROME or build["pe_arch"] != "arm64" or file_hash(LOADER) != LOADER_HASH):
        raise ValueError("expected Dawn ARM64 Chrome and the pinned Wine loader")
    arch = platform.machine().lower()
    arch = {"amd64": "x86_64", "aarch64": "arm64"}.get(arch, arch)
    if arch != build["pe_arch"]:
        raise ValueError("native CPU and Chrome architecture differ")
    samples = []
    report = {
        **DIAGNOSTIC, "build": build, "schema": "windows.chrome.bench.v1",
        "loader": LOADER_HASH if guest else "windows", "platform": system, "machine": machine, "cpu_arch": arch,
        "cpus": os.cpu_count(), "workload": WORKLOAD, "samples": samples,
    }
    seen = set()
    for _ in range(COUNT):
        with tempfile.TemporaryDirectory() as directory, tempfile.TemporaryFile() as stdout:
            root = Path(directory)
            page = root / "local.html"
            page.write_bytes(PAGE.encode())
            token = uuid.uuid4().hex
            # The Wine prefix is prepared outside this test. Each run has its
            # own Chrome profile and page. Paths are on Wine's default Z: drive.
            browser = [str(chrome)]
            options = {}
            profile, uri = str(root / "profile"), page.as_uri()
            if guest:
                browser = [str(LOADER), "Z:" + str(chrome).replace("/", chr(92))]
                profile = "Z:" + profile.replace("/", chr(92))
                uri = "file:///Z:" + uri.removeprefix("file://")
                options["env"] = dict(os.environ, WINELOADER=str(LOADER),
                                      WINESERVER="/usr/lib/wine/wineserver64",
                                      WINEPREFIX="/tmp/kagiroi-win-chrome", KAGIROI_WSK_HEADLESS="1",
                                      WINEDLLOVERRIDES="winepulse.drv=")
            args = [*browser, *FLAGS, f"--user-data-dir={profile}", uri + "#" + token]
            launch = time.time_ns() // 1000
            start = time.perf_counter_ns()
            result = subprocess.run(args, cwd=root, stdin=subprocess.DEVNULL, stdout=stdout,
                                    stderr=None, timeout=TIMEOUT, **options)
            elapsed = (time.perf_counter_ns() - start) // 1000
            if result.returncode:
                raise ValueError(f"browser launch exited with status {result.returncode}")
            stdout.seek(0)
            sample = {"process_us": elapsed, "launch_epoch_us": launch,
                      "dump": stdout.read(4097).decode("ascii")}
            timings(sample, seen, token)
            samples.append(sample)
    if check_bundle(chrome) != build or (guest and file_hash(LOADER) != LOADER_HASH):
        raise ValueError("Chrome changed during the run")
    validate(report, system, set())
    return report


def validate(report, system, seen):
    if type(report) is not dict or (build := report.get("build")) not in BUILDS:
        raise ValueError("unknown Windows Chrome build")
    fixed = {**DIAGNOSTIC, "build": build, "schema": "windows.chrome.bench.v1",
             "loader": LOADER_HASH if system == "kagiroi" else "windows",
             "platform": system, "workload": WORKLOAD}
    fields = {"samples", "machine", "cpu_arch", "cpus"}
    if set(report) != fixed.keys() | fields or any(
        type(report[k]) is not type(v) or report[k] != v for k, v in fixed.items()
    ):
        raise ValueError("incompatible Chrome, platform or workload")
    if ((system == "kagiroi" and build["pe_arch"] != "arm64")
            or type(report["machine"]) is not str or not report["machine"].strip()
            or report["cpu_arch"] != build["pe_arch"]
            or type(report["cpus"]) is not int or report["cpus"] <= 0):
        raise ValueError("invalid machine conditions")
    samples = report["samples"]
    if type(samples) is not list or len(samples) != COUNT:
        raise ValueError("incomplete measurement")
    return [statistics.median(values) for values in zip(*(timings(s, seen) for s in samples))]


def compare(reference, candidate):
    seen = set()
    native = validate(reference, "windows", seen)
    guest = validate(candidate, "kagiroi", seen)
    if any(reference[key] != candidate[key] for key in ("machine", "cpu_arch", "cpus", "build")):
        raise ValueError("machine conditions differ")
    return {**DIAGNOSTIC, "samples_per_system": COUNT, "build": reference["build"],
            "machine": reference["machine"], "workload": WORKLOAD, "metrics": {
        name: {"windows_median_us": a, "kagiroi_median_us": b, "kagiroi_over_windows": b / a}
        for name, a, b in zip(("launch_to_dom_content_loaded", "js_dom_layout", "launch_through_exit"),
                              native, guest)
    }}


def unique_keys(pairs):
    obj = dict(pairs)
    if len(obj) != len(pairs):
        raise ValueError("duplicate result field")
    return obj


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    run = commands.add_parser("measure")
    run.add_argument("--platform", choices=("windows", "kagiroi"), required=True)
    run.add_argument("--chrome", type=Path, required=True)
    run.add_argument("--machine", required=True, help="same CPU, RAM, power policy and load identifier")
    run.add_argument("--out", type=Path, required=True)
    pair = commands.add_parser("compare")
    pair.add_argument("reference", type=Path)
    pair.add_argument("candidate", type=Path)
    args = parser.parse_args()
    try:
        if args.command == "measure":
            if args.out.exists():
                raise ValueError("choose a new report path")
            report = measure(args.chrome, args.platform, args.machine)
            with args.out.open("x", encoding="utf-8") as f:
                json.dump(report, f, indent=2)
        else:
            reports = [json.loads(path.read_bytes(), object_pairs_hook=unique_keys)
                       for path in (args.reference, args.candidate)]
            print(json.dumps(compare(*reports), indent=2))
    except (OSError, ValueError, subprocess.TimeoutExpired) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
