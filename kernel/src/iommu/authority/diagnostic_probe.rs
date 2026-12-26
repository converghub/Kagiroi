//! Private resource reservation for an explicitly authorized diagnostic DMA
//! window. This prefix never arms a device or publishes ordinary DMA authority.
use super::*;
use crate::cap::table::ExactCapabilityMutationAuthorityV1;

#[cfg(all(target_arch = "aarch64", not(test)))]
pub(super) struct ClosedProbeV1 {
    nonce: NonZeroU64,
    root: Capability,
    binding: Capability,
    endpoint: Capability,
    guard: Capability,
    target: Capability,
    authorities: [(Capability, ResAuthoritySnapshotV1); 5],
    sealed_audit: crate::iommu::virtio_fault::SealedDiagnosticFaultAuditV2,
    projection_generation: u64,
}

#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) fn control_v2(pid: u32, request: abi::iommu_probe::Request) -> Result<(), Error> {
    use abi::iommu_probe as probe;
    if !request.canonical() {
        return Err(Error::Invalid);
    }
    match request.operation {
        probe::PREPARE => {
            prepare_probe_v1(
                pid,
                request.root,
                request.binding,
                request.guard,
                request.target,
                request.endpoint,
                request.expected_faults as u16,
            )?;
            prepare_fault_window_v1(
                pid,
                request.root,
                request.binding,
                request.guard,
                request.target,
                request.expected_faults as u16,
            )?;
            Ok(())
        }
        probe::ARM => arm_probe_v1(
            pid,
            request.root,
            request.binding,
            request.endpoint,
            request.guard,
            request.target,
            request.expected_nonce,
            request.expected_faults as u16,
        ),
        probe::CLOSE => close_probe_v1(
            pid,
            request.root,
            request.binding,
            request.endpoint,
            request.guard,
            request.target,
            request.expected_nonce,
            request.expected_faults as u16,
        ),
        _ => Err(Error::Invalid),
    }
}

#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) fn audit_v2(
    pid: u32,
    request: abi::iommu_probe::Request,
) -> Result<abi::iommu_probe::FaultAuditV2, Error> {
    use abi::iommu_probe as probe;
    if !request.canonical() || request.operation != probe::AUDIT {
        return Err(Error::Invalid);
    }
    let caps = capture_probe_caps_v1(
        pid,
        request.root,
        request.binding,
        request.endpoint,
        request.guard,
        request.target,
    )?;
    let mut slot = super::live::RUNTIME.lock();
    let runtime = slot.as_mut().ok_or(Error::Unavailable)?;
    if let Some(closed) = runtime
        .closed_probe
        .as_ref()
        .filter(|_| runtime.probe.is_none())
    {
        if closed.root != request.root
            || closed.binding != request.binding
            || closed.endpoint != request.endpoint
            || closed.guard != request.guard
            || closed.target != request.target
            || closed.nonce.get() != request.expected_nonce
            || u32::from(closed.sealed_audit.expected().count) != request.expected_faults
            || closed
                .authorities
                .iter()
                .any(|(cap, a)| caps.authority_for(*cap) != Some(*a))
            || !caps.revalidate_all()
        {
            return Err(Error::Permission);
        }
        let mut out = closed.sealed_audit.audit();
        out.nonce = closed.nonce.get();
        out.target_pid = ResId::new(request.target.res_id).payload();
        return out.canonical().then_some(out).ok_or(Error::HardwareUnknown);
    }
    let current = runtime.probe.as_ref().ok_or(Error::Permission)?;
    if current.root != request.root
        || current.binding != request.binding
        || current.endpoint_cap != request.endpoint
        || current.guard != request.guard
        || current.target != Some(request.target)
        || current.nonce.get() != request.expected_nonce
        || u32::from(current.expected_faults) != request.expected_faults
        || current
            .audit_authorities
            .as_ref()
            .is_some_and(|authorities| {
                authorities
                    .iter()
                    .any(|(cap, a)| caps.authority_for(*cap) != Some(*a))
            })
        || !caps.revalidate_all()
    {
        return Err(Error::Permission);
    }
    let mut out = if let Some(sealed) = current.audit_snapshot.filter(|a| {
        current.phase == Phase::Closing && a.window_state == probe::WINDOW_CLOSED_SEALED
    }) {
        sealed
    } else {
        runtime
            .hardware
            .audit_retained_faults(current.audit_expectation.ok_or(Error::Unavailable)?)
            .map_err(|_| Error::HardwareUnknown)?
    };
    out.nonce = current.nonce.get();
    out.target_pid = ResId::new(request.target.res_id).payload();
    out.canonical().then_some(out).ok_or(Error::HardwareUnknown)
}

#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) fn observe_v2(
    pid: u32,
    request: abi::iommu_probe::Request,
) -> Result<abi::iommu_probe::Observation, Error> {
    use abi::iommu_probe as probe;
    if !request.canonical() || request.operation != probe::OBSERVE {
        return Err(Error::Invalid);
    }
    // OBSERVE takes fresh CAP custody only. Its prepared output owns a reader;
    // attempting to acquire N=2 writers here would conflict with that custody.
    let caps = capture_probe_caps_v1(
        pid,
        request.root,
        request.binding,
        request.endpoint,
        request.guard,
        request.target,
    )?;
    let mut slot = super::live::RUNTIME.lock();
    let runtime = slot.as_mut().ok_or(Error::Unavailable)?;
    let mut output = probe::Observation {
        version: probe::VERSION,
        size: core::mem::size_of::<probe::Observation>() as u16,
        flags: probe::DIAGNOSTIC_FLAGS,
        target_pid: ResId::new(request.target.res_id).payload(),
        ..probe::Observation::default()
    };
    if let Some(current) = runtime.probe.as_ref() {
        if current.root != request.root
            || current.binding != request.binding
            || current.endpoint_cap != request.endpoint
            || current.guard != request.guard
            || current.target != Some(request.target)
            || u32::from(current.expected_faults) != request.expected_faults
            || request.expected_nonce != 0 && current.nonce.get() != request.expected_nonce
            || !caps.revalidate_all()
        {
            return Err(Error::Permission);
        }
        output.nonce = current.nonce.get();
        output.endpoint = current.endpoint;
        output.phase = match current.phase {
            Phase::Preparing => probe::PREPARING,
            Phase::Fenced => probe::FENCED,
            Phase::Arming => probe::ARMING,
            Phase::Armed => probe::ARMED,
            Phase::Closing => probe::CLOSING,
        };
        output.projection_generation = runtime
            .objects
            .iter()
            .find_map(|o| match o {
                Object::Endpoint {
                    owner,
                    projection: Some(p),
                    ..
                } if owner.cap == request.endpoint => Some(p.identity().generation),
                _ => None,
            })
            .unwrap_or(0);
        if let Some(expected) = current.audit_expectation {
            output.backend_incarnation = expected.incarnation.get();
            output.guard_iova = expected.address;
            let snapshot = runtime
                .hardware
                .observe_diagnostic_window(expected)
                .map_err(|_| Error::HardwareUnknown)?;
            fill_fault_snapshot(&mut output, snapshot);
            if let Some(observed) = snapshot.last {
                output.actual_ordinal = u32::from(observed.ordinal);
                output.actual_head = u32::from(observed.head);
                output.fault_reason = u32::from(observed.fault.reason);
                output.fault_flags = observed.fault.flags;
                output.address_valid = u32::from(observed.fault.address.is_some());
                output.actual_address = observed.fault.address.unwrap_or(0);
                output.raw_fault = observed.raw;
                output.fault_digest = *observed.digest.as_bytes();
            }
        }
    } else if let Some(closed) = runtime.closed_probe.as_ref() {
        if closed.root != request.root
            || closed.binding != request.binding
            || closed.endpoint != request.endpoint
            || closed.guard != request.guard
            || closed.target != request.target
            || u32::from(closed.sealed_audit.expected().count) != request.expected_faults
            || request.expected_nonce != 0 && closed.nonce.get() != request.expected_nonce
            || closed
                .authorities
                .iter()
                .any(|(cap, authority)| caps.authority_for(*cap) != Some(*authority))
        {
            return Err(Error::Permission);
        }
        output.nonce = closed.nonce.get();
        output.phase = probe::CLOSED;
        output.projection_generation = closed.projection_generation;
        let snapshot = closed.sealed_audit.snapshot();
        output.backend_incarnation = snapshot.expected.incarnation.get();
        output.guard_iova = snapshot.expected.address;
        output.endpoint = snapshot.expected.endpoint;
        fill_fault_snapshot(&mut output, snapshot);
        if let Some(last) = snapshot.last {
            output.actual_ordinal = u32::from(last.ordinal);
            output.actual_head = u32::from(last.head);
            output.fault_reason = u32::from(last.fault.reason);
            output.fault_flags = last.fault.flags;
            output.address_valid = u32::from(last.fault.address.is_some());
            output.actual_address = last.fault.address.unwrap_or(0);
            output.raw_fault = last.raw;
            output.fault_digest = *last.digest.as_bytes();
        }
    } else {
        return Err(Error::Permission);
    }
    if !caps.revalidate_all() || !output.canonical() {
        return Err(Error::HardwareUnknown);
    }
    Ok(output) // Runtime then CAP released before caller performs copyout
}

#[cfg(all(target_arch = "aarch64", not(test)))]
fn fill_fault_snapshot(
    output: &mut abi::iommu_probe::Observation,
    snapshot: crate::iommu::virtio_fault::DiagnosticFaultSnapshotV2,
) {
    output.window_state = snapshot.state;
    output.first_ordinal = u32::from(snapshot.expected.ordinal);
    output.expected_count = u32::from(snapshot.expected.count);
    output.expected_terminal_ordinal = if snapshot.expected.count == 0 {
        0
    } else {
        u32::from(snapshot.expected.ordinal + snapshot.expected.count - 1)
    };
    output.prefix_count = snapshot.prefix_count;
    output.last_record_present = u32::from(snapshot.last.is_some());
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Preparing,
    Fenced,
    Arming,
    Armed,
    Closing,
}

pub(super) struct ProbeReservationV1 {
    nonce: NonZeroU64,
    phase: Phase,
    root: Capability,
    binding: Capability,
    guard: Capability,
    expected_faults: u16,
    endpoint: u32,
    mappings: Vec<(Capability, IommuMappingIdentityV2, IommuCommandIdentityV2)>,
    // Runtime retains these independently of the unlocked capture. Owner exit
    // cannot rotate/release any member while the physical scan is in progress.
    pins: Vec<(Pin, ResAuthoritySnapshotV1)>,
    #[cfg(all(target_arch = "aarch64", not(test)))]
    fence: Option<crate::memory::arch::aarch64::ActiveFrameFenceV1>,
    #[cfg(all(target_arch = "aarch64", not(test)))]
    fault_window: Option<crate::iommu::virtio_fault::DiagnosticFaultExpectationV2>,
    #[cfg(all(target_arch = "aarch64", not(test)))]
    audit_expectation: Option<crate::iommu::virtio_fault::DiagnosticFaultExpectationV2>,
    #[cfg(all(target_arch = "aarch64", not(test)))]
    audit_authorities: Option<[(Capability, ResAuthoritySnapshotV1); 5]>,
    #[cfg(all(target_arch = "aarch64", not(test)))]
    audit_snapshot: Option<abi::iommu_probe::FaultAuditV2>,
    #[cfg(all(target_arch = "aarch64", not(test)))]
    target: Option<Capability>,
    #[cfg(all(target_arch = "aarch64", not(test)))]
    common: Option<crate::arch::aarch64::pci::RetainedCpuBarWindowV1>,
    #[cfg(all(target_arch = "aarch64", not(test)))]
    arm: Option<crate::arch::aarch64::pci::DiagnosticProbeArmV1>,
    #[cfg(all(target_arch = "aarch64", not(test)))]
    endpoint_cap: Capability,
}

/// Move-only private completion key. No public numeric generation constructor.
pub(super) struct ProbeCaptureV1 {
    nonce: NonZeroU64,
    #[cfg(all(target_arch = "aarch64", not(test)))]
    pub(super) frames: Vec<crate::memory::arch::aarch64::OwnedPhysicalFenceFrameV1>,
}

impl Drop for ProbeReservationV1 {
    fn drop(&mut self) {
        // Cancellation explicitly clears these after a known pre-arm result.
        // Owner loss or an unknown suffix must retain the whole dependency set.
        core::mem::forget(core::mem::take(&mut self.pins));
        #[cfg(all(target_arch = "aarch64", not(test)))]
        {
            drop(self.fence.take());
            if let Some(common) = self.common.take() {
                core::mem::forget(common);
            }
        }
    }
}

fn owner_matches(
    owner: &ResourceOwner,
    pid: u32,
    cap: Capability,
    caps: &ExactCapabilityMutationAuthorityV1,
) -> bool {
    owner.cap == cap
        && owner.authority.meta.owner == pid
        && caps.authority_for(cap) == Some(owner.authority)
        && owner
            .pin
            .matches_authority_exact(ResId::new(cap.res_id), owner.authority)
}

impl<H: Hardware> Runtime<H> {
    pub(super) fn reserve_probe(
        &mut self,
        pid: u32,
        root: Capability,
        binding: Capability,
        guard: Capability,
        expected_faults: u16,
        caps: &ExactCapabilityMutationAuthorityV1,
        #[cfg(all(target_arch = "aarch64", not(test)))] target: Capability,
        #[cfg(all(target_arch = "aarch64", not(test)))] endpoint_cap: Capability,
    ) -> Result<ProbeCaptureV1, Error> {
        if expected_faults > abi::iommu_probe::MAX_EXPECTED_FAULTS as u16 {
            return Err(Error::Invalid);
        }
        if self.invalidated {
            return Err(Error::Unavailable);
        }
        if self.probe.is_some() || self.activation.is_some() {
            return Err(Error::Busy);
        }
        let ram_rights = crate::cap::Rights::R
            | crate::cap::Rights::W
            | crate::cap::Rights::M
            | crate::cap::Rights::D;
        if !caps.revalidate_all()
            || ResId::new(guard.res_id).ty() != 0
            || guard.rights & ram_rights.bits() != ram_rights.bits()
        {
            return Err(Error::Permission);
        }
        let nonce = self.next_probe.ok_or(Error::Capacity)?;
        let root_owner = self
            .objects
            .iter()
            .find_map(|object| match object {
                Object::Root(owner) if owner_matches(owner, pid, root, caps) => Some(owner),
                _ => None,
            })
            .ok_or(Error::Permission)?;
        let (binding_owner, endpoint_res, domain_res, domain, endpoint_generation) = self
            .objects
            .iter()
            .find_map(|object| match object {
                Object::Binding {
                    owner,
                    endpoint_res,
                    domain_res,
                    domain,
                    endpoint_generation,
                    attached: true,
                    quarantined: false,
                    ..
                } if owner_matches(owner, pid, binding, caps) => Some((
                    owner,
                    *endpoint_res,
                    *domain_res,
                    *domain,
                    *endpoint_generation,
                )),
                _ => None,
            })
            .ok_or(Error::Permission)?;
        let (endpoint_owner, endpoint_index) = self
            .objects
            .iter()
            .find_map(|object| match object {
                Object::Endpoint {
                    owner,
                    index,
                    cpu_active: true,
                    binding: Some(b),
                    quarantined: false,
                    ..
                } if owner.cap.res_id == endpoint_res
                    && *b == binding.res_id
                    && owner.authority.meta.owner == pid
                    && owner.generation() == endpoint_generation =>
                {
                    Some((owner, *index))
                }
                _ => None,
            })
            .ok_or(Error::Permission)?;
        let domain_owner = self
            .objects
            .iter()
            .find_map(|object| match object {
                Object::Domain(d)
                    if d.owner.cap.res_id == domain_res
                        && !d.quarantined
                        && d.bindings == 1
                        && d.identity() == domain
                        && d.owner.authority.meta.owner == pid =>
                {
                    Some(&d.owner)
                }
                _ => None,
            })
            .ok_or(Error::Permission)?;
        #[cfg(all(target_arch = "aarch64", not(test)))]
        if !owner_matches(endpoint_owner, pid, endpoint_cap, caps) {
            return Err(Error::Permission);
        }
        let guard_authority = caps.authority_for(guard).ok_or(Error::Permission)?;
        let guard_pin = caps.dependency_for(guard).ok_or(Error::Permission)?;
        if guard_authority.meta.owner != pid {
            return Err(Error::Permission);
        }
        let guard_start = u64::from(ResId::new(guard.res_id).payload()) * abi::iommu::PAGE_SIZE;
        let guard_end = guard_start
            .checked_add(abi::iommu::PAGE_SIZE)
            .ok_or(Error::Invalid)?;
        if self.endpoints[endpoint_index]
            .reserved
            .iter()
            .any(|r| guard_start <= r.last && r.first < guard_end)
        {
            return Err(Error::Permission);
        }
        // Reject a guard mapped in any retained domain, including a different
        // binding. Unknown mappings are never treated as absent.
        for object in &self.objects {
            if let Object::Mapping {
                identity,
                mapped: true,
                ..
            } = object
            {
                let bytes = identity
                    .page_count()
                    .checked_mul(abi::iommu::PAGE_SIZE)
                    .ok_or(Error::Invalid)?;
                let iova_end = identity.iova().checked_add(bytes).ok_or(Error::Invalid)?;
                let physical = identity
                    .pfn()
                    .checked_mul(abi::iommu::PAGE_SIZE)
                    .ok_or(Error::Invalid)?;
                let physical_end = physical.checked_add(bytes).ok_or(Error::Invalid)?;
                if guard_start < iova_end && identity.iova() < guard_end
                    || guard_start < physical_end && physical < guard_end
                {
                    return Err(Error::Permission);
                }
            }
        }
        let mut pins = Vec::new();
        pins.try_reserve_exact(MAX_OBJECTS + 6)
            .map_err(|_| Error::Capacity)?;
        for owner in [root_owner, binding_owner, endpoint_owner, domain_owner] {
            let resource = ResId::new(owner.cap.res_id);
            if !owner.pin.matches_authority_exact(resource, owner.authority) {
                return Err(Error::Permission);
            }
            pins.push((
                RES_TABLE
                    .pin_dependency_authority(resource, owner.authority)
                    .map_err(|_| Error::Busy)?,
                owner.authority,
            ));
        }
        pins.push((
            RES_TABLE
                .pin_dependency_authority(ResId::new(guard.res_id), guard_authority)
                .map_err(|_| Error::Busy)?,
            guard_authority,
        ));
        #[cfg(all(target_arch = "aarch64", not(test)))]
        {
            let resource = ResId::new(target.res_id);
            let authority = caps.authority_for(target).ok_or(Error::Permission)?;
            if resource.ty() != abi::proc::ENV_ROOT_RESOURCE_TYPE
                || resource.payload() == pid
                || authority.meta.owner != resource.payload()
                || caps.dependency_for(target).is_none()
            {
                return Err(Error::Permission);
            }
            pins.push((
                RES_TABLE
                    .pin_dependency_authority(resource, authority)
                    .map_err(|_| Error::Busy)?,
                authority,
            ));
        }
        let mut mappings = Vec::new();
        mappings
            .try_reserve_exact(MAX_OBJECTS)
            .map_err(|_| Error::Capacity)?;
        #[cfg(all(target_arch = "aarch64", not(test)))]
        let mut frames = Vec::new();
        #[cfg(all(target_arch = "aarch64", not(test)))]
        frames
            .try_reserve_exact(wire::MAX_MAP_RUN_PAGES_V2)
            .map_err(|_| Error::Capacity)?;
        let mut page_count = 1usize;
        for object in &self.objects {
            if let Object::Mapping {
                owner,
                binding_res,
                identity,
                page_pins,
                binding_dependency,
                mapped: true,
                quarantined,
                commands,
                ..
            } = object
            {
                if *binding_res != binding.res_id {
                    continue;
                }
                let command = commands
                    .map_identity(*identity)
                    .filter(|_| !*quarantined)
                    .ok_or(Error::Unavailable)?;
                if identity.domain() != domain
                    || owner.authority.meta.owner != pid
                    || page_pins.len() as u64 != identity.page_count()
                    || !binding_dependency
                        .as_ref()
                        .is_some_and(|b| b.matches(&self.objects))
                {
                    return Err(Error::Permission);
                }
                page_count = page_count
                    .checked_add(page_pins.len())
                    .ok_or(Error::Capacity)?;
                if page_count > wire::MAX_MAP_RUN_PAGES_V2 {
                    return Err(Error::Capacity);
                }
                if mappings.iter().any(
                    |(_, prior, prior_command): &(
                        Capability,
                        IommuMappingIdentityV2,
                        IommuCommandIdentityV2,
                    )| {
                        prior_command.backend_incarnation != command.backend_incarnation
                            || ranges_overlap(*prior, *identity)
                    },
                ) {
                    return Err(Error::Permission);
                }
                // The canonical CapTable capture owns a set; transferring its
                // pins uses swap_remove and does not preserve PFN order.
                let mut ordered_pins = Vec::new();
                ordered_pins
                    .try_reserve_exact(page_pins.len())
                    .map_err(|_| Error::Capacity)?;
                ordered_pins.extend(page_pins.iter());
                ordered_pins.sort_unstable_by_key(|pin| pin.resource_identity().0);
                for (ordinal, pin) in ordered_pins.into_iter().enumerate() {
                    let resource = pin.resource_identity();
                    let authority = RES_TABLE
                        .authority_snapshot_of(resource)
                        .ok_or(Error::Permission)?;
                    if resource.ty() != 0
                        || authority.meta.owner != pid
                        || u64::from(resource.payload()) != identity.pfn() + ordinal as u64
                        || !pin.matches_authority_exact(resource, authority)
                    {
                        return Err(Error::Permission);
                    }
                    #[cfg(all(target_arch = "aarch64", not(test)))]
                    frames.push(
                        crate::memory::arch::aarch64::OwnedPhysicalFenceFrameV1::capture(
                            pid, resource, authority, pin,
                        )
                        .map_err(|_| Error::Busy)?,
                    );
                }
                let resource = ResId::new(owner.cap.res_id);
                if !owner.pin.matches_authority_exact(resource, owner.authority) {
                    return Err(Error::Permission);
                }
                pins.push((
                    RES_TABLE
                        .pin_dependency_authority(resource, owner.authority)
                        .map_err(|_| Error::Busy)?,
                    owner.authority,
                ));
                mappings.push((owner.cap, *identity, command));
            }
        }
        if mappings.is_empty() {
            return Err(Error::Invalid);
        }
        #[cfg(all(target_arch = "aarch64", not(test)))]
        frames.push(
            crate::memory::arch::aarch64::OwnedPhysicalFenceFrameV1::capture(
                pid,
                ResId::new(guard.res_id),
                guard_authority,
                guard_pin,
            )
            .map_err(|_| Error::Busy)?,
        );
        #[cfg(test)]
        let _ = guard_pin;
        self.probe = Some(ProbeReservationV1 {
            nonce,
            phase: Phase::Preparing,
            root,
            binding,
            guard,
            expected_faults,
            endpoint: self.endpoints[endpoint_index].endpoint,
            mappings,
            pins,
            #[cfg(all(target_arch = "aarch64", not(test)))]
            fence: None,
            #[cfg(all(target_arch = "aarch64", not(test)))]
            fault_window: None,
            #[cfg(all(target_arch = "aarch64", not(test)))]
            audit_expectation: None,
            #[cfg(all(target_arch = "aarch64", not(test)))]
            audit_authorities: None,
            #[cfg(all(target_arch = "aarch64", not(test)))]
            audit_snapshot: None,
            #[cfg(all(target_arch = "aarch64", not(test)))]
            target: Some(target),
            #[cfg(all(target_arch = "aarch64", not(test)))]
            common: None,
            #[cfg(all(target_arch = "aarch64", not(test)))]
            arm: None,
            #[cfg(all(target_arch = "aarch64", not(test)))]
            endpoint_cap,
        });
        self.next_probe = nonce.get().checked_add(1).and_then(NonZeroU64::new);
        Ok(ProbeCaptureV1 {
            nonce,
            #[cfg(all(target_arch = "aarch64", not(test)))]
            frames,
        })
    }

    /// Called only after memory returned a known pre-arm cancellation. An
    /// installed physical fence has no cancellation/replay entry here.
    pub(super) fn cancel_probe_before_fence(
        &mut self,
        capture: ProbeCaptureV1,
    ) -> Result<(), Error> {
        if !self
            .probe
            .as_ref()
            .is_some_and(|p| p.nonce == capture.nonce && p.phase == Phase::Preparing)
        {
            self.invalidated = true;
            return Err(Error::HardwareUnknown);
        }
        let mut reservation = self.probe.take().expect("exact Preparing reservation");
        reservation.pins.clear(); // known memory cancellation, no BME effect
        drop(reservation);
        Ok(())
    }

    #[cfg(all(target_arch = "aarch64", not(test)))]
    fn retain_probe_fence(
        &mut self,
        capture: ProbeCaptureV1,
        fence: crate::memory::arch::aarch64::ActiveFrameFenceV1,
    ) -> Result<(), Error> {
        let valid = !self.invalidated
            && self.probe.as_ref().is_some_and(|p| {
                p.nonce == capture.nonce
                    && p.phase == Phase::Preparing
                    && p.fence.is_none()
                    && p.pins.iter().all(|(pin, authority)| {
                        pin.matches_authority_exact(pin.resource_identity(), *authority)
                    })
                    && self
                        .objects
                        .iter()
                        .any(|o| matches!(o, Object::Root(owner) if owner.cap == p.root))
                    && self.objects.iter().any(|o| {
                        matches!(o, Object::Binding { owner, attached: true,
                    quarantined: false, .. } if owner.cap == p.binding)
                    })
                    && p.mappings.iter().all(|(cap, exact, ack)| {
                        self.objects.iter().any(|o| {
                            matches!(o, Object::Mapping { owner, identity, commands,
                        mapped: true, quarantined: false, .. }
                        if owner.cap == *cap && identity == exact && commands.map_identity(*identity) == Some(*ack))
                        })
                    })
            });
        if !valid {
            // Active Drop quarantines and retains every Frame/root pin. Keep
            // Runtime reservation pins too; no failed suffix releases/replays.
            drop(fence);
            self.invalidated = true;
            return Err(Error::HardwareUnknown);
        }
        let probe = self.probe.as_mut().expect("exact live probe reservation");
        probe.fence = Some(fence);
        probe.phase = Phase::Fenced;
        Ok(())
    }
}

/// Transport may only borrow this from a Runtime reservation that owns an
/// actual Active Frame fence. Data labels cannot construct the borrow.
#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) struct FencedProbeBorrowV1<'a> {
    fence: &'a crate::memory::arch::aarch64::ActiveFrameFenceV1,
    guard_resource: ResId,
    guard_authority: ResAuthoritySnapshotV1,
    backend: NonZeroU64,
    endpoint: u32,
    endpoint_resource: u32,
    endpoint_generation: NonZeroU64,
}
#[cfg(all(target_arch = "aarch64", not(test)))]
impl FencedProbeBorrowV1<'_> {
    pub(in crate::iommu) fn observation_parts(&self) -> Option<(NonZeroU64, u32, u64)> {
        let physical = self
            .fence
            .member_physical(self.guard_resource, self.guard_authority)?;
        Some((self.backend, self.endpoint, physical))
    }
    pub(crate) fn cpu_owner_parts(&self) -> Option<(u32, u32, u64)> {
        self.observation_parts()?;
        Some((
            self.endpoint,
            self.endpoint_resource,
            self.endpoint_generation.get(),
        ))
    }
}

#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) struct ProbeArmBorrowV1<'a> {
    fenced: FencedProbeBorrowV1<'a>,
    pair: &'a crate::memory::arch::aarch64::ExactFrameFencePairAuthorityV1,
    projection: &'a alloc::sync::Arc<crate::memory::arch::aarch64::EndpointMmioProjectionV1>,
}
#[cfg(all(target_arch = "aarch64", not(test)))]
impl ProbeArmBorrowV1<'_> {
    pub(crate) fn cpu_owner_parts(&self) -> Option<(u32, u32, u64)> {
        let identity = self.projection.identity();
        if self.projection.known_terminal()
            || !self.pair.matches_endpoint_mmio_target(identity.target)
            || identity.endpoint_resource != self.fenced.endpoint_resource
            || identity.generation == 0
        {
            return None;
        }
        self.fenced.cpu_owner_parts()
    }
}

#[cfg(all(target_arch = "aarch64", not(test)))]
impl Runtime<crate::iommu::arch::aarch64::virtio::Transport> {
    fn arm_probe(
        &mut self,
        pid: u32,
        endpoint: Capability,
        pair: &crate::memory::arch::aarch64::ExactFrameFencePairAuthorityV1,
        caps: &ExactCapabilityMutationAuthorityV1,
    ) -> Result<(), Error> {
        if self.invalidated || !caps.revalidate_all() {
            return Err(Error::Unavailable);
        }
        let probe = self.probe.as_mut().ok_or(Error::Permission)?;
        if probe.phase != Phase::Fenced
            || probe.arm.is_some()
            || probe
                .pins
                .iter()
                .any(|(p, a)| !p.matches_authority_exact(p.resource_identity(), *a))
            || [probe.root, probe.binding, probe.guard]
                .iter()
                .any(|cap| caps.authority_for(*cap).is_none_or(|a| a.meta.owner != pid))
        {
            return Err(Error::Permission);
        }
        let target = probe.target.ok_or(Error::Permission)?;
        if caps
            .authority_for(target)
            .is_none_or(|a| a.meta.owner != ResId::new(target.res_id).payload())
        {
            return Err(Error::Permission);
        }
        let (endpoint_generation, projection) = self
            .objects
            .iter()
            .find_map(|o| match o {
                Object::Endpoint {
                    owner,
                    index,
                    cpu_active: true,
                    binding: Some(binding),
                    quarantined: false,
                    projection: Some(p),
                } if owner_matches(owner, pid, endpoint, caps)
                    && *binding == probe.binding.res_id
                    && self.endpoints[*index].endpoint == probe.endpoint
                    && p.identity().target.pid == ResId::new(target.res_id).payload() =>
                {
                    Some((owner.generation(), p))
                }
                _ => None,
            })
            .ok_or(Error::Permission)?;
        let expected = probe.fault_window.ok_or(Error::Permission)?;
        self.hardware
            .check_diagnostic_arm_window(expected)
            .map_err(|_| Error::HardwareUnknown)?;
        let guard_authority = caps.authority_for(probe.guard).ok_or(Error::Permission)?;
        let backend = probe
            .mappings
            .first()
            .ok_or(Error::Permission)?
            .2
            .backend_incarnation;
        if backend != expected.incarnation
            || probe
                .mappings
                .iter()
                .any(|(_, _, ack)| ack.backend_incarnation != backend)
        {
            return Err(Error::HardwareUnknown);
        }
        probe.phase = Phase::Arming; // one attempt; unknown cannot replay BME
        let authority = ProbeArmBorrowV1 {
            fenced: FencedProbeBorrowV1 {
                fence: probe.fence.as_ref().ok_or(Error::Permission)?,
                guard_resource: ResId::new(probe.guard.res_id),
                guard_authority,
                backend,
                endpoint: probe.endpoint,
                endpoint_resource: endpoint.res_id,
                endpoint_generation,
            },
            pair,
            projection,
        };
        let arm = crate::arch::aarch64::pci::arm_probe_endpoint_v1(
            &authority,
            probe.common.as_ref().ok_or(Error::Permission)?,
        )
        .map_err(|_| Error::HardwareUnknown)?;
        if !arm.matches(&authority) {
            return Err(Error::HardwareUnknown);
        }
        probe.arm = Some(arm);
        probe.phase = Phase::Armed;
        Ok(())
    }
}

#[cfg(all(target_arch = "aarch64", not(test)))]
#[allow(
    dead_code,
    reason = "private bounded diagnostic arm precedes public owned guest caller"
)]
pub(super) fn arm_probe_v1(
    pid: u32,
    root: Capability,
    binding: Capability,
    endpoint: Capability,
    guard: Capability,
    target: Capability,
    expected_nonce: u64,
    expected_faults: u16,
) -> Result<(), Error> {
    let (pair, caps) = capture_probe_authorities_v1(pid, root, binding, endpoint, guard, target)?;
    let mut slot = super::live::RUNTIME.lock();
    let runtime = slot.as_mut().ok_or(Error::Unavailable)?;
    if !runtime.probe.as_ref().is_some_and(|p| {
        p.nonce.get() == expected_nonce
            && p.expected_faults == expected_faults
            && p.root == root
            && p.binding == binding
            && p.endpoint_cap == endpoint
            && p.guard == guard
            && p.target == Some(target)
    }) {
        return Err(Error::Permission);
    }
    let result = runtime.arm_probe(pid, endpoint, &pair, &caps);
    drop(slot);
    drop(caps);
    drop(pair);
    result
}

#[cfg(all(target_arch = "aarch64", not(test)))]
impl Runtime<crate::iommu::arch::aarch64::virtio::Transport> {
    fn bind_probe_fault_window(
        &mut self,
        pid: u32,
        caps: &ExactCapabilityMutationAuthorityV1,
    ) -> Result<crate::iommu::virtio_fault::DiagnosticFaultExpectationV2, Error> {
        if self.invalidated || !caps.revalidate_all() {
            return Err(Error::Unavailable);
        }
        let probe = self.probe.as_mut().ok_or(Error::Permission)?;
        if probe.phase != Phase::Fenced
            || probe.fault_window.is_some()
            || probe.common.is_some()
            || !probe.pins.iter().all(|(pin, authority)| {
                pin.matches_authority_exact(pin.resource_identity(), *authority)
            })
            || [probe.root, probe.binding, probe.guard]
                .iter()
                .any(|cap| caps.authority_for(*cap).is_none_or(|a| a.meta.owner != pid))
        {
            return Err(Error::Permission);
        }
        let target = probe.target.ok_or(Error::Permission)?;
        let target_pid = ResId::new(target.res_id).payload();
        if caps
            .authority_for(target)
            .is_none_or(|a| a.meta.owner != target_pid)
            || crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(
                target_pid,
            )
            .is_none()
        {
            return Err(Error::Permission);
        }
        let guard_authority = caps.authority_for(probe.guard).ok_or(Error::Permission)?;
        let backend = probe
            .mappings
            .first()
            .ok_or(Error::Invalid)?
            .2
            .backend_incarnation;
        if probe
            .mappings
            .iter()
            .any(|(_, _, ack)| ack.backend_incarnation != backend)
        {
            return Err(Error::HardwareUnknown);
        }
        let (endpoint_resource, endpoint_generation) = self
            .objects
            .iter()
            .find_map(|object| match object {
                Object::Binding {
                    owner,
                    endpoint_res,
                    endpoint_generation,
                    attached: true,
                    quarantined: false,
                    ..
                } if owner.cap == probe.binding => Some((*endpoint_res, *endpoint_generation)),
                _ => None,
            })
            .ok_or(Error::Permission)?;
        let authority = FencedProbeBorrowV1 {
            fence: probe.fence.as_ref().ok_or(Error::Busy)?,
            guard_resource: ResId::new(probe.guard.res_id),
            guard_authority,
            backend,
            endpoint: probe.endpoint,
            endpoint_resource,
            endpoint_generation,
        };
        let common = crate::arch::aarch64::pci::retain_probe_endpoint_common_v1(&authority)
            .map_err(|_| Error::HardwareRejected)?;
        if common.range().1 < 56 {
            return Err(Error::Permission);
        }
        // Keep the actual pre-arm window through every later suffix. The PCI
        // guard ended inside retain; this owner is not a held PCI lock.
        probe.common = Some(common);
        let expected = self
            .hardware
            .prepare_diagnostic_fault_window(&authority, probe.expected_faults)
            .map_err(|_| {
                self.invalidated = true;
                Error::HardwareUnknown
            })?;
        probe.fault_window = Some(expected);
        probe.audit_expectation = Some(expected);
        Ok(expected)
    }

    fn begin_probe_close(
        &mut self,
        pid: u32,
        endpoint: Capability,
        pair: &crate::memory::arch::aarch64::ExactFrameFencePairAuthorityV1,
        caps: &ExactCapabilityMutationAuthorityV1,
    ) -> Result<ClosingProbeOwnerV1, Error> {
        if self.invalidated || !caps.revalidate_all() {
            return Err(Error::Unavailable);
        }
        let probe = self.probe.as_ref().ok_or(Error::Permission)?;
        if !matches!(probe.phase, Phase::Fenced | Phase::Arming | Phase::Armed)
            || probe.fence.is_none()
            || probe.common.is_none()
            || probe.fault_window.is_none()
            || probe.pins.iter().any(|(pin, authority)| {
                !pin.matches_authority_exact(pin.resource_identity(), *authority)
            })
            || !self.objects.iter().any(
                |o| matches!(o, Object::Root(owner) if owner_matches(owner, pid, probe.root, caps)),
            )
        {
            return Err(Error::Permission);
        }
        let target = probe.target.ok_or(Error::Permission)?;
        let target_pid = ResId::new(target.res_id).payload();
        if caps
            .authority_for(probe.guard)
            .is_none_or(|a| a.meta.owner != pid)
            || caps
                .authority_for(target)
                .is_none_or(|a| a.meta.owner != target_pid)
            || !self.objects.iter().any(|o| {
                matches!(o, Object::Binding { owner, endpoint_res, attached: true,
                    quarantined: false, .. }
                    if owner_matches(owner, pid, probe.binding, caps)
                        && *endpoint_res == endpoint.res_id)
            })
            || probe.mappings.iter().any(|(cap, exact, ack)| {
                !self.objects.iter().any(|o| {
                    matches!(o, Object::Mapping { owner, binding_res, identity,
                        mapped: true, quarantined: false, commands,
                        binding_dependency: Some(dependency), .. }
                        if owner.cap == *cap && *binding_res == probe.binding.res_id
                            && identity == exact && commands.map_identity(*identity) == Some(*ack)
                            && dependency.matches(&self.objects))
                })
            })
            || self.objects.iter().any(|o| {
                matches!(o, Object::Mapping { owner, binding_res, mapped: true, .. }
                    if *binding_res == probe.binding.res_id
                        && !probe.mappings.iter().any(|(cap, _, _)| *cap == owner.cap))
            })
        {
            return Err(Error::Permission);
        }
        let endpoint_index = self
            .objects
            .iter()
            .position(|o| {
                matches!(o, Object::Endpoint { owner, index, cpu_active: true,
                binding: Some(binding), quarantined: false, projection: Some(p) }
                if owner_matches(owner, pid, endpoint, caps)
                    && self.endpoints[*index].endpoint == probe.endpoint
                    && *binding == probe.binding.res_id
                    && p.identity().target.pid == target_pid && !p.known_terminal())
            })
            .ok_or(Error::Permission)?;
        let expected = probe.fault_window.ok_or(Error::Permission)?;
        self.hardware
            .check_diagnostic_close_prefix(expected)
            .map_err(|_| Error::HardwareUnknown)?;
        let mut audit = self
            .hardware
            .audit_retained_faults(expected)
            .map_err(|_| Error::HardwareUnknown)?;
        audit.nonce = probe.nonce.get();
        audit.target_pid = target_pid;
        if !audit.canonical() {
            return Err(Error::HardwareUnknown);
        }
        let projection_generation = match &self.objects[endpoint_index] {
            Object::Endpoint {
                projection: Some(p),
                ..
            } => p.identity().generation,
            _ => return Err(Error::Permission),
        };
        let authorities = [probe.root, probe.binding, endpoint, probe.guard, target]
            .map(|cap| (cap, caps.authority_for(cap).expect("fresh close operands")));
        // Busy becomes sticky before the first descriptor effect. On a
        // rejected/unknown suffix the exact reservation remains in Runtime.
        self.probe.as_mut().expect("checked reservation").phase = Phase::Closing;
        let Object::Endpoint {
            projection: Some(projection),
            ..
        } = &self.objects[endpoint_index]
        else {
            unreachable!("checked Endpoint under Runtime custody")
        };
        let cpu = crate::memory::arch::aarch64::unproject_endpoint_mmio_in_pair_v1(
            projection, pair, caps,
        )
        .map_err(|_| Error::HardwareUnknown)?;
        if !cpu.matches_projection(projection) {
            self.invalidated = true;
            return Err(Error::HardwareUnknown);
        }
        let Object::Endpoint { projection, .. } = &mut self.objects[endpoint_index] else {
            unreachable!("checked Endpoint under Runtime custody")
        };
        let projection = projection.take().expect("known exact CPU terminal");
        let reservation = self.probe.take().expect("checked Closing reservation");
        // An empty same-nonce tombstone preserves every ordinary Busy guard.
        // Actual resources move only into the private owner below.
        self.probe = Some(ProbeReservationV1 {
            nonce: reservation.nonce,
            phase: Phase::Closing,
            root: reservation.root,
            binding: reservation.binding,
            guard: reservation.guard,
            expected_faults: reservation.expected_faults,
            endpoint: reservation.endpoint,
            mappings: Vec::new(),
            pins: Vec::new(),
            fence: None,
            fault_window: None,
            audit_expectation: Some(expected),
            audit_authorities: Some(authorities),
            audit_snapshot: Some(audit),
            target: reservation.target,
            common: None,
            arm: None,
            endpoint_cap: reservation.endpoint_cap,
        });
        Ok(ClosingProbeOwnerV1 {
            reservation: Some(reservation),
            projection: Some(projection),
            cpu: Some(cpu),
            endpoint,
            stopped: None,
            authorities,
            pre_close_audit: audit,
            sealed_audit: None,
            projection_generation,
        })
    }
}

/// No scalar constructor, Clone, or recovery entry. Unknown custody loss keeps
/// the actual BAR window, projection, Frame/root fence and all dependencies.
#[cfg(all(target_arch = "aarch64", not(test)))]
#[allow(
    dead_code,
    reason = "private hardware-stop suffix is the next connection"
)]
pub(super) struct ClosingProbeOwnerV1 {
    reservation: Option<ProbeReservationV1>,
    projection: Option<alloc::sync::Arc<crate::memory::arch::aarch64::EndpointMmioProjectionV1>>,
    cpu: Option<crate::memory::arch::aarch64::KnownEndpointMmioCpuCutoverV1>,
    endpoint: Capability,
    stopped: Option<crate::arch::aarch64::pci::KnownStoppedProbeV1>,
    authorities: [(Capability, ResAuthoritySnapshotV1); 5],
    pre_close_audit: abi::iommu_probe::FaultAuditV2,
    sealed_audit: Option<crate::iommu::virtio_fault::SealedDiagnosticFaultAuditV2>,
    projection_generation: u64,
}
/// Sealed CPU-cutover/fence borrow. A numeric endpoint cannot authorize reset.
#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) struct ClosingProbeBorrowV1<'a> {
    owner: &'a ClosingProbeOwnerV1,
}
#[cfg(all(target_arch = "aarch64", not(test)))]
impl ClosingProbeBorrowV1<'_> {
    pub(in crate::iommu) fn quiesced_window_matches(
        &self,
        expected: crate::iommu::virtio_fault::DiagnosticFaultExpectationV2,
    ) -> bool {
        self.owner.reservation.as_ref().is_some_and(|probe| {
            probe.fault_window == Some(expected) && probe.expected_faults == expected.count
        }) && self
            .owner
            .stopped
            .as_ref()
            .is_some_and(|stopped| stopped.matches(self))
    }
    pub(crate) fn cpu_owner_parts(&self) -> Option<(u32, u32, u64)> {
        let owner = self.owner;
        let probe = owner.reservation.as_ref()?;
        if probe.phase != Phase::Closing
            || !owner
                .cpu
                .as_ref()?
                .matches_projection(owner.projection.as_ref()?)
            || probe.pins.iter().any(|(pin, authority)| {
                !pin.matches_authority_exact(pin.resource_identity(), *authority)
            })
        {
            return None;
        }
        let endpoint = ResId::new(owner.endpoint.res_id);
        let endpoint_authority = probe.pins.iter().find_map(|(pin, authority)| {
            (pin.resource_identity() == endpoint).then_some(*authority)
        })?;
        let guard = ResId::new(probe.guard.res_id);
        let guard_authority = probe.pins.iter().find_map(|(pin, authority)| {
            (pin.resource_identity() == guard).then_some(*authority)
        })?;
        probe
            .fence
            .as_ref()?
            .member_physical(guard, guard_authority)?;
        Some((probe.endpoint, endpoint.0, endpoint_authority.incarnation))
    }
}
#[cfg(all(target_arch = "aarch64", not(test)))]
#[allow(
    dead_code,
    reason = "known all-mapping UNMAP suffix is the next connection"
)]
impl ClosingProbeOwnerV1 {
    fn stop_endpoint(&mut self) -> Result<(), Error> {
        if self.stopped.is_some() {
            return Err(Error::Busy);
        }
        let common = self
            .reservation
            .as_mut()
            .ok_or(Error::Permission)?
            .common
            .take()
            .ok_or(Error::Permission)?;
        let authority = ClosingProbeBorrowV1 { owner: self };
        match crate::arch::aarch64::pci::stop_probe_endpoint_v1(&authority, common) {
            Ok(stopped) if stopped.matches(&authority) => {
                self.stopped = Some(stopped);
                Ok(())
            }
            Ok(stopped) => {
                self.stopped = Some(stopped);
                Err(Error::HardwareUnknown)
            }
            Err((_error, common)) => {
                self.reservation
                    .as_mut()
                    .expect("Closing still owned")
                    .common = Some(common);
                Err(Error::HardwareUnknown)
            }
        }
    }

    fn finish_unmaps(
        mut self,
        runtime: &mut Runtime<crate::iommu::arch::aarch64::virtio::Transport>,
    ) -> Result<KnownProbeHardwareTerminalV1, Error> {
        let probe = self.reservation.as_ref().ok_or(Error::Permission)?;
        let authority = ClosingProbeBorrowV1 { owner: &self };
        if runtime.invalidated
            || !self.stopped.as_ref().is_some_and(|s| s.matches(&authority))
            || !runtime.probe.as_ref().is_some_and(|p| {
                p.phase == Phase::Closing
                    && p.nonce == probe.nonce
                    && p.root == probe.root
                    && p.binding == probe.binding
                    && p.expected_faults == probe.expected_faults
                    && p.guard == probe.guard
                    && p.target == probe.target
                    && p.pins.is_empty()
                    && p.mappings.is_empty()
                    && p.fence.is_none()
                    && p.common.is_none()
            })
        {
            return Err(Error::HardwareUnknown);
        }
        let expected = probe.fault_window.ok_or(Error::HardwareUnknown)?;
        // Endpoint reset/BME readback has completed, but the IOMMU queue and
        // fence remain owned. A late event invalidates before any UNMAP.
        runtime
            .hardware
            .check_diagnostic_close_prefix(expected)
            .map_err(|_| Error::HardwareUnknown)?;
        for (cap, identity, ack) in &probe.mappings {
            let index = runtime
                .objects
                .iter()
                .position(|o| {
                    matches!(o, Object::Mapping { owner, binding_res, identity: current,
                    mapped: true, quarantined: false, commands, .. }
                    if owner.cap == *cap && *binding_res == probe.binding.res_id
                        && current == identity && commands.map_identity(*current) == Some(*ack))
                })
                .ok_or(Error::HardwareUnknown)?;
            runtime.unmap_retained_mapping(index)?;
        }
        if runtime.objects.iter().any(|o| {
            matches!(o, Object::Mapping { binding_res, mapped: true, .. }
                if *binding_res == probe.binding.res_id)
        }) || !self
            .stopped
            .as_ref()
            .is_some_and(|s| s.matches(&ClosingProbeBorrowV1 { owner: &self }))
        {
            runtime.invalidated = true;
            return Err(Error::HardwareUnknown);
        }
        let sealed = runtime
            .hardware
            .seal_diagnostic_fault_window(expected, &ClosingProbeBorrowV1 { owner: &self })
            .map_err(|_| Error::HardwareUnknown)?;
        let mut after = sealed.audit();
        after.nonce = probe.nonce.get();
        after.target_pid = ResId::new(probe.target.ok_or(Error::HardwareUnknown)?.res_id).payload();
        if !self.pre_close_audit.same_retained_sequence(&after) {
            runtime.invalidated = true;
            return Err(Error::HardwareUnknown);
        }
        runtime
            .probe
            .as_mut()
            .ok_or(Error::HardwareUnknown)?
            .audit_snapshot = Some(after);
        self.sealed_audit = Some(sealed);
        // The terminal owns the actual Active fence and all dependencies.
        // It is never reconstructed from an ACK digest or inventory count.
        let fence = self
            .reservation
            .as_mut()
            .expect("owned Closing")
            .fence
            .take()
            .ok_or(Error::HardwareUnknown)?;
        Ok(KnownProbeHardwareTerminalV1 {
            owner: Some(self),
            fence: Some(fence),
        })
    }
}

#[cfg(all(target_arch = "aarch64", not(test)))]
#[must_use = "hardware terminal must be consumed by memory before dependency release"]
pub(crate) struct KnownProbeHardwareTerminalV1 {
    owner: Option<ClosingProbeOwnerV1>,
    fence: Option<crate::memory::arch::aarch64::ActiveFrameFenceV1>,
}
#[cfg(all(target_arch = "aarch64", not(test)))]
impl KnownProbeHardwareTerminalV1 {
    pub(crate) fn retirement_identity(&self) -> (NonZeroU64, Capability, Capability) {
        let probe = self
            .owner
            .as_ref()
            .expect("live terminal")
            .reservation
            .as_ref()
            .expect("same reservation");
        (probe.nonce, probe.root, probe.binding)
    }
    pub(crate) fn take_frame_fence(&mut self) -> crate::memory::arch::aarch64::ActiveFrameFenceV1 {
        self.fence
            .take()
            .expect("one actual hardware-terminal fence")
    }
    pub(crate) fn release_after_fence_retired(
        mut self,
        receipt: crate::memory::arch::aarch64::KnownProbeFenceRetiredV1,
    ) -> Result<RetiredProbeV1, isize> {
        if self.fence.is_some() || !receipt.matches(self.retirement_identity()) {
            return Err(abi::errno::EBUSY);
        }
        let mut owner = self.owner.take().expect("known hardware terminal owner");
        let mut probe = owner.reservation.take().expect("same Closing reservation");
        let retired = RetiredProbeV1 {
            nonce: probe.nonce,
            root: probe.root,
            binding: probe.binding,
            authorities: owner.authorities,
            sealed_audit: owner.sealed_audit.take().ok_or(abi::errno::EBUSY)?,
            projection_generation: owner.projection_generation,
        };
        // Only memory calls after the exact registry fence has retired. CPU
        // receipts, BAR window and RES pins can now be released normally.
        drop(owner.cpu.take());
        drop(owner.projection.take());
        drop(
            owner
                .stopped
                .take()
                .expect("known stopped endpoint")
                .into_window(),
        );
        probe.pins.clear();
        drop(probe);
        Ok(retired)
    }
}
#[cfg(all(target_arch = "aarch64", not(test)))]
impl Drop for KnownProbeHardwareTerminalV1 {
    fn drop(&mut self) {
        // Active Drop retains/quarantines Frame/root pins; Closing Drop retains
        // common window and the whole RES set. Neither enables a replay.
        drop(self.fence.take());
        drop(self.owner.take());
    }
}
#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) struct RetiredProbeV1 {
    nonce: NonZeroU64,
    root: Capability,
    binding: Capability,
    authorities: [(Capability, ResAuthoritySnapshotV1); 5],
    sealed_audit: crate::iommu::virtio_fault::SealedDiagnosticFaultAuditV2,
    projection_generation: u64,
}

#[cfg(all(target_arch = "aarch64", not(test)))]
#[allow(
    dead_code,
    reason = "private close entry precedes public diagnostic caller"
)]
pub(super) fn close_probe_v1(
    pid: u32,
    root: Capability,
    binding: Capability,
    endpoint: Capability,
    guard: Capability,
    target: Capability,
    expected_nonce: u64,
    expected_faults: u16,
) -> Result<(), Error> {
    let mut closing = begin_close_v1(
        pid,
        root,
        binding,
        endpoint,
        guard,
        target,
        expected_nonce,
        expected_faults,
    )?;
    closing.stop_endpoint()?; // PCI guard is already dropped on return
    let mut slot = super::live::RUNTIME.lock();
    let runtime = slot.as_mut().ok_or(Error::HardwareUnknown)?;
    let terminal = closing.finish_unmaps(runtime)?;
    drop(slot); // no Runtime/CAP/PCI guard can enter memory's outer locks
    let retired = crate::memory::arch::aarch64::retire_probe_frame_fence_v1(terminal)
        .map_err(|_| Error::HardwareUnknown)?;
    let mut slot = super::live::RUNTIME.lock();
    let runtime = slot.as_mut().ok_or(Error::HardwareUnknown)?;
    if !runtime.probe.as_ref().is_some_and(|p| {
        p.phase == Phase::Closing
            && p.nonce == retired.nonce
            && p.root == retired.root
            && p.binding == retired.binding
            && p.expected_faults == expected_faults
            && p.pins.is_empty()
            && p.mappings.is_empty()
    }) {
        runtime.invalidated = true;
        return Err(Error::HardwareUnknown);
    }
    let tombstone = runtime.probe.take().expect("same actual retired probe");
    runtime.closed_probe = Some(ClosedProbeV1 {
        nonce: retired.nonce,
        root,
        binding,
        endpoint,
        guard,
        target,
        authorities: retired.authorities,
        sealed_audit: retired.sealed_audit,
        projection_generation: retired.projection_generation,
    }); // only the actual memory retirement terminal reaches this publication
    drop(tombstone);
    Ok(())
}
#[cfg(all(target_arch = "aarch64", not(test)))]
impl Drop for ClosingProbeOwnerV1 {
    fn drop(&mut self) {
        if let Some(stopped) = self.stopped.take() {
            core::mem::forget(stopped);
        }
        if let Some(reservation) = self.reservation.take() {
            core::mem::forget(reservation);
        }
        if let Some(projection) = self.projection.take() {
            core::mem::forget(projection);
        }
        if let Some(cpu) = self.cpu.take() {
            core::mem::forget(cpu);
        }
    }
}

#[cfg(all(target_arch = "aarch64", not(test)))]
#[allow(
    dead_code,
    reason = "private hardware-stop suffix is the next connection"
)]
pub(super) fn begin_close_v1(
    pid: u32,
    root: Capability,
    binding: Capability,
    endpoint: Capability,
    guard: Capability,
    target: Capability,
    expected_nonce: u64,
    expected_faults: u16,
) -> Result<ClosingProbeOwnerV1, Error> {
    let (pair, caps) = capture_probe_authorities_v1(pid, root, binding, endpoint, guard, target)?;
    let mut slot = super::live::RUNTIME.lock();
    let runtime = slot.as_mut().ok_or(Error::Unavailable)?;
    if !runtime.probe.as_ref().is_some_and(|p| {
        p.nonce.get() == expected_nonce
            && p.expected_faults == expected_faults
            && p.root == root
            && p.binding == binding
            && p.endpoint_cap == endpoint
            && p.guard == guard
            && p.target == Some(target)
    }) {
        return Err(Error::Permission);
    }
    let result = runtime.begin_probe_close(pid, endpoint, &pair, &caps);
    drop(slot);
    drop(caps);
    drop(pair);
    result
}

#[cfg(all(target_arch = "aarch64", not(test)))]
fn capture_probe_authorities_v1(
    pid: u32,
    root: Capability,
    binding: Capability,
    endpoint: Capability,
    guard: Capability,
    target: Capability,
) -> Result<
    (
        crate::memory::arch::aarch64::ExactFrameFencePairAuthorityV1,
        ExactCapabilityMutationAuthorityV1,
    ),
    Error,
> {
    let target_resource = ResId::new(target.res_id);
    let target_pid = target_resource.payload();
    if !super::live::caller_is_current(pid)
        || target_resource.ty() != abi::proc::ENV_ROOT_RESOURCE_TYPE
        || target_pid == 0
        || target_pid == pid
    {
        return Err(Error::Permission);
    }
    // The actual N=2 writer/batch precedes CAP and Runtime, never reacquired
    // from projection scalars while a single-root writer is already held.
    let pair =
        crate::memory::arch::aarch64::ExactFrameFencePairAuthorityV1::capture([pid, target_pid])
            .map_err(|_| Error::Busy)?;
    let caps = capture_probe_caps_v1(pid, root, binding, endpoint, guard, target)?;
    Ok((pair, caps))
}

#[cfg(all(target_arch = "aarch64", not(test)))]
fn capture_probe_caps_v1(
    pid: u32,
    root: Capability,
    binding: Capability,
    endpoint: Capability,
    guard: Capability,
    target: Capability,
) -> Result<ExactCapabilityMutationAuthorityV1, Error> {
    use crate::cap::table::ExactCapabilityMutationRequestV1 as Request;
    let target_resource = ResId::new(target.res_id);
    let target_pid = target_resource.payload();
    if !super::live::caller_is_current(pid)
        || target_resource.ty() != abi::proc::ENV_ROOT_RESOURCE_TYPE
        || target_pid == 0
        || target_pid == pid
    {
        return Err(Error::Permission);
    }
    let parent_ns = crate::namespace::binding_or_unbound(pid).pid;
    let target_ns = crate::namespace::binding_or_unbound(target_pid).pid;
    if parent_ns.is_unbound() || target_ns.is_unbound() {
        return Err(Error::Permission);
    }
    let ram_rights = crate::cap::Rights::R
        | crate::cap::Rights::W
        | crate::cap::Rights::M
        | crate::cap::Rights::D;
    let caps = ExactCapabilityMutationAuthorityV1::capture(&[
        Request::scoped(
            pid,
            root,
            wire::RIGHTS,
            parent_ns,
            abi::capability::CapabilityDomain::PID,
        ),
        Request::scoped(
            pid,
            binding,
            wire::RIGHTS,
            parent_ns,
            abi::capability::CapabilityDomain::PID,
        ),
        Request::scoped(
            pid,
            endpoint,
            wire::RIGHTS,
            parent_ns,
            abi::capability::CapabilityDomain::PID,
        ),
        Request::resident(pid, guard, ram_rights.bits()),
        Request::scoped(
            target_pid,
            target,
            crate::cap::Rights::M.bits(),
            target_ns,
            abi::capability::CapabilityDomain::PID,
        ),
    ])
    .ok_or(Error::Permission)?;
    if !super::live::caller_is_current(pid)
        || crate::namespace::binding_or_unbound(pid).pid != parent_ns
        || crate::namespace::binding_or_unbound(target_pid).pid != target_ns
    {
        return Err(Error::Permission);
    }
    Ok(caps)
}

#[cfg(all(target_arch = "aarch64", not(test)))]
pub(super) fn prepare_fault_window_v1(
    pid: u32,
    root: Capability,
    binding: Capability,
    guard: Capability,
    target: Capability,
    expected_faults: u16,
) -> Result<crate::iommu::virtio_fault::DiagnosticFaultExpectationV2, Error> {
    use crate::cap::table::ExactCapabilityMutationRequestV1 as Request;
    let target_resource = ResId::new(target.res_id);
    let target_pid = target_resource.payload();
    let ram_rights = crate::cap::Rights::R
        | crate::cap::Rights::W
        | crate::cap::Rights::M
        | crate::cap::Rights::D;
    if !super::live::caller_is_current(pid)
        || target_resource.ty() != abi::proc::ENV_ROOT_RESOURCE_TYPE
        || target_pid == 0
        || target_pid == pid
        || target.rights & crate::cap::Rights::M.bits() == 0
        || ResId::new(guard.res_id).ty() != 0
        || guard.rights & ram_rights.bits() != ram_rights.bits()
        || [root, binding].iter().any(|cap| {
            ResId::new(cap.res_id).ty() != abi::capability::IOMMU_RESOURCE_TYPE_V2
                || cap.rights != wire::RIGHTS
        })
    {
        return Err(Error::Permission);
    }
    let parent_ns = crate::namespace::binding_or_unbound(pid).pid;
    let target_ns = crate::namespace::binding_or_unbound(target_pid).pid;
    if parent_ns.is_unbound() || target_ns.is_unbound() {
        return Err(Error::Permission);
    }
    let caps = ExactCapabilityMutationAuthorityV1::capture(&[
        Request::scoped(
            pid,
            root,
            wire::RIGHTS,
            parent_ns,
            abi::capability::CapabilityDomain::PID,
        ),
        Request::scoped(
            pid,
            binding,
            wire::RIGHTS,
            parent_ns,
            abi::capability::CapabilityDomain::PID,
        ),
        Request::resident(pid, guard, ram_rights.bits()),
        Request::scoped(
            target_pid,
            target,
            crate::cap::Rights::M.bits(),
            target_ns,
            abi::capability::CapabilityDomain::PID,
        ),
    ])
    .ok_or(Error::Permission)?;
    if !super::live::caller_is_current(pid)
        || crate::namespace::binding_or_unbound(pid).pid != parent_ns
        || crate::namespace::binding_or_unbound(target_pid).pid != target_ns
    {
        return Err(Error::Permission);
    }
    let mut slot = super::live::RUNTIME.lock();
    let runtime = slot.as_mut().ok_or(Error::Unavailable)?;
    if !runtime.probe.as_ref().is_some_and(|p| {
        p.expected_faults == expected_faults
            && p.root == root
            && p.binding == binding
            && p.guard == guard
            && p.target == Some(target)
    }) {
        return Err(Error::Permission);
    }
    runtime.bind_probe_fault_window(pid, &caps)
}

#[cfg(all(target_arch = "aarch64", not(test)))]
pub(super) fn prepare_probe_v1(
    pid: u32,
    root: Capability,
    binding: Capability,
    guard: Capability,
    target: Capability,
    endpoint: Capability,
    expected_faults: u16,
) -> Result<(), Error> {
    use crate::cap::table::ExactCapabilityMutationRequestV1 as Request;
    use crate::memory::arch::aarch64::ExactFrameFencePairAuthorityV1;
    let target_resource = ResId::new(target.res_id);
    let target_pid = target_resource.payload();
    let ram_rights = crate::cap::Rights::R
        | crate::cap::Rights::W
        | crate::cap::Rights::M
        | crate::cap::Rights::D;
    if !super::live::caller_is_current(pid)
        || target_resource.ty() != abi::proc::ENV_ROOT_RESOURCE_TYPE
        || target_pid == 0
        || target_pid == pid
        || target.rights & crate::cap::Rights::M.bits() == 0
        || ResId::new(guard.res_id).ty() != 0
        || guard.rights & ram_rights.bits() != ram_rights.bits()
        || [root, binding].iter().any(|cap| {
            ResId::new(cap.res_id).ty() != abi::capability::IOMMU_RESOURCE_TYPE_V2
                || cap.rights != wire::RIGHTS
        })
    {
        return Err(Error::Permission);
    }
    // Owned input is copied before this entry. Real N=2 writers and one batch
    // MappingLease precede RES/CAP/Runtime. There is no usercopy in this suffix.
    let pair = ExactFrameFencePairAuthorityV1::capture([pid, target_pid]).map_err(|error| {
        crate::util::arch::trace_internal_rejection_v1(1, &error);
        Error::Busy
    })?;
    let parent_ns = crate::namespace::binding_or_unbound(pid).pid;
    let target_ns = crate::namespace::binding_or_unbound(target_pid).pid;
    if parent_ns.is_unbound() || target_ns.is_unbound() {
        return Err(Error::Permission);
    }
    let caps = ExactCapabilityMutationAuthorityV1::capture(&[
        Request::scoped(
            pid,
            root,
            wire::RIGHTS,
            parent_ns,
            abi::capability::CapabilityDomain::PID,
        ),
        Request::scoped(
            pid,
            binding,
            wire::RIGHTS,
            parent_ns,
            abi::capability::CapabilityDomain::PID,
        ),
        Request::scoped(
            pid,
            endpoint,
            wire::RIGHTS,
            parent_ns,
            abi::capability::CapabilityDomain::PID,
        ),
        Request::resident(pid, guard, ram_rights.bits()),
        Request::scoped(
            target_pid,
            target,
            crate::cap::Rights::M.bits(),
            target_ns,
            abi::capability::CapabilityDomain::PID,
        ),
    ])
    .ok_or(Error::Permission)?;
    let target_authority = caps.authority_for(target).ok_or(Error::Permission)?;
    let target_identity =
        crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(
            target_pid,
        )
        .ok_or(Error::Permission)?;
    if target_authority.meta.owner != target_pid
        || !pair.matches_participant(target_identity)
        || !caps.revalidate_all()
        || !super::live::caller_is_current(pid)
        || crate::namespace::binding_or_unbound(pid).pid != parent_ns
        || crate::namespace::binding_or_unbound(target_pid).pid != target_ns
    {
        return Err(Error::Permission);
    }
    let mut slot = super::live::RUNTIME.lock();
    let runtime = slot.as_mut().ok_or(Error::Unavailable)?;
    let captured = runtime.reserve_probe(
        pid,
        root,
        binding,
        guard,
        expected_faults,
        &caps,
        target,
        endpoint,
    );
    // The reservation now owns dependencies independently. Explicitly drop
    // both actual guards before memory takes its outer resident/census locks.
    drop(slot);
    drop(caps);
    let mut capture = match captured {
        Ok(value) => value,
        Err(error) => {
            drop(pair);
            crate::util::arch::trace_internal_rejection_v1(2, &error);
            return Err(error);
        }
    };
    let frames = core::mem::take(&mut capture.frames);
    let installed = pair.install(frames);
    let mut slot = super::live::RUNTIME.lock();
    let Some(runtime) = slot.as_mut() else {
        // Installed Active retains itself on Drop. The impossible lost
        // Runtime owner must never be interpreted as a cancellable prefix.
        drop(installed);
        return Err(Error::HardwareUnknown);
    };
    match installed {
        Ok(fence) => runtime.retain_probe_fence(capture, fence),
        Err(error) => {
            let cancelled = runtime.cancel_probe_before_fence(capture);
            drop(slot);
            crate::util::arch::trace_internal_rejection_v1(3, &error);
            cancelled?;
            Err(Error::Busy)
        }
    }
}

fn ranges_overlap(a: IommuMappingIdentityV2, b: IommuMappingIdentityV2) -> bool {
    let range = |mapping: IommuMappingIdentityV2| -> Option<(u64, u64)> {
        let start = mapping.pfn().checked_mul(abi::iommu::PAGE_SIZE)?;
        Some((
            start,
            start.checked_add(mapping.page_count().checked_mul(abi::iommu::PAGE_SIZE)?)?,
        ))
    };
    match (range(a), range(b)) {
        (Some((a, ae)), Some((b, be))) => a < be && b < ae,
        _ => true,
    }
}

#[cfg(test)]
pub(super) fn resource_reservation_tests<H: Hardware>(
    runtime: &mut Runtime<H>,
    pid: u32,
    ns: abi::namespace::NamespaceId,
    root: Capability,
    binding: Capability,
    mapping: Capability,
    pages: &[Capability],
) {
    use crate::cap::table::ExactCapabilityMutationRequestV1 as Request;
    let rights = crate::cap::Rights::R
        | crate::cap::Rights::W
        | crate::cap::Rights::M
        | crate::cap::Rights::D;
    let capture = |guard| {
        ExactCapabilityMutationAuthorityV1::capture(&[
            Request::scoped(
                pid,
                root,
                wire::RIGHTS,
                ns,
                abi::capability::CapabilityDomain::PID,
            ),
            Request::scoped(
                pid,
                binding,
                wire::RIGHTS,
                ns,
                abi::capability::CapabilityDomain::PID,
            ),
            Request::resident(pid, guard, rights.bits()),
        ])
        .unwrap()
    };
    let mapped_caps = capture(pages[0]);
    assert!(
        matches!(
            runtime.reserve_probe(pid, root, binding, pages[0], 0, &mapped_caps),
            Err(Error::Permission)
        ),
        "guard overlap is rejected before reservation"
    );
    drop(mapped_caps);
    assert!(runtime.probe.is_none());
    let resource = ResId::make(0, ResId::new(pages[pages.len() - 1].res_id).payload() + 1);
    RES_TABLE.claim(resource, pid).unwrap();
    let guard = Capability {
        res_id: resource.0,
        rights: rights.bits(),
        mac: make_mac(resource.0, rights.bits()),
    };
    crate::cap::table::insert(pid, guard, ns, abi::capability::CapabilityDomain::GENERIC).unwrap();
    let caps = capture(guard);
    let next = runtime.next_probe;
    runtime.next_probe = None;
    assert!(matches!(
        runtime.reserve_probe(pid, root, binding, guard, 0, &caps),
        Err(Error::Capacity)
    ));
    runtime.next_probe = next;
    let guard_start = u64::from(resource.payload()) * abi::iommu::PAGE_SIZE;
    runtime.endpoints[0]
        .reserved
        .push(super::super::virtio_probe::ReservedRegion {
            subtype: 0,
            first: guard_start + 17,
            last: guard_start + 31,
        })
        .unwrap();
    assert!(matches!(
        runtime.reserve_probe(pid, root, binding, guard, 0, &caps),
        Err(Error::Permission)
    ));
    runtime.endpoints[0].reserved.clear();
    let first = runtime
        .reserve_probe(pid, root, binding, guard, 0, &caps)
        .unwrap();
    let first_nonce = first.nonce;
    assert!(matches!(
        runtime.reserve_probe(pid, root, binding, guard, 0, &caps),
        Err(Error::Busy)
    ));
    drop(caps); // operations below reacquire the actual CapTable guard
    assert!(
        RES_TABLE.release(resource, pid).is_err(),
        "guard is retained across unlocked scan"
    );
    runtime.probe.as_mut().unwrap().phase = Phase::Closing;
    for (op, cap) in [
        (wire::UNMAP_PAGE, mapping),
        (wire::DETACH, binding),
        (wire::RELEASE, root),
        (wire::RELEASE, binding),
        (wire::RELEASE, mapping),
    ] {
        let mut request = wire::Request::new(op);
        request.root = root;
        request.first = cap;
        let control = IommuCapControlV2::capture(pid, ns, &[root, cap]).unwrap();
        assert_eq!(
            runtime.execute(pid, request, control).err(),
            Some(Error::Busy)
        );
    }
    let control = IommuCapControlV2::capture_owned_run(pid, ns, root, binding, pages).unwrap();
    assert_eq!(
        runtime
            .map_owned_pages(pid, root, binding, pages, control)
            .err(),
        Some(Error::Busy)
    );
    assert!(runtime.probe.as_ref().unwrap().phase == Phase::Closing);
    // Fixture-only restore of the prefix. Production Closing has no cancel.
    runtime.probe.as_mut().unwrap().phase = Phase::Preparing;
    runtime.cancel_probe_before_fence(first).unwrap();
    assert!(runtime.probe.is_none());
    let caps = capture(guard);
    let second = runtime
        .reserve_probe(pid, root, binding, guard, 0, &caps)
        .unwrap();
    assert!(
        second.nonce > first_nonce,
        "cancel cannot reuse a window identity"
    );
    drop(caps);
    let wrong = ProbeCaptureV1 { nonce: first_nonce };
    assert_eq!(
        runtime.cancel_probe_before_fence(wrong),
        Err(Error::HardwareUnknown)
    );
    assert!(runtime.invalidated && runtime.probe.is_some());
    assert!(
        RES_TABLE.release(resource, pid).is_err(),
        "wrong completion retains every dependency"
    );
    // Fixture-only reconciliation uses the still-owned exact prefix key. No
    // production caller can construct/recover it after a failed completion.
    runtime.cancel_probe_before_fence(second).unwrap();
    runtime.invalidated = false;
    crate::cap::table::remove(pid, resource);
    RES_TABLE.release(resource, pid).unwrap();
}
