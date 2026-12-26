//! Retained Orchestrator pre-commit CPU projection custody. Descriptive token
//! bytes never replace Kernel authentication or the original ProcCap owner.
use abi::{capability::CapToken, endpoint_mmio as mmio, iommu_control as wire};
use libos_common::input_lifecycle::RetirementProgressV1;
use libos_common::namespace_plan::{IommuBindingGrantV2, NamespaceProvisioningPlan};
use spin::Mutex;

use super::endpoint_class::{EndpointClass, GRAPHICS, INPUT, NETWORK, STORAGE};

#[cfg(test)]
#[path = "input_projection_reader_tests.rs"]
mod reader_tests;

const MAX_MEMBERS: usize = INPUT.count + GRAPHICS.count;
const BASE: u64 = 0x0000_0003_3600_0000;
const STRIDE: u64 = mmio::MAX_PAGES as u64 * 4096;

pub(super) fn virtual_start_for_slot(slot: usize) -> Option<u64> {
    (slot < MAX_MEMBERS).then_some(BASE + slot as u64 * STRIDE)
}

#[derive(Clone, Copy)]
pub(super) struct GraphicsOperand {
    pub endpoint: wire::Reply,
    pub window: crate::virtio_pci_transport::ProjectionPlan,
    pub binding: IommuBindingGrantV2,
}
#[derive(Clone, Copy)]
pub(super) struct StorageOperand {
    pub endpoint: wire::Reply,
    pub window: crate::virtio_pci_transport::ProjectionPlan,
    pub binding: IommuBindingGrantV2,
}

pub(super) struct Operands {
    pub root: CapToken,
    pub endpoints: [wire::Reply; INPUT.count],
    pub windows: [crate::virtio_pci_transport::ProjectionPlan; INPUT.count],
    pub bindings: [IommuBindingGrantV2; INPUT.count],
    pub graphics: Option<GraphicsOperand>,
}
impl Operands {
    fn member_count(&self) -> usize {
        INPUT.count + usize::from(self.graphics.is_some())
    }
    fn member(
        &self,
        slot: usize,
    ) -> Option<(
        wire::Reply,
        crate::virtio_pci_transport::ProjectionPlan,
        IommuBindingGrantV2,
    )> {
        if slot < INPUT.count {
            Some((
                self.endpoints[slot],
                self.windows[slot],
                self.bindings[slot],
            ))
        } else if slot == INPUT.count {
            self.graphics
                .map(|graphics| (graphics.endpoint, graphics.window, graphics.binding))
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProjectionError {
    InvalidScope,
    Replay,
    NotReady,
    Unknown { operation: usize, status: isize },
    DescriptorMismatch,
}

fn validate_display_binding_inventory(
    target_pid: Option<u32>,
    namespace: u32,
    grants: &[IommuBindingGrantV2],
) -> Result<[IommuBindingGrantV2; INPUT.count], ProjectionError> {
    if target_pid != Some(INPUT.binding_receiver_pid)
        || namespace == abi::namespace::NAMESPACE_UNBOUND
        || !(INPUT.count..=INPUT.count + 1).contains(&grants.len())
    {
        return Err(ProjectionError::InvalidScope);
    }
    let root = grants[0].controller_root;
    let mut selected = [None; INPUT.count];
    let mut input_count = 0;
    let mut display_count = 0;
    for (index, grant) in grants.iter().copied().enumerate() {
        if !grant.canonical()
            || grant.controller_root != root
            || grant.binding.res_id == root.res_id
            || grants[..index].iter().any(|prior| {
                prior.binding.res_id == grant.binding.res_id
                    || prior.endpoint == grant.endpoint
                    || prior.hardware_domain == grant.hardware_domain
            })
        {
            return Err(ProjectionError::InvalidScope);
        }
        match grant.purpose {
            purpose if purpose == INPUT.purpose && input_count < INPUT.count => {
                selected[input_count] = Some(grant);
                input_count += 1;
            }
            purpose if purpose == GRAPHICS.purpose && display_count < GRAPHICS.count => {
                display_count += 1
            }
            _ => return Err(ProjectionError::InvalidScope),
        }
    }
    let [Some(first), Some(second)] = selected else {
        return Err(ProjectionError::InvalidScope);
    };
    Ok([first, second])
}

/// Validate the whole current Display cohort before selecting its INPUT pair.
/// The caller must still bind the complete immutable plan and real Kernel Root.
pub(crate) fn display_input_bindings(
    plan: &NamespaceProvisioningPlan,
) -> Result<[IommuBindingGrantV2; INPUT.count], ProjectionError> {
    validate_display_binding_inventory(
        plan.bootstrap_reserved_target_pid(),
        plan.namespace_config().pid.raw(),
        plan.iommu_bindings(),
    )
}
pub(super) fn display_graphics_binding(
    plan: &NamespaceProvisioningPlan,
) -> Result<Option<IommuBindingGrantV2>, ProjectionError> {
    display_input_bindings(plan)?;
    Ok(plan
        .iommu_bindings()
        .iter()
        .copied()
        .find(|grant| grant.purpose == GRAPHICS.purpose))
}

pub(super) fn peripheral_binding(
    plan: &NamespaceProvisioningPlan,
    class: EndpointClass,
) -> Result<IommuBindingGrantV2, ProjectionError> {
    let [grant] = plan.iommu_bindings() else {
        return Err(ProjectionError::InvalidScope);
    };
    if plan.bootstrap_reserved_target_pid() != Some(class.binding_receiver_pid)
        || plan.namespace_config().pid.raw() == abi::namespace::NAMESPACE_UNBOUND
        || plan.input_lifecycle().is_some()
        || !grant.canonical()
        || grant.purpose != class.purpose
        || grant.binding.res_id == grant.controller_root.res_id
    {
        return Err(ProjectionError::InvalidScope);
    }
    Ok(*grant)
}

enum ProjectionScope {
    Display(Operands),
    Peripheral(StorageOperand, EndpointClass),
}

impl ProjectionScope {
    fn matches_bindings(&self, plan: &NamespaceProvisioningPlan) -> bool {
        match self {
            Self::Display(operands) => {
                display_input_bindings(plan).ok() == Some(operands.bindings)
                    && display_graphics_binding(plan).ok()
                        == Some(operands.graphics.map(|graphics| graphics.binding))
            }
            Self::Peripheral(storage, class) => {
                peripheral_binding(plan, *class) == Ok(storage.binding)
            }
        }
    }

    fn root(&self) -> CapToken {
        match self {
            Self::Display(operands) => operands.root,
            Self::Peripheral(storage, _) => storage.binding.controller_root,
        }
    }

    fn member_count(&self) -> usize {
        match self {
            Self::Display(operands) => operands.member_count(),
            Self::Peripheral(..) => 1,
        }
    }

    fn class(&self, slot: usize) -> EndpointClass {
        match self {
            Self::Display(_) if slot < INPUT.count => INPUT,
            Self::Display(_) => GRAPHICS,
            Self::Peripheral(_, class) => *class,
        }
    }

    fn member(
        &self,
        slot: usize,
    ) -> Option<(
        wire::Reply,
        crate::virtio_pci_transport::ProjectionPlan,
        IommuBindingGrantV2,
    )> {
        match self {
            Self::Display(operands) => operands.member(slot),
            Self::Peripheral(storage, _) if slot == 0 => {
                Some((storage.endpoint, storage.window, storage.binding))
            }
            Self::Peripheral(..) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Prepared,
    Bound,
    Projecting,
    Projected,
    Retiring,
    Retired,
    Quarantined,
}

#[derive(Clone, Copy)]
pub(crate) enum Operation {
    Project(mmio::ProjectRequest),
    Query(mmio::QueryTargetRequest),
    Unproject(mmio::UnprojectRequest),
}
impl Operation {
    fn code(self) -> usize {
        match self {
            Self::Project(_) => mmio::PROJECT,
            Self::Query(_) => mmio::QUERY_TARGET,
            Self::Unproject(_) => mmio::UNPROJECT,
        }
    }
}

pub(crate) struct Outcome {
    pub status: isize,
    pub descriptor: mmio::Descriptor,
}

struct Owned {
    phase: Phase,
    target_root: Option<CapToken>,
    pending: Option<Operation>,
    observed_status: Option<isize>,
    observed_descriptor: Option<mmio::Descriptor>,
    descriptors: [Option<mmio::Descriptor>; MAX_MEMBERS],
    calls: u32,
    completed_calls: u32,
    retirement_call_active: bool,
}

struct ProjectionRetirementCall<'a> {
    owner: &'a EndpointProjectionOwner,
    returned: bool,
}
impl Drop for ProjectionRetirementCall<'_> {
    fn drop(&mut self) {
        if !self.returned {
            let mut owned = self.owner.owned.lock();
            owned.retirement_call_active = false;
            owned.phase = Phase::Quarantined;
        }
    }
}

enum RetirementStep {
    Advanced,
    Deferred,
    Retired,
}

/// The cleanup slot retains this same owner before its first effect and never
/// removes it while unresolved. No Drop-driven syscall or scalar-root recovery.
pub(crate) struct EndpointProjectionOwner {
    operands: ProjectionScope,
    plan_digest: abi::proof::Digest256,
    target_pid: u32,
    owned: Mutex<Owned>,
}

impl EndpointProjectionOwner {
    pub(super) fn prepare(
        operands: Operands,
        plan: &NamespaceProvisioningPlan,
    ) -> Result<Self, ProjectionError> {
        Self::prepare_scoped(ProjectionScope::Display(operands), plan)
    }

    pub(super) fn prepare_storage(
        operand: StorageOperand,
        plan: &NamespaceProvisioningPlan,
    ) -> Result<Self, ProjectionError> {
        let class = match plan.bootstrap_reserved_target_pid() {
            Some(pid) if pid == STORAGE.binding_receiver_pid => STORAGE,
            Some(pid) if pid == NETWORK.binding_receiver_pid => NETWORK,
            _ => return Err(ProjectionError::InvalidScope),
        };
        Self::prepare_scoped(ProjectionScope::Peripheral(operand, class), plan)
    }

    fn prepare_scoped(
        operands: ProjectionScope,
        plan: &NamespaceProvisioningPlan,
    ) -> Result<Self, ProjectionError> {
        let root = operands.root();
        if !operands.matches_bindings(plan) || !wire::dma_binding_selector_v2_canonical(root) {
            return Err(ProjectionError::InvalidScope);
        }
        for slot in 0..operands.member_count() {
            let (ep, window, binding) =
                operands.member(slot).ok_or(ProjectionError::InvalidScope)?;
            let class = operands.class(slot);
            if !ep.canonical()
                || ep.kind != wire::KIND_ENDPOINT
                || !wire::dma_binding_selector_v2_canonical(ep.capability)
                || ep.endpoint_generation == 0
                || binding.controller_root != root
                || binding.endpoint != ep.endpoint
                || binding.purpose != class.purpose
                || !class.matches(ep.vendor_id, ep.device_id)
                || window.bar >= 6
                || window.bar_offset % 4096 != 0
                || window.byte_len == 0
                || window.byte_len % 4096 != 0
                || window.byte_len > STRIDE
                || window.bar_offset.checked_add(window.byte_len).is_none()
                || !mmio::canonical_virtual_range(BASE + slot as u64 * STRIDE, window.byte_len)
            {
                return Err(ProjectionError::InvalidScope);
            }
            if (0..slot).any(|prior| {
                operands.member(prior).is_some_and(|(old, _, _)| {
                    old.capability.res_id == ep.capability.res_id || old.endpoint == ep.endpoint
                })
            }) {
                return Err(ProjectionError::InvalidScope);
            }
        }
        let target_pid = operands.class(0).binding_receiver_pid;
        Ok(Self {
            operands,
            plan_digest: libos_common::initial_image_registration::initial_image_plan_digest_v1(
                plan,
            ),
            target_pid,
            owned: Mutex::new(Owned {
                phase: Phase::Prepared,
                target_root: None,
                pending: None,
                observed_status: None,
                observed_descriptor: None,
                descriptors: [None; MAX_MEMBERS],
                calls: 0,
                completed_calls: 0,
                retirement_call_active: false,
            }),
        })
    }

    pub(crate) fn target_pid(&self) -> u32 {
        self.target_pid
    }
    pub(crate) fn plan_digest(&self) -> abi::proof::Digest256 {
        self.plan_digest
    }

    fn matches_plan(&self, plan: &NamespaceProvisioningPlan) -> bool {
        plan.bootstrap_reserved_target_pid() == Some(self.target_pid)
            && self.operands.matches_bindings(plan)
            && libos_common::initial_image_registration::initial_image_plan_digest_v1(plan)
                == self.plan_digest
    }

    #[cfg(test)]
    fn display_operands(&self) -> &Operands {
        match &self.operands {
            ProjectionScope::Display(operands) => operands,
            ProjectionScope::Peripheral(..) => panic!("expected a Display fixture"),
        }
    }

    pub(crate) fn prepared_for_creation_plan(&self, plan: &NamespaceProvisioningPlan) -> bool {
        let owned = self.owned.lock();
        self.matches_plan(plan)
            && owned.phase == Phase::Prepared
            && owned.target_root.is_none()
            && owned.pending.is_none()
            && owned.calls == 0
    }

    pub(crate) fn bind_created_root(
        &self,
        actual_root: CapToken,
        plan: &NamespaceProvisioningPlan,
    ) -> Result<(), ProjectionError> {
        let mut owned = self.owned.lock();
        if owned.phase != Phase::Prepared {
            return Err(ProjectionError::Replay);
        }
        if !self.matches_plan(plan)
            || actual_root.res_id
                != abi::capability::ResId::make(abi::proc::ENV_ROOT_RESOURCE_TYPE, self.target_pid)
                    .0
            || actual_root.rights != abi::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1
            || actual_root.mac == 0
        {
            return Err(ProjectionError::InvalidScope);
        }
        owned.target_root = Some(actual_root);
        owned.phase = Phase::Bound;
        Ok(())
    }

    pub(crate) fn matches_created_root(
        &self,
        root: CapToken,
        plan: &NamespaceProvisioningPlan,
    ) -> bool {
        self.matches_plan(plan) && self.owned.lock().target_root == Some(root)
    }

    /// Actual successful QUERY_TARGET descriptors retained by this owner.
    /// Their incarnation is data; the held Proc/Root remains the authority.
    pub(crate) fn projected_incarnation(&self, root: CapToken) -> Result<u64, ProjectionError> {
        let owned = self.owned.lock();
        if owned.phase != Phase::Projected
            || owned.pending.is_some()
            || owned.target_root != Some(root)
        {
            return Err(ProjectionError::NotReady);
        }
        let first = owned.descriptors[0].ok_or(ProjectionError::NotReady)?;
        for slot in 0..self.operands.member_count() {
            let descriptor = owned.descriptors[slot].ok_or(ProjectionError::NotReady)?;
            let (endpoint, window, _) = self
                .operands
                .member(slot)
                .ok_or(ProjectionError::InvalidScope)?;
            if !descriptor.canonical()
                || descriptor.permissions != 3
                || descriptor.address_space_incarnation != first.address_space_incarnation
                || descriptor.endpoint_resource != endpoint.capability.res_id
                || descriptor.endpoint != endpoint.endpoint
                || descriptor.endpoint_incarnation != endpoint.endpoint_generation
                || descriptor.byte_len != window.byte_len
                || descriptor.virtual_start
                    != virtual_start_for_slot(slot).ok_or(ProjectionError::InvalidScope)?
            {
                return Err(ProjectionError::DescriptorMismatch);
            }
        }
        Ok(first.address_space_incarnation)
    }

    fn invoke(
        &self,
        operation: Operation,
        call: &mut impl FnMut(&Operation) -> Outcome,
    ) -> Result<Outcome, ProjectionError> {
        {
            let mut owned = self.owned.lock();
            if !matches!(owned.phase, Phase::Projecting | Phase::Retiring)
                || owned.pending.is_some()
                || owned.completed_calls >= self.operands.member_count() as u32 * 3
            {
                return Err(ProjectionError::Replay);
            }
            let next_call = owned.calls.checked_add(1).ok_or(ProjectionError::Replay)?;
            owned.pending = Some(operation);
            owned.observed_status = None;
            owned.observed_descriptor = None;
            owned.calls = next_call;
        }
        let outcome = call(&operation); // no owner or cleanup-ledger lock
        let mut owned = self.owned.lock();
        owned.observed_status = Some(outcome.status);
        owned.observed_descriptor = Some(outcome.descriptor);
        if matches!(operation, Operation::Unproject(_))
            && mmio::unproject_outcome(outcome.status)
                == mmio::UnprojectOutcome::DeferredReadersActive
        {
            // A typed no-mapping-mutation admission consumes neither the held
            // descriptor nor its planned successful operation. Generic Busy
            // and every unexpected nonzero still take the Unknown branch.
            owned.pending = None;
            return Ok(outcome);
        }
        if outcome.status != 0 {
            owned.phase = Phase::Quarantined;
            return Err(ProjectionError::Unknown {
                operation: operation.code(),
                status: outcome.status,
            });
        }
        owned.completed_calls += 1; // bounded by the pre-call 2N+N check
        // The phase-specific validator consumes pending only after all checks.
        Ok(outcome)
    }

    pub(crate) fn project_all_with(
        &self,
        mut call: impl FnMut(&Operation) -> Outcome,
    ) -> Result<(), ProjectionError> {
        let target_root = {
            let mut owned = self.owned.lock();
            if owned.phase != Phase::Bound || owned.pending.is_some() {
                return Err(ProjectionError::Replay);
            }
            let target = owned.target_root.ok_or(ProjectionError::NotReady)?;
            owned.phase = Phase::Projecting;
            target
        };
        for slot in 0..self.operands.member_count() {
            let (endpoint, window, _) = self
                .operands
                .member(slot)
                .ok_or(ProjectionError::InvalidScope)?;
            let virtual_start =
                virtual_start_for_slot(slot).ok_or(ProjectionError::InvalidScope)?;
            let request = mmio::ProjectRequest {
                version: mmio::VERSION,
                size: core::mem::size_of::<mmio::ProjectRequest>() as u16,
                flags: 0,
                iommu_root: self.operands.root(),
                endpoint: endpoint.capability,
                target_root,
                bar_index: window.bar,
                permissions: 3,
                bar_offset: window.bar_offset,
                byte_len: window.byte_len,
                target_va: virtual_start,
            };
            self.invoke(Operation::Project(request), &mut call)?;
            self.owned.lock().pending = None;
            let query = mmio::QueryTargetRequest {
                version: mmio::VERSION,
                size: core::mem::size_of::<mmio::QueryTargetRequest>() as u16,
                flags: 0,
                iommu_root: self.operands.root(),
                endpoint: endpoint.capability,
                target_root,
                virtual_start,
            };
            let outcome = self.invoke(Operation::Query(query), &mut call)?;
            let descriptor = outcome.descriptor;
            let mut owned = self.owned.lock();
            if !descriptor.canonical()
                || descriptor.endpoint_resource != endpoint.capability.res_id
                || descriptor.endpoint != endpoint.endpoint
                || descriptor.endpoint_incarnation != endpoint.endpoint_generation
                || descriptor.virtual_start != virtual_start
                || descriptor.byte_len != window.byte_len
                || descriptor.permissions != request.permissions
                || owned
                    .descriptors
                    .iter()
                    .flatten()
                    .any(|d| d.address_space_incarnation != descriptor.address_space_incarnation)
            {
                owned.phase = Phase::Quarantined;
                return Err(ProjectionError::DescriptorMismatch);
            }
            owned.descriptors[slot] = Some(descriptor);
            owned.pending = None;
        }
        self.owned.lock().phase = Phase::Projected;
        Ok(())
    }

    pub(crate) fn retire_exact_with(
        &self,
        mut call: impl FnMut(&Operation) -> Outcome,
    ) -> Result<RetirementProgressV1, ProjectionError> {
        // The precommit caller can drain different successful members in one
        // bounded call. A Deferred member is never re-admitted in this loop.
        for _ in 0..self.operands.member_count() {
            match self.retire_one_with(&mut call)? {
                RetirementStep::Advanced => {}
                RetirementStep::Deferred => return Ok(RetirementProgressV1::Pending),
                RetirementStep::Retired => return Ok(RetirementProgressV1::Complete),
            }
        }
        Err(ProjectionError::NotReady)
    }

    fn retire_one_with(
        &self,
        mut call: impl FnMut(&Operation) -> Outcome,
    ) -> Result<RetirementStep, ProjectionError> {
        let (target_root, slot, descriptor) = {
            let mut owned = self.owned.lock();
            if owned.phase == Phase::Retired {
                return Ok(RetirementStep::Retired);
            }
            if !matches!(
                owned.phase,
                Phase::Bound | Phase::Projected | Phase::Retiring
            ) || owned.pending.is_some()
                || owned.retirement_call_active
            {
                return Err(ProjectionError::NotReady);
            }
            let root = owned.target_root.ok_or(ProjectionError::NotReady)?;
            owned.phase = Phase::Retiring;
            let Some((slot, descriptor)) = (0..self.operands.member_count())
                .rev()
                .find_map(|slot| owned.descriptors[slot].map(|descriptor| (slot, descriptor)))
            else {
                owned.phase = Phase::Retired;
                return Ok(RetirementStep::Retired);
            };
            owned.retirement_call_active = true;
            (root, slot, descriptor)
        };
        let mut active = ProjectionRetirementCall {
            owner: self,
            returned: false,
        };
        let request = mmio::UnprojectRequest {
            version: mmio::VERSION,
            size: core::mem::size_of::<mmio::UnprojectRequest>() as u16,
            flags: 0,
            iommu_root: self.operands.root(),
            endpoint: self
                .operands
                .member(slot)
                .ok_or(ProjectionError::InvalidScope)?
                .0
                .capability,
            target_root,
            generation: descriptor.generation,
        };
        let outcome = self.invoke(Operation::Unproject(request), &mut call)?;
        if mmio::unproject_outcome(outcome.status) == mmio::UnprojectOutcome::DeferredReadersActive
        {
            self.owned.lock().retirement_call_active = false;
            active.returned = true;
            return Ok(RetirementStep::Deferred);
        }
        let mut owned = self.owned.lock();
        owned.descriptors[slot] = None;
        owned.pending = None;
        owned.retirement_call_active = false;
        active.returned = true;
        if owned.descriptors.iter().all(Option::is_none) {
            owned.phase = Phase::Retired;
            Ok(RetirementStep::Retired)
        } else {
            Ok(RetirementStep::Advanced)
        }
    }

    /// Observe only actual returned values around the same retirement body.
    /// This never changes Unknown, the held prefix, or the original Result.
    pub(crate) fn retire_observed_with(
        &self,
        attempt: &libos_common::input_parent_service_diagnostic::Attempt<'_>,
        mut call: impl FnMut(&Operation) -> Outcome,
        mut clock: impl FnMut() -> Option<(u64, u64)>,
    ) -> Result<RetirementProgressV1, ProjectionError> {
        use libos_common::input_parent_service_diagnostic::{
            CounterWindow, ProjectionCall, ProjectionFailure, ProjectionFailureKind as Kind,
        };
        let mut failed_call = None;
        let result = self
            .retire_one_with(|operation| {
                let input = input_pointer(operation) as u64;
                // Immutable already-held operands only; no Kernel/telemetry query.
                let selected = match operation {
                    Operation::Unproject(request) => {
                        (0..self.operands.member_count()).find_map(|slot| {
                            (self.operands.member(slot)?.0.capability == request.endpoint)
                                .then_some((slot, *request))
                        })
                    }
                    _ => None,
                };
                let before = clock();
                let outcome = call(operation);
                let after = clock();
                if outcome.status != 0 {
                    failed_call = selected.map(|(slot, request)| ProjectionCall {
                        slot: slot as u8,
                        operation: operation.code() as u64,
                        input,
                        iommu_root: request.iommu_root.res_id,
                        endpoint: request.endpoint.res_id,
                        target_root: request.target_root.res_id,
                        generation: request.generation,
                        status: outcome.status as i64,
                        window: match (before, after) {
                            (Some((before, hz)), Some((after, hz2)))
                                if hz != 0 && hz == hz2 && before <= after =>
                            {
                                Some(CounterWindow {
                                    before,
                                    after,
                                    frequency: hz,
                                })
                            }
                            _ => None,
                        },
                    });
                }
                outcome
            })
            .map(|step| match step {
                RetirementStep::Advanced | RetirementStep::Deferred => {
                    RetirementProgressV1::Pending
                }
                RetirementStep::Retired => RetirementProgressV1::Complete,
            });
        if let Err(error) = result {
            let (kind, status) = match error {
                ProjectionError::InvalidScope => (Kind::InvalidScope, None),
                ProjectionError::Replay => (Kind::Replay, None),
                ProjectionError::NotReady => (Kind::NotReady, None),
                ProjectionError::DescriptorMismatch => (Kind::DescriptorMismatch, None),
                ProjectionError::Unknown { status, .. } => (Kind::Unknown, Some(status as i64)),
            };
            let call = match error {
                ProjectionError::Unknown { operation, status } => failed_call
                    .filter(|c| c.operation == operation as u64 && c.status == status as i64),
                _ => None,
            };
            attempt.projection_failure(ProjectionFailure { kind, status, call });
        }
        result
    }

    pub(crate) fn is_retired(&self) -> bool {
        self.owned.lock().phase == Phase::Retired
    }
}

fn input_pointer(operation: &Operation) -> usize {
    match operation {
        Operation::Project(r) => r as *const mmio::ProjectRequest as usize,
        Operation::Query(r) => r as *const mmio::QueryTargetRequest as usize,
        Operation::Unproject(r) => r as *const mmio::UnprojectRequest as usize,
    }
}

pub(super) fn retirement_clock() -> Option<(u64, u64)> {
    #[cfg(all(not(test), target_arch = "aarch64", target_os = "none"))]
    {
        let counter: u64;
        let frequency: u64;
        unsafe {
            core::arch::asm!("isb","mrs {counter}, cntpct_el0","mrs {frequency}, cntfrq_el0",counter=out(reg)counter,frequency=out(reg)frequency,options(nostack,preserves_flags));
        }
        Some((counter, frequency))
    }
    #[cfg(not(all(not(test), target_arch = "aarch64", target_os = "none")))]
    {
        None
    }
}

pub(crate) fn invoke_kernel(operation: &Operation) -> Outcome {
    let input = input_pointer(operation);
    #[cfg(all(not(test), target_arch = "aarch64", target_os = "none"))]
    {
        let mut descriptor = mmio::Descriptor::default();
        let output = if matches!(operation, Operation::Query(_)) {
            &mut descriptor as *mut mmio::Descriptor as usize
        } else {
            0
        };
        let status = kagiroi_rt::ask_again::while_closed(|| unsafe {
            kagiroi_rt::sys::raw_syscall3(
                abi::syscall::SYS_EXO_ENDPOINT_MMIO_V1,
                operation.code(),
                input,
                output,
            )
        });
        Outcome { status, descriptor }
    }
    #[cfg(not(all(not(test), target_arch = "aarch64", target_os = "none")))]
    {
        let _ = input;
        Outcome {
            status: -abi::errno::ENOSYS,
            descriptor: mmio::Descriptor::default(),
        }
    }
}

#[cfg(test)]
pub(super) fn fixture() -> (NamespaceProvisioningPlan, CapToken, EndpointProjectionOwner) {
    let controller = super::endpoint_controller::EndpointController::new();
    let mut kernel =
        super::endpoint_controller::tests::ModelKernel::new(&[false, true, false, true]);
    controller.prepare(|r| kernel.invoke(r)).unwrap();
    controller
        .prepare_transport(|r| kernel.read_config(r))
        .unwrap();
    let mut plan = NamespaceProvisioningPlan::root();
    plan.select_bootstrap_reserved_target(libos_common::spawn_policy::DISPLAYOS_PID)
        .unwrap();
    controller.append_display_plan(&mut plan).unwrap();
    let owner =
        EndpointProjectionOwner::prepare(controller.projection_operands(&plan).unwrap(), &plan)
            .unwrap();
    let root = CapToken {
        res_id: abi::capability::ResId::make(
            abi::proc::ENV_ROOT_RESOURCE_TYPE,
            libos_common::spawn_policy::DISPLAYOS_PID,
        )
        .0,
        rights: abi::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1,
        mac: 77,
    };
    (plan, root, owner)
}

#[cfg(test)]
pub(crate) fn modeled_outcome(operation: &Operation) -> Outcome {
    let descriptor = match operation {
        Operation::Query(r) => {
            let slot = ((r.virtual_start - BASE) / STRIDE) as usize;
            mmio::Descriptor {
                version: mmio::VERSION,
                size: 64,
                flags: mmio::DEVICE_NX_FLAGS,
                generation: 100 + slot as u64,
                endpoint_resource: r.endpoint.res_id,
                endpoint: (3 + (r.endpoint.res_id - 0xf0000100)) * 8,
                virtual_start: r.virtual_start,
                byte_len: 16384,
                permissions: 3,
                page_count: 4,
                endpoint_incarnation: 10 + u64::from(r.endpoint.res_id - 0xf0000100),
                address_space_incarnation: 9,
            }
        }
        _ => mmio::Descriptor::default(),
    };
    Outcome {
        status: 0,
        descriptor,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    // Descriptive host operands only; the added DISPLAY entry supplies no
    // Kernel publication, activation or GPU device authority.
    fn graphics_grant(inputs: [IommuBindingGrantV2; INPUT.count]) -> IommuBindingGrantV2 {
        IommuBindingGrantV2 {
            controller_root: inputs[0].controller_root,
            binding: CapToken {
                res_id: 0xf000_0388,
                rights: wire::RIGHTS,
                mac: 19,
            },
            endpoint: 40,
            hardware_domain: 200,
            binding_generation: 99,
            purpose: abi::iommu_bootinfo::PURPOSE_DISPLAY,
        }
    }
    fn plan_with_inventory(grants: &[IommuBindingGrantV2]) -> NamespaceProvisioningPlan {
        let mut plan = NamespaceProvisioningPlan::root();
        plan.select_bootstrap_reserved_target(libos_common::spawn_policy::DISPLAYOS_PID)
            .unwrap();
        for grant in grants {
            plan.add_iommu_binding(*grant).unwrap();
        }
        plan
    }
    fn mixed_fixture(
        position: usize,
    ) -> (NamespaceProvisioningPlan, CapToken, EndpointProjectionOwner) {
        let (controller, mut port) =
            super::super::graphics_controller::tests::fixture(&[true, true, false]);
        controller
            .prepare_graphics_with(
                &super::super::graphics_controller::Controller::graphics(),
                &mut port,
            )
            .unwrap();
        let mut input_plan = NamespaceProvisioningPlan::root();
        input_plan
            .select_bootstrap_reserved_target(libos_common::spawn_policy::DISPLAYOS_PID)
            .unwrap();
        controller.append_display_plan(&mut input_plan).unwrap();
        let inputs = display_input_bindings(&input_plan).unwrap();
        let graphics = display_graphics_binding(&input_plan).unwrap().unwrap();
        let mut inventory = inputs.to_vec();
        inventory.insert(position, graphics);
        let plan = plan_with_inventory(&inventory);
        let operands = controller.projection_operands(&plan).unwrap();
        assert_eq!(operands.bindings, inputs);
        let owner = EndpointProjectionOwner::prepare(operands, &plan).unwrap();
        let root = CapToken {
            res_id: abi::capability::ResId::make(
                abi::proc::ENV_ROOT_RESOURCE_TYPE,
                libos_common::spawn_policy::DISPLAYOS_PID,
            )
            .0,
            rights: abi::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1,
            mac: 77,
        };
        (plan, root, owner)
    }

    #[test]
    fn mixed_inventory_checks_every_entry_before_selecting_input_pair() {
        let (_, _, base) = fixture();
        let inputs = base.display_operands().bindings;
        let graphic = graphics_grant(inputs);
        for position in 0..=2 {
            let mut inventory = inputs.to_vec();
            inventory.insert(position, graphic);
            assert_eq!(
                validate_display_binding_inventory(Some(2), 0, &inventory),
                Ok(inputs)
            );
            assert_eq!(
                crate::iommu_bootstrap::display_input_bindings(&plan_with_inventory(&inventory)),
                Ok(inputs)
            );
            for fault in 0..10 {
                let mut bad = inventory.clone();
                match fault {
                    0 => bad[position].purpose = 99,
                    1 => bad[position].binding = inputs[0].binding,
                    2 => bad[position].endpoint = inputs[0].endpoint,
                    3 => bad[position].hardware_domain = inputs[0].hardware_domain,
                    4 => bad[position].controller_root.mac += 1,
                    5 => bad[position].binding.res_id = inputs[0].controller_root.res_id,
                    6 => {
                        bad.iter_mut()
                            .find(|g| g.purpose == abi::iommu_bootinfo::PURPOSE_INPUT)
                            .unwrap()
                            .purpose = abi::iommu_bootinfo::PURPOSE_DISPLAY
                    }
                    7 => bad[position].purpose = abi::iommu_bootinfo::PURPOSE_INPUT,
                    8 => bad[position].binding.mac = 0,
                    _ => bad[position].binding_generation = 0,
                }
                assert_eq!(
                    validate_display_binding_inventory(Some(2), 0, &bad),
                    Err(ProjectionError::InvalidScope)
                );
            }
            for target in [None, Some(0), Some(1), Some(3)] {
                assert_eq!(
                    validate_display_binding_inventory(target, 0, &inventory),
                    Err(ProjectionError::InvalidScope)
                );
            }
            assert_eq!(
                validate_display_binding_inventory(
                    Some(2),
                    abi::namespace::NAMESPACE_UNBOUND,
                    &inventory
                ),
                Err(ProjectionError::InvalidScope)
            );
        }
        assert_eq!(
            validate_display_binding_inventory(Some(2), 0, &[]),
            Err(ProjectionError::InvalidScope)
        );
        assert_eq!(
            validate_display_binding_inventory(Some(2), 0, &inputs[..1]),
            Err(ProjectionError::InvalidScope)
        );
        let mut too_many = inputs.to_vec();
        too_many.extend_from_slice(&[graphic, graphic]);
        assert_eq!(
            validate_display_binding_inventory(Some(2), 0, &too_many),
            Err(ProjectionError::InvalidScope)
        );
    }

    #[test]
    fn mixed_projection_keeps_full_plan_digest_across_graphics_change_delete_or_addition() {
        let (plan, root, owner) = mixed_fixture(1);
        assert!(owner.prepared_for_creation_plan(&plan));
        let inputs = display_input_bindings(&plan).unwrap();
        for field in 0..4 {
            let mut changed = plan.iommu_bindings().to_vec();
            let graphics = changed
                .iter_mut()
                .find(|g| g.purpose == abi::iommu_bootinfo::PURPOSE_DISPLAY)
                .unwrap();
            match field {
                0 => graphics.binding.res_id += 1,
                1 => graphics.endpoint += 16,
                2 => graphics.hardware_domain += 1,
                _ => graphics.binding_generation += 1,
            }
            let changed = plan_with_inventory(&changed);
            assert_eq!(display_input_bindings(&changed), Ok(inputs));
            assert!(!owner.prepared_for_creation_plan(&changed));
            assert_eq!(
                owner.bind_created_root(root, &changed),
                Err(ProjectionError::InvalidScope)
            );
        }
        let deleted = plan_with_inventory(&inputs);
        assert_eq!(display_input_bindings(&deleted), Ok(inputs));
        assert!(!owner.prepared_for_creation_plan(&deleted));
        assert_eq!(
            owner.bind_created_root(root, &deleted),
            Err(ProjectionError::InvalidScope)
        );
        let mut additional = plan.iommu_bindings().to_vec();
        let mut extra = graphics_grant(inputs);
        extra.binding.res_id += 2;
        extra.endpoint += 24;
        extra.hardware_domain += 2;
        additional.push(extra);
        let additional = plan_with_inventory(&additional);
        assert!(!owner.prepared_for_creation_plan(&additional));
        assert_eq!(
            owner.bind_created_root(root, &additional),
            Err(ProjectionError::InvalidScope)
        );
        let (_, original_root, original) = fixture();
        assert!(!original.prepared_for_creation_plan(&plan));
        assert_eq!(
            original.bind_created_root(original_root, &plan),
            Err(ProjectionError::InvalidScope)
        );
        assert_eq!(owner.owned.lock().calls, 0);
        assert_eq!(original.owned.lock().calls, 0);
        assert_eq!(owner.owned.lock().phase, Phase::Prepared);
        owner.bind_created_root(root, &plan).unwrap();
        assert!(owner.matches_created_root(root, &plan));
    }

    #[test]
    fn mixed_projection_interleaved_graphics_never_selects_gpu_as_input_window() {
        for position in 0..=2 {
            let (plan, root, owner) = mixed_fixture(position);
            owner.bind_created_root(root, &plan).unwrap();
            let mut endpoints = Vec::new();
            owner
                .project_all_with(|operation| {
                    match operation {
                        Operation::Project(r) => endpoints.push(r.endpoint.res_id),
                        Operation::Query(r) => endpoints.push(r.endpoint.res_id),
                        _ => panic!("not a projection"),
                    }
                    modeled_outcome(operation)
                })
                .unwrap();
            let first = owner.display_operands().endpoints[0].capability.res_id;
            let second = owner.display_operands().endpoints[1].capability.res_id;
            let graphics = owner
                .display_operands()
                .graphics
                .unwrap()
                .endpoint
                .capability
                .res_id;
            assert_eq!(
                endpoints,
                [first, first, second, second, graphics, graphics]
            );
            assert_eq!(owner.projected_incarnation(root), Ok(9));
            assert!(owner.matches_created_root(root, &plan));
            let mut generations = Vec::new();
            owner
                .retire_exact_with(|operation| {
                    if let Operation::Unproject(request) = operation {
                        generations.push(request.generation);
                    }
                    modeled_outcome(operation)
                })
                .unwrap();
            assert_eq!(generations, [102, 101, 100]);
            assert_eq!(owner.owned.lock().calls, 9);
            assert!(owner.is_retired());
        }
    }

    #[test]
    fn full_three_views_keep_unknown_prefix_at_each_of_nine_effects_without_replay() {
        for failure in 0..9 {
            let (plan, root, owner) = mixed_fixture(1);
            owner.bind_created_root(root, &plan).unwrap();
            let mut calls = 0;
            let mut invoke = |operation: &Operation| {
                assert!(owner.owned.try_lock().is_some());
                let mut outcome = modeled_outcome(operation);
                if calls == failure {
                    outcome.status = -abi::errno::EIO;
                }
                calls += 1;
                outcome
            };
            let projected = owner.project_all_with(&mut invoke);
            if failure < 6 {
                assert!(projected.is_err());
            } else {
                projected.unwrap();
                assert!(owner.retire_exact_with(&mut invoke).is_err());
            }
            assert_eq!(calls, failure + 1);
            let held = owner.owned.lock();
            assert_eq!(held.phase, Phase::Quarantined);
            assert!(held.pending.is_some());
            assert_eq!(held.target_root, Some(root));
            assert_eq!(held.observed_status, Some(-abi::errno::EIO));
            assert!(held.observed_descriptor.is_some());
            drop(held);
            assert!(
                owner
                    .project_all_with(|_| panic!("unknown project replay"))
                    .is_err()
            );
            assert!(
                owner
                    .retire_exact_with(|_| panic!("unknown unproject replay"))
                    .is_err()
            );
            assert_eq!(owner.owned.lock().calls, failure as u32 + 1);
        }
    }
    #[test]
    fn third_descriptor_incarnation_mismatch_cannot_publish_projected_or_retire_views() {
        let (plan, root, owner) = mixed_fixture(2);
        owner.bind_created_root(root, &plan).unwrap();
        let mut calls = 0;
        assert_eq!(owner.project_all_with(|operation| { calls += 1; let mut result = modeled_outcome(operation);
            if matches!(operation, Operation::Query(request) if request.virtual_start == virtual_start_for_slot(2).unwrap()) {
                result.descriptor.address_space_incarnation += 1;
            } result }), Err(ProjectionError::DescriptorMismatch));
        assert_eq!(calls, 6);
        assert!(owner.projected_incarnation(root).is_err());
        assert!(
            owner
                .retire_exact_with(|_| panic!("unknown third view retains all"))
                .is_err()
        );
        assert_eq!(owner.owned.lock().descriptors.iter().flatten().count(), 2);
        assert_eq!(
            owner
                .owned
                .lock()
                .observed_descriptor
                .unwrap()
                .address_space_incarnation,
            10
        );
        assert!(matches!(
            owner.owned.lock().pending,
            Some(Operation::Query(_))
        ));
    }
    #[test]
    fn missing_extra_or_wrong_gpu_operand_is_rejected_before_creation_or_projection_effects() {
        let (plan, root, owner) = mixed_fixture(0);
        for mutation in 0..4 {
            let old = owner.display_operands();
            let mut operands = Operands {
                root: old.root,
                endpoints: old.endpoints,
                windows: old.windows,
                bindings: old.bindings,
                graphics: old.graphics,
            };
            match mutation {
                0 => operands.graphics = None,
                1 => operands.graphics.as_mut().unwrap().endpoint.device_id = 0x1052,
                2 => {
                    operands.graphics.as_mut().unwrap().endpoint.capability =
                        operands.endpoints[0].capability
                }
                3 => operands.graphics.as_mut().unwrap().binding.binding.mac += 1,
                _ => unreachable!(),
            }
            assert_eq!(
                EndpointProjectionOwner::prepare(operands, &plan).err(),
                Some(ProjectionError::InvalidScope)
            );
        }
        let input_only = plan_with_inventory(&owner.display_operands().bindings);
        let old = owner.display_operands();
        let operands = Operands {
            root: old.root,
            endpoints: old.endpoints,
            windows: old.windows,
            bindings: old.bindings,
            graphics: old.graphics,
        };
        assert_eq!(
            EndpointProjectionOwner::prepare(operands, &input_only).err(),
            Some(ProjectionError::InvalidScope)
        );
        let other_root = CapToken {
            mac: root.mac + 1,
            ..root
        };
        owner.bind_created_root(root, &plan).unwrap();
        assert!(!owner.matches_created_root(other_root, &plan));
        assert_eq!(owner.owned.lock().calls, 0);
    }
    #[test]
    fn production_owner_uses_actual_bound_root_and_known_generations_outside_lock() {
        let (plan, root, owner) = fixture();
        assert_eq!(
            owner.project_all_with(|_| panic!("no root, no call")),
            Err(ProjectionError::Replay)
        );
        owner.bind_created_root(root, &plan).unwrap();
        let mut calls = Vec::new();
        owner
            .project_all_with(|operation| {
                assert!(owner.owned.try_lock().is_some());
                assert!(owner.owned.lock().pending.is_some());
                match operation {
                    Operation::Project(r) => {
                        assert!(r.canonical());
                        assert_eq!(r.target_root, root);
                        assert_eq!(r.bar_index, 4);
                    }
                    Operation::Query(r) => {
                        assert!(r.canonical());
                        assert_eq!(r.target_root, root);
                    }
                    _ => panic!("projection cannot unproject"),
                }
                calls.push(operation.code());
                modeled_outcome(operation)
            })
            .unwrap();
        assert_eq!(
            calls,
            [
                mmio::PROJECT,
                mmio::QUERY_TARGET,
                mmio::PROJECT,
                mmio::QUERY_TARGET
            ]
        );
        assert_eq!(owner.owned.lock().phase, Phase::Projected);
        assert_eq!(
            owner.project_all_with(|_| panic!("no project replay")),
            Err(ProjectionError::Replay)
        );
        let mut generations = Vec::new();
        owner
            .retire_exact_with(|operation| {
                assert!(owner.owned.try_lock().is_some());
                match operation {
                    Operation::Unproject(r) => {
                        assert!(r.canonical());
                        assert_eq!(r.target_root, root);
                        generations.push(r.generation);
                    }
                    _ => panic!("retirement uses only known generations"),
                }
                modeled_outcome(operation)
            })
            .unwrap();
        assert_eq!(generations, [101, 100]);
        assert!(owner.is_retired());
        assert_eq!(owner.owned.lock().calls, 6);
        owner
            .retire_exact_with(|_| panic!("no retired effect replay"))
            .unwrap();
    }

    #[test]
    fn wrong_plan_or_root_shape_rejects_before_any_effect_and_cannot_rebind() {
        let (plan, root, owner) = fixture();
        for cap in [
            CapToken::default(),
            CapToken {
                res_id: root.res_id ^ 1,
                ..root
            },
            CapToken { rights: 0, ..root },
            CapToken { mac: 0, ..root },
        ] {
            assert_eq!(
                owner.bind_created_root(cap, &plan),
                Err(ProjectionError::InvalidScope)
            );
        }
        let (mut changed, _, _) = fixture();
        changed.assign_libos_domain(1);
        assert_eq!(
            owner.bind_created_root(root, &changed),
            Err(ProjectionError::InvalidScope)
        );
        assert_eq!(owner.owned.lock().calls, 0);
        owner.bind_created_root(root, &plan).unwrap();
        assert_eq!(
            owner.bind_created_root(root, &plan),
            Err(ProjectionError::Replay)
        );
        owner
            .retire_exact_with(|_| panic!("bound without projection has no leaves"))
            .unwrap();
        assert!(owner.is_retired());
    }

    #[test]
    fn unknown_second_query_retains_root_raw_reply_first_descriptor_and_pending() {
        let (plan, root, owner) = fixture();
        owner.bind_created_root(root, &plan).unwrap();
        let result = owner.project_all_with(|op| {
            let mut r = modeled_outcome(op);
            if let Operation::Query(q) = op {
                if q.virtual_start == BASE + STRIDE {
                    r.status = -abi::errno::EIO;
                }
            }
            r
        });
        assert_eq!(
            result,
            Err(ProjectionError::Unknown {
                operation: mmio::QUERY_TARGET,
                status: -abi::errno::EIO
            })
        );
        let owned = owner.owned.lock();
        assert_eq!(owned.target_root, Some(root));
        assert_eq!(owned.calls, 4);
        assert!(owned.descriptors[0].is_some() && owned.descriptors[1].is_none());
        assert!(matches!(owned.pending, Some(Operation::Query(_))));
        assert_eq!(owned.observed_status, Some(-abi::errno::EIO));
        assert_eq!(owned.observed_descriptor.unwrap().generation, 101);
        drop(owned);
        assert_eq!(
            owner.project_all_with(|_| panic!("unknown never retries")),
            Err(ProjectionError::Replay)
        );
        assert_eq!(
            owner.retire_exact_with(|_| panic!("unknown cannot retire")),
            Err(ProjectionError::NotReady)
        );
        assert!(!owner.is_retired());
    }

    #[test]
    fn query_unwind_retains_attempted_prefix_without_replay_or_cleanup() {
        let (plan, root, owner) = fixture();
        owner.bind_created_root(root, &plan).unwrap();
        assert!(
            catch_unwind(AssertUnwindSafe(|| owner.project_all_with(|op| {
                assert!(owner.owned.try_lock().is_some());
                if let Operation::Query(q) = op {
                    if q.virtual_start == BASE + STRIDE {
                        panic!("fixture unwind");
                    }
                }
                modeled_outcome(op)
            })))
            .is_err()
        );
        let o = owner.owned.lock();
        assert_eq!(o.phase, Phase::Projecting);
        assert!(o.pending.is_some());
        assert_eq!(o.calls, 4);
        assert!(o.descriptors[0].is_some());
        assert_eq!(o.target_root, Some(root));
        drop(o);
        assert_eq!(
            owner.project_all_with(|_| panic!("no replay")),
            Err(ProjectionError::Replay)
        );
        assert_eq!(
            owner.retire_exact_with(|_| panic!("no unknown cleanup")),
            Err(ProjectionError::NotReady)
        );
    }

    #[test]
    fn every_descriptor_identity_mismatch_stays_untrusted_and_blocks_retirement() {
        for mutation in 0..9 {
            let (plan, root, owner) = fixture();
            owner.bind_created_root(root, &plan).unwrap();
            let result = owner.project_all_with(|op| {
                let mut r = modeled_outcome(op);
                if matches!(op, Operation::Query(_)) {
                    match mutation {
                        0 => r.descriptor.flags = 0,
                        1 => r.descriptor.endpoint_resource += 1,
                        2 => r.descriptor.endpoint += 1,
                        3 => r.descriptor.endpoint_incarnation += 1,
                        4 => r.descriptor.virtual_start += 4096,
                        5 => r.descriptor.byte_len = 4096,
                        6 => r.descriptor.permissions = 1,
                        7 => r.descriptor.generation = 0,
                        _ => {
                            if r.descriptor.generation == 101 {
                                r.descriptor.address_space_incarnation += 1;
                            }
                        }
                    }
                }
                r
            });
            assert_eq!(result, Err(ProjectionError::DescriptorMismatch));
            assert_eq!(owner.owned.lock().phase, Phase::Quarantined);
            assert!(owner.owned.lock().observed_descriptor.is_some());
            assert_eq!(
                owner.retire_exact_with(|_| panic!("invalid descriptor is not a generation")),
                Err(ProjectionError::NotReady)
            );
        }
    }

    #[test]
    fn failed_unproject_retains_exact_unremoved_prefix_and_never_replays() {
        let (plan, root, owner) = fixture();
        owner.bind_created_root(root, &plan).unwrap();
        owner.project_all_with(modeled_outcome).unwrap();
        let result = owner.retire_exact_with(|op| {
            let mut r = modeled_outcome(op);
            if let Operation::Unproject(q) = op {
                if q.generation == 100 {
                    r.status = -abi::errno::EBUSY;
                }
            }
            r
        });
        assert!(matches!(
            result,
            Err(ProjectionError::Unknown {
                operation: mmio::UNPROJECT,
                ..
            })
        ));
        let o = owner.owned.lock();
        assert!(o.descriptors[1].is_none() && o.descriptors[0].is_some());
        assert!(matches!(o.pending, Some(Operation::Unproject(_))));
        assert_eq!(o.target_root, Some(root));
        drop(o);
        assert!(!owner.is_retired());
        assert_eq!(
            owner.retire_exact_with(|_| panic!("unknown never repeats unproject")),
            Err(ProjectionError::NotReady)
        );
    }
    #[test]
    fn actual_retirement_diagnostic_keeps_unknown_slot_pointer_status_prefix_and_no_replay() {
        use core::cell::Cell;
        use libos_common::input_parent_service_diagnostic as d;
        for failed_index in 0..3 {
            for status in [-abi::errno::EBUSY, -abi::errno::EIO, 1, isize::MIN] {
                let (plan, root, owner) = mixed_fixture(1);
                owner.bind_created_root(root, &plan).unwrap();
                owner.project_all_with(modeled_outcome).unwrap();
                let memory = d::Memory::new();
                let a = memory.attempt();
                a.owner_tuple(1, 2, 2, abi::proof::Digest256([7; 32]));
                a.root(root.res_id);
                a.lease(1);
                a.sequence(38);
                a.stopped(abi::proof::Digest256([8; 32]));
                a.stage(d::Stage::Projection);
                let mut calls = 0;
                let mut actual_input = 0;
                let counter = Cell::new(10u64);
                let result = loop {
                    let step = owner.retire_observed_with(
                        &a,
                        |op| {
                            let mut out = modeled_outcome(op);
                            if calls == failed_index {
                                out.status = status;
                                actual_input = input_pointer(op) as u64;
                            }
                            calls += 1;
                            out
                        },
                        || {
                            let n = counter.get();
                            counter.set(n + 1);
                            Some((n, 24_000_000))
                        },
                    );
                    if step != Ok(RetirementProgressV1::Pending) {
                        break step;
                    }
                };
                assert_eq!(
                    result,
                    Err(ProjectionError::Unknown {
                        operation: mmio::UNPROJECT,
                        status
                    })
                );
                a.finish(
                    result
                        .map(|_| true)
                        .map_err(|_| libos_common::Error::IOError),
                );
                let snapshot = d::decode(&memory.snapshot()).unwrap();
                assert_eq!(snapshot.loss, 0);
                let record = snapshot.first_terminal_owner_error.unwrap();
                let detail = record.projection_failure().unwrap();
                assert_eq!(
                    (detail.kind, detail.status),
                    (d::ProjectionFailureKind::Unknown, Some(status as i64))
                );
                let call = detail.call.unwrap();
                assert_eq!(
                    (call.slot, call.input, call.generation),
                    (
                        2 - failed_index as u8,
                        actual_input,
                        102 - failed_index as u64
                    )
                );
                assert_eq!(call.window.unwrap().after - call.window.unwrap().before, 1);
                assert_eq!(calls, failed_index + 1);
                let held = owner.owned.lock();
                assert_eq!(held.phase, Phase::Quarantined);
                assert!(held.pending.is_some());
                assert_eq!(held.descriptors.iter().flatten().count(), 3 - failed_index);
                drop(held);
                let again = memory.attempt();
                again.stage(d::Stage::Projection);
                assert_eq!(
                    owner.retire_observed_with(
                        &again,
                        |_| panic!("unknown replay"),
                        || panic!("no call means no clock")
                    ),
                    Err(ProjectionError::NotReady)
                );
                again.finish(Err(libos_common::Error::IOError));
                assert_eq!(
                    d::decode(&memory.snapshot())
                        .unwrap()
                        .first_terminal_owner_error,
                    Some(record)
                );
            }
        }
        let (_, _, owner) = fixture();
        let memory = d::Memory::new();
        let a = memory.attempt();
        a.stage(d::Stage::Projection);
        assert_eq!(
            owner.retire_observed_with(&a, |_| panic!("not ready"), || panic!("no clock")),
            Err(ProjectionError::NotReady)
        );
        a.finish(Err(libos_common::Error::IOError));
        let detail = d::decode(&memory.snapshot())
            .unwrap()
            .latest
            .unwrap()
            .projection_failure()
            .unwrap();
        assert_eq!(
            (detail.kind, detail.status, detail.call),
            (d::ProjectionFailureKind::NotReady, None, None)
        );
    }
}
