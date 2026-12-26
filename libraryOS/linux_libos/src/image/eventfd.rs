//! eventfd owned by the libOS, rung through a bell pair.
//!
//! One eventfd is three Kernel FDs: the application's number is the first
//! end `R` of a bell pair (stage 4c-1, `abi::poll_arm`); the libOS keeps the
//! second end `W` and a shared page `M` (memfd) with the counter, the flags
//! and the doorbell state. The bell is a doorbell only: the object's
//! readiness is its counter, which the libOS reads from `M` in epoll, ppoll
//! and pselect6 (`epoll.rs`) and in a blocking read. A waiter announces
//! itself in `M` (`sleepers`), looks at the counter again and then waits for
//! a ring of `R`; a writer adds to the counter and rings `R` through `W`
//! only while a waiter is announced (the `consumer_waiting` form of
//! `shared_ring.rs`, counted because several threads and processes may wait
//! on one object). A waiter woken by the ring, or a reader that empties the
//! counter, acknowledges `R`'s rings; one that acknowledged while the
//! counter is non-zero and another waiter is announced rings again. Reads
//! and writes take no lock, so a signal handler may use the same eventfd as
//! the thread it interrupted.
//!
//! A waiter (stage 4b, `arm.rs`) enrolls on `R` without judging it and
//! waits on its WaitSet: every ring itself wakes every enrolled waiter, so
//! one waiter acknowledging `R` cannot take another's wake-up. A ring never
//! fails for room (the Kernel keeps a count, no bytes): every ring of a
//! writer reaches the waiters. Until stage 4c-1 the doorbell was a pipe,
//! whose writer emptied a full pipe and wrote again.
//!
//! Across exec, the libOS writes a hand-off note (a memfd at a number from
//! `HANDOFF_FIRST` up) naming each surviving number with its `W` and `M`
//! (and the device, terminal, epoll and SEQPACKET numbers of the other
//! modules), and the libOS of the new image takes the objects over.
//! SCM_RIGHTS carries an eventfd as its three numbers (`rights.rs`). Under a Linux
//! syscall filter new eventfds come from a pool built before the filter
//! (the filter judged eventfd2, not memfd_create).
//! Numbers from `MAX_NUMBER` up are never owned (eventfd2 fails with EMFILE
//! rather than return one).
//!
//! A vfork child shares these tables with its parent but not the descriptor
//! table: it reads them through its own view (`clone.rs`) and changes none.
use core::sync::atomic::{AtomicU16, AtomicU32, AtomicU64, Ordering, fence};

use linux_libos::{eventfd_after_write, eventfd_read};

use super::clone::ChildView;
use super::{Global, svc6};

pub(super) const NR_EVENTFD2: u64 = 19;
pub(super) const NR_SIGNALFD4: u64 = 74;
pub(super) const NR_DUP: u64 = 23;
pub(super) const NR_DUP3: u64 = 24;
pub(super) const NR_FCNTL: u64 = 25;
pub(super) const NR_CLOSE: u64 = 57;
pub(super) const NR_READ: u64 = 63;
pub(super) const NR_WRITE: u64 = 64;
pub(super) const NR_EXECVE: u64 = 221;
pub(super) const NR_EXECVEAT: u64 = 281;
pub(super) const NR_CLOSE_RANGE: u64 = 436;
const NR_FTRUNCATE: u64 = 46;
const NR_MEMFD_CREATE: u64 = 279;
const NR_RANDOM_BYTES: u64 = abi::syscall::SYS_EXO_RANDOM_BYTES_V1 as u64;
const NR_BELL: u64 = abi::syscall::SYS_EXO_POLL_ARM_V1 as u64;

const O_RDWR: u64 = 2;
const O_NONBLOCK: u64 = 0x800;
const O_CLOEXEC: u64 = 0x8_0000;
const EFD_SEMAPHORE: u64 = 1;
pub(super) const MFD_CLOEXEC: u64 = 1;
const F_DUPFD: u64 = 0;
pub(super) const F_GETFD: u64 = 1;
pub(super) const F_SETFD: u64 = 2;
const F_GETFL: u64 = 3;
const F_SETFL: u64 = 4;
pub(super) const F_DUPFD_CLOEXEC: u64 = 1030;
pub(super) const FD_CLOEXEC: u64 = 1;
pub(super) const CLOSE_RANGE_CLOEXEC: u64 = 4;
const PROT_READ: u64 = 1;
pub(super) const PROT_RW: u64 = 3;
pub(super) const MAP_SHARED: u64 = 1;

const EAGAIN: i64 = 11;
const EBADF: i64 = 9;
const EFAULT: i64 = 14;
const EINVAL: i64 = 22;
const EMFILE: i64 = 24;
const ENOMEM: i64 = 12;
/// A refused arming: the Kernel has no wait of its own.
const ENOSYS: i64 = 38;

pub(super) const PAGE: u64 = 4096;
pub(super) const MAX_NUMBER: usize = 4096;
const MAX_OBJ: usize = 512;
pub(super) const NO_OBJ: u16 = u16::MAX;
const SHARED_MAGIC: u64 = u64::from_le_bytes(*b"KGEVTFD1");
const FLAG_SEMAPHORE: u32 = 1;
const FLAG_NONBLOCK: u32 = 2;
/// A signalfd (stage B2-3): the counter holds its signal mask.
const FLAG_SIGNALFD: u32 = 4;
const HANDOFF_MAGIC: u64 = u64::from_le_bytes(*b"KGHANDF1");
/// `Handed::w` of a `/dev/random` or `/dev/urandom` number (see `random.rs`).
const DEVICE_ENTRY: i32 = -2;
/// `Handed::w` of an epoll set: `r` is the epoll number, `m` its page and
/// `pad` its hidden end `W` + 1 (`epoll.rs`).
const SET_ENTRY: i32 = -4;
/// `Handed::pad` of an object's handle (`r` is the handle, not an application number).
const HANDLE_ENTRY: i32 = 1;
/// The note is duplicated to the lowest free number from here.
const HANDOFF_FIRST: u64 = 1000;
const HANDOFF_SCAN: u64 = 32;
/// Entries a one-page note holds after its 16-byte header.
const HANDOFF_MAX: usize = (PAGE as usize - 16) / 16;

/// The shared page `M`. The first fields keep their offsets from stage 2.
#[repr(C)]
struct Shared {
    magic: u64,
    flags: AtomicU32,
    /// Set once by the process that hands a spare out (see `take_spare`).
    claimed: AtomicU32,
    counter: AtomicU64,
    /// Waiters announced to wait for a ring of `R` (see the module comment).
    sleepers: AtomicU32,
    /// Set before `R` is rung; a reader that empties the counter
    /// acknowledges `R` only when it is set.
    rung: AtomicU32,
    /// Writes and reads so far (edge-triggered epoll entries compare them).
    wseq: AtomicU32,
    rseq: AtomicU32,
    /// The object's identity in epoll sets other processes share (`epoll.rs`):
    /// compared, never used as an index.
    key: AtomicU64,
}

#[derive(Clone, Copy)]
pub(super) struct Obj {
    /// Numbers of this process referring to the object.
    refs: u32,
    shared: u64,
    w: i32,
    m: i32,
    /// `key` of the shared page when this process took the object.
    key: u64,
    /// A hidden copy of `R` the epoll sets holding the object wait on
    /// (`epoll.rs`), or -1.
    rr: i32,
    /// Epoll entries this process registered: the object (with `W`, `M` and
    /// `rr`) stays while one remains, even without a number.
    pins: u32,
}

const NO_OBJECT: Obj = Obj {
    refs: 0,
    shared: 0,
    w: -1,
    m: -1,
    key: 0,
    rr: -1,
    pins: 0,
};

struct Table {
    objs: [Obj; MAX_OBJ],
}

/// A table slot no number, registration or handed-over handle uses.
fn is_free(o: &Obj) -> bool {
    o.refs == 0 && o.pins == 0 && o.rr < 0
}

/// One hand-off entry: an application number and its object's hidden ends.
#[repr(C)]
#[derive(Clone, Copy)]
struct Handed {
    r: i32,
    w: i32,
    m: i32,
    pad: i32,
}

/// Object index per number (`NO_OBJ` when the number is not the libOS's).
/// Close-on-exec is the Kernel's flag on the number (read at exec). Zero
/// until `start_tables` (the image's statics start zeroed, see `mod.rs`).
static OBJ_OF: [AtomicU16; MAX_NUMBER] = [const { AtomicU16::new(0) }; MAX_NUMBER];
/// Owned numbers; zero means every call goes straight to the Kernel.
static OWNED: AtomicU32 = AtomicU32::new(0);
/// The libOS's own numbers the application does not know about: each
/// object's `W`, `M` and handle, every number of a spare, the pages of
/// epoll sets and of SEQPACKET pairs (and their spares' sockets). The
/// application may close or replace numbers it believes unused (a child
/// closing superfluous descriptors, dup2 onto a fixed number); those calls
/// must not take these.
static HIDDEN: Marks = Marks::new();
static HIDDEN_COUNT: AtomicU32 = AtomicU32::new(0);
/// Hidden numbers are moved here, away from the low numbers programs set up.
const HIDDEN_FIRST: u64 = 768;
/// Set once a Linux syscall filter is (being) installed.
static FILTERED: AtomicU32 = AtomicU32::new(0);
static LOCK: AtomicU32 = AtomicU32::new(0);
static TABLE: Global<Table> = Global::new(Table {
    objs: [UNSET_OBJECT; MAX_OBJ],
});

/// An object slot before `start_tables` (all zero).
const UNSET_OBJECT: Obj = Obj {
    refs: 0,
    shared: 0,
    w: 0,
    m: 0,
    key: 0,
    rr: 0,
    pins: 0,
};

/// The tables' empty values, at the image's entry: no number is the
/// libOS's, every object slot and every spare is free.
pub(super) fn start_tables() {
    for slot in &OBJ_OF {
        slot.store(NO_OBJ, Ordering::Relaxed);
    }
    // SAFETY: the single thread at the image's entry.
    unsafe {
        for obj in (*TABLE.get()).objs.iter_mut() {
            *obj = NO_OBJECT;
        }
        for spare in (*SPARES.get()).iter_mut() {
            *spare = NO_SPARE;
        }
    }
}

fn lock() {
    while LOCK.swap(1, Ordering::Acquire) != 0 {
        super::yield_hint();
    }
}

fn unlock() {
    LOCK.store(0, Ordering::Release);
}

fn shared(address: u64) -> &'static Shared {
    // SAFETY: a mapped, initialized shared page of a live object.
    unsafe { &*(address as *const Shared) }
}

fn is_error(ret: i64) -> bool {
    (-4095..0).contains(&ret)
}

fn hidden(fd: u64) -> bool {
    HIDDEN_COUNT.load(Ordering::Acquire) != 0 && HIDDEN.has(fd)
}

/// Whether `fd` is one of the libOS's own numbers (read-only use).
pub(super) fn is_hidden(fd: u64) -> bool {
    hidden(fd)
}

pub(super) fn mark_hidden(fd: i32) {
    if fd >= 0 && HIDDEN.set(fd as u64) {
        HIDDEN_COUNT.fetch_add(1, Ordering::AcqRel);
    }
}

pub(super) fn unmark_hidden(fd: i32) {
    if fd >= 0 && HIDDEN.clear(fd as u64) {
        HIDDEN_COUNT.fetch_sub(1, Ordering::AcqRel);
    }
}

/// A mark on some of the numbers below `MAX_NUMBER`: a bit each, for the image
/// has no page to spare for a byte.
pub(super) struct Marks([AtomicU64; MAX_NUMBER / 64]);

impl Marks {
    pub(super) const fn new() -> Self {
        Self([const { AtomicU64::new(0) }; MAX_NUMBER / 64])
    }

    pub(super) fn has(&self, fd: u64) -> bool {
        let word = self.0.get(fd as usize / 64);
        word.is_some_and(|word| word.load(Ordering::Acquire) >> (fd % 64) & 1 != 0)
    }

    /// Whether the number was not marked before.
    #[inline(never)]
    pub(super) fn set(&self, fd: u64) -> bool {
        let bit = 1 << (fd % 64);
        let word = self.0.get(fd as usize / 64);
        word.is_some_and(|word| word.fetch_or(bit, Ordering::AcqRel) & bit == 0)
    }

    /// Whether the number was marked.
    #[inline(never)]
    pub(super) fn clear(&self, fd: u64) -> bool {
        let bit = 1 << (fd % 64);
        let word = self.0.get(fd as usize / 64);
        word.is_some_and(|word| word.fetch_and(!bit, Ordering::AcqRel) & bit != 0)
    }
}

/// Move a libOS-only number to the hidden range (close-on-exec) and mark it.
/// When the move is refused the number stays where it is, still marked.
pub(super) fn hide(fd: i32) -> i32 {
    let moved = svc6(NR_FCNTL, fd as u64, F_DUPFD_CLOEXEC, HIDDEN_FIRST, 0, 0, 0);
    let fd = if !is_error(moved) && (moved as usize) < MAX_NUMBER {
        svc6(NR_CLOSE, fd as u64, 0, 0, 0, 0, 0);
        moved as i32
    } else {
        if !is_error(moved) {
            svc6(NR_CLOSE, moved as u64, 0, 0, 0, 0, 0);
        }
        fd
    };
    mark_hidden(fd);
    fd
}

/// The application is about to replace number `n` (dup3 target): move the
/// libOS's hidden number out of the way and update every reference.
fn relocate(n: u64) {
    let moved = svc6(NR_FCNTL, n, F_DUPFD_CLOEXEC, HIDDEN_FIRST, 0, 0, 0);
    if is_error(moved) {
        return;
    }
    let (n, moved) = (n as i32, moved as i32);
    lock();
    // SAFETY: under LOCK.
    let table = unsafe { &mut *TABLE.get() };
    for obj in table.objs.iter_mut().filter(|o| !is_free(o)) {
        for slot in [&mut obj.w, &mut obj.m, &mut obj.rr] {
            if *slot == n {
                *slot = moved;
            }
        }
    }
    // SAFETY: under LOCK.
    let spares = unsafe { &mut *SPARES.get() };
    for spare in spares[..SPARE_COUNT.load(Ordering::Acquire) as usize].iter_mut() {
        for slot in [&mut spare.r, &mut spare.w, &mut spare.m] {
            if *slot == n {
                *slot = moved;
            }
        }
    }
    unlock();
    super::pty::relocated(n, moved);
    super::epoll::relocated(n, moved);
    unmark_hidden(n);
    mark_hidden(moved);
}

/// The object number `fd` names in this memory's tables (a vfork child
/// passes the number its view resolves to).
pub(super) fn object_at(fd: u64) -> Option<Obj> {
    object(fd).map(|(_, obj)| obj)
}

/// The object behind `fd` when the libOS owns that number.
fn object(fd: u64) -> Option<(u16, Obj)> {
    if OWNED.load(Ordering::Acquire) == 0 || fd as usize >= MAX_NUMBER {
        return None;
    }
    let index = OBJ_OF[fd as usize].load(Ordering::Acquire);
    if index == NO_OBJ {
        return None;
    }
    // SAFETY: objects are only rewritten under LOCK while no number refers to them.
    Some((index, unsafe { (*TABLE.get()).objs[index as usize] }))
}

/// Whether the call is the libOS's; the dispatcher passes the rest on.
/// `c` is close_range's flags (the other calls do not look at it).
pub(super) fn owns(nr: u64, a: u64, b: u64, c: u64) -> bool {
    match nr {
        // Under a Linux syscall filter new objects come only from the pool
        // built before it: the filter judged eventfd2, not memfd_create.
        NR_EVENTFD2 => true,
        NR_READ | NR_WRITE | NR_DUP | NR_FCNTL => object(a).is_some(),
        NR_CLOSE => object(a).is_some() || hidden(a),
        NR_DUP3 => object(a).is_some() || object(b).is_some() || hidden(b),
        NR_CLOSE_RANGE => {
            (OWNED.load(Ordering::Acquire) != 0 || HIDDEN_COUNT.load(Ordering::Acquire) != 0)
                && c & CLOSE_RANGE_CLOEXEC == 0
        }
        _ => false,
    }
}

pub(super) fn call(nr: u64, a: u64, b: u64, c: u64) -> i64 {
    match nr {
        NR_EVENTFD2 => create(a, b),
        NR_READ => read(a, b, c),
        NR_WRITE => write(a, b, c),
        // The application closes a number it does not know is the libOS's:
        // report success and keep it (the number stays unavailable).
        NR_CLOSE if hidden(a) => 0,
        NR_CLOSE => close(a),
        NR_DUP => duplicate(a, svc6(NR_DUP, a, 0, 0, 0, 0, 0)),
        NR_DUP3 => dup3(a, b, c),
        NR_FCNTL => fcntl(a, b, c),
        NR_CLOSE_RANGE => close_range(a, b, c),
        _ => -EINVAL,
    }
}

/// Map a new object's page and publish `r` for it.
fn adopt(r: i32, w: i32, m: i32, page: u64) -> bool {
    let key = shared(page).key.load(Ordering::Acquire);
    lock();
    // SAFETY: under LOCK.
    let table = unsafe { &mut *TABLE.get() };
    let Some(index) = table.objs.iter().position(is_free) else {
        unlock();
        return false;
    };
    table.objs[index] = Obj {
        refs: 1,
        shared: page,
        w,
        m,
        key,
        rr: -1,
        pins: 0,
    };
    OBJ_OF[r as usize].store(index as u16, Ordering::Release);
    OWNED.fetch_add(1, Ordering::AcqRel);
    unlock();
    true
}

/// An object not yet published under any number: `r` is open at the
/// Kernel (close-on-exec), `w` and `m` are hidden, the page is mapped.
#[derive(Clone, Copy)]
struct Spare {
    r: i32,
    w: i32,
    m: i32,
    page: u64,
}

/// Objects built before a Linux syscall filter, handed out by eventfd2
/// afterwards without a call of the libOS's own.
const POOL: usize = 64;
static SPARES: Global<[Spare; POOL]> = Global::new(
    [Spare {
        r: 0,
        w: 0,
        m: 0,
        page: 0,
    }; POOL],
);
const NO_SPARE: Spare = Spare {
    r: -1,
    w: -1,
    m: -1,
    page: 0,
};
static SPARE_COUNT: AtomicU32 = AtomicU32::new(0);

fn cntvct() -> u64 {
    let ticks: u64;
    // SAFETY: the Kernel lets EL0 read the virtual counter (CNTKCTL_EL1.EL0VCTEN).
    unsafe {
        core::arch::asm!("mrs {}, cntvct_el0", out(reg) ticks, options(nomem, nostack, preserves_flags));
    }
    ticks
}

/// A fresh identity for an object (`Shared::key`, a SEQPACKET pair's):
/// random when the generator answers, else the counter and the page's
/// address. Never 0.
pub(super) fn new_key(page: u64) -> u64 {
    let mut key = 0u64;
    if is_error(svc6(NR_RANDOM_BYTES, (&raw mut key) as u64, 8, 0, 0, 0, 0)) || key == 0 {
        key = cntvct().rotate_left(17) ^ page ^ 0x9e37_79b9_7f4a_7c15;
    }
    key | 1
}

/// A new bell pair `[first, second]` (stage 4c-1), close-on-exec.
pub(super) fn bell_pair() -> Result<[i32; 2], i64> {
    let mut pair = [0i32; 2];
    let ret = svc6(
        NR_BELL,
        abi::poll_arm::OP_BELL_CREATE_V1,
        (&raw mut pair) as u64,
        abi::poll_arm::BELL_CLOEXEC_V1,
        0,
        0,
        0,
    );
    if is_error(ret) { Err(ret) } else { Ok(pair) }
}

fn build(spare: bool) -> Result<Spare, i64> {
    let [r, w] = bell_pair()?;
    let fail = |m: i64, errno: i64| {
        svc6(NR_CLOSE, r as u64, 0, 0, 0, 0, 0);
        svc6(NR_CLOSE, w as u64, 0, 0, 0, 0, 0);
        if m >= 0 {
            svc6(NR_CLOSE, m as u64, 0, 0, 0, 0, 0);
        }
        Err(if is_error(errno) { errno } else { -ENOMEM })
    };
    if r as usize >= MAX_NUMBER {
        return fail(-1, -EMFILE);
    }
    static NAME: [u8; 13] = *b"kgos-eventfd\0";
    let m = svc6(
        NR_MEMFD_CREATE,
        (&raw const NAME) as u64,
        MFD_CLOEXEC,
        0,
        0,
        0,
        0,
    );
    if is_error(m) {
        return fail(-1, m);
    }
    let ret = svc6(NR_FTRUNCATE, m as u64, PAGE, 0, 0, 0, 0);
    if is_error(ret) {
        return fail(m, ret);
    }
    let page = super::memory::own_map(PAGE, PROT_RW, MAP_SHARED, m as u64, 0);
    if is_error(page) {
        return fail(m, page);
    }
    // SAFETY: the page is ours alone until published.
    unsafe { (page as *mut u64).write(SHARED_MAGIC) };
    shared(page as u64)
        .key
        .store(new_key(page as u64), Ordering::Release);
    Ok(Spare {
        // A spare's number is the libOS's until eventfd2 hands it out.
        r: if spare { hide(r) } else { r },
        w: hide(w),
        m: hide(m as i32),
        page: page as u64,
    })
}

/// Close every spare this process holds.
fn discard_spares() {
    lock();
    let count = SPARE_COUNT.swap(0, Ordering::AcqRel) as usize;
    // SAFETY: under LOCK; spares are never published in this process.
    let spares = unsafe { *SPARES.get() };
    unlock();
    for spare in &spares[..count] {
        release(*spare, -1);
    }
}

/// Hand out a spare. fork copies the pool, so a parent and its children may
/// hold the same spares, and no process number tells them apart: Chromium
/// forks each sandboxed child into its own PID namespace, where every one
/// of them is process 1. The claim in the spare's shared page lets a spare
/// become an eventfd in one process only; a spare another process claimed
/// is closed here and the next one is tried.
fn take_spare() -> Option<Spare> {
    loop {
        lock();
        let count = SPARE_COUNT.load(Ordering::Acquire) as usize;
        if count == 0 {
            unlock();
            return None;
        }
        SPARE_COUNT.store(count as u32 - 1, Ordering::Release);
        // SAFETY: under LOCK.
        let spare = unsafe { (*SPARES.get())[count - 1] };
        unlock();
        let claim =
            shared(spare.page)
                .claimed
                .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire);
        if claim.is_ok() {
            return Some(spare);
        }
        release(spare, -1);
    }
}

/// Keep `spare` for a later eventfd2; false when the pool is full.
fn put_spare(spare: Spare) -> bool {
    lock();
    let count = SPARE_COUNT.load(Ordering::Acquire) as usize;
    let kept = count < POOL;
    if kept {
        // SAFETY: under LOCK.
        unsafe { (*SPARES.get())[count] = spare };
        SPARE_COUNT.store(count as u32 + 1, Ordering::Release);
    }
    unlock();
    kept
}

/// A Linux syscall filter is about to be installed: build this process's
/// pool while the libOS's own calls are still unfiltered. Spares it holds
/// may be copies a fork made (other processes may hand them out), so the
/// pool is built anew.
pub(super) fn before_filter() {
    discard_spares();
    while (SPARE_COUNT.load(Ordering::Acquire) as usize) < POOL {
        match build(true) {
            Ok(spare) if put_spare(spare) => {}
            _ => break,
        }
    }
}

/// The filter is installed (a failed install or a probe changes nothing):
/// from now on new eventfds come from the pool. A forked child inherits both
/// the filter and this state.
pub(super) fn filter_active() {
    FILTERED.store(1, Ordering::Release);
}

/// Whether a Linux syscall filter was installed in this process (or the
/// one it was forked from): new objects then come from pools.
pub(super) fn filtered() -> bool {
    FILTERED.load(Ordering::Acquire) != 0
}

fn create(initval: u64, flags: u64) -> i64 {
    if flags & !(O_NONBLOCK | O_CLOEXEC | EFD_SEMAPHORE) != 0 {
        return -EINVAL;
    }
    let mut flag_bits = 0;
    if flags & EFD_SEMAPHORE != 0 {
        flag_bits |= FLAG_SEMAPHORE;
    }
    if flags & O_NONBLOCK != 0 {
        flag_bits |= FLAG_NONBLOCK;
    }
    create_object(initval & 0xffff_ffff, flag_bits, flags & O_CLOEXEC != 0)
}

/// signalfd4 (stage B2-3). A new signalfd is an object like an eventfd whose
/// counter holds the signal mask (its page is shared as an open file
/// description is: fork, dup, exec and SCM_RIGHTS carry it); a read takes
/// the reading thread's pending signals of the mask from the Kernel
/// (`signal::take`), and a wait judges it ready while one is pending
/// (`state`), woken by the thread's SIGNAL bit. `fd` names a signalfd whose
/// mask is replaced. The mask is the caller's memory (a fault is the
/// caller's).
pub(super) fn signalfd(fd: u64, mask: u64, size: u64, flags: u64) -> i64 {
    if size != 8 || flags & !(O_NONBLOCK | O_CLOEXEC) != 0 {
        return -EINVAL;
    }
    if mask == 0 {
        return -EFAULT;
    }
    // SAFETY: the caller's signal set.
    let set = unsafe { (mask as *const u64).read_unaligned() } & abi::signal_upcall::SIGNAL_MASK_V1;
    if fd as i32 == -1 {
        let nonblock = if flags & O_NONBLOCK != 0 {
            FLAG_NONBLOCK
        } else {
            0
        };
        return create_object(set, FLAG_SIGNALFD | nonblock, flags & O_CLOEXEC != 0);
    }
    match object(fd) {
        Some((_, obj)) if shared(obj.shared).flags.load(Ordering::Acquire) & FLAG_SIGNALFD != 0 => {
            shared(obj.shared).counter.store(set, Ordering::Release);
            fd as i64
        }
        Some(_) => -EINVAL,
        None if is_error(svc6(NR_FCNTL, fd, F_GETFD, 0, 0, 0, 0)) => -EBADF,
        None => -EINVAL,
    }
}

/// The Kernel parts of a new epoll set (`epoll.rs`): a bell pair and a
/// shared page, `(r, w, m, page)`. `r` (close-on-exec) is the application's
/// number, `w` and `m` are hidden. Under a Linux syscall filter they come
/// from the pool built before it, as an eventfd's do.
pub(super) fn parts() -> Result<(i32, i32, i32, u64), i64> {
    let spare = if FILTERED.load(Ordering::Acquire) != 0 {
        take_spare().map_or_else(|| build(false), Ok)
    } else {
        build(false)
    }?;
    unmark_hidden(spare.r);
    Ok((spare.r, spare.w, spare.m, spare.page))
}

/// Close parts `parts` handed out that were not used.
pub(super) fn release_parts(r: i32, w: i32, m: i32, page: u64) {
    release(Spare { r, w, m, page }, -1);
}

/// Ring the bell end whose peer is `w` (an epoll set's waiters, `epoll.rs`).
pub(super) fn ring_peer_of(w: i32) {
    svc6(
        NR_BELL,
        abi::poll_arm::OP_BELL_RING_V1,
        w as u64,
        0,
        0,
        0,
        0,
    );
}

/// A new object with `counter`, its flags and its number's close-on-exec.
fn create_object(counter: u64, flag_bits: u32, cloexec: bool) -> i64 {
    // The Kernel has no eventfd: an object the libOS cannot provide is an
    // error for the caller (the pool's limit, under a filter, reads as the
    // process's descriptor limit).
    let spare = if FILTERED.load(Ordering::Acquire) != 0 {
        // A child forked under its parent's filter shares the parent's
        // spares (see `take_spare`); once none is left, its calls to build
        // an object are judged by that inherited filter.
        take_spare().map_or_else(|| build(false), Ok)
    } else {
        build(false)
    };
    let spare = match spare {
        Ok(spare) => spare,
        Err(errno) => return errno,
    };
    unmark_hidden(spare.r);
    if !cloexec {
        svc6(NR_FCNTL, spare.r as u64, F_SETFD, 0, 0, 0, 0);
    }
    let page = shared(spare.page);
    // No one waits on a new object: the initial value needs no doorbell.
    page.flags.store(flag_bits, Ordering::Relaxed);
    page.counter.store(counter, Ordering::Release);
    if !adopt(spare.r, spare.w, spare.m, spare.page) {
        release(spare, -1);
        return -EMFILE;
    }
    spare.r as i64
}

/// Close an object for good (`rr`: its handle, -1 when none).
fn release(spare: Spare, rr: i32) {
    unmark_hidden(spare.r);
    unmark_hidden(spare.w);
    unmark_hidden(spare.m);
    unmark_hidden(rr);
    super::memory::own_unmap(spare.page, PAGE);
    for fd in [spare.r, rr] {
        if fd >= 0 {
            svc6(NR_CLOSE, fd as u64, 0, 0, 0, 0, 0);
        }
    }
    svc6(NR_CLOSE, spare.w as u64, 0, 0, 0, 0, 0);
    svc6(NR_CLOSE, spare.m as u64, 0, 0, 0, 0, 0);
}

/// Ring `R` through `W`: the ring is what wakes a waiter enrolled on `R`
/// (`arm.rs`), whatever `R`'s count holds already.
fn ring(w: i32, page: &Shared) {
    page.rung.store(1, Ordering::SeqCst);
    svc6(
        NR_BELL,
        abi::poll_arm::OP_BELL_RING_V1,
        w as u64,
        0,
        0,
        0,
        0,
    );
}

/// The shared page and the bell are also in the hands of every process
/// sharing the object, which may write anything to the page and ring the
/// bell at will. The libOS uses the page's values only as this object's
/// counter, flags, doorbell state and identity (no index, length, number or
/// address comes from it), and every loop driven by them is bounded: a
/// corrupted or contended object can lose or add wake-ups of its own
/// sharers and nothing else (a ring reaches the pair's holders only).
const CONTENDED: u32 = 1024;

/// Take `R`'s rings (`r`: a number of `R` in this process). A sharer that
/// keeps ringing only keeps `R` readable.
fn acknowledge(r: u64) {
    svc6(NR_BELL, abi::poll_arm::OP_BELL_ACK_V1, r, 0, 0, 0, 0);
}

/// Acknowledge `R`, then ring again when the counter is non-zero and a
/// waiter is announced: the acknowledged ring may have been the one a
/// waiter judging `R`'s readiness (a Kernel epoll set, a vfork child) needs.
/// A waiter calls it after announcing itself no longer (`sleepers` counts
/// the others).
fn settle(r: u64, w: i32, page: &Shared) {
    page.rung.store(0, Ordering::SeqCst);
    acknowledge(r);
    fence(Ordering::SeqCst);
    if page.counter.load(Ordering::Acquire) != 0 && page.sleepers.load(Ordering::Acquire) != 0 {
        ring(w, page);
    }
}

/// Announce a waiter, then look at the counter again (the caller does):
/// a writer that adds after this rings.
fn announce(page: &Shared) {
    page.sleepers.fetch_add(1, Ordering::SeqCst);
    fence(Ordering::SeqCst);
}

/// Withdraw an announcement. A sharer may have written any value: a count
/// that would wrap stays at zero.
fn withdraw(page: &Shared) {
    if page.sleepers.fetch_sub(1, Ordering::AcqRel) == 0 {
        let _ = page
            .sleepers
            .compare_exchange(u32::MAX, 0, Ordering::AcqRel, Ordering::Acquire);
    }
}

/// After `CONTENDED` lost updates in a row, give the CPU away between tries.
fn back_off(tries: &mut u32) {
    *tries += 1;
    if *tries >= CONTENDED {
        super::yield_hint();
    }
}

fn write(fd: u64, buf: u64, count: u64) -> i64 {
    match object(fd) {
        Some((_, obj)) => write_obj(obj, buf, count),
        None => -EBADF,
    }
}

/// write on object `obj` (rung through its `W`; a vfork child that replaced
/// that number rings nothing: the Kernel refuses a ring of another kind).
pub(super) fn write_obj(obj: Obj, buf: u64, count: u64) -> i64 {
    let page = shared(obj.shared);
    if count < 8 || page.flags.load(Ordering::Acquire) & FLAG_SIGNALFD != 0 {
        return -EINVAL;
    }
    // SAFETY: the caller's buffer of at least 8 bytes (a fault is the caller's, as in Linux).
    let value = unsafe { (buf as *const u64).read_unaligned() };
    let mut counter = page.counter.load(Ordering::Acquire);
    let mut tries = 0;
    loop {
        // A blocking writer at the limit is not served here (as in stage 0a).
        let next = match eventfd_after_write(counter, value) {
            Ok(next) => next,
            Err(errno) => return -errno,
        };
        match page
            .counter
            .compare_exchange_weak(counter, next, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => break,
            Err(seen) => {
                counter = seen;
                if tries >= 4 * CONTENDED {
                    // A sharer rewrites the counter without end.
                    return -EAGAIN;
                }
                back_off(&mut tries);
            }
        }
    }
    // Every write is a wake-up, as in Linux (an edge for EPOLLET entries).
    page.wseq.fetch_add(1, Ordering::AcqRel);
    fence(Ordering::SeqCst);
    if page.sleepers.load(Ordering::Acquire) != 0 {
        ring(obj.w, page);
    }
    8
}

fn read(fd: u64, buf: u64, count: u64) -> i64 {
    match object(fd) {
        Some((_, obj)) => read_obj(fd, obj, buf, count),
        None => -EBADF,
    }
}

/// read on number `fd` (this execution's `R`) of object `obj`.
pub(super) fn read_obj(fd: u64, obj: Obj, buf: u64, count: u64) -> i64 {
    let page = shared(obj.shared);
    if page.flags.load(Ordering::Acquire) & FLAG_SIGNALFD != 0 {
        return read_signals(page, buf, count);
    }
    if count < 8 {
        return -EINVAL;
    }
    let mut tries = 0;
    loop {
        let counter = page.counter.load(Ordering::Acquire);
        let semaphore = page.flags.load(Ordering::Acquire) & FLAG_SEMAPHORE != 0;
        match eventfd_read(counter, semaphore) {
            Some((value, next)) => {
                if page
                    .counter
                    .compare_exchange_weak(counter, next, Ordering::AcqRel, Ordering::Acquire)
                    .is_err()
                {
                    back_off(&mut tries);
                    continue;
                }
                page.rseq.fetch_add(1, Ordering::AcqRel);
                if next == 0 && page.rung.load(Ordering::Acquire) != 0 {
                    settle(fd, obj.w, page);
                }
                // SAFETY: the caller's buffer of at least 8 bytes.
                unsafe { (buf as *mut u64).write_unaligned(value) };
                return 8;
            }
            None => {
                if page.flags.load(Ordering::Acquire) & FLAG_NONBLOCK != 0 {
                    return -EAGAIN;
                }
                // Block: a stale ring would end a judged wait at once.
                if page.rung.load(Ordering::Acquire) != 0 {
                    settle(fd, obj.w, page);
                }
                announce(page);
                if page.counter.load(Ordering::Acquire) != 0 {
                    withdraw(page);
                    back_off(&mut tries);
                    continue;
                }
                if super::arm::usable() {
                    // Stage 4b: enrolled on `R` without judging it (the next
                    // ring wakes this thread whatever `R` holds), the
                    // counter looked at again, then the WaitSet (in a
                    // filtered process and a vfork child as well).
                    let edge = abi::poll_arm::ObjectV1 {
                        fd: fd as i32,
                        want: abi::poll_arm::WANT_EDGE_V1,
                        ready: 0,
                    };
                    let req = abi::poll_arm::RequestV1 {
                        objects: (&raw const edge) as u64,
                        count: 1,
                        flags: abi::poll_arm::FLAG_SIGNAL_V1,
                        ..abi::poll_arm::RequestV1::default()
                    };
                    match super::arm::arm(abi::poll_arm::OP_POLL_V1, &req) {
                        super::arm::Arming::Enrolled => {
                            if page.counter.load(Ordering::Acquire) == 0 {
                                super::arm::wait(None);
                            }
                            super::arm::disarm();
                            withdraw(page);
                            continue;
                        }
                        super::arm::Arming::Error(errno) => {
                            withdraw(page);
                            return errno; // EINTR ends the wait as in Linux
                        }
                        super::arm::Arming::Ready => {
                            withdraw(page);
                            continue;
                        }
                        super::arm::Arming::Refused => {}
                    }
                }
                // A refused arming: the Kernel has no wait of its own.
                withdraw(page);
                return -ENOSYS;
            }
        }
    }
}

/// read of a signalfd (stage B2-3): the reading thread's pending signals of
/// the mask, one `signalfd_siginfo` each, taken by the Kernel. An empty read
/// waits on the thread's SIGNAL bit unless the object is non-blocking, and
/// a deliverable signal outside the mask ends that wait with EINTR.
fn read_signals(page: &Shared, buf: u64, count: u64) -> i64 {
    use linux_libos::signal_wait::{SIGNALFD_SIGINFO_BYTES, signalfd_siginfo};
    let size = SIGNALFD_SIGINFO_BYTES as u64;
    if count < size {
        return -EINVAL;
    }
    let room = count / size;
    let mut n = 0;
    loop {
        let mask = page.counter.load(Ordering::Acquire);
        let blocking = page.flags.load(Ordering::Acquire) & FLAG_NONBLOCK == 0;
        match super::signal::take(mask, n == 0 && blocking) {
            Ok(Some(taken)) => {
                // SAFETY: the caller's buffer of `count` bytes (a fault is the caller's).
                unsafe {
                    ((buf + n * size) as *mut [u8; SIGNALFD_SIGINFO_BYTES])
                        .write_unaligned(signalfd_siginfo(&taken))
                };
                n += 1;
                if n < room {
                    continue;
                }
            }
            Ok(None) => {}
            Err(errno) if n == 0 => return errno,
            Err(_) => {}
        }
        if n > 0 {
            page.rseq.fetch_add(1, Ordering::AcqRel);
            return (n * size) as i64;
        }
        if !blocking {
            return -EAGAIN;
        }
        super::arm::wait_for_signal(None);
    }
}

/// Forget `fd`; returns the object when nothing of this process refers to
/// it any more (its hidden ends still open).
fn unpublish(fd: u64) -> Option<Obj> {
    lock();
    let index = OBJ_OF[fd as usize].swap(NO_OBJ, Ordering::AcqRel);
    let mut last = None;
    if index != NO_OBJ {
        OWNED.fetch_sub(1, Ordering::AcqRel);
        // SAFETY: under LOCK.
        let obj = unsafe { &mut (*TABLE.get()).objs[index as usize] };
        obj.refs -= 1;
        if obj.refs == 0 && obj.pins == 0 {
            last = Some(*obj);
            *obj = NO_OBJECT;
        }
    }
    unlock();
    last
}

fn release_obj(obj: Obj) {
    release(
        Spare {
            r: -1,
            w: obj.w,
            m: obj.m,
            page: obj.shared,
        },
        obj.rr,
    );
}

/// Another module replaces number `n` with dup3: move a hidden number of
/// the libOS out of the way first.
pub(super) fn make_room(n: u64) {
    if hidden(n) {
        relocate(n);
    }
}

/// Number `n` was replaced at the Kernel by another module's dup3.
pub(super) fn forget_number(n: u64) {
    if object(n).is_some() {
        forget(n);
    }
}

/// Forget `fd` (already closed or replaced at the Kernel); release the
/// object when nothing refers to it any more.
fn forget(fd: u64) {
    if let Some(obj) = unpublish(fd) {
        release_obj(obj);
    }
}

fn close(fd: u64) -> i64 {
    // Unpublish first: once the Kernel frees the number another thread may get it.
    // A closed object is never reused for a later eventfd2: another process
    // may still hold it (fork, SCM_RIGHTS), and its state is shared.
    forget(fd);
    svc6(NR_CLOSE, fd, 0, 0, 0, 0, 0)
}

/// Record `new` (the Kernel's duplicate of `fd`) as another number of the same object.
fn duplicate(fd: u64, new: i64) -> i64 {
    if is_error(new) {
        return new;
    }
    let Some((index, _)) = object(fd) else {
        return new;
    };
    if new as usize >= MAX_NUMBER {
        svc6(NR_CLOSE, new as u64, 0, 0, 0, 0, 0);
        return -EMFILE;
    }
    if object(new as u64).is_some() {
        forget(new as u64); // dup3 onto a libOS number replaced it
    }
    super::epoll::forget_number(new as u64);
    lock();
    // SAFETY: under LOCK.
    unsafe { (*TABLE.get()).objs[index as usize].refs += 1 };
    OBJ_OF[new as usize].store(index, Ordering::Release);
    OWNED.fetch_add(1, Ordering::AcqRel);
    unlock();
    new
}

fn dup3(old: u64, new: u64, flags: u64) -> i64 {
    if hidden(new) {
        relocate(new);
    }
    let ret = svc6(NR_DUP3, old, new, flags, 0, 0, 0);
    if is_error(ret) {
        return ret;
    }
    if object(old).is_some() {
        return duplicate(old, ret);
    }
    // A Kernel number replaced a libOS number.
    forget(new);
    super::epoll::forget_number(new);
    super::epoll::copy_number(old, new);
    ret
}

fn fcntl(fd: u64, cmd: u64, arg: u64) -> i64 {
    let Some((_, obj)) = object(fd) else {
        return -EBADF;
    };
    match cmd {
        F_DUPFD | F_DUPFD_CLOEXEC => duplicate(fd, svc6(NR_FCNTL, fd, cmd, arg, 0, 0, 0)),
        F_GETFL | F_SETFL => status_flags(obj, cmd, arg),
        _ => svc6(NR_FCNTL, fd, cmd, arg, 0, 0, 0),
    }
}

/// F_GETFL and F_SETFL of object `obj`: the status flags are the object's
/// (its shared page), as with an open file description.
pub(super) fn status_flags(obj: Obj, cmd: u64, arg: u64) -> i64 {
    let page = shared(obj.shared);
    if cmd == F_GETFL {
        let nonblock = page.flags.load(Ordering::Acquire) & FLAG_NONBLOCK != 0;
        return (O_RDWR | if nonblock { O_NONBLOCK } else { 0 }) as i64;
    }
    if arg & O_NONBLOCK != 0 {
        page.flags.fetch_or(FLAG_NONBLOCK, Ordering::AcqRel);
    } else {
        page.flags.fetch_and(!FLAG_NONBLOCK, Ordering::AcqRel);
    }
    0
}

/// close_range without the close-on-exec flag: keep the hidden ends of
/// objects that other numbers still use, forget the closed numbers.
fn close_range(first: u64, last: u64, flags: u64) -> i64 {
    let top = last.min(MAX_NUMBER as u64 - 1);
    let mut n = first;
    while n <= top {
        if object(n).is_some() {
            forget(n);
        }
        n += 1;
    }
    super::epoll::forget_range(first, last);
    close_range_around(first, last, flags, hidden)
}

/// close_range at the Kernel for every number in the range except those
/// `keep` names (the libOS's hidden numbers).
pub(super) fn close_range_around(
    first: u64,
    last: u64,
    flags: u64,
    keep_open: impl Fn(u64) -> bool,
) -> i64 {
    let top = last.min(MAX_NUMBER as u64 - 1);
    let mut keep = [u32::MAX; 4 * MAX_OBJ];
    let mut count = 0;
    let mut n = first;
    while n <= top && count < keep.len() {
        if keep_open(n) {
            keep[count] = n as u32;
            count += 1;
        }
        n += 1;
    }
    let keep = &mut keep[..count];
    keep.sort_unstable();
    let mut from = first;
    for &hidden in keep.iter() {
        let hidden = u64::from(hidden);
        if hidden > from {
            let ret = svc6(NR_CLOSE_RANGE, from, hidden - 1, flags, 0, 0, 0);
            if is_error(ret) {
                return ret;
            }
        }
        from = hidden + 1;
    }
    if from <= last {
        return svc6(NR_CLOSE_RANGE, from, last, flags, 0, 0, 0);
    }
    0
}

/// Whether number `n` stays open across exec (the Kernel's close-on-exec flag).
pub(super) fn survives_exec(n: u64) -> bool {
    let flags = svc6(NR_FCNTL, n, F_GETFD, 0, 0, 0, 0);
    !is_error(flags) && flags as u64 & FD_CLOEXEC == 0
}

/// Before an exec: write the hand-off note for the numbers that survive it
/// and keep their hidden ends open across it. A vfork child (`view`) hands
/// over its own numbers. Returns the note's number.
pub(super) fn prepare_exec(view: Option<ChildView>) -> Option<u64> {
    if OWNED.load(Ordering::Acquire) == 0
        && !super::random::any()
        && !super::pty::any()
        && !super::epoll::any()
    {
        return None;
    }
    let mut entries = [Handed {
        r: -1,
        w: -1,
        m: -1,
        pad: 0,
    }; HANDOFF_MAX];
    let mut count = 0;
    let lost = |n: i32| view.is_some_and(|v| v.lost(n as u64));
    if OWNED.load(Ordering::Acquire) != 0 {
        for n in 0..MAX_NUMBER as u64 {
            if count == HANDOFF_MAX {
                break;
            }
            let shared_number = match view {
                Some(view) => view.resolve(n),
                None => Some(n),
            };
            let Some(obj) = shared_number.and_then(object_at) else {
                continue;
            };
            if lost(obj.w) || lost(obj.m) || !survives_exec(n) {
                continue;
            }
            entries[count] = Handed {
                r: n as i32,
                w: obj.w,
                m: obj.m,
                pad: 0,
            };
            count += 1;
        }
    }
    // `/dev/random` and `/dev/urandom` numbers: `w` marks the entry, `m`
    // carries the device word.
    super::random::surviving(view, |n, word| {
        if count < HANDOFF_MAX {
            entries[count] = Handed {
                r: n,
                w: DEVICE_ENTRY,
                m: word as i32,
                pad: 0,
            };
            count += 1;
        }
    });
    // The console's termios and window size (stage STD), when changed: `r`
    // is the word's index, `m` the word.
    super::console::surviving_state(|index, value| {
        if count < HANDOFF_MAX {
            entries[count] = Handed {
                r: index,
                w: super::console::CONSOLE_STATE_ENTRY,
                m: value,
                pad: 0,
            };
            count += 1;
        }
    });
    // Terminal numbers: `w` marks the entry, `m` is the terminal's page,
    // `pad` the end and the master's hidden slave end.
    super::pty::surviving(view, |n, m, pad| {
        if count < HANDOFF_MAX {
            entries[count] = Handed {
                r: n,
                w: super::pty::PTY_ENTRY,
                m,
                pad,
            };
            count += 1;
        }
    });
    // Epoll sets that survive, each after the handles of the objects it holds.
    let first_handle = count;
    super::epoll::surviving(view, |survivor| {
        let entry = match survivor {
            super::epoll::Survivor::Handle(index) => {
                let Some(obj) = live(index).filter(|o| o.rr >= 0) else {
                    return;
                };
                if lost(obj.rr) || lost(obj.w) || lost(obj.m) {
                    return;
                }
                if entries[first_handle..count]
                    .iter()
                    .any(|e| e.pad == HANDLE_ENTRY && e.r == obj.rr)
                {
                    return;
                }
                Handed {
                    r: obj.rr,
                    w: obj.w,
                    m: obj.m,
                    pad: HANDLE_ENTRY,
                }
            }
            super::epoll::Survivor::Set(epfd, memfd, w) => Handed {
                r: epfd,
                w: SET_ENTRY,
                m: memfd,
                pad: w + 1,
            },
        };
        if count < HANDOFF_MAX {
            entries[count] = entry;
            count += 1;
        }
    });
    if count == 0 {
        return None;
    }
    static NAME: [u8; 13] = *b"kgos-handoff\0";
    let note = svc6(NR_MEMFD_CREATE, (&raw const NAME) as u64, 0, 0, 0, 0, 0);
    if is_error(note) {
        return None;
    }
    let note = note as u64;
    let page = svc6(NR_FTRUNCATE, note, PAGE, 0, 0, 0, 0);
    let page = if is_error(page) {
        page
    } else {
        super::memory::own_map(PAGE, PROT_RW, MAP_SHARED, note, 0)
    };
    if is_error(page) {
        svc6(NR_CLOSE, note, 0, 0, 0, 0, 0);
        return None;
    }
    // SAFETY: a fresh page of PAGE bytes; the entries fit after the header.
    unsafe {
        let words = page as *mut u64;
        words.write(HANDOFF_MAGIC);
        words.add(1).write(count as u64);
        core::ptr::copy_nonoverlapping(entries.as_ptr(), (page as u64 + 16) as *mut Handed, count);
    }
    super::memory::own_unmap(page as u64, PAGE);
    // The hidden numbers the entries name stay open across the exec.
    let keep = |n: i32| {
        if n >= 0 {
            svc6(NR_FCNTL, n as u64, F_SETFD, 0, 0, 0, 0);
        }
    };
    for entry in &entries[..count] {
        match entry.w {
            DEVICE_ENTRY | super::console::CONSOLE_STATE_ENTRY => {}
            super::pty::PTY_ENTRY => {
                keep(entry.m);
                let (_, s) = linux_libos::pty::handoff_unpad(entry.pad, MAX_NUMBER as i32);
                keep(s.unwrap_or(-1));
            }
            SET_ENTRY => {
                keep(entry.m);
                keep(entry.pad - 1);
            }
            w => {
                if entry.pad == HANDLE_ENTRY {
                    keep(entry.r);
                }
                keep(w);
                keep(entry.m);
            }
        }
    }
    let moved = svc6(NR_FCNTL, note, F_DUPFD, HANDOFF_FIRST, 0, 0, 0);
    svc6(NR_CLOSE, note, 0, 0, 0, 0, 0);
    if is_error(moved) || moved as u64 >= HANDOFF_FIRST + HANDOFF_SCAN {
        if !is_error(moved) {
            svc6(NR_CLOSE, moved as u64, 0, 0, 0, 0, 0);
        }
        exec_failed(None, view);
        return None;
    }
    Some(moved as u64)
}

/// The exec returned (failed): drop the note, hidden ends close-on-exec again
/// (in a vfork child, those it still holds).
pub(super) fn exec_failed(note: Option<u64>, view: Option<ChildView>) {
    if let Some(note) = note {
        svc6(NR_CLOSE, note, 0, 0, 0, 0, 0);
    }
    let held = |n: i32| !view.is_some_and(|v| v.lost(n as u64));
    lock();
    // SAFETY: under LOCK.
    for obj in unsafe { &(*TABLE.get()).objs } {
        if !is_free(obj) {
            for end in [obj.w, obj.m, obj.rr]
                .into_iter()
                .filter(|&n| n >= 0 && held(n))
            {
                svc6(NR_FCNTL, end as u64, F_SETFD, FD_CLOEXEC, 0, 0, 0);
            }
        }
    }
    unlock();
    super::pty::each_hidden(view, |n| {
        svc6(NR_FCNTL, n as u64, F_SETFD, FD_CLOEXEC, 0, 0, 0);
    });
    super::epoll::exec_failed(view);
}

/// In an image entered by exec: take over the objects a hand-off note names.
pub(super) fn import_handoff() {
    for fd in HANDOFF_FIRST..HANDOFF_FIRST + HANDOFF_SCAN {
        if is_error(svc6(NR_FCNTL, fd, F_GETFD, 0, 0, 0, 0)) {
            continue;
        }
        let page = super::memory::own_map(PAGE, PROT_READ, MAP_SHARED, fd, 0);
        if is_error(page) {
            continue;
        }
        let page = page as u64;
        // SAFETY: a mapped page of PAGE bytes.
        let (magic, count) = unsafe {
            (
                (page as *const u64).read(),
                (page as *const u64).add(1).read(),
            )
        };
        if magic != HANDOFF_MAGIC || count as usize > HANDOFF_MAX {
            super::memory::own_unmap(page, PAGE);
            continue;
        }
        for i in 0..count as usize {
            // SAFETY: inside the page (count checked above).
            let entry = unsafe { ((page + 16) as *const Handed).add(i).read() };
            take_over(entry);
        }
        super::memory::own_unmap(page, PAGE);
        svc6(NR_CLOSE, fd, 0, 0, 0, 0, 0);
        // Handles no taken-over set holds are not needed.
        release_unpinned_handles();
        return;
    }
}

fn take_over(entry: Handed) {
    if entry.w == DEVICE_ENTRY {
        super::random::adopt(i64::from(entry.r), entry.m as u32);
        return;
    }
    if entry.w == super::pty::PTY_ENTRY {
        super::pty::take_over(entry.r, entry.m, entry.pad);
        return;
    }
    if entry.w == super::console::CONSOLE_STATE_ENTRY {
        super::console::take_over_state(entry.r, entry.m);
        return;
    }
    if entry.w == SET_ENTRY {
        super::epoll::take_over(entry.r, entry.m, entry.pad - 1);
        return;
    }
    let (r, w, m) = (entry.r, entry.w, entry.m);
    if r < 0 || r as usize >= MAX_NUMBER || w < 0 || m < 0 {
        return;
    }
    let handle = entry.pad == HANDLE_ENTRY;
    // Another number of an object already taken over?
    lock();
    // SAFETY: under LOCK.
    let table = unsafe { &mut *TABLE.get() };
    if let Some(index) = table
        .objs
        .iter()
        .position(|o| !is_free(o) && o.w == w && o.m == m)
    {
        if handle {
            table.objs[index].rr = r;
        } else {
            table.objs[index].refs += 1;
            OBJ_OF[r as usize].store(index as u16, Ordering::Release);
            OWNED.fetch_add(1, Ordering::AcqRel);
        }
        unlock();
        if handle {
            svc6(NR_FCNTL, r as u64, F_SETFD, FD_CLOEXEC, 0, 0, 0);
            mark_hidden(r);
        }
        return;
    }
    unlock();
    let page = super::memory::own_map(PAGE, PROT_RW, MAP_SHARED, m as u64, 0);
    if is_error(page) {
        return;
    }
    // SAFETY: a mapped page of PAGE bytes.
    if unsafe { (page as *const u64).read() } != SHARED_MAGIC {
        super::memory::own_unmap(page as u64, PAGE);
        return;
    }
    if handle {
        if !adopt_handle(r, w, m, page as u64) {
            super::memory::own_unmap(page as u64, PAGE);
            return;
        }
        svc6(NR_FCNTL, r as u64, F_SETFD, FD_CLOEXEC, 0, 0, 0);
        mark_hidden(r);
    } else if !adopt(r, w, m, page as u64) {
        super::memory::own_unmap(page as u64, PAGE);
        return;
    }
    svc6(NR_FCNTL, w as u64, F_SETFD, FD_CLOEXEC, 0, 0, 0);
    svc6(NR_FCNTL, m as u64, F_SETFD, FD_CLOEXEC, 0, 0, 0);
    mark_hidden(w);
    mark_hidden(m);
}

/// An object handed over by exec with its handle only (no application
/// number survived): kept while a taken-over epoll set holds it.
fn adopt_handle(rr: i32, w: i32, m: i32, page: u64) -> bool {
    let key = shared(page).key.load(Ordering::Acquire);
    lock();
    // SAFETY: under LOCK.
    let table = unsafe { &mut *TABLE.get() };
    let Some(index) = table.objs.iter().position(is_free) else {
        unlock();
        return false;
    };
    table.objs[index] = Obj {
        refs: 0,
        shared: page,
        w,
        m,
        key,
        rr,
        pins: 0,
    };
    unlock();
    true
}

/// After a hand-over: objects with a handle that no set pinned are closed.
fn release_unpinned_handles() {
    loop {
        lock();
        // SAFETY: under LOCK.
        let table = unsafe { &mut *TABLE.get() };
        let found = table
            .objs
            .iter_mut()
            .find(|o| o.refs == 0 && o.pins == 0 && o.rr >= 0)
            .map(|o| core::mem::replace(o, NO_OBJECT));
        unlock();
        match found {
            Some(obj) => release_obj(obj),
            None => return,
        }
    }
}

/// The hidden ends of an owned number, to pass it with SCM_RIGHTS.
pub(super) fn hidden_ends(fd: u64) -> Option<(i32, i32)> {
    object(fd).map(|(_, obj)| (obj.w, obj.m))
}

/// Whether any number is owned (a sender without one has nothing to add).
pub(super) fn any_owned() -> bool {
    OWNED.load(Ordering::Acquire) != 0
}

/// Whether `m` is an eventfd's shared page (a received SCM_RIGHTS triple).
pub(super) fn is_shared_page(m: i32) -> bool {
    let page = super::memory::own_map(PAGE, PROT_READ, MAP_SHARED, m as u64, 0);
    if is_error(page) {
        return false;
    }
    // SAFETY: a mapped page of PAGE bytes.
    let magic = unsafe { (page as *const u64).read() };
    super::memory::own_unmap(page as u64, PAGE);
    magic == SHARED_MAGIC
}

/// Publish a received triple: `r` for the application, `w` and `m` hidden.
pub(super) fn adopt_received(r: i32, w: i32, m: i32) -> bool {
    if r < 0 || r as usize >= MAX_NUMBER {
        return false;
    }
    let page = super::memory::own_map(PAGE, PROT_RW, MAP_SHARED, m as u64, 0);
    if is_error(page) {
        return false;
    }
    // SAFETY: a mapped page of PAGE bytes.
    if unsafe { (page as *const u64).read() } != SHARED_MAGIC {
        super::memory::own_unmap(page as u64, PAGE);
        return false;
    }
    // The hidden ends move out of the application's way (close-on-exec).
    let (w, m) = (hide(w), hide(m));
    if !adopt(r, w, m, page as u64) {
        // No room in the table: the application keeps `R` alone.
        release(
            Spare {
                r: -1,
                w,
                m,
                page: page as u64,
            },
            -1,
        );
    }
    true
}

// ---- For `epoll.rs`: objects by index, their readiness and doorbell. ----

/// The object index of an owned number.
pub(super) fn index_of(fd: u64) -> Option<u16> {
    object(fd).map(|(index, _)| index)
}

fn live(index: u16) -> Option<Obj> {
    if index as usize >= MAX_OBJ {
        return None;
    }
    // SAFETY: as in `object`; a stale read is caught by the key check of the caller.
    let obj = unsafe { (*TABLE.get()).objs[index as usize] };
    (!is_free(&obj)).then_some(obj)
}

/// The key of a live object.
pub(super) fn key(index: u16) -> Option<u64> {
    live(index).map(|o| o.key)
}

/// The live object of this process with identity `key` (a linear search,
/// used when an epoll entry another process wrote is first seen).
pub(super) fn find_key(key: u64) -> Option<u16> {
    if key == 0 {
        return None;
    }
    // SAFETY: as in `object`.
    let table = unsafe { &*TABLE.get() };
    table
        .objs
        .iter()
        .position(|o| !is_free(o) && o.key == key)
        .map(|i| i as u16)
}

/// An object this process still has a number of. One it only keeps for an
/// epoll registration (its numbers were closed, or did not survive exec)
/// reports nothing here, as Linux removes a closed file from its sets; the
/// object itself stays for the processes that still have it.
fn numbered(index: u16) -> Option<Obj> {
    live(index).filter(|o| o.refs != 0)
}

/// `(readiness, generations)` of an object this process has a number of.
pub(super) fn state(index: u16) -> Option<(u32, u64)> {
    let obj = numbered(index)?;
    let page = shared(obj.shared);
    let counter = page.counter.load(Ordering::Acquire);
    if page.flags.load(Ordering::Acquire) & FLAG_SIGNALFD != 0 {
        // Readable while a signal of the mask is pending for this thread; a
        // new one or a read is a new generation for an edge-triggered entry.
        let pending = super::signal::peek(counter);
        let ready = if pending != 0 {
            linux_libos::wait_rules::EPOLLIN
        } else {
            0
        };
        let now = linux_libos::wait_rules::generations(pending, page.rseq.load(Ordering::Acquire));
        return Some((ready, now));
    }
    let now = linux_libos::wait_rules::generations(
        page.wseq.load(Ordering::Acquire),
        page.rseq.load(Ordering::Acquire),
    );
    Some((linux_libos::wait_rules::eventfd_ready(counter), now))
}

/// Announce a waiter on the object (see the module comment); its key when
/// announced, for `disarm`.
pub(super) fn arm(index: u16) -> Option<u64> {
    let obj = numbered(index)?;
    announce(shared(obj.shared));
    Some(obj.key)
}

/// Withdraw an announcement `arm` made, unless the object went meanwhile
/// (closed in another thread, its slot taken by another object).
pub(super) fn disarm(index: u16, key: u64) {
    if let Some(obj) = live(index).filter(|o| o.key == key) {
        withdraw(shared(obj.shared));
    }
}

/// A hidden copy of `R` for the Kernel's epoll sets to watch, made once per
/// object from `source` (one of its numbers), and one more registration of
/// this process. The object stays while it is pinned (`Obj::pins`).
pub(super) fn pin(index: u16, source: u64) -> Result<i32, i64> {
    let Some(obj) = live(index) else {
        return Err(-EBADF);
    };
    let made = if obj.rr >= 0 {
        -1
    } else {
        let dup = svc6(NR_FCNTL, source, F_DUPFD_CLOEXEC, HIDDEN_FIRST, 0, 0, 0);
        if is_error(dup) {
            return Err(dup);
        }
        if dup as usize >= MAX_NUMBER {
            svc6(NR_CLOSE, dup as u64, 0, 0, 0, 0, 0);
            return Err(-EMFILE);
        }
        mark_hidden(dup as i32);
        dup as i32
    };
    lock();
    // SAFETY: under LOCK.
    let slot = unsafe { &mut (*TABLE.get()).objs[index as usize] };
    let current = if slot.key == obj.key && !is_free(slot) {
        if slot.rr < 0 {
            slot.rr = made;
        }
        slot.pins += 1;
        Some(slot.rr)
    } else {
        None
    };
    unlock();
    if made >= 0 && current != Some(made) {
        // Another thread made one meanwhile, or the object went.
        unmark_hidden(made);
        svc6(NR_CLOSE, made as u64, 0, 0, 0, 0, 0);
    }
    current.filter(|&rr| rr >= 0).ok_or(-EBADF)
}

/// One registration of this process less; the object goes when nothing
/// refers to it any more.
pub(super) fn unpin(index: u16) {
    if index as usize >= MAX_OBJ {
        return;
    }
    lock();
    // SAFETY: under LOCK.
    let obj = unsafe { &mut (*TABLE.get()).objs[index as usize] };
    let mut last = None;
    if obj.pins != 0 {
        obj.pins -= 1;
        if obj.pins == 0 && obj.refs == 0 {
            last = Some(*obj);
            *obj = NO_OBJECT;
        }
    }
    unlock();
    if let Some(obj) = last {
        release_obj(obj);
    }
}

/// Pin an object a hand-over named with its handle (`take_over` of a set).
pub(super) fn pin_handed(index: u16) -> bool {
    lock();
    // SAFETY: under LOCK.
    let obj = unsafe { &mut (*TABLE.get()).objs[index as usize] };
    let ok = obj.rr >= 0;
    if ok {
        obj.pins += 1;
    }
    unlock();
    ok
}

/// The handle of a live object (-1 when it has none).
pub(super) fn handle(index: u16) -> i32 {
    live(index).map_or(-1, |o| o.rr)
}
