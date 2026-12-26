//! Typed IOMMU CapTable operations. Actual RES pins and one CapTable guard
//! remain together across the IOMMU operation; generic mutators never enter.
use super::*;
use crate::cap::res_table::{
    RES_TABLE_SIZE, ResAuthoritySnapshotV1, ResClaimPublicationCustodyV1, ResDependencyPinV1,
};

type Pin = ResDependencyPinV1<'static, RES_TABLE_SIZE>;
type Claim = ResClaimPublicationCustodyV1<'static, RES_TABLE_SIZE>;
const _: () = assert!(
    abi::iommu_control::MAX_MAP_RUN_PAGES_V2 <= super::slot_storage::MAX_RAM_CAPS_PER_PROC_V1
);

pub(crate) struct IommuCapControlV2 {
    guard: Option<MutexGuard<'static, CapTableSet>>,
    bindings: Vec<ExactCapabilityMutationBindingV1>,
    pins: Vec<Pin>,
    pid: u32,
    namespace: NamespaceId,
    _not_send_sync: PhantomData<*mut ()>,
}

pub(crate) struct IommuCapOutputV2 {
    reservation: CapTableHiddenPublicationReservationV1,
    _input_pins: Vec<Pin>,
}

/// Dedicated controller + target-root capture. Generic grant/transfer never
/// enters this constructor, and the binding RES owner never changes.
pub(crate) struct IommuBindingDelegationCapControlV2 {
    controller: IommuCapControlV2,
    request: abi::iommu_control::BindingDelegationRequestV2,
    target_pid: u32,
    target_namespace: NamespaceId,
}

pub(crate) struct IommuBindingDelegationOutputV2 {
    reservation: CapTableHiddenPublicationReservationV1,
    _input_pins: Vec<Pin>,
}

impl IommuBindingDelegationCapControlV2 {
    /// The architecture already owns all user inputs and the exact target
    /// address pin. Consume its one CAP guard; never recapture under Runtime.
    pub(crate) fn from_captured(
        captured: ExactCapabilityMutationAuthorityV1,
        pid: u32,
        namespace: NamespaceId,
        target_namespace: NamespaceId,
        request: abi::iommu_control::BindingDelegationRequestV2,
    ) -> Option<Self> {
        if !request.canonical() || namespace.is_unbound() || target_namespace.is_unbound() {
            return None;
        }
        let target_pid = ResId::new(request.target_root.res_id).payload();
        let expected = [
            ExactCapabilityMutationRequestV1::scoped(
                target_pid,
                request.target_root,
                crate::cap::Rights::M.bits(),
                target_namespace,
                CapabilityDomain::PID,
            ),
            ExactCapabilityMutationRequestV1::scoped(
                pid,
                request.root,
                abi::iommu_control::RIGHTS,
                namespace,
                CapabilityDomain::PID,
            ),
            ExactCapabilityMutationRequestV1::scoped(
                pid,
                request.binding,
                abi::iommu_control::RIGHTS,
                namespace,
                CapabilityDomain::PID,
            ),
        ];
        if captured.bindings.len() != expected.len()
            || !captured.revalidate_all()
            || captured
                .bindings
                .iter()
                .zip(expected)
                .enumerate()
                .any(|(index, (b, operand))| {
                    b.request != operand
                        || b.authority.meta.owner != if index == 0 { target_pid } else { pid }
                })
        {
            return None;
        }
        Some(Self {
            controller: IommuCapControlV2 {
                guard: Some(captured._capability_guard._guard),
                bindings: captured.bindings,
                pins: captured.resource_pins,
                pid,
                namespace,
                _not_send_sync: PhantomData,
            },
            request,
            target_pid,
            target_namespace,
        })
    }

    pub(crate) fn controller(&self) -> &IommuCapControlV2 {
        &self.controller
    }

    pub(crate) fn request_matches(
        &self,
        pid: u32,
        request: abi::iommu_control::BindingDelegationRequestV2,
    ) -> bool {
        self.controller.pid == pid && self.request == request
    }

    pub(crate) fn target_pid(&self) -> u32 {
        self.target_pid
    }
    pub(crate) fn target_namespace(&self) -> NamespaceId {
        self.target_namespace
    }
    pub(crate) fn target_authority(&self) -> Option<ResAuthoritySnapshotV1> {
        self.controller.authority_for(self.request.target_root)
    }

    pub(crate) fn take_binding_dependency(&mut self) -> Option<Pin> {
        self.controller
            .take_binding_dependency(self.request.binding)
    }

    pub(crate) fn take_target_dependency(&mut self) -> Option<Pin> {
        let expected = self.target_authority()?;
        let resource = ResId::new(self.request.target_root.res_id);
        let index = self
            .controller
            .pins
            .iter()
            .position(|pin| pin.matches_authority_exact(resource, expected))?;
        Some(self.controller.pins.swap_remove(index))
    }

    pub(crate) fn reserve_output(
        mut self,
        binding_authority: ResAuthoritySnapshotV1,
    ) -> Result<IommuBindingDelegationOutputV2, CapTableError> {
        if self.controller.bindings[2].authority != binding_authority
            || binding_authority.meta.owner != self.controller.pid
            || !crate::cap::verify_with_authority(&self.request.binding, binding_authority)
        {
            return Err(CapTableError);
        }
        let reservation = reserve_hidden_publication_with_guard(
            self.controller.guard.take().ok_or(CapTableError)?,
            self.target_pid,
            self.request.binding,
            self.target_namespace,
            CapabilityDomain::PID,
            true,
        )?;
        Ok(IommuBindingDelegationOutputV2 {
            reservation,
            _input_pins: self.controller.pins,
        })
    }

    pub(crate) fn retire_publication_exact(
        &mut self,
        publication: &mut CapTableResidentPublicationV1,
        binding_authority: ResAuthoritySnapshotV1,
    ) -> Result<(), CapTableError> {
        if self.controller.authority_for(self.request.binding) != Some(binding_authority)
            || publication.published_slot.cap != self.request.binding
            || !self.controller.resident_matches_for_holder(
                publication,
                self.target_pid,
                self.target_namespace,
                binding_authority,
            )
        {
            return Err(CapTableError);
        }
        let guard = self.controller.guard.as_mut().ok_or(CapTableError)?;
        guard.tables[publication.table_index].slots[publication.slot_index] =
            publication.previous_slot;
        publication.active = false;
        Ok(())
    }
}

impl IommuBindingDelegationOutputV2 {
    pub(crate) fn commit(self) -> CapTableResidentPublicationV1 {
        let r = self.reservation;
        let resident = CapTableResidentPublicationV1 {
            owner_pid: r.owner_pid,
            table_index: r.table_index,
            slot_index: r.slot_index,
            previous_slot: r.previous_slot,
            published_slot: r.reserved_slot,
            active: true,
        };
        r.commit_infallible();
        resident
    }
}

impl IommuCapControlV2 {
    /// Independent exact six-input batch; no generic capture widening.
    pub(crate) fn capture_device(
        pid: u32,
        namespace: NamespaceId,
        target_namespace: NamespaceId,
        request: &abi::iommu_activation::DeviceRequest,
    ) -> Option<Self> {
        if !request.canonical()
            || namespace.is_unbound()
            || target_namespace.is_unbound()
            || !runtime_generation_is_published_exact(pid)
        {
            return None;
        }
        let target_pid = ResId::new(request.target_root.res_id).payload();
        if target_pid == pid {
            return None;
        }
        let ram_rights = (crate::cap::Rights::R
            | crate::cap::Rights::W
            | crate::cap::Rights::M
            | crate::cap::Rights::D)
            .bits();
        let scoped = |cap| {
            ExactCapabilityMutationRequestV1::scoped(
                pid,
                cap,
                abi::iommu_control::RIGHTS,
                namespace,
                CapabilityDomain::PID,
            )
        };
        let requests = [
            scoped(request.root),
            scoped(request.binding),
            scoped(request.endpoint),
            scoped(request.mapping),
            ExactCapabilityMutationRequestV1::resident(pid, request.guard, ram_rights),
            ExactCapabilityMutationRequestV1::scoped(
                target_pid,
                request.target_root,
                crate::cap::Rights::M.bits(),
                target_namespace,
                CapabilityDomain::PID,
            ),
        ];
        let captured = ExactCapabilityMutationAuthorityV1::capture(&requests)?;
        if !captured.revalidate_all()
            || captured
                .bindings
                .iter()
                .enumerate()
                .any(|(i, b)| b.authority.meta.owner != if i == 5 { target_pid } else { pid })
        {
            return None;
        }
        Some(Self {
            guard: Some(captured._capability_guard._guard),
            bindings: captured.bindings,
            pins: captured.resource_pins,
            pid,
            namespace,
            _not_send_sync: PhantomData,
        })
    }
    /// Independent bounded batch. Generic control keeps its three-input limit.
    pub(crate) fn capture_activation(
        pid: u32,
        namespace: NamespaceId,
        request: &abi::iommu_activation::Request,
    ) -> Option<Self> {
        if !request.canonical()
            || namespace.is_unbound()
            || !runtime_generation_is_published_exact(pid)
        {
            return None;
        }
        let mut requests = Vec::new();
        requests
            .try_reserve_exact(request.binding_count as usize + 1)
            .ok()?;
        for cap in core::iter::once(request.root).chain(
            request.bindings[..request.binding_count as usize]
                .iter()
                .copied(),
        ) {
            requests.push(ExactCapabilityMutationRequestV1::scoped(
                pid,
                cap,
                abi::iommu_control::RIGHTS,
                namespace,
                CapabilityDomain::PID,
            ));
        }
        let captured = ExactCapabilityMutationAuthorityV1::capture(&requests)?;
        if captured
            .bindings
            .iter()
            .any(|b| b.authority.meta.owner != pid)
        {
            return None;
        }
        Some(Self {
            guard: Some(captured._capability_guard._guard),
            bindings: captured.bindings,
            pins: captured.resource_pins,
            pid,
            namespace,
            _not_send_sync: PhantomData,
        })
    }

    /// Token-authentication observation only. This drops every guard before
    /// returning data; it cannot authorize MAP or change its required rights.
    pub(crate) fn owned_run_tokens_authenticate(
        pid: u32,
        namespace: NamespaceId,
        root: Capability,
        binding: Capability,
        pages: &[Capability],
    ) -> bool {
        if namespace.is_unbound()
            || pages.is_empty()
            || pages.len() > abi::iommu_control::MAX_MAP_RUN_PAGES_V2
            || !runtime_generation_is_published_exact(pid)
        {
            return false;
        }
        let mut requests = Vec::new();
        if requests.try_reserve_exact(pages.len() + 2).is_err() {
            return false;
        }
        for cap in [root, binding] {
            if ResId::new(cap.res_id).ty() != abi::capability::IOMMU_RESOURCE_TYPE_V2
                || cap.rights != abi::iommu_control::RIGHTS
            {
                return false;
            }
            requests.push(ExactCapabilityMutationRequestV1::scoped(
                pid,
                cap,
                abi::iommu_control::RIGHTS,
                namespace,
                CapabilityDomain::PID,
            ));
        }
        for cap in pages {
            if ResId::new(cap.res_id).ty() != 0 || cap.rights == 0 {
                return false;
            }
            requests.push(ExactCapabilityMutationRequestV1::resident(
                pid, *cap, cap.rights,
            ));
        }
        let Some(captured) = ExactCapabilityMutationAuthorityV1::capture(&requests) else {
            return false;
        };
        captured
            .bindings
            .iter()
            .all(|binding| binding.authority.meta.owner == pid)
    }

    /// Separate bulk entry; the generic control capture keeps its three-input
    /// limit. One exact batch owns root, binding and all RAM through publication.
    pub(crate) fn capture_owned_run(
        pid: u32,
        namespace: NamespaceId,
        root: Capability,
        binding: Capability,
        pages: &[Capability],
    ) -> Option<Self> {
        if namespace.is_unbound()
            || pages.is_empty()
            || pages.len() > abi::iommu_control::MAX_MAP_RUN_PAGES_V2
            || !runtime_generation_is_published_exact(pid)
        {
            return None;
        }
        let mut requests = Vec::new();
        requests.try_reserve_exact(pages.len() + 2).ok()?;
        for cap in [root, binding] {
            if ResId::new(cap.res_id).ty() != abi::capability::IOMMU_RESOURCE_TYPE_V2
                || cap.rights != abi::iommu_control::RIGHTS
            {
                return None;
            }
            requests.push(ExactCapabilityMutationRequestV1::scoped(
                pid,
                cap,
                abi::iommu_control::RIGHTS,
                namespace,
                CapabilityDomain::PID,
            ));
        }
        let rights = crate::cap::Rights::R
            | crate::cap::Rights::W
            | crate::cap::Rights::M
            | crate::cap::Rights::D;
        for cap in pages {
            if ResId::new(cap.res_id).ty() != 0 {
                return None;
            }
            requests.push(ExactCapabilityMutationRequestV1::resident(
                pid,
                *cap,
                rights.bits(),
            ));
        }
        let captured = ExactCapabilityMutationAuthorityV1::capture(&requests)?;
        if captured
            .bindings
            .iter()
            .any(|b| b.authority.meta.owner != pid)
        {
            return None;
        }
        Some(Self {
            guard: Some(captured._capability_guard._guard),
            bindings: captured.bindings,
            pins: captured.resource_pins,
            pid,
            namespace,
            _not_send_sync: PhantomData,
        })
    }

    pub(crate) fn capture(pid: u32, namespace: NamespaceId, inputs: &[Capability]) -> Option<Self> {
        if namespace.is_unbound() || inputs.len() > 3 || !runtime_generation_is_published_exact(pid)
        {
            return None;
        }
        let (guard, bindings, pins) = if inputs.is_empty() {
            (CAP_TABLES.lock(), Vec::new(), Vec::new())
        } else {
            let mut requests = Vec::new();
            requests.try_reserve_exact(inputs.len()).ok()?;
            for cap in inputs {
                let resource = ResId::new(cap.res_id);
                let request = if resource.ty() == abi::capability::IOMMU_RESOURCE_TYPE_V2 {
                    if cap.rights != abi::iommu_control::RIGHTS {
                        return None;
                    }
                    ExactCapabilityMutationRequestV1::scoped(
                        pid,
                        *cap,
                        abi::iommu_control::RIGHTS,
                        namespace,
                        CapabilityDomain::PID,
                    )
                } else if resource.ty() == 0 {
                    let rights = crate::cap::Rights::R
                        | crate::cap::Rights::W
                        | crate::cap::Rights::M
                        | crate::cap::Rights::D;
                    ExactCapabilityMutationRequestV1::resident(pid, *cap, rights.bits())
                } else {
                    return None;
                };
                requests.push(request);
            }
            let captured = ExactCapabilityMutationAuthorityV1::capture(&requests)?;
            if captured
                .bindings
                .iter()
                .any(|b| b.authority.meta.owner != pid)
            {
                return None;
            }
            (
                captured._capability_guard._guard,
                captured.bindings,
                captured.resource_pins,
            )
        };
        Some(Self {
            guard: Some(guard),
            bindings,
            pins,
            pid,
            namespace,
            _not_send_sync: PhantomData,
        })
    }

    pub(crate) fn authority_for(&self, cap: Capability) -> Option<ResAuthoritySnapshotV1> {
        let binding = self.bindings.iter().find(|b| b.request.capability == cap)?;
        self.pins
            .iter()
            .any(|p| p.matches_authority_exact(ResId::new(cap.res_id), binding.authority))
            .then_some(binding.authority)
    }

    pub(crate) fn take_binding_dependency(&mut self, cap: Capability) -> Option<Pin> {
        if ResId::new(cap.res_id).ty() != abi::capability::IOMMU_RESOURCE_TYPE_V2 {
            return None;
        }
        let authority = self.authority_for(cap)?;
        let index = self
            .pins
            .iter()
            .position(|p| p.matches_authority_exact(ResId::new(cap.res_id), authority))?;
        Some(self.pins.swap_remove(index))
    }

    /// Captured input order is root, binding, RAM run. The exact batch already
    /// authenticated every member and pinned the canonical unique resources.
    /// Allocate before any hardware effect; never recapture CAP_TABLES.
    pub(crate) fn take_owned_page_dependencies(
        &mut self,
        pages: &[Capability],
    ) -> Option<Vec<Pin>> {
        let rights = crate::cap::Rights::R
            | crate::cap::Rights::W
            | crate::cap::Rights::M
            | crate::cap::Rights::D;
        if self.bindings.len() != pages.len() + 2
            || self.bindings[2..].iter().zip(pages).any(|(b, cap)| {
                b.request.capability != *cap
                    || b.authority.meta.owner != self.pid
                    || ResId::new(cap.res_id).ty() != 0
                    || cap.rights & rights.bits() != rights.bits()
            })
            || self
                .pins
                .iter()
                .filter(|p| ResId::new(p.resource_identity().0).ty() == 0)
                .count()
                != pages.len()
        {
            return None;
        }
        let mut pins = Vec::new();
        pins.try_reserve_exact(pages.len()).ok()?;
        for index in (0..self.pins.len()).rev() {
            if ResId::new(self.pins[index].resource_identity().0).ty() == 0 {
                pins.push(self.pins.swap_remove(index));
            }
        }
        Some(pins)
    }

    pub(crate) fn resident_matches(
        &self,
        publication: &CapTableResidentPublicationV1,
        authority: ResAuthoritySnapshotV1,
    ) -> bool {
        self.resident_matches_for_holder(publication, self.pid, self.namespace, authority)
    }

    fn resident_matches_for_holder(
        &self,
        publication: &CapTableResidentPublicationV1,
        pid: u32,
        namespace: NamespaceId,
        authority: ResAuthoritySnapshotV1,
    ) -> bool {
        let Some(guard) = self.guard.as_ref() else {
            return false;
        };
        publication.active
            && publication.owner_pid == pid
            && publication.published_slot.namespace == namespace
            && publication.published_slot.domain == CapabilityDomain::PID
            && crate::cap::verify_with_authority(&publication.published_slot.cap, authority)
            && guard
                .tables
                .get(publication.table_index)
                .is_some_and(|table| {
                    table.owner_pid == pid
                        && table.phase == CAP_TABLE_ACTIVE
                        && table.slots.get(publication.slot_index)
                            == Some(&publication.published_slot)
                })
    }

    pub(crate) fn reserve_output(
        mut self,
        cap: Capability,
        authority: ResAuthoritySnapshotV1,
    ) -> Result<IommuCapOutputV2, CapTableError> {
        if ResId::new(cap.res_id).ty() != abi::capability::IOMMU_RESOURCE_TYPE_V2
            || cap.rights != abi::iommu_control::RIGHTS
            || authority.meta.owner != self.pid
            || !crate::cap::verify_with_authority(&cap, authority)
        {
            return Err(CapTableError);
        }
        let reservation = reserve_hidden_publication_with_guard(
            self.guard.take().ok_or(CapTableError)?,
            self.pid,
            cap,
            self.namespace,
            CapabilityDomain::PID,
            true,
        )?;
        Ok(IommuCapOutputV2 {
            reservation,
            _input_pins: self.pins,
        })
    }

    pub(crate) fn retire_exact(
        &mut self,
        publication: &mut CapTableResidentPublicationV1,
        pin: &mut Pin,
    ) -> Result<(), CapTableError> {
        let resource = ResId::new(publication.published_slot.cap.res_id);
        let expected = self
            .authority_for(publication.published_slot.cap)
            .ok_or(CapTableError)?;
        if resource.ty() != abi::capability::IOMMU_RESOURCE_TYPE_V2
            || !publication.active
            || publication.owner_pid != self.pid
            || publication.published_slot.namespace != self.namespace
            || publication.published_slot.domain != CapabilityDomain::PID
            || !pin.matches_authority_exact(resource, expected)
        {
            return Err(CapTableError);
        }
        let guard = self.guard.as_mut().ok_or(CapTableError)?;
        let table = guard
            .tables
            .get_mut(publication.table_index)
            .ok_or(CapTableError)?;
        if table.owner_pid != self.pid
            || table.phase != CAP_TABLE_ACTIVE
            || table.slots.get(publication.slot_index) != Some(&publication.published_slot)
        {
            return Err(CapTableError);
        }
        // The retained object pin is now the sole dependency. CAP_TABLES stays
        // held, so no holder publication can change in this retirement suffix.
        self.pins
            .retain(|p| !p.matches_authority_exact(resource, expected));
        pin.release_owned_resource_exact(resource, self.pid)
            .map_err(|_| CapTableError)?;
        table.slots[publication.slot_index] = publication.previous_slot;
        publication.active = false;
        Ok(())
    }
}

impl IommuCapOutputV2 {
    pub(crate) fn commit(self, claim: Claim) -> (CapTableResidentPublicationV1, Pin) {
        let r = self.reservation;
        if claim
            .newly_acquired_authority_exact(ResId::new(r.reserved_slot.cap.res_id), r.owner_pid)
            .is_none()
        {
            cap_table_publication_fail_stop();
        }
        let resident = CapTableResidentPublicationV1 {
            owner_pid: r.owner_pid,
            table_index: r.table_index,
            slot_index: r.slot_index,
            previous_slot: r.previous_slot,
            published_slot: r.reserved_slot,
            active: true,
        };
        let mut pin = None;
        // Same guard-held infallible suffix as ordinary hidden publication.
        // There is no CAP_TABLES unlock/relock while the IOMMU lock is held.
        r.commit_infallible_with(|| pin = Some(claim.complete_publication_with_dependency_pin()));
        (
            resident,
            pin.unwrap_or_else(|| cap_table_publication_fail_stop()),
        )
    }
}
