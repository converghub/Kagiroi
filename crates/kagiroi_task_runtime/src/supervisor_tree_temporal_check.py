"""Run the actual supervisor main with ordered fake OS observations.

No process is spawned or signalled. Receipt serialization and the Rust caller's
subsequent decoder/Task closeout are real. argv: source, scenario, launch spec.
"""
import errno
import json
import os
import sys
import types

source_path, scenario, launch = sys.argv[1:]
spec = json.loads(launch)
sys.argv = [source_path, launch]
ns = {'__name__': 'supervisor_tree_temporal_check'}
exec(compile(open(source_path).read(), source_path, 'exec'), ns)
trace = []
state = {'launched': False, 'child_gone': False, 'desc_queries': 0,
         'group_queries': 0, 'child_checks': 0, 'clock': 0.0}
uid = os.getuid()
real_libproc = ns['libproc']


class FakeOs:
    def __getattr__(self, name):
        return getattr(os, name)

    def killpg(self, group, number):
        assert group == 100
        trace.append('group_signal')
        state['child_gone'] = True

    def kill(self, pid, number):
        trace.append('identity_signal:%d' % pid)
        assert pid != 101, 'unknown or retired identity must never be signalled'

    def getsid(self, pid):
        return 100 if scenario == 'session_unknown' else 900


def identity(pid):
    if pid == os.getpid():
        return uid, 1
    if pid == 100:
        return None if state['child_gone'] else (uid, 3)
    assert pid == 101
    state['desc_queries'] += 1
    n = state['desc_queries']
    if n == 1:
        trace.append('desc_discovered')
        return uid, 5
    if scenario in ('known_gone', 'known_reused') and n == 2:
        trace.append('desc_confirmed_' + scenario.removeprefix('known_'))
        return None if scenario == 'known_gone' else (uid, 6)
    trace.append('desc_eperm')
    raise OSError(errno.EPERM, 'scripted identity unavailable')


def pids(listing, *args):
    if not state['launched']:
        return []
    if listing is real_libproc.proc_listallpids:
        trace.append('discovery_scan')
        return [] if scenario == 'sample_failure' else [101]
    if listing is real_libproc.proc_listpgrppids:
        state['group_queries'] += 1
        if scenario == 'sample_failure' and state['group_queries'] == 1:
            trace.append('sample_list_failure')
            raise OSError(errno.EPERM, 'scripted process list unavailable')
        return [101] if scenario.startswith('known_') and state['group_queries'] == 1 else []
    return []


def child_exited():
    state['child_checks'] += 1
    if scenario == 'sample_failure' and state['child_checks'] == 1:
        return False
    trace.append('child_exit_observed')
    return True


def spawn(*args, **kwargs):
    state['launched'] = True
    trace.append('spawn_simulated')
    return types.SimpleNamespace(pid=100, poll=lambda: 0)


def monotonic():
    state['clock'] += 0.05
    return state['clock']


def own_sysctl_identity(pid):
    # main() compares the two identity paths for this process before it launches.
    assert pid == os.getpid(), 'no scripted descendant is identified through sysctl'
    return uid, 1


ns.update({
    'os': FakeOs(), 'bsdinfo': identity, 'kinfo_identity': own_sysctl_identity, 'pids': pids,
    'cwd_of': lambda pid: '/owned' if pid == 101 and scenario == 'cwd_unknown' else '/',
    'resident_bytes': lambda pid: 0, 'child_exited': child_exited,
    'subprocess': types.SimpleNamespace(Popen=spawn, DEVNULL=-3),
    'signal': types.SimpleNamespace(SIGTERM=15, SIGINT=2, SIGHUP=1, SIGKILL=9,
                                    signal=lambda *args: None),
    'time': types.SimpleNamespace(monotonic=monotonic, time_ns=lambda: 2000,
                                  sleep=lambda seconds: None),
    'deadline': 1000.0,
})
try:
    ns['main']()
except SystemExit as result:
    assert result.code == 0
else:
    raise AssertionError('main did not complete its receipt')
print(json.dumps({'scenario': scenario, 'trace': trace}))
