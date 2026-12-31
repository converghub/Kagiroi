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
//! counter is non-zero and another waiter is announced rings again.
//! The table lock covers only metadata. A signal handler may use the same
//! eventfd: asynchronous delivery is deferred inside the image, and no
//! lock is held over a syscall, a caller buffer access or a wait.
//!
//! A waiter (stage 4b, `arm.rs`) enrolls on `R` without judging it and
//! waits on its WaitSet: every ring itself wakes every enrolled waiter, so
//! one waiter acknowledging `R` cannot take another's wake-up. A ring never
//! fails for room (the Kernel keeps a count, no bytes): every ring of a
//! writer reaches the waiters. Until stage 4c-1 the doorbell was a pipe,
//! whose writer emptied a full pipe and wrote again.
//!
//! Across exec the libOS stages a bounded record on the execution,
//! naming each surviving number with its `W` and `M`
//! (and the device, terminal, epoll and SEQPACKET numbers of the other
//! modules), and the libOS of the new image takes the objects over.
//! SCM_RIGHTS carries an eventfd as its three numbers (`rights.rs`). Under a Linux
//! syscall filter new eventfds come from a pool built before the filter
//! (the filter judged eventfd2, not memfd_create).
//! Large application numbers use individually populated pages, while the
//! small table stays on the fast path. Native companions are separate.
//!
//! A vfork child shares these tables with its parent but not the descriptor
//! table: it reads them through its own view (`clone.rs`) and changes none.
//!
//! A timerfd is the same object with a schedule instead of a counter: its
//! readiness is the time, so nothing rings when it expires. A waiter ends
//! its wait at the next expiry (`due`), and a new schedule rings.
use core::sync::atomic::{AtomicU16, AtomicU32, AtomicU64, Ordering, fence};

use portable_atomic::AtomicU128;

use linux_libos::child_view::{Event, EventLoans, EventNumbers, EventSlot};
use linux_libos::clock::timespec_ns;
use linux_libos::timer_object::{self, Schedule};
use linux_libos::{eventfd_after_write, eventfd_read};

use super::clone::ChildView;
use super::numbers::{ChildSource, Handed};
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
pub(super) const MAX_OBJ: usize = 512;
pub(super) const NO_OBJ: u16 = u16::MAX;
const SHARED_MAGIC: u64 = u64::from_le_bytes(*b"KGEVTFD1");
const FLAG_SEMAPHORE: u32 = 1;
const FLAG_NONBLOCK: u32 = 2;
/// A signalfd (stage B2-3): the counter holds its signal mask.
const FLAG_SIGNALFD: u32 = 4;
/// A timerfd (`linux_libos::timer_object`): `timer` holds its schedule and
/// the counter stays zero. `FLAG_WALL`: of the wall clock.
const FLAG_TIMER: u32 = 8;
const FLAG_WALL: u32 = 16;
const HANDOFF_MAGIC: u64 = u64::from_le_bytes(*b"KGHANDF2");
/// `Handed::w` of a `/dev/random` or `/dev/urandom` number (see `random.rs`).
const DEVICE_ENTRY: i32 = -2;
/// `Handed::w` of an epoll set: `r` is the epoll number, `m` its page and
/// `pad` its hidden end `W` + 1 (`epoll.rs`).
const SET_ENTRY: i32 = -4;
/// `Handed::pad` of an object's handle (`r` is the handle, not an application number).
const HANDLE_ENTRY: i32 = 1;
/// A bounded opaque record with a 16-byte header.
const HANDOFF_MAX: usize = (abi::proc_self::MAX_IMAGE_RECORD_V1 - 16) / 16;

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
    /// The schedule of a timer (`Schedule::word`).
    timer: AtomicU128,
}

impl Shared {
    fn is(&self, flag: u32) -> bool {
        self.flags.load(Ordering::Acquire) & flag != 0
    }

    fn schedule(&self) -> Schedule {
        Schedule::of(self.timer.load(Ordering::Acquire))
    }

    /// Whether a read would find something now.
    fn readable(&self) -> bool {
        if self.is(FLAG_TIMER) {
            let schedule = self.schedule();
            schedule.expired(time_of(schedule.wall))
        } else {
            self.counter.load(Ordering::Acquire) != 0
        }
    }

    /// The counter's time by which a waiter must look again on its own.
    fn due(&self) -> Option<u64> {
        if !self.is(FLAG_TIMER) {
            return None;
        }
        let schedule = self.schedule();
        let now = time_of(schedule.wall);
        // An expiry nobody read is no new one until somebody does.
        (schedule.due > now).then(|| super::arm::deadline_after(schedule.due - now) + 1)
    }

    /// Take what a read reports: the value, or `None` when there is none.
    /// `Err`: another reader or writer was faster.
    fn take(&self) -> Result<Option<u64>, ()> {
        if self.is(FLAG_TIMER) {
            let word = self.timer.load(Ordering::Acquire);
            let schedule = Schedule::of(word);
            let Some((count, rest)) = schedule.read(time_of(schedule.wall)) else {
                return Ok(None);
            };
            // Before the exchange: the next expiry is then never taken for
            // the one a waiter on edge has already reported.
            self.wseq.fetch_add(1, Ordering::AcqRel);
            return self
                .timer
                .compare_exchange(word, rest.word(), Ordering::AcqRel, Ordering::Acquire)
                .map(|_| Some(count))
                .map_err(|_| ());
        }
        let counter = self.counter.load(Ordering::Acquire);
        let Some((value, next)) = eventfd_read(counter, self.is(FLAG_SEMAPHORE)) else {
            return Ok(None);
        };
        self.counter
            .compare_exchange_weak(counter, next, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| Some(value))
            .map_err(|_| ())
    }
}

/// Nanoseconds of the wall clock or of the monotonic one.
fn time_of(wall: bool) -> u64 {
    timespec_ns(if wall {
        super::clock::wall()
    } else {
        super::clock::monotonic()
    })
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
}

const NO_OBJECT: Obj = Obj {
    refs: 0,
    shared: 0,
    w: -1,
    m: -1,
    key: 0,
    rr: -1,
};

/// All access to these arrays is under LOCK after single-threaded entry.
/// A public number alone does not stabilize a copied object: DEL can
/// detach its reader and another thread can close the number.
struct Table {
    objs: [Obj; MAX_OBJ],
    pins: [u32; MAX_OBJ],
    loans: [EventLoans; MAX_OBJ],
}

const _: () = assert!(core::mem::size_of::<Table>() <= 40 * MAX_OBJ);

impl Table {
    /// An independently owned enrollment number is only needed while a
    /// registration or inherited view still uses it. The public object
    /// can outlive the last DEL. A later ADD can retain it again.
    fn take_unused_reader(&mut self, index: usize) -> i32 {
        let obj = &mut self.objs[index];
        if abi::poll_arm::companion_v1(obj.rr as u64)
            && self.loans[index].reader_idle(obj.refs, self.pins[index])
        {
            core::mem::replace(&mut obj.rr, -1)
        } else {
            -1
        }
    }

    fn take_idle(&mut self, index: usize) -> Option<Obj> {
        if self.loans[index].idle(self.objs[index].refs, self.pins[index]) {
            Some(core::mem::replace(&mut self.objs[index], NO_OBJECT))
        } else {
            None
        }
    }
}

/// Even a table slot held only by a child owns a mapped, nonzero page.
/// Its parent's hidden numbers may still have to move.
fn is_free(o: &Obj) -> bool {
    o.shared == 0
}

/// Object index per number (`NO_OBJ` when the number is not the libOS's).
/// Close-on-exec is the Kernel's flag on the number (read at exec). Zero
/// until `start_tables` (the image's statics start zeroed, see `mod.rs`).
static OBJ_OF: [AtomicU16; MAX_NUMBER] = [const { AtomicU16::new(0) }; MAX_NUMBER];
/// Owned numbers; zero means every call goes straight to the Kernel.
static OWNED: AtomicU32 = AtomicU32::new(0);
/// Zero is empty in the extension. Other values are object index + 1.
static HIGH: super::numbers::Numbers = super::numbers::Numbers::new();

pub(super) fn reserve(n: u64) -> bool {
    (n as usize) < MAX_NUMBER || HIGH.reserve(n)
}

fn high_index(value: u32) -> Option<u16> {
    let i = value.checked_sub(1)?;
    (i < MAX_OBJ as u32).then_some(i as u16)
}

/// The caller reserved the extension before acquiring the object lock.
/// A missing page can never turn a high index into a low one.
fn exchange(n: u64, index: u16) -> u16 {
    if let Some(slot) = OBJ_OF.get(n as usize) {
        return slot.swap(index, Ordering::AcqRel);
    }
    let value = if index == NO_OBJ {
        0
    } else {
        u32::from(index) + 1
    };
    let Some(slot) = HIGH.slot(n) else {
        debug_assert_eq!(value, 0);
        return NO_OBJ;
    };
    high_index(slot.swap(value, Ordering::AcqRel)).unwrap_or(NO_OBJ)
}

pub(super) fn each_number(
    view: Option<ChildView>,
    high: &super::numbers::Numbers,
    mut visit: impl FnMut(u64),
) {
    for n in 0..MAX_NUMBER as u64 {
        visit(n);
    }
    if let Some(child) = view {
        child.each_high(visit);
    } else {
        high.each(MAX_NUMBER as u64, u64::MAX, |n, slot| {
            if slot.load(Ordering::Acquire) != 0 {
                visit(n);
            }
        });
    }
}
/// The libOS's own numbers the application does not know about: each
/// object's `W`, `M` and handle, every number of a spare, the pages of
/// epoll sets and of SEQPACKET pairs (and their spares' sockets). The
/// application may close or replace numbers it believes unused (a child
/// closing superfluous descriptors, dup2 onto a fixed number); those calls
/// must not take these.
static HIDDEN: Hidden = Hidden::new();
static HIDDEN_COUNT: AtomicU32 = AtomicU32::new(0);
/// Hidden numbers are moved here, away from the low numbers programs set up.
const HIDDEN_FIRST: u64 = 768;
/// Set once a Linux syscall filter is (being) installed.
static FILTERED: AtomicU32 = AtomicU32::new(0);
static LOCK: AtomicU32 = AtomicU32::new(0);
static TABLE: Global<Table> = Global::new(Table {
    objs: [UNSET_OBJECT; MAX_OBJ],
    pins: [0; MAX_OBJ],
    loans: [EventLoans::EMPTY; MAX_OBJ],
});

/// An object slot before `start_tables` (all zero).
const UNSET_OBJECT: Obj = Obj {
    refs: 0,
    shared: 0,
    w: 0,
    m: 0,
    key: 0,
    rr: 0,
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

/// An exec that ends the other threads holds the objects meanwhile.
pub(super) fn hold() {
    lock();
}

pub(super) fn free() {
    unlock();
}

fn shared(address: u64) -> &'static Shared {
    // SAFETY: a mapped, initialized shared page of a live object.
    unsafe { &*(address as *const Shared) }
}

fn is_error(ret: i64) -> bool {
    (-4095..0).contains(&ret)
}

fn hidden(fd: u64) -> bool {
    abi::poll_arm::companion_v1(fd) || (HIDDEN_COUNT.load(Ordering::Acquire) != 0 && HIDDEN.has(fd))
}

/// Whether `fd` is one of the libOS's own numbers (read-only use).
pub(super) fn is_hidden(fd: u64) -> bool {
    match super::clone::child() {
        Some(view) => view.hidden(fd),
        None => hidden(fd),
    }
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

/// SCM_RIGHTS delivers W and M as ordinary numbers, even when the small
/// table is full. Keep one bit per number, allocating pages only where a
/// high end actually lives. Native companions have their own table range.
struct Hidden {
    low: Marks,
    high: super::numbers::Numbers,
}

impl Hidden {
    const fn new() -> Self {
        Self {
            low: Marks::new(),
            high: super::numbers::Numbers::new(),
        }
    }

    /// Reserve before publishing or moving an end. Never map inside LOCK.
    fn reserve(&self, n: u64) -> bool {
        n < MAX_NUMBER as u64
            || abi::poll_arm::companion_v1(n)
            || (n < linux_libos::linux_values::NOFILE_LIMIT && self.high.reserve(n / 32))
    }

    fn has(&self, n: u64) -> bool {
        if n < MAX_NUMBER as u64 {
            self.low.has(n)
        } else {
            self.high.get(n / 32) & (1 << (n % 32)) != 0
        }
    }

    fn set(&self, n: u64) -> bool {
        if n < MAX_NUMBER as u64 {
            return self.low.set(n);
        }
        let bit = 1 << (n % 32);
        self.high
            .slot(n / 32)
            .is_some_and(|slot| slot.fetch_or(bit, Ordering::AcqRel) & bit == 0)
    }

    fn clear(&self, n: u64) -> bool {
        if n < MAX_NUMBER as u64 {
            return self.low.clear(n);
        }
        let bit = 1 << (n % 32);
        self.high
            .slot(n / 32)
            .is_some_and(|slot| slot.fetch_and(!bit, Ordering::AcqRel) & bit != 0)
    }

    fn each_high(&self, first: u64, last: u64, mut visit: impl FnMut(u64)) {
        let first = first.max(MAX_NUMBER as u64);
        let last = last.min(linux_libos::linux_values::NOFILE_LIMIT - 1);
        if first > last {
            return;
        }
        self.high.each(first / 32, last / 32, |word, slot| {
            let mut bits = slot.load(Ordering::Acquire);
            while bits != 0 {
                let n = word * 32 + u64::from(bits.trailing_zeros());
                bits &= bits - 1;
                if (first..=last).contains(&n) {
                    visit(n);
                }
            }
        });
    }
}

fn current_hidden() -> &'static Hidden {
    super::clone::child().map_or(&HIDDEN, |view| &view.events().hidden)
}

/// Move a libOS-only number to the hidden range (close-on-exec) and mark it.
/// When the move is refused the number stays where it is, still marked.
pub(super) fn hide(fd: i32) -> i32 {
    let fd = move_end(fd);
    mark_hidden(fd);
    fd
}

/// Relocation is local to the calling descriptor table. Each owner
/// publishes the resulting number in its own hidden map.
fn move_end(fd: i32) -> i32 {
    let moved = svc6(NR_FCNTL, fd as u64, F_DUPFD_CLOEXEC, HIDDEN_FIRST, 0, 0, 0);
    if !is_error(moved) && (moved as usize) < MAX_NUMBER {
        svc6(NR_CLOSE, fd as u64, 0, 0, 0, 0, 0);
        moved as i32
    } else {
        if !is_error(moved) {
            svc6(NR_CLOSE, moved as u64, 0, 0, 0, 0, 0);
        }
        fd
    }
}

/// Private to one shared-address-space child. No parent pointer or index
/// in a subsequently reusable table is dereferenced by the child. The
/// snapshot itself lives in the per-child view mapping, not the image.
pub(super) struct ChildEvents {
    numbers: EventNumbers<MAX_NUMBER>,
    high: super::numbers::Numbers,
    devices: super::numbers::Numbers,
    slots: [EventSlot; MAX_OBJ],
    /// Counts only the child's SCM_RIGHTS aliases. An inherited entry
    /// holds a loan instead and always has zero here.
    received: super::numbers::Numbers,
    hidden: Hidden,
    active: AtomicU32,
}

const _: () = assert!(super::clone::VFORKS <= EventLoans::CHILDREN);
const _: () = assert!(MAX_OBJ < NO_OBJ as usize);
const _: () = assert!(MAX_OBJ <= linux_libos::child_view::DEVICE_TAG as usize);

impl ChildEvents {
    /// Issuer owns the BUSY entry. Take the table lock only for the copy,
    /// never over the clone, the child's run, a wait or a page release.
    pub(super) fn capture(&self, entry: usize) -> bool {
        if !self.high.cover(&HIGH)
            || !self.devices.cover(&super::random::HIGH)
            || !self.hidden.high.cover(&HIDDEN.high)
        {
            return false;
        }
        let bit = 1u32 << entry;
        lock();
        for (dest, src) in self.hidden.low.0.iter().zip(&HIDDEN.low.0) {
            dest.store(src.load(Ordering::Acquire), Ordering::Relaxed);
        }
        // A surviving epoll set can retain a handle with no public number.
        let active = any_owned() || super::epoll::any();
        // Always replace all entries. A view from a previous child may
        // contain device words even when this issuer owns no events.
        if !self.high.capture(&HIGH)
            || !self.devices.capture(&super::random::HIGH)
            || !self.hidden.high.capture(&HIDDEN.high)
        {
            unlock();
            return false;
        }
        self.numbers.capture(&OBJ_OF);
        super::random::capture_devices(&self.numbers);
        if active {
            // SAFETY: under LOCK. A loan prevents both slot reuse and
            // unmapping of the counter even after the last public close.
            let (objs, pins, loans) = unsafe {
                let p = TABLE.get();
                (&(*p).objs, &(*p).pins, &mut (*p).loans)
            };
            for (i, (dest, obj)) in self.slots.iter().zip(objs).enumerate() {
                dest.set((obj.refs != 0 || pins[i] != 0).then(|| {
                    loans[i].retain(bit);
                    Event {
                        page: obj.shared,
                        writer: obj.w,
                        memory: obj.m,
                        handle: obj.rr,
                    }
                }));
            }
        }
        self.active.store(u32::from(active), Ordering::Release);
        unlock();
        true
    }

    /// Child-only alias pages cover both snapshot kinds, so closing an
    /// inherited high number will never need to allocate memory.
    pub(super) fn prepare_aliases(&self, extended: &super::numbers::Numbers) -> bool {
        extended.cover(&self.high) && extended.cover(&self.devices)
    }

    pub(super) fn device(&self, source: ChildSource) -> Option<u32> {
        let n = match source {
            ChildSource::Device(word) => return Some(word),
            ChildSource::Received(_) => return None,
            ChildSource::Inherited(n) => n,
        };
        if (n as usize) < MAX_NUMBER {
            self.numbers.device(n)
        } else {
            let word = self.devices.get(n);
            (word != 0 && self.high.get(n) == 0).then_some(word)
        }
    }

    pub(super) fn check_devices(&self, mut class: impl FnMut(u64) -> Option<u16>) {
        self.numbers.check_devices(&mut class);
        self.devices.each(MAX_NUMBER as u64, u64::MAX, |n, slot| {
            if slot.load(Ordering::Acquire) != 0 && !linux_libos::clone::inherited_device(class(n))
            {
                slot.store(0, Ordering::Release);
            }
        });
    }

    pub(super) fn active(&self) -> bool {
        self.active.load(Ordering::Acquire) != 0
    }

    pub(super) fn hidden(&self, fd: u64) -> bool {
        abi::poll_arm::companion_v1(fd) || self.hidden.has(fd)
    }

    fn slot(&self, index: u16) -> Option<Obj> {
        if !self.active() {
            return None;
        }
        let event = self.slots.get(index as usize)?.get()?;
        Some(Obj {
            shared: event.page,
            w: event.writer,
            m: event.memory,
            rr: event.handle,
            ..NO_OBJECT
        })
    }

    /// A child resolves epoll identities in its own view. The page is
    /// retained by its issuer until this child exits or completes exec.
    fn observed(&self, index: u16) -> Option<Obj> {
        let mut obj = self.slot(index)?;
        obj.key = shared(obj.shared).key.load(Ordering::Acquire);
        Some(obj)
    }

    pub(super) fn object(&self, source: ChildSource) -> Option<Obj> {
        let index = match source {
            ChildSource::Device(_) => return None,
            ChildSource::Received(i) => i,
            ChildSource::Inherited(n) if (n as usize) < MAX_NUMBER => self.numbers.index(n)?,
            ChildSource::Inherited(n) => high_index(self.high.get(n))?,
        };
        self.slot(index)
    }

    /// One child owns this view. Its descriptor table supplies the
    /// actual reader, writer and memory numbers, including after dup3.
    /// Do not acquire an issuer loan or publish in its number tables.
    fn adopt(&self, view: ChildView, r: i32, w: i32, m: i32, page: u64) -> bool {
        if !self.active() {
            // An inactive snapshot can still contain the previous
            // occupant's stale slots. None has a loan in this child.
            for slot in &self.slots {
                slot.set(None);
            }
        }
        let Some(i) = self.slots.iter().position(|s| s.get().is_none()) else {
            return false;
        };
        if !self.received.reserve(i as u64)
            || !view.received(r as u64, ChildSource::Received(i as u16))
        {
            return false;
        }
        // All fallible reservations are complete. The checked group
        // has either two native companions or two ordinary numbers.
        let hide = |fd: i32| {
            if abi::poll_arm::companion_v1(fd as u64) {
                return fd;
            }
            let fd = move_end(fd);
            self.hidden.set(fd as u64);
            if (fd as usize) < MAX_NUMBER {
                view.preserve_hidden(fd as u64);
            } else {
                view.forget(fd as u64);
            }
            fd
        };
        self.slots[i].set(Some(Event {
            page,
            writer: hide(w),
            memory: hide(m),
            handle: -1,
        }));
        self.active.store(1, Ordering::Release);
        true
    }

    pub(super) fn retain_received(&self, index: u16) {
        // The page was reserved before publishing the first alias.
        if let Some(slot) = self.received.slot(u64::from(index)) {
            slot.fetch_add(1, Ordering::AcqRel);
        }
    }

    pub(super) fn drop_received(&self, index: u16) {
        let Some(count) = self.received.slot(u64::from(index)) else {
            return;
        };
        if count.fetch_sub(1, Ordering::AcqRel) == 1
            && let Some(event) = self.slots[index as usize].get()
        {
            self.slots[index as usize].set(None);
            super::memory::own_unmap(event.page, PAGE);
            for fd in [event.writer, event.memory] {
                self.hidden.clear(fd as u64);
                svc6(NR_CLOSE, fd as u64, 0, 0, 0, 0, 0);
            }
        }
    }

    /// The child exited or replaced its image. The issuer shares these
    /// mappings, never the child's descriptor table. Its own numbers at
    /// the same positions must not be closed or unmarked.
    pub(super) fn unmap_received(&self) {
        self.received.each(0, MAX_OBJ as u64 - 1, |i, count| {
            if count.swap(0, Ordering::AcqRel) != 0
                && let Some(event) = self.slots[i as usize].get()
            {
                self.slots[i as usize].set(None);
                super::memory::own_unmap(event.page, PAGE);
            }
        });
    }

    /// A child moves its own ends without changing its parent's table.
    pub(super) fn dup3(&self, view: ChildView, old: u64, new: u64, flags: u64) -> i64 {
        if !self.active() || !self.slots.iter().any(|s| s.contains(new as i32)) {
            return svc6(NR_DUP3, old, new, flags, 0, 0, 0);
        }
        replace_hidden(old, new, flags, |n, moved| {
            for slot in &self.slots {
                slot.relocated(n, moved);
            }
            self.hidden.clear(n as u64);
            self.hidden.set(moved as u64);
            if (moved as usize) < MAX_NUMBER {
                view.preserve_hidden(moved as u64);
            } else {
                // The child's lost bitmap covers only the dense range.
                // Its private high marks themselves track moves and reuse.
                view.forget(moved as u64);
            }
        })
    }
}

/// Only event objects use the wide handoff format for their internal
/// numbers. Other owners keep their previous dense-only placement.
fn event_end(n: i32) -> bool {
    if let Some(view) = super::clone::child() {
        return view.events().active() && view.events().slots.iter().any(|s| s.contains(n));
    }
    lock();
    // SAFETY: under LOCK, no reference escapes the iteration.
    let objects = unsafe { &(*TABLE.get()).objs };
    let found = objects
        .iter()
        .any(|o| !is_free(o) && [o.w, o.m, o.rr].contains(&n));
    unlock();
    found
}

/// Preserve a hidden end before dup3, but change its owner only on
/// success. A failed replacement must not leave a new hidden descriptor.
fn replace_hidden(old: u64, new: u64, flags: u64, commit: impl FnOnce(i32, i32)) -> i64 {
    let replace = || svc6(NR_DUP3, old, new, flags, 0, 0, 0);
    if old == new || flags & !O_CLOEXEC != 0 {
        return replace();
    }
    let moved = svc6(NR_FCNTL, new, F_DUPFD_CLOEXEC, HIDDEN_FIRST, 0, 0, 0);
    if is_error(moved) {
        return moved;
    }
    // F_DUPFD may just have filled a hole at the requested source.
    let result = if moved as u64 == old {
        -EBADF
    } else if moved as usize >= MAX_NUMBER && !event_end(new as i32) {
        -EMFILE
    } else if !current_hidden().reserve(moved as u64) {
        -ENOMEM
    } else {
        replace()
    };
    if is_error(result) {
        svc6(NR_CLOSE, moved as u64, 0, 0, 0, 0, 0);
    } else {
        commit(new as i32, moved as i32);
    }
    result
}

/// A clone error and a parent resumed after child exit or exec release the
/// same loans. Each last holder retires exactly one object under LOCK and
/// releases the parent's current hidden descriptors outside it.
pub(super) fn release_loans(mask: u32) {
    let mut i = 0;
    while i < MAX_OBJ {
        let mut last = None;
        let mut reader = -1;
        lock();
        // SAFETY: under LOCK.
        let table = unsafe { &mut *TABLE.get() };
        while i < MAX_OBJ {
            let index = i;
            i += 1;
            let loan = &mut table.loans[index];
            let released = if mask == u32::MAX {
                loan.after_fork()
            } else {
                loan.release(mask)
            };
            if released {
                last = table.take_idle(index);
                reader = table.take_unused_reader(index);
                if last.is_some() || reader >= 0 {
                    break;
                }
            }
        }
        unlock();
        if let Some(obj) = last {
            release_obj(obj);
        }
        close_reader(reader);
    }
}

/// The private fork inherited no other issuer. No member of the old
/// address space can finish a loan or unlock this copy of the table.
pub(super) fn after_fork() {
    LOCK.store(0, Ordering::Release);
    release_loans(u32::MAX);
}

fn relocated(n: i32, moved: i32) {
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

/// Presence only. Never return a parent's unprotected page to a caller.
pub(super) fn object_at(fd: u64) -> Option<()> {
    match super::clone::child() {
        Some(view) => view.event(fd).map(|_| ()),
        None => index_of(fd).map(|_| ()),
    }
}

/// What the link of an object's number names after `anon_inode:`.
pub(super) fn link_at(fd: u64) -> Option<&'static [u8]> {
    let name = |obj: Obj| -> &'static [u8] {
        let page = shared(obj.shared);
        if page.is(FLAG_TIMER) {
            b"[timerfd]"
        } else if page.is(FLAG_SIGNALFD) {
            b"[signalfd]"
        } else {
            b"[eventfd]"
        }
    };
    match super::clone::child() {
        Some(view) => view.event(fd).map(name),
        None => object(fd).map(|held| name(held.obj)),
    }
}

/// A routing hint only. Revalidate it under LOCK before taking a loan.
pub(super) fn index_of(fd: u64) -> Option<u16> {
    if OWNED.load(Ordering::Acquire) == 0 {
        return None;
    }
    let index = match OBJ_OF.get(fd as usize) {
        Some(slot) => slot.load(Ordering::Acquire),
        None => high_index(HIGH.get(fd))?,
    };
    ((index as usize) < MAX_OBJ).then_some(index)
}

/// Holds the slot, mapping, and any retained reader until the operation
/// finishes. This is local accounting only: a weak reader remains weak.
/// The public number may be closed and reused while an operation sleeps.
struct ObjectUse {
    index: u16,
    obj: Obj,
}

impl Drop for ObjectUse {
    fn drop(&mut self) {
        finish(self.index, false);
    }
}

fn acquire(index: u16, fd: Option<u64>) -> Option<ObjectUse> {
    let i = index as usize;
    if i >= MAX_OBJ {
        return None;
    }
    lock();
    // SAFETY: under LOCK. No reference to the mutable table escapes.
    let table = unsafe { &mut *TABLE.get() };
    let obj = table.objs[i];
    let valid = match fd {
        Some(n) => obj.refs != 0 && index_of(n) == Some(index),
        None => obj.refs != 0 || obj.rr >= 0,
    };
    let held = valid && table.loans[i].begin_use();
    unlock();
    if held {
        Some(ObjectUse { index, obj })
    } else {
        None
    }
}

fn object(fd: u64) -> Option<ObjectUse> {
    acquire(index_of(fd)?, Some(fd))
}

/// Keep each distinct ppoll object in its original slot through the
/// final revents copy, including between a wake and the next enrollment.
/// This is independent of the much shorter announcement to writers.
pub(super) struct PollObjects([u64; MAX_OBJ.div_ceil(64)]);

impl PollObjects {
    pub(super) const fn new() -> Self {
        Self([0; MAX_OBJ.div_ceil(64)])
    }

    pub(super) fn retain(&mut self, index: u16, fd: u64) -> bool {
        let i = index as usize;
        let word = &mut self.0[i / 64];
        let bit = 1 << (i % 64);
        if *word & bit == 0 {
            let Some(held) = acquire(index, Some(fd)) else {
                return false;
            };
            *word |= bit;
            // Drop consumes exactly one operation per set bit.
            core::mem::forget(held);
        }
        true
    }
}

impl Drop for PollObjects {
    fn drop(&mut self) {
        for (i, &word) in self.0.iter().enumerate() {
            let mut bits = word;
            while bits != 0 {
                finish((64 * i + bits.trailing_zeros() as usize) as u16, false);
                bits &= bits - 1;
            }
        }
    }
}

/// Whether the call is the libOS's; the dispatcher passes the rest on.
/// `c` is close_range's flags (the other calls do not look at it).
pub(super) fn owns(nr: u64, a: u64, c: u64) -> bool {
    match nr {
        // Under a Linux syscall filter new objects come only from the pool
        // built before it: the filter judged eventfd2, not memfd_create.
        NR_EVENTFD2 => true,
        NR_READ | NR_WRITE | NR_DUP | NR_FCNTL => index_of(a).is_some(),
        NR_CLOSE => index_of(a).is_some() || hidden(a),
        NR_CLOSE_RANGE => c & CLOSE_RANGE_CLOEXEC == 0,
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
        NR_FCNTL => fcntl(a, b, c),
        NR_CLOSE_RANGE => close_range(a, b, c),
        _ => -EINVAL,
    }
}

/// Map a new object's page and publish `r` for it.
fn adopt(r: i32, w: i32, m: i32, page: u64) -> bool {
    if r < 0 || !reserve(r as u64) {
        return false;
    }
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
    };
    exchange(r as u64, index as u16);
    OWNED.fetch_add(1, Ordering::AcqRel);
    unlock();
    true
}

/// A sharer's last close can leave local pins without a local close
/// notification. Reap them before reporting exhaustion on create or recv.
fn publish(r: i32, w: i32, m: i32, page: u64) -> bool {
    if adopt(r, w, m, page) {
        return true;
    }
    let _ = super::epoll::collect(None);
    adopt(r, w, m, page)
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

/// A bounded native group avoids exposing two private resources as
/// application descriptor numbers. Restricted callers keep the existing
/// individually judged construction path and pre-filter pool.
fn parts_for_build(spare: bool) -> Result<(i32, i32, Option<i32>), i64> {
    if !spare && !filtered() && !super::ids::restricted() {
        let mut group = [-1i32; 3];
        let result = svc6(
            NR_BELL,
            abi::poll_arm::OP_BELL_STORAGE_V1,
            (&raw mut group) as u64,
            0,
            0,
            0,
            0,
        );
        if result == 0 {
            let [r, w, m] = group;
            return Ok((r, w, Some(m)));
        }
        if result != -(abi::errno::EOPNOTSUPP as i64) {
            return Err(result);
        }
    }
    let [r, w] = bell_pair()?;
    Ok((r, w, None))
}

fn build(spare: bool) -> Result<Spare, i64> {
    let (r, w, storage) = parts_for_build(spare)?;
    let fail = |m: i64, errno: i64| {
        svc6(NR_CLOSE, r as u64, 0, 0, 0, 0, 0);
        svc6(NR_CLOSE, w as u64, 0, 0, 0, 0, 0);
        if m >= 0 {
            svc6(NR_CLOSE, m as u64, 0, 0, 0, 0, 0);
        }
        Err(if is_error(errno) { errno } else { -ENOMEM })
    };
    if !reserve(r as u64) || (spare && !HIDDEN.reserve(r as u64)) || !HIDDEN.reserve(w as u64) {
        return fail(storage.map_or(-1, i64::from), -ENOMEM);
    }
    static NAME: [u8; 13] = *b"kgos-eventfd\0";
    let m = storage.map_or_else(
        || {
            svc6(
                NR_MEMFD_CREATE,
                (&raw const NAME) as u64,
                MFD_CLOEXEC,
                0,
                0,
                0,
                0,
            )
        },
        i64::from,
    );
    if is_error(m) {
        return fail(-1, m);
    }
    if !HIDDEN.reserve(m as u64) {
        return fail(m, -ENOMEM);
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
        w: if storage.is_some() { w } else { hide(w) },
        m: storage.unwrap_or_else(|| hide(m as i32)),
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
        Some(held) => {
            let page = shared(held.obj.shared);
            if page.flags.load(Ordering::Acquire) & FLAG_SIGNALFD == 0 {
                return -EINVAL;
            }
            page.counter.store(set, Ordering::Release);
            fd as i64
        }
        None if is_error(svc6(NR_FCNTL, fd, F_GETFD, 0, 0, 0, 0)) => -EBADF,
        None => -EINVAL,
    }
}

/// timerfd_create(clock, flags): an object whose readiness is its schedule.
pub(super) fn timer(clock: u64, flags: u64) -> i64 {
    if flags & !(O_NONBLOCK | O_CLOEXEC) != 0 {
        return -EINVAL;
    }
    let mut flag_bits = FLAG_TIMER;
    match timer_object::clock_kind(clock) {
        Ok(true) => flag_bits |= FLAG_WALL,
        Ok(false) => {}
        Err(errno) => return errno,
    }
    if flags & O_NONBLOCK != 0 {
        flag_bits |= FLAG_NONBLOCK;
    }
    create_object(0, flag_bits, flags & O_CLOEXEC != 0)
}

/// timerfd_settime(fd, flags, new, old) and timerfd_gettime(fd, out).
pub(super) fn timer_call(nr: u64, fd: u64, b: u64, c: u64, d: u64) -> i64 {
    if nr == timer_object::NR_TIMERFD_GETTIME {
        return match timer_page(fd) {
            Ok(held) => {
                let schedule = shared(held.obj.shared).schedule();
                super::procself::copy_out(b, &schedule.spec(time_of(schedule.wall)))
            }
            Err(errno) => errno,
        };
    }
    let mut spec = [0; timer_object::SPEC_BYTES];
    let copied = super::procself::copy_in(c, &mut spec);
    if copied != 0 {
        return copied;
    }
    let absolute = b & timer_object::ABSOLUTE != 0;
    let asked = timer_object::asked(&spec);
    let Some([interval, initial]) = asked
        .filter(|_| b as u32 as u64 & !(timer_object::ABSOLUTE | timer_object::CANCEL_ON_SET) == 0)
    else {
        return -EINVAL;
    };
    let held = match timer_page(fd) {
        Ok(held) => held,
        Err(errno) => return errno,
    };
    let page = shared(held.obj.shared);
    // Only an absolute time is one of the wall clock. A relative one is a
    // distance, which no clock setting may stretch.
    let wall = absolute && page.is(FLAG_WALL);
    let next = Schedule::new(time_of(wall), initial, interval, absolute, wall);
    let old = Schedule::of(page.timer.swap(next.word(), Ordering::AcqRel));
    let reported = old.spec(time_of(old.wall));
    // The new schedule is a new readiness, and moves every waiter's end.
    page.wseq.fetch_add(1, Ordering::AcqRel);
    fence(Ordering::SeqCst);
    if page.sleepers.load(Ordering::Acquire) != 0 {
        ring(held.obj.w, page);
    }
    if d == 0 {
        0
    } else {
        super::procself::copy_out(d, &reported)
    }
}

/// The timer `fd` names, or its errno.
fn timer_page(fd: u64) -> Result<ObjectUse, i64> {
    let fd = u64::from(fd as u32);
    match object(fd) {
        Some(held) if shared(held.obj.shared).is(FLAG_TIMER) => Ok(held),
        Some(_) => Err(-EINVAL),
        None if is_error(svc6(NR_FCNTL, fd, F_GETFD, 0, 0, 0, 0)) => Err(-EBADF),
        None => Err(-EINVAL),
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
    page.timer.store(0, Ordering::Relaxed);
    page.counter.store(counter, Ordering::Release);
    if !publish(spare.r, spare.w, spare.m, spare.page) {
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
    if page.readable() && page.sleepers.load(Ordering::Acquire) != 0 {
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
        Some(held) => write_obj(held.obj, buf, count),
        None => -EBADF,
    }
}

/// write on object `obj` (rung through its `W`; a vfork child that replaced
/// that number rings nothing: the Kernel refuses a ring of another kind).
pub(super) fn write_obj(obj: Obj, buf: u64, count: u64) -> i64 {
    let page = shared(obj.shared);
    if count < 8 || page.is(FLAG_SIGNALFD | FLAG_TIMER) {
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
    let Some(held) = object(fd) else {
        return -EBADF;
    };
    read_from(fd, held.obj, Some(&held), buf, count)
}

/// A vfork child already owns a separate table and a retained view.
pub(super) fn read_obj(fd: u64, obj: Obj, buf: u64, count: u64) -> i64 {
    read_from(fd, obj, None, buf, count)
}

fn read_from(fd: u64, obj: Obj, held: Option<&ObjectUse>, buf: u64, count: u64) -> i64 {
    let page = shared(obj.shared);
    if page.flags.load(Ordering::Acquire) & FLAG_SIGNALFD != 0 {
        return read_signals(page, buf, count);
    }
    if count < 8 {
        return -EINVAL;
    }
    // A ready counter needs no descriptor operation. On first ack or
    // wait bind a native reader to this exact bell pair. When a private
    // reader is unavailable, check the public routing again on each use.
    let mut private = obj.rr;
    let mut reader = || -> Result<i32, i64> {
        let Some(held) = held else {
            return Ok(fd as i32);
        };
        if private >= 0 {
            return Ok(private);
        }
        let n = retain_reader(held, fd, false)?;
        if n as u64 != fd {
            private = n;
        }
        Ok(n)
    };
    let mut tries = 0;
    loop {
        match page.take() {
            Err(()) => back_off(&mut tries),
            Ok(Some(value)) => {
                page.rseq.fetch_add(1, Ordering::AcqRel);
                if !page.readable() && page.rung.load(Ordering::Acquire) != 0 {
                    // The counter has already been consumed. If the source
                    // went away, leave the stale ring for its next reader.
                    if let Ok(r) = reader() {
                        settle(r as u64, obj.w, page);
                    }
                }
                // SAFETY: the caller's buffer of at least 8 bytes.
                unsafe { (buf as *mut u64).write_unaligned(value) };
                return 8;
            }
            Ok(None) => {
                if page.flags.load(Ordering::Acquire) & FLAG_NONBLOCK != 0 {
                    return -EAGAIN;
                }
                // Block: a stale ring would end a judged wait at once.
                let r = match reader() {
                    Ok(n) => n,
                    Err(errno) => return errno,
                };
                if page.rung.load(Ordering::Acquire) != 0 {
                    settle(r as u64, obj.w, page);
                }
                announce(page);
                // Before the look that decides to wait, so none is missed.
                let due = page.due();
                if page.readable() {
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
                        fd: r,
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
                            if !page.readable() {
                                super::arm::wait(due);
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

/// Detach a public number. Return an idle object for local release and
/// the identity to check after the last local number leaves the Kernel.
fn unpublish(fd: u64) -> (Option<Obj>, Option<u64>) {
    lock();
    let index = exchange(fd, NO_OBJ);
    let mut last = None;
    let mut check = None;
    if index != NO_OBJ {
        OWNED.fetch_sub(1, Ordering::AcqRel);
        // SAFETY: under LOCK.
        let table = unsafe { &mut *TABLE.get() };
        let i = index as usize;
        table.objs[i].refs -= 1;
        // A received alias in another slot can own this key's observer.
        if table.objs[i].refs == 0 && super::epoll::any() {
            check = Some(table.objs[i].key);
        }
        last = table.take_idle(i);
    }
    unlock();
    (last, check)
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

/// Forget a number already closed or replaced at the Kernel.
fn forget(fd: u64) {
    let (last, check) = unpublish(fd);
    if let Some(obj) = last {
        release_obj(obj);
    }
    if let Some(key) = check {
        let _ = super::epoll::collect(Some(key));
    }
}

/// Another process may be the only one to have called ADD. Enroll while
/// this public number can still prove which description is going away.
fn before_close(fd: u64) {
    if super::epoll::any()
        && let Some(held) = object(fd)
    {
        let _ = super::epoll::collect(Some(held.obj.key));
    }
}

fn close(fd: u64) -> i64 {
    before_close(fd);
    // Unpublish first: once the Kernel frees the number another thread may get it.
    // A closed object is never reused for a later eventfd2: another process
    // may still hold it (fork, SCM_RIGHTS), and its state is shared.
    let (last, check) = unpublish(fd);
    let ret = svc6(NR_CLOSE, fd, 0, 0, 0, 0, 0);
    if let Some(obj) = last {
        release_obj(obj);
    }
    if ret == 0
        && let Some(key) = check
    {
        let _ = super::epoll::collect(Some(key));
    }
    ret
}

/// Record `new` (the Kernel's duplicate of `fd`) as another number of the same object.
fn duplicate(fd: u64, new: i64) -> i64 {
    if is_error(new) {
        return new;
    }
    let Some(held) = object(fd) else {
        return new;
    };
    let index = held.index;
    if !reserve(new as u64) {
        svc6(NR_CLOSE, new as u64, 0, 0, 0, 0, 0);
        return -ENOMEM;
    }
    if index_of(new as u64).is_some() {
        forget(new as u64); // dup3 onto a libOS number replaced it
    }
    super::epoll::forget_number(new as u64);
    lock();
    // SAFETY: under LOCK.
    unsafe { (*TABLE.get()).objs[index as usize].refs += 1 };
    exchange(new as u64, index);
    OWNED.fetch_add(1, Ordering::AcqRel);
    unlock();
    new
}

/// Preserve a hidden end before committing a parent-table replacement.
pub(super) fn replace_number(old: u64, new: u64, flags: u64) -> i64 {
    if old != new
        && flags & !O_CLOEXEC == 0
        && index_of(new).is_some()
        && !is_error(svc6(NR_FCNTL, old, F_GETFD, 0, 0, 0, 0))
    {
        // A fallback duplicate must never fill an absent source number.
        before_close(new);
    }
    if hidden(new) {
        replace_hidden(old, new, flags, relocated)
    } else {
        svc6(NR_DUP3, old, new, flags, 0, 0, 0)
    }
}

/// The target now refers to the source's description. Only a tracked
/// destination can hold a previous event object or epoll set.
pub(super) fn replaced(old: u64, new: u64) {
    if index_of(old).is_some() {
        duplicate(old, new as i64);
    } else {
        if index_of(new).is_some() {
            forget(new);
        }
        super::epoll::forget_number(new);
        super::epoll::copy_number(old, new);
    }
}

fn fcntl(fd: u64, cmd: u64, arg: u64) -> i64 {
    let Some(held) = object(fd) else {
        return -EBADF;
    };
    match cmd {
        F_DUPFD | F_DUPFD_CLOEXEC => duplicate(fd, svc6(NR_FCNTL, fd, cmd, arg, 0, 0, 0)),
        F_GETFL | F_SETFL => status_flags(held.obj, cmd, arg),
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
    // A single range can remove every public alias at once. Prepare
    // observers before computing the hidden numbers to keep open.
    if any_owned() {
        let _ = super::epoll::collect(None);
    }
    let apply = |start: u64, end: u64| {
        let ret = svc6(NR_CLOSE_RANGE, start, end, flags, 0, 0, 0);
        if ret == 0 {
            super::closed_range(start, end);
            if any_owned() {
                HIGH.each(start.max(MAX_NUMBER as u64), end, |n, slot| {
                    if slot.load(Ordering::Acquire) != 0 {
                        forget(n);
                    }
                });
                for n in start..=end.min(MAX_NUMBER as u64 - 1) {
                    if index_of(n).is_some() {
                        forget(n);
                    }
                }
            }
            super::epoll::forget_range(start, end);
        }
        ret
    };
    if HIDDEN_COUNT.load(Ordering::Acquire) == 0 {
        apply(first, last)
    } else {
        each_visible_range(first, last, hidden, apply)
    }
}

/// close_range at the Kernel for every number in the range except those
/// `keep` names (the libOS's hidden numbers).
pub(super) fn close_range_around(
    first: u64,
    last: u64,
    flags: u64,
    keep_open: impl Fn(u64) -> bool,
) -> i64 {
    each_visible_range(first, last, keep_open, |start, end| {
        svc6(NR_CLOSE_RANGE, start, end, flags, 0, 0, 0)
    })
}

/// Native companions are excluded by the table. Split around any older
/// in-range resources, committing each successfully closed prefix alone.
fn each_visible_range(
    first: u64,
    last: u64,
    keep_open: impl Fn(u64) -> bool,
    mut apply: impl FnMut(u64, u64) -> i64,
) -> i64 {
    let top = last.min(MAX_NUMBER as u64 - 1);
    let mut keep = [0u64; MAX_NUMBER / 64];
    for n in first..=top {
        if keep_open(n) {
            keep[n as usize / 64] |= 1 << (n % 64);
        }
    }
    let mut from = first;
    let mut status = 0;
    let mut skip = |n: u64| {
        if !is_error(status) {
            if n > from {
                status = apply(from, n - 1);
            }
            from = n + 1;
        }
    };
    for (i, mut bits) in keep.into_iter().enumerate() {
        while bits != 0 {
            let hidden = (64 * i) as u64 + u64::from(bits.trailing_zeros());
            bits &= bits - 1;
            skip(hidden);
        }
    }
    current_hidden().each_high(first, last, |n| {
        if keep_open(n) {
            skip(n);
        }
    });
    if is_error(status) {
        return status;
    }
    if from <= last {
        return apply(from, last);
    }
    0
}

/// Whether number `n` stays open across exec (the Kernel's close-on-exec flag).
pub(super) fn survives_exec(n: u64) -> bool {
    let flags = svc6(NR_FCNTL, n, F_GETFD, 0, 0, 0, 0);
    !is_error(flags) && flags as u64 & FD_CLOEXEC == 0
}

/// All fields in the wire prefix have no padding and are initialized.
#[repr(C)]
struct Handoff {
    magic: u64,
    count: u64,
    entries: [Handed; HANDOFF_MAX],
}
const _: () = assert!(core::mem::size_of::<Handoff>() == abi::proc_self::MAX_IMAGE_RECORD_V1);
impl Handoff {
    fn empty() -> Self {
        Self {
            magic: HANDOFF_MAGIC,
            count: 0,
            entries: [Handed {
                r: -1,
                w: -1,
                m: -1,
                pad: 0,
            }; HANDOFF_MAX],
        }
    }
}

fn record_op(operation: u64, address: u64, bytes: u64) -> i64 {
    svc6(
        abi::syscall::SYS_EXO_PROC_SELF_V1 as u64,
        abi::proc_self::OP_IMAGE_RECORD_V1,
        operation,
        address,
        bytes,
        0,
        0,
    )
}

/// Stage only complete survivors from the caller's own table, then keep
/// their hidden ends. A required record that does not fit aborts the swap.
pub(super) fn prepare_exec(view: Option<ChildView>) -> Result<bool, i64> {
    let has_events = view.map_or_else(any_owned, |v| v.events().active());
    // A child may still own the last device after a parent closed it.
    if view.is_none()
        && !has_events
        && !super::random::any()
        && !super::pty::any()
        && !super::epoll::any()
    {
        return Ok(false);
    }
    if view.is_none() {
        super::epoll::collect(None)?;
    }
    let mut record = Handoff::empty();
    let entries = &mut record.entries;
    let mut overflow = false;
    let mut count = 0;
    let lost = |n: i32| view.is_some_and(|v| v.lost(n as u64));
    if has_events {
        each_number(view, &HIGH, |n| {
            let held;
            let event = match view {
                Some(v) => v.event(n),
                None => {
                    held = object(n);
                    held.as_ref().map(|entry| entry.obj)
                }
            };
            let Some(obj) = event else { return };
            if !lost(obj.w) && !lost(obj.m) && survives_exec(n) {
                overflow |= !Handed::note(entries, &mut count, n as i32, obj.w, obj.m);
            }
        });
    }
    // Device words carry classification only. Distinct kernel open
    // descriptions still retain independent offsets and status flags.
    super::random::surviving(view, |n, word| {
        overflow |= !Handed::note(entries, &mut count, n, DEVICE_ENTRY, word as i32);
    });
    // The console's termios and window size (stage STD), when changed: `r`
    // is the word's index, `m` the word.
    super::console::surviving_state(|index, value| {
        if count == HANDOFF_MAX {
            overflow = true;
        } else {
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
        if count == HANDOFF_MAX {
            overflow = true;
        } else {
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
                let handle = match view {
                    Some(v) => v.events().slot(index),
                    None => live(index),
                };
                let Some(obj) = handle.filter(|o| o.rr >= 0) else {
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
        if count == HANDOFF_MAX {
            overflow = true;
        } else {
            entries[count] = entry;
            count += 1;
        }
    });
    if overflow {
        return Err(-(abi::errno::E2BIG as i64));
    }
    if count == 0 {
        return Ok(false);
    }
    record.count = count as u64;
    let ret = record_op(
        abi::proc_self::IMAGE_STAGE_V1,
        (&raw const record) as u64,
        16 + record.count * 16,
    );
    if is_error(ret) {
        return Err(ret);
    }
    let mut failure = None;
    let mut keep = |n: i32| {
        if n >= 0 && failure.is_none() {
            let ret = svc6(NR_FCNTL, n as u64, F_SETFD, 0, 0, 0, 0);
            if is_error(ret) {
                failure = Some(ret);
            }
        }
    };
    for entry in &record.entries[..count] {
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
    if let Some(errno) = failure {
        exec_failed(view);
        return Err(errno);
    }
    Ok(true)
}

/// Restore close-on-exec and discard the proposed record on refusal.
pub(super) fn exec_failed(view: Option<ChildView>) {
    record_op(abi::proc_self::IMAGE_CANCEL_V1, 0, 0);
    let held = |n: i32| !view.is_some_and(|v| v.lost(n as u64));
    let restore = |obj: Obj| {
        for end in [obj.w, obj.m, obj.rr]
            .into_iter()
            .filter(|&n| n >= 0 && held(n))
        {
            svc6(NR_FCNTL, end as u64, F_SETFD, FD_CLOEXEC, 0, 0, 0);
        }
    };
    if let Some(view) = view {
        for index in 0..MAX_OBJ as u16 {
            if let Some(obj) = view.events().slot(index) {
                restore(obj);
            }
        }
    } else {
        for index in 0..MAX_OBJ as u16 {
            if let Some(held) = acquire(index, None) {
                restore(held.obj);
            }
        }
    }
    super::pty::each_hidden(view, |n| {
        svc6(NR_FCNTL, n as u64, F_SETFD, FD_CLOEXEC, 0, 0, 0);
    });
    super::epoll::exec_failed(view);
}

/// Acquire the one record delivered to this image. No descriptor number
/// is reserved, probed or closed. A malformed record is never applied.
pub(super) fn import_handoff() {
    let mut record = Handoff::empty();
    let bytes = record_op(
        abi::proc_self::IMAGE_TAKE_V1,
        (&raw mut record) as u64,
        abi::proc_self::MAX_IMAGE_RECORD_V1 as u64,
    );
    if bytes == 0 {
        return;
    }
    if record.magic != HANDOFF_MAGIC
        || record.count == 0
        || record.count > HANDOFF_MAX as u64
        || bytes != (16 + record.count * 16) as i64
    {
        super::exit_group(126);
    }
    for entry in &record.entries[..record.count as usize] {
        if entry.w == DEVICE_ENTRY || (entry.w >= 0 && entry.pad != HANDLE_ENTRY) {
            let Some(numbers) = entry.numbers() else {
                super::exit_group(126)
            };
            for r in numbers {
                // This happens on the single entry thread, before any
                // application code runs. No alias may occupy two slots.
                if index_of(r as u64).is_some() || super::random::visible(None, r as u64).is_some()
                {
                    super::exit_group(126);
                }
                take_over(Handed {
                    r,
                    pad: 0,
                    ..*entry
                });
            }
        } else {
            take_over(*entry);
        }
    }
    // Only after all surviving sets could adopt their own pins may
    // retirement release an observer shared by several of those sets.
    let _ = super::epoll::collect(None);
    release_unpinned_handles();
}

fn take_over(entry: Handed) {
    if entry.w == DEVICE_ENTRY {
        if !super::random::adopt(i64::from(entry.r), entry.m as u32) {
            super::exit_group(126);
        }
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
        if let Some(w) = entry.pad.checked_sub(1) {
            super::epoll::take_over(entry.r, entry.m, w);
        }
        return;
    }
    let (r, w, m) = (entry.r, entry.w, entry.m);
    let handle = entry.pad == HANDLE_ENTRY;
    if r < 0 || w < 0 || m < 0 {
        return;
    }
    if !HIDDEN.reserve(w as u64)
        || !HIDDEN.reserve(m as u64)
        || (handle && !HIDDEN.reserve(r as u64))
        || (!handle && !reserve(r as u64))
    {
        super::exit_group(126);
    }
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
            exchange(r as u64, index as u16);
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
    };
    unlock();
    true
}

/// Two transferred aliases can have distinct observers for one identity.
/// Release every surplus handle, leaving surviving public numbers intact.
fn release_unpinned_handles() {
    let mut i = 0;
    while i < MAX_OBJ {
        lock();
        // SAFETY: under LOCK. No application thread runs during import.
        let table = unsafe { &mut *TABLE.get() };
        let mut last = None;
        let mut reader = -1;
        while i < MAX_OBJ {
            let index = i;
            i += 1;
            if table.objs[index].rr >= 0 && table.pins[index] == 0 {
                last = table.take_idle(index);
                reader = table.take_unused_reader(index);
                if last.is_some() || reader >= 0 {
                    break;
                }
            }
        }
        unlock();
        if let Some(obj) = last {
            release_obj(obj);
        }
        close_reader(reader);
    }
}

/// The hidden ends of an owned number, to pass it with SCM_RIGHTS.
pub(super) fn hidden_ends(view: Option<ChildView>, fd: u64) -> Option<(i32, i32)> {
    match view {
        Some(child) => child.event(fd).map(|obj| (obj.w, obj.m)),
        None => object(fd).map(|held| (held.obj.w, held.obj.m)),
    }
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

/// Consume a recognized triple, including on failure. The caller may
/// report only the published reader or MSG_CTRUNC, never a raw bell.
pub(super) fn adopt_received(view: Option<ChildView>, r: i32, w: i32, m: i32) -> bool {
    let discard = || {
        for n in [r, w, m].into_iter().filter(|&n| n >= 0) {
            svc6(NR_CLOSE, n as u64, 0, 0, 0, 0, 0);
        }
        false
    };
    let hidden = view.map_or(&HIDDEN, |v| &v.events().hidden);
    if r < 0
        || w < 0
        || m < 0
        || (view.is_none() && !reserve(r as u64))
        || !hidden.reserve(w as u64)
        || !hidden.reserve(m as u64)
    {
        return discard();
    }
    let native = abi::poll_arm::companion_v1(w as u64);
    if native != abi::poll_arm::companion_v1(m as u64) {
        return discard();
    }
    if !native {
        // F_DUPFD_CLOEXEC can fail when the soft bound is full. Both
        // original ends must be safe to keep in place in that case.
        for fd in [w, m] {
            if is_error(svc6(NR_FCNTL, fd as u64, F_SETFD, FD_CLOEXEC, 0, 0, 0)) {
                return discard();
            }
        }
    }
    let page = super::memory::own_map(PAGE, PROT_RW, MAP_SHARED, m as u64, 0);
    if is_error(page) {
        return discard();
    }
    // SAFETY: a mapped page of PAGE bytes.
    if unsafe { (page as *const u64).read() } != SHARED_MAGIC {
        super::memory::own_unmap(page as u64, PAGE);
        return discard();
    }
    if let Some(child) = view {
        if child.events().adopt(child, r, w, m, page as u64) {
            return true;
        }
        super::memory::own_unmap(page as u64, PAGE);
        return discard();
    }
    let (w, m) = if native { (w, m) } else { (hide(w), hide(m)) };
    if !publish(r, w, m, page as u64) {
        // Relocation may have changed both end numbers. Release the
        // actual owners and their marks, together with the reader.
        release(
            Spare {
                r,
                w,
                m,
                page: page as u64,
            },
            -1,
        );
        return false;
    }
    true
}

// ---- For `epoll.rs`: objects by index, their readiness and doorbell. ----

fn live(index: u16) -> Option<Obj> {
    if index as usize >= MAX_OBJ {
        return None;
    }
    if let Some(view) = super::clone::child() {
        return view.events().observed(index);
    }
    lock();
    // SAFETY: copy under LOCK for metadata only. Page access needs a loan.
    let obj = unsafe { (*TABLE.get()).objs[index as usize] };
    unlock();
    (obj.refs != 0 || obj.rr >= 0).then_some(obj)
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
    if let Some(view) = super::clone::child() {
        return (0..MAX_OBJ as u16)
            .find(|&i| view.events().observed(i).is_some_and(|o| o.key == key));
    }
    lock();
    // SAFETY: under LOCK, only the index escapes.
    let table = unsafe { &*TABLE.get() };
    let found = table
        .objs
        .iter()
        .position(|o| o.rr >= 0 && o.key == key)
        .or_else(|| table.objs.iter().position(|o| o.refs != 0 && o.key == key));
    unlock();
    found.map(|i| i as u16)
}

/// A retained reader can remain usable when this process has closed all
/// its numbers: another table or a handle in transit may still own the
/// description. A refused or unsupported query never proves final close.
fn source_live(obj: Obj) -> Option<bool> {
    if obj.refs != 0 {
        return Some(true);
    }
    if !abi::poll_arm::companion_v1(obj.rr as u64)
        || !abi::poll_arm::companion_v1(obj.w as u64)
        || super::clone::child().is_some()
        || filtered()
        || super::ids::restricted()
    {
        return None;
    }
    match svc6(
        NR_BELL,
        abi::poll_arm::OP_BELL_SOURCE_V1,
        obj.rr as u64,
        obj.w as u64,
        0,
        0,
        0,
    ) {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

/// Only an affirmative end-of-life fact for this exact description can
/// remove an interest from the page shared by all owners of the set.
pub(super) fn retired(index: u16, key: u64) -> bool {
    if super::clone::child().is_some() {
        return false;
    }
    let Some(held) = acquire(index, None) else {
        return false;
    };
    let obj = held.obj;
    obj.key == key
        && obj.refs == 0
        && source_live(obj) == Some(false)
        && live(index).is_some_and(|current| {
            current.key == key && current.rr == obj.rr && current.w == obj.w && current.refs == 0
        })
}

fn numbered(index: u16) -> Option<ObjectUse> {
    // A child has its own descriptor table and a loan covering its entire
    // lifetime. It never changes the suspended issuer's operation counts.
    if let Some(view) = super::clone::child() {
        return Some(ObjectUse {
            index: NO_OBJ,
            obj: view.events().observed(index)?,
        });
    }
    let held = acquire(index, None)?;
    (source_live(held.obj) == Some(true)).then_some(held)
}

/// Readiness and generations of an object whose source is still live.
pub(super) fn state(index: u16, expected: Option<u64>) -> Option<(u32, u64)> {
    let held = numbered(index)?;
    // Check the key on the same loan that protects this sample. A
    // separate lookup before or after the sample can see a reused index.
    if expected.is_some_and(|key| key != held.obj.key) {
        return None;
    }
    let page = shared(held.obj.shared);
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
    let (written, read) = (
        page.wseq.load(Ordering::Acquire),
        page.rseq.load(Ordering::Acquire),
    );
    let (ready, written) = if page.is(FLAG_TIMER) {
        // Nobody writes at an expiry: it is a generation of its own, and
        // `take` begins the next one.
        let expired = page.readable();
        let ready = if expired {
            linux_libos::wait_rules::EPOLLIN
        } else {
            0
        };
        (ready, written.wrapping_mul(2) | u32::from(expired))
    } else {
        (linux_libos::wait_rules::eventfd_ready(counter), written)
    };
    Some((ready, linux_libos::wait_rules::generations(written, read)))
}

/// When a waiter on the object must look at it again by itself, in the
/// counter's time (`arm::wait`): a timer's next expiry.
pub(super) fn due(index: u16) -> Option<u64> {
    shared(numbered(index)?.obj.shared).due()
}

/// Announce a waiter on the object (see the module comment); its key when
/// announced, for `disarm`.
pub(super) fn arm(index: u16) -> Option<u64> {
    let held = numbered(index)?;
    announce(shared(held.obj.shared));
    let key = held.obj.key;
    // Announcements records each successful arm once and always withdraws
    // it, including on an interrupted or refused wait.
    core::mem::forget(held);
    Some(key)
}

/// Consume the loan transferred by arm. The last public close or DEL may
/// have removed the last number, but cannot have reused this slot.
pub(super) fn disarm(index: u16, key: u64) {
    if let Some(view) = super::clone::child() {
        // The child cannot replace the binding during its own wait.
        // A changed shared key does not cancel this page's withdrawal.
        if let Some(obj) = view.events().slot(index) {
            withdraw(shared(obj.shared));
        }
        return;
    }
    if index as usize >= MAX_OBJ {
        return;
    }
    lock();
    // SAFETY: under LOCK, paired with a successful arm on this thread.
    let obj = unsafe { (*TABLE.get()).objs[index as usize] };
    unlock();
    if obj.key == key && !is_free(&obj) {
        withdraw(shared(obj.shared));
        finish(index, false);
    }
}

/// A hidden copy of `R` for the Kernel's epoll sets to watch, made once per
/// object from `source` (one of its numbers), and one more registration of
/// this process. The object stays while it is pinned (`Table::pins`).
pub(super) fn pin(index: u16, source: u64, key: u64) -> Result<i32, i64> {
    let held = object(source)
        .filter(|held| held.index == index && held.obj.key == key)
        .ok_or(-EBADF)?;
    retain_reader(&held, source, true)
}

/// An existing reader is protected from DEL by the operation loan.
/// A new weak companion is shared by overlapping reads and registrations.
/// A read never creates a strong duplicate to keep an unrelated source live.
fn retain_reader(held: &ObjectUse, source: u64, registration: bool) -> Result<i32, i64> {
    let obj = held.obj;
    let index = held.index;
    let made = if obj.rr >= 0 {
        -1
    } else {
        let native =
            abi::poll_arm::companion_v1(obj.w as u64) && !filtered() && !super::ids::restricted();
        if !native && !registration {
            // No private retain operation is available in this execution.
            return (index_of(source) == Some(index))
                .then_some(source as i32)
                .ok_or(-EBADF);
        }
        let dup = if native {
            svc6(
                NR_BELL,
                abi::poll_arm::OP_BELL_RETAIN_V1,
                source,
                obj.w as u64,
                0,
                0,
                0,
            )
        } else {
            svc6(NR_FCNTL, source, F_DUPFD_CLOEXEC, HIDDEN_FIRST, 0, 0, 0)
        };
        if is_error(dup) {
            return Err(dup);
        }
        if !HIDDEN.reserve(dup as u64) {
            svc6(NR_CLOSE, dup as u64, 0, 0, 0, 0, 0);
            return Err(-ENOMEM);
        }
        mark_hidden(dup as i32);
        dup as i32
    };
    lock();
    // SAFETY: under LOCK.
    let table = unsafe { &mut *TABLE.get() };
    let slot = &mut table.objs[index as usize];
    let current = if slot.key == obj.key && slot.refs != 0 && index_of(source) == Some(index) {
        if slot.rr < 0 {
            slot.rr = made;
        }
        if registration {
            table.pins[index as usize] += 1;
        }
        Some(slot.rr)
    } else {
        None
    };
    unlock();
    if made >= 0 && current != Some(made) {
        // Another thread made one meanwhile, or the object went.
        close_reader(made);
    }
    current.ok_or(-EBADF)
}

fn close_reader(reader: i32) {
    if reader >= 0 {
        unmark_hidden(reader);
        svc6(NR_CLOSE, reader as u64, 0, 0, 0, 0, 0);
    }
}

/// One registration of this process less; the object goes when nothing
/// refers to it any more.
pub(super) fn unpin(index: u16) {
    finish(index, true);
}

/// Detach under LOCK, release outside. A completed operation can be the
/// last holder of the entire object or just of its enrollment number.
fn finish(index: u16, registration: bool) {
    if index as usize >= MAX_OBJ {
        return;
    }
    lock();
    // SAFETY: under LOCK.
    let table = unsafe { &mut *TABLE.get() };
    let index = index as usize;
    if registration {
        if table.pins[index] == 0 {
            unlock();
            return;
        }
        table.pins[index] -= 1;
    } else if !table.loans[index].end_use() {
        unlock();
        return;
    }
    let last = table.take_idle(index);
    let reader = table.take_unused_reader(index);
    unlock();
    if let Some(obj) = last {
        release_obj(obj);
    }
    close_reader(reader);
}

/// Prefer an observer already retained here, including one handed over by
/// exec. SCM_RIGHTS can give several local objects the same identity.
fn pin_existing(key: u64) -> Option<u16> {
    if key == 0 {
        return None;
    }
    lock();
    // SAFETY: under LOCK.
    let table = unsafe { &mut *TABLE.get() };
    let found = table.objs.iter().position(|o| o.rr >= 0 && o.key == key);
    if let Some(index) = found {
        table.pins[index] += 1;
    }
    unlock();
    found.map(|index| index as u16)
}

/// A sharer added this identity to a set without adding a reader to this
/// process. The registered number is just a hint, never authority to watch
/// a new occupant. A surviving alias may be in the sparse extension.
pub(super) fn pin_shared(key: u64, hint: u64) -> Result<Option<u16>, i64> {
    if let Some(index) = pin_existing(key) {
        return Ok(Some(index));
    }
    let Some(index) = find_key(key) else {
        return Ok(None);
    };
    let mut source = if index_of(hint) == Some(index) {
        Some(hint)
    } else {
        OBJ_OF
            .iter()
            .position(|slot| slot.load(Ordering::Acquire) == index)
            .map(|n| n as u64)
    };
    if source.is_none() {
        HIGH.each(MAX_NUMBER as u64, u64::MAX, |n, slot| {
            if source.is_none() && high_index(slot.load(Ordering::Acquire)) == Some(index) {
                source = Some(n);
            }
        });
    }
    // pin rechecks the number, slot and key on the same operation loan
    // and again before publishing a newly retained reader.
    pin(index, source.ok_or(-EAGAIN)?, key)?;
    Ok(Some(index))
}

/// The handle of a live object (-1 when it has none).
pub(super) fn handle(index: u16, key: u64) -> i32 {
    live(index).filter(|o| o.key == key).map_or(-1, |o| o.rr)
}
