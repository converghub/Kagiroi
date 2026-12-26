# Trusted, embedded host diagnostic supervisor. The task never reads this file.
# Parent EOF, explicit stop, and a monotonic deadline independently reap the one
# Seatbelt child. The child is not permitted to fork or execute another image.
import json
import os
import resource
import select
import signal
import subprocess
import sys
import time
import ctypes
import struct

spec = json.loads(sys.argv[1])
deadline = time.monotonic() + spec['timeout_ms'] / 1000
stopping = False
memory_threshold = 512 * 1024 * 1024
# RUSAGE_INFO_V2 from the macOS SDK's sys/resource.h. This is an observed
# resident-memory threshold, not a claim of a hard virtual-address limit.
libproc = ctypes.CDLL('/usr/lib/libproc.dylib', use_errno=True)
libproc.proc_pid_rusage.argtypes = [ctypes.c_int, ctypes.c_int, ctypes.c_void_p]
libproc.proc_pid_rusage.restype = ctypes.c_int


def resident_bytes(pid):
    usage = ctypes.create_string_buffer(1024)
    if libproc.proc_pid_rusage(pid, 2, ctypes.byref(usage)) != 0:
        raise OSError(ctypes.get_errno(), 'process memory observation unavailable')
    return struct.unpack_from('Q', usage.raw, 64)[0]


resident_bytes(os.getpid())  # Fail before launching if observation is unavailable.


def stop(_signal, _frame):
    global stopping
    stopping = True


def limits():
    seconds = max(1, (spec['timeout_ms'] + 999) // 1000)
    # The spec deadline is fixed when the command is built; the runner sets
    # this supervisor's hard CPU limit later from a smaller remainder. An
    # unprivileged process cannot raise its hard limit, so fit under it.
    _, inherited = resource.getrlimit(resource.RLIMIT_CPU)
    if inherited != resource.RLIM_INFINITY:
        seconds = min(seconds, inherited)
    for name, kind, value in [('cpu', resource.RLIMIT_CPU, seconds),
                              ('core', resource.RLIMIT_CORE, 0)]:
        try:
            resource.setrlimit(kind, (value, value))
        except (ValueError, OSError) as error:
            os.write(2, (json.dumps({'limit': name, 'configured': value,
                                     'error': str(error), 'acceptance_eligible': False}) + '\n').encode())
            raise


signal.signal(signal.SIGTERM, stop)
signal.signal(signal.SIGINT, stop)
signal.signal(signal.SIGHUP, stop)
child = subprocess.Popen(spec['argv'], stdin=subprocess.DEVNULL,
                         close_fds=True, preexec_fn=limits)
outcome = 'exited'
peak_observed_resident_bytes = 0
while child.poll() is None:
    ready, _, _ = select.select([0], [], [], 0.02)
    try:
        peak_observed_resident_bytes = max(peak_observed_resident_bytes, resident_bytes(child.pid))
    except OSError:
        if child.poll() is not None:
            break
        outcome = 'memory_observation_failed'
        child.kill()
        break
    if stopping:
        outcome = 'cancelled'
    elif ready and not os.read(0, 1):
        outcome = 'parent_disconnected'
    elif time.monotonic() >= deadline:
        outcome = 'timed_out'
    elif peak_observed_resident_bytes > memory_threshold:
        outcome = 'memory_budget_exceeded'
    else:
        continue
    child.kill()
    break
code = child.wait()
receipt = {'schema': 'kagiroi.task.supervisor.v1', 'argv': spec['argv'],
           'pid': child.pid, 'child_reaped': True, 'outcome': outcome,
           'exit_code': code if code >= 0 else None,
           'signal': -code if code < 0 else None,
           'resident_memory_stop_threshold_bytes': memory_threshold,
           'peak_observed_resident_bytes': peak_observed_resident_bytes,
           'memory_observation_interval_ms': 20, 'hard_memory_limit_claim': False,
           'acceptance_eligible': False, 'release_proof': False}
fd = os.open(spec['receipt'], os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
with os.fdopen(fd, 'w') as output:
    json.dump(receipt, output)
    output.flush()
    os.fsync(output.fileno())
sys.exit(0)
