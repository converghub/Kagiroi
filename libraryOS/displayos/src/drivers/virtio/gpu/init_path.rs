#[derive(Debug, PartialEq, Eq)]
enum GpuDevicePointerCustodyV1 {
    Unbound,
    Pci {
        common: usize,
    },
    Mmio {
        regs: usize,
    },
    #[cfg(test)]
    ScriptedPci {
        registers: usize,
    },
}

#[cfg(test)]
struct GpuScriptedPciResetRegistersV1 {
    common: VirtioPciCommonCfg,
    reset_reads_before_zero: u16,
    reset_reads: u16,
    never_zero: bool,
    reset_requested: bool,
}

#[cfg(test)]
impl GpuScriptedPciResetRegistersV1 {
    fn new(reset_reads_before_zero: u16, never_zero: bool) -> Self {
        let mut common: VirtioPciCommonCfg = unsafe { core::mem::zeroed() };
        common.device_status = VIRTIO_STATUS_DRIVER_OK;
        common.queue_enable = 1;
        Self {
            common,
            reset_reads_before_zero,
            reset_reads: 0,
            never_zero,
            reset_requested: false,
        }
    }

    fn request_reset(&mut self) {
        self.common.device_status = 0;
        self.reset_reads = 0;
        self.reset_requested = true;
    }

    fn read_status(&mut self) -> u32 {
        self.reset_reads = self.reset_reads.saturating_add(1);
        if !self.reset_requested
            || self.never_zero
            || self.reset_reads <= self.reset_reads_before_zero
        {
            return VIRTIO_STATUS_DRIVER_OK as u32;
        }
        self.common.device_status = 0;
        self.common.queue_enable = 0;
        0
    }
}

struct GpuDmaManagerCustodyV1 {
    region_id: u32,
    manager: DmaManager,
    shared_reads: alloc::vec::Vec<libos_common::dma::SharedDmaReadLease>,
}

impl GpuDmaManagerCustodyV1 {
    fn new() -> Self {
        Self {
            region_id: 0,
            manager: DmaManager::new(),
            shared_reads: alloc::vec::Vec::new(),
        }
    }

    fn close_shared_reads(&mut self) -> bool {
        while let Some(lease) = self.shared_reads.last_mut() {
            if lease.close().is_err() {
                return false;
            }
            self.shared_reads.pop();
        }
        true
    }

    fn close_exact(&mut self) -> bool {
        if !self.close_shared_reads() {
            return false;
        }
        if self.manager.regions().len() != 1 || self.manager.regions()[0].id() != self.region_id {
            return false;
        }
        if self.manager.unregister_region(self.region_id).is_err() {
            return false;
        }
        true
    }

    fn has_exact_dma_authority(&self) -> bool {
        if self.manager.regions().len() != 1 || self.manager.regions()[0].id() != self.region_id {
            return false;
        }
        let cap = self.manager.regions()[0].capability();
        let rights = unsafe { ptr::read_unaligned(addr_of!(cap.rights)) };
        Rights::from_bits_truncate(rights).contains(Rights::D)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GpuRollbackStepV1 {
    AdmissionOwnerLost,
    ControlqCustodyMissing,
    QueueDisableReadback,
    DeviceResetReadback,
    BusMasterOff,
    InterruptRetire,
    BackingDmaUnregister,
    BackingMappingUnmap,
    ConfigMappingUnmap,
    PublicationInvariant,
    BackingMappingNotConfirmed,
    BackingMappingEmptyRange,
    ConfigMappingNotConfirmed,
    ConfigMappingEmptyRange,
    BackingMappingUnmapRejected(kagiroi_compat_rt::MunmapFailureV1),
    ConfigMappingUnmapRejected(kagiroi_compat_rt::MunmapFailureV1),
}
impl GpuRollbackStepV1 {
    fn close_failure(self) -> libos_common::mac_graphics_frame::CloseFailureV1 {
        use libos_common::mac_graphics_frame::{CloseFailureV1, CpuMappingUnmapKindV1};
        let reason = match self {
            Self::AdmissionOwnerLost => 300,
            Self::ControlqCustodyMissing => 301,
            Self::QueueDisableReadback => 302,
            Self::DeviceResetReadback => 303,
            Self::BusMasterOff => 304,
            Self::InterruptRetire => 305,
            Self::BackingDmaUnregister => 306,
            Self::BackingMappingUnmap => 307,
            Self::ConfigMappingUnmap => 308,
            Self::PublicationInvariant => 309,
            Self::BackingMappingNotConfirmed => 312,
            Self::BackingMappingEmptyRange => 313,
            Self::ConfigMappingNotConfirmed => 314,
            Self::ConfigMappingEmptyRange => 315,
            Self::BackingMappingUnmapRejected(failure) => {
                return CloseFailureV1::cpu_unmap_errno(
                    CpuMappingUnmapKindV1::Backing,
                    failure.raw_return,
                )
                .unwrap_or_else(|| CloseFailureV1::new(11, 316));
            }
            Self::ConfigMappingUnmapRejected(failure) => {
                return CloseFailureV1::cpu_unmap_errno(
                    CpuMappingUnmapKindV1::Config,
                    failure.raw_return,
                )
                .unwrap_or_else(|| CloseFailureV1::new(11, 317));
            }
        };
        CloseFailureV1::new(11, reason)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GpuQueueStopReceiptV1 {
    NotConfigured,
    PciAwaitingDeviceReset,
    PciDisabledAfterDeviceResetReadbackZero,
    MmioDisabledReadbackZero,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GpuDeviceResetReceiptV1 {
    NotMutated,
    PciResetReadbackZero,
    MmioResetReadbackZero,
}

const GPU_RESET_ZERO_OBSERVATION_POLLS_V1: u16 = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GpuResetZeroTransportV1 {
    PciModern,
    MmioModern,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GpuResetZeroObservationV1 {
    ObservedZero {
        transport: GpuResetZeroTransportV1,
        polls: u16,
    },
    Exhausted {
        transport: GpuResetZeroTransportV1,
        polls: u16,
        last_status: u32,
    },
}

impl GpuResetZeroObservationV1 {
    const fn observed_zero(self) -> bool {
        matches!(self, Self::ObservedZero { .. })
    }
}

fn observe_gpu_reset_zero_bounded_v1(
    transport: GpuResetZeroTransportV1,
    mut read_status: impl FnMut() -> u32,
) -> GpuResetZeroObservationV1 {
    let mut polls = 1u16;
    let mut last_status = read_status();
    while last_status != 0 && polls < GPU_RESET_ZERO_OBSERVATION_POLLS_V1 {
        core::hint::spin_loop();
        polls += 1;
        last_status = read_status();
    }
    if last_status == 0 {
        return GpuResetZeroObservationV1::ObservedZero { transport, polls };
    }
    GpuResetZeroObservationV1::Exhausted {
        transport,
        polls,
        last_status,
    }
}

#[derive(Debug, PartialEq, Eq)]
enum GpuControlqCloseCustodyV1 {
    NotConfigured,
    Owned(GpuControlqStateV1),
    HandedToRuntime,
}

struct GpuInitAdmissionV1 {
    generation: u64,
    resolved: bool,
}

impl GpuInitAdmissionV1 {
    fn acquire() -> Option<Self> {
        if GPU_ORPHAN_QUARANTINE_LEDGER
            .lock()
            .iter()
            .any(Option::is_some)
        {
            return None;
        }
        let mut slot = GPU_LIFECYCLE.lock();
        if !matches!(&*slot, GpuLifecycleSlotV1::Vacant) {
            return None;
        }
        let previous = GPU_LIFECYCLE_NEXT_GENERATION
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                checked_next_gpu_identity_v1(current)
            })
            .ok()?;
        let generation = checked_next_gpu_identity_v1(previous)?;
        *slot = GpuLifecycleSlotV1::Initializing { generation };
        Some(Self {
            generation,
            resolved: false,
        })
    }

    fn resolve(&mut self) {
        self.resolved = true;
    }
}

impl Drop for GpuInitAdmissionV1 {
    fn drop(&mut self) {
        if self.resolved {
            return;
        }
        let mut slot = GPU_LIFECYCLE.lock();
        if matches!(
            &*slot,
            GpuLifecycleSlotV1::Initializing { generation } if *generation == self.generation
        ) {
            *slot = GpuLifecycleSlotV1::Quarantined(GpuRollbackQuarantinedV1 {
                generation: self.generation,
                reason: GpuRollbackStepV1::AdmissionOwnerLost,
                custody: GpuLifecycleCustodyV1::new(),
            });
        }
        drop(slot);
        mark_gpu_lifecycle_unavailable("gpu_init_admission_owner_lost");
    }
}

struct GpuLifecycleCustodyV1 {
    device: GpuDevicePointerCustodyV1,
    device_mutated: bool,
    queue_configured: bool,
    controlq: GpuControlqCloseCustodyV1,
    queue_stop_receipt: Option<GpuQueueStopReceiptV1>,
    device_reset_observation: Option<GpuResetZeroObservationV1>,
    device_reset_receipt: Option<GpuDeviceResetReceiptV1>,
    interrupt: GpuInterruptCustodyV1,
    backing_dma: Option<GpuDmaManagerCustodyV1>,
    dma_gate: libos_common::dma::EndpointDmaDeviceGate,
    backing_mapping: Option<GpuMappingCustodyV1>,
    transport: Option<abi::graphics_bootinfo::GraphicsTransportEntryV1>,
    graphics_binding: Option<abi::iommu_bootinfo::BindingGrantEntryV2>,
    transport_query: Option<(isize, abi::endpoint_mmio::Descriptor)>,
    config_mapping: Option<GpuMappingCustodyV1>,
    close_state: GpuLocalCloseV1,
    virgl_clear: Option<virgl::ClearReadback>,
    virgl_composition: Option<GpuCompositionSessionV1>,
}

impl GpuLifecycleCustodyV1 {
    const fn new() -> Self {
        Self {
            device: GpuDevicePointerCustodyV1::Unbound,
            device_mutated: false,
            queue_configured: false,
            controlq: GpuControlqCloseCustodyV1::NotConfigured,
            queue_stop_receipt: None,
            device_reset_observation: None,
            device_reset_receipt: None,
            interrupt: GpuInterruptCustodyV1::Unbound,
            backing_dma: None,
            dma_gate: libos_common::dma::EndpointDmaDeviceGate::new(),
            backing_mapping: None,
            transport: None,
            graphics_binding: None,
            transport_query: None,
            config_mapping: None,
            close_state: GpuLocalCloseV1::new(),
            virgl_clear: None,
            virgl_composition: None,
        }
    }

    fn bind_device(
        &mut self,
        use_mmio: bool,
        common: *mut VirtioPciCommonCfg,
        mmio_regs: *mut VirtioMmioRegs,
    ) -> bool {
        if !matches!(&self.device, GpuDevicePointerCustodyV1::Unbound) {
            return false;
        }
        self.device = if use_mmio {
            GpuDevicePointerCustodyV1::Mmio {
                regs: mmio_regs as usize,
            }
        } else {
            GpuDevicePointerCustodyV1::Pci {
                common: common as usize,
            }
        };
        true
    }

    fn has_registered_dma_authority(&self) -> bool {
        self.backing_dma
            .as_ref()
            .is_some_and(GpuDmaManagerCustodyV1::has_exact_dma_authority)
    }

    fn mark_queue_configured(&mut self) {
        self.queue_configured = true;
        self.controlq = GpuControlqCloseCustodyV1::Owned(GpuControlqStateV1::Idle);
        self.queue_stop_receipt = None;
    }

    fn hand_controlq_to_runtime(&mut self) -> Option<GpuControlqStateV1> {
        let previous = core::mem::replace(
            &mut self.controlq,
            GpuControlqCloseCustodyV1::HandedToRuntime,
        );
        match previous {
            GpuControlqCloseCustodyV1::Owned(state @ GpuControlqStateV1::Idle) => Some(state),
            other => {
                self.controlq = other;
                None
            }
        }
    }

    fn return_controlq_from_runtime(
        &mut self,
        state: GpuControlqStateV1,
    ) -> Result<(), GpuControlqStateV1> {
        if !matches!(&self.controlq, GpuControlqCloseCustodyV1::HandedToRuntime) {
            return Err(state);
        }
        self.controlq = GpuControlqCloseCustodyV1::Owned(state);
        Ok(())
    }

    fn is_pre_runtime_ready(&self) -> bool {
        !matches!(&self.device, GpuDevicePointerCustodyV1::Unbound)
            && self.device_mutated
            && self.queue_configured
            && matches!(
                &self.controlq,
                GpuControlqCloseCustodyV1::Owned(GpuControlqStateV1::Idle)
            )
            && matches!(&self.interrupt, GpuInterruptCustodyV1::Bound { .. })
            && self.has_registered_dma_authority()
            && self.dma_gate.phase() == libos_common::dma::DmaDeviceGatePhase::Enabled
            && self
                .backing_mapping
                .as_ref()
                .is_some_and(|m| m.confirmed && !m.borrowed && m.len != 0)
            && self
                .config_mapping
                .as_ref()
                .is_some_and(|m| m.confirmed && m.borrowed && m.len != 0)
            && self.transport.is_some()
            && self.close_state.is_initial()
    }

    fn is_runtime_owned(&self) -> bool {
        !matches!(&self.device, GpuDevicePointerCustodyV1::Unbound)
            && self.device_mutated
            && self.queue_configured
            && matches!(&self.controlq, GpuControlqCloseCustodyV1::HandedToRuntime)
            && matches!(&self.interrupt, GpuInterruptCustodyV1::Bound { .. })
            && self.has_registered_dma_authority()
            && self.dma_gate.phase() == libos_common::dma::DmaDeviceGatePhase::Enabled
            && self.backing_mapping.is_some()
            && self.config_mapping.is_some()
            && self.close_state.is_initial()
    }

    fn stop_queue_exact(&mut self) -> Result<(), GpuRollbackStepV1> {
        if !self.queue_configured {
            if matches!(&self.controlq, GpuControlqCloseCustodyV1::HandedToRuntime) {
                return Err(GpuRollbackStepV1::ControlqCustodyMissing);
            }
            if self.queue_stop_receipt.is_none() {
                self.queue_stop_receipt = Some(GpuQueueStopReceiptV1::NotConfigured);
            }
            return Ok(());
        }
        if !matches!(&self.controlq, GpuControlqCloseCustodyV1::Owned(_)) {
            return Err(GpuRollbackStepV1::ControlqCustodyMissing);
        }
        match &self.device {
            GpuDevicePointerCustodyV1::Pci { common } if *common != 0 => {
                // Modern PCI has no queue_enable=0 operation without
                // VIRTIO_F_RING_RESET. Device reset owns the queue stop; this
                // typed progress receipt retains that dependency.
                self.queue_stop_receipt = Some(GpuQueueStopReceiptV1::PciAwaitingDeviceReset);
                Ok(())
            }
            #[cfg(test)]
            GpuDevicePointerCustodyV1::ScriptedPci { registers } if *registers != 0 => {
                self.queue_stop_receipt = Some(GpuQueueStopReceiptV1::PciAwaitingDeviceReset);
                Ok(())
            }
            GpuDevicePointerCustodyV1::Mmio { regs } if *regs != 0 => {
                let regs = *regs as *mut VirtioMmioRegs;
                let stopped = unsafe {
                    ptr::write_volatile(addr_of_mut!((*regs).queue_sel), 0);
                    ptr::write_volatile(addr_of_mut!((*regs).queue_ready), 0);
                    fence(Ordering::SeqCst);
                    ptr::read_volatile(addr_of!((*regs).queue_ready)) == 0
                };
                if !stopped {
                    return Err(GpuRollbackStepV1::QueueDisableReadback);
                }
                self.queue_stop_receipt = Some(GpuQueueStopReceiptV1::MmioDisabledReadbackZero);
                self.queue_configured = false;
                Ok(())
            }
            _ => Err(GpuRollbackStepV1::QueueDisableReadback),
        }
    }

    fn stop_bus_master_exact(&self) -> Result<(), GpuRollbackStepV1> {
        if self.backing_dma.is_none() {
            return Ok(());
        }
        if self.device_reset_receipt.is_none() || self.dma_gate.stop_after_reset(true).is_err() {
            return Err(GpuRollbackStepV1::BusMasterOff);
        }
        Ok(())
    }

    fn close_interrupt_exact(&mut self) -> Result<(), GpuRollbackStepV1> {
        match self.interrupt {
            GpuInterruptCustodyV1::Unbound | GpuInterruptCustodyV1::Released => Ok(()),
            GpuInterruptCustodyV1::BorrowAttempted => Err(GpuRollbackStepV1::InterruptRetire),
            GpuInterruptCustodyV1::Bound { entry } => {
                if self.dma_gate.phase() != libos_common::dma::DmaDeviceGatePhase::Disabled
                    || crate::drivers::input::virtio_input::release_graphics_irq_after_off(entry)
                        .is_err()
                {
                    return Err(GpuRollbackStepV1::InterruptRetire);
                }
                self.interrupt = GpuInterruptCustodyV1::Released;
                Ok(())
            }
        }
    }

    fn reset_device_exact(&mut self) -> Result<(), GpuRollbackStepV1> {
        if self.queue_stop_receipt.is_none() {
            return Err(GpuRollbackStepV1::QueueDisableReadback);
        }
        match &self.device {
            GpuDevicePointerCustodyV1::Pci { common } if *common != 0 => {
                let common = *common as *mut VirtioPciCommonCfg;
                if self.device_reset_receipt.is_none() {
                    if !self.device_mutated {
                        self.device_reset_receipt = Some(GpuDeviceResetReceiptV1::NotMutated);
                    } else {
                        unsafe {
                            ptr::write_volatile(addr_of_mut!((*common).device_status), 0);
                            fence(Ordering::SeqCst);
                        }
                        let observation = observe_gpu_reset_zero_bounded_v1(
                            GpuResetZeroTransportV1::PciModern,
                            || unsafe {
                                ptr::read_volatile(addr_of!((*common).device_status)) as u32
                            },
                        );
                        self.device_reset_observation = Some(observation);
                        if !observation.observed_zero() {
                            return Err(GpuRollbackStepV1::DeviceResetReadback);
                        }
                        self.device_reset_receipt =
                            Some(GpuDeviceResetReceiptV1::PciResetReadbackZero);
                        self.device_mutated = false;
                        if let GpuControlqCloseCustodyV1::Owned(state) = &mut self.controlq {
                            state.invalidate(GpuControlqFailureV1::DeviceResetReceipt);
                        }
                    }
                }
                if self.queue_configured {
                    if !matches!(
                        &self.queue_stop_receipt,
                        Some(GpuQueueStopReceiptV1::PciAwaitingDeviceReset)
                    ) || !matches!(
                        &self.device_reset_receipt,
                        Some(GpuDeviceResetReceiptV1::PciResetReadbackZero)
                    ) {
                        return Err(GpuRollbackStepV1::DeviceResetReadback);
                    }
                    // The reset must precede queue selection/readback. Never
                    // write zero to modern PCI queue_enable.
                    let queue_disabled = unsafe {
                        ptr::write_volatile(addr_of_mut!((*common).queue_select), 0);
                        fence(Ordering::SeqCst);
                        ptr::read_volatile(addr_of!((*common).queue_enable)) == 0
                    };
                    if !queue_disabled {
                        return Err(GpuRollbackStepV1::QueueDisableReadback);
                    }
                    self.queue_stop_receipt =
                        Some(GpuQueueStopReceiptV1::PciDisabledAfterDeviceResetReadbackZero);
                    self.queue_configured = false;
                }
                Ok(())
            }
            #[cfg(test)]
            GpuDevicePointerCustodyV1::ScriptedPci { registers } if *registers != 0 => {
                let registers =
                    unsafe { &mut *(*registers as *mut GpuScriptedPciResetRegistersV1) };
                if self.device_reset_receipt.is_none() {
                    if !self.device_mutated {
                        self.device_reset_receipt = Some(GpuDeviceResetReceiptV1::NotMutated);
                    } else {
                        registers.request_reset();
                        fence(Ordering::SeqCst);
                        let observation = observe_gpu_reset_zero_bounded_v1(
                            GpuResetZeroTransportV1::PciModern,
                            || registers.read_status(),
                        );
                        self.device_reset_observation = Some(observation);
                        if !observation.observed_zero() {
                            return Err(GpuRollbackStepV1::DeviceResetReadback);
                        }
                        self.device_reset_receipt =
                            Some(GpuDeviceResetReceiptV1::PciResetReadbackZero);
                        self.device_mutated = false;
                        if let GpuControlqCloseCustodyV1::Owned(state) = &mut self.controlq {
                            state.invalidate(GpuControlqFailureV1::DeviceResetReceipt);
                        }
                    }
                }
                if self.queue_configured {
                    if !matches!(
                        &self.queue_stop_receipt,
                        Some(GpuQueueStopReceiptV1::PciAwaitingDeviceReset)
                    ) || !matches!(
                        &self.device_reset_receipt,
                        Some(GpuDeviceResetReceiptV1::PciResetReadbackZero)
                    ) {
                        return Err(GpuRollbackStepV1::DeviceResetReadback);
                    }
                    registers.common.queue_select = 0;
                    fence(Ordering::SeqCst);
                    if registers.common.queue_enable != 0 {
                        return Err(GpuRollbackStepV1::QueueDisableReadback);
                    }
                    self.queue_stop_receipt =
                        Some(GpuQueueStopReceiptV1::PciDisabledAfterDeviceResetReadbackZero);
                    self.queue_configured = false;
                }
                Ok(())
            }
            GpuDevicePointerCustodyV1::Mmio { regs } if *regs != 0 => {
                if self.queue_configured
                    || !matches!(
                        &self.queue_stop_receipt,
                        Some(GpuQueueStopReceiptV1::MmioDisabledReadbackZero)
                            | Some(GpuQueueStopReceiptV1::NotConfigured)
                    )
                {
                    return Err(GpuRollbackStepV1::QueueDisableReadback);
                }
                if self.device_reset_receipt.is_none() {
                    if !self.device_mutated {
                        self.device_reset_receipt = Some(GpuDeviceResetReceiptV1::NotMutated);
                    } else {
                        let regs = *regs as *mut VirtioMmioRegs;
                        unsafe {
                            ptr::write_volatile(addr_of_mut!((*regs).status), 0);
                            fence(Ordering::SeqCst);
                        }
                        let observation = observe_gpu_reset_zero_bounded_v1(
                            GpuResetZeroTransportV1::MmioModern,
                            || unsafe { ptr::read_volatile(addr_of!((*regs).status)) },
                        );
                        self.device_reset_observation = Some(observation);
                        if !observation.observed_zero() {
                            return Err(GpuRollbackStepV1::DeviceResetReadback);
                        }
                        self.device_reset_receipt =
                            Some(GpuDeviceResetReceiptV1::MmioResetReadbackZero);
                        self.device_mutated = false;
                        if let GpuControlqCloseCustodyV1::Owned(state) = &mut self.controlq {
                            state.invalidate(GpuControlqFailureV1::DeviceResetReceipt);
                        }
                    }
                }
                Ok(())
            }
            GpuDevicePointerCustodyV1::Unbound if !self.device_mutated => {
                self.device_reset_receipt = Some(GpuDeviceResetReceiptV1::NotMutated);
                Ok(())
            }
            _ => Err(GpuRollbackStepV1::DeviceResetReadback),
        }
    }

    fn close_dma_exact(
        custody: &mut Option<GpuDmaManagerCustodyV1>,
        step: GpuRollbackStepV1,
    ) -> Result<(), GpuRollbackStepV1> {
        let Some(manager) = custody.as_mut() else {
            return Ok(());
        };
        if !manager.close_exact() {
            return Err(step);
        }
        let _closed = custody.take();
        Ok(())
    }

    fn close_mapping_exact(
        custody: &mut Option<GpuMappingCustodyV1>,
        step: GpuRollbackStepV1,
    ) -> Result<(), GpuRollbackStepV1> {
        Self::close_mapping_exact_with(custody, step, sys_munmap_observed)
    }

    fn close_mapping_exact_with(
        custody: &mut Option<GpuMappingCustodyV1>,
        step: GpuRollbackStepV1,
        unmap: impl FnOnce(usize, usize) -> Result<(), kagiroi_compat_rt::MunmapFailureV1>,
    ) -> Result<(), GpuRollbackStepV1> {
        let backing = match step {
            GpuRollbackStepV1::BackingMappingUnmap => true,
            GpuRollbackStepV1::ConfigMappingUnmap => false,
            _ => return Err(GpuRollbackStepV1::PublicationInvariant),
        };
        let (base_uva, len) = match custody.as_ref() {
            Some(mapping) => (mapping.base_uva, mapping.len),
            None => return Ok(()),
        };
        if custody.as_ref().is_some_and(|mapping| !mapping.confirmed) {
            return Err(if backing {
                GpuRollbackStepV1::BackingMappingNotConfirmed
            } else {
                GpuRollbackStepV1::ConfigMappingNotConfirmed
            });
        }
        // The parent owns this protected endpoint window until the cohort's
        // exact retirement; dropping copied range data never unmaps that grant.
        if custody.as_ref().is_some_and(|mapping| mapping.borrowed) {
            let _borrow_released = custody.take();
            return Ok(());
        }
        if len == 0 {
            return Err(if backing {
                GpuRollbackStepV1::BackingMappingEmptyRange
            } else {
                GpuRollbackStepV1::ConfigMappingEmptyRange
            });
        }
        if let Err(failure) = unmap(base_uva, len) {
            return Err(if backing {
                GpuRollbackStepV1::BackingMappingUnmapRejected(failure)
            } else {
                GpuRollbackStepV1::ConfigMappingUnmapRejected(failure)
            });
        }
        let _closed = custody.take();
        Ok(())
    }

    /// One dependency-ordered close FSM is shared by failed init, explicit
    /// shutdown, and `GpuRuntime::drop`. A failed transition leaves its exact
    /// authority in this custody object for typed quarantine.
    fn close_exact(&mut self) -> Result<(), GpuRollbackStepV1> {
        // Ready/Held/Unknown still own resources and the DMA prefix. A physical
        // close cannot discard a session or claim its cleanup on its behalf.
        if self
            .virgl_composition
            .as_ref()
            .is_some_and(GpuCompositionSessionV1::blocks_legacy)
        {
            return Err(GpuRollbackStepV1::ControlqCustodyMissing);
        }
        loop {
            let Some(step) = self
                .close_state
                .begin_step()
                .map_err(|_| GpuRollbackStepV1::PublicationInvariant)?
            else {
                return Ok(());
            };
            let result = match step {
                GpuLifecycleCloseStateV1::Queue => self.stop_queue_exact(),
                GpuLifecycleCloseStateV1::DeviceReset => self.reset_device_exact(),
                GpuLifecycleCloseStateV1::BusMaster => self.stop_bus_master_exact(),
                GpuLifecycleCloseStateV1::Interrupt => self.close_interrupt_exact(),
                GpuLifecycleCloseStateV1::BackingDma => Self::close_dma_exact(
                    &mut self.backing_dma,
                    GpuRollbackStepV1::BackingDmaUnregister,
                ),
                GpuLifecycleCloseStateV1::BackingMapping => Self::close_mapping_exact(
                    &mut self.backing_mapping,
                    GpuRollbackStepV1::BackingMappingUnmap,
                ),
                GpuLifecycleCloseStateV1::ConfigMapping => Self::close_mapping_exact(
                    &mut self.config_mapping,
                    GpuRollbackStepV1::ConfigMappingUnmap,
                ),
                GpuLifecycleCloseStateV1::Complete => {
                    unreachable!("closed coordinator has no effect")
                }
            };
            self.close_state.finish_step(result.is_ok());
            result?;
        }
    }

    /// Moves every rollback authority as one linear value. In particular,
    /// mapping and DMA receipts may only cross attempt/runtime/quarantine
    /// boundaries through `Option::take`.
    fn take_all(&mut self) -> Self {
        let device = core::mem::replace(&mut self.device, GpuDevicePointerCustodyV1::Unbound);
        let device_mutated = self.device_mutated;
        self.device_mutated = false;
        let queue_configured = self.queue_configured;
        self.queue_configured = false;
        let controlq =
            core::mem::replace(&mut self.controlq, GpuControlqCloseCustodyV1::NotConfigured);
        let queue_stop_receipt = self.queue_stop_receipt.take();
        let device_reset_observation = self.device_reset_observation.take();
        let device_reset_receipt = self.device_reset_receipt.take();
        let interrupt = core::mem::replace(&mut self.interrupt, GpuInterruptCustodyV1::Unbound);
        let close_state = self.close_state;
        self.close_state = GpuLocalCloseV1::new();
        Self {
            device,
            device_mutated,
            queue_configured,
            controlq,
            queue_stop_receipt,
            device_reset_observation,
            device_reset_receipt,
            interrupt,
            backing_dma: self.backing_dma.take(),
            dma_gate: core::mem::replace(
                &mut self.dma_gate,
                libos_common::dma::EndpointDmaDeviceGate::new(),
            ),
            backing_mapping: self.backing_mapping.take(),
            transport: self.transport.take(),
            graphics_binding: self.graphics_binding.take(),
            transport_query: self.transport_query.take(),
            config_mapping: self.config_mapping.take(),
            close_state,
            virgl_clear: self.virgl_clear.take(),
            virgl_composition: self.virgl_composition.take(),
        }
    }
}

#[allow(
    dead_code,
    reason = "typed quarantine intentionally retains exact rollback authority until process teardown"
)]
struct GpuRollbackQuarantinedV1 {
    generation: u64,
    reason: GpuRollbackStepV1,
    custody: GpuLifecycleCustodyV1,
}

enum GpuLifecycleSlotV1 {
    Vacant,
    Initializing {
        generation: u64,
    },
    Active {
        generation: u64,
        runtime: GpuRuntime,
    },
    Closing {
        generation: u64,
    },
    Closed {
        generation: u64,
        render_path: GpuRenderPathV1,
        receipt: GpuLocalCloseV1,
        composition: Option<CompositionPhysicalClosedReceiptV1>,
    },
    Quarantined(GpuRollbackQuarantinedV1),
}
/// The one closed GPU output that carries frame evidence: the VirGL
/// composition session's physical close (Mac graphics).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ClosedOutputV1(CompositionPhysicalClosedReceiptV1);
impl ClosedOutputV1 {
    pub(crate) fn physical(self) -> libos_common::input_target_window::GpuClosedV1 {
        self.0.physical
    }
    pub(crate) fn composition(self) -> CompositionPhysicalClosedReceiptV1 {
        self.0
    }
}

const GPU_ORPHAN_QUARANTINE_LEDGER_CAPACITY: usize = 2;
static GPU_LIFECYCLE: Mutex<GpuLifecycleSlotV1> = Mutex::new(GpuLifecycleSlotV1::Vacant);
static GPU_LIFECYCLE_NEXT_GENERATION: AtomicU64 = AtomicU64::new(0);
static GPU_ORPHAN_QUARANTINE_LEDGER: Mutex<
    [Option<GpuRollbackQuarantinedV1>; GPU_ORPHAN_QUARANTINE_LEDGER_CAPACITY],
> = Mutex::new([const { None }; GPU_ORPHAN_QUARANTINE_LEDGER_CAPACITY]);

fn mark_gpu_lifecycle_unavailable(_reason: &'static str) {
    GPU_HEALTHY.store(false, Ordering::Release);
    clear_flight_receipts();
    PRESENT_ASYNC_COMPLETION_POLLS.store(0, Ordering::Release);
}

fn fail_stop_preserving_gpu_custody(quarantined: GpuRollbackQuarantinedV1) -> ! {
    mark_gpu_lifecycle_unavailable("gpu_quarantine_ledger_exhausted");
    crate::serial_println!(
        "[GUI][GPU] lifecycle fail-stop generation={} reason={:?}",
        quarantined.generation,
        quarantined.reason
    );
    let _preserved_on_stack = quarantined;
    loop {
        fence(Ordering::SeqCst);
        core::hint::spin_loop();
    }
}

fn retain_orphan_gpu_quarantine(quarantined: GpuRollbackQuarantinedV1) {
    let mut quarantined = Some(quarantined);
    let mut ledger = GPU_ORPHAN_QUARANTINE_LEDGER.lock();
    for entry in ledger.iter_mut() {
        if entry.is_none() {
            *entry = quarantined.take();
            break;
        }
    }
    drop(ledger);
    if let Some(quarantined) = quarantined {
        fail_stop_preserving_gpu_custody(quarantined);
    }
    mark_gpu_lifecycle_unavailable("gpu_orphan_custody_quarantined");
}

fn install_gpu_rollback_quarantine(
    generation: u64,
    reason: GpuRollbackStepV1,
    custody: GpuLifecycleCustodyV1,
) {
    let quarantined = GpuRollbackQuarantinedV1 {
        generation,
        reason,
        custody,
    };
    let mut slot = GPU_LIFECYCLE.lock();
    let owns_slot = matches!(
        &*slot,
        GpuLifecycleSlotV1::Initializing { generation: owner }
            | GpuLifecycleSlotV1::Closing { generation: owner }
            if *owner == generation
    );
    if owns_slot {
        *slot = GpuLifecycleSlotV1::Quarantined(quarantined);
        drop(slot);
    } else {
        drop(slot);
        retain_orphan_gpu_quarantine(quarantined);
    }
    mark_gpu_lifecycle_unavailable("gpu_lifecycle_rollback_quarantined");
}

struct GpuInitAttemptV1 {
    admission: Option<GpuInitAdmissionV1>,
    committed: bool,
    rollback_done: bool,
    custody: GpuLifecycleCustodyV1,
}

impl GpuInitAttemptV1 {
    fn new(admission: GpuInitAdmissionV1) -> Self {
        Self {
            admission: Some(admission),
            committed: false,
            rollback_done: false,
            custody: GpuLifecycleCustodyV1::new(),
        }
    }

    fn bind_device(
        &mut self,
        use_mmio: bool,
        common: *mut VirtioPciCommonCfg,
        mmio_regs: *mut VirtioMmioRegs,
    ) -> bool {
        self.custody.bind_device(use_mmio, common, mmio_regs)
    }

    fn generation(&self) -> Option<u64> {
        self.admission
            .as_ref()
            .map(|admission| admission.generation)
    }

    fn hand_controlq_to_init_runtime(&mut self, runtime: &mut GpuRuntime) -> bool {
        let Some(state) = self.custody.hand_controlq_to_runtime() else {
            return false;
        };
        runtime.controlq_state = state;
        true
    }

    fn reclaim_controlq_from_init_runtime(&mut self, runtime: &mut GpuRuntime) -> bool {
        if self.custody.virgl_clear.is_some() || self.custody.virgl_composition.is_some() {
            return false;
        }
        self.custody.virgl_clear = runtime.virgl_clear.take();
        self.custody.virgl_composition = runtime.virgl_composition.take();
        let state = core::mem::replace(
            &mut runtime.controlq_state,
            GpuControlqStateV1::Invalidated {
                transaction: None,
                reason: GpuControlqFailureV1::ReturnedToInitCustody,
            },
        );
        match self.custody.return_controlq_from_runtime(state) {
            Ok(()) => true,
            Err(state) => {
                self.custody.controlq = GpuControlqCloseCustodyV1::Owned(state);
                false
            }
        }
    }

    fn quarantine(&mut self, reason: GpuRollbackStepV1) {
        let Some(mut admission) = self.admission.take() else {
            retain_orphan_gpu_quarantine(GpuRollbackQuarantinedV1 {
                generation: 0,
                reason,
                custody: self.custody.take_all(),
            });
            self.rollback_done = true;
            return;
        };
        let generation = admission.generation;
        admission.resolve();
        let custody = self.custody.take_all();
        install_gpu_rollback_quarantine(generation, reason, custody);
        self.rollback_done = true;
    }

    fn rollback_once(&mut self) -> bool {
        if self.committed {
            return true;
        }
        if self.rollback_done {
            return false;
        }
        let result = self.custody.close_exact();
        if let Err(step) = result {
            self.quarantine(step);
            return false;
        }
        self.rollback_done = true;
        mark_gpu_lifecycle_unavailable("gpu_init_attempt_rolled_back");
        let Some(mut admission) = self.admission.take() else {
            return false;
        };
        let generation = admission.generation;
        let mut slot = GPU_LIFECYCLE.lock();
        let exact_owner = matches!(
            &*slot,
            GpuLifecycleSlotV1::Initializing { generation: owner } if *owner == generation
        );
        if exact_owner {
            *slot = GpuLifecycleSlotV1::Vacant;
        }
        drop(slot);
        admission.resolve();
        exact_owner
    }

    fn commit_runtime(&mut self, mut runtime: GpuRuntime) -> bool {
        if self.admission.is_none()
            || !self.custody.is_runtime_owned()
            || !runtime.controlq_state.descriptor_reuse_permitted()
        {
            let _reclaimed = self.reclaim_controlq_from_init_runtime(&mut runtime);
            self.quarantine(GpuRollbackStepV1::PublicationInvariant);
            return false;
        }
        let generation = match self.admission.as_ref() {
            Some(admission) => admission.generation,
            None => {
                self.quarantine(GpuRollbackStepV1::PublicationInvariant);
                return false;
            }
        };
        if runtime.lifecycle_generation != generation {
            let _reclaimed = self.reclaim_controlq_from_init_runtime(&mut runtime);
            self.quarantine(GpuRollbackStepV1::PublicationInvariant);
            return false;
        }
        let mut slot = GPU_LIFECYCLE.lock();
        if !matches!(
            &*slot,
            GpuLifecycleSlotV1::Initializing { generation: owner } if *owner == generation
        ) {
            drop(slot);
            let _reclaimed = self.reclaim_controlq_from_init_runtime(&mut runtime);
            self.quarantine(GpuRollbackStepV1::PublicationInvariant);
            return false;
        }
        runtime.lifecycle_custody = Some(self.custody.take_all());
        let Some(mut admission) = self.admission.take() else {
            drop(slot);
            return false;
        };
        admission.resolve();
        *slot = GpuLifecycleSlotV1::Active {
            generation,
            runtime,
        };
        drop(slot);
        reset_health();
        self.committed = true;
        true
    }
}

impl Drop for GpuInitAttemptV1 {
    fn drop(&mut self) {
        if !self.committed && !self.rollback_once() {
            crate::serial_println!("[GUI][GPU] init rollback quarantined; admission closed");
        }
    }
}

impl GpuRuntime {
    fn lifecycle_consistent_active(&self, generation: u64) -> bool {
        self.lifecycle_generation == generation
            && self
                .lifecycle_custody
                .as_ref()
                .is_some_and(GpuLifecycleCustodyV1::is_runtime_owned)
            && !matches!(
                &self.controlq_state,
                GpuControlqStateV1::Indeterminate { .. } | GpuControlqStateV1::Invalidated { .. }
            )
    }

    fn hand_controlq_into_close_custody(&mut self) -> bool {
        let handed = core::mem::replace(
            &mut self.controlq_state,
            GpuControlqStateV1::Invalidated {
                transaction: None,
                reason: GpuControlqFailureV1::HandedToCloseCustody,
            },
        );
        match self.lifecycle_custody.as_mut() {
            Some(custody) => {
                if custody.virgl_clear.is_some() || custody.virgl_composition.is_some() {
                    self.controlq_state = handed;
                    return false;
                }
                custody.virgl_clear = self.virgl_clear.take();
                custody.virgl_composition = self.virgl_composition.take();
                match custody.return_controlq_from_runtime(handed) {
                    Ok(()) => true,
                    Err(handed) => {
                        // The runtime is still the exact controlq owner even
                        // when the lifecycle marker is inconsistent. Preserve
                        // that state in typed custody, then quarantine.
                        custody.controlq = GpuControlqCloseCustodyV1::Owned(handed);
                        false
                    }
                }
            }
            None => {
                self.controlq_state = handed;
                false
            }
        }
    }

    fn take_quarantine_custody(&mut self) -> GpuLifecycleCustodyV1 {
        if let Some(custody) = self.lifecycle_custody.as_mut() {
            if custody.virgl_composition.is_none() {
                custody.virgl_composition = self.virgl_composition.take();
            }
            let custody = custody.take_all();
            self.lifecycle_custody = None;
            return custody;
        }
        let state = core::mem::replace(
            &mut self.controlq_state,
            GpuControlqStateV1::Invalidated {
                transaction: None,
                reason: GpuControlqFailureV1::RetainedWithoutLifecycleCustody,
            },
        );
        let mut custody = GpuLifecycleCustodyV1::new();
        custody.controlq = GpuControlqCloseCustodyV1::Owned(state);
        custody.virgl_clear = self.virgl_clear.take();
        custody.virgl_composition = self.virgl_composition.take();
        custody
    }

    fn shutdown_exact_in_place(
        &mut self,
    ) -> Result<
        (GpuLocalCloseV1, Option<CompositionPhysicalClosedReceiptV1>),
        (GpuRollbackStepV1, GpuLifecycleCustodyV1),
    > {
        mark_gpu_lifecycle_unavailable("gpu_runtime_shutdown_started");
        if self.virgl_composition.as_ref().is_some_and(|s| {
            s.pipeline.observation_mode() == virgl_composition::ObservationMode::DawnDesktop
                && s.blocks_legacy()
        }) && self.cleanup_composition().is_err()
        {
            let custody = self.take_quarantine_custody();
            return Err((GpuRollbackStepV1::ControlqCustodyMissing, custody));
        }
        if !self.hand_controlq_into_close_custody() {
            let custody = self.take_quarantine_custody();
            return Err((GpuRollbackStepV1::ControlqCustodyMissing, custody));
        }
        let result = match self.lifecycle_custody.as_mut() {
            Some(custody) => custody.close_exact(),
            None => Err(GpuRollbackStepV1::PublicationInvariant),
        };
        if let Err(step) = result {
            let custody = self.take_quarantine_custody();
            return Err((step, custody));
        }
        let closed = self.lifecycle_custody.as_ref().unwrap();
        let composition = (|| {
            let session = closed.virgl_composition.as_ref()?.closed_receipt()?;
            let last = session.last_ack?;
            if session.completed_frames != composition_frame_limit_v1(session.observation_mode)
                || !closed.close_state.input_retirement_permitted(true)
                || closed.backing_dma.is_some()
                || closed.backing_mapping.is_some()
                || closed.config_mapping.is_some()
            {
                return None;
            }
            Some(CompositionPhysicalClosedReceiptV1 {
                composition: session,
                physical: libos_common::input_target_window::GpuClosedV1 {
                    lifecycle_generation: self.lifecycle_generation,
                    completed_frames: session.completed_frames,
                    close_steps: 127,
                    unregister_count: 1,
                    cpu_unmapped: 1,
                    last_frame_digest: last.record_digest,
                    dma: closed.dma_gate.observation()?,
                    irq: crate::drivers::input::virtio_input::observe_graphics_irq(true).ok()?,
                },
            })
        })();
        if closed.virgl_composition.as_ref().is_some_and(|s| {
            s.last_ack.is_some_and(|a| {
                a.held.facts.ordinal == composition_frame_limit_v1(s.pipeline.observation_mode())
            })
        }) && composition.is_none()
        {
            let custody = self.take_quarantine_custody();
            return Err((GpuRollbackStepV1::PublicationInvariant, custody));
        }
        let closed_custody = self.lifecycle_custody.take().unwrap();
        Ok((closed_custody.close_state, composition))
    }
}

impl Drop for GpuRuntime {
    fn drop(&mut self) {
        if self.lifecycle_custody.is_none() {
            return;
        }
        if let Err((reason, custody)) = self.shutdown_exact_in_place() {
            retain_orphan_gpu_quarantine(GpuRollbackQuarantinedV1 {
                generation: self.lifecycle_generation,
                reason,
                custody,
            });
        }
    }
}

/// One-shot physical close, retaining the actual returned rollback step after
/// moving its exact custody to quarantine. The caller may not retry an Err.
pub(crate) fn shutdown_exact_observed()
-> Result<(), libos_common::mac_graphics_frame::CloseFailureV1> {
    use libos_common::mac_graphics_frame::CloseFailureV1;
    let (generation, mut runtime) = {
        let mut slot = GPU_LIFECYCLE.lock();
        let current = core::mem::replace(&mut *slot, GpuLifecycleSlotV1::Vacant);
        match current {
            GpuLifecycleSlotV1::Vacant => return Ok(()),
            closed @ GpuLifecycleSlotV1::Closed { .. } => {
                *slot = closed;
                return Ok(());
            }
            GpuLifecycleSlotV1::Active {
                generation,
                runtime,
            } => {
                *slot = GpuLifecycleSlotV1::Closing { generation };
                (generation, runtime)
            }
            other => {
                *slot = other;
                return Err(CloseFailureV1::new(11, 310));
            }
        }
    };
    let render_path = runtime.render_path;
    match runtime.shutdown_exact_in_place() {
        Ok((receipt, composition)) => {
            let mut slot = GPU_LIFECYCLE.lock();
            if matches!(
                &*slot,
                GpuLifecycleSlotV1::Closing { generation: owner } if *owner == generation
            ) {
                *slot = GpuLifecycleSlotV1::Closed {
                    generation,
                    render_path,
                    receipt,
                    composition,
                };
                Ok(())
            } else {
                Err(CloseFailureV1::new(11, 311))
            }
        }
        Err((reason, custody)) => {
            install_gpu_rollback_quarantine(generation, reason, custody);
            Err(reason.close_failure())
        }
    }
}

pub(crate) fn local_retirement_complete() -> bool {
    match &*GPU_LIFECYCLE.lock() {
        GpuLifecycleSlotV1::Closed {
            generation,
            receipt,
            ..
        } => {
            *generation != 0
                && *generation == GPU_LIFECYCLE_NEXT_GENERATION.load(Ordering::Acquire)
                && receipt.input_retirement_permitted(true)
        }
        _ => false,
    }
}

pub(crate) fn closed_output_evidence() -> Option<ClosedOutputV1> {
    match &*GPU_LIFECYCLE.lock() {
        GpuLifecycleSlotV1::Closed {
            generation,
            render_path: GpuRenderPathV1::VirglClearRequired,
            receipt,
            composition: Some(value),
        } if *generation != 0
            && *generation == GPU_LIFECYCLE_NEXT_GENERATION.load(Ordering::Acquire)
            && receipt.input_retirement_permitted(true) =>
        {
            let frames = composition_frame_limit_v1(value.composition.observation_mode);
            let physical = value.physical;
            if value.composition.lifecycle_generation != *generation
                || value.composition.completed_frames != physical.completed_frames
                || value
                    .composition
                    .cleanup_terminal
                    .queue
                    .lifecycle_generation
                    != *generation
                || !value.composition.last_ack.is_some_and(|ack| {
                    ack.held.lifecycle_generation == *generation
                        && ack.held.facts.ordinal == frames
                        && ack.record_digest == physical.last_frame_digest
                })
                || physical.lifecycle_generation != *generation
                || physical.completed_frames != frames
                || physical.close_steps != 127
                || physical.unregister_count != 1
                || physical.cpu_unmapped != 1
                || physical.last_frame_digest.is_zero()
            {
                return None;
            }
            Some(ClosedOutputV1(*value))
        }
        _ => None,
    }
}

enum GpuInitPreflightV1 {
    Ready,
    Active(bool),
    Busy,
    Blocked,
}

/// Validates publication/admission coherence before framebuffer DMA leasing,
/// device mapping, or any other init effect. Inconsistent pre-existing state is
/// moved into typed quarantine rather than being overwritten by re-init.
fn preflight_existing_runtime() -> GpuInitPreflightV1 {
    if GPU_ORPHAN_QUARANTINE_LEDGER
        .lock()
        .iter()
        .any(Option::is_some)
    {
        return GpuInitPreflightV1::Blocked;
    }
    let inconsistent = {
        let mut slot = GPU_LIFECYCLE.lock();
        match &*slot {
            GpuLifecycleSlotV1::Vacant => return GpuInitPreflightV1::Ready,
            GpuLifecycleSlotV1::Initializing { .. } | GpuLifecycleSlotV1::Closing { .. } => {
                return GpuInitPreflightV1::Busy;
            }
            GpuLifecycleSlotV1::Quarantined(_) | GpuLifecycleSlotV1::Closed { .. } => {
                return GpuInitPreflightV1::Blocked;
            }
            GpuLifecycleSlotV1::Active {
                generation,
                runtime,
            } if runtime.lifecycle_consistent_active(*generation) => {
                return GpuInitPreflightV1::Active(GPU_HEALTHY.load(Ordering::Acquire));
            }
            GpuLifecycleSlotV1::Active { generation, .. } => {
                let generation = *generation;
                let current =
                    core::mem::replace(&mut *slot, GpuLifecycleSlotV1::Closing { generation });
                Some((generation, current))
            }
        }
    };
    let Some((generation, GpuLifecycleSlotV1::Active { mut runtime, .. })) = inconsistent else {
        return GpuInitPreflightV1::Blocked;
    };
    let controlq_handed = runtime.hand_controlq_into_close_custody();
    let custody = runtime.take_quarantine_custody();
    install_gpu_rollback_quarantine(
        generation,
        if controlq_handed {
            GpuRollbackStepV1::PublicationInvariant
        } else {
            GpuRollbackStepV1::ControlqCustodyMissing
        },
        custody,
    );
    GpuInitPreflightV1::Blocked
}

/// Normal desktop handoff only. A proof workload or unresolved DMA owner
/// keeps its original lifecycle. Consume exactly the closed desktop generation
/// before acquiring a new 2D session with separately registered pages.
pub(crate) fn recover_dawn_2d(boot_info: *const BootInfo) -> bool {
    let generation = {
        let slot = GPU_LIFECYCLE.lock();
        match &*slot {
            GpuLifecycleSlotV1::Active {
                generation,
                runtime,
            } if runtime.render_path == GpuRenderPathV1::DawnBackdrop => *generation,
            _ => return false,
        }
    };
    if shutdown_exact_observed().is_err() {
        return false;
    }
    {
        let mut slot = GPU_LIFECYCLE.lock();
        if !matches!(&*slot,GpuLifecycleSlotV1::Closed{generation:closed,render_path:GpuRenderPathV1::DawnBackdrop,receipt,..}
            if *closed==generation && generation==GPU_LIFECYCLE_NEXT_GENERATION.load(Ordering::Acquire) && receipt.input_retirement_permitted(true))
        {
            return false;
        }
        *slot = GpuLifecycleSlotV1::Vacant;
    }
    DAWN_DESKTOP_OWNER.store(0, Ordering::Release);
    DAWN_READY_OWNER.store(0, Ordering::Release);
    DAWN_GRAIN_OWNER.store(0, Ordering::Release);
    clear_flight_receipts();
    init(boot_info)
}

pub fn init(boot_info: *const BootInfo) -> bool {
    init_with_render_path(boot_info, GpuRenderPathV1::Cpu2d)
}

/// An explicit VirGL request fails if its feature/capset/clear/readback is
/// unavailable. Existing CPU2D callers keep the current path.
pub fn init_with_render_path(boot_info: *const BootInfo, render_path: GpuRenderPathV1) -> bool {
    init_requested_path(boot_info, render_path, false)
}

/// A desktop can use the same PCI function for 2D if it does not offer VirGL.
/// Strict clear/readback callers continue to require the requested feature.
pub(crate) fn init_dawn_desktop(boot_info: *const BootInfo) -> bool {
    init_requested_path(boot_info, GpuRenderPathV1::DawnBackdrop, true)
}

pub(crate) fn dawn_virgl_selected() -> bool {
    matches!(&*GPU_LIFECYCLE.lock(), GpuLifecycleSlotV1::Active { runtime, .. }
        if runtime.render_path == GpuRenderPathV1::DawnBackdrop)
}

fn init_requested_path(
    boot_info: *const BootInfo,
    render_path: GpuRenderPathV1,
    prefer_virgl: bool,
) -> bool {
    match preflight_existing_runtime() {
        GpuInitPreflightV1::Active(healthy) => {
            let slot = GPU_LIFECYCLE.lock();
            return healthy
                && matches!(&*slot, GpuLifecycleSlotV1::Active { runtime, .. } if runtime.render_path == render_path || (prefer_virgl && runtime.render_path == GpuRenderPathV1::Cpu2d));
        }
        GpuInitPreflightV1::Busy => {
            log_once_fail("existing_runtime_transition_busy");
            return false;
        }
        GpuInitPreflightV1::Blocked => {
            log_once_fail("existing_runtime_quarantined");
            return false;
        }
        GpuInitPreflightV1::Ready => {}
    }
    let Some(admission) = GpuInitAdmissionV1::acquire() else {
        log_once_fail("init_admission_closed");
        return false;
    };
    DAWN_INIT_REASON.store(8, Ordering::Release);
    let mut attempt = GpuInitAttemptV1::new(admission);
    GPU_HEALTHY.store(false, Ordering::Release);
    clear_flight_receipts();
    let Some(boot) = (unsafe { BootInfo::from_ptr(boot_info.cast::<u8>()) }) else {
        log_once_fail("bootinfo_null");
        return false;
    };

    let Ok(pid) = kagiroi_rt::process::getpid() else {
        log_once_fail("gpu_self_pid_unavailable");
        return false;
    };
    let Ok(namespace) = kagiroi_compat_rt::exo_namespace_query(0) else {
        log_once_fail("gpu_self_namespace_unavailable");
        return false;
    };
    let namespace = namespace.pid.raw();
    let actual =
        boot.graphics_transport_descriptor_for_target(pid, namespace, |status, descriptor| {
            attempt.custody.transport_query = Some((status, *descriptor))
        });
    let Ok((entry, descriptor)) = actual else {
        log_once_fail("gpu_bound_transport_unavailable");
        return false;
    };
    let Ok(binding) = boot.iommu_binding_for_endpoint(
        pid,
        namespace,
        entry.endpoint,
        abi::iommu_bootinfo::PURPOSE_DISPLAY,
    ) else {
        return false;
    };
    attempt.custody.graphics_binding = Some(binding);
    attempt.custody.transport = Some(entry);
    attempt.custody.config_mapping = Some(GpuMappingCustodyV1 {
        base_uva: entry.virtual_start as usize,
        len: entry.byte_len as usize,
        borrowed: true,
        confirmed: true,
    });
    let Some(fb) = framebuffer::fb_info() else {
        log_once_fail("fb_info_missing");
        return false;
    };
    if fb.bpp != 32 || PRESENT_FLUSH_ONLY {
        log_once_fail("gpu_cpu_staging_format_or_transfer_contract");
        return false;
    }
    let common = (entry.virtual_start + u64::from(entry.common_offset)) as *mut VirtioPciCommonCfg;
    let notify_base = (entry.virtual_start + u64::from(entry.notify_offset)) as *mut u8;
    let notify_mult = entry.notify_multiplier;
    let notify_len = entry.notify_len;
    let mmio_regs = core::ptr::null_mut();
    let use_mmio = false;
    let mmio_slot: Option<usize> = None;
    let device_id = VIRTIO_DEVICE_ID_GPU;
    if !attempt.bind_device(false, common, mmio_regs) {
        log_once_fail("gpu_device_custody_rebind");
        return false;
    }
    // Inspect the device's read-only offered feature word while holding init
    // admission, before leasing a 3D arena or borrowing an IRQ. Keep the
    // selector as found. Negotiation below rechecks the complete feature set
    // after reset, including VERSION_1 and the registered DMA authority.
    let render_path = if prefer_virgl {
        let offered = unsafe {
            let select = addr_of_mut!((*common).device_feature_select);
            let previous = ptr::read_volatile(select);
            ptr::write_volatile(select, 0);
            let low = ptr::read_volatile(addr_of!((*common).device_feature));
            ptr::write_volatile(select, previous);
            u64::from(low)
        };
        if offered & VIRTIO_GPU_F_VIRGL == 0 {
            DAWN_INIT_REASON.store(5, Ordering::Release);
            GpuRenderPathV1::Cpu2d
        } else {
            render_path
        }
    } else {
        render_path
    };
    let split = virgl_composition::raster::SPLIT && render_path == GpuRenderPathV1::DawnBackdrop;
    let (output_w, output_h, fb_pitch) = if split {
        if GpuRuntime::boot_mapping_bytes().is_none()
            || cfg!(any(
                feature = "dawn-virgl-motion",
                feature = "dawn-virgl-shared"
            ))
        {
            log_once_fail("dawn_fixed_boot_mapping_or_features");
            return false;
        }
        let (w, h) = virgl_composition::raster::OUTPUT;
        let Some((pitch, _)) = dawn_output_for((w, h)) else {
            return false;
        };
        (w, h, pitch)
    } else {
        (fb.width, fb.height, fb.pitch)
    };
    let layout =
        GpuDmaBackingLayoutV1::for_framebuffer(output_w, output_h, fb_pitch).and_then(|layout| {
            if render_path == GpuRenderPathV1::DawnBackdrop {
                let (width, height, stride) = layout.dimensions();
                let candidates = virgl_composition::dawn_backing_candidates(
                    layout.framebuffer_pages(),
                    width,
                    height,
                    stride,
                )?;
                let (index, layout) =
                    GpuDmaBackingLayoutV1::first_fitting(width, height, stride, &candidates)?;
                if split && index!=0 { return None }
                // Which parts the desktop renderer got: a boot without its
                // atlas, boot texture or cursor rows shows here, not on screen.
                crate::serial_println!(
                    "[GUI][GPU] dawn backing layout={} index={} fb={}x{} resource_pages={} total_pages={}",
                    virgl_composition::DAWN_BACKING_NAMES[index],
                    index,
                    width,
                    height,
                    layout.resource_pages(),
                    layout.total_pages()
                );
                Some(layout)
            } else {
                Some(layout)
            }
        });
    let Some(layout) = layout else {
        log_once_fail("gpu_backing_layout_invalid");
        return false;
    };
    let fb_bytes = layout.framebuffer_bytes() as u64;
    let fb_bpp = 4;
    reset_present_stats_for_mode(output_w, output_h);
    let lease = match unsafe { lease_gpu_dma_backing(boot, layout) }.and_then(|lease| {
        lease
            .with_iommu_binding(entry.binding)
            .map_err(|_| libos_common::dma::DmaArenaError::InvalidPartition)
    }) {
        Ok(lease) => lease,
        Err(error) => {
            log_once_fail("gpu_backing_lease_failed");
            crate::serial_println!("[GUI][GPU] backing lease failed: {:?}", error);
            return false;
        }
    };
    // Install the only manager before the registration syscall. Any unknown
    // result keeps the complete allocation and raw gate/IRQ prefix quarantined.
    attempt.custody.backing_dma = Some(GpuDmaManagerCustodyV1::new());
    let registration = {
        let owner = attempt.custody.backing_dma.as_mut().unwrap();
        owner.manager.register_region(lease).map(|region| {
            (
                region.id(),
                region.phys_pfn() << 12,
                region.page_count(),
                *region.capability(),
            )
        })
    };
    let (region_id, dma_base, page_count, dma_cap) = match registration {
        Ok(value) => value,
        Err(libos_common::Error::IOError) => {
            attempt.quarantine(GpuRollbackStepV1::BackingDmaUnregister);
            log_once_fail("gpu_registration_unknown_retained");
            return false;
        }
        Err(_) => {
            let _confirmed_no_registration = attempt.custody.backing_dma.take();
            log_once_fail("gpu_registration_rejected");
            return false;
        }
    };
    attempt.custody.backing_dma.as_mut().unwrap().region_id = region_id;
    let Some(backing) = GpuBackingViewV1::new(layout, VRING_UVA_BASE, dma_base, page_count) else {
        log_once_fail("gpu_registration_layout_retained");
        return false;
    };
    attempt.custody.backing_mapping = Some(GpuMappingCustodyV1 {
        base_uva: backing.cpu_base,
        len: layout.total_pages() * 4096,
        borrowed: false,
        confirmed: false,
    });
    let mapping = {
        let owner = attempt.custody.backing_dma.as_ref().unwrap();
        let caps = owner.manager.registration_page_caps(region_id).unwrap();
        backing.map_pages(caps, |batch, destination| {
            crate::syscall::sys_exo_map_caps(
                batch.as_ptr() as usize,
                batch.len(),
                destination,
                Perm::R | Perm::W | Perm::UC,
            )
        })
    };
    if let Err((mapped, rc)) = mapping {
        attempt.quarantine(GpuRollbackStepV1::BackingMappingUnmap);
        log_once_fail("gpu_backing_mapping_unknown_retained");
        crate::serial_println!(
            "[GUI][GPU] backing map failed mapped={} total={} rc={}",
            mapped,
            layout.total_pages(),
            rc
        );
        return false;
    }
    attempt.custody.backing_mapping.as_mut().unwrap().confirmed = true;
    unsafe {
        ptr::write_bytes(backing.cpu_base as *mut u8, 0, layout.total_pages() * 4096);
    }
    let queue_cpu = backing.queue_cpu();
    let base_phys = backing.queue_dma();
    let fb_base_phys = backing.dma_base;
    let (desc_uva, avail_uva, used_uva, req_uva, resp_uva, req_phys, resp_phys) =
        layout_vring(queue_cpu, base_phys);
    attempt.custody.interrupt = GpuInterruptCustodyV1::BorrowAttempted;
    let Ok((irq, irq_observation)) = crate::drivers::input::virtio_input::borrow_graphics_irq(
        entry.endpoint,
        pid,
        (entry.virtual_start + u64::from(entry.isr_offset)) as usize,
        unsafe { addr_of!((*used_uva).idx) as usize },
        GPU_QUEUE_SIZE,
    ) else {
        log_once_fail("gpu_actual_irq_borrow_unavailable");
        return false;
    };
    attempt.custody.interrupt = GpuInterruptCustodyV1::Bound { entry: irq };
    // Every path, the CPU's included: a QEMU window raises the device's
    // DISPLAY event when it shows. Without this owner the borrowed line
    // reports graphics_irq_configuration_changed and both input devices are
    // disabled, so a CPU-drawn desktop in a window took no key at all.
    if crate::drivers::input::virtio_input::configure_graphics_display(
        entry, output_w, output_h, fb_pitch,
    )
    .is_err()
    {
        log_once_fail("gpu_display_configuration_binding_unknown");
        return false;
    }
    let Some(identity) = libos_common::dma::EndpointDmaIdentityV1::new(
        entry.binding,
        entry.endpoint,
        entry.endpoint_resource,
        entry.endpoint_incarnation,
    ) else {
        log_once_fail("gpu_endpoint_identity_invalid");
        return false;
    };
    if attempt
        .custody
        .dma_gate
        .prepare(
            dma_cap,
            pid,
            namespace,
            identity,
            descriptor.address_space_incarnation,
            irq,
            irq_observation,
        )
        .is_err()
    {
        log_once_fail("gpu_dma_gate_preparation_invalid");
        return false;
    }
    let config_generation = unsafe { ptr::read_volatile(addr_of!((*common).config_generation)) };
    attempt.custody.device_mutated = true;
    let Some(negotiated_features) = negotiate_features_pci(
        common,
        attempt.custody.has_registered_dma_authority(),
        render_path,
    ) else {
        log_once_fail("features_not_accepted");
        return false;
    };
    // EDID is observed during negotiation, not when selecting the lease.
    if split && DISPLAY_MODE_FOLLOWS.load(Ordering::Acquire) {
        log_once_fail("dawn_fixed_scanout_requires_edid_off");
        return false;
    }
    attempt.custody.mark_queue_configured();
    let qsz = setup_queue(
        common,
        queue_cpu as u64,
        base_phys,
        desc_uva as u64,
        avail_uva as u64,
        used_uva as u64,
    );
    if qsz != GPU_QUEUE_SIZE {
        log_once_fail("gpu_exact_control_queue_shape");
        return false;
    }
    let notify_off = unsafe { ptr::read_volatile(addr_of!((*common).queue_notify_off)) };
    if super::transport::validate_pci_notify_address_v1(
        notify_base as usize,
        notify_len as usize,
        notify_off,
        notify_mult,
    )
    .is_err()
        || unsafe { ptr::read_volatile(addr_of!((*common).config_generation)) } != config_generation
    {
        log_once_fail("gpu_notify_or_config_generation_changed");
        return false;
    }
    let driver_ok = unsafe {
        set_status(common, VIRTIO_STATUS_DRIVER_OK);
        fence(Ordering::SeqCst);
        ptr::read_volatile(addr_of!((*common).device_status)) & VIRTIO_STATUS_DRIVER_OK != 0
    };
    if !driver_ok || attempt.custody.dma_gate.enable().is_err() {
        log_once_fail("gpu_driver_or_bus_master_enable_unknown");
        return false;
    }

    let Some(lifecycle_generation) = attempt.generation() else {
        attempt.quarantine(GpuRollbackStepV1::AdmissionOwnerLost);
        log_once_fail("lifecycle_generation_missing");
        return false;
    };
    let mut runtime = GpuRuntime {
        common,
        notify_base,
        notify_mult,
        notify_len,
        mmio_regs,
        use_mmio_notify: use_mmio,
        desc_uva,
        avail_uva,
        used_uva,
        base_uva: queue_cpu,
        base_phys,
        queue_size: qsz,
        driver_avail_idx: 0,
        last_used_idx: 0,
        req_uva,
        resp_uva,
        req_phys,
        resp_phys,
        backing: Some(backing),
        fb_base_uva: backing.cpu_base,
        fb_base_phys,
        fb_bytes: fb_bytes as u32,
        fb_w: output_w,
        fb_h: output_h,
        fb_pitch,
        fb_bpp,
        resource_id: 1,
        scanout_resource_id: 1,
        scanout_w: output_w,
        scanout_h: output_h,
        scanout_win: 0,
        scanout_set: false,
        stage_transfer_submit_ms: 0,
        stage_transfer_resp_ms: 0,
        stage_transfer_bytes: 0,
        stage_flush_submit_ms: 0,
        stage_flush_resp_ms: 0,
        stage_flush_bytes: 0,
        controlq_state: GpuControlqStateV1::Idle,
        controlq_next_fence_id: 0,
        controlq_last_owned_fence_id: 0,
        present_async_pending: None,
        lifecycle_generation,
        lifecycle_custody: None,
        render_path,
        negotiated_features,
        virgl_clear: None,
        virgl_clear_receipt: None,
        dawn_backdrop: None,
        dawn_ui_pixels: alloc::vec::Vec::new(),
        dawn_flight: None,
        dawn_resident_grains: None,
        dawn_trail: alloc::vec::Vec::new(),
        dawn_boot_resident: None,
        dawn_pending_damage: None,
        virgl_caps_v1: None,
        virgl_composition: None,
    };

    if use_mmio {
        if let Some(slot) = mmio_slot {
            unsafe {
                let status = ptr::read_volatile(addr_of!((*mmio_regs).status));
                crate::serial_println!("[GUI][GPU] mmio slot={} status=0x{:02x}", slot, status);
            }
        }
    } else {
        unsafe {
            ptr::write_volatile(addr_of_mut!((*common).queue_select), 0);
            let notify_off = ptr::read_volatile(addr_of!((*common).queue_notify_off));
            let status = ptr::read_volatile(addr_of!((*common).device_status));
            crate::serial_println!(
                "[GUI][GPU] cfg status=0x{:02x} notify_off={} notify_mul=0x{:x} notify_len={}",
                status,
                notify_off,
                notify_mult,
                notify_len
            );
        }
    }

    if !attempt.custody.is_pre_runtime_ready()
        || !attempt.hand_controlq_to_init_runtime(&mut runtime)
    {
        attempt.quarantine(GpuRollbackStepV1::ControlqCustodyMissing);
        log_once_fail("controlq_init_handoff_failed");
        return false;
    }

    // Init sequence
    if render_path != GpuRenderPathV1::Cpu2d && !runtime.run_virgl_clear_readback() {
        if !attempt.reclaim_controlq_from_init_runtime(&mut runtime) {
            attempt.quarantine(GpuRollbackStepV1::ControlqCustodyMissing);
        }
        log_once_fail(if render_path == GpuRenderPathV1::DawnBackdrop {
            "dawn_backdrop_readback_unavailable"
        } else {
            "virgl_clear_readback_unknown_or_unavailable"
        });
        return false;
    }
    // A display that changes mode starts at the size its device asks for
    // (`xres`/`yres`), inside the reservation. The CPU renderer's resource
    // takes the whole reservation and shows that part of it; the GPU
    // renderer's output is made with that size.
    let preferred = runtime.display_info_mode();
    let reserved = (runtime.fb_w, runtime.fb_h);
    let start_mode = preferred
        .filter(|_| DISPLAY_MODE_FOLLOWS.load(Ordering::Acquire))
        .and_then(|requested| display_mode_within(requested, runtime.display_reservation()?))
        .filter(|mode| *mode != reserved);
    let mut initial_mode = None;
    if let Some(mode) = start_mode
        && runtime.render_path == GpuRenderPathV1::DawnBackdrop
        && runtime.set_dawn_output_geometry(mode)
    {
        initial_mode = Some(mode);
    }
    let resource_ready = preferred.is_some()
        && runtime.cmd_resource_create_2d()
        && runtime.cmd_resource_attach_backing_1();
    if resource_ready
        && runtime.render_path == GpuRenderPathV1::Cpu2d
        && let Some(mode) = start_mode
    {
        (runtime.fb_w, runtime.fb_h) = mode;
        initial_mode = Some(mode);
    }
    if let Some(mode) = initial_mode {
        crate::serial_println!(
            "[GUI][GPU] display mode at start {}x{} reserved={}x{}",
            mode.0,
            mode.1,
            reserved.0,
            reserved.1
        );
    }
    if !resource_ready || !runtime.cmd_set_scanout() {
        if !attempt.reclaim_controlq_from_init_runtime(&mut runtime) {
            attempt.quarantine(GpuRollbackStepV1::ControlqCustodyMissing);
        }
        log_once_fail("init_sequence_failed");
        return false;
    }

    // Kick a first full present to confirm
    let full = VirtioGpuRect {
        x: 0,
        y: 0,
        width: runtime.fb_w,
        height: runtime.fb_h,
    };
    if !runtime.copy_framebuffer_damage_to_staging(full) || !runtime.cmd_transfer_flush(full) {
        if !attempt.reclaim_controlq_from_init_runtime(&mut runtime) {
            attempt.quarantine(GpuRollbackStepV1::ControlqCustodyMissing);
        }
        log_once_fail("initial_present_failed");
        return false;
    }

    if !attempt.commit_runtime(runtime) {
        log_once_fail("runtime_publication_invariant");
        return false;
    }
    if let Some((width, height)) = initial_mode {
        framebuffer::set_display_mode(width, height);
    }
    DISPLAY_MODE_FROM_INIT.store(initial_mode.is_some(), Ordering::Release);
    crate::serial_println!(
        "[GUI][GPU] init ok did=0x{:04x} fb={}x{} bytes=0x{:x}",
        device_id,
        output_w,
        output_h,
        fb_bytes
    );
    true
}

#[cfg(test)]
mod gpu_lifecycle_close_tests {
    use super::*;
    use alloc::boxed::Box;
    mod input_admission {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/drivers/input/virtio_input/bound_input_contract.rs"
        ));
    }

    static GPU_LIFECYCLE_TEST_LOCK: Mutex<()> = Mutex::new(());
    #[test]
    fn cpu_mapping_close_keeps_failed_owner_and_carries_actual_errno() {
        use core::cell::Cell;
        for (step, stage) in [
            (GpuRollbackStepV1::BackingMappingUnmap, 267),
            (GpuRollbackStepV1::ConfigMappingUnmap, 268),
        ] {
            for raw_return in [-abi::errno::ENOMEM, -abi::errno::EBUSY, isize::MIN] {
                let calls = Cell::new(0);
                let mut custody = Some(GpuMappingCustodyV1::new(0x1000, 0x2000));
                let error = GpuLifecycleCustodyV1::close_mapping_exact_with(
                    &mut custody,
                    step,
                    |base, len| {
                        assert_eq!((base, len), (0x1000, 0x2000));
                        calls.set(calls.get() + 1);
                        Err(kagiroi_compat_rt::MunmapFailureV1 {
                            raw_return,
                            error: libos_common::Error::IOError,
                        })
                    },
                )
                .unwrap_err();
                assert_eq!(calls.get(), 1);
                assert_eq!(custody, Some(GpuMappingCustodyV1::new(0x1000, 0x2000)));
                let failure = error.close_failure();
                if raw_return == isize::MIN {
                    assert_eq!(failure.stage, 11);
                    assert_eq!(failure.reason, if stage == 267 { 316 } else { 317 });
                } else {
                    assert_eq!(failure.stage, stage);
                    assert_eq!(failure.reason, raw_return as i32 as u32);
                }
            }
            for (confirmed, len, expected) in [(false, 4096, 0), (true, 0, 1)] {
                let mut custody = Some(GpuMappingCustodyV1 {
                    base_uva: 4096,
                    len,
                    confirmed,
                    borrowed: false,
                });
                let error =
                    GpuLifecycleCustodyV1::close_mapping_exact_with(&mut custody, step, |_, _| {
                        panic!("precondition rejection must not unmap")
                    })
                    .unwrap_err()
                    .close_failure();
                assert_eq!(error.stage, 11);
                assert_eq!(
                    error.reason,
                    if stage == 267 {
                        312 + expected
                    } else {
                        314 + expected
                    }
                );
                assert!(custody.is_some());
            }
            let calls = Cell::new(0);
            let mut custody = Some(GpuMappingCustodyV1::new(0x1000, 0x2000));
            GpuLifecycleCustodyV1::close_mapping_exact_with(&mut custody, step, |_, _| {
                calls.set(calls.get() + 1);
                Ok(())
            })
            .unwrap();
            assert!(custody.is_none());
            GpuLifecycleCustodyV1::close_mapping_exact_with(&mut custody, step, |_, _| {
                panic!("closed owner cannot issue another syscall")
            })
            .unwrap();
            assert_eq!(calls.get(), 1);
            let mut custody = Some(GpuMappingCustodyV1 {
                base_uva: 4096,
                len: 0,
                confirmed: true,
                borrowed: true,
            });
            GpuLifecycleCustodyV1::close_mapping_exact_with(&mut custody, step, |_, _| {
                panic!("borrowed mapping must retain the parent's physical grant")
            })
            .unwrap();
            assert!(custody.is_none());
        }
    }
    #[test]
    fn interaction_closed_slot_keeps_mode_count_and_cpu2d_has_no_closed_output() {
        let _guard = GPU_LIFECYCLE_TEST_LOCK.lock();
        let _cleanup = GpuLifecycleTestSlotCleanup;
        let original = super::composition_runtime_tests::closed_receipt_fixture_for_mode(
            virgl_composition::ObservationMode::Interaction12,
        );
        let generation = original.physical.lifecycle_generation;
        GPU_LIFECYCLE_NEXT_GENERATION.store(generation, Ordering::Release);
        let mut receipt = GpuLocalCloseV1::new();
        while receipt.begin_step().unwrap().is_some() {
            receipt.finish_step(true);
        }
        for defect in 0..8 {
            let mut composition = original;
            match defect {
                0 => {}
                1 => {
                    composition.composition.observation_mode =
                        virgl_composition::ObservationMode::Baseline3
                }
                2 => composition.composition.completed_frames = 3,
                3 => composition.physical.completed_frames = 3,
                4 => {
                    composition
                        .composition
                        .last_ack
                        .as_mut()
                        .unwrap()
                        .held
                        .facts
                        .ordinal = 3
                }
                5 => composition.physical.close_steps ^= 1,
                6 => composition.physical.unregister_count = 2,
                _ => composition.physical.cpu_unmapped = 0,
            }
            *GPU_LIFECYCLE.lock() = GpuLifecycleSlotV1::Closed {
                generation,
                render_path: GpuRenderPathV1::VirglClearRequired,
                receipt,
                composition: Some(composition),
            };
            if defect == 0 {
                assert_eq!(closed_output_evidence(), Some(ClosedOutputV1(original)));
            } else {
                assert!(closed_output_evidence().is_none(), "defect {defect}");
            }
        }
        // CPU2D has no frame session, so its close carries no output evidence.
        for composition in [None, Some(original)] {
            *GPU_LIFECYCLE.lock() = GpuLifecycleSlotV1::Closed {
                generation,
                render_path: GpuRenderPathV1::Cpu2d,
                receipt,
                composition,
            };
            assert!(closed_output_evidence().is_none());
        }
    }
    #[test]
    fn virgl_closed_slot_admits_same_input_stop_obligation() {
        let _guard = GPU_LIFECYCLE_TEST_LOCK.lock();
        let _cleanup = GpuLifecycleTestSlotCleanup;
        let composition = super::composition_runtime_tests::closed_receipt_fixture_for_input_stop();
        let generation = composition.physical.lifecycle_generation;
        GPU_LIFECYCLE_NEXT_GENERATION.store(generation, Ordering::Release);
        let mut receipt = GpuLocalCloseV1::new();
        while receipt.begin_step().unwrap().is_some() {
            receipt.finish_step(true);
        }
        *GPU_LIFECYCLE.lock() = GpuLifecycleSlotV1::Closed {
            generation,
            render_path: GpuRenderPathV1::VirglClearRequired,
            receipt,
            composition: Some(composition),
        };
        assert!(local_retirement_complete());
        assert!(
            input_admission::graphics_retirement_ready(
                true,
                true,
                local_retirement_complete(),
                closed_output_evidence().map(ClosedOutputV1::physical)
            ),
            "actual VirGL Closed slot must satisfy the current GPU output obligation"
        );
    }
    #[test]
    fn closed_output_rejects_wrong_mode_ambiguous_missing_and_stale_input_admission() {
        let _guard = GPU_LIFECYCLE_TEST_LOCK.lock();
        let _cleanup = GpuLifecycleTestSlotCleanup;
        let original = super::composition_runtime_tests::closed_receipt_fixture_for_input_stop();
        let current = original.physical.lifecycle_generation;
        GPU_LIFECYCLE_NEXT_GENERATION.store(current, Ordering::Release);
        let mut complete = GpuLocalCloseV1::new();
        while complete.begin_step().unwrap().is_some() {
            complete.finish_step(true);
        }
        for defect in 0..11 {
            let mut generation = current;
            let mut mode = GpuRenderPathV1::VirglClearRequired;
            let mut composition = Some(original);
            let mut receipt = complete;
            match defect {
                0 => mode = GpuRenderPathV1::Cpu2d,
                1 => composition = None,
                2 => generation = 0,
                3 => generation = current - 1,
                4 => composition.as_mut().unwrap().physical.lifecycle_generation += 1,
                5 => {
                    composition
                        .as_mut()
                        .unwrap()
                        .composition
                        .lifecycle_generation += 1
                }
                6 => receipt = GpuLocalCloseV1::new(),
                7 => {
                    composition
                        .as_mut()
                        .unwrap()
                        .composition
                        .cleanup_terminal
                        .queue
                        .lifecycle_generation += 1
                }
                8 => {
                    composition
                        .as_mut()
                        .unwrap()
                        .composition
                        .last_ack
                        .as_mut()
                        .unwrap()
                        .held
                        .lifecycle_generation += 1
                }
                9 => composition.as_mut().unwrap().physical.completed_frames = 2,
                _ => {
                    composition.as_mut().unwrap().physical.last_frame_digest =
                        abi::proof::Digest256::zero()
                }
            }
            *GPU_LIFECYCLE.lock() = GpuLifecycleSlotV1::Closed {
                generation,
                render_path: mode,
                receipt,
                composition,
            };
            assert!(closed_output_evidence().is_none(), "defect {defect}");
            assert!(!input_admission::graphics_retirement_ready(
                true,
                true,
                local_retirement_complete(),
                closed_output_evidence().map(ClosedOutputV1::physical)
            ));
        }
        *GPU_LIFECYCLE.lock() = GpuLifecycleSlotV1::Closed {
            generation: current,
            render_path: GpuRenderPathV1::VirglClearRequired,
            receipt: complete,
            composition: Some(original),
        };
        assert_eq!(closed_composition_evidence(), Some(original));
        let output = closed_output_evidence().map(ClosedOutputV1::physical);
        assert!(input_admission::graphics_retirement_ready(
            true, true, true, output
        ));
        assert!(!input_admission::graphics_retirement_ready(
            true, false, true, output
        ));
        assert!(!input_admission::graphics_retirement_ready(
            true, true, false, output
        ));
        assert!(!input_admission::graphics_retirement_ready(
            true, true, true, None
        ));
        assert!(input_admission::graphics_retirement_ready(
            false, false, false, None
        ));
    }

    struct GpuLifecycleTestSlotCleanup;

    impl Drop for GpuLifecycleTestSlotCleanup {
        fn drop(&mut self) {
            let mut slot = GPU_LIFECYCLE.lock();
            let mut retained = core::mem::replace(&mut *slot, GpuLifecycleSlotV1::Vacant);
            if let GpuLifecycleSlotV1::Active { runtime, .. } = &mut retained {
                // Test assertion failures must not dereference scripted device
                // storage after it is dropped or contaminate the orphan ledger.
                runtime.lifecycle_custody = None;
            }
            drop(slot);
            drop(retained);
            reset_health();
        }
    }

    fn runtime_with_scripted_reset(
        generation: u64,
        registers: &mut GpuScriptedPciResetRegistersV1,
    ) -> GpuRuntime {
        let mut custody = GpuLifecycleCustodyV1::new();
        custody.device = GpuDevicePointerCustodyV1::ScriptedPci {
            registers: registers as *mut GpuScriptedPciResetRegistersV1 as usize,
        };
        custody.device_mutated = true;
        custody.mark_queue_configured();
        let controlq_state = custody
            .hand_controlq_to_runtime()
            .expect("scripted lifecycle must transfer exact controlq custody");
        GpuRuntime {
            common: core::ptr::null_mut(),
            notify_base: core::ptr::null_mut(),
            notify_mult: 0,
            notify_len: 0,
            mmio_regs: core::ptr::null_mut(),
            use_mmio_notify: false,
            desc_uva: core::ptr::null_mut(),
            avail_uva: core::ptr::null_mut(),
            used_uva: core::ptr::null_mut(),
            base_uva: 0,
            base_phys: 0,
            queue_size: GPU_QUEUE_SIZE,
            driver_avail_idx: 0,
            last_used_idx: 0,
            req_uva: core::ptr::null_mut(),
            resp_uva: core::ptr::null_mut(),
            req_phys: 0,
            resp_phys: 0,
            backing: None,
            fb_base_uva: 0,
            fb_base_phys: 0,
            fb_bytes: 0,
            fb_w: 0,
            fb_h: 0,
            fb_pitch: 0,
            fb_bpp: 0,
            resource_id: 0,
            scanout_resource_id: 0,
            scanout_w: 0,
            scanout_h: 0,
            scanout_win: 0,
            scanout_set: false,
            stage_transfer_submit_ms: 0,
            stage_transfer_resp_ms: 0,
            stage_transfer_bytes: 0,
            stage_flush_submit_ms: 0,
            stage_flush_resp_ms: 0,
            stage_flush_bytes: 0,
            controlq_state,
            controlq_next_fence_id: 0,
            controlq_last_owned_fence_id: 0,
            present_async_pending: None,
            lifecycle_generation: generation,
            lifecycle_custody: Some(custody),
            render_path: GpuRenderPathV1::Cpu2d,
            negotiated_features: VIRTIO_F_VERSION_1 | VIRTIO_F_ACCESS_PLATFORM,
            virgl_clear: None,
            virgl_clear_receipt: None,
            dawn_backdrop: None,
            dawn_ui_pixels: alloc::vec::Vec::new(),
            dawn_flight: None,
            dawn_resident_grains: None,
            dawn_trail: alloc::vec::Vec::new(),
            dawn_boot_resident: None,
            dawn_pending_damage: None,
            virgl_caps_v1: None,
            virgl_composition: None,
        }
    }

    fn install_scripted_runtime(generation: u64, registers: &mut GpuScriptedPciResetRegistersV1) {
        GPU_LIFECYCLE_NEXT_GENERATION.store(generation, Ordering::Release);
        let mut slot = GPU_LIFECYCLE.lock();
        assert!(matches!(&*slot, GpuLifecycleSlotV1::Vacant));
        *slot = GpuLifecycleSlotV1::Active {
            generation,
            runtime: runtime_with_scripted_reset(generation, registers),
        };
    }

    #[test]
    fn closed_generation_zero_or_previous_never_reopens_admission_and_vacant_is_not_retired() {
        let _test_guard = GPU_LIFECYCLE_TEST_LOCK.lock();
        let _slot_cleanup = GpuLifecycleTestSlotCleanup;
        assert!(!local_retirement_complete());
        GPU_LIFECYCLE_NEXT_GENERATION.store(70_000, Ordering::Release);
        let mut receipt = GpuLocalCloseV1::new();
        while receipt.begin_step().unwrap().is_some() {
            receipt.finish_step(true);
        }
        for generation in [0, 69_999, 70_000] {
            *GPU_LIFECYCLE.lock() = GpuLifecycleSlotV1::Closed {
                generation,
                render_path: GpuRenderPathV1::Cpu2d,
                receipt,
                composition: None,
            };
            assert!(matches!(
                preflight_existing_runtime(),
                GpuInitPreflightV1::Blocked
            ));
            assert!(GpuInitAdmissionV1::acquire().is_none());
            assert!(!init(core::ptr::null()));
            assert_eq!(local_retirement_complete(), generation == 70_000);
            assert!(closed_output_evidence().is_none());
        }
    }

    #[test]
    fn bounded_reset_observation_reports_delayed_zero_and_exhaustion() {
        let mut delayed_reads = 0u16;
        let delayed = observe_gpu_reset_zero_bounded_v1(GpuResetZeroTransportV1::PciModern, || {
            delayed_reads += 1;
            if delayed_reads == 4 {
                0
            } else {
                VIRTIO_STATUS_DRIVER_OK as u32
            }
        });
        assert_eq!(
            delayed,
            GpuResetZeroObservationV1::ObservedZero {
                transport: GpuResetZeroTransportV1::PciModern,
                polls: 4,
            }
        );

        let exhausted =
            observe_gpu_reset_zero_bounded_v1(GpuResetZeroTransportV1::MmioModern, || {
                VIRTIO_STATUS_DRIVER_OK as u32
            });
        assert_eq!(
            exhausted,
            GpuResetZeroObservationV1::Exhausted {
                transport: GpuResetZeroTransportV1::MmioModern,
                polls: GPU_RESET_ZERO_OBSERVATION_POLLS_V1,
                last_status: VIRTIO_STATUS_DRIVER_OK as u32,
            }
        );
    }

    #[test]
    fn production_lifecycle_slot_accepts_delayed_reset_zero() {
        let _test_guard = GPU_LIFECYCLE_TEST_LOCK.lock();
        let mut registers = Box::new(GpuScriptedPciResetRegistersV1::new(3, false));
        let _slot_cleanup = GpuLifecycleTestSlotCleanup;
        install_scripted_runtime(70_001, &mut registers);

        assert_eq!(shutdown_exact_observed(), Ok(()));
        assert_eq!(registers.reset_reads, 4);
        assert!(registers.reset_requested);
        assert_eq!(registers.common.device_status, 0);
        assert_eq!(registers.common.queue_enable, 0);
        assert!(matches!(
            &*GPU_LIFECYCLE.lock(),
            GpuLifecycleSlotV1::Closed { .. }
        ));
        assert!(local_retirement_complete());
    }

    #[test]
    fn production_lifecycle_slot_quarantines_never_zero_reset() {
        let _test_guard = GPU_LIFECYCLE_TEST_LOCK.lock();
        let mut registers = Box::new(GpuScriptedPciResetRegistersV1::new(0, true));
        let _slot_cleanup = GpuLifecycleTestSlotCleanup;
        install_scripted_runtime(70_002, &mut registers);

        assert_eq!(
            shutdown_exact_observed(),
            Err(libos_common::mac_graphics_frame::CloseFailureV1::new(
                11, 303
            ))
        );
        assert_eq!(registers.reset_reads, GPU_RESET_ZERO_OBSERVATION_POLLS_V1);
        let slot = GPU_LIFECYCLE.lock();
        let GpuLifecycleSlotV1::Quarantined(quarantined) = &*slot else {
            panic!("never-zero reset must retain exact custody in quarantine");
        };
        assert_eq!(quarantined.generation, 70_002);
        assert_eq!(quarantined.reason, GpuRollbackStepV1::DeviceResetReadback);
        // Drop the borrowed slot before the canonical getter takes its lock.
        assert_eq!(
            quarantined.custody.device_reset_observation,
            Some(GpuResetZeroObservationV1::Exhausted {
                transport: GpuResetZeroTransportV1::PciModern,
                polls: GPU_RESET_ZERO_OBSERVATION_POLLS_V1,
                last_status: VIRTIO_STATUS_DRIVER_OK as u32,
            })
        );
        assert_eq!(quarantined.custody.device_reset_receipt, None);
        assert_eq!(
            quarantined.custody.queue_stop_receipt,
            Some(GpuQueueStopReceiptV1::PciAwaitingDeviceReset)
        );
        drop(slot);
        assert!(closed_output_evidence().is_none());
    }

    #[test]
    fn pci_reset_precedes_read_only_queue_disable_and_inconsistent_receipt_cannot_replay() {
        let mut common: VirtioPciCommonCfg = unsafe { core::mem::zeroed() };
        common.device_status = VIRTIO_STATUS_DRIVER_OK;
        common.queue_enable = 1;
        let mut custody = GpuLifecycleCustodyV1::new();
        assert!(custody.bind_device(false, &mut common, core::ptr::null_mut()));
        custody.device_mutated = true;
        custody.mark_queue_configured();

        assert_eq!(
            custody.close_exact(),
            Err(GpuRollbackStepV1::QueueDisableReadback)
        );
        assert_eq!(
            custody.close_state.state,
            GpuLifecycleCloseStateV1::DeviceReset
        );
        assert!(matches!(
            &custody.queue_stop_receipt,
            Some(GpuQueueStopReceiptV1::PciAwaitingDeviceReset)
        ));
        assert!(matches!(
            &custody.device_reset_receipt,
            Some(GpuDeviceResetReceiptV1::PciResetReadbackZero)
        ));
        assert_eq!(
            custody.device_reset_observation,
            Some(GpuResetZeroObservationV1::ObservedZero {
                transport: GpuResetZeroTransportV1::PciModern,
                polls: 1,
            })
        );
        let status = unsafe { ptr::read_volatile(addr_of!(common.device_status)) };
        let queue_enable = unsafe { ptr::read_volatile(addr_of!(common.queue_enable)) };
        assert_eq!(status, 0);
        assert_eq!(queue_enable, 1, "GPU must never write queue_enable=0");

        // A later hardware change cannot turn the unknown close into a fresh
        // attempt. Keep the first receipt and require quarantine.
        common.queue_enable = 0;
        assert_eq!(
            unsafe { ptr::read_volatile(addr_of!(common.queue_enable)) },
            0
        );
        assert_eq!(
            custody.close_exact(),
            Err(GpuRollbackStepV1::PublicationInvariant)
        );
        assert!(!custody.close_state.input_retirement_permitted(true));
        assert!(matches!(
            &custody.queue_stop_receipt,
            Some(GpuQueueStopReceiptV1::PciAwaitingDeviceReset)
        ));
    }

    #[test]
    fn mmio_queue_ready_zero_is_written_and_read_back_before_device_reset() {
        let mut regs: VirtioMmioRegs = unsafe { core::mem::zeroed() };
        regs.queue_ready = 1;
        regs.status = VIRTIO_STATUS_DRIVER_OK as u32;
        let mut custody = GpuLifecycleCustodyV1::new();
        assert!(custody.bind_device(true, core::ptr::null_mut(), &mut regs));
        custody.device_mutated = true;
        custody.mark_queue_configured();

        assert_eq!(custody.close_exact(), Ok(()));
        let queue_ready = unsafe { ptr::read_volatile(addr_of!(regs.queue_ready)) };
        let status = unsafe { ptr::read_volatile(addr_of!(regs.status)) };
        assert_eq!(queue_ready, 0);
        assert_eq!(status, 0);
        assert!(matches!(
            &custody.queue_stop_receipt,
            Some(GpuQueueStopReceiptV1::MmioDisabledReadbackZero)
        ));
        assert!(matches!(
            &custody.device_reset_receipt,
            Some(GpuDeviceResetReceiptV1::MmioResetReadbackZero)
        ));
        assert_eq!(
            custody.device_reset_observation,
            Some(GpuResetZeroObservationV1::ObservedZero {
                transport: GpuResetZeroTransportV1::MmioModern,
                polls: 1,
            })
        );
    }
}
