#!/usr/bin/python3.11 -I
# SPDX-License-Identifier: Apache-2.0
"""Manage named packages in the guest user profile with the P2 store CLI."""
from contextlib import contextmanager
import ctypes
import errno
import json
import os
from pathlib import Path
import re
import runpy
import shutil
import socket
import subprocess
import sys
import tempfile
import time

CATALOG = Path("/usr/share/kagiroi/pkg/catalog")
PROFILE = Path("/home/dawn/.local/share/kagiroi/pkg")
SOCKET = "/run/user/0/kagi-run"
USAGE = "pkg install|uninstall|show <name> [--user] [--json] | pkg list --user [--json]"


def valid_name(name):
    return isinstance(name, str) and re.fullmatch(r"[a-z0-9][a-z0-9+._-]{0,63}", name) is not None


class StoreError(ValueError):
    def __init__(self, message):
        super().__init__(message)
        self.code = next((line[5:] for line in message.splitlines() if line.startswith("code=")), None)


class PackageStore:
    def __init__(self, root, tool="/usr/bin/kagiroi-pkg"):
        self.root = root
        self.tool = tool

    def command(self, *args):
        process = subprocess.run([self.tool, *args], input=b"", capture_output=True)
        if process.returncode:
            raise StoreError(process.stderr.decode(errors="replace").strip() or "kagiroi-pkg failed")
        return json.loads(process.stdout)

    def packages(self):
        if not self.root.exists():
            return []
        if not (self.root / "store.toml").is_file():
            raise ValueError("invalid user package store")
        report = self.command("store", "list", "--store", self.root, "--profile", "user")
        if report["schema"] != "kagiroi.pkg.store_list.v1":
            raise ValueError("unexpected package manager reply")
        return report["packages"]

    def find(self, name):
        return next((item for item in self.packages() if item["name"] == name), None)

    def ensure_store(self):
        if self.root.exists():
            return
        self.root.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(prefix=".pkg-init-", dir=self.root.parent) as staging:
            empty = Path(staging) / "store"
            self.command("store", "init", "--store", empty, "--arch", "aarch64")
            try:
                empty.rename(self.root)
            except OSError:
                if not (self.root / "store.toml").is_file():
                    raise

    def add(self, name, packed, report):
        if report.get("schema") != "kagiroi.pkg.pack.v1" or report.get("package") != name:
            raise ValueError("package manifest differs from the requested name")
        self.ensure_store()
        try:
            self.command("store", "add", "--store", self.root, "--profile", "user", packed)
            state = "installed"
        except StoreError as exc:
            if exc.code != "PKG_TOOL_NO_CHANGE":
                raise
            state = "already_installed"
        current = self.find(name)
        if not current or current["id"] != report["id"]:
            raise ValueError("package manager did not select the verified package")
        return state, current

    def remove(self, name):
        if self.find(name) is None:
            return "already_uninstalled"
        try:
            self.command("store", "remove", "--store", self.root, "--profile", "user", name)
        except StoreError as exc:
            if exc.code != "PKG_TOOL_NOT_IN_GENERATION":
                raise
            return "already_uninstalled"
        return "uninstalled"


@contextmanager
def disk_stage(parent):
    parent.mkdir(parents=True, exist_ok=True)
    try:
        with tempfile.TemporaryDirectory(prefix=".pkg-work-", dir=parent) as tmp:
            yield Path(tmp)
    finally:
        fd = os.open(parent, os.O_RDONLY | os.O_DIRECTORY)
        try:
            os.fsync(fd)
        finally:
            os.close(fd)


@contextmanager
def local_bundle(path, parent):
    # Freeze the manifest, signature and tree that name the requested package
    # before verifying and committing it. The store checks object contents by digest.
    with disk_stage(parent) as work:
        directory = work / "package.kpkg"
        directory.mkdir()
        for name in ("manifest.toml", "tree", "signature.toml"):
            member = path / name
            if name == "signature.toml" and not member.exists():
                continue
            if member.is_symlink() or not member.is_file():
                raise ValueError(f"invalid local package member: {name}")
            shutil.copyfile(member, directory / name)
        objects = directory / "objects"
        objects.mkdir()
        source_objects = path / "objects"
        if source_objects.is_symlink() or not source_objects.is_dir():
            raise ValueError("invalid local package object directory")
        for obj in source_objects.iterdir():
            if not re.fullmatch(r"sha256-[0-9a-f]{64}", obj.name) or obj.is_symlink() or not obj.is_file():
                raise ValueError("invalid local content-addressed object")
            os.link(obj, objects / obj.name)
        yield directory


def result(name, state, item=None, metadata=None):
    return {"schema": "kagiroi.pkg.source.v1", "state": state, "name": name,
            "package_id": item["id"] if item else None, **(metadata or {})}


def operate(action, name, store, catalog=CATALOG, say=lambda text: None):
    if action == "list" and name is None:
        return {"schema": "kagiroi.pkg.user_packages.v1", "profile": "user", "packages": store.packages()}
    if action not in ("install", "uninstall", "show") or not valid_name(name):
        raise ValueError(USAGE)
    if action == "uninstall":
        return result(name, store.remove(name))

    directory = catalog / name
    packed = directory / "package.kpkg"
    provider_path = directory / "prepare.py"
    source_path = directory / "source.json"
    current = store.find(name)
    if provider_path.is_file():
        source = json.loads(source_path.read_bytes())
        if source["name"] != name:
            raise ValueError("source catalogue name mismatch")
        provider = runpy.run_path(str(provider_path))
        metadata = provider["receipt"](source)
        if current and current["version"] == source["version"]:
            store.command("store", "verify", "--store", store.root)
            provider["verify_installed"](source, store.root / "objects")
            return result(name, "already_installed" if action == "install" else "installed", current, metadata)
        if action == "install":
            with disk_stage(store.root.parent) as work:
                layout = work / "tree"
                layout.mkdir()
                input_kind, payload = provider["prepare"](source, layout, store.root / "objects", say)
                bundle = work / "package.kpkg"
                info = store.command("pack", "--manifest", directory / "kagiroi-package.toml",
                                     input_kind, payload, "--key", "none", "--out", bundle)
                if info.get("version") != source["version"]:
                    raise ValueError("package version differs from the catalogue")
                shutil.rmtree(layout)
                if input_kind == "--from-tar":
                    payload.unlink()
                state, current = store.add(name, bundle, info)
        else:
            state = "available"
        return result(name, state, current, metadata)

    if action == "show" and current:
        return result(name, "installed", current, {"version": current["version"]})

    def use_bundle(path):
        info = store.command("verify-package", path)
        if info.get("package") != name:
            raise ValueError("package manifest differs from the requested name")
        if action == "show":
            return result(name, "available", metadata={"version": info["version"]})
        state, item = store.add(name, path, info)
        return result(name, state, item, {"version": item["version"]})

    if packed.is_dir():
        return use_bundle(packed)
    # User-supplied P2 bundles are data. Only the read-only image can supply a provider.
    local = store.root.parent / "inbox" / (name + ".kpkg")
    if local.is_symlink() or not local.is_dir():
        raise ValueError(f"package not found: {name}")
    with local_bundle(local, store.root.parent) as snapshot:
        return use_bundle(snapshot)


def attach_workspace():
    call = ctypes.CDLL(None, use_errno=True).syscall
    call.restype = ctypes.c_long
    deadline = time.monotonic() + 15
    while call(654, 1, 0, 0, 0, 0, 0) < 0:
        error = ctypes.get_errno()
        # The preceding job's nomination can still be visible until DisplayOS
        # receives this spawn response and authorizes this exact PID.
        if error not in (errno.EAGAIN, errno.EPERM) or time.monotonic() >= deadline:
            raise OSError(error, "could not attach the package disk workspace")
        time.sleep(0.02)
    # Enter the private workspace before operating on its mounted home. The
    # disk and private paths carry the same workspace generation in st_dev.
    os.chdir("/tmp")
    if os.stat("/home").st_dev != os.stat("/tmp").st_dev:
        raise OSError(errno.ENODEV, "the package home volume is not mounted in this workspace")


def parse(args):
    args = list(args)
    as_json = bool(args and args[-1] == "--json")
    if as_json:
        args.pop()
    if args == ["list", "--user"]:
        return "list", None, as_json
    if args[-1:] == ["--user"]:
        args.pop()
    if len(args) != 2 or args[0] not in ("install", "uninstall", "show") or not valid_name(args[1]):
        raise ValueError(USAGE)
    return args[0], args[1], as_json


def execute(args, output, progress, *, nominated=False, error=None):
    if args in (["-h"], ["--help"]):
        output(USAGE)
        return 0
    report_error = output if "--json" in args or error is None else error
    try:
        action, name, as_json = parse(args)
    except ValueError as exc:
        report_error(json.dumps({"schema":"kagiroi.pkg.source.v1","state":"failed","error":str(exc)})
                     if "--json" in args else str(exc))
        return 2
    try:
        if nominated:
            attach_workspace()
        else:
            # A normal Linux child inherits its parent's protected workspace.
            # Only the independently spawned Dawn worker receives a new nomination.
            os.chdir("/tmp")
            home = os.stat("/home").st_dev
            if home != os.stat("/tmp").st_dev or home == os.stat("/").st_dev:
                raise OSError(errno.ENODEV, "pkg requires the mounted guest user workspace")
        report = operate(action, name, PackageStore(PROFILE), say=progress)
        if as_json:
            output(json.dumps(report, ensure_ascii=False, separators=(",", ":")))
        elif action == "list":
            output("\n".join(f"{p['name']} {p['version']}" for p in report["packages"]) or "(empty)")
        else:
            version = report.get("version")
            output(f"{name}{' ' + version if version else ''}: {report['state']}")
        return 0
    except (OSError, ValueError, KeyError) as exc:
        error = {"schema":"kagiroi.pkg.source.v1","state":"failed","name":name,"error":str(exc)}
        report_error(json.dumps(error, ensure_ascii=False, separators=(",", ":")) if as_json else str(exc))
        return 1


def terminal(args):
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as peer:
        peer.connect(SOCKET)
        def tell(kind, payload):
            peer.sendall(kind + len(payload).to_bytes(2, "big") + payload)
        def say(line):
            for part in line.splitlines() or [""]:
                payload = (part + "\n").encode()
                for pos in range(0, len(payload), 8192):
                    tell(b"O", payload[pos:pos+8192])
                print(part, file=sys.stderr, flush=True)
        tell(b"P", str(os.getpid()).encode())
        status = execute(args, say, say if "--json" not in args else lambda _: None, nominated=True)
        tell(b"X", f"{status} 0".encode())
        return status


if __name__ == "__main__":
    args = sys.argv[1:]
    if args[:1] == ["--dawn"]:
        sys.exit(terminal(args[1:]))
    def stderr(text):
        print(text, file=sys.stderr)
    sys.exit(execute(args, print, stderr, error=stderr))
