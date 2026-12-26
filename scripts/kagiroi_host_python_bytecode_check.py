#!/usr/bin/env python3
"""Report whether the broker's OS-owned Python has trusted stdlib bytecode.

Diagnostic only.  Broker helpers run the root-owned CommandLineTools Python
with `-I -S` thousands of times per gate.  That interpreter does not write
bytecode, and some CommandLineTools releases ship the stdlib without
`__pycache__`; every helper then recompiles `re`, `json`, `subprocess`, ...
from source, roughly doubling helper start-up.  The only acceptable cache is
root-owned bytecode beside the root-owned stdlib: a same-user writable cache
(`-X pycache_prefix`, PYTHONPYCACHEPREFIX) would let same-user code supply
bytecode inside the broker protection domain.

This checker never writes.  It grants no authority and is not acceptance or
release evidence.
"""
from __future__ import annotations

import json
import os
import stat
import subprocess
import sys

SCHEMA = "kagiroi.host_python_bytecode_check.v1"
DARWIN_PYTHON = "/Library/Developer/CommandLineTools/usr/bin/python3"
LINUX_PYTHON = "/usr/bin/python3"
# The stdlib modules imported by broker, singleflight, custodian, validator and
# wrapper-capsule helpers.  Their transitive imports are checked as well.
HELPER_MODULES = (
    "argparse", "array", "base64", "ctypes", "dataclasses", "datetime",
    "errno", "fcntl", "hashlib", "json", "math", "os", "pathlib", "re",
    "resource", "secrets", "select", "shlex", "shutil", "signal", "socket",
    "stat", "struct", "subprocess", "tempfile", "time", "types", "typing",
)
PROBE = r"""
import importlib, importlib.util, json, sys
for name in sys.argv[1:]:
    importlib.import_module(name)
modules = {}
for name, module in sorted(sys.modules.items()):
    path = getattr(module, "__file__", None)
    if isinstance(path, str) and path.endswith(".py"):
        modules[name] = [path, importlib.util.cache_from_source(path)]
print(json.dumps({
    "magic": importlib.util.MAGIC_NUMBER.hex(),
    "stdlib": __import__("sysconfig").get_paths()["stdlib"],
    "dont_write_bytecode": bool(sys.flags.dont_write_bytecode),
    "modules": modules,
}))
"""


def remediation(python: str, stdlib: str) -> str:
    return f"sudo {python} -I -m compileall -q -j 0 {stdlib}"


def trusted_owner(metadata: os.stat_result, owner_uid: int) -> bool:
    return (
        metadata.st_uid == owner_uid
        and not stat.S_IMODE(metadata.st_mode) & 0o022
    )


def check_entry(source: str, cached: str, magic: bytes, owner_uid: int) -> str:
    """Return "ok" or the first reason this module's bytecode is unusable."""
    try:
        source_metadata = os.stat(source)
        cached_metadata = os.lstat(cached)
        parent_metadata = os.lstat(os.path.dirname(cached))
    except FileNotFoundError:
        return "missing"
    if not stat.S_ISREG(cached_metadata.st_mode) or not stat.S_ISDIR(
        parent_metadata.st_mode
    ):
        return "untrusted"
    if not (
        trusted_owner(cached_metadata, owner_uid)
        and trusted_owner(parent_metadata, owner_uid)
    ):
        return "untrusted"
    with open(cached, "rb") as stream:
        header = stream.read(16)
    if len(header) != 16 or header[:4] != magic:
        return "stale"
    flags = int.from_bytes(header[4:8], "little")
    if flags & 0b1:
        # Hash-based bytecode is validated by the interpreter itself.
        return "ok"
    mtime = int.from_bytes(header[8:12], "little")
    size = int.from_bytes(header[12:16], "little")
    if (
        mtime != int(source_metadata.st_mtime) & 0xFFFFFFFF
        or size != source_metadata.st_size & 0xFFFFFFFF
    ):
        return "stale"
    return "ok"


def evaluate(probe: dict, owner_uid: int = 0) -> dict:
    stdlib = os.path.realpath(probe["stdlib"])
    magic = bytes.fromhex(probe["magic"])
    findings = {"missing": [], "stale": [], "untrusted": []}
    checked = 0
    for name, (source, cached) in sorted(probe["modules"].items()):
        if os.path.commonpath([os.path.realpath(source), stdlib]) != stdlib:
            continue
        checked += 1
        reason = check_entry(source, cached, magic, owner_uid)
        if reason != "ok":
            findings[reason].append(name)
    return {
        "stdlib": stdlib,
        "modules_checked": checked,
        **findings,
        "status": "ok" if checked and not any(findings.values()) else "degraded",
    }


def main() -> int:
    python = DARWIN_PYTHON if sys.platform == "darwin" else LINUX_PYTHON
    if len(sys.argv) == 3 and sys.argv[1] == "--python":
        python = sys.argv[2]
    elif len(sys.argv) != 1:
        print("usage: kagiroi_host_python_bytecode_check.py [--python PATH]", file=sys.stderr)
        return 64
    python = os.path.realpath(python)
    result = {
        "schema": SCHEMA,
        "role": "diagnostic_fallback",
        "acceptance_eligible": False,
        "release_proof": False,
        "python": python,
    }
    try:
        completed = subprocess.run(
            ["/usr/bin/env", "-i", python, "-I", "-S", "-c", PROBE, *HELPER_MODULES],
            capture_output=True, text=True, timeout=60, check=True,
        )
        probe = json.loads(completed.stdout)
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        result.update(status="unavailable", error=type(error).__name__)
        print(json.dumps(result, sort_keys=True))
        return 2
    result.update(evaluate(probe))
    result["dont_write_bytecode"] = probe["dont_write_bytecode"]
    if result["status"] != "ok":
        result["remediation"] = remediation(python, result["stdlib"])
    print(json.dumps(result, sort_keys=True))
    return 0 if result["status"] == "ok" else 1


if __name__ == "__main__":
    raise SystemExit(main())
