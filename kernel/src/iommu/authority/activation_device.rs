//! Normal candidate device/fault custody. BME readback never constructs activation.
use super::*;
use abi::iommu_activation as a;

pub(super) struct Slot {
    request: a::DeviceRequest,
    data: a::DeviceObservation,
    owner: Option<Owner>,
    #[cfg(all(target_arch = "aarch64", not(test)))]
    memory_span: (u64, u64),
    #[cfg(all(target_arch = "aarch64", not(test)))]
    retired_proof: Option<PositiveOwner>,
}
impl Slot {
    pub(super) fn retired(&self) -> bool {
        self.data.phase == a::DEVICE_CANCELLED && self.owner.is_none()
    }
}
#[cfg(all(target_arch = "aarch64", not(test)))]
pub(super) struct TerminalObservation {
    pub request: a::DeviceRequest,
    pub data: a::DeviceObservation,
    pub denied: bool,
    pub ram_before: abi::proof::Digest256,
    pub ram_after: abi::proof::Digest256,
    pub fault_digest: [u8; 32],
}
#[cfg(all(target_arch = "aarch64", not(test)))]
impl Slot {
    pub(super) fn terminal_observation(&self) -> Option<TerminalObservation> {
        use sha2::{Digest, Sha256};
        if !self.retired() {
            return None;
        }
        let p = self.retired_proof.as_ref()?;
        let key = (
            self.data.endpoint,
            self.data.endpoint_resource,
            self.data.endpoint_generation,
        );
        if !p.arm_attempted
            || !p.stop_attempted
            || !p.arm.as_ref()?.matches_key(key)
            || !p.stopped.as_ref()?.matches_key(key)
        {
            return None;
        }
        let sealed = p.sealed.as_ref()?;
        if Some(sealed.scope()) != p.window
            || sealed.denied() != p.denied
            || sealed.scope().nonce.get() != self.request.nonce
            || sealed.scope().incarnation.get() != self.data.backend_incarnation
        {
            return None;
        }
        let before = p.ram_before?;
        let after = p.ram_after?;
        if before.is_zero() || after.is_zero() || (!p.denied && before == after) {
            return None;
        }
        let fault_digest = match sealed {
            SealedWindow::NoFault(value) => {
                let s = value.snapshot();
                if s.phase != crate::iommu::activation_fault::ActivationFaultPhaseV2::Sealed
                    || s.first_used != 0
                    || s.last_used != 0
                    || s.record_count != 0
                    || s.guard_before.is_zero()
                    || s.guard_after != Some(s.guard_before)
                {
                    return None;
                }
                let mut hash = Sha256::new();
                hash.update(b"kagiroi.iommu.activation.no-fault-terminal.v2\0");
                hash.update(self.data.encode());
                hash.update(s.guard_before.as_bytes());
                hash.finalize().into()
            }
            SealedWindow::Denied(value) => {
                let audit = value.audit(self.data);
                if !audit.valid() || audit.phase != 4 {
                    return None;
                }
                Sha256::digest(audit.encode()).into()
            }
        };
        Some(TerminalObservation {
            request: self.request,
            data: self.data,
            denied: p.denied,
            ram_before: before,
            ram_after: after,
            fault_digest,
        })
    }
}
struct Owner {
    pins: Vec<(Pin, ResAuthoritySnapshotV1)>,
    #[cfg(all(target_arch = "aarch64", not(test)))]
    fence: Option<crate::memory::arch::aarch64::ActiveFrameFenceV1>,
    #[cfg(all(target_arch = "aarch64", not(test)))]
    positive: PositiveOwner,
    #[cfg(test)]
    fence: Option<TestFence>,
}
struct ReleasedOwner {
    #[cfg(all(target_arch = "aarch64", not(test)))]
    proof: Option<PositiveOwner>,
}
impl Owner {
    fn release_known(mut self) -> Result<ReleasedOwner, Error> {
        if self.fence.is_some() {
            return Err(Error::HardwareUnknown);
        }
        #[cfg(all(target_arch = "aarch64", not(test)))]
        if (self.positive.arm_attempted
            && (self.positive.stopped.is_none() || self.positive.sealed.is_none()))
            || (self.positive.window.is_some() && self.positive.sealed.is_none())
        {
            return Err(Error::HardwareUnknown);
        }
        #[cfg(all(target_arch = "aarch64", not(test)))]
        if self
            .positive
            .sealed
            .as_ref()
            .is_some_and(|sealed| sealed.denied() != self.positive.denied)
        {
            return Err(Error::HardwareUnknown);
        }
        #[cfg(all(target_arch = "aarch64", not(test)))]
        let proof = if self.positive.arm_attempted {
            if self.positive.ram_before.is_none() || self.positive.ram_after.is_none() {
                return Err(Error::HardwareUnknown);
            }
            Some(core::mem::replace(
                &mut self.positive,
                PositiveOwner::empty(),
            ))
        } else {
            None
        };
        drop(core::mem::take(&mut self.pins));
        Ok(ReleasedOwner {
            #[cfg(all(target_arch = "aarch64", not(test)))]
            proof,
        })
    }
}
impl Drop for Owner {
    fn drop(&mut self) {
        core::mem::forget(core::mem::take(&mut self.pins));
    }
}
#[cfg(test)]
struct TestFence;
#[cfg(all(target_arch = "aarch64", not(test)))]
enum SealedWindow {
    NoFault(crate::iommu::activation_fault::SealedActivationNoFaultV2),
    Denied(crate::iommu::activation_denied::SealedDenied),
}
#[cfg(all(target_arch = "aarch64", not(test)))]
impl SealedWindow {
    fn scope(&self) -> crate::iommu::activation_fault::ActivationFaultScopeV2 {
        match self {
            Self::NoFault(value) => value.snapshot().scope,
            Self::Denied(value) => value.scope(),
        }
    }
    fn denied(&self) -> bool {
        matches!(self, Self::Denied(_))
    }
}
#[cfg(all(target_arch = "aarch64", not(test)))]
struct PositiveOwner {
    denied: bool,
    window: Option<crate::iommu::activation_fault::ActivationFaultScopeV2>,
    sealed: Option<SealedWindow>,
    arm_attempted: bool,
    arm: Option<crate::arch::aarch64::pci::ActivationDeviceArmV2>,
    stop_attempted: bool,
    stopped: Option<crate::arch::aarch64::pci::KnownStoppedActivationDeviceV2>,
    ram_before: Option<abi::proof::Digest256>,
    ram_after: Option<abi::proof::Digest256>,
}
#[cfg(all(target_arch = "aarch64", not(test)))]
impl PositiveOwner {
    fn empty() -> Self {
        Self {
            denied: false,
            window: None,
            sealed: None,
            arm_attempted: false,
            arm: None,
            stop_attempted: false,
            stopped: None,
            ram_before: None,
            ram_after: None,
        }
    }
}
pub(super) struct Capture {
    slot: usize,
    request: a::DeviceRequest,
    #[cfg(all(target_arch = "aarch64", not(test)))]
    frames: Vec<crate::memory::arch::aarch64::OwnedPhysicalFenceFrameV1>,
}
// Shared production transition predicate. The caller records this phase before
#[cfg(all(target_arch = "aarch64", not(test)))]
struct CpuWriteCapture {
    slot: usize,
    request: a::DeviceRequest,
    fence: crate::memory::arch::aarch64::ActiveFrameFenceV1,
}
// Shared production transition predicate. The caller records this phase before
// any observation/effect; Unknown permits only one exact safety-stop attempt.
// Data comparison only. Authentication still requires the retained six-cap
// slot, actual live projection and exact N=2 address/root pair below.
fn projection_is_retained_receiver(caller: u32, receiver: u32, projected: u32) -> bool {
    abi::proc::exact_pid_identity_is_valid_v1(caller)
        && abi::proc::exact_pid_identity_is_valid_v1(receiver)
        && receiver != caller
        && projected == receiver
}
fn begin_positive_phase(
    phase: u32,
    operation: u32,
    arm_attempted: bool,
    stop_attempted: bool,
) -> Option<u32> {
    match operation {
        a::DEVICE_POSITIVE_WINDOW | a::DEVICE_DENIED_WINDOW
            if phase == a::DEVICE_FENCED && !arm_attempted && !stop_attempted =>
        {
            Some(a::DEVICE_WINDOW_PREPARING)
        }
        a::DEVICE_ARM_POSITIVE | a::DEVICE_ARM_DENIED
            if phase == a::DEVICE_WINDOW_READY && !arm_attempted && !stop_attempted =>
        {
            Some(a::DEVICE_ARMING)
        }
        a::DEVICE_STOP_POSITIVE | a::DEVICE_STOP_DENIED
            if matches!(phase, a::DEVICE_ARMED | a::DEVICE_UNKNOWN)
                && arm_attempted
                && !stop_attempted =>
        {
            Some(a::DEVICE_STOPPING)
        }
        _ => None,
    }
}
impl<H: Hardware> Runtime<H> {
    pub(super) fn reserve_device(
        &mut self,
        pid: u32,
        request: a::DeviceRequest,
        guard: &IommuCapControlV2,
        target_incarnation: NonZeroU64,
    ) -> Result<Capture, Error> {
        if !request.canonical() || request.operation != a::DEVICE_PREPARE {
            return Err(Error::Invalid);
        }
        self.root(pid, request.root, guard)?;
        let candidate = self.activation.as_ref().ok_or(Error::Permission)?;
        if !candidate.mapping_scope(
            self,
            guard,
            pid,
            request.root,
            request.nonce,
            request.binding,
        ) || candidate.devices.len() == a::MAX_BINDINGS
            || candidate.devices.iter().any(|s| {
                s.request.binding == request.binding || s.request.mapping == request.mapping
            })
        {
            return Err(Error::Busy);
        }
        let bi = self.index(pid, request.binding, guard)?;
        let ei = self.index(pid, request.endpoint, guard)?;
        let mi = self.index(pid, request.mapping, guard)?;
        let Object::Binding {
            endpoint_res,
            endpoint,
            endpoint_generation,
            attached: true,
            quarantined: false,
            ..
        } = &self.objects[bi]
        else {
            return Err(Error::Permission);
        };
        if *endpoint_res != request.endpoint.res_id {
            return Err(Error::Permission);
        }
        let Object::Endpoint {
            owner,
            binding: Some(binding),
            cpu_active: true,
            quarantined: false,
            ..
        } = &self.objects[ei]
        else {
            return Err(Error::Permission);
        };
        if *binding != request.binding.res_id || owner.generation() != *endpoint_generation {
            return Err(Error::Permission);
        }
        let Object::Mapping {
            owner: mapping_owner,
            binding_res,
            identity,
            page_pins,
            binding_dependency: Some(dependency),
            mapped: true,
            quarantined: false,
            commands,
            activation_tag: Some(tag),
            ..
        } = &self.objects[mi]
        else {
            return Err(Error::Permission);
        };
        if *binding_res != request.binding.res_id
            || tag.nonce.get() != request.nonce
            || !dependency.matches(&self.objects)
            || page_pins.len() as u64 != identity.page_count()
        {
            return Err(Error::Permission);
        }
        let ack = commands.map_identity(*identity).ok_or(Error::Permission)?;
        let guard_res = ResId::new(request.guard.res_id);
        let ga = guard
            .authority_for(request.guard)
            .ok_or(Error::Permission)?;
        let target_pid = ResId::new(request.target_root.res_id).payload();
        if target_pid == pid
            || ga.meta.owner != pid
            || guard_res.ty() != 0
            || guard
                .authority_for(request.target_root)
                .is_none_or(|t| t.meta.owner != target_pid)
            || self.objects.iter().any(|o| match o {
                Object::Mapping { identity, .. } => {
                    u64::from(guard_res.payload()) >= identity.pfn()
                        && u64::from(guard_res.payload())
                            < identity.pfn() + identity.page_count() as u64
                }
                _ => false,
            })
        {
            return Err(Error::Permission);
        }
        let caps = [
            request.root,
            request.binding,
            request.endpoint,
            request.mapping,
            request.guard,
            request.target_root,
        ];
        let mut pins = Vec::new();
        pins.try_reserve_exact(caps.len())
            .map_err(|_| Error::Capacity)?;
        for cap in caps {
            let authority = guard.authority_for(cap).ok_or(Error::Permission)?;
            pins.push((
                RES_TABLE
                    .pin_dependency_authority(ResId::new(cap.res_id), authority)
                    .map_err(|_| Error::Busy)?,
                authority,
            ));
        }
        #[cfg(all(target_arch = "aarch64", not(test)))]
        let mut frames = {
            let mut frames = Vec::new();
            frames
                .try_reserve_exact(page_pins.len() + 1)
                .map_err(|_| Error::Capacity)?;
            let mut ordered: Vec<_> = page_pins.iter().collect();
            ordered.sort_unstable_by_key(|p| p.resource_identity().0);
            for (i, p) in ordered.into_iter().enumerate() {
                let res = p.resource_identity();
                let authority = RES_TABLE
                    .authority_snapshot_of(res)
                    .ok_or(Error::Permission)?;
                if res.ty() != 0
                    || u64::from(res.payload()) != identity.pfn() + i as u64
                    || authority.meta.owner != pid
                    || !p.matches_authority_exact(res, authority)
                {
                    return Err(Error::Permission);
                }
                frames.push(
                    crate::memory::arch::aarch64::OwnedPhysicalFenceFrameV1::capture(
                        pid, res, authority, p,
                    )
                    .map_err(|_| Error::Busy)?,
                );
            }
            frames
        };
        #[cfg(all(target_arch = "aarch64", not(test)))]
        frames.push(
            crate::memory::arch::aarch64::OwnedPhysicalFenceFrameV1::capture(
                pid, guard_res, ga, &pins[4].0,
            )
            .map_err(|_| Error::Busy)?,
        );
        let data = a::DeviceObservation {
            phase: a::DEVICE_PREPARING,
            nonce: request.nonce,
            endpoint: *endpoint,
            endpoint_resource: request.endpoint.res_id,
            endpoint_generation: endpoint_generation.get(),
            mapping_generation: mapping_owner.generation().get(),
            guard_resource: request.guard.res_id,
            target_pid,
            target_address_incarnation: target_incarnation.get(),
            frame_count: identity.page_count() as u32 + 1,
            backend_incarnation: ack.backend_incarnation.get(),
        };
        let slots = &mut self.activation.as_mut().unwrap().devices;
        let slot = slots.len();
        slots.push(Slot {
            request,
            data,
            #[cfg(all(target_arch = "aarch64", not(test)))]
            memory_span: (identity.pfn(), identity.page_count()),
            #[cfg(all(target_arch = "aarch64", not(test)))]
            retired_proof: None,
            owner: Some(Owner {
                pins,
                fence: None,
                #[cfg(all(target_arch = "aarch64", not(test)))]
                positive: PositiveOwner::empty(),
            }),
        });
        Ok(Capture {
            slot,
            request,
            #[cfg(all(target_arch = "aarch64", not(test)))]
            frames,
        })
    }
    pub(super) fn device_observe(
        &self,
        pid: u32,
        request: a::DeviceRequest,
        guard: &IommuCapControlV2,
    ) -> Result<a::DeviceObservation, Error> {
        self.root(pid, request.root, guard)?;
        let candidate = self.activation.as_ref().ok_or(Error::Permission)?;
        if !candidate.mapping_scope(
            self,
            guard,
            pid,
            request.root,
            request.nonce,
            request.binding,
        ) {
            return Err(Error::Permission);
        }
        let slot = candidate
            .devices
            .iter()
            .find(|s| s.request.same_scope(request))
            .ok_or(Error::Permission)?;
        if slot.owner.as_ref().is_some_and(|o| {
            o.pins
                .iter()
                .any(|(p, a)| !p.matches_authority_exact(p.resource_identity(), *a))
        }) {
            return Err(Error::HardwareUnknown);
        }
        #[cfg(all(target_arch = "aarch64", not(test)))]
        if let Some(owner) = slot.owner.as_ref() {
            if let Some(fence) = owner.fence.as_ref() {
                let guard = owner
                    .pins
                    .iter()
                    .find(|(p, _)| p.resource_identity().0 == request.guard.res_id)
                    .ok_or(Error::HardwareUnknown)?;
                if fence
                    .member_physical(guard.0.resource_identity(), guard.1)
                    .is_none()
                {
                    return Err(Error::HardwareUnknown);
                }
            }
        }
        Ok(slot.data)
    }
    pub(super) fn cancel_before_fence(&mut self, capture: Capture) -> Result<(), Error> {
        let slots = &mut self.activation.as_mut().ok_or(Error::Permission)?.devices;
        let slot = slots.get(capture.slot).ok_or(Error::Permission)?;
        if slot.request != capture.request
            || slot.data.phase != a::DEVICE_PREPARING
            || slot.owner.as_ref().is_none_or(|o| o.fence.is_some())
        {
            return Err(Error::HardwareUnknown);
        }
        // Preserve the attempted identity; the one-use slot is not reusable.
        let slot = &mut slots[capture.slot];
        slot.owner
            .take()
            .ok_or(Error::HardwareUnknown)?
            .release_known()?;
        slot.data.phase = a::DEVICE_CANCELLED;
        Ok(())
    }
}

#[cfg(all(target_arch = "aarch64", not(test)))]
impl Runtime<crate::iommu::arch::aarch64::virtio::Transport> {
    fn retain_device_fence(
        &mut self,
        capture: Capture,
        fence: crate::memory::arch::aarch64::ActiveFrameFenceV1,
    ) -> Result<(), Error> {
        let current = !self.invalidated && self.probe.is_none();
        let slot = self
            .activation
            .as_mut()
            .and_then(|c| c.devices.get_mut(capture.slot))
            .ok_or(Error::HardwareUnknown)?;
        if slot.request != capture.request || slot.data.phase != a::DEVICE_PREPARING {
            drop(fence);
            return Err(Error::HardwareUnknown);
        }
        let owner = slot.owner.as_mut().ok_or(Error::HardwareUnknown)?;
        if owner.fence.is_some() {
            drop(fence);
            return Err(Error::HardwareUnknown);
        }
        owner.fence = Some(fence);
        if !current
            || owner
                .pins
                .iter()
                .any(|(p, a)| !p.matches_authority_exact(p.resource_identity(), *a))
        {
            slot.data.phase = a::DEVICE_UNKNOWN;
            return Err(Error::HardwareUnknown);
        }
        slot.data.phase = a::DEVICE_FENCED;
        Ok(())
    }
}

#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) struct DeviceFenceBorrowV2<'a> {
    slot: &'a Slot,
}

#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) struct ActivationWindowBorrowV2<'a> {
    slot: &'a Slot,
}
#[cfg(all(target_arch = "aarch64", not(test)))]
impl ActivationWindowBorrowV2<'_> {
    fn ram_digest(&self) -> Option<abi::proof::Digest256> {
        use sha2::{Digest, Sha256};
        let slot = self.slot;
        let owner = slot.owner.as_ref()?;
        let fence = owner.fence.as_ref()?;
        let (pfn, count) = slot.memory_span;
        if count == 0
            || count > abi::iommu_control::MAX_MAP_RUN_PAGES_V2 as u64
            || count + 1 != u64::from(slot.data.frame_count)
            || !fence.cpu_writes_excluded()
        {
            return None;
        }
        let mut hash = Sha256::new();
        hash.update(b"kagiroi.iommu.activation.owned-ram.v2\0");
        for value in [
            slot.data.nonce,
            slot.data.backend_incarnation,
            slot.data.mapping_generation,
            slot.data.target_address_incarnation,
            pfn,
            count,
        ] {
            hash.update(value.to_le_bytes());
        }
        for value in [
            slot.request.binding.res_id,
            slot.request.mapping.res_id,
            slot.data.target_pid,
        ] {
            hash.update(value.to_le_bytes());
        }
        for index in 0..count {
            let id = ResId::make(0, u32::try_from(pfn.checked_add(index)?).ok()?);
            let authority = RES_TABLE.authority_snapshot_of(id)?;
            if authority.meta.owner != owner.pins.first()?.1.meta.owner {
                return None;
            }
            let physical = fence.member_physical(id, authority)?;
            if physical != (pfn + index).checked_mul(4096)? {
                return None;
            }
            let address = crate::arch::aarch64::phys_to_virt(physical);
            unsafe {
                crate::arch::aarch64::cpu::cache_invalidate_range(address, 4096);
            }
            for offset in 0..4096 {
                hash.update([unsafe { core::ptr::read_volatile(address.add(offset)) }]);
            }
        }
        fence
            .cpu_writes_excluded()
            .then(|| abi::proof::Digest256::from_bytes(hash.finalize().into()))
    }
    pub(in crate::iommu) fn observation_parts(
        &self,
    ) -> Option<crate::iommu::activation_fault::ActivationFaultScopeV2> {
        let owner = self.slot.owner.as_ref()?;
        if owner
            .pins
            .iter()
            .any(|(p, a)| !p.matches_authority_exact(p.resource_identity(), *a))
        {
            return None;
        }
        let guard = owner
            .pins
            .iter()
            .find(|(p, _)| p.resource_identity().0 == self.slot.request.guard.res_id)?;
        let physical = owner
            .fence
            .as_ref()?
            .member_physical(guard.0.resource_identity(), guard.1)?;
        Some(crate::iommu::activation_fault::ActivationFaultScopeV2 {
            incarnation: NonZeroU64::new(self.slot.data.backend_incarnation)?,
            nonce: NonZeroU64::new(self.slot.request.nonce)?,
            endpoint: self.slot.data.endpoint,
            endpoint_resource: self.slot.data.endpoint_resource,
            endpoint_generation: NonZeroU64::new(self.slot.data.endpoint_generation)?,
            guard_address: physical,
        })
    }
    pub(in crate::iommu) fn guard_digest(&self) -> Option<abi::proof::Digest256> {
        use sha2::{Digest, Sha256};
        let scope = self.observation_parts()?;
        let address = crate::arch::aarch64::phys_to_virt(scope.guard_address);
        unsafe {
            crate::arch::aarch64::cpu::cache_invalidate_range(address, 4096);
        }
        let mut hash = Sha256::new();
        for i in 0..4096 {
            hash.update([unsafe { core::ptr::read_volatile(address.add(i)) }]);
        }
        self.observation_parts().filter(|now| *now == scope)?;
        Some(abi::proof::Digest256::from_bytes(hash.finalize().into()))
    }
    fn key(&self) -> Option<(u32, u32, u64)> {
        let s = self.observation_parts()?;
        Some((s.endpoint, s.endpoint_resource, s.endpoint_generation.get()))
    }
}
#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) struct ActivationArmBorrowV2<'a> {
    window: ActivationWindowBorrowV2<'a>,
    pair: &'a crate::memory::arch::aarch64::ExactFrameFencePairAuthorityV1,
    projection: &'a alloc::sync::Arc<crate::memory::arch::aarch64::EndpointMmioProjectionV1>,
}
#[cfg(all(target_arch = "aarch64", not(test)))]
impl ActivationArmBorrowV2<'_> {
    pub(crate) fn cpu_owner_parts(&self) -> Option<(u32, u32, u64)> {
        let s = self.window.slot;
        let identity = self.projection.identity();
        if s.data.phase != a::DEVICE_ARMING
            || self.projection.known_terminal()
            || identity.target.pid != s.data.target_pid
            || !self.pair.matches_endpoint_mmio_target(identity.target)
            || identity.endpoint_resource != s.request.endpoint.res_id
            || identity.generation == 0
            || !s.owner.as_ref()?.fence.as_ref()?.cpu_writes_excluded()
        {
            return None;
        }
        let scope = self.window.observation_parts()?;
        if s.owner.as_ref()?.positive.window != Some(scope) {
            return None;
        }
        self.window.key()
    }
}
#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) struct ActivationStopBorrowV2<'a> {
    window: ActivationWindowBorrowV2<'a>,
}
#[cfg(all(target_arch = "aarch64", not(test)))]
impl ActivationStopBorrowV2<'_> {
    pub(crate) fn cpu_owner_parts(&self) -> Option<(u32, u32, u64)> {
        let s = self.window.slot;
        if s.data.phase != a::DEVICE_STOPPING || !s.owner.as_ref()?.positive.arm_attempted {
            return None;
        }
        self.window.key()
    }
    pub(in crate::iommu) fn window_parts(
        &self,
    ) -> Option<crate::iommu::activation_fault::ActivationFaultScopeV2> {
        let s = self.window.slot;
        let expected = s.owner.as_ref()?.positive.window?;
        let key = self.cpu_owner_parts()?;
        if !s
            .owner
            .as_ref()?
            .positive
            .stopped
            .as_ref()?
            .matches_key(key)
        {
            return None;
        }
        (self.window.observation_parts()? == expected).then_some(expected)
    }
    pub(in crate::iommu) fn guard_digest(&self) -> Option<abi::proof::Digest256> {
        self.window.guard_digest()
    }
}
#[cfg(all(target_arch = "aarch64", not(test)))]
impl DeviceFenceBorrowV2<'_> {
    pub(crate) fn cpu_owner_parts(&self) -> Option<(u32, u32, u64)> {
        if self.slot.data.phase != a::DEVICE_CANCELLING {
            return None;
        }
        let owner = self.slot.owner.as_ref()?;
        if owner
            .pins
            .iter()
            .any(|(p, a)| !p.matches_authority_exact(p.resource_identity(), *a))
        {
            return None;
        }
        let guard = owner
            .pins
            .iter()
            .find(|(p, _)| p.resource_identity().0 == self.slot.request.guard.res_id)?;
        owner
            .fence
            .as_ref()?
            .member_physical(guard.0.resource_identity(), guard.1)?;
        Some((
            self.slot.data.endpoint,
            self.slot.data.endpoint_resource,
            self.slot.data.endpoint_generation,
        ))
    }
}

#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) struct KnownUnarmedDeviceTerminalV2 {
    request: a::DeviceRequest,
    owner: Option<Owner>,
    stopped: crate::arch::aarch64::pci::KnownUnarmedActivationDeviceV2,
    key: (u32, u32, u64),
}
#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) struct RetiredActivationDeviceV2 {
    request: a::DeviceRequest,
    owner: Option<Owner>,
}
#[cfg(all(target_arch = "aarch64", not(test)))]
impl KnownUnarmedDeviceTerminalV2 {
    pub(crate) fn retirement_identity(&self) -> a::DeviceRequest {
        self.request
    }
    pub(crate) fn take_frame_fence(&mut self) -> crate::memory::arch::aarch64::ActiveFrameFenceV1 {
        self.owner
            .as_mut()
            .unwrap()
            .fence
            .take()
            .expect("actual unarmed candidate fence")
    }
    pub(crate) fn after_fence_retired(
        mut self,
        receipt: crate::memory::arch::aarch64::KnownActivationDeviceFenceRetiredV2,
    ) -> Result<RetiredActivationDeviceV2, isize> {
        if !receipt.matches(self.request)
            || self.owner.as_ref().is_none_or(|o| o.fence.is_some())
            || !self.stopped.matches_key(self.key)
        {
            return Err(abi::errno::EBUSY);
        }
        Ok(RetiredActivationDeviceV2 {
            request: self.request,
            owner: self.owner.take(),
        })
    }
}
#[cfg(all(target_arch = "aarch64", not(test)))]
impl Drop for KnownUnarmedDeviceTerminalV2 {
    fn drop(&mut self) {
        if let Some(owner) = self.owner.take() {
            core::mem::forget(owner);
        }
    }
}
#[cfg(all(target_arch = "aarch64", not(test)))]
impl Drop for RetiredActivationDeviceV2 {
    fn drop(&mut self) {
        if let Some(owner) = self.owner.take() {
            core::mem::forget(owner);
        }
    }
}

#[cfg(all(target_arch = "aarch64", not(test)))]
impl Runtime<crate::iommu::arch::aarch64::virtio::Transport> {
    fn take_cpu_write_capture(
        &mut self,
        pid: u32,
        request: a::DeviceRequest,
        caps: &IommuCapControlV2,
        incarnation: u64,
    ) -> Result<CpuWriteCapture, Error> {
        if request.operation == a::DEVICE_DENIED_WINDOW {
            let iova = u64::from(ResId::new(request.guard.res_id).payload()) << 12;
            if self.objects.iter().any(|object| {
                matches!(object,Object::Mapping{identity,..}
                if iova<identity.iova().saturating_add(identity.page_count()*4096)
                    && identity.iova()<iova.saturating_add(4096))
            }) {
                return Err(Error::Permission);
            }
        }
        self.device_observe(pid, request, caps)?;
        let slots = &mut self.activation.as_mut().ok_or(Error::Permission)?.devices;
        let i = slots
            .iter()
            .position(|s| s.request.same_scope(request))
            .ok_or(Error::Permission)?;
        let slot = &mut slots[i];
        let owner = slot.owner.as_mut().ok_or(Error::HardwareUnknown)?;
        if slot.data.target_address_incarnation != incarnation {
            return Err(Error::Permission);
        }
        let phase = begin_positive_phase(
            slot.data.phase,
            request.operation,
            owner.positive.arm_attempted,
            owner.positive.stop_attempted,
        )
        .ok_or(Error::Busy)?;
        let fence = owner.fence.take().ok_or(Error::HardwareUnknown)?;
        slot.data.phase = phase;
        owner.positive.denied = request.operation == a::DEVICE_DENIED_WINDOW;
        Ok(CpuWriteCapture {
            slot: i,
            request,
            fence,
        })
    }
    fn bind_cpu_write_window(
        &mut self,
        pid: u32,
        capture: CpuWriteCapture,
        caps: &IommuCapControlV2,
        scan: Result<(), isize>,
    ) -> Result<(), Error> {
        self.root(pid, capture.request.root, caps)?;
        let current = self.device_observe(pid, capture.request, caps).is_ok();
        let slot = self
            .activation
            .as_mut()
            .and_then(|c| c.devices.get_mut(capture.slot))
            .ok_or(Error::HardwareUnknown)?;
        if !slot.request.same_scope(capture.request)
            || slot.data.phase != a::DEVICE_WINDOW_PREPARING
            || slot.owner.as_ref().is_none_or(|o| o.fence.is_some())
        {
            return Err(Error::HardwareUnknown);
        }
        let ready = current && scan.is_ok() && capture.fence.cpu_writes_excluded();
        slot.owner.as_mut().unwrap().fence = Some(capture.fence);
        if !ready {
            slot.data.phase = a::DEVICE_UNKNOWN;
            self.invalidated = true;
            return Err(Error::HardwareUnknown);
        }
        let before = match (ActivationWindowBorrowV2 { slot }).ram_digest() {
            Some(before) => before,
            None => {
                slot.data.phase = a::DEVICE_UNKNOWN;
                self.invalidated = true;
                return Err(Error::HardwareUnknown);
            }
        };
        slot.owner.as_mut().unwrap().positive.ram_before = Some(before);
        let result = if slot.owner.as_ref().unwrap().positive.denied {
            self.hardware
                .prepare_denied_window(&ActivationWindowBorrowV2 { slot })
        } else {
            self.hardware
                .prepare_activation_window(&ActivationWindowBorrowV2 { slot })
        };
        match result {
            Ok(window) => {
                slot.owner.as_mut().unwrap().positive.window = Some(window);
                slot.data.phase = a::DEVICE_WINDOW_READY;
                Ok(())
            }
            Err(_) => {
                slot.data.phase = a::DEVICE_UNKNOWN;
                self.invalidated = true;
                Err(Error::HardwareUnknown)
            }
        }
    }
    fn positive_device(
        &mut self,
        pid: u32,
        request: a::DeviceRequest,
        guard: &IommuCapControlV2,
        pair: &crate::memory::arch::aarch64::ExactFrameFencePairAuthorityV1,
        target_incarnation: u64,
    ) -> Result<(), Error> {
        self.root(pid, request.root, guard)?;
        let candidate = self.activation.as_ref().ok_or(Error::Permission)?;
        // Health is required for admission/arm. Revocation uses only the exact
        // retained original authority; it cannot turn invalid health into proof.
        if !matches!(
            request.operation,
            a::DEVICE_STOP_POSITIVE | a::DEVICE_STOP_DENIED
        ) {
            self.device_observe(pid, request, guard)?;
        }
        if !candidate.retained_owner_matches(pid, request.root, request.nonce, guard) {
            return Err(Error::Permission);
        }
        let i = candidate
            .devices
            .iter()
            .position(|s| s.request.same_scope(request))
            .ok_or(Error::Permission)?;
        let slot = &candidate.devices[i];
        if slot.data.target_address_incarnation != target_incarnation
            || slot.owner.as_ref().is_none_or(|o| {
                o.pins
                    .iter()
                    .any(|(p, a)| !p.matches_authority_exact(p.resource_identity(), *a))
            })
        {
            return Err(Error::Permission);
        }
        let denied = matches!(
            request.operation,
            a::DEVICE_ARM_DENIED | a::DEVICE_STOP_DENIED
        );
        if slot
            .owner
            .as_ref()
            .is_none_or(|owner| owner.positive.denied != denied)
        {
            return Err(Error::Permission);
        }
        let projection = if matches!(
            request.operation,
            a::DEVICE_ARM_POSITIVE | a::DEVICE_ARM_DENIED
        ) {
            let ei = self.index(pid, request.endpoint, guard)?;
            match &self.objects[ei] {
                Object::Endpoint {
                    owner,
                    cpu_active: true,
                    binding: Some(binding),
                    quarantined: false,
                    projection: Some(p),
                    ..
                } if owner.generation().get() == slot.data.endpoint_generation
                    && *binding == request.binding.res_id
                    && projection_is_retained_receiver(
                        pid,
                        slot.data.target_pid,
                        p.identity().target.pid,
                    )
                    && pair.matches_endpoint_mmio_target(p.identity().target) =>
                {
                    Some(p.clone())
                }
                _ => return Err(Error::Permission),
            }
        } else {
            None
        };
        let slot = &mut self.activation.as_mut().unwrap().devices[i];
        let progress = &slot.owner.as_ref().unwrap().positive;
        let phase = begin_positive_phase(
            slot.data.phase,
            request.operation,
            progress.arm_attempted,
            progress.stop_attempted,
        )
        .ok_or(Error::Busy)?;
        slot.data.phase = phase;
        let result = (|| {
            match request.operation {
                a::DEVICE_ARM_POSITIVE | a::DEVICE_ARM_DENIED => {
                    slot.owner.as_mut().unwrap().positive.arm_attempted = true;
                    if denied {
                        self.hardware
                            .arm_denied_window(&ActivationWindowBorrowV2 { slot })
                    } else {
                        self.hardware
                            .arm_activation_window(&ActivationWindowBorrowV2 { slot })
                    }
                    .map_err(|_| Error::HardwareUnknown)?;
                    let borrow = ActivationArmBorrowV2 {
                        window: ActivationWindowBorrowV2 { slot },
                        pair,
                        projection: projection.as_ref().ok_or(Error::Permission)?,
                    };
                    let arm = crate::arch::aarch64::pci::arm_activation_device_v2(&borrow)
                        .map_err(|_| Error::HardwareUnknown)?;
                    if !arm.matches(&borrow) {
                        return Err(Error::HardwareUnknown);
                    }
                    slot.owner.as_mut().unwrap().positive.arm = Some(arm);
                    slot.data.phase = a::DEVICE_ARMED;
                }
                a::DEVICE_STOP_POSITIVE | a::DEVICE_STOP_DENIED => {
                    slot.owner.as_mut().unwrap().positive.stop_attempted = true;
                    let borrow = ActivationStopBorrowV2 {
                        window: ActivationWindowBorrowV2 { slot },
                    };
                    let stopped = crate::arch::aarch64::pci::stop_activation_device_v2(&borrow)
                        .map_err(|_| Error::HardwareUnknown)?;
                    slot.owner.as_mut().unwrap().positive.stopped = Some(stopped);
                    let sealed = if denied {
                        SealedWindow::Denied(
                            self.hardware
                                .seal_denied_window(&ActivationStopBorrowV2 {
                                    window: ActivationWindowBorrowV2 { slot },
                                })
                                .map_err(|_| Error::HardwareUnknown)?,
                        )
                    } else {
                        SealedWindow::NoFault(
                            self.hardware
                                .seal_activation_window(&ActivationStopBorrowV2 {
                                    window: ActivationWindowBorrowV2 { slot },
                                })
                                .map_err(|_| Error::HardwareUnknown)?,
                        )
                    };
                    slot.owner.as_mut().unwrap().positive.sealed = Some(sealed);
                    let after = (ActivationWindowBorrowV2 { slot })
                        .ram_digest()
                        .ok_or(Error::HardwareUnknown)?;
                    slot.owner.as_mut().unwrap().positive.ram_after = Some(after);
                    slot.data.phase = a::DEVICE_STOPPED;
                }
                _ => return Err(Error::Permission),
            }
            Ok(())
        })();
        if result.is_err() {
            slot.data.phase = a::DEVICE_UNKNOWN;
            self.invalidated = true;
        }
        result
    }
    fn take_unarmed_terminal(
        &mut self,
        pid: u32,
        request: a::DeviceRequest,
        guard: &IommuCapControlV2,
    ) -> Result<KnownUnarmedDeviceTerminalV2, Error> {
        self.device_observe(pid, request, guard)?;
        let slot = self
            .activation
            .as_mut()
            .unwrap()
            .devices
            .iter_mut()
            .find(|s| s.request.same_scope(request))
            .ok_or(Error::Permission)?;
        if !matches!(
            slot.data.phase,
            a::DEVICE_FENCED | a::DEVICE_WINDOW_READY | a::DEVICE_STOPPED
        ) {
            return Err(Error::Busy);
        }
        let owner = slot.owner.as_ref().ok_or(Error::HardwareUnknown)?;
        let key = (
            slot.data.endpoint,
            slot.data.endpoint_resource,
            slot.data.endpoint_generation,
        );
        if slot.data.phase == a::DEVICE_STOPPED {
            let p = &owner.positive;
            if !p.arm.as_ref().is_some_and(|arm| arm.matches_key(key))
                || !p.stopped.as_ref().is_some_and(|stop| stop.matches_key(key))
                || p.sealed
                    .as_ref()
                    .is_none_or(|s| Some(s.scope()) != p.window || s.denied() != p.denied)
            {
                return Err(Error::HardwareUnknown);
            }
        } else if owner.positive.arm_attempted {
            return Err(Error::HardwareUnknown);
        }
        slot.data.phase = a::DEVICE_CANCELLING;
        if slot.owner.as_ref().unwrap().positive.window.is_some()
            && slot.owner.as_ref().unwrap().positive.sealed.is_none()
        {
            let cancelled = if slot.owner.as_ref().unwrap().positive.denied {
                self.hardware
                    .cancel_denied_window(&ActivationWindowBorrowV2 { slot })
            } else {
                self.hardware
                    .cancel_activation_window(&ActivationWindowBorrowV2 { slot })
            };
            if cancelled.is_err() {
                slot.data.phase = a::DEVICE_UNKNOWN;
                self.invalidated = true;
                return Err(Error::HardwareUnknown);
            }
            slot.owner.as_mut().unwrap().positive.window = None;
        }
        let borrow = DeviceFenceBorrowV2 { slot };
        let stopped = match crate::arch::aarch64::pci::observe_unarmed_activation_device_v2(&borrow)
        {
            Ok(stopped) => stopped,
            Err(_) => {
                slot.data.phase = a::DEVICE_UNKNOWN;
                return Err(Error::HardwareUnknown);
            }
        };
        let key = (
            slot.data.endpoint,
            slot.data.endpoint_resource,
            slot.data.endpoint_generation,
        );
        if !stopped.matches_key(key) {
            slot.data.phase = a::DEVICE_UNKNOWN;
            return Err(Error::HardwareUnknown);
        }
        Ok(KnownUnarmedDeviceTerminalV2 {
            request: slot.request,
            owner: slot.owner.take(),
            stopped,
            key,
        })
    }
    fn finish_unarmed_cancel(
        &mut self,
        mut retired: RetiredActivationDeviceV2,
        guard: &IommuCapControlV2,
        pid: u32,
    ) -> Result<(), Error> {
        self.root(pid, retired.request.root, guard)?;
        let slot = self
            .activation
            .as_mut()
            .and_then(|c| {
                c.devices
                    .iter_mut()
                    .find(|s| s.request.same_scope(retired.request))
            })
            .ok_or(Error::HardwareUnknown)?;
        if slot.data.phase != a::DEVICE_CANCELLING
            || slot.owner.is_some()
            || retired.owner.as_ref().is_none_or(|o| {
                o.pins
                    .iter()
                    .any(|(p, a)| !p.matches_authority_exact(p.resource_identity(), *a))
            })
        {
            return Err(Error::HardwareUnknown);
        }
        if slot.retired_proof.is_some() {
            return Err(Error::HardwareUnknown);
        }
        let released = retired
            .owner
            .take()
            .ok_or(Error::HardwareUnknown)?
            .release_known()?;
        slot.retired_proof = released.proof;
        slot.data.phase = a::DEVICE_CANCELLED;
        Ok(())
    }
}

#[cfg(all(target_arch = "aarch64", not(test)))]
fn capture_caps(pid: u32, request: &a::DeviceRequest) -> Result<IommuCapControlV2, Error> {
    let target_pid = ResId::new(request.target_root.res_id).payload();
    let ns = crate::namespace::binding_or_unbound(pid).pid;
    let tns = crate::namespace::binding_or_unbound(target_pid).pid;
    let caps = IommuCapControlV2::capture_device(pid, ns, tns, request).ok_or(Error::Permission)?;
    if !super::live::caller_is_current(pid)
        || crate::namespace::binding_or_unbound(pid).pid != ns
        || crate::namespace::binding_or_unbound(target_pid).pid != tns
    {
        return Err(Error::Permission);
    }
    Ok(caps)
}

#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) fn control(pid: u32, request: a::DeviceRequest) -> Result<(), Error> {
    use crate::memory::arch::aarch64::ExactFrameFencePairAuthorityV1;
    if !request.canonical()
        || !super::live::caller_is_current(pid)
        || !matches!(
            request.operation,
            a::DEVICE_PREPARE
                | a::DEVICE_CANCEL
                | a::DEVICE_POSITIVE_WINDOW
                | a::DEVICE_ARM_POSITIVE
                | a::DEVICE_STOP_POSITIVE
                | a::DEVICE_DENIED_WINDOW
                | a::DEVICE_ARM_DENIED
                | a::DEVICE_STOP_DENIED
        )
    {
        return Err(Error::Permission);
    }
    let target_pid = ResId::new(request.target_root.res_id).payload();
    if target_pid == pid {
        return Err(Error::Permission);
    }
    // Exact N=2 writers/mutation batch precede CAP/Runtime. No usercopy in this suffix.
    let pair =
        ExactFrameFencePairAuthorityV1::capture([pid, target_pid]).map_err(|_| Error::Busy)?;
    let identity =
        crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(
            target_pid,
        )
        .ok_or(Error::Permission)?;
    let (root, incarnation) =
        crate::memory::mapping_lease::execution_address_identity_for_pid(target_pid)
            .ok_or(Error::Permission)?;
    if !pair.matches_participant(identity)
        || root != crate::arch::aarch64::paging::ttbr_base(identity.root)
    {
        return Err(Error::Permission);
    }
    let caps = capture_caps(pid, &request)?;
    if matches!(
        request.operation,
        a::DEVICE_POSITIVE_WINDOW | a::DEVICE_DENIED_WINDOW
    ) {
        let mut capture = super::live::RUNTIME
            .lock()
            .as_mut()
            .ok_or(Error::Unavailable)?
            .take_cpu_write_capture(pid, request, &caps, incarnation)?;
        drop(caps); // actual memory census never nests under CAP/Runtime
        let observed = capture.fence.exclude_cpu_writes(&pair);
        let caps = capture_caps(pid, &request)?;
        let result = super::live::RUNTIME
            .lock()
            .as_mut()
            .ok_or(Error::HardwareUnknown)?
            .bind_cpu_write_window(pid, capture, &caps, observed);
        drop(caps);
        drop(pair);
        return result;
    }
    if matches!(
        request.operation,
        a::DEVICE_ARM_POSITIVE
            | a::DEVICE_STOP_POSITIVE
            | a::DEVICE_ARM_DENIED
            | a::DEVICE_STOP_DENIED
    ) {
        let result = super::live::RUNTIME
            .lock()
            .as_mut()
            .ok_or(Error::Unavailable)?
            .positive_device(pid, request, &caps, &pair, incarnation);
        drop(caps);
        drop(pair);
        return result;
    }
    if request.operation == a::DEVICE_CANCEL {
        let terminal = super::live::RUNTIME
            .lock()
            .as_mut()
            .ok_or(Error::Unavailable)?
            .take_unarmed_terminal(pid, request, &caps)?;
        drop(caps);
        let retired = crate::memory::arch::aarch64::retire_activation_device_fence_v2(terminal)
            .map_err(|_| Error::HardwareUnknown)?;
        let caps = capture_caps(pid, &request)?;
        let result = super::live::RUNTIME
            .lock()
            .as_mut()
            .ok_or(Error::Unavailable)?
            .finish_unarmed_cancel(retired, &caps, pid);
        drop(caps);
        drop(pair);
        return result;
    }
    let mut capture = super::live::RUNTIME
        .lock()
        .as_mut()
        .ok_or(Error::Unavailable)?
        .reserve_device(
            pid,
            request,
            &caps,
            NonZeroU64::new(incarnation).ok_or(Error::Permission)?,
        )?;
    drop(caps);
    let frames = core::mem::take(&mut capture.frames);
    let installed = pair.install(frames);
    let mut slot = super::live::RUNTIME.lock();
    let runtime = slot.as_mut().ok_or(Error::HardwareUnknown)?;
    match installed {
        Ok(fence) => runtime.retain_device_fence(capture, fence),
        Err(_) => {
            runtime.cancel_before_fence(capture)?;
            Err(Error::Busy)
        }
    }
}

#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) fn observe(
    pid: u32,
    request: a::DeviceRequest,
    publish: impl FnOnce(&a::DeviceObservation) -> bool,
) -> Result<(), Error> {
    if !request.canonical()
        || request.operation != a::DEVICE_OBSERVE
        || !super::live::caller_is_current(pid)
    {
        return Err(Error::Permission);
    }
    let caps = capture_caps(pid, &request)?;
    let mut slot = super::live::RUNTIME.lock();
    let runtime = slot.as_mut().ok_or(Error::Unavailable)?;
    let data = runtime.device_observe(pid, request, &caps)?;
    let observed = runtime
        .activation
        .as_ref()
        .unwrap()
        .devices
        .iter()
        .find(|s| s.request.same_scope(request))
        .ok_or(Error::Permission)?;
    if observed
        .owner
        .as_ref()
        .is_some_and(|o| o.positive.window.is_some() && o.positive.sealed.is_none())
        && (if observed.owner.as_ref().unwrap().positive.denied {
            runtime
                .hardware
                .observe_denied_window(&ActivationWindowBorrowV2 { slot: observed })
        } else {
            runtime
                .hardware
                .observe_activation_window(&ActivationWindowBorrowV2 { slot: observed })
        })
        .is_err()
    {
        runtime.invalidated = true;
        return Err(Error::HardwareUnknown);
    }
    if !publish(&data) {
        runtime.invalidated = true;
        return Err(Error::HardwareUnknown);
    }
    Ok(())
}

#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) fn audit_denied(
    pid: u32,
    request: a::DeviceRequest,
    publish: impl FnOnce(&a::DeniedAudit) -> bool,
) -> Result<(), Error> {
    if !request.canonical()
        || request.operation != a::DEVICE_AUDIT_WINDOW
        || !super::live::caller_is_current(pid)
    {
        return Err(Error::Permission);
    }
    let caps = capture_caps(pid, &request)?;
    let mut runtime = super::live::RUNTIME.lock();
    let runtime = runtime.as_mut().ok_or(Error::Unavailable)?;
    let candidate = runtime.activation.as_ref().ok_or(Error::Permission)?;
    if !candidate.retained_owner_matches(pid, request.root, request.nonce, &caps) {
        return Err(Error::Permission);
    }
    let index = candidate
        .devices
        .iter()
        .position(|slot| slot.request.same_scope(request))
        .ok_or(Error::Permission)?;
    let slot = &runtime.activation.as_ref().unwrap().devices[index];
    let owner = slot.owner.as_ref().ok_or(Error::Permission)?;
    if !owner.positive.denied
        || owner.pins.iter().any(|(pin, authority)| {
            !pin.matches_authority_exact(pin.resource_identity(), *authority)
        })
    {
        return Err(Error::Permission);
    }
    let data = slot.data;
    let sealed = match owner.positive.sealed.as_ref() {
        Some(SealedWindow::Denied(sealed)) => Some(sealed.audit(data)),
        _ => None,
    };
    let audit = if let Some(audit) = sealed {
        audit
    } else {
        if !runtime.invalidated {
            let slot = &runtime.activation.as_ref().unwrap().devices[index];
            if runtime
                .hardware
                .observe_denied_window(&ActivationWindowBorrowV2 { slot })
                .is_err()
            {
                runtime.invalidated = true;
            }
        }
        runtime
            .hardware
            .denied_audit_retained(data)
            .map_err(|_| Error::HardwareUnknown)?
    };
    if !audit.valid() || !publish(&audit) {
        return Err(Error::HardwareUnknown);
    }
    Ok(())
}

#[cfg(test)]
mod positive_transition_tests {
    use super::*;
    #[test]
    fn projection_targets_the_exact_retained_foreign_full_pid() {
        assert!(projection_is_retained_receiver(1, 5, 5));
        assert!(!projection_is_retained_receiver(1, 5, 1));
        assert!(!projection_is_retained_receiver(1, 5, 6));
        assert!(!projection_is_retained_receiver(1, 5, 0x1005));
        assert!(!projection_is_retained_receiver(1, 1, 1));
        assert!(!projection_is_retained_receiver(0, 5, 5));
        assert!(!projection_is_retained_receiver(1, 0, 0));
    }
    #[test]
    fn arm_stop_and_unknown_revocation_have_one_attempt_and_no_implicit_retry() {
        assert_eq!(
            begin_positive_phase(a::DEVICE_FENCED, a::DEVICE_POSITIVE_WINDOW, false, false),
            Some(a::DEVICE_WINDOW_PREPARING)
        );
        assert_eq!(
            begin_positive_phase(a::DEVICE_WINDOW_READY, a::DEVICE_ARM_POSITIVE, false, false),
            Some(a::DEVICE_ARMING)
        );
        assert_eq!(
            begin_positive_phase(a::DEVICE_ARMED, a::DEVICE_STOP_POSITIVE, true, false),
            Some(a::DEVICE_STOPPING)
        );
        assert_eq!(
            begin_positive_phase(a::DEVICE_UNKNOWN, a::DEVICE_STOP_POSITIVE, true, false),
            Some(a::DEVICE_STOPPING)
        );
        for phase in 1..=a::DEVICE_STOPPED {
            assert_eq!(
                begin_positive_phase(phase, a::DEVICE_ARM_POSITIVE, true, false),
                None
            );
            assert_eq!(
                begin_positive_phase(phase, a::DEVICE_STOP_POSITIVE, true, true),
                None
            );
            assert_eq!(
                begin_positive_phase(phase, a::DEVICE_STOP_POSITIVE, false, false),
                None
            );
        }
        assert_eq!(
            begin_positive_phase(a::DEVICE_UNKNOWN, a::DEVICE_ARM_POSITIVE, false, false),
            None
        );
        assert_eq!(
            begin_positive_phase(a::DEVICE_FENCED, a::DEVICE_ARM_POSITIVE, false, false),
            None
        );
    }
}
