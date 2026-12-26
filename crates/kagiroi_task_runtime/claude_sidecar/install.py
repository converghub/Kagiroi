#!/usr/bin/env python3
"""Install the fixed Kagiroi Claude sidecar into the trusted host area (Issue #180).

The repository holds the sidecar source, the dependency lock and the pins
(`sidecar.mjs`, `package.json`, `package-lock.json`, `pins.json`). This helper
builds the one fixed copy the Task runtime starts:

    ~/.local/share/kagiroi/claude-sidecar/<id>/
        sidecar.mjs  package.json  package-lock.json  pins.json
        node_modules/   (npm ci from the lock, scripts off, no optional packages)
        install.json    (written last; what was verified)

`<id>` is derived from the four repository files, so a different source, lock or
pin is a different directory and never overwrites an installed one. The runtime
checks the installed bytes against the files compiled into it and the dependency
tree against the pinned digest before every run; a Task's own copy never
supplies JavaScript or `node_modules`.

Network: none unless `--fetch` is given. By default npm runs with `--offline`
and takes the two pinned packages from its cache, checking the lock's
integrity. Nothing here reads, copies or prints a credential.

Deployment manifest (`--manifest-out`): after the same verification as
`--check`, binds one placed server binary to this checkout and this sidecar in
one new JSON file (kagiroi.claude_agent.deployment_manifest.v1): the source
commit of a clean checkout, the server binary's sha256, the sha256 of each
file the server compiles in (the web assets `host.rs` embeds with
`include_str!` and the four sidecar files the runtime embeds), each found byte
for byte inside the binary, the sidecar id and dependency tree digest, and the
pinned SDK, Claude Code and Node identities. Nothing is written when any of it
does not verify, and an existing file is never replaced.

Usage:
    python3 -I -S install.py            # install (offline) and verify
    python3 -I -S install.py --fetch    # allow npm to download the pinned packages
    python3 -I -S install.py --check    # verify an existing install, change nothing
    python3 -I -S install.py --digest   # print the dependency tree digest of a fresh npm ci
    python3 -I -S install.py --manifest-out PLACEMENT/manifest.json --server-binary PLACEMENT/codex_app_server_host

Every result is diagnostic: role=diagnostic, acceptance_eligible=false, release_proof=false.
"""

import argparse
import hashlib
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
SOURCE_FILES = ("sidecar.mjs", "pins.json", "package-lock.json", "package.json")
INSTALL_SCHEMA = "kagiroi.claude_sidecar.install.v1"
ID_DOMAIN = b"kagiroi.claude_sidecar.install.v1\0"
MANIFEST_SCHEMA = "kagiroi.claude_agent.deployment_manifest.v1"
# Production declarations shared with the host; its tests also include Rust source as text.
WEB_ASSET_SOURCE = "apps/codex_app_server/src/web_assets.rs"
EMBEDDED_TEXT = re.compile(r'include_str!\(\s*"([^"\\]+)"\s*\)')
MAX_SERVER_BYTES = 1 << 30
GIT = "/usr/bin/git"


def sha256_file(path):
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for block in iter(lambda: handle.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def install_id(directory):
    """The identity of one sidecar: its source, pins and lock, byte for byte."""
    digest = hashlib.sha256(ID_DOMAIN)
    for name in SOURCE_FILES:
        with open(os.path.join(directory, name), "rb") as handle:
            data = handle.read()
        digest.update(name.encode() + b"\0" + str(len(data)).encode() + b"\0" + data)
    return digest.hexdigest()[:32]


def tree_digest(root):
    """Regular files only, in byte order of their relative path. A symlink or a
    special file is an error: the runtime would refuse the tree."""
    rows = []
    for directory, names, files in os.walk(root):
        names.sort()
        for name in names + files:
            path = os.path.join(directory, name)
            mode = os.lstat(path).st_mode
            if stat.S_ISLNK(mode) or not (stat.S_ISDIR(mode) or stat.S_ISREG(mode)):
                raise SystemExit("tree_entry_not_regular:" + os.path.relpath(path, root))
        for name in files:
            path = os.path.join(directory, name)
            relative = os.path.relpath(path, root).replace(os.sep, "/")
            executable = "x" if os.lstat(path).st_mode & 0o111 else "-"
            rows.append((relative.encode(), executable.encode(), sha256_file(path).encode()))
    digest = hashlib.sha256()
    for relative, executable, content in sorted(rows):
        digest.update(relative + b"\0" + executable + b"\0" + content + b"\n")
    return digest.hexdigest(), len(rows)


def host_files(pins, home):
    """The host programs the sidecar runs with, as the pins name them."""
    node = pins["node"]
    files = [("node", node["path"], node["sha256"])]
    files += [("node_library", entry["path"], entry["sha256"]) for entry in node.get("libraries", [])]
    claude = pins["claude_code"]
    files.append(("claude_code", os.path.join(home, claude["home_relative_path"]), claude["sha256"]))
    return files


def check_host(pins, home):
    seen = []
    for role, path, want in host_files(pins, home):
        row = {"role": role, "path": path.replace(home, "~"), "outcome": "match"}
        try:
            info = os.stat(path)
            if not stat.S_ISREG(info.st_mode) or info.st_mode & 0o022 or info.st_uid not in (0, os.geteuid()):
                row["outcome"] = "identity_invalid"
            elif sha256_file(path) != want:
                row["outcome"] = "sha256_mismatch"
        except OSError:
            row["outcome"] = "missing"
        seen.append(row)
    return seen


def lock_down(root):
    """Nothing in the install is writable by group or others."""
    for directory, names, files in os.walk(root):
        os.chmod(directory, 0o755)
        for name in files:
            path = os.path.join(directory, name)
            os.chmod(path, 0o755 if os.lstat(path).st_mode & 0o100 else 0o644)


def npm_ci(staging, pins, fetch):
    node = pins["node"]["path"]
    npm = os.path.join(os.path.dirname(node), "npm")
    home = os.environ.get("HOME", "")
    argv = [npm, "ci", "--ignore-scripts", "--omit=optional", "--legacy-peer-deps", "--no-audit", "--no-fund"]
    if not fetch:
        argv.append("--offline")
    # A complete environment: npm's cache under the user's home, no token, no proxy.
    env = {"HOME": home, "PATH": os.path.dirname(node) + ":/usr/bin:/bin", "LANG": "en_US.UTF-8"}
    done = subprocess.run(argv, cwd=staging, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=600)
    return done.returncode, done.stdout.decode("utf-8", "replace")[-2000:]


def verify_installed(target, pins, home, here=HERE):
    """What the runtime checks, from the installer's side."""
    problems = []
    for name in SOURCE_FILES:
        try:
            if sha256_file(os.path.join(target, name)) != sha256_file(os.path.join(here, name)):
                problems.append("source_differs:" + name)
        except OSError:
            problems.append("source_missing:" + name)
    try:
        modules = os.path.join(target, "node_modules")
        # os.walk reports nothing for a directory that is not there: that is a missing tree.
        if not stat.S_ISDIR(os.lstat(modules).st_mode):
            raise OSError("node_modules is not a directory")
        digest, files = tree_digest(modules)
        if digest != pins["node_modules_tree_sha256"]:
            problems.append("dependency_tree_differs")
    except OSError:
        digest, files = None, 0
        problems.append("dependency_tree_missing")
    host = check_host(pins, home)
    problems += ["host_" + row["role"] + "_" + row["outcome"] for row in host if row["outcome"] != "match"]
    return {"problems": problems, "node_modules_tree_sha256": digest, "dependency_files": files, "host": host}


# ---- deployment manifest ------------------------------------------------------------

def shown(path, home):
    """A path as reports show it: the home directory as `~`."""
    if home and (path == home or path.startswith(home.rstrip(os.sep) + os.sep)):
        return "~" + path[len(home.rstrip(os.sep)):]
    return path


def git(root, *args):
    env = {"PATH": "/usr/bin:/bin", "HOME": os.environ.get("HOME", ""), "LANG": "C", "GIT_OPTIONAL_LOCKS": "0"}
    try:
        done = subprocess.run([GIT, "-C", root] + list(args), env=env, stdout=subprocess.PIPE,
                              stderr=subprocess.DEVNULL, timeout=300)
    except (OSError, subprocess.SubprocessError):
        return 1, ""
    return done.returncode, done.stdout.decode("utf-8", "replace")


def checkout_root(here):
    """The git checkout this helper belongs to (three levels above it), or None."""
    root = os.path.normpath(os.path.join(here, os.pardir, os.pardir, os.pardir))
    code, top = git(root, "rev-parse", "--show-toplevel")
    if code != 0 or os.path.realpath(top.strip()) != os.path.realpath(root):
        return None
    return root


def source_state(root):
    """The checkout's commit and whether its tree is exactly that commit (no tracked
    change, no untracked file that is not ignored)."""
    if root is None:
        return {"commit": None, "tree_clean": False}, ["source_checkout_unknown"]
    code, head = git(root, "rev-parse", "--verify", "HEAD^{commit}")
    commit = head.strip()
    if code != 0 or not re.fullmatch(r"[0-9a-f]{40}", commit):
        return {"commit": None, "tree_clean": False}, ["source_commit_unknown"]
    code, status = git(root, "status", "--porcelain=v1", "--untracked-files=normal")
    clean = code == 0 and status == ""
    return {"commit": commit, "tree_clean": clean}, ([] if clean else ["source_tree_dirty"])


def embedded_web_assets(root):
    """The repository paths the dedicated web asset module embeds with `include_str!`.
    A path that leaves the checkout is refused; none at all is refused too."""
    host = os.path.join(root, WEB_ASSET_SOURCE)
    try:
        with open(host, "r", encoding="utf-8") as handle:
            text = handle.read()
    except (OSError, UnicodeDecodeError):
        return [], ["server_source_missing"]
    assets, problems = [], []
    base = os.path.dirname(host)
    for relative in EMBEDDED_TEXT.findall(text):
        path = os.path.normpath(os.path.join(base, relative))
        inside = os.path.relpath(path, root)
        if os.path.isabs(relative) or inside == os.pardir or inside.startswith(os.pardir + os.sep):
            problems.append("web_asset_path_invalid:" + relative)
            continue
        inside = inside.replace(os.sep, "/")
        if inside not in assets:
            assets.append(inside)
    if not assets and not problems:
        problems.append("web_assets_not_found")
    return assets, problems


def read_server(path):
    """The placed server binary: a regular, executable file nobody else can write."""
    try:
        info = os.lstat(path)
    except OSError:
        return None, ["server_binary_missing"]
    if not stat.S_ISREG(info.st_mode):
        return None, ["server_binary_not_regular"]
    if info.st_size > MAX_SERVER_BYTES:
        return None, ["server_binary_too_large"]
    problems = []
    if not info.st_mode & 0o100:
        problems.append("server_binary_not_executable")
    if info.st_mode & 0o022 or info.st_uid not in (0, os.geteuid()):
        problems.append("server_binary_identity_invalid")
    try:
        with open(path, "rb") as handle:
            return handle.read(), problems
    except OSError:
        return None, problems + ["server_binary_unreadable"]


def compiled_in(data, binary):
    return {"sha256": hashlib.sha256(data).hexdigest(), "bytes": len(data),
            "embedded_in_server": binary is not None and data in binary}


def deployment_manifest(target, pins, home, here, server):
    """Verifies the installed sidecar (as `--check`), the checkout and the placed server
    binary, and returns the manifest that binds them with the problems found. The
    manifest is only meant to be written when there is no problem."""
    checked = verify_installed(target, pins, home, here)
    problems = list(checked["problems"])
    root = checkout_root(here)
    source, found = source_state(root)
    problems += found
    binary, found = read_server(server)
    problems += found

    web_assets = []
    assets, found = embedded_web_assets(root) if root is not None else ([], [])
    problems += found
    for relative in assets:
        try:
            with open(os.path.join(root, relative), "rb") as handle:
                row = dict(path=relative, **compiled_in(handle.read(), binary))
        except OSError:
            problems.append("web_asset_missing:" + relative)
            continue
        web_assets.append(row)
        if not row["embedded_in_server"]:
            problems.append("web_asset_not_embedded:" + relative)

    sidecar_files = []
    for name in SOURCE_FILES:
        try:
            with open(os.path.join(here, name), "rb") as handle:
                row = dict(name=name, **compiled_in(handle.read(), binary))
        except OSError:
            problems.append("sidecar_source_missing:" + name)
            continue
        sidecar_files.append(row)
        if not row["embedded_in_server"]:
            problems.append("sidecar_source_not_embedded:" + name)

    versions = {"node": pins["node"]["version"], "claude_code": pins["claude_code"]["version"]}
    host_programs = [
        {"role": role, "version": versions.get(role), "path": shown(path, home), "sha256": want, "outcome": row["outcome"]}
        for (role, path, want), row in zip(host_files(pins, home), checked["host"])
    ]
    manifest = {
        "schema": MANIFEST_SCHEMA, "role": "diagnostic", "acceptance_eligible": False, "release_proof": False,
        "source": source,
        "server": {"path": shown(server, home), "sha256": hashlib.sha256(binary).hexdigest() if binary is not None else None,
                   "bytes": len(binary) if binary is not None else None},
        # What binds the binary to the source: each of these files is inside it byte for byte.
        # The rest of the binary is bound to `source.commit` only by the build procedure.
        "web_assets": web_assets,
        "sidecar": {
            "id": install_id(here), "path": shown(target, home), "install_schema": INSTALL_SCHEMA,
            "source_files": sidecar_files,
            "node_modules_tree_sha256": checked["node_modules_tree_sha256"], "dependency_files": checked["dependency_files"],
            "sdk": {key: pins["sdk"][key] for key in ("name", "version", "integrity")},
            "zod": {key: pins["zod"][key] for key in ("version", "integrity")},
        },
        "host_programs": host_programs,
        "credentials": "none_read_or_recorded",
    }
    return manifest, problems


def write_new(path, data):
    """Writes `data` to `path` as a new file: complete or not at all, never over an
    existing file (FileExistsError)."""
    directory = os.path.dirname(os.path.abspath(path))
    handle, temporary = tempfile.mkstemp(prefix=".manifest-", dir=directory)
    try:
        with os.fdopen(handle, "wb") as out:
            out.write(data)
            out.flush()
            os.fsync(out.fileno())
        os.chmod(temporary, 0o644)
        os.link(temporary, path)
    finally:
        os.unlink(temporary)


def main():
    parser = argparse.ArgumentParser(description="Install the fixed Kagiroi Claude sidecar.")
    parser.add_argument("--root", help="install root (default: ~/.local/share/kagiroi/claude-sidecar)")
    parser.add_argument("--fetch", action="store_true", help="let npm download the pinned packages (default: offline, from npm's cache)")
    parser.add_argument("--check", action="store_true", help="verify an existing install and change nothing")
    parser.add_argument("--digest", action="store_true", help="print the dependency tree digest of a fresh npm ci and install nothing")
    parser.add_argument("--manifest-out", help="verify as --check, then write the deployment manifest to this new file (never replaced); installs nothing")
    parser.add_argument("--server-binary", help="the placed server binary the manifest binds (required with --manifest-out)")
    args = parser.parse_args()
    if bool(args.manifest_out) != bool(args.server_binary):
        parser.error("--manifest-out and --server-binary are given together")
    if args.manifest_out and (args.fetch or args.digest):
        parser.error("--manifest-out only verifies; it does not install or fetch")

    home = os.environ.get("HOME", "")
    if not os.path.isabs(home):
        raise SystemExit("home_unavailable")
    with open(os.path.join(HERE, "pins.json"), "rb") as handle:
        pins = json.loads(handle.read())
    root = os.path.abspath(args.root) if args.root else os.path.join(home, ".local/share/kagiroi/claude-sidecar")
    identity = install_id(HERE)
    target = os.path.join(root, identity)
    report = {
        "schema": INSTALL_SCHEMA, "role": "diagnostic", "acceptance_eligible": False, "release_proof": False,
        "id": identity, "path": target.replace(home, "~"), "network": "npm_registry" if args.fetch else "not_used",
    }

    if args.manifest_out:
        out = os.path.abspath(args.manifest_out)
        manifest, problems = deployment_manifest(target, pins, home, HERE, os.path.abspath(args.server_binary))
        data = (json.dumps(manifest, indent=1, sort_keys=True) + "\n").encode()
        if not problems:
            try:
                write_new(out, data)
            except FileExistsError:
                problems.append("manifest_exists")
            except OSError:
                problems.append("manifest_unwritable")
        report.update({"problems": problems, "manifest": manifest,
                       "outcome": "manifest_written" if not problems else "invalid",
                       "manifest_file": {"path": shown(out, home), "sha256": hashlib.sha256(data).hexdigest()} if not problems else None})
        print(json.dumps(report, indent=1, sort_keys=True))
        return 0 if not problems else 1

    if args.check or (os.path.isfile(os.path.join(target, "install.json")) and not args.digest):
        report.update(verify_installed(target, pins, home))
        report["outcome"] = "verified" if not report["problems"] else "invalid"
        print(json.dumps(report, indent=1, sort_keys=True))
        return 0 if not report["problems"] else 1

    os.makedirs(root, mode=0o755, exist_ok=True)
    staging = os.path.join(root, ".staging-%d" % os.getpid())
    shutil.rmtree(staging, ignore_errors=True)
    os.mkdir(staging, 0o755)
    try:
        for name in SOURCE_FILES:
            shutil.copyfile(os.path.join(HERE, name), os.path.join(staging, name))
        code, tail = npm_ci(staging, pins, args.fetch)
        if code != 0:
            report.update({"outcome": "dependencies_unavailable", "npm_exit": code, "npm_output_tail": tail})
            print(json.dumps(report, indent=1, sort_keys=True))
            return 1
        # npm's own bookkeeping file names nothing the sidecar loads and is not part of the pinned tree.
        hidden = os.path.join(staging, "node_modules", ".package-lock.json")
        if os.path.isfile(hidden):
            os.unlink(hidden)
        lock_down(staging)
        digest, files = tree_digest(os.path.join(staging, "node_modules"))
        report.update({"node_modules_tree_sha256": digest, "dependency_files": files})
        if args.digest:
            report["outcome"] = "digest_only"
            print(json.dumps(report, indent=1, sort_keys=True))
            return 0
        if digest != pins["node_modules_tree_sha256"]:
            report["outcome"] = "dependency_tree_differs"
            print(json.dumps(report, indent=1, sort_keys=True))
            return 1
        host = check_host(pins, home)
        report["host"] = host
        problems = ["host_" + row["role"] + "_" + row["outcome"] for row in host if row["outcome"] != "match"]
        report["problems"] = problems
        with open(os.path.join(staging, "install.json"), "w") as handle:
            json.dump({"schema": INSTALL_SCHEMA, "id": identity, "node_modules_tree_sha256": digest, "dependency_files": files,
                       "network": report["network"]}, handle, indent=1, sort_keys=True)
            handle.write("\n")
        os.chmod(os.path.join(staging, "install.json"), 0o644)
        os.rename(staging, target)
        report["outcome"] = "installed" if not problems else "installed_host_pins_unmet"
        print(json.dumps(report, indent=1, sort_keys=True))
        return 0 if not problems else 1
    finally:
        shutil.rmtree(staging, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
