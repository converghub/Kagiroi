//! epoll, ppoll and pselect6, the libOS's.
//!
//! An epoll set is the libOS's: its interest (which object with which
//! events, EPOLLET, EPOLLONESHOT, EPOLLEXCLUSIVE, the data word), its
//! nesting, the order of its ready list and the meaning of epoll_wait and
//! its errors. The Kernel has no set. The application's number is one end
//! `R` of a bell pair (stage 4c-1, as an eventfd's), so fork, dup, exec and
//! SCM_RIGHTS carry it as any descriptor; the libOS keeps the other end `W`
//! and a shared page `M` (a memfd mapped shared, so fork and dup see one set
//! as in Linux) with the entries. An entry names its object by the object's
//! identity (`eventfd::key`, which each process looks up in its own table)
//! or, for an object of the Kernel's, by its number in the table of the
//! process that added it (`kernel_key`): the processes sharing a set by fork
//! or exec share those numbers. A token names a slot of the page, checked
//! against its size. A process that writes the page can only change what
//! the sharers of the set are told.
//!
//! A wait (epoll_pwait, ppoll, pselect6) is no Kernel wait (stages 4b-1,
//! 4b-2): the libOS arms the Kernel's objects a wait names by number with
//! what it wants of each (`abi::poll_arm::ObjectV1`; a set's Kernel objects
//! with their entries' events, the libOS's objects by their doorbells on
//! edge, the set's own `R` on edge so that a change of the set by another
//! thread wakes the waiter), looks at its own objects again, waits on the
//! thread's WaitSet and arms again. The Kernel tells levels: an
//! edge-triggered entry reports all that is ready when one fact is new (a
//! hang-up or an error too), and once after it was added or modified
//! (`rules::level_report`); a ready one without a new fact waits on edge.
//!
//! Linux makes an edge of each transfer, also while others are unread. A
//! channel (a pipe, a FIFO, a Unix socket or listener, a pty, an inotify)
//! has no count of them, so an entry remembers how many unread bytes it knows
//! (`rules::channel_edges`): this process's receives take theirs off
//! (`received`), and any other number than what waits is something new. A
//! network socket's bell counts what comes. Writability is new after a send
//! found no room (`sent`), and for a message sent whole once there is more
//! room than it found.
//! A zero timeout is one scan; sigmask and EINTR (a deliverable signal,
//! stage B2-3) are judged by the Kernel's arming.
//!
//! A number an entry names that this process closes (close, dup3 onto it,
//! close_range) leaves the set: the entry goes when this process added it,
//! else it stays for the sharer that did and is dead here (Linux keeps the
//! entry while another number of the open description lives). A number the
//! Kernel reports closed at a wait goes the same way.
//!
//! A process with a Linux syscall filter waits the same way: the filter has
//! judged the application's call before the libOS serves it (the redirect;
//! a call from a rewritten site is issued again through it first, see
//! `mod.rs`), so an error or SIGSYS the filter returns is the application's
//! answer, as in Linux. Its new sets come from the pool built before the
//! filter (`eventfd::parts`). pselect6 is served as a ppoll.
//!
//! Limits: a set holds `CAP` entries (ENOSPC beyond); a set nested in
//! another set is judged one level down; a set number received with
//! SCM_RIGHTS is a bell end only (the receiver has no set: epoll_ctl and
//! epoll_wait answer EINVAL, a poll never reports it ready); a vfork child's
//! waits read these tables only (`child_wait`); one object is registered
//! once per set (another number of it gets EEXIST). Edges that differ from
//! Linux's: an empty datagram that comes while others are unread is none; a
//! Unix socket's peer that reads makes none while there was room before;
//! another process receiving from a shared number may make one more, and so
//! may a network socket's peer that reads, while bytes are unread here; the
//! processes sharing a network socket share its bell's count, so that one of
//! them that leaves bytes unread may miss one.
use core::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};

use linux_libos::wait_rules::{self as rules, EPOLL_CTL_ADD, EPOLL_CTL_DEL, EPOLL_CTL_MOD};

use abi::poll_arm::{
    FLAG_SCAN_ONLY_V1, FLAG_SIGNAL_V1, OP_POLL_V1, ObjectV1, READY_CLOSED_V1, READY_READ_V1,
    RequestV1, WANT_EDGE_V1,
};

use super::arm::{self, Arming};
use super::clone::ChildView;
use super::eventfd::{self, MAX_NUMBER, NO_OBJ};
use super::svc6;

pub(super) const NR_EPOLL_CREATE1: u64 = 20;
pub(super) const NR_EPOLL_CTL: u64 = 21;
pub(super) const NR_EPOLL_PWAIT: u64 = 22;
pub(super) const NR_EPOLL_PWAIT2: u64 = 441;
pub(super) const NR_PSELECT6: u64 = 72;
pub(super) const NR_PPOLL: u64 = 73;
const NR_DUP: u64 = 23;
const NR_DUP3: u64 = 24;
const NR_FCNTL: u64 = 25;
const NR_CLOSE: u64 = 57;
const NR_RANDOM_BYTES: u64 = abi::syscall::SYS_EXO_RANDOM_BYTES_V1 as u64;
const F_DUPFD: u64 = 0;
const O_CLOEXEC: u64 = 0x8_0000;

const EBADF: i64 = 9;
const EFAULT: i64 = 14;
const EINVAL: i64 = 22;
const EEXIST: i64 = 17;
const EMFILE: i64 = 24;
const ENOENT: i64 = 2;
const ENOMEM: i64 = 12;
const ENOSPC: i64 = 28;
const ELOOP: i64 = 40;
/// A refused arming: the Kernel has no ppoll, pselect6 or epoll_pwait of its own.
const ENOSYS: i64 = 38;

/// Entries of one set's page.
const CAP: usize = 100;
const MAX_SETS: usize = 64;
/// `SET_OF` holds the set's index + 1 (0 for every other number), and the
/// local tables start zeroed: the image's data copied into each process
/// stays small.
const NO_SET: u8 = 0;
const _: () = assert!(MAX_SETS <= u8::MAX as usize);
const SET_MAGIC: u64 = u64::from_le_bytes(*b"KGEPSET1");
/// `Entry::tag`: in use, or being filled in, with the generation in the low byte.
const USED: u32 = 1 << 31;
const CLAIMING: u32 = 1 << 30;
/// `Entry::flags`: added or modified since it last reported; disabled
/// (one-shot); from `REFUSED` on, one more than the room that was too little
/// for a message sent whole (0: none was refused).
const FRESH: u32 = 1;
const DISABLED: u32 = 2;
const REFUSED: u32 = 8;
const _: () = assert!(abi::channel::MAX_CAPACITY_V1 < u32::MAX as u64 >> REFUSED);
/// A cache word without an object; a word with one is `VALID | generation << 16 | object`.
const EMPTY: u32 = 0;
const VALID: u32 = 1 << 31;
/// `LocalSet::mine` of an entry on a number this process closed.
const DEAD: u16 = 0xfffe;
/// Waits that found only facts no entry reports in a row before a wait
/// reports nothing.
const SPURIOUS_MAX: u32 = 64;
/// Objects one wait arms at most (they are on the waiting thread's stack).
const OBJ_MAX: usize = 1024;
/// pselect6 sets served (FD_SETSIZE); larger ones are refused.
const SELECT_MAX: usize = 1024;

/// One registration, in the set's shared page.
#[repr(C)]
struct Entry {
    tag: AtomicU32,
    /// The application's events (with EPOLLET, EPOLLONESHOT).
    events: AtomicU32,
    /// The application's epoll_data.
    data: AtomicU64,
    /// The object: a libOS object's identity (odd, `eventfd::key`) or a
    /// Kernel object's number (`kernel_key`, even).
    key: AtomicU64,
    /// What it last reported: a libOS object's generations, or what it
    /// knows of a Kernel object (`rules::sampled_level`).
    seen: AtomicU64,
    flags: AtomicU32,
    /// The adding process (`owner`): its close of the number removes it.
    owner: AtomicU32,
}

/// The page. Its first 16 bytes keep an eventfd page's (`eventfd::parts`:
/// the claim of a pool's page stays as it was).
#[repr(C)]
struct SetPage {
    magic: u64,
    _eventfd: [u32; 2],
    /// The set's identity (random).
    id: AtomicU32,
    /// Serializes changes of entries between the set's sharers (bounded).
    lock: AtomicU32,
    /// One past the highest slot used so far (at most `CAP`).
    high: AtomicU32,
    /// Waiters on the set: a change rings `R` while one is announced.
    sleepers: AtomicU32,
    _reserved: [u32; 8],
    entries: [Entry; CAP],
}

const _: () = assert!(core::mem::size_of::<SetPage>() <= eventfd::PAGE as usize);
const _: () = assert!(core::mem::offset_of!(SetPage, id) == 16);

const FREE: u32 = 0;
const LIVE: u32 = 1;
const DYING: u32 = 2;
const FREEING: u32 = 3;

/// A set as this process holds it.
struct LocalSet {
    state: AtomicU32,
    /// Calls inside the set: its page stays mapped until they leave.
    busy: AtomicU32,
    page: AtomicU64,
    /// The page's hidden number + 1 (0: none).
    memfd: AtomicU32,
    /// The hidden end `W` + 1 that rings the set's number (0: none).
    w: AtomicU32,
    /// Numbers of this process referring to the set.
    refs: AtomicU32,
    /// Per slot: the object resolved for it (`VALID | generation << 16 | object`).
    cache: [AtomicU32; CAP],
    /// Per slot: the object this process pinned for it, or `DEAD` (the same form).
    mine: [AtomicU32; CAP],
}

static SETS: [LocalSet; MAX_SETS] = [const {
    LocalSet {
        state: AtomicU32::new(FREE),
        busy: AtomicU32::new(0),
        page: AtomicU64::new(0),
        memfd: AtomicU32::new(0),
        w: AtomicU32::new(0),
        refs: AtomicU32::new(0),
        cache: [const { AtomicU32::new(EMPTY) }; CAP],
        mine: [const { AtomicU32::new(EMPTY) }; CAP],
    }
}; MAX_SETS];
/// Set per number (`NO_SET` for every other number).
static SET_OF: [AtomicU8; MAX_NUMBER] = [const { AtomicU8::new(NO_SET) }; MAX_NUMBER];
/// Live sets; zero keeps every call off this module's tables.
static SET_COUNT: AtomicU32 = AtomicU32::new(0);
static SLOCK: AtomicU32 = AtomicU32::new(0);
/// Numbers this process added to a set (a close of one looks at the sets).
static WATCHED: [AtomicU64; MAX_NUMBER / 64] = [const { AtomicU64::new(0) }; MAX_NUMBER / 64];
/// This process's identity in the entries it adds (0: not drawn yet; a
/// forked child draws its own).
static OWNER: AtomicU32 = AtomicU32::new(0);

fn word(generation: u32, obj: u16) -> u32 {
    VALID | (generation & 0xff) << 16 | u32::from(obj)
}

fn word_generation(word: u32) -> u32 {
    (word >> 16) & 0xff
}

fn word_obj(word: u32) -> u16 {
    word as u16
}

fn memfd_of(set: &LocalSet) -> i32 {
    set.memfd.load(Ordering::Acquire) as i32 - 1
}

fn w_of(set: &LocalSet) -> i32 {
    set.w.load(Ordering::Acquire) as i32 - 1
}

/// A Kernel object's key: its number (even; a libOS object's is odd).
fn kernel_key(fd: u64) -> u64 {
    fd << 1
}

/// The number a Kernel object's key names, `None` for a libOS object's.
fn key_number(key: u64) -> Option<u64> {
    (key & 1 == 0 && key >> 1 < MAX_NUMBER as u64).then_some(key >> 1)
}

fn owner() -> u32 {
    let id = OWNER.load(Ordering::Acquire);
    if id != 0 {
        return id;
    }
    let mut id = 0u32;
    if is_error(svc6(NR_RANDOM_BYTES, (&raw mut id) as u64, 4, 0, 0, 0, 0)) {
        id = (cntvct() ^ (cntvct() >> 29)) as u32;
    }
    let id = id.max(1);
    match OWNER.compare_exchange(0, id, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => id,
        Err(drawn) => drawn,
    }
}

/// A forked child: the entries its parent added are not its own.
pub(super) fn after_fork() {
    OWNER.store(0, Ordering::Release);
}

fn watch(n: u64) {
    if (n as usize) < MAX_NUMBER {
        WATCHED[n as usize / 64].fetch_or(1 << (n % 64), Ordering::AcqRel);
    }
}

fn unwatch(n: u64) -> bool {
    (n as usize) < MAX_NUMBER
        && WATCHED[n as usize / 64].fetch_and(!(1 << (n % 64)), Ordering::AcqRel) & (1 << (n % 64))
            != 0
}

fn is_error(ret: i64) -> bool {
    (-4095..0).contains(&ret)
}

fn slock() {
    while SLOCK.swap(1, Ordering::Acquire) != 0 {
        super::yield_hint();
    }
}

fn sunlock() {
    SLOCK.store(0, Ordering::Release);
}

fn cntvct() -> u64 {
    let ticks: u64;
    // SAFETY: the Kernel lets EL0 read the virtual counter (CNTKCTL_EL1.EL0VCTEN).
    unsafe {
        core::arch::asm!("mrs {}, cntvct_el0", out(reg) ticks, options(nomem, nostack, preserves_flags));
    }
    ticks
}

fn cntfrq() -> u64 {
    let freq: u64;
    // SAFETY: CNTFRQ_EL0 is readable at EL0.
    unsafe {
        core::arch::asm!("mrs {}, cntfrq_el0", out(reg) freq, options(nomem, nostack, preserves_flags));
    }
    freq.max(1)
}

/// Whether any set is live (exec has sets to hand over, numbers to watch).
pub(super) fn any() -> bool {
    SET_COUNT.load(Ordering::Acquire) != 0
}

fn set_of(fd: u64) -> Option<u16> {
    if !any() || fd as usize >= MAX_NUMBER {
        return None;
    }
    let slot = SET_OF[fd as usize].load(Ordering::Acquire);
    (slot != NO_SET && (slot as usize) <= MAX_SETS).then(|| u16::from(slot - 1))
}

fn page(idx: u16) -> &'static SetPage {
    // SAFETY: a set's page stays mapped while the caller is inside it (`enter`).
    unsafe { &*(SETS[idx as usize].page.load(Ordering::Acquire) as *const SetPage) }
}

/// Enter a live set (its page stays mapped until `leave`).
fn enter(idx: u16) -> bool {
    let set = &SETS[idx as usize];
    set.busy.fetch_add(1, Ordering::SeqCst);
    if set.state.load(Ordering::SeqCst) == LIVE {
        return true;
    }
    leave(idx);
    false
}

fn leave(idx: u16) {
    let set = &SETS[idx as usize];
    if set.busy.fetch_sub(1, Ordering::SeqCst) == 1 {
        try_free(idx);
    }
}

/// Unmap a retired set's page once no call is inside it.
fn try_free(idx: u16) {
    let set = &SETS[idx as usize];
    if set.busy.load(Ordering::SeqCst) != 0
        || set
            .state
            .compare_exchange(DYING, FREEING, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
    {
        return;
    }
    let address = set.page.swap(0, Ordering::AcqRel);
    if address != 0 {
        super::memory::own_unmap(address, eventfd::PAGE);
    }
    set.state.store(FREE, Ordering::Release);
}

/// The set's lock, given up after a bounded wait (a sharer may hold it
/// forever): then the change goes on unserialized, among the sharers only.
fn plock(page: &SetPage) -> bool {
    for i in 0..256 {
        if page.lock.swap(1, Ordering::Acquire) == 0 {
            return true;
        }
        if i >= 16 {
            super::yield_hint();
        }
    }
    false
}

fn punlock(page: &SetPage, held: bool) {
    if held {
        page.lock.store(0, Ordering::Release);
    }
}

fn high(page: &SetPage) -> usize {
    (page.high.load(Ordering::Acquire) as usize).min(CAP)
}

/// epoll_create1: a new set, its number `R` the application's.
pub(super) fn create(flags: u64) -> i64 {
    if flags & !O_CLOEXEC != 0 {
        return -EINVAL;
    }
    let (r, w, m, address) = match eventfd::parts() {
        Ok(parts) => parts,
        Err(errno) => return errno,
    };
    if r < 0 || r as usize >= MAX_NUMBER {
        eventfd::release_parts(r, w, m, address);
        return -EMFILE;
    }
    let mut id = 0u16;
    if is_error(svc6(NR_RANDOM_BYTES, (&raw mut id) as u64, 2, 0, 0, 0, 0)) {
        id = (cntvct() ^ (cntvct() >> 16)) as u16;
    }
    // SAFETY: a fresh page of PAGE bytes, ours alone until published (a
    // pool's page was claimed for this process).
    let new = unsafe { &*(address as *const SetPage) };
    new.id.store(u32::from(id.max(1)), Ordering::Relaxed);
    new.lock.store(0, Ordering::Relaxed);
    new.high.store(0, Ordering::Relaxed);
    new.sleepers.store(0, Ordering::Relaxed);
    // SAFETY: as above.
    unsafe { (address as *mut u64).write(SET_MAGIC) };
    if publish(r as u64, address, m, w).is_none() {
        eventfd::release_parts(r, w, m, address);
        return -ENOMEM;
    }
    if flags & O_CLOEXEC == 0 {
        svc6(NR_FCNTL, r as u64, eventfd::F_SETFD, 0, 0, 0, 0);
    }
    i64::from(r)
}

/// A local set for a mapped page, under number `epfd`.
fn publish(epfd: u64, address: u64, memfd: i32, w: i32) -> Option<u16> {
    slock();
    let Some(idx) = SETS
        .iter()
        .position(|s| s.state.load(Ordering::Acquire) == FREE)
    else {
        sunlock();
        return None;
    };
    let set = &SETS[idx];
    for word in set.cache.iter().chain(set.mine.iter()) {
        word.store(EMPTY, Ordering::Relaxed);
    }
    set.page.store(address, Ordering::Release);
    set.memfd.store(memfd as u32 + 1, Ordering::Release);
    set.w.store((w + 1).max(0) as u32, Ordering::Release);
    set.refs.store(1, Ordering::Release);
    set.state.store(LIVE, Ordering::Release);
    let old = SET_OF[epfd as usize].swap(idx as u8 + 1, Ordering::AcqRel);
    SET_COUNT.fetch_add(1, Ordering::AcqRel);
    let dead = old != NO_SET && drop_ref(u16::from(old - 1));
    sunlock();
    if dead {
        retire(u16::from(old - 1));
    }
    Some(idx as u16)
}

/// One number less for set `idx` (under SLOCK): true when it was the last.
fn drop_ref(idx: u16) -> bool {
    let set = &SETS[idx as usize];
    if set.refs.fetch_sub(1, Ordering::AcqRel) != 1 {
        return false;
    }
    set.state.store(DYING, Ordering::SeqCst);
    SET_COUNT.fetch_sub(1, Ordering::AcqRel);
    true
}

/// A set no number refers to: release this process's pins and its hidden
/// numbers; the page goes once no call is inside the set.
fn retire(idx: u16) {
    let set = &SETS[idx as usize];
    for word in &set.mine {
        let mine = word.swap(EMPTY, Ordering::AcqRel);
        if mine != EMPTY {
            eventfd::unpin(word_obj(mine));
        }
    }
    for hidden in [
        set.memfd.swap(0, Ordering::AcqRel) as i32 - 1,
        set.w.swap(0, Ordering::AcqRel) as i32 - 1,
    ] {
        if hidden >= 0 {
            eventfd::unmark_hidden(hidden);
            svc6(NR_CLOSE, hidden as u64, 0, 0, 0, 0, 0);
        }
    }
    try_free(idx);
}

/// `n` (an epoll number) refers to set `idx` too.
fn add_number(n: u64, idx: u16) {
    if n as usize >= MAX_NUMBER {
        return;
    }
    slock();
    SETS[idx as usize].refs.fetch_add(1, Ordering::AcqRel);
    let old = SET_OF[n as usize].swap(idx as u8 + 1, Ordering::AcqRel);
    let dead = old != NO_SET && drop_ref(u16::from(old - 1));
    sunlock();
    if dead {
        retire(u16::from(old - 1));
    }
}

/// Number `n` was closed or replaced at the Kernel.
pub(super) fn forget_number(n: u64) {
    if set_of(n).is_none() {
        return;
    }
    slock();
    let old = SET_OF[n as usize].swap(NO_SET, Ordering::AcqRel);
    let dead = old != NO_SET && drop_ref(u16::from(old - 1));
    sunlock();
    if dead {
        retire(u16::from(old - 1));
    }
}

/// `new` is now a copy of `old` at the Kernel (dup, dup3, F_DUPFD).
pub(super) fn copy_number(old: u64, new: u64) {
    if let Some(idx) = set_of(old) {
        add_number(new, idx);
    }
}

/// What this process learned of a number by a transfer on it.
#[derive(Clone, Copy)]
enum Moved {
    /// So many of the unread bytes were received.
    Received(u64),
    /// Nothing was left to receive.
    Drained,
    /// Something came, as the waiter on this set has noted.
    Arrived(u16),
    /// A send found no room.
    Full,
    /// A message of so many bytes, sent whole, found too little.
    TooLong(u64),
}

/// `bytes` were received from the channel `n` (a record with all it has; 0:
/// an empty one, after which the queue may be empty).
pub(super) fn received(n: u64, bytes: u64) {
    note(
        n,
        match bytes {
            0 => Moved::Drained,
            bytes => Moved::Received(bytes),
        },
    );
}

/// A receive from `n` would have waited.
pub(super) fn drained(n: u64) {
    note(n, Moved::Drained);
}

/// A send to `n` would have waited, or took a part only.
pub(super) fn full(n: u64) {
    note(n, Moved::Full);
}

/// A send of `length` bytes (`whole`: all or none of them) answered `ret`.
pub(super) fn sent(n: u64, length: u64, whole: bool, ret: i64) {
    if ret == super::blocking::WOULD_BLOCK {
        note(
            n,
            if whole {
                Moved::TooLong(length)
            } else {
                Moved::Full
            },
        );
    } else if ret > 0 && (ret as u64) < length {
        full(n);
    }
}

/// Tell the edge-triggered entries on `n`. Never consult a vfork parent's
/// sets on behalf of the child's descriptor table.
fn note(n: u64, moved: Moved) {
    if !any()
        || n >= MAX_NUMBER as u64
        || WATCHED[n as usize / 64].load(Ordering::Acquire) & (1 << (n % 64)) == 0
        || super::clone::child().is_some()
    {
        return;
    }
    let key = kernel_key(n);
    let bit = match moved {
        Moved::Received(_) | Moved::Drained | Moved::Arrived(_) => rules::EPOLLIN,
        Moved::Full | Moved::TooLong(_) => rules::EPOLLOUT,
    };
    let interest = rules::EPOLLET | bit;
    let interested = |entry: &Entry| {
        entry.events.load(Ordering::Acquire) & interest == interest
            && entry.flags.load(Ordering::Acquire) & DISABLED == 0
    };
    for idx in 0..MAX_SETS as u16 {
        if matches!(moved, Moved::Arrived(of) if of == idx)
            || SETS[idx as usize].state.load(Ordering::Acquire) != LIVE
            || !enter(idx)
        {
            continue;
        }
        let page = page(idx);
        if let Some(slot) = find(idx, key).filter(|&slot| interested(&page.entries[slot])) {
            let entry = &page.entries[slot];
            let tag = entry.tag.load(Ordering::Acquire);
            // Without a waiter, an entry that has not seen the level knows
            // nothing to forget.
            let waited = page.sleepers.load(Ordering::Acquire) != 0;
            if waited || entry.seen.load(Ordering::Acquire) as u32 & bit != 0 {
                // Asked outside any set lock.
                let too_little = match moved {
                    Moved::TooLong(length) => super::pipe::query(n)
                        .ok()
                        .map(|info| info.room)
                        .filter(|&room| room < length),
                    _ => None,
                };
                let held = plock(page);
                if held
                    && entry.tag.load(Ordering::Acquire) == tag
                    && entry.key.load(Ordering::Acquire) == key
                    && interested(entry)
                    && live_here(idx, slot)
                {
                    let seen = entry.seen.load(Ordering::Acquire);
                    let next = match (moved, too_little) {
                        (Moved::Received(bytes), _) => rules::after_receive(seen, bytes),
                        (Moved::Drained | Moved::Arrived(_), _) => rules::after_drain(seen),
                        (_, None) => rules::after_full(seen),
                        (_, Some(room)) => {
                            let flags = entry.flags.load(Ordering::Acquire);
                            let refused = (room as u32 + 1) << REFUSED;
                            entry
                                .flags
                                .store(flags & (FRESH | DISABLED) | refused, Ordering::Release);
                            seen
                        }
                    };
                    entry.seen.store(next, Ordering::Release);
                }
                punlock(page, held);
                if page.sleepers.load(Ordering::Acquire) != 0 && missed(n, entry, moved) {
                    wake(idx);
                }
            }
        }
        leave(idx);
    }
}

/// Whether a waiter that judged `entry` just before the transfer `moved` was
/// noted, and sleeps again, has something new to report: what came or went
/// meanwhile woke it too early.
fn missed(n: u64, entry: &Entry, moved: Moved) -> bool {
    match super::pipe::query(n) {
        Ok(info) => {
            let level = |bit| {
                if rules::channel_not_ready(&info, bit) {
                    0
                } else {
                    bit
                }
            };
            let (ready, last) = rules::channel_edges(
                &info,
                level(rules::EPOLLIN) | level(rules::EPOLLOUT),
                entry.seen.load(Ordering::Acquire),
                entry.flags.load(Ordering::Acquire) >> REFUSED,
            );
            entry.events.load(Ordering::Acquire) & ready & !last != 0
        }
        // A network socket: every arrival is counted, room is not.
        Err(_) => !matches!(moved, Moved::Drained),
    }
}

/// close_range without the close-on-exec flag.
pub(super) fn forget_range(first: u64, last: u64) {
    if !any() {
        return;
    }
    let top = last.min(MAX_NUMBER as u64 - 1);
    let mut n = first;
    while n <= top {
        forget_number(n);
        n += 1;
    }
}

/// A hidden number of the libOS moved (`eventfd::relocate`).
pub(super) fn relocated(from: i32, to: i32) {
    for set in &SETS {
        if set.state.load(Ordering::Acquire) == LIVE {
            for word in [&set.memfd, &set.w] {
                let _ = word.compare_exchange(
                    from as u32 + 1,
                    to as u32 + 1,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
            }
        }
    }
}

/// The epoll-number calls of the application that change which numbers
/// refer to a set.
pub(super) fn tracks(nr: u64, a: u64, b: u64) -> bool {
    if !any() {
        return false;
    }
    match nr {
        NR_CLOSE | NR_DUP => set_of(a).is_some(),
        NR_FCNTL => set_of(a).is_some() && (b == F_DUPFD || b == eventfd::F_DUPFD_CLOEXEC),
        NR_DUP3 => set_of(a).is_some() || set_of(b).is_some(),
        _ => false,
    }
}

pub(super) fn number_call(nr: u64, a: u64, b: u64, c: u64) -> i64 {
    match nr {
        NR_CLOSE => {
            forget_number(a);
            svc6(NR_CLOSE, a, 0, 0, 0, 0, 0)
        }
        NR_DUP3 => {
            let ret = svc6(NR_DUP3, a, b, c, 0, 0, 0);
            if !is_error(ret) {
                forget_number(b);
                copy_number(a, b);
            }
            ret
        }
        _ => {
            let ret = svc6(nr, a, b, c, 0, 0, 0);
            if !is_error(ret) {
                copy_number(a, ret as u64);
            }
            ret
        }
    }
}

/// The application closes number `n` (close, dup3 onto it): the entries
/// this process added on it go, the others are dead here.
pub(super) fn closed(n: u64) {
    if !any() || !unwatch(n) {
        return;
    }
    let key = kernel_key(n);
    for idx in 0..MAX_SETS as u16 {
        if SETS[idx as usize].state.load(Ordering::Acquire) != LIVE || !enter(idx) {
            continue;
        }
        if let Some(slot) = find(idx, key) {
            leave_entry(idx, slot);
        }
        leave(idx);
    }
}

/// close_range without the close-on-exec flag.
pub(super) fn closed_range(first: u64, last: u64) {
    if !any() {
        return;
    }
    let top = last.min(MAX_NUMBER as u64 - 1);
    let mut n = first;
    while n <= top {
        closed(n);
        n += 1;
    }
}

/// Entry `slot` of set `idx` names a number this process no longer has: it
/// goes when this process added it, else it is dead here.
fn leave_entry(idx: u16, slot: usize) {
    let page = page(idx);
    let entry = &page.entries[slot];
    let tag = entry.tag.load(Ordering::Acquire);
    if tag & USED == 0 {
        return;
    }
    if entry.owner.load(Ordering::Acquire) == owner() {
        let held = plock(page);
        let _ = entry
            .tag
            .compare_exchange(tag, tag & 0xff, Ordering::AcqRel, Ordering::Acquire);
        punlock(page, held);
        SETS[idx as usize].cache[slot].store(EMPTY, Ordering::Release);
    } else {
        SETS[idx as usize].mine[slot].store(word(tag, DEAD), Ordering::Release);
    }
}

/// What an entry names in this process.
#[derive(Clone, Copy)]
enum Target {
    /// A libOS object (eventfd).
    Object(u16),
    /// A Kernel object by its number.
    Number(u64),
}

/// The target of entry `slot` with `tag` and `key` in this process, cached
/// per slot; `None` when it names nothing here. Pins of this process for an
/// entry another process removed are dropped here.
fn resolve(idx: u16, slot: usize, tag: u32, key: u64) -> Option<Target> {
    let set = &SETS[idx as usize];
    let generation = tag & 0xff;
    let mine = set.mine[slot].load(Ordering::Acquire);
    if mine != EMPTY
        && (tag & USED == 0 || word_generation(mine) != generation)
        && set.mine[slot]
            .compare_exchange(mine, EMPTY, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    {
        eventfd::unpin(word_obj(mine));
    }
    if tag & USED == 0 {
        return None;
    }
    if let Some(n) = key_number(key) {
        let mine = set.mine[slot].load(Ordering::Acquire);
        let dead = mine != EMPTY && word_obj(mine) == DEAD && word_generation(mine) == generation;
        return (!dead).then_some(Target::Number(n));
    }
    let cached = set.cache[slot].load(Ordering::Acquire);
    if cached != EMPTY
        && word_generation(cached) == generation
        && eventfd::key(word_obj(cached)) == Some(key)
    {
        return Some(Target::Object(word_obj(cached)));
    }
    let obj = eventfd::find_key(key)?;
    set.cache[slot].store(word(generation, obj), Ordering::Release);
    Some(Target::Object(obj))
}

/// Each live entry of set `idx` with its target: `(slot, entry, target)`.
fn each_entry(idx: u16, mut f: impl FnMut(usize, &Entry, Target)) {
    let page = page(idx);
    for slot in 0..high(page) {
        let entry = &page.entries[slot];
        let tag = entry.tag.load(Ordering::Acquire);
        if let Some(target) = resolve(idx, slot, tag, entry.key.load(Ordering::Acquire)) {
            f(slot, entry, target);
        }
    }
}

/// What an entry on a libOS object reports now (no state changes).
fn entry_report(entry: &Entry, obj: u16) -> Option<u32> {
    let flags = entry.flags.load(Ordering::Acquire);
    if flags & DISABLED != 0 {
        return None;
    }
    let (ready, now) = eventfd::state(obj)?;
    rules::report(
        entry.events.load(Ordering::Acquire),
        ready,
        flags & FRESH != 0,
        entry.seen.load(Ordering::Acquire),
        now,
    )
}

/// Whether a libOS object of set `idx` reports now.
fn objects_ready(idx: u16) -> bool {
    let mut ready = false;
    each_entry(idx, |_, entry, target| {
        if let Target::Object(obj) = target {
            ready |= entry_report(entry, obj).is_some();
        }
    });
    ready
}

/// Announced objects of one wait, withdrawn after the Kernel's call.
struct Armed {
    objs: [(u16, u64); CAP],
    n: usize,
}

impl Armed {
    const fn new() -> Self {
        Self {
            objs: [(NO_OBJ, 0); CAP],
            n: 0,
        }
    }

    fn arm(&mut self, obj: u16) {
        if self.n < CAP
            && let Some(key) = eventfd::arm(obj)
        {
            self.objs[self.n] = (obj, key);
            self.n += 1;
        }
    }

    fn arm_set(&mut self, idx: u16) {
        each_entry(idx, |_, entry, target| {
            if let Target::Object(obj) = target
                && entry.flags.load(Ordering::Acquire) & DISABLED == 0
            {
                self.arm(obj);
            }
        });
    }

    fn disarm(&mut self) {
        for &(obj, key) in &self.objs[..self.n] {
            eventfd::disarm(obj, key);
        }
        self.n = 0;
    }
}

/// Where an armed object comes from.
#[derive(Clone, Copy)]
enum From {
    /// Entry `slot` of set `set` (`outer`: the slot of the set that nests it).
    Entry { set: u16, slot: u8, outer: u8 },
    /// Entry `i` of a ppoll array.
    Poll(u16),
    /// A doorbell: never judged.
    Bell,
}

const TOP: u8 = u8::MAX;

/// The objects one wait arms, on the waiting thread's stack.
struct Plan {
    objs: [ObjectV1; OBJ_MAX],
    from: [From; OBJ_MAX],
    n: usize,
    /// Slots of the waited set whose entry is ready without a new fact:
    /// armed on edge until it changes.
    quiet: [bool; CAP],
    /// Number entries of the waited set, sampled before the Kernel scan.
    sampled: [u64; CAP],
}

impl Plan {
    const fn new() -> Self {
        Self {
            objs: [ObjectV1 {
                fd: -1,
                want: 0,
                ready: 0,
            }; OBJ_MAX],
            from: [From::Bell; OBJ_MAX],
            n: 0,
            quiet: [false; CAP],
            sampled: [0; CAP],
        }
    }

    fn push(&mut self, fd: i64, want: u16, from: From) -> bool {
        if fd < 0 || fd >= i64::from(i32::MAX) || self.n == OBJ_MAX {
            return false;
        }
        if matches!(from, From::Bell) && self.objs[..self.n].iter().any(|o| o.fd == fd as i32) {
            return true;
        }
        self.objs[self.n] = ObjectV1 {
            fd: fd as i32,
            want,
            ready: 0,
        };
        self.from[self.n] = from;
        self.n += 1;
        true
    }

    /// The Kernel's objects of set `idx` with its entries' events, its libOS
    /// objects' doorbells on edge, and one level of nested sets (`outer`:
    /// the slot of the entry that nests it, `TOP` for the waited set).
    fn add_set(&mut self, idx: u16, outer: u8) {
        let quiet = self.quiet;
        each_entry(idx, |slot, entry, target| {
            if entry.flags.load(Ordering::Acquire) & DISABLED != 0 {
                return;
            }
            let events = entry.events.load(Ordering::Acquire);
            match target {
                Target::Object(obj) => {
                    self.push(i64::from(eventfd::handle(obj)), WANT_EDGE_V1, From::Bell);
                }
                Target::Number(n) => {
                    if let Some(inner) = set_of(n).filter(|&inner| inner != idx) {
                        if outer == TOP && enter(inner) {
                            self.add_set(inner, slot as u8);
                            leave(inner);
                        }
                        self.push(n as i64, WANT_EDGE_V1, From::Bell);
                        return;
                    }
                    let mut want = rules::want_of(events);
                    if outer == TOP {
                        let seen = entry.seen.load(Ordering::Acquire);
                        if quiet[slot] && self.sampled[slot] == seen {
                            want |= WANT_EDGE_V1;
                        }
                        self.sampled[slot] = seen;
                    }
                    self.push(
                        n as i64,
                        want,
                        From::Entry {
                            set: idx,
                            slot: slot as u8,
                            outer,
                        },
                    );
                }
            }
        });
    }

    /// The facts the Kernel told for entry `slot` of set `set` (`None`: not
    /// judged, armed on edge or not armed).
    fn facts(&self, set: u16, slot: usize) -> Option<u16> {
        (0..self.n).find_map(|k| match self.from[k] {
            From::Entry {
                set: s,
                slot: e,
                outer: TOP,
            } if s == set && e as usize == slot && self.objs[k].want & WANT_EDGE_V1 == 0 => {
                Some(self.objs[k].ready)
            }
            _ => None,
        })
    }

    /// Whether the set nested at `slot` of the waited set reports, judged
    /// at its level: a Kernel object it names with a fact it wants, or a
    /// libOS object of it that reports.
    fn nested_ready(&self, outer: usize, inner: u16) -> bool {
        (0..self.n).any(|k| {
            matches!(self.from[k], From::Entry { outer: o, .. } if o as usize == outer)
                && self.objs[k].ready & !READY_CLOSED_V1 != 0
        }) || (enter(inner) && {
            let ready = objects_ready(inner);
            leave(inner);
            ready
        })
    }

    fn request(&self, hints: u64) -> RequestV1 {
        RequestV1 {
            objects: self.objs.as_ptr() as u64,
            count: self.n as u32,
            hints,
            ..RequestV1::default()
        }
    }
}

/// The signal mask of a wait: `(pointer, size)` for a request, or EINVAL
/// for a size the Kernel's arming refuses too.
fn wait_mask(mask: u64, size: u64) -> Result<(u64, u32), i64> {
    if mask == 0 {
        Ok((0, 0))
    } else if size == 8 {
        Ok((mask, 8))
    } else {
        Err(-EINVAL)
    }
}

/// `struct epoll_event` (AArch64: not packed).
#[repr(C)]
#[derive(Clone, Copy)]
struct EpollEvent {
    events: u32,
    pad: u32,
    data: u64,
}

fn event_at(events: u64, i: usize) -> *mut EpollEvent {
    (events + 16 * i as u64) as *mut EpollEvent
}

/// The answer of a number that names no set here: EBADF when it is not
/// open, EINVAL otherwise (a set received with SCM_RIGHTS included).
fn not_a_set(n: u64) -> i64 {
    if n > i32::MAX as u64 || is_error(svc6(NR_FCNTL, n, eventfd::F_GETFD, 0, 0, 0, 0)) {
        -EBADF
    } else {
        -EINVAL
    }
}

/// Ring the set's number for its waiters (a change of the set).
fn wake(idx: u16) {
    if page(idx).sleepers.load(Ordering::Acquire) != 0 {
        let w = w_of(&SETS[idx as usize]);
        if w >= 0 {
            eventfd::ring_peer_of(w);
        }
    }
}

/// The report of entry `slot` (consumed for an edge-triggered or one-shot
/// entry): its events, or `None`.
fn take_report(
    idx: u16,
    plan: &mut Plan,
    slot: usize,
    entry: &Entry,
    target: Target,
) -> Option<u32> {
    let page = page(idx);
    let events = entry.events.load(Ordering::Acquire);
    if entry.flags.load(Ordering::Acquire) & DISABLED != 0 {
        return None;
    }
    let edge = events & rules::EPOLLET != 0;
    let consuming = edge || events & rules::EPOLLONESHOT != 0;
    // A network socket's arrivals are taken before the entry is held: they
    // are news to the other sets that name it as well.
    let arrived = edge
        && matches!(target, Target::Number(n)
        if plan.facts(idx, slot).is_some_and(|facts| facts & READY_READ_V1 != 0)
            && super::inet::arrived(n)
            && {
                note(n, Moved::Arrived(idx));
                true
            });
    let held = consuming && plock(page);
    let before = entry.flags.load(Ordering::Acquire);
    if before & DISABLED != 0 {
        // Another waiter reported it meanwhile.
        punlock(page, held);
        return None;
    }
    let mut flags = before;
    let fresh = flags & FRESH != 0;
    let bits = match target {
        Target::Object(obj) => eventfd::state(obj).and_then(|(ready, now)| {
            let bits = rules::report(
                events,
                ready,
                fresh,
                entry.seen.load(Ordering::Acquire),
                now,
            )?;
            if consuming {
                entry.seen.store(now, Ordering::Release);
            }
            Some(bits)
        }),
        Target::Number(n) => {
            let nested = set_of(n).filter(|&inner| inner != idx);
            let mut ready = match nested {
                Some(inner) => {
                    if plan.nested_ready(slot, inner) {
                        rules::EPOLLIN
                    } else {
                        0
                    }
                }
                None => match plan.facts(idx, slot) {
                    Some(facts) if facts & READY_CLOSED_V1 != 0 => {
                        punlock(page, held);
                        leave_entry(idx, slot);
                        return None;
                    }
                    Some(facts) => rules::bits_of(facts),
                    // Not judged this time: its last level stands.
                    None => {
                        punlock(page, held);
                        return None;
                    }
                },
            };
            let seen = entry.seen.load(Ordering::Acquire);
            let mut last = seen as u32;
            let mut unread = 0;
            if arrived {
                last &= !rules::EPOLLIN;
            } else if edge
                && nested.is_none()
                && (ready & rules::EPOLLIN != 0 || flags >> REFUSED != 0)
                && !super::inet::is_inet(n)
                && let Ok(info) = super::pipe::query(n)
            {
                (ready, last) = rules::channel_edges(&info, ready, seen, flags >> REFUSED);
                unread = info.queued;
                if last & rules::EPOLLOUT == 0 {
                    flags &= FRESH | DISABLED;
                }
            }
            let Some(next) = rules::sampled_level(plan.sampled[slot], seen, ready, unread) else {
                // A concurrent transfer invalidated the Kernel's sample.
                plan.quiet[slot] = false;
                punlock(page, held);
                return None;
            };
            let bits = rules::level_report(events, ready, fresh, last);
            entry.seen.store(next, Ordering::Release);
            plan.sampled[slot] = next;
            plan.quiet[slot] =
                bits.is_none() && ready & (events | rules::EPOLLERR | rules::EPOLLHUP) != 0;
            bits
        }
    };
    if bits.is_some() {
        flags &= !FRESH;
        if events & rules::EPOLLONESHOT != 0 {
            flags |= DISABLED;
        }
    }
    if consuming && flags != before {
        entry.flags.store(flags, Ordering::Release);
    } else if flags != before {
        entry.flags.fetch_and(!FRESH, Ordering::AcqRel);
    }
    punlock(page, held);
    bits
}

/// The Kernel judged the entries of set `idx` the plan names without a
/// fact: their last level is nothing. A quiet entry may have lost and
/// regained a level before enrollment. Rescan then.
fn settle_levels(idx: u16, plan: &Plan) -> bool {
    let mut current = true;
    each_entry(idx, |slot, entry, target| {
        if let Target::Number(n) = target
            && set_of(n).is_none()
        {
            let sampled = plan.sampled[slot];
            if plan.facts(idx, slot) == Some(0) {
                let _ = entry.seen.compare_exchange(
                    sampled,
                    rules::nothing_ready(sampled),
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
            } else if plan.quiet[slot] && entry.seen.load(Ordering::Acquire) != sampled {
                current = false;
            }
        }
    });
    current
}

/// Write the events set `idx` reports to `out` (room for `room`).
fn fill(idx: u16, plan: &mut Plan, out: u64, room: usize) -> usize {
    let mut written = 0;
    each_entry(idx, |slot, entry, target| {
        if written >= room {
            return;
        }
        if let Some(bits) = take_report(idx, plan, slot, entry, target) {
            let event = EpollEvent {
                events: bits,
                pad: 0,
                data: entry.data.load(Ordering::Acquire),
            };
            // SAFETY: the caller's events buffer of at least `room` entries.
            unsafe { event_at(out, written).write_unaligned(event) };
            written += 1;
        }
    });
    written
}

pub(super) fn ctl(epfd: u64, op: u64, fd: u64, event: u64) -> i64 {
    let (events, data) = if op == EPOLL_CTL_DEL {
        (0, 0)
    } else {
        if event == 0 {
            return -EFAULT;
        }
        // SAFETY: the caller's epoll_event (a fault is the caller's, as for
        // the other calls the libOS serves).
        let ev = unsafe { (event as *const EpollEvent).read_unaligned() };
        (ev.events, ev.data)
    };
    let Some(idx) = set_of(epfd) else {
        return not_a_set(epfd);
    };
    if fd > i32::MAX as u64 || is_error(svc6(NR_FCNTL, fd, eventfd::F_GETFD, 0, 0, 0, 0)) {
        return -EBADF;
    }
    if epfd == fd || !matches!(op, EPOLL_CTL_ADD | EPOLL_CTL_DEL | EPOLL_CTL_MOD) {
        return -EINVAL;
    }
    if op != EPOLL_CTL_DEL && !rules::ctl_events_valid(op, events) {
        return -EINVAL;
    }
    let target = match eventfd::index_of(fd) {
        Some(obj) => match eventfd::key(obj) {
            Some(key) => (Target::Object(obj), key),
            None => return -EBADF,
        },
        None => (Target::Number(fd), kernel_key(fd)),
    };
    if op == EPOLL_CTL_ADD
        && let Some(inner) = set_of(fd)
        && reaches(inner, idx, 0)
    {
        return -ELOOP;
    }
    if !enter(idx) {
        return -EBADF;
    }
    let ret = match (op, find(idx, target.1)) {
        (EPOLL_CTL_ADD, Some(slot)) if live_here(idx, slot) => -EEXIST,
        (EPOLL_CTL_ADD, dead) => {
            if let Some(slot) = dead {
                leave_dead(idx, slot);
            }
            add(idx, fd, target.0, target.1, events, data)
        }
        (_, Some(slot)) if live_here(idx, slot) => {
            if op == EPOLL_CTL_DEL {
                del(idx, slot)
            } else {
                modify(idx, fd, slot, target.0, events, data)
            }
        }
        _ => -ENOENT,
    };
    if ret == 0 {
        wake(idx);
    }
    leave(idx);
    ret
}

/// Whether set `from` names set `to`, itself or through the sets it nests
/// (Linux refuses a loop with ELOOP, a path deeper than 5 too).
fn reaches(from: u16, to: u16, depth: u32) -> bool {
    if from == to || depth >= 5 {
        return true;
    }
    if !enter(from) {
        return false;
    }
    let mut found = false;
    each_entry(from, |_, _, target| {
        if let Target::Number(n) = target
            && let Some(inner) = set_of(n)
        {
            found |= reaches(inner, to, depth + 1);
        }
    });
    leave(from);
    found
}

/// The slot of the entry naming `key`.
fn find(idx: u16, key: u64) -> Option<usize> {
    let page = page(idx);
    (0..high(page)).find(|&slot| {
        let entry = &page.entries[slot];
        entry.tag.load(Ordering::Acquire) & USED != 0 && entry.key.load(Ordering::Acquire) == key
    })
}

/// Whether entry `slot` names something in this process.
fn live_here(idx: u16, slot: usize) -> bool {
    let entry = &page(idx).entries[slot];
    resolve(
        idx,
        slot,
        entry.tag.load(Ordering::Acquire),
        entry.key.load(Ordering::Acquire),
    )
    .is_some()
}

/// Remove entry `slot`, dead in this process, before its number is added
/// again (another sharer's number is not this one's object any more here).
fn leave_dead(idx: u16, slot: usize) {
    let page = page(idx);
    let entry = &page.entries[slot];
    let held = plock(page);
    let tag = entry.tag.load(Ordering::Acquire);
    if tag & USED != 0 {
        entry.tag.store(tag & 0xff, Ordering::Release);
    }
    punlock(page, held);
    SETS[idx as usize].mine[slot].store(EMPTY, Ordering::Release);
}

fn add(idx: u16, fd: u64, target: Target, key: u64, events: u32, data: u64) -> i64 {
    let handle = match target {
        Target::Object(obj) => match eventfd::pin(obj, fd) {
            Ok(_) => true,
            Err(errno) => return errno,
        },
        Target::Number(_) => false,
    };
    let page = page(idx);
    let held = plock(page);
    let claimed = (0..CAP).find_map(|slot| {
        let entry = &page.entries[slot];
        let tag = entry.tag.load(Ordering::Acquire);
        if tag & (USED | CLAIMING) != 0 {
            return None;
        }
        let generation = (tag + 1) & 0xff;
        entry
            .tag
            .compare_exchange(
                tag,
                CLAIMING | generation,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .ok()
            .map(|_| (slot, generation))
    });
    let Some((slot, generation)) = claimed else {
        punlock(page, held);
        if let Target::Object(obj) = target {
            eventfd::unpin(obj);
        }
        return -ENOSPC;
    };
    let entry = &page.entries[slot];
    let seen = match target {
        Target::Object(obj) => eventfd::state(obj).map_or(0, |(_, now)| now),
        Target::Number(_) => 0,
    };
    entry.events.store(events, Ordering::Release);
    entry.data.store(data, Ordering::Release);
    entry.key.store(key, Ordering::Release);
    entry.seen.store(seen, Ordering::Release);
    entry.flags.store(FRESH, Ordering::Release);
    entry.owner.store(owner(), Ordering::Release);
    entry.tag.store(USED | generation, Ordering::Release);
    page.high.fetch_max(slot as u32 + 1, Ordering::AcqRel);
    punlock(page, held);
    let set = &SETS[idx as usize];
    match target {
        Target::Object(obj) => {
            let word = word(generation, obj);
            set.cache[slot].store(word, Ordering::Release);
            let old = set.mine[slot].swap(if handle { word } else { EMPTY }, Ordering::AcqRel);
            if old != EMPTY {
                eventfd::unpin(word_obj(old));
            }
        }
        Target::Number(n) => {
            set.mine[slot].store(EMPTY, Ordering::Release);
            watch(n);
        }
    }
    0
}

fn del(idx: u16, slot: usize) -> i64 {
    let page = page(idx);
    let entry = &page.entries[slot];
    let held = plock(page);
    let tag = entry.tag.load(Ordering::Acquire);
    if tag & USED != 0 {
        entry.tag.store(tag & 0xff, Ordering::Release);
    }
    punlock(page, held);
    let set = &SETS[idx as usize];
    set.cache[slot].store(EMPTY, Ordering::Release);
    let mine = set.mine[slot].swap(EMPTY, Ordering::AcqRel);
    if mine != EMPTY {
        eventfd::unpin(word_obj(mine));
    }
    0
}

fn modify(idx: u16, fd: u64, slot: usize, target: Target, events: u32, data: u64) -> i64 {
    let page = page(idx);
    let entry = &page.entries[slot];
    if let Target::Object(obj) = target
        && eventfd::handle(obj) < 0
    {
        // The entry is another process's (SCM_RIGHTS): this one waits too.
        if let Err(errno) = eventfd::pin(obj, fd) {
            return errno;
        }
        let word = word(entry.tag.load(Ordering::Acquire), obj);
        if SETS[idx as usize].mine[slot]
            .compare_exchange(EMPTY, word, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            eventfd::unpin(obj);
        }
    }
    let held = plock(page);
    let seen = match target {
        Target::Object(obj) => eventfd::state(obj).map_or(0, |(_, now)| now),
        Target::Number(_) => 0,
    };
    entry.events.store(events, Ordering::Release);
    entry.data.store(data, Ordering::Release);
    entry.seen.store(seen, Ordering::Release);
    entry.flags.store(FRESH, Ordering::Release);
    punlock(page, held);
    0
}

/// epoll_pwait2's timeout (its fourth argument, a timespec) as epoll_pwait's
/// milliseconds, rounded up; a null one waits without limit. An invalid
/// timespec is EINVAL; one the caller cannot read is the caller's fault, as
/// for the other arrays the libOS reads. The dispatch then serves the call
/// as epoll_pwait, a vfork child's included.
pub(super) fn pwait2_timeout(ts: u64) -> Result<u64, i64> {
    if ts == 0 {
        return Ok(-1i64 as u64);
    }
    // SAFETY: the caller's struct timespec (a fault is the caller's).
    let [sec, nsec] = unsafe { (ts as *const [i64; 2]).read_unaligned() };
    match rules::pwait2_timeout_ms(sec, nsec) {
        Some(ms) => Ok(ms as u64),
        None => Err(-EINVAL),
    }
}

/// epoll_pwait (stages 4b, EP): armed and waited for on the WaitSet. A
/// vfork child's arrives in `child_wait`.
pub(super) fn pwait(epfd: u64, events: u64, max: u64, timeout: u64, mask: u64, size: u64) -> i64 {
    arm_pwait(epfd, epfd, events, max, timeout, mask, size)
}

/// epoll_pwait of set number `epfd` (`own`: the number this memory's
/// tables know it by): the set's objects are armed, its libOS objects
/// announced and looked at again before the thread waits. A zero timeout is
/// one scan.
#[allow(clippy::too_many_arguments)]
fn arm_pwait(
    epfd: u64,
    own: u64,
    events: u64,
    max: u64,
    timeout: u64,
    mask: u64,
    size: u64,
) -> i64 {
    let max = max as i32;
    let timeout = i64::from(timeout as i32);
    // Linux's order: the count, the output array, then the set.
    if max <= 0 {
        return -EINVAL;
    }
    if events == 0 {
        return -EFAULT;
    }
    let Some(idx) = set_of(own) else {
        return not_a_set(epfd);
    };
    let (sigmask, sigsetsize) = match wait_mask(mask, size) {
        Ok(mask) => mask,
        Err(errno) => return errno,
    };
    if !enter(idx) {
        return -EBADF;
    }
    let page = page(idx);
    page.sleepers.fetch_add(1, Ordering::AcqRel);
    let deadline = rules::deadline_ms(cntvct(), cntfrq(), timeout);
    let mut plan = Plan::new();
    let mut announced = Armed::new();
    let mut hints = 0;
    let mut spurious = 0;
    let result = loop {
        plan.n = 0;
        plan.add_set(idx, TOP);
        // A change of the set by another thread rings its number.
        plan.push(epfd as i64, WANT_EDGE_V1, From::Bell);
        let expired = deadline.is_some_and(|d| cntvct() >= d);
        let scan = objects_ready(idx) || expired;
        let mut req = plan.request(hints);
        if scan {
            req.flags = FLAG_SCAN_ONLY_V1;
        } else {
            announced.arm_set(idx);
            req.flags = FLAG_SIGNAL_V1;
            req.sigmask = sigmask;
            req.sigsetsize = sigsetsize;
        }
        match arm::arm(OP_POLL_V1, &req) {
            Arming::Ready => {}
            Arming::Error(errno) => break errno,
            Arming::Refused => break -ENOSYS,
            Arming::Enrolled => {
                // The Kernel judged its objects not ready: an edge-triggered
                // entry's next readiness is a new fact.
                let current = settle_levels(idx, &plan);
                // Looked at again after enrolling: a write after this wakes us.
                if current && !objects_ready(idx) {
                    hints = arm::wait(deadline);
                }
                announced.disarm();
                // Something changed: every entry is judged again.
                plan.quiet = [false; CAP];
                continue;
            }
        }
        announced.disarm();
        let n = fill(idx, &mut plan, events, max as usize);
        if n > 0 || scan {
            break n as i64;
        }
        // Only facts no entry reports: those entries wait on edge now.
        hints = 0;
        spurious += 1;
        if spurious >= SPURIOUS_MAX {
            break 0;
        }
    };
    announced.disarm();
    page.sleepers.fetch_sub(1, Ordering::AcqRel);
    leave(idx);
    result
}

/// An entry of a ppoll array or a pselect6 set the libOS serves.
#[derive(Clone, Copy)]
enum Own {
    /// An object (pollfd index, object).
    Object(usize, u16),
    /// An epoll set (pollfd index, set).
    Set(usize, u16),
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Timespec {
    sec: i64,
    nsec: i64,
}

/// `struct pollfd`.
#[repr(C)]
#[derive(Clone, Copy)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

fn pollfd_at(fds: u64, i: usize) -> *mut PollFd {
    (fds + 8 * i as u64) as *mut PollFd
}

/// ppoll of the application, or of the libOS for a call it serves (a
/// SEQPACKET wait): armed and waited for on the WaitSet. In a vfork child
/// the parent's tables are not read (its descriptors are the Kernel's).
pub(super) fn ppoll(fds: u64, nfds: u64, tmo: u64, mask: u64, size: u64) -> i64 {
    let own = super::clone::child().is_none();
    arm_poll(fds, nfds, tmo, mask, size, own)
}

/// What the libOS answers for ppoll entry `i` it serves itself.
fn own_revents(plan: &Plan, own: Own, events: u16) -> u16 {
    match own {
        Own::Object(_, obj) => {
            eventfd::state(obj).map_or(0, |(ready, _)| rules::poll_revents(events, ready))
        }
        Own::Set(i, idx) => {
            let kernel = (0..plan.n).any(|k| {
                matches!(plan.from[k], From::Entry { outer, .. } if outer as usize == i % 256)
                    && plan.objs[k].ready & !READY_CLOSED_V1 != 0
            });
            if u32::from(events) & rules::POLLIN != 0 && (kernel || objects_ready(idx)) {
                rules::POLLIN as u16
            } else {
                0
            }
        }
    }
}

/// A ppoll armed on `nfds` entries at `fds` (the caller's array, or one the
/// libOS built for pselect6): the Kernel's objects with their events; with
/// `own`, an object's number on edge (the libOS judges it), an epoll set's
/// objects (its Kernel objects judged, its libOS objects on edge) and its
/// number on edge. A zero timeout is one scan.
fn arm_poll(fds: u64, nfds: u64, tmo: u64, mask: u64, size: u64, own: bool) -> i64 {
    if nfds > OBJ_MAX as u64 {
        // More than the arming carries is above any RLIMIT_NOFILE here.
        return -EINVAL;
    }
    if nfds != 0 && fds == 0 {
        return -EFAULT;
    }
    let deadline = if tmo == 0 {
        None
    } else {
        // SAFETY: the caller's timespec (a fault is the caller's).
        let ts = unsafe { (tmo as *const Timespec).read_unaligned() };
        if ts.sec < 0 || !(0..1_000_000_000).contains(&ts.nsec) {
            return -EINVAL;
        }
        rules::deadline_ts(cntvct(), cntfrq(), ts.sec, ts.nsec)
    };
    let (sigmask, sigsetsize) = match wait_mask(mask, size) {
        Ok(mask) => mask,
        Err(errno) => return errno,
    };
    let mut owned = [Own::Object(0, NO_OBJ); CAP];
    let mut n_owned = 0;
    let mut plan = Plan::new();
    let mut overflow = false;
    for i in 0..nfds as usize {
        // SAFETY: the array of `nfds` entries (a fault is the caller's).
        let pfd = unsafe { pollfd_at(fds, i).read_unaligned() };
        let fd = i64::from(pfd.fd);
        if fd < 0 {
            continue;
        }
        let mine = if own && n_owned < CAP {
            if let Some(obj) = eventfd::index_of(fd as u64) {
                Some(Own::Object(i, obj))
            } else {
                set_of(fd as u64)
                    .filter(|&idx| i < TOP as usize && enter(idx))
                    .map(|idx| Own::Set(i, idx))
            }
        } else {
            None
        };
        match mine {
            Some(o) => {
                owned[n_owned] = o;
                n_owned += 1;
                if let Own::Set(_, idx) = o {
                    plan.add_set(idx, (i % 256) as u8);
                }
                overflow |= !plan.push(fd, WANT_EDGE_V1, From::Bell);
            }
            None => {
                let want = rules::want_of(u32::from(pfd.events as u16));
                overflow |= !plan.push(fd, want, From::Poll(i as u16));
            }
        }
    }
    let owned = &owned[..n_owned];
    let events_at = |i: usize| -> u16 {
        // SAFETY: as above.
        unsafe { pollfd_at(fds, i).read_unaligned() }.events as u16
    };
    let own_ready = |plan: &Plan| {
        owned.iter().any(|&o| {
            let i = match o {
                Own::Object(i, _) | Own::Set(i, _) => i,
            };
            own_revents(plan, o, events_at(i)) != 0
        })
    };
    let mut announced = Armed::new();
    let mut hints = 0;
    let result = if overflow {
        -EINVAL
    } else {
        loop {
            let scan = own_ready(&plan) || deadline.is_some_and(|d| cntvct() >= d);
            let mut req = plan.request(hints);
            if scan {
                req.flags = FLAG_SCAN_ONLY_V1;
            } else {
                for &o in owned {
                    match o {
                        Own::Object(_, obj) => announced.arm(obj),
                        Own::Set(_, idx) => announced.arm_set(idx),
                    }
                }
                req.flags = FLAG_SIGNAL_V1;
                req.sigmask = sigmask;
                req.sigsetsize = sigsetsize;
            }
            match arm::arm(OP_POLL_V1, &req) {
                Arming::Ready => {}
                Arming::Error(errno) => break errno,
                Arming::Refused => break -ENOSYS,
                Arming::Enrolled => {
                    // Looked at again after enrolling: a write after this wakes us.
                    if !own_ready(&plan) {
                        hints = arm::wait(deadline);
                    }
                    announced.disarm();
                    continue;
                }
            }
            announced.disarm();
            // Every entry's revents: the Kernel's facts in poll bits, the
            // libOS's own answers, 0 for a negative number.
            let mut count = 0;
            for i in 0..nfds as usize {
                // SAFETY: the array.
                let pfd = unsafe { pollfd_at(fds, i).read_unaligned() };
                let revents = if pfd.fd < 0 {
                    0
                } else if let Some(&o) = owned.iter().find(|&&o| match o {
                    Own::Object(j, _) | Own::Set(j, _) => j == i,
                }) {
                    own_revents(&plan, o, pfd.events as u16)
                } else {
                    (0..plan.n)
                        .find(|&k| matches!(plan.from[k], From::Poll(j) if j as usize == i))
                        .map_or(0, |k| rules::bits_of(plan.objs[k].ready) as u16)
                };
                // SAFETY: the array.
                unsafe { (&raw mut (*pollfd_at(fds, i)).revents).write_unaligned(revents as i16) };
                if revents != 0 {
                    count += 1;
                }
            }
            break count;
        }
    };
    announced.disarm();
    for &o in owned {
        if let Own::Set(_, idx) = o {
            leave(idx);
        }
    }
    result
}

/// pselect6, served as a ppoll on the descriptors its sets name. The
/// application's pselect6 reaches here only through the redirect, after a
/// Linux syscall filter judged it. With `own`, the libOS's objects in the
/// sets are served (`arm_poll`).
pub(super) fn pselect6(nfds: u64, r: u64, w: u64, e: u64, tmo: u64, sig: u64, own: bool) -> i64 {
    let n = match select_count(nfds as i64, [r, w, e]) {
        Ok(n) => n,
        Err(errno) => return errno,
    };
    let words = n.div_ceil(64);
    let sets = [r, w, e];
    let mut bits = [[0u64; SELECT_MAX / 64]; 3];
    for (k, &set) in sets.iter().enumerate() {
        if set != 0 {
            for (j, word) in bits[k][..words].iter_mut().enumerate() {
                // SAFETY: the caller's fd_set of at least `nfds` bits (a fault is the caller's).
                *word = unsafe { ((set + 8 * j as u64) as *const u64).read_unaligned() };
            }
        }
    }
    // The signal mask argument: { const sigset_t *ss; size_t ss_len; }.
    let (mask, size) = if sig == 0 {
        (0, 0)
    } else {
        // SAFETY: the caller's pair of words (a fault is the caller's).
        unsafe {
            (
                (sig as *const u64).read_unaligned(),
                (sig as *const u64).add(1).read_unaligned(),
            )
        }
    };
    let mut fds = [PollFd {
        fd: -1,
        events: 0,
        revents: 0,
    }; SELECT_MAX];
    let mut count = 0;
    for fd in 0..n {
        let want = [0, 1, 2].map(|k| rules::fd_isset(&bits[k][..words], fd));
        if want.iter().any(|&b| b) {
            let events = (if want[0] { rules::POLLIN } else { 0 })
                | (if want[1] { rules::POLLOUT } else { 0 })
                | (if want[2] { rules::EPOLLPRI } else { 0 });
            fds[count] = PollFd {
                fd: fd as i32,
                events: events as i16,
                revents: 0,
            };
            count += 1;
        }
    }
    let array = (&raw mut fds) as u64;
    let ret = arm_poll(array, count as u64, tmo, mask, size, own);
    if is_error(ret) {
        return ret;
    }
    let mut ready = [[0u64; SELECT_MAX / 64]; 3];
    let mut total = 0;
    for pfd in &fds[..count] {
        let revents = pfd.revents as u16 as u32;
        if revents & rules::POLLNVAL != 0 {
            return -EBADF;
        }
        let (rd, wr, ex) = rules::select_ready(revents);
        let events = pfd.events as u16 as u32;
        for (k, on) in [
            events & rules::POLLIN != 0 && rd,
            events & rules::POLLOUT != 0 && wr,
            events & rules::EPOLLPRI != 0 && ex,
        ]
        .into_iter()
        .enumerate()
        {
            if on {
                rules::fd_put(&mut ready[k][..words], pfd.fd as usize, true);
                total += 1;
            }
        }
    }
    for (k, &set) in sets.iter().enumerate() {
        if set != 0 {
            for (j, &word) in ready[k][..words].iter().enumerate() {
                // SAFETY: the caller's fd_set, as above.
                unsafe { ((set + 8 * j as u64) as *mut u64).write_unaligned(word) };
            }
        }
    }
    total
}

/// The descriptors a pselect6 of `nfds` looks at: negative is EINVAL; past
/// `SELECT_MAX` the sets must name no descriptor there (Linux looks only at
/// the open table, which a set beyond it cannot name here), else EINVAL.
fn select_count(nfds: i64, sets: [u64; 3]) -> Result<usize, i64> {
    if nfds < 0 {
        return Err(-EINVAL);
    }
    let n = nfds as usize;
    if n <= SELECT_MAX {
        return Ok(n);
    }
    let words = n.div_ceil(64);
    for set in sets.into_iter().filter(|&set| set != 0) {
        for j in SELECT_MAX / 64..words {
            // SAFETY: the caller's fd_set of `nfds` bits (a fault is the caller's).
            let word = unsafe { ((set + 8 * j as u64) as *const u64).read_unaligned() };
            let bits = if (j + 1) * 64 > n {
                word & ((1u64 << (n % 64)) - 1)
            } else {
                word
            };
            if bits != 0 {
                return Err(-EINVAL);
            }
        }
    }
    Ok(SELECT_MAX)
}

/// A vfork child's epoll_pwait, ppoll or pselect6 (`clone.rs`): armed and
/// waited for on the WaitSet. Its descriptors are judged by the Kernel
/// alone (an eventfd's number by its doorbell); its epoll number names the
/// set its view resolves it to, whose tables it reads.
pub(super) fn child_wait(
    view: ChildView,
    nr: u64,
    a: u64,
    b: u64,
    c: u64,
    d: u64,
    e: u64,
    f: u64,
) -> i64 {
    match nr {
        NR_EPOLL_PWAIT => match view.resolve(a) {
            Some(own) => arm_pwait(a, own, b, c, d, e, f),
            None => not_a_set(a),
        },
        NR_PPOLL => arm_poll(a, b, c, d, e, false),
        _ => pselect6(a, b, c, d, e, f, false),
    }
}

/// What an exec hands over of the sets.
pub(super) enum Survivor {
    /// The handle of an object this process pinned in a surviving set.
    Handle(u16),
    /// A surviving epoll number, its set's page and its hidden end `W`.
    Set(i32, i32, i32),
}

/// The sets whose numbers survive an exec (no close-on-exec), each after
/// the handles of the objects this process pinned in it. A vfork child
/// (`view`) hands over the sets of its own numbers; it reads the tables only.
pub(super) fn surviving(view: Option<ChildView>, mut each: impl FnMut(Survivor)) {
    if !any() {
        return;
    }
    let lost = |n: i32| view.is_some_and(|v| v.lost(n as u64));
    for n in 0..MAX_NUMBER as u64 {
        let shared_number = match view {
            Some(view) => view.resolve(n),
            None => Some(n),
        };
        let Some(idx) = shared_number.and_then(set_of) else {
            continue;
        };
        if !eventfd::survives_exec(n) {
            continue;
        }
        let set = &SETS[idx as usize];
        let (memfd, w) = (memfd_of(set), w_of(set));
        if memfd < 0 || w < 0 || lost(memfd) || lost(w) {
            continue;
        }
        for word in &set.mine {
            let mine = word.load(Ordering::Acquire);
            if mine != EMPTY && word_obj(mine) != DEAD {
                each(Survivor::Handle(word_obj(mine)));
            }
        }
        each(Survivor::Set(n as i32, memfd, w));
    }
}

/// The exec failed: the sets' hidden numbers are close-on-exec again (in a
/// vfork child, those it still holds).
pub(super) fn exec_failed(view: Option<ChildView>) {
    for set in &SETS {
        if set.state.load(Ordering::Acquire) == LIVE {
            for hidden in [memfd_of(set), w_of(set)] {
                if hidden >= 0 && !view.is_some_and(|v| v.lost(hidden as u64)) {
                    svc6(
                        NR_FCNTL,
                        hidden as u64,
                        eventfd::F_SETFD,
                        eventfd::FD_CLOEXEC,
                        0,
                        0,
                        0,
                    );
                }
            }
        }
    }
}

/// In an image entered by exec: take over the set a hand-off entry names.
pub(super) fn take_over(epfd: i32, memfd: i32, w: i32) {
    let bad = |n: i32| n < 0 || n as usize >= MAX_NUMBER;
    if bad(epfd) || bad(memfd) || bad(w) {
        return;
    }
    // Another surviving number of a set already taken over.
    if let Some(idx) = SETS
        .iter()
        .position(|s| s.state.load(Ordering::Acquire) == LIVE && memfd_of(s) == memfd)
    {
        add_number(epfd as u64, idx as u16);
        return;
    }
    let address = super::memory::own_map(
        eventfd::PAGE,
        eventfd::PROT_RW,
        eventfd::MAP_SHARED,
        memfd as u64,
        0,
    );
    if is_error(address) {
        return;
    }
    // SAFETY: a mapped page of PAGE bytes.
    if unsafe { (address as *const u64).read() } != SET_MAGIC {
        super::memory::own_unmap(address as u64, eventfd::PAGE);
        return;
    }
    let Some(idx) = publish(epfd as u64, address as u64, memfd, w) else {
        super::memory::own_unmap(address as u64, eventfd::PAGE);
        return;
    };
    for hidden in [memfd, w] {
        svc6(
            NR_FCNTL,
            hidden as u64,
            eventfd::F_SETFD,
            eventfd::FD_CLOEXEC,
            0,
            0,
            0,
        );
        eventfd::mark_hidden(hidden);
    }
    // The handed-over objects of its entries stay while the set holds them;
    // the Kernel numbers its entries name are this image's too.
    let set = &SETS[idx as usize];
    let page = page(idx);
    for slot in 0..high(page) {
        let entry = &page.entries[slot];
        let tag = entry.tag.load(Ordering::Acquire);
        if tag & USED == 0 {
            continue;
        }
        let key = entry.key.load(Ordering::Acquire);
        if let Some(n) = key_number(key) {
            watch(n);
        } else if let Some(obj) = eventfd::find_key(key)
            && eventfd::pin_handed(obj)
        {
            set.mine[slot].store(word(tag, obj), Ordering::Release);
        }
    }
}
