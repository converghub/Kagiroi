fn find_mmio_block_transport(
    mmio_caps: &[Capability],
) -> Result<Option<ModernMmioTransport>, VirtioBlockInitFailureV1> {
    // Serialize discovery and reject before mapping while an exact failed
    // unmap remains quarantined.
    let mut discovery_quarantine = VIRTIO_MMIO_DISCOVERY_QUARANTINE.lock();
    if discovery_quarantine.is_some() {
        return Err(VirtioBlockInitFailureV1::MmioDiscoveryUnmapFailed);
    }
    if mmio_caps.is_empty() {
        return Ok(None);
    }
    let mut caps: Vec<(u32, Capability)> = mmio_caps
        .iter()
        .copied()
        .filter_map(|cap| {
            let res = ResId(cap.res_id);
            if res.ty() == 0x3 {
                Some((res.payload(), cap))
            } else {
                None
            }
        })
        .collect();
    if caps.is_empty() {
        return Ok(None);
    }
    caps.sort_by_key(|(pfn, _)| *pfn);

    let mut candidates: Vec<usize> = Vec::new();
    if cfg!(target_arch = "aarch64") {
        if let Some(idx) = caps
            .iter()
            .position(|(pfn, _)| *pfn == AARCH64_VIRTIO_MMIO_BASE_PFN)
        {
            candidates.push(idx);
        }
    }
    if candidates.is_empty() {
        candidates.extend(0..caps.len());
    } else {
        for idx in 0..caps.len() {
            if idx != candidates[0] {
                candidates.push(idx);
            }
        }
    }

    let mut attempt_idx = 0usize;
    for start_idx in candidates {
        let mut run_len = 1usize;
        for idx in (start_idx + 1)..caps.len() {
            if caps[idx - 1].0.checked_add(1) != Some(caps[idx].0) {
                break;
            }
            run_len = run_len.saturating_add(1);
            if run_len >= VIRTIO_MMIO_MAX_PAGES {
                break;
            }
        }
        run_len = run_len.min(VIRTIO_MMIO_MAX_PAGES);

        let mut mapped_caps: Vec<Capability> = Vec::with_capacity(run_len);
        let mut expected_pfn = caps[start_idx].0;
        for (pfn, cap) in caps[start_idx..].iter().copied() {
            if pfn != expected_pfn {
                break;
            }
            let Some(rights) = Rights::from_bits(cap.rights) else {
                break;
            };
            if !rights.contains(Rights::R | Rights::W | Rights::M) {
                break;
            }
            mapped_caps.push(cap);
            if mapped_caps.len() >= run_len {
                break;
            }
            let Some(next_pfn) = expected_pfn.checked_add(1) else {
                break;
            };
            expected_pfn = next_pfn;
        }

        if mapped_caps.is_empty() {
            continue;
        }
        let base_uva = VIRTIO_MMIO_UVA_BASE + attempt_idx.saturating_mul(VIRTIO_MMIO_UVA_STRIDE);
        attempt_idx = attempt_idx.saturating_add(1);
        let rc = crate::syscall::sys_exo_map_caps(
            mapped_caps.as_ptr() as usize,
            mapped_caps.len(),
            base_uva,
            Perm::R | Perm::W | Perm::UC,
        );
        if rc != 0 {
            crate::serial_println!(
                "[VIRTIO] map_caps(mmio range) failed rc={} pages={}",
                rc,
                mapped_caps.len()
            );
            continue;
        }

        let mapped_len = mapped_caps.len().saturating_mul(4096);
        let total_slots = mapped_caps.len().saturating_mul(VIRTIO_MMIO_SLOTS_PER_PAGE);
        let mut discovery_failure = None;
        for slot in 0..total_slots {
            let regs = (base_uva + slot * VIRTIO_MMIO_STRIDE) as *mut VirtioMmioRegs;
            let magic = unsafe { core::ptr::read_volatile(&(*regs).magic_value) };
            if magic != VIRTIO_MMIO_MAGIC {
                continue;
            }
            let version = unsafe { core::ptr::read_volatile(&(*regs).version) };
            if version != VIRTIO_MMIO_VERSION_MODERN {
                continue;
            }
            let device_id = unsafe { core::ptr::read_volatile(&(*regs).device_id) };
            if device_id != VIRTIO_MMIO_DEVICE_ID_BLOCK {
                continue;
            }
            let page_idx = (slot * VIRTIO_MMIO_STRIDE) / 4096;
            let Some(cap) = mapped_caps.get(page_idx).copied() else {
                discovery_failure =
                    Some(VirtioBlockInitFailureV1::MmioDiscoveryPageOutOfRange);
                break;
            };
            match ModernMmioTransport::try_new_mapped(regs, cap, base_uva, mapped_len) {
                Ok(mmio) => return Ok(Some(mmio)),
                Err(_) => {}
            }
        }
        if sys_munmap(base_uva, mapped_len).is_err() {
            *discovery_quarantine = Some(VirtioQueueMappingV1 {
                uva: base_uva,
                len: mapped_len,
            });
            return Err(VirtioBlockInitFailureV1::MmioDiscoveryUnmapFailed);
        }
        if let Some(error) = discovery_failure {
            return Err(error);
        }
    }

    Ok(None)
}

fn scan_mmio_caps_for_device(mmio_caps: &[Capability], target_device_id: u32) -> bool {
    // Presence probing must not create a second mapping while a prior exact
    // unmap is unresolved. Hold the ledger lock across discovery to serialize
    // the mutation window with block-device discovery.
    let mut discovery_quarantine = VIRTIO_MMIO_DISCOVERY_QUARANTINE.lock();
    if discovery_quarantine.is_some() {
        return false;
    }
    if mmio_caps.is_empty() {
        return false;
    }
    let mut caps: Vec<(u32, Capability)> = mmio_caps
        .iter()
        .copied()
        .filter_map(|cap| {
            let res = ResId(cap.res_id);
            if res.ty() == 0x3 {
                Some((res.payload(), cap))
            } else {
                None
            }
        })
        .collect();
    if caps.is_empty() {
        return false;
    }
    caps.sort_by_key(|(pfn, _)| *pfn);

    let mut candidates: Vec<usize> = Vec::new();
    if cfg!(target_arch = "aarch64") {
        if let Some(idx) = caps
            .iter()
            .position(|(pfn, _)| *pfn == AARCH64_VIRTIO_MMIO_BASE_PFN)
        {
            candidates.push(idx);
        }
    }
    if candidates.is_empty() {
        candidates.extend(0..caps.len());
    } else {
        for idx in 0..caps.len() {
            if idx != candidates[0] {
                candidates.push(idx);
            }
        }
    }

    let mut attempt_idx = 0usize;
    for start_idx in candidates {
        let mut run_len = 1usize;
        for idx in (start_idx + 1)..caps.len() {
            if caps[idx - 1].0.checked_add(1) != Some(caps[idx].0) {
                break;
            }
            run_len = run_len.saturating_add(1);
            if run_len >= VIRTIO_MMIO_MAX_PAGES {
                break;
            }
        }
        run_len = run_len.min(VIRTIO_MMIO_MAX_PAGES);

        let mut mapped_caps: Vec<Capability> = Vec::with_capacity(run_len);
        let mut expected_pfn = caps[start_idx].0;
        for (pfn, cap) in caps[start_idx..].iter().copied() {
            if pfn != expected_pfn {
                break;
            }
            let Some(rights) = Rights::from_bits(cap.rights) else {
                break;
            };
            if !rights.contains(Rights::R | Rights::W | Rights::M) {
                break;
            }
            mapped_caps.push(cap);
            if mapped_caps.len() >= run_len {
                break;
            }
            let Some(next_pfn) = expected_pfn.checked_add(1) else {
                break;
            };
            expected_pfn = next_pfn;
        }

        if mapped_caps.is_empty() {
            continue;
        }
        let base_uva =
            VIRTIO_MMIO_PROBE_UVA_BASE + attempt_idx.saturating_mul(VIRTIO_MMIO_UVA_STRIDE);
        attempt_idx = attempt_idx.saturating_add(1);
        let rc = crate::syscall::sys_exo_map_caps(
            mapped_caps.as_ptr() as usize,
            mapped_caps.len(),
            base_uva,
            Perm::R | Perm::W | Perm::UC,
        );
        if rc != 0 {
            continue;
        }

        let total_slots = mapped_caps.len().saturating_mul(VIRTIO_MMIO_SLOTS_PER_PAGE);
        let mut found = false;
        for slot in 0..total_slots {
            let regs = (base_uva + slot * VIRTIO_MMIO_STRIDE) as *mut VirtioMmioRegs;
            let magic = unsafe { core::ptr::read_volatile(&(*regs).magic_value) };
            if magic != VIRTIO_MMIO_MAGIC {
                continue;
            }
            let version = unsafe { core::ptr::read_volatile(&(*regs).version) };
            if version != VIRTIO_MMIO_VERSION_MODERN {
                continue;
            }
            let device_id = unsafe { core::ptr::read_volatile(&(*regs).device_id) };
            if device_id == target_device_id {
                found = true;
                break;
            }
        }
        let mapped_len = mapped_caps.len().saturating_mul(4096);
        if sys_munmap(base_uva, mapped_len).is_err() {
            *discovery_quarantine = Some(VirtioQueueMappingV1 {
                uva: base_uva,
                len: mapped_len,
            });
            return false;
        }
        if found {
            return true;
        }
    }

    false
}

struct VirtioBlockInitAdmissionV1 {
    active: bool,
}

impl VirtioBlockInitAdmissionV1 {
    fn try_acquire() -> Option<Self> {
        DEVICE_INIT_IN_PROGRESS
            .compare_exchange(false, true, AtomicOrdering::AcqRel, AtomicOrdering::Acquire)
            .ok()
            .map(|_| Self { active: true })
    }

    fn quarantine_constructor_failure(mut self) {
        // Constructor cleanup failure leaves its exact mapping in a typed
        // quarantine. Keep admission closed so no later candidate can overlap
        // that custody before reboot/recovery replaces this process.
        self.active = false;
    }
}

impl Drop for VirtioBlockInitAdmissionV1 {
    fn drop(&mut self) {
        if self.active {
            DEVICE_INIT_IN_PROGRESS.store(false, AtomicOrdering::Release);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum VirtioBlockInitPhaseV1 {
    Created,
    StatusStarted,
    MappingInstalled,
    DmaRegistered,
    QueueReadyAttempted,
    QueueReadyConfirmed,
    Committed,
    RollbackClaimed,
    RollbackQuarantined,
    RolledBack,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VirtioBlockInitFailureV1 {
    InvalidTransition {
        expected: VirtioBlockInitPhaseV1,
        actual: VirtioBlockInitPhaseV1,
    },
    RuntimeAlreadyPublished,
    RollbackQuarantineOccupied,
    TransportOwnershipMissing,
    DeviceResetFailed,
    InterruptConfigurationFailed,
    FeatureNegotiationRejected,
    BootInfoUnavailable,
    DmaLeaseUnavailable,
    DmaAuthorityUnavailable,
    DmaShapeMismatch,
    DmaCapabilityInvalid,
    MmioDiscoveryPageOutOfRange,
    MmioDiscoveryUnmapFailed,
    QueueMappingFailed,
    QueueUnavailable,
    QueueLayoutInvalid,
    DmaRegistrationFailed,
    QueueProgrammingFailed,
    QueueReadyFailed,
    DriverOkRejected,
    CommitOwnershipIncomplete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VirtioBlockRollbackStepV1 {
    CloseQueue,
    CloseInterruptConfiguration,
    ResetDevice,
    UnregisterDma,
    UnmapQueue,
    CloseTransportMappings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VirtioBlockInitErrorV1 {
    Initialization(VirtioBlockInitFailureV1),
    RollbackFailed {
        step: VirtioBlockRollbackStepV1,
        original: VirtioBlockInitFailureV1,
    },
}

fn resolve_virtio_block_init_abort_v1(
    original: VirtioBlockInitFailureV1,
    rollback: Result<bool, VirtioBlockRollbackStepV1>,
) -> VirtioBlockInitErrorV1 {
    match rollback {
        Ok(_) => VirtioBlockInitErrorV1::Initialization(original),
        Err(step) => VirtioBlockInitErrorV1::RollbackFailed { step, original },
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct VirtioBlockRollbackPlanV1 {
    close_queue: bool,
    close_interrupt_configuration: bool,
    reset_device: bool,
    unregister_dma: bool,
    unmap_queue: bool,
    close_transport_mappings: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct VirtioBlockInitStateV1 {
    phase: VirtioBlockInitPhaseV1,
}

impl VirtioBlockInitStateV1 {
    const fn new() -> Self {
        Self {
            phase: VirtioBlockInitPhaseV1::Created,
        }
    }

    fn transition(
        &mut self,
        expected: VirtioBlockInitPhaseV1,
        next: VirtioBlockInitPhaseV1,
    ) -> Result<(), VirtioBlockInitFailureV1> {
        if self.phase != expected {
            return Err(VirtioBlockInitFailureV1::InvalidTransition {
                expected,
                actual: self.phase,
            });
        }
        self.phase = next;
        Ok(())
    }

    fn begin_status(&mut self) -> Result<(), VirtioBlockInitFailureV1> {
        self.transition(
            VirtioBlockInitPhaseV1::Created,
            VirtioBlockInitPhaseV1::StatusStarted,
        )
    }

    fn mapping_installed(&mut self) -> Result<(), VirtioBlockInitFailureV1> {
        self.transition(
            VirtioBlockInitPhaseV1::StatusStarted,
            VirtioBlockInitPhaseV1::MappingInstalled,
        )
    }

    fn dma_registered(&mut self) -> Result<(), VirtioBlockInitFailureV1> {
        self.transition(
            VirtioBlockInitPhaseV1::MappingInstalled,
            VirtioBlockInitPhaseV1::DmaRegistered,
        )
    }

    fn queue_ready_attempted(&mut self) -> Result<(), VirtioBlockInitFailureV1> {
        self.transition(
            VirtioBlockInitPhaseV1::DmaRegistered,
            VirtioBlockInitPhaseV1::QueueReadyAttempted,
        )
    }

    fn queue_ready_confirmed(&mut self) -> Result<(), VirtioBlockInitFailureV1> {
        self.transition(
            VirtioBlockInitPhaseV1::QueueReadyAttempted,
            VirtioBlockInitPhaseV1::QueueReadyConfirmed,
        )
    }

    fn commit(&mut self) -> Result<(), VirtioBlockInitFailureV1> {
        self.transition(
            VirtioBlockInitPhaseV1::QueueReadyConfirmed,
            VirtioBlockInitPhaseV1::Committed,
        )
    }

    fn ensure_commit_ready(&self) -> Result<(), VirtioBlockInitFailureV1> {
        if self.phase == VirtioBlockInitPhaseV1::QueueReadyConfirmed {
            Ok(())
        } else {
            Err(VirtioBlockInitFailureV1::InvalidTransition {
                expected: VirtioBlockInitPhaseV1::QueueReadyConfirmed,
                actual: self.phase,
            })
        }
    }

    fn rollback_plan_once(&mut self) -> Option<VirtioBlockRollbackPlanV1> {
        let phase = self.phase;
        if matches!(
            phase,
            VirtioBlockInitPhaseV1::Committed
                | VirtioBlockInitPhaseV1::RollbackClaimed
                | VirtioBlockInitPhaseV1::RollbackQuarantined
                | VirtioBlockInitPhaseV1::RolledBack
        ) {
            return None;
        }
        self.phase = VirtioBlockInitPhaseV1::RollbackClaimed;
        Some(VirtioBlockRollbackPlanV1 {
            close_queue: phase >= VirtioBlockInitPhaseV1::QueueReadyAttempted,
            close_interrupt_configuration: true,
            reset_device: true,
            unregister_dma: phase >= VirtioBlockInitPhaseV1::DmaRegistered,
            unmap_queue: phase >= VirtioBlockInitPhaseV1::MappingInstalled,
            close_transport_mappings: true,
        })
    }

    fn finish_rollback(&mut self) {
        debug_assert_eq!(self.phase, VirtioBlockInitPhaseV1::RollbackClaimed);
        self.phase = VirtioBlockInitPhaseV1::RolledBack;
    }

    fn quarantine_rollback(&mut self) {
        debug_assert_eq!(self.phase, VirtioBlockInitPhaseV1::RollbackClaimed);
        self.phase = VirtioBlockInitPhaseV1::RollbackQuarantined;
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct VirtioBlockRollbackReceiptV1 {
    queue_quiesced: bool,
    interrupt_configuration_closed: bool,
    device_reset_confirmed: bool,
    dma_unregistered: bool,
    queue_unmapped: bool,
    transport_mappings_closed: bool,
}

fn first_incomplete_rollback_step_v1(
    receipt: VirtioBlockRollbackReceiptV1,
) -> Option<VirtioBlockRollbackStepV1> {
    if !receipt.queue_quiesced {
        Some(VirtioBlockRollbackStepV1::CloseQueue)
    } else if !receipt.interrupt_configuration_closed {
        Some(VirtioBlockRollbackStepV1::CloseInterruptConfiguration)
    } else if !receipt.device_reset_confirmed {
        Some(VirtioBlockRollbackStepV1::ResetDevice)
    } else if !receipt.dma_unregistered {
        Some(VirtioBlockRollbackStepV1::UnregisterDma)
    } else if !receipt.queue_unmapped {
        Some(VirtioBlockRollbackStepV1::UnmapQueue)
    } else if !receipt.transport_mappings_closed {
        Some(VirtioBlockRollbackStepV1::CloseTransportMappings)
    } else {
        None
    }
}

#[derive(Clone, Copy)]
struct VirtioQueueMappingV1 {
    uva: usize,
    len: usize,
}

struct PendingQueueResources {
    base_pfn: u32,
    queue_len: u16,
    desc_uva: usize,
    avail_uva: usize,
    used_uva: usize,
    desc_phys: u64,
    avail_phys: u64,
    used_phys: u64,
    dma_cap: Capability,
    scratch_uva: usize,
    scratch_phys: u64,
    scratch_len: usize,
}

struct VirtioBlockInitAttemptV1 {
    admission: Option<VirtioBlockInitAdmissionV1>,
    state: VirtioBlockInitStateV1,
    transport: Option<TransportImpl>,
    mapping: Option<VirtioQueueMappingV1>,
    dma_manager: Option<DmaManager>,
    dma_region_id: Option<u32>,
    rollback_receipt: VirtioBlockRollbackReceiptV1,
}

unsafe impl Send for VirtioBlockInitAttemptV1 {}

impl VirtioBlockInitAttemptV1 {
    fn new(transport: TransportImpl, admission: VirtioBlockInitAdmissionV1) -> Self {
        Self {
            admission: Some(admission),
            state: VirtioBlockInitStateV1::new(),
            transport: Some(transport),
            mapping: None,
            dma_manager: None,
            dma_region_id: None,
            rollback_receipt: VirtioBlockRollbackReceiptV1::default(),
        }
    }

    fn transport_mut(&mut self) -> Result<&mut TransportImpl, VirtioBlockInitFailureV1> {
        self.transport
            .as_mut()
            .ok_or(VirtioBlockInitFailureV1::TransportOwnershipMissing)
    }

    fn transport(&self) -> Result<&TransportImpl, VirtioBlockInitFailureV1> {
        self.transport
            .as_ref()
            .ok_or(VirtioBlockInitFailureV1::TransportOwnershipMissing)
    }

    fn record_mapping(
        &mut self,
        mapping: VirtioQueueMappingV1,
    ) -> Result<(), VirtioBlockInitFailureV1> {
        self.mapping = Some(mapping);
        self.state.mapping_installed()
    }

    fn record_dma_registration(
        &mut self,
        manager: DmaManager,
        region_id: u32,
    ) -> Result<(), VirtioBlockInitFailureV1> {
        self.dma_manager = Some(manager);
        self.dma_region_id = Some(region_id);
        self.state.dma_registered()
    }

    fn mark_queue_ready_attempted(&mut self) -> Result<(), VirtioBlockInitFailureV1> {
        self.state.queue_ready_attempted()
    }

    fn confirm_queue_ready(&mut self) -> Result<(), VirtioBlockInitFailureV1> {
        self.state.queue_ready_confirmed()
    }

    fn commit_runtime(
        &mut self,
        pending: PendingQueueResources,
        caps: &[Capability],
    ) -> Result<(), VirtioBlockInitFailureV1> {
        self.state.ensure_commit_ready()?;
        let mapping = self
            .mapping
            .ok_or(VirtioBlockInitFailureV1::CommitOwnershipIncomplete)?;
        let dma_region_id = self
            .dma_region_id
            .ok_or(VirtioBlockInitFailureV1::CommitOwnershipIncomplete)?;
        if self.transport.is_none() || self.dma_manager.is_none() {
            return Err(VirtioBlockInitFailureV1::CommitOwnershipIncomplete);
        }

        let mut runtime_state = VIRTIO_STATE.lock();
        if runtime_state.is_some() {
            return Err(VirtioBlockInitFailureV1::RuntimeAlreadyPublished);
        }

        let transport = self
            .transport
            .take()
            .ok_or(VirtioBlockInitFailureV1::CommitOwnershipIncomplete)?;
        let dma_manager = match self.dma_manager.take() {
            Some(manager) => manager,
            None => {
                self.transport = Some(transport);
                return Err(VirtioBlockInitFailureV1::CommitOwnershipIncomplete);
            }
        };
        if let Err(error) = self.state.commit() {
            self.transport = Some(transport);
            self.dma_manager = Some(dma_manager);
            return Err(error);
        }

        let queue_len = pending.queue_len;
        let queue = QueueResources {
            base_pfn: pending.base_pfn,
            queue_len,
            desc_uva: pending.desc_uva,
            avail_uva: pending.avail_uva,
            used_uva: pending.used_uva,
            desc_phys: pending.desc_phys,
            avail_phys: pending.avail_phys,
            used_phys: pending.used_phys,
            dma_cap: Some(pending.dma_cap),
            _dma_manager: dma_manager,
            _dma_region_id: dma_region_id,
            _mapped_uva: mapping.uva,
            _mapped_len: mapping.len,
            scratch_uva: pending.scratch_uva,
            scratch_phys: pending.scratch_phys,
            scratch_len: pending.scratch_len,
        };
        *runtime_state = Some(VirtioRuntime {
            transport,
            queue,
            state: QueueState::new(queue_len),
            caps_ptr: caps.as_ptr(),
            caps_len: caps.len(),
            current: None,
            poll_pending: false,
        });
        DEVICE_INIT.store(true, AtomicOrdering::Release);
        BLOCK_DEVICE_PRESENT.store(true, AtomicOrdering::Release);
        Ok(())
    }

    fn quarantine_after_rollback_failure(&mut self) {
        self.state.quarantine_rollback();
        let quarantined = Self {
            admission: self.admission.take(),
            state: self.state,
            transport: self.transport.take(),
            mapping: self.mapping.take(),
            dma_manager: self.dma_manager.take(),
            dma_region_id: self.dma_region_id.take(),
            rollback_receipt: self.rollback_receipt,
        };
        let mut slot = VIRTIO_INIT_QUARANTINE.lock();
        assert!(
            slot.is_none(),
            "virtio block rollback quarantine admission invariant violated"
        );
        *slot = Some(quarantined);
    }

    fn rollback_once(&mut self) -> Result<bool, VirtioBlockRollbackStepV1> {
        let Some(plan) = self.state.rollback_plan_once() else {
            return Ok(false);
        };
        let dma_cleanup_required =
            plan.unregister_dma || self.dma_manager.is_some() || self.dma_region_id.is_some();

        self.rollback_receipt.queue_quiesced |= !plan.close_queue;
        self.rollback_receipt.interrupt_configuration_closed |=
            !plan.close_interrupt_configuration;
        self.rollback_receipt.device_reset_confirmed |= !plan.reset_device;
        self.rollback_receipt.dma_unregistered |= !dma_cleanup_required;
        self.rollback_receipt.queue_unmapped |= !plan.unmap_queue && self.mapping.is_none();
        self.rollback_receipt.transport_mappings_closed |= !plan.close_transport_mappings;

        if plan.close_queue {
            match self.transport.as_mut() {
                Some(transport) => {
                    if let Ok(receipt) = transport.close_queue_exact(0) {
                        self.rollback_receipt.queue_quiesced |= receipt.closes_queue(0);
                        self.rollback_receipt.device_reset_confirmed |=
                            receipt.device_reset_confirmed();
                    }
                }
                None => {}
            }
        }

        if plan.close_interrupt_configuration {
            match self.transport.as_mut() {
                Some(transport) => {
                    match transport.close_interrupt_configuration() {
                        Ok(()) => {
                            self.rollback_receipt.interrupt_configuration_closed = true;
                        }
                        Err(_) => {}
                    }
                }
                None => {}
            }
        }

        if plan.reset_device && !self.rollback_receipt.device_reset_confirmed {
            match self.transport.as_mut() {
                Some(transport) => match transport.reset() {
                    Ok(()) => {
                        self.rollback_receipt.device_reset_confirmed = true;
                        self.rollback_receipt.queue_quiesced = true;
                    }
                    Err(_) => {}
                },
                None => {}
            }
        }

        if dma_cleanup_required && self.rollback_receipt.device_reset_confirmed {
            match (self.dma_manager.as_mut(), self.dma_region_id) {
                (Some(manager), Some(region_id)) => {
                    if manager.unregister_region(region_id).is_ok() {
                        self.dma_region_id = None;
                        self.rollback_receipt.dma_unregistered = true;
                    }
                }
                _ => {}
            }
        }

        if (plan.unmap_queue || self.mapping.is_some())
            && self.rollback_receipt.device_reset_confirmed
            && self.rollback_receipt.dma_unregistered
        {
            match self.mapping {
                Some(mapping) => {
                    if sys_munmap(mapping.uva, mapping.len).is_ok() {
                        self.mapping = None;
                        self.rollback_receipt.queue_unmapped = true;
                    }
                }
                None => self.rollback_receipt.queue_unmapped = true,
            }
        }

        if plan.close_transport_mappings
            && self.rollback_receipt.device_reset_confirmed
            && self.rollback_receipt.interrupt_configuration_closed
            && self.rollback_receipt.dma_unregistered
            && self.rollback_receipt.queue_unmapped
        {
            match self.transport.as_mut() {
                Some(transport) => {
                    if transport.close_mappings().is_ok() {
                        self.rollback_receipt.transport_mappings_closed = true;
                    }
                }
                None => {}
            }
        }

        *VIRTIO_STATE.lock() = None;
        VIRTIO_POLL_PENDING.store(false, AtomicOrdering::Release);
        BLOCK_DEVICE_PRESENT.store(false, AtomicOrdering::Release);
        DEVICE_INIT.store(false, AtomicOrdering::Release);
        let incomplete = first_incomplete_rollback_step_v1(self.rollback_receipt);
        if let Some(step) = incomplete {
            return Err(step);
        }
        self.state.finish_rollback();
        Ok(true)
    }

    fn abort(&mut self, original: VirtioBlockInitFailureV1) -> VirtioBlockInitErrorV1 {
        match self.rollback_once() {
            Ok(result) => resolve_virtio_block_init_abort_v1(original, Ok(result)),
            Err(step) => {
                self.quarantine_after_rollback_failure();
                resolve_virtio_block_init_abort_v1(original, Err(step))
            }
        }
    }
}

impl Drop for VirtioBlockInitAttemptV1 {
    fn drop(&mut self) {
        if self.rollback_once().is_err() {
            self.quarantine_after_rollback_failure();
        }
    }
}

fn initialize_device(
    boot_info: *const BootInfo,
    caps: &[Capability],
    transport: TransportImpl,
    irq_cap: Option<Capability>,
    admission: VirtioBlockInitAdmissionV1,
) -> Result<(), VirtioBlockInitErrorV1> {
    if VIRTIO_INIT_QUARANTINE.lock().is_some() {
        return Err(VirtioBlockInitErrorV1::Initialization(
            VirtioBlockInitFailureV1::RollbackQuarantineOccupied,
        ));
    }
    let mut attempt = VirtioBlockInitAttemptV1::new(transport, admission);

    let init_result = (|| -> Result<(bool, bool), VirtioBlockInitFailureV1> {
        attempt.state.begin_status()?;
        {
            let transport = attempt.transport_mut()?;
            transport.reset().map_err(|error| {
                VirtioBlockInitFailureV1::DeviceResetFailed
            })?;
            transport
                .initialize_interrupt_configuration()
                .map_err(|error| {
                    VirtioBlockInitFailureV1::InterruptConfigurationFailed
                })?;
            transport.set_status_bits(VIRTIO_STATUS_ACKNOWLEDGE);
            transport.set_status_bits(VIRTIO_STATUS_DRIVER);
        }

        if !negotiate_features(attempt.transport_mut()?) {
            return Err(VirtioBlockInitFailureV1::FeatureNegotiationRejected);
        }

        let queue = configure_queue(boot_info, caps, &mut attempt)?;
        crate::serial_println!(
            "[VIRTIO] queue configured len={} base_pfn=0x{:x}",
            queue.queue_len,
            queue.base_pfn
        );

        let status_now = {
            let transport = attempt.transport_mut()?;
            transport.set_status_bits(VIRTIO_STATUS_DRIVER_OK);
            transport.status()
        };
        if (status_now & VIRTIO_STATUS_DRIVER_OK) == 0 {
            return Err(VirtioBlockInitFailureV1::DriverOkRejected);
        }

        let use_intx = match attempt.transport()? {
            TransportImpl::Pci(pci) => pci.uses_intx(),
            _ => true,
        };

        attempt.commit_runtime(queue, caps)?;
        Ok((use_intx, true))
    })();

    let (use_intx, dma_cap_available) = match init_result {
        Ok(result) => result,
        Err(original) => return Err(attempt.abort(original)),
    };

    crate::serial_println!(
        "[VIRTIO] runtime installed irq_bound={} dma_cap={}",
        IRQ_BOUND.load(AtomicOrdering::Relaxed) as u8,
        dma_cap_available as u8
    );
    crate::serial_println!(
        "[VIRTIO] irq_cap present={} use_intx={} (caps_len={})",
        irq_cap.is_some() as u8,
        use_intx as u8,
        caps.len()
    );

    if use_intx {
        if let Some(cap) = irq_cap {
            register_irq_cap(cap);
            // Bind immediately during bring-up to ensure IRQ delivery even before the main loop.
            bind_irq_ring();
        }
    } else {
        VIRTIO_IRQ_LINE.store(INVALID_IRQ_LINE, AtomicOrdering::Release);
    }

    Ok(())
}

fn negotiate_features(transport: &mut TransportImpl) -> bool {
    let host_features = transport.read_host_features();
    if !transport.supports_modern() || (host_features & VIRTIO_F_VERSION_1) == 0 {
        crate::serial_println!(
            "[VIRTIO] modern VERSION_1 feature unavailable; rejecting transport"
        );
        return false;
    }
    let negotiated = VIRTIO_F_VERSION_1;
    transport.write_guest_features(negotiated);
    transport.set_status_bits(VIRTIO_STATUS_FEATURES_OK);

    let status = transport.status();
    if (status & VIRTIO_STATUS_FEATURES_OK) == 0 {
        return false;
    }

    true
}

fn configure_queue(
    boot_info: *const BootInfo,
    caps: &[Capability],
    attempt: &mut VirtioBlockInitAttemptV1,
) -> Result<PendingQueueResources, VirtioBlockInitFailureV1> {
    if VIRTIO_STATE.lock().is_some() {
        return Err(VirtioBlockInitFailureV1::RuntimeAlreadyPublished);
    }

    let boot = unsafe { BootInfo::from_ptr(boot_info.cast::<u8>()) }
        .ok_or(VirtioBlockInitFailureV1::BootInfoUnavailable)?;
    let dma_lease = unsafe {
        lease_boot_dma_role(boot, DmaCapabilityRoleV1::DisplayStorageVring)
    }
    .map_err(|error| {
        VirtioBlockInitFailureV1::DmaLeaseUnavailable
    })?;
    let dma_caps = dma_lease.page_caps().map_err(|error| {
        VirtioBlockInitFailureV1::DmaAuthorityUnavailable
    })?;
    if dma_caps.len() != VRING_PAGES {
        crate::serial_println!(
            "[VIRTIO] display storage DMA shape mismatch caps={} need={}",
            dma_caps.len(),
            VRING_PAGES
        );
        return Err(VirtioBlockInitFailureV1::DmaShapeMismatch);
    }
    let mut segment = [Capability::default(); VRING_PAGES];
    segment.copy_from_slice(dma_caps);
    let first_res = ResId(segment[0].res_id);
    if first_res.ty() != 0 {
        return Err(VirtioBlockInitFailureV1::DmaCapabilityInvalid);
    }
    let base_pfn = first_res.payload();
    crate::serial_println!(
        "[VIRTIO] cfg_queue role=display_storage_vring base_pfn=0x{:x}",
        base_pfn
    );
    let perm = libos_common::cap::Perm::R | libos_common::cap::Perm::W;
    crate::serial_println!(
        "[VIRTIO] cfg_queue map_caps start base=0x{:x} pages={}",
        VRING_UVA_BASE,
        VRING_PAGES
    );
    let rc = crate::syscall::sys_exo_map_caps(
        segment.as_ptr() as usize,
        VRING_PAGES,
        VRING_UVA_BASE,
        perm,
    );
    if rc != 0 {
        return Err(VirtioBlockInitFailureV1::QueueMappingFailed);
    }
    attempt.record_mapping(VirtioQueueMappingV1 {
        uva: VRING_UVA_BASE,
        len: VRING_PAGES.saturating_mul(4096),
    })?;

    unsafe {
        core::ptr::write_bytes(
            VRING_UVA_BASE as *mut u8,
            0,
            VRING_PAGES.saturating_mul(4096),
        );
    }

    let queue_max = match attempt.transport_mut()?.queue_num_max(0) {
        Ok(value) if value > 0 => value as u32,
        Err(err) => {
            return Err(VirtioBlockInitFailureV1::QueueUnavailable);
        }
        Ok(_) => {
            return Err(VirtioBlockInitFailureV1::QueueUnavailable);
        }
    };

    let queue_limit = min(queue_max, MAX_QUEUE_DEPTH as u32);
    let mut queue_len = round_down_pow2(queue_limit);
    if queue_len == 0 {
        queue_len = 1;
    }
    let queue_len_u16 = queue_len as u16;
    debug_assert!((queue_len_u16 as usize) <= MAX_QUEUE_DEPTH);

    let base_phys = (base_pfn as u64) << 12;
    let desc_offset = 0u64;
    let desc_phys = base_phys + desc_offset;
    let desc_uva = VRING_UVA_BASE;
    let desc_len = VRING_DESC_ENTRY_SIZE * queue_len as u64;

    let avail_offset = align_up(desc_len, 2);
    let avail_len = VRING_AVAIL_HEADER + VRING_AVAIL_EVENT + 2 * queue_len as u64;
    let avail_phys = base_phys + avail_offset;
    let avail_uva = VRING_UVA_BASE + avail_offset as usize;

    let used_offset = align_up(avail_offset + avail_len, VRING_ALIGNMENT as u64);
    let used_len = VRING_USED_HEADER + VRING_USED_EVENT + VRING_USED_ENTRY_SIZE * queue_len as u64;
    let used_phys = base_phys + used_offset;
    let used_uva = VRING_UVA_BASE + used_offset as usize;

    let total_span = used_offset + used_len;
    let reserved_span = (VRING_PAGES as u64) * 4096;
    if total_span > reserved_span {
        return Err(VirtioBlockInitFailureV1::QueueLayoutInvalid);
    }

    let scratch_start = align_up(
        total_span,
        core::cmp::max(16, VIRTIO_BLK_SECTOR_SIZE as u64),
    );
    let scratch_phys = base_phys + scratch_start;
    let scratch_uva = VRING_UVA_BASE + scratch_start as usize;
    let scratch_len = (reserved_span - scratch_start) as usize;

    let layout = QueueLayout {
        size: queue_len_u16,
        desc: desc_phys,
        avail: avail_phys,
        used: used_phys,
    };

    let mut dma_manager = DmaManager::new();
    let (dma_region_id, dma_cap) = {
        let dma_region = dma_manager.register_region(dma_lease).map_err(|error| {
            VirtioBlockInitFailureV1::DmaRegistrationFailed
        })?;
        (dma_region.id(), *dma_region.capability())
    };
    attempt.record_dma_registration(dma_manager, dma_region_id)?;

    if let Err(err) = attempt.transport_mut()?.configure_modern_queue(0, &layout) {
        return Err(VirtioBlockInitFailureV1::QueueProgrammingFailed);
    }
    attempt.mark_queue_ready_attempted()?;
    if let Err(err) = attempt.transport_mut()?.enable_queue_exact(0) {
        return Err(VirtioBlockInitFailureV1::QueueReadyFailed);
    }
    attempt.confirm_queue_ready()?;

    Ok(PendingQueueResources {
        base_pfn,
        queue_len: queue_len_u16,
        desc_uva,
        avail_uva,
        used_uva,
        desc_phys,
        avail_phys,
        used_phys,
        dma_cap,
        scratch_uva,
        scratch_phys,
        scratch_len,
    })
}

fn align_up(value: u64, align: u64) -> u64 {
    if align == 0 {
        value
    } else {
        (value + align - 1) & !(align - 1)
    }
}

fn round_down_pow2(value: u32) -> u32 {
    if value == 0 {
        return 0;
    }
    1 << (31 - value.leading_zeros())
}

const VRING_PAGES: usize = 4;
const VRING_ALIGNMENT: u32 = 4096;
#[cfg(target_arch = "aarch64")]
const VRING_UVA_BASE: usize = 0x0000_0003_2400_0000;
#[cfg(not(target_arch = "aarch64"))]
const VRING_UVA_BASE: usize = 0x0000_0003_2000_0000;
const VIRTIO_STATUS_ACKNOWLEDGE: u32 = 1;
const VIRTIO_STATUS_DRIVER: u32 = 1 << 1;
const VIRTIO_STATUS_DRIVER_OK: u32 = 1 << 2;
const VIRTIO_STATUS_FEATURES_OK: u32 = 1 << 3;
const VRING_DESC_ENTRY_SIZE: u64 = 16;
const VRING_AVAIL_HEADER: u64 = 4;
const VRING_AVAIL_EVENT: u64 = 2;
const VRING_USED_HEADER: u64 = 4;
const VRING_USED_EVENT: u64 = 2;
const VRING_USED_ENTRY_SIZE: u64 = 8;
const VIRTIO_F_VERSION_1: u64 = 1 << 32;
const VIRTQ_DESC_F_NEXT: u16 = 1;
const VIRTQ_DESC_F_WRITE: u16 = 2;
const VIRTIO_BLK_T_IN: u32 = 0;
const VIRTIO_BLK_T_OUT: u32 = 1;
const VIRTIO_BLK_T_FLUSH: u32 = 4;
const VIRTIO_BLK_S_OK: u8 = 0;
const VIRTIO_BLK_SECTOR_SIZE: usize = 512;
