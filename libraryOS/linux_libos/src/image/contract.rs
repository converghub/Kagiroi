//! Debug-only mediation of Linux observations. The peer is a surviving
//! process, not an in-process log. No allocation or application pointer
//! crosses the journal. This is a cooperative diagnostic, not isolation.
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use linux_libos::recovery::{self as policy, HELLO, MAX_DATA, MAX_WORKERS, PID, REJECT, TID};

use super::{exit_group, pipe, serve, svc6_raw, yield_hint};

#[path = "memory_watch.rs"]
pub(super) mod memory_watch;
#[path = "turns.rs"]
pub(super) mod turns;

static WATCH: AtomicBool = AtomicBool::new(false);
pub(super) fn watch() -> bool {
    WATCH.load(Ordering::Acquire)
}

static READ: AtomicU64 = AtomicU64::new(0);
static WRITE: AtomicU64 = AtomicU64::new(0);
static BUSY: AtomicBool = AtomicBool::new(false);
static COMPLETED_WRITES: AtomicU64 = AtomicU64::new(0);

struct Worker {
    tid: AtomicU64,
    name: AtomicU64,
    count: AtomicU64,
}
static WORKERS: [Worker; MAX_WORKERS] = [const {
    Worker {
        tid: AtomicU64::new(0),
        name: AtomicU64::new(0),
        count: AtomicU64::new(0),
    }
}; MAX_WORKERS];

pub(super) fn active() -> bool {
    READ.load(Ordering::Acquire) != 0
}

fn fail() -> ! {
    exit_group(125)
}

fn tid() -> u64 {
    let n = svc6_raw(TID, 0, 0, 0, 0, 0, 0);
    if n <= 0 {
        fail();
    }
    n as u64
}

pub(super) fn enter(name: u64) {
    let t = tid();
    for w in &WORKERS {
        if w.tid
            .compare_exchange(0, t, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
        {
            w.count.store(0, Ordering::Relaxed);
            w.name.store(name, Ordering::Release);
            if name != 1 && turns::active() {
                turns::resume(name);
            }
            return;
        }
    }
    fail()
}

fn current() -> &'static Worker {
    let t = tid();
    WORKERS
        .iter()
        .find(|w| w.tid.load(Ordering::Acquire) == t)
        .unwrap_or_else(|| fail())
}

fn transfer(nr: u64, fd: u64, bytes: &mut [u8]) {
    let mut offset = 0;
    while offset < bytes.len() {
        let left = &mut bytes[offset..];
        let got = pipe::observe(fd, nr == 64, left);
        if got <= 0 || got as usize > left.len() {
            exit_group(124);
        }
        offset += got as usize;
    }
}

/// One request at a time, including at clone and at stdout. A replay
/// turn for another worker releases the lock *before* waiting. Never
/// serialize a futex wait behind this lock.
fn order<R>(
    key: [u64; 3],
    result: i64,
    data: &mut [u8],
    deliver: impl FnOnce(i64, &[u8]) -> R,
) -> R {
    let mut wire = [0u8; 40 + MAX_DATA];
    wire[40..40 + data.len()].copy_from_slice(data);
    let value = begin(key, result, &mut wire);
    let result = deliver(value, &wire[40..40 + data.len()]);
    BUSY.store(false, Ordering::Release);
    result
}

// Share the transfer loop between all return types in the fixed-size image.
#[inline(never)]
fn begin(key: [u64; 3], result: i64, wire: &mut [u8; 40 + MAX_DATA]) -> i64 {
    let name = current().name.load(Ordering::Acquire);
    let write = WRITE.load(Ordering::Acquire);
    let read = READ.load(Ordering::Acquire);
    for (i, v) in [name, key[0], key[1], key[2], result as u64]
        .iter()
        .enumerate()
    {
        wire[i * 8..][..8].copy_from_slice(&v.to_le_bytes());
    }
    for _ in 0..512 {
        while BUSY.swap(true, Ordering::Acquire) {
            yield_hint();
        }
        transfer(64, write, wire);
        let mut code = [0];
        transfer(63, read, &mut code);
        match code[0] {
            b'~' if key[0] == 64 => {
                // Snapshot while holding BUSY so the wakeup cannot get lost.
                // A yield hint need not schedule the rightful writer. Let it
                // acquire BUSY without further requests from this caller.
                let epoch = COMPLETED_WRITES.load(Ordering::Relaxed);
                BUSY.store(false, Ordering::Release);
                let until = super::arm::cntvct().saturating_add(2 * super::arm::cntfrq());
                while COMPLETED_WRITES.load(Ordering::Acquire) == epoch {
                    if super::arm::cntvct() >= until {
                        exit_group(123);
                    }
                    super::direct::pause();
                }
                continue;
            }
            b'=' => transfer(63, read, &mut wire[32..]),
            b'+' => {}
            _ => fail(),
        }
        return i64::from_le_bytes(wire[32..40].try_into().unwrap());
    }
    exit_group(122)
}

pub(super) fn fork(nr: u64, flags: u64, thread: bool) -> u64 {
    if !thread {
        refuse(nr, flags);
    }
    let parent = current();
    let index = parent.count.fetch_add(1, Ordering::Relaxed) + 1;
    let name = policy::child(parent.name.load(Ordering::Acquire), index).unwrap_or_else(|| fail());
    order([nr, flags, name], 0, &mut [], |_, _| name)
}

fn refuse(nr: u64, arg: u64) -> ! {
    order([REJECT, nr, arg], 0, &mut [], |_, _| ());
    fail()
}

/// Installed only before entering the dynamic linker. Fixed-width fd
/// numbers avoid walking beyond the environment string's terminator.
pub(super) fn enable(words: impl Fn(usize) -> u64, aux: usize) {
    for i in words(0) as usize + 2..aux - 1 {
        let ptr = words(i) as *const u8;
        // SAFETY: the loader supplies terminated environment strings.
        // The comparison short-circuits at a NUL, including inside a number.
        let byte = |j| unsafe { ptr.add(j).read() };
        let prefix = b"KAGIROI_OBSERVE_V1=";
        if !prefix.iter().enumerate().all(|(i, &b)| byte(i) == b) {
            continue;
        }
        let number = |start| {
            let mut n = 0u64;
            for j in start..start + 4 {
                let b = byte(j);
                if !b.is_ascii_digit() {
                    fail();
                }
                n = n * 10 + u64::from(b - b'0');
            }
            n
        };
        let r = number(prefix.len());
        let w = number(prefix.len() + 4);
        let suffix = byte(prefix.len() + 8);
        let watched = suffix == b'M' && byte(prefix.len() + 9) == 0;
        let serialized = suffix == b'T' && byte(prefix.len() + 9) == 0;
        if (suffix != 0 && !watched && !serialized) || active() || r < 3 || w < 3 || r == w {
            fail();
        }
        if serialized {
            turns::enable(&words, aux);
        }
        WATCH.store(watched, Ordering::Release);
        WRITE.store(w, Ordering::Release);
        READ.store(r, Ordering::Release);
    }
}

pub(super) fn handshake() {
    pipe::adopt_inherited();
    for fd in [READ.load(Ordering::Acquire), WRITE.load(Ordering::Acquire)] {
        if pipe::kind(fd) != pipe::END {
            fail();
        }
    }
    enter(1);
    let pid = svc6_raw(PID, 0, 0, 0, 0, 0, 0);
    if pid <= 0 {
        fail();
    }
    order([HELLO, 1, 0], pid, &mut [], |_, _| ());
    if turns::active() {
        turns::start();
    }
}

fn copy(dst: u64, bytes: &[u8], len: usize) {
    if len > bytes.len() || (len != 0 && pipe::copy_out(dst, &bytes[..len]) != 0) {
        fail();
    }
}

pub(super) fn device(minor: u8, dst: u64, len: usize, n: i64, bytes: &mut [u8]) -> i64 {
    order(
        [policy::DEVICE, minor as u64, len as u64],
        n,
        bytes,
        |r, b| {
            if r > 0 {
                if r as usize > len {
                    fail();
                }
                copy(dst, b, r as usize);
            }
            r
        },
    )
}

/// Only explicit local operations may follow their usual path.
pub(super) fn intercept(nr: u64, x: &[u64; 31]) -> Option<i64> {
    use policy::Effect::*;
    let [a, b, c, d, e, f] = [x[0], x[1], x[2], x[3], x[4], x[5]];
    if watch()
        && let Some(answer) = memory_watch::mapping(nr, x)
    {
        return Some(answer);
    }
    if nr == 56 && c == 2 {
        // Only the checked, local copy participates in the decision. No
        // second lookup of an application-controlled path or real file.
        let mut name = [0; 10];
        if super::procself::copy_in(b, &mut name) == 0 && policy::private_sink(c, &name) {
            return Some(super::random::private_sink());
        }
    }
    if !policy::permits(nr, a, b, c, d)
        || (nr == 25 && b == 4 && pipe::kind(a) != pipe::END)
        || matches!(nr, 25 | 29 | 57 | 62..=65 | 67 | 80)
            && (a == READ.load(Ordering::Acquire) || a == WRITE.load(Ordering::Acquire))
        || matches!(nr, 63 | 65 | 67) && a == 0 && current().name.load(Ordering::Acquire) != 1
    {
        let arg = match nr {
            24 => (a << 32) | u64::from(b as u32),
            25 if b == 4 => (a << 32) | u64::from(c as u32),
            25 | 29 => b,
            56 => c,
            222 => d,
            _ => 0,
        };
        refuse(nr, arg);
    }
    if turns::active() && matches!(nr, 93 | 96 | 98 | 124) {
        return turns::intercept(nr, x);
    }
    let effect = policy::effect(nr);
    match effect {
        Refuse | Unknown => refuse(nr, a),
        Spawn => None, // clone::redirect checks the flags and records the lineage
        Local => {
            if nr == 93 {
                current().tid.store(0, Ordering::Release);
            }
            if nr == 222 && d & 3 == 1 {
                // Only immutable backing, no propagation of subsequent writes.
                return Some(serve(nr, a, b, c, (d & !3) | 2, e, f, true));
            }
            None
        }
        ProcessId => {
            // Task observations share a lane. Internal runtime and kernel
            // bookkeeping still use physical IDs via svc6_raw.
            let key = if nr == PID { 0 } else { nr };
            let result = if matches!(nr, PID | TID) {
                svc6_raw(nr, a, b, c, d, e, f)
            } else {
                serve(nr, a, b, c, d, e, f, true)
            };
            Some(order([PID, key, 0], result, &mut [], |r, _| r))
        }
        Discard => {
            // The only writable descriptor that can be installed over
            // stdin/out/err here is a locally emulated read/write null.
            let sink = super::random::word(linux_libos::random_device::MINOR_NULL, 2);
            if super::random::device_of(a) != Some(sink) {
                refuse(nr, a);
            }
            None
        }
        Write if a == 2 => None, // diagnostics abort the session
        Write => Some(order([nr, a, c], 0, &mut [], |_, _| {
            let result = serve(nr, a, b, c, d, e, f, true);
            COMPLETED_WRITES.fetch_add(1, Ordering::Release);
            result
        })),
        Clock | Wall | Random | SystemInfo | ResourceUsage => {
            let mut buf = [0; MAX_DATA];
            let addr = buf.as_mut_ptr() as u64;
            let (key, dst, result) = match effect {
                Clock | ResourceUsage => ([nr, a, 0], b, serve(nr, a, addr, 0, 0, 0, 0, true)),
                SystemInfo => ([nr, 0, 0], a, serve(nr, addr, 0, 0, 0, 0, 0, true)),
                Wall if a == 0 => return None,
                Wall => ([nr, 1, 0], a, serve(nr, addr, 0, 0, 0, 0, 0, true)),
                Random => ([nr, b, c], a, serve(nr, addr, b, c, 0, 0, 0, true)),
                _ => fail(),
            };
            Some(order(key, result, &mut buf, |r, bytes| {
                if r >= 0 {
                    if effect == Random && r as u64 > b {
                        fail();
                    }
                    let len = match effect {
                        Random => r as usize,
                        ResourceUsage => linux_libos::linux_values::RUSAGE_BYTES,
                        SystemInfo => linux_libos::linux_values::SYSINFO_BYTES,
                        _ => 16,
                    };
                    copy(dst, bytes, len);
                }
                r
            }))
        }
    }
}
