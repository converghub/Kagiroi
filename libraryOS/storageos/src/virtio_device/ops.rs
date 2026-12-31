use super::queue::{
    AvailIndexIndeterminateV1, DescriptorWriteReceiptV1, ExactIdleQueueReceiptV1,
    PreparedQueueIncarnationV1, QueueOwnerViolationV1, QueueReincarnationStateV1,
    QueueRingClearCandidateV1, QueueRingClearReceiptV1, QueueState,
    StorageCacheMaintenanceFailureV1, StorageCacheMaintenanceReceiptV1, StorageDeviceQueueOwnerV1,
    StorageQueueDmaOwnerIdentityV1, StorageQueueInvalidationV1, TempDesc, UsedReceiptViolationV1,
    VirtioBlkReqHeader, VirtioQueue, VirtqDesc, VirtqUsedElem, VringMappingReceiptV1,
    log_vring_sample_bytes, map_vring_pages,
};
use super::transport_state::{
    StorageDeviceStopReceiptV1, StorageLiveQueueValidationReceiptV1,
    StorageQueueActivationReceiptV1,
};
use super::*;
use crate::storage_core::block_io::BlockWrite;
use crate::storage_core::runtime::try_copy;
use abi::bootchk::BootchkQueueError;
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
use abi::cache::{CACHE_MAINT_FLUSH_INVALIDATE, CACHE_MAINT_INVALIDATE};
use core::sync::atomic::{AtomicBool, Ordering};
use kagiroi_compat_rt as lc;
use libos_common::dma::{DmaManager, lease_boot_dma_role};
use spin::Mutex;

static STORAGE_VRING_CACHE_MAINT_FAIL_LOGGED: AtomicBool = AtomicBool::new(false);
#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
const CACHE_MAINT_FLUSH_INVALIDATE: u32 = 0;
#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
const CACHE_MAINT_INVALIDATE: u32 = 0;

fn bootchk_queue_state(queue: &VirtioQueue, device: &'static str, qidx: u16) {
    let avail = unsafe { core::ptr::read_volatile((queue.avail_uva + 2) as *const u16) };
    let used = queue.raw_used_idx();
    if avail.wrapping_sub(used) > queue.len {
        libos_common::telemetry_ring::diag_flags_mark(
            libos_common::telemetry_ring::DIAG_FLAG_VIRTIO_QUEUE,
        );
        let err = BootchkQueueError {
            id: "virtio_queue",
            reason: "idx_overflow",
            device,
            qidx,
            size: queue.len,
            avail,
            used,
            last_avail: queue.last_avail_idx(),
            last_used: queue.last_used_idx(),
            ring_pfn: queue.base_pfn() as u64,
        };
        serial_println!("{err}");
        let _ = lc::exo_abort();
        loop {
            core::hint::spin_loop();
        }
    }
}

#[allow(dead_code)]
pub struct VirtioRuntime {
    pub device_id: u16,
    queue_owner: Option<StorageDeviceQueueOwnerV1>,
    transport: Option<TransportState>,
    dma_manager: Option<DmaManager>,
    dma_region_id: Option<u32>,
    vring_mapping: Option<VringMappingReceiptV1>,
    queue_index: u16,
    admission_owned: bool,
    lifecycle: StorageRuntimeLifecycleV1,
    stop_receipt: Option<StorageDeviceStopReceiptV1>,
    rollback_failure: Option<StorageRollbackFailureV1>,
    reincarnation_evidence: Option<QueueReincarnationProgressV1>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum StorageInitPhaseV1 {
    AdmissionAcquired,
    DmaRegistered,
    VringMapped,
    TransportMapped,
    DeviceMutationStarted,
    QueueActivationAttempted,
    ReadyToCommit,
    RollbackClaimed,
    RollbackQuarantined,
    RolledBack,
    Committed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StorageRuntimeLifecycleV1 {
    Live,
    RollbackClaimed,
    RollbackQuarantined,
    Stopped,
}

fn should_execute_runtime_close_v1(lifecycle: StorageRuntimeLifecycleV1) -> Result<bool> {
    match lifecycle {
        StorageRuntimeLifecycleV1::Live | StorageRuntimeLifecycleV1::RollbackClaimed => Ok(true),
        StorageRuntimeLifecycleV1::Stopped => Ok(false),
        StorageRuntimeLifecycleV1::RollbackQuarantined => Err(Error::PermissionDenied),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum StorageRollbackStepV1 {
    StopDevice,
    UnregisterDma,
    UnmapVring,
    CloseConfigMappings,
}

#[allow(
    dead_code,
    reason = "typed rollback failure is retained for recovery and never used as acceptance proof"
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct StorageRollbackFailureV1 {
    step: StorageRollbackStepV1,
    error: Error,
}

#[allow(dead_code, reason = "retained in queue reincarnation evidence")]
struct StorageQueueActivationCandidateV1 {
    queue_index: u16,
    queue_len: u16,
    next_incarnation: u64,
}

#[allow(
    dead_code,
    reason = "typed progress remains attached to runtime or quarantine"
)]
struct QueueReincarnationProgressV1 {
    phase: QueueReincarnationStateV1,
    failed_phase: Option<QueueReincarnationStateV1>,
    idle_receipt: Option<ExactIdleQueueReceiptV1>,
    live_validation: Option<StorageLiveQueueValidationReceiptV1>,
    old_stop_receipt: Option<StorageDeviceStopReceiptV1>,
    ring_clear_receipt: Option<QueueRingClearReceiptV1>,
    activation_candidate: Option<StorageQueueActivationCandidateV1>,
    activation_receipt: Option<StorageQueueActivationReceiptV1>,
    failure: Option<Error>,
}

/// Move-only queue reincarnation transaction. It temporarily owns the exact
/// queue/state pair, every transition receipt, and the uncommitted next
/// incarnation. No runtime field or shared ring byte can manufacture these
/// authorities after the transaction starts.
struct QueueReincarnationTransactionV1 {
    owner: StorageDeviceQueueOwnerV1,
    queue: VirtioQueue,
    state: QueueState,
    prepared: PreparedQueueIncarnationV1,
    progress: QueueReincarnationProgressV1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QueuePublicationPhaseV1 {
    Planning,
    DescriptorsValidated,
    SlotValidated,
    AllocatorCommitted,
    IndexIndeterminate,
    IndexValidated,
    InFlight,
    Notified,
    FailedClosed,
}

/// Fixed-state mirror of the split-ring publication contract. Production
/// advances this model at the same boundaries as the actual ring. Unit fault
/// injection uses the identical transitions to prove mutation/notify posture
/// without manufacturing a fake virtio device or treating logs as proof.
#[allow(
    dead_code,
    reason = "fields are retained as typed publication evidence"
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct QueuePublicationProgressV1 {
    phase: QueuePublicationPhaseV1,
    shared_avail_advanced: bool,
    queue_avail_advanced: bool,
    state_avail_advanced: bool,
    allocator_committed: bool,
    in_flight: bool,
    notify_count: u8,
    exact_stop_or_quarantine_required: bool,
    republish_allowed: bool,
}

impl QueuePublicationProgressV1 {
    fn new() -> Self {
        Self {
            phase: QueuePublicationPhaseV1::Planning,
            shared_avail_advanced: false,
            queue_avail_advanced: false,
            state_avail_advanced: false,
            allocator_committed: false,
            in_flight: false,
            notify_count: 0,
            exact_stop_or_quarantine_required: false,
            republish_allowed: true,
        }
    }

    fn mark_descriptors_validated(&mut self) {
        self.phase = QueuePublicationPhaseV1::DescriptorsValidated;
    }

    fn mark_slot_validated(&mut self) {
        self.phase = QueuePublicationPhaseV1::SlotValidated;
    }

    fn mark_allocator_committed(&mut self) {
        self.phase = QueuePublicationPhaseV1::AllocatorCommitted;
        self.allocator_committed = true;
    }

    fn begin_index_publication(
        mut self,
        index: AvailIndexIndeterminateV1,
        index_ptr: *const u8,
        index_len: usize,
    ) -> QueuePostPublicationTokenV1 {
        self.mark_index_indeterminate();
        QueuePostPublicationTokenV1 {
            index,
            index_ptr,
            index_len,
            progress: self,
        }
    }

    fn mark_index_indeterminate(&mut self) {
        self.phase = QueuePublicationPhaseV1::IndexIndeterminate;
        self.shared_avail_advanced = true;
        self.queue_avail_advanced = true;
        self.state_avail_advanced = true;
        self.republish_allowed = false;
    }

    fn mark_index_validated(&mut self) {
        self.phase = QueuePublicationPhaseV1::IndexValidated;
    }

    fn mark_in_flight(&mut self) {
        self.phase = QueuePublicationPhaseV1::InFlight;
        self.in_flight = true;
    }

    fn mark_notified(&mut self) {
        self.phase = QueuePublicationPhaseV1::Notified;
        self.notify_count = 1;
    }

    fn fail_closed(&mut self) {
        self.phase = QueuePublicationPhaseV1::FailedClosed;
        self.exact_stop_or_quarantine_required = true;
        self.republish_allowed = false;
    }
}

/// Move-only authority proving that shared `avail.idx` may already be visible.
/// It can leave the runtime only through `finish_queue_publication_exact`,
/// whose every fallible branch performs exact stop or typed quarantine.
struct QueuePostPublicationTokenV1 {
    index: AvailIndexIndeterminateV1,
    index_ptr: *const u8,
    index_len: usize,
    progress: QueuePublicationProgressV1,
}

impl QueueReincarnationTransactionV1 {
    fn new(
        mut owner: StorageDeviceQueueOwnerV1,
        idle_receipt: ExactIdleQueueReceiptV1,
    ) -> core::result::Result<Self, (StorageDeviceQueueOwnerV1, QueueOwnerViolationV1)> {
        let prepared = match owner.prepare_reincarnation_from_receipt(&idle_receipt) {
            Ok(prepared) => prepared,
            Err(violation) => return Err((owner, violation)),
        };
        let Some(state) = owner.state.take() else {
            return Err((owner, QueueOwnerViolationV1::MissingState));
        };
        let Some(queue) = owner.queue.take() else {
            owner.state = Some(state);
            return Err((owner, QueueOwnerViolationV1::MissingQueue));
        };
        owner.reincarnation = QueueReincarnationStateV1::IdleValidated;
        Ok(Self {
            owner,
            queue,
            state,
            prepared,
            progress: QueueReincarnationProgressV1 {
                phase: QueueReincarnationStateV1::IdleValidated,
                failed_phase: None,
                idle_receipt: Some(idle_receipt),
                live_validation: None,
                old_stop_receipt: None,
                ring_clear_receipt: None,
                activation_candidate: None,
                activation_receipt: None,
                failure: None,
            },
        })
    }

    fn queue(&self) -> &VirtioQueue {
        &self.queue
    }

    fn queue_mut(&mut self) -> &mut VirtioQueue {
        &mut self.queue
    }

    fn state(&self) -> &QueueState {
        &self.state
    }

    fn mark_live_validated(&mut self, receipt: StorageLiveQueueValidationReceiptV1) {
        self.owner.reincarnation = QueueReincarnationStateV1::LiveQueueValidated;
        self.progress.phase = QueueReincarnationStateV1::LiveQueueValidated;
        self.progress.live_validation = Some(receipt);
    }

    fn mark_old_device_stopped(&mut self, receipt: StorageDeviceStopReceiptV1) {
        self.owner.reincarnation = QueueReincarnationStateV1::OldDeviceStopped;
        self.progress.phase = QueueReincarnationStateV1::OldDeviceStopped;
        self.progress.old_stop_receipt = Some(receipt);
    }

    fn mark_ring_cleared(&mut self, receipt: QueueRingClearReceiptV1) {
        self.owner.reincarnation = QueueReincarnationStateV1::RingCleared;
        self.progress.phase = QueueReincarnationStateV1::RingCleared;
        self.progress.ring_clear_receipt = Some(receipt);
    }

    fn mark_activation_candidate(&mut self, candidate: StorageQueueActivationCandidateV1) {
        self.owner.reincarnation = QueueReincarnationStateV1::ActivationCandidate;
        self.progress.phase = QueueReincarnationStateV1::ActivationCandidate;
        self.progress.activation_candidate = Some(candidate);
    }

    fn mark_activation_configured(&mut self, receipt: StorageQueueActivationReceiptV1) {
        self.owner.reincarnation = QueueReincarnationStateV1::ActivationConfigured;
        self.progress.phase = QueueReincarnationStateV1::ActivationConfigured;
        self.progress.activation_receipt = Some(receipt);
    }

    fn record_cache_failure(&mut self, failure: StorageCacheMaintenanceFailureV1) {
        self.owner.invalidation = Some(StorageQueueInvalidationV1::CacheMaintenance {
            start: failure.start,
            len: failure.len,
            op: failure.op,
            failed_page: failure.failed_page,
            error: failure.error,
        });
    }

    fn commit(mut self) -> (StorageDeviceQueueOwnerV1, QueueReincarnationProgressV1) {
        if self.progress.live_validation.is_none()
            || self.progress.old_stop_receipt.is_none()
            || self.progress.ring_clear_receipt.is_none()
            || self.progress.activation_candidate.is_none()
            || self.progress.activation_receipt.is_none()
        {
            fail_stop_with_owned_quarantine_v1(self);
        }
        // This is the deliberately infallible suffix. The driver-owned
        // incarnation/cursors change only after configure_queue succeeded.
        self.prepared.commit(&mut self.state);
        self.owner.queue = Some(self.queue);
        self.owner.state = Some(self.state);
        self.owner.reincarnation = QueueReincarnationStateV1::Committed;
        self.progress.phase = QueueReincarnationStateV1::Committed;
        (self.owner, self.progress)
    }

    fn fail(mut self, error: Error) -> (StorageDeviceQueueOwnerV1, QueueReincarnationProgressV1) {
        let failed_phase = self.progress.phase;
        self.owner.queue = Some(self.queue);
        self.owner.state = Some(self.state);
        if self.owner.invalidation.is_none() {
            self.owner.invalidation = Some(StorageQueueInvalidationV1::Reincarnation {
                phase: failed_phase,
                error,
            });
        }
        self.owner.reincarnation = QueueReincarnationStateV1::Invalidated;
        self.progress.failed_phase = Some(failed_phase);
        self.progress.phase = QueueReincarnationStateV1::Invalidated;
        self.progress.failure = Some(error);
        (self.owner, self.progress)
    }
}

struct StorageInitAttemptV1 {
    phase: StorageInitPhaseV1,
    transport: Option<TransportState>,
    dma_manager: Option<DmaManager>,
    dma_region_id: Option<u32>,
    vring_mapping: Option<VringMappingReceiptV1>,
    queue: Option<VirtioQueue>,
    queue_index: u16,
    queue_may_be_live: bool,
    admission_owned: bool,
    stop_receipt: Option<StorageDeviceStopReceiptV1>,
}

unsafe impl Send for StorageInitAttemptV1 {}

#[allow(
    dead_code,
    reason = "quarantine is a typed recovery boundary retaining all exact authorities"
)]
struct StorageInitRollbackQuarantineV1 {
    attempt: StorageInitAttemptV1,
    primary_error: Error,
    cleanup_failure: StorageRollbackFailureV1,
}

unsafe impl Send for StorageInitRollbackQuarantineV1 {}

#[allow(
    dead_code,
    reason = "global typed quarantine owns every unresolved runtime authority"
)]
struct StorageRuntimeRollbackQuarantineV1 {
    device_id: u16,
    queue_index: u16,
    queue_owner: StorageDeviceQueueOwnerV1,
    transport: Option<TransportState>,
    dma_manager: Option<DmaManager>,
    dma_region_id: Option<u32>,
    vring_mapping: Option<VringMappingReceiptV1>,
    admission_owned: bool,
    stop_receipt: Option<StorageDeviceStopReceiptV1>,
    reincarnation_evidence: Option<QueueReincarnationProgressV1>,
    cleanup_failure: StorageRollbackFailureV1,
}

unsafe impl Send for StorageRuntimeRollbackQuarantineV1 {}

static STORAGE_INIT_ADMISSION_HELD: AtomicBool = AtomicBool::new(false);

struct FixedQuarantineSlotV1<T> {
    owner: Option<T>,
}

impl<T> FixedQuarantineSlotV1<T> {
    const fn empty() -> Self {
        Self { owner: None }
    }

    fn is_occupied(&self) -> bool {
        self.owner.is_some()
    }

    fn retain_exact(&mut self, owner: T) -> core::result::Result<(), T> {
        if self.owner.is_some() {
            Err(owner)
        } else {
            self.owner = Some(owner);
            Ok(())
        }
    }
}

static STORAGE_INIT_ROLLBACK_QUARANTINE: Mutex<
    FixedQuarantineSlotV1<StorageInitRollbackQuarantineV1>,
> = Mutex::new(FixedQuarantineSlotV1::empty());
static STORAGE_RUNTIME_ROLLBACK_QUARANTINE: Mutex<
    FixedQuarantineSlotV1<StorageRuntimeRollbackQuarantineV1>,
> = Mutex::new(FixedQuarantineSlotV1::empty());

fn fail_stop_with_owned_quarantine_v1<T>(owner: T) -> ! {
    // This path is an invariant failure: admission guarantees that a second
    // unresolved owner cannot exist. Keep the exact owner live on this stack
    // even if process abort is unavailable; never drop it to manufacture an
    // empty quarantine slot.
    let _ = lc::exo_abort();
    loop {
        core::hint::black_box(&owner);
        core::hint::spin_loop();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StrictCompletionV1 {
    Completed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GetIdCompletionV1 {
    Completed,
    Unsupported,
}

fn decode_strict_block_status(status: u8) -> Result<StrictCompletionV1> {
    match status {
        VIRTIO_BLK_S_OK => Ok(StrictCompletionV1::Completed),
        VIRTIO_BLK_S_IOERR | VIRTIO_BLK_S_UNSUPP => Err(Error::IOError),
        _ => Err(Error::InvalidArgument),
    }
}

fn decode_get_id_status(status: u8) -> Result<GetIdCompletionV1> {
    match status {
        VIRTIO_BLK_S_OK => Ok(GetIdCompletionV1::Completed),
        VIRTIO_BLK_S_UNSUPP => Ok(GetIdCompletionV1::Unsupported),
        VIRTIO_BLK_S_IOERR => Err(Error::IOError),
        _ => Err(Error::InvalidArgument),
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
fn cache_maint_vring_range_exact(
    manager: &DmaManager,
    region_id: u32,
    layout: StorageQueueLayoutV1,
    ptr: *const u8,
    len: usize,
    op: u32,
) -> core::result::Result<StorageCacheMaintenanceReceiptV1, StorageCacheMaintenanceFailureV1> {
    let start = ptr as usize;
    let fail = |failed_page: usize, error: Error| StorageCacheMaintenanceFailureV1 {
        start,
        len,
        op,
        failed_page,
        error,
    };
    if len == 0 {
        return Err(fail(0, Error::InvalidArgument));
    }
    let end = start
        .checked_add(len)
        .ok_or_else(|| fail(0, Error::InvalidArgument))?;
    let limit = vring_base()
        .checked_add(layout.pages() * 0x1000)
        .ok_or_else(|| fail(0, Error::InvalidArgument))?;
    if start < vring_base() || end > limit {
        return Err(fail(0, Error::InvalidArgument));
    }
    let page_caps = manager
        .registration_page_caps(region_id)
        .ok_or_else(|| fail(0, Error::PermissionDenied))?;
    if page_caps.len() != layout.pages() {
        return Err(fail(0, Error::PermissionDenied));
    }
    let first_page = (start - vring_base()) / 0x1000;
    let last_page = (end - 1 - vring_base()) / 0x1000;
    for page_idx in first_page..=last_page {
        let cap = page_caps
            .get(page_idx)
            .ok_or_else(|| fail(page_idx, Error::PermissionDenied))?;
        let page_uva = vring_base() + page_idx * 0x1000;
        lc::sys_exo_cache_maint(cap as *const _, page_uva as u64, 0x1000, op)
            .map_err(|error| fail(page_idx, error))?;
    }
    Ok(StorageCacheMaintenanceReceiptV1::new(
        start,
        len,
        op,
        first_page,
        last_page - first_page + 1,
    ))
}

#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
fn cache_maint_vring_range_exact(
    manager: &DmaManager,
    region_id: u32,
    layout: StorageQueueLayoutV1,
    ptr: *const u8,
    len: usize,
    op: u32,
) -> core::result::Result<StorageCacheMaintenanceReceiptV1, StorageCacheMaintenanceFailureV1> {
    let _ = (manager, region_id, layout);
    let start = ptr as usize;
    if len == 0 {
        return Err(StorageCacheMaintenanceFailureV1 {
            start,
            len,
            op,
            failed_page: 0,
            error: Error::InvalidArgument,
        });
    }
    flush_cache_range(ptr, len);
    Ok(StorageCacheMaintenanceReceiptV1::new(start, len, op, 0, 1))
}

/// The AArch64 PHYS_PAGE backend maintains complete 4 KiB pages. Two
/// ascending ranges sharing their boundary page need that page only once.
/// Keep disjoint runs separate, including on backends that touch cache lines.
fn for_each_cache_run(
    mut ranges: &[(usize, usize)],
    full_pages: bool,
    mut maintain: impl FnMut(usize, usize) -> Result<()>,
) -> Result<()> {
    while let Some((&(start, len), rest)) = ranges.split_first() {
        ranges = rest;
        let mut end = start.checked_add(len).ok_or(Error::InvalidArgument)?;
        if len == 0 {
            return Err(Error::InvalidArgument);
        }
        if full_pages {
            while let Some((&(next, size), rest)) = ranges.split_first() {
                if next < start || next / 4096 > (end - 1) / 4096 || size == 0 {
                    break;
                }
                end = end.max(next.checked_add(size).ok_or(Error::InvalidArgument)?);
                ranges = rest;
            }
        }
        maintain(start, end - start)?;
    }
    Ok(())
}

fn expected_used_len_for_status(
    status: u8,
    success_written_len: u32,
) -> core::result::Result<u32, UsedReceiptViolationV1> {
    match status {
        VIRTIO_BLK_S_OK => Ok(success_written_len),
        // Error and unsupported completions write only the status byte. The
        // receipt remains exact without making GET_ID UNSUPP unreachable.
        VIRTIO_BLK_S_IOERR | VIRTIO_BLK_S_UNSUPP => Ok(1),
        observed => Err(UsedReceiptViolationV1::CompletionStatus { observed }),
    }
}

fn next_rollback_step_v1(
    transport_owned: bool,
    stop_receipt_owned: bool,
    dma_region_owned: bool,
    vring_mapping_owned: bool,
) -> Option<StorageRollbackStepV1> {
    if transport_owned && !stop_receipt_owned {
        Some(StorageRollbackStepV1::StopDevice)
    } else if dma_region_owned {
        Some(StorageRollbackStepV1::UnregisterDma)
    } else if vring_mapping_owned {
        Some(StorageRollbackStepV1::UnmapVring)
    } else if transport_owned {
        Some(StorageRollbackStepV1::CloseConfigMappings)
    } else {
        None
    }
}

/// The single StorageOS authority-close state machine used by both failed
/// construction and a committed runtime. A successful step clears only the
/// authority it actually closed; a failed step leaves that authority and every
/// dependent authority in the caller-owned transaction for quarantine.
fn rollback_storage_device_authorities_exact_v1(
    transport: &mut Option<TransportState>,
    dma_manager: &mut Option<DmaManager>,
    dma_region_id: &mut Option<u32>,
    vring_mapping: &mut Option<VringMappingReceiptV1>,
    stop_receipt: &mut Option<StorageDeviceStopReceiptV1>,
    queue_index: u16,
    queue_may_be_live: bool,
) -> core::result::Result<(), StorageRollbackFailureV1> {
    loop {
        let Some(step) = next_rollback_step_v1(
            transport.is_some(),
            stop_receipt.is_some(),
            dma_region_id.is_some(),
            vring_mapping.is_some(),
        ) else {
            // DmaManager is only a manager handle after its exact region has
            // been unregistered. It remains retained until every later close
            // step succeeds, so a partial failure quarantines the full ledger.
            *dma_manager = None;
            return Ok(());
        };

        match step {
            StorageRollbackStepV1::StopDevice => {
                let transport = transport.as_mut().ok_or(StorageRollbackFailureV1 {
                    step,
                    error: Error::PermissionDenied,
                })?;
                let mut receipt = transport
                    .stop_device_exact(queue_index, queue_may_be_live)
                    .map_err(|error| StorageRollbackFailureV1 { step, error })?;
                transport
                    .retire_endpoint_after_reset(&mut receipt)
                    .map_err(|error| StorageRollbackFailureV1 { step, error })?;
                // Publish the stop receipt immediately. Subsequent DMA/unmap
                // failure must never erase proof that device DMA was stopped.
                *stop_receipt = Some(receipt);
            }
            StorageRollbackStepV1::UnregisterDma => {
                let region_id = (*dma_region_id).ok_or(StorageRollbackFailureV1 {
                    step,
                    error: Error::PermissionDenied,
                })?;
                dma_manager
                    .as_mut()
                    .ok_or(StorageRollbackFailureV1 {
                        step,
                        error: Error::PermissionDenied,
                    })?
                    .unregister_region(region_id)
                    .map_err(|error| StorageRollbackFailureV1 { step, error })?;
                *dma_region_id = None;
            }
            StorageRollbackStepV1::UnmapVring => {
                vring_mapping
                    .as_mut()
                    .ok_or(StorageRollbackFailureV1 {
                        step,
                        error: Error::PermissionDenied,
                    })?
                    .unmap_exact()
                    .map_err(|error| StorageRollbackFailureV1 { step, error })?;
                *vring_mapping = None;
            }
            StorageRollbackStepV1::CloseConfigMappings => {
                transport
                    .as_mut()
                    .ok_or(StorageRollbackFailureV1 {
                        step,
                        error: Error::PermissionDenied,
                    })?
                    .close_config_mappings_exact()
                    .map_err(|error| StorageRollbackFailureV1 { step, error })?;
                *transport = None;
            }
        }
    }
}

enum IdentifyDeviceResult {
    Completed(Vec<u8>),
    Unsupported,
}

impl StorageInitAttemptV1 {
    fn try_acquire() -> Result<Self> {
        if STORAGE_INIT_ROLLBACK_QUARANTINE.lock().is_occupied()
            || STORAGE_RUNTIME_ROLLBACK_QUARANTINE.lock().is_occupied()
        {
            return Err(Error::PermissionDenied);
        }
        STORAGE_INIT_ADMISSION_HELD
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| Error::PermissionDenied)?;
        if STORAGE_INIT_ROLLBACK_QUARANTINE.lock().is_occupied()
            || STORAGE_RUNTIME_ROLLBACK_QUARANTINE.lock().is_occupied()
        {
            STORAGE_INIT_ADMISSION_HELD.store(false, Ordering::Release);
            return Err(Error::PermissionDenied);
        }
        Ok(Self {
            phase: StorageInitPhaseV1::AdmissionAcquired,
            transport: None,
            dma_manager: None,
            dma_region_id: None,
            vring_mapping: None,
            queue: None,
            queue_index: 0,
            queue_may_be_live: false,
            admission_owned: true,
            stop_receipt: None,
        })
    }

    fn rollback_exact(&mut self) -> core::result::Result<(), StorageRollbackFailureV1> {
        self.phase = StorageInitPhaseV1::RollbackClaimed;
        rollback_storage_device_authorities_exact_v1(
            &mut self.transport,
            &mut self.dma_manager,
            &mut self.dma_region_id,
            &mut self.vring_mapping,
            &mut self.stop_receipt,
            self.queue_index,
            self.queue_may_be_live,
        )?;
        self.queue = None;
        self.phase = StorageInitPhaseV1::RolledBack;
        Ok(())
    }

    fn release_admission(&mut self) {
        if self.admission_owned {
            self.admission_owned = false;
            STORAGE_INIT_ADMISSION_HELD.store(false, Ordering::Release);
        }
    }

    fn abort(mut self, primary_error: Error) -> Error {
        match self.rollback_exact() {
            Ok(()) => {
                self.release_admission();
                primary_error
            }
            Err(cleanup_failure) => {
                self.phase = StorageInitPhaseV1::RollbackQuarantined;
                let quarantine = StorageInitRollbackQuarantineV1 {
                    attempt: self,
                    primary_error,
                    cleanup_failure,
                };
                if let Err(owner) = STORAGE_INIT_ROLLBACK_QUARANTINE
                    .lock()
                    .retain_exact(quarantine)
                {
                    fail_stop_with_owned_quarantine_v1(owner);
                }
                cleanup_failure.error
            }
        }
    }

    fn commit(mut self, device_id: u16) -> Result<VirtioRuntime> {
        if self.phase != StorageInitPhaseV1::ReadyToCommit
            || self.transport.is_none()
            || self.dma_manager.is_none()
            || self.dma_region_id.is_none()
            || self.vring_mapping.is_none()
            || self.queue.is_none()
            || !self.admission_owned
        {
            return Err(self.abort(Error::PermissionDenied));
        }
        let dma_identity = self.dma_region_id.and_then(|region_id| {
            self.dma_manager
                .as_ref()
                .and_then(|manager| manager.get(region_id))
                .map(|region| {
                    StorageQueueDmaOwnerIdentityV1::new(
                        region_id,
                        region.phys_pfn(),
                        region.page_count(),
                        region.capability(),
                    )
                })
        });
        let Some(dma_identity) = dma_identity else {
            return Err(self.abort(Error::PermissionDenied));
        };
        let Some(queue) = self.queue.take() else {
            return Err(self.abort(Error::PermissionDenied));
        };
        let queue_len = queue.len;
        let queue_owner =
            match StorageDeviceQueueOwnerV1::new(queue, QueueState::new(queue_len), dma_identity) {
                Ok(owner) => owner,
                Err((queue, _state, _violation)) => {
                    self.queue = Some(queue);
                    return Err(self.abort(Error::PermissionDenied));
                }
            };
        let transport = self.transport.take();
        let dma_manager = self.dma_manager.take();
        let dma_region_id = self.dma_region_id.take();
        let vring_mapping = self.vring_mapping.take();
        self.phase = StorageInitPhaseV1::Committed;
        let admission_owned = core::mem::replace(&mut self.admission_owned, false);
        Ok(VirtioRuntime {
            device_id,
            queue_owner: Some(queue_owner),
            transport,
            dma_manager,
            dma_region_id,
            vring_mapping,
            queue_index: self.queue_index,
            admission_owned,
            lifecycle: StorageRuntimeLifecycleV1::Live,
            stop_receipt: self.stop_receipt,
            rollback_failure: None,
            reincarnation_evidence: None,
        })
    }
}

fn storage_queue_layouts(
    owned_ram: bool,
    build_volume: bool,
    bound: bool,
    home_record: &[Capability],
) -> (StorageQueueLayoutV1, Option<StorageQueueLayoutV1>) {
    use StorageQueueLayoutV1::*;
    if owned_ram && build_volume {
        (BulkBuildVolume, Some(BuildVolume))
    } else if owned_ram
        && bound
        && abi::storage::store_pages::split_home_record(home_record)
            .1
            .is_some()
    {
        (PackageStore, Some(Standard))
    } else {
        (Standard, None)
    }
}

impl VirtioRuntime {
    fn queue_owner(&self) -> Result<&StorageDeviceQueueOwnerV1> {
        self.queue_owner.as_ref().ok_or(Error::PermissionDenied)
    }

    fn queue_owner_mut(&mut self) -> Result<&mut StorageDeviceQueueOwnerV1> {
        self.queue_owner.as_mut().ok_or(Error::PermissionDenied)
    }

    fn queue(&self) -> Result<&VirtioQueue> {
        self.queue_owner()?.queue()
    }

    fn queue_mut(&mut self) -> Result<&mut VirtioQueue> {
        self.queue_owner_mut()?.queue_mut()
    }

    fn state(&self) -> Result<&QueueState> {
        self.queue_owner()?.state()
    }

    fn take_queue_owner(&mut self) -> Result<StorageDeviceQueueOwnerV1> {
        self.queue_owner.take().ok_or(Error::PermissionDenied)
    }

    fn restore_queue_owner(&mut self, owner: StorageDeviceQueueOwnerV1) {
        if let Some(previous) = self.queue_owner.replace(owner) {
            fail_stop_with_owned_quarantine_v1((previous, self.queue_owner.take()));
        }
    }

    #[inline]
    fn refresh_used_ring_for_poll(&mut self) -> Result<()> {
        let queue = self.queue()?;
        if queue.len == 0 {
            return Err(Error::InvalidArgument);
        }
        let slot = usize::from(self.state()?.last_used() % queue.len);
        let used = queue.used_uva;
        let elem_len = core::mem::size_of::<VirtqUsedElem>();
        let elem = used + 4 + slot * elem_len;
        self.maintain_unobserved_ranges(&[(used, 4), (elem, elem_len)], CACHE_MAINT_INVALIDATE)
    }

    /// The caller has finished writing every range. No ring read, write or
    /// device notification may intervene until all maintenance completes.
    fn maintain_unobserved_ranges(&mut self, ranges: &[(usize, usize)], op: u32) -> Result<()> {
        let full_pages = cfg!(all(target_arch = "aarch64", target_os = "none"));
        for_each_cache_run(ranges, full_pages, |start, len| {
            self.cache_maint_or_stop(start as *const u8, len, op)?;
            Ok(())
        })
    }

    fn cache_maint_vring_range(
        &self,
        ptr: *const u8,
        len: usize,
        op: u32,
    ) -> core::result::Result<StorageCacheMaintenanceReceiptV1, StorageCacheMaintenanceFailureV1>
    {
        let ((manager, region_id), mapping) = self
            .dma_manager
            .as_ref()
            .zip(self.dma_region_id)
            .zip(self.vring_mapping.as_ref())
            .ok_or(StorageCacheMaintenanceFailureV1 {
                start: ptr as usize,
                len,
                op,
                failed_page: 0,
                error: Error::PermissionDenied,
            })?;
        cache_maint_vring_range_exact(manager, region_id, mapping.layout, ptr, len, op)
    }

    fn cache_maint_or_stop(
        &mut self,
        ptr: *const u8,
        len: usize,
        op: u32,
    ) -> Result<StorageCacheMaintenanceReceiptV1> {
        match self.cache_maint_vring_range(ptr, len, op) {
            Ok(receipt) => Ok(receipt),
            Err(failure) => Err(self.invalidate_cache_maintenance(failure)),
        }
    }

    pub(super) fn initialise(ctx: &VirtioBlkDeviceCtx, cap_array: &[Capability]) -> Result<Self> {
        let mut init_msg: String<160> = String::new();
        let _ = write!(
            init_msg,
            "[STORAGEOS] runtime init begin did=0x{:04x} boot_caps={}",
            ctx.device_id,
            cap_array.len()
        );
        log_str(init_msg.as_str());
        let mut attempt = StorageInitAttemptV1::try_acquire()?;
        let setup = (|| -> Result<()> {
            let boot_info = unsafe { BootInfo::from_ptr(bootinfo_base() as *const u8) }
                .ok_or(Error::NotFound)?;
            let acquire = |layout: StorageQueueLayoutV1| unsafe {
                lease_boot_dma_role(boot_info, layout.role())
            };
            #[cfg(all(target_arch = "aarch64", target_os = "none"))]
            let record = unsafe { boot_info.home_page_caps() };
            #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
            let record = &[];
            let (preferred, fallback) = storage_queue_layouts(
                boot_info.has_abi_feature(abi::version::EXO_ABI_FEATURE_ALLOC_UNMAPPED_RAM_V1),
                cfg!(feature = "self-host-image-volume"),
                ctx.bound.is_some(),
                record,
            );
            let (layout, dma_lease) = match acquire(preferred) {
                Ok(lease) => (preferred, lease),
                // A previous initialisation may already own the smaller layout.
                // The second acquisition requires that exact arena and role.
                Err(
                    libos_common::dma::DmaArenaError::QueueCapacityUnavailable
                    | libos_common::dma::DmaArenaError::StaleProvenance,
                ) => {
                    let small = fallback.ok_or(Error::PermissionDenied)?;
                    (small, acquire(small).map_err(|_| Error::PermissionDenied)?)
                }
                Err(_) => return Err(Error::PermissionDenied),
            };
            let dma_lease = if let Some(bound) = ctx.bound {
                dma_lease.with_iommu_binding(bound.entry().binding)?
            } else {
                dma_lease
            };
            let leased_caps = dma_lease.page_caps().map_err(|_| Error::PermissionDenied)?;
            if dma_lease.role() != layout.role() || leased_caps.len() != layout.pages() {
                return Err(Error::InvalidArgument);
            }

            // Queue RAM is already retained by the process-local DMA arena.
            // Registration is the first device-facing stage. The Disabled
            // IOMMU backend fails before config mapping, status reset, queue
            // programming or IRQ mutation; failure returns the unregistered
            // lease to that bounded arena, without allocating another batch.
            let mut manager = DmaManager::new();
            let (region_id, base_pfn_raw, page_count) = {
                let region = manager.register_region(dma_lease)?;
                (region.id(), region.phys_pfn(), region.page_count())
            };
            attempt.dma_manager = Some(manager);
            attempt.dma_region_id = Some(region_id);
            attempt.phase = StorageInitPhaseV1::DmaRegistered;
            let base_pfn = u32::try_from(base_pfn_raw).map_err(|_| Error::InvalidArgument)?;
            if page_count != layout.pages() as u64 {
                return Err(Error::InvalidArgument);
            }

            let mapping = {
                let registered_caps = attempt
                    .dma_manager
                    .as_ref()
                    .and_then(|manager| manager.registration_page_caps(region_id))
                    .ok_or(Error::PermissionDenied)?;
                map_vring_pages(layout, registered_caps)?
            };
            attempt.vring_mapping = Some(mapping);
            attempt.phase = StorageInitPhaseV1::VringMapped;
            unsafe {
                ptr::write_bytes(vring_base() as *mut u8, 0, layout.pages() * 4096);
            }
            cache_maint_vring_range_exact(
                attempt
                    .dma_manager
                    .as_ref()
                    .ok_or(Error::PermissionDenied)?,
                region_id,
                layout,
                vring_base() as *const u8,
                layout.pages() * 4096,
                CACHE_MAINT_FLUSH_INVALIDATE,
            )
            .map_err(|failure| failure.error)?;

            // Validate the worst-case local VRing layout before device status
            // mutation. The exact negotiated queue length is always <= this.
            let _prevalidated_queue =
                VirtioQueue::new(MAX_QUEUE_DEPTH as u16, base_pfn as u64, layout)?;
            attempt.transport = Some(TransportState::new(ctx, cap_array)?);
            attempt.phase = StorageInitPhaseV1::TransportMapped;

            attempt.phase = StorageInitPhaseV1::DeviceMutationStarted;
            let queue_len = attempt
                .transport
                .as_mut()
                .ok_or(Error::PermissionDenied)?
                .begin_device(0, SUPPORTED_FEATURES)?;
            if usize::from(queue_len) < MAX_TEMP_DESC {
                return Err(Error::InvalidArgument);
            }
            let mut queue = VirtioQueue::new(queue_len, base_pfn as u64, layout)?;
            let clear_candidate = queue.reset_state();
            let manager = attempt
                .dma_manager
                .as_ref()
                .ok_or(Error::PermissionDenied)?;
            cache_maint_vring_range_exact(
                manager,
                region_id,
                layout,
                vring_base() as *const u8,
                VRING_PAGES.saturating_mul(0x1000),
                CACHE_MAINT_FLUSH_INVALIDATE,
            )
            .map_err(|failure| failure.error)?;
            queue
                .validate_ring_clear_after_cache(clear_candidate)
                .map_err(|_| Error::IOError)?;
            bootchk_queue_state(&queue, "virtio-blk", 0);
            log_vring_sample_bytes(queue.desc_uva, "desc head", 32);
            log_vring_sample_bytes(queue.avail_uva, "avail head", 32);
            log_vring_sample_bytes(queue.used_uva, "used head", 32);
            attempt.queue = Some(queue);

            attempt.phase = StorageInitPhaseV1::QueueActivationAttempted;
            attempt.queue_may_be_live = true;
            let StorageInitAttemptV1 {
                transport,
                dma_manager,
                dma_region_id,
                queue,
                ..
            } = &mut attempt;
            let region_id = (*dma_region_id).ok_or(Error::PermissionDenied)?;
            let manager = dma_manager.as_ref().ok_or(Error::PermissionDenied)?;
            let registered_caps = manager
                .registration_page_caps(region_id)
                .ok_or(Error::PermissionDenied)?;
            let dma_cap = manager
                .get(region_id)
                .map(|region| region.capability())
                .ok_or(Error::PermissionDenied)?;
            let transport = transport.as_mut().ok_or(Error::PermissionDenied)?;
            transport.configure_queue(
                0,
                queue.as_ref().ok_or(Error::PermissionDenied)?,
                registered_caps,
                Some(dma_cap),
            )?;
            transport.activate_endpoint_dma(*dma_cap)?;
            attempt.phase = StorageInitPhaseV1::ReadyToCommit;
            Ok(())
        })();

        if let Err(error) = setup {
            return Err(attempt.abort(error));
        }
        attempt.commit(ctx.device_id)
    }

    pub fn doorbell(&mut self) -> Result<()> {
        let queue = self
            .queue_owner
            .as_ref()
            .ok_or(Error::PermissionDenied)?
            .queue()?;
        self.transport
            .as_mut()
            .ok_or(Error::PermissionDenied)?
            .notify(self.queue_index, queue)
    }

    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    pub(crate) fn capacity_sectors(&self) -> Result<u64> {
        self.transport
            .as_ref()
            .ok_or(Error::NotFound)?
            .capacity_sectors()
    }

    pub(crate) fn max_read_blocks(&self) -> u32 {
        self.queue().map_or(0, VirtioQueue::max_read_blocks)
    }

    pub(crate) fn read_completed_blocks(&mut self, lba: u64, block_count: u32) -> Result<&[u8]> {
        if block_count == 0 {
            return Ok(&[]);
        }
        if block_count > self.queue()?.max_read_blocks() {
            return Err(Error::InvalidArgument);
        }
        let total_bytes = block_count as usize * VIRTIO_BLK_SECTOR_SIZE;
        if total_bytes > u32::MAX as usize {
            return Err(Error::InvalidArgument);
        }
        self.reset_buffers(3)?;
        let (header_slice, data_slice, status_slice) = {
            let queue = self.queue_mut()?;
            let header = queue
                .alloc_scratch(core::mem::size_of::<VirtioBlkReqHeader>(), 16)
                .ok_or(Error::IOError)?;
            let data = queue
                .alloc_scratch(total_bytes, VIRTIO_BLK_SECTOR_SIZE)
                .ok_or(Error::IOError)?;
            let status = queue.alloc_scratch(1, 1).ok_or(Error::IOError)?;
            (header, data, status)
        };

        unsafe {
            ptr::write_volatile(
                header_slice.as_mut_ptr() as *mut VirtioBlkReqHeader,
                VirtioBlkReqHeader {
                    typ: VIRTIO_BLK_T_IN,
                    reserved: 0,
                    sector: lba,
                },
            );
            ptr::write_bytes(data_slice.as_mut_ptr(), 0, total_bytes);
            ptr::write_volatile(status_slice.as_mut_ptr(), 0xFF);
        }
        fence(Ordering::Release);
        self.maintain_unobserved_ranges(
            &[
                (header_slice.as_ptr() as usize, header_slice.len),
                (data_slice.as_ptr() as usize, data_slice.len),
                (status_slice.as_ptr() as usize, status_slice.len),
            ],
            CACHE_MAINT_FLUSH_INVALIDATE,
        )?;

        let descs = [
            TempDesc::new(
                header_slice.phys,
                core::mem::size_of::<VirtioBlkReqHeader>() as u32,
                false,
            ),
            TempDesc::new(data_slice.phys, total_bytes as u32, true),
            TempDesc::new(status_slice.phys, 1, true),
        ];

        let head = self.submit_temp_descs(&descs)?;
        let status_ptr = status_slice.as_ptr();
        let expected_written = (total_bytes as u32)
            .checked_add(1)
            .ok_or(Error::InvalidArgument)?;
        let status = self.wait_for_used(head, expected_written, status_ptr)?;
        self.cache_maint_or_stop(data_slice.as_ptr(), data_slice.len, CACHE_MAINT_INVALIDATE)?;
        decode_strict_block_status(status)?;

        // The exact completion, cache invalidation and status above precede
        // this borrow. Reusing the queue scratch or tearing it down requires
        // another exclusive borrow of this runtime.
        Ok(unsafe { core::slice::from_raw_parts(data_slice.as_ptr(), total_bytes) })
    }

    pub(crate) fn write_blocks_from(
        &mut self,
        lba: u64,
        block_count: u32,
        source: BlockWrite<'_>,
    ) -> Result<()> {
        if block_count == 0 {
            return Ok(());
        }
        let total_bytes = (block_count as usize)
            .checked_mul(VIRTIO_BLK_SECTOR_SIZE)
            .ok_or(Error::InvalidArgument)?;
        if !source.fits(total_bytes) || block_count > self.queue()?.max_read_blocks() {
            return Err(Error::InvalidArgument);
        }
        if total_bytes > u32::MAX as usize {
            return Err(Error::InvalidArgument);
        }
        self.reset_buffers(3)?;
        let (header_slice, data_slice, status_slice) = {
            let queue = self.queue_mut()?;
            let header = queue
                .alloc_scratch(core::mem::size_of::<VirtioBlkReqHeader>(), 16)
                .ok_or(Error::IOError)?;
            let data = queue
                .alloc_scratch(total_bytes, VIRTIO_BLK_SECTOR_SIZE)
                .ok_or(Error::IOError)?;
            let status = queue.alloc_scratch(1, 1).ok_or(Error::IOError)?;
            (header, data, status)
        };

        // reset_buffers established exclusive use of this idle queue. Fill the
        // exact private DMA extent before making any descriptor visible.
        source.copy_into(unsafe {
            core::slice::from_raw_parts_mut(data_slice.as_mut_ptr(), total_bytes)
        })?;
        unsafe {
            ptr::write_volatile(
                header_slice.as_mut_ptr() as *mut VirtioBlkReqHeader,
                VirtioBlkReqHeader {
                    typ: VIRTIO_BLK_T_OUT,
                    reserved: 0,
                    sector: lba,
                },
            );
            ptr::write_volatile(status_slice.as_mut_ptr(), 0xFF);
        }
        fence(Ordering::Release);
        self.maintain_unobserved_ranges(
            &[
                (header_slice.as_ptr() as usize, header_slice.len),
                (data_slice.as_ptr() as usize, data_slice.len),
                (status_slice.as_ptr() as usize, status_slice.len),
            ],
            CACHE_MAINT_FLUSH_INVALIDATE,
        )?;

        let descs = [
            TempDesc::new(
                header_slice.phys,
                core::mem::size_of::<VirtioBlkReqHeader>() as u32,
                false,
            ),
            TempDesc::new(data_slice.phys, total_bytes as u32, false),
            TempDesc::new(status_slice.phys, 1, true),
        ];

        let head = self.submit_temp_descs(&descs)?;
        let status_ptr = status_slice.as_ptr();
        let status = self.wait_for_used(head, 1, status_ptr)?;
        decode_strict_block_status(status)?;
        Ok(())
    }

    pub fn flush_device(&mut self) -> Result<()> {
        self.reset_buffers(2)?;
        let (header_slice, status_slice) = {
            let queue = self.queue_mut()?;
            let header = queue
                .alloc_scratch(core::mem::size_of::<VirtioBlkReqHeader>(), 16)
                .ok_or(Error::IOError)?;
            let status = queue.alloc_scratch(1, 1).ok_or(Error::IOError)?;
            (header, status)
        };

        unsafe {
            ptr::write_volatile(
                header_slice.as_mut_ptr() as *mut VirtioBlkReqHeader,
                VirtioBlkReqHeader {
                    typ: VIRTIO_BLK_T_FLUSH,
                    reserved: 0,
                    sector: 0,
                },
            );
            ptr::write_volatile(status_slice.as_mut_ptr(), 0xFF);
        }
        fence(Ordering::Release);
        self.maintain_unobserved_ranges(
            &[
                (header_slice.as_ptr() as usize, header_slice.len),
                (status_slice.as_ptr() as usize, status_slice.len),
            ],
            CACHE_MAINT_FLUSH_INVALIDATE,
        )?;

        let descs = [
            TempDesc::new(
                header_slice.phys,
                core::mem::size_of::<VirtioBlkReqHeader>() as u32,
                false,
            ),
            TempDesc::new(status_slice.phys, 1, true),
        ];

        let head = self.submit_temp_descs(&descs)?;
        let status_ptr = status_slice.as_ptr();
        let status = self.wait_for_used(head, 1, status_ptr)?;
        decode_strict_block_status(status)?;
        if crate::VERBOSE_LOG_ENABLED {
            log_str("[STORAGEOS] flush completed");
        }
        Ok(())
    }

    fn identify_device_result(&mut self) -> Result<IdentifyDeviceResult> {
        if crate::VERBOSE_LOG_ENABLED {
            log_str("[STORAGEOS][TRACE] identify_device begin");
        }
        self.reset_buffers(3)?;
        let (header_slice, data_slice, status_slice) = {
            let queue = self.queue_mut()?;
            let header = queue
                .alloc_scratch(core::mem::size_of::<VirtioBlkReqHeader>(), 16)
                .ok_or(Error::IOError)?;
            let data = queue
                .alloc_scratch(STORAGE_IDENT_BUFFER, VIRTIO_BLK_SECTOR_SIZE)
                .ok_or(Error::IOError)?;
            let status = queue.alloc_scratch(1, 1).ok_or(Error::IOError)?;
            (header, data, status)
        };
        let status_ptr = status_slice.as_ptr();

        if crate::VERBOSE_LOG_ENABLED {
            let mut buf_msg: String<192> = String::new();
            let _ = write!(
                buf_msg,
                "[STORAGEOS][TRACE] identify buffers header_uva=0x{:013x} data_uva=0x{:013x} status_uva=0x{:013x} scratch_base=0x{:013x} scratch_len={}",
                header_slice.as_ptr() as usize,
                data_slice.as_ptr() as usize,
                status_ptr as usize,
                self.queue()?.scratch_uva,
                self.queue()?.scratch_len
            );
            log_str(buf_msg.as_str());
        }

        if header_slice.as_ptr().is_null() || data_slice.as_ptr().is_null() || status_ptr.is_null()
        {
            log_str("[STORAGEOS] identify buffer null ptr");
            return Err(Error::InvalidArgument);
        }
        unsafe {
            ptr::write_volatile(
                header_slice.as_mut_ptr() as *mut VirtioBlkReqHeader,
                VirtioBlkReqHeader {
                    typ: VIRTIO_BLK_T_GET_ID,
                    reserved: 0,
                    sector: 0,
                },
            );
            ptr::write_bytes(data_slice.as_mut_ptr(), 0, STORAGE_IDENT_BUFFER);
            ptr::write_volatile(status_slice.as_mut_ptr(), 0xFF);
        }
        fence(Ordering::Release);
        self.maintain_unobserved_ranges(
            &[
                (header_slice.as_ptr() as usize, header_slice.len),
                (data_slice.as_ptr() as usize, data_slice.len),
                (status_slice.as_ptr() as usize, status_slice.len),
            ],
            CACHE_MAINT_FLUSH_INVALIDATE,
        )?;

        if crate::VERBOSE_LOG_ENABLED {
            header_slice.log_preview("identify header", 32);
            data_slice.log_preview("identify data", 32);
            status_slice.log_preview("identify status", 8);
        }

        let descs = [
            TempDesc::new(
                header_slice.phys,
                core::mem::size_of::<VirtioBlkReqHeader>() as u32,
                false,
            ),
            TempDesc::new(data_slice.phys, STORAGE_IDENT_BUFFER as u32, true),
            TempDesc::new(status_slice.phys, 1, true),
        ];

        let head = self.submit_temp_descs(&descs)?;
        let avail_idx = self.queue()?.raw_avail_idx();
        let used_idx = self.queue()?.raw_used_idx();
        if crate::VERBOSE_LOG_ENABLED {
            let mut submit_msg: String<192> = String::new();
            let _ = write!(
                submit_msg,
                "[STORAGEOS][TRACE] identify_device submit head={} avail_idx={} used_idx={} status_phys=0x{:x}",
                head, avail_idx, used_idx, status_slice.phys
            );
            log_str(submit_msg.as_str());
            let mut idx_msg: String<160> = String::new();
            let _ = write!(
                idx_msg,
                "[STORAGEOS][TRACE] identify_device wait head={} avail_idx={} used_idx={}",
                head, avail_idx, used_idx
            );
            log_str(idx_msg.as_str());
        }
        let status = self.wait_for_used(head, (STORAGE_IDENT_BUFFER + 1) as u32, status_ptr)?;
        self.cache_maint_or_stop(data_slice.as_ptr(), data_slice.len, CACHE_MAINT_INVALIDATE)?;
        match decode_get_id_status(status)? {
            GetIdCompletionV1::Unsupported => {
                let mut msg: String<144> = String::new();
                let _ = write!(
                    msg,
                    "[STORAGEOS][WARN] identify unsupported status=0x{:02x}",
                    status
                );
                log_str(msg.as_str());
                return Ok(IdentifyDeviceResult::Unsupported);
            }
            GetIdCompletionV1::Completed => {}
        }

        let mut out = vec![0u8; STORAGE_IDENT_BUFFER];
        unsafe {
            ptr::copy_nonoverlapping(data_slice.as_ptr(), out.as_mut_ptr(), STORAGE_IDENT_BUFFER);
        }
        if crate::VERBOSE_LOG_ENABLED {
            log_str("[STORAGEOS][TRACE] identify_device complete");
        }
        Ok(IdentifyDeviceResult::Completed(out))
    }

    pub fn identify_outcome(&mut self) -> Result<IdentifyOutcome> {
        match self.identify_device_result()? {
            IdentifyDeviceResult::Completed(data) => Ok(IdentifyOutcome::Completed { data }),
            IdentifyDeviceResult::Unsupported => Ok(IdentifyOutcome::Unsupported),
        }
    }

    pub fn read_blocks_dma_bounce(&mut self, lba: u64, block_count: u32) -> Result<Vec<u8>> {
        try_copy(self.read_completed_blocks(lba, block_count)?, 0).map_err(|_| Error::IOError)
    }

    pub fn write_blocks_dma_bounce(
        &mut self,
        lba: u64,
        block_count: u32,
        data: &[u8],
    ) -> Result<()> {
        self.write_blocks_from(lba, block_count, BlockWrite::Bytes(data))
    }

    fn reset_buffers(&mut self, required_descriptors: usize) -> Result<()> {
        // This guard runs before scratch offsets, buffers, status bytes, or
        // descriptor indices are touched. A timed-out runtime is Stopped or
        // Quarantined and can therefore never reuse its request storage.
        self.ensure_dma_mapping_active()?;
        if self.queue_owner()?.in_flight {
            return Err(Error::IOError);
        }
        let idle_receipt = self.ensure_idle_queue_exact()?;
        let requires_reincarnation =
            match self.state()?.requires_reincarnation(required_descriptors) {
                Ok(required) => required,
                Err(violation) => return Err(self.invalidate_used_receipt(violation)),
            };
        match requires_reincarnation {
            true => self.reincarnate_queue_exact(idle_receipt)?,
            false => {}
        }
        let owner = self.queue_owner_mut()?;
        let (queue, state) = owner.queue_and_state_mut()?;
        queue.reset_scratch();
        state.begin_request();
        Ok(())
    }

    /// Start a fresh device/queue incarnation before any descriptor head or
    /// split-ring generation can wrap. Device reset and queue-disable readback
    /// are the only authority for reuse; shared ring contents never are.
    fn reincarnate_queue_exact(&mut self, idle_receipt: ExactIdleQueueReceiptV1) -> Result<()> {
        self.ensure_dma_mapping_active()?;
        if self.queue_owner()?.in_flight || self.stop_receipt.is_some() {
            return Err(Error::PermissionDenied);
        }
        if self.transport.is_none() || self.dma_manager.is_none() || self.dma_region_id.is_none() {
            return Err(Error::PermissionDenied);
        }
        let owner = self.take_queue_owner()?;
        let mut transaction = match QueueReincarnationTransactionV1::new(owner, idle_receipt) {
            Ok(transaction) => transaction,
            Err((owner, violation)) => {
                self.restore_queue_owner(owner);
                return Err(self.invalidate_queue_owner(violation));
            }
        };

        let live_validation = match self.transport.as_mut() {
            Some(transport) => {
                transport.validate_live_queue_exact(self.queue_index, transaction.queue())
            }
            None => {
                return Err(
                    self.fail_reincarnation_transaction(transaction, Error::PermissionDenied)
                );
            }
        };
        let live_validation = match live_validation {
            Ok(receipt) => receipt,
            Err(primary_error) => {
                return Err(self.fail_reincarnation_transaction(transaction, primary_error));
            }
        };
        transaction.mark_live_validated(live_validation);

        let stop_result = match self.transport.as_mut() {
            Some(transport) => transport.stop_device_exact(self.queue_index, true),
            None => {
                return Err(
                    self.fail_reincarnation_transaction(transaction, Error::PermissionDenied)
                );
            }
        };
        let old_stop_receipt = match stop_result {
            Ok(receipt) => receipt,
            Err(primary_error) => {
                return Err(self.fail_reincarnation_transaction(transaction, primary_error));
            }
        };
        transaction.mark_old_device_stopped(old_stop_receipt);

        // The prior device generation is exactly stopped. Clear the ring, make
        // the clear durable, and read it back while the old driver-owned
        // incarnation remains unchanged inside the transaction.
        let clear_candidate: QueueRingClearCandidateV1 = transaction.queue_mut().reset_state();
        if let Err(failure) = self.cache_maint_vring_range(
            vring_base() as *const u8,
            VRING_PAGES.saturating_mul(0x1000),
            CACHE_MAINT_FLUSH_INVALIDATE,
        ) {
            transaction.record_cache_failure(failure);
            return Err(self.fail_reincarnation_transaction(transaction, failure.error));
        }
        let clear_receipt = match transaction
            .queue()
            .validate_ring_clear_after_cache(clear_candidate)
        {
            Ok(receipt) => receipt,
            Err(violation) => {
                let primary_error = Error::IOError;
                transaction.owner.invalidation =
                    Some(StorageQueueInvalidationV1::UsedReceipt(violation));
                return Err(self.fail_reincarnation_transaction(transaction, primary_error));
            }
        };
        transaction.mark_ring_cleared(clear_receipt);

        let begin_result = match self.transport.as_mut() {
            Some(transport) => transport.begin_device(self.queue_index, SUPPORTED_FEATURES),
            None => {
                return Err(
                    self.fail_reincarnation_transaction(transaction, Error::PermissionDenied)
                );
            }
        };
        let queue_len = match begin_result {
            Ok(queue_len) => queue_len,
            Err(primary_error) => {
                return Err(self.fail_reincarnation_transaction(transaction, primary_error));
            }
        };
        if queue_len != transaction.queue().len {
            return Err(self.fail_reincarnation_transaction(transaction, Error::InvalidArgument));
        }
        let next_incarnation = match transaction.state().incarnation().checked_add(1) {
            Some(next) => next,
            None => {
                return Err(
                    self.fail_reincarnation_transaction(transaction, Error::InvalidArgument)
                );
            }
        };
        transaction.mark_activation_candidate(StorageQueueActivationCandidateV1 {
            queue_index: self.queue_index,
            queue_len,
            next_incarnation,
        });
        let Some(region_id) = self.dma_region_id else {
            return Err(self.fail_reincarnation_transaction(transaction, Error::PermissionDenied));
        };
        let Some(manager) = self.dma_manager.as_ref() else {
            return Err(self.fail_reincarnation_transaction(transaction, Error::PermissionDenied));
        };
        let Some(registered_caps) = manager.registration_page_caps(region_id) else {
            return Err(self.fail_reincarnation_transaction(transaction, Error::PermissionDenied));
        };
        let Some(dma_cap) = manager.get(region_id).map(|region| region.capability()) else {
            return Err(self.fail_reincarnation_transaction(transaction, Error::PermissionDenied));
        };
        let activation = match self.transport.as_mut() {
            Some(transport) => transport.configure_queue(
                self.queue_index,
                transaction.queue(),
                registered_caps,
                Some(dma_cap),
            ),
            None => {
                return Err(
                    self.fail_reincarnation_transaction(transaction, Error::PermissionDenied)
                );
            }
        };
        let activation = match activation {
            Ok(receipt) => receipt,
            Err(primary_error) => {
                return Err(self.fail_reincarnation_transaction(transaction, primary_error));
            }
        };
        transaction.mark_activation_configured(activation);

        // Infallible suffix: configure_queue already proved the new device
        // generation live, so only now may the driver-owned identity advance.
        let (owner, evidence) = transaction.commit();
        self.restore_queue_owner(owner);
        self.reincarnation_evidence = Some(evidence);
        Ok(())
    }

    fn submit_temp_descs(&mut self, descs: &[TempDesc]) -> Result<u16> {
        if self.queue_owner()?.in_flight {
            return Err(Error::IOError);
        }
        if descs.is_empty() || descs.len() > MAX_TEMP_DESC {
            return Err(Error::InvalidArgument);
        }
        if descs.iter().any(|desc| desc.len == 0) {
            return Err(Error::InvalidArgument);
        }
        self.ensure_dma_mapping_active()?;
        let mut publication = QueuePublicationProgressV1::new();

        if crate::VERBOSE_LOG_ENABLED {
            let mut entry_msg: String<128> = String::new();
            let _ = write!(
                entry_msg,
                "[STORAGEOS][TRACE] submit_temp_descs enter len={} inflight={}",
                descs.len(),
                self.queue_owner()?.in_flight
            );
            log_str(entry_msg.as_str());
        }

        // Descriptor allocation is planned without advancing any driver-owned
        // state. Every descriptor must first obtain an exact range-bound cache
        // receipt and survive volatile readback; only the complete receipt set
        // may commit the allocator immediately before avail.idx publication.
        let descriptor_plan = match self.state()?.plan_descriptor_chain(descs.len()) {
            Ok(plan) => plan,
            Err(violation) => {
                publication.fail_closed();
                return Err(self.invalidate_used_receipt(violation));
            }
        };
        let mut indices: HVec<u16, MAX_TEMP_DESC> = HVec::new();
        for offset in 0..descs.len() {
            let idx = descriptor_plan
                .index_at(offset)
                .ok_or(Error::InvalidArgument)?;
            indices.push(idx).map_err(|_| Error::InvalidArgument)?;
        }
        let mut descriptor_candidates: HVec<_, MAX_TEMP_DESC> = HVec::new();
        let (mut descriptor_first, mut descriptor_end) = (usize::MAX, 0);
        let mut descriptor_receipts: HVec<DescriptorWriteReceiptV1, MAX_TEMP_DESC> = HVec::new();

        // VRING 範囲チェック（デバッグ用）
        let queue_len = self.queue()?.len;
        let desc_area_len = VRING_DESC_ENTRY_SIZE as usize * queue_len as usize;
        for (i, temp) in descs.iter().enumerate() {
            let idx = indices[i];
            // idx が queue 範囲外なら即エラー
            if (idx as usize) >= queue_len as usize {
                return Err(Error::InvalidArgument);
            }
            // descriptor エリア外書き込み防止
            let off = idx as usize * core::mem::size_of::<VirtqDesc>();
            if off + core::mem::size_of::<VirtqDesc>() > desc_area_len {
                return Err(Error::InvalidArgument);
            }

            let next = if i + 1 < indices.len() {
                indices[i + 1]
            } else {
                0
            };
            let mut flags = if temp.write { VIRTQ_DESC_F_WRITE } else { 0 };
            if i + 1 < indices.len() {
                flags |= VIRTQ_DESC_F_NEXT;
            }
            let desc = VirtqDesc {
                addr: temp.addr,
                len: temp.len,
                flags,
                next,
            };

            // 先頭数件だけ詳細ログ
            if crate::VERBOSE_LOG_ENABLED && i < 4 {
                let mut msg: String<200> = String::new();
                let _ = write!(
                    msg,
                    "[STORAGEOS] desc write idx={} addr=0x{:016x} len={} flags=0x{:04x} next={}",
                    idx, temp.addr, temp.len, flags, next
                );
                log_str(msg.as_str());
            }

            let descriptor_candidate = match self.queue()?.write_descriptor_staged(idx, desc) {
                Ok(candidate) => candidate,
                Err(violation) => {
                    publication.fail_closed();
                    return Err(self.invalidate_used_receipt(violation));
                }
            };
            let (ptr, len) = self.queue()?.descriptor_range(&descriptor_candidate);
            let start = ptr as usize;
            descriptor_first = descriptor_first.min(start);
            descriptor_end =
                descriptor_end.max(start.checked_add(len).ok_or(Error::InvalidArgument)?);
            descriptor_candidates
                .push(descriptor_candidate)
                .map_err(|_| Error::InvalidArgument)?;
        }
        // Descriptors cannot be consumed before avail.idx advances. Maintain
        // the staged descriptor range once, then validate each exact readback.
        let descriptor_cache = match self.cache_maint_vring_range(
            descriptor_first as *const u8,
            descriptor_end - descriptor_first,
            CACHE_MAINT_FLUSH_INVALIDATE,
        ) {
            Ok(receipt) => receipt,
            Err(failure) => {
                publication.fail_closed();
                return Err(self.invalidate_cache_maintenance(failure));
            }
        };
        for descriptor_candidate in descriptor_candidates {
            let (ptr, len) = self.queue()?.descriptor_range(&descriptor_candidate);
            let Some(cache) = descriptor_cache.for_subrange(ptr as usize, len) else {
                publication.fail_closed();
                return Err(
                    self.invalidate_cache_maintenance(StorageCacheMaintenanceFailureV1 {
                        start: ptr as usize,
                        len,
                        op: CACHE_MAINT_FLUSH_INVALIDATE,
                        failed_page: descriptor_cache.first_page,
                        error: Error::IOError,
                    }),
                );
            };
            let descriptor_receipt = match self.queue()?.validate_descriptor_after_cache(
                descriptor_candidate,
                cache,
                CACHE_MAINT_FLUSH_INVALIDATE,
            ) {
                Ok(receipt) => receipt,
                Err(violation) => {
                    publication.fail_closed();
                    return Err(self.invalidate_used_receipt(violation));
                }
            };
            descriptor_receipts
                .push(descriptor_receipt)
                .map_err(|_| Error::InvalidArgument)?;
        }
        publication.mark_descriptors_validated();

        if crate::VERBOSE_LOG_ENABLED {
            self.queue()?
                .log_descriptor_chain(indices[0], indices.len());
            self.queue()?.log_state(indices[0], self.state()?);
        }

        if crate::VERBOSE_LOG_ENABLED {
            let mut idx_msg: String<160> = String::new();
            let _ = write!(
                idx_msg,
                "[STORAGEOS][TRACE] submit_temp_descs ready head={} count={}",
                indices[0],
                indices.len()
            );
            log_str(idx_msg.as_str());
        }

        // Reject a late duplicate before publishing a new generation. A head
        // is one-shot within this device incarnation; reuse requires the exact
        // reset/readback/reactivation transition in `reincarnate_queue_exact`.
        let _idle_receipt = match self.ensure_idle_queue_exact() {
            Ok(receipt) => receipt,
            Err(error) => {
                publication.fail_closed();
                return Err(error);
            }
        };
        let slot_write = match self.queue()?.write_avail_slot(indices[0], self.state()?) {
            Ok(written) => written,
            Err(violation) => {
                publication.fail_closed();
                return Err(self.invalidate_used_receipt(violation));
            }
        };
        let (slot_ptr, slot_len) = self.queue()?.avail_slot_range(&slot_write);
        let _slot_cache =
            match self.cache_maint_vring_range(slot_ptr, slot_len, CACHE_MAINT_FLUSH_INVALIDATE) {
                Ok(receipt) => receipt,
                Err(failure) => {
                    publication.fail_closed();
                    return Err(self.invalidate_cache_maintenance(failure));
                }
            };
        let slot_receipt = match self.queue()?.validate_avail_slot_after_cache(slot_write) {
            Ok(receipt) => receipt,
            Err(violation) => {
                publication.fail_closed();
                return Err(self.invalidate_used_receipt(violation));
            }
        };
        publication.mark_slot_validated();
        let descriptor_commit = match self.queue_owner.as_mut() {
            Some(owner) => match owner.state.as_mut() {
                Some(state) => descriptor_plan
                    .commit(state, descriptor_receipts.as_slice())
                    .map_err(StorageQueueInvalidationV1::UsedReceipt),
                None => Err(StorageQueueInvalidationV1::Owner(
                    QueueOwnerViolationV1::MissingState,
                )),
            },
            None => Err(StorageQueueInvalidationV1::Owner(
                QueueOwnerViolationV1::MissingQueue,
            )),
        };
        if let Err(invalidation) = descriptor_commit {
            publication.fail_closed();
            return Err(match invalidation {
                StorageQueueInvalidationV1::UsedReceipt(violation) => {
                    self.invalidate_used_receipt(violation)
                }
                StorageQueueInvalidationV1::Owner(violation) => {
                    self.invalidate_queue_owner(violation)
                }
                _ => self.invalidate_queue_owner(QueueOwnerViolationV1::QueueIdentity),
            });
        }
        publication.mark_allocator_committed();
        let index_range = match self.queue_owner.as_ref() {
            Some(owner) => match owner.queue.as_ref() {
                Some(queue) => Ok(queue.avail_index_range()),
                None => Err(QueueOwnerViolationV1::MissingQueue),
            },
            None => Err(QueueOwnerViolationV1::MissingQueue),
        };
        let (idx_ptr, idx_len) = match index_range {
            Ok(range) => range,
            Err(violation) => {
                publication.fail_closed();
                return Err(self.invalidate_queue_owner(violation));
            }
        };
        let index_indeterminate = match self.queue_owner.as_mut() {
            Some(owner) => match (&mut owner.queue, &mut owner.state) {
                (Some(queue), Some(state)) => {
                    Ok(queue.publish_avail_index_indeterminate(state, slot_receipt))
                }
                (None, _) => Err(QueueOwnerViolationV1::MissingQueue),
                (_, None) => Err(QueueOwnerViolationV1::MissingState),
            },
            None => Err(QueueOwnerViolationV1::MissingQueue),
        };
        let index_indeterminate = match index_indeterminate {
            Ok(index) => index,
            Err(violation) => {
                publication.fail_closed();
                return Err(self.invalidate_queue_owner(violation));
            }
        };
        let post_publication =
            publication.begin_index_publication(index_indeterminate, idx_ptr, idx_len);
        self.finish_queue_publication_exact(post_publication)?;
        Ok(indices[0])
    }

    fn finish_queue_publication_exact(
        &mut self,
        post_publication: QueuePostPublicationTokenV1,
    ) -> Result<()> {
        let QueuePostPublicationTokenV1 {
            index,
            index_ptr,
            index_len,
            mut progress,
        } = post_publication;
        let index_cache = match self.cache_maint_vring_range(
            index_ptr,
            index_len,
            CACHE_MAINT_FLUSH_INVALIDATE,
        ) {
            Ok(receipt) => receipt,
            Err(failure) => {
                progress.fail_closed();
                return Err(self.invalidate_cache_maintenance(failure));
            }
        };
        if index_cache.start != index_ptr as usize
            || index_cache.len != index_len
            || index_cache.op != CACHE_MAINT_FLUSH_INVALIDATE
        {
            progress.fail_closed();
            return Err(
                self.invalidate_cache_maintenance(StorageCacheMaintenanceFailureV1 {
                    start: index_ptr as usize,
                    len: index_len,
                    op: CACHE_MAINT_FLUSH_INVALIDATE,
                    failed_page: index_cache.first_page,
                    error: Error::IOError,
                }),
            );
        }
        // No owner borrow is reacquired until every cache operation that can
        // fail has completed. The single suffix borrow validates index/slot
        // readback and advances in_flight atomically with that exact owner.
        let _queue_cache = match self.cache_maint_vring_range(
            vring_base() as *const u8,
            VRING_PAGES.saturating_mul(0x1000),
            CACHE_MAINT_FLUSH_INVALIDATE,
        ) {
            Ok(receipt) => receipt,
            Err(failure) => {
                progress.fail_closed();
                return Err(self.invalidate_cache_maintenance(failure));
            }
        };
        let validation_failure = match self.queue_owner.as_mut() {
            Some(owner) if owner.in_flight => Some(StorageQueueInvalidationV1::Owner(
                QueueOwnerViolationV1::InFlight,
            )),
            Some(owner) => match (&owner.queue, &owner.state) {
                (Some(queue), Some(state)) => {
                    match queue.validate_avail_index_after_cache(state, index) {
                        Ok(()) => {
                            progress.mark_index_validated();
                            owner.in_flight = true;
                            progress.mark_in_flight();
                            None
                        }
                        Err(violation) => Some(StorageQueueInvalidationV1::UsedReceipt(violation)),
                    }
                }
                (None, _) => Some(StorageQueueInvalidationV1::Owner(
                    QueueOwnerViolationV1::MissingQueue,
                )),
                (_, None) => Some(StorageQueueInvalidationV1::Owner(
                    QueueOwnerViolationV1::MissingState,
                )),
            },
            None => Some(StorageQueueInvalidationV1::Owner(
                QueueOwnerViolationV1::MissingQueue,
            )),
        };
        if let Some(invalidation) = validation_failure {
            progress.fail_closed();
            return Err(match invalidation {
                StorageQueueInvalidationV1::UsedReceipt(violation) => {
                    self.invalidate_used_receipt(violation)
                }
                StorageQueueInvalidationV1::Owner(violation) => {
                    self.invalidate_queue_owner(violation)
                }
                _ => self.invalidate_queue_owner(QueueOwnerViolationV1::QueueIdentity),
            });
        }
        fence(Ordering::SeqCst);
        if let Err(notification_error) = self.doorbell() {
            progress.fail_closed();
            return Err(match self.rollback_runtime_exact_v1() {
                Ok(()) => notification_error,
                Err(cleanup_error) => cleanup_error,
            });
        }
        progress.mark_notified();
        Ok(())
    }

    fn ensure_dma_mapping_active(&self) -> Result<()> {
        if self.lifecycle != StorageRuntimeLifecycleV1::Live {
            return Err(Error::PermissionDenied);
        }
        let region_id = self.dma_region_id.ok_or(Error::PermissionDenied)?;
        let registered_caps = self
            .dma_manager
            .as_ref()
            .ok_or(Error::PermissionDenied)?
            .registration_page_caps(region_id)
            .ok_or(Error::PermissionDenied)?;
        self.vring_mapping
            .as_ref()
            .ok_or(Error::PermissionDenied)?
            .ensure_active_for(registered_caps)
    }

    fn ensure_idle_queue_exact(&mut self) -> Result<ExactIdleQueueReceiptV1> {
        let avail_header = self.queue()?.avail_uva as *const u8;
        self.cache_maint_or_stop(avail_header, 4, CACHE_MAINT_INVALIDATE)?;
        self.refresh_used_ring_for_poll()?;
        match self.queue_owner()?.issue_exact_idle_receipt() {
            Ok(receipt) => Ok(receipt),
            Err(violation) => Err(self.invalidate_queue_owner(violation)),
        }
    }

    fn invalidate_used_receipt(&mut self, violation: UsedReceiptViolationV1) -> Error {
        let mut msg: String<192> = String::new();
        let _ = write!(
            msg,
            "[STORAGEOS][QUARANTINE] used_receipt_invalid violation={:?} acceptance_eligible=false",
            violation
        );
        log_str(msg.as_str());
        if let Some(owner) = self.queue_owner.as_mut() {
            owner.invalidation = Some(StorageQueueInvalidationV1::UsedReceipt(violation));
        }
        match self.rollback_runtime_exact_v1() {
            Ok(()) => Error::IOError,
            Err(cleanup_error) => cleanup_error,
        }
    }

    fn invalidate_queue_owner(&mut self, violation: QueueOwnerViolationV1) -> Error {
        let mut msg: String<192> = String::new();
        let _ = write!(
            msg,
            "[STORAGEOS][QUARANTINE] queue_owner_invalid violation={:?} acceptance_eligible=false",
            violation
        );
        log_str(msg.as_str());
        if let Some(owner) = self.queue_owner.as_mut() {
            owner.invalidation = Some(StorageQueueInvalidationV1::Owner(violation));
        }
        match self.rollback_runtime_exact_v1() {
            Ok(()) => Error::IOError,
            Err(cleanup_error) => cleanup_error,
        }
    }

    fn invalidate_cache_maintenance(&mut self, failure: StorageCacheMaintenanceFailureV1) -> Error {
        if !STORAGE_VRING_CACHE_MAINT_FAIL_LOGGED.swap(true, Ordering::AcqRel) {
            let mut msg: String<208> = String::new();
            let _ = write!(
                msg,
                "[STORAGEOS][QUARANTINE] cache_maint_failed start=0x{:x} len={} op=0x{:x} page={} err={:?} acceptance_eligible=false",
                failure.start, failure.len, failure.op, failure.failed_page, failure.error
            );
            log_str(msg.as_str());
        }
        if let Some(owner) = self.queue_owner.as_mut() {
            owner.invalidation = Some(StorageQueueInvalidationV1::CacheMaintenance {
                start: failure.start,
                len: failure.len,
                op: failure.op,
                failed_page: failure.failed_page,
                error: failure.error,
            });
        }
        match self.rollback_runtime_exact_v1() {
            Ok(()) => failure.error,
            Err(cleanup_error) => cleanup_error,
        }
    }

    fn fail_reincarnation_transaction(
        &mut self,
        transaction: QueueReincarnationTransactionV1,
        primary_error: Error,
    ) -> Error {
        let (owner, evidence) = transaction.fail(primary_error);
        self.restore_queue_owner(owner);
        self.reincarnation_evidence = Some(evidence);
        match self.rollback_runtime_exact_v1() {
            Ok(()) => primary_error,
            Err(cleanup_error) => cleanup_error,
        }
    }

    fn complete_exact_used_receipt(&mut self, elem: VirtqUsedElem, expected: u16) -> Result<()> {
        let owner = self.queue_owner_mut()?;
        owner.in_flight = false;
        owner.state_mut()?.complete_request();
        if crate::VERBOSE_LOG_ENABLED {
            let elem_len = elem.len;
            let mut msg: String<160> = String::new();
            let _ = write!(
                msg,
                "[STORAGEOS][TRACE] exact used receipt head={} len={} generation={}",
                expected,
                elem_len,
                self.state()?.last_used()
            );
            log_str(msg.as_str());
        }
        Ok(())
    }

    fn try_complete_observed_used(
        &mut self,
        expected_descriptor: u16,
        success_written_len: u32,
        status_ptr: *const u8,
    ) -> Result<Option<u8>> {
        let observed_generation = match self.queue()?.observe_used_generation_exact(self.state()?) {
            Ok(Some(observed)) => observed,
            Ok(None) => return Ok(None),
            Err(violation) => return Err(self.invalidate_used_receipt(violation)),
        };

        // Once the one-step used generation is visible, virtio ordering makes
        // the status byte stable. Derive the exact written length from that
        // status, then revalidate the generation before advancing the cursor.
        self.cache_maint_or_stop(status_ptr, 1, CACHE_MAINT_INVALIDATE)?;
        let status = unsafe { ptr::read_volatile(status_ptr) };
        let expected_written_len = match expected_used_len_for_status(status, success_written_len) {
            Ok(expected) => expected,
            Err(violation) => return Err(self.invalidate_used_receipt(violation)),
        };
        let commit_result = {
            let owner = self.queue_owner_mut()?;
            let (queue, state) = owner.queue_and_state_mut()?;
            queue.commit_used_receipt_exact(
                state,
                observed_generation,
                expected_descriptor,
                expected_written_len,
            )
        };
        let elem = match commit_result {
            Ok(elem) => elem,
            Err(violation) => return Err(self.invalidate_used_receipt(violation)),
        };
        // Return the same status that governed the used-length validation.
        // Do not touch the status cache line again after committing the cursor.
        self.complete_exact_used_receipt(elem, expected_descriptor)?;
        Ok(Some(status))
    }

    fn wait_for_used(
        &mut self,
        expected: u16,
        success_written_len: u32,
        status_ptr: *const u8,
    ) -> Result<u8> {
        // Every caller publishes the initialized scratch, including the status
        // byte, before submit_temp_descs makes the descriptor visible.
        if crate::VERBOSE_LOG_ENABLED {
            self.queue()?.log_state(expected, self.state()?);
        }
        if crate::VERBOSE_LOG_ENABLED {
            self.queue()?.log_used_entry("pre-wait", self.state()?);
        }
        let mut soon = crate::arch::Soon::micros(super::POLLING_MICROS_BEFORE_TIMER_WAIT);
        let (mut spin, mut waits) = (0usize, 0usize);
        while waits < WAIT_SPINS {
            self.refresh_used_ring_for_poll()?;
            if spin % WAIT_FOR_USED_LOG_INTERVAL == 0 {
                let avail_idx = self.queue()?.raw_avail_idx();
                let used_idx = self.queue()?.raw_used_idx();
                if crate::VERBOSE_LOG_ENABLED {
                    let mut pending_msg: String<200> = String::new();
                    let _ = write!(
                        pending_msg,
                        "[STORAGEOS][TRACE] wait_for_used pending expected={} avail_idx={} used_idx={} inflight={} spins={}",
                        expected,
                        avail_idx,
                        used_idx,
                        self.queue_owner()?.in_flight,
                        spin
                    );
                    log_str(pending_msg.as_str());
                }
            }
            match self.try_complete_observed_used(expected, success_written_len, status_ptr) {
                Ok(Some(status)) => return Ok(status),
                Ok(None) => {}
                Err(error) => return Err(error),
            }
            spin = spin.wrapping_add(1);
            if spin < super::POLLING_SPINS_BEFORE_TIMER_WAIT || !soon.passed() {
                core::hint::spin_loop();
                continue;
            }
            waits += 1;
            // Polling-only is the explicit policy until an exact IRQ lease and
            // unbind receipt exist. A timer wait only yields CPU ownership.
            kagiroi_rt::wait::wait(libos_common::task::WaitSet::TIMER0);
        }

        // Diagnostics are non-authoritative. Only a used receipt may complete
        // this request; otherwise timeout invalidates the live device session.
        let mut msg: String<160> = String::new();
        let _ = write!(
            msg,
            "[STORAGEOS] vring wait timeout used_idx={} expected={} status_ptr={:p}",
            self.queue()?.raw_used_idx(),
            expected,
            status_ptr
        );
        log_str(msg.as_str());

        self.cache_maint_or_stop(status_ptr, 1, CACHE_MAINT_INVALIDATE)?;
        let status_val = unsafe { ptr::read_volatile(status_ptr) };
        let mut status_msg: String<96> = String::new();
        let _ = write!(
            status_msg,
            "[STORAGEOS] status byte after wait=0x{:02x}",
            status_val
        );
        log_str(status_msg.as_str());
        self.queue()?
            .log_timeout_snapshot_once(expected, self.state()?, status_val);

        self.queue()?.log_state(expected, self.state()?);
        self.queue()?.log_descriptor_chain(expected, 8);
        self.queue()?.log_used_entry("timeout", self.state()?);
        // One final exact poll may observe a completion racing the diagnostic
        // snapshot. It is accepted only with the same generation, full-width
        // descriptor id, and operation-specific written length.
        self.refresh_used_ring_for_poll()?;
        match self.try_complete_observed_used(expected, success_written_len, status_ptr) {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {}
            Err(error) => return Err(error),
        }
        // No receipt: stop/readback precedes any possibility of descriptor
        // reuse. This runtime can never return to Live after this transition.
        match self.rollback_runtime_exact_v1() {
            Ok(()) => Err(Error::IOError),
            Err(cleanup_error) => Err(cleanup_error),
        }
    }

    fn rollback_runtime_exact_v1(&mut self) -> Result<()> {
        if !should_execute_runtime_close_v1(self.lifecycle)? {
            return Ok(());
        }
        self.lifecycle = StorageRuntimeLifecycleV1::RollbackClaimed;
        if let Err(failure) = rollback_storage_device_authorities_exact_v1(
            &mut self.transport,
            &mut self.dma_manager,
            &mut self.dma_region_id,
            &mut self.vring_mapping,
            &mut self.stop_receipt,
            self.queue_index,
            true,
        ) {
            return Err(self.quarantine_runtime_failure(failure));
        }
        self.lifecycle = StorageRuntimeLifecycleV1::Stopped;
        if self.admission_owned {
            self.admission_owned = false;
            STORAGE_INIT_ADMISSION_HELD.store(false, Ordering::Release);
        }
        Ok(())
    }

    fn quarantine_runtime_failure(&mut self, failure: StorageRollbackFailureV1) -> Error {
        self.lifecycle = StorageRuntimeLifecycleV1::RollbackQuarantined;
        self.rollback_failure = Some(failure);
        let queue_owner = match self.queue_owner.take() {
            Some(owner) if owner.is_complete() => owner,
            owner => fail_stop_with_owned_quarantine_v1((
                owner,
                self.reincarnation_evidence.take(),
                failure,
            )),
        };
        let quarantine = StorageRuntimeRollbackQuarantineV1 {
            device_id: self.device_id,
            queue_index: self.queue_index,
            queue_owner,
            transport: self.transport.take(),
            dma_manager: self.dma_manager.take(),
            dma_region_id: self.dma_region_id.take(),
            vring_mapping: self.vring_mapping.take(),
            admission_owned: core::mem::replace(&mut self.admission_owned, false),
            stop_receipt: self.stop_receipt.take(),
            reincarnation_evidence: self.reincarnation_evidence.take(),
            cleanup_failure: failure,
        };
        if let Err(owner) = STORAGE_RUNTIME_ROLLBACK_QUARANTINE
            .lock()
            .retain_exact(quarantine)
        {
            fail_stop_with_owned_quarantine_v1(owner);
        }
        let mut msg: String<176> = String::new();
        let _ = write!(
            msg,
            "[STORAGEOS][QUARANTINE] runtime_cleanup_failed step={:?} err={:?} acceptance_eligible=false",
            failure.step, failure.error
        );
        log_str(msg.as_str());
        failure.error
    }

    #[allow(
        dead_code,
        reason = "consuming close is the ownership-safe API for future runtime set retirement"
    )]
    pub(super) fn close(mut self) -> Result<StorageDeviceStopReceiptV1> {
        self.rollback_runtime_exact_v1()?;
        self.stop_receipt.take().ok_or(Error::IOError)
    }

    pub fn teardown(&mut self) -> Result<()> {
        self.rollback_runtime_exact_v1()
    }
}

impl Drop for VirtioRuntime {
    fn drop(&mut self) {
        if matches!(
            self.lifecycle,
            StorageRuntimeLifecycleV1::Live | StorageRuntimeLifecycleV1::RollbackClaimed
        ) {
            if let Err(error) = self.rollback_runtime_exact_v1() {
                let mut msg: String<144> = String::new();
                let _ = write!(
                    msg,
                    "[STORAGEOS][QUARANTINE] drop_close_failed err={:?} acceptance_eligible=false",
                    error
                );
                log_str(msg.as_str());
            }
        }
    }
}

#[cfg(test)]
mod contract_tests {
    use super::*;

    #[test]
    fn package_queue_selection_requires_owned_ram_bound_endpoint_and_complete_store_record() {
        use StorageQueueLayoutV1::*;
        let count = abi::storage::store_pages::HOME_RECORD_PAGES;
        let caps = vec![Capability::default(); count + 1];
        let record = &caps[..count];
        assert_eq!(
            storage_queue_layouts(true, false, true, record),
            (PackageStore, Some(Standard))
        );
        assert_eq!(
            storage_queue_layouts(true, true, true, record),
            (BulkBuildVolume, Some(BuildVolume))
        );
        assert_eq!(
            storage_queue_layouts(true, true, false, &[]),
            (BulkBuildVolume, Some(BuildVolume))
        );
        for candidate in [
            storage_queue_layouts(false, true, true, record),
            storage_queue_layouts(false, false, true, record),
            storage_queue_layouts(true, false, false, record),
            storage_queue_layouts(true, false, true, &[]),
            storage_queue_layouts(true, false, true, &caps[..count - 1]),
            storage_queue_layouts(true, false, true, &caps),
        ] {
            assert_eq!(candidate, (Standard, None));
        }
    }

    #[test]
    fn cache_runs_cover_the_same_pages_and_stop_on_failure() {
        for data_len in [20, 512, 3584, 4096, 65536, 262144, 541 * 512] {
            let ranges = [(0, 16), (512, data_len), (512 + data_len, 1)];
            let mut expected = Vec::new();
            for &(start, len) in &ranges {
                expected.extend(start / 4096..=(start + len - 1) / 4096);
            }
            expected.dedup();
            let mut observed = Vec::new();
            for_each_cache_run(&ranges, true, |start, len| {
                observed.extend(start / 4096..=(start + len - 1) / 4096);
                Ok(())
            })
            .unwrap();
            assert_eq!(observed, expected);
            let mut exact = Vec::new();
            for_each_cache_run(&ranges, false, |start, len| {
                exact.push((start, len));
                Ok(())
            })
            .unwrap();
            assert_eq!(exact, ranges);
        }
        for slot in 0..MAX_QUEUE_DEPTH {
            let bytes = core::mem::size_of::<VirtqUsedElem>();
            let ranges = [(0, 4), (4 + slot * bytes, bytes)];
            let mut calls = 0;
            for_each_cache_run(&ranges, true, |start, len| {
                calls += 1;
                assert_eq!(start, 0);
                assert!(len <= 4096);
                Ok(())
            })
            .unwrap();
            assert_eq!(calls, 1);
        }
        let mut attempted = Vec::new();
        let result = for_each_cache_run(
            &[(8, 8), (80, 8), (8192, 8), (16384, 8)],
            true,
            |start, _| {
                attempted.push(start);
                if start == 8192 {
                    Err(Error::IOError)
                } else {
                    Ok(())
                }
            },
        );
        assert!(matches!(result, Err(Error::IOError)));
        assert_eq!(attempted, [8, 8192]);
        for invalid in [(10, 0), (usize::MAX, 1)] {
            assert!(
                for_each_cache_run(&[invalid], true, |_, _| panic!("invalid range issued"))
                    .is_err()
            );
        }
    }

    #[test]
    fn status_decoders_separate_get_id_from_strict_data_operations() {
        assert!(decode_strict_block_status(VIRTIO_BLK_S_OK).is_ok());
        for status in [VIRTIO_BLK_S_IOERR, VIRTIO_BLK_S_UNSUPP, 0xff] {
            assert!(
                decode_strict_block_status(status).is_err(),
                "strict operation accepted status {status:#x}"
            );
        }

        assert_eq!(
            decode_get_id_status(VIRTIO_BLK_S_OK).unwrap(),
            GetIdCompletionV1::Completed
        );
        assert_eq!(
            decode_get_id_status(VIRTIO_BLK_S_UNSUPP).unwrap(),
            GetIdCompletionV1::Unsupported
        );
        assert!(decode_get_id_status(VIRTIO_BLK_S_IOERR).is_err());
        assert!(decode_get_id_status(0xff).is_err());

        assert_eq!(expected_used_len_for_status(VIRTIO_BLK_S_OK, 513), Ok(513));
        assert_eq!(expected_used_len_for_status(VIRTIO_BLK_S_IOERR, 513), Ok(1));
        assert_eq!(expected_used_len_for_status(VIRTIO_BLK_S_UNSUPP, 21), Ok(1));
        assert_eq!(
            expected_used_len_for_status(0xff, 513),
            Err(UsedReceiptViolationV1::CompletionStatus { observed: 0xff })
        );
    }

    #[test]
    fn fixed_quarantine_retains_one_owner_without_allocation_or_loss() {
        let mut slot = FixedQuarantineSlotV1::empty();
        assert_eq!(slot.retain_exact(7u32), Ok(()));
        assert!(slot.is_occupied());
        assert_eq!(slot.retain_exact(9u32), Err(9));
        assert_eq!(slot.owner, Some(7));
    }

    fn reincarnation_transaction_model() -> QueueReincarnationTransactionV1 {
        let mut descs = [VirtqDesc::default(); 8];
        let mut avail = [0u16; 10];
        let mut used = [0u16; 10];
        let queue = VirtioQueue::for_test_with_backing(
            8,
            descs.as_mut_ptr() as usize,
            avail.as_mut_ptr() as usize,
            used.as_mut_ptr() as usize,
        );
        let owner = match StorageDeviceQueueOwnerV1::new(
            queue,
            QueueState::new(8),
            StorageQueueDmaOwnerIdentityV1::for_test(1, 0),
        ) {
            Ok(owner) => owner,
            Err((queue, state, _violation)) => fail_stop_with_owned_quarantine_v1((queue, state)),
        };
        let idle_receipt = owner
            .issue_exact_idle_receipt()
            .expect("fresh owner is exactly idle");
        match QueueReincarnationTransactionV1::new(owner, idle_receipt) {
            Ok(transaction) => transaction,
            Err((owner, _violation)) => fail_stop_with_owned_quarantine_v1(owner),
        }
    }

    #[test]
    fn activation_failure_retains_old_incarnation_and_exact_owner() {
        let mut transaction = reincarnation_transaction_model();
        transaction.mark_activation_candidate(StorageQueueActivationCandidateV1 {
            queue_index: 0,
            queue_len: 8,
            next_incarnation: 2,
        });
        let (owner, progress) = transaction.fail(Error::IOError);
        assert!(owner.is_complete());
        assert_eq!(owner.state().unwrap().incarnation(), 1);
        assert_eq!(
            progress.failed_phase,
            Some(QueueReincarnationStateV1::ActivationCandidate)
        );
        assert_eq!(progress.failure, Some(Error::IOError));
        assert!(matches!(
            owner.invalidation,
            Some(StorageQueueInvalidationV1::Reincarnation {
                phase: QueueReincarnationStateV1::ActivationCandidate,
                error: Error::IOError,
            })
        ));
    }

    #[test]
    fn cache_failure_is_typed_and_transfers_queue_owner_to_failure_path() {
        let mut transaction = reincarnation_transaction_model();
        let failure = StorageCacheMaintenanceFailureV1 {
            start: vring_base(),
            len: 4096,
            op: CACHE_MAINT_FLUSH_INVALIDATE,
            failed_page: 3,
            error: Error::PermissionDenied,
        };
        transaction.record_cache_failure(failure);
        let (owner, progress) = transaction.fail(failure.error);
        assert!(owner.is_complete());
        assert_eq!(progress.failure, Some(Error::PermissionDenied));
        assert_eq!(
            owner.invalidation,
            Some(StorageQueueInvalidationV1::CacheMaintenance {
                start: vring_base(),
                len: 4096,
                op: CACHE_MAINT_FLUSH_INVALIDATE,
                failed_page: 3,
                error: Error::PermissionDenied,
            })
        );
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct FaultModel {
        transport_owned: bool,
        stop_receipt_owned: bool,
        dma_region_owned: bool,
        vring_mapping_owned: bool,
    }

    impl FaultModel {
        fn fully_live() -> Self {
            Self {
                transport_owned: true,
                stop_receipt_owned: false,
                dma_region_owned: true,
                vring_mapping_owned: true,
            }
        }

        fn next(self) -> Option<StorageRollbackStepV1> {
            next_rollback_step_v1(
                self.transport_owned,
                self.stop_receipt_owned,
                self.dma_region_owned,
                self.vring_mapping_owned,
            )
        }

        fn apply_success(&mut self, step: StorageRollbackStepV1) {
            match step {
                StorageRollbackStepV1::StopDevice => self.stop_receipt_owned = true,
                StorageRollbackStepV1::UnregisterDma => self.dma_region_owned = false,
                StorageRollbackStepV1::UnmapVring => self.vring_mapping_owned = false,
                StorageRollbackStepV1::CloseConfigMappings => self.transport_owned = false,
            }
        }
    }

    fn drive_with_fault(
        fail_at: Option<StorageRollbackStepV1>,
    ) -> (FaultModel, Vec<StorageRollbackStepV1>) {
        let mut model = FaultModel::fully_live();
        let mut attempted = Vec::new();
        while let Some(step) = model.next() {
            attempted.push(step);
            if fail_at == Some(step) {
                break;
            }
            model.apply_success(step);
        }
        (model, attempted)
    }

    #[test]
    fn pure_close_fsm_is_ordered_and_reaches_empty_custody() {
        let (model, attempted) = drive_with_fault(None);
        assert_eq!(
            attempted,
            alloc::vec![
                StorageRollbackStepV1::StopDevice,
                StorageRollbackStepV1::UnregisterDma,
                StorageRollbackStepV1::UnmapVring,
                StorageRollbackStepV1::CloseConfigMappings,
            ]
        );
        assert_eq!(
            model,
            FaultModel {
                transport_owned: false,
                stop_receipt_owned: true,
                dma_region_owned: false,
                vring_mapping_owned: false,
            }
        );
    }

    #[test]
    fn close_entry_is_idempotent_and_quarantine_never_reexecutes_cleanup() {
        assert!(should_execute_runtime_close_v1(StorageRuntimeLifecycleV1::Live).unwrap());
        assert!(
            should_execute_runtime_close_v1(StorageRuntimeLifecycleV1::RollbackClaimed).unwrap()
        );
        assert!(!should_execute_runtime_close_v1(StorageRuntimeLifecycleV1::Stopped).unwrap());
        assert!(
            should_execute_runtime_close_v1(StorageRuntimeLifecycleV1::RollbackQuarantined)
                .is_err()
        );
    }
}
