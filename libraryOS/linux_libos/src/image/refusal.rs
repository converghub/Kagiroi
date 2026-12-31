//! Writes a failed call and the refusal it began with to the file
//! `KAGIROI_REFUSALS` names (`linux_libos::refusal`: the row).
//!
//! The places that decide a refusal (`direct.rs`, `exec.rs`) state it with
//! `note`; the two ways out of the libOS (`libos_redirect`, `libos_fast`)
//! pass their answer through `left`. No signal enters the application while a
//! thread is in the libOS (`signal.rs`), so what a thread noted since its
//! last way out belongs to the call that is ending.
//!
//! Without the variable nothing changes for the program. With it a failed
//! call makes four more Linux calls of the process (open, fstat, write,
//! close) before it returns, so a descriptor number is in use for that
//! moment; the answer of the failed call never depends on them. A vfork child
//! runs on its parent's memory with a descriptor table of its own: its rows
//! wait for the next call its parent ends. A process under a Linux syscall
//! filter writes nothing (the filter would judge these calls as the
//! program's), and one that is killed loses what still waits.
use core::sync::atomic::{AtomicU32, Ordering};

use linux_libos::refusal::{ENVIRONMENT, Refusal, recorded};
pub(super) use linux_libos::refusal::{Site, peer};
use linux_libos::refusal_ledger::{Caller, Ledger};

use super::{Global, arm, clone, svc6};

const NR_OPENAT: u64 = 56;
const NR_CLOSE: u64 = 57;
const NR_WRITE: u64 = 64;
const NR_FSTAT: u64 = 80;
const AT_FDCWD: u64 = -100i64 as u64;
/// O_WRONLY | O_CREAT | O_APPEND | O_NONBLOCK | O_NOFOLLOW | O_CLOEXEC.
const OPEN: u64 = 1 | 0o100 | 0o2000 | 0o4000 | abi::boot_view::O_NOFOLLOW as u64 | 0o2000000;
const S_IFMT: u32 = 0o170000;
const S_IFREG: u32 = 0o100000;

/// Whether this image writes: asked at its first refusal, never before.
static STATE: AtomicU32 = AtomicU32::new(0);
const OFF: u32 = 1;
const ON: u32 = 2;
/// `Ledger::busy`, read at every way out.
static BUSY: AtomicU32 = AtomicU32::new(0);
/// Failed calls that could not be written.
static LOST: AtomicU32 = AtomicU32::new(0);
static LOCK: AtomicU32 = AtomicU32::new(0);
static LEDGER: Global<Ledger> = Global::new(Ledger::new());

/// One distinct key per live task, even when its TLS is shared.
fn me() -> u64 {
    u64::from(super::task_id())
}

/// Runs `f` on the ledger; what it could not keep is counted as lost. A
/// holder that does not come back (a killed vfork child) costs rows, not the
/// program.
fn with(f: impl FnOnce(&mut Ledger) -> bool) {
    let taken = (0..1000).any(|_| {
        let free = LOCK.swap(1, Ordering::Acquire) == 0;
        if !free {
            super::yield_hint();
        }
        free
    });
    if !taken {
        LOST.fetch_add(1, Ordering::Relaxed);
        return;
    }
    // SAFETY: LOCK gives this thread the ledger alone.
    let ledger = unsafe { &mut *LEDGER.get() };
    if !f(ledger) {
        LOST.fetch_add(1, Ordering::Relaxed);
    }
    BUSY.store(u32::from(ledger.busy()), Ordering::Relaxed);
    LOCK.store(0, Ordering::Release);
}

fn on() -> bool {
    if STATE.load(Ordering::Relaxed) == 0 {
        #[cfg(recovery_diagnostic)]
        let quiet = super::contract::active();
        #[cfg(not(recovery_diagnostic))]
        let quiet = false;
        let named = !quiet && super::procself::environment(ENVIRONMENT).is_some();
        STATE.store(if named { ON } else { OFF }, Ordering::Relaxed);
    }
    STATE.load(Ordering::Relaxed) == ON
}

/// The call this thread is in was refused at `site` with `errno` (negative,
/// as a call returns it).
#[cold]
#[inline(never)]
pub(super) fn note(site: Site, operation: u64, errno: i64, peer: u64) {
    if on() {
        let refusal = Refusal {
            site: site as u16,
            errno: errno.unsigned_abs() as u16,
            operation: operation as u32,
            peer,
        };
        with(|ledger| ledger.refused(me(), refusal));
    }
}

// Only an opt-in recipe observer asks for ENOSYS. Keep the stable
// refusal filter and row encoding unchanged for all other executions.
#[inline(always)]
fn traced(nr: u64, ret: i64) -> bool {
    recorded(ret) || (ret == -38 && linux_libos::recipe::owns(nr) && super::recipe::observing())
}

/// The call `nr` from `pc` (0: a rewritten site) leaves the libOS with `ret`.
/// This is all a call that was not refused pays: two comparisons and one read
/// of a word no such call writes.
#[inline(always)]
pub(super) fn left(nr: u64, ret: i64, pc: u64) {
    if traced(nr, ret) || BUSY.load(Ordering::Relaxed) != 0 {
        settle(nr, ret, pc);
    }
}

#[cold]
#[inline(never)]
fn settle(nr: u64, ret: i64, pc: u64) {
    // The libOS issued this call itself for a rewritten site
    // (`patch::judged_call`); the site's own way out settles it.
    let inner = super::patch::judged_stub().is_some_and(|(lo, hi)| (lo..hi).contains(&pc));
    if inner || !on() {
        return;
    }
    let me = me();
    if traced(nr, ret) {
        let lost = LOST.load(Ordering::Relaxed);
        let caller = caller();
        with(|ledger| ledger.answered(me, caller, nr as u32, -ret as u16, lost));
    } else {
        with(|ledger| {
            ledger.overcome(me);
            true
        });
    }
    if clone::child().is_none() {
        flush(me);
    }
}

fn caller() -> Caller {
    // [thread group, thread]: they stay 0 if the Kernel does not say.
    let mut words = [0u32; 2];
    svc6(
        abi::syscall::SYS_EXO_PROC_SELF_V1 as u64,
        abi::proc_self::OP_TASKS_V1,
        words.as_mut_ptr() as u64,
        words.len() as u64,
        0,
        0,
        0,
    );
    Caller {
        image: arm::cntvct(),
        process: words[0],
        thread: words[1],
    }
}

/// Writes the waiting rows. The rows are one write at the end of the file, so
/// threads and processes do not mix theirs.
fn flush(me: u64) {
    let mut taken = None;
    with(|ledger| {
        taken = Some(ledger.drain());
        true
    });
    if let Some((rows, count)) = taken
        && count != 0
    {
        if !append(rows[..count].as_flattened()) {
            LOST.fetch_add(count as u32, Ordering::Relaxed);
        }
        // What these calls met is not the program's.
        with(|ledger| {
            ledger.overcome(me);
            true
        });
    }
}

/// Appends `rows` to the file with this process's own Linux calls. Only a
/// regular file is written.
fn append(rows: &[u8]) -> bool {
    let Some(name) = super::procself::environment(ENVIRONMENT) else {
        return false;
    };
    write_regular(name, OPEN, rows)
}

/// An offline demand recorder can append only to its precreated file.
pub(super) fn append_existing(path: &'static core::ffi::CStr, row: &[u8]) -> bool {
    write_regular(path.as_ptr() as u64, OPEN & !0o100, row)
}

fn write_regular(name: u64, flags: u64, rows: &[u8]) -> bool {
    if arm::rejudges() {
        return false;
    }
    let call = |nr, a, b, c, d| super::dispatch(nr, a, b, c, d, 0, 0, true);
    let fd = call(NR_OPENAT, AT_FDCWD, name, flags, 0o600);
    if fd < 0 {
        return false;
    }
    let fd = fd as u64;
    let mut st = [0u8; 128];
    let regular = call(NR_FSTAT, fd, st.as_mut_ptr() as u64, 0, 0) == 0
        && u32::from_le_bytes([st[16], st[17], st[18], st[19]]) & S_IFMT == S_IFREG;
    let written = regular
        && call(NR_WRITE, fd, rows.as_ptr() as u64, rows.len() as u64, 0) == rows.len() as i64;
    call(NR_CLOSE, fd, 0, 0, 0);
    written
}

/// A forked child's copy of memory: the rows and the calls in flight are its
/// parent's, and no execution of it holds the ledger.
pub(super) fn after_fork() {
    if STATE.load(Ordering::Relaxed) == ON {
        // SAFETY: a forked child starts with one thread.
        unsafe { *LEDGER.get() = Ledger::new() };
        for word in [&LOCK, &BUSY, &LOST] {
            word.store(0, Ordering::Relaxed);
        }
    }
}
