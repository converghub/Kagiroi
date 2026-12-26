"""Build the isolated AArch64 EL0 translator for the browser Linux process worker."""

import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import tempfile

REVISION = "83c65c3cb496737390ed002eceac18de0db1f6a8"
UPSTREAM = "https://github.com/pithings/unkernel"
EXPORTS = (
    "initialize",
    "reserve_ram",
    "can_map",
    "map_page",
    "unmap_page",
    "flush",
    "host_pointer",
    "start",
    "reg",
    "start_thread",
    "switch_thread",
    "restart_sequence",
    "result",
    "run_slice",
    "fault_address",
    "ram_start",
    "ram_used",
    "registers_start",
    "registers_size",
    "inherited_ram",
    "instruction_count",
)
ROOT = Path(__file__).resolve().parents[3]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--source",
        type=Path,
        required=True,
        help="local unkernel checkout at the pinned revision",
    )
    parser.add_argument("--zig", required=True, type=Path)
    parser.add_argument("--wasm-opt", required=True, type=Path)
    parser.add_argument("--out", type=Path, default=ROOT / "out/wasm/dawn-cpu")
    args = parser.parse_args()
    src = args.source.resolve()
    zig, optimizer = args.zig.resolve(), args.wasm_opt.resolve()
    revision = subprocess.check_output(
        ["git", "rev-parse", "HEAD"], cwd=src, text=True
    ).strip()
    if revision != REVISION or subprocess.check_output(
        ["git", "status", "--porcelain", "--untracked-files=all"], cwd=src
    ):
        raise SystemExit("CPU source must be the clean pinned revision " + REVISION)
    if subprocess.check_output([zig, "version"], text=True).strip() != "0.16.0":
        raise SystemExit("Use Zig 0.16.0")
    version = subprocess.check_output([optimizer, "--version"], text=True).strip()
    if version.split()[:3] != ["wasm-opt", "version", "132"]:
        raise SystemExit("Use Binaryen 132")
    args.out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=args.out) as tmp:
        stage = Path(tmp).resolve()
        subprocess.run(
            [zig, "build", "-j2", "--prefix", stage / "engine"], cwd=src, check=True
        )
        subprocess.run(
            [
                zig,
                "cc",
                "-target",
                "wasm64-freestanding",
                "-O2",
                "-nostdlib",
                "-I" + str(src / "include"),
                Path(__file__).with_name("cpu.c"),
                stage / "engine/lib/kwemu-jit.o",
                "-Wl,--no-entry",
                "-Wl,--export-memory",
                "-Wl,--export-table",
                *["-Wl,--export=" + name for name in EXPORTS],
                "-o",
                stage / "cpu64.wasm",
            ],
            check=True,
        )
        subprocess.run(
            [
                optimizer,
                stage / "cpu64.wasm",
                "--memory64-lowering",
                "--table64-lowering",
                "-o",
                stage / "cpu.wasm",
            ],
            check=True,
        )
        # The pinned SDK JIT host compiles hot A64 blocks to Wasm against
        # this process's private memory/table. Keep its MIT notice intact.
        subprocess.run(
            [
                "node",
                "--disable-warning=ExperimentalWarning",
                "-e",
                "const fs=require('node:fs'), m=require('node:module');"
                "fs.writeFileSync(process.argv[2],m.stripTypeScriptTypes(fs.readFileSync(process.argv[1],'utf8')));",
                src / "js/core/jit.ts",
                stage / "kwemu-jit.mjs",
            ],
            check=True,
        )
        shutil.copyfile(src / "LICENSE-MIT", stage / "LICENSE.kwemu-js")
        digest = hashlib.sha256((stage / "cpu.wasm").read_bytes()).hexdigest()
        (stage / "cpu.json").write_text(
            json.dumps(
                {
                    "bridge_sha256": hashlib.sha256(Path(__file__).with_name("cpu.c").read_bytes()).hexdigest(),
                    "builder_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
                    "project": UPSTREAM,
                    "revision": REVISION,
                    "sha256": digest,
                    "license": "GPL-2.0-or-later",
                    "zig": "0.16.0",
                    "binaryen": 132,
                    "jit_sha256": hashlib.sha256(
                        (stage / "kwemu-jit.mjs").read_bytes()
                    ).hexdigest(),
                },
                sort_keys=True,
            )
        )
        shutil.copyfile(src / "LICENSE", stage / "LICENSE.kwemu")
        for leaf in (
            "cpu.wasm",
            "kwemu-jit.mjs",
            "LICENSE.kwemu",
            "LICENSE.kwemu-js",
            "cpu.json",
        ):
            (stage / leaf).replace(args.out / leaf)


if __name__ == "__main__":
    main()
