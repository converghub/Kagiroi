//! Typed x86 current-execution publication.
//!
//! The hardware CR3, exact PID generation, live root incarnation, Proc address
//! revision, and logical-topology generation advance through one per-core
//! ownership frontier. Scheduler and process policy remain outside this module.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crate::sync::Mutex;
use x86_64::{
    PhysAddr,
    registers::control::{Cr3, Cr3Flags},
    structures::paging::PhysFrame,
};

use crate::arch::x86_64::cpu::{self, MAX_CORE, OnlineTopologyReadGuardV1};
use crate::arch::x86_64::paging::LivePageTableRootIdentityPinV1;

const PHASE_MASK: u64 = 0x7;
const PHASE_EMPTY: u64 = 1;
const PHASE_STABLE: u64 = 2;
const PHASE_SWITCHING: u64 = 3;
const PHASE_TEMPORARY_KERNEL: u64 = 4;
const PHASE_PARKED: u64 = 5;
const PHASE_INVALIDATED: u64 = 6;
const MAX_TRANSITION_NONCE: u64 = u64::MAX >> 3;

static NEXT_TRANSITION_NONCE: AtomicU64 = AtomicU64::new(1);
static CURRENT_CONTROL: [AtomicU64; MAX_CORE] = [const { AtomicU64::new(0) }; MAX_CORE];
static CURRENT_PID: [AtomicU32; MAX_CORE] = [const { AtomicU32::new(0) }; MAX_CORE];
static CURRENT_ROOT: [AtomicU64; MAX_CORE] = [const { AtomicU64::new(0) }; MAX_CORE];
static CURRENT_ROOT_INCARNATION: [AtomicU64; MAX_CORE] = [const { AtomicU64::new(0) }; MAX_CORE];
static CURRENT_ADDRESS_REVISION: [AtomicU64; MAX_CORE] = [const { AtomicU64::new(0) }; MAX_CORE];
static CURRENT_TOPOLOGY_GENERATION: [AtomicU64; MAX_CORE] = [const { AtomicU64::new(0) }; MAX_CORE];
static CURRENT_PUBLICATION_OWNER: [AtomicBool; MAX_CORE] =
    [const { AtomicBool::new(false) }; MAX_CORE];
static CURRENT_ROOT_PINS: [Mutex<Option<LivePageTableRootIdentityPinV1>>; MAX_CORE] =
    [const { Mutex::new(None) }; MAX_CORE];
static TARGET_PUBLICATION_OWNER: [AtomicU64; crate::proc::MAX_ENVS] =
    [const { AtomicU64::new(0) }; crate::proc::MAX_ENVS];
static RETIRED_EXECUTION_PID: [AtomicU32; crate::proc::MAX_ENVS] =
    [const { AtomicU32::new(0) }; crate::proc::MAX_ENVS];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum X86CurrentExecutionStateV1 {
    Empty,
    Stable,
    Switching,
    TemporaryKernel,
    Parked,
    Invalidated,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct X86CurrentExecutionObservationV1 {
    pub logical_slot: usize,
    pub topology_generation: u64,
    pub pid: u32,
    pub root: u64,
    pub root_incarnation: u64,
    pub address_revision: u64,
    pub transition_nonce: u64,
    pub state: X86CurrentExecutionStateV1,
    control: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct X86ExecutionTargetIdentityV1 {
    pub pid: u32,
    pub root: u64,
    pub root_incarnation: u64,
    pub address_revision: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InitializeCurrentExecutionErrorV1 {
    InvalidCore,
    WrongCore,
    InvalidKernelRoot,
    TopologyMismatch,
    AlreadyInitialized,
    NonceExhausted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PrepareX86CurrentPublicationErrorV1 {
    InvalidTarget,
    CurrentTarget,
    CurrentObservationMissing,
    CurrentMismatch,
    CurrentRootMismatch,
    TargetRunningOnPeer,
    TargetPublicationBusy,
    TargetRetired,
    TargetIntroductionClosed,
    TargetRootUnavailable,
    TargetRootMismatch,
    TopologyMismatch,
    PublicationBusy,
    NonceExhausted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CommitX86CurrentPublicationErrorV1 {
    PreFrontierDrift,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct X86CurrentPublicationLocalReceiptV1 {
    pub logical_slot: usize,
    pub topology_generation: u64,
    pub previous_pid: u32,
    pub target_pid: u32,
    pub root: u64,
    pub root_incarnation: u64,
    pub address_revision: u64,
    pub transition_nonce: u64,
    pub acceptance_eligible: bool,
    pub release_proof: bool,
}

#[must_use = "prepared current publication must commit or release every pin by Drop"]
pub(crate) struct PreparedX86CurrentPublicationV1 {
    logical_slot: usize,
    expected: X86CurrentExecutionObservationV1,
    target_pid: u32,
    target_root: u64,
    target_root_incarnation: u64,
    target_address_revision: u64,
    target_topology_generation: u64,
    transition_nonce: u64,
    target_claim: Option<X86TargetPublicationClaimV1>,
    target_pin: Option<LivePageTableRootIdentityPinV1>,
    introduction:
        Option<crate::sched::execution_retirement::ProductionExecutionIntroductionGuardV1>,
    topology: Option<OnlineTopologyReadGuardV1>,
    owns_publication: bool,
    _not_send_sync: core::marker::PhantomData<*mut ()>,
}

struct X86TargetPublicationClaimV1 {
    slot: usize,
    token: u64,
    active: bool,
}

impl X86TargetPublicationClaimV1 {
    fn acquire(pid: u32) -> Result<Self, PrepareX86CurrentPublicationErrorV1> {
        let slot = crate::proc::pid_index(pid);
        if pid == 0 || slot >= crate::proc::MAX_ENVS {
            return Err(PrepareX86CurrentPublicationErrorV1::InvalidTarget);
        }
        let token = allocate_transition_nonce()
            .ok_or(PrepareX86CurrentPublicationErrorV1::NonceExhausted)?;
        TARGET_PUBLICATION_OWNER[slot]
            .compare_exchange(0, token, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| PrepareX86CurrentPublicationErrorV1::TargetPublicationBusy)?;
        Ok(Self {
            slot,
            token,
            active: true,
        })
    }

    const fn token(&self) -> u64 {
        self.token
    }

    fn revalidate(&self) -> bool {
        self.active && TARGET_PUBLICATION_OWNER[self.slot].load(Ordering::Acquire) == self.token
    }

    fn release(&mut self) {
        if !self.active {
            return;
        }
        if TARGET_PUBLICATION_OWNER[self.slot]
            .compare_exchange(self.token, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            current_execution_fail_stop();
        }
        self.active = false;
    }
}

impl Drop for X86TargetPublicationClaimV1 {
    fn drop(&mut self) {
        self.release();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PrepareX86ExecutionRetirementErrorV1 {
    InvalidPid,
    CurrentMismatch,
    TargetPublicationBusy,
    AlreadyRetired,
    RunningOnPeer,
    ExpectedAbsent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct X86ExecutionRetirementLocalReceiptV1 {
    pub pid: u32,
    pub acceptance_eligible: bool,
    pub release_proof: bool,
}

#[must_use = "retirement fence must commit exact absence or roll back by Drop"]
pub(crate) struct PreparedX86ExecutionRetirementV1 {
    pid: u32,
    slot: usize,
    target_claim: Option<X86TargetPublicationClaimV1>,
    committed: bool,
    _not_send_sync: core::marker::PhantomData<*mut ()>,
}

impl Drop for PreparedX86ExecutionRetirementV1 {
    fn drop(&mut self) {
        if !self.committed
            && RETIRED_EXECUTION_PID[self.slot]
                .compare_exchange(self.pid, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            current_execution_fail_stop();
        }
    }
}

#[must_use = "current execution read guard blocks local publication until Drop"]
pub(crate) struct X86CurrentExecutionReadGuardV1 {
    logical_slot: usize,
    observation: X86CurrentExecutionObservationV1,
    topology: Option<OnlineTopologyReadGuardV1>,
    owns_publication: bool,
    _not_send_sync: core::marker::PhantomData<*mut ()>,
}

impl X86CurrentExecutionReadGuardV1 {
    pub(crate) const fn observation(&self) -> X86CurrentExecutionObservationV1 {
        self.observation
    }

    pub(crate) fn revalidate(&self) -> bool {
        let topology_matches = self.topology.as_ref().is_some_and(|topology| {
            let snapshot = topology.snapshot();
            snapshot.generation == self.observation.topology_generation
                && snapshot.bitmap & (1u64 << self.logical_slot) != 0
        });
        self.owns_publication
            && CURRENT_PUBLICATION_OWNER[self.logical_slot].load(Ordering::Acquire)
            && topology_matches
            && current_slot_checked() == Some(self.logical_slot)
            && current_execution_observation_for_core_v1(self.logical_slot)
                == Some(self.observation)
            && hardware_cr3() == self.observation.root
            && current_root_pin_matches(self.observation)
    }
}

impl Drop for X86CurrentExecutionReadGuardV1 {
    fn drop(&mut self) {
        if self.owns_publication {
            release_publication_owner(self.logical_slot);
            self.owns_publication = false;
        }
        drop(self.topology.take());
    }
}

impl Drop for PreparedX86CurrentPublicationV1 {
    fn drop(&mut self) {
        if self.owns_publication {
            release_publication_owner(self.logical_slot);
            self.owns_publication = false;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TemporaryKernelCr3ErrorV1 {
    CurrentObservationMissing,
    InvalidCurrentState,
    CurrentRootMismatch,
    TopologyMismatch,
    PublicationBusy,
    NonceExhausted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BorrowX86CurrentExecutionErrorV1 {
    CurrentObservationMissing,
    InvalidCurrentState,
    CurrentRootMismatch,
    TopologyMismatch,
    PublicationBusy,
}

#[must_use = "temporary kernel CR3 borrow restores the exact current root on Drop"]
pub(crate) struct X86TemporaryKernelCr3GuardV1 {
    logical_slot: usize,
    saved_observation: X86CurrentExecutionObservationV1,
    saved_control: u64,
    temporary_control: u64,
    saved_root: u64,
    interrupts_were_enabled: bool,
    topology: Option<OnlineTopologyReadGuardV1>,
    owns_publication: bool,
    _not_send_sync: core::marker::PhantomData<*mut ()>,
}

impl X86TemporaryKernelCr3GuardV1 {
    /// Exact caller identity captured before entering the kernel address space.
    /// Hardware CR3 and stable-only current readers intentionally describe the
    /// temporary state while this guard is alive, so callers must use this
    /// immutable observation for authorization and resource accounting.
    pub(crate) const fn caller_pid(&self) -> Option<u32> {
        match self.saved_observation.state {
            X86CurrentExecutionStateV1::Stable if self.saved_observation.pid != 0 => {
                Some(self.saved_observation.pid)
            }
            _ => None,
        }
    }

    pub(crate) const fn caller_root(&self) -> u64 {
        self.saved_observation.root
    }
}

fn encode_control(state: X86CurrentExecutionStateV1, nonce: u64) -> Option<u64> {
    if nonce == 0 || nonce > MAX_TRANSITION_NONCE {
        return None;
    }
    let phase = match state {
        X86CurrentExecutionStateV1::Empty => PHASE_EMPTY,
        X86CurrentExecutionStateV1::Stable => PHASE_STABLE,
        X86CurrentExecutionStateV1::Switching => PHASE_SWITCHING,
        X86CurrentExecutionStateV1::TemporaryKernel => PHASE_TEMPORARY_KERNEL,
        X86CurrentExecutionStateV1::Parked => PHASE_PARKED,
        X86CurrentExecutionStateV1::Invalidated => PHASE_INVALIDATED,
    };
    Some((nonce << 3) | phase)
}

fn decode_control(control: u64) -> Option<(X86CurrentExecutionStateV1, u64)> {
    let nonce = control >> 3;
    if nonce == 0 {
        return None;
    }
    let state = match control & PHASE_MASK {
        PHASE_EMPTY => X86CurrentExecutionStateV1::Empty,
        PHASE_STABLE => X86CurrentExecutionStateV1::Stable,
        PHASE_SWITCHING => X86CurrentExecutionStateV1::Switching,
        PHASE_TEMPORARY_KERNEL => X86CurrentExecutionStateV1::TemporaryKernel,
        PHASE_PARKED => X86CurrentExecutionStateV1::Parked,
        PHASE_INVALIDATED => X86CurrentExecutionStateV1::Invalidated,
        _ => return None,
    };
    Some((state, nonce))
}

fn allocate_transition_nonce() -> Option<u64> {
    NEXT_TRANSITION_NONCE
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |current| {
            (current != 0 && current < MAX_TRANSITION_NONCE).then_some(current + 1)
        })
        .ok()
}

fn hardware_cr3() -> u64 {
    Cr3::read().0.start_address().as_u64()
}

#[cold]
#[track_caller]
fn current_execution_fail_stop() -> ! {
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::PlatformStopReason::X86CurrentExecution,
        &[],
    );
}

fn current_slot_checked() -> Option<usize> {
    let slot = cpu::current_topology_slot_v1()?;
    (slot < MAX_CORE).then_some(slot)
}

pub(crate) fn current_execution_observation_for_core_v1(
    logical_slot: usize,
) -> Option<X86CurrentExecutionObservationV1> {
    if logical_slot >= MAX_CORE {
        return None;
    }
    loop {
        let before = CURRENT_CONTROL[logical_slot].load(Ordering::Acquire);
        let Some((state, transition_nonce)) = decode_control(before) else {
            return None;
        };
        let pid = CURRENT_PID[logical_slot].load(Ordering::Acquire);
        let root = CURRENT_ROOT[logical_slot].load(Ordering::Acquire);
        let root_incarnation = CURRENT_ROOT_INCARNATION[logical_slot].load(Ordering::Acquire);
        let address_revision = CURRENT_ADDRESS_REVISION[logical_slot].load(Ordering::Acquire);
        let topology_generation = CURRENT_TOPOLOGY_GENERATION[logical_slot].load(Ordering::Acquire);
        let after = CURRENT_CONTROL[logical_slot].load(Ordering::Acquire);
        if before != after {
            core::hint::spin_loop();
            continue;
        }
        return Some(X86CurrentExecutionObservationV1 {
            logical_slot,
            topology_generation,
            pid,
            root,
            root_incarnation,
            address_revision,
            transition_nonce,
            state,
            control: before,
        });
    }
}

pub(crate) fn current_pid_for_core_v1(logical_slot: usize) -> Option<u32> {
    let observation = current_execution_observation_for_core_v1(logical_slot)?;
    (observation.pid != 0 && observation.state == X86CurrentExecutionStateV1::Stable)
        .then_some(observation.pid)
}

pub(crate) fn current_pid_v1() -> Option<u32> {
    current_pid_for_core_v1(current_slot_checked()?)
}

pub(crate) fn current_execution_present_exact_v1(pid: u32) -> bool {
    pid != 0
        && (0..MAX_CORE).any(|slot| {
            current_execution_observation_for_core_v1(slot)
                .is_some_and(|observation| observation.pid == pid)
        })
}

pub(crate) fn initialize_current_execution_empty_v1(
    logical_slot: usize,
    kernel_root: u64,
) -> Result<(), InitializeCurrentExecutionErrorV1> {
    if logical_slot >= MAX_CORE {
        return Err(InitializeCurrentExecutionErrorV1::InvalidCore);
    }
    if current_slot_checked() != Some(logical_slot) {
        return Err(InitializeCurrentExecutionErrorV1::WrongCore);
    }
    if kernel_root == 0 || hardware_cr3() != kernel_root {
        return Err(InitializeCurrentExecutionErrorV1::InvalidKernelRoot);
    }
    let topology = cpu::online_cpu_topology_read_v1();
    let snapshot = topology.snapshot();
    if snapshot.bitmap & (1u64 << logical_slot) == 0 || snapshot.generation == 0 {
        return Err(InitializeCurrentExecutionErrorV1::TopologyMismatch);
    }
    let nonce =
        allocate_transition_nonce().ok_or(InitializeCurrentExecutionErrorV1::NonceExhausted)?;
    let switching = encode_control(X86CurrentExecutionStateV1::Switching, nonce)
        .ok_or(InitializeCurrentExecutionErrorV1::NonceExhausted)?;
    CURRENT_CONTROL[logical_slot]
        .compare_exchange(0, switching, Ordering::AcqRel, Ordering::Acquire)
        .map_err(|_| InitializeCurrentExecutionErrorV1::AlreadyInitialized)?;
    CURRENT_PID[logical_slot].store(0, Ordering::Release);
    CURRENT_ROOT[logical_slot].store(kernel_root, Ordering::Release);
    CURRENT_ROOT_INCARNATION[logical_slot].store(0, Ordering::Release);
    CURRENT_ADDRESS_REVISION[logical_slot].store(0, Ordering::Release);
    CURRENT_TOPOLOGY_GENERATION[logical_slot].store(snapshot.generation, Ordering::Release);
    let empty = encode_control(X86CurrentExecutionStateV1::Empty, nonce)
        .unwrap_or_else(|| current_execution_fail_stop());
    CURRENT_CONTROL[logical_slot].store(empty, Ordering::Release);
    Ok(())
}

/// Establish an AP-local current slot before the logical CPU becomes ONLINE.
/// The topology writer later seals the exact generation and EMPTY state.
pub(crate) fn initialize_current_execution_preparing_v1(
    logical_slot: usize,
    kernel_root: u64,
) -> Result<(), InitializeCurrentExecutionErrorV1> {
    if logical_slot >= MAX_CORE {
        return Err(InitializeCurrentExecutionErrorV1::InvalidCore);
    }
    if current_slot_checked() != Some(logical_slot) {
        return Err(InitializeCurrentExecutionErrorV1::WrongCore);
    }
    if kernel_root == 0 || hardware_cr3() != kernel_root {
        return Err(InitializeCurrentExecutionErrorV1::InvalidKernelRoot);
    }
    let nonce =
        allocate_transition_nonce().ok_or(InitializeCurrentExecutionErrorV1::NonceExhausted)?;
    let switching = encode_control(X86CurrentExecutionStateV1::Switching, nonce)
        .ok_or(InitializeCurrentExecutionErrorV1::NonceExhausted)?;
    CURRENT_CONTROL[logical_slot]
        .compare_exchange(0, switching, Ordering::AcqRel, Ordering::Acquire)
        .map_err(|_| InitializeCurrentExecutionErrorV1::AlreadyInitialized)?;
    CURRENT_PID[logical_slot].store(0, Ordering::Release);
    CURRENT_ROOT[logical_slot].store(kernel_root, Ordering::Release);
    CURRENT_ROOT_INCARNATION[logical_slot].store(0, Ordering::Release);
    CURRENT_ADDRESS_REVISION[logical_slot].store(0, Ordering::Release);
    CURRENT_TOPOLOGY_GENERATION[logical_slot].store(0, Ordering::Release);
    Ok(())
}

/// Called only from the topology writer that performs PREPARING -> ONLINE.
pub(crate) fn publish_preparing_current_execution_online_v1(
    logical_slot: usize,
    kernel_root: u64,
    topology_generation: u64,
) -> Result<(), InitializeCurrentExecutionErrorV1> {
    if logical_slot >= MAX_CORE {
        return Err(InitializeCurrentExecutionErrorV1::InvalidCore);
    }
    let current = current_execution_observation_for_core_v1(logical_slot)
        .ok_or(InitializeCurrentExecutionErrorV1::AlreadyInitialized)?;
    if current.pid != 0
        || current.state != X86CurrentExecutionStateV1::Switching
        || current.topology_generation != 0
        || current.root != kernel_root
        || hardware_cr3() != current.root
        || CURRENT_ROOT_PINS[logical_slot].lock().is_some()
        || topology_generation == 0
    {
        return Err(InitializeCurrentExecutionErrorV1::TopologyMismatch);
    }
    CURRENT_TOPOLOGY_GENERATION[logical_slot].store(topology_generation, Ordering::Release);
    let empty = encode_control(X86CurrentExecutionStateV1::Empty, current.transition_nonce)
        .unwrap_or_else(|| current_execution_fail_stop());
    if CURRENT_CONTROL[logical_slot]
        .compare_exchange(current.control, empty, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        // All recoverable validation completed before the generation payload
        // changed. A CAS failure here means the exclusive topology/current
        // writer contract was violated; returning Err would expose a partial
        // generation to a continuing system.
        current_execution_fail_stop();
    }
    Ok(())
}

/// Seal a failed AP preparation as the same permanent tombstone used by the
/// topology descriptor. INVALIDATED slots are deliberately never reused in
/// this boot, preventing a late SIPI from acquiring newer per-slot state.
pub(crate) fn invalidate_preparing_current_execution_v1(
    logical_slot: usize,
    kernel_root: u64,
) -> Result<(), InitializeCurrentExecutionErrorV1> {
    if logical_slot >= MAX_CORE {
        return Err(InitializeCurrentExecutionErrorV1::InvalidCore);
    }
    if current_slot_checked() != Some(logical_slot) {
        return Err(InitializeCurrentExecutionErrorV1::WrongCore);
    }
    let current = current_execution_observation_for_core_v1(logical_slot)
        .ok_or(InitializeCurrentExecutionErrorV1::AlreadyInitialized)?;
    if current.pid != 0
        || current.state != X86CurrentExecutionStateV1::Switching
        || current.topology_generation != 0
        || current.root != kernel_root
        || hardware_cr3() != current.root
        || CURRENT_ROOT_PINS[logical_slot].lock().is_some()
    {
        return Err(InitializeCurrentExecutionErrorV1::TopologyMismatch);
    }
    let invalidated = encode_control(
        X86CurrentExecutionStateV1::Invalidated,
        current.transition_nonce,
    )
    .unwrap_or_else(|| current_execution_fail_stop());
    if CURRENT_CONTROL[logical_slot]
        .compare_exchange(
            current.control,
            invalidated,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_err()
    {
        current_execution_fail_stop();
    }
    Ok(())
}

fn current_root_pin_matches(observation: X86CurrentExecutionObservationV1) -> bool {
    let pins = CURRENT_ROOT_PINS[observation.logical_slot].lock();
    if observation.pid == 0 {
        return pins.is_none();
    }
    pins.as_ref().is_some_and(|pin| {
        pin.pid() == observation.pid
            && pin.root() == observation.root
            && pin.root_incarnation() == observation.root_incarnation
            && pin.address_revision() == observation.address_revision
            && pin.revalidate()
    })
}

pub(crate) fn borrow_current_execution_v1()
-> Result<X86CurrentExecutionReadGuardV1, BorrowX86CurrentExecutionErrorV1> {
    let logical_slot =
        current_slot_checked().ok_or(BorrowX86CurrentExecutionErrorV1::TopologyMismatch)?;
    let topology = cpu::online_cpu_topology_read_v1();
    let snapshot = topology.snapshot();
    let observation = current_execution_observation_for_core_v1(logical_slot)
        .ok_or(BorrowX86CurrentExecutionErrorV1::CurrentObservationMissing)?;
    if observation.pid == 0 || observation.state != X86CurrentExecutionStateV1::Stable {
        return Err(BorrowX86CurrentExecutionErrorV1::InvalidCurrentState);
    }
    if observation.topology_generation != snapshot.generation
        || snapshot.bitmap & (1u64 << logical_slot) == 0
    {
        return Err(BorrowX86CurrentExecutionErrorV1::TopologyMismatch);
    }
    if hardware_cr3() != observation.root || !current_root_pin_matches(observation) {
        return Err(BorrowX86CurrentExecutionErrorV1::CurrentRootMismatch);
    }
    if CURRENT_PUBLICATION_OWNER[logical_slot]
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err(BorrowX86CurrentExecutionErrorV1::PublicationBusy);
    }
    if current_slot_checked() != Some(logical_slot)
        || current_execution_observation_for_core_v1(logical_slot) != Some(observation)
        || hardware_cr3() != observation.root
        || !current_root_pin_matches(observation)
    {
        release_publication_owner(logical_slot);
        return Err(BorrowX86CurrentExecutionErrorV1::CurrentRootMismatch);
    }
    Ok(X86CurrentExecutionReadGuardV1 {
        logical_slot,
        observation,
        topology: Some(topology),
        owns_publication: true,
        _not_send_sync: core::marker::PhantomData,
    })
}

pub(crate) fn prepare_current_publication_v1(
    expected_current_pid: Option<u32>,
    target_pid: u32,
    expected_target_root: u64,
) -> Result<PreparedX86CurrentPublicationV1, PrepareX86CurrentPublicationErrorV1> {
    prepare_current_publication_internal_v1(
        expected_current_pid,
        target_pid,
        expected_target_root,
        None,
    )
}

pub(crate) fn prepare_current_publication_exact_v1(
    expected_current_pid: Option<u32>,
    target: X86ExecutionTargetIdentityV1,
) -> Result<PreparedX86CurrentPublicationV1, PrepareX86CurrentPublicationErrorV1> {
    prepare_current_publication_internal_v1(
        expected_current_pid,
        target.pid,
        target.root,
        Some((target.root_incarnation, target.address_revision)),
    )
}

fn prepare_current_publication_internal_v1(
    expected_current_pid: Option<u32>,
    target_pid: u32,
    expected_target_root: u64,
    expected_target_identity: Option<(u64, u64)>,
) -> Result<PreparedX86CurrentPublicationV1, PrepareX86CurrentPublicationErrorV1> {
    if target_pid == 0 || expected_target_root == 0 {
        return Err(PrepareX86CurrentPublicationErrorV1::InvalidTarget);
    }
    if expected_current_pid == Some(target_pid) {
        return Err(PrepareX86CurrentPublicationErrorV1::CurrentTarget);
    }
    let logical_slot =
        current_slot_checked().ok_or(PrepareX86CurrentPublicationErrorV1::TopologyMismatch)?;
    let topology = cpu::online_cpu_topology_read_v1();
    let topology_snapshot = topology.snapshot();
    if topology_snapshot.bitmap & (1u64 << logical_slot) == 0 || topology_snapshot.generation == 0 {
        return Err(PrepareX86CurrentPublicationErrorV1::TopologyMismatch);
    }
    let expected = current_execution_observation_for_core_v1(logical_slot)
        .ok_or(PrepareX86CurrentPublicationErrorV1::CurrentObservationMissing)?;
    if expected.pid != expected_current_pid.unwrap_or(0)
        || !matches!(
            expected.state,
            X86CurrentExecutionStateV1::Empty | X86CurrentExecutionStateV1::Stable
        )
    {
        return Err(PrepareX86CurrentPublicationErrorV1::CurrentMismatch);
    }
    if hardware_cr3() != expected.root {
        return Err(PrepareX86CurrentPublicationErrorV1::CurrentRootMismatch);
    }
    if expected.pid == 0 {
        if CURRENT_ROOT_PINS[logical_slot].lock().is_some() {
            return Err(PrepareX86CurrentPublicationErrorV1::CurrentRootMismatch);
        }
    } else {
        let pins = CURRENT_ROOT_PINS[logical_slot].lock();
        if !pins.as_ref().is_some_and(|pin| {
            pin.pid() == expected.pid
                && pin.root() == expected.root
                && pin.root_incarnation() == expected.root_incarnation
                && pin.address_revision() == expected.address_revision
                && pin.revalidate()
        }) {
            return Err(PrepareX86CurrentPublicationErrorV1::CurrentRootMismatch);
        }
    }
    let target_claim = X86TargetPublicationClaimV1::acquire(target_pid)?;
    if RETIRED_EXECUTION_PID[target_claim.slot].load(Ordering::Acquire) != 0 {
        return Err(PrepareX86CurrentPublicationErrorV1::TargetRetired);
    }
    if (0..MAX_CORE).any(|slot| {
        slot != logical_slot
            && current_execution_observation_for_core_v1(slot)
                .is_some_and(|observation| observation.pid == target_pid)
    }) {
        return Err(PrepareX86CurrentPublicationErrorV1::TargetRunningOnPeer);
    }
    let introduction = crate::sched::execution_retirement::begin_introduction(target_pid)
        .map_err(|_| PrepareX86CurrentPublicationErrorV1::TargetIntroductionClosed)?;
    let target_pin = crate::arch::x86_64::paging::pin_live_page_table_root_identity_v1(target_pid)
        .ok_or(PrepareX86CurrentPublicationErrorV1::TargetRootUnavailable)?;
    if target_pin.root() != expected_target_root || !target_pin.revalidate() {
        return Err(PrepareX86CurrentPublicationErrorV1::TargetRootMismatch);
    }
    if expected_target_identity.is_some_and(|(root_incarnation, address_revision)| {
        target_pin.root_incarnation() != root_incarnation
            || target_pin.address_revision() != address_revision
    }) {
        return Err(PrepareX86CurrentPublicationErrorV1::TargetRootMismatch);
    }
    let target_entry = crate::proc::PROC_TABLE
        .lock()
        .get_opt(target_pid)
        .ok_or(PrepareX86CurrentPublicationErrorV1::TargetRootUnavailable)?;
    if target_entry.cr3_phys != target_pin.root() || !target_pin.revalidate() {
        return Err(PrepareX86CurrentPublicationErrorV1::TargetRootMismatch);
    }
    if CURRENT_PUBLICATION_OWNER[logical_slot]
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err(PrepareX86CurrentPublicationErrorV1::PublicationBusy);
    }
    let transition_nonce = target_claim.token();
    let target_root = target_pin.root();
    let target_root_incarnation = target_pin.root_incarnation();
    let target_address_revision = target_pin.address_revision();
    Ok(PreparedX86CurrentPublicationV1 {
        logical_slot,
        expected,
        target_pid,
        target_root,
        target_root_incarnation,
        target_address_revision,
        target_topology_generation: topology_snapshot.generation,
        transition_nonce,
        target_claim: Some(target_claim),
        target_pin: Some(target_pin),
        introduction: Some(introduction),
        topology: Some(topology),
        owns_publication: true,
        _not_send_sync: core::marker::PhantomData,
    })
}

impl PreparedX86CurrentPublicationV1 {
    fn revalidate_pre_frontier(&self) -> bool {
        let Some(topology) = self.topology.as_ref() else {
            return false;
        };
        let topology_snapshot = topology.snapshot();
        let Some(target_pin) = self.target_pin.as_ref() else {
            return false;
        };
        let Some(target_claim) = self.target_claim.as_ref() else {
            return false;
        };
        CURRENT_PUBLICATION_OWNER[self.logical_slot].load(Ordering::Acquire)
            && current_slot_checked() == Some(self.logical_slot)
            && topology_snapshot.bitmap & (1u64 << self.logical_slot) != 0
            && topology_snapshot.generation == self.target_topology_generation
            && current_execution_observation_for_core_v1(self.logical_slot) == Some(self.expected)
            && hardware_cr3() == self.expected.root
            && target_pin.pid() == self.target_pid
            && target_pin.root() == self.target_root
            && target_pin.root_incarnation() == self.target_root_incarnation
            && target_pin.address_revision() == self.target_address_revision
            && target_pin.revalidate()
            && target_claim.revalidate()
            && RETIRED_EXECUTION_PID[target_claim.slot].load(Ordering::Acquire) == 0
            && crate::proc::PROC_TABLE
                .try_lock()
                .and_then(|table| table.get_opt(self.target_pid))
                .is_some_and(|entry| entry.cr3_phys == self.target_root)
    }

    pub(crate) fn commit(
        mut self,
    ) -> Result<X86CurrentPublicationLocalReceiptV1, CommitX86CurrentPublicationErrorV1> {
        if !self.revalidate_pre_frontier() {
            return Err(CommitX86CurrentPublicationErrorV1::PreFrontierDrift);
        }
        let switching =
            encode_control(X86CurrentExecutionStateV1::Switching, self.transition_nonce)
                .unwrap_or_else(|| current_execution_fail_stop());
        let stable = encode_control(X86CurrentExecutionStateV1::Stable, self.transition_nonce)
            .unwrap_or_else(|| current_execution_fail_stop());
        let previous_pid = self.expected.pid;
        let receipt = x86_64::instructions::interrupts::without_interrupts(|| {
            if !self.revalidate_pre_frontier()
                || CURRENT_CONTROL[self.logical_slot]
                    .compare_exchange(
                        self.expected.control,
                        switching,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_err()
            {
                return Err(CommitX86CurrentPublicationErrorV1::PreFrontierDrift);
            }
            let target_pin = self
                .target_pin
                .take()
                .unwrap_or_else(|| current_execution_fail_stop());
            if !target_pin.revalidate() {
                current_execution_fail_stop();
            }
            unsafe {
                Cr3::write(
                    PhysFrame::containing_address(PhysAddr::new(self.target_root)),
                    Cr3Flags::empty(),
                );
            }
            if hardware_cr3() != self.target_root || !target_pin.revalidate() {
                current_execution_fail_stop();
            }
            let mut current_pin = CURRENT_ROOT_PINS[self.logical_slot].lock();
            let old_pin = current_pin.replace(target_pin);
            CURRENT_ROOT[self.logical_slot].store(self.target_root, Ordering::Release);
            CURRENT_ROOT_INCARNATION[self.logical_slot]
                .store(self.target_root_incarnation, Ordering::Release);
            CURRENT_ADDRESS_REVISION[self.logical_slot]
                .store(self.target_address_revision, Ordering::Release);
            CURRENT_TOPOLOGY_GENERATION[self.logical_slot]
                .store(self.target_topology_generation, Ordering::Release);
            CURRENT_PID[self.logical_slot].store(self.target_pid, Ordering::Release);
            CURRENT_CONTROL[self.logical_slot].store(stable, Ordering::Release);
            drop(old_pin);
            drop(current_pin);
            Ok(X86CurrentPublicationLocalReceiptV1 {
                logical_slot: self.logical_slot,
                topology_generation: self.target_topology_generation,
                previous_pid,
                target_pid: self.target_pid,
                root: self.target_root,
                root_incarnation: self.target_root_incarnation,
                address_revision: self.target_address_revision,
                transition_nonce: self.transition_nonce,
                acceptance_eligible: false,
                release_proof: false,
            })
        })?;
        self.owns_publication = false;
        release_publication_owner(self.logical_slot);
        drop(self.target_claim.take());
        drop(self.introduction.take());
        drop(self.topology.take());
        Ok(receipt)
    }

    /// Commit a frontier immediately before a no-return privilege transition.
    /// Success deliberately leaves interrupts disabled; failure restores the
    /// caller's original interrupt state.
    pub(crate) fn commit_for_no_return(
        self,
    ) -> Result<X86CurrentPublicationLocalReceiptV1, CommitX86CurrentPublicationErrorV1> {
        let interrupts_were_enabled = x86_64::instructions::interrupts::are_enabled();
        x86_64::instructions::interrupts::disable();
        match self.commit() {
            Ok(receipt) => Ok(receipt),
            Err(error) => {
                if interrupts_were_enabled {
                    x86_64::instructions::interrupts::enable();
                }
                Err(error)
            }
        }
    }
}

fn acquire_retirement_target_claim(
    pid: u32,
) -> Result<X86TargetPublicationClaimV1, PrepareX86ExecutionRetirementErrorV1> {
    X86TargetPublicationClaimV1::acquire(pid).map_err(|error| match error {
        PrepareX86CurrentPublicationErrorV1::InvalidTarget => {
            PrepareX86ExecutionRetirementErrorV1::InvalidPid
        }
        PrepareX86CurrentPublicationErrorV1::TargetPublicationBusy => {
            PrepareX86ExecutionRetirementErrorV1::TargetPublicationBusy
        }
        _ => PrepareX86ExecutionRetirementErrorV1::TargetPublicationBusy,
    })
}

fn install_retirement_fence(
    pid: u32,
    slot: usize,
) -> Result<(), PrepareX86ExecutionRetirementErrorV1> {
    RETIRED_EXECUTION_PID[slot]
        .compare_exchange(0, pid, Ordering::AcqRel, Ordering::Acquire)
        .map(|_| ())
        .map_err(|_| PrepareX86ExecutionRetirementErrorV1::AlreadyRetired)
}

pub(crate) fn prepare_current_execution_retirement_v1(
    pid: u32,
) -> Result<PreparedX86ExecutionRetirementV1, PrepareX86ExecutionRetirementErrorV1> {
    if pid == 0 {
        return Err(PrepareX86ExecutionRetirementErrorV1::InvalidPid);
    }
    let logical_slot =
        current_slot_checked().ok_or(PrepareX86ExecutionRetirementErrorV1::CurrentMismatch)?;
    let current = current_execution_observation_for_core_v1(logical_slot)
        .ok_or(PrepareX86ExecutionRetirementErrorV1::CurrentMismatch)?;
    if current.pid != pid || current.state != X86CurrentExecutionStateV1::Stable {
        return Err(PrepareX86ExecutionRetirementErrorV1::CurrentMismatch);
    }
    let target_claim = acquire_retirement_target_claim(pid)?;
    if (0..MAX_CORE).any(|slot| {
        slot != logical_slot
            && current_execution_observation_for_core_v1(slot)
                .is_some_and(|observation| observation.pid == pid)
    }) {
        return Err(PrepareX86ExecutionRetirementErrorV1::RunningOnPeer);
    }
    install_retirement_fence(pid, target_claim.slot)?;
    if current_execution_observation_for_core_v1(logical_slot) != Some(current) {
        let _ = RETIRED_EXECUTION_PID[target_claim.slot].compare_exchange(
            pid,
            0,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        return Err(PrepareX86ExecutionRetirementErrorV1::CurrentMismatch);
    }
    Ok(PreparedX86ExecutionRetirementV1 {
        pid,
        slot: target_claim.slot,
        target_claim: Some(target_claim),
        committed: false,
        _not_send_sync: core::marker::PhantomData,
    })
}

pub(crate) fn prepare_absent_execution_retirement_v1(
    pid: u32,
) -> Result<PreparedX86ExecutionRetirementV1, PrepareX86ExecutionRetirementErrorV1> {
    if pid == 0 {
        return Err(PrepareX86ExecutionRetirementErrorV1::InvalidPid);
    }
    let target_claim = acquire_retirement_target_claim(pid)?;
    install_retirement_fence(pid, target_claim.slot)?;
    if current_execution_present_exact_v1(pid) {
        let _ = RETIRED_EXECUTION_PID[target_claim.slot].compare_exchange(
            pid,
            0,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        return Err(PrepareX86ExecutionRetirementErrorV1::ExpectedAbsent);
    }
    Ok(PreparedX86ExecutionRetirementV1 {
        pid,
        slot: target_claim.slot,
        target_claim: Some(target_claim),
        committed: false,
        _not_send_sync: core::marker::PhantomData,
    })
}

impl PreparedX86ExecutionRetirementV1 {
    pub(crate) const fn pid(&self) -> u32 {
        self.pid
    }

    pub(crate) fn commit_absent_infallible(mut self) -> X86ExecutionRetirementLocalReceiptV1 {
        if !self
            .target_claim
            .as_ref()
            .is_some_and(X86TargetPublicationClaimV1::revalidate)
            || RETIRED_EXECUTION_PID[self.slot].load(Ordering::Acquire) != self.pid
            || current_execution_present_exact_v1(self.pid)
        {
            current_execution_fail_stop();
        }
        self.committed = true;
        drop(self.target_claim.take());
        X86ExecutionRetirementLocalReceiptV1 {
            pid: self.pid,
            acceptance_eligible: false,
            release_proof: false,
        }
    }
}

/// A single existing publication claim excludes both retirement preparation
/// and rollback. A fence retained after that claim is released belongs to an
/// actual committed absence, not merely a reversible prepared retirement.
pub(crate) fn completion_execution_presence(
    pid: u32,
) -> Option<crate::proc::exit_completion_core::ExecutionPresence> {
    use crate::proc::exit_completion_core::ExecutionPresence;
    if pid == 0 {
        return Some(ExecutionPresence::Ended);
    }
    let Ok(claim) = X86TargetPublicationClaimV1::acquire(pid) else {
        return None;
    };
    if RETIRED_EXECUTION_PID[claim.slot].load(Ordering::Acquire) == pid {
        return Some(ExecutionPresence::Ended);
    }
    if crate::proc::PROC_TABLE.lock().get_opt(pid).is_some() {
        Some(ExecutionPresence::Live)
    } else {
        Some(ExecutionPresence::Ended)
    }
}

fn release_publication_owner(logical_slot: usize) {
    if logical_slot >= MAX_CORE
        || CURRENT_PUBLICATION_OWNER[logical_slot]
            .compare_exchange(true, false, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
    {
        current_execution_fail_stop();
    }
}

pub(crate) fn borrow_kernel_cr3_temporarily_v1()
-> Result<X86TemporaryKernelCr3GuardV1, TemporaryKernelCr3ErrorV1> {
    let logical_slot = current_slot_checked().ok_or(TemporaryKernelCr3ErrorV1::TopologyMismatch)?;
    let topology = cpu::online_cpu_topology_read_v1();
    let snapshot = topology.snapshot();
    let current = current_execution_observation_for_core_v1(logical_slot)
        .ok_or(TemporaryKernelCr3ErrorV1::CurrentObservationMissing)?;
    if !matches!(
        current.state,
        X86CurrentExecutionStateV1::Empty | X86CurrentExecutionStateV1::Stable
    ) || current.topology_generation != snapshot.generation
        || snapshot.bitmap & (1u64 << logical_slot) == 0
    {
        return Err(TemporaryKernelCr3ErrorV1::InvalidCurrentState);
    }
    if hardware_cr3() != current.root {
        return Err(TemporaryKernelCr3ErrorV1::CurrentRootMismatch);
    }
    if !current_root_pin_matches(current) {
        return Err(TemporaryKernelCr3ErrorV1::CurrentRootMismatch);
    }
    if CURRENT_PUBLICATION_OWNER[logical_slot]
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err(TemporaryKernelCr3ErrorV1::PublicationBusy);
    }
    let transition_nonce = match allocate_transition_nonce() {
        Some(nonce) => nonce,
        None => {
            release_publication_owner(logical_slot);
            return Err(TemporaryKernelCr3ErrorV1::NonceExhausted);
        }
    };
    let temporary_control = encode_control(
        X86CurrentExecutionStateV1::TemporaryKernel,
        transition_nonce,
    )
    .unwrap_or_else(|| current_execution_fail_stop());
    let interrupts_were_enabled = x86_64::instructions::interrupts::are_enabled();
    x86_64::instructions::interrupts::disable();
    if CURRENT_CONTROL[logical_slot]
        .compare_exchange(
            current.control,
            temporary_control,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_err()
    {
        release_publication_owner(logical_slot);
        if interrupts_were_enabled {
            x86_64::instructions::interrupts::enable();
        }
        return Err(TemporaryKernelCr3ErrorV1::InvalidCurrentState);
    }
    let kernel_root = crate::KERNEL_CR3_PHYS.load(Ordering::Acquire);
    if kernel_root == 0 {
        current_execution_fail_stop();
    }
    unsafe {
        Cr3::write(
            PhysFrame::containing_address(PhysAddr::new(kernel_root)),
            Cr3Flags::empty(),
        );
    }
    if hardware_cr3() != kernel_root {
        current_execution_fail_stop();
    }
    if interrupts_were_enabled {
        x86_64::instructions::interrupts::enable();
    }
    Ok(X86TemporaryKernelCr3GuardV1 {
        logical_slot,
        saved_observation: current,
        saved_control: current.control,
        temporary_control,
        saved_root: current.root,
        interrupts_were_enabled,
        topology: Some(topology),
        owns_publication: true,
        _not_send_sync: core::marker::PhantomData,
    })
}

impl Drop for X86TemporaryKernelCr3GuardV1 {
    fn drop(&mut self) {
        if !self.owns_publication {
            current_execution_fail_stop();
        }
        x86_64::instructions::interrupts::disable();
        unsafe {
            Cr3::write(
                PhysFrame::containing_address(PhysAddr::new(self.saved_root)),
                Cr3Flags::empty(),
            );
        }
        if hardware_cr3() != self.saved_root
            || CURRENT_CONTROL[self.logical_slot]
                .compare_exchange(
                    self.temporary_control,
                    self.saved_control,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
        {
            current_execution_fail_stop();
        }
        self.owns_publication = false;
        release_publication_owner(self.logical_slot);
        drop(self.topology.take());
        if self.interrupts_were_enabled {
            x86_64::instructions::interrupts::enable();
        }
    }
}
