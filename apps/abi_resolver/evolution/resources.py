"""Strictly temporary package data in an isolated, single-launch guest."""
from contextlib import contextmanager
import os
import re
import stat

from probe import ROOT, digest, encode, read


SHARE = "/usr/share/"
PREFIX = ROOT + "/share/"
MAX_FILE = 4 << 20
MAX_TOTAL = 16 << 20
MAX_FILES = 1024
FORMATS = (".xml", ".json", ".txt", ".csv", ".dat", ".tsv")
RESERVED = frozenset(("bin", "sbin", "etc", "lib", "doc", "doc-base", "info", "man", "locale",
                      "common-licenses", "applications", "bash-completion", "dbus-1",
                      "glib-2.0", "mime", "systemd", "icons", "fonts", "themes", "zoneinfo"))


def accepted(name):
    if not isinstance(name, str) or len(name) > 224:
        return False
    pieces = name.split("/")
    return (2 <= len(pieces) <= 6 and pieces[0].lower() not in RESERVED
            and name.lower().endswith(FORMATS)
            and all(re.fullmatch("[A-Za-z0-9][A-Za-z0-9_+.-]{0,95}", part) and not part.endswith(".")
                    for part in pieces))


def validate(files):
    if not isinstance(files, dict) or not 0 < len(files) <= MAX_FILES:
        raise ValueError("invalid data set")
    total = 0
    roots = set()
    paths = {}
    for name, item in files.items():
        if (not accepted(name) or not isinstance(item, dict)
                or set(item) != {"bytes", "sha256", "package"}
                or type(item["bytes"]) is not int or not 0 < item["bytes"] <= MAX_FILE
                or any(not isinstance(item[k], str) or not re.fullmatch("[0-9a-f]{64}", item[k])
                       for k in ("sha256", "package"))):
            raise ValueError("invalid data object")
        parts = name.split("/")
        roots.add(parts[0])
        total += item["bytes"]
        for i in range(1, len(parts) + 1):
            path = "/".join(parts[:i])
            kind = (path, i == len(parts))
            if paths.setdefault(path.lower(), kind) != kind:
                raise ValueError("ambiguous data path")
    if len(roots) > 32 or total > MAX_TOTAL:
        raise ValueError("package data exceeds its budget")
    return sorted(roots)


def verify_files(prefix, files):
    for name, item in files.items():
        path = prefix + name
        attrs = os.lstat(path)
        if (not stat.S_ISREG(attrs.st_mode) or attrs.st_size != item["bytes"]
                or digest(read(path)) != item["sha256"]):
            raise ValueError("changed package data")


def receipt(table, phase):
    return {"event": "package-data", "state": phase, "effect_class": "temporary_guest_links",
            "authorization_mode": "explicit_local_debian_inputs", "scope": "one_offline_execution",
            "evidence_root": "/home/abi-report.bin", "rollback": "unlink_owned_then_discard_vm",
            "targets": [SHARE + root for root in validate(table["files"])],
            "manifest": digest(encode(table))}


def _directory(name):
    if not stat.S_ISDIR(os.lstat(name).st_mode):
        raise ValueError("expected a real guest directory")


def _require_absent(path):
    try:
        os.lstat(path)
    except FileNotFoundError:
        return
    raise FileExistsError("unexpected data mapping")


@contextmanager
def mounted(io, cfg):
    """Only the constant guest prefix is eligible. Never replace a mapping."""
    table = cfg.get("data")
    if table is None:
        yield
        return
    uname = os.uname()
    if (cfg.get("role") != "execute" or len(cfg["cases"]) != 1
            or (uname.sysname, uname.nodename, uname.release, uname.machine)
            != ("Linux", "kagiroi", "6.1.0-kagiroi", "aarch64")
            or __file__ != ROOT + "/evolution/resources.py"):
        raise ValueError("package data requires the private execution guest")
    with temporary_links(table):
        io.expect(receipt(table, "installed"))
        yield
    io.expect(receipt(table, "removed"))


@contextmanager
def temporary_links(table):
    """Fixed guest prefix. Both supervisors must verify their particular VM first."""
    if __file__ != ROOT + "/evolution/resources.py":
        raise ValueError("expected a guest resource directory")
    files = table["files"]
    roots = validate(files)
    _directory("/usr")
    _directory("/usr/share")
    _directory(PREFIX.rstrip("/"))
    for key in roots:
        _directory(PREFIX + key)
        _require_absent(SHARE + key)
    verify_files(PREFIX, files)
    installed = []
    try:
        for key in roots:
            os.symlink(PREFIX + key, SHARE + key)
            installed.append(key)
        verify_files(SHARE, files)
        yield
    finally:
        # Refuse to unlink any path replaced by the application. A failed
        # cleanup cannot produce a completed journal. The VM is disposable.
        for key in reversed(installed):
            _directory("/usr")
            _directory("/usr/share")
            if os.readlink(SHARE + key) != PREFIX + key:
                raise RuntimeError("changed data mapping")
            os.unlink(SHARE + key)
            _require_absent(SHARE + key)
    for key in roots:
        _directory(PREFIX + key)
    verify_files(PREFIX, files)
