# SPDX-License-Identifier: Apache-2.0
"""Opt in to the Assemblium reader on the next Dawn shelf refresh.

Only --fetch uses the network. The upstream ELF is data for kapp, never
a command on the host. The shelf reads a local snapshot without building.
"""
import argparse
import io
import json
import os
from pathlib import Path
import re
import runpy
import subprocess
import sys
import tarfile
import tempfile
from types import SimpleNamespace
import urllib.request

ROOT = Path(__file__).resolve().parents[1]
X64 = SimpleNamespace(**runpy.run_path(str(ROOT / "scripts/kagiroi_x64_guest.py")))
STORE = ROOT / "out/compat/assemblium"
RELEASE = "assemblium-v0.10.1-linux-x86_64"
URL = f"https://github.com/abedelez/assemblium/releases/download/v0.10.1/{RELEASE}.tar.gz"
SIZE = 508897
DIGEST = "a5c67205048e159a157e753425dd8e620d5c0078ee9e7954df66b7da594c9e68"
MEMBERS = {
    "assemblium": (918408, "a6e90fbd256e2d33cdd0fd1244bb0c679c17af570a329c53785574a9baee5408"),
    "LICENSE": (1080, "1108a84ce4ad9db37d9c6609d2a68db2ae0e10b39cd7eb05dd074c941ddf4971"),
}


def upstream(data):
    X64.require(len(data) == SIZE and X64.sha(data) == DIGEST, "Assemblium archive mismatch")
    files = {}
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as package:
        for name, (size, digest) in MEMBERS.items():
            found = [m for m in package if m.name == RELEASE + "/" + name]
            X64.require(len(found) == 1 and found[0].isfile() and found[0].size == size,
                        "unexpected Assemblium member: " + name)
            content = package.extractfile(found[0]).read(size + 1)
            X64.require(X64.sha(content) == digest, "incorrect Assemblium member: " + name)
            files[name] = content
    return files["assemblium"], files["LICENSE"]


def payload(files, runner, notices):
    program, license_text = files
    X64.describe("assemblium", X64.receipt(notices), runner, {"assemblium": program}, set(), {})
    return {
        "lib/kapp": (runner, 0o755),
        "lib/assemblium.x64": (program, 0o444),
        "lib/Assemblium-LICENSE.txt": (license_text, 0o444),
        "lib/kapp-NOTICES.txt": (notices, 0o444),
    }


def shelf_payload():
    """Return a verified snapshot. Missing and corrupt inputs are distinct."""
    marker = STORE / "enabled.json"
    if not os.path.lexists(marker):
        return {}
    X64.require(not marker.is_symlink(), "unexpected Assemblium shelf link")
    state = json.loads(X64.read(marker, 512, ROOT))
    X64.require(isinstance(state, dict) and set(state) == {"archive", "runner", "notices"}
                and state["archive"] == DIGEST, "prepare the current Assemblium release again")

    def blob(name, maximum):
        key = state[name]
        X64.require(isinstance(key, str) and re.fullmatch("[0-9a-f]{64}", key), "bad shelf digest")
        X64.require(not (STORE / key).is_symlink(), "unexpected Assemblium shelf link")
        data = X64.read(STORE / key, maximum, ROOT)
        X64.require(X64.sha(data) == key, "Assemblium shelf input changed: " + name)
        return data

    return payload(upstream(blob("archive", SIZE)), blob("runner", 16 * X64.MIB), blob("notices", X64.MIB))


def publish(data, files, prepared):
    notices = X64.read(prepared / "NOTICES.txt", X64.MIB, prepared)
    X64.require(json.loads(X64.read(prepared / "inputs.json", 65536, prepared)) == X64.receipt(notices),
                "prepare x86-64 sources again")
    runner = X64.read(X64.RUNNER, 16 * X64.MIB, ROOT)
    payload(files, runner, notices)
    # Publish the pointer last. A failed re-preparation leaves the old set usable.
    STORE.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=STORE) as name:
        scratch = Path(name)
        state = {}
        for key, value in (("archive", data), ("runner", runner), ("notices", notices)):
            state[key] = X64.sha(value)
            X64.write(scratch / key, value)
            os.replace(scratch / key, STORE / state[key])
        X64.write(scratch / "enabled.json", json.dumps(state, sort_keys=True).encode())
        os.replace(scratch / "enabled.json", STORE / "enabled.json")


def prepare(archive, prepared):
    X64.require(STORE.resolve() == STORE, "unexpected Assemblium storage location")
    if archive is None:
        with urllib.request.urlopen(URL, timeout=60) as response:
            data = response.read(SIZE + 1)
    else:
        data = X64.read(archive, SIZE)
    files = upstream(data)
    if prepared:
        publish(data, files, prepared)
        return
    inputs = ROOT / "out/compat/x64-src"
    X64.require(inputs.resolve() == inputs, "unexpected x64 input directory")
    STORE.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=STORE) as name:
        build = Path(name) / "x64"
        runpy.run_path(str(X64.ADAPTER))["prepare"](inputs, build, archive is None)
        subprocess.run([
            "out/broker/bin/kagiroi-broker", "--scope", "assemblium-kapp",
            "--execution-class", "authority-free-local-diagnostic", "--timeout-secs", "1200", "--",
            "cargo", "build", "--manifest-path", str((build / "Cargo.toml").relative_to(ROOT)),
            "--offline", "--release", "--features", "kapp", "--bin", "kapp",
            "--target", "aarch64-unknown-linux-musl",
        ], cwd=ROOT, check=True)
        publish(data, files, build)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--fetch", action="store_true", help="fetch the pinned release and missing kapp inputs")
    group.add_argument("--archive", type=Path, help="use a local release and cached kapp inputs offline")
    group.add_argument("--disable", action="store_true", help="omit from future shelves, keeping cached files")
    parser.add_argument("--prepared", type=Path, help="reuse the local kapp built from this prepared workspace")
    args = parser.parse_args(argv)
    try:
        if args.disable:
            if args.prepared:
                parser.error("--disable cannot be combined with --prepared")
            X64.require(STORE.resolve() == STORE, "unexpected Assemblium storage location")
            (STORE / "enabled.json").unlink(missing_ok=True)
            print("次の棚には Assemblium を載せません。導入済みの版とキャッシュは残ります。")
        else:
            X64.require(args.prepared or sys.version_info >= (3, 11),
                        "互換実行器のビルドには Python 3.11 以降を使ってください。")
            prepare(args.archive, args.prepared)
            print("Assemblium 0.10.1 を準備しました。次の起動時に「更新」→「棚」から入れられます。")
    except (OSError, ValueError, tarfile.TarError, subprocess.CalledProcessError) as error:
        print(f"Assemblium: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
