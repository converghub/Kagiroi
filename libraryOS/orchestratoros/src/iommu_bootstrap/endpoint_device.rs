//! Real receiver/guard caller. Data never becomes BME or activation authority.
use abi::{
    capability::{CapToken, ClaimDispositionV1, ClaimReceiptV1},
    iommu_activation as a, iommu_control as wire,
};
use alloc::{boxed::Box, sync::Arc, vec::Vec};
use spin::Mutex;

use super::{
    endpoint_class::{FULL_COHORT, INPUT},
    endpoint_cpu_mapping::Request as CpuMappingRequest,
};
const BASE: u64 = 0x0000_0003_6100_0000;
const STRIDE: u64 = 0x10000;
const MAX_DEVICES: usize = FULL_COHORT;
pub(super) struct Receiver {
    pid: u32,
    root: CapToken,
    actual: Option<Arc<ioos::proc::ProcCap>>,
}
impl Receiver {
    pub(super) fn pid(&self) -> u32 {
        self.pid
    }
    pub(super) fn from_proc(proc: Arc<ioos::proc::ProcCap>) -> Result<Self, Error> {
        let target = proc
            .bind_exact_mapping_target(proc.pid())
            .map_err(|_| Error::InvalidScope)?;
        target.revalidate_exact().map_err(|_| Error::InvalidScope)?;
        Ok(Self {
            pid: target.pid(),
            root: *target.root_authority(),
            actual: Some(proc),
        })
    }
    fn revalidate(&self) -> bool {
        if let Some(proc) = &self.actual {
            return proc
                .bind_exact_mapping_target(self.pid)
                .is_ok_and(|target| {
                    target.revalidate_exact().is_ok() && *target.root_authority() == self.root
                });
        }
        cfg!(test)
    }
}
#[derive(Clone, Copy)]
pub(super) struct Scope<const N: usize = { INPUT.count }> {
    pub pid: u32,
    pub root: CapToken,
    pub nonce: u64,
    pub incarnation: u64,
    pub bindings: [CapToken; N],
    pub endpoints: [wire::Reply; N],
    pub mappings: [a::MappingReply; N],
    pub queue_caps: [[CapToken; 4]; N],
    pub queue_cpu_bases: [u64; N],
    pub cohort_indices: [usize; N],
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    InvalidScope,
    Replay,
    Unknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    Preparing,
    GuardsReady,
    Fenced,
    WindowPreparing,
    WindowReady,
    Arming,
    Armed,
    Stopping,
    Stopped,
    Cancelling,
    Retired,
    Unknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Step {
    Allocate(usize),
    Claim(usize),
    Project(usize),
    Initialize(usize),
    Cache(usize),
    ProtectQueues(usize),
    ProtectGuard(usize),
    Prepare(usize),
    ObservePrepared(usize),
    Cancel(usize),
    ObserveCancelled(usize),
    PositiveWindow(usize),
    ObserveWindow(usize),
    Arm(usize),
    ObserveArmed(usize),
    Stop(usize),
    ObserveStopped(usize),
    #[cfg(test)]
    Audit(usize),
    UnprojectGuard(usize),
    Revoke(usize),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Snapshot {
    pub phase: Option<Phase>,
    pub pending: Option<Step>,
    pub calls: usize,
    pub receiver_pid: Option<u32>,
    pub guards: usize,
    pub fenced: usize,
    pub cancelled: usize,
}
pub(super) trait Io {
    fn allocate(&mut self) -> isize;
    fn claim(&mut self, resource: u32, output: &mut ClaimReceiptV1) -> isize;
    fn project(&mut self, cap: &CapToken, address: u64) -> isize;
    fn initialize(&mut self, address: u64, nonce: u64, slot: usize) -> isize;
    fn cache(&mut self, cap: &CapToken, address: u64) -> isize;
    fn cpu_mapping(
        &mut self,
        request: &CpuMappingRequest,
        output: &mut abi::maptx::MapTxResultV1,
    ) -> isize;
    fn device(
        &mut self,
        request: &a::DeviceRequest,
        output: Option<&mut [u8; a::DeviceObservation::WIRE_BYTES]>,
    ) -> isize;
    fn audit(
        &mut self,
        request: &a::DeviceRequest,
        output: &mut [u8; a::DeniedAudit::WIRE_BYTES],
    ) -> isize;
    fn revoke(&mut self, cap: &CapToken) -> isize;
}
struct AuditCall {
    request: a::DeviceRequest,
    status: Option<isize>,
    digest: Option<abi::proof::Digest256>,
}
struct State<const N: usize> {
    phase: Phase,
    pending: Option<Step>,
    calls: usize,
    status: [Option<isize>; 20 * MAX_DEVICES],
    allocated: [Option<isize>; N],
    guards: [Option<CapToken>; N],
    requests: [Option<a::DeviceRequest>; 10 * MAX_DEVICES],
    fenced: [Option<a::DeviceObservation>; N],
    cancelled: [Option<a::DeviceObservation>; N],
    window: Option<usize>,
    window_modes: [Option<bool>; N],
    stopped: [bool; N],
    audit_calls: Vec<AuditCall>,
    audit_pending: bool,
    latest_audit: Option<a::DeniedAudit>,
    cpu_requests: [Option<CpuMappingRequest>; 3 * MAX_DEVICES],
}
struct Owner<const N: usize> {
    scope: Scope<N>,
    receiver: Receiver,
    state: Mutex<State<N>>,
    claims: [Mutex<ClaimReceiptV1>; N],
    cpu_outputs: [Mutex<abi::maptx::MapTxResultV1>; 3 * MAX_DEVICES],
    outputs: [Mutex<[u8; a::DeviceObservation::WIRE_BYTES]>; 5 * MAX_DEVICES],
    audit_output: Mutex<Box<[u8; a::DeniedAudit::WIRE_BYTES]>>,
}
pub(super) struct Manager<const N: usize = { INPUT.count }> {
    owner: Mutex<Option<Arc<Owner<N>>>>,
}
impl<const N: usize> Manager<N> {
    pub(super) const fn new() -> Self {
        Self {
            owner: Mutex::new(None),
        }
    }
    pub(super) fn snapshot(&self) -> Snapshot {
        let held = self.owner.lock();
        let Some(o) = held.as_ref() else {
            return Snapshot {
                phase: None,
                pending: None,
                calls: 0,
                receiver_pid: None,
                guards: 0,
                fenced: 0,
                cancelled: 0,
            };
        };
        let s = o.state.lock();
        Snapshot {
            phase: Some(s.phase),
            pending: s.pending,
            calls: s.calls,
            receiver_pid: Some(o.receiver.pid),
            guards: s.guards.iter().flatten().count(),
            fenced: s.fenced.iter().flatten().count(),
            cancelled: s.cancelled.iter().flatten().count(),
        }
    }
    /// Match observed bytes to the actual retained Kernel device observation.
    /// This compares data and cannot grant activation or fabricate a receipt.
    pub(super) fn matches_dma(&self, data: &super::endpoint_queue::StatusDmaObservation) -> bool {
        let Some(scope) = self.armed_observation() else {
            return false;
        };
        data.nonce == scope.nonce
            && data.backend_incarnation == scope.backend_incarnation
            && data.endpoint == scope.endpoint
            && data.endpoint_resource == scope.endpoint_resource
            && data.endpoint_generation == scope.endpoint_generation
            && data.mapping_generation == scope.mapping_generation
            && data.address_incarnation == scope.target_address_incarnation
            && data.used_before == 1
            && data.used_after == 1
            && data.used_id == 0
            && data.used_length == 8
            && !data.raw_digest.is_zero()
    }
    pub(super) fn armed_observation(&self) -> Option<a::DeviceObservation> {
        let held = self.owner.lock();
        let owner = held.as_ref()?;
        let state = owner.state.lock();
        if state.phase != Phase::Armed || state.pending.is_some() {
            return None;
        }
        state.fenced[state.window?].map(|observation| a::DeviceObservation {
            phase: a::DEVICE_ARMED,
            ..observation
        })
    }
    pub(super) fn graphics_failure(
        &self,
        stage: u8,
    ) -> libos_common::input_bootstrap_export::GraphicsPositiveFailureV1 {
        use libos_common::input_bootstrap_export::GraphicsPositiveFailureV1 as Failure;
        let empty = |calls| Failure {
            stage,
            origin: 1,
            result_kind: 3,
            operation: 0,
            attempt: 0,
            status: None,
            calls,
        };
        let held = self.owner.lock();
        let Some(owner) = held.as_ref() else {
            return empty(0);
        };
        let state = owner.state.lock();
        // These are the exact journal cells written by positive_window,
        // positive_effect and device. Do not use an earlier successful status.
        let (operation, index) = match state.pending {
            Some(Step::PositiveWindow(slot)) => {
                (a::DEVICE_POSITIVE_WINDOW, 12 * Owner::<N>::WIDTH + slot * 8)
            }
            Some(Step::ObserveWindow(slot)) => {
                (a::DEVICE_OBSERVE, 12 * Owner::<N>::WIDTH + 1 + slot * 8)
            }
            Some(Step::Arm(slot)) => (
                a::DEVICE_ARM_POSITIVE,
                12 * Owner::<N>::WIDTH + 2 + slot * 8,
            ),
            Some(Step::ObserveArmed(slot)) => {
                (a::DEVICE_OBSERVE, 12 * Owner::<N>::WIDTH + 3 + slot * 8)
            }
            Some(Step::Stop(slot)) => (
                a::DEVICE_STOP_POSITIVE,
                12 * Owner::<N>::WIDTH + 4 + slot * 8,
            ),
            Some(Step::ObserveStopped(slot)) => {
                (a::DEVICE_OBSERVE, 12 * Owner::<N>::WIDTH + 5 + slot * 8)
            }
            Some(Step::Cancel(slot)) => (
                a::DEVICE_CANCEL,
                9 * Owner::<N>::WIDTH + (Owner::<N>::WIDTH - 1 - slot) * 3,
            ),
            Some(Step::ObserveCancelled(slot)) => (
                a::DEVICE_OBSERVE,
                9 * Owner::<N>::WIDTH + (Owner::<N>::WIDTH - 1 - slot) * 3 + 1,
            ),
            _ => return empty(state.calls as u32),
        };
        let status = state.status[index].map(|status| status as i64);
        Failure {
            stage,
            origin: 1,
            result_kind: match status {
                None => 3,
                Some(0) => 2,
                Some(_) => 1,
            },
            operation: operation as u16,
            attempt: state.calls as u16,
            status,
            calls: state.calls as u32,
        }
    }
    pub(super) fn can_retire(&self) -> bool {
        self.owner
            .lock()
            .as_ref()
            .is_none_or(|o| o.state.lock().phase == Phase::Retired)
    }
    pub(super) fn blocks_receiver(&self, pid: u32) -> bool {
        self.owner
            .lock()
            .as_ref()
            .is_some_and(|o| o.receiver.pid == pid && o.state.lock().phase != Phase::Retired)
    }
    pub(super) fn reserve_with(
        &self,
        scope: Scope<N>,
        receiver: Receiver,
        io: &mut impl Io,
    ) -> Result<(), Error> {
        if N == 0
            || N > MAX_DEVICES
            || !abi::proc::exact_pid_identity_is_valid_v1(scope.pid)
            || scope.pid == receiver.pid
            || !receiver.revalidate()
            || scope.nonce == 0
            || scope.incarnation == 0
            || !wire::dma_binding_selector_v2_canonical(scope.root)
            || scope
                .cohort_indices
                .iter()
                .enumerate()
                .any(|(i, slot)| *slot >= MAX_DEVICES || scope.cohort_indices[..i].contains(slot))
        {
            return Err(Error::InvalidScope);
        }
        for i in 0..N {
            let e = scope.endpoints[i];
            let m = scope.mappings[i];
            let selectors = [scope.root, scope.bindings[i], e.capability, m.mapping];
            if !e.canonical()
                || e.kind != wire::KIND_ENDPOINT
                || e.endpoint_generation == 0
                || e.backend_incarnation != scope.incarnation
                || !wire::dma_binding_selector_v2_canonical(e.capability)
                || !wire::dma_binding_selector_v2_canonical(scope.bindings[i])
                || a::MappingReply::decode(&m.encode()) != Some(m)
                || m.operation != a::MAP
                || m.nonce != scope.nonce
                || m.backend_incarnation != scope.incarnation
                || m.page_count != 4
                || !abi::endpoint_mmio::canonical_virtual_range(scope.queue_cpu_bases[i], 4 * 4096)
                || scope.queue_cpu_bases[i] % 4096 != 0
                || scope.queue_cpu_bases[..i].contains(&scope.queue_cpu_bases[i])
                || scope.endpoints[..i]
                    .iter()
                    .any(|old| old.endpoint == e.endpoint)
                || scope.queue_caps[i]
                    .iter()
                    .any(|c| c.res_id == 0 || c.res_id >> 28 != 0 || c.mac == 0)
                || selectors
                    .iter()
                    .enumerate()
                    .any(|(index, c)| selectors[..index].iter().any(|old| old.res_id == c.res_id))
                || scope.bindings[..i].contains(&scope.bindings[i])
                || scope.mappings[..i]
                    .iter()
                    .any(|old| old.mapping == m.mapping)
            {
                return Err(Error::InvalidScope);
            }
        }
        let owner = {
            let mut held = self.owner.lock();
            if held.is_some() {
                return Err(Error::Replay);
            }
            let mut audit_calls = Vec::new();
            audit_calls
                .try_reserve_exact(512)
                .map_err(|_| Error::InvalidScope)?;
            let o = Arc::new(Owner {
                scope,
                receiver,
                state: Mutex::new(State {
                    phase: Phase::Preparing,
                    pending: None,
                    calls: 0,
                    status: [None; 20 * MAX_DEVICES],
                    allocated: [None; N],
                    guards: [None; N],
                    requests: [None; 10 * MAX_DEVICES],
                    fenced: [None; N],
                    cancelled: [None; N],
                    window: None,
                    window_modes: [None; N],
                    stopped: [false; N],
                    audit_calls,
                    audit_pending: false,
                    latest_audit: None,
                    cpu_requests: [None; 3 * MAX_DEVICES],
                }),
                claims: core::array::from_fn(|_| Mutex::new(ClaimReceiptV1::default())),
                cpu_outputs: core::array::from_fn(|_| {
                    Mutex::new(abi::maptx::MapTxResultV1::default())
                }),
                outputs: core::array::from_fn(|_| Mutex::new([0; 72])),
                audit_output: Mutex::new(Box::new([0; a::DeniedAudit::WIRE_BYTES])),
            });
            *held = Some(o.clone());
            o
        };
        owner.reserve_guards(io)
    }
    pub(super) fn fence_with(&self, io: &mut impl Io) -> Result<(), Error> {
        let owner = self
            .owner
            .lock()
            .as_ref()
            .cloned()
            .ok_or(Error::InvalidScope)?;
        owner.prepare_fences(io)
    }
    pub(super) fn guard_iova(&self, slot: usize) -> Result<u64, Error> {
        let owner = self.owner.lock();
        let owner = owner.as_ref().ok_or(Error::Unknown)?;
        if slot >= N || !owner.receiver.revalidate() {
            return Err(Error::InvalidScope);
        }
        let state = owner.state.lock();
        let guard = state.guards[slot].ok_or(Error::Unknown)?;
        Ok(u64::from(guard.res_id) << 12)
    }
    #[cfg(test)]
    pub(super) fn prepare_with(
        &self,
        scope: Scope<N>,
        receiver: Receiver,
        io: &mut impl Io,
    ) -> Result<(), Error> {
        self.reserve_with(scope, receiver, io)?;
        self.fence_with(io)
    }
    pub(super) fn cancel_with(&self, io: &mut impl Io) -> Result<(), Error> {
        let owner = self.owner.lock().as_ref().cloned();
        match owner {
            None => Ok(()),
            Some(o) => o.cancel(io),
        }
    }
    pub(super) fn prepare_positive_window_with(
        &self,
        slot: usize,
        io: &mut impl Io,
    ) -> Result<(), Error> {
        let owner = self
            .owner
            .lock()
            .as_ref()
            .cloned()
            .ok_or(Error::InvalidScope)?;
        owner.prepare_window(slot, false, io)
    }
    pub(super) fn prepare_denied_window_with(
        &self,
        slot: usize,
        io: &mut impl Io,
    ) -> Result<(), Error> {
        self.owner
            .lock()
            .as_ref()
            .cloned()
            .ok_or(Error::InvalidScope)?
            .prepare_window(slot, true, io)
    }
    pub(super) fn audit_with(&self, io: &mut impl Io) -> Result<a::DeniedAudit, Error> {
        self.owner
            .lock()
            .as_ref()
            .cloned()
            .ok_or(Error::InvalidScope)?
            .audit(io)
    }
    pub(super) fn last_audit(&self) -> Option<a::DeniedAudit> {
        self.owner
            .lock()
            .as_ref()
            .and_then(|owner| owner.state.lock().latest_audit)
    }
    pub(super) fn arm_with(&self, io: &mut impl Io) -> Result<(), Error> {
        self.owner
            .lock()
            .as_ref()
            .cloned()
            .ok_or(Error::InvalidScope)?
            .positive_effect(false, io)
    }
    pub(super) fn stop_with(&self, io: &mut impl Io) -> Result<(), Error> {
        self.owner
            .lock()
            .as_ref()
            .cloned()
            .ok_or(Error::InvalidScope)?
            .positive_effect(true, io)
    }
    pub(super) fn witness(
        &self,
        generation: u64,
        identity: abi::proof::Digest256,
    ) -> libos_common::input_bootstrap_export::Witness {
        use libos_common::input_bootstrap_export::Witness;
        let mut w = Witness {
            export_generation: generation,
            export_identity: identity,
            stage: 1,
            controller: 0,
            device_phase: 0,
            pending_step: 0,
            status: 0,
            nonce: 0,
            backend: 0,
            endpoint: 0,
            endpoint_resource: 0,
            endpoint_generation: 0,
            mapping_generation: 0,
            target_address_incarnation: 0,
            queue_digest: abi::proof::Digest256::zero(),
            preparation_owner: 0,
            preparation_step: 0,
            preparation_status: None,
            preparation_calls: 0,
            preparation_detail: 0,
            receiver_pid: 0,
            receiver_value: 0,
            receiver_descriptor_generation: 0,
            receiver_read_performed: false,
            receiver_unprojected: false,
            receiver_removed_status: None,
            rpc_commands: 0,
            rpc_replies: 0,
            queue_ready: 0,
            queue_stopped: 0,
            queue_calls: 0,
            receiver_leases: 0,
            receiver_terminals: 0,
            used_before: 0,
            used_after: 0,
            used_id: 0,
            used_length: 0,
            negative_audit_digest: abi::proof::Digest256::zero(),
            activation_evidence_digest: abi::proof::Digest256::zero(),
            activation_commit_digest: abi::proof::Digest256::zero(),
            normal_dma_digest: abi::proof::Digest256::zero(),
            cohort_members: Default::default(),
        };
        if let Some(o) = self.owner.lock().as_ref() {
            let s = o.state.lock();
            w.nonce = o.scope.nonce;
            w.backend = o.scope.incarnation;
            w.pending_step = s.calls as u32;
            w.status = s
                .status
                .iter()
                .flatten()
                .copied()
                .chain(s.audit_calls.iter().filter_map(|call| call.status))
                .find(|v| *v != 0)
                .unwrap_or(0) as i64;
            w.device_phase = match s.phase {
                Phase::Preparing => 1,
                Phase::GuardsReady => 12,
                Phase::Fenced => 2,
                Phase::WindowPreparing => 3,
                Phase::WindowReady => 4,
                Phase::Arming => 5,
                Phase::Armed => 6,
                Phase::Stopping => 7,
                Phase::Stopped => 8,
                Phase::Cancelling => 9,
                Phase::Retired => 10,
                Phase::Unknown => 11,
            };
            if let Some(d) = s.fenced[s.window.unwrap_or(0)] {
                w.endpoint = d.endpoint;
                w.endpoint_resource = d.endpoint_resource;
                w.endpoint_generation = d.endpoint_generation;
                w.mapping_generation = d.mapping_generation;
                w.target_address_incarnation = d.target_address_incarnation;
            }
        }
        w
    }
}
impl<const N: usize> Owner<N> {
    // Preserve the existing INPUT2 journal offsets while bounding new selected
    // GPU1 and full3 instances without overlapping their cells.
    const WIDTH: usize = if N < 2 { 2 } else { N };
    fn guard_base(&self, slot: usize) -> u64 {
        BASE + self.scope.cohort_indices[slot] as u64 * STRIDE
    }
    fn begin(&self, phase: Phase, step: Step) -> Result<(), Error> {
        let mut s = self.state.lock();
        if s.phase != phase || s.pending.is_some() {
            return Err(Error::Replay);
        }
        s.pending = Some(step);
        s.calls += 1;
        Ok(())
    }
    fn fail(&self) -> Error {
        self.state.lock().phase = Phase::Unknown;
        Error::Unknown
    }
    fn finish(&self, index: usize, status: isize) -> Result<(), Error> {
        let mut s = self.state.lock();
        s.status[index] = Some(status);
        if status != 0 {
            s.phase = Phase::Unknown;
            return Err(Error::Unknown);
        }
        s.pending = None;
        Ok(())
    }
    fn device(
        &self,
        slot: usize,
        operation: u32,
        cancelling: bool,
        io: &mut impl Io,
    ) -> Result<(), Error> {
        if !self.receiver.revalidate() {
            return Err(self.fail());
        }
        let phase = if cancelling {
            Phase::Cancelling
        } else {
            Phase::Preparing
        };
        let step = match (operation, cancelling) {
            (a::DEVICE_PREPARE, false) => Step::Prepare(slot),
            (a::DEVICE_OBSERVE, false) => Step::ObservePrepared(slot),
            (a::DEVICE_CANCEL, true) => Step::Cancel(slot),
            (a::DEVICE_OBSERVE, true) => Step::ObserveCancelled(slot),
            _ => return Err(Error::InvalidScope),
        };
        let index = if cancelling {
            9 * Self::WIDTH
                + (Self::WIDTH - 1 - slot) * 3
                + usize::from(operation == a::DEVICE_OBSERVE)
        } else {
            7 * Self::WIDTH + slot * 2 + usize::from(operation == a::DEVICE_OBSERVE)
        };
        let cell = slot + if cancelling { Self::WIDTH } else { 0 };
        let request = {
            let mut s = self.state.lock();
            let guard = s.guards[slot].ok_or(Error::Unknown)?;
            let request = a::DeviceRequest {
                version: a::VERSION,
                size: 112,
                operation,
                root: self.scope.root,
                nonce: self.scope.nonce,
                binding: self.scope.bindings[slot],
                endpoint: self.scope.endpoints[slot].capability,
                mapping: self.scope.mappings[slot].mapping,
                guard,
                target_root: self.receiver.root,
            };
            if !request.canonical() {
                return Err(Error::InvalidScope);
            }
            let request_slot = if cancelling {
                2 * Self::WIDTH + slot * 2
            } else {
                slot * 2
            } + usize::from(operation == a::DEVICE_OBSERVE);
            if s.requests[request_slot].is_some() {
                return Err(Error::Replay);
            }
            s.requests[request_slot] = Some(request);
            request
        };
        self.begin(phase, step)?;
        if operation != a::DEVICE_OBSERVE {
            let status = io.device(&request, None);
            return self.finish(index, status);
        }
        let mut output = self.outputs[cell].lock();
        let status = io.device(&request, Some(&mut output));
        self.state.lock().status[index] = Some(status);
        if status != 0 {
            return Err(self.fail());
        }
        let Some(data) = a::DeviceObservation::decode(&output) else {
            return Err(self.fail());
        };
        let mut s = self.state.lock();
        let e = self.scope.endpoints[slot];
        let m = self.scope.mappings[slot];
        let valid = if cancelling {
            s.fenced[slot].is_some_and(|old| {
                data == a::DeviceObservation {
                    phase: a::DEVICE_CANCELLED,
                    ..old
                }
            })
        } else {
            data.phase == a::DEVICE_FENCED
                && data.nonce == self.scope.nonce
                && data.endpoint == e.endpoint
                && data.endpoint_resource == e.capability.res_id
                && data.endpoint_generation == e.endpoint_generation
                && data.mapping_generation == m.mapping_generation
                && data.guard_resource == request.guard.res_id
                && data.target_pid == self.receiver.pid
                && data.backend_incarnation == self.scope.incarnation
                && data.frame_count == 5
                && s.fenced
                    .iter()
                    .flatten()
                    .all(|old| old.target_address_incarnation == data.target_address_incarnation)
        };
        if !valid {
            s.phase = Phase::Unknown;
            return Err(Error::Unknown);
        }
        if cancelling {
            s.cancelled[slot] = Some(data);
        } else {
            s.fenced[slot] = Some(data);
        }
        s.pending = None;
        Ok(())
    }
    fn cpu_mapping(
        &self,
        index: usize,
        step: Step,
        request: CpuMappingRequest,
        io: &mut impl Io,
    ) -> Result<(), Error> {
        {
            let mut state = self.state.lock();
            if state.cpu_requests[index].is_some() {
                return Err(Error::Replay);
            }
            state.cpu_requests[index] = Some(request);
        }
        self.begin(Phase::Preparing, step)?;
        let mut output = self.cpu_outputs[index].lock();
        let status = io.cpu_mapping(&request, &mut output);
        self.state.lock().status[5 * Self::WIDTH + index] = Some(status);
        if status != 0
            || output.version != abi::maptx::MAPTX_RESULT_VERSION_V1
            || output.flags != 0
            || output.failed_index != abi::maptx::MAPTX_FAILED_INDEX_NONE
            || output.reason != abi::maptx::MapTxRejectReasonV1::Ok as u32
        {
            return Err(self.fail());
        }
        self.state.lock().pending = None;
        Ok(())
    }
    fn cpu_unmap(
        &self,
        slot: usize,
        request: CpuMappingRequest,
        io: &mut impl Io,
    ) -> Result<(), Error> {
        let index = 2 * Self::WIDTH + slot;
        {
            let mut state = self.state.lock();
            if state.cpu_requests[index].is_some() {
                return Err(Error::Replay);
            }
            state.cpu_requests[index] = Some(request);
        }
        self.begin(Phase::Cancelling, Step::UnprojectGuard(slot))?;
        let mut output = self.cpu_outputs[index].lock();
        let status = io.cpu_mapping(&request, &mut output);
        self.state.lock().status[15 * Self::WIDTH + slot] = Some(status);
        if status != 0 || !super::endpoint_cpu_mapping::result_ok(&output) {
            return Err(self.fail());
        }
        self.state.lock().pending = None;
        Ok(())
    }
    fn reserve_guards(&self, io: &mut impl Io) -> Result<(), Error> {
        let rights = abi::syscall::UnmappedRamModeV1::Shared.rights();
        for slot in 0..N {
            let va = self.guard_base(slot);
            self.begin(Phase::Preparing, Step::Allocate(slot))?;
            let raw = io.allocate();
            self.state.lock().allocated[slot] = Some(raw);
            let Some(resource) = u32::try_from(raw).ok().filter(|r| *r != 0 && *r >> 28 == 0)
            else {
                return Err(self.fail());
            };
            if self
                .scope
                .queue_caps
                .iter()
                .flatten()
                .any(|c| c.res_id == resource)
                || self.state.lock().allocated[..slot]
                    .iter()
                    .flatten()
                    .any(|old| *old == raw)
            {
                return Err(self.fail());
            }
            self.finish(slot * 5, 0)?;
            self.begin(Phase::Preparing, Step::Claim(slot))?;
            let mut claim = self.claims[slot].lock();
            let status = io.claim(resource, &mut claim);
            self.state.lock().status[slot * 5 + 1] = Some(status);
            if status != 0
                || claim.validate() != Ok(ClaimDispositionV1::AlreadyOwnedByCaller)
                || claim.capability.res_id != resource
                || claim.capability.rights != rights
                || claim.capability.mac == 0
            {
                return Err(self.fail());
            }
            let cap = claim.capability;
            drop(claim);
            {
                let mut s = self.state.lock();
                s.guards[slot] = Some(cap);
                s.pending = None;
            }
            self.begin(Phase::Preparing, Step::Project(slot))?;
            self.finish(slot * 5 + 2, io.project(&cap, va))?;
            self.begin(Phase::Preparing, Step::Initialize(slot))?;
            self.finish(slot * 5 + 3, io.initialize(va, self.scope.nonce, slot))?;
            self.begin(Phase::Preparing, Step::Cache(slot))?;
            self.finish(slot * 5 + 4, io.cache(&cap, va))?;
        }
        self.state.lock().phase = Phase::GuardsReady;
        Ok(())
    }
    fn prepare_fences(&self, io: &mut impl Io) -> Result<(), Error> {
        if !self.receiver.revalidate() {
            return Err(self.fail());
        }
        {
            let mut state = self.state.lock();
            if state.phase != Phase::GuardsReady || state.pending.is_some() {
                return Err(Error::Replay);
            }
            state.phase = Phase::Preparing;
        }
        for slot in 0..N {
            let request = CpuMappingRequest::new(
                &self.scope.queue_caps[slot],
                self.scope.queue_cpu_bases[slot],
            )
            .ok_or_else(|| self.fail())?;
            self.cpu_mapping(slot * 2, Step::ProtectQueues(slot), request, io)?;
            let guard = self.state.lock().guards[slot].ok_or(Error::Unknown)?;
            let request =
                CpuMappingRequest::new(core::slice::from_ref(&guard), self.guard_base(slot))
                    .ok_or_else(|| self.fail())?;
            self.cpu_mapping(slot * 2 + 1, Step::ProtectGuard(slot), request, io)?;
        }
        for slot in 0..N {
            self.device(slot, a::DEVICE_PREPARE, false, io)?;
            self.device(slot, a::DEVICE_OBSERVE, false, io)?;
        }
        self.state.lock().phase = Phase::Fenced;
        Ok(())
    }
    fn cancel(&self, io: &mut impl Io) -> Result<(), Error> {
        {
            let mut s = self.state.lock();
            if s.phase == Phase::Retired {
                return Ok(());
            }
            if !matches!(s.phase, Phase::Fenced | Phase::WindowReady | Phase::Stopped)
                || s.pending.is_some()
                || s.audit_pending
                || s.audit_calls
                    .iter()
                    .any(|call| call.status.is_none() || call.digest.is_none())
            {
                return Err(Error::Unknown);
            }
            s.phase = Phase::Cancelling;
        }
        for slot in (0..N).rev() {
            self.device(slot, a::DEVICE_CANCEL, true, io)?;
            self.device(slot, a::DEVICE_OBSERVE, true, io)?;
        }
        for slot in (0..N).rev() {
            let request =
                CpuMappingRequest::unmap(self.guard_base(slot), 1).ok_or_else(|| self.fail())?;
            self.cpu_unmap(slot, request, io)?;
            self.begin(Phase::Cancelling, Step::Revoke(slot))?;
            let cap = self.state.lock().guards[slot].ok_or(Error::Unknown)?;
            self.finish(
                9 * Self::WIDTH + 2 + (Self::WIDTH - 1 - slot) * 3,
                io.revoke(&cap),
            )?;
            self.state.lock().guards[slot] = None;
        }
        self.state.lock().phase = Phase::Retired;
        Ok(())
    }
    fn prepare_window(&self, slot: usize, denied: bool, io: &mut impl Io) -> Result<(), Error> {
        if slot >= N || !self.receiver.revalidate() {
            return Err(Error::InvalidScope);
        }
        let request = {
            let mut s = self.state.lock();
            if !matches!(s.phase, Phase::Fenced | Phase::Stopped)
                || s.pending.is_some()
                || s.window_modes[slot].is_some()
            {
                return Err(Error::Replay);
            }
            let original = s.requests[slot * 2].ok_or(Error::Unknown)?;
            s.window = Some(slot);
            s.window_modes[slot] = Some(denied);
            s.phase = Phase::WindowPreparing;
            let request = a::DeviceRequest {
                operation: if denied {
                    a::DEVICE_DENIED_WINDOW
                } else {
                    a::DEVICE_POSITIVE_WINDOW
                },
                ..original
            };
            s.requests[4 * Self::WIDTH + slot * 6] = Some(request);
            request
        };
        self.begin(Phase::WindowPreparing, Step::PositiveWindow(slot))?;
        self.finish(12 * Self::WIDTH + slot * 8, io.device(&request, None))?;
        let observe = a::DeviceRequest {
            operation: a::DEVICE_OBSERVE,
            ..request
        };
        self.state.lock().requests[4 * Self::WIDTH + 1 + slot * 6] = Some(observe);
        self.begin(Phase::WindowPreparing, Step::ObserveWindow(slot))?;
        let mut output = self.outputs[2 * Self::WIDTH + slot * 3].lock();
        let status = io.device(&observe, Some(&mut output));
        self.state.lock().status[12 * Self::WIDTH + 1 + slot * 8] = Some(status);
        if status != 0 {
            return Err(self.fail());
        }
        let data = a::DeviceObservation::decode(&output).ok_or_else(|| self.fail())?;
        let mut s = self.state.lock();
        if s.fenced[slot].is_none_or(|old| {
            data != a::DeviceObservation {
                phase: a::DEVICE_WINDOW_READY,
                ..old
            }
        }) {
            s.phase = Phase::Unknown;
            return Err(Error::Unknown);
        }
        s.pending = None;
        s.phase = Phase::WindowReady;
        Ok(())
    }
    fn positive_effect(&self, stop: bool, io: &mut impl Io) -> Result<(), Error> {
        if !self.receiver.revalidate() {
            return Err(self.fail());
        }
        let (slot, request) = {
            let mut s = self.state.lock();
            let slot = s.window.ok_or(Error::Unknown)?;
            let expected = if stop {
                Phase::Armed
            } else {
                Phase::WindowReady
            };
            if s.phase != expected || s.pending.is_some() {
                return Err(Error::Replay);
            }
            s.phase = if stop { Phase::Stopping } else { Phase::Arming };
            let r = a::DeviceRequest {
                operation: if stop {
                    if s.window_modes[slot] == Some(true) {
                        a::DEVICE_STOP_DENIED
                    } else {
                        a::DEVICE_STOP_POSITIVE
                    }
                } else {
                    if s.window_modes[slot] == Some(true) {
                        a::DEVICE_ARM_DENIED
                    } else {
                        a::DEVICE_ARM_POSITIVE
                    }
                },
                ..s.requests[4 * Self::WIDTH + slot * 6].ok_or(Error::Unknown)?
            };
            s.requests[4 * Self::WIDTH + (if stop { 4 } else { 2 }) + slot * 6] = Some(r);
            (slot, r)
        };
        let phase = if stop { Phase::Stopping } else { Phase::Arming };
        self.begin(
            phase,
            if stop {
                Step::Stop(slot)
            } else {
                Step::Arm(slot)
            },
        )?;
        self.finish(
            12 * Self::WIDTH + slot * 8 + if stop { 4 } else { 2 },
            io.device(&request, None),
        )?;
        let observe = a::DeviceRequest {
            operation: a::DEVICE_OBSERVE,
            ..request
        };
        self.state.lock().requests[4 * Self::WIDTH + (if stop { 5 } else { 3 }) + slot * 6] =
            Some(observe);
        self.begin(
            phase,
            if stop {
                Step::ObserveStopped(slot)
            } else {
                Step::ObserveArmed(slot)
            },
        )?;
        let mut output =
            self.outputs[2 * Self::WIDTH + (if stop { 2 } else { 1 }) + slot * 3].lock();
        let status = io.device(&observe, Some(&mut output));
        self.state.lock().status[12 * Self::WIDTH + slot * 8 + if stop { 5 } else { 3 }] =
            Some(status);
        if status != 0 {
            return Err(self.fail());
        }
        let data = a::DeviceObservation::decode(&output).ok_or_else(|| self.fail())?;
        let mut s = self.state.lock();
        if s.fenced[slot].is_none_or(|old| {
            data != a::DeviceObservation {
                phase: if stop {
                    a::DEVICE_STOPPED
                } else {
                    a::DEVICE_ARMED
                },
                ..old
            }
        }) {
            s.phase = Phase::Unknown;
            return Err(Error::Unknown);
        }
        s.pending = None;
        s.phase = if stop { Phase::Stopped } else { Phase::Armed };
        if stop {
            s.stopped[slot] = true;
        }
        Ok(())
    }
    fn audit(&self, io: &mut impl Io) -> Result<a::DeniedAudit, Error> {
        if !self.receiver.revalidate() {
            return Err(self.fail());
        }
        let (index, request, expected, guard_iova) = {
            let mut state = self.state.lock();
            let slot = state.window.ok_or(Error::Unknown)?;
            if state.window_modes[slot] != Some(true)
                || state.audit_pending
                || state.audit_calls.len() == 512
                || !matches!(state.phase, Phase::Armed | Phase::Stopped | Phase::Unknown)
            {
                return Err(Error::Replay);
            }
            let request = a::DeviceRequest {
                operation: a::DEVICE_AUDIT_WINDOW,
                ..state.requests[4 * Self::WIDTH + slot * 6].ok_or(Error::Unknown)?
            };
            let guard = state.guards[slot].ok_or(Error::Unknown)?;
            let expected = state.fenced[slot].ok_or(Error::Unknown)?;
            state.audit_pending = true;
            state.calls += 1;
            let index = state.audit_calls.len();
            state.audit_calls.push(AuditCall {
                request,
                status: None,
                digest: None,
            });
            (index, request, expected, u64::from(guard.res_id) << 12)
        };
        let mut output = self.audit_output.lock();
        let status = io.audit(&request, &mut output);
        let decoded = a::DeniedAudit::decode(output.as_slice());
        let mut state = self.state.lock();
        state.audit_calls[index].status = Some(status);
        use sha2::{Digest, Sha256};
        state.audit_calls[index].digest = Some(abi::proof::Digest256::from_bytes(
            Sha256::digest(output.as_slice()).into(),
        ));
        if state.audit_calls[index].request != request {
            state.phase = Phase::Unknown;
            return Err(Error::Unknown);
        }
        let Some(data) = decoded else {
            state.phase = Phase::Unknown;
            return Err(Error::Unknown);
        };
        let scoped = data.nonce == expected.nonce
            && data.backend == expected.backend_incarnation
            && data.endpoint == expected.endpoint
            && data.endpoint_resource == expected.endpoint_resource
            && data.endpoint_generation == expected.endpoint_generation
            && data.mapping_generation == expected.mapping_generation
            && data.target_pid == self.receiver.pid
            && data.target_incarnation == expected.target_address_incarnation
            && data.guard_resource == expected.guard_resource
            && data.guard_iova == guard_iova;
        let prefix = state.latest_audit.is_none_or(|old| {
            data.count >= old.count
                && data.guard_before == old.guard_before
                && data.records[..usize::from(old.count)] == old.records[..usize::from(old.count)]
        });
        if !scoped || !prefix {
            state.phase = Phase::Unknown;
            return Err(Error::Unknown);
        }
        state.latest_audit = Some(data);
        if status != 0 {
            state.phase = Phase::Unknown;
            return Err(Error::Unknown);
        }
        state.audit_pending = false;
        Ok(data)
    }
}
fn pattern(nonce: u64, slot: usize, index: usize) -> u8 {
    (nonce as u8)
        .wrapping_add((slot as u8).wrapping_mul(73))
        .wrapping_add((index as u8).wrapping_mul(17))
}
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(super) struct Native;
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
impl Io for Native {
    fn allocate(&mut self) -> isize {
        super::endpoint_ram::Io::allocate(&mut super::endpoint_ram::Native, 1)
    }
    fn claim(&mut self, r: u32, o: &mut ClaimReceiptV1) -> isize {
        super::endpoint_ram::Io::claim(
            &mut super::endpoint_ram::Native,
            r,
            abi::syscall::UnmappedRamModeV1::Shared.rights(),
            o,
        )
    }
    fn project(&mut self, c: &CapToken, v: u64) -> isize {
        super::endpoint_ram::Io::project(&mut super::endpoint_ram::Native, c, v)
    }
    fn initialize(&mut self, v: u64, n: u64, slot: usize) -> isize {
        for i in 0..4096 {
            unsafe {
                core::ptr::write_volatile((v as usize + i) as *mut u8, pattern(n, slot, i));
            }
        }
        0
    }
    fn cache(&mut self, c: &CapToken, v: u64) -> isize {
        unsafe {
            kagiroi_rt::sys::raw_syscall6(kagiroi_rt::sys::Syscall6Args::new(
                abi::syscall::SYS_EXO_CACHE_MAINT,
                c as *const _ as usize,
                v as usize,
                4096,
                abi::cache::CACHE_MAINT_FLUSH_INVALIDATE as usize,
                0,
                0,
            ))
        }
    }
    fn device(&mut self, r: &a::DeviceRequest, o: Option<&mut [u8; 72]>) -> isize {
        unsafe {
            kagiroi_rt::sys::raw_syscall3(
                abi::syscall::SYS_EXO_IOMMU_ACTIVATION_DEVICE_V2,
                r as *const _ as usize,
                o.map_or(0, |b| b.as_mut_ptr() as usize),
                0,
            )
        }
    }
    fn cpu_mapping(
        &mut self,
        request: &CpuMappingRequest,
        output: &mut abi::maptx::MapTxResultV1,
    ) -> isize {
        super::endpoint_cpu_mapping::invoke(request, output)
    }
    fn audit(
        &mut self,
        request: &a::DeviceRequest,
        output: &mut [u8; a::DeniedAudit::WIRE_BYTES],
    ) -> isize {
        unsafe {
            kagiroi_rt::sys::raw_syscall3(
                abi::syscall::SYS_EXO_IOMMU_ACTIVATION_DEVICE_V2,
                request as *const _ as usize,
                output.as_mut_ptr() as usize,
                0,
            )
        }
    }
    fn revoke(&mut self, c: &CapToken) -> isize {
        super::endpoint_ram::Io::revoke(&mut super::endpoint_ram::Native, c)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use alloc::vec::Vec;
    pub(crate) fn receiver() -> Receiver {
        Receiver {
            pid: 5,
            root: CapToken {
                res_id: abi::capability::ResId::make(abi::proc::ENV_ROOT_RESOURCE_TYPE, 5).0,
                rights: abi::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1,
                mac: 91,
            },
            actual: None,
        }
    }
    fn scope() -> Scope {
        let cap = |id| CapToken {
            res_id: id,
            rights: wire::RIGHTS,
            mac: 19,
        };
        let mappings = core::array::from_fn(|i| a::MappingReply {
            operation: a::MAP,
            nonce: 17,
            mapping: cap(0xf000_0800 + i as u32),
            iova: 0x100000 + i as u64 * 0x10000,
            mapping_generation: 30 + i as u64,
            page_count: 4,
            state: a::MAP,
            backend_incarnation: 7,
            command_sequence: 10 + i as u64,
            command_digest: [1; 32],
        });
        Scope {
            pid: 1,
            root: cap(0xf000_0001),
            nonce: 17,
            incarnation: 7,
            bindings: [cap(0xf000_0300), cap(0xf000_0301)],
            endpoints: core::array::from_fn(|i| wire::Reply {
                kind: wire::KIND_ENDPOINT,
                capability: cap(0xf000_0100 + i as u32),
                endpoint: 24 + i as u32 * 8,
                endpoint_generation: 10 + i as u64,
                endpoint_count: 2,
                backend_incarnation: 7,
                ..wire::Reply::empty()
            }),
            mappings,
            queue_caps: core::array::from_fn(|i| {
                core::array::from_fn(|p| CapToken {
                    res_id: 100 + (i * 4 + p) as u32,
                    rights: abi::syscall::UnmappedRamModeV1::Shared.rights(),
                    mac: 41,
                })
            }),
            queue_cpu_bases: [0x0000000360000000, 0x0000000360010000],
            cohort_indices: [0, 1],
        }
    }
    pub(crate) struct Model<const N: usize = 2> {
        cpu_unmapped: [bool; N],
        pub log: Vec<Step>,
        mappings: [a::MappingReply; N],
        cohort_indices: [usize; N],
        endpoint_base: u32,
        generation_base: u64,
        endpoint_resources: [u32; N],
        allocations: usize,
        pub fail: Option<usize>,
        panic: Option<usize>,
        wrong: u8,
        alias: u8,
        cancelled: [bool; N],
        windows: [bool; N],
        armed: [bool; N],
        stopped: [bool; N],
    }
    impl<const N: usize> Model<N> {
        pub(crate) fn new(mappings: [a::MappingReply; N]) -> Self {
            Self {
                cpu_unmapped: [false; N],
                log: Vec::new(),
                mappings,
                cohort_indices: core::array::from_fn(|i| i),
                endpoint_base: 24,
                generation_base: 10,
                endpoint_resources: core::array::from_fn(|i| 0xf0000100 + i as u32),
                allocations: 0,
                fail: None,
                panic: None,
                wrong: 0,
                alias: 0,
                cancelled: [false; N],
                windows: [false; N],
                armed: [false; N],
                stopped: [false; N],
            }
        }
        fn event(&mut self, step: Step) -> isize {
            self.log.push(step);
            let index = self.log.len() - 1;
            if self.panic == Some(index) {
                panic!("interrupted device caller effect");
            }
            if self.fail == Some(index) {
                -abi::errno::EIO
            } else {
                0
            }
        }
        fn local_slot(&self, cohort_slot: usize) -> usize {
            self.cohort_indices
                .iter()
                .position(|slot| *slot == cohort_slot)
                .unwrap()
        }
    }
    impl Model<1> {
        pub(crate) fn single_gpu(mapping: a::MappingReply, endpoint: wire::Reply) -> Self {
            Self::single_member(mapping, endpoint, 2)
        }
        /// The one member at cohort `index` (the GPU or the block device).
        pub(crate) fn single_member(
            mapping: a::MappingReply,
            endpoint: wire::Reply,
            index: usize,
        ) -> Self {
            let mut model = Self::new([mapping]);
            model.cohort_indices = [index];
            model.endpoint_base = endpoint.endpoint;
            model.generation_base = endpoint.endpoint_generation;
            model.endpoint_resources = [endpoint.capability.res_id];
            model
        }
    }
    impl<const N: usize> Io for Model<N> {
        fn allocate(&mut self) -> isize {
            let slot = self.allocations;
            self.allocations += 1;
            let status = self.event(Step::Allocate(slot));
            if status != 0 {
                return status;
            }
            if self.alias == 1 {
                100
            } else if self.alias == 2 {
                1000
            } else {
                1000 + slot as isize
            }
        }
        fn claim(&mut self, r: u32, out: &mut ClaimReceiptV1) -> isize {
            *out = ClaimReceiptV1::new(
                CapToken {
                    res_id: r,
                    rights: abi::syscall::UnmappedRamModeV1::Shared.rights(),
                    mac: 41,
                },
                ClaimDispositionV1::AlreadyOwnedByCaller,
            );
            if self.wrong == 1 {
                out.disposition = ClaimDispositionV1::NewlyAcquired as u16;
            }
            self.event(Step::Claim((r - 1000) as usize))
        }
        fn project(&mut self, c: &CapToken, v: u64) -> isize {
            let slot = (c.res_id - 1000) as usize;
            assert_eq!(v, BASE + self.cohort_indices[slot] as u64 * STRIDE);
            self.event(Step::Project(slot))
        }
        fn initialize(&mut self, v: u64, n: u64, slot: usize) -> isize {
            assert_eq!(v, BASE + self.cohort_indices[slot] as u64 * STRIDE);
            assert_eq!(n, 17);
            assert_ne!(pattern(n, slot, 0), pattern(n, slot, 1));
            self.event(Step::Initialize(slot))
        }
        fn cache(&mut self, c: &CapToken, v: u64) -> isize {
            let slot = (c.res_id - 1000) as usize;
            assert_eq!(v, BASE + self.cohort_indices[slot] as u64 * STRIDE);
            self.event(Step::Cache(slot))
        }
        fn device(&mut self, r: &a::DeviceRequest, out: Option<&mut [u8; 72]>) -> isize {
            assert!(r.canonical());
            let resource = r.endpoint.res_id;
            let slot = self
                .endpoint_resources
                .iter()
                .position(|old| *old == resource)
                .unwrap();
            assert_eq!(r.mapping, self.mappings[slot].mapping);
            assert_eq!({ r.guard.res_id }, 1000 + slot as u32);
            let step = match r.operation {
                a::DEVICE_PREPARE => {
                    assert!(out.is_none());
                    Step::Prepare(slot)
                }
                a::DEVICE_CANCEL => {
                    assert!(out.is_none());
                    self.cancelled[slot] = true;
                    Step::Cancel(slot)
                }
                a::DEVICE_ARM_POSITIVE | a::DEVICE_ARM_DENIED => {
                    assert!(self.windows[slot] && !self.armed[slot]);
                    self.armed[slot] = true;
                    Step::Arm(slot)
                }
                a::DEVICE_STOP_POSITIVE | a::DEVICE_STOP_DENIED => {
                    assert!(self.armed[slot] && !self.stopped[slot]);
                    self.stopped[slot] = true;
                    Step::Stop(slot)
                }
                a::DEVICE_POSITIVE_WINDOW | a::DEVICE_DENIED_WINDOW => {
                    assert!(out.is_none());
                    self.windows[slot] = true;
                    Step::PositiveWindow(slot)
                }
                a::DEVICE_OBSERVE => {
                    let mut d = a::DeviceObservation {
                        phase: if self.cancelled[slot] {
                            a::DEVICE_CANCELLED
                        } else if self.stopped[slot] {
                            a::DEVICE_STOPPED
                        } else if self.armed[slot] {
                            a::DEVICE_ARMED
                        } else if self.windows[slot] {
                            a::DEVICE_WINDOW_READY
                        } else {
                            a::DEVICE_FENCED
                        },
                        nonce: r.nonce,
                        endpoint: self.endpoint_base + slot as u32 * 8,
                        endpoint_resource: r.endpoint.res_id,
                        endpoint_generation: self.generation_base + slot as u64,
                        mapping_generation: self.mappings[slot].mapping_generation,
                        guard_resource: r.guard.res_id,
                        target_pid: 5,
                        target_address_incarnation: 8,
                        frame_count: 5,
                        backend_incarnation: 7,
                    };
                    match self.wrong {
                        2 => d.nonce += 1,
                        3 => d.endpoint_generation += 1,
                        4 => d.mapping_generation += 1,
                        5 => d.guard_resource += 1,
                        6 => d.target_pid = 6,
                        7 if slot == 1 => d.target_address_incarnation += 1,
                        8 => d.backend_incarnation += 1,
                        9 => d.frame_count += 1,
                        10 if self.cancelled[slot] => d.phase = a::DEVICE_FENCED,
                        _ => {}
                    }
                    *out.unwrap() = d.encode();
                    if self.cancelled[slot] {
                        Step::ObserveCancelled(slot)
                    } else if self.stopped[slot] {
                        Step::ObserveStopped(slot)
                    } else if self.armed[slot] {
                        Step::ObserveArmed(slot)
                    } else if self.windows[slot] {
                        Step::ObserveWindow(slot)
                    } else {
                        Step::ObservePrepared(slot)
                    }
                }
                _ => panic!("unexpected operation"),
            };
            self.event(step)
        }
        fn audit(
            &mut self,
            request: &a::DeviceRequest,
            output: &mut [u8; a::DeniedAudit::WIRE_BYTES],
        ) -> isize {
            let resource = request.endpoint.res_id;
            let slot = self
                .endpoint_resources
                .iter()
                .position(|old| *old == resource)
                .unwrap();
            let mut audit = a::DeniedAudit {
                phase: if self.stopped[slot] { 4 } else { 2 },
                nonce: 17,
                backend: 7,
                endpoint: self.endpoint_base + slot as u32 * 8,
                endpoint_resource: request.endpoint.res_id,
                endpoint_generation: self.generation_base + slot as u64,
                guard_iova: u64::from(request.guard.res_id) << 12,
                guard_resource: request.guard.res_id,
                target_pid: 5,
                target_incarnation: 8,
                mapping_generation: self.mappings[slot].mapping_generation,
                last_used: 2,
                count: 2,
                guard_before: [1; 32],
                guard_after: self.stopped[slot].then_some([1; 32]),
                ..a::DeniedAudit::default()
            };
            use sha2::{Digest, Sha256};
            for (index, record) in audit.records[..2].iter_mut().enumerate() {
                let mut raw = [0; 24];
                raw[0] = 2;
                raw[4..8].copy_from_slice(&0x101u32.to_le_bytes());
                raw[8..12].copy_from_slice(&audit.endpoint.to_le_bytes());
                raw[16..24].copy_from_slice(&audit.guard_iova.to_le_bytes());
                *record = abi::iommu_probe::FaultAuditRecordV1 {
                    backend: 7,
                    ordinal: index as u16 + 1,
                    head: index as u16,
                    reserved: 0,
                    raw,
                    digest: Sha256::digest(raw).into(),
                };
            }
            *output = audit.encode();
            self.event(Step::Audit(slot))
        }
        fn revoke(&mut self, c: &CapToken) -> isize {
            let slot = (c.res_id - 1000) as usize;
            assert!(self.cancelled.iter().all(|v| *v));
            assert!(self.cpu_unmapped[slot]);
            self.event(Step::Revoke(slot))
        }
        fn cpu_mapping(
            &mut self,
            request: &CpuMappingRequest,
            output: &mut abi::maptx::MapTxResultV1,
        ) -> isize {
            assert_eq!(request.header.version, abi::maptx::MAPTX_VERSION_V1);
            assert_eq!((request.header.flags, request.header.reserved0), (0, 0));
            let count = request.header.op_count as usize;
            assert!(matches!(count, 1 | 4));
            assert_eq!(request.byte_len(), 16 + 32 * count);
            let address = request.ops[0].vaddr;
            if request.ops[0].kind == abi::maptx::MAPTX_OP_UNMAP {
                assert_eq!(count, 1);
                let op = request.ops[0];
                assert_eq!(
                    (op.flags, op.perm, op.cap_res_id, op.cap_rights, op.cap_mac),
                    (0, 0, 0, 0, 0)
                );
                let slot = self.local_slot(((op.vaddr - BASE) / STRIDE) as usize);
                assert!(slot < N);
                assert!(self.cancelled.iter().all(|v| *v));
                *output = abi::maptx::MapTxResultV1 {
                    version: abi::maptx::MAPTX_RESULT_VERSION_V1,
                    flags: 0,
                    failed_index: abi::maptx::MAPTX_FAILED_INDEX_NONE,
                    reason: 0,
                };
                let status = self.event(Step::UnprojectGuard(slot));
                if status == 0 {
                    self.cpu_unmapped[slot] = true;
                }
                return status;
            }
            for (i, op) in request.ops[..count].iter().enumerate() {
                assert_eq!(op.kind, abi::maptx::MAPTX_OP_MAP);
                assert_eq!((op.flags, op.perm), (0, 1));
                assert_eq!(op.vaddr, address + i as u64 * 4096);
                assert_ne!(op.cap_mac, 0);
                assert_eq!(
                    op.cap_rights,
                    abi::syscall::UnmappedRamModeV1::Shared.rights()
                );
            }
            assert!(
                request.ops[count..]
                    .iter()
                    .all(|op| *op == abi::maptx::MapTxOpV1::default())
            );
            *output = abi::maptx::MapTxResultV1 {
                version: abi::maptx::MAPTX_RESULT_VERSION_V1,
                flags: 0,
                failed_index: abi::maptx::MAPTX_FAILED_INDEX_NONE,
                reason: abi::maptx::MapTxRejectReasonV1::Ok as u32,
            };
            if self.wrong == 3 {
                output.failed_index = 0;
            }
            if self.wrong == 4 {
                output.version = 0;
            }
            if self.wrong == 5 {
                output.reason = abi::maptx::MapTxRejectReasonV1::Busy as u32;
            }
            if self.wrong == 6 {
                output.flags = 1;
            }
            if count == 4 {
                let slot = self.local_slot(((address - 0x0000000360000000) / STRIDE) as usize);
                assert!(slot < N);
                self.event(Step::ProtectQueues(slot))
            } else {
                let slot = self.local_slot(((address - BASE) / STRIDE) as usize);
                assert_eq!(request.ops[0].cap_res_id, 1000 + slot as u32);
                assert!(slot < N);
                self.event(Step::ProtectGuard(slot))
            }
        }
    }
    fn gpu_scope() -> Scope<1> {
        let input = scope();
        let mut endpoint = input.endpoints[0];
        endpoint.endpoint = 40;
        endpoint.endpoint_generation = 12;
        endpoint.device = 5;
        endpoint.device_id = 0x1050;
        Scope {
            pid: input.pid,
            root: input.root,
            nonce: input.nonce,
            incarnation: input.incarnation,
            bindings: [input.bindings[0]],
            endpoints: [endpoint],
            mappings: [input.mappings[0]],
            queue_caps: [input.queue_caps[0]],
            queue_cpu_bases: [0x0000000360020000],
            cohort_indices: [2],
        }
    }
    fn gpu_model() -> Model<1> {
        let mut model = Model::new(gpu_scope().mappings);
        model.cohort_indices = [2];
        model.endpoint_base = 40;
        model.generation_base = 12;
        model
    }
    fn gpu_cycle(manager: &Manager<1>, io: &mut Model<1>) -> Result<(), Error> {
        manager.prepare_with(gpu_scope(), receiver(), io)?;
        assert!(manager.armed_observation().is_none());
        manager.prepare_positive_window_with(0, io)?;
        manager.arm_with(io)?;
        let armed = manager.armed_observation().unwrap();
        assert_eq!(armed.phase, a::DEVICE_ARMED);
        assert_eq!(
            (armed.endpoint, armed.endpoint_generation, armed.target_pid),
            (40, 12, 5)
        );
        // Modeled Kernel observations are not actual GPU DMA completion.
        manager.stop_with(io)?;
        assert!(manager.armed_observation().is_none());
        manager.cancel_with(io)
    }
    #[test]
    fn selected_gpu_uses_exact_receiver_fences_and_disjoint_cohort_guard_without_input_pair() {
        let manager = Manager::<1>::new();
        let mut io = gpu_model();
        gpu_cycle(&manager, &mut io).unwrap();
        assert_eq!(io.log.len(), 19);
        assert!(manager.can_retire());
        assert_eq!(manager.snapshot().cancelled, 1);
        assert_eq!(
            io.log[5..9],
            [
                Step::ProtectQueues(0),
                Step::ProtectGuard(0),
                Step::Prepare(0),
                Step::ObservePrepared(0)
            ]
        );
        let held = manager.owner.lock();
        let owner = held.as_ref().unwrap();
        assert_eq!(owner.scope.cohort_indices, [2]);
        let requests = owner.state.lock().requests;
        let first = requests[0].unwrap();
        assert!(
            requests
                .into_iter()
                .flatten()
                .all(|request| request.same_scope(first))
        );
        assert_eq!(
            owner.state.lock().cpu_requests[1].unwrap().ops[0].vaddr,
            BASE + 2 * STRIDE
        );
        assert_eq!(
            owner.state.lock().cpu_requests[4].unwrap().ops[0].vaddr,
            BASE + 2 * STRIDE
        );
    }
    #[test]
    fn each_selected_gpu_effect_failure_holds_pending_and_forbids_replay_or_cleanup() {
        let good = Manager::<1>::new();
        let mut reference = gpu_model();
        gpu_cycle(&good, &mut reference).unwrap();
        for index in 0..reference.log.len() {
            let manager = Manager::<1>::new();
            let mut io = gpu_model();
            io.fail = Some(index);
            assert!(gpu_cycle(&manager, &mut io).is_err());
            assert_eq!(io.log.len(), index + 1);
            assert_eq!(manager.snapshot().pending, Some(reference.log[index]));
            assert_eq!(manager.snapshot().phase, Some(Phase::Unknown));
            assert!(!manager.can_retire());
            let stage = match reference.log[index] {
                Step::PositiveWindow(_) | Step::ObserveWindow(_) => Some(1),
                Step::Arm(_) | Step::ObserveArmed(_) => Some(2),
                Step::Stop(_) | Step::ObserveStopped(_) => Some(5),
                Step::Cancel(_) | Step::ObserveCancelled(_) => Some(6),
                _ => None,
            };
            let frontier = stage.map(|stage| manager.graphics_failure(stage));
            if let Some(frontier) = frontier {
                assert!(frontier.canonical());
                assert_eq!(frontier.origin, 1);
                assert_eq!(frontier.status, Some(-abi::errno::EIO as i64));
                assert_eq!(frontier.result_kind, 1);
                assert_eq!(usize::from(frontier.attempt), index + 1);
                assert_eq!(frontier.calls as usize, index + 1);
            }
            assert!(
                manager
                    .prepare_with(gpu_scope(), receiver(), &mut io)
                    .is_err()
            );
            assert!(manager.cancel_with(&mut io).is_err());
            assert_eq!(io.log.len(), index + 1);
            if let Some(first) = frontier {
                assert_eq!(manager.graphics_failure(first.stage), first);
            }
        }
        let manager = Manager::<1>::new();
        let mut io = gpu_model();
        let mut invalid = gpu_scope();
        invalid.cohort_indices = [MAX_DEVICES];
        assert_eq!(
            manager.prepare_with(invalid, receiver(), &mut io),
            Err(Error::InvalidScope)
        );
        assert!(io.log.is_empty());
        assert!(manager.snapshot().phase.is_none());
    }
    #[test]
    fn graphics_observe_validation_preserves_the_same_attempts_successful_zero_status() {
        let manager = Manager::<1>::new();
        let mut io = gpu_model();
        manager
            .prepare_with(gpu_scope(), receiver(), &mut io)
            .unwrap();
        io.wrong = 2;
        assert!(manager.prepare_positive_window_with(0, &mut io).is_err());
        let first = manager.graphics_failure(1);
        assert!(first.canonical());
        assert_eq!(first.origin, 1);
        assert_eq!(first.operation, a::DEVICE_OBSERVE as u16);
        assert_eq!(first.status, Some(0));
        assert_eq!(first.result_kind, 2);
        assert_eq!(usize::from(first.attempt), io.log.len());
        let count = io.log.len();
        assert!(manager.arm_with(&mut io).is_err());
        assert_eq!(manager.graphics_failure(1), first);
        assert_eq!(io.log.len(), count);
    }
    #[test]
    fn readonly_transaction_rejects_partial_result_and_retains_original_request() {
        for wrong in 3..=6 {
            let scope = scope();
            let manager = Manager::new();
            let mut io = Model::new(scope.mappings);
            io.wrong = wrong;
            assert_eq!(
                manager.prepare_with(scope, receiver(), &mut io),
                Err(Error::Unknown)
            );
            assert_eq!(manager.snapshot().pending, Some(Step::ProtectQueues(0)));
            let owner = manager.owner.lock().as_ref().unwrap().clone();
            let request = owner.state.lock().cpu_requests[0].unwrap();
            assert_eq!(
                request,
                CpuMappingRequest::new(&scope.queue_caps[0], scope.queue_cpu_bases[0]).unwrap()
            );
            assert_eq!(owner.state.lock().status[10], Some(0));
            let count = io.log.len();
            assert!(manager.prepare_with(scope, receiver(), &mut io).is_err());
            assert!(manager.cancel_with(&mut io).is_err());
            assert_eq!(io.log.len(), count);
            assert!(manager.blocks_receiver(5));
        }
        let scope = scope();
        let mut caps = scope.queue_caps[0];
        caps[1] = caps[0];
        assert!(CpuMappingRequest::new(&caps, scope.queue_cpu_bases[0]).is_none());
        assert!(CpuMappingRequest::new(&scope.queue_caps[0], 1).is_none());
        assert!(CpuMappingRequest::new(&[], scope.queue_cpu_bases[0]).is_none());
    }
    #[test]
    fn positive_dma_scope_must_equal_the_retained_armed_device() {
        let scope = scope();
        let manager = Manager::new();
        let mut io = Model::new(scope.mappings);
        manager.prepare_with(scope, receiver(), &mut io).unwrap();
        manager.prepare_positive_window_with(0, &mut io).unwrap();
        manager.arm_with(&mut io).unwrap();
        let data = super::super::endpoint_queue::StatusDmaObservation {
            nonce: 17,
            backend_incarnation: 7,
            endpoint: 24,
            endpoint_resource: 0xf0000100,
            endpoint_generation: 10,
            mapping_generation: 30,
            address_incarnation: 8,
            used_before: 1,
            used_after: 1,
            used_id: 0,
            used_length: 8,
            raw_digest: abi::proof::Digest256::from_bytes([2; 32]),
        };
        assert!(manager.matches_dma(&data));
        for case in 0..10 {
            let mut changed = data;
            match case {
                0 => changed.nonce += 1,
                1 => changed.backend_incarnation += 1,
                2 => changed.endpoint += 1,
                3 => changed.endpoint_resource += 1,
                4 => changed.endpoint_generation += 1,
                5 => changed.mapping_generation += 1,
                6 => changed.address_incarnation += 1,
                7 => changed.used_length = 0,
                8 => changed.used_id = 1,
                _ => changed.raw_digest = abi::proof::Digest256::zero(),
            };
            assert!(!manager.matches_dma(&changed));
        }
    }
    #[test]
    fn guards_precede_fences_and_reverse_known_cancels_precede_revoke() {
        let s = scope();
        let m = Manager::new();
        let mut io = Model::new(s.mappings);
        m.prepare_with(s, receiver(), &mut io).unwrap();
        assert_eq!(m.snapshot().phase, Some(Phase::Fenced));
        assert_eq!(m.snapshot().calls, 18);
        assert_eq!(
            &io.log[10..14],
            &[
                Step::ProtectQueues(0),
                Step::ProtectGuard(0),
                Step::ProtectQueues(1),
                Step::ProtectGuard(1)
            ]
        );
        assert_eq!(
            &io.log[14..],
            &[
                Step::Prepare(0),
                Step::ObservePrepared(0),
                Step::Prepare(1),
                Step::ObservePrepared(1)
            ]
        );
        assert!(m.blocks_receiver(5));
        assert!(!m.blocks_receiver(6));
        assert!(!m.can_retire());
        m.cancel_with(&mut io).unwrap();
        assert_eq!(
            &io.log[18..],
            &[
                Step::Cancel(1),
                Step::ObserveCancelled(1),
                Step::Cancel(0),
                Step::ObserveCancelled(0),
                Step::UnprojectGuard(1),
                Step::Revoke(1),
                Step::UnprojectGuard(0),
                Step::Revoke(0)
            ]
        );
        assert!(m.can_retire());
        assert!(!m.blocks_receiver(5));
        assert_eq!(m.snapshot().calls, 26);
        m.cancel_with(&mut io).unwrap();
        assert_eq!(io.log.len(), 26);
        assert_eq!(m.prepare_with(s, receiver(), &mut io), Err(Error::Replay));
    }
    #[test]
    fn actual_window_caller_is_one_use_and_only_exact_ready_data_allows_unarmed_cancel() {
        let s = scope();
        let m = Manager::new();
        let mut io = Model::new(s.mappings);
        m.prepare_with(s, receiver(), &mut io).unwrap();
        m.prepare_positive_window_with(0, &mut io).unwrap();
        assert_eq!(m.snapshot().phase, Some(Phase::WindowReady));
        assert_eq!(
            &io.log[18..],
            &[Step::PositiveWindow(0), Step::ObserveWindow(0)]
        );
        let before = io.log.len();
        assert!(m.prepare_positive_window_with(0, &mut io).is_err());
        assert_eq!(io.log.len(), before);
        m.cancel_with(&mut io).unwrap();
        assert!(m.can_retire());
        assert_eq!(io.log.len(), 28);
    }
    #[test]
    fn window_failure_interruption_or_wrong_output_keeps_original_requests_and_forbids_replay() {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        for interrupted in [false, true] {
            for failure in 18..20 {
                let s = scope();
                let m = Manager::new();
                let mut io = Model::new(s.mappings);
                m.prepare_with(s, receiver(), &mut io).unwrap();
                if interrupted {
                    io.panic = Some(failure);
                } else {
                    io.fail = Some(failure);
                }
                let result = catch_unwind(AssertUnwindSafe(|| {
                    m.prepare_positive_window_with(0, &mut io)
                }));
                if interrupted {
                    assert!(result.is_err());
                } else {
                    assert_eq!(result.unwrap(), Err(Error::Unknown));
                }
                let held = m.owner.lock().as_ref().unwrap().clone();
                assert_eq!(
                    held.state.lock().requests[8].unwrap().operation,
                    a::DEVICE_POSITIVE_WINDOW
                );
                assert!(m.blocks_receiver(5));
                let n = io.log.len();
                assert!(m.prepare_positive_window_with(0, &mut io).is_err());
                assert!(m.cancel_with(&mut io).is_err());
                assert_eq!(io.log.len(), n);
            }
        }
        let s = scope();
        let m = Manager::new();
        let mut io = Model::new(s.mappings);
        m.prepare_with(s, receiver(), &mut io).unwrap();
        io.wrong = 2;
        assert_eq!(
            m.prepare_positive_window_with(0, &mut io),
            Err(Error::Unknown)
        );
        assert_eq!(m.snapshot().pending, Some(Step::ObserveWindow(0)));
        assert!(!m.can_retire());
    }
    #[test]
    fn every_effect_failure_keeps_original_custody_and_forbids_later_effects() {
        for failed in 0..26 {
            let s = scope();
            let m = Manager::new();
            let mut io = Model::new(s.mappings);
            io.fail = Some(failed);
            let result = m.prepare_with(s, receiver(), &mut io);
            if failed < 18 {
                assert!(result.is_err());
            } else {
                result.unwrap();
                assert!(m.cancel_with(&mut io).is_err());
            }
            assert_eq!(m.snapshot().phase, Some(Phase::Unknown));
            assert_eq!(m.snapshot().pending, io.log.last().copied());
            assert!(m.blocks_receiver(5));
            assert!(!m.can_retire());
            let before = io.log.len();
            assert!(m.prepare_with(s, receiver(), &mut io).is_err());
            assert!(m.cancel_with(&mut io).is_err());
            assert_eq!(io.log.len(), before);
        }
    }
    #[test]
    fn every_interruption_keeps_pending_claim_request_and_output_cells() {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        for interrupted in 0..26 {
            let s = scope();
            let m = Manager::new();
            let mut io = Model::new(s.mappings);
            io.panic = Some(interrupted);
            assert!(
                catch_unwind(AssertUnwindSafe(|| {
                    m.prepare_with(s, receiver(), &mut io).unwrap();
                    m.cancel_with(&mut io).unwrap();
                }))
                .is_err()
            );
            assert_eq!(m.snapshot().pending, io.log.last().copied());
            assert!(m.blocks_receiver(5));
            let before = io.log.len();
            assert!(m.prepare_with(s, receiver(), &mut io).is_err());
            assert!(m.cancel_with(&mut io).is_err());
            assert_eq!(io.log.len(), before);
        }
    }
    #[test]
    fn alias_is_rejected_before_claim_or_cpu_write() {
        for alias in [1, 2] {
            let s = scope();
            let m = Manager::new();
            let mut io = Model::new(s.mappings);
            io.alias = alias;
            assert_eq!(m.prepare_with(s, receiver(), &mut io), Err(Error::Unknown));
            let slot = usize::from(alias == 2);
            assert_eq!(m.snapshot().pending, Some(Step::Allocate(slot)));
            assert_eq!(io.log.last(), Some(&Step::Allocate(slot)));
        }
    }
    #[test]
    fn claim_and_observation_mismatch_cannot_open_retirement() {
        for wrong in 1..=10 {
            let s = scope();
            let m = Manager::new();
            let mut io = Model::new(s.mappings);
            io.wrong = wrong;
            let result = m.prepare_with(s, receiver(), &mut io);
            if wrong == 10 {
                result.unwrap();
                assert!(m.cancel_with(&mut io).is_err());
            } else {
                assert!(result.is_err());
            }
            assert!(!m.can_retire());
            assert!(m.blocks_receiver(5));
            assert_eq!(m.snapshot().phase, Some(Phase::Unknown));
            let before = io.log.len();
            assert!(m.cancel_with(&mut io).is_err());
            assert_eq!(io.log.len(), before);
        }
    }
    #[test]
    fn invalid_scope_is_effect_free_and_no_attempt_has_no_cleanup() {
        let mut s = scope();
        s.nonce = 0;
        let m = Manager::new();
        let mut io = Model::new(s.mappings);
        assert_eq!(
            m.prepare_with(s, receiver(), &mut io),
            Err(Error::InvalidScope)
        );
        m.cancel_with(&mut io).unwrap();
        assert!(io.log.is_empty());
        assert_eq!(m.snapshot().phase, None);
        let mut bad = scope();
        bad.bindings[0] = bad.root;
        assert_eq!(
            m.prepare_with(bad, receiver(), &mut io),
            Err(Error::InvalidScope)
        );
        assert!(io.log.is_empty());
    }
}
