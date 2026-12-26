//! Linux policy values the libOS answers (stages B1, C1 and C2, and
//! getrusage): uname, gettimeofday, the resource limits, sched_yield, sched_setaffinity, sched_setattr,
//! sched_getattr, getrandom, sync, flock, the thread names of prctl,
//! sched_getaffinity, sysinfo and getrusage (rules in
//! `linux_libos::linux_values`). The Kernel has no handler for these left:
//! the CPU mask and the page counts are its own-resource facts (675), which
//! hold no Linux layout.
//!
//! None of these numbers is in `fast_mask`: each call takes the redirect, so
//! a Linux syscall filter has judged the application's own call before it is
//! answered here. `RLIMIT_DATA` is the Kernel's ceiling on the thread
//! group's private memory (stage M): its pair is read in the own-resource
//! facts (675) and set with `OP_DATA_LIMIT_V1` (674), where the Kernel keeps
//! its rules (no soft limit above the hard one, no higher hard limit); the
//! other limits are reported constants and a change of one is accepted
//! after the same checks. A setrlimit of another limit by a thread whose
//! calls the Kernel's permission table decides goes to the Kernel first,
//! which refuses it, as before; a prlimit64 of `RLIMIT_DATA` naming another
//! process is EPERM, as before. The answers touch no table, so a vfork
//! child answers them like any other execution.
//!
//! An output the caller cannot write is EFAULT, as in Linux (code probes
//! memory that way: a Chromium renderer passes a read-only page to a limit
//! call). The Kernel writes the output first, with its own check: bytes of
//! its generator for every output (`write_checked`) and for getrandom
//! itself. With a filter those calls are judged as well. The time of
//! gettimeofday is the libOS's wall clock and getrusage's CPU time the
//! Kernel's own-resource facts (`clock.rs`, stage M). Only
//! the timezone of gettimeofday is written unchecked (as Linux's vDSO and
//! glibc do), and the mask sched_setaffinity reads is read unchecked (a
//! fault there is the caller's).
//!
//! sync flushes nothing and is never a persistence or release proof. flock
//! asks the Kernel only whether the number is open (F_GETFD; the standard
//! numbers 0 to 2 count as open, as they did for the Kernel).
//!
//! Whether another task a scheduler call names exists, and whether the caller
//! may name it, stays the Kernel's: its tkill of signal 0 answers both
//! (ESRCH, or EPERM for a service or for a caller with changed credentials).
//! Where a Linux syscall filter may judge the libOS's calls, no such tkill is
//! issued and the answer is EPERM. Every Linux task has the same CPU mask (no call changes one), so
//! another task's is reported as the caller's.
use linux_libos::linux_values as rules;

use super::clock::own_resources;
use super::svc6;

pub(super) const NR_UNAME: u64 = 160;
pub(super) const NR_GETRLIMIT: u64 = 163;
pub(super) const NR_SETRLIMIT: u64 = 164;
const NR_GETPID: u64 = 172;
const NR_PROC_SELF: u64 = abi::syscall::SYS_EXO_PROC_SELF_V1 as u64;
pub(super) const NR_GETTIMEOFDAY: u64 = 169;
pub(super) const NR_PRLIMIT64: u64 = 261;
pub(super) const NR_SCHED_SETAFFINITY: u64 = 122;
pub(super) const NR_SCHED_GETAFFINITY: u64 = 123;
pub(super) const NR_SYSINFO: u64 = 179;
const NR_TKILL: u64 = 130;
const NR_GETTID: u64 = 178;
const EPERM: i64 = 1;
const ESRCH: i64 = 3;
pub(super) const NR_SCHED_YIELD: u64 = 124;
pub(super) const NR_SCHED_SETATTR: u64 = 274;
pub(super) const NR_SCHED_GETATTR: u64 = 275;
pub(super) const NR_GETRANDOM: u64 = 278;
pub(super) const NR_FLOCK: u64 = 32;
pub(super) const NR_SYNC: u64 = 81;
const NR_FCNTL: u64 = 25;
const NR_PRCTL: u64 = 167;
const F_GETFD: u64 = 1;
const EBADF: i64 = 9;
pub(super) const NR_GETRUSAGE: u64 = 165;
const NR_RANDOM_BYTES: u64 = abi::syscall::SYS_EXO_RANDOM_BYTES_V1 as u64;
const RANDOM_CHUNK: u64 = abi::syscall::RANDOM_BYTES_MAX_V1 as u64;
const EFAULT: i64 = 14;
const EAGAIN: i64 = 11;
const ENODEV: i64 = 19;
const EINVAL: i64 = 22;
/// The lowest address a timezone or an affinity mask may start at; below
/// it is EFAULT (a fault elsewhere is the caller's).
const FIRST_PAGE: u64 = 0x1000;

static UTSNAME: [u8; rules::UTSNAME_BYTES] = rules::utsname();
static TASK_COMM: [u8; rules::TASK_COMM_BYTES] = rules::task_comm();

/// Whether the call is answered here. getrlimit(resource, old) and
/// prlimit64(pid, resource, new, old).
pub(super) fn owns(nr: u64, a: u64) -> bool {
    match nr {
        NR_UNAME | NR_GETTIMEOFDAY | NR_GETRLIMIT | NR_SETRLIMIT | NR_PRLIMIT64 => true,
        NR_SCHED_SETAFFINITY | NR_SCHED_YIELD | NR_SCHED_SETATTR | NR_SCHED_GETATTR
        | NR_GETRANDOM | NR_SYNC | NR_FLOCK | NR_SCHED_GETAFFINITY | NR_SYSINFO | NR_GETRUSAGE => {
            true
        }
        NR_PRCTL => a == rules::PR_SET_NAME || a == rules::PR_GET_NAME,
        _ => false,
    }
}

pub(super) fn call(nr: u64, a: u64, b: u64, c: u64, d: u64) -> i64 {
    match nr {
        NR_UNAME => uname(a),
        NR_GETTIMEOFDAY => gettimeofday(a, b),
        NR_GETRLIMIT => limit(nr, 0, a, 0, b),
        NR_SETRLIMIT => limit(nr, 0, a, b, 0),
        NR_PRLIMIT64 => limit(nr, a, b, c, d),
        NR_SCHED_YIELD => {
            super::yield_hint();
            0
        }
        NR_SCHED_SETAFFINITY => sched_setaffinity(a, b, c),
        // Nothing is read or applied: any task, any attributes.
        NR_SCHED_SETATTR => {
            if b == 0 {
                -EINVAL
            } else {
                0
            }
        }
        NR_SCHED_GETATTR => sched_getattr(b, c, d),
        NR_SCHED_GETAFFINITY => sched_getaffinity(a, b, c),
        NR_SYSINFO => sysinfo(a),
        NR_SYNC => 0,
        NR_FLOCK => flock(a, b),
        // Accepted and names nothing; an address no page can hold is EFAULT.
        NR_PRCTL if a == rules::PR_SET_NAME => {
            if b < FIRST_PAGE {
                -EFAULT
            } else {
                0
            }
        }
        NR_PRCTL => {
            if b == 0 {
                -EFAULT
            } else {
                write_checked(b, &TASK_COMM)
            }
        }
        NR_GETRUSAGE => getrusage(a, b),
        _ => getrandom(a, b, c),
    }
}

fn uname(buf: u64) -> i64 {
    // The structure spans at most two pages: both ends are checked.
    write_checked(buf, &UTSNAME)
}

/// getrlimit, setrlimit or prlimit64 (`nr`) of `resource` for process
/// `pid` (0: the caller), with the new limit at `new` and the old one
/// written to `old` (either 0: none). The new limit applies before the old
/// one is written, as in Linux.
fn limit(nr: u64, pid: u64, resource: u64, new: u64, old: u64) -> i64 {
    if (nr == NR_GETRLIMIT && old == 0) || (nr == NR_SETRLIMIT && new == 0) {
        return -EFAULT;
    }
    let data = resource == rules::RLIMIT_DATA;
    if !data && nr == NR_SETRLIMIT && super::ids::restricted() {
        // The Kernel's permission table decides this call.
        return svc6(NR_SETRLIMIT, resource, new, 0, 0, 0, 0);
    }
    if data && pid != 0 && pid as i64 != svc6(NR_GETPID, 0, 0, 0, 0, 0, 0) {
        return -EPERM;
    }
    let proposal = if new == 0 {
        None
    } else if new < FIRST_PAGE {
        return -EFAULT;
    } else {
        // SAFETY: the caller's struct rlimit (a fault is the caller's).
        let pair = unsafe { (new as *const [u64; 2]).read_unaligned() };
        if !rules::limit_valid(pair) {
            return -EINVAL;
        }
        Some(pair)
    };
    let previous = if data {
        let facts = match own_resources() {
            Ok(facts) => facts,
            Err(errno) => return errno,
        };
        if let Some([soft, hard]) = proposal {
            let ret = svc6(
                NR_PROC_SELF,
                abi::proc_self::OP_DATA_LIMIT_V1,
                soft,
                hard,
                0,
                0,
                0,
            );
            if ret != 0 {
                return ret;
            }
        }
        [facts.data_soft, facts.data_hard]
    } else {
        rules::rlimit(resource)
    };
    if old == 0 {
        return 0;
    }
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&previous[0].to_le_bytes());
    bytes[8..].copy_from_slice(&previous[1].to_le_bytes());
    write_checked(old, &bytes)
}

fn gettimeofday(tv: u64, tz: u64) -> i64 {
    if tv != 0 {
        // A timespec and a timeval are the same two 64-bit words.
        let [sec, nsec] = super::clock::wall();
        let ret = super::clock::write_timespec(tv, [sec, rules::microseconds(nsec)]);
        if ret != 0 {
            return ret;
        }
    }
    if tz != 0 {
        if tz < FIRST_PAGE {
            return -EFAULT;
        }
        // SAFETY: the caller's struct timezone (a fault is the caller's).
        unsafe { (tz as *mut u64).write_unaligned(0) };
    }
    0
}

/// sched_setaffinity(pid, cpusetsize, mask): accepted (and applied nowhere)
/// when the first word of the mask has CPU 0.
fn sched_setaffinity(pid: u64, size: u64, mask: u64) -> i64 {
    let ret = named_task(pid as u32);
    if ret != 0 {
        return ret;
    }
    if size == 0 {
        return -EINVAL;
    }
    if mask < FIRST_PAGE {
        return -EFAULT;
    }
    let mut raw = [0u8; rules::AFFINITY_BYTES];
    let take = size.min(rules::AFFINITY_BYTES as u64) as usize;
    // SAFETY: the caller's CPU mask, its first `take` bytes (a fault is the
    // caller's, as for the other arrays the libOS reads).
    unsafe { core::ptr::copy_nonoverlapping(mask as *const u8, raw.as_mut_ptr(), take) };
    if rules::affinity_accepted(u64::from_le_bytes(raw)) {
        0
    } else {
        -EINVAL
    }
}

/// flock(fd, op): EBADF for a number that is not open, else the operation's
/// check (nothing is locked).
fn flock(fd: u64, op: u64) -> i64 {
    let fd = fd as i32;
    if fd < 0 || (fd > 2 && svc6(NR_FCNTL, fd as u64, F_GETFD, 0, 0, 0, 0) < 0) {
        return -EBADF;
    }
    if rules::flock_op_ok(op as u32) {
        0
    } else {
        -EINVAL
    }
}

/// The task a scheduler call names: 0 for the caller itself (0 or its own
/// thread number) or another task the caller may name, else ESRCH or EPERM.
fn named_task(pid: u32) -> i64 {
    if pid == 0 || i64::from(pid) == svc6(NR_GETTID, 0, 0, 0, 0, 0, 0) {
        return 0;
    }
    if pid > i32::MAX as u32 {
        return -ESRCH;
    }
    if super::arm::rejudges() {
        return -EPERM;
    }
    match svc6(NR_TKILL, u64::from(pid), 0, 0, 0, 0, 0) {
        0 => 0,
        ret if ret == -ESRCH => -ESRCH,
        _ => -EPERM,
    }
}

/// sched_getaffinity(pid, cpusetsize, mask): one word, the scheduler's CPU
/// mask; a set shorter than a word is EINVAL.
fn sched_getaffinity(pid: u64, size: u64, mask: u64) -> i64 {
    let ret = named_task(pid as u32);
    if ret != 0 {
        return ret;
    }
    if size < rules::AFFINITY_BYTES as u64 {
        return -EINVAL;
    }
    if mask == 0 {
        return -EFAULT;
    }
    let facts = match own_resources() {
        Ok(facts) => facts,
        Err(errno) => return errno,
    };
    let ret = write_checked(mask, &facts.cpu_mask.to_le_bytes());
    if ret != 0 {
        return ret;
    }
    rules::AFFINITY_BYTES as i64
}

/// sysinfo(info): the uptime (the counter the libOS's waits read) and the
/// frame allocator's pages.
fn sysinfo(info: u64) -> i64 {
    if info == 0 {
        return -EFAULT;
    }
    let facts = match own_resources() {
        Ok(facts) => facts,
        Err(errno) => return errno,
    };
    let bytes = rules::sysinfo(
        super::arm::uptime_secs(),
        facts.user_pages_total,
        facts.user_pages_free,
    );
    write_checked(info, &bytes)
}

/// sched_getattr(pid, attr, size, flags): the same attributes for any task.
fn sched_getattr(attr: u64, size: u64, flags: u64) -> i64 {
    if flags as u32 != 0 || attr == 0 || size < rules::SCHED_ATTR_MIN_BYTES {
        return -EINVAL;
    }
    let bytes = rules::sched_attr_for_size(size);
    write_checked(attr, &bytes[..rules::sched_attr_len(size)])
}

/// getrandom(buf, len, flags): at most `GETRANDOM_MAX_BYTES` from the
/// Kernel's generator, which writes them into the caller's buffer itself.
/// Without a generator the answer is ENODEV (EAGAIN with GRND_NONBLOCK); an
/// unwritable buffer is EFAULT, whatever was written before.
fn getrandom(buf: u64, len: u64, flags: u64) -> i64 {
    let flags = flags as u32;
    if !rules::getrandom_flags_ok(flags) {
        return -EINVAL;
    }
    if len == 0 {
        return 0;
    }
    let len = rules::getrandom_len(len);
    if buf == 0 || buf.checked_add(len).is_none() {
        return -EFAULT;
    }
    let mut done = 0;
    while done < len {
        let chunk = (len - done).min(RANDOM_CHUNK);
        let ret = svc6(NR_RANDOM_BYTES, buf + done, chunk, 0, 0, 0, 0);
        if ret < 0 {
            return if ret == -ENODEV && flags & rules::GRND_NONBLOCK != 0 {
                -EAGAIN
            } else {
                ret
            };
        }
        done += chunk;
    }
    len as i64
}

/// getrusage(who, usage): the CPU time of the process or the thread as user
/// time (`rules::rusage`), zero for the children; EINVAL for another `who`,
/// EFAULT for an output the caller cannot write. The time is the libOS's
/// CPU-time clock of the process or the thread (`clock.rs`); a refused
/// sample leaves it zero.
fn getrusage(who: u64, usage: u64) -> i64 {
    let mut cpu_ns = 0i64;
    match rules::rusage_who(who as i64) {
        rules::RusageWho::Invalid => return -EINVAL,
        rules::RusageWho::Children => {}
        rules::RusageWho::Clock(clock) => {
            if let Ok(sample) = super::clock::now(clock) {
                cpu_ns = sample[0]
                    .saturating_mul(1_000_000_000)
                    .saturating_add(sample[1]);
            }
        }
    }
    write_checked(usage, &rules::rusage(cpu_ns))
}

/// Write `bytes` (at most a page) to the caller's `dst` after the Kernel's
/// own copy-out check of that range: its generator writes the range's
/// first and last bytes (EFAULT for an address the caller cannot write),
/// then the answer replaces them. 0 or -EFAULT. Without a generator nothing
/// is checked (a fault is then the caller's).
pub(super) fn write_checked(dst: u64, bytes: &[u8]) -> i64 {
    let len = bytes.len() as u64;
    if len == 0 {
        return 0;
    }
    let probe = len.min(RANDOM_CHUNK);
    let last = dst.wrapping_add(len - probe);
    for at in [dst, last] {
        if svc6(NR_RANDOM_BYTES, at, probe, 0, 0, 0, 0) == -EFAULT {
            return -EFAULT;
        }
        if last == dst {
            break;
        }
    }
    // SAFETY: the caller's buffer, which the Kernel has just written.
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), dst as *mut u8, bytes.len()) };
    0
}
