//! Exact-subject publication of irreversible syscall restrictions.
use super::{
    call_judgment::{Judged, Use},
    execution_address_identity::{
        ProcExecutionAddressIdentityV1, pin_proc_execution_address_identity_exact,
    },
    filter_program_input::FilterProgramInput,
    native_scope::NATIVE_SCOPES,
    resident_task::TASKS,
    task_resources::{Registry, Task},
};
use crate::arch::aarch64::usermode::TrapFrame;
use crate::cap::call_filter_proof::{Chain, Program};
use crate::cap::credential_custody;
use abi::call_filter::Effect;
use abi::compat_connection::RingAdmissionV1;
use abi::errno::{EACCES, EAGAIN, EINVAL, ENOMEM, EPERM, ESRCH};
use abi::linux_seccomp::{DATA_WORDS, invocation};
use alloc::{collections::BTreeMap, vec::Vec};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

static ACTIVE_PID: [AtomicU32; abi::proc::PID_SLOT_COUNT_V1] =
    [const { AtomicU32::new(0) }; abi::proc::PID_SLOT_COUNT_V1];
static EVER_INSTALLED: AtomicBool = AtomicBool::new(false);

pub(crate) fn publish(pid: u32, active: bool) {
    ACTIVE_PID[abi::proc::pid_slot_v1(pid)].store(if active { pid } else { 0 }, Ordering::Release);
}

// Keep a retired full-PID tag until the next creation in this slot. A late
// SVC from the retired subject then fails closed on the missing state.
pub(crate) fn bind_initial(pid: u32, active: bool) -> Result<(), isize> {
    let prior = ACTIVE_PID[abi::proc::pid_slot_v1(pid)].load(Ordering::Acquire);
    if prior == pid && !active {
        return Err(-abi::errno::ESTALE);
    }
    if pending(pid).is_some() {
        return Err(-abi::errno::ESTALE);
    }
    set_pending(pid, None);
    publish(pid, active);
    Ok(())
}

// Exact-PID tags survive a rejected retirement and cannot attach to a reused slot.
// A group mark is copied during CLONE_THREAD publication under the same state lock.
static FATAL: [AtomicU64; abi::proc::PID_SLOT_COUNT_V1] =
    [const { AtomicU64::new(0) }; abi::proc::PID_SLOT_COUNT_V1];
static EVER_FATAL: AtomicBool = AtomicBool::new(false);
pub(crate) fn set_pending(pid: u32, group: Option<(bool, u8)>) {
    let tag = group.map_or(0, |(all, sig)| {
        (u64::from(pid) << 8) | (u64::from(sig) << 1) | u64::from(all)
    });
    FATAL[abi::proc::pid_slot_v1(pid)].store(tag, Ordering::Release);
}
pub(crate) fn pending(pid: u32) -> Option<(bool, u8)> {
    if pid == 0 || !EVER_FATAL.load(Ordering::Acquire) {
        return None;
    }
    let tag = FATAL[abi::proc::pid_slot_v1(pid)].load(Ordering::Acquire);
    (tag >> 8 == u64::from(pid)).then_some((tag & 1 != 0, ((tag & 255) >> 1) as u8))
}
/// Whether `pid` has an installed call restriction (one atomic load).
pub(crate) fn installed(pid: u32) -> bool {
    pid != 0 && ACTIVE_PID[abi::proc::pid_slot_v1(pid)].load(Ordering::Acquire) == pid
}

pub(crate) fn ever_installed() -> bool {
    EVER_INSTALLED.load(Ordering::Acquire)
}

pub(crate) fn note_installed() {
    EVER_INSTALLED.store(true, Ordering::Release);
}

pub(crate) fn note_fatal() {
    EVER_FATAL.store(true, Ordering::Release);
}

pub(crate) struct State<C, const WORDS: usize> {
    group: u32,
    pub(crate) no_new_privileges: bool,
    /// Bits the task gave up for itself and all it starts
    /// (`abi::proc_self::OP_WITHHOLD_V1`): never cleared, never read here.
    pub(crate) withheld: u32,
    pub(crate) filters: Chain<WORDS>,
    terminating_group: Option<u8>,
    /// F1: this thread's last admitted ticketed call (`judged_call`).
    judged: Option<Judged>,
    /// The admitted syscall of the current exec redirect. Opens and reads
    /// performed by the loader have their own ordinary judgments.
    exec_judged: Option<Judged>,
    pub(crate) draft: Option<FilterProgramInput<C>>,
}

impl<C, const WORDS: usize> Clone for State<C, WORDS> {
    fn clone(&self) -> Self {
        Self {
            group: self.group,
            no_new_privileges: self.no_new_privileges,
            withheld: self.withheld,
            filters: self.filters.clone(),
            terminating_group: self.terminating_group,
            judged: None,
            exec_judged: None,
            draft: None,
        }
    }
}

impl<C, const WORDS: usize> State<C, WORDS> {
    pub(crate) fn new(group: u32) -> Self {
        Self {
            group,
            no_new_privileges: false,
            withheld: 0,
            filters: Chain::default(),
            terminating_group: None,
            judged: None,
            exec_judged: None,
            draft: None,
        }
    }

    // Called with the process registry locked, before publishing the child's state
    // and before the scheduler admits the child. TSYNC uses this same lock.
    pub(crate) fn bind_child(&mut self, child: u32, group: u32) {
        if self.group != group {
            self.terminating_group = None;
        }
        set_pending(child, self.terminating_group.map(|sig| (true, sig)));
        self.group = group;
        self.end_ticket();
        publish(child, self.filters.installed());
    }

    /// An image swap ends the thread's ticket with the address space it
    /// named (DESIGN-EXEC-1210).
    pub(crate) fn end_ticket(&mut self) {
        self.judged = None;
        self.exec_judged = None;
        self.draft = None;
    }
}

/// Personalities share the publication and retirement discipline of the
/// restriction. The field still lives under the process registry lock.
pub(crate) trait RestrictedTask<const WORDS: usize> {
    type Context;
    fn restriction(&self) -> &State<Self::Context, WORDS>;
    fn restriction_mut(&mut self) -> &mut State<Self::Context, WORDS>;
}

pub(crate) fn mark_fatal<T: RestrictedTask<WORDS>, const WORDS: usize>(
    states: &mut BTreeMap<u32, T>,
    pid: u32,
    group: bool,
    signal: u8,
) -> bool {
    let Some(id) = states.get(&pid).map(|task| task.restriction().group) else {
        return false;
    };
    note_fatal();
    if group {
        for (&tid, peer) in states
            .iter_mut()
            .filter(|(_, task)| task.restriction().group == id)
        {
            let signal = *peer
                .restriction_mut()
                .terminating_group
                .get_or_insert(signal);
            set_pending(tid, Some((true, signal)));
        }
    } else if pending(pid).is_none() {
        set_pending(pid, Some((false, signal)));
    }
    true
}

/// Validate the complete ancestry of a synchronized append before any
/// publication. Every birth and every install holds the same state lock.
pub(crate) fn append_program<T: RestrictedTask<WORDS>, const WORDS: usize>(
    states: &mut BTreeMap<u32, T>,
    pid: u32,
    program: Program<WORDS>,
    sync: bool,
) -> Result<Option<u32>, isize> {
    let owner = states.get(&pid).ok_or(-ESRCH)?.restriction();
    let group = owner.group;
    if sync
        && let Some((&diverged, _)) = states.iter().find(|(_, task)| {
            let peer = task.restriction();
            peer.group == group && !peer.filters.is_ancestor_of(&owner.filters)
        })
    {
        return Ok(Some(diverged));
    }
    let next = owner.filters.append(program).map_err(|_| -ENOMEM)?;
    note_installed();
    if sync {
        for (&tid, task) in states
            .iter_mut()
            .filter(|(_, task)| task.restriction().group == group)
        {
            let peer = task.restriction_mut();
            peer.no_new_privileges = true;
            peer.install(tid, next.clone());
        }
    } else {
        let owner = states
            .get_mut(&pid)
            .expect("admitted filter subject")
            .restriction_mut();
        owner.install(pid, next);
    }
    Ok(None)
}

/// The address space a ticket is judged and used in.
pub(crate) fn judged_root(pid: u32) -> u64 {
    crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(pid)
        .map_or(0, |identity| identity.root)
}

impl<C, G, const WORDS: usize> RestrictedTask<WORDS> for Task<State<C, WORDS>, G> {
    type Context = C;

    fn restriction(&self) -> &State<C, WORDS> {
        &self.restriction
    }

    fn restriction_mut(&mut self) -> &mut State<C, WORDS> {
        &mut self.restriction
    }
}

/// Only the chain and the two judgments of this entry escape the lock.
pub(crate) enum Entry<const WORDS: usize> {
    Inactive,
    Fatal,
    Denied,
    Active(Captured<WORDS>),
}

/// The two judgments are bound to one installed chain and full subject.
/// An ordinary operation must never consume a redirect's retained ticket.
pub(crate) struct Captured<const WORDS: usize> {
    pub(crate) pid: u32,
    filters: Chain<WORDS>,
    judged: Option<Judged>,
    redirected: Option<Judged>,
}

/// A representation selects both the ticket and the proof. No caller
/// supplies a separate proof callback that could describe another use.
enum Reissue<'a> {
    Memory(u32, &'a [u64; 6]),
    Image,
}

impl Captured<DATA_WORDS> {
    fn permits_reissue(&self, request: Reissue<'_>, return_pc: impl FnOnce() -> u64) -> bool {
        let (ticket, used) = match request {
            Reissue::Memory(nr, args) => {
                let Some(ticket) = self.judged else {
                    return false;
                };
                if !abi::linux_memory::reissue_in_fixed_form_v1(nr, args) {
                    return false;
                }
                (ticket, Use::Memory { nr })
            }
            Reissue::Image => {
                let Some(ticket) = self.redirected else {
                    return false;
                };
                if u64::from(ticket.nr) != abi::image_replacement::NR_EXECVE_V1
                    && !self.filters.proves_image_replacement()
                {
                    return false;
                }
                let effect = Use::Call {
                    calls: &abi::image_replacement::JUDGED_EXEC_CALLS_V1,
                    fd: None,
                };
                (ticket, effect)
            }
        };
        if !ticket.covers(self.filters.programs_len(), judged_root(self.pid), used) {
            return false;
        }
        let site = return_pc().wrapping_sub(4);
        matches!(
            super::svc_redirect::current(self.pid),
            Ok(Some(config)) if config.passthrough_lo <= site && site < config.passthrough_hi
        )
    }
}

impl<C, const WORDS: usize> State<C, WORDS> {
    fn install(&mut self, pid: u32, next: Chain<WORDS>) {
        self.filters = next;
        self.end_ticket();
        publish(pid, true);
    }

    fn require_live(&self, pid: u32) -> Result<(), isize> {
        if pending(pid).is_some() || self.terminating_group.is_some() {
            return Err(-EPERM);
        }
        Ok(())
    }

    fn covered_ticket(&self, root: u64, used: Option<Use>) -> Option<Judged> {
        let used = used?;
        self.judged
            .filter(|ticket| ticket.covers(self.filters.programs_len(), root, used))
    }

    /// The same request must cover preparation and publication. Proof
    /// zero belongs to image replacement and is not a ring operation.
    fn admit_operation(
        &self,
        pid: u32,
        root: u64,
        request: RingAdmissionV1,
    ) -> Result<bool, isize> {
        self.require_live(pid)?;
        if !self.filters.installed() {
            return Ok(false);
        }
        let operation = request.proof().ok_or(-EPERM)?;
        if !installed(pid) {
            return Err(-EAGAIN);
        }
        if !self.filters.proves_operation(operation.get())
            && self.covered_ticket(root, request.ticket()).is_none()
        {
            return Err(-EACCES);
        }
        Ok(true)
    }
}

pub(crate) fn group_filtered<'a, T: RestrictedTask<WORDS> + 'a, const WORDS: usize>(
    mut states: impl Iterator<Item = &'a T>,
    state: &T,
) -> bool {
    let filter = state.restriction();
    filter.filters.installed()
        || states.any(|peer| {
            let other = peer.restriction();
            other.group == filter.group && other.filters.installed()
        })
}

/// The caller holds the same state lock as synchronized append.
pub(crate) fn admit_self_effect<T: RestrictedTask<WORDS>, const WORDS: usize>(
    pid: u32,
    state: &T,
    root: u64,
    effect: Use,
) -> Result<(), isize> {
    let filter = state.restriction();
    filter.require_live(pid)?;
    if filter.filters.installed() && filter.covered_ticket(root, Some(effect)).is_none() {
        return Err(-EPERM);
    }
    Ok(())
}

impl<C, G, const WORDS: usize> Registry<State<C, WORDS>, G> {
    /// Try to release the target's group once. If it is busy, mark the
    /// group through one surviving full PID while births are excluded.
    /// Only a caller retired by a committed release must change context.
    pub(crate) fn terminate_group(
        &self,
        caller: u32,
        target: u32,
        signal: u8,
        release: impl FnOnce(&[u32]) -> bool,
    ) -> bool {
        if pending(target).is_some() {
            return false;
        }
        let mut members = super::thread_membership::roster(target);
        if !members.contains(&target) {
            members.push(target);
        }
        let retiring_caller = members.contains(&caller);
        if release(&members) {
            return retiring_caller;
        }
        let mut states = self.lock();
        let Some(&survivor) = members.iter().find(|tid| states.contains_key(*tid)) else {
            return false;
        };
        mark_fatal(&mut states, survivor, true, signal);
        let group = states[&survivor].restriction().group;
        let marked: Vec<u32> = states
            .iter()
            .filter(|(_, task)| task.restriction().group == group)
            .map(|(&tid, _)| tid)
            .collect();
        drop(states);
        // A member acts on the mark when it next leaves the Kernel, which one
        // asleep does only when its wait ends. The wake is for this exact PID:
        // a member that ended since is not touched, and one woken twice only
        // looks again.
        for tid in marked {
            super::event_upcall::wake_waiter(tid);
        }
        false
    }

    /// Capture the judging chain and consume a return under a single guard.
    /// A synchronized install cannot interleave the snapshot and expiry.
    pub(crate) fn filter_entry(&self, pid: Option<u32>, returning: bool) -> Entry<WORDS> {
        let Some(pid) = pid.filter(|pid| *pid != 0) else {
            return if ever_installed() {
                Entry::Denied
            } else {
                Entry::Inactive
            };
        };
        if pending(pid).is_some() {
            return Entry::Fatal;
        }
        if !installed(pid) {
            return Entry::Inactive;
        }
        let mut states = self.lock();
        let Some(state) = states.get_mut(&pid) else {
            return Entry::Denied;
        };
        let filter = &mut state.restriction;
        if !filter.filters.installed() {
            return Entry::Denied;
        }
        let entry = Entry::Active(Captured {
            pid,
            filters: filter.filters.clone(),
            judged: filter.judged,
            redirected: filter.exec_judged,
        });
        if returning {
            filter.end_ticket();
        }
        entry
    }

    /// Appending changes the chain and clears all earlier tickets. Never
    /// restore a pre-append judgment after a concurrent synchronization.
    fn retain_pass(&self, pid: u32, chain: &Chain<WORDS>, nr: u32, args: [u64; 6]) {
        let root = judged_root(pid);
        let mut states = self.lock();
        if let Some(state) = states.get_mut(&pid) {
            let filter = &mut state.restriction;
            if filter.filters.same_installation(chain) && filter.require_live(pid).is_ok() {
                filter.judged = Some(Judged {
                    nr,
                    args,
                    programs: chain.programs_len(),
                    root,
                });
            }
        }
    }

    pub(crate) fn require_unfiltered(&self, pid: u32) -> Result<(), isize> {
        if self
            .lock()
            .get(&pid)
            .is_some_and(|s| s.restriction.filters.installed())
        {
            return Err(-EPERM);
        }
        Ok(())
    }

    pub(crate) fn filter_state(&self, pid: u32, operation: u64) -> Result<isize, isize> {
        use abi::proc_self::{FILTER_IN_FORCE_V1, NO_NEW_AUTHORITY_V1};
        credential_custody::check_live_scope(pid)?;
        let root = judged_root(pid);
        let mut states = self.lock();
        let state = states.get_mut(&pid).ok_or(-ESRCH)?;
        match operation {
            0 => Ok(
                (u64::from(state.restriction.filters.installed()) * FILTER_IN_FORCE_V1
                    | u64::from(state.restriction.no_new_privileges) * NO_NEW_AUTHORITY_V1)
                    as isize,
            ),
            1 => {
                admit_self_effect(pid, state, root, Use::LockAuthority)?;
                state.restriction.no_new_privileges = true;
                Ok(0)
            }
            _ => Err(-EINVAL),
        }
    }

    /// Add `bits` to what the task withholds from itself; the word is only
    /// carried to the connections it opens from now on.
    pub(crate) fn withhold(&self, pid: u32, bits: u64) -> Result<isize, isize> {
        let bits = u32::try_from(bits).map_err(|_| -EINVAL)?;
        let mut states = self.lock();
        let state = states.get_mut(&pid).ok_or(-ESRCH)?;
        state.restriction.require_live(pid)?;
        if state.restriction.filters.installed() {
            return Err(-EPERM);
        }
        state.restriction.withheld |= bits;
        Ok(state.restriction.withheld as isize)
    }

    /// Admit a self operation and retain the exact task until the held
    /// object is captured or published. A missing ticket form permits only
    /// live, unfiltered callers. No user copy is allowed inside apply.
    pub(crate) fn with_self_effect<T>(
        &self,
        pid: u32,
        effect: Option<Use>,
        apply: impl FnOnce(&Task<State<C, WORDS>, G>) -> Result<T, isize>,
    ) -> Result<T, isize> {
        let ticket = effect.map(|effect| (judged_root(pid), effect));
        let states = self.lock();
        let state = states.get(&pid).ok_or(-abi::errno::EBADF)?;
        if let Some((root, effect)) = ticket {
            admit_self_effect(pid, state, root, effect)?;
        } else {
            state.restriction.require_live(pid)?;
            if state.restriction.filters.installed() {
                return Err(-abi::errno::EOPNOTSUPP);
            }
        }
        apply(state)
    }

    /// Initial check runs before any buffer preparation. Publication always
    /// repeats admission under the registry lock, even for a prior fast pass.
    pub(crate) fn check_filtered(&self, pid: u32, request: RingAdmissionV1) -> Result<(), isize> {
        if !installed(pid) {
            return Ok(());
        }
        let root = judged_root(pid);
        let states = self.lock();
        let state = states.get(&pid).ok_or(-EPERM)?;
        state
            .restriction
            .admit_operation(pid, root, request)
            .map(drop)
    }

    pub(crate) fn record_filtered<T>(
        &self,
        origin: ProcExecutionAddressIdentityV1,
        request: RingAdmissionV1,
        record: impl FnOnce() -> Result<T, isize>,
    ) -> Result<T, isize> {
        let states = self.lock();
        let state = states.get(&origin.pid).ok_or(-EPERM)?;
        let _pin = if state
            .restriction
            .admit_operation(origin.pid, origin.root, request)?
        {
            Some(pin_proc_execution_address_identity_exact(origin).ok_or(-EAGAIN)?)
        } else {
            None
        };
        record()
    }
}

/// A descriptor or connection effect must use this task's own judgment.
pub(crate) fn admit_call(
    pid: u32,
    calls: &'static [u32],
    fd: Option<u64>,
) -> Result<Option<Judged>, isize> {
    if !installed(pid) {
        return Ok(None);
    }
    let root = judged_root(pid);
    let states = TASKS.lock();
    let filter = &states.get(&pid).ok_or(-EPERM)?.restriction;
    filter.require_live(pid)?;
    filter
        .covered_ticket(root, Some(Use::Call { calls, fd }))
        .map(Some)
        .ok_or(-EPERM)
}

/// Only a successfully written redirect frame retains a judgment. A raw
/// call that did not enter the redirect cannot grant an image operation.
pub(crate) fn retain_redirected_exec(pid: u32, nr: usize) {
    if installed(pid)
        && abi::image_replacement::JUDGED_EXEC_CALLS_V1
            .iter()
            .any(|&call| call as usize == nr)
        && let Some(state) = TASKS.lock().get_mut(&pid)
    {
        let filter = &mut state.restriction;
        filter.exec_judged = filter.judged.filter(|ticket| ticket.nr as usize == nr);
    }
}

fn reject(tf: &mut TrapFrame, errno: isize) -> Option<bool> {
    tf.set_x(0, -errno as u64);
    None
}

/// Called at the architectural boundary before any user copy. A single
/// snapshot supplies both the predicate and any receipt for its effects.
pub(crate) fn before_syscall(pid: Option<u32>, nr: usize, tf: &mut TrapFrame) -> Option<bool> {
    let returning = nr == abi::syscall::SYS_EXO_SVC_REDIRECT_V1
        && tf.x(0) == abi::svc_redirect::SVC_REDIRECT_OP_RETURN_V1;
    let entry = match TASKS.filter_entry(pid, returning) {
        Entry::Inactive => None,
        Entry::Fatal => return None,
        Entry::Denied => return reject(tf, EPERM),
        Entry::Active(entry) => Some(entry),
    };
    let registers = || core::array::from_fn(|i| tf.x(i));
    if pid.is_none() || nr >= abi::syscall::SYS_GET_SCANCODE {
        if let Some(filter) = &entry
            && nr == abi::syscall::SYS_EXO_IMAGE_REPLACEMENT_V1
            && abi::image_replacement::own_arguments_v1(&registers())
            && !filter.permits_reissue(Reissue::Image, return_pc)
        {
            return reject(tf, EPERM);
        }
        if (credential_custody::deny_unscoped_native(pid) || entry.is_some())
            && !NATIVE_SCOPES.admits_confined(pid, nr, registers)
        {
            return reject(tf, EPERM);
        }
        return Some(false);
    }
    let Some(entry) = entry else {
        return Some(false);
    };
    let pid = entry.pid;
    let args = registers();
    let nr = nr as u32;
    let ip = return_pc();
    if entry.permits_reissue(Reissue::Memory(nr, &args), || ip) {
        return Some(true);
    }
    if u64::from(nr) == abi::image_replacement::NR_EXECVE_V1
        && (abi::image_replacement::is_swap_form_v1(&args)
            || abi::image_replacement::is_succession_form_v1(&args))
    {
        return if entry.permits_reissue(Reissue::Image, || ip) {
            Some(true)
        } else {
            reject(tf, EPERM)
        };
    }
    let result = entry.filters.action(&invocation(nr, ip, &args));
    match result.effect {
        Effect::Pass => {
            if super::call_judgment::ticketed(nr as usize) {
                TASKS.retain_pass(pid, &entry.filters, nr, args);
            }
            Some(true)
        }
        Effect::Upcall => {
            trap(tf, pid, nr, result.data, ip);
            None
        }
        Effect::ReturnError => reject(tf, result.errno().map_or(EPERM, |errno| errno as isize)),
        Effect::StopGroup | Effect::StopThread => {
            terminate(pid, result.effect == Effect::StopGroup);
            None
        }
    }
}

fn terminate(pid: u32, group: bool) {
    mark_fatal(
        &mut TASKS.lock(),
        pid,
        group,
        abi::signal_upcall::SIGSYS as u8,
    );
}

fn return_pc() -> u64 {
    let ip;
    // SAFETY: this is the interrupted thread's synchronous EL0 entry.
    unsafe {
        core::arch::asm!("mrs {}, elr_el1", out(reg) ip, options(nomem, nostack, preserves_flags));
    }
    ip
}

fn trap(tf: &mut TrapFrame, pid: u32, nr: u32, data: u16, ip: u64) {
    let psr: u64;
    // SAFETY: the PSTATE belongs to the same interrupted execution as ip.
    unsafe {
        core::arch::asm!("mrs {}, spsr_el1", out(reg) psr, options(nomem, nostack, preserves_flags));
    }
    if !super::event_upcall::synchronous(
        pid,
        tf,
        ip,
        psr,
        abi::signal_upcall::SyncCauseV1::Seccomp { nr, data },
    ) {
        terminate(pid, true);
    }
}
