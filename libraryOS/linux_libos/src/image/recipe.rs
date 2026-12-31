//! Interpreter for a bounded, opt-in compatibility experiment.
//!
//! Only the requesting image (and its fork descendants) has these objects.
//! A held one-way stream may acquire another description of that same end.
//! No new endpoint authority, external server or persistent IPC key is involved.
//! Linux syscall filters still judge the original registers. Do not run
//! recipes after a filter, credentials change, vfork or in a recovery run.

use abi::linux_memory as wire;
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use linux_libos::recipe::{self as rules, Program};
use portable_atomic::AtomicU128;

use super::{Global, memory};

mod counters;
mod pages;
mod timers;

const PAGE: u64 = 4096;
const SETS: usize = 64;
const SEGMENTS: usize = 32;
const ENOSYS: i64 = -38;
const EINVAL: i64 = -22;
const UNSUPPORTED: i64 = -95;
const ENOSPC: i64 = -28;
const EACCES: i64 = -13;
const ENOMEM: i64 = -12;
const EIDRM: i64 = -43;
const EAGAIN: i64 = -11;

pub(super) const PROTECT: u64 = wire::NR_MPROTECT as u64;

static REQUEST: Global<MaybeUninit<Option<Program>>> = Global::new(MaybeUninit::uninit());
static ADDRESS: AtomicU64 = AtomicU64::new(0);
static ORIGINS: AtomicBool = AtomicBool::new(false);

// The image's writable segment is zeroed after its configuration word.
// An Option's representation need not be all zero: write both cases.
pub(super) fn prepare(words: impl Fn(usize) -> u64, aux: usize) {
    // SAFETY: entry, one thread, before register or any use of REQUEST.
    unsafe { (*REQUEST.get()).write(initial(words, aux)) };
}

fn initial(words: impl Fn(usize) -> u64, aux: usize) -> Option<Program> {
    #[cfg(recovery_diagnostic)]
    if super::contract::active() {
        return None;
    }
    let mut program = None;
    // auxv_start has already bounded the vector and found its terminator.
    for i in words(0) as usize + 2..aux - 1 {
        let at = words(i) as *const u8;
        // SAFETY: the loader's initial NUL-terminated environment. The
        // prefix contains no NUL; never read after the first mismatch.
        let byte = |j| unsafe { at.add(j).read() };
        if !rules::ENV.iter().enumerate().all(|(j, b)| byte(j) == *b) {
            continue;
        }
        if program.is_some() {
            return None;
        }
        let mut text = [0; rules::BYTES];
        for (j, b) in text.iter_mut().enumerate() {
            *b = byte(rules::ENV.len() + j);
            if *b == 0 {
                return None;
            }
        }
        if byte(rules::ENV.len() + text.len()) != 0 {
            return None;
        }
        program = Some(Program::decode(&text)?);
    }
    program
}

fn program() -> Option<Program> {
    // SAFETY: prepare writes the single immutable value before registration.
    unsafe { (*REQUEST.get()).assume_init() }
}

pub(super) fn nofile() -> Option<[u64; 2]> {
    program()?.nofile().filter(|_| permitted())
}

pub(super) fn streams() -> bool {
    program().is_some_and(|p| p.streams) && permitted()
}

pub(super) fn observing() -> bool {
    program().is_some()
}

fn permitted() -> bool {
    !super::arm::rejudges() && super::clone::child().is_none() && !super::ids::restricted()
}

// A process-local fallback lock cannot synchronize fork descendants.
const _: () = assert!(AtomicU128::is_always_lock_free());

/// One anonymous shared page, initialized to zero at allocation. Contains
/// only numbers, never process-local pointers. IDs carry a generation; slots
/// can be reused after removal. It dies with the last process mapping it.
#[repr(C)]
struct Family {
    sets: [AtomicU128; SETS],
    changes: [AtomicU32; SETS],
    waiting: [AtomicU64; 256],
    owners: [AtomicU32; SEGMENTS],
}
const _: () = assert!(core::mem::size_of::<Family>() <= PAGE as usize);

fn shared(bytes: u64) -> Result<u64, i64> {
    let prot = u64::from(wire::PROT_READ | wire::PROT_WRITE);
    let flags = u64::from(wire::MAP_ANONYMOUS | wire::MAP_SHARED);
    let at = memory::own_map(bytes, prot, flags, u64::MAX, 0);
    if at <= 0 {
        return Err(if at == 0 { ENOMEM } else { at });
    }
    Ok(at as u64)
}

pub(super) fn start() {
    if program().is_some_and(|p| p.origins) && permitted() {
        // Registration is per image. A failed request leaves the existing
        // signal ABI in place and the original probe cannot pass.
        for _ in 0..8 {
            let rc = super::svc6(
                abi::syscall::SYS_EXO_SIGNAL_V1 as u64,
                if program().is_some_and(|p| p.real) {
                    abi::signal_upcall::OP_CAPTURE_ORIGIN_V2
                } else {
                    abi::signal_upcall::OP_CAPTURE_ORIGIN_V1
                },
                // Linux AArch64 realtime signals start at 32, including
                // the two channels some C libraries reserve internally.
                u64::MAX << 31,
                0,
                0,
                0,
                0,
            );
            if rc != EAGAIN {
                ORIGINS.store(rc == 0, Ordering::Release);
                break;
            }
            super::yield_hint();
        }
    }
    if program().is_some_and(|p| p.real)
        && permitted()
        && (!ORIGINS.load(Ordering::Acquire) || timers::inherit().is_err())
    {
        super::exit_group(126);
    }
    if program().is_some_and(|p| p.lowest) && permitted() {
        // After the console handover, release the low reservation for all
        // implicit publications in this table. On refusal keep the original
        // floor. Duplicating and closing a file would drop unrelated locks.
        super::svc6(
            abi::syscall::SYS_EXO_PROC_SELF_V1 as u64,
            abi::proc_self::OP_DESCRIPTOR_FLOOR_V1,
            0,
            0,
            0,
            0,
            0,
        );
    }
    if program().is_some_and(|p| p.aliases || p.counters())
        && permitted()
        && let Ok(at) = shared(PAGE)
    {
        ADDRESS.store(at, Ordering::Release);
    }
}

fn family() -> Option<&'static Family> {
    let at = ADDRESS.load(Ordering::Acquire);
    if at == 0 {
        return None;
    }
    // SAFETY: start installed a page-aligned, zero-filled mapping for the
    // family. No field is non-atomic. It is never detached or reused.
    Some(unsafe { &*(at as *const Family) })
}

pub(super) fn wait_limit(ns: u64, start: u64, freq: u64) -> u64 {
    timers::wait_limit(ns, start, freq)
}

pub(super) fn take_signal(
    info: &mut abi::signal_upcall::TakenV1,
    take: impl FnOnce(&mut abi::signal_upcall::TakenV1) -> i64,
) -> i64 {
    timers::take(info, take)
}

pub(super) fn after_group(signo: u32, code: i32) {
    timers::after_group(signo, code);
}

pub(super) fn accept_counter(info: &mut abi::signal_upcall::TakenV1) -> bool {
    timers::accept(info)
}

pub(super) fn recheck_counters(mask: u64) {
    timers::resume_periodic(mask)
}

pub(super) fn interrupts_futex() -> bool {
    program().is_some_and(|p| p.notifications) && permitted()
}

pub(super) fn exec_interval() -> Option<(u64, [u8; 24])> {
    if program().is_some_and(|p| p.real) && permitted() {
        timers::snapshot()
    } else {
        None
    }
}

pub(super) fn before_fork() -> bool {
    family().is_none_or(pages::before_fork)
}

pub(super) fn parent_resumed() {
    if ADDRESS.load(Ordering::Acquire) != 0 {
        pages::unlock();
    }
}

pub(super) fn call(nr: u64, a: u64, b: u64, c: u64, d: u64) -> i64 {
    let Some(p) = program() else {
        return ENOSYS;
    };
    if !permitted() {
        return ENOSYS;
    }
    match nr {
        102 | 103 if !p.real || !ORIGINS.load(Ordering::Acquire) => return ENOSYS,
        102 | 103 => return timers::call(p, nr, a, b, c, d),
        107..=111 if p.timer_clocks() == 0 => return ENOSYS,
        107..=111 => return timers::call(p, nr, a, b, c, d),
        125 | 126 => return p.priority(a as u32, nr == 125),
        143 | 145 if !p.same_ids => return ENOSYS,
        143 | 145 => {
            return match super::ids::credentials() {
                Ok(facts) => {
                    linux_libos::credentials::unchanged_pair(nr, a as u32, b as u32, facts)
                }
                Err(errno) => errno,
            };
        }
        190..=193 if !p.counters() => return ENOSYS,
        194..=197 if !p.aliases => return ENOSYS,
        _ => {}
    }
    let Some(family) = family() else {
        return ENOMEM;
    };
    let result = match nr {
        190 => counters::create(family, a, b as i32, c as u32),
        191 => counters::control(family, a as u32, b as u32, c as u32, d),
        192 | 193 => counters::apply(family, p, a as u32, b, c, if nr == 192 { d } else { 0 }),
        194..=197 => pages::call(family, nr, a, b, c),
        _ => Err(ENOSYS),
    };
    result.unwrap_or_else(|rc| rc)
}

pub(super) fn after_fork() {
    pages::after_fork();
    timers::after_fork();
}

/// Do not allow a new mapping to replace a private control page or a
/// recorded attachment, which would make a later detach unmap other data.
pub(super) fn range_guard(
    nr: u64,
    a: u64,
    b: u64,
    c: u64,
    d: u64,
    e: u64,
) -> Result<Option<impl Drop>, i64> {
    let at = ADDRESS.load(Ordering::Acquire);
    if at == 0
        || !match nr {
            memory::NR_MMAP => d & u64::from(wire::MAP_FIXED) != 0,
            memory::NR_MREMAP | PROTECT | memory::NR_MUNMAP | memory::NR_MADVISE => true,
            _ => false,
        }
    {
        return Ok(None);
    }
    let guard = pages::lock();
    let check = |start: u64, len: u64| {
        let end = start.saturating_add(len.max(1));
        if start < at + PAGE && at < end {
            return Err(-(abi::errno::EBUSY as i64));
        }
        guard.check(start, end, (nr == PROTECT).then_some(c))
    };
    check(a, b)?;
    if nr == memory::NR_MREMAP && d & wire::MREMAP_FIXED != 0 {
        check(e, c)?;
    }
    Ok(Some(guard))
}
