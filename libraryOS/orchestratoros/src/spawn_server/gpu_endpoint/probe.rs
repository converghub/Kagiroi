//! One-shot actual parent resources; no ARM entry until host dispatch custody exists.
use super::*;
use abi::{
    capability::{ClaimDispositionV1, ClaimReceiptV1},
    iommu_probe as kernel,
};
use libos_common::virtio::gpu_probe::control::{self as wire_control, ControlV1, ReadyV1};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Allocating,
    Preparing,
    Fenced,
    Observing,
    Arming,
    Armed,
    Closing,
    Closed,
    Retained,
}
pub(super) struct State {
    stage: Stage,
    ready: ReadyV1,
    last_sequence: u64,
    close_attempted: bool,
    allocation: Option<isize>,
    claim_status: Option<isize>,
    claim: ClaimReceiptV1,
    request: Option<kernel::Request>,
    mutation_status: Option<isize>,
    observation_status: Option<isize>,
    observation: kernel::Observation,
    nonce: u64,
    armed_expected: Option<kernel::Observation>,
    arm_control: Option<(u64, u64)>,
    fault_observed: bool,
    fault_observation: Option<kernel::Observation>,
    guard_digests: Option<([u8; 32], [u8; 32])>,
    fault_polls: u16,
    first_fault_failure: Option<FirstFaultFailure>,
    failure_queued: bool,
    audit_attempted: bool,
    audit_status: Option<isize>,
    fault_audit: Option<kernel::FaultAuditV2>,
    closed_audit_attempted: bool,
    closed_audit_status: Option<isize>,
    closed_audit: Option<kernel::FaultAuditV2>,
    registration: Option<RegisteredFaultPoll>,
    fault_record: Option<libos_common::virtio::gpu_probe::observation::FaultObserved>,
}
pub(super) fn closed_guard(state: &State) -> Option<CapToken> {
    (state.stage == Stage::Closed
        && state.nonce != 0
        && state.observation.nonce == state.nonce
        && state.observation.canonical()
        && state.observation.phase == kernel::CLOSED
        && state.observation.window_state == kernel::WINDOW_CLOSED_SEALED
        && state.mutation_status == Some(0)
        && state.observation_status == Some(0))
    .then_some(state.claim.capability)
}
#[cfg(test)]
pub(super) fn state_for_retirement_test(ready: ReadyV1, guard: CapToken, closed: bool) -> State {
    State {
        stage: if closed {
            Stage::Closed
        } else {
            Stage::Preparing
        },
        ready,
        last_sequence: 12,
        close_attempted: closed,
        allocation: Some(guard.res_id as isize),
        claim_status: Some(0),
        claim: ClaimReceiptV1::new(guard, ClaimDispositionV1::AlreadyOwnedByCaller),
        request: None,
        mutation_status: Some(0),
        observation_status: Some(0),
        observation: kernel::Observation {
            version: kernel::VERSION,
            size: 176,
            flags: 7,
            phase: kernel::CLOSED,
            window_state: kernel::WINDOW_CLOSED_SEALED,
            first_ordinal: 1,
            nonce: 71,
            target_pid: ready.pid,
            ..kernel::Observation::default()
        },
        nonce: 71,
        armed_expected: None,
        arm_control: None,
        fault_observed: false,
        fault_observation: None,
        guard_digests: None,
        fault_polls: 0,
        first_fault_failure: None,
        failure_queued: false,
        audit_attempted: false,
        audit_status: None,
        fault_audit: None,
        closed_audit_attempted: false,
        closed_audit_status: None,
        closed_audit: None,
        registration: None,
        fault_record: None,
    }
}
struct RegisteredFaultPoll {
    trace: u64,
    sequence: u64,
    nonce: u64,
    deadline: u64,
    last_clock: u64,
    published: bool,
}
#[derive(Clone, Copy)]
#[allow(
    dead_code,
    reason = "bounded failure observation transport connection pending; first actual cause retained"
)]
struct FirstFaultFailure {
    point: u32,
    status: isize,
    observe_called: bool,
    observe_status: Option<isize>,
    actual: kernel::Observation,
    polls: u16,
}
fn drive_registered_fault_with(
    cell: &Cell,
    now: u64,
    io: &mut impl Backend,
    after_clock: impl FnOnce() -> Result<u64, isize>,
    publish: impl FnOnce(
        libos_common::virtio::gpu_probe::observation::FaultObserved,
    ) -> Result<(), isize>,
) -> Result<(), isize> {
    use super::super::gpu_fault::FaultPoll;
    use libos_common::virtio::gpu_probe::observation::FaultObserved;
    let (owner, pid, trace, sequence, nonce) = {
        let owner = cell.lock().as_ref().cloned().ok_or(-abi::errno::EPERM)?;
        let mut held = owner.lock();
        let pid = held.pid;
        let state = held.probe.as_mut().ok_or(-abi::errno::EPERM)?;
        if let Some(failure) = state.first_fault_failure {
            return Err(failure.status);
        }
        let registration = state.registration.as_mut().ok_or(-abi::errno::EPERM)?;
        if registration.published {
            return Ok(());
        }
        if state.stage != Stage::Armed
            || state.close_attempted
            || now < registration.last_clock
            || now >= registration.deadline
            || state.fault_polls >= 32
        {
            drop(held);
            return Err(quarantine(&owner, -abi::errno::ETIMEDOUT));
        }
        registration.last_clock = now;
        let values = (
            pid,
            registration.trace,
            registration.sequence,
            registration.nonce,
        );
        drop(held);
        (owner, values.0, values.1, values.2, values.3)
    };
    let poll = fault_poll_with(cell, pid, io)?;
    let audit = if poll == FaultPoll::Observed {
        Some(audit_success(&owner, io, false)?)
    } else {
        None
    };
    let after = match after_clock() {
        Ok(n) => n,
        Err(error) => return Err(quarantine(&owner, error)),
    };
    {
        let mut held = owner.lock();
        let state = held.probe.as_mut().ok_or(-abi::errno::EIO)?;
        let registration = state.registration.as_mut().ok_or(-abi::errno::EIO)?;
        if (
            registration.trace,
            registration.sequence,
            registration.nonce,
        ) != (trace, sequence, nonce)
            || registration.published
            || state.close_attempted
            || after < registration.last_clock
            || after >= registration.deadline
        {
            drop(held);
            return Err(quarantine(&owner, -abi::errno::ETIMEDOUT));
        }
        registration.last_clock = after;
    }
    match poll {
        FaultPoll::Pending => return Ok(()),
        FaultPoll::Invalidated => return Err(quarantine(&owner, -abi::errno::EIO)),
        FaultPoll::Observed => {}
    }
    let record = {
        let mut held = owner.lock();
        let data = held.data.ok_or(-abi::errno::EPERM)?;
        let state = held.probe.as_mut().ok_or(-abi::errno::EPERM)?;
        let registration = state.registration.as_mut().ok_or(-abi::errno::EPERM)?;
        if (
            registration.trace,
            registration.sequence,
            registration.nonce,
        ) != (trace, sequence, nonce)
            || registration.published
            || state.close_attempted
            || !state.fault_observed
        {
            return Err(-abi::errno::EPERM);
        }
        let actual = state.fault_observation.ok_or(-abi::errno::EIO)?;
        let expected = state.armed_expected.ok_or(-abi::errno::EIO)?;
        let arm = state.arm_control.ok_or(-abi::errno::EIO)?;
        let armed = abi::gpu_arm::Observation {
            pid: data.pid,
            spawn_trace: data.spawn_trace,
            spawn_seq: data.spawn_seq,
            image: data.image_digest,
            arm_trace: arm.0,
            arm_seq: arm.1,
            nonce: expected.nonce,
            backend_incarnation: expected.backend_incarnation,
            projection_generation: expected.projection_generation,
            guard_iova: expected.guard_iova,
            endpoint: expected.endpoint,
        };
        registration.published = true; // Consume before queuing; failure holds owner.
        FaultObserved {
            armed,
            control_trace: trace,
            control_seq: sequence,
            actual,
            audit: audit.ok_or(-abi::errno::EIO)?,
        }
    };
    if !record.canonical() {
        return Err(quarantine(&owner, -abi::errno::EIO));
    }
    owner.lock().probe.as_mut().unwrap().fault_record = Some(record);
    if let Err(error) = publish(record) {
        return Err(quarantine(&owner, error));
    }
    Ok(())
}
fn register_fault_with(
    cell: &Cell,
    control: &ControlV1,
    sequence: u64,
    trace: u64,
    now: u64,
) -> Result<u32, isize> {
    let owner = cell.lock().as_ref().cloned().ok_or(-abi::errno::EPERM)?;
    let mut held = owner.lock();
    let data = held.data.ok_or(-abi::errno::EPERM)?;
    if held.mode != abi::gpu_arm::Mode::NegativeFaultClose
        || data.mode != held.mode
        || !control.matches(&data)
        || control.operation != wire_control::FAULT_POLL
        || !abi::spawn::spawn_trace_requires_stdout_sink_binding(trace)
        || trace == data.spawn_trace
    {
        return Err(-abi::errno::EPERM);
    }
    let pid = held.pid;
    let state = held.probe.as_mut().ok_or(-abi::errno::EPERM)?;
    if state.stage != Stage::Armed
        || state.registration.is_some()
        || state.close_attempted
        || state.fault_observed
        || sequence <= state.last_sequence
        || state.armed_expected.is_none()
    {
        return Err(-abi::errno::EPERM);
    }
    let deadline = now.checked_add(1000).ok_or(-abi::errno::EINVAL)?;
    state.registration = Some(RegisteredFaultPoll {
        trace,
        sequence,
        nonce: state.nonce,
        deadline,
        last_clock: now,
        published: false,
    });
    state.last_sequence = sequence;
    Ok(pid) // Registration only, never actual fault success.
}
trait Backend {
    fn audit(&mut self, request: &kernel::Request, output: &mut kernel::FaultAuditV2) -> isize;
    fn publish_isolation(
        &mut self,
        value: libos_common::virtio::gpu_probe::observation::IsolationClosed,
    ) -> isize;
    fn prepare_guard_alias(&mut self, cap: CapToken) -> Result<(), isize>;
    fn compare_guard_after_close(&mut self, cap: CapToken) -> Result<([u8; 32], [u8; 32]), isize>;
    fn publish_armed(
        &mut self,
        data: libos_common::virtio::gpu_probe::ExecutionDataV3,
        trace: u64,
        sequence: u64,
        observation: &kernel::Observation,
    ) -> isize;
    fn allocate(&mut self) -> isize;
    fn claim(&mut self, resource: u32, rights: u32, receipt: &mut ClaimReceiptV1) -> isize;
    fn mutate(&mut self, request: &kernel::Request) -> isize;
    fn observe(
        &mut self,
        request: &kernel::Request,
        observation: &mut kernel::Observation,
    ) -> isize;
    fn publish_closed(
        &mut self,
        data: libos_common::virtio::gpu_probe::ExecutionDataV3,
        nonce: u64,
        projection: u64,
    ) -> isize;
}
fn audit_success(
    owner: &Arc<Mutex<Owner>>,
    io: &mut impl Backend,
    closed: bool,
) -> Result<kernel::FaultAuditV2, isize> {
    let request = {
        let mut held = owner.lock();
        let state = held.probe.as_mut().ok_or(-abi::errno::EPERM)?;
        let used = if closed {
            &mut state.closed_audit_attempted
        } else {
            &mut state.audit_attempted
        };
        if *used {
            return Err(-abi::errno::EPERM);
        }
        *used = true; // consume before the syscall; no unknown-outcome replay
        let mut request = state.request.ok_or(-abi::errno::EIO)?;
        request.operation = kernel::AUDIT;
        request.expected_nonce = state.nonce;
        request
    };
    let mut output = kernel::FaultAuditV2::default();
    let status = io.audit(&request, &mut output); // no outer/owner/CAP/Runtime lock
    let mut held = owner.lock();
    let state = held.probe.as_mut().ok_or(-abi::errno::EIO)?;
    let valid = status == 0
        && output.canonical()
        && output.nonce == state.nonce
        && output.expected_count == request.expected_faults
        && state.armed_expected.is_some_and(|e| {
            output.backend == e.backend_incarnation
                && output.target_pid == e.target_pid
                && output.endpoint == e.endpoint
                && output.first_ordinal == e.first_ordinal
        });
    let result = if valid {
        0
    } else if status < 0 {
        status
    } else {
        -abi::errno::EIO
    };
    if closed {
        state.closed_audit_status = Some(result);
        state.closed_audit = valid.then_some(output);
    } else {
        state.audit_status = Some(result);
        state.fault_audit = valid.then_some(output);
    }
    drop(held);
    if valid {
        Ok(output)
    } else {
        Err(quarantine(owner, result))
    }
}
fn quarantine(owner: &Arc<Mutex<Owner>>, status: isize) -> isize {
    if let Some(state) = owner.lock().probe.as_mut() {
        if state.registration.is_some() && state.first_fault_failure.is_none() {
            state.first_fault_failure = Some(FirstFaultFailure {
                point: 0,
                status,
                observe_called: state.fault_polls != 0,
                observe_status: if state.fault_polls != 0 {
                    state.observation_status
                } else {
                    None
                },
                actual: state.observation,
                polls: state.fault_polls,
            });
        }
        state.stage = Stage::Retained;
    }
    retain(owner, status)
}
/// One observation only. The caller's bounded scheduler may poll again while
/// pending; no ARM, notify or other device mutation occurs in this function.
#[allow(
    dead_code,
    reason = "negative fault ingress is being connected; no authority from polling"
)]
fn fault_poll_with(
    cell: &Cell,
    pid: u32,
    io: &mut impl Backend,
) -> Result<super::super::gpu_fault::FaultPoll, isize> {
    use super::super::gpu_fault::{self, FaultPoll};
    let (owner, request, expected) = {
        let owner = cell.lock().as_ref().cloned().ok_or(-abi::errno::EPERM)?;
        let mut held = owner.lock();
        if held.pid != pid
            || held.phase != Phase::Configured
            || held.mode != abi::gpu_arm::Mode::NegativeFaultClose
            || held.data.as_ref().is_none_or(|d| d.mode != held.mode)
        {
            return Err(-abi::errno::EPERM);
        }
        let s = held.probe.as_mut().ok_or(-abi::errno::EPERM)?;
        if s.stage != Stage::Armed || s.close_attempted || s.fault_observed {
            return Err(-abi::errno::EPERM);
        }
        let mut request = s.request.ok_or(-abi::errno::EIO)?;
        request.operation = kernel::OBSERVE;
        request.expected_nonce = s.nonce;
        let expected = s.armed_expected.ok_or(-abi::errno::EIO)?;
        if s.fault_polls >= 32 {
            return Err(-abi::errno::ETIMEDOUT);
        }
        s.fault_polls += 1;
        s.stage = Stage::Observing;
        drop(held);
        (owner, request, expected)
    };
    let mut actual = kernel::Observation::default();
    let status = io.observe(&request, &mut actual); // No owner/CAP/Runtime lock is held.
    let mut held = owner.lock();
    let s = held.probe.as_mut().ok_or(-abi::errno::EIO)?;
    s.observation_status = Some(status);
    s.observation = actual;
    if status != 0
        || s.stage != Stage::Observing
        || s.close_attempted
        || s.armed_expected
            .as_ref()
            .is_none_or(|v| v.nonce != expected.nonce)
    {
        drop(held);
        return Err(quarantine(
            &owner,
            if status < 0 { status } else { -abi::errno::EIO },
        ));
    }
    let poll = gpu_fault::classify(&expected, &actual);
    s.stage = Stage::Armed;
    match poll {
        FaultPoll::Pending => {}
        FaultPoll::Observed => {
            s.fault_observed = true;
            s.fault_observation = Some(actual);
        }
        FaultPoll::Invalidated => {
            drop(held);
            return Err(quarantine(&owner, -abi::errno::EIO));
        }
    }
    Ok(poll)
}
fn snapshot(
    owner: &Arc<Mutex<Owner>>,
    request: kernel::Request,
    expected_phase: u32,
    io: &mut impl Backend,
) -> Result<kernel::Observation, isize> {
    let mut request = request;
    request.operation = kernel::OBSERVE;
    let mut observation = kernel::Observation::default();
    let status = io.observe(&request, &mut observation);
    let mut held = owner.lock();
    let endpoint = held.endpoint;
    let pid = held.pid;
    let state = held.probe.as_mut().ok_or(-abi::errno::EIO)?;
    let previous = state.observation;
    state.observation_status = Some(status);
    state.observation = observation; // preserve even malformed/partial output
    let identity = observation.canonical()
        && observation.target_pid == pid
        && (state.nonce == 0 || observation.nonce == state.nonce)
        && observation.phase == expected_phase;
    let identity = identity && observation.expected_count == request.expected_faults;
    let no_fault_payload = observation.actual_ordinal == 0
        && observation.actual_head == 0
        && observation.fault_reason == 0
        && observation.fault_flags == 0
        && observation.address_valid == 0
        && observation.actual_address == 0
        && observation.raw_fault == [0; 24]
        && observation.fault_digest == [0; 32];
    let phase_fields = if expected_phase == kernel::CLOSED {
        let mut normalized = observation;
        normalized.phase = previous.phase;
        normalized.window_state = previous.window_state;
        observation.window_state == kernel::WINDOW_CLOSED_SEALED && normalized == previous
    } else {
        observation.backend_incarnation != 0
            && (expected_phase != kernel::ARMED
                || (previous.backend_incarnation == observation.backend_incarnation
                    && previous.projection_generation == observation.projection_generation
                    && previous.guard_iova == observation.guard_iova))
            && observation.endpoint == endpoint.endpoint
            && observation.projection_generation == state.ready.projection_generation
            && observation.guard_iova == u64::from(state.claim.capability.res_id) * 4096
            && observation.window_state == kernel::WINDOW_EMPTY
            && observation.prefix_count == 0
            && observation.expected_terminal_ordinal <= u32::from(u16::MAX)
            && no_fault_payload
    };
    drop(held);
    if status != 0 || !identity || !phase_fields {
        return Err(quarantine(owner, status));
    }
    Ok(observation)
}
fn run_with(
    cell: &Cell,
    control: &ControlV1,
    sequence: u64,
    trace: u64,
    io: &mut impl Backend,
) -> Result<u32, isize> {
    let owner = cell.lock().as_ref().cloned().ok_or(-abi::errno::EPERM)?;
    {
        let mut held = owner.lock();
        let data = held.data.as_ref().ok_or(-abi::errno::EPERM)?;
        let cleanup = control.operation == wire_control::CLOSE && held.phase == Phase::Retained;
        if (held.phase != Phase::Configured && !cleanup)
            || data.mode != held.mode
            || !control.matches(data)
            || sequence <= data.spawn_seq
            || !abi::spawn::spawn_trace_requires_stdout_sink_binding(trace)
            || trace == data.spawn_trace
            || control.operation == wire_control::ARM && !held.mode.has_arm()
        {
            return Err(-abi::errno::EPERM);
        }
        if control.operation == wire_control::PREPARE {
            if held.probe.is_some() {
                return Err(-abi::errno::EBUSY);
            }
            held.probe = Some(State {
                stage: Stage::Allocating,
                ready: control.ready,
                last_sequence: sequence,
                close_attempted: false,
                allocation: None,
                claim_status: None,
                claim: ClaimReceiptV1::default(),
                request: None,
                mutation_status: None,
                observation_status: None,
                observation: kernel::Observation::default(),
                nonce: 0,
                armed_expected: None,
                arm_control: None,
                fault_observed: false,
                fault_observation: None,
                guard_digests: None,
                fault_polls: 0,
                first_fault_failure: None,
                failure_queued: false,
                audit_attempted: false,
                audit_status: None,
                fault_audit: None,
                closed_audit_attempted: false,
                closed_audit_status: None,
                closed_audit: None,
                registration: None,
                fault_record: None,
            });
        } else {
            let state = held.probe.as_mut().ok_or(-abi::errno::EPERM)?;
            if control.ready != state.ready || sequence <= state.last_sequence {
                return Err(-abi::errno::EPERM);
            }
            let allowed = match control.operation {
                wire_control::OBSERVE => {
                    matches!(state.stage, Stage::Fenced | Stage::Armed | Stage::Closed)
                }
                wire_control::ARM => state.stage == Stage::Fenced,
                wire_control::CLOSE => {
                    !state.close_attempted
                        && state.nonce != 0
                        && matches!(
                            state.stage,
                            Stage::Fenced | Stage::Arming | Stage::Armed | Stage::Retained
                        )
                }
                _ => false,
            };
            if !allowed {
                return Err(-abi::errno::EBUSY);
            }
            if control.operation == wire_control::CLOSE {
                state.close_attempted = true;
            }
            state.last_sequence = sequence;
        }
    }
    if control.operation == wire_control::PREPARE {
        let allocated = io.allocate();
        owner.lock().probe.as_mut().unwrap().allocation = Some(allocated);
        let Some(resource) = u32::try_from(allocated)
            .ok()
            .filter(|r| *r != 0 && *r >> 28 == 0)
        else {
            return Err(quarantine(&owner, allocated));
        };
        let rights = abi::syscall::UnmappedRamModeV1::Shared.rights();
        let mut claim = ClaimReceiptV1::default();
        let status = io.claim(resource, rights, &mut claim);
        {
            let mut held = owner.lock();
            let state = held.probe.as_mut().unwrap();
            state.claim_status = Some(status);
            state.claim = claim;
        }
        if status != 0
            || claim.validate() != Ok(ClaimDispositionV1::AlreadyOwnedByCaller)
            || claim.capability.res_id != resource
            || claim.capability.rights != rights
        {
            return Err(quarantine(&owner, status));
        }
        if owner.lock().mode == abi::gpu_arm::Mode::NegativeFaultClose {
            if let Err(error) = io.prepare_guard_alias(claim.capability) {
                return Err(quarantine(&owner, error));
            }
        }
        let request = {
            let mut held = owner.lock();
            let ram = held.ram.ok_or(-abi::errno::EIO)?;
            let address = u64::from(resource) * 4096;
            if address >= ram.iova && address < ram.iova + u64::from(ram.page_count) * 4096 {
                drop(held);
                return Err(quarantine(&owner, -abi::errno::EINVAL));
            }
            let request = kernel::Request {
                version: kernel::VERSION,
                size: 104,
                operation: kernel::PREPARE,
                expected_faults: if held.mode == abi::gpu_arm::Mode::NegativeFaultClose {
                    2
                } else {
                    0
                },
                root: held.root.capability,
                binding: held.binding.capability,
                endpoint: held.endpoint.capability,
                target: held.target,
                guard: claim.capability,
                ..kernel::Request::default()
            };
            let state = held.probe.as_mut().unwrap();
            state.stage = Stage::Preparing;
            state.request = Some(request);
            request
        };
        if !request.canonical() {
            return Err(quarantine(&owner, -abi::errno::EINVAL));
        }
        let status = io.mutate(&request);
        owner.lock().probe.as_mut().unwrap().mutation_status = Some(status);
        if status != 0 {
            return Err(quarantine(&owner, status));
        }
        let observation = snapshot(&owner, request, kernel::FENCED, io)?;
        let mut held = owner.lock();
        let state = held.probe.as_mut().unwrap();
        state.nonce = observation.nonce;
        state.stage = Stage::Fenced;
    } else {
        let (mut request, expected) = {
            let mut held = owner.lock();
            let state = held.probe.as_mut().unwrap();
            let mut request = state.request.ok_or(-abi::errno::EIO)?;
            request.expected_nonce = state.nonce;
            let expected =
                if control.operation == wire_control::CLOSE || state.stage == Stage::Closed {
                    kernel::CLOSED
                } else if control.operation == wire_control::ARM || state.stage == Stage::Armed {
                    kernel::ARMED
                } else {
                    kernel::FENCED
                };
            state.stage = match control.operation {
                wire_control::CLOSE => Stage::Closing,
                wire_control::ARM => Stage::Arming,
                _ => Stage::Observing,
            };
            (request, expected)
        };
        if matches!(control.operation, wire_control::ARM | wire_control::CLOSE) {
            request.operation = if control.operation == wire_control::ARM {
                kernel::ARM
            } else {
                kernel::CLOSE
            };
            let status = io.mutate(&request);
            owner.lock().probe.as_mut().unwrap().mutation_status = Some(status);
            if status != 0 {
                return Err(quarantine(&owner, status));
            }
        }
        let observation = snapshot(&owner, request, expected, io)?;
        if control.operation == wire_control::ARM {
            owner.lock().probe.as_mut().unwrap().armed_expected = Some(observation);
            owner.lock().probe.as_mut().unwrap().arm_control = Some((trace, sequence));
            let data = owner.lock().data.ok_or(-abi::errno::EIO)?;
            let status = io.publish_armed(data, trace, sequence, &observation);
            if status != 0 {
                return Err(quarantine(&owner, status));
            }
        }
        if control.operation == wire_control::CLOSE {
            let guard = {
                let held = owner.lock();
                (held.mode == abi::gpu_arm::Mode::NegativeFaultClose)
                    .then(|| held.probe.as_ref().unwrap().claim.capability)
            };
            if let Some(guard) = guard {
                let sealed = audit_success(&owner, io, true)?;
                let fault = owner
                    .lock()
                    .probe
                    .as_ref()
                    .unwrap()
                    .fault_record
                    .ok_or(-abi::errno::EPERM)?;
                if sealed.window_state != kernel::WINDOW_CLOSED_SEALED
                    || !fault.audit.same_retained_sequence(&sealed)
                {
                    return Err(quarantine(&owner, -abi::errno::EIO));
                }
                match io.compare_guard_after_close(guard) {
                    Ok(digests) => {
                        owner.lock().probe.as_mut().unwrap().guard_digests = Some(digests)
                    }
                    Err(error) => return Err(quarantine(&owner, error)),
                }
            }
            let isolation = {
                let held = owner.lock();
                let state = held.probe.as_ref().unwrap();
                if held.mode == abi::gpu_arm::Mode::NegativeFaultClose {
                    let fault = state.fault_record.ok_or(-abi::errno::EPERM)?;
                    let (before, after) = state.guard_digests.ok_or(-abi::errno::EIO)?;
                    Some(
                        libos_common::virtio::gpu_probe::observation::IsolationClosed {
                            fault: fault.details(),
                            control_trace: trace,
                            control_seq: sequence,
                            before,
                            after,
                            sealed_audit: state.closed_audit.ok_or(-abi::errno::EIO)?,
                        },
                    )
                } else {
                    None
                }
            };
            if let Some(value) = isolation {
                if !value.canonical() {
                    return Err(quarantine(&owner, -abi::errno::EIO));
                }
                let status = io.publish_isolation(value);
                if status != 0 {
                    return Err(quarantine(&owner, status));
                }
            }
            let data = owner.lock().data.ok_or(-abi::errno::EIO)?;
            let status = io.publish_closed(
                data,
                request.expected_nonce,
                control.ready.projection_generation,
            );
            if status != 0 {
                return Err(quarantine(&owner, status));
            }
            owner.lock().phase = Phase::Configured;
        }
        owner.lock().probe.as_mut().unwrap().stage = match expected {
            kernel::CLOSED => Stage::Closed,
            kernel::ARMED => Stage::Armed,
            _ => Stage::Fenced,
        };
    }
    Ok(owner.lock().pid)
}
struct Native;
fn fault_clock_ms() -> Result<u64, isize> {
    let telemetry = ioos::sched::telemetry_snapshot().ok_or(-abi::errno::EIO)?;
    if telemetry.version != 2 {
        return Err(-abi::errno::EIO);
    }
    // Orchestrator is a native exokernel service, not a Linux-personality
    // process. Use its actual telemetry syscall; no ambient last-time fallback.
    #[cfg(target_arch = "aarch64")]
    let hz = 1000u64;
    #[cfg(target_arch = "x86_64")]
    let hz = 100u64;
    telemetry
        .scheduler_ticks
        .checked_mul(1000)
        .map(|n| n / hz)
        .ok_or(-abi::errno::EINVAL)
}

impl Backend for Native {
    fn audit(&mut self, request: &kernel::Request, output: &mut kernel::FaultAuditV2) -> isize {
        super::native3(
            abi::syscall::SYS_EXO_IOMMU_PROBE_V2,
            request as *const _ as usize,
            output as *mut _ as usize,
            0,
        )
    }
    fn publish_isolation(
        &mut self,
        value: libos_common::virtio::gpu_probe::observation::IsolationClosed,
    ) -> isize {
        super::super::gpu_armed::queue_observation(
            libos_common::virtio::gpu_probe::observation::GpuObservationV3::IsolationClosed(value),
            abi::gpu_arm::Mode::NegativeFaultClose,
        )
        .map(|()| 0)
        .unwrap_or_else(|e| e)
    }

    fn prepare_guard_alias(&mut self, cap: CapToken) -> Result<(), isize> {
        super::super::gpu_guard::prepare(cap)
    }
    fn compare_guard_after_close(&mut self, cap: CapToken) -> Result<([u8; 32], [u8; 32]), isize> {
        super::super::gpu_guard::compare_after_known_close(cap)
    }
    fn publish_armed(
        &mut self,
        data: libos_common::virtio::gpu_probe::ExecutionDataV3,
        trace: u64,
        sequence: u64,
        observation: &kernel::Observation,
    ) -> isize {
        if let Err(error) = super::super::gpu_stage::publish_armed(
            data,
            observation.nonce,
            observation.projection_generation,
            observation.guard_iova,
        ) {
            return error;
        }
        super::super::gpu_armed::queue(
            abi::gpu_arm::Observation {
                pid: data.pid,
                spawn_trace: data.spawn_trace,
                spawn_seq: data.spawn_seq,
                image: data.image_digest,
                arm_trace: trace,
                arm_seq: sequence,
                nonce: observation.nonce,
                backend_incarnation: observation.backend_incarnation,
                projection_generation: observation.projection_generation,
                guard_iova: observation.guard_iova,
                endpoint: observation.endpoint,
            },
            data.mode,
        )
        .map(|()| 0)
        .unwrap_or_else(|error| error)
    }
    fn publish_closed(
        &mut self,
        data: libos_common::virtio::gpu_probe::ExecutionDataV3,
        nonce: u64,
        projection: u64,
    ) -> isize {
        super::super::gpu_stage::publish_closed(data, nonce, projection)
            .map(|()| 0)
            .unwrap_or_else(|error| error)
    }
    fn allocate(&mut self) -> isize {
        super::native3(
            abi::syscall::SYS_EXO_ALLOC_UNMAPPED_RAM_V1,
            1,
            abi::syscall::UnmappedRamModeV1::Shared as usize,
            0,
        )
    }
    fn claim(&mut self, resource: u32, rights: u32, receipt: &mut ClaimReceiptV1) -> isize {
        super::native3(
            abi::syscall::SYS_EXO_CLAIM,
            resource as usize,
            rights as usize,
            receipt as *mut _ as usize,
        )
    }
    fn mutate(&mut self, request: &kernel::Request) -> isize {
        if !matches!(
            request.operation,
            kernel::PREPARE | kernel::ARM | kernel::CLOSE
        ) {
            return -abi::errno::EPERM;
        }
        super::native3(
            abi::syscall::SYS_EXO_IOMMU_PROBE_V2,
            request as *const _ as usize,
            0,
            0,
        )
    }
    fn observe(&mut self, request: &kernel::Request, output: &mut kernel::Observation) -> isize {
        super::native3(
            abi::syscall::SYS_EXO_IOMMU_PROBE_V2,
            request as *const _ as usize,
            output as *mut _ as usize,
            0,
        )
    }
}
fn audit_failure_with(
    cell: &Cell,
    audit: impl FnOnce(&kernel::Request, &mut kernel::FaultAuditV2) -> isize,
) -> Result<(), isize> {
    let claimed = {
        let owner = cell.lock().as_ref().cloned().ok_or(-abi::errno::EPERM)?;
        let mut held = owner.lock();
        let state = held.probe.as_mut().ok_or(-abi::errno::EPERM)?;
        let closed = state.close_attempted;
        if state.first_fault_failure.is_none_or(|f| !f.observe_called)
            || if closed {
                state.closed_audit_attempted
            } else {
                state.audit_attempted
            }
        {
            return Ok(());
        }
        if state.stage != Stage::Retained || state.failure_queued {
            return Err(-abi::errno::EPERM);
        }
        let mut request = state.request.ok_or(-abi::errno::EIO)?;
        request.operation = kernel::AUDIT;
        request.expected_nonce = state.nonce;
        if closed {
            state.closed_audit_attempted = true;
        } else {
            state.audit_attempted = true;
        }
        drop(held);
        (owner, request, closed)
    };
    let (owner, request, closed) = claimed;
    let mut output = kernel::FaultAuditV2::default();
    let status = audit(&request, &mut output); // No owner/CAP/Runtime lock held here.
    let mut held = owner.lock();
    let state = held.probe.as_mut().ok_or(-abi::errno::EIO)?;
    if state.nonce != request.expected_nonce
        || state.stage != Stage::Retained
        || state.failure_queued
    {
        return Err(-abi::errno::EPERM);
    }
    if status == 0
        && output.canonical()
        && output.nonce == state.nonce
        && output.expected_count == request.expected_faults
        && state.armed_expected.is_some_and(|e| {
            output.backend == e.backend_incarnation
                && output.target_pid == e.target_pid
                && output.endpoint == e.endpoint
        })
    {
        if closed {
            state.closed_audit_status = Some(0);
            state.closed_audit = Some(output);
        } else {
            state.audit_status = Some(0);
            state.fault_audit = Some(output);
        }
    } else {
        let status = Some(if status < 0 { status } else { -abi::errno::EIO });
        if closed {
            state.closed_audit_status = status;
        } else {
            state.audit_status = status;
        }
    }
    Ok(())
}
pub(super) fn drive_registered_fault() -> Result<(), isize> {
    let available = {
        let slot = OWNER.lock();
        slot.as_ref().is_some_and(|owner| {
            owner
                .lock()
                .probe
                .as_ref()
                .is_some_and(|s| s.registration.is_some())
        })
    };
    if !available {
        return Ok(());
    }
    audit_failure_with(&OWNER, |request, output| {
        super::native3(
            abi::syscall::SYS_EXO_IOMMU_PROBE_V2,
            request as *const _ as usize,
            output as *mut _ as usize,
            0,
        )
    })?;
    let failure = {
        let slot = OWNER.lock();
        let owner = slot.as_ref().cloned().ok_or(-abi::errno::EPERM)?;
        let mut held = owner.lock();
        let data = held.data.ok_or(-abi::errno::EPERM)?;
        let state = held.probe.as_mut().ok_or(-abi::errno::EPERM)?;
        if let Some(f) = state.first_fault_failure {
            if state.failure_queued {
                return Err(f.status);
            }
            let reg = state.registration.as_ref().ok_or(-abi::errno::EPERM)?;
            let arm = state.arm_control.ok_or(-abi::errno::EIO)?;
            let e = state.armed_expected.ok_or(-abi::errno::EIO)?;
            let value = libos_common::virtio::gpu_probe::observation::FaultFailure {
                armed: abi::gpu_arm::Observation {
                    pid: data.pid,
                    spawn_trace: data.spawn_trace,
                    spawn_seq: data.spawn_seq,
                    image: data.image_digest,
                    arm_trace: arm.0,
                    arm_seq: arm.1,
                    nonce: e.nonce,
                    backend_incarnation: e.backend_incarnation,
                    projection_generation: e.projection_generation,
                    guard_iova: e.guard_iova,
                    endpoint: e.endpoint,
                },
                control_trace: reg.trace,
                control_seq: reg.sequence,
                point: f.point,
                status: f.status as i64,
                polls: f.polls,
                observe_called: f.observe_called,
                observe_status: f.observe_status.unwrap_or(0) as i64,
                actual: if f.observe_called {
                    f.actual
                } else {
                    kernel::Observation::default()
                },
                deadline: reg.deadline,
                before_clock: reg.last_clock,
                after_clock: None,
                audit_called: if state.close_attempted {
                    state.closed_audit_attempted
                } else {
                    state.audit_attempted
                },
                audit_status: if state.close_attempted {
                    state.closed_audit_status
                } else {
                    state.audit_status
                }
                .unwrap_or(0) as i64,
                audit: if state.close_attempted {
                    state.closed_audit
                } else {
                    state.fault_audit
                },
            };
            state.failure_queued = true;
            Some(value)
        } else {
            None
        }
    };
    if let Some(value) = failure {
        return super::super::gpu_armed::queue_observation(
            libos_common::virtio::gpu_probe::observation::GpuObservationV3::Failure(value),
            abi::gpu_arm::Mode::NegativeFaultClose,
        );
    }
    let now = match fault_clock_ms() {
        Ok(n) => n,
        Err(error) => {
            if let Some(owner) = OWNER.lock().as_ref().cloned() {
                return Err(quarantine(&owner, error));
            }
            return Err(error);
        }
    };
    drive_registered_fault_with(&OWNER, now, &mut Native, fault_clock_ms, |value| {
        super::super::gpu_armed::queue_observation(
            libos_common::virtio::gpu_probe::observation::GpuObservationV3::FaultObserved(value),
            abi::gpu_arm::Mode::NegativeFaultClose,
        )
    })
}
pub(super) fn from_bound_ingress(ingress: super::super::GpuControlIngress) -> Result<u32, isize> {
    if ingress.control.operation == wire_control::FAULT_POLL {
        return register_fault_with(
            &OWNER,
            &ingress.control,
            ingress.sequence,
            ingress.trace,
            fault_clock_ms()?,
        );
    }
    run_with(
        &OWNER,
        &ingress.control,
        ingress.sequence,
        ingress.trace,
        &mut Native,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use libos_common::virtio::gpu_probe::ExecutionDataV3;
    const PID: u32 = 0x1701;
    fn cap(kind: u32, id: u32, rights: u32) -> CapToken {
        CapToken {
            res_id: (kind << 28) | id,
            rights,
            mac: id as u64 + 1,
        }
    }
    fn fixture() -> (Cell, ControlV1) {
        let data = ExecutionDataV3 {
            mode: abi::gpu_arm::Mode::CpuClose,
            pid: PID,
            endpoint: 24,
            endpoint_resource: 0xf0000002,
            endpoint_incarnation: 2,
            mmio_len: 16384,
            ram_iova: 0x40000000,
            ram_pages: 1024,
            common: 0,
            notify: 4096,
            notify_len: 4096,
            notify_multiplier: 4,
            isr: 8192,
            device: 12288,
            device_len: 16,
            spawn_trace: abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 1,
            spawn_seq: 10,
            image_digest: [3; 32],
            ram_mapping_generation: 9,
        };
        let ready = ReadyV1 {
            pid: PID,
            endpoint: 24,
            endpoint_resource: data.endpoint_resource,
            projection_generation: 7,
            endpoint_incarnation: 2,
            address_space_incarnation: 3,
            offered: 3 << 32,
            config_generation: 1,
            ram_mapping_generation: 9,
            notify_offsets: [0, 4],
            queue_iovas: [data.ram_iova, data.ram_iova + 8192],
        };
        let reply = |kind, id| {
            let mut r = wire::Reply::empty();
            r.kind = kind;
            r.capability = cap(15, id, wire::RIGHTS);
            r.endpoint = 24;
            r
        };
        let owner = Owner {
            phase: Phase::Configured,
            mode: abi::gpu_arm::Mode::CpuClose,
            pid: PID,
            target: cap(14, PID, abi::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1),
            root: reply(wire::KIND_ROOT, 1),
            endpoint: reply(wire::KIND_ENDPOINT, 2),
            domain: reply(wire::KIND_DOMAIN, 3),
            binding: reply(wire::KIND_BINDING, 4),
            windows: None,
            ram: Some(super::super::super::gpu_ram::View {
                target_pid: PID,
                cpu_base: RAM_BASE,
                iova: data.ram_iova,
                page_count: 1024,
                mapping_generation: 9,
            }),
            error: 0,
            data: Some(data),
            probe: None,
            retirement: None,
        };
        (
            Cell::new(Some(Arc::new(Mutex::new(owner)))),
            ControlV1 {
                operation: wire_control::PREPARE,
                spawn_seq: data.spawn_seq,
                spawn_trace: data.spawn_trace,
                image_digest: data.image_digest,
                ready,
            },
        )
    }
    struct Model<'a> {
        cell: &'a Cell,
        calls: alloc::vec::Vec<u32>,
        fail: u32,
        closed: bool,
        armed: bool,
    }
    impl Model<'_> {
        fn call(&mut self, op: u32) {
            let held = self.cell.try_lock().expect("global lock across effect");
            assert!(
                held.as_ref().unwrap().try_lock().is_some(),
                "owner lock across effect"
            );
            self.calls.push(op);
        }
    }
    impl Backend for Model<'_> {
        fn publish_isolation(
            &mut self,
            _: libos_common::virtio::gpu_probe::observation::IsolationClosed,
        ) -> isize {
            self.call(7005);
            0
        }

        fn prepare_guard_alias(&mut self, _: CapToken) -> Result<(), isize> {
            self.call(7003);
            Ok(())
        }
        fn compare_guard_after_close(
            &mut self,
            _: CapToken,
        ) -> Result<([u8; 32], [u8; 32]), isize> {
            assert!(self.closed, "comparison follows known CLOSE");
            self.call(7004);
            Ok(([1; 32], [1; 32]))
        }
        fn publish_armed(
            &mut self,
            _: libos_common::virtio::gpu_probe::ExecutionDataV3,
            _: u64,
            _: u64,
            observation: &kernel::Observation,
        ) -> isize {
            assert_eq!(observation.phase, kernel::ARMED);
            self.call(7002);
            0
        }

        fn publish_closed(&mut self, data: ExecutionDataV3, nonce: u64, projection: u64) -> isize {
            assert!(self.closed);
            assert_eq!(
                self.calls.last(),
                Some(if data.mode == abi::gpu_arm::Mode::NegativeFaultClose {
                    &7005
                } else {
                    &6403
                })
            );
            assert_eq!((data.pid, nonce, projection), (PID, 71, 7));
            self.call(7001);
            if self.fail == 11 { -abi::errno::EIO } else { 0 }
        }
        fn allocate(&mut self) -> isize {
            self.call(636);
            if self.fail == 1 {
                -abi::errno::EIO
            } else {
                0x20000
            }
        }
        fn claim(&mut self, resource: u32, rights: u32, receipt: &mut ClaimReceiptV1) -> isize {
            self.call(502);
            *receipt = ClaimReceiptV1::new(
                cap(0, resource, rights),
                ClaimDispositionV1::AlreadyOwnedByCaller,
            );
            if self.fail == 2 { -abi::errno::EIO } else { 0 }
        }
        fn mutate(&mut self, r: &kernel::Request) -> isize {
            assert!(r.canonical());
            assert!(matches!(
                r.operation,
                kernel::PREPARE | kernel::ARM | kernel::CLOSE
            ));
            self.call(6400 + r.operation);
            if r.operation == kernel::ARM {
                self.armed = true;
            }
            if r.operation == kernel::CLOSE {
                assert_eq!(r.expected_nonce, 71);
                self.closed = true;
            }
            if self.fail == 3 || self.fail == 8 {
                -abi::errno::EIO
            } else {
                0
            }
        }
        fn audit(&mut self, r: &kernel::Request, out: &mut kernel::FaultAuditV2) -> isize {
            self.call(6405);
            assert_eq!(r.operation, kernel::AUDIT);
            let slot = self.cell.lock();
            let held = slot.as_ref().unwrap().lock();
            let state = held.probe.as_ref().unwrap();
            let actual = state.fault_observation.unwrap_or(state.observation);
            *out = kernel::FaultAuditV2 {
                version: kernel::VERSION,
                size: 2432,
                flags: 7,
                nonce: r.expected_nonce,
                backend: actual.backend_incarnation,
                endpoint: actual.endpoint,
                target_pid: PID,
                window_state: if self.closed {
                    kernel::WINDOW_CLOSED_SEALED
                } else {
                    kernel::WINDOW_PREFIX_COMPLETE
                },
                observed_present: 1,
                observed_ordinal: 2,
                count: 2,
                last_used: 2,
                capacity: 32,
                first_ordinal: 1,
                expected_count: r.expected_faults,
                prefix_count: 2,
                ..kernel::FaultAuditV2::default()
            };
            for (i, record) in out.records.iter_mut().take(2).enumerate() {
                *record = kernel::FaultAuditRecordV1 {
                    backend: actual.backend_incarnation,
                    ordinal: i as u16 + 1,
                    head: i as u16 + 7,
                    raw: actual.raw_fault,
                    digest: actual.fault_digest,
                    ..kernel::FaultAuditRecordV1::default()
                };
            }
            if self.closed && self.fail == 23 {
                out.records[0].head = 6;
            }
            if self.fail == 22 { -abi::errno::EIO } else { 0 }
        }
        fn observe(&mut self, r: &kernel::Request, o: &mut kernel::Observation) -> isize {
            self.call(6403);
            assert_eq!(r.operation, kernel::OBSERVE);
            if self.closed {
                let slot = self.cell.lock();
                let held = slot.as_ref().unwrap().lock();
                *o = held.probe.as_ref().unwrap().observation;
                o.phase = kernel::CLOSED;
                o.window_state = kernel::WINDOW_CLOSED_SEALED;
            } else {
                *o = kernel::Observation {
                    version: kernel::VERSION,
                    size: 176,
                    flags: 7,
                    phase: if self.armed && self.fail != 20 {
                        kernel::ARMED
                    } else {
                        kernel::FENCED
                    },
                    window_state: kernel::WINDOW_EMPTY,
                    target_pid: PID,
                    nonce: if self.fail == 7 { 72 } else { 71 },
                    backend_incarnation: 6,
                    endpoint: 24,
                    projection_generation: if self.fail == 5 { 8 } else { 7 },
                    guard_iova: 0x20000000,
                    first_ordinal: 1,
                    expected_count: r.expected_faults,
                    expected_terminal_ordinal: r.expected_faults,
                    ..kernel::Observation::default()
                };
                if self.fail == 6 {
                    o.window_state = kernel::WINDOW_PREFIX_COMPLETE;
                }
                if matches!(self.fail, 21 | 22) {
                    o.window_state = kernel::WINDOW_PREFIX_COMPLETE;
                    o.prefix_count = 2;
                    o.last_record_present = 1;
                    o.actual_ordinal = 2;
                    o.actual_head = 8;
                    o.fault_reason = 2;
                    o.fault_flags = 1 << 8;
                    o.address_valid = 1;
                    o.actual_address = o.guard_iova;
                    o.raw_fault[0] = 2;
                    o.raw_fault[4..8].copy_from_slice(&o.fault_flags.to_le_bytes());
                    o.raw_fault[8..12].copy_from_slice(&o.endpoint.to_le_bytes());
                    o.raw_fault[16..24].copy_from_slice(&o.actual_address.to_le_bytes());
                    use sha2::{Digest, Sha256};
                    o.fault_digest = Sha256::digest(o.raw_fault).into();
                }
            }
            if self.fail == 9 {
                o.phase = kernel::FENCED;
            }
            if self.fail == 10 {
                o.raw_fault[0] = 2;
            }
            if self.fail == 4 { -abi::errno::EIO } else { 0 }
        }
    }
    #[test]
    fn close_unknown_consumes_attempt_but_arm_unknown_allows_one_owned_close() {
        for failed_close in [8, 11] {
            let (cell, c) = fixture();
            let mut io = Model {
                cell: &cell,
                calls: alloc::vec::Vec::new(),
                fail: 0,
                closed: false,
                armed: false,
            };
            run_with(&cell, &c, 11, (1 << 63) | 99, &mut io).unwrap();
            io.fail = failed_close;
            let close = ControlV1 {
                operation: wire_control::CLOSE,
                ..c
            };
            assert!(run_with(&cell, &close, 12, (1 << 63) | 100, &mut io).is_err());
            let before = io.calls.len();
            io.fail = 0;
            assert!(run_with(&cell, &close, 13, (1 << 63) | 101, &mut io).is_err());
            assert_eq!(
                before,
                io.calls.len(),
                "unknown CLOSE must not mutate again"
            );
        }
        let (cell, c) = fixture();
        {
            let slot = cell.lock();
            let mut owner = slot.as_ref().unwrap().lock();
            owner.mode = abi::gpu_arm::Mode::ArmClose;
            owner.data.as_mut().unwrap().mode = owner.mode;
        }
        let mut io = Model {
            cell: &cell,
            calls: alloc::vec::Vec::new(),
            fail: 0,
            closed: false,
            armed: false,
        };
        run_with(&cell, &c, 11, (1 << 63) | 99, &mut io).unwrap();
        io.fail = 3;
        assert!(
            run_with(
                &cell,
                &ControlV1 {
                    operation: wire_control::ARM,
                    ..c
                },
                12,
                (1 << 63) | 100,
                &mut io
            )
            .is_err()
        );
        io.fail = 0;
        run_with(
            &cell,
            &ControlV1 {
                operation: wire_control::CLOSE,
                ..c
            },
            13,
            (1 << 63) | 101,
            &mut io,
        )
        .unwrap();
    }

    #[test]
    fn arm_close_uses_actual_job_mode_nonce_and_observe_once_before_notification() {
        for fail in [0, 3, 20] {
            let (cell, c) = fixture();
            {
                let slot = cell.lock();
                let mut owner = slot.as_ref().unwrap().lock();
                owner.mode = abi::gpu_arm::Mode::ArmClose;
                owner.data.as_mut().unwrap().mode = owner.mode;
            }
            let mut io = Model {
                cell: &cell,
                calls: alloc::vec::Vec::new(),
                fail: 0,
                closed: false,
                armed: false,
            };
            run_with(&cell, &c, 11, (1 << 63) | 99, &mut io).unwrap();
            io.fail = fail;
            let arm = ControlV1 {
                operation: wire_control::ARM,
                ..c
            };
            let result = run_with(&cell, &arm, 12, (1 << 63) | 100, &mut io);
            assert_eq!(result.is_ok(), fail == 0);
            let before = io.calls.len();
            assert!(run_with(&cell, &arm, 13, (1 << 63) | 101, &mut io).is_err());
            assert_eq!(
                io.calls.len(),
                before,
                "ARM never replays after success/unknown/invalid observation"
            );
            if fail == 0 {
                assert_eq!(&io.calls[4..], &[6402, 6403, 7002]);
                let close = ControlV1 {
                    operation: wire_control::CLOSE,
                    ..c
                };
                run_with(&cell, &close, 14, (1 << 63) | 102, &mut io).unwrap();
                assert!(
                    closed_guard(cell.lock().as_ref().unwrap().lock().probe.as_ref().unwrap())
                        .is_some()
                );
            }
        }
        let (cell, c) = fixture();
        let mut io = Model {
            cell: &cell,
            calls: alloc::vec::Vec::new(),
            fail: 0,
            closed: false,
            armed: false,
        };
        run_with(&cell, &c, 11, (1 << 63) | 99, &mut io).unwrap();
        let before = io.calls.len();
        assert!(
            run_with(
                &cell,
                &ControlV1 {
                    operation: wire_control::ARM,
                    ..c
                },
                12,
                (1 << 63) | 100,
                &mut io
            )
            .is_err()
        );
        assert_eq!(io.calls.len(), before, "CPU mode cannot perform ARM");
    }
    #[test]
    fn dedicated_fault_poll_uses_only_observe_and_never_rearms_or_replays_observed_fault() {
        use super::super::super::gpu_fault::FaultPoll;
        let (cell, c) = fixture();
        {
            let slot = cell.lock();
            let mut held = slot.as_ref().unwrap().lock();
            held.mode = abi::gpu_arm::Mode::NegativeFaultClose;
            held.data.as_mut().unwrap().mode = held.mode;
        }
        let mut io = Model {
            cell: &cell,
            calls: alloc::vec::Vec::new(),
            fail: 0,
            closed: false,
            armed: false,
        };
        run_with(&cell, &c, 11, (1 << 63) | 99, &mut io).unwrap();
        run_with(
            &cell,
            &ControlV1 {
                operation: wire_control::ARM,
                ..c
            },
            12,
            (1 << 63) | 100,
            &mut io,
        )
        .unwrap();
        let before = io.calls.len();
        for _ in 0..3 {
            assert_eq!(fault_poll_with(&cell, PID, &mut io), Ok(FaultPoll::Pending));
        }
        assert_eq!(&io.calls[before..], &[6403, 6403, 6403]);
        let registration = ControlV1 {
            operation: wire_control::FAULT_POLL,
            ..c
        };
        register_fault_with(&cell, &registration, 13, (1 << 63) | 102, 1000).unwrap();
        assert!(register_fault_with(&cell, &registration, 14, (1 << 63) | 103, 2000).is_err());
        io.fail = 21;
        let mut publications = 0;
        drive_registered_fault_with(
            &cell,
            1001,
            &mut io,
            || Ok(1001),
            |value| {
                assert!(value.canonical());
                publications += 1;
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(publications, 1);
        drive_registered_fault_with(
            &cell,
            1002,
            &mut io,
            || Ok(1002),
            |_| panic!("observed publication replay"),
        )
        .unwrap();
        let before = io.calls.len();
        assert!(fault_poll_with(&cell, PID, &mut io).is_err());
        assert_eq!(io.calls.len(), before);
        run_with(
            &cell,
            &ControlV1 {
                operation: wire_control::CLOSE,
                ..c
            },
            14,
            (1 << 63) | 104,
            &mut io,
        )
        .unwrap();
        let close = io.calls.iter().position(|n| *n == 6404).unwrap();
        let compare = io.calls.iter().position(|n| *n == 7004).unwrap();
        let audits: alloc::vec::Vec<_> = io
            .calls
            .iter()
            .enumerate()
            .filter_map(|(i, n)| (*n == 6405).then_some(i))
            .collect();
        assert_eq!(audits.len(), 2);
        assert!(
            audits[0] < close && close < audits[1] && audits[1] < compare,
            "full prefix -> known CLOSE -> sealed audit -> actual guard comparison"
        );
        assert!(
            close < compare,
            "guard comparison follows known hardware close"
        );
        let slot = cell.lock();
        let held = slot.as_ref().unwrap().lock();
        assert_eq!(
            held.probe.as_ref().unwrap().guard_digests,
            Some(([1; 32], [1; 32]))
        );
    }

    #[test]
    fn audit_failure_and_changed_closed_prefix_never_compare_guard_or_replay() {
        for failure in [22, 23] {
            let (cell, c) = fixture();
            {
                let slot = cell.lock();
                let mut owner = slot.as_ref().unwrap().lock();
                owner.mode = abi::gpu_arm::Mode::NegativeFaultClose;
                owner.data.as_mut().unwrap().mode = owner.mode;
            }
            let mut io = Model {
                cell: &cell,
                calls: alloc::vec::Vec::new(),
                fail: 0,
                closed: false,
                armed: false,
            };
            run_with(&cell, &c, 11, (1 << 63) | 99, &mut io).unwrap();
            run_with(
                &cell,
                &ControlV1 {
                    operation: wire_control::ARM,
                    ..c
                },
                12,
                (1 << 63) | 100,
                &mut io,
            )
            .unwrap();
            register_fault_with(
                &cell,
                &ControlV1 {
                    operation: wire_control::FAULT_POLL,
                    ..c
                },
                13,
                (1 << 63) | 102,
                1000,
            )
            .unwrap();
            io.fail = if failure == 22 { 22 } else { 21 };
            let poll = drive_registered_fault_with(&cell, 1001, &mut io, || Ok(1001), |_| Ok(()));
            if failure == 22 {
                assert!(poll.is_err());
            } else {
                poll.unwrap();
                io.fail = 23;
                let close = ControlV1 {
                    operation: wire_control::CLOSE,
                    ..c
                };
                assert!(run_with(&cell, &close, 14, (1 << 63) | 104, &mut io).is_err());
                let before = io.calls.len();
                assert!(run_with(&cell, &close, 15, (1 << 63) | 105, &mut io).is_err());
                assert_eq!(io.calls.len(), before);
            }
            assert!(
                !io.calls.contains(&7004),
                "failed audit cannot reach guard comparison"
            );
            assert!(
                !io.calls.contains(&7005),
                "failed audit cannot publish isolation"
            );
        }
    }

    #[test]
    fn failure_audit_is_one_retained_read_outside_owner_lock_and_keeps_original_cause() {
        let (cell, c) = fixture();
        {
            let slot = cell.lock();
            let mut owner = slot.as_ref().unwrap().lock();
            owner.mode = abi::gpu_arm::Mode::NegativeFaultClose;
            owner.data.as_mut().unwrap().mode = owner.mode;
        }
        let mut io = Model {
            cell: &cell,
            calls: alloc::vec::Vec::new(),
            fail: 0,
            closed: false,
            armed: false,
        };
        run_with(&cell, &c, 11, (1 << 63) | 99, &mut io).unwrap();
        run_with(
            &cell,
            &ControlV1 {
                operation: wire_control::ARM,
                ..c
            },
            12,
            (1 << 63) | 100,
            &mut io,
        )
        .unwrap();
        register_fault_with(
            &cell,
            &ControlV1 {
                operation: wire_control::FAULT_POLL,
                ..c
            },
            13,
            (1 << 63) | 102,
            1000,
        )
        .unwrap();
        io.fail = 4;
        assert!(
            drive_registered_fault_with(&cell, 1001, &mut io, || Ok(1001), |_| panic!()).is_err()
        );
        let mut calls = 0;
        audit_failure_with(&cell, |request, _| {
            calls += 1;
            assert_eq!(request.operation, kernel::AUDIT);
            assert_ne!(request.expected_nonce, 0);
            let slot = cell.try_lock().expect("cell released");
            let owner = slot.as_ref().unwrap().try_lock().expect("owner released");
            assert_eq!(owner.probe.as_ref().unwrap().stage, Stage::Retained);
            -abi::errno::ETIMEDOUT
        })
        .unwrap();
        audit_failure_with(&cell, |_, _| panic!("audit replay")).unwrap();
        assert_eq!(calls, 1);
        let slot = cell.lock();
        let owner = slot.as_ref().unwrap().lock();
        let state = owner.probe.as_ref().unwrap();
        assert_eq!(state.first_fault_failure.unwrap().status, -abi::errno::EIO);
        assert_eq!(state.audit_status, Some(-abi::errno::ETIMEDOUT));
        assert!(state.fault_audit.is_none());
    }
    #[test]
    fn registered_prefix_failure_does_not_relabel_old_arm_observation_as_fault_call() {
        let (cell, c) = fixture();
        {
            let slot = cell.lock();
            let mut held = slot.as_ref().unwrap().lock();
            held.mode = abi::gpu_arm::Mode::NegativeFaultClose;
            held.data.as_mut().unwrap().mode = held.mode;
        }
        let mut io = Model {
            cell: &cell,
            calls: alloc::vec::Vec::new(),
            fail: 0,
            closed: false,
            armed: false,
        };
        run_with(&cell, &c, 11, (1 << 63) | 99, &mut io).unwrap();
        run_with(
            &cell,
            &ControlV1 {
                operation: wire_control::ARM,
                ..c
            },
            12,
            (1 << 63) | 100,
            &mut io,
        )
        .unwrap();
        register_fault_with(
            &cell,
            &ControlV1 {
                operation: wire_control::FAULT_POLL,
                ..c
            },
            13,
            (1 << 63) | 102,
            1000,
        )
        .unwrap();
        let before = io.calls.len();
        assert!(
            drive_registered_fault_with(
                &cell,
                2000,
                &mut io,
                || panic!("noafterclockbeforecall"),
                |_| panic!("nopublish")
            )
            .is_err()
        );
        assert_eq!(io.calls.len(), before);
        let slot = cell.lock();
        let held = slot.as_ref().unwrap().lock();
        let failure = held.probe.as_ref().unwrap().first_fault_failure.unwrap();
        assert!(!failure.observe_called);
        assert_eq!(failure.observe_status, None);
        assert_eq!(failure.polls, 0);
    }
    #[test]
    fn registered_fault_post_observe_clock_rejects_late_or_backward_before_publication() {
        for fault in 0..3 {
            let (cell, c) = fixture();
            {
                let slot = cell.lock();
                let mut held = slot.as_ref().unwrap().lock();
                held.mode = abi::gpu_arm::Mode::NegativeFaultClose;
                held.data.as_mut().unwrap().mode = held.mode;
            }
            let mut io = Model {
                cell: &cell,
                calls: alloc::vec::Vec::new(),
                fail: 0,
                closed: false,
                armed: false,
            };
            run_with(&cell, &c, 11, (1 << 63) | 99, &mut io).unwrap();
            run_with(
                &cell,
                &ControlV1 {
                    operation: wire_control::ARM,
                    ..c
                },
                12,
                (1 << 63) | 100,
                &mut io,
            )
            .unwrap();
            register_fault_with(
                &cell,
                &ControlV1 {
                    operation: wire_control::FAULT_POLL,
                    ..c
                },
                13,
                (1 << 63) | 102,
                1000,
            )
            .unwrap();
            io.fail = 21;
            let clock = || match fault {
                0 => Ok(2000),
                1 => Ok(999),
                _ => Err(-abi::errno::EIO),
            };
            assert!(
                drive_registered_fault_with(&cell, 1001, &mut io, clock, |_| panic!(
                    "invalidclockmustnotpublish"
                ))
                .is_err()
            );
            assert_eq!(cell.lock().as_ref().unwrap().lock().phase, Phase::Retained);
            let before = io.calls.len();
            assert!(
                drive_registered_fault_with(
                    &cell,
                    1002,
                    &mut io,
                    || Ok(1002),
                    |_| panic!("retainedmustnotpublish")
                )
                .is_err()
            );
            assert_eq!(io.calls.len(), before);
        }
    }
    #[test]
    fn guard_prepare_observe_known_close_uses_only_held_caps_and_kernel_nonce() {
        let (cell, c) = fixture();
        let mut io = Model {
            cell: &cell,
            calls: alloc::vec::Vec::new(),
            fail: 0,
            closed: false,
            armed: false,
        };
        assert_eq!(run_with(&cell, &c, 11, (1 << 63) | 99, &mut io), Ok(PID));
        assert_eq!(io.calls, [636, 502, 6401, 6403]);
        assert_eq!(
            cell.lock()
                .as_ref()
                .unwrap()
                .lock()
                .probe
                .as_ref()
                .unwrap()
                .nonce,
            71
        );
        let before = io.calls.len();
        assert!(run_with(&cell, &c, 12, (1 << 63) | 99, &mut io).is_err());
        assert_eq!(io.calls.len(), before);
        let observe = ControlV1 {
            operation: wire_control::OBSERVE,
            ..c
        };
        assert_eq!(
            run_with(&cell, &observe, 12, (1 << 63) | 99, &mut io),
            Ok(PID)
        );
        let close = ControlV1 {
            operation: wire_control::CLOSE,
            ..c
        };
        assert_eq!(
            run_with(&cell, &close, 13, (1 << 63) | 99, &mut io),
            Ok(PID)
        );
        assert_eq!(
            cell.lock()
                .as_ref()
                .unwrap()
                .lock()
                .probe
                .as_ref()
                .unwrap()
                .stage,
            Stage::Closed
        );
        let before = io.calls.len();
        assert!(run_with(&cell, &close, 14, (1 << 63) | 99, &mut io).is_err());
        assert_eq!(io.calls.len(), before);
        assert_eq!(
            run_with(&cell, &observe, 15, (1 << 63) | 99, &mut io),
            Ok(PID)
        );
    }
    #[test]
    fn every_partial_result_retains_outputs_and_forbids_effect_replay() {
        for fail in 1..=11 {
            let (cell, c) = fixture();
            let mut io = Model {
                cell: &cell,
                calls: alloc::vec::Vec::new(),
                fail: if fail >= 7 { 0 } else { fail },
                closed: false,
                armed: false,
            };
            if fail >= 7 {
                run_with(&cell, &c, 11, (1 << 63) | 99, &mut io).unwrap();
                io.fail = fail;
                let op = if fail == 7 {
                    wire_control::OBSERVE
                } else {
                    wire_control::CLOSE
                };
                assert!(
                    run_with(
                        &cell,
                        &ControlV1 { operation: op, ..c },
                        12,
                        (1 << 63) | 99,
                        &mut io
                    )
                    .is_err()
                );
            } else {
                assert!(run_with(&cell, &c, 11, (1 << 63) | 99, &mut io).is_err());
            }
            {
                let slot = cell.lock();
                let held = slot.as_ref().unwrap().lock();
                assert_eq!(held.phase, Phase::Retained);
                assert_eq!(held.probe.as_ref().unwrap().stage, Stage::Retained);
                if fail >= 2 {
                    assert!(held.probe.as_ref().unwrap().claim.capability != CapToken::default());
                }
            }
            let before = io.calls.len();
            assert!(run_with(&cell, &c, 20, (1 << 63) | 99, &mut io).is_err());
            assert_eq!(before, io.calls.len());
        }
    }
    #[test]
    fn wrong_job_and_stale_transport_cannot_allocate_or_mutate() {
        let (cell, c) = fixture();
        let mut io = Model {
            cell: &cell,
            calls: alloc::vec::Vec::new(),
            fail: 0,
            closed: false,
            armed: false,
        };
        for wrong in [
            ControlV1 {
                image_digest: [4; 32],
                ..c
            },
            ControlV1 { spawn_seq: 9, ..c },
            ControlV1 {
                ready: ReadyV1 {
                    ram_mapping_generation: 10,
                    ..c.ready
                },
                ..c
            },
            ControlV1 {
                ready: ReadyV1 {
                    pid: PID + 1,
                    ..c.ready
                },
                ..c
            },
            ControlV1 { operation: 4, ..c },
        ] {
            assert!(run_with(&cell, &wrong, 11, (1 << 63) | 99, &mut io).is_err());
        }
        assert!(run_with(&cell, &c, 10, (1 << 63) | 99, &mut io).is_err());
        assert!(io.calls.is_empty());
        run_with(&cell, &c, 11, (1 << 63) | 99, &mut io).unwrap();
        let before = io.calls.len();
        assert!(
            run_with(
                &cell,
                &ControlV1 {
                    operation: wire_control::OBSERVE,
                    ..c
                },
                11,
                (1 << 63) | 99,
                &mut io
            )
            .is_err()
        );
        assert_eq!(before, io.calls.len());
    }
}
