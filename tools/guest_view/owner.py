"""Owner-selected access to one bounded local observation, without a socket."""

import contextlib
import json
import os
from pathlib import Path
import re
import secrets
import stat
import sys
import time

from guest_mcp import MAX_VIEW, SECTIONS, screen_available
from probe import digest, encode
from sampling import number, parse_view, require
from scope import DIAGNOSTIC, MAX_SAMPLES

MAX_SECONDS = 900
SHARES = (*SECTIONS[1:], "files", "text")
NS = 1_000_000_000
LIFETIME = ("Each new connection is limited by the original export deadline. "
            "Revoke the local view to end access sooner.")


def selection(names):
    """The overview is always visible. Never infer permission from a client request."""
    require(type(names) in (list, tuple) and all(type(item) is str for item in names))
    if list(names) == ["all"]:
        return list(SHARES)
    require(set(names) <= set(SHARES) and len(set(names)) == len(names))
    require("text" not in names or "files" in names)
    return [item for item in SHARES if item in names]


def selected_view(view, policy):
    """Filter *before* routing to tools, search and resources. The disk is private."""
    share = policy["share"]
    sections = view["sections"]
    overview = dict(sections["overview"])
    if "processes" not in share:
        overview.pop("observer_pid")
    if "files" not in share:
        overview.pop("partial_or_unavailable")
    allowed = {"overview": overview, **{k: sections[k] for k in share if k in sections}}
    files = []
    if "files" in share:
        files = view["files"]
        if "text" not in share:
            files = [{k: v for k, v in row.items() if k != "text"} for row in files]
    return {**view, "sections": allowed, "files": files}


def check_dir(root, directory):
    # Do not resolve the owner's requested leaf *into* another inspection.
    directory = Path(os.path.abspath(directory))
    root = Path(os.path.abspath(root))
    require(root.resolve(strict=True) == root and directory.is_relative_to(root)
            and directory != root and directory.resolve(strict=False) == directory)
    return directory


def _private(info, kind):
    require(kind(info.st_mode) and info.st_uid == os.geteuid()
            and info.st_mode & 0o077 == 0)


@contextlib.contextmanager
def open_dir(directory):
    fd = os.open(directory, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        _private(os.fstat(fd), stat.S_ISDIR)
        yield fd
    finally:
        os.close(fd)


def stamp(info):
    return info.st_dev, info.st_ino, info.st_mtime_ns, info.st_ctime_ns, info.st_size


def read_file(parent, name, maximum):
    fd = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=parent)
    with os.fdopen(fd, "rb") as f:
        info = os.fstat(f.fileno())
        _private(info, stat.S_ISREG)
        require(info.st_nlink == 1 and info.st_size <= maximum)
        data = f.read(maximum + 1)
        require(len(data) == info.st_size and stamp(os.fstat(f.fileno())) == stamp(info))
    require(stamp(os.stat(name, dir_fd=parent, follow_symlinks=False)) == stamp(info))
    return data, info


def put(directory, name, value, *, replace=False):
    payload = encode(value)
    require(len(payload) <= MAX_VIEW)
    with open_dir(directory) as parent:
        temp = ".next-" + secrets.token_hex(12) if replace else name
        fd = os.open(temp, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600, dir_fd=parent)
        with os.fdopen(fd, "wb") as f:
            f.write(payload)
        if replace:
            os.replace(temp, name, src_dir_fd=parent, dst_dir_fd=parent)
    return digest(payload)


def descriptor(session, follow, *, screen, samples, share=(), ttl=MAX_SECONDS, issued=None):
    require(type(session) is str and re.fullmatch("[0-9a-f]{64}", session))
    require(type(follow) is bool and type(screen) is bool and number(samples, 1, MAX_SAMPLES))
    require(number(ttl, 1, MAX_SECONDS))
    if issued is None:
        issued = time.time_ns()
    require(number(issued, 1, (1 << 63) - 1))
    return {"schema": "kagiroi.guest.export.v1", "session": session, "follow": follow,
            "screen": screen, "samples": samples, "share": selection(share),
            "issued_unix_ns": issued, "ttl_seconds": ttl,
            "effect_class": "local_read_only", "authorization_mode": "explicit_local_launch",
            "scope": "guest_snapshot", "evidence_root": "view.json",
            "rollback": "revoke_local_view", **DIAGNOSTIC}


class Revoked(PermissionError):
    """The local owner has explicitly withdrawn this observation."""


class Expired(PermissionError):
    """The lifetime of the observation or the individual connection ended."""


def unrevoked(parent):
    try:
        os.stat("revoked.json", dir_fd=parent, follow_symlinks=False)
    except FileNotFoundError:
        return
    raise Revoked("guest observation withdrawn")


def policy_file(parent, session):
    """Historical integrity is independent of the right to serve a current request."""
    raw, info = read_file(parent, "export.json", 2048)
    data = json.loads(raw)
    require(type(data) is dict)
    policy = descriptor(session, data.get("follow"), screen=data.get("screen"),
                        samples=data.get("samples"), share=data.get("share"),
                        ttl=data.get("ttl_seconds"), issued=data.get("issued_unix_ns"))
    require(raw == encode(policy))
    return policy, stamp(info)


def authority(parent, session):
    unrevoked(parent)
    return policy_file(parent, session)


def revoke(directory, session):
    with open_dir(directory) as fd:
        authority(fd, session)
        flag = os.open("revoked.json", os.O_CREAT | os.O_WRONLY | os.O_EXCL | os.O_NOFOLLOW,
                       0o600, dir_fd=fd)
        with os.fdopen(flag, "wb") as out:
            out.write(encode({"session": session, "action": "revoke_local_view", **DIAGNOSTIC}))
            out.flush()
            os.fsync(out.fileno())


def client(directory, session, export_sha, sha=None):
    require(re.fullmatch("[0-9a-f]{64}", export_sha))
    args = ["-I", "-S", "-B", str(Path(__file__).with_name("guest_view.py").resolve()),
            "serve", str(directory), "--session", session, "--export-sha256", export_sha]
    args += ["--sha256", sha] if sha else ["--follow"]
    return {"mcpServers": {"kagiroi": {"command": sys.executable, "args": args}}}


class Provider:
    """One explicit attachment. Recheck policy, expiry and data for every request."""

    def __init__(self, directory, session, sha, seconds, *, export_sha):
        self.directory = directory
        self.session = session
        self.sha = sha
        require(number(seconds, 1, MAX_SECONDS))
        require(sha is None or re.fullmatch("[0-9a-f]{64}", sha))
        self.started = time.time_ns()
        with open_dir(directory) as parent:
            self.policy, self.anchor = authority(parent, session)
            require(digest(encode(self.policy)) == export_sha)
            require(self.policy["follow"] or sha is not None)
            issued = self.policy["issued_unix_ns"]
            self.wall_end = min(self.started + seconds * NS, issued + self.policy["ttl_seconds"] * NS)
            require(self.started >= issued)
            self.deadline = time.monotonic() + (self.wall_end - self.started) / NS
            info = os.fstat(parent)
            self.identity = info.st_dev, info.st_ino
            self.bound = None
            self._valid(parent)
            if self.sha is not None:
                self.bound = stamp(read_file(parent, "view.json", MAX_VIEW)[1])

    def _valid(self, parent):
        info = os.fstat(parent)
        require((info.st_dev, info.st_ino) == self.identity)
        require(authority(parent, self.session) == (self.policy, self.anchor))
        if not (self.started <= time.time_ns() < self.wall_end and time.monotonic() < self.deadline):
            raise Expired("guest observation expired")

    def __call__(self):
        with open_dir(self.directory) as parent:
            self._valid(parent)
            raw, info = read_file(parent, "view.json", MAX_VIEW)
            if self.sha:
                require(stamp(info) == self.bound and digest(raw) == self.sha)
            value = parse_view(raw, self.policy, saved=self.sha is not None)
            if self.policy["screen"]:
                require(screen_available(value["screen"], appliance=True))
            if self.sha is None:
                require(0 <= time.time_ns() - info.st_mtime_ns < 8 * NS)
            result = selected_view(value, self.policy)
            self._valid(parent)
            return result


def active(directory, session, expected):
    """Do not issue client settings when the owner already withdrew during capture."""
    with open_dir(directory) as parent:
        try:
            policy, _ = authority(parent, session)
        except Revoked:
            return False
    require(digest(encode(policy)) == expected)
    issued = policy["issued_unix_ns"]
    return issued <= time.time_ns() < issued + policy["ttl_seconds"] * NS


def local_status(directory, report):
    """Is a new saved-view attachment usable now? This is independent of replay."""
    try:
        session, sha, policy_sha = report["session"], report["view_sha256"], report["export_sha256"]
        provider = Provider(directory, session, sha, MAX_SECONDS, export_sha=policy_sha)
        with open_dir(directory) as parent:
            raw, _ = read_file(parent, "client.json", 16384)
            require(raw == encode(client(directory, session, policy_sha, sha)))
        provider()
    except Revoked:
        return "revoked"
    except Expired:
        return "expired"
    except (OSError, ValueError, KeyError, TypeError, RecursionError):
        return "unavailable"
    return "available"
