//! Custody of a single interrupted context in its registered address space.
use super::execution_address_identity::ProcExecutionAddressIdentityV1;
use super::svc_redirect::{self, SignalUpcallV1};
use super::task_resources::{Registry, Task, TaskAdmission};
use super::task_signals::{Notice, Offer, PendingSignal, PendingSlot, TaskSignals};
use crate::arch::aarch64::usermode::{TrapFrame, validate_user_range};
use crate::memory::io_copy;
use crate::sync::Mutex;
use abi::signal_upcall::{self as wire, RecordV1};
use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicU32, Ordering};

static ARMED: [AtomicU32; abi::proc::PID_SLOT_COUNT_V1] =
    [const { AtomicU32::new(0) }; abi::proc::PID_SLOT_COUNT_V1];

#[derive(Clone, Copy, PartialEq)]
struct Held {
    identity: ProcExecutionAddressIdentityV1,
    record: RecordV1,
}

static HELD: Mutex<BTreeMap<u32, Held>> = Mutex::new(BTreeMap::new());

/// Keep the addressing class when a group has selected a single receiver.
#[derive(Clone, Copy)]
pub(crate) struct Destination {
    pub(crate) tid: u32,
    pub(crate) group_offer: bool,
}

/// An event can be offered only to a current execution. The process-table
/// lock is never nested inside a task-registry lock.
pub(crate) fn live(tid: u32) -> bool {
    tid != 0 && super::PROC_TABLE.lock().get_opt(tid).is_some()
}

pub(crate) fn bit(number: u32) -> Result<u64, isize> {
    number
        .checked_sub(1)
        .and_then(|n| 1u64.checked_shl(n))
        .ok_or(-abi::errno::EINVAL)
}

fn publish_event(tid: u32) {
    arm(tid);
    wake_waiter(tid);
}

/// Tell an exact thread that a signal wait of it may be over. The caller
/// holds no registry or queue guard.
///
/// The ready bit alone reaches only a thread its core still holds: once that
/// core has taken other work the waiter has no run-queue row, and nothing
/// looks at the bit before its own deadline. A thread that ended since is
/// refused by both steps, and one woken without need only looks again.
pub(crate) fn wake_waiter(tid: u32) {
    crate::sched::waitset::signal(tid, abi::waitset::WAITSET_SIGNAL);
    // The running caller looks at its own events when it returns.
    if crate::proc::current_pid() != Some(tid) {
        crate::sched::wake_pid(tid);
    }
}

impl<R, G> Registry<R, G> {
    /// Take one roster snapshot for a process-directed event. The lowest-numbered
    /// live member is preferred. A queued group offer belongs to their bank.
    pub(crate) fn receiver(&self, group: u32, mask: u64) -> Option<u32> {
        if !live(group) {
            return None;
        }
        let members = super::thread_membership::roster(group);
        if members.is_empty() {
            return Some(group);
        }
        let first = {
            let table = super::PROC_TABLE.lock();
            members
                .iter()
                .copied()
                .filter(|&id| id != 0 && table.get_opt(id).is_some())
                .min()?
        };
        if mask == 0 {
            return Some(first);
        }
        Some(
            core::iter::once(first)
                .chain(members.into_iter().filter(|&tid| tid != first))
                .find(|&tid| {
                    live(tid)
                        && self
                            .lock()
                            .get(&tid)
                            .is_some_and(|s| s.signals.mask() & mask == 0)
                })
                .unwrap_or(first),
        )
    }

    /// Observe or update only a live row. No notification or descriptor
    /// operation may recreate an execution after the last close.
    fn with_signals<T>(&self, tid: u32, apply: impl FnOnce(&mut Signals) -> T) -> Option<T> {
        self.lock().get_mut(&tid).map(|state| {
            state
                .signals
                .observe(if super::task_signals::counters_active() {
                    crate::arch::aarch64::timer::read_cntvct()
                } else {
                    0
                });
            apply(&mut state.signals)
        })
    }

    pub(crate) fn queue_event(&self, tid: u32, bit: u64) -> Result<(), isize> {
        self.with_signals(tid, |signals| signals.raise(bit))
            .ok_or(-abi::errno::ESRCH)?;
        publish_event(tid);
        Ok(())
    }

    /// Each member sees one shared claim. Reparenting may need to wake
    /// the new reaper without a new child record. The exit ledger still
    /// owns the wait result, independently of notice consumption.
    pub(crate) fn notify_parent(
        &self,
        child: u32,
        parent: u32,
        info: Option<(
            abi::child_exit::RecordV1,
            crate::cap::credentials::Credentials,
        )>,
    ) where
        Task<R, G>: TaskAdmission,
    {
        let notice = info.and_then(|(record, creds)| {
            if parent == 0 || record.pid == 0 {
                return None;
            }
            let uid = self.lock().get(&parent)?.user_ns.ids(creds).uid.real;
            Some(Notice::new(record, uid))
        });
        let notice = Arc::new(notice.unwrap_or_else(Notice::unrecorded));
        super::task_resources::notify_parent(child, parent, |target| {
            self.lock()
                .entry(target)
                .or_insert_with(|| Task::<R, G>::new(target))
                .signals
                .queue_notice(CHILD_BIT, &notice);
            publish_event(target);
        });
    }

    /// A probe checks the same full target and service boundary as a send.
    /// Resolve domain membership, disposition and the pending-bit change
    /// under one registry guard. Notify the scheduler only after unlock.
    pub(crate) fn offer_event(
        &self,
        caller: u32,
        destination: Destination,
        number: u32,
        is_service: impl Fn(u32) -> bool,
        forced: bool,
        default_fatal: bool,
        admit_init: impl FnOnce(bool, bool) -> Result<(), isize>,
    ) -> Result<Offer, isize> {
        use super::thread_membership::leader;
        let tid = destination.tid;
        if !live(tid) {
            return Err(-abi::errno::ESRCH);
        }
        let group = leader(tid);
        let service = [tid, group]
            .into_iter()
            .any(|pid| super::is_reserved_pid(pid) || is_service(pid));
        if !super::signal_target_core::admits_signal(leader(caller), group, service) {
            return Err(-abi::errno::EPERM);
        }
        if number == 0 {
            return Ok(Offer::Discarded);
        }
        let bit = bit(number)?;
        let (outcome, shared) = {
            let mut states = self.lock();
            let domain = states.get(&caller).map(|state| state.pid_ns.domain_id());
            // Bind the sending generation while both rows are live. Use
            // the receiver's view, including 0 for an invisible group.
            let sender = if states
                .get(&tid)
                .is_some_and(|t| t.signals.captures_origins())
            {
                states
                    .get(&caller)
                    .map(|s| (s.pid_ns.group_numbers(s.leader(caller)), s.creds))
            } else {
                None
            };
            let target = states.get_mut(&tid).ok_or(-abi::errno::ESRCH)?;
            let init = target.pid_ns.init() == Some(group);
            let same = domain == Some(target.pid_ns.domain_id());
            let existed = target.signals.ordinary_pending(bit);
            let outcome = target
                .signals
                .offer(bit, forced, default_fatal, |handled| {
                    if init {
                        admit_init(same, handled)
                    } else {
                        Ok(())
                    }
                })?;
            let mut shared = false;
            if outcome == Offer::Queued {
                // A deadline and a later direct offer must be compared
                // against the same sample, under the admission guard.
                let now = crate::arch::aarch64::timer::read_cntvct();
                if destination.group_offer && !existed && super::task_signals::counters_active() {
                    target.signals.fold_group_offer(bit, now);
                }
                let visible = if let Some((groups, creds)) = sender {
                    let pid = groups.visible(target.pid_ns.domain_id());
                    let uid = target.user_ns.ids(creds).uid.real;
                    Some((pid, uid))
                } else {
                    None
                };
                target.signals.record_origin(
                    bit,
                    existed,
                    !destination.group_offer,
                    visible,
                    now,
                )?;
                shared = destination.group_offer;
            }
            (outcome, shared)
        };
        if outcome == Offer::Queued {
            publish_event(tid);
            if shared {
                self.wake_peers(tid, true);
            }
        }
        Ok(outcome)
    }

    // Peers may be waiting with later bounds. Snapshot full live IDs
    // in bounded chunks and never take a waitset lock under the registry.
    // A new child sees the current bank before it can enter any wait.
    fn wake_peers(&self, pid: u32, delivery: bool) {
        let mut from = 0;
        loop {
            let mut peers = [0; 16];
            let mut n = 0;
            {
                let states = self.lock();
                let Some(owner) = states.get(&pid) else {
                    break;
                };
                for (&tid, task) in states.range(from..) {
                    if tid != pid && owner.signals.same_counters(&task.signals) {
                        peers[n] = tid;
                        n += 1;
                        if n == peers.len() {
                            break;
                        }
                    }
                }
            }
            for &tid in &peers[..n] {
                if delivery {
                    publish_event(tid);
                } else {
                    wake_waiter(tid);
                }
            }
            if n < peers.len() {
                break;
            }
            let Some(next) = peers[n - 1].checked_add(1) else {
                break;
            };
            from = next;
        }
    }

    fn set_disposition(&self, pid: u32, signal: u32, class: u64) {
        let bit = 1u64 << (signal - 1);
        let action = wire::disposition_v1(signal, class);
        let mut observation = None;
        self.update_group_events(pid, true, |state| {
            if action.discard {
                // Sample once under the registry guard. Do not cancel an
                // arm that was still in the future at this transition.
                state.observe(*observation.get_or_insert_with(|| {
                    if super::task_signals::counters_active() {
                        crate::arch::aarch64::timer::read_cntvct()
                    } else {
                        0
                    }
                }));
            }
            state.set_disposition(bit, action.handled, action.ignored, action.discard);
        });
    }

    pub(crate) fn update_group_events(
        &self,
        pid: u32,
        include_caller: bool,
        mut apply: impl FnMut(&mut Signals),
    ) {
        let members = super::thread_membership::roster(pid);
        let mut states = self.lock();
        for member in core::iter::once(pid)
            .filter(|_| include_caller)
            .chain(members.into_iter().filter(|member| *member != pid))
        {
            if let Some(state) = states.get_mut(&member) {
                apply(&mut state.signals);
            }
        }
    }
}

/// The pending mechanism has new work for this exact thread.
pub(crate) fn arm(pid: u32) {
    if pid != 0 {
        ARMED[abi::proc::pid_slot_v1(pid)].store(pid, Ordering::Release);
    }
}

fn disarm(pid: u32) {
    let _ = ARMED[abi::proc::pid_slot_v1(pid)].compare_exchange(
        pid,
        0,
        Ordering::AcqRel,
        Ordering::Acquire,
    );
}

pub(crate) fn retire(pid: u32) {
    disarm(pid);
    HELD.lock().remove(&pid);
}

pub(crate) struct Delivery {
    pub(crate) identity: ProcExecutionAddressIdentityV1,
    upcall: SignalUpcallV1,
    sp: u64,
    pc: u64,
    pstate: u64,
}

impl Delivery {
    /// Called outside kernel locks with the live EL0 exception frame.
    pub(crate) fn asynchronous(pid: u32, pstate: u64) -> Option<Self> {
        if pid == 0 || ARMED[abi::proc::pid_slot_v1(pid)].load(Ordering::Acquire) != pid {
            return None;
        }
        let Some((identity, config, upcall)) = svc_redirect::signal_upcall(pid).ok()? else {
            disarm(pid);
            return None;
        };
        // Earlier return work may have updated this exception's ELR.
        let pc: u64;
        // SAFETY: this is the current exception's return address.
        unsafe {
            core::arch::asm!("mrs {}, elr_el1", out(reg) pc, options(nomem, nostack, preserves_flags));
        }
        if upcall.excludes(&config, pc) || slot_occupied(identity) {
            return None;
        }
        disarm(pid);
        let _ = crate::sched::waitset::pop_ready(pid, abi::waitset::WAITSET_SIGNAL);
        Some(Self {
            identity,
            upcall,
            sp: user_sp(),
            pc,
            pstate,
        })
    }

    /// A synchronous request must have been stopped at the architectural
    /// exception. Instruction exceptions in the registered handler's range
    /// belong to the handler itself.
    pub(crate) fn synchronous(
        pid: u32,
        pc: u64,
        pstate: u64,
        instruction: bool,
    ) -> Option<(Self, u64)> {
        let (identity, config, upcall) = svc_redirect::signal_upcall(pid).ok()??;
        if !upcall.synchronous || pc < 4 || (instruction && upcall.excludes(&config, pc)) {
            return None;
        }
        if slot_occupied(identity) {
            return None;
        }
        let delivery = Self {
            identity,
            upcall,
            sp: user_sp(),
            pc,
            pstate,
        };
        let stack = delivery.stack()?;
        (pstate & 0x1f == 0 && validate_user_range(stack, 1)).then_some((delivery, stack))
    }

    pub(crate) fn stack(&self) -> Option<u64> {
        wire::upcall_stack_v1(self.sp, self.upcall.reserve)
    }

    pub(crate) fn record(&self, tf: &TrapFrame, mask: u64, restore: u64) -> RecordV1 {
        let mut record = RecordV1 {
            sp: self.sp,
            pc: self.pc,
            pstate: self.pstate,
            code: wire::SI_USER,
            mask: restore,
            active_mask: mask,
            ..Default::default()
        };
        record.x.copy_from_slice(&tf.regs()[..31]);
        record
    }

    /// Publish the snapshot before changing the live return registers.
    /// Both operations run on the current thread's exception path.
    pub(crate) fn enter(self, tf: &mut TrapFrame, stack: u64, record: RecordV1) -> bool {
        let identity = self.identity;
        {
            let mut slots = HELD.lock();
            if slots
                .get(&identity.pid)
                .is_some_and(|held| held.identity == identity)
            {
                return false;
            }
            slots.insert(identity.pid, Held { identity, record });
        }
        tf.set_x(0, 0);
        set_user_control(stack, self.upcall.entry, self.pstate);
        true
    }
}

fn slot_occupied(identity: ProcExecutionAddressIdentityV1) -> bool {
    let mut slots = HELD.lock();
    match slots.get(&identity.pid) {
        Some(held) if held.identity == identity => true,
        Some(_) => {
            slots.remove(&identity.pid);
            false
        }
        None => false,
    }
}

/// A refused copy leaves the slot intact. A successful copy can consume only
/// the exact record and address revision it observed, even after a replacement.
pub(crate) fn fetch(
    pid: u32,
    copy: impl FnOnce(&[u8]) -> Result<(), isize>,
) -> Result<RecordV1, isize> {
    let Some((identity, _, upcall)) = svc_redirect::signal_upcall(pid).ok().flatten() else {
        return Err(-abi::errno::EINVAL);
    };
    let held = HELD
        .lock()
        .get(&pid)
        .copied()
        .filter(|held| {
            let allowed =
                held.identity == identity && (held.record.info_tag == 0 || upcall.synchronous);
            allowed
                && (held.record.info_tag == 0
                    || held.record.signo != wire::SIGSEGV
                    || upcall.data_abort)
        })
        .ok_or(-abi::errno::EINVAL)?;
    copy(&held.record.to_bytes())?;
    let mut slots = HELD.lock();
    if slots.get(&pid) != Some(&held) {
        return Err(-abi::errno::EINVAL);
    }
    slots.remove(&pid);
    Ok(held.record)
}

fn user_sp() -> u64 {
    let sp: u64;
    // SAFETY: read the interrupted thread's register in its exception path.
    unsafe {
        core::arch::asm!("mrs {}, sp_el0", out(reg) sp, options(nomem, nostack, preserves_flags));
    }
    sp
}

fn set_user_control(sp: u64, pc: u64, pstate: u64) {
    // SAFETY: the registered upcall and its stack were admitted for this exception.
    unsafe {
        core::arch::asm!(
            "msr sp_el0, {sp}",
            "msr elr_el1, {pc}",
            "msr spsr_el1, {pstate}",
            sp = in(reg) sp,
            pc = in(reg) pc,
            pstate = in(reg) pstate,
            options(nomem, nostack, preserves_flags)
        );
    }
}

type Signals = TaskSignals<ProcExecutionAddressIdentityV1>;
const CHILD_BIT: u64 = 1 << (wire::SIGCHLD - 1);
const NR: usize = abi::syscall::SYS_EXO_SIGNAL_V1;

use super::resident_task::{TASKS, with_state_mut};

fn mark_fatal(pid: u32, signal: u8) {
    super::call_filter_active::mark_fatal(&mut TASKS.lock(), pid, true, signal);
}

fn default_fatal(sig: u32) -> bool {
    wire::linux_default_v1(sig).is_some_and(|disposition| disposition.terminates())
}

/// A namespace leader accepts handled events and a forced termination
/// from an ancestor. The stop operation is not implemented.
pub(crate) fn needs_termination(caller: u32, target: Destination, sig: u32) -> Result<bool, isize> {
    let forced = sig == wire::SIGKILL;
    let outcome = TASKS.offer_event(
        caller,
        target,
        sig,
        super::compat_service_binding::is_bound_service_pid,
        forced,
        default_fatal(sig),
        |same, handled| {
            if sig == wire::SIGSTOP {
                return Err(-abi::errno::EOPNOTSUPP);
            }
            if (forced && same) || (!forced && !handled) {
                return Err(-abi::errno::EPERM);
            }
            Ok(())
        },
    )?;
    Ok(outcome == crate::proc::task_signals::Offer::Fatal)
}

enum Next {
    Fatal(u32),
    Handler(RecordV1),
}

fn dequeue(pid: u32, delivery: &Delivery, tf: &TrapFrame) -> Option<Next> {
    let (pending, restore) = TASKS
        .with_signals(pid, |signals| {
            signals.dequeue(
                delivery.identity,
                wire::SIGNAL_MASK_V1,
                wire::SIGCHLD,
                default_fatal,
            )
        })
        .flatten()?;
    match pending {
        PendingSignal::Fatal(sig) => Some(Next::Fatal(sig)),
        PendingSignal::Handler { sig, mask, child } => {
            // The handler's mask builds on the suspended mask. Its return
            // restores the mask the caller had before the suspension.
            let mut record = delivery.record(tf, mask, restore.unwrap_or(mask));
            record.signo = sig;
            if let Some(info) = child {
                record.code = info.code;
                record.pid = info.pid;
                record.uid = info.uid;
                record.status = info.status;
            }
            Some(Next::Handler(record))
        }
    }
}

fn suspend(pid: u32, args: [u64; 6]) -> Result<isize, isize> {
    use abi::errno::{EINVAL, EOPNOTSUPP, ESRCH};
    let Ok(Some((identity, _, _))) = crate::proc::svc_redirect::signal_upcall(pid) else {
        return Err(-EOPNOTSUPP);
    };
    let mask = match args[1] {
        wire::SIGSUSPEND_BEGIN_V1 if args[2] != 0 && args[3] == 8 => {
            let mut raw = [0u8; 8];
            io_copy::read_current(NR, args[2], &mut raw)?;
            Some(u64::from_le_bytes(raw) & wire::SIGNAL_MASK_V1)
        }
        wire::SIGSUSPEND_POLL_V1 | wire::SIGSUSPEND_CANCEL_V1 if args[2] | args[3] == 0 => None,
        _ => return Err(-EINVAL),
    };
    let cancel = args[1] == wire::SIGSUSPEND_CANCEL_V1;
    let pending = TASKS
        .with_signals(pid, |signals| {
            signals.suspend(
                identity,
                mask,
                cancel,
                wire::SIGNAL_MASK_V1,
                wire::SIGCHLD,
                default_fatal,
            )
        })
        .ok_or(-ESRCH)??;
    if cancel || pending {
        arm(pid);
    }
    Ok(isize::from(pending))
}

/// A wait the libOS serves ends for a signal (an arming's `FLAG_SIGNAL_V1`,
/// stage B2-3): the calling thread's next deliverable signal under its mask
/// now (the wait's own) is selected for its next application return, as a
/// suspension selects one, and its frame restores `restore` (the mask before
/// the wait's; `None`: the current one). `None` when the thread has no libOS
/// entry (the Kernel's own SIGCHLD path serves it); otherwise whether a
/// signal ends the wait. A selection that waits for that return already
/// ends every later wait until it is delivered.
pub(crate) fn interrupt(pid: u32, restore: Option<u64>) -> Option<bool> {
    let Ok(Some((identity, _, _))) = crate::proc::svc_redirect::signal_upcall(pid) else {
        return None;
    };
    let selected = TASKS.with_signals(pid, |signals| {
        signals.interrupt(
            identity,
            restore,
            wire::SIGNAL_MASK_V1,
            wire::SIGCHLD,
            default_fatal,
        )
    })?;
    if selected {
        arm(pid);
    }
    Some(selected)
}

/// `OP_TAKE_V1` of the calling thread (stage B2-3): rt_sigtimedwait and
/// signalfd are the libOS's; the Kernel takes a pending signal of `set` and
/// reports what it holds of it. A record the copy refuses stays pending,
/// and a child record a peer thread claimed meanwhile is skipped.
fn take_in_set(pid: u32, set: u64, out: u64, flags: u64) -> isize {
    use abi::errno::{EINTR, EINVAL, ESRCH};
    if !wire::take_valid_v1(out, flags) {
        return -EINVAL;
    }
    let set = set & wire::SIGNAL_MASK_V1;
    if flags == wire::TAKE_PEEK_V1 {
        return TASKS
            .with_signals(pid, |signals| signals.peek(set))
            .map_or(-ESRCH, |signal| signal.map_or(0, |signal| signal as isize));
    }
    for _ in 0..4 {
        let Some(found) = TASKS.with_signals(pid, |signals| signals.begin_copy(set, wire::SIGCHLD))
        else {
            return -ESRCH;
        };
        let Some(read) = found else {
            break;
        };
        let sig = read.sig;
        let bytes = read.info().to_bytes();
        if let Err(errno) = io_copy::write_current(NR, out, &bytes) {
            // The group bit was hidden while reserved. Wake peers only
            // after releasing it, with no registry or bank lock held.
            if read.slot == PendingSlot::Group {
                drop(read);
                TASKS.wake_peers(pid, true);
            }
            return errno;
        }
        match TASKS.with_signals(pid, |signals| signals.commit_copy(read)) {
            Some(true) => return sig as isize,
            Some(false) => continue,
            None => return -ESRCH,
        }
    }
    if flags == wire::TAKE_INTERRUPT_V1 && interrupt(pid, None) == Some(true) {
        return -EINTR;
    }
    0
}

/// Return safe point of `pid` (EL0t, outside every Kernel lock). Returns
/// true when the caller must look again (the group was marked to retire).
/// Otherwise the return proceeds, into the libOS entry when a delivery was
/// started: the entry gets the stack `reserve` below the interrupted one
/// and nothing else; no user memory is touched here.
pub(crate) fn before_return(pid: u32, tf: &mut TrapFrame, pstate: u64) -> bool {
    // Also runs at the return from an IRQ to a computation making no
    // syscalls. No registry or scheduler lock is held by this caller.
    if super::task_signals::counters_active()
        && TASKS.with_signals(pid, |signals| signals.counter_due()) == Some(true)
    {
        arm(pid);
    }
    let Some(delivery) = Delivery::asynchronous(pid, pstate) else {
        return false;
    };
    match dequeue(pid, &delivery, tf) {
        None => false,
        Some(Next::Fatal(sig)) => {
            mark_fatal(pid, sig as u8);
            true
        }
        Some(Next::Handler(record)) => {
            let Some(stack) = delivery.stack() else {
                // Linux cannot deliver a frame when the stack has no room.
                mark_fatal(pid, wire::SIGSEGV as u8);
                return true;
            };
            // Group offers, including unrecorded child notifications,
            // were already claimed at the single shared address.
            delivery.enter(tf, stack, record);
            false
        }
    }
}

/// Route the fault facts to the registered execution before deciding to
/// terminate. No signal is dequeued and no mapping or mask is changed.
pub(crate) fn data_abort(
    tf: &mut TrapFrame,
    fault: &abi::fatal_page_fault_failure::Record,
) -> bool {
    let Some((delivery, stack)) = Delivery::synchronous(fault.pid, fault.elr, fault.spsr, true)
    else {
        return false;
    };
    if !delivery.upcall.data_abort || delivery.identity.root != fault.ttbr0_root {
        return false;
    }
    let Some(mask) = TASKS.with_signals(fault.pid, |signals| signals.mask()) else {
        return false;
    };
    let mut record = delivery.record(tf, mask, mask);
    record.set_synchronous(wire::SyncCauseV1::Instruction {
        signal: wire::InstructionSignalV1::DataAbort,
        address: fault.address,
        esr: fault.esr,
    });
    delivery.enter(tf, stack, record)
}

/// Enter the opted-in libOS for a synchronous exception of this execution
/// and return true, or false when it cannot be delivered (no handler, the
/// signal blocked, no synchronous entry): the caller ends the process. A
/// seccomp trap has already stopped the syscall when it reaches here; one
/// the libOS's own text or call stub issued is the application's call, and
/// its frame is written by the libOS as well. An instruction exception
/// inside the libOS is never the application's.
pub(crate) fn synchronous(
    pid: u32,
    tf: &mut TrapFrame,
    pc: u64,
    pstate: u64,
    cause: wire::SyncCauseV1,
) -> bool {
    let instruction = matches!(cause, wire::SyncCauseV1::Instruction { .. });
    let Some((delivery, stack)) = Delivery::synchronous(pid, pc, pstate, instruction) else {
        return false;
    };
    let bit = 1u64 << (cause.signo() - 1);
    let Some(mask) = TASKS
        .with_signals(pid, |signals| signals.handler_mask(bit))
        .flatten()
    else {
        return false;
    };
    let mut record = delivery.record(tf, mask, mask);
    record.set_synchronous(cause);
    delivery.enter(tf, stack, record)
}

fn replace_counter(pid: u32, a: [u64; 6]) -> Result<isize, isize> {
    // Only this execution's own registered upcall. Do not retain an
    // address-space pointer or an external destination.
    match crate::proc::svc_redirect::signal_upcall(pid) {
        Ok(Some(_)) => {}
        Ok(None) => return Err(-abi::errno::EOPNOTSUPP),
        Err(()) => return Err(-abi::errno::EAGAIN),
    }
    let retained = TASKS
        .with_signals(pid, |state| {
            state.counter_event(a[1], a[2], a[3], a[4], a[5])
        })
        .ok_or(-abi::errno::ESRCH)??;
    if a[2] != 0 {
        TASKS.wake_peers(pid, false);
    }
    Ok(retained)
}

/// `SYS_EXO_SIGNAL_V1` of the calling thread `pid`.
pub(crate) fn syscall(pid: Option<u32>, a: [u64; 6]) -> isize {
    let Some(pid) = pid.filter(|pid| *pid != 0) else {
        return -abi::errno::EPERM;
    };
    match a[0] {
        wire::OP_REGISTER_V1 | wire::OP_REGISTER_SYNC_V1 | wire::OP_REGISTER_FAULT_V1
            if a[5] == 0 =>
        {
            let upcall = crate::proc::svc_redirect::SignalUpcallV1 {
                entry: a[1],
                reserve: a[2],
                guard_lo: a[3],
                guard_hi: a[4],
                synchronous: a[0] != wire::OP_REGISTER_V1,
                data_abort: a[0] == wire::OP_REGISTER_FAULT_V1,
            };
            match crate::proc::svc_redirect::register_signal(pid, upcall) {
                Ok(()) => {
                    // Signals that waited for an entry (after an exec).
                    arm(pid);
                    0
                }
                Err(errno) => errno,
            }
        }
        wire::OP_FETCH_V1 if a[3..].iter().all(|word| *word == 0) => fetch_to_user(pid, a[1], a[2]),
        wire::OP_SIGSUSPEND_V1 if a[4] | a[5] == 0 => suspend(pid, a).unwrap_or_else(|errno| errno),
        wire::OP_COUNTER_DISCARDED_V1 | wire::OP_COUNTER_JOINED_V1
            if a[1] < wire::COUNTER_SLOTS_V1 as u64 && a[2] != 0 && a[3] | a[4] | a[5] == 0 =>
        {
            TASKS
                .with_signals(pid, |state| {
                    isize::from(if a[0] == wire::OP_COUNTER_JOINED_V1 {
                        state.counter_joined(a[1] as usize, a[2])
                    } else {
                        state.counter_discarded(a[1] as usize, a[2])
                    })
                })
                .unwrap_or(-abi::errno::ESRCH)
        }
        wire::OP_COUNTER_EVENT_V1 => replace_counter(pid, a).unwrap_or_else(|rc| rc),
        wire::OP_CAPTURE_ORIGIN_V1 | wire::OP_CAPTURE_ORIGIN_V2
            if a[2..].iter().all(|word| *word == 0) && a[1] & !wire::SIGNAL_MASK_V1 == 0 =>
        {
            match crate::proc::svc_redirect::signal_upcall(pid) {
                Ok(Some(_)) => TASKS
                    .with_signals(pid, |state| {
                        state.capture_origins_for(a[1], a[0] == wire::OP_CAPTURE_ORIGIN_V2)
                    })
                    .unwrap_or(Err(-abi::errno::ESRCH))
                    .map_or_else(|rc| rc, |()| 0),
                Ok(None) => -abi::errno::EOPNOTSUPP,
                Err(()) => -abi::errno::EAGAIN,
            }
        }
        wire::OP_TAKE_V1 if a[4] | a[5] == 0 => take_in_set(pid, a[1], a[2], a[3]),
        wire::OP_DISPOSITION_V1
            if a[3..].iter().all(|word| *word == 0) && wire::disposition_valid_v1(a[1], a[2]) =>
        {
            TASKS.set_disposition(pid, a[1] as u32, a[2]);
            // A signal pending for a handler now may be delivered.
            arm(pid);
            0
        }
        wire::OP_DISPOSITIONS_V1 if a[2..].iter().all(|word| *word == 0) => {
            let Some((handled, ignored)) =
                TASKS.with_signals(pid, |signals| signals.disposition_masks())
            else {
                return -abi::errno::ESRCH;
            };
            let mut out = [0u8; 16];
            out[..8].copy_from_slice(&handled.to_le_bytes());
            out[8..].copy_from_slice(&ignored.to_le_bytes());
            io_copy::write_current(NR, a[1], &out).map_or_else(|errno| errno, |()| 0)
        }
        wire::OP_MASK_V1 if a[2..].iter().all(|word| *word == 0) => {
            with_state_mut(pid, |state| {
                state.signals.replace_mask(a[1] & wire::SIGNAL_MASK_V1)
            });
            arm(pid);
            0
        }
        wire::OP_RAISE_V1 if a[2..].iter().all(|word| *word == 0) && (1..=64).contains(&a[1]) => {
            bit(a[1] as u32)
                .and_then(|bit| TASKS.queue_event(pid, bit))
                .map_or_else(|errno| errno, |()| 0)
        }
        _ => -abi::errno::EINVAL,
    }
}

fn fetch_to_user(pid: u32, out: u64, len: u64) -> isize {
    if len != wire::RECORD_BYTES_V1 as u64 {
        return -abi::errno::EINVAL;
    }
    let record = match fetch(pid, |bytes| io_copy::write_current(NR, out, bytes)) {
        Ok(record) => record,
        Err(errno) => return errno,
    };
    // Preserve the instruction-delivery diagnostic when the verified
    // owner consumes the upcall. The marker is not proof of handler return.
    if let Ok(Some(wire::SyncCauseV1::Instruction { signal, .. })) = record.synchronous()
        && signal != wire::InstructionSignalV1::DataAbort
    {
        let name = signal.diagnostic_name();
        let _ = core::fmt::Write::write_fmt(
            &mut crate::arch::aarch64::UartWriter,
            format_args!(
                "[LINUX][{}] deliver pid={} fault_pc=0x{:x} route=libos_upcall\n",
                name, pid, record.pc
            ),
        );
    }
    // The libOS sets the handler's mask next; more may be deliverable then.
    arm(pid);
    record.signo as isize
}
