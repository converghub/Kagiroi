//! The projection is data; the existing Kernel grant path supplies authority.
//! A target's native DMA tokens cannot be replayed after creation starts:
//! partial transfer followed by child abort does not restore the creator.

use super::*;
use abi::bootinfo::BOOTREC_END;
use abi::capability::CapabilityDomain;
use abi::proof::Digest256;
use libos_common::namespace_plan::NamespaceProvisioningPlan;

pub(super) enum DeliveryState {
    Available,
    Started { _plan_digest: Digest256 },
}

pub(super) type DeliveryLedger = Arc<Mutex<DeliveryState>>;
#[derive(Clone, Copy)]
pub(super) struct ReadOnlySourceV1 {
    pub(super) source: Capability,
    pub(super) preview: abi::initial_image_readonly::Preview,
}

pub(super) fn new_ledger() -> DeliveryLedger {
    Arc::new(Mutex::new(DeliveryState::Available))
}

pub(super) fn is_available(ledger: &DeliveryLedger) -> bool {
    matches!(*ledger.lock(), DeliveryState::Available)
}

/// Immutable proposal. Merely reading or dropping it has no grant effect.
pub struct PreparedBootInfoV1 {
    image: InitialImageBootInfoV1,
    target: Option<BootInfoLiteTargetV1>,
    caps: Vec<Capability>,
    delivery: Option<DeliveryLedger>,
    readonly_sources: Vec<ReadOnlySourceV1>,
    // Private native spawn transport identity; never reconstructed from the
    // child BootInfo, a request manifest, or the public ring header.
    cpu_request_doorbell: Option<Capability>,
    // NetworkOS admission doorbell for a native socket client; only from the
    // Root's validated `network_admission::current()`.
    network_admission: Option<Capability>,
    // NetworkOS only: the Root's own wake-only EventTx, signalled after the
    // admission doorbell is published. From `network_admission::notify()`.
    network_admission_notify: Option<Capability>,
}

pub(crate) struct BootInfoGrantPlanV1 {
    image: InitialImageBootInfoV1,
    target: Option<BootInfoLiteTargetV1>,
    plan_digest: Digest256,
    delivery: Option<DeliveryLedger>,
}

impl PreparedBootInfoV1 {
    fn with_storage_transport_proposal(
        mut self,
        namespace: u32,
        entry: abi::virtio_pci_bootinfo::StorageTransportEntryV1,
    ) -> libos_common::Result<Self> {
        let target = self
            .target
            .filter(|target| target.requires_storage_activation())
            .ok_or(libos_common::Error::PermissionDenied)?;
        if projection_storage(self.image.as_bytes())?.is_some() {
            return Err(libos_common::Error::PermissionDenied);
        }
        let record = abi::virtio_pci_bootinfo::StorageTransportV1::new(
            libos_common::spawn_policy::ORCHESTRATOROS_PID,
            target.target_pid,
            namespace,
            entry,
        )
        .ok_or(libos_common::Error::InvalidArgument)?;
        let proposed = append_proposal_record(
            self.image.as_bytes(),
            abi::bootinfo::BOOTREC_STORAGE_TRANSPORT_V1,
            &record.encode(),
        )?;
        self.image = reserved_with_proposal(&self.image, proposed, target.target_pid)?;
        Ok(self)
    }

    fn with_network_transport_proposal(
        mut self,
        namespace: u32,
        entry: abi::virtio_pci_bootinfo::NetworkTransportEntryV1,
    ) -> libos_common::Result<Self> {
        let target = self
            .target
            .filter(|target| target.is_network_role())
            .ok_or(libos_common::Error::PermissionDenied)?;
        if projection_network(self.image.as_bytes())?.is_some() {
            return Err(libos_common::Error::PermissionDenied);
        }
        let record = abi::virtio_pci_bootinfo::NetworkTransportV1::new(
            libos_common::spawn_policy::ORCHESTRATOROS_PID,
            target.target_pid,
            namespace,
            entry,
        )
        .ok_or(libos_common::Error::InvalidArgument)?;
        let proposed = append_proposal_record(
            self.image.as_bytes(),
            abi::bootinfo::BOOTREC_NETWORK_TRANSPORT_V1,
            &record.encode(),
        )?;
        self.image = reserved_with_proposal(&self.image, proposed, target.target_pid)?;
        Ok(self)
    }

    pub fn with_graphics_transport_proposal(
        mut self,
        namespace: u32,
        entry: abi::graphics_bootinfo::GraphicsTransportEntryV1,
    ) -> libos_common::Result<Self> {
        let target = self.target.ok_or(libos_common::Error::PermissionDenied)?;
        if target.cpu_only() {
            return Err(libos_common::Error::PermissionDenied);
        }
        if projection_graphics(self.image.as_bytes())?.is_some() {
            return Err(libos_common::Error::PermissionDenied);
        }
        let record = abi::graphics_bootinfo::GraphicsTransportV1::new(
            libos_common::spawn_policy::ORCHESTRATOROS_PID,
            target.target_pid,
            namespace,
            entry,
        )
        .ok_or(libos_common::Error::InvalidArgument)?;
        let proposed = append_proposal_record(
            self.image.as_bytes(),
            abi::bootinfo::BOOTREC_GRAPHICS_TRANSPORT_V1,
            &record.encode(),
        )?;
        self.image = reserved_with_proposal(&self.image, proposed, target.target_pid)?;
        Ok(self)
    }
    pub fn with_input_lifecycle_proposal(
        mut self,
        record: abi::input_lifecycle::InputLifecycleGrantV1,
    ) -> libos_common::Result<Self> {
        let target = self.target.ok_or(libos_common::Error::PermissionDenied)?;
        if target.cpu_only() {
            return Err(libos_common::Error::PermissionDenied);
        }
        let bytes = self.image.as_bytes();
        let header = unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast::<ExoAbiHeaderV1>()) };
        let iter = unsafe {
            BootRecordIter::new(
                bytes.as_ptr().add(header.header_len as usize),
                bytes.len() - header.header_len as usize,
            )
        };
        let mut end = header.header_len as usize;
        for entry in iter {
            if entry.header.record_type == abi::bootinfo::BOOTREC_INPUT_LIFECYCLE_V1 {
                return Err(libos_common::Error::PermissionDenied);
            }
            if entry.header.record_type == BOOTREC_END {
                break;
            }
            end = end
                .checked_add((size_of::<BootRecordHeader>() + entry.payload.len() + 7) & !7)
                .filter(|v| *v <= bytes.len())
                .ok_or(libos_common::Error::InvalidArgument)?;
        }
        let bindings = projection_bindings(bytes)?.ok_or(libos_common::Error::PermissionDenied)?;
        let digest = abi::input_lifecycle::binding_set_digest(bindings.iter())
            .ok_or(libos_common::Error::PermissionDenied)?;
        if !record.matches_target(target.target_pid, bindings.header.target_namespace, digest)
            || record.grantor_pid != bindings.header.grantor_pid
        {
            return Err(libos_common::Error::PermissionDenied);
        }
        let mut proposed = Vec::new();
        proposed
            .try_reserve_exact(bytes.len() + 96)
            .map_err(|_| libos_common::Error::IOError)?;
        proposed.extend_from_slice(&bytes[..end]);
        push_record(
            &mut proposed,
            abi::bootinfo::BOOTREC_INPUT_LIFECYCLE_V1,
            &record.encode(),
        );
        push_record(&mut proposed, BOOTREC_END, &[]);
        let size =
            u32::try_from(proposed.len()).map_err(|_| libos_common::Error::InvalidArgument)?;
        proposed[20..24].copy_from_slice(&size.to_le_bytes());
        self.image = reserved_with_proposal(&self.image, proposed, target.target_pid)?;
        Ok(self)
    }

    pub fn with_input_transport_proposal(
        mut self,
        namespace: u32,
        entries: &[abi::iommu_bootinfo::InputTransportEntryV2],
    ) -> libos_common::Result<Self> {
        let target = self.target.ok_or(libos_common::Error::PermissionDenied)?;
        if target.cpu_only() {
            return Err(libos_common::Error::PermissionDenied);
        }
        if projection_transports(self.image.as_bytes())?.is_some() {
            return Err(libos_common::Error::PermissionDenied);
        }
        let header = abi::iommu_bootinfo::InputTransportsHeaderV2::new(
            libos_common::spawn_policy::ORCHESTRATOROS_PID,
            target.target_pid,
            namespace,
            entries.len(),
        )
        .ok_or(libos_common::Error::InvalidArgument)?;
        let mut payload = Vec::new();
        payload
            .try_reserve_exact(
                size_of::<abi::iommu_bootinfo::InputTransportsHeaderV2>()
                    + core::mem::size_of_val(entries),
            )
            .map_err(|_| libos_common::Error::IOError)?;
        payload.extend_from_slice(as_bytes(&header));
        payload.extend_from_slice(as_bytes_slice(entries));
        abi::iommu_bootinfo::InputTransportsViewV2::parse(&payload)
            .map_err(|_| libos_common::Error::InvalidArgument)?;
        let bytes = self.image.as_bytes();
        let abi_header =
            unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast::<ExoAbiHeaderV1>()) };
        let records = unsafe {
            BootRecordIter::new(
                bytes.as_ptr().add(abi_header.header_len as usize),
                bytes.len() - abi_header.header_len as usize,
            )
        };
        let mut end = abi_header.header_len as usize;
        for record in records {
            if record.header.record_type == BOOTREC_END {
                break;
            }
            end = end
                .checked_add((size_of::<BootRecordHeader>() + record.payload.len() + 7) & !7)
                .filter(|e| *e <= bytes.len())
                .ok_or(libos_common::Error::InvalidArgument)?;
        }
        let mut proposed = Vec::new();
        proposed
            .try_reserve_exact(bytes.len() + payload.len() + 8)
            .map_err(|_| libos_common::Error::IOError)?;
        proposed.extend_from_slice(&bytes[..end]);
        push_record(
            &mut proposed,
            abi::bootinfo::BOOTREC_INPUT_TRANSPORTS_V2,
            &payload,
        );
        push_record(&mut proposed, BOOTREC_END, &[]);
        let length =
            u32::try_from(proposed.len()).map_err(|_| libos_common::Error::InvalidArgument)?;
        proposed[20..24].copy_from_slice(&length.to_le_bytes());
        self.image = reserved_with_proposal(&self.image, proposed, target.target_pid)?;
        Ok(self)
    }
    /// Append an immutable, target-specific proposal. It has no grant effect,
    /// contains no controller root, and is later bound to the dedicated plan.
    pub fn with_iommu_binding_proposal(
        mut self,
        namespace: u32,
        entries: &[abi::iommu_bootinfo::BindingGrantEntryV2],
    ) -> libos_common::Result<Self> {
        let target = self.target.ok_or(libos_common::Error::PermissionDenied)?;
        if target.cpu_only() {
            return Err(libos_common::Error::PermissionDenied);
        }
        let bytes = self.image.as_bytes();
        if projection_bindings(bytes)?.is_some() {
            return Err(libos_common::Error::InvalidArgument);
        }
        let header = abi::iommu_bootinfo::BindingGrantsHeaderV2::new(
            libos_common::spawn_policy::ORCHESTRATOROS_PID,
            target.target_pid,
            namespace,
            entries.len(),
        )
        .ok_or(libos_common::Error::InvalidArgument)?;
        let mut payload = Vec::new();
        payload
            .try_reserve_exact(
                size_of::<abi::iommu_bootinfo::BindingGrantsHeaderV2>()
                    + core::mem::size_of_val(entries),
            )
            .map_err(|_| libos_common::Error::IOError)?;
        payload.extend_from_slice(as_bytes(&header));
        payload.extend_from_slice(as_bytes_slice(entries));
        abi::iommu_bootinfo::BindingGrantsViewV2::parse(&payload)
            .map_err(|_| libos_common::Error::InvalidArgument)?;
        let abi_header =
            unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast::<ExoAbiHeaderV1>()) };
        let records = unsafe {
            BootRecordIter::new(
                bytes.as_ptr().add(abi_header.header_len as usize),
                bytes.len() - abi_header.header_len as usize,
            )
        };
        let mut proposed = Vec::new();
        proposed
            .try_reserve_exact(bytes.len() + payload.len() + 8)
            .map_err(|_| libos_common::Error::IOError)?;
        let mut end = abi_header.header_len as usize;
        for record in records {
            if record.header.record_type == BOOTREC_END {
                break;
            }
            end = end
                .checked_add((size_of::<BootRecordHeader>() + record.payload.len() + 7) & !7)
                .filter(|end| *end <= bytes.len())
                .ok_or(libos_common::Error::InvalidArgument)?;
        }
        proposed.extend_from_slice(&bytes[..end]);
        push_record(
            &mut proposed,
            abi::bootinfo::BOOTREC_IOMMU_BINDING_GRANTS_V2,
            &payload,
        );
        push_record(&mut proposed, BOOTREC_END, &[]);
        let length =
            u32::try_from(proposed.len()).map_err(|_| libos_common::Error::InvalidArgument)?;
        proposed[20..24].copy_from_slice(&length.to_le_bytes());
        self.image = reserved_with_proposal(&self.image, proposed, target.target_pid)?;
        Ok(self)
    }
    pub(super) fn new(
        image: InitialImageBootInfoV1,
        target: Option<BootInfoLiteTargetV1>,
        delivery: Option<DeliveryLedger>,
    ) -> libos_common::Result<Self> {
        if target.is_some() != delivery.is_some() || target.is_some_and(|t| !t.is_valid()) {
            return Err(libos_common::Error::PermissionDenied);
        }
        let caps = projection_caps(image.as_bytes())?;
        if target.is_none() && !caps.is_empty() {
            return Err(libos_common::Error::PermissionDenied);
        }
        Ok(Self {
            image,
            target,
            caps,
            delivery,
            readonly_sources: Vec::new(),
            cpu_request_doorbell: None,
            network_admission: None,
            network_admission_notify: None,
        })
    }

    /// NetworkOS receives the Root's wake-only EventTx: a BootInfo record with
    /// its token and, in `bind_plan`, the resident PID-domain grant.
    pub(crate) fn with_network_admission_notify(
        mut self,
        notify: Capability,
    ) -> libos_common::Result<Self> {
        if !self.target.is_some_and(|target| target.is_network_role())
            || libos_common::resid::ResId::new(notify.res_id).ty()
                != abi::capability::EVENT_TX_RESOURCE_TYPE_V1
            || notify.mac == 0
            || self.network_admission_notify.is_some()
        {
            return Err(libos_common::Error::PermissionDenied);
        }
        let token = abi::bootinfo::BootCapability {
            res_id: notify.res_id,
            rights: notify.rights,
            mac: notify.mac,
        };
        // NetworkOS is a reserved target: the rebuilt input keeps that
        // recipient, or bootstrap creation refuses it.
        let target = self.target.ok_or(libos_common::Error::PermissionDenied)?;
        if self.image.initial_export().is_some() {
            return Err(libos_common::Error::PermissionDenied);
        }
        let bytes = append_proposal_record(
            self.image.as_bytes(),
            abi::bootinfo::BOOTREC_NET_ADMISSION_NOTIFY_V1,
            as_bytes(&token),
        )?;
        self.image = InitialImageBootInfoV1::reserved(bytes, target.target_pid)?;
        self.network_admission_notify = Some(notify);
        Ok(self)
    }

    /// Whether this proposal is a native socket client: it carries v1 socket
    /// channel pages and is not NetworkOS, which serves every slot.
    pub(crate) fn native_socket_client(&self) -> libos_common::Result<bool> {
        if self.target.is_some_and(|target| target.is_network_role()) {
            return Ok(false);
        }
        Ok(!projection_network_socket_caps(self.image.as_bytes(), &self.caps)?.is_empty())
    }

    /// Delegates the NetworkOS admission doorbell with the socket pages.
    pub(crate) fn with_network_admission(
        mut self,
        doorbell: Capability,
    ) -> libos_common::Result<Self> {
        if libos_common::resid::ResId::new(doorbell.res_id).ty()
            != abi::capability::EVENT_TX_RESOURCE_TYPE_V1
            || doorbell.mac == 0
            || self.network_admission.is_some()
            || !self.native_socket_client()?
        {
            return Err(libos_common::Error::PermissionDenied);
        }
        self.network_admission = Some(doorbell);
        Ok(self)
    }

    /// Only the already-admitted APP_SLOT caller uses this explicit extension.
    /// Pages come from retained native custody, never from request-supplied words.
    pub(crate) fn with_user_net_socket_slot(self, slot: usize) -> libos_common::Result<Self> {
        if !abi::net::is_user_network_slot(slot) {
            return Err(libos_common::Error::PermissionDenied);
        }
        let caps = super::native_net_socket_slot_caps(slot)?;
        self.with_user_net_socket_caps(slot, caps)
    }

    fn with_user_net_socket_caps(
        mut self,
        slot: usize,
        caps: [Capability; 4],
    ) -> libos_common::Result<Self> {
        if !abi::net::is_user_network_slot(slot)
            || self.target.is_some()
            || !self.caps.is_empty()
            || self.image.initial_export().is_some()
        {
            return Err(libos_common::Error::PermissionDenied);
        }
        let channels = abi::net::BootNetSocketCapsV1::new(slot as u16, 1, 0, &caps)
            .ok_or(libos_common::Error::InvalidArgument)?;
        let source = self.image.as_bytes();
        let header = unsafe { core::ptr::read_unaligned(source.as_ptr().cast::<ExoAbiHeaderV1>()) };
        let offset = usize::from(header.header_len);
        let record_bytes = &source[offset..];
        let mut bytes = source[..offset].to_vec();
        for record in unsafe { BootRecordIter::new(record_bytes.as_ptr(), record_bytes.len()) } {
            match record.header.record_type {
                BOOTREC_CAP_ARRAY => {
                    if !record.payload.is_empty() {
                        return Err(libos_common::Error::PermissionDenied);
                    }
                    push_record(&mut bytes, BOOTREC_CAP_ARRAY, as_bytes_slice(&caps));
                }
                abi::bootinfo::BOOTREC_NET_SOCKET_CAPS_V1 => {
                    return Err(libos_common::Error::PermissionDenied);
                }
                BOOTREC_END => break,
                _ => bytes.extend_from_slice(
                    &record_bytes
                        [record.offset..record.offset + record_total_len(record.payload.len())],
                ),
            }
        }
        push_record(
            &mut bytes,
            abi::bootinfo::BOOTREC_NET_SOCKET_CAPS_V1,
            &channels.encode(),
        );
        push_record(&mut bytes, BOOTREC_END, &[]);
        let length =
            u32::try_from(bytes.len()).map_err(|_| libos_common::Error::InvalidArgument)?;
        bytes[20..24].copy_from_slice(&length.to_le_bytes());
        self.image = InitialImageBootInfoV1::dynamic(bytes)?;
        self.caps = caps.to_vec();
        Ok(self)
    }

    pub(crate) fn with_cpu_request_doorbell(
        mut self,
        doorbell: Capability,
    ) -> libos_common::Result<Self> {
        let rights = (libos_common::cap::Rights::R
            | libos_common::cap::Rights::W
            | libos_common::cap::Rights::D
            | libos_common::cap::Rights::S)
            .bits();
        if !self.target.is_some_and(|target| target.cpu_only())
            || libos_common::resid::ResId::new(doorbell.res_id).ty()
                != abi::capability::EVENT_TX_RESOURCE_TYPE_V1
            || doorbell.mac == 0
            || doorbell.rights != rights
            || self.cpu_request_doorbell.is_some()
        {
            return Err(libos_common::Error::PermissionDenied);
        }
        self.cpu_request_doorbell = Some(doorbell);
        Ok(self)
    }

    pub(super) fn with_readonly_sources(
        mut self,
        sources: Vec<ReadOnlySourceV1>,
    ) -> libos_common::Result<Self> {
        for (index, s) in sources.iter().enumerate() {
            if !abi::initial_image_readonly::Request::preview(s.source).canonical()
                || !s.preview.canonical_for(s.source)
                || !self.caps.contains(&s.preview.capability)
                || sources[..index]
                    .iter()
                    .any(|p| p.source.res_id == s.source.res_id)
            {
                return Err(libos_common::Error::PermissionDenied);
            }
        }
        self.readonly_sources = sources;
        Ok(self)
    }

    #[cfg(test)]
    pub(super) fn as_bytes(&self) -> &[u8] {
        self.image.as_bytes()
    }

    pub(crate) fn bind_plan(
        mut self,
        plan: &mut NamespaceProvisioningPlan,
    ) -> libos_common::Result<BootInfoGrantPlanV1> {
        if plan.bootstrap_reserved_target_pid() != self.target.map(|t| t.target_pid) {
            return Err(libos_common::Error::PermissionDenied);
        }
        if self.target.is_some_and(|target| target.cpu_only())
            && (!plan.iommu_bindings().is_empty()
                || plan.input_lifecycle().is_some()
                || projection_bindings(self.image.as_bytes())?.is_some()
                || projection_transports(self.image.as_bytes())?.is_some()
                || projection_graphics(self.image.as_bytes())?.is_some()
                || projection_storage(self.image.as_bytes())?.is_some()
                || projection_network(self.image.as_bytes())?.is_some()
                || !self.cpu_request_plan_matches(plan)
                || self.caps.iter().any(|cap| !cpu_data_capability(*cap))
                || self
                    .readonly_sources
                    .iter()
                    .any(|source| !cpu_data_capability(source.source)))
        {
            return Err(libos_common::Error::PermissionDenied);
        }
        if !plan.iommu_bindings().is_empty()
            && projection_bindings(self.image.as_bytes())?.is_none()
        {
            let entries: Vec<_> = plan
                .iommu_bindings()
                .iter()
                .map(|grant| abi::iommu_bootinfo::BindingGrantEntryV2 {
                    binding: grant.binding,
                    endpoint: grant.endpoint,
                    hardware_domain: grant.hardware_domain,
                    binding_generation: grant.binding_generation,
                    purpose: grant.purpose,
                    reserved0: 0,
                })
                .collect();
            self = self.with_iommu_binding_proposal(plan.namespace_config().pid.raw(), &entries)?;
        }
        let requires_input = plan
            .iommu_bindings()
            .iter()
            .any(|g| g.purpose == abi::iommu_bootinfo::PURPOSE_INPUT);
        let requires_graphics = plan
            .iommu_bindings()
            .iter()
            .any(|grant| grant.purpose == abi::iommu_bootinfo::PURPOSE_DISPLAY);
        let requires_storage = plan
            .iommu_bindings()
            .iter()
            .any(|grant| grant.purpose == abi::iommu_bootinfo::PURPOSE_STORAGE);
        let requires_network = plan
            .iommu_bindings()
            .iter()
            .any(|grant| grant.purpose == abi::iommu_bootinfo::PURPOSE_NETWORK);
        if requires_input && projection_transports(self.image.as_bytes())?.is_none() {
            let entries = crate::iommu_bootstrap::input_transport_proposal(plan)
                .map_err(|_| libos_common::Error::PermissionDenied)?
                .ok_or(libos_common::Error::PermissionDenied)?;
            self =
                self.with_input_transport_proposal(plan.namespace_config().pid.raw(), &entries)?;
        }
        if requires_graphics && projection_graphics(self.image.as_bytes())?.is_none() {
            let entry = crate::iommu_bootstrap::graphics_transport_proposal(plan)
                .map_err(|_| libos_common::Error::PermissionDenied)?
                .ok_or(libos_common::Error::PermissionDenied)?;
            self =
                self.with_graphics_transport_proposal(plan.namespace_config().pid.raw(), entry)?;
        }
        if requires_storage && projection_storage(self.image.as_bytes())?.is_none() {
            let entry = crate::iommu_bootstrap::storage_transport_proposal(plan)
                .map_err(|_| libos_common::Error::PermissionDenied)?;
            self =
                self.with_storage_transport_proposal(plan.namespace_config().pid.raw(), entry)?;
        }
        if requires_network && projection_network(self.image.as_bytes())?.is_none() {
            let entry = crate::iommu_bootstrap::network_transport_proposal(plan)
                .map_err(|_| libos_common::Error::PermissionDenied)?;
            self =
                self.with_network_transport_proposal(plan.namespace_config().pid.raw(), entry)?;
        }
        if let Some(record) = plan.input_lifecycle() {
            if !requires_input {
                return Err(libos_common::Error::PermissionDenied);
            }
            self = self.with_input_lifecycle_proposal(record)?;
        }
        let bindings = projection_bindings(self.image.as_bytes())?;
        match projection_transports(self.image.as_bytes())? {
            Some(view) if bindings.as_ref().is_some_and(|b| view.matches_bindings(b)) => {}
            None if !requires_input => {}
            _ => return Err(libos_common::Error::PermissionDenied),
        }
        match projection_graphics(self.image.as_bytes())? {
            Some(record)
                if bindings
                    .as_ref()
                    .is_some_and(|view| record.matches_bindings(view)) => {}
            None if !requires_graphics => {}
            _ => return Err(libos_common::Error::PermissionDenied),
        }
        match projection_storage(self.image.as_bytes())? {
            Some(record)
                if requires_storage
                    && self
                        .target
                        .is_some_and(|target| target.requires_storage_activation())
                    && bindings
                        .as_ref()
                        .is_some_and(|view| record.matches_bindings(view)) =>
            {
                let irq = storage_irq_for_target(
                    self.image.as_bytes(),
                    record.header.target_pid,
                    record.header.grantor_pid,
                )?;
                if irq.endpoint != record.entry.endpoint
                    || irq.trigger != 4
                    || irq.vendor_id != 0x1af4
                    || irq.device_id != 0x1042
                    || !self.caps.contains(&irq.capability)
                {
                    return Err(libos_common::Error::PermissionDenied);
                }
            }
            None if !requires_storage => {}
            _ => return Err(libos_common::Error::PermissionDenied),
        }
        match projection_network(self.image.as_bytes())? {
            Some(record)
                if requires_network
                    && self.target.is_some_and(|target| target.is_network_role())
                    && bindings
                        .as_ref()
                        .is_some_and(|view| record.matches_bindings(view)) =>
            {
                let irq = storage_irq_for_target(
                    self.image.as_bytes(),
                    record.header.target_pid,
                    record.header.grantor_pid,
                )?;
                if irq.endpoint != record.entry.endpoint
                    || irq.trigger != 4
                    || irq.vendor_id != 0x1af4
                    || irq.device_id != 0x1041
                    || !self.caps.contains(&irq.capability)
                {
                    return Err(libos_common::Error::PermissionDenied);
                }
            }
            None if !requires_network => {}
            _ => return Err(libos_common::Error::PermissionDenied),
        }
        match bindings.as_ref() {
            Some(view)
                if plan.iommu_binding_projection_matches(
                    view,
                    libos_common::spawn_policy::ORCHESTRATOROS_PID,
                ) => {}
            None if plan.iommu_bindings().is_empty() => {}
            _ => return Err(libos_common::Error::PermissionDenied),
        }
        // Native pool supplies retain their exact T or D contract. Do not
        // strip T to turn an ownership transfer into a shared grant.
        let mut source_caps = self.caps.clone();
        for source in &self.readonly_sources {
            let target = source_caps
                .iter_mut()
                .find(|c| **c == source.preview.capability)
                .ok_or(libos_common::Error::PermissionDenied)?;
            *target = source.source;
        }
        let delegable = (libos_common::cap::Rights::T | libos_common::cap::Rights::D).bits();
        if source_caps.iter().any(|cap| cap.rights & delegable == 0) {
            return Err(libos_common::Error::PermissionDenied);
        }
        let socket_caps = projection_network_socket_caps(self.image.as_bytes(), &self.caps)?;
        // A dynamic socket client cannot wake NetworkOS before its request
        // doorbell exists without the admission doorbell: refuse it. A
        // reserved service is delegated later by the Root loop instead.
        match (socket_caps.is_empty(), self.network_admission) {
            (true, None) => {}
            (true, Some(_)) => return Err(libos_common::Error::PermissionDenied),
            (false, None) if self.target.is_none() => {
                return Err(libos_common::Error::PermissionDenied);
            }
            (false, None) => {}
            (false, Some(doorbell)) => plan
                .require_capabilities_for_domain(CapabilityDomain::PID, &[doorbell])
                .map_err(|_| libos_common::Error::PermissionDenied)?,
        }
        if let Some(notify) = self.network_admission_notify {
            plan.require_capabilities_for_domain(CapabilityDomain::PID, &[notify])
                .map_err(|_| libos_common::Error::PermissionDenied)?;
        }
        // Requiring an already-present token preserves its previous domain.
        // Reject a mismatched resident grant instead of silently relabeling it.
        if plan.capabilities().iter().chain(plan.optional_capabilities()).any(|grant| {
            socket_caps.iter().any(|cap| cap.res_id == grant.capability.res_id)
                && (grant.domain != CapabilityDomain::NET
                    || grant.rollback_posture != libos_common::namespace_plan::CapabilityRollbackPosture::RetainShared)
        }) {
            return Err(libos_common::Error::PermissionDenied);
        }
        // The descriptor identifies only the exact native channel supply.
        // Other projection operands retain their existing GENERIC domain.
        let generic_caps: Vec<_> = source_caps
            .into_iter()
            .filter(|cap| !socket_caps.contains(cap))
            .collect();
        plan.require_capabilities_for_domain(CapabilityDomain::GENERIC, &generic_caps)
            .map_err(|_| libos_common::Error::PermissionDenied)?;
        plan.require_capabilities_for_domain(CapabilityDomain::NET, &socket_caps)
            .map_err(|_| libos_common::Error::PermissionDenied)?;
        for source in &self.readonly_sources {
            plan.declare_readonly_target(source.source, source.preview)
                .map_err(|_| libos_common::Error::PermissionDenied)?;
        }
        Ok(BootInfoGrantPlanV1 {
            image: self.image,
            target: self.target,
            plan_digest: libos_common::initial_image_registration::initial_image_plan_digest_v1(
                plan,
            ),
            delivery: self.delivery,
        })
    }

    fn cpu_request_plan_matches(&self, plan: &NamespaceProvisioningPlan) -> bool {
        let Some(expected) = self.cpu_request_doorbell else {
            return false;
        };
        // The fixed Display resolver appends exactly one resident request
        // notification. Every data-page grant comes from this proposal below.
        // An arbitrary RAM or EventTx token in the manifest is not a purpose.
        let [grant] = plan.capabilities() else {
            return false;
        };
        plan.optional_capabilities().is_empty()
            && grant.capability == expected
            && grant.domain == CapabilityDomain::GENERIC
            && grant.readonly_target.is_none()
            && grant.rollback_posture
                == libos_common::namespace_plan::CapabilityRollbackPosture::RetainShared
    }
}

/// The reserved image with one more proposal record. The creator's export
/// request stays attached: a proposal neither drops nor adds an export.
fn reserved_with_proposal(
    image: &InitialImageBootInfoV1,
    proposed: Vec<u8>,
    target_pid: u32,
) -> libos_common::Result<InitialImageBootInfoV1> {
    match image.initial_export().copied() {
        Some(export) => {
            InitialImageBootInfoV1::reserved_with_initial_export(proposed, target_pid, export)
        }
        None => InitialImageBootInfoV1::reserved(proposed, target_pid),
    }
}

pub(super) fn append_proposal_record(
    bytes: &[u8],
    tag: u16,
    payload: &[u8],
) -> libos_common::Result<Vec<u8>> {
    abi::bootinfo::validate_bootinfo_blob_structure_v1(bytes)
        .map_err(|_| libos_common::Error::InvalidArgument)?;
    let header = unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast::<ExoAbiHeaderV1>()) };
    let records = unsafe {
        BootRecordIter::new(
            bytes.as_ptr().add(header.header_len as usize),
            bytes.len() - header.header_len as usize,
        )
    };
    let mut end = header.header_len as usize;
    for record in records {
        if record.header.record_type == BOOTREC_END {
            break;
        }
        end = end
            .checked_add((size_of::<BootRecordHeader>() + record.payload.len() + 7) & !7)
            .filter(|end| *end <= bytes.len())
            .ok_or(libos_common::Error::InvalidArgument)?;
    }
    let mut proposed = Vec::new();
    proposed
        .try_reserve_exact(bytes.len() + payload.len() + 8)
        .map_err(|_| libos_common::Error::IOError)?;
    proposed.extend_from_slice(&bytes[..end]);
    push_record(&mut proposed, tag, payload);
    push_record(&mut proposed, BOOTREC_END, &[]);
    let length = u32::try_from(proposed.len()).map_err(|_| libos_common::Error::InvalidArgument)?;
    proposed[20..24].copy_from_slice(&length.to_le_bytes());
    Ok(proposed)
}

fn projection_graphics(
    bytes: &[u8],
) -> libos_common::Result<Option<abi::graphics_bootinfo::GraphicsTransportV1>> {
    projection_pci_transport(bytes, abi::bootinfo::BOOTREC_GRAPHICS_TRANSPORT_V1)
}

fn projection_storage(
    bytes: &[u8],
) -> libos_common::Result<Option<abi::virtio_pci_bootinfo::StorageTransportV1>> {
    projection_pci_transport(bytes, abi::bootinfo::BOOTREC_STORAGE_TRANSPORT_V1)
}

fn projection_network(
    bytes: &[u8],
) -> libos_common::Result<Option<abi::virtio_pci_bootinfo::NetworkTransportV1>> {
    projection_pci_transport(bytes, abi::bootinfo::BOOTREC_NETWORK_TRANSPORT_V1)
}

pub(super) fn storage_irq_for_target(
    bytes: &[u8],
    target_pid: u32,
    grantor_pid: u32,
) -> libos_common::Result<abi::pci_irq::Entry> {
    // Bound the canonical in-place reader to the complete owned image. The
    // incoming byte buffer can start at any address; the copy is u64-aligned.
    abi::bootinfo::validate_bootinfo_blob_structure_v1(bytes)
        .map_err(|_| libos_common::Error::InvalidArgument)?;
    let (words, tail) = bytes.as_chunks::<8>();
    if !tail.is_empty() {
        return Err(libos_common::Error::InvalidArgument);
    }
    let mut aligned = Vec::<u64>::new();
    aligned
        .try_reserve_exact(words.len())
        .map_err(|_| libos_common::Error::IOError)?;
    aligned.extend(words.iter().copied().map(u64::from_ne_bytes));
    let boot = unsafe { BootInfo::from_ptr(aligned.as_ptr().cast()) }
        .ok_or(libos_common::Error::InvalidArgument)?;
    let irq = boot
        .pci_irq_grants_for_target(target_pid)?
        .ok_or(libos_common::Error::NotFound)?;
    if irq.header.source_owner != grantor_pid || irq.header.count != 1 {
        return Err(libos_common::Error::PermissionDenied);
    }
    irq.iter()
        .next()
        .ok_or(libos_common::Error::PermissionDenied)
}

fn projection_pci_transport<const PURPOSE: u32>(
    bytes: &[u8],
    record_type: u16,
) -> libos_common::Result<Option<abi::virtio_pci_bootinfo::PciTransportV1<PURPOSE>>> {
    abi::bootinfo::validate_bootinfo_blob_structure_v1(bytes)
        .map_err(|_| libos_common::Error::InvalidArgument)?;
    let header = unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast::<ExoAbiHeaderV1>()) };
    let records = unsafe {
        BootRecordIter::new(
            bytes.as_ptr().add(header.header_len as usize),
            bytes.len() - header.header_len as usize,
        )
    };
    let mut found = None;
    for record in records {
        if record.header.record_type == record_type {
            if found.is_some() {
                return Err(libos_common::Error::InvalidArgument);
            }
            found = Some(
                abi::virtio_pci_bootinfo::PciTransportV1::parse(record.payload)
                    .map_err(|_| libos_common::Error::InvalidArgument)?,
            );
        }
    }
    Ok(found)
}

fn projection_transports(
    bytes: &[u8],
) -> libos_common::Result<Option<abi::iommu_bootinfo::InputTransportsViewV2<'_>>> {
    let header = unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast::<ExoAbiHeaderV1>()) };
    let records = unsafe {
        BootRecordIter::new(
            bytes.as_ptr().add(header.header_len as usize),
            bytes.len() - header.header_len as usize,
        )
    };
    let mut found = None;
    for record in records {
        if record.header.record_type == abi::bootinfo::BOOTREC_INPUT_TRANSPORTS_V2 {
            if found.is_some() {
                return Err(libos_common::Error::InvalidArgument);
            }
            found = Some(
                abi::iommu_bootinfo::InputTransportsViewV2::parse(record.payload)
                    .map_err(|_| libos_common::Error::InvalidArgument)?,
            );
        }
    }
    Ok(found)
}

impl BootInfoGrantPlanV1 {
    /// Called inside the creation effect closure, after plan and cleanup
    /// capacity are prepared. The one-shot state remains Started on every
    /// subsequent result, including a failed create, partial grant or unwind.
    pub(crate) fn create_with<T>(
        self,
        plan: &NamespaceProvisioningPlan,
        create: impl FnOnce(InitialImageBootInfoV1) -> libos_common::Result<T>,
    ) -> libos_common::Result<T> {
        if plan.bootstrap_reserved_target_pid() != self.target.map(|t| t.target_pid)
            || libos_common::initial_image_registration::initial_image_plan_digest_v1(plan)
                != self.plan_digest
        {
            return Err(libos_common::Error::PermissionDenied);
        }
        if let Some(delivery) = self.delivery {
            let mut state = delivery.lock();
            if !matches!(*state, DeliveryState::Available) {
                return Err(libos_common::Error::PermissionDenied);
            }
            *state = DeliveryState::Started {
                _plan_digest: self.plan_digest,
            };
        }
        create(self.image)
    }
}

fn projection_network_socket_caps(
    bytes: &[u8],
    caps: &[Capability],
) -> libos_common::Result<Vec<Capability>> {
    abi::bootinfo::validate_bootinfo_blob_structure_v1(bytes)
        .map_err(|_| libos_common::Error::InvalidArgument)?;
    let header = unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast::<ExoAbiHeaderV1>()) };
    let start = usize::from(header.header_len);
    for record in unsafe { BootRecordIter::new(bytes.as_ptr().add(start), bytes.len() - start) } {
        if record.header.record_type == abi::bootinfo::BOOTREC_NET_SOCKET_CAPS_V1 {
            let channels = abi::net::BootNetSocketCapsV1::decode(record.payload)
                .ok_or(libos_common::Error::InvalidArgument)?;
            if !channels.caps_match(caps) {
                return Err(libos_common::Error::PermissionDenied);
            }
            return Ok(caps[channels.range.offset as usize
                ..(channels.range.offset + channels.range.count) as usize]
                .to_vec());
        }
    }
    Ok(Vec::new())
}

fn projection_caps(bytes: &[u8]) -> libos_common::Result<Vec<Capability>> {
    abi::bootinfo::validate_bootinfo_blob_structure_v1(bytes)
        .map_err(|_| libos_common::Error::InvalidArgument)?;
    let header = unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast::<ExoAbiHeaderV1>()) };
    let offset = header.header_len as usize;
    let records = unsafe { BootRecordIter::new(bytes.as_ptr().add(offset), bytes.len() - offset) };
    let mut caps = Vec::new();
    let mut seen = false;
    for record in records {
        if record.header.record_type != BOOTREC_CAP_ARRAY {
            continue;
        }
        if seen || record.payload.len() % size_of::<Capability>() != 0 {
            return Err(libos_common::Error::InvalidArgument);
        }
        seen = true;
        let count = record.payload.len() / size_of::<Capability>();
        if count > NamespaceProvisioningPlan::MAX_GRANTS {
            return Err(libos_common::Error::InvalidArgument);
        }
        caps.try_reserve_exact(count)
            .map_err(|_| libos_common::Error::IOError)?;
        for bytes in record.payload.chunks_exact(size_of::<Capability>()) {
            caps.push(unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast::<Capability>()) });
        }
    }
    Ok(caps)
}

fn projection_bindings(
    bytes: &[u8],
) -> libos_common::Result<Option<abi::iommu_bootinfo::BindingGrantsViewV2<'_>>> {
    abi::bootinfo::validate_bootinfo_blob_structure_v1(bytes)
        .map_err(|_| libos_common::Error::InvalidArgument)?;
    let header = unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast::<ExoAbiHeaderV1>()) };
    let records = unsafe {
        BootRecordIter::new(
            bytes.as_ptr().add(header.header_len as usize),
            bytes.len() - header.header_len as usize,
        )
    };
    let mut result = None;
    for record in records {
        if record.header.record_type == abi::bootinfo::BOOTREC_IOMMU_BINDING_GRANTS_V2 {
            if result.is_some() || record.header.version != abi::bootinfo::BOOTREC_VERSION_V1 {
                return Err(libos_common::Error::InvalidArgument);
            }
            result = Some(
                abi::iommu_bootinfo::BindingGrantsViewV2::parse(record.payload)
                    .map_err(|_| libos_common::Error::InvalidArgument)?,
            );
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;
    use libos_common::spawn_policy;

    #[test]
    fn dedicated_binding_proposal_is_exact_plan_data_without_controller_root_projection() {
        let root = Capability {
            res_id: 0xf000_0011,
            rights: 3,
            mac: 11,
        };
        let binding = Capability {
            res_id: 0xf000_0012,
            rights: 3,
            mac: 12,
        };
        let entry = abi::iommu_bootinfo::BindingGrantEntryV2 {
            binding,
            endpoint: 24,
            hardware_domain: 7,
            binding_generation: 11,
            purpose: abi::iommu_bootinfo::PURPOSE_INPUT,
            reserved0: 0,
        };
        let ledger = new_ledger();
        let transport = abi::iommu_bootinfo::InputTransportEntryV2 {
            binding,
            endpoint: entry.endpoint,
            endpoint_resource: 0xf0000100,
            endpoint_incarnation: 4,
            virtual_start: 0x0000000336000000,
            byte_len: 16384,
            common_offset: 0,
            common_len: 56,
            notify_offset: 12288,
            notify_len: 4096,
            notify_multiplier: 4,
            isr_offset: 4096,
            isr_len: 1,
            device_offset: 8192,
            device_len: 136,
        };
        let make = || {
            prepared(&ledger, &[])
                .with_iommu_binding_proposal(abi::namespace::NAMESPACE_ROOT, &[entry])
                .unwrap()
                .with_input_transport_proposal(abi::namespace::NAMESPACE_ROOT, &[transport])
                .unwrap()
        };
        let proposed = make();
        assert!(projection_caps(proposed.as_bytes()).unwrap().is_empty());
        let view = projection_bindings(proposed.as_bytes()).unwrap().unwrap();
        assert_eq!(view.header.target_pid, 2);
        assert_eq!(view.iter().next().unwrap().binding, binding);
        let mut exact = plan();
        exact
            .add_iommu_binding(libos_common::namespace_plan::IommuBindingGrantV2 {
                controller_root: root,
                binding,
                endpoint: entry.endpoint,
                hardware_domain: entry.hardware_domain,
                binding_generation: entry.binding_generation,
                purpose: entry.purpose,
            })
            .unwrap();
        let bound = proposed.bind_plan(&mut exact).unwrap();
        let mut wrong = plan();
        wrong
            .add_iommu_binding(libos_common::namespace_plan::IommuBindingGrantV2 {
                controller_root: root,
                binding,
                endpoint: entry.endpoint,
                hardware_domain: entry.hardware_domain,
                binding_generation: entry.binding_generation,
                purpose: abi::iommu_bootinfo::PURPOSE_DISPLAY,
            })
            .unwrap();
        assert!(make().bind_plan(&mut wrong).is_err());
        for (endpoint, hardware_domain, binding_generation) in
            [(25, 7, 11), (24, 8, 11), (24, 7, 12)]
        {
            let mut mismatch = plan();
            mismatch
                .add_iommu_binding(libos_common::namespace_plan::IommuBindingGrantV2 {
                    controller_root: root,
                    binding,
                    endpoint,
                    hardware_domain,
                    binding_generation,
                    purpose: entry.purpose,
                })
                .unwrap();
            assert!(make().bind_plan(&mut mismatch).is_err());
        }
        assert!(make().bind_plan(&mut plan()).is_err());
        assert!(prepared(&ledger, &[]).bind_plan(&mut exact).is_err()); // no controller/transport evidence
        assert!(
            make()
                .with_iommu_binding_proposal(abi::namespace::NAMESPACE_ROOT, &[entry])
                .is_err()
        );
        let called = Cell::new(false);
        let result = bound.create_with(&exact, |image| {
            called.set(true);
            assert!(projection_bindings(image.as_bytes())?.is_some());
            Ok(())
        });
        assert!(result.is_ok() && called.get());
        assert!(!is_available(&ledger));
    }

    #[test]
    fn storage_proposal_preserves_caps_and_rejects_duplicate_records_and_foreign_roles() {
        let storage = spawn_policy::STORAGEOS_PID;
        let namespace = abi::namespace::NAMESPACE_ROOT;
        let ledger = new_ledger();
        let caps = [cap(0x200, true)];
        let entry = abi::virtio_pci_bootinfo::StorageTransportEntryV1 {
            binding: Capability {
                res_id: 0xf000_0302,
                rights: 3,
                mac: 19,
            },
            endpoint: 40,
            endpoint_resource: 0xf000_0102,
            endpoint_incarnation: 12,
            virtual_start: 0x0000_0003_3602_0000,
            byte_len: 16384,
            common_offset: 0,
            common_len: 56,
            notify_offset: 4096,
            notify_len: 128,
            notify_multiplier: 4,
            isr_offset: 8192,
            isr_len: 1,
            device_offset: 12288,
            device_len: 8,
        };
        let prepared_storage = PreparedBootInfoV1::new(
            image(&caps, Some(storage)),
            Some(BootInfoLiteTargetV1::storage(storage)),
            Some(Arc::clone(&ledger)),
        )
        .unwrap();
        assert_eq!(
            projection_storage(prepared_storage.as_bytes()).unwrap(),
            None
        );
        let proposal = prepared_storage
            .with_storage_transport_proposal(namespace, entry)
            .unwrap();
        let expected = abi::virtio_pci_bootinfo::StorageTransportV1::new(
            spawn_policy::ORCHESTRATOROS_PID,
            storage,
            namespace,
            entry,
        )
        .unwrap();
        assert_eq!(
            projection_storage(proposal.as_bytes()).unwrap(),
            Some(expected)
        );
        assert_eq!(projection_caps(proposal.as_bytes()).unwrap(), caps);
        assert!(matches!(
            proposal.with_storage_transport_proposal(namespace, entry),
            Err(libos_common::Error::PermissionDenied)
        ));
        assert!(matches!(
            prepared(&ledger, &caps).with_storage_transport_proposal(namespace, entry),
            Err(libos_common::Error::PermissionDenied)
        ));
        assert!(is_available(&ledger));
    }

    #[test]
    fn graphics_transport_matches_full_binding_plan_and_immutable_image_before_child_effect() {
        let (mut plan, input, graphics) =
            crate::iommu_bootstrap::modeled_graphics_transport_for_test();
        let ledger = new_ledger();
        let namespace = plan.namespace_config().pid.raw();
        let make = |graphics| {
            prepared(&ledger, &[])
                .with_input_transport_proposal(namespace, &input)
                .unwrap()
                .with_graphics_transport_proposal(namespace, graphics)
                .unwrap()
        };
        let proposed = make(graphics);
        assert!(
            proposed
                .with_graphics_transport_proposal(plan.namespace_config().pid.raw(), graphics)
                .is_err()
        );
        let proposed = make(graphics);
        let bound = proposed.bind_plan(&mut plan).unwrap();
        let projected = projection_graphics(bound.image.as_bytes())
            .unwrap()
            .unwrap();
        assert_eq!(projected.entry, graphics);
        assert_eq!(projected.entry.device_len, 16);
        assert!(
            projected.matches_bindings(
                &projection_bindings(bound.image.as_bytes())
                    .unwrap()
                    .unwrap()
            )
        );
        assert!(projection_caps(bound.image.as_bytes()).unwrap().is_empty());
        // Any full-plan mutation is rejected by create_with before the child.
        plan.add_capability_for_domain(CapabilityDomain::GENERIC, cap(0x301, false))
            .unwrap();
        assert!(
            bound
                .create_with(&plan, |_| -> libos_common::Result<()> {
                    panic!("wrong plan cannot create")
                })
                .is_err()
        );
        for mutation in 0..3 {
            let (mut plan, input, graphics) =
                crate::iommu_bootstrap::modeled_graphics_transport_for_test();
            let mut wrong = graphics;
            match mutation {
                0 => wrong.binding.mac += 1,
                1 => wrong.endpoint += 8,
                2 => wrong.binding = input[0].binding,
                _ => unreachable!(),
            }
            let proposed = prepared(&new_ledger(), &[])
                .with_input_transport_proposal(plan.namespace_config().pid.raw(), &input)
                .unwrap()
                .with_graphics_transport_proposal(plan.namespace_config().pid.raw(), wrong)
                .unwrap();
            assert!(proposed.bind_plan(&mut plan).is_err());
        }
        let (mut plan, input, _) = crate::iommu_bootstrap::modeled_graphics_transport_for_test();
        assert!(
            prepared(&new_ledger(), &[])
                .with_input_transport_proposal(plan.namespace_config().pid.raw(), &input)
                .unwrap()
                .bind_plan(&mut plan)
                .is_err()
        );
    }
    #[test]
    fn retained_controller_transport_roundtrips_target_and_bindings_without_generic_caps() {
        let (mut plan, entries) = crate::iommu_bootstrap::modeled_input_transport_for_test();
        let ledger = new_ledger();
        let proposed = prepared(&ledger, &[])
            .with_input_transport_proposal(plan.namespace_config().pid.raw(), &entries)
            .unwrap();
        let bound = proposed.bind_plan(&mut plan).unwrap();
        let image = bound.image.as_bytes();
        assert!(projection_caps(image).unwrap().is_empty());
        // The producer fixture intentionally has no feature advertisement.
        // The real common reader requires its implemented TLV/DMA-pool bits.
        let mut receiver = image.to_vec();
        receiver[24..32].copy_from_slice(
            &(abi::version::EXO_ABI_FEATURE_BOOTINFO_TLV
                | abi::version::EXO_ABI_FEATURE_DMA_POOL_GRANTS_V1)
                .to_le_bytes(),
        );
        let boot =
            unsafe { libos_common::bootinfo::BootInfo::from_ptr(receiver.as_ptr()) }.unwrap();
        let view = boot
            .input_transports_for_target(2, plan.namespace_config().pid.raw())
            .unwrap()
            .unwrap();
        assert_eq!(view.iter().collect::<Vec<_>>(), entries);
        assert!(
            boot.input_transports_for_target(3, plan.namespace_config().pid.raw())
                .is_err()
        );
        assert!(boot.input_transports_for_target(2, 7).is_err());
        let bindings = boot
            .iommu_bindings_for_target(2, plan.namespace_config().pid.raw())
            .unwrap()
            .unwrap();
        assert!(view.matches_bindings(&bindings));
        assert_eq!(entries[0].virtual_start, 0x0000000336000000);
        assert_eq!(entries[1].virtual_start, entries[0].virtual_start + 65536);
        assert_ne!(entries[0].endpoint_resource, entries[1].endpoint_resource);
        assert!(
            prepared(&ledger, &[])
                .with_input_transport_proposal(0, &entries)
                .unwrap()
                .with_input_transport_proposal(0, &entries)
                .is_err()
        );
        let mut wrong = entries;
        wrong[0].binding.mac ^= 1;
        let (mut plan, _) = crate::iommu_bootstrap::modeled_input_transport_for_test();
        assert!(
            prepared(&ledger, &[])
                .with_input_transport_proposal(0, &wrong)
                .unwrap()
                .bind_plan(&mut plan)
                .is_err()
        );
    }

    #[test]
    fn input_lifecycle_proposal_roundtrips_exact_target_and_binding_digest() {
        let (mut plan, entries) = crate::iommu_bootstrap::modeled_input_transport_for_test();
        let record = abi::input_lifecycle::InputLifecycleGrantV1 {
            version: 1,
            size: 88,
            grantor_pid: libos_common::spawn_policy::ORCHESTRATOROS_PID,
            target_pid: libos_common::spawn_policy::DISPLAYOS_PID,
            target_namespace: plan.namespace_config().pid.raw(),
            request_signal: Capability {
                res_id: 0xd0000011,
                rights: 2,
                mac: 3,
            },
            completion_read: Capability {
                res_id: 0xd0000012,
                rights: 1,
                mac: 4,
            },
            binding_set_digest: plan.input_binding_digest().unwrap(),
            ..Default::default()
        };
        plan.add_input_lifecycle(record).unwrap();
        let ledger = new_ledger();
        let bound = prepared(&ledger, &[])
            .with_input_transport_proposal(plan.namespace_config().pid.raw(), &entries)
            .unwrap()
            .bind_plan(&mut plan)
            .unwrap();
        bound
            .create_with(&plan, |image| {
                // Codec receiver fixture only; no production feature advertisement.
                let mut receiver = image.as_bytes().to_vec();
                receiver[24..32].copy_from_slice(
                    &(abi::version::EXO_ABI_FEATURE_BOOTINFO_TLV
                        | abi::version::EXO_ABI_FEATURE_DMA_POOL_GRANTS_V1)
                        .to_le_bytes(),
                );
                let boot = unsafe { libos_common::bootinfo::BootInfo::from_ptr(receiver.as_ptr()) }
                    .ok_or(libos_common::Error::InvalidArgument)?;
                assert_eq!(
                    boot.input_lifecycle_for_target(record.target_pid, record.target_namespace)?,
                    Some(record)
                );
                assert!(
                    boot.input_lifecycle_for_target(record.target_pid + 1, record.target_namespace)
                        .is_err()
                );
                Ok(())
            })
            .unwrap();
    }

    fn cap(res_id: u32, transfer: bool) -> Capability {
        let mut rights = libos_common::cap::Rights::R
            | libos_common::cap::Rights::W
            | libos_common::cap::Rights::M
            | libos_common::cap::Rights::D;
        if transfer {
            rights |= libos_common::cap::Rights::T;
        }
        Capability {
            res_id,
            rights: rights.bits(),
            mac: u64::from(res_id) + 1,
        }
    }

    fn image(caps: &[Capability], pid: Option<u32>) -> InitialImageBootInfoV1 {
        let mut bytes = vec![0u8; 32];
        bytes[0..4].copy_from_slice(&abi::version::EXO_ABI_MAGIC.to_le_bytes());
        bytes[4..6].copy_from_slice(&abi::version::EXO_ABI_MAJOR.to_le_bytes());
        bytes[6..8].copy_from_slice(&abi::version::EXO_ABI_MINOR.to_le_bytes());
        bytes[8..10].copy_from_slice(&32u16.to_le_bytes());
        bytes[10] = if cfg!(target_arch = "aarch64") {
            abi::version::EXO_ABI_ARCH_AARCH64
        } else {
            abi::version::EXO_ABI_ARCH_X86_64
        };
        bytes[11] = abi::version::EXO_ABI_ENDIAN_LE;
        bytes[12] = abi::version::EXO_ABI_PTR_WIDTH_64;
        bytes[13] = if cfg!(target_arch = "aarch64") {
            abi::version::EXO_ABI_CALLCONV_AAPCS64
        } else {
            abi::version::EXO_ABI_CALLCONV_SYSV64
        };
        bytes[14..16].copy_from_slice(&1u16.to_le_bytes());
        let features = abi::version::exo_abi_feature_word_for_arch(bytes[10]);
        bytes[24..32].copy_from_slice(&features.to_le_bytes());
        push_record(&mut bytes, BOOTREC_CAP_ARRAY, as_bytes_slice(caps));
        push_record(&mut bytes, abi::bootinfo::BOOTREC_END, &[]);
        let len = bytes.len() as u32;
        bytes[20..24].copy_from_slice(&len.to_le_bytes());
        match pid {
            Some(pid) => InitialImageBootInfoV1::reserved(bytes, pid).unwrap(),
            None => InitialImageBootInfoV1::dynamic(bytes).unwrap(),
        }
    }

    /// Bootstrap creation refuses an input without its reserved recipient, so
    /// the notify record must not turn NetworkOS's BootInfo into a dynamic one.
    fn network_notify_keeps_the_reserved_recipient(notify: Capability) {
        let network = libos_common::spawn_policy::NETWORKOS_PID;
        // NetworkOS carries every slot's channel pages, as in production.
        let caps: Vec<_> = (0..abi::net::NET_XCHAN_V1_SLOT_COUNT * 4)
            .map(|i| Capability {
                res_id: 0x200 + i as u32,
                rights: abi::syscall::UnmappedRamModeV1::SharedData.rights(),
                mac: 0x2000 + i as u64,
            })
            .collect();
        let channels = abi::net::BootNetSocketCapsV1::new(
            0,
            abi::net::NET_XCHAN_V1_SLOT_COUNT as u16,
            0,
            &caps,
        )
        .unwrap();
        let bytes = append_proposal_record(
            image(&caps, Some(network)).as_bytes(),
            abi::bootinfo::BOOTREC_NET_SOCKET_CAPS_V1,
            &channels.encode(),
        )
        .unwrap();
        let ledger = new_ledger();
        let prepared = PreparedBootInfoV1::new(
            InitialImageBootInfoV1::reserved(bytes, network).unwrap(),
            Some(BootInfoLiteTargetV1::network(network)),
            Some(Arc::clone(&ledger)),
        )
        .unwrap()
        .with_network_admission_notify(notify)
        .unwrap();
        assert_eq!(prepared.image.reserved_pid(), Some(network));
        // NetworkOS serves the doorbell; it is never deferred as its client.
        assert_eq!(prepared.native_socket_client(), Ok(false));
        assert!(
            prepared
                .image
                .as_bytes()
                .windows(2)
                .any(|w| w == abi::bootinfo::BOOTREC_NET_ADMISSION_NOTIFY_V1.to_le_bytes())
        );
        let mut plan = NamespaceProvisioningPlan::root();
        plan.select_bootstrap_reserved_target(network).unwrap();
        let bound = prepared.bind_plan(&mut plan).unwrap();
        assert!(
            plan.capabilities()
                .iter()
                .any(|grant| grant.capability == notify && grant.domain == CapabilityDomain::PID)
        );
        let created = bound.create_with(&plan, |image| Ok(image.reserved_pid()));
        assert_eq!(created, Ok(Some(network)));
    }

    fn prepared(ledger: &DeliveryLedger, caps: &[Capability]) -> PreparedBootInfoV1 {
        PreparedBootInfoV1::new(
            image(caps, Some(2)),
            Some(BootInfoLiteTargetV1::display(2)),
            Some(Arc::clone(ledger)),
        )
        .unwrap()
    }

    fn plan() -> NamespaceProvisioningPlan {
        let mut plan = NamespaceProvisioningPlan::root();
        plan.select_bootstrap_reserved_target(2).unwrap();
        plan
    }

    #[test]
    fn retained_controller_plan_projects_both_binding_identities_without_generic_or_root_grants() {
        // Modeled Kernel replies feed the actual controller/plan/projection
        // code. This codec fixture issues no activation or holder authority.
        let (mut plan, transports) = crate::iommu_bootstrap::modeled_input_transport_for_test();
        let expected: Vec<_> = plan
            .iommu_bindings()
            .iter()
            .map(|grant| {
                (
                    grant.binding,
                    grant.endpoint,
                    grant.hardware_domain,
                    grant.binding_generation,
                    grant.purpose,
                )
            })
            .collect();
        let ledger = new_ledger();
        let bound = prepared(&ledger, &[])
            .with_input_transport_proposal(plan.namespace_config().pid.raw(), &transports)
            .unwrap()
            .bind_plan(&mut plan)
            .unwrap();
        bound
            .create_with(&plan, |image| {
                assert!(projection_caps(image.as_bytes())?.is_empty());
                let view = projection_bindings(image.as_bytes())?.unwrap();
                assert_eq!(
                    view.header.target_pid,
                    libos_common::spawn_policy::DISPLAYOS_PID
                );
                assert_eq!(
                    view.header.grantor_pid,
                    libos_common::spawn_policy::ORCHESTRATOROS_PID
                );
                assert_eq!(view.header.target_namespace, abi::namespace::NAMESPACE_ROOT);
                let actual: Vec<_> = view
                    .iter()
                    .map(|entry| {
                        (
                            entry.binding,
                            entry.endpoint,
                            entry.hardware_domain,
                            entry.binding_generation,
                            entry.purpose,
                        )
                    })
                    .collect();
                assert_eq!(actual, expected);
                assert_eq!(actual.len(), 2);
                assert!(actual.iter().all(|entry| entry.0.res_id != 0xf000_0001));
                Ok(())
            })
            .unwrap();
        assert!(plan.capabilities().is_empty());
        assert!(plan.optional_capabilities().is_empty());
    }

    #[test]
    fn input_proposals_keep_the_display_export_request_through_creation() {
        // Display is created with its artifact export and the input bindings
        // together: a proposal neither refuses an attached export nor drops it.
        let (mut plan, transports) = crate::iommu_bootstrap::modeled_input_transport_for_test();
        let export = libos_common::artifact_stream::display_initial_image_export_request_v1();
        let ledger = new_ledger();
        let exporting = InitialImageBootInfoV1::reserved_with_initial_export(
            image(&[], Some(2)).as_bytes().to_vec(),
            2,
            export,
        )
        .unwrap();
        let prepared = PreparedBootInfoV1::new(
            exporting,
            Some(BootInfoLiteTargetV1::display(2)),
            Some(Arc::clone(&ledger)),
        )
        .unwrap();
        let with_transport = prepared
            .with_input_transport_proposal(plan.namespace_config().pid.raw(), &transports)
            .unwrap();
        assert_eq!(with_transport.image.initial_export(), Some(&export));
        let bound = with_transport.bind_plan(&mut plan).unwrap();
        bound
            .create_with(&plan, |image| {
                assert_eq!(image.initial_export(), Some(&export));
                assert_eq!(
                    projection_bindings(image.as_bytes())?
                        .unwrap()
                        .iter()
                        .count(),
                    2
                );
                assert!(projection_transports(image.as_bytes())?.is_some());
                Ok(())
            })
            .unwrap();
        // An image without an export still gets none from a proposal.
        let plain = prepared_plain_transport(&transports);
        assert_eq!(plain.image.initial_export(), None);
    }

    fn prepared_plain_transport(
        transports: &[abi::iommu_bootinfo::InputTransportEntryV2; 2],
    ) -> PreparedBootInfoV1 {
        let (plan, _) = crate::iommu_bootstrap::modeled_input_transport_for_test();
        prepared(&new_ledger(), &[])
            .with_input_transport_proposal(plan.namespace_config().pid.raw(), transports)
            .unwrap()
    }

    #[test]
    fn exact_projection_tokens_are_required_before_creation_and_keep_rights() {
        let ledger = new_ledger();
        let caps = [cap(0x200, true), cap(0x300, false)];
        let mut plan = plan();
        let bound = prepared(&ledger, &caps).bind_plan(&mut plan).unwrap();
        assert_eq!(
            plan.capabilities()
                .iter()
                .map(|g| g.capability)
                .collect::<Vec<_>>(),
            caps
        );
        assert!(plan.capabilities().iter().all(|g| g.rollback_posture
            == libos_common::namespace_plan::CapabilityRollbackPosture::RetainShared));
        bound
            .create_with(&plan, |input| {
                assert!(!is_available(&ledger));
                assert_eq!(projection_caps(input.as_bytes()).unwrap(), caps);
                Ok(())
            })
            .unwrap();
        assert!(!is_available(&ledger));
    }

    #[test]
    fn partial_creation_failure_or_unknown_never_reissues_a_prepared_projection() {
        let caps = [cap(0x200, true), cap(0x201, true), cap(0x300, false)];
        // The callback is the actual creation-effect seam. Kernel transfer /
        // abort internals remain separately verified; no host token is proof.
        for fail_after in 0..=caps.len() {
            let ledger = new_ledger();
            let mut plan = plan();
            let first = prepared(&ledger, &caps).bind_plan(&mut plan).unwrap();
            let already_prepared = prepared(&ledger, &caps).bind_plan(&mut plan).unwrap();
            let effects = Cell::new(0);
            assert_eq!(
                first.create_with(&plan, |_| {
                    for _ in 0..fail_after {
                        effects.set(effects.get() + 1);
                    }
                    Err::<(), _>(libos_common::Error::IOError)
                }),
                Err(libos_common::Error::IOError)
            );
            assert!(!is_available(&ledger));
            assert_eq!(
                already_prepared.create_with(&plan, |_| {
                    effects.set(99);
                    Ok(())
                }),
                Err(libos_common::Error::PermissionDenied)
            );
            assert_eq!(effects.get(), fail_after);
        }
    }

    #[test]
    fn unwind_after_creation_starts_keeps_target_consumed_and_other_target_available() {
        let ledger = new_ledger();
        let other = new_ledger();
        let mut plan = plan();
        let bound = prepared(&ledger, &[cap(0x200, true)])
            .bind_plan(&mut plan)
            .unwrap();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            bound.create_with(&plan, |_| -> libos_common::Result<()> {
                panic!("injected creation unwind")
            })
        }));
        assert!(result.is_err());
        assert!(!is_available(&ledger));
        assert!(is_available(&other));
    }

    #[test]
    fn plan_drift_wrong_target_and_nondelegable_tokens_stop_before_effect() {
        let ledger = new_ledger();
        let mut wrong = NamespaceProvisioningPlan::root();
        wrong.select_bootstrap_reserved_target(3).unwrap();
        assert!(
            prepared(&ledger, &[cap(0x200, true)])
                .bind_plan(&mut wrong)
                .is_err()
        );
        let mut plan = plan();
        let bound = prepared(&ledger, &[cap(0x200, true)])
            .bind_plan(&mut plan)
            .unwrap();
        plan.add_capability_for_domain(CapabilityDomain::GENERIC, cap(0x301, false))
            .unwrap();
        assert_eq!(
            bound.create_with(&plan, |_| panic!("changed plan entered creation")),
            Err::<(), _>(libos_common::Error::PermissionDenied)
        );
        assert!(is_available(&ledger));
        let mut read_only = cap(0x400, false);
        read_only.rights = libos_common::cap::Rights::R.bits();
        assert!(
            prepared(&ledger, &[read_only])
                .bind_plan(&mut plan)
                .is_err()
        );
        assert!(is_available(&ledger));
    }

    #[test]
    fn dawn_browser_network_slot_cannot_select_the_cli_or_a_service_slot() {
        let caps = core::array::from_fn(|i| Capability {
            res_id: 0x300 + i as u32,
            rights: abi::syscall::UnmappedRamModeV1::SharedData.rights(),
            mac: 0x4000 + i as u64,
        });
        let make = || PreparedBootInfoV1::new(image(&[], None), None, None).unwrap();
        let proposal = make()
            .with_user_net_socket_caps(abi::net::NET_XCHAN_V1_SLOT_DAWN_BROWSER, caps)
            .unwrap();
        let boot = unsafe { BootInfo::from_ptr(proposal.image.as_bytes().as_ptr()).unwrap() };
        let channels = unsafe { boot.net_socket_channels() }.unwrap().unwrap();
        let stored = unsafe { boot.cap_array() };
        assert_eq!(
            channels.slot_caps(stored, abi::net::NET_XCHAN_V1_SLOT_DAWN_BROWSER),
            Some(caps)
        );
        assert!(
            channels
                .slot_caps(stored, abi::net::NET_XCHAN_V1_SLOT_USER_APP)
                .is_none()
        );
        for slot in [
            abi::net::NET_XCHAN_V1_SLOT_NETWORK,
            abi::net::NET_XCHAN_V1_SLOT_DIAGNOSTICS,
            usize::MAX,
        ] {
            assert!(make().with_user_net_socket_caps(slot, caps).is_err());
        }
    }

    #[test]
    fn dynamic_app_slot_binds_exact_tokens_and_domain_and_rejects_relabeling() {
        let caps = core::array::from_fn(|i| Capability {
            res_id: 0x100 + i as u32,
            rights: abi::syscall::UnmappedRamModeV1::SharedData.rights(),
            mac: 0x1000 + i as u64,
        });
        let make = || {
            PreparedBootInfoV1::new(image(&[], None), None, None)
                .unwrap()
                .with_user_net_socket_caps(abi::net::NET_XCHAN_V1_SLOT_USER_APP, caps)
                .unwrap()
        };
        let proposal = make();
        let boot = unsafe { BootInfo::from_ptr(proposal.image.as_bytes().as_ptr()).unwrap() };
        assert!(boot.is_valid_tlv());
        let channels = unsafe { boot.net_socket_channels() }.unwrap().unwrap();
        assert_eq!((channels.first_slot, channels.slot_count), (1, 1));
        assert_eq!(
            channels.slot_caps(unsafe { boot.cap_array() }, 1),
            Some(caps)
        );
        assert!(channels.slot_caps(unsafe { boot.cap_array() }, 0).is_none());
        // A dynamic socket client without the NetworkOS admission doorbell
        // could not wake NetworkOS before its request doorbell exists.
        assert!(
            make()
                .bind_plan(&mut NamespaceProvisioningPlan::root())
                .is_err()
        );
        let admission = Capability {
            res_id: (abi::capability::EVENT_TX_RESOURCE_TYPE_V1 as u32) << 28 | 0x31,
            rights: 0xF,
            mac: 0x77,
        };
        let mut plan = NamespaceProvisioningPlan::root();
        proposal
            .with_network_admission(admission)
            .unwrap()
            .bind_plan(&mut plan)
            .unwrap()
            .create_with(&plan, |_| Ok(()))
            .unwrap();
        assert_eq!(plan.capabilities().len(), 5);
        assert_eq!(
            plan.capabilities()
                .iter()
                .filter(|grant| grant.domain == CapabilityDomain::NET)
                .count(),
            4
        );
        assert!(plan.capabilities().iter().any(|grant| {
            grant.capability == admission && grant.domain == CapabilityDomain::PID
        }));
        assert!(
            make()
                .with_network_admission(admission)
                .unwrap()
                .with_network_admission(admission)
                .is_err()
        );
        let not_eventtx = Capability {
            res_id: 0x31,
            ..admission
        };
        assert!(make().with_network_admission(not_eventtx).is_err());
        assert!(
            PreparedBootInfoV1::new(image(&[], None), None, None)
                .unwrap()
                .with_network_admission(admission)
                .is_err(),
            "only a socket client receives the admission doorbell"
        );
        assert!(
            make().with_network_admission_notify(admission).is_err(),
            "only NetworkOS receives the Root's admission notify"
        );
        network_notify_keeps_the_reserved_recipient(admission);
        assert!(
            make()
                .with_user_net_socket_caps(abi::net::NET_XCHAN_V1_SLOT_USER_APP, caps)
                .is_err()
        );
        let ledger = new_ledger();
        assert!(
            prepared(&ledger, &[])
                .with_user_net_socket_caps(abi::net::NET_XCHAN_V1_SLOT_USER_APP, caps)
                .is_err()
        );
        let mut wrong = NamespaceProvisioningPlan::root();
        wrong
            .add_capability_for_domain(CapabilityDomain::GENERIC, caps[0])
            .unwrap();
        assert!(
            make()
                .with_network_admission(admission)
                .unwrap()
                .bind_plan(&mut wrong)
                .is_err()
        );
        let mut changed = caps;
        changed[1].mac ^= 1;
        assert!(projection_network_socket_caps(make().image.as_bytes(), &changed).is_err());
        for index in 0..3 {
            let mut invalid = caps;
            match index {
                0 => invalid[1] = invalid[0],
                1 => invalid[1].rights |= libos_common::cap::Rights::T.bits(),
                _ => invalid[1].mac = 0,
            }
            assert!(
                PreparedBootInfoV1::new(image(&[], None), None, None)
                    .unwrap()
                    .with_user_net_socket_caps(abi::net::NET_XCHAN_V1_SLOT_USER_APP, invalid)
                    .is_err()
            );
        }
    }

    #[test]
    fn dynamic_minimal_cannot_smuggle_native_capabilities() {
        assert!(PreparedBootInfoV1::new(image(&[cap(0x200, true)], None), None, None).is_err());
        let mut plan = NamespaceProvisioningPlan::root();
        let prepared = PreparedBootInfoV1::new(image(&[], None), None, None).unwrap();
        prepared
            .bind_plan(&mut plan)
            .unwrap()
            .create_with(&plan, |_| Ok(()))
            .unwrap();
    }
}
