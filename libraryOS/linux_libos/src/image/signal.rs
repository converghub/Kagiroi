//! Signal dispositions, the alternate stack and handler delivery (signal
//! migration stages B2-1 and B2-2, `abi::signal_upcall`).
//!
//! The dispositions (`rt_sigaction`) are this table's: the process's threads
//! share it as they share this memory, a fork copies it, and a vfork child
//! changes only its own view (`clone.rs`). The Kernel learns only the class
//! of each (handled, ignored or the default), for its thread group, which
//! is what it needs to drop, end the process or call the entry. The
//! alternate stack (`sigaltstack`) is the libOS's as well: each thread's is
//! kept in its record (`thread_state.rs`), a vfork child's in its own view.
//!
//! At a return to EL0 outside this image's text (and the judged-call stub)
//! where a signal its group handles is deliverable, the Kernel dequeues the
//! signal, keeps the interrupted registers and enters `libos_signal_entry`
//! (`entry.S`) with the stack pointer the registration's reserve below the
//! interrupted one. The libOS fetches the record, writes the Linux frame
//! where Linux puts it (below the interrupted stack pointer, or at the top
//! of the alternate stack with SA_ONSTACK), applies the delivery's state
//! change (the handler's mask, SA_RESETHAND, SS_AUTODISARM) and enters the
//! handler through the redirect's return. The handler returns through
//! SA_RESTORER or the vDSO's `__kernel_rt_sigreturn`, whose `rt_sigreturn`
//! a Linux syscall filter judges and the libOS serves: it reads the frame
//! back into the redirect's frame and the entry's vector registers, and
//! restores the mask and the alternate stack. A frame Linux could not write
//! or read either ends the process with SIGSEGV, as Linux does.
//!
//! No asynchronous upcall interrupts the libOS: a signal waits for the next
//! return to the application. A synchronous SIGSYS for a filtered call the
//! libOS issued (from its text or the judged-call stub) is the
//! application's: its frame records that call, as Linux's would. Delivery
//! uses this table and the Kernel's own operations only, never a Linux call
//! a filter could trap.
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering, fence};

use abi::signal_upcall::{self as wire, RecordV1};
use abi::svc_redirect::{SvcRedirectFrameV1, svc_redirect_frame_address_v1};
use linux_libos::{signal_frame, transfer};

use super::svc6;

const NR_SIGNAL: u64 = abi::syscall::SYS_EXO_SIGNAL_V1 as u64;
pub(super) const NR_SIGALTSTACK: u64 = 132;
pub(super) const NR_RT_SIGACTION: u64 = 134;
pub(super) const NR_RT_SIGRETURN: u64 = 139;
const NR_SCHED_YIELD: u64 = 124;
pub(super) const NR_RT_SIGSUSPEND: u64 = 133;
pub(super) const NR_RT_SIGTIMEDWAIT: u64 = 137;
pub(super) const NR_NANOSLEEP: u64 = 101;
pub(super) const NR_CLOCK_NANOSLEEP: u64 = 115;
const CLOCK_REALTIME: u64 = 0;
const TIMER_ABSTIME: u64 = 1;

/// rt_sigsuspend: install the mask once and wait on the thread's own signal
/// bit. A wake from a stale bit or timeout only causes another check of the
/// same mask. A thread without an upcall entry (`start` registers it for
/// every thread; clones inherit it) cannot be woken for a handler: it gets
/// EINTR at once, as the Kernel's former non-waiting rt_sigsuspend gave.
pub(super) fn suspend(mask: u64, size: u64) -> i64 {
    // Linux checks the size, then copies the set (a null set is a fault).
    if size != 8 {
        return -(abi::errno::EINVAL as i64);
    }
    if mask == 0 {
        return -(abi::errno::EFAULT as i64);
    }
    let call = |step, mask, size| svc6(NR_SIGNAL, wire::OP_SIGSUSPEND_V1, step, mask, size, 0, 0);
    let mut result = call(wire::SIGSUSPEND_BEGIN_V1, mask, size);
    if result == -(abi::errno::EOPNOTSUPP as i64) {
        return -(abi::errno::EINTR as i64);
    }
    while result == 0 {
        super::arm::wait_for_signal(None);
        result = call(wire::SIGSUSPEND_POLL_V1, 0, 0);
        if result < 0 {
            call(wire::SIGSUSPEND_CANCEL_V1, 0, 0);
        }
    }
    if result == 1 {
        -(abi::errno::EINTR as i64)
    } else {
        result
    }
}

/// Take a pending signal of `set` (`OP_TAKE_V1`, stage B2-3). With
/// `interrupt`, `EINTR` when none of the set is pending and another signal
/// is deliverable (it is delivered on the return to the application).
pub(super) fn take(set: u64, interrupt: bool) -> Result<Option<wire::TakenV1>, i64> {
    let mut taken = wire::TakenV1::default();
    let flags = if interrupt {
        wire::TAKE_INTERRUPT_V1
    } else {
        0
    };
    let rc = super::recipe::take_signal(&mut taken, |dst| {
        svc6(
            NR_SIGNAL,
            wire::OP_TAKE_V1,
            set,
            (dst as *mut wire::TakenV1) as u64,
            flags,
            0,
            0,
        )
    });
    match rc {
        0 => Ok(None),
        1.. => Ok(Some(taken)),
        _ => Err(rc),
    }
}

/// The lowest pending signal of `set`, taking nothing (0: none).
pub(super) fn peek(set: u64) -> u32 {
    let rc = svc6(
        NR_SIGNAL,
        wire::OP_TAKE_V1,
        set,
        0,
        wire::TAKE_PEEK_V1,
        0,
        0,
    );
    u32::try_from(rc).unwrap_or(0)
}

pub(super) const NR_RT_SIGPROCMASK: u64 = 135;
pub(super) const NR_RT_SIGPENDING: u64 = 136;
/// The lowest address a signal set may start at; below it is EFAULT.
const FIRST_PAGE: u64 = 0x1000;

/// rt_sigprocmask(how, set, old, size) of the calling thread (stage M). The
/// Kernel keeps the mask it delivers by: the current one is its fact of the
/// thread (675), the new one is set whole (`OP_MASK_V1`, which keeps
/// SIGKILL and SIGSTOP unblocked and delivers what it unblocks at the
/// return to the application). Only the thread changes its own mask, so the
/// read and the set need not be one step. The mask is set before the old
/// one is written, as Linux does; `set` is the caller's memory (a fault is
/// the caller's), `old` is checked by the Kernel first (EFAULT).
pub(super) fn procmask(how: u64, set: u64, old: u64, size: u64) -> i64 {
    use linux_libos::signal_wait as rules;
    const EINVAL: i64 = abi::errno::EINVAL as i64;
    const EFAULT: i64 = abi::errno::EFAULT as i64;
    if size != rules::SIGSET_BYTES {
        return -EINVAL;
    }
    if set == 0 && old == 0 {
        return 0;
    }
    let current = match super::clock::own_resources() {
        Ok(facts) => facts.signal_mask,
        Err(errno) => return errno,
    };
    if set != 0 {
        if set < FIRST_PAGE {
            return -EFAULT;
        }
        // SAFETY: the caller's sigset (a fault is the caller's).
        let requested = unsafe { (set as *const u64).read_unaligned() };
        let Some(next) = rules::procmask(how, current, requested) else {
            return -EINVAL;
        };
        let rc = svc6(NR_SIGNAL, wire::OP_MASK_V1, next, 0, 0, 0, 0);
        if rc >= 0 {
            super::recipe::recheck_counters(!current & next);
        }
        if rc < 0 {
            return rc;
        }
    }
    if old != 0 {
        return super::values::write_checked(old, &current.to_le_bytes());
    }
    0
}

/// rt_sigpending(set, size) of the calling thread (stage M): the pending
/// signals its mask blocks. The pending ones are read from the Kernel's
/// record one by one (`OP_TAKE_V1` peeking, nothing taken), the mask from
/// its facts (675). A thread whose calls the Kernel's permission table
/// decides asks the Kernel first, which refuses it, as before.
pub(super) fn pending(set: u64, size: u64) -> i64 {
    use linux_libos::signal_wait as rules;
    const EINVAL: i64 = abi::errno::EINVAL as i64;
    if super::ids::restricted() {
        return svc6(NR_RT_SIGPENDING, set, size, 0, 0, 0, 0);
    }
    if set == 0 || size != rules::SIGSET_BYTES {
        return -EINVAL;
    }
    let mask = match super::clock::own_resources() {
        Ok(facts) => facts.signal_mask,
        Err(errno) => return errno,
    };
    let mut left = wire::SIGNAL_MASK_V1;
    let mut pending = 0u64;
    loop {
        let sig = peek(left);
        if sig == 0 || sig > 64 {
            break;
        }
        let bit = 1u64 << (sig - 1);
        pending |= bit;
        left &= !bit;
    }
    super::values::write_checked(set, &rules::pending_blocked(pending, mask).to_le_bytes())
}

/// rt_sigtimedwait (stage B2-3): the Kernel takes a pending signal of the
/// set, which the libOS waits for on the thread's SIGNAL bit. A deliverable
/// signal outside the set ends the wait with EINTR (it is delivered on the
/// return); the timeout ends it with EAGAIN. The set, the timeout and the
/// siginfo are the caller's memory (a fault is the caller's).
pub(super) fn timedwait(set: u64, info: u64, timeout: u64, size: u64) -> i64 {
    if size != 8 {
        return -(abi::errno::EINVAL as i64);
    }
    if set == 0 {
        return -(abi::errno::EFAULT as i64);
    }
    // SAFETY: the caller's signal set.
    let set = unsafe { (set as *const u64).read_unaligned() };
    let deadline = if timeout == 0 {
        None
    } else {
        // SAFETY: the caller's timespec.
        let [sec, nsec] = unsafe { (timeout as *const [i64; 2]).read_unaligned() };
        if sec < 0 || !(0..1_000_000_000).contains(&nsec) {
            return -(abi::errno::EINVAL as i64);
        }
        let ns = (sec as u64)
            .saturating_mul(1_000_000_000)
            .saturating_add(nsec as u64);
        Some(super::arm::deadline_after(ns))
    };
    loop {
        match take(set, true) {
            Ok(Some(taken)) => {
                if info != 0 {
                    let record = linux_libos::signal_wait::siginfo(&taken);
                    // SAFETY: the caller's siginfo_t.
                    unsafe {
                        (info as *mut [u8; linux_libos::signal_wait::SIGINFO_BYTES])
                            .write_unaligned(record)
                    };
                }
                return i64::from(taken.signo);
            }
            Ok(None) => {}
            Err(errno) => return errno,
        }
        if deadline.is_some_and(|deadline| super::arm::now() >= deadline) {
            return -(abi::errno::EAGAIN as i64);
        }
        super::arm::wait_for_signal(deadline);
    }
}

/// nanosleep and clock_nanosleep (stages B2-3 and M): the libOS sleeps on
/// the WaitSet until the deadline and a deliverable signal ends the sleep
/// with EINTR (it is delivered on the return), the time left written to
/// `rem` of a relative sleep. An absolute sleep reads its clock first
/// (`clock.rs`, no Kernel call). The thread's CPU-time clock is EINVAL and
/// the clocks without a sleep (the process's CPU time, the raw and coarse
/// ones) EOPNOTSUPP, as in Linux; the Kernel serves none of them. The
/// request is the caller's memory (a fault is the caller's); `rem` is
/// checked by a Kernel write first.
pub(super) fn sleep(nr: u64, a: u64, b: u64, c: u64, d: u64) -> i64 {
    let (clock, flags, req, rem) = if nr == NR_NANOSLEEP {
        (CLOCK_REALTIME, 0, a, b)
    } else {
        (a, b, c, d)
    };
    match clock {
        0 | 1 | 7 | 8 | 9 | 11 => {}
        2 | 4 | 5 | 6 => return -(abi::errno::EOPNOTSUPP as i64),
        _ => return -(abi::errno::EINVAL as i64),
    }
    if flags & !TIMER_ABSTIME != 0 {
        return -(abi::errno::EINVAL as i64);
    }
    if req == 0 {
        return -(abi::errno::EFAULT as i64);
    }
    // SAFETY: the caller's timespec.
    let [sec, nsec] = unsafe { (req as *const [i64; 2]).read_unaligned() };
    if sec < 0 || !(0..1_000_000_000).contains(&nsec) {
        return -(abi::errno::EINVAL as i64);
    }
    let mut ns = (sec as u64)
        .saturating_mul(1_000_000_000)
        .saturating_add(nsec as u64);
    if flags != 0 {
        match super::clock::now(clock) {
            Ok(now) => ns = linux_libos::clock::left_ns(ns, now),
            Err(errno) => return errno,
        }
    }
    let deadline = super::arm::deadline_after(ns);
    loop {
        if let Err(errno) = take(0, true) {
            if errno == -(abi::errno::EINTR as i64) && flags == 0 && rem != 0 {
                let left = super::arm::left_ns(deadline);
                let left = linux_libos::clock::split_ns(left);
                let rc = super::clock::write_timespec(rem, left);
                if rc != 0 {
                    return rc;
                }
            }
            return errno;
        }
        if super::arm::now() >= deadline {
            return 0;
        }
        super::arm::wait_for_signal(Some(deadline));
    }
}

/// One disposition: the AArch64 kernel's `struct sigaction` (handler,
/// flags, restorer, mask).
pub(super) type Action = [u64; 4];
const DEFAULT_ACTION: Action = [0; 4];

/// The process's dispositions. A writer holds `WRITER` and makes `SEQUENCE`
/// odd while it changes an entry; readers (the upcall among them) never
/// wait for a writer's call to the Kernel.
static ACTIONS: [[AtomicU64; 4]; 64] = [const { [const { AtomicU64::new(0) }; 4] }; 64];
static SEQUENCE: AtomicU64 = AtomicU64::new(0);
static WRITER: AtomicU32 = AtomicU32::new(0);

fn table_get(sig: u32) -> Action {
    let entry = &ACTIONS[(sig - 1) as usize];
    loop {
        let before = SEQUENCE.load(Ordering::Acquire);
        let action = core::array::from_fn(|i| entry[i].load(Ordering::Relaxed));
        fence(Ordering::Acquire);
        if before & 1 == 0 && SEQUENCE.load(Ordering::Relaxed) == before {
            return action;
        }
        core::hint::spin_loop();
    }
}

fn table_store(sig: u32, action: Action) {
    let entry = &ACTIONS[(sig - 1) as usize];
    let sequence = SEQUENCE.load(Ordering::Relaxed);
    SEQUENCE.store(sequence + 1, Ordering::Relaxed);
    fence(Ordering::Release);
    for (word, value) in entry.iter().zip(action) {
        word.store(value, Ordering::Relaxed);
    }
    SEQUENCE.store(sequence + 2, Ordering::Release);
}

/// A fork child's copy of this memory (one thread): another thread of the
/// parent may have held the writer, or been changing an entry, at the fork.
pub(super) fn after_fork() {
    let sequence = SEQUENCE.load(Ordering::Relaxed);
    SEQUENCE.store((sequence + 1) & !1, Ordering::Relaxed);
    WRITER.store(0, Ordering::Release);
}

/// The class of `sig` for the Kernel (the caller's thread group).
fn tell_kernel(sig: u32, action: &Action) -> i64 {
    svc6(
        NR_SIGNAL,
        wire::OP_DISPOSITION_V1,
        u64::from(sig),
        wire::disposition_class_v1(action[0]),
        0,
        0,
        0,
    )
}

/// The disposition of `sig` the caller sees: a vfork child's own view, or
/// the process's table.
fn action_of(child: Option<super::clone::ChildView>, sig: u32) -> Action {
    child
        .and_then(|view| view.action(sig))
        .unwrap_or_else(|| table_get(sig))
}

/// Whether the caller's disposition of `sig` is `SIG_IGN` (the libOS's
/// table, or a vfork child's own view).
pub(super) fn ignores(sig: u32) -> bool {
    wire::disposition_class_v1(action_of(super::clone::child(), sig)[0])
        == wire::DISPOSITION_IGNORE_V1
}

/// Set the disposition of `sig` (a vfork child's view only, or the
/// process's table, which the Kernel's classes follow in the same order)
/// and return the previous one.
fn set_action(child: Option<super::clone::ChildView>, sig: u32, action: Action) -> Action {
    if let Some(view) = child {
        let previous = action_of(child, sig);
        view.set_action(sig, action);
        tell_kernel(sig, &action);
        return previous;
    }
    let mut spins = 0u32;
    while WRITER
        .compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        spins += 1;
        if spins % 64 == 0 {
            svc6(NR_SCHED_YIELD, 0, 0, 0, 0, 0, 0);
        } else {
            core::hint::spin_loop();
        }
    }
    let previous = table_get(sig);
    table_store(sig, action);
    tell_kernel(sig, &action);
    WRITER.store(0, Ordering::Release);
    if wire::disposition_ignores_v1(sig, wire::disposition_class_v1(previous[0]))
        && !wire::disposition_ignores_v1(sig, wire::disposition_class_v1(action[0]))
    {
        super::recipe::recheck_counters(1u64 << (sig - 1));
    }
    previous
}

/// rt_sigaction (stage B2-2). The new action is read before anything
/// changes and the old one written after, as Linux does; the structures are
/// the caller's memory (a fault is the caller's). SIGKILL and SIGSTOP keep
/// their default action, and no handler blocks them.
pub(super) fn sigaction(sig: u64, act: u64, old: u64, size: u64) -> i64 {
    if size != 8 || !wire::disposition_request_v1(sig, act != 0) {
        return -(abi::errno::EINVAL as i64);
    }
    let new = (act != 0).then(|| {
        // SAFETY: the caller's struct sigaction.
        let mut action = unsafe { (act as *const Action).read_unaligned() };
        action[3] &= wire::SIGNAL_MASK_V1;
        action
    });
    let child = super::clone::child();
    let previous = match new {
        Some(action) => set_action(child, sig as u32, action),
        None => action_of(child, sig as u32),
    };
    if old != 0 {
        // SAFETY: the caller's struct sigaction.
        unsafe { (old as *mut Action).write_unaligned(previous) };
    }
    0
}

/// A shared child starts with its own copy of its parent's setting.
fn altstack_words(child: Option<super::clone::ChildView>) -> [u64; 3] {
    child
        .map(|view| view.altstack())
        .unwrap_or_else(super::thread_state::altstack)
}

/// `false`: the thread's record could not be kept (no memory).
fn set_altstack_words(child: Option<super::clone::ChildView>, words: [u64; 3]) -> bool {
    match child {
        Some(view) => {
            view.set_altstack(words);
            true
        }
        None => super::thread_state::set_altstack(words),
    }
}

/// sigaltstack (stage B2-2): `sp` is the caller's stack pointer. The new
/// stack is read first and the old one written last, as Linux does; both
/// are the caller's memory (a fault is the caller's).
pub(super) fn sigaltstack(new: u64, old: u64, sp: u64) -> i64 {
    // SAFETY: the caller's stack_t (ss_sp, ss_flags and padding, ss_size).
    let next = (new != 0).then(|| unsafe { (new as *const [u64; 3]).read_unaligned() });
    let child = super::clone::child();
    let words = altstack_words(child);
    let report = signal_frame::altstack_report(words, sp);
    if let Some(next) = next {
        match signal_frame::altstack_change(words, next, sp) {
            Ok(words) if set_altstack_words(child, words) => {}
            Ok(_) => return -(abi::errno::ENOMEM as i64),
            Err(errno) => return errno,
        }
    }
    if old != 0 {
        // SAFETY: the caller's stack_t.
        unsafe { (old as *mut [u64; 3]).write_unaligned(report) };
    }
    0
}

/// rt_sigreturn (stage B2-2): `frame` is the redirect's frame of the call
/// (its stack pointer is the Linux frame's), `simd` the vector registers the
/// redirect entry restores. A bad frame ends the process with SIGSEGV, as
/// Linux's `badframe`; the alternate stack's own errors are ignored, as
/// Linux's `restore_altstack` ignores them.
pub(super) fn sigreturn(frame: &mut SvcRedirectFrameV1, simd: *mut u8) {
    let base = frame.sp;
    if base < 4096 || base & 15 != 0 {
        fault();
    }
    // SAFETY: the Linux frame at the caller's stack pointer; a page that
    // cannot be read faults as Linux's bad frame does.
    let bytes = unsafe { core::slice::from_raw_parts(base as *const u8, signal_frame::BYTES) };
    let Some(restored) = signal_frame::decode(bytes) else {
        fault();
    };
    svc6(NR_SIGNAL, wire::OP_MASK_V1, restored.mask, 0, 0, 0, 0);
    let child = super::clone::child();
    if let Ok(words) = signal_frame::altstack_change(altstack_words(child), restored.stack, base) {
        // A record no memory can keep is counted (`thread_state::REFUSED`).
        let _ = set_altstack_words(child, words);
    }
    // SAFETY: the redirect entry's vector registers (SIMD_BYTES).
    unsafe { (simd as *mut [u8; signal_frame::SIMD_BYTES]).write(restored.simd) };
    super::work::resume(restored.sp);
    frame.x = restored.x;
    frame.sp = restored.sp;
    frame.pc = restored.pc;
    frame.pstate = restored.pstate;
    frame.nr = 0;
    frame.reserved = [0; 3];
}

/// Room for the frame (4,704 bytes with its record) below the interrupted
/// stack pointer; the libOS's own stack starts below it.
const RESERVE: u64 = wire::RESERVE_MIN_V1;
const _: () = assert!(RESERVE.is_multiple_of(4096));

unsafe extern "C" {
    fn libos_signal_entry();
}

/// `AT_SYSINFO_EHDR` of this image.
static VDSO: AtomicU64 = AtomicU64::new(0);

/// At entry (one thread): remember the vDSO, register the upcall entry (no
/// guard yet) and take over the dispositions the Kernel kept across exec:
/// an ignored signal stays ignored; a handler never survives an exec. A
/// refused registration ends the image (126, as a refused SVC redirect):
/// nothing could enter a handler.
pub(super) fn start(vdso: u64) {
    VDSO.store(vdso, Ordering::Release);
    if !register(0, 0) {
        super::exit_group(126);
    }
    let mut classes = [0u64; 2];
    let rc = svc6(
        NR_SIGNAL,
        wire::OP_DISPOSITIONS_V1,
        (&raw mut classes) as u64,
        0,
        0,
        0,
        0,
    );
    if rc != 0 {
        super::exit_group(126);
    }
    let [handled, ignored] = classes;
    for sig in 1..=64u32 {
        let bit = 1u64 << (sig - 1);
        if ignored & bit != 0 {
            table_store(sig, [1, 0, 0, 0]);
        } else if handled & bit != 0 {
            tell_kernel(sig, &DEFAULT_ACTION);
        }
    }
}

/// Register (again) with the guard range `[lo, hi)`. A refused re-registration
/// keeps the earlier one.
pub(super) fn register(lo: u64, hi: u64) -> bool {
    let operation = wire::OP_REGISTER_SYNC_V1;
    #[cfg(recovery_diagnostic)]
    let operation = if super::contract::watch() {
        wire::OP_REGISTER_FAULT_V1
    } else {
        operation
    };
    svc6(
        NR_SIGNAL,
        operation,
        libos_signal_entry as *const () as usize as u64,
        RESERVE,
        lo,
        hi,
        0,
    ) == 0
}

/// The delivery cannot be made: end the process with SIGSEGV (a load from
/// the first page, which the Kernel treats as Linux does).
fn fault() -> ! {
    loop {
        // SAFETY: a deliberate fault; the Kernel ends the process here.
        unsafe {
            core::arch::asm!("mov {t}, xzr", "ldr {t}, [{t}]", t = out(reg) _, options(nostack));
        }
    }
}

fn restorer(action: &Action) -> u64 {
    if action[1] & wire::SA_RESTORER != 0 {
        return action[2];
    }
    let base = VDSO.load(Ordering::Acquire);
    // SAFETY: the loader maps the vDSO it names in the aux vector; a
    // missing page faults as Linux's delivery without a restorer would.
    signal_frame::vdso_sigreturn(base, |at| unsafe {
        [
            core::ptr::read_volatile(at as *const u32),
            core::ptr::read_volatile((at + 4) as *const u32),
        ]
    })
    .unwrap_or_else(|| fault())
}

/// Resume the interrupted context unchanged (its vector registers are the
/// ones the entry kept).
fn resume(frame: &mut SvcRedirectFrameV1, record: &RecordV1) {
    frame.x = record.x;
    frame.sp = record.sp;
    frame.pc = record.pc;
    frame.pstate = record.pstate;
    frame.nr = 0;
    frame.reserved = [0; 3];
}

/// A precise data fault completes a single instruction. It cannot be the
/// return from a transfer and must never inspect a syscall restart note.
#[cfg(recovery_diagnostic)]
#[inline]
fn resume_data_access(frame: &mut SvcRedirectFrameV1, record: &mut RecordV1) {
    super::contract::memory_watch::fault(record);
    resume(frame, record);
}

/// A delivery at the return of a transfer the libOS answered EINTR because
/// a signal ended its wait (stage 4b-3, `transfer::RESTART`): the handler's
/// frame resumes the same call again when the action has SA_RESTART, as
/// Linux restarts it (`sa_flags`: the action's, from the libOS's table).
/// The note is in the actual redirect frame, above this entry's reserve.
/// A delivery can interrupt a context with no writable space below SP
/// (including a signal for a handler using an alternate stack).
fn restart_after_handler(record: &mut RecordV1, sa_flags: u64, top: u64) {
    if record.info_tag != 0 || record.x[0] != (-abi::errno::EINTR) as u64 {
        return;
    }
    let Some(at) = svc_redirect_frame_address_v1(top) else {
        return;
    };
    let mut seen = SvcRedirectFrameV1::default();
    // SAFETY: plain repr(C) integers, no padding, exclusively borrowed.
    let bytes = unsafe {
        core::slice::from_raw_parts_mut(
            (&raw mut seen).cast::<u8>(),
            core::mem::size_of::<SvcRedirectFrameV1>(),
        )
    };
    if super::procself::copy_in(at, bytes) != 0 {
        return;
    }
    let Some(x0) = transfer::restarted_x0(&seen, record.pc, record.sp, &record.x) else {
        return;
    };
    let offset = core::mem::offset_of!(SvcRedirectFrameV1, reserved);
    if super::procself::copy_out(at + offset as u64, &[0; 24]) != 0 {
        return;
    }
    (record.pc, record.x[0]) = transfer::resume_after_handler(sa_flags, record.pc, record.x[0], x0);
}

/// Upcall body (from `libos_signal_entry`): fill `frame` to enter the
/// handler. `simd` holds the interrupted vector registers.
#[unsafe(no_mangle)]
extern "C" fn libos_signal_upcall(frame: *mut SvcRedirectFrameV1, simd: *const u8, top: u64) {
    let mut record = RecordV1::default();
    let mut tries = 0;
    let sig = loop {
        let rc = svc6(
            NR_SIGNAL,
            wire::OP_FETCH_V1,
            (&raw mut record) as u64,
            wire::RECORD_BYTES_V1 as u64,
            0,
            0,
            0,
        );
        if rc > 0 {
            break rc as u32;
        }
        tries += 1;
        if tries > 8 {
            // No delivery to complete: nothing to return to.
            fault();
        }
    };
    let synchronous = record.info_tag != 0;
    if !synchronous && super::in_text(record.pc) {
        // The Kernel never interrupts the libOS: its state is not one a
        // handler may run on. Never observed; end the process plainly.
        super::exit_group(126);
    }
    // SAFETY: the entry's own redirect frame on this stack.
    let frame = unsafe { &mut *frame };
    if !synchronous {
        super::recipe::after_group(sig, record.code);
    }
    if !synchronous && record.code == wire::COUNTER_EVENT_V1 {
        // The selected timer owns its original payload. Only the exact
        // current arm is allowed to schedule a later tick.
        let mut info = wire::TakenV1 {
            signo: sig,
            code: record.code,
            pid: record.pid,
            uid: record.uid,
            status: record.status,
            ..wire::TakenV1::default()
        };
        if !super::recipe::accept_counter(&mut info) {
            restart_after_handler(&mut record, transfer::SA_RESTART, top);
            resume(frame, &record);
            return;
        }
        record.code = info.code;
        record.pid = info.pid;
        record.uid = info.uid;
        record.status = info.status;
        record.info_extra = info.reserved;
    }
    #[cfg(recovery_diagnostic)]
    if synchronous && sig == wire::SIGSEGV && super::contract::watch() {
        return resume_data_access(frame, &mut record);
    }
    let child = super::clone::child();
    let action = action_of(child, sig);
    let disposition = wire::disposition_v1(sig, wire::disposition_class_v1(action[0]));
    if !disposition.handled {
        // The disposition changed after the Kernel took the signal. The
        // Kernel learns this table's class and the signal follows it: an
        // ignored one is dropped, a default action is taken by the Kernel
        // (a synchronous signal Linux cannot deliver takes its default).
        if synchronous {
            set_action(child, sig, DEFAULT_ACTION);
        } else {
            tell_kernel(sig, &action);
        }
        if synchronous || disposition.terminates {
            svc6(NR_SIGNAL, wire::OP_RAISE_V1, u64::from(sig), 0, 0, 0, 0);
        }
        // No handler runs: a transfer the signal ended is issued again,
        // as Linux restarts a call when it invokes no handler.
        restart_after_handler(&mut record, transfer::SA_RESTART, top);
        resume(frame, &record);
        return;
    }
    // The thread's alternate stack is the libOS's: the record carries it to
    // the frame (its uc_stack).
    let [ss_sp, ss_size, ss_flags] = altstack_words(child);
    (record.ss_sp, record.ss_size, record.ss_flags) = (ss_sp, ss_size, ss_flags as u32);
    restart_after_handler(&mut record, action[1], top);
    let plan = wire::frame_plan_v1(
        record.sp,
        record.ss_sp,
        record.ss_size,
        record.ss_flags,
        action[1],
    );
    let Some(base) = wire::frame_base_v1(&plan, record.ss_sp) else {
        fault();
    };
    let restorer = restorer(&action);
    // SAFETY: the frame's place on this thread's stack (or its alternate
    // stack); a page that cannot be written faults as Linux's delivery would.
    let out = unsafe { core::slice::from_raw_parts_mut(base as *mut u8, signal_frame::TOTAL) };
    // SAFETY: the entry kept the vector registers there (SIMD_BYTES).
    let simd = unsafe { &*(simd as *const [u8; signal_frame::SIMD_BYTES]) };
    if signal_frame::encode(out, &record, simd, plan.uc_flags).is_err() {
        fault();
    }
    // The delivery's state change, once the frame is written.
    let mask = wire::handler_mask_v1(record.active_mask, action[3], action[1], sig);
    svc6(NR_SIGNAL, wire::OP_MASK_V1, mask, 0, 0, 0, 0);
    if plan.disarm {
        // Dropping the stack never needs memory.
        let _ = set_altstack_words(child, [0; 3]);
    }
    if action[1] & wire::SA_RESETHAND != 0 {
        set_action(child, sig, DEFAULT_ACTION);
    }
    frame.x = record.x;
    super::work::leave_for_handler(record.sp, base);
    frame.x[0] = u64::from(sig);
    if action[1] & wire::SA_SIGINFO != 0 {
        frame.x[1] = base;
        frame.x[2] = base + signal_frame::UCONTEXT as u64;
    }
    frame.x[29] = base + signal_frame::BYTES as u64;
    frame.x[30] = restorer;
    frame.sp = base;
    frame.pc = action[0];
    frame.pstate = record.pstate;
    frame.nr = 0;
    frame.reserved = [0; 3];
}
