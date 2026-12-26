//! Boot-owned, coherent PCI request queue. PROBE discovers reserved regions;
//! Exact resource callers own domain/binding authority; transport readiness
//! alone never enables user DMA or publishes hardware enforcement.
use crate::arch::aarch64::{
    paging,
    pci::{self, IommuControllerAccess, PciHeader},
    timer,
};
use crate::iommu::activation_denied::{DeniedWindow, SealedDenied};
use crate::iommu::activation_fault::{
    ActivationFaultScopeV2, ActivationFaultWindowV2, SealedActivationNoFaultV2,
};
use crate::iommu::backend::{
    IommuActivationHealthV2, IommuActivationInvalidationV2, IommuCommandEffectV2,
    IommuCommandIdentityV2, IommuCommandResultV2, IommuProbeRequestV2, IommuQueueRequestV2,
};
use crate::iommu::virtio_fault::{
    DiagnosticFaultExpectationV2, DiagnosticFaultRejectionV1, DiagnosticFaultSnapshotV2,
    DiagnosticFaultWindowV2, FAULT_BYTES, FAULT_SLOTS, FaultLayout, FaultQueueState,
    SealedDiagnosticFaultAuditV2, layout_after,
};
use crate::iommu::virtio_mapping::{
    ExactRouteLedger, encode_mapping_command, require_cleanup_capacity,
};
use crate::iommu::virtio_probe::{
    PROBE_PREFIX_BYTES, ReservedRegion, classify_probe_completion, encode_probe,
    parse_reserved_regions,
};
use crate::iommu::virtio_protocol::{
    QueueLaneStateV2, VirtioConfigBoundsV2, command_slot_identity_v2, finish_backend_command_v2,
};
use crate::iommu::virtio_queue::{
    QueueLayoutV2, QueuePageCustodyStateV2, QueuePageDropActionV2, QueuePageQuarantineReasonV2,
    VringDesc, VringUsedElem, queue_layout_v2,
};
use crate::memory::allocator_provenance_core::AllocationIdentityV1;
use abi::{iommu::IommuError, proof::Digest256};
use alloc::vec::Vec;
use core::{
    num::NonZeroU64,
    ptr,
    sync::atomic::{Ordering, fence},
};
use sha2::{Digest, Sha256};

const DRIVER_OK: u8 = 4;
const FAILED: u8 = 128;
const NEEDS_RESET: u8 = 64;
const REQUIRED_FEATURES: u64 = (1 << 32) | (1 << 2) | (1 << 4) | (1 << 6);
const OPTIONAL_FEATURES: u64 = (1 << 0) | (1 << 1) | (1 << 5);
const MAX_QUEUE_BYTES: usize = 128 * 1024;

#[derive(Debug)]
struct QuarantinedPages {
    identities: Vec<AllocationIdentityV1>,
    reason: QueuePageQuarantineReasonV2,
}
static QUARANTINE: crate::sync::Mutex<Option<QuarantinedPages>> = crate::sync::Mutex::new(None);

/// Owns the allocator identities, not just their physical addresses. The PCI
/// adapter can enable only the controller for which queue readback completed.
pub(crate) struct QueueMemory {
    identities: Vec<AllocationIdentityV1>,
    layout: QueueLayoutV2,
    base: u64,
    size: u16,
    ready_controller: Option<PciHeader>,
    custody: QueuePageCustodyStateV2,
}
impl QueueMemory {
    fn allocate(layout: QueueLayoutV2, size: u16) -> Result<Self, IommuError> {
        let pages = layout.total_bytes.div_ceil(4096);
        let identities = paging::alloc_user_pages_contiguous_typed(pages)
            .map_err(|_| IommuError::JournalFull)?;
        let base = identities
            .first()
            .ok_or(IommuError::JournalFull)?
            .physical_start();
        let owner = Self {
            identities,
            layout,
            base,
            size,
            ready_controller: None,
            custody: QueuePageCustodyStateV2::HostOwned,
        };
        if owner.identities.len() != pages
            || owner.identities.iter().enumerate().any(|(i, id)| {
                id.physical_start() != base + i as u64 * 4096 || id.byte_len() != 4096
            })
        {
            return Err(IommuError::TransportInvalidated);
        }
        Ok(owner)
    }
    fn pa(&self, offset: usize) -> u64 {
        self.base + offset as u64
    }
    fn va(&self, offset: usize) -> *mut u8 {
        paging::phys_to_virt(self.pa(offset))
    }
    pub(crate) fn ready_for_controller(&self, header: PciHeader) -> bool {
        self.ready_controller == Some(header)
            && self.custody == QueuePageCustodyStateV2::DeviceMayAccess
            && !self.identities.is_empty()
    }
    fn quarantine(&mut self, reason: QueuePageQuarantineReasonV2) {
        let mut slot = QUARANTINE.lock();
        if slot.is_some() {
            panic!("IOMMU queue quarantine owner already occupied");
        }
        *slot = Some(QuarantinedPages {
            identities: core::mem::take(&mut self.identities),
            reason,
        });
    }
}
impl Drop for QueueMemory {
    fn drop(&mut self) {
        match self.custody.take_drop_action() {
            Some(QueuePageDropActionV2::ReturnToAllocator) => {
                while let Some(identity) = self.identities.last().copied() {
                    if !paging::free_userhi12_page_exact(identity) {
                        self.quarantine(QueuePageQuarantineReasonV2::AllocatorUnavailable);
                        return;
                    }
                    self.identities.pop();
                }
            }
            Some(QueuePageDropActionV2::Quarantine(reason)) => self.quarantine(reason),
            None => {}
        }
    }
}

struct Deadline {
    end: u64,
    polls: u32,
}
impl Deadline {
    fn new() -> Result<Self, IommuError> {
        let ticks = timer::read_cntfrq()
            .checked_div(10)
            .filter(|n| *n != 0)
            .ok_or(IommuError::TransportInvalidated)?;
        Ok(Self {
            end: timer::read_cntpct()
                .checked_add(ticks)
                .ok_or(IommuError::TransportInvalidated)?,
            polls: 0,
        })
    }
    fn elapsed(&mut self) -> bool {
        self.polls += 1;
        self.polls >= 5_000_000 || timer::read_cntpct() >= self.end
    }
}

/// DTB already attested coherent DMA for this controller. These barriers order
/// distinct agents; volatile alone is not an ownership-transfer primitive.
fn dma_release() {
    fence(Ordering::Release);
    unsafe {
        core::arch::asm!("dmb oshst", options(nostack, preserves_flags));
    }
}
fn dma_acquire() {
    unsafe {
        core::arch::asm!("dmb oshld", options(nostack, preserves_flags));
    }
    fence(Ordering::Acquire);
}
fn device_barrier() {
    unsafe {
        core::arch::asm!("dsb osh", options(nostack, preserves_flags));
    }
}

pub(in crate::iommu) struct Transport {
    controller: IommuControllerAccess,
    common: *mut u8,
    notify: Option<*mut u16>,
    memory: Option<QueueMemory>,
    probe_size: u32,
    lane: QueueLaneStateV2,
    last_used: u16,
    closed: bool,
    domain_bounds: (u32, u32),
    reserved_detaches: usize,
    reserved_unmaps: usize,
    fault_layout: Option<FaultLayout>,
    faults: FaultQueueState,
    diagnostic_fault: Option<DiagnosticFaultWindowV2>,
    activation_fault: Option<ActivationFaultWindowV2>,
    denied_fault: Option<DeniedWindow>,
    config_bounds: VirtioConfigBoundsV2,
    routes: ExactRouteLedger,
}
impl Transport {
    pub(in crate::iommu) fn prepare_activation_window(
        &mut self,
        authority: &crate::iommu::authority::ActivationWindowBorrowV2<'_>,
    ) -> Result<ActivationFaultScopeV2, IommuError> {
        if self.diagnostic_fault.is_some()
            || self.activation_fault.is_some()
            || self.denied_fault.is_some()
        {
            return Err(IommuError::TransportInvalidated);
        }
        self.healthy()?;
        self.observe_faults()?;
        let scope = authority
            .observation_parts()
            .ok_or(IommuError::TransportInvalidated)?;
        let guard = authority
            .guard_digest()
            .ok_or(IommuError::TransportInvalidated)?;
        if self
            .endpoint_command_context()
            .is_none_or(|(i, _)| i != scope.incarnation)
        {
            return Err(IommuError::TransportInvalidated);
        }
        self.activation_fault = Some(ActivationFaultWindowV2::capture(
            scope,
            &self.faults,
            guard,
        )?);
        Ok(scope)
    }
    pub(in crate::iommu) fn prepare_denied_window(
        &mut self,
        authority: &crate::iommu::authority::ActivationWindowBorrowV2<'_>,
    ) -> Result<ActivationFaultScopeV2, IommuError> {
        if self.diagnostic_fault.is_some()
            || self.activation_fault.is_some()
            || self.denied_fault.is_some()
        {
            return Err(IommuError::TransportInvalidated);
        }
        self.healthy()?;
        self.observe_faults()?;
        let scope = authority
            .observation_parts()
            .ok_or(IommuError::TransportInvalidated)?;
        let guard = authority
            .guard_digest()
            .ok_or(IommuError::TransportInvalidated)?;
        if self
            .endpoint_command_context()
            .is_none_or(|(inc, _)| inc != scope.incarnation)
        {
            return Err(IommuError::TransportInvalidated);
        }
        self.denied_fault = Some(DeniedWindow::capture(scope, &self.faults, guard)?);
        Ok(scope)
    }
    fn denied_window_prefix(&mut self, scope: ActivationFaultScopeV2) -> Result<(), IommuError> {
        if self.healthy().is_err()
            || self.observe_faults().is_err()
            || self
                .endpoint_command_context()
                .is_none_or(|(inc, _)| inc != scope.incarnation)
        {
            if let Some(window) = self.denied_fault.as_mut() {
                window.invalidate();
            }
            return Err(IommuError::TransportInvalidated);
        }
        self.denied_fault
            .as_mut()
            .ok_or(IommuError::TransportInvalidated)?
            .observe(scope, &self.faults)
    }
    pub(in crate::iommu) fn arm_denied_window(
        &mut self,
        authority: &crate::iommu::authority::ActivationWindowBorrowV2<'_>,
    ) -> Result<(), IommuError> {
        let scope = authority
            .observation_parts()
            .ok_or(IommuError::TransportInvalidated)?;
        self.denied_window_prefix(scope)?;
        let guard = authority
            .guard_digest()
            .ok_or(IommuError::TransportInvalidated)?;
        let window = self
            .denied_fault
            .as_mut()
            .ok_or(IommuError::TransportInvalidated)?;
        if !window.guard_matches(guard) {
            window.invalidate();
            return Err(IommuError::TransportInvalidated);
        }
        window.arm(scope, &self.faults)
    }
    pub(in crate::iommu) fn observe_denied_window(
        &mut self,
        authority: &crate::iommu::authority::ActivationWindowBorrowV2<'_>,
    ) -> Result<(), IommuError> {
        self.denied_window_prefix(
            authority
                .observation_parts()
                .ok_or(IommuError::TransportInvalidated)?,
        )
    }
    pub(in crate::iommu) fn seal_denied_window(
        &mut self,
        authority: &crate::iommu::authority::ActivationStopBorrowV2<'_>,
    ) -> Result<SealedDenied, IommuError> {
        let scope = authority
            .window_parts()
            .ok_or(IommuError::TransportInvalidated)?;
        self.denied_window_prefix(scope)?;
        let after = authority
            .guard_digest()
            .ok_or(IommuError::TransportInvalidated)?;
        let window = self
            .denied_fault
            .take()
            .ok_or(IommuError::TransportInvalidated)?;
        match window.seal(scope, &self.faults, after) {
            Ok(sealed) => Ok(sealed),
            Err(window) => {
                self.denied_fault = Some(window);
                Err(IommuError::TransportInvalidated)
            }
        }
    }
    pub(in crate::iommu) fn cancel_denied_window(
        &mut self,
        authority: &crate::iommu::authority::ActivationWindowBorrowV2<'_>,
    ) -> Result<(), IommuError> {
        let scope = authority
            .observation_parts()
            .ok_or(IommuError::TransportInvalidated)?;
        self.denied_window_prefix(scope)?;
        self.denied_fault
            .as_mut()
            .ok_or(IommuError::TransportInvalidated)?
            .cancel_unarmed(scope, &self.faults)?;
        self.denied_fault.take();
        Ok(())
    }
    pub(in crate::iommu) fn denied_audit_retained(
        &mut self,
        device: abi::iommu_activation::DeviceObservation,
    ) -> Result<abi::iommu_activation::DeniedAudit, IommuError> {
        let window = self
            .denied_fault
            .as_mut()
            .ok_or(IommuError::TransportInvalidated)?;
        let _ = window.observe_queue(&self.faults);
        Ok(window.audit(device))
    }
    fn activation_window_prefix(
        &mut self,
        scope: ActivationFaultScopeV2,
    ) -> Result<(), IommuError> {
        if self.healthy().is_err()
            || self.observe_faults().is_err()
            || self
                .endpoint_command_context()
                .is_none_or(|(i, _)| i != scope.incarnation)
        {
            if let Some(w) = self.activation_fault.as_mut() {
                w.invalidate();
            }
            return Err(IommuError::TransportInvalidated);
        }
        self.activation_fault
            .as_mut()
            .ok_or(IommuError::TransportInvalidated)?
            .observe(scope, &self.faults)?;
        Ok(())
    }
    pub(in crate::iommu) fn arm_activation_window(
        &mut self,
        authority: &crate::iommu::authority::ActivationWindowBorrowV2<'_>,
    ) -> Result<(), IommuError> {
        let scope = authority
            .observation_parts()
            .ok_or(IommuError::TransportInvalidated)?;
        self.activation_window_prefix(scope)?;
        let guard = authority
            .guard_digest()
            .ok_or(IommuError::TransportInvalidated)?;
        let w = self
            .activation_fault
            .as_mut()
            .ok_or(IommuError::TransportInvalidated)?;
        if w.snapshot().guard_before != guard {
            w.invalidate();
            return Err(IommuError::TransportInvalidated);
        }
        w.arm(scope, &self.faults)
    }
    pub(in crate::iommu) fn observe_activation_window(
        &mut self,
        authority: &crate::iommu::authority::ActivationWindowBorrowV2<'_>,
    ) -> Result<(), IommuError> {
        let scope = authority
            .observation_parts()
            .ok_or(IommuError::TransportInvalidated)?;
        self.activation_window_prefix(scope)
    }
    pub(in crate::iommu) fn seal_activation_window(
        &mut self,
        authority: &crate::iommu::authority::ActivationStopBorrowV2<'_>,
    ) -> Result<SealedActivationNoFaultV2, IommuError> {
        let scope = authority
            .window_parts()
            .ok_or(IommuError::TransportInvalidated)?;
        self.activation_window_prefix(scope)?; // actual final bounded event drain
        let after = authority
            .guard_digest()
            .ok_or(IommuError::TransportInvalidated)?;
        let sealed = self
            .activation_fault
            .as_mut()
            .ok_or(IommuError::TransportInvalidated)?
            .seal(scope, &self.faults, after)?;
        self.activation_fault.take(); // move a known terminal, never reset a failed window
        Ok(sealed)
    }
    pub(in crate::iommu) fn cancel_activation_window(
        &mut self,
        authority: &crate::iommu::authority::ActivationWindowBorrowV2<'_>,
    ) -> Result<(), IommuError> {
        let scope = authority
            .observation_parts()
            .ok_or(IommuError::TransportInvalidated)?;
        self.activation_window_prefix(scope)?;
        self.activation_fault
            .as_mut()
            .ok_or(IommuError::TransportInvalidated)?
            .cancel_unarmed(scope, &self.faults)?;
        self.activation_fault.take();
        Ok(())
    }
    pub(in crate::iommu) fn normal_single_mapping_fence(
        &mut self,
        mapping: crate::iommu::state::IommuMappingIdentityV2,
    ) -> Result<(), IommuError> {
        if !self.routes.is_single_domain_mapping(mapping) {
            return Err(IommuError::DomainAuthorityMismatch);
        }
        if self.closed
            || self.diagnostic_fault.is_some()
            || self.activation_fault.is_some()
            || self.denied_fault.is_some()
            || self.read8(20) & DRIVER_OK == 0
        {
            return Err(IommuError::TransportInvalidated);
        }
        self.healthy()?;
        let memory = self
            .memory
            .as_ref()
            .ok_or(IommuError::TransportInvalidated)?;
        let used = memory.va(memory.layout.used_offset + 2).cast::<u16>();
        let first = unsafe { ptr::read_volatile(used) }.to_le();
        dma_acquire();
        self.observe_faults()?;
        self.healthy()?;
        dma_acquire();
        let last = unsafe { ptr::read_volatile(used) }.to_le();
        self.lane
            .verify_retired_frontier(self.last_used, first, last)?;
        Ok(())
    }
    pub(in crate::iommu) fn activation_retired_fence(
        &mut self,
        bindings: usize,
    ) -> Result<abi::proof::Digest256, IommuError> {
        use sha2::{Digest, Sha256};
        if self.closed
            || self.reserved_detaches != bindings
            || self.reserved_unmaps != 0
            || self.diagnostic_fault.is_some()
            || self.activation_fault.is_some()
            || self.denied_fault.is_some()
            || self.read8(20) & DRIVER_OK == 0
        {
            return Err(IommuError::TransportInvalidated);
        }
        self.healthy()?;
        let used_address = self
            .memory
            .as_ref()
            .ok_or(IommuError::TransportInvalidated)?
            .va(self.memory.as_ref().unwrap().layout.used_offset + 2)
            .cast::<u16>();
        let first = unsafe { ptr::read_volatile(used_address) }.to_le();
        dma_acquire();
        self.observe_faults()?;
        let routes = self.routes.retired_digest()?;
        self.healthy()?;
        dma_acquire();
        let last = unsafe { ptr::read_volatile(used_address) }.to_le();
        self.lane
            .verify_retired_frontier(self.last_used, first, last)?;
        let (backend, next) = self
            .endpoint_command_context()
            .ok_or(IommuError::TransportInvalidated)?;
        let mut hash = Sha256::new();
        hash.update(b"kagiroi.iommu.retired-backend-state.v2\0");
        hash.update(routes.as_bytes());
        for n in [
            backend.get(),
            next.get(),
            self.reserved_detaches as u64,
            self.reserved_unmaps as u64,
            u64::from(self.last_used),
        ] {
            hash.update(n.to_le_bytes());
        }
        Ok(abi::proof::Digest256::from_bytes(hash.finalize().into()))
    }
    pub(in crate::iommu) fn endpoint_command_context(&self) -> Option<(NonZeroU64, NonZeroU64)> {
        match self.lane {
            QueueLaneStateV2::Ready {
                backend_incarnation,
                next_sequence: Some(sequence),
                ..
            } => Some((backend_incarnation, sequence)),
            _ => None,
        }
    }
    pub(in crate::iommu) fn audit_retained_faults(
        &self,
        expected: DiagnosticFaultExpectationV2,
    ) -> Result<abi::iommu_probe::FaultAuditV2, IommuError> {
        let window = self
            .diagnostic_fault
            .as_ref()
            .ok_or(IommuError::TransportInvalidated)?;
        if window.snapshot().expected != expected {
            return Err(IommuError::TransportInvalidated);
        }
        // Pure copy of retained state. No MMIO read, queue drain or disposition change.
        Ok(window.audit_retained(&self.faults))
    }
    pub(in crate::iommu) fn observe_diagnostic_window(
        &mut self,
        expected: DiagnosticFaultExpectationV2,
    ) -> Result<DiagnosticFaultSnapshotV2, IommuError> {
        if self.healthy().is_err()
            || self.observe_faults().is_err()
            || !matches!(self.lane, QueueLaneStateV2::Ready { backend_incarnation, .. }
                if backend_incarnation == expected.incarnation)
        {
            if let Some(window) = self.diagnostic_fault.as_mut() {
                window.invalidate();
            }
        }
        let snapshot = self
            .diagnostic_fault
            .as_ref()
            .ok_or(IommuError::TransportInvalidated)?
            .snapshot();
        if snapshot.expected != expected {
            return Err(IommuError::TransportInvalidated);
        }
        Ok(snapshot)
    }
    pub(in crate::iommu) fn check_diagnostic_close_prefix(
        &mut self,
        expected: DiagnosticFaultExpectationV2,
    ) -> Result<(), IommuError> {
        self.healthy()?;
        self.observe_faults()?;
        if !self
            .diagnostic_fault
            .as_ref()
            .is_some_and(|w| w.snapshot().expected == expected && w.prefix_complete())
        {
            return Err(IommuError::TransportInvalidated);
        }
        Ok(())
    }
    pub(in crate::iommu) fn seal_diagnostic_fault_window(
        &mut self,
        expected: DiagnosticFaultExpectationV2,
        authority: &crate::iommu::authority::diagnostic_probe::ClosingProbeBorrowV1<'_>,
    ) -> Result<SealedDiagnosticFaultAuditV2, IommuError> {
        if !authority.quiesced_window_matches(expected) {
            return Err(IommuError::TransportInvalidated);
        }
        self.check_diagnostic_close_prefix(expected)?; // final bounded queue drain
        let sealed = self
            .diagnostic_fault
            .as_mut()
            .ok_or(IommuError::TransportInvalidated)?
            .seal(&self.faults)?;
        self.diagnostic_fault.take(); // never reconstruct a sealed owner from live state
        Ok(sealed)
    }
    fn read8(&self, off: usize) -> u8 {
        unsafe { ptr::read_volatile(self.common.add(off)) }
    }
    fn read16(&self, off: usize) -> u16 {
        unsafe { ptr::read_volatile(self.common.add(off).cast::<u16>()) }.to_le()
    }
    fn read32(&self, off: usize) -> u32 {
        unsafe { ptr::read_volatile(self.common.add(off).cast::<u32>()) }.to_le()
    }
    fn write8(&mut self, off: usize, value: u8) {
        unsafe {
            ptr::write_volatile(self.common.add(off), value);
        }
        device_barrier();
    }
    fn write16(&mut self, off: usize, value: u16) {
        unsafe {
            ptr::write_volatile(self.common.add(off).cast::<u16>(), value.to_le());
        }
        device_barrier();
    }
    fn write32(&mut self, off: usize, value: u32) {
        unsafe {
            ptr::write_volatile(self.common.add(off).cast::<u32>(), value.to_le());
        }
        device_barrier();
    }
    fn address(&mut self, offset: usize, address: u64) -> Result<(), IommuError> {
        self.write32(offset, address as u32);
        self.write32(offset + 4, (address >> 32) as u32);
        if u64::from(self.read32(offset)) | (u64::from(self.read32(offset + 4)) << 32) != address {
            return Err(IommuError::TransportInvalidated);
        }
        Ok(())
    }
    fn healthy(&self) -> Result<(), IommuError> {
        if self.read8(20) & (FAILED | NEEDS_RESET) != 0 {
            Err(IommuError::TransportInvalidated)
        } else {
            Ok(())
        }
    }
    fn status(&mut self, bits: u8) -> Result<(), IommuError> {
        self.healthy()?;
        let desired = self.read8(20) | bits;
        self.write8(20, desired);
        if self.read8(20) != desired {
            return Err(IommuError::TransportInvalidated);
        }
        self.healthy()
    }
    fn reset(&mut self) -> Result<(), IommuError> {
        let mut deadline = Deadline::new()?;
        self.write8(20, 0);
        loop {
            if self.read8(20) == 0 {
                device_barrier();
                return Ok(());
            }
            if deadline.elapsed() {
                return Err(IommuError::TransportInvalidated);
            }
            core::hint::spin_loop();
        }
    }
    fn start(controller: IommuControllerAccess, endpoint_count: usize) -> Result<Self, IommuError> {
        let common = controller
            .capabilities()
            .common
            .ok_or(IommuError::BackendUnavailable)?
            .0;
        let mut transport = Self {
            controller,
            common: paging::phys_to_virt(common),
            notify: None,
            memory: None,
            probe_size: 0,
            lane: QueueLaneStateV2::Ready {
                backend_incarnation: NonZeroU64::MIN,
                next_sequence: Some(NonZeroU64::MIN),
                last_request_digest: None,
            },
            last_used: 0,
            closed: false,
            domain_bounds: (0, u32::MAX),
            reserved_detaches: 0,
            reserved_unmaps: 0,
            fault_layout: None,
            faults: FaultQueueState::new(NonZeroU64::MIN),
            diagnostic_fault: None,
            activation_fault: None,
            denied_fault: None,
            config_bounds: VirtioConfigBoundsV2 {
                input_range: None,
                domain_range: None,
            },
            routes: ExactRouteLedger::default(),
        };
        transport.configure(endpoint_count)?;
        Ok(transport)
    }
    fn configure(&mut self, endpoint_count: usize) -> Result<(), IommuError> {
        self.reset()?;
        self.status(1)?;
        self.status(2)?;
        self.write32(0, 0);
        let low = self.read32(4);
        self.write32(0, 1);
        let high = self.read32(4);
        let offered = u64::from(low) | (u64::from(high) << 32);
        if offered & REQUIRED_FEATURES != REQUIRED_FEATURES {
            return Err(IommuError::BackendUnavailable);
        }
        let features = REQUIRED_FEATURES | (offered & OPTIONAL_FEATURES);
        self.write32(8, 0);
        self.write32(12, features as u32);
        self.write32(8, 1);
        self.write32(12, (features >> 32) as u32);
        self.status(8)?;
        let device = paging::phys_to_virt(
            self.controller
                .capabilities()
                .device
                .ok_or(IommuError::BackendUnavailable)?
                .0,
        );
        // Explicitly disable unbound bypass; this does not create attach or
        // activation authority. Devices with no exact bindings stay unusable.
        unsafe {
            ptr::write_volatile(device.add(36), 0);
        }
        device_barrier();
        let mut stable = None;
        for _ in 0..8 {
            let generation = self.read8(21);
            let probe_size = unsafe { ptr::read_volatile(device.add(32).cast::<u32>()) }.to_le();
            let mask = unsafe {
                u64::from(ptr::read_volatile(device.cast::<u32>()).to_le())
                    | (u64::from(ptr::read_volatile(device.add(4).cast::<u32>()).to_le()) << 32)
            };
            let bypass = unsafe { ptr::read_volatile(device.add(36)) };
            let domain_bounds = if features & (1 << 1) != 0 {
                unsafe {
                    (
                        ptr::read_volatile(device.add(24).cast::<u32>()).to_le(),
                        ptr::read_volatile(device.add(28).cast::<u32>()).to_le(),
                    )
                }
            } else {
                (0, u32::MAX)
            };
            let input_range = if features & 1 != 0 {
                let read64 = |off: usize| unsafe {
                    u64::from(ptr::read_volatile(device.add(off).cast::<u32>()).to_le())
                        | (u64::from(ptr::read_volatile(device.add(off + 4).cast::<u32>()).to_le())
                            << 32)
                };
                Some((read64(8), read64(16)))
            } else {
                None
            };
            device_barrier();
            if generation == self.read8(21) {
                stable = Some((probe_size, mask, bypass, domain_bounds, input_range));
                break;
            }
        }
        let (probe_size, mask, bypass, domain_bounds, input_range) =
            stable.ok_or(IommuError::TransportInvalidated)?;
        IommuProbeRequestV2::new(NonZeroU64::MIN, NonZeroU64::MIN, 0, probe_size)?;
        if mask & 4096 == 0 || bypass != 0 {
            return Err(IommuError::TransportInvalidated);
        }
        if domain_bounds.0 > domain_bounds.1 || domain_bounds.1 == 0 {
            return Err(IommuError::TransportInvalidated);
        }
        if input_range.is_some_and(|(start, end)| start > end) {
            return Err(IommuError::TransportInvalidated);
        }
        self.config_bounds = VirtioConfigBoundsV2 {
            input_range,
            domain_range: Some(domain_bounds),
        };
        self.domain_bounds = domain_bounds;
        self.probe_size = probe_size;
        self.healthy()?;
        if self.read16(18) < 2 {
            return Err(IommuError::TransportInvalidated);
        }
        self.write16(22, 0);
        if self.read16(28) != 0 {
            return Err(IommuError::TransportInvalidated);
        }
        let max = self.read16(24).min(256);
        if max < 2 {
            return Err(IommuError::JournalFull);
        }
        let mut size = 1u16 << (15 - max.leading_zeros() as u16);
        let mut layout = loop {
            if let Some(layout) = queue_layout_v2(
                size,
                PROBE_PREFIX_BYTES,
                8,
                probe_size as usize + 4,
                8,
                MAX_QUEUE_BYTES,
            ) {
                break layout;
            }
            size /= 2;
            if size < 2 {
                return Err(IommuError::JournalFull);
            }
        };
        if endpoint_count > usize::from(layout.slot_count) {
            return Err(IommuError::JournalFull);
        }
        let (notify_base, notify_len, multiplier) = self
            .controller
            .capabilities()
            .notify
            .ok_or(IommuError::BackendUnavailable)?;
        let offset = u64::from(self.read16(30))
            .checked_mul(u64::from(multiplier))
            .ok_or(IommuError::TransportInvalidated)?;
        if offset % 2 != 0 || offset.checked_add(2).is_none_or(|end| end > notify_len) {
            return Err(IommuError::TransportInvalidated);
        }
        self.notify = Some(paging::phys_to_virt(notify_base + offset).cast::<u16>());
        let fault =
            layout_after(layout.total_bytes, MAX_QUEUE_BYTES).ok_or(IommuError::JournalFull)?;
        layout.total_bytes = fault.total;
        self.fault_layout = Some(fault);
        let memory = QueueMemory::allocate(layout, size)?;
        self.write16(24, size);
        if self.read16(24) != size {
            return Err(IommuError::TransportInvalidated);
        }
        self.write16(26, u16::MAX);
        if self.read16(26) != u16::MAX {
            return Err(IommuError::TransportInvalidated);
        }
        self.address(32, memory.pa(layout.desc_offset))?;
        self.address(40, memory.pa(layout.avail_offset))?;
        self.address(48, memory.pa(layout.used_offset))?;
        // Polling request queue; no interrupt-driven completion is claimed.
        unsafe {
            ptr::write_volatile(memory.va(layout.avail_offset).cast::<u16>(), 1u16.to_le());
        }
        dma_release();
        self.memory = Some(memory);
        self.memory
            .as_mut()
            .unwrap()
            .custody
            .mark_device_may_access()
            .map_err(|_| IommuError::TransportInvalidated)?;
        self.write16(28, 1);
        if self.read16(28) != 1 {
            return Err(IommuError::TransportInvalidated);
        }
        self.write16(22, 1);
        if self.read16(28) != 0 || self.read16(24) < FAULT_SLOTS {
            return Err(IommuError::TransportInvalidated);
        }
        self.write16(24, FAULT_SLOTS);
        if self.read16(24) != FAULT_SLOTS {
            return Err(IommuError::TransportInvalidated);
        }
        self.write16(26, u16::MAX);
        if self.read16(26) != u16::MAX {
            return Err(IommuError::TransportInvalidated);
        }
        let memory = self
            .memory
            .as_ref()
            .ok_or(IommuError::TransportInvalidated)?;
        let (desc, avail, used) = (
            memory.pa(fault.desc),
            memory.pa(fault.avail),
            memory.pa(fault.used),
        );
        unsafe {
            ptr::write_bytes(memory.va(fault.desc), 0, fault.total - fault.desc);
            ptr::write_volatile(memory.va(fault.avail).cast::<u16>(), 1u16.to_le());
            for head in 0..FAULT_SLOTS {
                let payload = fault.payload + usize::from(head) * FAULT_BYTES;
                ptr::write_bytes(memory.va(payload), 0xff, FAULT_BYTES);
                ptr::write_volatile(
                    memory
                        .va(fault.desc)
                        .cast::<VringDesc>()
                        .add(usize::from(head)),
                    VringDesc {
                        addr: memory.pa(payload).to_le(),
                        len: (FAULT_BYTES as u32).to_le(),
                        flags: 2u16.to_le(),
                        next: 0,
                    },
                );
                ptr::write_volatile(
                    memory
                        .va(fault.avail + 4)
                        .cast::<u16>()
                        .add(usize::from(head)),
                    head.to_le(),
                );
            }
            dma_release();
            ptr::write_volatile(
                memory.va(fault.avail + 2).cast::<u16>(),
                FAULT_SLOTS.to_le(),
            );
        }
        self.address(32, desc)?;
        self.address(40, avail)?;
        self.address(48, used)?;
        self.write16(28, 1);
        if self.read16(28) != 1 {
            return Err(IommuError::TransportInvalidated);
        }
        self.write16(22, 0); // the request notifier still addresses queue0
        if self.read16(28) != 1 {
            return Err(IommuError::TransportInvalidated);
        }
        self.memory.as_mut().unwrap().ready_controller = Some(self.controller.header());

        self.controller
            .enable_request_queue_dma(self.memory.as_ref().unwrap())
            .map_err(|_| IommuError::TransportInvalidated)?;
        self.status(4)?;
        crate::serial_println!(
            "[IOMMU] fault queue ready slots={} bytes={} activation_disabled=true acceptance_eligible=false",
            FAULT_SLOTS,
            FAULT_BYTES
        );
        Ok(())
    }

    fn probe(
        &mut self,
        endpoint: u32,
        sequence: NonZeroU64,
    ) -> Result<ProbeObservation, IommuError> {
        let request =
            IommuProbeRequestV2::new(NonZeroU64::MIN, sequence, endpoint, self.probe_size)?;
        if let Err(reason) = self.lane.admit(request) {
            self.lane.invalidate(reason);
            return Err(reason.as_iommu_error());
        }
        let result = self.submit_wire(request, &encode_probe(request));
        let (result, used_len, digest, regions) = match result {
            Ok(value) => value,
            Err(error) => (
                IommuCommandResultV2::unknown(
                    request.command_identity(),
                    error,
                    IommuActivationInvalidationV2::CommandOutcomeUnknown,
                ),
                0,
                Digest256::zero(),
                heapless::Vec::new(),
            ),
        };
        let result = finish_backend_command_v2(Some(&mut self.lane), request, result);
        if let IommuActivationHealthV2::Invalidated(reason) = result.activation_health {
            return Err(reason.as_iommu_error());
        }
        Ok(ProbeObservation {
            endpoint,
            identity: request.command_identity(),
            effect: result.effect,
            used_index: self.last_used,
            used_len,
            response_digest: digest,
            reserved: regions,
        })
    }
    fn submit_wire(
        &mut self,
        request: impl IommuQueueRequestV2,
        wire: &[u8],
    ) -> Result<
        (
            IommuCommandResultV2,
            u32,
            Digest256,
            heapless::Vec<ReservedRegion, 64>,
        ),
        IommuError,
    > {
        self.healthy()?;
        if self.observe_faults().is_err() {
            let reason = match self.lane {
                QueueLaneStateV2::Invalidated(reason) => reason,
                _ => IommuActivationInvalidationV2::FaultEventQueueInvalid,
            };
            return Ok((
                IommuCommandResultV2::classified(
                    request.command_identity(),
                    IommuCommandEffectV2::RejectedNoRequestedEffect(
                        IommuError::TransportInvalidated,
                    ),
                    IommuActivationHealthV2::Invalidated(reason),
                ),
                0,
                Digest256::zero(),
                heapless::Vec::new(),
            ));
        }
        let mut deadline = Deadline::new()?;
        let notify = self.notify.ok_or(IommuError::TransportInvalidated)?;
        let memory = self
            .memory
            .as_ref()
            .ok_or(IommuError::TransportInvalidated)?;
        let (slot, head) = command_slot_identity_v2(
            request.command_identity().sequence,
            memory.layout.slot_count,
        )
        .map_err(|r| r.as_iommu_error())?;
        let request_offset =
            memory.layout.request_offset + usize::from(slot) * memory.layout.request_stride;
        let response_offset =
            memory.layout.status_offset + usize::from(slot) * memory.layout.status_stride;
        let probe_size = request.probe_buffer_size();
        let response_len = probe_size.unwrap_or(0) as usize + 4;
        if wire.is_empty()
            || wire.len() > memory.layout.request_stride
            || response_len > memory.layout.status_stride
        {
            return Err(IommuError::TransportInvalidated);
        }
        let response = memory.va(response_offset);
        unsafe {
            ptr::copy_nonoverlapping(wire.as_ptr(), memory.va(request_offset), wire.len());
            ptr::write_bytes(response, 0xff, response_len);
            let desc = memory
                .va(memory.layout.desc_offset)
                .cast::<VringDesc>()
                .add(usize::from(head));
            ptr::write_volatile(
                desc,
                VringDesc {
                    addr: memory.pa(request_offset).to_le(),
                    len: (wire.len() as u32).to_le(),
                    flags: 1u16.to_le(),
                    next: (head + 1).to_le(),
                },
            );
            ptr::write_volatile(
                desc.add(1),
                VringDesc {
                    addr: memory.pa(response_offset).to_le(),
                    len: (response_len as u32).to_le(),
                    flags: 2u16.to_le(),
                    next: 0,
                },
            );
            let avail = memory.va(memory.layout.avail_offset);
            let index = ptr::read_volatile(avail.add(2).cast::<u16>()).to_le();
            ptr::write_volatile(
                avail
                    .add(4)
                    .cast::<u16>()
                    .add(usize::from(index % memory.size)),
                head.to_le(),
            );
            dma_release();
            ptr::write_volatile(avail.add(2).cast::<u16>(), index.wrapping_add(1).to_le());
            device_barrier();
            ptr::write_volatile(notify, 0);
        }
        loop {
            let used = unsafe {
                ptr::read_volatile(memory.va(memory.layout.used_offset + 2).cast::<u16>())
            }
            .to_le();
            if used != self.last_used {
                if used != self.last_used.wrapping_add(1) {
                    return Err(IommuError::CommandSequenceMismatch);
                }
                dma_acquire();
                let entry = unsafe {
                    memory
                        .va(memory.layout.used_offset + 4)
                        .cast::<VringUsedElem>()
                        .add(usize::from(self.last_used % memory.size))
                };
                let (id, len, status) = unsafe {
                    (
                        ptr::read_volatile(core::ptr::addr_of!((*entry).id)).to_le(),
                        ptr::read_volatile(core::ptr::addr_of!((*entry).len)).to_le(),
                        ptr::read_volatile(response.add(probe_size.unwrap_or(0) as usize)),
                    )
                };
                self.last_used = used;
                self.healthy()?;
                let classified = if let Some(size) = probe_size {
                    classify_probe_completion(head, id, len, size, status)
                } else {
                    crate::iommu::virtio_protocol::classify_completed_request_v2(
                        head, id, len, status, [0; 3],
                    )
                };
                let result = IommuCommandResultV2::classified(
                    request.command_identity(),
                    classified.effect,
                    classified.activation_health,
                );
                if classified.activation_health != IommuActivationHealthV2::Healthy {
                    return Ok((result, len, Digest256::zero(), heapless::Vec::new()));
                }
                let bytes = unsafe { core::slice::from_raw_parts(response, response_len) };
                let digest = Digest256::from_bytes(Sha256::digest(&bytes[..len as usize]).into());
                let regions = if classified.effect == IommuCommandEffectV2::Committed {
                    parse_reserved_regions(&bytes[..probe_size.unwrap_or(0) as usize])?
                } else {
                    heapless::Vec::new()
                };
                let mut result = result;
                if self.observe_faults().is_err() {
                    result.activation_health = match self.lane {
                        QueueLaneStateV2::Invalidated(reason) => {
                            IommuActivationHealthV2::Invalidated(reason)
                        }
                        _ => IommuActivationHealthV2::Invalidated(
                            IommuActivationInvalidationV2::FaultEventQueueInvalid,
                        ),
                    };
                }
                return Ok((result, len, digest, regions));
            }
            self.healthy()?;
            Self::observe_faults_from(
                memory,
                self.fault_layout.ok_or(IommuError::TransportInvalidated)?,
                &mut self.faults,
                &mut self.lane,
                self.diagnostic_fault.as_mut(),
                self.denied_fault.as_mut(),
            )?;
            if deadline.elapsed() {
                return Err(IommuError::TransportInvalidated);
            }
            core::hint::spin_loop();
        }
    }
    fn observe_faults(&mut self) -> Result<(), IommuError> {
        let layout = self.fault_layout.ok_or(IommuError::TransportInvalidated)?;
        let memory = self
            .memory
            .as_ref()
            .ok_or(IommuError::TransportInvalidated)?;
        Self::observe_faults_from(
            memory,
            layout,
            &mut self.faults,
            &mut self.lane,
            self.diagnostic_fault.as_mut(),
            self.denied_fault.as_mut(),
        )
    }
    fn observe_faults_from(
        memory: &QueueMemory,
        layout: FaultLayout,
        faults: &mut FaultQueueState,
        lane: &mut QueueLaneStateV2,
        mut diagnostic: Option<&mut DiagnosticFaultWindowV2>,
        mut normal_denied: Option<&mut DeniedWindow>,
    ) -> Result<(), IommuError> {
        let used = unsafe { ptr::read_volatile(memory.va(layout.used + 2).cast::<u16>()).to_le() };
        if used == faults.last_used {
            return Ok(());
        }
        dma_acquire();
        // A device may publish several completions before the CPU polls. Read
        // every actual entry in that bounded batch, never treat coalescing as loss.
        let valid_advance = used
            .checked_sub(faults.last_used)
            .is_some_and(|delta| delta <= FAULT_SLOTS.saturating_sub(faults.last_used));
        let first = faults.last_used;
        let mut unexpected_fault = false;
        for ordinal in first.saturating_add(1)..=used.min(FAULT_SLOTS) {
            let entry = unsafe {
                memory
                    .va(layout.used + 4)
                    .cast::<VringUsedElem>()
                    .add(usize::from((ordinal - 1) % FAULT_SLOTS))
            };
            let (head, len) = unsafe {
                (
                    ptr::read_volatile(core::ptr::addr_of!((*entry).id)).to_le(),
                    ptr::read_volatile(core::ptr::addr_of!((*entry).len)).to_le(),
                )
            };
            if !valid_advance || head >= u32::from(FAULT_SLOTS) {
                faults.reject(used, head, len, None);
                if let Some(window) = diagnostic.as_deref_mut() {
                    window.invalidate();
                }
                if let Some(window) = normal_denied.as_deref_mut() {
                    window.invalidate();
                }
                lane.invalidate(IommuActivationInvalidationV2::FaultEventQueueInvalid);
                return Err(IommuError::TransportInvalidated);
            }
            let mut bytes = [0; FAULT_BYTES];
            for (offset, b) in bytes.iter_mut().enumerate() {
                *b = unsafe {
                    ptr::read_volatile(
                        memory.va(layout.payload + head as usize * FAULT_BYTES + offset),
                    )
                };
            }
            let result = if let Some(window) = normal_denied.as_deref_mut() {
                if diagnostic.is_some() {
                    window.invalidate();
                    Err(DiagnosticFaultRejectionV1::UnexpectedFault)
                } else if faults.consume(ordinal, head, len, bytes).is_err() {
                    window.invalidate();
                    Err(DiagnosticFaultRejectionV1::QueueInvalid)
                } else if window.observe_queue(faults).is_err() {
                    if faults.rejected.is_none() {
                        faults.rejected =
                            Some((ordinal, head, len, faults.records.last().map(|r| r.digest)));
                    }
                    Err(DiagnosticFaultRejectionV1::UnexpectedFault)
                } else {
                    Ok(())
                }
            } else {
                faults.consume_for_diagnostic_window(
                    diagnostic.as_deref_mut(),
                    ordinal,
                    head,
                    len,
                    bytes,
                )
            };
            match result {
                Ok(()) => (),
                Err(DiagnosticFaultRejectionV1::UnexpectedFault) => unexpected_fault = true,
                Err(DiagnosticFaultRejectionV1::QueueInvalid) => {
                    lane.invalidate(IommuActivationInvalidationV2::FaultEventQueueInvalid);
                    return Err(IommuError::TransportInvalidated);
                }
            }
        }
        if !valid_advance {
            if let Some(window) = normal_denied.as_deref_mut() {
                window.invalidate();
            }
            if let Some(window) = diagnostic.as_deref_mut() {
                window.invalidate();
            }
            lane.invalidate(IommuActivationInvalidationV2::FaultEventQueueInvalid);
        } else if (diagnostic.is_some() || normal_denied.is_some()) && !unexpected_fault {
            return Ok(());
        } else {
            faults.invalidate_after_observed_batch();
            lane.invalidate(IommuActivationInvalidationV2::FaultEventObserved);
        }
        Err(IommuError::TransportInvalidated)
    }
    fn stop(&mut self) -> Result<usize, IommuError> {
        if self.closed {
            return Err(IommuError::TransportInvalidated);
        }
        let reset = self.reset();
        let bus = self.controller.disable_request_queue_dma();
        self.closed = true;
        let pages = self.memory.as_ref().map_or(0, |m| m.identities.len());
        if let Some(memory) = self.memory.as_mut() {
            memory.ready_controller = None;
            if reset.is_ok() && bus.is_ok() {
                if memory.custody == QueuePageCustodyStateV2::DeviceMayAccess {
                    memory
                        .custody
                        .confirm_bounded_reset()
                        .map_err(|_| IommuError::TransportInvalidated)?;
                }
            } else {
                memory
                    .custody
                    .quarantine(QueuePageQuarantineReasonV2::ResetUnconfirmed);
            }
        }
        drop(self.memory.take());
        if reset.is_err() || bus.is_err() || QUARANTINE.lock().is_some() {
            return Err(IommuError::TransportInvalidated);
        }
        Ok(pages)
    }
}
impl Drop for Transport {
    fn drop(&mut self) {
        if !self.closed {
            let _ = self.stop();
        }
    }
}

#[derive(Debug)]
pub(super) struct ProbeObservation {
    endpoint: u32,
    identity: IommuCommandIdentityV2,
    effect: IommuCommandEffectV2,
    used_index: u16,
    used_len: u32,
    response_digest: Digest256,
    reserved: heapless::Vec<ReservedRegion, 64>,
}
unsafe impl Send for Transport {} // Sole owner; all accesses are serialized by the IOMMU runtime mutex.

pub(in crate::iommu) struct DiscoveredEndpoint {
    pub(in crate::iommu) header: PciHeader,
    pub(in crate::iommu) endpoint: u32,
    pub(in crate::iommu) reserved: heapless::Vec<ReservedRegion, 64>,
}

pub(in crate::iommu) fn prepare_runtime() -> Result<(Transport, Vec<DiscoveredEndpoint>), IommuError>
{
    let controller =
        pci::take_iommu_controller_access().map_err(|_| IommuError::BackendUnavailable)?;
    let headers = controller
        .endpoint_headers()
        .map_err(|_| IommuError::BackendUnavailable)?;
    let mut discovered = Vec::new();
    discovered
        .try_reserve_exact(headers.len())
        .map_err(|_| IommuError::JournalFull)?;
    let mut transport = Transport::start(controller, headers.len())?;
    for (i, (endpoint, header)) in headers.into_iter().enumerate() {
        let observed = transport.probe(endpoint, NonZeroU64::new(i as u64 + 1).unwrap())?;
        if observed.effect == IommuCommandEffectV2::Committed {
            discovered.push(DiscoveredEndpoint {
                header,
                endpoint,
                reserved: observed.reserved,
            });
        }
    }
    Ok((transport, discovered))
}

impl Transport {
    /// Private diagnostic admission: an actual persistent Frame fence must be
    /// borrowed through the resource owner before an event cursor is installed.
    pub(in crate::iommu) fn prepare_diagnostic_fault_window(
        &mut self,
        authority: &crate::iommu::authority::diagnostic_probe::FencedProbeBorrowV1<'_>,
        expected_count: u16,
    ) -> Result<DiagnosticFaultExpectationV2, IommuError> {
        if self.diagnostic_fault.is_some() || self.activation_fault.is_some() {
            return Err(IommuError::TransportInvalidated);
        }
        self.healthy()?;
        self.observe_faults()?; // any earlier actual fault remains invalidating
        let (expected_backend, endpoint, address) = authority
            .observation_parts()
            .ok_or(IommuError::TransportInvalidated)?;
        let backend = match self.lane {
            QueueLaneStateV2::Ready {
                backend_incarnation,
                next_sequence: Some(_),
                ..
            } if backend_incarnation == expected_backend => backend_incarnation,
            _ => return Err(IommuError::TransportInvalidated),
        };
        let expected =
            self.faults
                .next_diagnostic_expectation(backend, endpoint, address, expected_count)?;
        self.diagnostic_fault = Some(DiagnosticFaultWindowV2::new(expected)?);
        Ok(expected)
    }
    pub(in crate::iommu) fn check_diagnostic_arm_window(
        &mut self,
        expected: DiagnosticFaultExpectationV2,
    ) -> Result<(), IommuError> {
        self.healthy()?;
        self.observe_faults()?;
        if !matches!(self.lane, QueueLaneStateV2::Ready { backend_incarnation, next_sequence: Some(_), .. }
            if backend_incarnation == expected.incarnation)
            || self.faults.next_diagnostic_expectation(
                expected.incarnation,
                expected.endpoint,
                expected.address,
                expected.count,
            )? != expected
            || !self
                .diagnostic_fault
                .as_ref()
                .is_some_and(|window| window.pending_matches(expected))
        {
            return Err(IommuError::TransportInvalidated);
        }
        Ok(())
    }
    pub(in crate::iommu) fn domain_bounds(&self) -> (u32, u32) {
        self.domain_bounds
    }
    /// Called only with a resource-layer validated domain/binding. The ledger
    /// preserves full identity, and software state changes only after healthy ACK.
    pub(in crate::iommu) fn submit_mapping(
        &mut self,
        operation: crate::iommu::backend::IommuCommandOperationV2,
        mapping: crate::iommu::state::IommuMappingIdentityV2,
    ) -> IommuCommandResultV2 {
        use crate::iommu::backend::{IommuCommandOperationV2, IommuCommandRequestV2};
        let (incarnation, sequence) = match self.lane {
            QueueLaneStateV2::Ready {
                backend_incarnation,
                next_sequence: Some(sequence),
                ..
            } => (backend_incarnation, sequence),
            _ => {
                return IommuCommandResultV2::rejected_before_request(
                    IommuError::TransportInvalidated,
                );
            }
        };
        let request = IommuCommandRequestV2::new(incarnation, sequence, operation, mapping);
        if let Err(error) = self.config_bounds.validate_mapping(&mapping) {
            return IommuCommandResultV2::rejected_before_request(error);
        }
        let index = match operation {
            IommuCommandOperationV2::Map => match self.routes.preflight_map(&mapping) {
                Ok(_) => None,
                Err(error) => return IommuCommandResultV2::rejected_before_request(error),
            },
            IommuCommandOperationV2::Unmap => match self.routes.exact_index(&mapping) {
                Ok(index) => Some(index),
                Err(error) => return IommuCommandResultV2::rejected_before_request(error),
            },
        };
        let wire = match encode_mapping_command(request) {
            Ok(wire) => wire,
            Err(error) => return IommuCommandResultV2::rejected_before_request(error),
        };
        let remaining = self
            .memory
            .as_ref()
            .map_or(0, |m| usize::from(m.layout.slot_count))
            .saturating_sub(usize::try_from(sequence.get() - 1).unwrap_or(usize::MAX));
        if (operation == IommuCommandOperationV2::Unmap && self.reserved_unmaps == 0)
            || require_cleanup_capacity(
                remaining,
                self.reserved_detaches + self.reserved_unmaps,
                operation == IommuCommandOperationV2::Map,
            )
            .is_err()
        {
            return IommuCommandResultV2::rejected_before_request(IommuError::JournalFull);
        }
        if let Err(reason) = self.lane.admit(request) {
            self.lane.invalidate(reason);
            return IommuCommandResultV2::identity_invalidated(
                request.identity,
                reason.as_iommu_error(),
                reason,
            );
        }
        if operation == IommuCommandOperationV2::Map {
            self.reserved_unmaps += 1;
        }
        let result = match self.submit_wire(request, wire.bytes()) {
            Ok((result, _, _, _)) => result,
            Err(error) => IommuCommandResultV2::unknown(
                request.identity,
                error,
                IommuActivationInvalidationV2::CommandOutcomeUnknown,
            ),
        };
        let result = finish_backend_command_v2(Some(&mut self.lane), request, result);
        match (operation, result.effect, result.activation_health) {
            (
                IommuCommandOperationV2::Map,
                IommuCommandEffectV2::Committed,
                IommuActivationHealthV2::Healthy,
            ) => self.routes.commit_map_after_hardware(mapping),
            (
                IommuCommandOperationV2::Unmap,
                IommuCommandEffectV2::Committed,
                IommuActivationHealthV2::Healthy,
            ) => {
                self.routes
                    .commit_unmap_after_hardware(index.expect("preflight exact route"), &mapping);
                self.reserved_unmaps -= 1;
            }
            (
                IommuCommandOperationV2::Map,
                IommuCommandEffectV2::RejectedNoRequestedEffect(_),
                _,
            ) => self.reserved_unmaps -= 1,
            _ => {} // Unknown or poisoned completion keeps cleanup capacity and route custody.
        }
        result
    }
    pub(in crate::iommu) fn bind_endpoint(
        &mut self,
        operation: crate::iommu::backend::EndpointOperationV2,
        domain: crate::iommu::state::IommuDomainIdentityV2,
        endpoint: u32,
        endpoint_generation: NonZeroU64,
        binding_generation: NonZeroU64,
    ) -> IommuCommandResultV2 {
        use crate::iommu::backend::{EndpointOperationV2, EndpointRequestV2};
        let sequence = match self.lane {
            QueueLaneStateV2::Ready {
                next_sequence: Some(sequence),
                ..
            } => sequence,
            _ => {
                return IommuCommandResultV2::rejected_before_request(
                    IommuError::TransportInvalidated,
                );
            }
        };
        let remaining = self
            .memory
            .as_ref()
            .map_or(0, |m| usize::from(m.layout.slot_count))
            .saturating_sub(usize::try_from(sequence.get() - 1).unwrap_or(usize::MAX));
        if operation == EndpointOperationV2::Detach && self.routes.has_domain(domain) {
            return IommuCommandResultV2::rejected_before_request(IommuError::Overlap);
        }
        let reserved = self.reserved_detaches + self.reserved_unmaps;
        if (operation == EndpointOperationV2::Detach && self.reserved_detaches == 0)
            || require_cleanup_capacity(
                remaining,
                reserved,
                operation == EndpointOperationV2::Attach,
            )
            .is_err()
        {
            return IommuCommandResultV2::rejected_before_request(IommuError::JournalFull);
        }
        let request = EndpointRequestV2::new(
            NonZeroU64::MIN,
            sequence,
            operation,
            domain,
            endpoint,
            endpoint_generation,
            binding_generation,
        );
        if let Err(reason) = self.lane.admit(request) {
            self.lane.invalidate(reason);
            return IommuCommandResultV2::identity_invalidated(
                request.command_identity(),
                reason.as_iommu_error(),
                reason,
            );
        }
        if operation == EndpointOperationV2::Attach {
            self.reserved_detaches += 1;
        }
        let result = match self.submit_wire(request, &request.wire()) {
            Ok((result, _, _, _)) => result,
            Err(error) => IommuCommandResultV2::unknown(
                request.command_identity(),
                error,
                IommuActivationInvalidationV2::CommandOutcomeUnknown,
            ),
        };
        let result = finish_backend_command_v2(Some(&mut self.lane), request, result);
        if (operation == EndpointOperationV2::Detach
            && result.effect == IommuCommandEffectV2::Committed)
            || (operation == EndpointOperationV2::Attach
                && matches!(
                    result.effect,
                    IommuCommandEffectV2::RejectedNoRequestedEffect(_)
                ))
        {
            self.reserved_detaches -= 1;
        }
        result
    }
}
