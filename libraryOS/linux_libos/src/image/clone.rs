//! clone and clone3 issued by the libOS (stage 3a).
//!
//! The libOS's tables (`eventfd.rs`, `random.rs`, `pty.rs`)
//! are in the process's memory. A child created with CLONE_VM and without
//! CLONE_THREAD (glibc's
//! vfork and posix_spawn; Python's subprocess uses vfork) shares that memory
//! with its parent until it execs or exits, but has its own copy of the
//! descriptor table. Its close, close_range and dup2 must not change the
//! parent's tables, and its exec must hand over its own numbers. The libOS
//! therefore sees every clone, and gives each such child a view of the
//! numbers it changed (`ChildView`); the parent's tables stay read-only to it.
//!
//! The call is not issued from Rust: a child on another stack (a thread,
//! posix_spawn) or on the parent's stack (vfork) would continue in this code
//! with the wrong stack, and a vfork child overwrites the parent's stack
//! below the call. The redirect instead returns, with the application's own
//! registers, to `libos_clone_stub` (`entry.S`, in the passthrough text), so
//! the call reaches the Kernel unchanged. x16 carries the call's slot (the
//! application's x16 and resume address) across it; parent and child each
//! rebuild a redirect frame below their own stack pointer and return to the
//! application through it (`libos_clone_return`).
//!
//! Each clone stub sees the exact task number before the application
//! resumes. A vfork child publishes it on its side of the call. Other
//! threads can use the same TLS without sharing the child's view. A
//! private fork keeps only its own copy of the parent's thread record.
//!
//! A vfork child's dispositions are its own as well (glibc's posix_spawn
//! child sets every handled signal back to SIG_DFL): its `rt_sigaction`
//! changes its view only (`Vfork::actions`, stage B2-2).
//!
//! SCM_RIGHTS uses the child's bindings for both directions. Received
//! numbers and their aliases are private to its view and survive exec
//! subject to their close-on-exec flags. The child still cannot create a
//! fresh eventfd with eventfd2 or fork another child of its own.
use core::sync::atomic::{AtomicU16, AtomicU32, AtomicU64, Ordering};

use abi::svc_redirect::SvcRedirectFrameV1;
use linux_libos::child_view::{self, BUSY, FREE, LIVE};
use linux_libos::clone::{CLONE_VFORK, CLONE_VM, CLONE3_ARGS_MIN, Kind, NR_CLONE, NZCV, kind};

use super::eventfd::{self, MAX_NUMBER};
use super::numbers::ChildSource;
use super::svc6;

unsafe extern "C" {
    fn libos_clone_stub();
}

/// What the code after the call needs: the application's x16 and resume
/// address. A thread's slot is read by both sides (two references).
#[repr(C)]
struct Slot {
    /// At offset zero for libos_clone_stub, before using the child stack.
    work: AtomicU64,
    inherited_sp: AtomicU64,
    // Each return saves x9-x14, NZCV and its own SP until it can
    // construct an independent frame. Exclusive to that side of the stub.
    parent_save: [AtomicU64; 8],
    child_save: [AtomicU64; 8],
    refs: AtomicU32,
    kind: AtomicU32,
    /// Index + 1 of the call's vfork entry, 0 when none.
    vfork: AtomicU32,
    parent_task: AtomicU32,
    #[cfg(recovery_diagnostic)]
    name: AtomicU64,
    x16: AtomicU64,
    pc: AtomicU64,
}

const _: () = assert!(core::mem::offset_of!(Slot, work) == 0);
pub(super) const PARENT_SAVE: usize = core::mem::offset_of!(Slot, parent_save);
pub(super) const CHILD_SAVE: usize = core::mem::offset_of!(Slot, child_save);
const _: () = assert!(PARENT_SAVE == 16 && CHILD_SAVE == 80);
const SLOTS: usize = 64;
static SLOT: [Slot; SLOTS] = [const {
    Slot {
        refs: AtomicU32::new(0),
        kind: AtomicU32::new(0),
        vfork: AtomicU32::new(0),
        parent_task: AtomicU32::new(0),
        work: AtomicU64::new(0),
        inherited_sp: AtomicU64::new(0),
        parent_save: [const { AtomicU64::new(0) }; 8],
        child_save: [const { AtomicU64::new(0) }; 8],
        #[cfg(recovery_diagnostic)]
        name: AtomicU64::new(0),
        x16: AtomicU64::new(0),
        pc: AtomicU64::new(0),
    }
}; SLOTS];

/// A vfork child of this process.
struct Vfork {
    /// 0 free, 1 being set up or torn down, 2 live.
    state: AtomicU32,
    /// The child publishes its identity before returning to the app.
    task: AtomicU32,
    /// Parent-owned scratch mapping for the suspended-parent interval.
    work_base: AtomicU64,
    paused: AtomicU32,
    /// The entry's `View`: a mapping of this process's own, made for its
    /// first child and kept for the next ones. The four mappings together
    /// occupy at most 128 KiB and no space in the image. 0: none yet.
    view: AtomicU64,
}

/// A vfork child's view of its own descriptor numbers and what else it
/// changed for itself. Zero descriptor words mean the original numbers.
struct View {
    events: eventfd::ChildEvents,
    sets: super::epoll::ChildSets,
    /// `child_view` words per number.
    view: [AtomicU16; MAX_NUMBER],
    /// Full-width aliases for sparse targets or aliases of high numbers.
    /// The dense table uses u16::MAX as an escape, never as an index.
    extended: super::numbers::Numbers,
    /// Hidden numbers of the libOS the child replaced with its own.
    lost: [AtomicU64; MAX_NUMBER / 64],
    /// The child's own dispositions, for the signals in `changed`.
    actions: [[AtomicU64; 4]; 64],
    changed: AtomicU64,
    /// A copy of the parent's alternate stack when the child is made.
    altstack: [AtomicU64; 3],
}

const _: () = assert!(child_view::UNCHANGED == 0);
const VIEW_BYTES: u64 = (core::mem::size_of::<View>() as u64).next_multiple_of(4096);
const _: () = assert!(VIEW_BYTES <= 32 * 1024);

pub(super) const VFORKS: usize = 4;
static VFORK: [Vfork; VFORKS] = [const {
    Vfork {
        state: AtomicU32::new(FREE),
        task: AtomicU32::new(0),
        work_base: AtomicU64::new(0),
        paused: AtomicU32::new(0),
        view: AtomicU64::new(0),
    }
}; VFORKS];
/// Live vfork entries; zero keeps every other call off this module.
static ACTIVE: AtomicU32 = AtomicU32::new(0);

/// The calling execution is a vfork child of this memory's process.
#[derive(Clone, Copy)]
pub(super) struct ChildView(&'static Vfork);

/// A shared image must not update its parent's descriptor cache on
/// behalf of a child. This test issues no additional calls in the child.
pub(super) fn vfork_active() -> bool {
    ACTIVE.load(Ordering::Acquire) != 0
}

pub(super) fn child() -> Option<ChildView> {
    if !vfork_active() {
        return None;
    }
    let tid = super::task_id();
    VFORK
        .iter()
        .find(|v| {
            v.state.load(Ordering::Acquire) == LIVE
                && tid != 0
                && v.task.load(Ordering::Acquire) == tid
        })
        .map(ChildView)
}

/// No application munmap may remove a live handler stack. Only the
/// resumed parent releases it, using the libOS's own unmap.
pub(super) fn overlaps_work(addr: u64, len: u64) -> bool {
    vfork_active()
        && VFORK.iter().any(|v| {
            let base = v.work_base.load(Ordering::Acquire);
            base != 0
                && linux_libos::vma::unmap_hits(
                    addr,
                    len,
                    base,
                    base + linux_libos::clone::VFORK_WORK_BYTES,
                )
        })
}

/// Called after the redirect frame and SIMD registers are saved, before
/// dispatch uses local buffers. The parent does not use this mapping.
#[unsafe(no_mangle)]
extern "C" fn libos_vfork_stack(sp: u64) -> u64 {
    match child() {
        Some(view) if view.0.paused.load(Ordering::Acquire) == 0 => {
            linux_libos::clone::work_sp(view.0.work_base.load(Ordering::Acquire), sp)
        }
        _ => sp,
    }
}

// A signal can interrupt the shared child's work on an alternate stack.
// Never reuse that live frame, including for a temporary fallback mapping.
pub(super) fn pause_child(interrupted: u64, handler: u64) {
    if let Some(view) = child() {
        let base = view.0.work_base.load(Ordering::Acquire);
        if base != 0
            && interrupted.wrapping_sub(base) <= super::work::BYTES
            && handler.wrapping_sub(base) > super::work::BYTES
        {
            view.0.paused.store(1, Ordering::Release);
        }
    }
}

pub(super) fn resume_child(sp: u64) {
    if let Some(view) = child() {
        let base = view.0.work_base.load(Ordering::Acquire);
        if base != 0 && sp.wrapping_sub(base) <= super::work::BYTES {
            view.0.paused.store(0, Ordering::Release);
        }
    }
}

impl ChildView {
    /// Index + 1 of the child's vfork entry (as `Slot::vfork` holds it).
    pub(super) fn entry(self) -> u32 {
        VFORK
            .iter()
            .position(|v| core::ptr::eq(v, self.0))
            .map_or(0, |i| i as u32 + 1)
    }

    fn own(self) -> &'static View {
        // SAFETY: a live entry's view is mapped, and stays.
        unsafe { &*(self.0.view.load(Ordering::Acquire) as *const View) }
    }

    fn word(self, n: u64) -> u16 {
        self.own().view[n as usize].load(Ordering::Acquire)
    }

    /// Duplication keeps the binding even if the number is reused.
    fn source(self, n: u64) -> Option<ChildSource> {
        if (n as usize) < MAX_NUMBER {
            let word = self.word(n);
            if word != u16::MAX {
                return child_view::resolve(word, n).map(ChildSource::Inherited);
            }
        }
        ChildSource::decode(n, self.own().extended.get(n))
    }

    pub(super) fn each_high(self, mut visit: impl FnMut(u64)) {
        self.own()
            .extended
            .each(MAX_NUMBER as u64, u64::MAX, |n, slot| {
                if slot.load(Ordering::Acquire) != 1 {
                    visit(n);
                }
            });
    }

    pub(super) fn events(self) -> &'static eventfd::ChildEvents {
        &self.own().events
    }

    pub(super) fn sets(self) -> &'static super::epoll::ChildSets {
        &self.own().sets
    }

    pub(super) fn event(self, n: u64) -> Option<eventfd::Obj> {
        self.events().object(self.source(n)?)
    }

    pub(super) fn device(self, n: u64) -> Option<u32> {
        self.events().device(self.source(n)?)
    }

    /// Other tables may not reinterpret a child's event or device as
    /// the new owner of its parent's reused number.
    pub(super) fn resolve(self, n: u64) -> Option<u64> {
        let source = self.source(n)?;
        let number = source.original()?;
        (self.events().object(source).is_none() && self.events().device(source).is_none())
            .then_some(number)
    }

    /// A hidden number of the libOS this child still holds.
    pub(super) fn hidden(self, n: u64) -> bool {
        self.events().hidden(n) && !self.lost(n)
    }

    /// A hidden end now occupies a free number, possibly one the child
    /// replaced and closed earlier.
    pub(super) fn preserve_hidden(self, n: u64) {
        self.forget(n);
        self.own().lost[n as usize / 64].fetch_and(!(1 << (n % 64)), Ordering::AcqRel);
    }

    /// The child replaced hidden number `n` with one of its own.
    pub(super) fn lost(self, n: u64) -> bool {
        (n as usize) < MAX_NUMBER
            && self.own().lost[n as usize / 64].load(Ordering::Acquire) & (1 << (n % 64)) != 0
    }

    pub(super) fn forget(self, n: u64) {
        self.alias(n, None);
    }

    pub(super) fn forget_range(self, first: u64, last: u64) {
        self.own()
            .extended
            .each(first.max(MAX_NUMBER as u64), last, |n, slot| {
                self.replace_extended(n, slot, None);
            });
        let top = last.min(MAX_NUMBER as u64 - 1);
        let mut n = first;
        while n <= top {
            self.forget(n);
            n += 1;
        }
    }

    fn extended_alias(self, n: u64, source: Option<ChildSource>) -> bool {
        n as usize >= MAX_NUMBER
            || source.is_some_and(|s| s.original().is_none_or(|fd| fd as usize >= MAX_NUMBER))
    }

    /// Reserve before the native operation can close a target.
    fn prepare_alias(self, n: u64, source: Option<ChildSource>) -> bool {
        !self.extended_alias(n, source) || self.own().extended.reserve(n)
    }

    fn replace_extended(self, n: u64, slot: &AtomicU32, source: Option<ChildSource>) {
        let old = slot.swap(source.map_or(1, ChildSource::encode), Ordering::AcqRel);
        // Retain before releasing: dup3 can replace an alias of itself.
        if let Some(ChildSource::Received(i)) = source {
            self.events().retain_received(i);
        }
        if let Some(ChildSource::Received(i)) = ChildSource::decode(n, old) {
            self.events().drop_received(i);
        }
    }

    fn alias(self, n: u64, source: Option<ChildSource>) {
        let wide = self.extended_alias(n, source);
        // Clear a previous escape even for a replacement by a low number.
        // Its received object may have just lost its last child alias.
        if (wide || self.word(n) == u16::MAX)
            && let Some(slot) = self.own().extended.slot(n)
        {
            self.replace_extended(n, slot, source);
        }
        if (n as usize) < MAX_NUMBER {
            let word = if wide {
                u16::MAX
            } else {
                child_view::alias(source.and_then(ChildSource::original), MAX_NUMBER)
            };
            self.own().view[n as usize].store(word, Ordering::Release);
        }
    }

    /// A received right has no parent-table number. Its source is stable
    /// through aliases and exec even when the original reader is closed.
    pub(super) fn received(self, n: u64, source: ChildSource) -> bool {
        if !self.prepare_alias(n, Some(source)) {
            return false;
        }
        self.lose(n);
        self.alias(n, Some(source));
        true
    }

    fn duplicated(self, n: i64, source: Option<ChildSource>) -> i64 {
        if is_error(n) {
            return n;
        }
        if !self.prepare_alias(n as u64, source) {
            svc6(eventfd::NR_CLOSE, n as u64, 0, 0, 0, 0, 0);
            return -(abi::errno::ENOMEM as i64);
        }
        self.alias(n as u64, source);
        n
    }

    pub(super) fn lose(self, n: u64) {
        if (n as usize) < MAX_NUMBER {
            self.own().lost[n as usize / 64].fetch_or(1 << (n % 64), Ordering::AcqRel);
        }
    }

    /// The child's own disposition of `sig` (1..=64), when it set one.
    pub(super) fn action(self, sig: u32) -> Option<super::signal::Action> {
        let index = (sig - 1) as usize;
        (self.own().changed.load(Ordering::Acquire) & (1 << index) != 0)
            .then(|| core::array::from_fn(|i| self.own().actions[index][i].load(Ordering::Acquire)))
    }

    /// The child sets its own disposition of `sig` (its parent is parked:
    /// only the child writes its view).
    pub(super) fn set_action(self, sig: u32, action: super::signal::Action) {
        let index = (sig - 1) as usize;
        for (word, value) in self.own().actions[index].iter().zip(action) {
            word.store(value, Ordering::Release);
        }
        self.own().changed.fetch_or(1 << index, Ordering::AcqRel);
    }

    pub(super) fn altstack(self) -> [u64; 3] {
        core::array::from_fn(|i| self.own().altstack[i].load(Ordering::Acquire))
    }

    pub(super) fn set_altstack(self, words: [u64; 3]) {
        for (word, value) in self.own().altstack.iter().zip(words) {
            word.store(value, Ordering::Release);
        }
    }
}

/// Check the finite view pool before reserving scratch space. A full
/// pool returns EAGAIN without touching the work mappings.
fn claim_vfork(needs_work: bool) -> Result<u32, isize> {
    let i = child_view::claim_entry(VFORK.iter().map(|v| &v.state))?;
    let v = &VFORK[i];
    let work_base = if needs_work {
        let reserved = super::work::reserve();
        let at = if reserved != 0 {
            reserved as i64
        } else {
            super::memory::own_map(linux_libos::clone::VFORK_WORK_BYTES, 3, 0x22, u64::MAX, 0)
        };
        if at <= 0 {
            v.state.store(FREE, Ordering::Release);
            return Err(abi::errno::ENOMEM);
        }
        at as u64
    } else {
        0
    };
    let at = v.view.load(Ordering::Relaxed);
    if at == 0 {
        let at = super::memory::own_map(VIEW_BYTES, 3, 0x22, u64::MAX, 0);
        if at <= 0 {
            release_work(work_base);
            v.state.store(FREE, Ordering::Release);
            return Err(abi::errno::ENOMEM);
        }
        v.view.store(at as u64, Ordering::Relaxed);
    } else {
        // SAFETY: the claimed entry's own view, used by no child now.
        let view = unsafe { &*(at as *const View) };
        for word in &view.view {
            word.store(child_view::UNCHANGED, Ordering::Relaxed);
        }
        for word in &view.lost {
            word.store(0, Ordering::Relaxed);
        }
        view.extended.clear();
        view.changed.store(0, Ordering::Relaxed);
    }
    super::files::before_vfork();
    v.work_base.store(work_base, Ordering::Relaxed);
    v.paused.store(0, Ordering::Relaxed);
    ChildView(v).set_altstack(super::thread_state::altstack());
    v.task.store(0, Ordering::Relaxed);
    let child = ChildView(v);
    if !child.events().capture(i)
        || !child.events().prepare_aliases(&child.own().extended)
        || !child.sets().capture(i, &child.own().extended)
    {
        super::epoll::release_loans(1u32 << i);
        eventfd::release_loans(1u32 << i);
        release_work(work_base);
        v.work_base.store(0, Ordering::Relaxed);
        v.state.store(FREE, Ordering::Release);
        return Err(abi::errno::ENOMEM);
    }
    v.state.store(LIVE, Ordering::Release);
    ACTIVE.fetch_add(1, Ordering::AcqRel);
    Ok(i as u32 + 1)
}

fn release_work(base: u64) {
    if !super::work::release_shared(base) {
        super::memory::own_unmap(base, linux_libos::clone::VFORK_WORK_BYTES);
    }
}

fn release_vfork(index: u32) {
    let Some(v) = (index as usize).checked_sub(1).and_then(|i| VFORK.get(i)) else {
        return;
    };
    if v.state
        .compare_exchange(LIVE, BUSY, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
    {
        let base = v.work_base.swap(0, Ordering::Relaxed);
        super::thread_state::forget(v.task.swap(0, Ordering::AcqRel));
        release_work(base);
        super::epoll::release_loans(1 << (index - 1));
        let events = ChildView(v).events();
        events.unmap_received();
        if events.active() {
            eventfd::release_loans(1 << (index - 1));
        }
        // Only the resumed parent can safely use its descriptor table.
        super::demand::resumed(index);
        v.state.store(FREE, Ordering::Release);
        ACTIVE.fetch_sub(1, Ordering::AcqRel);
    }
}

fn claim_slot(refs: u32) -> &'static Slot {
    loop {
        for slot in &SLOT {
            if slot
                .refs
                .compare_exchange(0, refs, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return slot;
            }
        }
        super::yield_hint();
    }
}

fn slot_at(address: u64) -> Option<&'static Slot> {
    let base = SLOT.as_ptr() as u64;
    let size = core::mem::size_of::<Slot>() as u64;
    let offset = address.checked_sub(base)?;
    (offset % size == 0 && offset / size < SLOTS as u64).then(|| &SLOT[(offset / size) as usize])
}

/// A vfork with a zero Linux child SP borrows the parked parent's
/// application stack. The lower layer deliberately requires an explicit
/// stack for a shared root. Run only the child stub on its own mapped
/// stack, then resume the child's application at the inherited SP.
/// Do not rewrite a filtered call or mutate the caller's clone3 request.
fn vfork_entry(frame: &mut SvcRedirectFrameV1, nr: u64, flags: u64, work: u64) -> u64 {
    if !super::work::retained(work) || super::arm::rejudges() || frame.sp == 0 {
        return 0;
    }
    if nr == NR_CLONE {
        if flags & !0xff != CLONE_VM | CLONE_VFORK || frame.x[1] != 0 {
            return 0;
        }
        frame.x[1] = work + super::work::BYTES;
    } else {
        if flags != CLONE_VM | CLONE_VFORK || !matches!(frame.x[1], 64 | 80 | 88) {
            return 0;
        }
        let mut request = [0u8; 88];
        let request = &mut request[..frame.x[1] as usize];
        // Preserve all fields and their checks. The immutable copy
        // occupies the bottom of the child's otherwise unused mapping
        // until the clone is committed or refused.
        if super::procself::copy_in(frame.x[0], request) != 0
            || request[..8] != flags.to_le_bytes()
            || request[40..56] != [0; 16]
        {
            return 0;
        }
        request[40..48].copy_from_slice(&work.to_le_bytes());
        request[48..56].copy_from_slice(&super::work::BYTES.to_le_bytes());
        if super::procself::copy_out(work, request) != 0 {
            return 0;
        }
        frame.x[0] = work;
    }
    frame.sp
}

/// A redirected clone or clone3: resume the application at the stub with its
/// own registers, which issues the call (see the module comment).
pub(super) fn redirect(frame: &mut SvcRedirectFrameV1, nr: u64) {
    let flags = if nr == NR_CLONE {
        frame.x[0]
    } else if frame.x[1] >= CLONE3_ARGS_MIN && frame.x[0] >= 0x1000 {
        let mut word = [0; 8];
        if super::procself::copy_in(frame.x[0], &mut word) != 0 {
            frame.x[0] = (-abi::errno::EFAULT) as u64;
            return;
        }
        u64::from_le_bytes(word)
    } else {
        0 // the Kernel refuses it
    };
    let kind = kind(flags);
    #[cfg(recovery_diagnostic)]
    let name = if super::contract::active() {
        let name = super::contract::fork(nr, flags, kind == Kind::Thread);
        if super::contract::turns::active() {
            super::contract::turns::prepare(nr, flags, &frame.x);
        }
        name
    } else {
        0
    };
    if flags & linux_libos::clone::CLONE_FS != 0 && kind != Kind::Thread {
        // Another process may change this one's root through the shared
        // context: the boot index is given up first (`bootfs.rs`), an
        // absolute `/proc` name is no longer answered by `procself.rs`, and
        // whether the root changed is asked from now on (`jail.rs`).
        super::bootfs::give_up();
        super::procself::give_up();
        super::jail::may_change();
    }
    // A vfork child's own vfork (not supported, see above) shares the view it has.
    let vfork = if kind == Kind::SharedMemory && child().is_none() {
        // Only CLONE_VFORK guarantees that the parent releases the slot
        // after the child has stopped using the shared image.
        match claim_vfork(flags & CLONE_VFORK != 0) {
            Ok(entry) => entry,
            Err(errno) => {
                frame.x[0] = (-errno) as u64;
                return;
            }
        }
    } else {
        0
    };
    // Keep an attachment and its bookkeeping on the same side of fork.
    // Claim a slot first; never wait for another clone with the book held.
    let slot = claim_slot(if kind == Kind::Thread { 2 } else { 1 });
    if kind == Kind::Copy && !super::recipe::before_fork() {
        slot.refs.store(0, Ordering::Release);
        frame.x[0] = (-11i64) as u64;
        return;
    }
    let work = match kind {
        Kind::Thread => super::work::reserve(),
        Kind::Copy => super::work::fork_area(),
        Kind::SharedMemory if vfork != 0 => VFORK[(vfork - 1) as usize]
            .work_base
            .load(Ordering::Acquire),
        Kind::SharedMemory => 0,
    };
    let inherited_sp = if vfork != 0 {
        vfork_entry(frame, nr, flags, work)
    } else {
        0
    };
    slot.inherited_sp.store(inherited_sp, Ordering::Relaxed);
    slot.work.store(work, Ordering::Release);
    slot.kind.store(kind as u32, Ordering::Relaxed);
    slot.vfork.store(vfork, Ordering::Relaxed);
    slot.parent_task.store(super::task_id(), Ordering::Relaxed);
    slot.x16.store(frame.x[16], Ordering::Relaxed);
    #[cfg(recovery_diagnostic)]
    slot.name.store(name, Ordering::Relaxed);
    slot.pc.store(frame.pc, Ordering::Release);
    frame.x[16] = slot as *const Slot as u64;
    frame.pc = libos_clone_stub as *const () as usize as u64;
}

/// After the call, on each side (from `libos_clone_stub`): complete the frame
/// the stub built from the registers, and settle the slot and vfork entry.
#[unsafe(no_mangle)]
extern "C" fn libos_clone_return(frame: *mut SvcRedirectFrameV1, sp: u64, nzcv: u64) {
    // SAFETY: the stub built the frame on this execution's stack.
    let frame = unsafe { &mut *frame };
    let Some(slot) = slot_at(frame.x[16]) else {
        super::exit_group(127);
    };
    frame.x[16] = slot.x16.load(Ordering::Acquire);
    frame.pc = slot.pc.load(Ordering::Acquire);
    frame.sp = sp;
    frame.pstate = nzcv & NZCV;
    let kind = Kind::from_word(slot.kind.load(Ordering::Acquire));
    let vfork = slot.vfork.load(Ordering::Acquire);
    let result = frame.x[0] as i64;
    let work = slot.work.load(Ordering::Acquire);
    let inherited_sp = slot.inherited_sp.load(Ordering::Acquire);
    if inherited_sp != 0 {
        if frame.x[8] == NR_CLONE {
            frame.x[1] = 0;
        }
        if result == 0 {
            frame.sp = inherited_sp;
        }
    }
    if result < 0 && kind == Some(Kind::Thread) {
        super::work::cancel(work);
    }
    if result != 0 && kind == Some(Kind::Copy) {
        super::recipe::parent_resumed();
    }
    if result == 0 {
        match kind {
            // The child's own copy of memory: other threads' slots and vfork
            // entries were copied in flight and are not this process's.
            Some(Kind::Copy) => {
                super::thread_state::after_fork(slot.parent_task.load(Ordering::Acquire));
                after_fork();
                super::work::after_fork(work);
                super::direct::after_fork();
                super::files::after_fork();
            }
            Some(Kind::Thread) => {
                super::work::bind(work);
                #[cfg(recovery_diagnostic)]
                if super::contract::active() {
                    super::contract::enter(slot.name.load(Ordering::Acquire));
                }
                slot.refs.fetch_sub(1, Ordering::AcqRel);
            }
            // The parent frees both once the child has exec'd or exited.
            Some(Kind::SharedMemory) if vfork != 0 => {
                VFORK[(vfork - 1) as usize]
                    .task
                    .store(super::task_id(), Ordering::Release);
                super::work::bind_shared(work);
                // The issuer captured device markers before clone took
                // the descriptor table. Only the child's own table can
                // invalidate a stale marker, even for the last open alias.
                let child = ChildView(&VFORK[(vfork - 1) as usize]);
                child.sets().check_inherited();
                child
                    .events()
                    .check_devices(|fd| super::pipe::record_of(fd).map(|(class, _)| class));
            }
            Some(Kind::SharedMemory) => {}
            None => {}
        }
        return;
    }
    #[cfg(recovery_diagnostic)]
    if super::contract::turns::active() {
        frame.x[0] =
            super::contract::turns::spawned(slot.name.load(Ordering::Acquire), result) as u64;
    }
    if vfork != 0 {
        super::exec::vfork_done(vfork);
        release_vfork(vfork);
    }
    if kind == Some(Kind::Thread) && result > 0 {
        slot.refs.fetch_sub(1, Ordering::AcqRel);
    } else {
        slot.refs.store(0, Ordering::Release);
    }
}

fn after_fork() {
    super::memory::after_fork();
    eventfd::after_fork();
    for slot in &SLOT {
        slot.refs.store(0, Ordering::Relaxed);
    }
    for v in &VFORK {
        // A private fork also copied any live sibling's received
        // mappings. Drop their ownership before this view is reused.
        if v.view.load(Ordering::Relaxed) != 0 {
            ChildView(v).events().unmap_received();
        }
        // In the private copy no sibling can still be using its published
        // stack. A slot in transition has no stable mapping to release.
        let base = v.work_base.swap(0, Ordering::Relaxed);
        if v.state.load(Ordering::Relaxed) == LIVE && base != 0 && !super::work::retained(base) {
            super::memory::own_unmap(base, linux_libos::clone::VFORK_WORK_BYTES);
        }
        v.state.store(FREE, Ordering::Relaxed);
    }
    ACTIVE.store(0, Ordering::Release);
    super::exec::after_fork();
    super::refusal::after_fork();
    super::demand::after_fork();
    super::recipe::after_fork();
    super::bootfs::after_fork();
    super::signal::after_fork();
    super::inet::after_fork();
    super::epoll::after_fork();
    super::named::after_fork();
    super::fifo::after_fork();
    super::pipe::after_fork();
    super::random::after_fork();
}

const F_DUPFD: u64 = 0;
const ENOENT: i64 = 2;
const ENXIO: i64 = 6;
const F_GETFL: u64 = 3;
const F_SETFL: u64 = 4;
const F_DUPFD_CLOEXEC: u64 = 1030;

fn is_error(ret: i64) -> bool {
    (-4095..0).contains(&ret)
}

/// A call of a vfork child (`dispatch` sends every selected call here while
/// its task id owns the active view). Its descriptor calls go to the Kernel
/// for its own table and are recorded in its view; the parent's tables are
/// only read. Objects keep their shared state (an eventfd's counter and
/// flags), which is the object's, not a process's.
#[allow(clippy::too_many_arguments)]
pub(super) fn child_call(
    view: ChildView,
    nr: u64,
    a: u64,
    b: u64,
    c: u64,
    d: u64,
    e: u64,
    f: u64,
    judged: bool,
) -> i64 {
    use super::random::{self as device, NR_FSTAT, NR_LSEEK, NR_PREAD64, NR_PWRITE64};
    use super::random::{NR_READV, NR_WRITEV};
    use eventfd::{
        CLOSE_RANGE_CLOEXEC, NR_CLOSE, NR_CLOSE_RANGE, NR_DUP, NR_DUP3, NR_EXECVE, NR_EXECVEAT,
        NR_FCNTL, NR_READ, NR_WRITE,
    };
    let shared = view.source(a);
    let object = shared.and_then(|n| view.events().object(n));
    let word = shared.and_then(|n| view.events().device(n));
    let end = shared
        .and_then(ChildSource::original)
        .filter(|_| object.is_none() && word.is_none())
        .and_then(super::pty::end_at);
    if let Some(word) = word
        && nr == device::NR_NEWFSTATAT
        && linux_libos::proc_self::descriptor_stat(nr, c, d)
        && super::empty_name(b)
    {
        return device::child_stat(a, b, c, d, word, judged);
    }
    if let Some(end) = end
        && nr == super::pty::NR_IOCTL
        && linux_libos::pty::is_terminal_request(b)
    {
        // The terminal's state is the terminal's (its shared page); the
        // child hands out no slave end (TIOCGPTPEER fails with EIO).
        return super::pty::ioctl(a, end, b, c, judged, false);
    }
    if nr == device::NR_OPENAT
        && super::pty::device_path(b) == Some(linux_libos::pty::Path::Controlling)
    {
        // `/dev/tty`: a copy of this child's standard input when that is a
        // slave end (the child creates no terminal: `/dev/ptmx` is ENOENT).
        if !judged {
            return super::patch::judged_call(nr, a, b, c, d, 0, 0);
        }
        let stdin = view.resolve(0);
        return match stdin.and_then(super::pty::end_at) {
            Some(slave) if !slave.is_master() => {
                let cmd = if c & linux_libos::pty::O_CLOEXEC != 0 {
                    F_DUPFD_CLOEXEC
                } else {
                    F_DUPFD
                };
                let ret = svc6(NR_FCNTL, 0, cmd, 0, 0, 0, 0);
                view.duplicated(ret, stdin.map(ChildSource::Inherited))
            }
            _ => -ENXIO,
        };
    }
    if nr == device::NR_OPENAT && super::pty::device_path(b).is_some() {
        return -ENOENT;
    }
    // The parent can open a device at this same number on another
    // thread, even *after* our open. Detach every new child descriptor
    // unconditionally, including those obtained from the boot index.
    // /dev/tty above is a dup and deliberately kept its source alias.
    let finish_name = |ret: i64| {
        if nr == device::NR_OPENAT && ret >= 0 {
            view.forget(ret as u64);
            view.lose(ret as u64);
        }
        ret
    };
    // The child's own `/proc` (its own table and ids, the shared memory's
    // strings).
    if (device::is_path_call(nr) || nr == super::procself::NR_READLINKAT)
        && let Some(ret) = super::procself::call(nr, a, b, c, d, e, judged)
            .or_else(|| super::procself::own_stat(nr, a, b, c, d, e, judged))
    {
        return finish_name(ret);
    }
    // A name of the group's mounts: asked on the group's connection (stage
    // 5c-1), never the Kernel's lookup of the workspace's names.
    if let Some(ret) = super::files::child_path_call(nr, a, b, c, d, e) {
        // The table of names is above the overlay (stage U, 12-10).
        let table = || super::named::run_name(nr, a, b, c, e);
        return finish_name(linux_libos::run_names::after_boot(ret, table));
    }
    // Any other name: the parent's libOS's answer from the boot index
    // (`super::child_name_call`, stage 5c-3).
    if let Some(ret) = super::child_name_call(nr, a, b, c, d, e) {
        return finish_name(ret);
    }
    if nr == device::NR_OPENAT {
        return finish_name(super::descriptor::kernel(nr, a, b, c, d, e, f, judged));
    }
    if let Some(obj) = object {
        match nr {
            NR_READ => return eventfd::read_obj(a, obj, b, c),
            NR_WRITE => return eventfd::write_obj(obj, b, c),
            _ => {}
        }
    }
    if let Some(word) = word {
        match nr {
            NR_READ | NR_WRITE | NR_LSEEK | NR_READV | NR_WRITEV | NR_PREAD64 | NR_PWRITE64 => {
                return device::transfer(nr, a, b, c, d, judged, word);
            }
            NR_FSTAT => return device::fstat(a, b, word, judged),
            super::pty::NR_IOCTL if device::is_console(word) => {
                return device::ioctl(a, b, c, judged);
            }
            _ => {}
        }
    }
    // A pipe it makes, or a transfer on a channel end (stage U-1); an
    // AF_UNIX pair it makes, or a call on a socket's end (stage U-2).
    if let Some(ret) = super::pipe::child(nr, a, b, c) {
        return ret;
    }
    if let Some(ret) = super::unix::child(nr, a, b, c, d, e, f) {
        return ret;
    }
    if linux_libos::descriptor::socket_operation(nr) {
        return super::descriptor::unclaimed_socket(nr, [a, b, c, d, e, f], judged, true);
    }
    match nr {
        super::epoll::NR_EPOLL_PWAIT | super::epoll::NR_PPOLL if !judged => {
            // From a rewritten site: whether this child installed a filter
            // is not recorded (the memory is its parent's), so the wait is
            // always issued again through the redirect first.
            super::patch::judged_call(nr, a, b, c, d, e, f)
        }
        super::epoll::NR_EPOLL_PWAIT | super::epoll::NR_PPOLL | super::epoll::NR_PSELECT6 => {
            super::epoll::child_wait(view, nr, a, b, c, d, e, f)
        }
        NR_EXECVE | NR_EXECVEAT => {
            // The child runs its parent's image: the parent's kept name.
            let path = super::own_image::exec_path(nr, a);
            super::exec::exec(nr, path, b, c, d, e, Some(view))
        }
        // A hidden number stays open (the application does not know it).
        NR_CLOSE if view.hidden(a) => 0,
        NR_CLOSE => {
            let ret = svc6(NR_CLOSE, a, 0, 0, 0, 0, 0);
            view.forget(a);
            ret
        }
        NR_CLOSE_RANGE if c & CLOSE_RANGE_CLOEXEC == 0 => {
            let ret = eventfd::close_range_around(a, b, c, |n| view.hidden(n));
            if !is_error(ret) {
                view.forget_range(a, b);
            }
            ret
        }
        NR_DUP3 => {
            if a != b
                && abi::linux_descriptor::dup3_mark(c).is_some()
                && b < linux_libos::linux_values::NOFILE_LIMIT
                && !view.prepare_alias(b, shared)
            {
                return -(abi::errno::ENOMEM as i64);
            }
            let replaces_hidden = view.hidden(b);
            let ret = if replaces_hidden {
                view.events().dup3(view, a, b, c)
            } else {
                svc6(NR_DUP3, a, b, c, 0, 0, 0)
            };
            if !is_error(ret) {
                if replaces_hidden {
                    view.lose(b);
                }
                view.alias(b, shared);
            }
            ret
        }
        NR_DUP => view.duplicated(svc6(NR_DUP, a, 0, 0, 0, 0, 0), shared),
        NR_FCNTL if b == F_DUPFD || b == F_DUPFD_CLOEXEC => {
            view.duplicated(svc6(NR_FCNTL, a, b, c, 0, 0, 0), shared)
        }
        NR_FCNTL if b == F_GETFL || b == F_SETFL => match (object, word) {
            (Some(obj), _) => eventfd::status_flags(obj, b, c),
            (None, Some(word)) if b == F_GETFL => device::status_flags(a, word),
            _ => svc6(NR_FCNTL, a, b, c, 0, 0, 0),
        },
        // A vector call from a rewritten site: whether this child installed
        // a filter is not recorded, so it is judged through the redirect
        // first; then its buffers one by one (stage M), as the parent's.
        NR_READV | NR_WRITEV if !judged => super::patch::judged_call(nr, a, b, c, d, e, f),
        NR_READV | NR_WRITEV if !super::ids::restricted() => super::blocking::vector(nr, a, b, c),
        NR_READ | NR_WRITE => super::procself::namespace_io(nr, [a, b, c, d, e, f], judged)
            .unwrap_or_else(|| super::blocking::call(nr, a, b, c, d, e, f)),
        // A Kernel descriptor's transfer: a blocking one waits in the libOS
        // (stage 4b-3), as the parent's does.
        _ if linux_libos::transfer::wait_events(nr).is_some() => {
            super::blocking::call(nr, a, b, c, d, e, f)
        }
        // eventfd2, the random device paths and every other
        // call: the Kernel's answer (the child creates no libOS object);
        // fstat and lseek composed from the descriptor's record (stage FD).
        _ => super::descriptor::kernel(nr, a, b, c, d, e, f, judged),
    }
}
