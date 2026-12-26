# SPDX-License-Identifier: Apache-2.0
"""Build the upstream MD4C Markdown-to-HTML CLI for Dawn's offline Windows console.

Use --archive with the upstream tarball or --fetch for a single pinned download.
The PE is data for kapp. --verify uses the checkout's host kapp to run it.
For a desktop collection, pass --app md2html.exe=DIR/md2html.exe and
--file md4c.txt=DIR/LICENSE.md to kagiroi_x64_guest.py pack.
In Dawn: run kapp md2html.exe --text "[NASA](https://www.nasa.gov/)"
"""

import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import tarfile
import tempfile
import urllib.request

ROOT = Path(__file__).resolve().parents[1]
KAPP = ROOT / "out/cargo/release/kapp"
VERSION = "0.6.0"
SOURCE = f"https://codeload.github.com/mity/md4c/tar.gz/refs/tags/v{VERSION}"
# Independently published at https://github.com/Homebrew/homebrew-core/blob/master/Formula/m/md4c.rb
SHA256 = "4d151298125a81da3b2efa2e0eed8bdb7a9318569804e4fa4d7a2375ab83ef70"
SIZE = 268862
SOURCES = ("md2html/md2html.c", "md2html/cmdline.c", "src/md4c.c", "src/md4c-html.c", "src/entity.c")
HEADERS = ("md2html/cmdline.h", "src/md4c.h", "src/md4c-html.h", "src/entity.h")


def unpack(stream, directory):
    data = stream.read(SIZE + 1)
    if len(data) != SIZE or hashlib.sha256(data).hexdigest() != SHA256:
        raise ValueError("unexpected MD4C archive size or SHA-256")
    # No archive paths, scripts or build rules are used as commands.
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as archive:
        for name in (*SOURCES, *HEADERS, "LICENSE.md"):
            item = archive.getmember(f"md4c-{VERSION}/{name}")
            if not item.isfile():
                raise ValueError(f"expected a regular MD4C file: {name}")
            path = directory / name
            path.parent.mkdir(parents=True, exist_ok=True)
            with archive.extractfile(item) as source, path.open("xb") as output:
                shutil.copyfileobj(source, output)


def verify(image):
    # Named entities invoke the guest's comparison callback through bsearch.
    # An unknown long option exercises both strchr and bounded strncpy.
    cases = [
        (["--no-input", "--", "--version"], 0, VERSION + "\r\n", ""),
        (["--text", "# 記憶 &copy; &unknown; [NASA](https://www.nasa.gov/)"], 0,
         '<h1>記憶 © &amp;unknown; <a href="https://www.nasa.gov/">NASA</a></h1>\r\n', ""),
        (["--no-input", "--", "--bad-option=42"], 1, "",
         "Illegal option: --bad-option\r\nUse --help for more info.\r\n"),
    ]
    for args, status, stdout, stderr in cases:
        run = subprocess.run([KAPP, image.resolve(), *args], stdin=subprocess.DEVNULL,
                             capture_output=True, timeout=30)
        if (run.returncode, run.stdout, run.stderr) != (status, stdout.encode(), stderr.encode()):
            raise ValueError(f"unexpected md2html result for {args}: {run!r}")


def build(stream, out, zig, check):
    if out.exists() or out.is_symlink():
        raise ValueError("choose a fresh output directory")
    with tempfile.TemporaryDirectory() as temp:
        work = Path(temp)
        unpack(stream, work)
        compiler = shutil.which(zig)
        if not compiler:
            raise ValueError("Zig cc is required (tested with Zig 0.15.2)")
        compiler = Path(compiler).resolve()
        # kapp has no UCRT time service. Let MD4C take its existing
        # clock-unavailable branch, including when --stat is requested.
        (work / "no-clock.h").write_text("#include <time.h>\n#define clock() ((clock_t)-1)\n")
        env = dict(os.environ, ZIG_GLOBAL_CACHE_DIR=str(work / "global"),
                   ZIG_LOCAL_CACHE_DIR=str(work / "local"))
        flags = [f"-DMD_VERSION_{k}={v}" for k, v in zip(("MAJOR", "MINOR", "RELEASE"), VERSION.split("."))]
        subprocess.run([compiler, "cc", "-target", "x86_64-windows-gnu", "-std=c11", "-Os",
                        "-s", "-DNDEBUG", "-include", "no-clock.h", *flags, "-Isrc",
                        *SOURCES, "-o", "md2html.exe"], cwd=work, env=env, check=True, timeout=180)
        image = work / "md2html.exe"
        data = image.read_bytes()
        guest = runpy.run_path(str(ROOT / "scripts/kagiroi_x64_guest.py"))
        if guest["app_kind"](data) != "PE32+":
            raise ValueError("expected a Windows x64 console executable")
        if check:
            verify(image)
        out.mkdir(mode=0o700, parents=True)
        guest["write"](out / "LICENSE.md", (work / "LICENSE.md").read_bytes())
        guest["write"](out / "md2html.exe", data)
        return {"source": SOURCE, "source_sha256": SHA256, "pe_sha256": hashlib.sha256(data).hexdigest(),
                "size": len(data), "host_kapp_verified": check}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--archive", type=Path)
    source.add_argument("--fetch", action="store_true")
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--zig", default="zig")
    parser.add_argument("--verify", action="store_true")
    args = parser.parse_args()
    try:
        with urllib.request.urlopen(SOURCE, timeout=30) if args.fetch else args.archive.open("rb") as stream:
            result = build(stream, args.out, args.zig, args.verify)
    except (OSError, ValueError, subprocess.SubprocessError, tarfile.TarError) as error:
        parser.error(str(error))
    print(json.dumps(result, sort_keys=True))


if __name__ == "__main__":
    main()
