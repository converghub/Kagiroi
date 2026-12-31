"""Checks of supervisor_tree.py's stop path in a fixed order, with every process
observation and signal simulated: no process is started or signalled.

The child (pid 100) has exited on its own; its descendant (pid 101) is still running.
The stop's group kill ends the descendant before it can be signalled one by one, so the
stop records nothing; the descendant still outlived the child.

usage: python3 -I -S -B supervisor_tree_check.py <supervisor_tree.py>
"""
import json
import os
import sys
import tempfile
from pathlib import Path
import types

source = open(sys.argv[1]).read()
sys.argv = ['supervisor_tree.py', json.dumps({
    'timeout_ms': 1000, 'limits': {'memory_stop_bytes': 1}, 'scan_roots': [],
    'marked_roots': []})]
ns = {'__name__': 'supervisor_tree_check'}
exec(compile(source, 'supervisor_tree.py', 'exec'), ns)
checks = 0
real_bsdinfo = ns["bsdinfo"]
real_kinfo_identity = ns["kinfo_identity"]
real_libproc = ns["libproc"]
real_libc = ns["libc"]
real_escaped = ns["escaped"]
real_resident_bytes = ns["resident_bytes"]


def no_sysctl_identity(_pid):
    # Nothing in these checks may ask the real kernel about a simulated PID.
    raise OSError('sysctl identity unavailable in this simulated world')


def world(descendants):
    """Simulated processes: {pid: start_us} of the running descendants."""
    state = {'running': dict(descendants), 'signalled': []}
    ns['libproc'] = real_libproc
    libproc = real_libproc

    def pids(listing, *args):
        if listing is libproc.proc_listchildpids:
            return [pid for pid in state['running'] if args[0] == 100]
        return list(state['running'])

    class FakeOs:
        def __getattr__(self, name):
            return getattr(os, name)

        def killpg(self, group, number):
            assert group == 100
            state['running'].clear()  # the group kill ends every descendant at once

        def kill(self, pid, number):
            state['signalled'].append(pid)

    ns.update({
        'pids': pids,
        'bsdinfo': lambda pid: (os.getuid(), state['running'][pid]) if pid in state['running'] else None,
        'escaped': lambda: {},
        'os': FakeOs(),
        'child': types.SimpleNamespace(pid=100),
        'pgid': 100,
        'run_start_us': 1,
        'live': set(),
        'tracked': set(),
        'observation_errors': set(),
        'kinfo_identity': no_sysctl_identity,
        'credential_changed': set(),
        'memory_unobserved': set(),
        'libc': real_libc,
        'resident_bytes': real_resident_bytes,
    })
    return state


def check(name, fn):
    global checks
    try:
        fn()
    except Exception:
        print('FAIL ' + name, file=sys.stderr)
        raise
    checks += 1


def ended_by_the_group_kill():
    state = world({101: 5})
    outlived, stopped, remaining = ns['stop_tree']('exited')
    # The stop recorded nothing and signalled nobody one by one ...
    assert stopped == {} and remaining == [] and state['signalled'] == [], (stopped, state)
    # ... yet the descendant was observed alive after the child exited.
    assert outlived == {(101, 5): 'tree'}, outlived


def nothing_left_behind():
    world({})
    assert ns['stop_tree']('exited') == ({}, {}, [])


def observation_failure_is_not_a_clean_exit():
    world({101: 5})

    def broken(*_args):
        raise OSError('process listing unavailable')

    ns['pids'] = broken
    assert ns['outlived_after_exit']() is None


def failed_identity_is_retained_through_final_observation():
    world({101: 5})
    ns['live'] = {(101, 5)}
    ns['tracked'] = {(101, 5)}

    class FailedIdentityApi:
        def __getattr__(self, name):
            return getattr(real_libproc, name)

        def proc_pidinfo(self, *_args):
            ns['ctypes'].set_errno(ns['errno'].EPERM)
            return 0

    ns['libproc'] = FailedIdentityApi()
    ns['bsdinfo'] = real_bsdinfo
    ns['sample'](False)
    assert ns['live'] == {(101, 5)}
    survivors, unknown = ns['final_observation'](list(ns['live']))
    assert survivors == [] and unknown == [(101, 5)]
    assert ns['observation_errors'] == {'identity_observation_failed'}
    assert not ns['signal_identity']((101, 5), 9)
    # A later ESRCH clears that identity but cannot erase the gap in this attempt.
    ns['bsdinfo'] = lambda _pid: None
    assert ns['final_observation']([(101, 5)]) == ([], [])
    assert ns['observation_errors']


def reused_pid_is_not_signalled():
    for replacement in ({101: 6}, {}):
        state = world(replacement)
        ns['tracked'] = {(101, 5)}
        ns['live'] = {(101, 5)}
        assert ns['identity_state']((101, 5)) == 'gone'
        assert (101, 5) not in ns['live']

        def later_failure(_pid):
            raise OSError('unrelated PID is now inaccessible')

        ns['bsdinfo'] = later_failure
        # Stale target/final snapshots must not query a retired identity again.
        assert not ns['signal_identity']((101, 5), 9)
        assert ns['final_observation']([(101, 5)]) == ([], [])
        assert state['signalled'] == []
        assert ns['observation_errors'] == set()


def raw_identity_errors_are_not_gone():
    import ctypes
    import errno
    world({})
    for size, error, gone in [(0, errno.ESRCH, True), (0, errno.EPERM, False),
                              (0, 0, False), (12, errno.ESRCH, False)]:
        def info(*_args):
            ctypes.set_errno(error)
            return size
        ns['libproc'] = types.SimpleNamespace(proc_pidinfo=info)
        try:
            result = real_bsdinfo(101)
            assert gone and result is None
        except OSError:
            assert not gone
    ns['libproc'] = real_libproc


def unrelated_scan_failures_do_not_expand_the_owned_scope():
    world({})
    ns['pids'] = lambda *_args: [999]

    class FailedIdentityApi:
        def __getattr__(self, name):
            return getattr(real_libproc, name)

        def proc_pidinfo(self, *_args):
            ns['ctypes'].set_errno(ns['errno'].EPERM)
            return 0

    ns['libproc'] = FailedIdentityApi()
    ns['bsdinfo'] = real_bsdinfo
    ns['escaped'] = real_escaped
    assert ns['stop_escaped']() == {}
    assert not ns['observation_errors']
    # Historical identities that were resolved are not custody of later PIDs.
    ns['tracked'] = {(999, 5)}
    assert ns['stop_escaped']() == {}
    assert not ns['observation_errors']
    # The identical failure for an unresolved identity cannot be ignored.
    ns['live'] = {(999, 5)}
    assert ns['stop_escaped']() == {}
    assert ns['observation_errors'] == {'identity_observation_failed'}


def duplicate_frontier_keeps_the_unresolved_original_identity():
    state = world({101: 5, 102: 6})

    class OrderedIdentities(set):
        def __iter__(self):
            return iter(sorted(set.copy(self)))

    # sample uses a stack: B is popped first, then B's child listing inserts
    # (A, None) ahead of the existing (A, start) entry. No set-order reliance.
    ns['live'] = OrderedIdentities({(101, 5), (102, 6)})
    ns['tracked'] = {(101, 5), (102, 6)}
    queries = []

    def identity(pid):
        queries.append(pid)
        if pid == 101:
            raise OSError('EPERM for the unresolved A identity')
        return (os.getuid(), 6) if pid == 102 else None

    def listing(api, *args):
        return [101] if api is real_libproc.proc_listchildpids and args[0] == 102 else []

    ns['bsdinfo'] = identity
    ns['pids'] = listing
    ns['sample'](False)
    assert queries[:2] == [102, 101], queries
    assert queries.count(101) == 1, 'duplicate PID must hit seen after the failed observation'
    assert (101, 5) in ns['live'], 'EPERM via (A, None) must not erase known (A, start)'
    assert ns['identity_state']((101, 5)) == 'unknown'
    assert ns['final_observation']([(101, 5)]) == ([], [(101, 5)])
    assert not ns['signal_identity']((101, 5), 9)
    assert state['signalled'] == []
    assert ns['observation_errors'] == {'identity_observation_failed'}
    # Only a positive observation may retire it; the earlier gap stays sticky.
    ns['bsdinfo'] = lambda pid: None
    assert ns['identity_state']((101, 5)) == 'gone'
    assert (101, 5) not in ns['live']
    assert ns['final_observation']([(101, 5)]) == ([], [])
    assert ns['observation_errors'] == {'identity_observation_failed'}


class RefusedByCredentials:
    """proc_pidinfo as it answers for a process whose credentials differ (set-uid)."""

    def __getattr__(self, name):
        return getattr(real_libproc, name)

    def proc_pidinfo(self, *_args):
        ns['ctypes'].set_errno(ns['errno'].EPERM)
        return 0


def set_uid_descendant_is_identified_and_retired_without_a_gap():
    state = world({101: 5})
    ns['libproc'] = RefusedByCredentials()
    ns['bsdinfo'] = real_bsdinfo
    # sysctl answers for it: root's effective uid, the same start time.
    ns['kinfo_identity'] = lambda pid: (0, state['running'][pid]) if pid in state['running'] else None
    ns['sample'](False)
    assert ns['live'] == {(101, 5)} and ns['tracked'] == {(101, 5)}
    assert ns['credential_changed'] == {(101, 5)}
    assert ns['observation_errors'] == set()
    assert ns['identity_state']((101, 5)) == 'alive'
    # It is stopped like any other descendant (its real uid is still ours).
    assert ns['signal_identity']((101, 5), 15) and state['signalled'] == [101]
    # Once sysctl reports no such process it is gone, and nothing was left unknown.
    state['running'].clear()
    assert ns['identity_state']((101, 5)) == 'gone'
    assert ns['final_observation']([(101, 5)]) == ([], [])
    assert ns['observation_errors'] == set()
    assert ns['outlived_after_exit']() == {}


def an_identity_enrolled_before_it_turned_set_uid_still_matches():
    state = world({101: 5})
    ns['sample'](False)  # enrolled through proc_pidinfo, before it exec'd a set-uid program
    assert ns['live'] == {(101, 5)}
    ns['libproc'] = RefusedByCredentials()
    ns['bsdinfo'] = real_bsdinfo
    ns['kinfo_identity'] = lambda pid: (0, state['running'][pid]) if pid in state['running'] else None
    ns['sample'](False)
    assert ns['live'] == {(101, 5)} and ns['observation_errors'] == set()
    # A different start time under the same PID is another process: the identity is retired.
    state['running'][101] = 6
    assert ns['identity_state']((101, 5)) == 'gone'
    assert (101, 5) not in ns['live']
    assert ns['observation_errors'] == set()


def refused_identity_with_no_sysctl_answer_stays_unknown():
    world({101: 5})
    ns['live'] = {(101, 5)}
    ns['tracked'] = {(101, 5)}
    ns['libproc'] = RefusedByCredentials()
    ns['bsdinfo'] = real_bsdinfo
    for broken in (no_sysctl_identity, lambda _pid: (_ for _ in ()).throw(OSError('identity_observation_invalid_start_time'))):
        ns['observation_errors'] = set()
        ns['kinfo_identity'] = broken
        assert ns['identity_state']((101, 5)) == 'unknown'
        assert ns['observation_errors'] == {'identity_observation_failed'}
        assert (101, 5) in ns['live']
    assert ns['credential_changed'] == set()


def set_uid_descendant_memory_is_counted_as_unobserved():
    import errno
    state = world({101: 5, 102: 6})
    refused = {101}

    def rusage(pid):
        if pid in refused:
            raise OSError(errno.EPERM, 'process memory observation unavailable')
        return 7

    ns['resident_bytes'] = rusage
    # 101 was identified through sysctl; 102 through proc_pidinfo.
    ns['credential_changed'] = {(101, 5)}
    assert ns['sample'](True) == 7
    assert ns['memory_unobserved'] == {(101, 5)}
    assert ns['observation_errors'] == set()
    # The same refusal for a descendant whose identity proc_pidinfo did give is not excused.
    refused.add(102)
    try:
        ns['sample'](True)
        raise AssertionError('an unreadable rusage of an ordinary live descendant must fail the sample')
    except OSError:
        pass
    assert ns['memory_unobserved'] == {(101, 5)}
    assert state['signalled'] == []


def exec_between_identity_and_rusage_is_counted_not_raised():
    """The frontier reads the pid through proc_pidinfo (before its exec); the set-uid exec
    lands; the rusage of the same sample is then refused. Nothing has recorded the changed
    credentials yet: the sample must learn it from the identity it re-reads, not raise."""
    import errno
    state = world({101: 5})
    execd = {'done': False}

    class TurnsSetUid:
        def __getattr__(self, name):
            return getattr(real_libproc, name)

        def proc_pidinfo(self, pid, *_args):
            # Refused only once the exec has happened; before it, fall through below.
            ns['ctypes'].set_errno(ns['errno'].EPERM if execd['done'] else ns['errno'].ESRCH)
            return 0

    def identity(pid):
        if pid not in state['running']:
            return None
        if not execd['done']:
            return os.getuid(), state['running'][pid]
        return real_bsdinfo(pid)  # EPERM -> the sysctl path below

    def rusage(pid):
        execd['done'] = True  # the exec lands between the two queries of this sample
        raise OSError(errno.EPERM, 'process memory observation unavailable')

    ns['libproc'] = TurnsSetUid()
    ns['bsdinfo'] = identity
    ns['kinfo_identity'] = lambda pid: (0, state['running'][pid]) if pid in state['running'] else None
    ns['resident_bytes'] = rusage
    assert ns['sample'](True) == 0
    assert ns['live'] == {(101, 5)}
    assert ns['credential_changed'] == {(101, 5)} and ns['memory_unobserved'] == {(101, 5)}
    assert ns['observation_errors'] == set()
    # A descendant that died instead is simply gone; nothing is counted or raised.
    state2 = world({101: 5})

    def dies(pid):
        state2['running'].clear()
        raise OSError(errno.ESRCH, 'process memory observation unavailable')

    ns['resident_bytes'] = dies
    assert ns['sample'](True) == 0
    assert ns['memory_unobserved'] == set() and ns['observation_errors'] == set()


def sysctl_identity_decodes_only_a_whole_record_for_that_pid():
    import ctypes
    import errno
    import struct
    world({})
    size_of = ns['KINFO_PROC_SIZE']

    def record(pid, seconds, micros, uid):
        raw = bytearray(size_of)
        struct.pack_into('<q', raw, ns['KINFO_START_OFFSET'], seconds)
        struct.pack_into('<i', raw, ns['KINFO_START_OFFSET'] + 8, micros)
        struct.pack_into('<i', raw, ns['KINFO_PID_OFFSET'], pid)
        struct.pack_into('<I', raw, ns['KINFO_UID_OFFSET'], uid)
        return bytes(raw)

    def answering(rc, error, payload):
        def sysctl(mib, count, buf, size, _new, _newlen):
            assert count == 4 and list(mib) == [1, 14, 1, 101]
            ctypes.set_errno(error)
            if rc == 0:
                ctypes.memmove(buf, payload, len(payload))
                size._obj.value = len(payload)
            return rc
        return types.SimpleNamespace(sysctl=sysctl)

    cases = [
        (answering(0, 0, record(101, 7, 9, 0)), (0, 7000009)),      # a root-owned process
        (answering(0, 0, b''), None),                                  # no such process
        (answering(-1, errno.EIO, b''), OSError),                      # the query failed
        (answering(0, 0, record(101, 7, 9, 0)[:100]), OSError),        # a short record
        (answering(0, 0, record(102, 7, 9, 0)), OSError),              # another PID's record
        (answering(0, 0, record(101, 0, 9, 0)), OSError),              # no start time
        (answering(0, 0, record(101, 7, 1000000, 0)), OSError),        # an impossible one
    ]
    for libc, expected in cases:
        ns['libc'] = libc
        if expected is OSError:
            try:
                real_kinfo_identity(101)
                raise AssertionError('must not decode')
            except OSError:
                pass
        else:
            assert real_kinfo_identity(101) == expected
    ns['libc'] = real_libc
    # EPERM goes to sysctl; ESRCH stays an immediate "gone" without asking it.
    asked = []

    def counting(pid):
        asked.append(pid)
        return (0, 5)

    ns['kinfo_identity'] = counting
    for error, expected in [(errno.EPERM, (0, 5)), (errno.ESRCH, None)]:
        def info(*_args, error=error):
            ctypes.set_errno(error)
            return 0
        ns['libproc'] = types.SimpleNamespace(proc_pidinfo=info)
        assert real_bsdinfo(101) == expected
    assert asked == [101]
    ns['libproc'] = real_libproc


check('a descendant ended by the group kill still outlived the child', ended_by_the_group_kill)
check('a child that leaves nothing behind', nothing_left_behind)
check('an observation that fails is not read as nothing left', observation_failure_is_not_a_clean_exit)
check('unknown identities survive sampling and final observation', failed_identity_is_retained_through_final_observation)
check('reused PID is never signalled', reused_pid_is_not_signalled)
check('only ESRCH is a confirmed absent identity', raw_identity_errors_are_not_gone)
check('unrelated discovery failures do not widen the owned scope', unrelated_scan_failures_do_not_expand_the_owned_scope)
check('duplicate frontier cannot drop an unresolved identity', duplicate_frontier_keeps_the_unresolved_original_identity)
check('a set-uid descendant is identified through sysctl and leaves no gap', set_uid_descendant_is_identified_and_retired_without_a_gap)
check('an identity keeps matching after it turns set-uid', an_identity_enrolled_before_it_turned_set_uid_still_matches)
check('a refused identity that sysctl cannot give stays unknown', refused_identity_with_no_sysctl_answer_stays_unknown)
check('a set-uid descendant memory is counted as unobserved', set_uid_descendant_memory_is_counted_as_unobserved)
check('the sysctl identity is decoded only from a whole record of that PID', sysctl_identity_decodes_only_a_whole_record_for_that_pid)
check('a descendant that turns set-uid between its identity and its rusage is not a failed sample', exec_between_identity_and_rusage_is_counted_not_raised)

def receipt_publication_preserves_existing_bytes_and_link_count():
    ns['os'] = os
    ns['libc'] = real_libc
    with tempfile.TemporaryDirectory() as root:
        path = Path(root) / 'apply.supervisor.json'
        record = {'outcome': 'exited', 'exit_code': 0}
        ns['publish_receipt'](str(path), record)
        assert path.stat().st_nlink == 1 and path.stat().st_mode & 0o777 == 0o600
        original = path.read_bytes()
        assert json.loads(original) == record
        try:
            ns['publish_receipt'](str(path), {'outcome': 'different'})
        except FileExistsError:
            pass
        else:
            raise AssertionError('second publisher replaced the receipt')
        assert path.read_bytes() == original and list(path.parent.iterdir()) == [path]


def partial_write_never_publishes_a_terminal_name():
    ns['os'] = os
    ns['libc'] = real_libc
    with tempfile.TemporaryDirectory() as root:
        path = Path(root) / 'plan.supervisor.json'

        class FailedWrite:
            @staticmethod
            def dump(record, output):
                output.write('{"partial":')
                output.flush()
                assert not path.exists()
                raise OSError('injected write failure')

        previous = ns['json']
        ns['json'] = FailedWrite
        try:
            try:
                ns['publish_receipt'](str(path), {})
            except OSError as error:
                assert str(error) == 'injected write failure'
            else:
                raise AssertionError('publication succeeded after partial write')
        finally:
            ns['json'] = previous
        assert not list(path.parent.iterdir())


check('published receipt is whole, single-linked, and never replaced', receipt_publication_preserves_existing_bytes_and_link_count)
check('partial terminal JSON is never published', partial_write_never_publishes_a_terminal_name)

def cpu_budget_is_in_mach_time_and_is_owner_only():
    import struct
    raw = bytes(16) + struct.pack('QQ', 18_000_000, 6_000_000)
    ns['peak_cpu_ns'] = ns['cpu_ns'](raw, (125, 3))
    ns['applied'] = {'cpu_seconds': 1}
    assert ns['peak_cpu_ns'] == 1_000_000_000
    assert not ns['cpu_exhausted']()
    ns['watch_cpu'] = True
    assert ns['cpu_exhausted']()
    ns['peak_cpu_ns'] -= 1
    assert not ns['cpu_exhausted']()
    ns['watch_cpu'] = False


def cpu_watch_never_lifts_an_inherited_limit():
    resource = ns['resource']
    ns['watch_cpu'] = True
    ns['resource'] = types.SimpleNamespace(
        RLIMIT_CPU=0, RLIMIT_FSIZE=1, RLIMIT_CORE=2, RLIMIT_NOFILE=3,
        RLIM_INFINITY=-1, getrlimit=lambda kind: (1, 2))
    try:
        ns['apply_limits']()
        raise AssertionError('a finite inherited timer must stop launch')
    except OSError as e:
        assert str(e) == 'owner_boot_inherited_cpu_limit'
    finally:
        ns['resource'] = resource
        ns['watch_cpu'] = False


check('the CPU threshold converts both counters and is opt-in', cpu_budget_is_in_mach_time_and_is_owner_only)
check('the owner CPU watch refuses finite inherited limits', cpu_watch_never_lifts_an_inherited_limit)
print('supervisor_tree checks passed: %d' % checks)
