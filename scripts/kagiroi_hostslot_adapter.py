#!/usr/bin/env python3
"""Reviewed replacement entry for selected hostslot callers; no second ledger.

This adapter holds no slot/RAM reservation while the broker queues or joins.
The installed, current broker must declare owner-phase common admission. Shared
host cutover is a separate operation; adding this file does not perform it.
"""
import hashlib
import json
import os
from pathlib import Path
import stat
import subprocess
import sys

SCHEMA = 'kagiroi.host_admission.adapter.v1'
LEDGER_SCHEMA = 'kagiroi.host_ram.ledger.v4'
POLICY_CONTRACT = 'kagiroi.host_ram.policy.v3'
ENTRY_SCHEMA = 'kagiroi.host_admission.entry.v1'
MAX_JSON = 1024 * 1024


class Blocked(Exception):
    pass


def identity(metadata):
    return (metadata.st_dev, metadata.st_ino, metadata.st_mode, metadata.st_uid,
            metadata.st_nlink, metadata.st_size, metadata.st_mtime_ns, metadata.st_ctime_ns)


def unique(pairs):
    value = {}
    for key, item in pairs:
        if key in value:
            raise Blocked('duplicate_json_key')
        value[key] = item
    return value


def regular_read(path, limit=MAX_JSON, private=False):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    try:
        before = os.fstat(fd)
        if (not stat.S_ISREG(before.st_mode) or before.st_nlink != 1
                or before.st_uid != os.geteuid() or before.st_size > limit
                or stat.S_IMODE(before.st_mode) & (0o077 if private else 0o022)):
            raise Blocked('artifact_identity_invalid')
        chunks, count = [], 0
        while True:
            chunk = os.read(fd, min(1024 * 1024, limit + 1 - count))
            if not chunk:
                break
            chunks.append(chunk)
            count += len(chunk)
            if count > limit:
                raise Blocked('artifact_too_large')
        if identity(before) != identity(os.fstat(fd)) or identity(before) != identity(path.lstat()):
            raise Blocked('artifact_changed_during_read')
        return b''.join(chunks), identity(before)
    finally:
        os.close(fd)


def read_json(path, private=True):
    raw, _ = regular_read(path, private=private)
    try:
        value = json.loads(raw, object_pairs_hook=unique)
        if not isinstance(value, dict):
            raise Blocked('artifact_json_object_required')
        return value
    except (ValueError, TypeError) as error:
        raise Blocked('artifact_json_invalid') from error


def verify_ledger(path):
    if not path.exists():
        return 'unbound'
    value = read_json(path)
    if (value.get('schema') != LEDGER_SCHEMA or not isinstance(value.get('policy'), dict)
            or value['policy'].get('contract') != POLICY_CONTRACT
            or type(value['policy'].get('max_root_grants')) is not int
            or not 1 <= value['policy']['max_root_grants'] <= 64):
        raise Blocked('host_ram_contract_mismatch')
    return 'v4-present'


def verify_checkout_config(root, home):
    value = read_json(root / '.git/kagiroi/host-admission.json')
    expected = {'schema', 'mode', 'ledger_dir', 'policy', 'admission_wait_ms',
                'delegating_resident_bytes', 'acceptance_eligible', 'release_proof'}
    if (set(value) not in (expected, expected | {'storage_parent'})
            or value['schema'] != 'kagiroi.host_ram.checkout_config.v1'
            or value['acceptance_eligible'] is not False or value['release_proof'] is not False
            or not isinstance(value['ledger_dir'], str)
            or not isinstance(value['policy'], dict)
            or value['policy'].get('contract') != POLICY_CONTRACT
            or type(value['policy'].get('max_root_grants')) is not int
            or not 1 <= value['policy']['max_root_grants'] <= 64
            or value.get('storage_parent') is not None and not isinstance(value['storage_parent'], dict)):
        raise Blocked('host_admission_checkout_config_invalid')
    directory = Path(value['ledger_dir'])
    shared = home / '.kagiroi/host-ram'
    if (not directory.is_absolute() or directory.resolve() != directory
            or value['mode'] not in ('shared', 'isolated_fixture')
            or value['mode'] == 'shared' and directory != shared
            or value['mode'] == 'isolated_fixture' and directory == shared):
        raise Blocked('host_admission_ledger_scope_invalid')
    verify_ledger(directory / 'ledger.v1.json')
    return value


def verify_entry(root, run=subprocess.run):
    entry = root / 'out/broker/bin/kagiroi-broker'
    lock = read_json(root / 'out/broker/entry-lock.v1.json')
    if (lock.get('schema') != 'kagiroi.build_broker.entry_lock.v1'
            or lock.get('checkout_root') != str(root)
            or lock.get('entry') != 'out/broker/bin/kagiroi-broker'):
        raise Blocked('broker_entry_lock_invalid')
    raw, pinned_identity = regular_read(entry, limit=128 * 1024 * 1024)
    if ('sha256:' + hashlib.sha256(raw).hexdigest() != lock.get('binary_sha256')
            or len(raw) != lock.get('binary_size')):
        raise Blocked('broker_entry_binary_digest_mismatch')
    # This is the exact entry, which checks its compiled entry contract and
    # current source before answering. PATH and another checkout are never used.
    query = run([str(entry), '--print-host-admission-contract'], cwd=root,
                stdin=subprocess.DEVNULL, capture_output=True, check=False, timeout=30)
    if query.returncode != 0 or len(query.stdout) > MAX_JSON:
        raise Blocked('broker_host_admission_contract_unavailable')
    try:
        contract = json.loads(query.stdout, object_pairs_hook=unique)
    except (ValueError, TypeError) as error:
        raise Blocked('broker_host_admission_contract_invalid') from error
    if (contract.get('schema') != ENTRY_SCHEMA
            or contract.get('ledger_schema') != LEDGER_SCHEMA
            or contract.get('owner_phase_admission') is not True
            or contract.get('outer_reservation_required') is not False
            or contract.get('acceptance_eligible') is not False
            or contract.get('release_proof') is not False):
        raise Blocked('broker_host_admission_contract_invalid')
    if pinned_identity != identity(entry.lstat()):
        raise Blocked('broker_entry_changed_during_query')
    return entry, pinned_identity


def broker_arguments(argv):
    if not argv or argv[0] != '--' or len(argv) < 3:
        raise Blocked('adapter_exact_broker_arguments_required')
    args = argv[1:]
    if '--' not in args:
        raise Blocked('broker_command_required')
    prefix = args[:args.index('--')]
    for key in ('--scope', '--execution-class', '--timeout-secs'):
        if prefix.count(key) != 1 or prefix.index(key) + 1 >= len(prefix):
            raise Blocked('broker_bounded_explicit_entry_required')
    if prefix[prefix.index('--execution-class') + 1] not in (
            'authority-free-local-diagnostic', 'descendant-contained',
            'qemu-guest-contained', 'containerization-guest-contained'):
        raise Blocked('broker_execution_class_invalid')
    timeout = prefix[prefix.index('--timeout-secs') + 1]
    if not timeout.isascii() or not timeout.isdecimal() or not 1 <= int(timeout) <= 7200:
        raise Blocked('broker_timeout_invalid')
    return args


def main(argv=None):
    if not sys.flags.isolated or not sys.flags.no_site:
        raise Blocked('isolated_python_entry_required')
    root = Path(__file__).resolve().parents[1]
    if Path.cwd().resolve() != root:
        raise Blocked('adapter_checkout_mismatch')
    args = broker_arguments(sys.argv[1:] if argv is None else argv)
    home = Path(os.environ.get('HOME', ''))
    if not home.is_absolute():
        raise Blocked('host_ram_home_unavailable')
    verify_checkout_config(root, home)
    entry, pinned_identity = verify_entry(root)
    if identity(entry.lstat()) != pinned_identity:
        raise Blocked('broker_entry_changed_before_exec')
    # The broker rechecks current_exe against its entry lock before any effect.
    # No independent FIFO, slot lock, quiet wait or RAM ledger is added here.
    os.execv(str(entry), [str(entry), *args])


if __name__ == '__main__':
    try:
        main()
    except (Blocked, OSError, subprocess.SubprocessError) as error:
        print(json.dumps({'schema': SCHEMA, 'blocked': True, 'child_started': False,
                          'blocking_reason': str(error), 'acceptance_eligible': False,
                          'release_proof': False, 'direct_merge': False}), file=sys.stderr)
        raise SystemExit(78)
