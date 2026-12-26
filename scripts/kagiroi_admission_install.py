#!/usr/bin/env python3
"""Seal the finite admission bootstrap already built by the trusted broker.

Preparation (under the current shared hostslot):
  out/broker/bin/kagiroi-broker --scope admission-bootstrap-build \
    --execution-class authority-free-local-diagnostic --timeout-secs 600 -- \
    cargo build --package kagiroi_host_admission --features bootstrap \
      --bin kagiroi-admission-bootstrap

This script does not run Cargo, switch shared policy or edit the external
hostslot. It publishes a checkout-bound, single-link copy and an entry lock.
"""
import hashlib
import json
import os
from pathlib import Path
import secrets
import shutil
import stat
import subprocess
import sys

ENTRY = 'out/admission/bin/kagiroi-admission-bootstrap'
BUILT = 'out/cargo/debug/kagiroi-admission-bootstrap'
LOCK = 'out/admission/entry-lock.v1.json'
SCHEMA = 'kagiroi.host_admission.bootstrap_entry.v1'
# The ledger the bootstrap's own admission crate writes
# (crates/kagiroi_host_admission/src/lib.rs `SCHEMA`); the installer accepts
# exactly this version, never an older or newer one.
LEDGER_SCHEMA = 'kagiroi.host_ram.ledger.v4'


class Blocked(Exception):
    pass


def git(root, *argv):
    done = subprocess.run(['/usr/bin/git', *argv], cwd=root, stdin=subprocess.DEVNULL,
                          capture_output=True, check=False, timeout=30)
    if done.returncode:
        raise Blocked('admission_source_query_failed')
    return done.stdout


def source(root):
    if git(root, 'status', '--porcelain=v1', '-z', '--untracked-files=all', '--ignored=no'):
        raise Blocked('admission_source_dirty')
    tree = git(root, 'rev-parse', '--verify', 'HEAD^{tree}')
    return {'head': git(root, 'rev-parse', '--verify', 'HEAD').decode().strip(),
            'tree': tree.decode().strip(), 'source_generation': hashlib.sha256(tree).hexdigest()}


def identity(meta):
    return (meta.st_dev, meta.st_ino, meta.st_nlink, meta.st_uid, meta.st_mode,
            meta.st_size, meta.st_mtime_ns, meta.st_ctime_ns)


def binary_digest(path, require_single_link):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    try:
        before = os.fstat(fd)
        if (not stat.S_ISREG(before.st_mode) or before.st_uid != os.geteuid()
                or stat.S_IMODE(before.st_mode) & 0o022
                or require_single_link and before.st_nlink != 1):
            raise Blocked('admission_binary_identity_invalid')
        digest = hashlib.sha256()
        while True:
            data = os.read(fd, 1 << 20)
            if not data:
                break
            digest.update(data)
        if identity(before) != identity(os.fstat(fd)) or identity(before) != identity(path.lstat()):
            raise Blocked('admission_binary_changed')
        return digest.hexdigest()
    finally:
        os.close(fd)


def private_directory(root, relative):
    current = root
    for component in Path(relative).parts:
        current = current / component
        if not current.exists():
            current.mkdir(mode=0o700)
        meta = current.lstat()
        if not stat.S_ISDIR(meta.st_mode) or meta.st_uid != os.geteuid() or meta.st_mode & 0o022:
            raise Blocked('admission_install_path_invalid')
    return current


def publish(path, value):
    temporary = path.with_name('.' + path.name + '.' + secrets.token_hex(16))
    fd = os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    try:
        raw = (json.dumps(value, sort_keys=True) + '\n').encode()
        with os.fdopen(fd, 'wb', closefd=False) as file:
            file.write(raw)
            file.flush()
            os.fsync(fd)
    finally:
        os.close(fd)
    os.replace(temporary, path)
    directory = os.open(path.parent, os.O_RDONLY)
    try:
        os.fsync(directory)
    finally:
        os.close(directory)


def install(root):
    before = source(root)
    built = root / BUILT
    built_digest = binary_digest(built, False)
    query = subprocess.run([str(built), '--contract'], cwd=root, stdin=subprocess.DEVNULL,
                           capture_output=True, check=False, timeout=30)
    if query.returncode or len(query.stdout) > 1 << 20:
        raise Blocked('admission_contract_unavailable')
    contract = json.loads(query.stdout)
    supervisor = root / 'crates/kagiroi_task_runtime/src/supervisor_tree.py'
    supervisor_digest = hashlib.sha256(supervisor.read_bytes()).hexdigest()
    if (contract.get('schema') != 'kagiroi.host_admission.bootstrap.v1'
            or contract.get('ledger_schema') != LEDGER_SCHEMA
            or contract.get('entry') != ENTRY or contract.get('supervisor_sha256') != supervisor_digest):
        raise Blocked('admission_contract_mismatch')
    directory = private_directory(root, 'out/admission/bin')
    temporary = directory / ('.install-' + secrets.token_hex(16))
    # Copy, never hardlink or reuse a mutable Cargo target as the installed entry.
    with built.open('rb') as original, temporary.open('xb') as destination:
        shutil.copyfileobj(original, destination)
        destination.flush()
        os.fsync(destination.fileno())
    temporary.chmod(0o700)
    if binary_digest(temporary, True) != built_digest or binary_digest(built, False) != built_digest:
        raise Blocked('admission_binary_changed_during_placement')
    if source(root) != before:
        raise Blocked('admission_source_changed')
    entry = root / ENTRY
    os.replace(temporary, entry)
    lock = {'schema': SCHEMA, 'checkout_root': str(root), 'entry': ENTRY,
            'binary_sha256': built_digest, 'supervisor_sha256': supervisor_digest,
            **before, 'acceptance_eligible': False, 'release_proof': False, 'direct_merge': False}
    publish(root / LOCK, lock)
    return {'schema': 'kagiroi.host_admission.install.v1', 'status': 'installed', **lock}


if __name__ == '__main__':
    try:
        if not sys.flags.isolated or not sys.flags.no_site or len(sys.argv) != 1:
            raise Blocked('isolated_exact_install_entry_required')
        root = Path(__file__).resolve().parents[1]
        if Path.cwd().resolve() != root:
            raise Blocked('admission_checkout_mismatch')
        print(json.dumps(install(root), sort_keys=True))
    except (Blocked, OSError, ValueError, subprocess.SubprocessError) as error:
        print(json.dumps({'schema': 'kagiroi.host_admission.install.v1', 'blocked': True,
                          'blocking_reason': str(error), 'acceptance_eligible': False,
                          'release_proof': False, 'direct_merge': False}))
        raise SystemExit(78)
