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
//! A vfork child runs on its parent thread's thread pointer (or on the
//! CLONE_SETTLS value), and that thread is parked until the child execs or
//! exits: the thread pointer tells the child apart from the parent's other
//! threads without a call. Only on a match is the process number compared
//! (the parent's own thread, in a signal handler before it settles the
//! call, has the parent's number; a vfork child is never in a new PID
//! namespace, so its number differs). A forked child (its own copy of
//! memory) starts afresh: copies of other threads' slots and vfork entries
//! are dropped.
//!
//! A vfork child's dispositions are its own as well (glibc's posix_spawn
//! child sets every handled signal back to SIG_DFL): its `rt_sigaction`
//! changes its view only (`Vfork::actions`, stage B2-2).
//!
//! Limits (stage 3a): a vfork child creates no libOS object (eventfd2, the
//! device paths and a SEQPACKET socketpair get the Kernel's answer), its
//! copies of a libOS number made with dup are carried across its exec but
//! SCM_RIGHTS in it passes numbers unchanged, and a vfork child that forks is
//! not supported.
use core::sync::atomic::{AtomicU16, AtomicU32, AtomicU64, Ordering};

use abi::svc_redirect::SvcRedirectFrameV1;
use linux_libos::child_view;
use linux_libos::clone::{
    CLONE_SETTLS, CLONE_VFORK, CLONE_VM, CLONE3_ARGS_MIN, CLONE3_TLS_WORD, Kind, NR_CLONE, NZCV,
    kind,
};

use super::eventfd::{self, MAX_NUMBER};
use super::svc6;

const NR_GETPID: u64 = 172;

unsafe extern "C" {
    fn libos_clone_stub();
}

pub(super) fn tpidr() -> u64 {
    let value: u64;
    // SAFETY: reads this thread's EL0 thread pointer.
    unsafe {
        core::arch::asm!("mrs {}, tpidr_el0", out(reg) value, options(nomem, nostack, preserves_flags));
    }
    value
}

/// What the code after the call needs: the application's x16 and resume
/// address. A thread's slot is read by both sides (two references).
#[repr(C)]
struct Slot {
    refs: AtomicU32,
    kind: AtomicU32,
    /// Index + 1 of the call's vfork entry, 0 when none.
    vfork: AtomicU32,
    /// The child starts without an alternate stack (Linux: CLONE_VM without
    /// CLONE_VFORK) and has a thread pointer of its own (CLONE_SETTLS), which
    /// keys its record (`thread_state.rs`).
    fresh_stack: AtomicU32,
    #[cfg(recovery_diagnostic)]
    name: AtomicU64,
    x16: AtomicU64,
    pc: AtomicU64,
}

const SLOTS: usize = 64;
static SLOT: [Slot; SLOTS] = [const {
    Slot {
        refs: AtomicU32::new(0),
        kind: AtomicU32::new(0),
        vfork: AtomicU32::new(0),
        fresh_stack: AtomicU32::new(0),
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
    /// The parent's process number (getpid).
    parent: AtomicU32,
    tpidr: AtomicU64,
    /// Parent-owned scratch mapping for the suspended-parent interval.
    work_base: AtomicU64,
    /// The entry's `View`: a mapping of this process's own, made for its
    /// first child and kept for the next ones (few programs vfork, and four
    /// views are 42 KiB of the image's window). 0: none yet.
    view: AtomicU64,
}

/// A vfork child's view of its own descriptor numbers and what else it
/// changed for itself. All zero: what its parent has.
struct View {
    /// `child_view` words per number.
    view: [AtomicU16; MAX_NUMBER],
    /// Hidden numbers of the libOS the child replaced with its own.
    lost: [AtomicU64; MAX_NUMBER / 64],
    /// The child's own dispositions, for the signals in `changed`.
    actions: [[AtomicU64; 4]; 64],
    changed: AtomicU64,
    /// The child's own alternate stack once it set one (`altstack_set`):
    /// it shares its parent's thread pointer, which keys the parent's.
    altstack: [AtomicU64; 3],
    altstack_set: AtomicU32,
}

const _: () = assert!(child_view::UNCHANGED == 0);
const VIEW_BYTES: u64 = (core::mem::size_of::<View>() as u64).next_multiple_of(4096);

const FREE: u32 = 0;
const BUSY: u32 = 1;
const LIVE: u32 = 2;
pub(super) const VFORKS: usize = 4;
static VFORK: [Vfork; VFORKS] = [const {
    Vfork {
        state: AtomicU32::new(FREE),
        parent: AtomicU32::new(0),
        tpidr: AtomicU64::new(0),
        work_base: AtomicU64::new(0),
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
    let tp = tpidr();
    let entry = VFORK.iter().find(|v| {
        v.state.load(Ordering::Acquire) == LIVE && v.tpidr.load(Ordering::Acquire) == tp
    })?;
    let pid = svc6(NR_GETPID, 0, 0, 0, 0, 0, 0) as u32;
    (pid != entry.parent.load(Ordering::Acquire)).then_some(ChildView(entry))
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
        Some(view) => linux_libos::clone::work_sp(view.0.work_base.load(Ordering::Acquire), sp),
        None => sp,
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

    /// The number of the parent's view whose libOS state `n` has; `None`
    /// when `n` is no longer the libOS's in this child.
    pub(super) fn resolve(self, n: u64) -> Option<u64> {
        if n as usize >= MAX_NUMBER {
            return Some(n); // never the libOS's in either view
        }
        child_view::resolve(self.word(n), n)
    }

    /// A hidden number of the libOS this child still holds.
    pub(super) fn hidden(self, n: u64) -> bool {
        eventfd::is_hidden(n) && !self.lost(n)
    }

    /// The child replaced hidden number `n` with one of its own.
    pub(super) fn lost(self, n: u64) -> bool {
        (n as usize) < MAX_NUMBER
            && self.own().lost[n as usize / 64].load(Ordering::Acquire) & (1 << (n % 64)) != 0
    }

    pub(super) fn forget(self, n: u64) {
        if (n as usize) < MAX_NUMBER {
            self.own().view[n as usize].store(child_view::GONE, Ordering::Release);
        }
    }

    pub(super) fn forget_range(self, first: u64, last: u64) {
        let top = last.min(MAX_NUMBER as u64 - 1);
        let mut n = first;
        while n <= top {
            self.forget(n);
            n += 1;
        }
    }

    /// `n` now refers to what `source` (a parent-view number) refers to.
    pub(super) fn alias(self, n: u64, source: Option<u64>) {
        if (n as usize) < MAX_NUMBER {
            let word = child_view::alias(source, MAX_NUMBER);
            self.own().view[n as usize].store(word, Ordering::Release);
        }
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

    /// The child's own alternate stack, when it set one (until then its
    /// parent's applies, as Linux copies it).
    pub(super) fn altstack(self) -> Option<[u64; 3]> {
        (self.own().altstack_set.load(Ordering::Acquire) != 0)
            .then(|| core::array::from_fn(|i| self.own().altstack[i].load(Ordering::Acquire)))
    }

    pub(super) fn set_altstack(self, words: [u64; 3]) {
        for (word, value) in self.own().altstack.iter().zip(words) {
            word.store(value, Ordering::Release);
        }
        self.own().altstack_set.store(1, Ordering::Release);
    }
}

/// An entry for a vfork child that will run on thread pointer `tp`. Waits
/// while every entry is held by another thread's child. `None`: no memory.
fn claim_vfork(tp: u64, work_base: u64) -> Option<u32> {
    super::files::before_vfork();
    let parent = svc6(NR_GETPID, 0, 0, 0, 0, 0, 0) as u32;
    loop {
        for (i, v) in VFORK.iter().enumerate() {
            if v.state
                .compare_exchange(FREE, BUSY, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                continue;
            }
            let at = v.view.load(Ordering::Relaxed);
            if at == 0 {
                let at = super::memory::own_map(VIEW_BYTES, 3, 0x22, u64::MAX, 0);
                if at <= 0 {
                    v.state.store(FREE, Ordering::Release);
                    return None;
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
                view.changed.store(0, Ordering::Relaxed);
                view.altstack_set.store(0, Ordering::Relaxed);
            }
            v.work_base.store(work_base, Ordering::Relaxed);
            v.parent.store(parent, Ordering::Relaxed);
            v.tpidr.store(tp, Ordering::Release);
            v.state.store(LIVE, Ordering::Release);
            ACTIVE.fetch_add(1, Ordering::AcqRel);
            return Some(i as u32 + 1);
        }
        super::yield_hint();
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
        if base != 0 {
            super::memory::own_unmap(base, linux_libos::clone::VFORK_WORK_BYTES);
        }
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

/// A redirected clone or clone3: resume the application at the stub with its
/// own registers, which issues the call (see the module comment).
pub(super) fn redirect(frame: &mut SvcRedirectFrameV1, nr: u64) {
    let (flags, tls) = if nr == NR_CLONE {
        (frame.x[0], frame.x[3])
    } else if frame.x[1] >= CLONE3_ARGS_MIN && frame.x[0] >= 0x1000 {
        // SAFETY: the caller's clone_args of at least CLONE3_ARGS_MIN bytes
        // (a fault is the caller's, as for the other calls the libOS serves).
        unsafe {
            let args = frame.x[0] as *const u64;
            (
                args.read_unaligned(),
                args.add(CLONE3_TLS_WORD).read_unaligned(),
            )
        }
    } else {
        (0, 0) // the Kernel refuses it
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
        let base = if flags & CLONE_VFORK != 0 {
            let at =
                super::memory::own_map(linux_libos::clone::VFORK_WORK_BYTES, 3, 0x22, u64::MAX, 0);
            if at <= 0 {
                frame.x[0] = (-abi::errno::ENOMEM) as u64;
                return;
            }
            at as u64
        } else {
            0
        };
        let tp = if flags & CLONE_SETTLS != 0 {
            tls
        } else {
            tpidr()
        };
        let Some(entry) = claim_vfork(tp, base) else {
            if base != 0 {
                super::memory::own_unmap(base, linux_libos::clone::VFORK_WORK_BYTES);
            }
            frame.x[0] = (-abi::errno::ENOMEM) as u64;
            return;
        };
        entry
    } else {
        0
    };
    let slot = claim_slot(if kind == Kind::Thread { 2 } else { 1 });
    slot.kind.store(kind as u32, Ordering::Relaxed);
    slot.vfork.store(vfork, Ordering::Relaxed);
    slot.fresh_stack.store(
        u32::from(flags & (CLONE_VM | CLONE_VFORK | CLONE_SETTLS) == CLONE_VM | CLONE_SETTLS),
        Ordering::Relaxed,
    );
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
    if result == 0 {
        if slot.fresh_stack.load(Ordering::Acquire) != 0 {
            super::thread_state::forget_altstack();
        }
        match kind {
            // The child's own copy of memory: other threads' slots and vfork
            // entries were copied in flight and are not this process's.
            Some(Kind::Copy) => {
                after_fork();
                super::direct::after_fork();
                super::files::after_fork();
            }
            Some(Kind::Thread) => {
                #[cfg(recovery_diagnostic)]
                if super::contract::active() {
                    super::contract::enter(slot.name.load(Ordering::Acquire));
                }
                slot.refs.fetch_sub(1, Ordering::AcqRel);
            }
            // The parent frees both once the child has exec'd or exited.
            _ => {}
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
    for slot in &SLOT {
        slot.refs.store(0, Ordering::Relaxed);
    }
    for v in &VFORK {
        // In the private copy no sibling can still be using its published
        // stack. A slot in transition has no stable mapping to release.
        let base = v.work_base.swap(0, Ordering::Relaxed);
        if v.state.load(Ordering::Relaxed) == LIVE && base != 0 {
            super::memory::own_unmap(base, linux_libos::clone::VFORK_WORK_BYTES);
        }
        v.state.store(FREE, Ordering::Relaxed);
    }
    ACTIVE.store(0, Ordering::Release);
    super::exec::after_fork();
    super::refusal::after_fork();
    super::bootfs::after_fork();
    super::thread_state::after_fork();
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
/// one runs on this thread pointer). Its descriptor calls go to the Kernel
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
    let shared = view.resolve(a);
    let object = shared.and_then(eventfd::object_at);
    let word = shared.and_then(device::device_of);
    let end = shared.and_then(super::pty::end_at);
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
                if !is_error(ret) {
                    view.alias(ret as u64, stdin);
                }
                ret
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
            view.forget_range(a, b);
            ret
        }
        NR_DUP3 => {
            let replaces_hidden = view.hidden(b);
            let ret = svc6(NR_DUP3, a, b, c, 0, 0, 0);
            if !is_error(ret) {
                if replaces_hidden {
                    view.lose(b);
                }
                view.alias(b, shared);
            }
            ret
        }
        NR_DUP => {
            let ret = svc6(NR_DUP, a, 0, 0, 0, 0, 0);
            if !is_error(ret) {
                view.alias(ret as u64, shared);
            }
            ret
        }
        NR_FCNTL if b == F_DUPFD || b == F_DUPFD_CLOEXEC => {
            let ret = svc6(NR_FCNTL, a, b, c, 0, 0, 0);
            if !is_error(ret) {
                view.alias(ret as u64, shared);
            }
            ret
        }
        NR_FCNTL if b == F_GETFL || b == F_SETFL => match (object, word) {
            (Some(obj), _) => eventfd::status_flags(obj, b, c),
            // The device's flags are this process's table entry: F_SETFL
            // reaches only the placeholder.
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
        // eventfd2, the random device paths, SCM_RIGHTS and every other
        // call: the Kernel's answer (the child creates no libOS object);
        // fstat and lseek composed from the descriptor's record (stage FD).
        _ => super::descriptor::kernel(nr, a, b, c, d, e, f, judged),
    }
}
