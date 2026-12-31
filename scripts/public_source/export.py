#!/usr/bin/env python3
"""Build a local, history-free source distribution from a committed Kagiroi tree."""

import argparse
import gzip
import hashlib
import io
import json
import os
from pathlib import Path, PurePosixPath
import re
import subprocess
import tarfile
import tempfile

ROOT = Path(__file__).resolve().parents[2]
MANIFEST = "SOURCE_DISTRIBUTION.json"
TOOLS = "scripts/public_source/"
LICENSE_SHA256 = "cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30"

# Names under these directories that belong to the guest, a test or a platform.
# Add a new one here only after checking that it is not somebody's own path.
PATH_EXAMPLES = {
    b"Users": set(b"owner a b Browser foreign person other test example".split()),
    b"Volumes": set(b"Preboot Data a".split()),
    b"home": set("a .. shared dawn sharedx other k-home-probe fixture .cargo .kagiroi new user key "
                 "claude u x reg me .apps .Trash-0 memo ring 写真 絵 画面の写し "
                 "abi-policy.json abi-policy-v2.json abi-report.bin abi-cold.bin".encode().split()),
}
MACHINE_PATH = re.compile(rb"/(Users|Volumes|home)/([\w.@+\x80-\xff-]+)")
# macOS gives each account its own temporary directory. Claude Code names its
# directories after the full path of the project.
ACCOUNT_PATH = re.compile(rb"/var/folders/[a-z0-9_]{2}/|-(?:Users|Volumes)-[A-Za-z0-9]")

# A call such as wl_registry@2.bind(...) in a Wayland log is not an address.
ADDRESS = re.compile(rb"@(?![0-9]+\.[a-z_]+\()((?:[A-Za-z0-9-]+\.)+[a-z]{2,24})(?![A-Za-z0-9])")
LOCAL_PART = re.compile(rb"[A-Za-z0-9_][A-Za-z0-9_.+-]*$")
# Reserved names, services that use an address as an identifier, and names in
# the source that only look like an address.
ADDRESS_DOMAINS = re.compile(
    rb"(?:.+\.)?(?:example|invalid|test|example\.(?:com|net|org))|users\.noreply\.github\.com|"
    rb"github\.com|deb\.debian\.org|auth\.openai\.com|"
    rb"display\.interactive|wayland\.window|stdout-ring(?:-b)?\.bin")
# Copyright notices keep the addresses of their authors.
CREDITS = {
    "apps/pkg/licenses/kagiroi-pkg",
    "libraryOS/displayos/assets/fonts/Cantarell-Regular.ttf",
    "libraryOS/displayos/assets/fonts/OFL.txt",
}

SECRETS = {
    "private key": re.compile(
        rb"-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY(?: BLOCK)?-----"
        rb"(?:[^-]+-----END (?:[A-Z0-9]+ )*PRIVATE KEY(?: BLOCK)?-----)?"),
    "access token": re.compile(
        rb"(?<![A-Za-z0-9_-])(?:gh[pousr]_[A-Za-z0-9]{36,}|github_pat_[A-Za-z0-9_]{40,}|"
        rb"glpat-[A-Za-z0-9_-]{20,}|npm_[A-Za-z0-9]{36,}|hf_[A-Za-z0-9]{30,}|pypi-[A-Za-z0-9_-]{50,}|"
        rb"xox[abeoprs]-[A-Za-z0-9-]{20,}|sk-[A-Za-z0-9_-]{32,}|[rs]k_live_[A-Za-z0-9]{20,}|"
        rb"(?:AKIA|ASIA)[A-Z0-9]{16}|AIza[A-Za-z0-9_-]{35}|"
        rb"eyJ[A-Za-z0-9_-]{16,}\.eyJ[A-Za-z0-9_-]{16,}\.[A-Za-z0-9_-]{16,})"),
}
# Test-only values, by SHA-256: the TLS key of the loopback tests.
TEST_SECRETS = {
    "7da538b163632c085a6b1e4d3c823b28148e5356c967c1ab9aa66208fa1bd3a5",
}


def private_data(data, path=""):
    """Name each kind of private data. Never return the value that was found."""
    paths = data.replace(b"\\\\", b"/").replace(b"\\", b"/") if b"\\Users\\" in data else data
    if (any(name not in PATH_EXAMPLES[kind] for kind, name in MACHINE_PATH.findall(paths))
            or ACCOUNT_PATH.search(paths)):
        yield "host path"
    if path not in CREDITS:
        for found in ADDRESS.finditer(data):
            local = LOCAL_PART.search(data, max(0, found.start() - 64), found.start())
            if local and local[0] != b"noreply" and not ADDRESS_DOMAINS.fullmatch(found[1]):
                yield "mail address"
                break
    for kind, pattern in SECRETS.items():
        if any(hashlib.sha256(found[0]).hexdigest() not in TEST_SECRETS for found in pattern.finditer(data)):
            yield kind


def check_private_data(files):
    problems = []
    for path, data in sorted(files.items()):
        if any(private_data(b"/" + path.encode())):
            # The name itself is private, so do not print it.
            problems.append("private data in an archive member name")
        else:
            problems += [f"{kind} in {path}" for kind in private_data(data, path)]
    if problems:
        raise ValueError(f"remove private data from the source, or review the lists in {TOOLS}export.py:"
                         + "".join("\n  " + problem for problem in problems))


def distribution(files, *, revision=None, executable=()):
    """Check a snapshot and add its inventory. Every file goes in unchanged."""
    if MANIFEST in files:
        raise ValueError(f"{MANIFEST} describes an archive, so do not commit it")
    if hashlib.sha256(files.get("LICENSE", b"")).hexdigest() != LICENSE_SHA256:
        raise ValueError("missing or modified Apache License 2.0 text")
    check_private_data(files)
    result = dict(files)
    manifest = {"profile": "kagiroi.source.v1", "license": "Apache-2.0"}
    if revision is not None:
        manifest["source_commit"] = revision
        manifest["files"] = {
            name: {"mode": "100755" if name in executable else "100644",
                   "sha256": hashlib.sha256(data).hexdigest()}
            for name, data in sorted(result.items())
        }
    result[MANIFEST] = (json.dumps(manifest, indent=2) + "\n").encode()
    return result


def git(*args, data=None):
    # A hook or parent checkout may have a different GIT_DIR and index.
    env = {"PATH": os.environ["PATH"], "GIT_CONFIG_GLOBAL": os.devnull,
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_NO_REPLACE_OBJECTS": "1",
           "GIT_CEILING_DIRECTORIES": str(ROOT.parent), "LC_ALL": "C"}
    return subprocess.check_output(["git", *args], cwd=ROOT, env=env, input=data)


def snapshot(revision):
    """Read tracked blobs, bypassing smudge filters and local archive attributes."""
    files = {}
    executable = set()
    for row in git("ls-tree", "-rz", revision).split(b"\0"):
        if not row:
            continue
        meta, raw = row.split(b"\t", 1)
        mode, kind, oid = meta.split()
        name = raw.decode("utf-8")
        path = PurePosixPath(name)
        if (kind != b"blob" or mode not in {b"100644", b"100755"} or path.is_absolute()
                or path.as_posix() != name or ".." in path.parts or "\\" in name
                or any(part.lower() == ".git" for part in path.parts)):
            raise ValueError(f"unsupported archive member: {name!r}")
        if name in files:
            raise ValueError(f"duplicate archive member: {name!r}")
        files[name] = oid
        if mode == b"100755":
            executable.add(name)
    batch = git("cat-file", "--batch", data=b"\n".join(files.values()) + b"\n")
    stream = io.BytesIO(batch)
    for name, oid in files.items():
        returned, kind, size = stream.readline().split()
        data = stream.read(int(size))
        if (oid != returned or kind != b"blob" or len(data) != int(size)
                or stream.read(1) != b"\n"):
            raise ValueError(f"incomplete Git data for {name}")
        files[name] = data
    return files, executable


def write_archive(output, files, executable):
    # Commit a complete, reproducible archive without replacing an existing file.
    with tempfile.TemporaryDirectory(dir=output.parent) as tmp:
        staged = Path(tmp) / "source.tar.gz"
        with staged.open("xb") as dest, gzip.GzipFile(
            fileobj=dest, mode="wb", filename="", mtime=0, compresslevel=6
        ) as zipped, tarfile.open(fileobj=zipped, mode="w|", format=tarfile.PAX_FORMAT) as archive:
            for name, contents in sorted(files.items()):
                item = tarfile.TarInfo("kagiroi/" + name)
                item.mode = 0o755 if name in executable else 0o644
                item.size = len(contents)
                archive.addfile(item, io.BytesIO(contents))
        # The macOS gate also runs this helper on Python 3.9.
        digest = hashlib.sha256()
        with staged.open("rb") as stream:
            for chunk in iter(lambda: stream.read(1024 * 1024), b""):
                digest.update(chunk)
        os.link(staged, output)
    return digest.hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path, help="new .tar.gz file outside the source tree or under out/")
    args = parser.parse_args()
    output = args.output
    if not output.name.endswith(".tar.gz") or not output.parent.is_dir():
        parser.error("choose an existing directory and a .tar.gz name")
    parent = output.parent.resolve()
    if parent.is_relative_to(ROOT) and not parent.is_relative_to(ROOT / "out"):
        parser.error("write inside out/ or outside this checkout")
    if os.path.lexists(output):
        parser.error("output already exists")
    revision = git("rev-parse", "--verify", "HEAD^{commit}").decode().strip()
    if git("status", "--porcelain", "--untracked-files=all"):
        parser.error("commit or set aside the local changes first")
    files, executable = snapshot(revision)
    try:
        result = distribution(files, revision=revision, executable=executable)
    except ValueError as error:
        parser.error(str(error))
    if git("rev-parse", "HEAD").decode().strip() != revision:
        parser.error("HEAD changed while gathering the archive")
    digest = write_archive(output, result, executable)
    print(json.dumps({"source": revision, "files": len(result), "sha256": digest,
                      "output": str(output), "release_proof": False}))


if __name__ == "__main__":
    main()
