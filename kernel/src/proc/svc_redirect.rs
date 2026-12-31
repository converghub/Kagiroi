//! Experimental SVC redirect registrations (`abi::svc_redirect`).
//!
//! The Kernel keeps one fact per execution: which personality calls of that
//! execution return to its own handler, bound to the address-space root the
//! registration was made in. A registration of another root (after an image
//! replacement) is never used. A clone child starts with its parent's
//! registration bound to the child's own root.
//!
//! A registration may also name the signal upcall entry of the same libOS
//! (`abi::signal_upcall`, stage B2-1): an entry inside the passthrough range,
//! the reserve below the interrupted stack and a guard range. A new
//! registration drops it; it follows the registration's root and clones.
use abi::svc_redirect::{SvcRedirectConfigV1, SvcRedirectStackV1};
use core::sync::atomic::{AtomicU32, Ordering};

/// Linux/AArch64 `exit`: the end of one thread.
pub(crate) const THREAD_EXIT_NR_V1: usize = 93;

/// What becomes of a selected call whose redirect frame cannot be written
/// below its stack (not a moment's refusal: that call is repeated).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UnwritableFrame {
    /// The thread's `exit` only: it is not redirected, and the Kernel's
    /// dispatch ends the thread by the same path as any exit it was never
    /// asked to redirect (clear_child_tid, its wake, the group's census). A
    /// thread that has unmapped its own stack (musl's `__unmapself`) has no
    /// room for a frame, and an exit cannot be refused: EFAULT would let the
    /// thread run on into the code after it.
    Unredirected,
    /// Every other call answers EFAULT; the Kernel runs none of them.
    Refused,
}

/// The one exception to "a selected call never runs in the Kernel"
/// (`UnwritableFrame`). `exit_group` is not part of it.
pub(crate) const fn unwritable_frame(nr: usize) -> UnwritableFrame {
    if nr == THREAD_EXIT_NR_V1 {
        UnwritableFrame::Unredirected
    } else {
        UnwritableFrame::Refused
    }
}

/// The signal upcall entry of a registration's libOS.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg(any(test, kagiroi_linux_personality_active))]
pub struct SignalUpcallV1 {
    pub entry: u64,
    pub reserve: u64,
    pub guard_lo: u64,
    pub guard_hi: u64,
    /// The entry accepts the tagged synchronous records of B2-2.
    pub synchronous: bool,
    /// Explicit opt-in, never implied by accepting instruction signals.
    pub data_abort: bool,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl SignalUpcallV1 {
    /// The entry lies in `config`'s passthrough range (the libOS text).
    pub fn valid_for(&self, config: &SvcRedirectConfigV1) -> bool {
        if self.data_abort && !self.synchronous {
            return false;
        }
        abi::signal_upcall::registration_valid_v1(
            self.entry,
            self.reserve,
            self.guard_lo,
            self.guard_hi,
            config.passthrough_lo,
            config.passthrough_hi,
        )
    }

    /// No upcall interrupts the libOS text or the guard range.
    pub fn excludes(&self, config: &SvcRedirectConfigV1, pc: u64) -> bool {
        abi::signal_upcall::upcall_excluded_v1(
            pc,
            config.passthrough_lo,
            config.passthrough_hi,
            self.guard_lo,
            self.guard_hi,
        )
    }
}

#[derive(Clone, Copy)]
struct Entry {
    pid: u32,
    root: u64,
    config: SvcRedirectConfigV1,
    stack: SvcRedirectStackV1,
    #[cfg(any(test, kagiroi_linux_personality_active))]
    signal: Option<SignalUpcallV1>,
}

pub struct SvcRedirectTableV1<const N: usize> {
    present: [AtomicU32; N],
    entries: [spin::Mutex<Option<Entry>>; N],
}

impl<const N: usize> SvcRedirectTableV1<N> {
    pub const fn new() -> Self {
        Self {
            present: [const { AtomicU32::new(0) }; N],
            entries: [const { spin::Mutex::new(None) }; N],
        }
    }

    fn slot(pid: u32) -> usize {
        pid as usize % N
    }

    /// Cheap check on every personality call: no lock unless this exact PID registered.
    pub fn maybe_registered(&self, pid: u32) -> bool {
        pid != 0 && self.present[Self::slot(pid)].load(Ordering::Acquire) == pid
    }

    pub fn register(&self, pid: u32, root: u64, config: SvcRedirectConfigV1) -> Result<(), isize> {
        if pid == 0 || root == 0 || !config.is_valid() {
            return Err(-abi::errno::EINVAL);
        }
        let slot = Self::slot(pid);
        *self.entries[slot].lock() = Some(Entry {
            pid,
            root,
            config,
            stack: SvcRedirectStackV1::NONE,
            #[cfg(any(test, kagiroi_linux_personality_active))]
            signal: None,
        });
        self.present[slot].store(pid, Ordering::Release);
        Ok(())
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    /// Name the signal upcall entry of `pid`'s registration in `root`.
    pub fn set_signal(&self, pid: u32, root: u64, upcall: SignalUpcallV1) -> Result<(), isize> {
        if !self.maybe_registered(pid) {
            return Err(-abi::errno::ENOENT);
        }
        let mut entry = self.entries[Self::slot(pid)].lock();
        match entry.as_mut() {
            Some(e) if e.pid == pid && e.root == root => {
                if !upcall.valid_for(&e.config) {
                    return Err(-abi::errno::EINVAL);
                }
                e.signal = Some(upcall);
                Ok(())
            }
            _ => Err(-abi::errno::ENOENT),
        }
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    /// The registration of `pid` made in `root` with its signal upcall entry.
    pub fn lookup_signal(
        &self,
        pid: u32,
        root: u64,
    ) -> Option<(SvcRedirectConfigV1, SignalUpcallV1)> {
        self.lookup(pid, root)?;
        let entry = self.entries[Self::slot(pid)].lock();
        match *entry {
            Some(e) if e.pid == pid && e.root == root => Some((e.config, e.signal?)),
            _ => None,
        }
    }

    /// Bind only the calling execution in the root that registered it.
    pub fn set_stack(&self, pid: u32, root: u64, stack: SvcRedirectStackV1) -> Result<(), isize> {
        let mut entry = self.entries[Self::slot(pid)].lock();
        match entry.as_mut() {
            Some(e) if e.pid == pid && e.root == root => {
                e.stack = stack;
                Ok(())
            }
            _ => Err(-abi::errno::ENOENT),
        }
    }

    pub fn clear(&self, pid: u32) {
        let slot = Self::slot(pid);
        let mut entry = self.entries[slot].lock();
        if entry.is_some_and(|e| e.pid == pid) {
            *entry = None;
            let _ =
                self.present[slot].compare_exchange(pid, 0, Ordering::AcqRel, Ordering::Acquire);
        }
    }

    /// The registration of `pid` made in address-space `root`. A registration
    /// made in another root is dropped.
    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub fn lookup(&self, pid: u32, root: u64) -> Option<SvcRedirectConfigV1> {
        self.target(pid, root).map(|(config, _)| config)
    }

    /// Obtain the handler and its work area in a single observation.
    pub fn target(&self, pid: u32, root: u64) -> Option<(SvcRedirectConfigV1, SvcRedirectStackV1)> {
        if !self.maybe_registered(pid) {
            return None;
        }
        let slot = Self::slot(pid);
        let mut entry = self.entries[slot].lock();
        match *entry {
            Some(e) if e.pid == pid && e.root == root => Some((e.config, e.stack)),
            Some(e) if e.pid == pid => {
                *entry = None;
                let _ = self.present[slot].compare_exchange(
                    pid,
                    0,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
                None
            }
            _ => None,
        }
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    /// A clone child starts with the parent's registration in its own root.
    /// A stale registration in the child's slot is always removed.
    pub fn inherit(&self, parent: u32, parent_root: u64, child: u32, child_root: u64) {
        if child == 0 {
            return;
        }
        let inherited = self.lookup(parent, parent_root).map(|config| {
            let signal = self
                .lookup_signal(parent, parent_root)
                .map(|(_, upcall)| upcall);
            (config, signal)
        });
        let slot = Self::slot(child);
        let mut entry = self.entries[slot].lock();
        match inherited {
            Some((config, signal)) if child_root != 0 => {
                *entry = Some(Entry {
                    pid: child,
                    root: child_root,
                    config,
                    // A child can share the address space with its parent.
                    stack: SvcRedirectStackV1::NONE,
                    signal,
                });
                self.present[slot].store(child, Ordering::Release);
            }
            _ => {
                *entry = None;
                self.present[slot].store(0, Ordering::Release);
            }
        }
    }
}

#[cfg(not(test))]
pub(crate) static SVC_REDIRECTS: SvcRedirectTableV1<{ abi::proc::PID_SLOT_COUNT_V1 }> =
    SvcRedirectTableV1::new();

#[cfg(not(test))]
fn current_root(pid: u32) -> Option<u64> {
    crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(pid)
        .map(|identity| identity.root)
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Clone children: copy the parent's registration into the child's root.
#[cfg(not(test))]
pub(crate) fn inherit(parent: u32, child: u32) {
    if !SVC_REDIRECTS.maybe_registered(parent) {
        // Still clear a stale entry the child's slot may hold.
        SVC_REDIRECTS.inherit(parent, 0, child, 0);
        return;
    }
    let (Some(parent_root), Some(child_root)) = (current_root(parent), current_root(child)) else {
        SVC_REDIRECTS.inherit(parent, 0, child, 0);
        return;
    };
    SVC_REDIRECTS.inherit(parent, parent_root, child, child_root);
}

/// Register for the caller's current address space.
#[cfg(not(test))]
pub(crate) fn register(pid: u32, config: SvcRedirectConfigV1) -> Result<(), isize> {
    let root = current_root(pid).ok_or(-abi::errno::ESRCH)?;
    SVC_REDIRECTS.register(pid, root, config)
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Name the signal upcall entry of the caller's registration in its current
/// address space.
#[cfg(not(test))]
pub(crate) fn register_signal(pid: u32, upcall: SignalUpcallV1) -> Result<(), isize> {
    let root = current_root(pid).ok_or(-abi::errno::ESRCH)?;
    SVC_REDIRECTS.set_signal(pid, root, upcall)
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// The address-space root, registration and signal upcall entry that apply
/// to `pid` now. `Err`: the address space could not be observed (another
/// core was changing it).
#[cfg(not(test))]
pub(crate) fn signal_upcall(
    pid: u32,
) -> Result<
    Option<(
        crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1,
        SvcRedirectConfigV1,
        SignalUpcallV1,
    )>,
    (),
> {
    if !SVC_REDIRECTS.maybe_registered(pid) {
        return Ok(None);
    }
    for _ in 0..64 {
        if let Some(identity) =
            super::execution_address_identity::proc_execution_address_identity_for_pid(pid)
        {
            return Ok(SVC_REDIRECTS
                .lookup_signal(pid, identity.root)
                .map(|(config, upcall)| (identity, config, upcall)));
        }
        core::hint::spin_loop();
    }
    Err(())
}

/// The registration that applies to `pid` now, if any. `Err` means `pid` is
/// registered but its address space could not be observed even after a few
/// tries (another core was changing it): the caller repeats the call instead
/// of letting the Kernel run a call the handler claimed.
#[cfg(all(not(test), kagiroi_linux_personality_active))]
pub(crate) fn current(pid: u32) -> Result<Option<SvcRedirectConfigV1>, ()> {
    match current_target(pid) {
        Ok(target) => Ok(target.map(|(config, _)| config)),
        Err(()) => Err(()),
    }
}

#[cfg(not(test))]
pub(crate) fn register_stack(pid: u32, stack: SvcRedirectStackV1) -> Result<(), isize> {
    let root = current_root(pid).ok_or(-abi::errno::ESRCH)?;
    SVC_REDIRECTS.set_stack(pid, root, stack)
}

#[cfg(not(test))]
pub(crate) fn current_target(
    pid: u32,
) -> Result<Option<(SvcRedirectConfigV1, SvcRedirectStackV1)>, ()> {
    if !SVC_REDIRECTS.maybe_registered(pid) {
        return Ok(None);
    }
    for _ in 0..64 {
        if let Some(root) = current_root(pid) {
            return Ok(SVC_REDIRECTS.target(pid, root));
        }
        core::hint::spin_loop();
    }
    Err(())
}
