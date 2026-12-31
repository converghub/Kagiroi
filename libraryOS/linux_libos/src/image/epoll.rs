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
//! A native eventfd registration follows the open description through
//! aliasing and fork. Its private enrollment handle does not keep the
//! original description alive. Final close retires the registration even
//! if no one waits on the set.
//!
//! For other Kernel objects a number this process closes (close, dup3 onto it,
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
//! waits use its own snapshot of the set numbers (`child_wait`). Edges that differ from
//! Linux's: an empty datagram that comes while others are unread is none; a
//! Unix socket's peer that reads makes none while there was room before;
//! another process receiving from a shared number may make one more, and so
//! may a network socket's peer that reads, while bytes are unread here; the
//! processes sharing a network socket share its bell's count, so that one of
//! them that leaves bytes unread may miss one.
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use linux_libos::wait_rules::{
    self as rules, EPOLL_CTL_ADD, EPOLL_CTL_DEL, EPOLL_CTL_MOD, NumberView, Registration,
};

use abi::poll_arm::{
    FLAG_SCAN_ONLY_V1, FLAG_SIGNAL_V1, OP_POLL_V1, ObjectV1, READY_CLOSED_V1, READY_READ_V1,
    RequestV1, WANT_EDGE_V1,
};

use super::arm::{self, Arming};
use super::clone::ChildView;
use super::eventfd::{self, MAX_NUMBER, MAX_OBJ};
use super::numbers::{Numbers, SetNumbers};
use super::svc6;

pub(super) const NR_EPOLL_CREATE1: u64 = 20;
pub(super) const NR_EPOLL_CTL: u64 = 21;
pub(super) const NR_EPOLL_PWAIT: u64 = 22;
pub(super) const NR_EPOLL_PWAIT2: u64 = 441;
pub(super) const NR_PSELECT6: u64 = 72;
pub(super) const NR_PPOLL: u64 = 73;
const NR_DUP: u64 = 23;
const NR_FCNTL: u64 = 25;
const NR_CLOSE: u64 = 57;
const NR_RANDOM_BYTES: u64 = abi::syscall::SYS_EXO_RANDOM_BYTES_V1 as u64;
const F_DUPFD: u64 = 0;
const O_CLOEXEC: u64 = 0x8_0000;

const EBADF: i64 = 9;
const EAGAIN: i64 = 11;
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
const _: () = assert!(MAX_SETS <= u64::BITS as usize);
const SET_MAGIC: u64 = u64::from_le_bytes(*b"KGEPSET2");
/// `Entry::tag`: publication bits, the alias number for shared objects
/// (`wait_rules::registration_number`), and the generation in the low byte.
const USED: u32 = 1 << 31;
const CLAIMING: u32 = 1 << 30;
/// `Entry::flags`: fresh after ADD, MOD or observing a nested set empty; disabled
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
const SELECT_MAX: usize = linux_libos::linux_values::SELECT_MAX;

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
    /// Last reported event generations, a nested set's revision, or
    /// what it knows of a Kernel object (`rules::sampled_level`).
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
    /// Changes of registration, including MOD. This occupies two of
    /// the reserved words, keeping the shared entry layout unchanged.
    revision: AtomicU64,
    _reserved: [u32; 6],
    entries: [Entry; CAP],
}

const _: () = assert!(core::mem::size_of::<SetPage>() <= eventfd::PAGE as usize);
const _: () = assert!(core::mem::offset_of!(SetPage, id) == 16);
const _: () = assert!(core::mem::offset_of!(SetPage, entries) == 64);

impl SetPage {
    fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    /// Publish before dropping the page lock.
    fn changed(&self) {
        self.revision.fetch_add(1, Ordering::Release);
    }
}

impl Entry {
    fn registration(&self) -> Registration {
        Registration {
            tag: self.tag.load(Ordering::Acquire),
            key: self.key.load(Ordering::Acquire),
        }
    }
}

/// A set as this process holds it.
struct LocalSet {
    /// Publication and the users of the page share one atomic transition.
    state: rules::SetLease,
    page: AtomicU64,
    /// The page's hidden number + 1 (0: none).
    memfd: AtomicU32,
    /// The hidden end `W` + 1 that rings the set's number (0: none).
    w: AtomicU32,
    /// Numbers of this process referring to the set.
    refs: AtomicU32,
    /// One bit per shared-memory child inheriting this set. An issuer
    /// may close or reuse the last number while a sibling child runs.
    loans: AtomicU32,
    /// Per slot: the object this process pinned for it, or `DEAD` (the same form).
    mine: [AtomicU32; CAP],
}

static SETS: [LocalSet; MAX_SETS] = [const {
    LocalSet {
        state: rules::SetLease::new(),
        page: AtomicU64::new(0),
        memfd: AtomicU32::new(0),
        w: AtomicU32::new(0),
        refs: AtomicU32::new(0),
        loans: AtomicU32::new(0),
        mine: [const { AtomicU32::new(EMPTY) }; CAP],
    }
}; MAX_SETS];
/// Set per number (`NO_SET` for every other number).
static SET_OF: SetNumbers<MAX_NUMBER> = SetNumbers::new();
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
    rules::kernel_number(key)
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

/// A private fork has no sibling issuers or waiters in this address
/// space. The shared entries its parent added are still not its own.
pub(super) fn after_fork() {
    OWNER.store(0, Ordering::Release);
    SLOCK.store(0, Ordering::Release);
    for set in &SETS {
        if set.state.after_fork() {
            finish_set(set);
        }
    }
    release_loans(u32::MAX);
    if any() {
        eventfd::each_number(None, &SET_OF.high, |n| {
            if set_of(n).is_some() && !inherited_bell(n) {
                forget_number(n);
            }
        });
    }
}

fn watch(n: u64) {
    if (n as usize) < MAX_NUMBER {
        WATCHED[n as usize / 64].fetch_or(1 << (n % 64), Ordering::AcqRel);
    }
}

/// The bitmap accelerates common numbers. Above it, inspect the
/// bounded set pages themselves, including entries a sharer installed.
fn watched(n: u64, clear: bool) -> bool {
    let Some(slot) = WATCHED.get(n as usize / 64) else {
        return n < linux_libos::linux_values::NOFILE_LIMIT;
    };
    let bit = 1 << (n % 64);
    let bits = if clear {
        slot.fetch_and(!bit, Ordering::AcqRel)
    } else {
        slot.load(Ordering::Acquire)
    };
    bits & bit != 0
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

/// An exec that ends the other threads holds the sets meanwhile.
pub(super) fn hold() {
    slock();
}

pub(super) fn free() {
    sunlock();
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

fn set_index(slot: u8) -> Option<u16> {
    (slot != NO_SET && (slot as usize) <= MAX_SETS).then(|| u16::from(slot - 1))
}

fn set_of(fd: u64) -> Option<u16> {
    if !any() {
        return None;
    }
    set_index(SET_OF.get(fd))
}

/// A shared child resolves its own copies of both the epoll number and
/// any nested epoll numbers. Its parent may already have reused a number.
fn wait_set_of(child: Option<ChildView>, fd: u64) -> Option<u16> {
    match child {
        Some(view) => inherited(view, fd),
        None => set_of(fd),
    }
}

fn number_view(child: Option<ChildView>, n: u64) -> NumberView {
    match child {
        Some(view) => NumberView::Child(view.resolve(n)),
        None => NumberView::Local,
    }
}

/// Before dup3 can replace a high number. Close and number reuse must
/// never allocate, including when the current soft bound has fallen.
pub(super) fn reserve(n: u64) -> bool {
    SET_OF.reserve(n)
}

fn page(idx: u16) -> &'static SetPage {
    // SAFETY: a set's page stays mapped while the caller is inside it (`enter`).
    unsafe { &*(SETS[idx as usize].page.load(Ordering::Acquire) as *const SetPage) }
}

/// Enter a live set (its page stays mapped until `leave`).
fn enter(idx: u16) -> bool {
    SETS[idx as usize].state.enter()
}

fn leave(idx: u16) {
    let set = &SETS[idx as usize];
    if set.state.leave() {
        finish_set(set);
    }
}

/// The set's lock, given up after a bounded wait (a sharer may hold it
/// forever). Never consume a report or rewrite the shared entry unlocked.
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
    if r < 0 || r as u64 >= linux_libos::linux_values::NOFILE_LIMIT {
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
    new.revision
        .store(u64::from(id.max(1)) << 48, Ordering::Relaxed);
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
    if !reserve(epfd) {
        return None;
    }
    slock();
    let Some(idx) = SETS.iter().position(|s| s.state.free()) else {
        sunlock();
        return None;
    };
    let set = &SETS[idx];
    for word in &set.mine {
        word.store(EMPTY, Ordering::Relaxed);
    }
    set.page.store(address, Ordering::Release);
    set.memfd.store(memfd as u32 + 1, Ordering::Release);
    set.w.store((w + 1).max(0) as u32, Ordering::Release);
    set.refs.store(1, Ordering::Release);
    set.loans.store(0, Ordering::Release);
    set.state.publish();
    let old = SET_OF.replace(epfd, idx as u8 + 1);
    SET_COUNT.fetch_add(1, Ordering::AcqRel);
    let dead = old != NO_SET && drop_ref(u16::from(old - 1));
    sunlock();
    if dead {
        retire(u16::from(old - 1));
    }
    Some(idx as u16)
}

/// One number less for set `idx` (under SLOCK). A child's inherited
/// number can outlive the last local one, even on a failed exec.
fn drop_ref(idx: u16) -> bool {
    let set = &SETS[idx as usize];
    set.refs.fetch_sub(1, Ordering::AcqRel) == 1 && retire_if_idle(set)
}

/// Under SLOCK. Keep the slot unavailable until retire has released the
/// local handles, even if the last concurrent waiter leaves meanwhile.
fn retire_if_idle(set: &LocalSet) -> bool {
    if set.refs.load(Ordering::Acquire) != 0 || set.loans.load(Ordering::Acquire) != 0 {
        return false;
    }
    if !set.state.retire() {
        return false;
    }
    SET_COUNT.fetch_sub(1, Ordering::AcqRel);
    true
}

/// Wake a waiter after releasing SLOCK, then withdraw the closer's use.
/// Another call may still be publishing a pin or using a hidden number.
fn retire(idx: u16) {
    wake(idx);
    leave(idx);
}

/// Exactly one retiring user reaches here, after all other users left.
/// Keep the slot unavailable until even the mapping has been released.
fn finish_set(set: &LocalSet) {
    for word in &set.mine {
        let mine = word.swap(EMPTY, Ordering::AcqRel);
        if mine != EMPTY && word_obj(mine) != DEAD {
            eventfd::unpin(word_obj(mine));
        }
    }
    for word in [&set.memfd, &set.w] {
        let hidden = word.swap(0, Ordering::AcqRel) as i32 - 1;
        if hidden >= 0 {
            eventfd::unmark_hidden(hidden);
            svc6(NR_CLOSE, hidden as u64, 0, 0, 0, 0, 0);
        }
    }
    let address = set.page.swap(0, Ordering::AcqRel);
    if address != 0 {
        super::memory::own_unmap(address, eventfd::PAGE);
    }
    set.state.finish();
}

/// `n` is reserved and now refers to set `idx` too.
fn add_number(n: u64, idx: u16, source: Option<u64>) {
    slock();
    if !SETS[idx as usize].state.live() || source.is_some_and(|fd| set_of(fd) != Some(idx)) {
        sunlock();
        return;
    }
    SETS[idx as usize].refs.fetch_add(1, Ordering::AcqRel);
    let old = SET_OF.replace(n, idx as u8 + 1);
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
    let old = SET_OF.replace(n, NO_SET);
    let dead = old != NO_SET && drop_ref(u16::from(old - 1));
    sunlock();
    if dead {
        retire(u16::from(old - 1));
    }
}

/// `new` is now a copy of `old` at the Kernel (dup, dup3, F_DUPFD).
pub(super) fn copy_number(old: u64, new: u64) {
    if let Some(idx) = set_of(old) {
        add_number(new, idx, Some(old));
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
    if !any() || !watched(n, false) || super::clone::child().is_some() {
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
            || !SETS[idx as usize].state.live()
            || !enter(idx)
        {
            continue;
        }
        let page = page(idx);
        if let Some(slot) = find(idx, key, n).filter(|&slot| interested(&page.entries[slot])) {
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
                    && SETS[idx as usize].mine[slot].load(Ordering::Acquire) != word(tag, DEAD)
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
    for n in first..=last.min(MAX_NUMBER as u64 - 1) {
        forget_number(n);
    }
    SET_OF
        .high
        .each(first.max(MAX_NUMBER as u64), last, |n, slot| {
            if slot.load(Ordering::Acquire) != 0 {
                forget_number(n);
            }
        });
}

/// A hidden number of the libOS moved (`eventfd::relocate`).
pub(super) fn relocated(from: i32, to: i32) {
    for set in &SETS {
        if !set.state.free() {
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
        _ => false,
    }
}

pub(super) fn number_call(nr: u64, a: u64, b: u64, c: u64) -> i64 {
    match nr {
        NR_CLOSE => {
            forget_number(a);
            svc6(NR_CLOSE, a, 0, 0, 0, 0, 0)
        }
        _ => {
            let ret = svc6(nr, a, b, c, 0, 0, 0);
            if !is_error(ret) {
                if !reserve(ret as u64) {
                    // dup and F_DUPFD created a new number. Only that
                    // number is discarded if its metadata cannot fit.
                    svc6(NR_CLOSE, ret as u64, 0, 0, 0, 0, 0);
                    return -ENOMEM;
                }
                copy_number(a, ret as u64);
            }
            ret
        }
    }
}

/// The application closes number `n` (close, dup3 onto it): the entries
/// this process added on it go, the others are dead here.
pub(super) fn closed(n: u64) {
    if !any() || super::clone::child().is_some() || !watched(n, true) {
        return;
    }
    let key = kernel_key(n);
    for idx in 0..MAX_SETS as u16 {
        if !SETS[idx as usize].state.live() || !enter(idx) {
            continue;
        }
        if let Some(slot) = find(idx, key, n) {
            leave_entry(idx, slot, n);
        }
        leave(idx);
    }
}

/// close_range without the close-on-exec flag.
pub(super) fn closed_range(first: u64, last: u64) {
    if !any() || super::clone::child().is_some() {
        return;
    }
    for n in first..=last.min(MAX_NUMBER as u64 - 1) {
        closed(n);
    }
    // One pass over actual registrations, never a scan up to the
    // maximum descriptor number, even for close_range(0, UINT_MAX).
    let from = first.max(MAX_NUMBER as u64);
    if from > last {
        return;
    }
    for idx in 0..MAX_SETS as u16 {
        if !SETS[idx as usize].state.live() || !enter(idx) {
            continue;
        }
        let page = page(idx);
        for slot in 0..high(page) {
            let entry = &page.entries[slot];
            if entry.tag.load(Ordering::Acquire) & USED != 0
                && let Some(n) = key_number(entry.key.load(Ordering::Acquire))
                && (from..=last).contains(&n)
            {
                leave_entry(idx, slot, n);
            }
        }
        leave(idx);
    }
}

/// Entry `slot` of set `idx` names a number this process no longer has: it
/// goes when this process added it, else it is dead here.
fn leave_entry(idx: u16, slot: usize, n: u64) {
    if super::clone::child().is_some() {
        return;
    }
    let page = page(idx);
    let entry = &page.entries[slot];
    let observed = entry.registration();
    if observed.tag & USED == 0 || key_number(observed.key) != Some(n) {
        return;
    }
    if !plock(page) {
        // A stalled sharer must not cause us to poll a replacement
        // descriptor. Quarantine only our own observed local binding.
        let set = &SETS[idx as usize];
        if entry.registration() == observed {
            // Never steal a pin, even if an ADD raced this fallback.
            let _ = set.mine[slot].compare_exchange(
                EMPTY,
                word(observed.tag, DEAD),
                Ordering::AcqRel,
                Ordering::Acquire,
            );
        }
        return;
    }
    let other = entry.owner.load(Ordering::Acquire) != owner();
    let old = detach_locked(idx, slot, observed, other);
    punlock(page, true);
    release_pin(old.unwrap_or(EMPTY));
}

/// What an entry names in this process.
#[derive(Clone, Copy)]
enum Target {
    /// A libOS object (eventfd).
    Object(u16),
    /// A Kernel object by its number.
    Number(u64),
}

/// Check local pins and discover registrations added by another sharer.
/// This may be the first local observation before a close or exec.
/// Also service a displaced pin when its old key is being closed.
fn collect_set(idx: u16, only: Option<u64>) -> Result<(), i64> {
    let page = page(idx);
    let set = &SETS[idx as usize];
    let mut result = Ok(());
    for slot in 0..high(page) {
        let reg = page.entries[slot].registration();
        let mine = set.mine[slot].load(Ordering::Acquire);
        let shared = reg.tag & USED != 0 && reg.key & 1 != 0 && only.is_none_or(|k| k == reg.key);
        let pinned = mine != EMPTY
            && word_obj(mine) != DEAD
            && (only.is_none() || eventfd::key(word_obj(mine)) == only);
        if (shared || pinned)
            && let Err(errno) = resolve(idx, slot, reg, None)
        {
            result = Err(errno);
        }
    }
    result
}

/// Only a normal process owns enrollment handles in its local table.
/// Continue servicing other slots if one registration is contended.
pub(super) fn collect(only: Option<u64>) -> Result<(), i64> {
    if !any() || super::clone::child().is_some() {
        return Ok(());
    }
    let mut result = Ok(());
    for idx in 0..MAX_SETS as u16 {
        if SETS[idx as usize].state.live() && enter(idx) {
            result = result.and(collect_set(idx, only));
            leave(idx);
        }
    }
    result
}

fn release_pin(old: u32) {
    if old != EMPTY && word_obj(old) != DEAD {
        eventfd::unpin(word_obj(old));
    }
}

/// Claim exactly the observed registration. The caller holds the page
/// lock and releases any displaced pin only after dropping that lock.
fn detach_locked(idx: u16, slot: usize, observed: Registration, dead: bool) -> Option<u32> {
    let page = page(idx);
    let entry = &page.entries[slot];
    let tag = observed.tag;
    let generation = tag & 0xff;
    if tag & USED == 0
        || entry.key.load(Ordering::Acquire) != observed.key
        || entry
            .tag
            .compare_exchange(
                tag,
                CLAIMING | generation,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
    {
        return None;
    }
    let set = &SETS[idx as usize];
    let next = if dead { word(tag, DEAD) } else { EMPTY };
    let old = set.mine[slot].swap(next, Ordering::AcqRel);
    entry
        .tag
        .store(if dead { tag } else { generation }, Ordering::Release);
    page.changed();
    Some(old)
}

/// The source check and lookup ran outside the lock. Another control
/// operation may already have reused this slot or public number.
fn remove_entry(idx: u16, slot: usize, tag: u32, key: u64) -> bool {
    let page = page(idx);
    if !plock(page) {
        return false;
    }
    let old = detach_locked(idx, slot, Registration { tag, key }, false);
    punlock(page, true);
    release_pin(old.unwrap_or(EMPTY));
    old.is_some()
}

/// An ADD by a fork sibling publishes only into the shared page. Acquire
/// our own observer without the page lock, then publish it only for the
/// very same registration and revision. The winner's pin also serves as
/// the lookup cache. The loser releases its independent hold unlocked.
fn observe(idx: u16, slot: usize, reg: Registration, revision: u64) -> Result<Option<u16>, i64> {
    let Some(obj) = eventfd::pin_shared(reg.key, reg.alias_hint())? else {
        // The object belongs exclusively to a different descriptor table.
        return Ok(None);
    };
    let page = page(idx);
    let held = plock(page);
    let mine = &SETS[idx as usize].mine[slot];
    let current = held && reg.current(page.entries[slot].registration(), revision, page.revision());
    let prior = mine.load(Ordering::Acquire);
    let installed = current && prior == EMPTY;
    if installed {
        mine.store(word(reg.tag, obj), Ordering::Release);
    }
    punlock(page, held);
    if installed {
        return Ok(Some(obj));
    }
    eventfd::unpin(obj);
    if current
        && word_generation(prior) == (reg.tag & 0xff)
        && eventfd::key(word_obj(prior)) == Some(reg.key)
    {
        return Ok(Some(word_obj(prior)));
    }
    Err(-EAGAIN)
}

/// Resolve precisely the observed registration, also dropping local pins
/// for entries a different process removed. A child has separate handles
/// and must never publish a pin in the parent's table.
fn resolve(
    idx: u16,
    slot: usize,
    reg: Registration,
    child: Option<ChildView>,
) -> Result<Option<Target>, i64> {
    let Registration { tag, key } = reg;
    if tag & CLAIMING != 0 {
        return Err(-EAGAIN);
    }
    let set = &SETS[idx as usize];
    let page = page(idx);
    let revision = page.revision();
    let entry = &page.entries[slot];
    let mine = set.mine[slot].load(Ordering::Acquire);
    let matches_mine = || {
        mine != EMPTY
            && tag & USED != 0
            && word_generation(mine) == (tag & 0xff)
            && if word_obj(mine) == DEAD {
                key_number(key).is_some()
            } else {
                eventfd::key(word_obj(mine)) == Some(key)
            }
    };
    let matching = matches_mine();
    if entry.registration() != reg || page.revision() != revision {
        return Err(-EAGAIN);
    }
    if child.is_none() && mine != EMPTY && !matching {
        if !plock(page) {
            return Err(-EAGAIN);
        }
        let detached = entry.registration() == reg
            && page.revision() == revision
            && !matches_mine()
            && set.mine[slot]
                .compare_exchange(mine, EMPTY, Ordering::AcqRel, Ordering::Acquire)
                .is_ok();
        punlock(page, true);
        if !detached {
            return Err(-EAGAIN);
        }
        release_pin(mine);
    }
    if tag & USED == 0 {
        return Ok(None);
    }
    if let Some(n) = key_number(key) {
        let visible = number_view(child, n).visible(n) && !(matching && word_obj(mine) == DEAD);
        return Ok(visible.then_some(Target::Number(n)));
    }
    if key & 1 == 0 {
        return Ok(None);
    }
    let obj = if matching {
        word_obj(mine)
    } else if child.is_some() {
        return Ok(eventfd::find_key(key).map(Target::Object));
    } else if let Some(obj) = observe(idx, slot, reg, revision)? {
        obj
    } else {
        return Ok(None);
    };
    if child.is_none() && eventfd::retired(obj, key) {
        remove_entry(idx, slot, tag, key);
        return Ok(None);
    }
    Ok(Some(Target::Object(obj)))
}

/// Pass the same key and generation that resolved the target. A fresh
/// read here could already name another registration in the same slot.
fn each_entry(
    idx: u16,
    child: Option<ChildView>,
    mut f: impl FnMut(usize, &Entry, Registration, Target),
) -> Result<(), i64> {
    let page = page(idx);
    for slot in 0..high(page) {
        let entry = &page.entries[slot];
        let reg = entry.registration();
        if let Some(target) = resolve(idx, slot, reg, child)? {
            f(slot, entry, reg, target);
        }
    }
    Ok(())
}

/// What an entry on a libOS object reports now (no state changes).
fn entry_report(entry: &Entry, obj: u16, key: u64) -> Option<u32> {
    let flags = entry.flags.load(Ordering::Acquire);
    if flags & DISABLED != 0 {
        return None;
    }
    let (ready, now) = eventfd::state(obj, Some(key))?;
    rules::report(
        entry.events.load(Ordering::Acquire),
        ready,
        flags & FRESH != 0,
        entry.seen.load(Ordering::Acquire),
        now,
    )
}

/// Whether a libOS object of set `idx` reports now.
fn objects_ready(idx: u16, child: Option<ChildView>) -> bool {
    let mut ready = false;
    let checked = each_entry(idx, child, |_, entry, reg, target| {
        if let Target::Object(obj) = target {
            ready |= entry_report(entry, obj, reg.key).is_some();
        }
    });
    checked.is_ok() && ready
}

/// Announced objects of one wait, withdrawn after the Kernel's call, and
/// when the first of them becomes ready by itself (a timer).
struct Armed(rules::Announcements<MAX_OBJ>, u64);

impl Armed {
    const NEVER: u64 = u64::MAX;

    const fn new() -> Self {
        Self(rules::Announcements::new(), Self::NEVER)
    }

    fn arm(&mut self, obj: u16) {
        self.0.arm(obj, |obj| {
            let key = eventfd::arm(obj)?;
            self.1 = self.1.min(eventfd::due(obj).unwrap_or(Self::NEVER));
            Some(key)
        });
    }

    /// The end of a wait that ends at `deadline` for its caller.
    fn until(&self, deadline: Option<u64>) -> Option<u64> {
        let first = self.1.min(deadline.unwrap_or(Self::NEVER));
        (first != Self::NEVER).then_some(first)
    }

    fn arm_set(&mut self, idx: u16, child: Option<ChildView>) -> Result<(), i64> {
        each_entry(idx, child, |_, entry, _, target| {
            if let Target::Object(obj) = target
                && entry.flags.load(Ordering::Acquire) & DISABLED == 0
            {
                self.arm(obj);
            }
        })
    }

    fn disarm(&mut self) {
        self.0.disarm(eventfd::disarm);
        self.1 = Self::NEVER;
    }
}

/// A shared set number may already have been closed or replaced here.
fn nested_set(idx: u16, slot: usize, child: Option<ChildView>) -> Option<u16> {
    let reg = page(idx).entries[slot].registration();
    let n = key_number(reg.key)?;
    if reg.tag & USED == 0
        || !number_view(child, n).visible(n)
        || SETS[idx as usize].mine[slot].load(Ordering::Acquire) == word(reg.tag, DEAD)
    {
        return None;
    }
    wait_set_of(child, n).filter(|&inner| inner != idx)
}

/// Use the same channel edge comparison when observing a set and when
/// consuming its events. An observation changes neither the flags nor the
/// unread byte count in the shared page.
fn number_sample(
    n: u64,
    events: u32,
    flags: &mut u32,
    seen: u64,
    mut ready: u32,
    arrived: bool,
) -> (u32, u32, u64) {
    let mut last = seen as u32;
    let mut unread = 0;
    if arrived {
        last &= !rules::EPOLLIN;
    } else if events & rules::EPOLLET != 0
        && (ready & rules::EPOLLIN != 0 || *flags >> REFUSED != 0)
        && !super::inet::is_inet(n)
        && let Ok(info) = super::pipe::query(n)
    {
        (ready, last) = rules::channel_edges(&info, ready, seen, *flags >> REFUSED);
        unread = info.queued;
        if last & rules::EPOLLOUT == 0 {
            *flags &= FRESH | DISABLED;
        }
    }
    (ready, last, unread)
}

/// Only the directly waited set consumes reports. A polled set expands
/// one level too. Multiple parents can share a single set's Kernel rows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Expansion {
    Wait,
    Poll,
    Leaf,
}

/// The Kernel object already carries its number. Keep the exact set,
/// registration slot and generation. Two codes mark non-registration rows.
#[derive(Clone, Copy, PartialEq, Eq)]
struct From {
    set: u8,
    slot: u8,
    generation: u8,
}

const _: () = assert!(MAX_SETS <= 254 && CAP < u8::MAX as usize);

impl From {
    const BELL: Self = Self {
        set: u8::MAX,
        slot: 0,
        generation: 0,
    };
    const POLL: Self = Self {
        set: u8::MAX - 1,
        ..Self::BELL
    };

    fn matches(self, fd: i32, reg: Registration) -> bool {
        reg.kernel_row(fd, self.generation)
    }
}

/// The objects one wait arms, on the waiting thread's stack.
struct Plan {
    /// Supplied by child_wait, never inferred from the shared OWNER.
    child: Option<ChildView>,
    objs: [ObjectV1; OBJ_MAX],
    from: [From; OBJ_MAX],
    n: usize,
    overflow: bool,
    stale: bool,
    /// Each set represented in this arming, including nested sets.
    included: u64,
    /// One local lease for each distinct expansion of the waited set.
    nested: u64,
    revisions: [u64; MAX_SETS],
    /// Exact registrations of the waited set, including libOS objects.
    /// Separate arrays avoid four bytes of padding per slot.
    tags: [u32; CAP],
    keys: [u64; CAP],
    /// Slots of the waited set whose entry is ready without a new fact:
    /// armed on edge until it changes.
    quiet: [bool; CAP],
    /// Number entries of the waited set, sampled before the Kernel scan.
    sampled: [u64; CAP],
}

// Do not grow the former plan (8-byte object and 6-byte source per row,
// one sampled level and quiet bit per slot, count and overflow flag).
const _: () = assert!(
    core::mem::size_of::<Plan>() + core::mem::size_of::<eventfd::PollObjects>()
        <= 14 * OBJ_MAX + 9 * CAP + 16
);

impl Plan {
    const fn new(child: Option<ChildView>) -> Self {
        Self {
            child,
            objs: [ObjectV1 {
                fd: -1,
                want: 0,
                ready: 0,
            }; OBJ_MAX],
            from: [From::BELL; OBJ_MAX],
            n: 0,
            overflow: false,
            stale: false,
            included: 0,
            nested: 0,
            revisions: [0; MAX_SETS],
            tags: [0; CAP],
            keys: [0; CAP],
            quiet: [false; CAP],
            sampled: [0; CAP],
        }
    }

    fn release_nested(&mut self) {
        while self.nested != 0 {
            let inner = self.nested.trailing_zeros() as u16;
            self.nested &= self.nested - 1;
            page(inner).sleepers.fetch_sub(1, Ordering::AcqRel);
            leave(inner);
        }
    }

    fn restart(&mut self, keep: usize) {
        self.release_nested();
        self.n = keep;
        self.overflow = false;
        self.stale = false;
        self.included = 0;
    }

    fn push(&mut self, fd: i64, want: u16, from: From) {
        if fd < 0 || fd > i64::from(i32::MAX) {
            return;
        }
        if from == From::BELL && self.objs[..self.n].iter().any(|o| o.fd == fd as i32) {
            return;
        }
        if self.n == OBJ_MAX {
            self.overflow = true;
            return;
        }
        self.objs[self.n] = ObjectV1 {
            fd: fd as i32,
            want,
            ready: 0,
        };
        self.from[self.n] = from;
        self.n += 1;
    }

    /// Expand a set's direct rows once, including when ppoll also names
    /// a set reached through another row. Only a root expands its children.
    fn add_set(&mut self, idx: u16, expansion: Expansion) -> Result<(), i64> {
        let revision = page(idx).revision();
        let first = self.included & (1 << idx) == 0;
        if !first && self.revisions[idx as usize] != revision {
            self.stale = true;
            return Ok(());
        }
        if expansion == Expansion::Wait {
            if self.revisions[idx as usize] != revision {
                self.quiet.fill(false);
            }
            self.tags.fill(0);
        }
        self.revisions[idx as usize] = revision;
        self.included |= 1 << idx;
        if first {
            each_entry(idx, self.child, |slot, entry, reg, target| {
                if entry.flags.load(Ordering::Acquire) & DISABLED != 0 {
                    return;
                }
                if expansion == Expansion::Wait {
                    self.tags[slot] = reg.tag;
                    self.keys[slot] = reg.key;
                }
                match target {
                    Target::Object(obj) => {
                        self.push(
                            i64::from(eventfd::handle(obj, reg.key)),
                            WANT_EDGE_V1,
                            From::BELL,
                        );
                    }
                    Target::Number(n) => {
                        let mut want = rules::want_of(entry.events.load(Ordering::Acquire));
                        if expansion == Expansion::Wait {
                            let seen = entry.seen.load(Ordering::Acquire);
                            if self.quiet[slot] && self.sampled[slot] == seen {
                                want |= WANT_EDGE_V1;
                            }
                            self.sampled[slot] = seen;
                        }
                        if wait_set_of(self.child, n).is_some_and(|inner| inner != idx) {
                            self.push(n as i64, WANT_EDGE_V1, From::BELL);
                        } else {
                            self.push(
                                n as i64,
                                want,
                                From {
                                    set: idx as u8,
                                    slot: slot as u8,
                                    generation: reg.tag as u8,
                                },
                            );
                        }
                    }
                }
            })?;
        }
        if expansion != Expansion::Leaf {
            let root = page(idx);
            for slot in 0..high(root) {
                if root.entries[slot].flags.load(Ordering::Acquire) & DISABLED != 0 {
                    continue;
                }
                let Some(inner) = nested_set(idx, slot, self.child) else {
                    continue;
                };
                if self.nested & (1 << inner) == 0 {
                    if !enter(inner) {
                        self.stale = true;
                        continue;
                    }
                    self.nested |= 1 << inner;
                    page(inner).sleepers.fetch_add(1, Ordering::AcqRel);
                    if nested_set(idx, slot, self.child) != Some(inner) {
                        self.stale = true;
                        continue;
                    }
                    self.add_set(inner, Expansion::Leaf)?;
                }
            }
        }
        self.stale |= page(idx).revision() != revision;
        Ok(())
    }

    /// This preview never consumes an inner edge or disables an ONESHOT.
    /// Before arming the Kernel only the libOS's own readiness is known.
    fn set_ready(&self, idx: u16, kernel: bool) -> bool {
        let direct = |i| objects_ready(i, self.child) || (kernel && self.kernel_ready(i));
        if direct(idx) {
            return true;
        }
        if self.nested == 0 {
            return false;
        }
        let page = page(idx);
        (0..high(page)).any(|slot| {
            let Some(inner) =
                nested_set(idx, slot, self.child).filter(|&inner| self.nested & (1 << inner) != 0)
            else {
                return false;
            };
            let entry = &page.entries[slot];
            let flags = entry.flags.load(Ordering::Acquire);
            flags & DISABLED == 0
                && rules::nested_report(
                    entry.events.load(Ordering::Acquire),
                    true,
                    flags & FRESH != 0,
                    entry.seen.load(Ordering::Acquire),
                    self.revisions[inner as usize],
                )
                .is_some()
                && direct(inner)
                && self.same_revision(inner)
        })
    }

    /// Enroll writers of every set expanded into this plan. Repeated
    /// registrations and aliases share one announcement per object.
    fn arm_objects(&self, announced: &mut Armed) -> Result<(), i64> {
        let mut sets = self.included;
        while sets != 0 {
            announced.arm_set(sets.trailing_zeros() as u16, self.child)?;
            sets &= sets - 1;
        }
        Ok(())
    }

    /// Caller holds the set, including a nested set when checking it.
    fn same_revision(&self, idx: u16) -> bool {
        self.included & (1 << idx) != 0 && page(idx).revision() == self.revisions[idx as usize]
    }

    /// The waited set and ppoll sets are held by the caller. Each
    /// nested set has a lease until this arming has been judged.
    fn current(&self) -> bool {
        let mut sets = self.included;
        while sets != 0 {
            let idx = sets.trailing_zeros() as u16;
            if !SETS[idx as usize].state.live() || !self.same_revision(idx) {
                return false;
            }
            sets &= sets - 1;
        }
        !self.stale
    }

    /// The registration resolved for the report must also be the one
    /// observed at enrollment. Check again under the lock before writing.
    fn matches(&self, idx: u16, slot: usize, reg: Registration) -> bool {
        let armed = Registration {
            tag: self.tags[slot],
            key: self.keys[slot],
        };
        armed.current(reg, self.revisions[idx as usize], page(idx).revision())
    }

    /// The facts the Kernel told for this exact registration (`None`: not
    /// judged, armed on edge or not armed).
    fn facts(&self, set: u16, slot: usize, reg: Registration) -> Option<u16> {
        (0..self.n).find_map(|k| {
            let from = self.from[k];
            let obj = &self.objs[k];
            (from.set == set as u8
                && from.slot as usize == slot
                && from.matches(obj.fd, reg)
                && obj.want & WANT_EDGE_V1 == 0)
                .then_some(obj.ready)
        })
    }

    /// A readable pipe need not be a readable epoll set. Check this exact
    /// registration's mask, ONESHOT and edge history without modifying it.
    fn kernel_ready(&self, idx: u16) -> bool {
        (0..self.n).any(|k| {
            let from = self.from[k];
            let obj = &self.objs[k];
            if from.set != idx as u8 || obj.ready == 0 || obj.ready & READY_CLOSED_V1 != 0 {
                return false;
            }
            let slot = from.slot as usize;
            let entry = &page(idx).entries[slot];
            let reg = entry.registration();
            let n = obj.fd as u64;
            let mut flags = entry.flags.load(Ordering::Acquire);
            if flags & DISABLED != 0
                || !from.matches(obj.fd, reg)
                || !number_view(self.child, n).visible(n)
                || SETS[idx as usize].mine[slot].load(Ordering::Acquire) == word(reg.tag, DEAD)
                || wait_set_of(self.child, n).is_some()
            {
                return false;
            }
            let events = entry.events.load(Ordering::Acquire);
            let (ready, last, _) = number_sample(
                n,
                events,
                &mut flags,
                entry.seen.load(Ordering::Acquire),
                rules::bits_of(obj.ready),
                false,
            );
            rules::level_report(events, ready, flags & FRESH != 0, last).is_some()
        }) && self.same_revision(idx)
    }

    fn nested_ready(&mut self, inner: u16) -> bool {
        if self.nested & (1 << inner) == 0 {
            self.stale = true;
            return false;
        }
        let ready = self.kernel_ready(inner) || objects_ready(inner, self.child);
        self.stale |= !self.same_revision(inner);
        ready && !self.stale
    }

    /// The scan found levels but no report (e.g. an already consumed
    /// EPOLLET pipe). Keep the same enrollment on edge for the next wait,
    /// then judge levels again after the wake. Never suppress pollfd rows.
    fn defer_levels(&mut self, waited: Option<u16>) -> bool {
        let mut deferred = false;
        for k in 0..self.n {
            let from = self.from[k];
            let obj = &mut self.objs[k];
            if from.set as usize >= MAX_SETS || obj.ready == 0 {
                continue;
            }
            if waited == Some(u16::from(from.set)) && !self.quiet[from.slot as usize] {
                continue;
            }
            obj.want |= WANT_EDGE_V1;
            obj.ready = 0;
            deferred = true;
        }
        deferred
    }

    fn resume_levels(&mut self) {
        for k in 0..self.n {
            if (self.from[k].set as usize) < MAX_SETS {
                self.objs[k].want &= !WANT_EDGE_V1;
            }
        }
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

/// Consume a report and copy its data under the same lock. Returning the
/// bits alone lets a replacement registration supply an unrelated data word.
fn take_report(
    idx: u16,
    plan: &mut Plan,
    slot: usize,
    entry: &Entry,
    reg: Registration,
    target: Target,
) -> Option<EpollEvent> {
    let page = page(idx);
    if entry.flags.load(Ordering::Acquire) & DISABLED != 0 {
        return None;
    }
    if !plan.matches(idx, slot, reg) {
        plan.stale = true;
        return None;
    }
    let events = entry.events.load(Ordering::Acquire);
    let edge = events & rules::EPOLLET != 0;
    let consuming = edge || events & rules::EPOLLONESHOT != 0;
    // Never take the other set's lock or notify other sets while holding
    // this one. Recheck the original registration before committing.
    let mut nested = None;
    let mut nested_ready = false;
    let mut facts = None;
    let mut arrived = false;
    if let Target::Number(n) = target {
        nested = wait_set_of(plan.child, n).filter(|&inner| inner != idx);
        if let Some(inner) = nested {
            nested_ready = plan.nested_ready(inner);
        } else {
            facts = plan.facts(idx, slot, reg);
            if edge
                && facts.is_some_and(|bits| bits & READY_READ_V1 != 0)
                && super::inet::arrived(n)
            {
                note(n, Moved::Arrived(idx));
                arrived = true;
            }
        }
    }
    if plan.stale || !plock(page) {
        plan.stale = true;
        return None;
    }
    if entry.registration() != reg || !plan.matches(idx, slot, reg) {
        plan.stale = true;
        punlock(page, true);
        return None;
    }
    let before = entry.flags.load(Ordering::Acquire);
    if before & DISABLED != 0 {
        // Another waiter reported it meanwhile.
        punlock(page, true);
        return None;
    }
    let mut flags = before;
    let fresh = flags & FRESH != 0;
    let bits = match target {
        Target::Object(obj) => eventfd::state(obj, Some(reg.key)).and_then(|(ready, now)| {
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
            let view = number_view(plan.child, n);
            if !view.visible(n)
                || wait_set_of(plan.child, n).filter(|&inner| inner != idx) != nested
                || SETS[idx as usize].mine[slot].load(Ordering::Acquire) == word(reg.tag, DEAD)
            {
                plan.stale = true;
                punlock(page, true);
                return None;
            }
            let seen = entry.seen.load(Ordering::Acquire);
            if let Some(inner) = nested {
                // For a nested set seen holds the complete inner revision,
                // never a sampled channel level. Observing an empty set
                // rearms the edge even if its revision has not changed.
                if !plan.same_revision(inner) || seen != plan.sampled[slot] {
                    plan.stale = true;
                    punlock(page, true);
                    return None;
                }
                let revision = plan.revisions[inner as usize];
                let bits = rules::nested_report(events, nested_ready, fresh, seen, revision);
                if bits.is_some() {
                    entry.seen.store(revision, Ordering::Release);
                    plan.sampled[slot] = revision;
                } else if !nested_ready {
                    flags |= FRESH;
                }
                bits
            } else {
                let ready = match facts {
                    Some(facts) if facts & READY_CLOSED_V1 != 0 => {
                        // A shared child's missing number says nothing
                        // about the parent's registration or local pins.
                        let old = if view.owns_close() {
                            let other = entry.owner.load(Ordering::Acquire) != owner();
                            detach_locked(idx, slot, reg, other)
                        } else {
                            None
                        };
                        punlock(page, true);
                        release_pin(old.unwrap_or(EMPTY));
                        return None;
                    }
                    Some(facts) => rules::bits_of(facts),
                    // Not judged this time: its last level stands.
                    None => {
                        punlock(page, true);
                        return None;
                    }
                };
                let (ready, last, unread) =
                    number_sample(n, events, &mut flags, seen, ready, arrived);
                let Some(next) = rules::sampled_level(plan.sampled[slot], seen, ready, unread)
                else {
                    // A concurrent transfer invalidated the Kernel's sample.
                    plan.quiet[slot] = false;
                    punlock(page, true);
                    return None;
                };
                let bits = rules::level_report(events, ready, fresh, last);
                entry.seen.store(next, Ordering::Release);
                plan.sampled[slot] = next;
                plan.quiet[slot] =
                    bits.is_none() && ready & (events | rules::EPOLLERR | rules::EPOLLHUP) != 0;
                bits
            }
        }
    };
    if bits.is_some() {
        flags &= !FRESH;
        if events & rules::EPOLLONESHOT != 0 {
            flags |= DISABLED;
        }
    }
    if flags != before {
        entry.flags.store(flags, Ordering::Release);
    }
    let report = bits.map(|events| EpollEvent {
        events,
        pad: 0,
        data: entry.data.load(Ordering::Acquire),
    });
    punlock(page, true);
    report
}

/// The Kernel judged the entries of set `idx` the plan names without a
/// fact: their last level is nothing. A quiet entry may have lost and
/// regained a level before enrollment. Rescan then. Do not call resolve
/// here: it may itself need this page lock to detach a stale pin.
fn settle_levels(idx: u16, plan: &Plan) -> bool {
    // Enrolled means no Kernel row had a level. Judge the inner objects
    // before taking the parent lock. An observed empty set rearms its edge.
    let mut nested = plan.nested;
    let mut empty = 0u64;
    while nested != 0 {
        let inner = nested.trailing_zeros() as u16;
        // A deferred row was deliberately not judged. Its missing level
        // cannot prove that the inner set became empty.
        let deferred = (0..plan.n)
            .any(|k| plan.from[k].set == inner as u8 && plan.objs[k].want & WANT_EDGE_V1 != 0);
        if !deferred && !objects_ready(inner, plan.child) {
            empty |= 1 << inner;
        }
        nested &= nested - 1;
    }
    let page = page(idx);
    if !plock(page) {
        return false;
    }
    let mut current = plan.same_revision(idx);
    for slot in 0..high(page) {
        if !current {
            break;
        }
        if plan.tags[slot] == 0 {
            continue;
        }
        let entry = &page.entries[slot];
        let reg = entry.registration();
        if !plan.matches(idx, slot, reg) {
            current = false;
            break;
        }
        if let Some(n) = key_number(reg.key)
            && number_view(plan.child, n).visible(n)
            && SETS[idx as usize].mine[slot].load(Ordering::Acquire) != word(reg.tag, DEAD)
        {
            let sampled = plan.sampled[slot];
            if let Some(inner) = wait_set_of(plan.child, n) {
                if plan.nested & (1 << inner) == 0 || !plan.same_revision(inner) {
                    current = false;
                } else if empty & (1 << inner) != 0 && entry.seen.load(Ordering::Acquire) == sampled
                {
                    entry.flags.fetch_or(FRESH, Ordering::AcqRel);
                }
            } else if plan.facts(idx, slot, reg) == Some(0) {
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
    }
    punlock(page, true);
    current
}

/// Write the events set `idx` reports to `out` (room for `room`).
fn fill(idx: u16, plan: &mut Plan, out: u64, room: usize) -> usize {
    let mut written = 0;
    let result = each_entry(idx, plan.child, |slot, entry, reg, target| {
        if written >= room || plan.stale {
            return;
        }
        if let Some(event) = take_report(idx, plan, slot, entry, reg, target) {
            // SAFETY: the caller's events buffer of at least `room` entries.
            unsafe { event_at(out, written).write_unaligned(event) };
            written += 1;
        }
    });
    plan.stale |= result.is_err();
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
    if set_of(epfd) != Some(idx) {
        leave(idx);
        return -EBADF;
    }
    let ret = match (op, find(idx, target.1, fd)) {
        (EPOLL_CTL_ADD, Some(slot)) if live_here(idx, slot) => -EEXIST,
        (EPOLL_CTL_ADD, dead) => {
            if let Some(slot) = dead {
                let tag = page(idx).entries[slot].tag.load(Ordering::Acquire);
                if SETS[idx as usize].mine[slot].load(Ordering::Acquire) == word(tag, DEAD) {
                    remove_entry(idx, slot, tag, target.1);
                }
            }
            add(idx, fd, target.0, target.1, events, data)
        }
        (_, Some(slot)) if live_here(idx, slot) => {
            if op == EPOLL_CTL_DEL {
                del(idx, slot, target.1, fd)
            } else {
                modify(idx, fd, slot, target.0, target.1, events, data)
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
    let page = page(from);
    for slot in 0..high(page) {
        if let Some(inner) = nested_set(from, slot, None) {
            found |= reaches(inner, to, depth + 1);
        }
    }
    leave(from);
    found
}

/// Linux keys membership by both open description and registered number.
fn find(idx: u16, key: u64, fd: u64) -> Option<usize> {
    let page = page(idx);
    (0..high(page)).find(|&slot| {
        let entry = &page.entries[slot];
        let tag = entry.tag.load(Ordering::Acquire);
        tag & USED != 0 && rules::same_registration(tag, entry.key.load(Ordering::Acquire), key, fd)
    })
}

/// Whether entry `slot` names something in this process.
fn live_here(idx: u16, slot: usize) -> bool {
    let reg = page(idx).entries[slot].registration();
    // The ctl caller already verified the public (key, number) pair.
    // DEL must not need a new observer just to remove a remote ADD.
    reg.tag & USED != 0
        && (reg.key & 1 != 0
            || SETS[idx as usize].mine[slot].load(Ordering::Acquire) != word(reg.tag, DEAD))
}

fn add(idx: u16, fd: u64, target: Target, key: u64, events: u32, data: u64) -> i64 {
    let Some(number) = rules::registration_number(key, fd) else {
        return -EMFILE;
    };
    if high(page(idx)) == CAP {
        let _ = collect_set(idx, None);
    }
    if let Target::Object(obj) = target
        && let Err(errno) = eventfd::pin(obj, fd, key)
    {
        return errno;
    }
    let page = page(idx);
    let held = plock(page);
    if !held {
        if let Target::Object(obj) = target {
            eventfd::unpin(obj);
        }
        return -EAGAIN;
    }
    // A sharer may have added the same (description, number) while
    // this caller was obtaining its independent enrollment handle.
    if find(idx, key, fd).is_some() {
        punlock(page, held);
        if let Target::Object(obj) = target {
            eventfd::unpin(obj);
        }
        return -EEXIST;
    }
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
        Target::Object(obj) => eventfd::state(obj, Some(key)).map_or(0, |(_, now)| now),
        Target::Number(_) => 0,
    };
    entry.events.store(events, Ordering::Release);
    entry.data.store(data, Ordering::Release);
    entry.key.store(key, Ordering::Release);
    entry.seen.store(seen, Ordering::Release);
    entry.flags.store(FRESH, Ordering::Release);
    entry.owner.store(owner(), Ordering::Release);
    // Publish the local pin before exposing this generation to a
    // concurrent DEL. A displaced pin may be from another owner's DEL.
    let set = &SETS[idx as usize];
    let next = match target {
        Target::Object(obj) => word(generation, obj),
        Target::Number(n) => {
            watch(n);
            EMPTY
        }
    };
    let old = set.mine[slot].swap(next, Ordering::AcqRel);
    entry
        .tag
        .store(USED | number | generation, Ordering::Release);
    page.high.fetch_max(slot as u32 + 1, Ordering::AcqRel);
    page.changed();
    punlock(page, held);
    release_pin(old);
    0
}

fn del(idx: u16, slot: usize, key: u64, fd: u64) -> i64 {
    let entry = &page(idx).entries[slot];
    let tag = entry.tag.load(Ordering::Acquire);
    if rules::same_registration(tag, entry.key.load(Ordering::Acquire), key, fd)
        && remove_entry(idx, slot, tag, key)
    {
        0
    } else {
        -ENOENT
    }
}

fn modify(idx: u16, fd: u64, slot: usize, target: Target, key: u64, events: u32, data: u64) -> i64 {
    let page = page(idx);
    let entry = &page.entries[slot];
    // A registration added by a sharer needs its own local pin. A
    // different registration on this object may be deleted at any time.
    if let Target::Object(obj) = target
        && let Err(errno) = eventfd::pin(obj, fd, key)
    {
        return errno;
    }
    let held = plock(page);
    if !held {
        if let Target::Object(obj) = target {
            eventfd::unpin(obj);
        }
        return -EAGAIN;
    }
    let tag = entry.tag.load(Ordering::Acquire);
    if tag & USED == 0 || !rules::same_registration(tag, entry.key.load(Ordering::Acquire), key, fd)
    {
        punlock(page, held);
        if let Target::Object(obj) = target {
            eventfd::unpin(obj);
        }
        return -ENOENT;
    }
    let (old, seen) = match target {
        Target::Object(obj) => {
            let old = SETS[idx as usize].mine[slot].swap(word(tag, obj), Ordering::AcqRel);
            (
                old,
                eventfd::state(obj, Some(key)).map_or(0, |(_, now)| now),
            )
        }
        Target::Number(_) => (EMPTY, 0),
    };
    entry.events.store(events, Ordering::Release);
    entry.data.store(data, Ordering::Release);
    entry.seen.store(seen, Ordering::Release);
    entry.flags.store(FRESH, Ordering::Release);
    page.changed();
    punlock(page, held);
    release_pin(old);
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
    arm_pwait(epfd, None, events, max, timeout, mask, size)
}

/// epoll_pwait of set number `epfd`, in the calling descriptor view.
/// The set's objects are armed, its libOS objects
/// announced and looked at again before the thread waits. A zero timeout is
/// one scan.
#[allow(clippy::too_many_arguments)]
fn arm_pwait(
    epfd: u64,
    child: Option<ChildView>,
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
    let Some(idx) = wait_set_of(child, epfd) else {
        return not_a_set(epfd);
    };
    let (sigmask, sigsetsize) = match wait_mask(mask, size) {
        Ok(mask) => mask,
        Err(errno) => return errno,
    };
    if !enter(idx) {
        return -EBADF;
    }
    if wait_set_of(child, epfd) != Some(idx) {
        leave(idx);
        return -EBADF;
    }
    let page = page(idx);
    page.sleepers.fetch_add(1, Ordering::AcqRel);
    let deadline = rules::deadline_ms(cntvct(), cntfrq(), timeout);
    let mut plan = Plan::new(child);
    let mut announced = Armed::new();
    let mut hints = 0;
    let mut spurious = 0;
    let mut deferred = false;
    let result = loop {
        if !SETS[idx as usize].state.live() {
            break -EBADF;
        }
        if !deferred || !plan.current() {
            plan.restart(0);
            match plan.add_set(idx, Expansion::Wait) {
                Ok(()) => {}
                Err(errno) if errno == -EAGAIN => plan.stale = true,
                Err(errno) => break errno,
            }
            // A change of the set by another thread rings its number.
            plan.push(epfd as i64, WANT_EDGE_V1, From::BELL);
        }
        deferred = false;
        if !plan.current() {
            hints = 0;
            plan.quiet.fill(false);
            spurious += 1;
            if spurious >= SPURIOUS_MAX {
                break -EAGAIN;
            }
            continue;
        }
        if plan.overflow {
            break -EINVAL;
        }
        let expired = deadline.is_some_and(|d| cntvct() >= d);
        let scan = plan.set_ready(idx, false) || expired;
        let mut req = plan.request(hints);
        if scan {
            req.flags = FLAG_SCAN_ONLY_V1;
        } else {
            if let Err(errno) = plan.arm_objects(&mut announced) {
                announced.disarm();
                if errno != -EAGAIN || spurious + 1 >= SPURIOUS_MAX {
                    break errno;
                }
                spurious += 1;
                hints = 0;
                plan.quiet.fill(false);
                continue;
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
                // The Kernel judged its objects not ready: an edge-triggered
                // entry's next readiness is a new fact.
                let current = plan.current() && settle_levels(idx, &plan);
                // Looked at again after enrolling: a write after this wakes us.
                if current && !plan.set_ready(idx, false) && plan.current() {
                    hints = arm::wait(announced.until(deadline));
                } else {
                    arm::disarm();
                    hints = 0;
                }
                announced.disarm();
                // Something changed: every entry is judged again.
                plan.quiet = [false; CAP];
                continue;
            }
        }
        announced.disarm();
        let n = if plan.current() {
            fill(idx, &mut plan, events, max as usize)
        } else {
            0
        };
        if n > 0 {
            break n as i64;
        }
        // Even a zero timeout needs one coherent scan. Never carry
        // edge-only enrollment into a replacement registration.
        let stale = !plan.current();
        if stale {
            plan.quiet.fill(false);
        } else if expired {
            break 0;
        } else if !scan {
            deferred = plan.defer_levels(Some(idx));
        }
        // Only facts no entry reports: those entries wait on edge now.
        hints = 0;
        spurious += 1;
        if spurious >= SPURIOUS_MAX {
            break if stale { -EAGAIN } else { 0 };
        }
    };
    announced.disarm();
    plan.release_nested();
    page.sleepers.fetch_sub(1, Ordering::AcqRel);
    leave(idx);
    result
}

/// One row per caller-supplied pollfd. Row identity is its array index,
/// independent of a set's registration limit and of repeated numbers.
#[derive(Clone, Copy)]
enum Row {
    Ignored,
    Missing,
    Object(u16),
    Set(u16),
    Kernel(u16),
}

const _: () = assert!(core::mem::size_of::<Row>() <= 4 && OBJ_MAX <= u16::MAX as usize);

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

/// What the libOS answers for one locally served ppoll row.
fn own_revents(plan: &Plan, row: Row, pfd: PollFd) -> u16 {
    let events = pfd.events as u16;
    match row {
        Row::Ignored | Row::Kernel(_) => 0,
        Row::Missing => rules::POLLNVAL as u16,
        // Slots have been held since this poll started. A closed and
        // reused number must not inherit an unrelated slot's readiness.
        Row::Object(obj) if eventfd::index_of(pfd.fd as u64) != Some(obj) => rules::POLLNVAL as u16,
        Row::Set(idx) if set_of(pfd.fd as u64) != Some(idx) => rules::POLLNVAL as u16,
        Row::Object(obj) => {
            eventfd::state(obj, None).map_or(0, |(ready, _)| rules::poll_revents(events, ready))
        }
        Row::Set(idx) => {
            if u32::from(events) & rules::POLLIN != 0 && plan.set_ready(idx, true) {
                rules::POLLIN as u16
            } else {
                0
            }
        }
    }
}

/// Linux leaves the rest of its time in the timespec of a ppoll or pselect6
/// that waited. One in memory that cannot be written changes nothing.
fn leave_rest(ts: u64, ns: u64) {
    let [sec, nsec] = linux_libos::clock::split_ns(ns);
    let mut rest = [0; 16];
    rest[..8].copy_from_slice(&sec.to_ne_bytes());
    rest[8..].copy_from_slice(&nsec.to_ne_bytes());
    super::procself::copy_out(ts, &rest);
}

/// A ppoll armed on `nfds` entries at `fds` (the caller's array, or one the
/// libOS built for pselect6): the Kernel's objects with their events; with
/// `own`, an object's number on edge (the libOS judges it), an epoll set's
/// objects (its Kernel objects judged, its libOS objects on edge) and its
/// number on edge. A zero timeout is one scan.
fn arm_poll(fds: u64, nfds: u64, tmo: u64, mask: u64, size: u64, own: bool) -> i64 {
    if nfds > OBJ_MAX as u64 {
        // The current arming and per-row index arrays have this bound.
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
    let mut objects = eventfd::PollObjects::new();
    let mut rows = [Row::Ignored; OBJ_MAX];
    let rows = &mut rows[..nfds as usize];
    let mut entered = 0u64;
    let mut plan = Plan::new(None);
    for (i, row) in rows.iter_mut().enumerate() {
        // SAFETY: the array of `nfds` entries (a fault is the caller's).
        let pfd = unsafe { pollfd_at(fds, i).read_unaligned() };
        let fd = i64::from(pfd.fd);
        if fd < 0 {
            continue;
        }
        if own && let Some(obj) = eventfd::index_of(fd as u64) {
            if objects.retain(obj, fd as u64) {
                *row = Row::Object(obj);
                plan.push(fd, WANT_EDGE_V1, From::BELL);
            } else {
                *row = Row::Missing;
            }
        } else if own
            && let Some(idx) = set_of(fd as u64)
            && (entered & (1 << idx) != 0 || enter(idx))
        {
            // Enter and expand a given set once, even if more than 255
            // array entries or aliases refer to it. Its page, not its
            // pollfd position, identifies the rows judging the set.
            if entered & (1 << idx) == 0 {
                entered |= 1 << idx;
                page(idx).sleepers.fetch_add(1, Ordering::AcqRel);
            }
            *row = Row::Set(idx);
            plan.push(fd, WANT_EDGE_V1, From::BELL);
        } else {
            let want = rules::want_of(u32::from(pfd.events as u16));
            *row = Row::Kernel(plan.n as u16);
            plan.push(fd, want, From::POLL);
        }
    }
    let rows: &[Row] = rows;
    let entry_at = |i: usize| -> PollFd {
        // SAFETY: as above.
        unsafe { pollfd_at(fds, i).read_unaligned() }
    };
    let own_ready = |plan: &Plan| {
        rows.iter().enumerate().any(|(i, &row)| {
            matches!(row, Row::Missing | Row::Object(_) | Row::Set(_))
                && own_revents(plan, row, entry_at(i)) != 0
        })
    };
    let mut announced = Armed::new();
    let mut waited = false;
    let mut hints = 0;
    // Preserve caller row indices when a set changes during ppoll.
    // Rebuild only the trailing expansions, once per distinct set.
    let keep = plan.n;
    let mut retries = 0;
    let result = if plan.overflow {
        -EINVAL
    } else {
        'poll: loop {
            if plan.included & entered != entered || !plan.current() {
                plan.restart(keep);
                let mut sets = entered;
                while sets != 0 {
                    let idx = sets.trailing_zeros() as u16;
                    if !SETS[idx as usize].state.live() {
                        break 'poll -EBADF;
                    }
                    match plan.add_set(idx, Expansion::Poll) {
                        Ok(()) => {}
                        Err(errno) if errno == -EAGAIN => plan.stale = true,
                        Err(errno) => break 'poll errno,
                    }
                    sets &= sets - 1;
                }
                if !plan.current() {
                    retries += 1;
                    if retries >= SPURIOUS_MAX {
                        break -EAGAIN;
                    }
                    continue;
                }
                if plan.overflow {
                    break -EINVAL;
                }
                hints = 0;
            }
            let expired = deadline.is_some_and(|d| cntvct() >= d);
            let scan = own_ready(&plan) || expired;
            let mut req = plan.request(hints);
            if scan {
                req.flags = FLAG_SCAN_ONLY_V1;
            } else {
                for &row in rows {
                    if let Row::Object(obj) = row {
                        announced.arm(obj);
                    }
                }
                if let Err(errno) = plan.arm_objects(&mut announced) {
                    announced.disarm();
                    if errno != -EAGAIN || retries + 1 >= SPURIOUS_MAX {
                        break errno;
                    }
                    retries += 1;
                    plan.stale = true;
                    continue;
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
                    if !own_ready(&plan) && plan.current() {
                        waited = true;
                        hints = arm::wait(announced.until(deadline));
                    } else {
                        arm::disarm();
                        hints = 0;
                    }
                    announced.disarm();
                    plan.resume_levels();
                    continue;
                }
            }
            announced.disarm();
            if !plan.current() {
                retries += 1;
                if retries >= SPURIOUS_MAX {
                    break -EAGAIN;
                }
                continue;
            }
            // Every entry's revents: the Kernel's facts in poll bits, the
            // libOS's own answers, 0 for a negative number.
            let mut count = 0;
            for (i, &row) in rows.iter().enumerate() {
                let revents = match row {
                    Row::Ignored => 0,
                    Row::Kernel(k) => rules::bits_of(plan.objs[k as usize].ready) as u16,
                    Row::Missing | Row::Object(_) | Row::Set(_) => {
                        own_revents(&plan, row, entry_at(i))
                    }
                };
                // SAFETY: the array.
                unsafe { (&raw mut (*pollfd_at(fds, i)).revents).write_unaligned(revents as i16) };
                if revents != 0 {
                    count += 1;
                }
            }
            if count != 0 || expired {
                break count;
            }
            // A consumed inner edge is not a poll result or a timeout.
            // Keep the original deadline and wait for a new transition.
            if !scan {
                plan.defer_levels(None);
            }
            retries += 1;
            if retries >= SPURIOUS_MAX {
                break -EAGAIN;
            }
        }
    };
    announced.disarm();
    plan.release_nested();
    while entered != 0 {
        let idx = entered.trailing_zeros() as u16;
        page(idx).sleepers.fetch_sub(1, Ordering::AcqRel);
        leave(idx);
        entered &= entered - 1;
    }
    if waited && let Some(deadline) = deadline {
        leave_rest(tmo, arm::left_ns(deadline));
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
        NR_EPOLL_PWAIT => arm_pwait(a, Some(view), b, c, d, e, f),
        NR_PPOLL => arm_poll(a, b, c, d, e, false),
        _ => pselect6(a, b, c, d, e, f, false),
    }
}

/// The copied libOS memory can predate the child's descriptor table.
/// Never reuse a set marker now naming a closed or unrelated file.
fn inherited_bell(n: u64) -> bool {
    matches!(
        super::pipe::record_of(n),
        Some((abi::proc_self::CLASS_BELL, _))
    )
}

/// Identity and hidden ends of the sets this shared child inherited.
/// The original numbers are resolved here even after the parent has
/// reused those same numbers. The child never publishes into SET_OF.
pub(super) struct ChildSets {
    numbers: Numbers,
    ends: [AtomicU64; MAX_SETS],
}

impl ChildSets {
    pub(super) fn capture(&self, entry: usize, aliases: &Numbers) -> bool {
        if !any() {
            self.numbers.clear();
            return true;
        }
        if !SET_OF.prepare_copy(&self.numbers) {
            return false;
        }
        slock();
        let ok = SET_OF.capture_into(&self.numbers);
        if ok {
            for (set, saved) in SETS.iter().zip(&self.ends) {
                if set.state.live() && set.refs.load(Ordering::Acquire) != 0 {
                    set.loans.fetch_or(1 << entry, Ordering::AcqRel);
                    let m = set.memfd.load(Ordering::Acquire);
                    let w = set.w.load(Ordering::Acquire);
                    saved.store(u64::from(m) | (u64::from(w) << 32), Ordering::Relaxed);
                }
            }
        }
        sunlock();
        if !ok || !aliases.cover_from(&self.numbers, MAX_NUMBER as u64) {
            return false;
        }
        // A watched high pipe may itself have no libOS table entry.
        // Reserve sparse child aliases outside SLOCK so close/close_range
        // can still record the missing binding without allocating. The
        // child's loan keeps every inspected page mapped.
        for (i, set) in SETS.iter().enumerate() {
            if set.loans.load(Ordering::Acquire) & (1 << entry) == 0 {
                continue;
            }
            let page = page(i as u16);
            for reg in &page.entries[..high(page)] {
                if reg.tag.load(Ordering::Acquire) & USED != 0
                    && let Some(n) = key_number(reg.key.load(Ordering::Acquire))
                    && n >= MAX_NUMBER as u64
                    && !aliases.reserve(n)
                {
                    return false;
                }
            }
        }
        true
    }

    pub(super) fn check_inherited(&self) {
        self.numbers.each(0, u64::MAX, |n, slot| {
            if slot.load(Ordering::Acquire) != 0 && !inherited_bell(n) {
                slot.store(0, Ordering::Release);
            }
        });
    }

    fn index(&self, n: u64) -> Option<u16> {
        set_index(self.numbers.get(n) as u8)
    }

    fn ends(&self, idx: u16) -> (i32, i32) {
        let saved = self.ends[idx as usize].load(Ordering::Acquire);
        (saved as i32 - 1, (saved >> 32) as i32 - 1)
    }
}

/// A failed clone and a shared child's return release the same bit.
/// In a private fork no issuer survives, so all bits must be dropped.
pub(super) fn release_loans(mask: u32) {
    for (i, set) in SETS.iter().enumerate() {
        if set.loans.load(Ordering::Acquire) & mask == 0 {
            continue;
        }
        slock();
        let last = set.loans.fetch_and(!mask, Ordering::AcqRel) & mask != 0 && retire_if_idle(set);
        sunlock();
        if last {
            retire(i as u16);
        }
    }
}

fn inherited(view: ChildView, fd: u64) -> Option<u16> {
    view.sets().index(view.resolve(fd)?)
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
    eventfd::each_number(view, &SET_OF.high, |n| {
        let idx = match view {
            Some(child) => inherited(child, n),
            None => set_of(n),
        };
        let Some(idx) = idx else { return };
        if !eventfd::survives_exec(n) {
            return;
        }
        let set = &SETS[idx as usize];
        let (memfd, w) = match view {
            Some(child) => child.sets().ends(idx),
            None => (memfd_of(set), w_of(set)),
        };
        if memfd < 0 || w < 0 || lost(memfd) || lost(w) {
            return;
        }
        for word in &set.mine {
            let mine = word.load(Ordering::Acquire);
            if mine != EMPTY && word_obj(mine) != DEAD {
                each(Survivor::Handle(word_obj(mine)));
            }
        }
        each(Survivor::Set(n as i32, memfd, w));
    });
}

/// The exec failed: the sets' hidden numbers are close-on-exec again (in a
/// vfork child, those it still holds).
pub(super) fn exec_failed(view: Option<ChildView>) {
    for (index, set) in SETS.iter().enumerate() {
        if set.state.live() {
            let ends = match view {
                Some(child) => {
                    let bit = 1 << (child.entry() - 1);
                    if set.loans.load(Ordering::Acquire) & bit == 0 {
                        continue;
                    }
                    child.sets().ends(index as u16)
                }
                None => (memfd_of(set), w_of(set)),
            };
            for hidden in [ends.0, ends.1] {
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
    let bad =
        |n: i32| n < 0 || (n as usize >= MAX_NUMBER && !abi::poll_arm::companion_v1(n as u64));
    if epfd < 0 || epfd as u64 >= linux_libos::linux_values::NOFILE_LIMIT || bad(memfd) || bad(w) {
        return;
    }
    if !reserve(epfd as u64) {
        // Do not continue with an unclassified descriptor in the new image.
        super::exit_group(126);
    }
    // Another surviving number of a set already taken over.
    if let Some(idx) = SETS
        .iter()
        .position(|s| s.state.live() && memfd_of(s) == memfd)
    {
        add_number(epfd as u64, idx as u16, None);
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
        super::exit_group(126);
    }
    // SAFETY: a mapped page of PAGE bytes.
    if unsafe { (address as *const u64).read() } != SET_MAGIC {
        super::memory::own_unmap(address as u64, eventfd::PAGE);
        return;
    }
    let Some(idx) = publish(epfd as u64, address as u64, memfd, w) else {
        super::memory::own_unmap(address as u64, eventfd::PAGE);
        super::exit_group(126);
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
    let page = page(idx);
    for slot in 0..high(page) {
        let reg = page.entries[slot].registration();
        if reg.tag & USED == 0 {
            continue;
        }
        if let Some(n) = key_number(reg.key) {
            watch(n);
        } else {
            // Acquire every set's pin before testing source lifetime.
            // Other sets may need this same handle even with no surviving
            // public aliases. A different process can still DEL or MOD.
            let _ = observe(idx, slot, reg, page.revision());
        }
    }
}
