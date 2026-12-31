use super::*;
use core::sync::atomic::{AtomicBool, Ordering};

static VRING_TIMEOUT_SNAPSHOT_LOGGED: AtomicBool = AtomicBool::new(false);

#[repr(C, packed)]
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct VirtqDesc {
    pub(super) addr: u64,
    pub(super) len: u32,
    pub(super) flags: u16,
    pub(super) next: u16,
}

#[repr(C, packed)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct VirtqUsedElem {
    pub(super) id: u32,
    pub(super) len: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UsedReceiptViolationV1 {
    AvailGeneration {
        expected: u16,
        observed: u16,
    },
    AvailPublication {
        expected: u16,
        observed: u16,
    },
    Generation {
        expected: u16,
        observed: u16,
    },
    DescriptorId {
        expected: u32,
        observed: u32,
    },
    WrittenLength {
        expected: u32,
        observed: u32,
    },
    UsedElementMutation {
        first_id: u32,
        first_len: u32,
        second_id: u32,
        second_len: u32,
    },
    DescriptorMutation {
        index: u16,
        expected_addr: u64,
        expected_len: u32,
        expected_flags: u16,
        expected_next: u16,
        observed_addr: u64,
        observed_len: u32,
        observed_flags: u16,
        observed_next: u16,
    },
    DescriptorCacheReceipt {
        index: u16,
        expected_start: usize,
        observed_start: usize,
        expected_len: usize,
        observed_len: usize,
        expected_op: u32,
        observed_op: u32,
    },
    CompletionStatus {
        observed: u8,
    },
    DescriptorBudget {
        requested: u16,
        queue_len: u16,
    },
    IncarnationState {
        next_avail: u16,
        last_used: u16,
        descriptors_allocated: u16,
    },
    IdleAvailCursor {
        shared: u16,
        queue: u16,
        state: u16,
    },
    IdleUsedCursor {
        shared: u16,
        queue: u16,
        state: u16,
    },
    IncarnationExhausted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum QueueOwnerViolationV1 {
    MissingQueue,
    MissingState,
    InFlight,
    QueueIdentity,
    DmaIdentity,
    IdleCursor(UsedReceiptViolationV1),
    StaleIdleReceipt,
    ForeignPrepared,
}

#[allow(
    dead_code,
    reason = "typed cache evidence is consumed by queue transactions"
)]
pub(super) struct StorageCacheMaintenanceReceiptV1 {
    pub(super) start: usize,
    pub(super) len: usize,
    pub(super) op: u32,
    pub(super) first_page: usize,
    pub(super) page_count: usize,
}

impl StorageCacheMaintenanceReceiptV1 {
    pub(super) fn new(
        start: usize,
        len: usize,
        op: u32,
        first_page: usize,
        page_count: usize,
    ) -> Self {
        Self {
            start,
            len,
            op,
            first_page,
            page_count,
        }
    }

    /// One completed cache operation may cover several descriptors staged
    /// before publication. Attenuate its byte range for each exact readback.
    pub(super) fn for_subrange(&self, start: usize, len: usize) -> Option<Self> {
        let end = start.checked_add(len)?;
        if len == 0 || start < self.start || end > self.start.checked_add(self.len)? {
            return None;
        }
        Some(Self::new(
            start,
            len,
            self.op,
            self.first_page,
            self.page_count,
        ))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct StorageCacheMaintenanceFailureV1 {
    pub(super) start: usize,
    pub(super) len: usize,
    pub(super) op: u32,
    pub(super) failed_page: usize,
    pub(super) error: Error,
}

fn validate_one_step_generation_v1(
    last_used: u16,
    observed: u16,
) -> core::result::Result<(), UsedReceiptViolationV1> {
    let expected = last_used
        .checked_add(1)
        .ok_or(UsedReceiptViolationV1::IncarnationExhausted)?;
    if observed != expected {
        return Err(UsedReceiptViolationV1::Generation { expected, observed });
    }
    Ok(())
}

fn validate_stable_observed_generation_v1(
    last_used: u16,
    observed: u16,
    current: u16,
) -> core::result::Result<(), UsedReceiptViolationV1> {
    validate_one_step_generation_v1(last_used, observed)?;
    if current != observed {
        return Err(UsedReceiptViolationV1::Generation {
            expected: last_used
                .checked_add(1)
                .ok_or(UsedReceiptViolationV1::IncarnationExhausted)?,
            observed: current,
        });
    }
    Ok(())
}

fn validate_exact_used_receipt_v1(
    last_used: u16,
    observed_used: u16,
    elem: VirtqUsedElem,
    expected_descriptor: u16,
    expected_written_len: u32,
) -> core::result::Result<Option<VirtqUsedElem>, UsedReceiptViolationV1> {
    if observed_used == last_used {
        return Ok(None);
    }
    validate_one_step_generation_v1(last_used, observed_used)?;
    if elem.id != u32::from(expected_descriptor) {
        return Err(UsedReceiptViolationV1::DescriptorId {
            expected: u32::from(expected_descriptor),
            observed: elem.id,
        });
    }
    if elem.len != expected_written_len {
        return Err(UsedReceiptViolationV1::WrittenLength {
            expected: expected_written_len,
            observed: elem.len,
        });
    }
    Ok(Some(elem))
}

fn validate_stable_used_element_v1(
    first: VirtqUsedElem,
    second: VirtqUsedElem,
) -> core::result::Result<(), UsedReceiptViolationV1> {
    if first != second {
        return Err(UsedReceiptViolationV1::UsedElementMutation {
            first_id: first.id,
            first_len: first.len,
            second_id: second.id,
            second_len: second.len,
        });
    }
    Ok(())
}

#[repr(C, packed)]
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct VirtioBlkReqHeader {
    pub(super) typ: u32,
    pub(super) reserved: u32,
    pub(super) sector: u64,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct TempDesc {
    pub(super) addr: u64,
    pub(super) len: u32,
    pub(super) write: bool,
}

impl TempDesc {
    pub(super) fn new(addr: u64, len: u32, write: bool) -> Self {
        Self { addr, len, write }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ScratchSlice {
    pub(super) uva: usize,
    pub(super) phys: u64,
    pub(super) len: usize,
}

impl ScratchSlice {
    pub(super) fn as_ptr(&self) -> *const u8 {
        self.uva as *const u8
    }

    pub(super) fn as_mut_ptr(&self) -> *mut u8 {
        self.uva as *mut u8
    }

    pub(super) fn log_preview(&self, label: &str, max_bytes: usize) {
        if !crate::VERBOSE_LOG_ENABLED {
            return;
        }
        let preview_len = core::cmp::min(self.len, max_bytes);
        let mut hex = String::<128>::new();
        for i in 0..preview_len {
            let byte = unsafe { core::ptr::read(self.as_ptr().add(i)) };
            if i > 0 {
                let _ = write!(hex, " ");
            }
            let _ = write!(hex, "{:02x}", byte);
        }
        let mut msg: String<192> = String::new();
        let _ = write!(
            msg,
            "[STORAGEOS] {} phys=0x{:x} len={} preview={}",
            label, self.phys, self.len, hex
        );
        log_str(msg.as_str());
    }
}

#[derive(Debug)]
pub(super) struct QueueState {
    queue_len: u16,
    incarnation: u64,
    next_descriptor: u16,
    descriptors_allocated: u16,
    next_head: u16,
    next_avail: u16,
    last_used: u16,
}

impl QueueState {
    pub(super) fn new(queue_len: u16) -> Self {
        Self {
            queue_len,
            incarnation: 1,
            next_descriptor: 0,
            descriptors_allocated: 0,
            next_head: 0,
            next_avail: 0,
            last_used: 0,
        }
    }

    pub(super) fn begin_request(&mut self) {
        self.next_descriptor = self.next_head;
        self.descriptors_allocated = 0;
    }

    pub(super) fn advance_used(&mut self) -> core::result::Result<(), UsedReceiptViolationV1> {
        self.last_used = self
            .last_used
            .checked_add(1)
            .ok_or(UsedReceiptViolationV1::IncarnationExhausted)?;
        Ok(())
    }

    pub(super) fn last_used(&self) -> u16 {
        self.last_used
    }

    pub(super) fn complete_request(&mut self) {
        self.next_head = self.next_descriptor;
        self.descriptors_allocated = 0;
    }

    pub(super) fn requires_reincarnation(
        &self,
        required_descriptors: usize,
    ) -> core::result::Result<bool, UsedReceiptViolationV1> {
        let required = u16::try_from(required_descriptors).map_err(|_| {
            UsedReceiptViolationV1::DescriptorBudget {
                requested: u16::MAX,
                queue_len: self.queue_len,
            }
        })?;
        if required == 0 || required > self.queue_len {
            return Err(UsedReceiptViolationV1::DescriptorBudget {
                requested: required,
                queue_len: self.queue_len,
            });
        }
        if self.descriptors_allocated != 0 || self.next_avail != self.last_used {
            return Err(UsedReceiptViolationV1::IncarnationState {
                next_avail: self.next_avail,
                last_used: self.last_used,
                descriptors_allocated: self.descriptors_allocated,
            });
        }
        let end = usize::from(self.next_head)
            .checked_add(required_descriptors)
            .ok_or(UsedReceiptViolationV1::DescriptorBudget {
                requested: required,
                queue_len: self.queue_len,
            })?;
        Ok(end > usize::from(self.queue_len))
    }

    fn prepare_reincarnation_bound(
        &self,
        owner_identity: StorageQueueOwnerIdentityV1,
    ) -> core::result::Result<PreparedQueueIncarnationV1, UsedReceiptViolationV1> {
        if self.descriptors_allocated != 0 || self.next_avail != self.last_used {
            return Err(UsedReceiptViolationV1::IncarnationState {
                next_avail: self.next_avail,
                last_used: self.last_used,
                descriptors_allocated: self.descriptors_allocated,
            });
        }
        let next_incarnation = self
            .incarnation
            .checked_add(1)
            .ok_or(UsedReceiptViolationV1::IncarnationExhausted)?;
        Ok(PreparedQueueIncarnationV1 {
            owner_identity,
            from_incarnation: self.incarnation,
            next_incarnation,
        })
    }

    pub(super) fn incarnation(&self) -> u64 {
        self.incarnation
    }

    pub(super) fn plan_descriptor_chain(
        &self,
        count: usize,
    ) -> core::result::Result<DescriptorAllocationPlanV1, UsedReceiptViolationV1> {
        let count = u16::try_from(count).map_err(|_| UsedReceiptViolationV1::DescriptorBudget {
            requested: u16::MAX,
            queue_len: self.queue_len,
        })?;
        if count == 0
            || count > self.queue_len
            || self.descriptors_allocated != 0
            || self.next_descriptor != self.next_head
        {
            return Err(UsedReceiptViolationV1::DescriptorBudget {
                requested: count,
                queue_len: self.queue_len,
            });
        }
        let end = self
            .next_descriptor
            .checked_add(count)
            .ok_or(UsedReceiptViolationV1::IncarnationExhausted)?;
        if end > self.queue_len {
            return Err(UsedReceiptViolationV1::DescriptorBudget {
                requested: count,
                queue_len: self.queue_len,
            });
        }
        Ok(DescriptorAllocationPlanV1 {
            incarnation: self.incarnation,
            start: self.next_descriptor,
            count,
            end,
        })
    }
}

pub(super) struct DescriptorAllocationPlanV1 {
    incarnation: u64,
    start: u16,
    count: u16,
    end: u16,
}

impl DescriptorAllocationPlanV1 {
    pub(super) fn index_at(&self, offset: usize) -> Option<u16> {
        let offset = u16::try_from(offset).ok()?;
        if offset >= self.count {
            return None;
        }
        self.start.checked_add(offset)
    }

    pub(super) fn commit(
        self,
        state: &mut QueueState,
        receipts: &[DescriptorWriteReceiptV1],
    ) -> core::result::Result<(), UsedReceiptViolationV1> {
        if state.incarnation != self.incarnation
            || state.next_descriptor != self.start
            || state.next_head != self.start
            || state.descriptors_allocated != 0
            || receipts.len() != usize::from(self.count)
        {
            return Err(UsedReceiptViolationV1::IncarnationState {
                next_avail: state.next_avail,
                last_used: state.last_used,
                descriptors_allocated: state.descriptors_allocated,
            });
        }
        for (offset, receipt) in receipts.iter().enumerate() {
            if self.index_at(offset) != Some(receipt.index) {
                return Err(UsedReceiptViolationV1::DescriptorId {
                    expected: u32::from(self.index_at(offset).unwrap_or(u16::MAX)),
                    observed: u32::from(receipt.index),
                });
            }
        }
        state.next_descriptor = self.end;
        state.descriptors_allocated = self.count;
        Ok(())
    }
}

/// Move-only authority to publish a new driver-owned queue incarnation after
/// the previous device generation has been stopped and read back exactly.
pub(super) struct PreparedQueueIncarnationV1 {
    owner_identity: StorageQueueOwnerIdentityV1,
    from_incarnation: u64,
    next_incarnation: u64,
}

impl PreparedQueueIncarnationV1 {
    fn is_bound_to(&self, owner: &StorageDeviceQueueOwnerV1) -> bool {
        self.owner_identity == owner.identity
            && owner
                .state
                .as_ref()
                .is_some_and(|state| state.incarnation == self.from_incarnation)
    }

    pub(super) fn commit(self, state: &mut QueueState) {
        state.incarnation = self.next_incarnation;
        state.next_descriptor = 0;
        state.descriptors_allocated = 0;
        state.next_head = 0;
        state.next_avail = 0;
        state.last_used = 0;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct StorageQueueDmaOwnerIdentityV1 {
    region_id: u32,
    base_pfn: u64,
    page_count: u64,
    cap_res_id: u32,
    cap_rights: u32,
    cap_mac: u64,
}

impl StorageQueueDmaOwnerIdentityV1 {
    pub(super) fn new(
        region_id: u32,
        base_pfn: u64,
        page_count: u64,
        capability: &Capability,
    ) -> Self {
        unsafe {
            Self {
                region_id,
                base_pfn,
                page_count,
                cap_res_id: core::ptr::read_unaligned(core::ptr::addr_of!(capability.res_id)),
                cap_rights: core::ptr::read_unaligned(core::ptr::addr_of!(capability.rights)),
                cap_mac: core::ptr::read_unaligned(core::ptr::addr_of!(capability.mac)),
            }
        }
    }

    #[cfg(test)]
    pub(super) fn for_test(region_id: u32, base_pfn: u64) -> Self {
        Self {
            region_id,
            base_pfn,
            page_count: VRING_PAGES as u64,
            cap_res_id: region_id.saturating_add(1),
            cap_rights: (Rights::R | Rights::W | Rights::M | Rights::D).bits(),
            cap_mac: u64::from(region_id).saturating_add(1),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct StorageQueueOwnerIdentityV1 {
    dma: StorageQueueDmaOwnerIdentityV1,
    queue_len: u16,
    base_pfn: u32,
    desc_phys: u64,
    avail_phys: u64,
    used_phys: u64,
    scratch_phys: u64,
    scratch_len: usize,
}

fn validate_queue_dma_identity_v1(
    queue: &VirtioQueue,
    state: &QueueState,
    dma: StorageQueueDmaOwnerIdentityV1,
) -> core::result::Result<(), QueueOwnerViolationV1> {
    if state.queue_len != queue.len {
        return Err(QueueOwnerViolationV1::QueueIdentity);
    }
    let dma_start = dma
        .base_pfn
        .checked_mul(0x1000)
        .ok_or(QueueOwnerViolationV1::DmaIdentity)?;
    let dma_len = dma
        .page_count
        .checked_mul(0x1000)
        .ok_or(QueueOwnerViolationV1::DmaIdentity)?;
    let dma_end = dma_start
        .checked_add(dma_len)
        .ok_or(QueueOwnerViolationV1::DmaIdentity)?;
    let scratch_end = queue
        .scratch_phys
        .checked_add(queue.scratch_len as u64)
        .ok_or(QueueOwnerViolationV1::DmaIdentity)?;
    if dma.page_count == 0
        || queue.base_pfn as u64 != dma.base_pfn
        || queue.desc_phys != dma_start
        || queue.avail_phys < dma_start
        || queue.used_phys < queue.avail_phys
        || queue.scratch_phys < queue.used_phys
        || scratch_end != dma_end
    {
        return Err(QueueOwnerViolationV1::DmaIdentity);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum QueueReincarnationStateV1 {
    Stable,
    IdleValidated,
    LiveQueueValidated,
    OldDeviceStopped,
    RingCleared,
    ActivationCandidate,
    ActivationConfigured,
    Committed,
    Invalidated,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StorageQueueInvalidationV1 {
    UsedReceipt(UsedReceiptViolationV1),
    Owner(QueueOwnerViolationV1),
    CacheMaintenance {
        start: usize,
        len: usize,
        op: u32,
        failed_page: usize,
        error: Error,
    },
    Reincarnation {
        phase: QueueReincarnationStateV1,
        error: Error,
    },
}

/// The actual move-only queue owner. A quarantine receives these values by
/// transfer from the runtime; it never recreates custody from scalar snapshots
/// or shared ring bytes.
#[allow(
    dead_code,
    reason = "retained only inside the fixed StorageOS rollback quarantine"
)]
pub(super) struct StorageDeviceQueueOwnerV1 {
    pub(super) queue: Option<VirtioQueue>,
    pub(super) state: Option<QueueState>,
    pub(super) in_flight: bool,
    pub(super) invalidation: Option<StorageQueueInvalidationV1>,
    pub(super) reincarnation: QueueReincarnationStateV1,
    identity: StorageQueueOwnerIdentityV1,
}

impl StorageDeviceQueueOwnerV1 {
    pub(super) fn new(
        queue: VirtioQueue,
        state: QueueState,
        dma: StorageQueueDmaOwnerIdentityV1,
    ) -> core::result::Result<Self, (VirtioQueue, QueueState, QueueOwnerViolationV1)> {
        if let Err(violation) = validate_queue_dma_identity_v1(&queue, &state, dma) {
            return Err((queue, state, violation));
        }
        let identity = StorageQueueOwnerIdentityV1 {
            dma,
            queue_len: queue.len,
            base_pfn: queue.base_pfn,
            desc_phys: queue.desc_phys,
            avail_phys: queue.avail_phys,
            used_phys: queue.used_phys,
            scratch_phys: queue.scratch_phys,
            scratch_len: queue.scratch_len,
        };
        let owner = Self {
            queue: Some(queue),
            state: Some(state),
            in_flight: false,
            invalidation: None,
            reincarnation: QueueReincarnationStateV1::Stable,
            identity,
        };
        Ok(owner)
    }

    pub(super) fn queue(&self) -> Result<&VirtioQueue> {
        self.queue.as_ref().ok_or(Error::PermissionDenied)
    }

    pub(super) fn queue_mut(&mut self) -> Result<&mut VirtioQueue> {
        self.queue.as_mut().ok_or(Error::PermissionDenied)
    }

    pub(super) fn state(&self) -> Result<&QueueState> {
        self.state.as_ref().ok_or(Error::PermissionDenied)
    }

    pub(super) fn state_mut(&mut self) -> Result<&mut QueueState> {
        self.state.as_mut().ok_or(Error::PermissionDenied)
    }

    pub(super) fn queue_and_state_mut(&mut self) -> Result<(&mut VirtioQueue, &mut QueueState)> {
        match (&mut self.queue, &mut self.state) {
            (Some(queue), Some(state)) => Ok((queue, state)),
            _ => Err(Error::PermissionDenied),
        }
    }

    pub(super) fn is_complete(&self) -> bool {
        self.queue.is_some() && self.state.is_some()
    }

    fn validate_owner_identity_exact(&self) -> core::result::Result<(), QueueOwnerViolationV1> {
        let queue = self
            .queue
            .as_ref()
            .ok_or(QueueOwnerViolationV1::MissingQueue)?;
        let state = self
            .state
            .as_ref()
            .ok_or(QueueOwnerViolationV1::MissingState)?;
        let expected = StorageQueueOwnerIdentityV1 {
            dma: self.identity.dma,
            queue_len: queue.len,
            base_pfn: queue.base_pfn,
            desc_phys: queue.desc_phys,
            avail_phys: queue.avail_phys,
            used_phys: queue.used_phys,
            scratch_phys: queue.scratch_phys,
            scratch_len: queue.scratch_len,
        };
        if expected != self.identity || state.queue_len != queue.len {
            return Err(QueueOwnerViolationV1::QueueIdentity);
        }
        validate_queue_dma_identity_v1(queue, state, self.identity.dma)
    }

    pub(super) fn issue_exact_idle_receipt(
        &self,
    ) -> core::result::Result<ExactIdleQueueReceiptV1, QueueOwnerViolationV1> {
        self.validate_owner_identity_exact()?;
        if self.in_flight {
            return Err(QueueOwnerViolationV1::InFlight);
        }
        let queue = self
            .queue
            .as_ref()
            .ok_or(QueueOwnerViolationV1::MissingQueue)?;
        let state = self
            .state
            .as_ref()
            .ok_or(QueueOwnerViolationV1::MissingState)?;
        let cursors = queue
            .validate_idle_cursor_snapshot(state)
            .map_err(QueueOwnerViolationV1::IdleCursor)?;
        Ok(ExactIdleQueueReceiptV1 {
            owner_identity: self.identity,
            incarnation: state.incarnation,
            no_in_flight: true,
            shared_avail: cursors.shared_avail,
            queue_avail: cursors.queue_avail,
            state_avail: cursors.state_avail,
            shared_used: cursors.shared_used,
            queue_used: cursors.queue_used,
            state_used: cursors.state_used,
        })
    }

    pub(super) fn prepare_reincarnation_from_receipt(
        &self,
        receipt: &ExactIdleQueueReceiptV1,
    ) -> core::result::Result<PreparedQueueIncarnationV1, QueueOwnerViolationV1> {
        let current = self.issue_exact_idle_receipt()?;
        if &current != receipt || !receipt.no_in_flight || receipt.owner_identity != self.identity {
            return Err(QueueOwnerViolationV1::StaleIdleReceipt);
        }
        let state = self
            .state
            .as_ref()
            .ok_or(QueueOwnerViolationV1::MissingState)?;
        let prepared = state
            .prepare_reincarnation_bound(self.identity)
            .map_err(QueueOwnerViolationV1::IdleCursor)?;
        if !prepared.is_bound_to(self) {
            return Err(QueueOwnerViolationV1::ForeignPrepared);
        }
        Ok(prepared)
    }

    #[cfg(test)]
    fn validates_prepared_for_owner(&self, prepared: &PreparedQueueIncarnationV1) -> bool {
        prepared.is_bound_to(self)
    }
}

pub struct VirtioQueue {
    pub len: u16,
    pub desc_uva: usize,
    pub avail_uva: usize,
    pub used_uva: usize,
    pub desc_phys: u64,
    pub avail_phys: u64,
    pub used_phys: u64,
    pub scratch_uva: usize,
    pub scratch_phys: u64,
    pub scratch_len: usize,
    avail_idx: u16,
    last_used_idx: u16,
    scratch_offset: usize,
    base_pfn: u32,
}

/// Exact agreement between both shared split-ring cursors and both
/// driver-owned cursor copies. This move-only receipt is the sole input that
/// may start queue reincarnation.
#[allow(dead_code, reason = "retained in reincarnation evidence")]
#[derive(Debug, PartialEq, Eq)]
pub(super) struct ExactIdleQueueReceiptV1 {
    owner_identity: StorageQueueOwnerIdentityV1,
    incarnation: u64,
    no_in_flight: bool,
    shared_avail: u16,
    queue_avail: u16,
    state_avail: u16,
    shared_used: u16,
    queue_used: u16,
    state_used: u16,
}

struct IdleCursorSnapshotV1 {
    shared_avail: u16,
    queue_avail: u16,
    state_avail: u16,
    shared_used: u16,
    queue_used: u16,
    state_used: u16,
}

pub(super) struct DescriptorWriteCandidateV1 {
    index: u16,
    expected: VirtqDesc,
    start: usize,
    len: usize,
}

#[allow(dead_code, reason = "retained until descriptor allocation commit")]
pub(super) struct DescriptorWriteReceiptV1 {
    index: u16,
    start: usize,
    len: usize,
}

/// Ring bytes have been cleared by the exact queue owner but are not yet
/// durable in the device DMA domain. Only cache-maintenance plus readback may
/// turn this candidate into `QueueRingClearReceiptV1`.
pub(super) struct QueueRingClearCandidateV1 {
    queue_len: u16,
}

#[allow(dead_code, reason = "retained in reincarnation evidence")]
pub(super) struct QueueRingClearReceiptV1 {
    pub(super) queue_len: u16,
    pub(super) shared_avail: u16,
    pub(super) shared_used: u16,
}

/// Staged publication prevents `avail.idx` from becoming device-visible until
/// the selected ring slot has a successful cache-maintenance receipt and exact
/// readback.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct AvailSlotWriteV1 {
    slot: usize,
    head_idx: u16,
    next_idx: u16,
}

pub(super) struct AvailSlotReceiptV1 {
    slot: usize,
    head_idx: u16,
    next_idx: u16,
}

pub(super) struct AvailIndexIndeterminateV1 {
    slot: usize,
    head_idx: u16,
    next_idx: u16,
}

impl VirtioQueue {
    #[inline]
    pub(super) fn unpack_desc(desc: &VirtqDesc) -> (u64, u32, u16, u16) {
        unsafe {
            (
                core::ptr::read_unaligned(core::ptr::addr_of!(desc.addr)),
                core::ptr::read_unaligned(core::ptr::addr_of!(desc.len)),
                core::ptr::read_unaligned(core::ptr::addr_of!(desc.flags)),
                core::ptr::read_unaligned(core::ptr::addr_of!(desc.next)),
            )
        }
    }

    // The scratch base follows the used ring on a cache-line boundary. Align
    // the address, since the base need not itself be sector-aligned.
    fn scratch_range(
        &self,
        cursor: usize,
        size: usize,
        align: usize,
    ) -> Option<core::ops::Range<usize>> {
        if size == 0 || !align.is_power_of_two() {
            return None;
        }
        let uva = self
            .scratch_uva
            .checked_add(cursor)?
            .checked_next_multiple_of(align)?;
        let start = uva.checked_sub(self.scratch_uva)?;
        let end = start.checked_add(size)?;
        let phys = self.scratch_phys.checked_add(start as u64)?;
        if end > self.scratch_len || !phys.is_multiple_of(align as u64) {
            return None;
        }
        uva.checked_add(size)?;
        phys.checked_add(size as u64)?;
        Some(start..end)
    }

    pub(super) fn max_read_blocks(&self) -> u32 {
        let Some(header) = self.scratch_range(0, core::mem::size_of::<VirtioBlkReqHeader>(), 16)
        else {
            return 0;
        };
        let Some(data) =
            self.scratch_range(header.end, VIRTIO_BLK_SECTOR_SIZE, VIRTIO_BLK_SECTOR_SIZE)
        else {
            return 0;
        };
        // The first sector fits. Reserve the device-written status byte.
        ((self.scratch_len - data.start - 1) / VIRTIO_BLK_SECTOR_SIZE) as u32
    }

    pub(super) fn new(len: u16, base_pfn: u64, layout: StorageQueueLayoutV1) -> Result<Self> {
        if len == 0 || usize::from(len) > MAX_QUEUE_DEPTH {
            return Err(Error::InvalidArgument);
        }
        let queue_len = len as u64;
        let base_phys = base_pfn << 12;

        let desc_len = VRING_DESC_ENTRY_SIZE * queue_len;
        let avail_offset = align_up_u64(desc_len, 2);
        let avail_len = VRING_AVAIL_HEADER + VRING_AVAIL_EVENT + 2 * queue_len;
        let used_offset = align_up_u64(avail_offset + avail_len, VRING_ALIGNMENT as u64);
        let used_len = VRING_USED_HEADER + VRING_USED_EVENT + VRING_USED_ENTRY_SIZE * queue_len;

        let total_span = used_offset + used_len;
        let reserved_span = layout.pages() as u64 * 4096;
        if total_span > VRING_PAGES as u64 * 4096 {
            return Err(Error::InvalidArgument);
        }

        let scratch_start = align_up_u64(total_span, VRING_ALIGNMENT as u64);
        let scratch_phys = base_phys + scratch_start;
        let scratch_uva = vring_base() + scratch_start as usize;
        let scratch_len = reserved_span.saturating_sub(scratch_start) as usize;

        Ok(Self {
            len,
            desc_uva: vring_base(),
            avail_uva: vring_base() + avail_offset as usize,
            used_uva: vring_base() + used_offset as usize,
            desc_phys: base_phys,
            avail_phys: base_phys + avail_offset,
            used_phys: base_phys + used_offset,
            scratch_uva,
            scratch_phys,
            scratch_len,
            avail_idx: 0,
            last_used_idx: 0,
            scratch_offset: 0,
            base_pfn: base_pfn as u32,
        })
    }

    #[cfg(test)]
    pub(super) fn for_test_with_backing(
        len: u16,
        desc_uva: usize,
        avail_uva: usize,
        used_uva: usize,
    ) -> Self {
        let mut queue =
            Self::new(len, 0, StorageQueueLayoutV1::Standard).expect("valid test queue layout");
        queue.desc_uva = desc_uva;
        queue.avail_uva = avail_uva;
        queue.used_uva = used_uva;
        queue.scratch_uva = 0;
        queue
    }

    /// Clear one split-ring incarnation. The caller must own an exact stopped
    /// device or a queue that has never been enabled; shared ring bytes never
    /// authorize this transition.
    pub(super) fn reset_state(&mut self) -> QueueRingClearCandidateV1 {
        self.avail_idx = 0;
        self.last_used_idx = 0;
        self.scratch_offset = 0;
        unsafe {
            ptr::write_bytes(
                self.desc_uva as *mut u8,
                0,
                VRING_DESC_ENTRY_SIZE as usize * usize::from(self.len),
            );
            ptr::write_bytes(
                self.avail_uva as *mut u8,
                0,
                (VRING_AVAIL_HEADER + VRING_AVAIL_EVENT + 2 * u64::from(self.len)) as usize,
            );
            ptr::write_bytes(
                self.used_uva as *mut u8,
                0,
                (VRING_USED_HEADER + VRING_USED_EVENT + VRING_USED_ENTRY_SIZE * u64::from(self.len))
                    as usize,
            );
        }
        fence(Ordering::Release);
        QueueRingClearCandidateV1 {
            queue_len: self.len,
        }
    }

    pub(super) fn validate_ring_clear_after_cache(
        &self,
        candidate: QueueRingClearCandidateV1,
    ) -> core::result::Result<QueueRingClearReceiptV1, UsedReceiptViolationV1> {
        let shared_avail = self.raw_avail_idx();
        let shared_used = self.raw_used_idx();
        if candidate.queue_len != self.len || shared_avail != 0 || self.avail_idx != 0 {
            return Err(UsedReceiptViolationV1::IdleAvailCursor {
                shared: shared_avail,
                queue: self.avail_idx,
                state: 0,
            });
        }
        if shared_used != 0 || self.last_used_idx != 0 {
            return Err(UsedReceiptViolationV1::IdleUsedCursor {
                shared: shared_used,
                queue: self.last_used_idx,
                state: 0,
            });
        }
        Ok(QueueRingClearReceiptV1 {
            queue_len: self.len,
            shared_avail,
            shared_used,
        })
    }

    pub(super) fn reset_scratch(&mut self) {
        self.scratch_offset = 0;
    }

    pub(super) fn base_pfn(&self) -> u32 {
        self.base_pfn
    }

    pub(super) fn log_timeout_snapshot_once(&self, expected: u16, state: &QueueState, status: u8) {
        if VRING_TIMEOUT_SNAPSHOT_LOGGED.swap(true, Ordering::AcqRel) {
            return;
        }

        let avail_idx = unsafe { ptr::read_volatile((self.avail_uva + 2) as *const u16) };
        let used_idx = unsafe { ptr::read_volatile((self.used_uva + 2) as *const u16) };
        let avail_slot0 = unsafe { ptr::read_volatile((self.avail_uva + 4) as *const u16) };
        let publish_slot = if self.len == 0 {
            0usize
        } else {
            (avail_idx.wrapping_sub(1) % self.len) as usize
        };
        let avail_publish =
            unsafe { ptr::read_volatile(((self.avail_uva + 4) as *const u16).add(publish_slot)) };

        let mut summary: String<224> = String::new();
        let _ = write!(
            summary,
            "[STORAGEOS] vring timeout snapshot head={} expected={} avail_idx={} used_idx={} last_used={} status=0x{:02x}",
            expected, expected, avail_idx, used_idx, state.last_used, status
        );
        log_str(summary.as_str());

        let mut avail_msg: String<224> = String::new();
        let _ = write!(
            avail_msg,
            "[STORAGEOS] vring timeout avail slot0=0x{:04x} publish_slot={} publish_head=0x{:04x}",
            avail_slot0, publish_slot, avail_publish
        );
        log_str(avail_msg.as_str());

        let mut idx = expected;
        for pos in 0..3usize {
            let Some(desc) = self.read_descriptor(idx) else {
                let mut missing: String<160> = String::new();
                let _ = write!(
                    missing,
                    "[STORAGEOS] vring timeout desc{} idx={} missing",
                    pos, idx
                );
                log_str(missing.as_str());
                break;
            };
            let (addr, len, flags, next) = Self::unpack_desc(&desc);
            let mut desc_msg: String<192> = String::new();
            let _ = write!(
                desc_msg,
                "[STORAGEOS] vring timeout desc{} idx={} addr=0x{:016x} len=0x{:08x} flags=0x{:04x} next=0x{:04x}",
                pos, idx, addr, len, flags, next
            );
            log_str(desc_msg.as_str());
            if (flags & VIRTQ_DESC_F_NEXT) == 0 {
                break;
            }
            idx = next;
        }
    }

    pub(super) fn alloc_scratch(&mut self, size: usize, align: usize) -> Option<ScratchSlice> {
        let range = self.scratch_range(self.scratch_offset, size, align)?;
        self.scratch_offset = range.end;
        Some(ScratchSlice {
            uva: self.scratch_uva + range.start,
            phys: self.scratch_phys + range.start as u64,
            len: size,
        })
    }

    pub(super) fn write_descriptor_staged(
        &self,
        idx: u16,
        desc: VirtqDesc,
    ) -> core::result::Result<DescriptorWriteCandidateV1, UsedReceiptViolationV1> {
        if idx >= self.len {
            return Err(UsedReceiptViolationV1::DescriptorBudget {
                requested: idx,
                queue_len: self.len,
            });
        }
        unsafe {
            let ptr = self.desc_uva as *mut VirtqDesc;
            ptr::write_volatile(ptr.add(idx as usize), desc);
        }
        fence(Ordering::Release);
        Ok(DescriptorWriteCandidateV1 {
            index: idx,
            expected: desc,
            start: self.desc_uva + idx as usize * core::mem::size_of::<VirtqDesc>(),
            len: core::mem::size_of::<VirtqDesc>(),
        })
    }

    pub(super) fn descriptor_range(
        &self,
        candidate: &DescriptorWriteCandidateV1,
    ) -> (*const u8, usize) {
        (candidate.start as *const u8, candidate.len)
    }

    pub(super) fn validate_descriptor_after_cache(
        &self,
        candidate: DescriptorWriteCandidateV1,
        cache: StorageCacheMaintenanceReceiptV1,
        required_op: u32,
    ) -> core::result::Result<DescriptorWriteReceiptV1, UsedReceiptViolationV1> {
        if cache.start != candidate.start || cache.len != candidate.len || cache.op != required_op {
            return Err(UsedReceiptViolationV1::DescriptorCacheReceipt {
                index: candidate.index,
                expected_start: candidate.start,
                observed_start: cache.start,
                expected_len: candidate.len,
                observed_len: cache.len,
                expected_op: required_op,
                observed_op: cache.op,
            });
        }
        let observed = self.read_descriptor(candidate.index).ok_or(
            UsedReceiptViolationV1::DescriptorBudget {
                requested: candidate.index,
                queue_len: self.len,
            },
        )?;
        let (expected_addr, expected_len, expected_flags, expected_next) =
            Self::unpack_desc(&candidate.expected);
        let (observed_addr, observed_len, observed_flags, observed_next) =
            Self::unpack_desc(&observed);
        if (expected_addr, expected_len, expected_flags, expected_next)
            != (observed_addr, observed_len, observed_flags, observed_next)
        {
            return Err(UsedReceiptViolationV1::DescriptorMutation {
                index: candidate.index,
                expected_addr,
                expected_len,
                expected_flags,
                expected_next,
                observed_addr,
                observed_len,
                observed_flags,
                observed_next,
            });
        }
        Ok(DescriptorWriteReceiptV1 {
            index: candidate.index,
            start: candidate.start,
            len: candidate.len,
        })
    }

    pub(super) fn write_avail_slot(
        &self,
        head_idx: u16,
        state: &QueueState,
    ) -> core::result::Result<AvailSlotWriteV1, UsedReceiptViolationV1> {
        let next_idx = state
            .next_avail
            .checked_add(1)
            .ok_or(UsedReceiptViolationV1::IncarnationExhausted)?;
        unsafe {
            if self.avail_idx != state.next_avail {
                return Err(UsedReceiptViolationV1::AvailGeneration {
                    expected: self.avail_idx,
                    observed: state.next_avail,
                });
            }
            let idx_ptr = (self.avail_uva + 2) as *const u16;
            let observed_idx = u16::from_le(ptr::read_volatile(idx_ptr));
            if observed_idx != state.next_avail {
                return Err(UsedReceiptViolationV1::AvailGeneration {
                    expected: state.next_avail,
                    observed: observed_idx,
                });
            }
            let slot = (state.next_avail % self.len) as usize;
            let ring_ptr = (self.avail_uva + 4) as *mut u16;
            ptr::write_volatile(ring_ptr.add(slot), head_idx.to_le());
            fence(Ordering::Release);
            Ok(AvailSlotWriteV1 {
                slot,
                head_idx,
                next_idx,
            })
        }
    }

    pub(super) fn avail_slot_range(&self, written: &AvailSlotWriteV1) -> (*const u8, usize) {
        (
            (self.avail_uva + 4 + written.slot * core::mem::size_of::<u16>()) as *const u8,
            core::mem::size_of::<u16>(),
        )
    }

    pub(super) fn validate_avail_slot_after_cache(
        &self,
        written: AvailSlotWriteV1,
    ) -> core::result::Result<AvailSlotReceiptV1, UsedReceiptViolationV1> {
        let ring_ptr = (self.avail_uva + 4) as *const u16;
        let observed = unsafe { u16::from_le(ptr::read_volatile(ring_ptr.add(written.slot))) };
        if observed != written.head_idx {
            return Err(UsedReceiptViolationV1::AvailPublication {
                expected: written.head_idx,
                observed,
            });
        }
        Ok(AvailSlotReceiptV1 {
            slot: written.slot,
            head_idx: written.head_idx,
            next_idx: written.next_idx,
        })
    }

    pub(super) fn publish_avail_index_indeterminate(
        &mut self,
        state: &mut QueueState,
        slot: AvailSlotReceiptV1,
    ) -> AvailIndexIndeterminateV1 {
        let idx_ptr = (self.avail_uva + 2) as *mut u16;
        unsafe {
            ptr::write_volatile(idx_ptr, slot.next_idx.to_le());
        }
        // Publication may already be externally visible. Move the local owner
        // cursor immediately; all later failures therefore force reset or
        // quarantine and can never republish this generation.
        self.avail_idx = slot.next_idx;
        state.next_avail = slot.next_idx;
        fence(Ordering::Release);
        AvailIndexIndeterminateV1 {
            slot: slot.slot,
            head_idx: slot.head_idx,
            next_idx: slot.next_idx,
        }
    }

    pub(super) fn avail_index_range(&self) -> (*const u8, usize) {
        (
            (self.avail_uva + 2) as *const u8,
            core::mem::size_of::<u16>(),
        )
    }

    pub(super) fn validate_avail_index_after_cache(
        &self,
        state: &QueueState,
        published: AvailIndexIndeterminateV1,
    ) -> core::result::Result<(), UsedReceiptViolationV1> {
        let observed_idx = self.raw_avail_idx();
        if observed_idx != published.next_idx
            || self.avail_idx != published.next_idx
            || state.next_avail != published.next_idx
        {
            return Err(UsedReceiptViolationV1::IdleAvailCursor {
                shared: observed_idx,
                queue: self.avail_idx,
                state: state.next_avail,
            });
        }
        let ring_ptr = (self.avail_uva + 4) as *const u16;
        let stable_head = unsafe { u16::from_le(ptr::read_volatile(ring_ptr.add(published.slot))) };
        if stable_head != published.head_idx {
            return Err(UsedReceiptViolationV1::AvailPublication {
                expected: published.head_idx,
                observed: stable_head,
            });
        }
        Ok(())
    }

    pub(super) fn observe_used_generation_exact(
        &self,
        state: &QueueState,
    ) -> core::result::Result<Option<u16>, UsedReceiptViolationV1> {
        let observed = self.raw_used_idx();
        if observed == state.last_used {
            return Ok(None);
        }
        validate_one_step_generation_v1(state.last_used, observed)?;
        Ok(Some(observed))
    }

    pub(super) fn commit_used_receipt_exact(
        &mut self,
        state: &mut QueueState,
        observed_generation: u16,
        expected_descriptor: u16,
        expected_written_len: u32,
    ) -> core::result::Result<VirtqUsedElem, UsedReceiptViolationV1> {
        let current_generation = self.raw_used_idx();
        validate_stable_observed_generation_v1(
            state.last_used,
            observed_generation,
            current_generation,
        )?;
        let slot = (state.last_used % self.len) as usize;
        let elem_ptr = (self.used_uva + 4) as *const VirtqUsedElem;
        fence(Ordering::Acquire);
        let elem = unsafe { ptr::read_volatile(elem_ptr.add(slot)) };
        let receipt = validate_exact_used_receipt_v1(
            state.last_used,
            current_generation,
            elem,
            expected_descriptor,
            expected_written_len,
        )?
        .ok_or(UsedReceiptViolationV1::Generation {
            expected: state
                .last_used
                .checked_add(1)
                .ok_or(UsedReceiptViolationV1::IncarnationExhausted)?,
            observed: current_generation,
        })?;
        fence(Ordering::Acquire);
        let stable_elem = unsafe { ptr::read_volatile(elem_ptr.add(slot)) };
        validate_stable_used_element_v1(receipt, stable_elem)?;
        let final_generation = self.raw_used_idx();
        validate_stable_observed_generation_v1(
            state.last_used,
            observed_generation,
            final_generation,
        )?;
        state.advance_used()?;
        self.last_used_idx = state.last_used;
        Ok(receipt)
    }

    fn validate_idle_cursor_snapshot(
        &self,
        state: &QueueState,
    ) -> core::result::Result<IdleCursorSnapshotV1, UsedReceiptViolationV1> {
        let shared_avail = self.raw_avail_idx();
        if shared_avail != self.avail_idx || self.avail_idx != state.next_avail {
            return Err(UsedReceiptViolationV1::IdleAvailCursor {
                shared: shared_avail,
                queue: self.avail_idx,
                state: state.next_avail,
            });
        }
        let shared_used = self.raw_used_idx();
        if shared_used != self.last_used_idx || self.last_used_idx != state.last_used {
            return Err(UsedReceiptViolationV1::IdleUsedCursor {
                shared: shared_used,
                queue: self.last_used_idx,
                state: state.last_used,
            });
        }
        if state.next_avail != state.last_used {
            return Err(UsedReceiptViolationV1::IncarnationState {
                next_avail: state.next_avail,
                last_used: state.last_used,
                descriptors_allocated: state.descriptors_allocated,
            });
        }
        fence(Ordering::Acquire);
        let stable_avail = self.raw_avail_idx();
        if stable_avail != shared_avail {
            return Err(UsedReceiptViolationV1::IdleAvailCursor {
                shared: stable_avail,
                queue: self.avail_idx,
                state: state.next_avail,
            });
        }
        let stable_used = self.raw_used_idx();
        if stable_used != shared_used {
            return Err(UsedReceiptViolationV1::IdleUsedCursor {
                shared: stable_used,
                queue: self.last_used_idx,
                state: state.last_used,
            });
        }
        Ok(IdleCursorSnapshotV1 {
            shared_avail,
            queue_avail: self.avail_idx,
            state_avail: state.next_avail,
            shared_used,
            queue_used: self.last_used_idx,
            state_used: state.last_used,
        })
    }

    pub(super) fn raw_avail_idx(&self) -> u16 {
        unsafe { u16::from_le(ptr::read_volatile((self.avail_uva + 2) as *const u16)) }
    }

    pub(super) fn raw_used_idx(&self) -> u16 {
        unsafe { u16::from_le(ptr::read_volatile((self.used_uva + 2) as *const u16)) }
    }

    pub(super) fn last_avail_idx(&self) -> u16 {
        self.avail_idx
    }

    pub(super) fn last_used_idx(&self) -> u16 {
        self.last_used_idx
    }

    pub(super) fn read_descriptor(&self, idx: u16) -> Option<VirtqDesc> {
        if idx >= self.len {
            return None;
        }
        let ptr =
            (self.desc_uva + idx as usize * core::mem::size_of::<VirtqDesc>()) as *const VirtqDesc;
        Some(unsafe { ptr::read_volatile(ptr) })
    }

    pub(super) fn log_descriptor(&self, idx: u16, desc: &VirtqDesc) {
        if !crate::VERBOSE_LOG_ENABLED {
            return;
        }
        let (addr, len, flags, next) = Self::unpack_desc(desc);
        let mut msg: String<160> = String::new();
        let _ = write!(
            msg,
            "[STORAGEOS] vring desc idx={} addr=0x{:016x} len=0x{:x} flags=0x{:x} next={}",
            idx, addr, len, flags, next
        );
        log_str(msg.as_str());
    }

    pub(super) fn log_descriptor_chain(&self, head: u16, max: usize) {
        if !crate::VERBOSE_LOG_ENABLED {
            return;
        }
        let mut idx = head;
        for _ in 0..max {
            if let Some(desc) = self.read_descriptor(idx) {
                self.log_descriptor(idx, &desc);
                let (_, _, flags, next) = Self::unpack_desc(&desc);
                if (flags & VIRTQ_DESC_F_NEXT) == 0 {
                    break;
                }
                idx = next;
            } else {
                break;
            }
        }
    }

    pub(super) fn log_state(&self, expected: u16, state: &QueueState) {
        if !crate::VERBOSE_LOG_ENABLED {
            return;
        }
        let avail_idx = unsafe { ptr::read_volatile((self.avail_uva + 2) as *const u16) };
        let used_idx = unsafe { ptr::read_volatile((self.used_uva + 2) as *const u16) };
        let avail_entry = unsafe { ptr::read_volatile((self.avail_uva + 4) as *const u16) };
        let mut msg: String<192> = String::new();
        let _ = write!(
            msg,
            "[STORAGEOS] vring state expected={} avail_idx={} used_idx={} state.next_avail={} state.last_used={}",
            expected, avail_idx, used_idx, state.next_avail, state.last_used
        );
        log_str(msg.as_str());

        let mut msg2: String<192> = String::new();
        let _ = write!(
            msg2,
            "[STORAGEOS] vring avail_head=0x{:x} raw_used_idx={} scratch_off=0x{:x}",
            avail_entry,
            self.raw_used_idx(),
            self.scratch_offset
        );
        log_str(msg2.as_str());
    }

    pub(super) fn log_used_entry(&self, label: &str, state: &QueueState) {
        if !crate::VERBOSE_LOG_ENABLED {
            return;
        }
        let slot = (state.last_used % self.len) as usize;
        let elem_ptr = (self.used_uva + 4) as *const (u32, u32);
        let (id, len) = unsafe { ptr::read_volatile(elem_ptr.add(slot)) };
        let mut msg: String<192> = String::new();
        let _ = write!(
            msg,
            "[STORAGEOS] vring used snapshot ({}) slot={} id=0x{:08x} len=0x{:08x}",
            label, slot, id, len
        );
        log_str(msg.as_str());
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ExactCapIdentityV1 {
    res_id: u32,
    rights: u32,
    mac: u64,
}

impl ExactCapIdentityV1 {
    fn from_cap(cap: &Capability) -> Self {
        unsafe {
            Self {
                res_id: core::ptr::read_unaligned(core::ptr::addr_of!(cap.res_id)),
                rights: core::ptr::read_unaligned(core::ptr::addr_of!(cap.rights)),
                mac: core::ptr::read_unaligned(core::ptr::addr_of!(cap.mac)),
            }
        }
    }
}

/// Typed receipt for the one accepted StorageOS VRing mapping path.  It binds
/// the successful MapTx result to the exact page capabilities retained by the
/// DmaManager registration; neither a PTE probe nor a pre-existing mapping can
/// manufacture this receipt.
pub(super) struct VringMappingReceiptV1 {
    base_uva: usize,
    pub(super) layout: StorageQueueLayoutV1,
    page_caps: HVec<ExactCapIdentityV1, BULK_QUEUE_PAGES>,
    active: bool,
}

#[repr(C)]
struct VringMapTxV1<const N: usize> {
    header: abi::maptx::MapTxHeaderV1,
    ops: [abi::maptx::MapTxOpV1; N],
}

fn validate_exact_vring_caps(
    layout: StorageQueueLayoutV1,
    caps: &[Capability],
) -> Result<HVec<ExactCapIdentityV1, BULK_QUEUE_PAGES>> {
    if caps.len() != layout.pages() {
        return Err(Error::InvalidArgument);
    }
    let required = Rights::R | Rights::W | Rights::M | Rights::D;
    let first = ExactCapIdentityV1::from_cap(&caps[0]);
    let first_res = ResId(first.res_id);
    if first_res.ty() != 0 || !Rights::from_bits_truncate(first.rights).contains(required) {
        return Err(Error::PermissionDenied);
    }
    let mut identities = HVec::new();
    for (offset, cap) in caps.iter().enumerate() {
        let identity = ExactCapIdentityV1::from_cap(cap);
        let res = ResId(identity.res_id);
        let expected = first_res
            .payload()
            .checked_add(u32::try_from(offset).map_err(|_| Error::InvalidArgument)?)
            .ok_or(Error::InvalidArgument)?;
        if res.ty() != 0 || res.payload() != expected {
            return Err(Error::InvalidArgument);
        }
        if !Rights::from_bits_truncate(identity.rights).contains(required) {
            return Err(Error::PermissionDenied);
        }
        identities
            .push(identity)
            .map_err(|_| Error::InvalidArgument)?;
    }
    Ok(identities)
}

const _: () = assert!(StorageQueueLayoutV1::PackageStore.pages() == BULK_QUEUE_PAGES);

fn commit_vring_maptx(
    layout: StorageQueueLayoutV1,
    make_op: impl FnMut(usize) -> abi::maptx::MapTxOpV1,
) -> Result<()> {
    match layout {
        StorageQueueLayoutV1::Standard => {
            commit_vring_ops::<STORAGE_QUEUE_PAGES_V1>(core::array::from_fn(make_op))
        }
        StorageQueueLayoutV1::BuildVolume => {
            commit_vring_ops::<STORAGE_BUILD_QUEUE_PAGES_V1>(core::array::from_fn(make_op))
        }
        StorageQueueLayoutV1::BulkBuildVolume | StorageQueueLayoutV1::PackageStore => {
            commit_vring_ops::<BULK_QUEUE_PAGES>(core::array::from_fn(make_op))
        }
    }
}

fn commit_vring_ops<const N: usize>(ops: [abi::maptx::MapTxOpV1; N]) -> Result<()> {
    use abi::maptx::{
        MAPTX_FAILED_INDEX_NONE, MAPTX_RESULT_VERSION_V1, MAPTX_VERSION_V1, MapTxHeaderV1,
        MapTxRejectReasonV1, MapTxResultV1,
    };

    let tx = VringMapTxV1 {
        header: MapTxHeaderV1 {
            version: MAPTX_VERSION_V1,
            flags: 0,
            op_count: N as u32,
            reserved0: 0,
        },
        ops,
    };
    let mut out = MapTxResultV1::default();
    compat_rt::sys_exo_pt_commit(
        &tx as *const _ as usize,
        core::mem::size_of::<VringMapTxV1<N>>(),
        &mut out as *mut _ as usize,
        core::mem::size_of::<MapTxResultV1>(),
    )?;
    if out.version != MAPTX_RESULT_VERSION_V1
        || out.failed_index != MAPTX_FAILED_INDEX_NONE
        || out.reason != MapTxRejectReasonV1::Ok as u32
    {
        return Err(Error::IOError);
    }
    Ok(())
}

pub(super) fn map_vring_pages(
    layout: StorageQueueLayoutV1,
    caps: &[Capability],
) -> Result<VringMappingReceiptV1> {
    use abi::maptx::{MAPTX_OP_MAP, MapTxOpV1};

    let identities = validate_exact_vring_caps(layout, caps)?;
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    arch::register_vring_cache_caps(caps)?;

    let perm = arch::vring_map_perm();
    let mapped = commit_vring_maptx(layout, |idx| {
        let cap = identities[idx];
        MapTxOpV1 {
            kind: MAPTX_OP_MAP,
            flags: 0,
            perm: perm.bits(),
            vaddr: (vring_base() + idx * 0x1000) as u64,
            cap_res_id: cap.res_id,
            cap_rights: cap.rights,
            cap_mac: cap.mac,
        }
    });
    if let Err(error) = mapped {
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        arch::clear_vring_cache_caps();
        return Err(error);
    }
    Ok(VringMappingReceiptV1 {
        base_uva: vring_base(),
        layout,
        page_caps: identities,
        active: true,
    })
}

impl VringMappingReceiptV1 {
    pub(super) fn ensure_active_for(&self, registered_caps: &[Capability]) -> Result<()> {
        if !self.active
            || self.base_uva != vring_base()
            || registered_caps.len() != self.layout.pages()
            || !registered_caps
                .iter()
                .map(ExactCapIdentityV1::from_cap)
                .eq(self.page_caps.iter().copied())
        {
            return Err(Error::PermissionDenied);
        }
        Ok(())
    }

    pub(super) fn unmap_exact(&mut self) -> Result<()> {
        use abi::maptx::{MAPTX_OP_UNMAP, MapTxOpV1};

        if !self.active {
            return Err(Error::InvalidArgument);
        }
        commit_vring_maptx(self.layout, |idx| MapTxOpV1 {
            kind: MAPTX_OP_UNMAP,
            flags: 0,
            perm: 0,
            vaddr: (self.base_uva + idx * 0x1000) as u64,
            cap_res_id: 0,
            cap_rights: 0,
            cap_mac: 0,
        })?;
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        arch::clear_vring_cache_caps();
        self.active = false;
        Ok(())
    }
}

pub(super) fn log_vring_sample_bytes(base_uva: usize, label: &str, bytes: usize) {
    if !crate::VERBOSE_LOG_ENABLED {
        return;
    }
    if bytes == 0 {
        return;
    }
    let preview = bytes.min(32);
    let slice = unsafe { core::slice::from_raw_parts(base_uva as *const u8, preview) };
    let mut hex: String<192> = String::new();
    for (idx, byte) in slice.iter().enumerate() {
        if idx > 0 {
            let _ = hex.push(' ');
        }
        let _ = write!(hex, "{:02x}", byte);
    }
    let mut msg: String<208> = String::new();
    let _ = write!(
        msg,
        "[STORAGEOS] vring bytes {} base=0x{:013x} data={}",
        label,
        base_uva,
        hex.as_str()
    );
    log_str(msg.as_str());
}

fn align_up_u64(value: u64, align: u64) -> u64 {
    if align == 0 {
        value
    } else {
        (value + align - 1) & !(align - 1)
    }
}

#[cfg(test)]
mod mapping_receipt_tests {
    use super::*;

    fn page_cap(pfn: u32) -> Capability {
        Capability {
            res_id: ResId::make(0, pfn).0,
            rights: (Rights::R | Rights::W | Rights::M | Rights::D).bits(),
            mac: u64::from(pfn) + 1,
        }
    }

    /// Model the peer's store to device-shared ring memory that the queue
    /// under test reads through its raw ring address.
    fn store_shared_word(words: &mut [u16], index: usize, value: u16) {
        unsafe { core::ptr::write_volatile(&mut words[index], value.to_le()) };
    }

    fn test_owner(
        descs: &mut [VirtqDesc],
        avail: &mut [u16],
        used: &mut [u16],
        queue_len: u16,
        region_id: u32,
    ) -> StorageDeviceQueueOwnerV1 {
        let queue = VirtioQueue::for_test_with_backing(
            queue_len,
            descs.as_mut_ptr() as usize,
            avail.as_mut_ptr() as usize,
            used.as_mut_ptr() as usize,
        );
        match StorageDeviceQueueOwnerV1::new(
            queue,
            QueueState::new(queue_len),
            StorageQueueDmaOwnerIdentityV1::for_test(region_id, 0),
        ) {
            Ok(owner) => owner,
            Err((_queue, _state, violation)) => panic!("test queue owner rejected: {violation:?}"),
        }
    }

    fn owner_progress(
        owner: &StorageDeviceQueueOwnerV1,
    ) -> (u16, u16, u16, u16, u16, u16, bool, u16, u16) {
        let queue = owner.queue().expect("queue owner");
        let state = owner.state().expect("state owner");
        (
            queue.raw_avail_idx(),
            queue.avail_idx,
            state.next_avail,
            queue.raw_used_idx(),
            queue.last_used_idx,
            state.last_used,
            owner.in_flight,
            state.next_descriptor,
            state.descriptors_allocated,
        )
    }

    fn descriptor_receipt(index: u16) -> DescriptorWriteReceiptV1 {
        DescriptorWriteReceiptV1 {
            index,
            start: usize::from(index) * core::mem::size_of::<VirtqDesc>(),
            len: core::mem::size_of::<VirtqDesc>(),
        }
    }

    #[test]
    fn exact_vring_caps_reject_spare_gap_and_missing_dma_authority() {
        let exact = [
            page_cap(0x700),
            page_cap(0x701),
            page_cap(0x702),
            page_cap(0x703),
        ];
        let layout = StorageQueueLayoutV1::Standard;
        assert!(validate_exact_vring_caps(layout, &exact).is_ok());
        assert!(matches!(
            validate_exact_vring_caps(layout, &exact[..3]),
            Err(Error::InvalidArgument)
        ));

        let mut gap = exact;
        gap[2] = page_cap(0x704);
        assert!(matches!(
            validate_exact_vring_caps(layout, &gap),
            Err(Error::InvalidArgument)
        ));

        let mut no_dma = exact;
        no_dma[1].rights = (Rights::R | Rights::W | Rights::M).bits();
        assert!(matches!(
            validate_exact_vring_caps(layout, &no_dma),
            Err(Error::PermissionDenied)
        ));
    }

    #[test]
    fn receipt_binds_exact_registered_cap_identity() {
        let caps = [
            page_cap(0x780),
            page_cap(0x781),
            page_cap(0x782),
            page_cap(0x783),
        ];
        let mut receipt = VringMappingReceiptV1 {
            base_uva: vring_base(),
            layout: StorageQueueLayoutV1::Standard,
            page_caps: validate_exact_vring_caps(StorageQueueLayoutV1::Standard, &caps)
                .expect("exact caps"),
            active: true,
        };
        assert!(receipt.ensure_active_for(&caps).is_ok());

        let mut wrong_mac = caps;
        wrong_mac[0].mac ^= 1;
        assert!(matches!(
            receipt.ensure_active_for(&wrong_mac),
            Err(Error::PermissionDenied)
        ));
        receipt.active = false;
        assert!(matches!(
            receipt.ensure_active_for(&caps),
            Err(Error::PermissionDenied)
        ));
    }

    #[test]
    fn bulk_queue_binds_the_entire_write_window_and_rejects_the_smaller_grant() {
        let layout = StorageQueueLayoutV1::BulkBuildVolume;
        let caps: [Capability; BULK_QUEUE_PAGES] =
            core::array::from_fn(|i| page_cap(0x900 + i as u32));
        let mut queue = VirtioQueue::new(MAX_QUEUE_DEPTH as u16, 0x900, layout).unwrap();
        let bytes =
            abi::storage::workspace_pages::WRITE_WINDOW_PAGES * abi::storage::workspace_pages::PAGE;
        assert!(queue.max_read_blocks() as usize * VIRTIO_BLK_SECTOR_SIZE >= bytes);
        assert!(
            queue
                .alloc_scratch(core::mem::size_of::<VirtioBlkReqHeader>(), 16)
                .is_some()
        );
        assert!(queue.alloc_scratch(bytes, VIRTIO_BLK_SECTOR_SIZE).is_some());
        assert!(queue.alloc_scratch(1, 1).is_some());
        assert!(validate_exact_vring_caps(layout, &caps[..STORAGE_BUILD_QUEUE_PAGES_V1]).is_err());
        assert!(validate_exact_vring_caps(StorageQueueLayoutV1::BuildVolume, &caps).is_err());
        let receipt = VringMappingReceiptV1 {
            base_uva: vring_base(),
            layout,
            page_caps: validate_exact_vring_caps(layout, &caps).unwrap(),
            active: true,
        };
        assert!(receipt.ensure_active_for(&caps).is_ok());
        let mut wrong = caps;
        wrong.last_mut().unwrap().mac ^= 1;
        assert!(receipt.ensure_active_for(&wrong).is_err());
    }

    #[test]
    fn package_queue_reads_a_store_window_in_four_transfers_within_the_declared_grant() {
        let layout = StorageQueueLayoutV1::PackageStore;
        let caps: [Capability; BULK_QUEUE_PAGES] =
            core::array::from_fn(|i| page_cap(0x900 + i as u32));
        assert!(validate_exact_vring_caps(layout, &caps).is_ok());
        assert!(validate_exact_vring_caps(layout, &caps[..caps.len() - 1]).is_err());
        assert!(validate_exact_vring_caps(StorageQueueLayoutV1::Standard, &caps).is_err());
        for depth in MAX_TEMP_DESC as u16..=MAX_QUEUE_DEPTH as u16 {
            let mut q = VirtioQueue::new(depth, 0x900, layout).unwrap();
            let sector = VIRTIO_BLK_SECTOR_SIZE;
            let bytes = q.max_read_blocks() as usize * sector;
            assert_eq!(abi::storage::store_pages::WINDOW_BYTES.div_ceil(bytes), 4);
            let end = q.desc_phys + (layout.pages() * 4096) as u64;
            assert_eq!(q.scratch_phys + q.scratch_len as u64, end);
            let header = q
                .alloc_scratch(core::mem::size_of::<VirtioBlkReqHeader>(), 16)
                .unwrap();
            let data = q.alloc_scratch(bytes, sector).unwrap();
            let status = q.alloc_scratch(1, 1).unwrap();
            assert!(data.phys >= header.phys + header.len as u64);
            assert_eq!(status.phys, data.phys + bytes as u64);
            assert!(status.phys < end && end - status.phys <= sector as u64);
        }
    }

    #[test]
    fn build_queue_fits_one_window_and_binds_its_last_page() {
        let layout = StorageQueueLayoutV1::BuildVolume;
        let caps: [Capability; STORAGE_BUILD_QUEUE_PAGES_V1] =
            core::array::from_fn(|i| page_cap(0x800 + i as u32));
        let receipt = VringMappingReceiptV1 {
            base_uva: vring_base(),
            layout,
            page_caps: validate_exact_vring_caps(layout, &caps).unwrap(),
            active: true,
        };
        assert!(receipt.ensure_active_for(&caps).is_ok());
        assert!(receipt.ensure_active_for(&caps[..VRING_PAGES]).is_err());
        assert!(validate_exact_vring_caps(StorageQueueLayoutV1::Standard, &caps).is_err());
        let mut changed = caps;
        changed.last_mut().unwrap().mac ^= 1;
        assert!(receipt.ensure_active_for(&changed).is_err());
        let mut q = VirtioQueue::new(MAX_QUEUE_DEPTH as u16, 0x800, layout).unwrap();
        let window =
            abi::storage::workspace_pages::PAGE * abi::storage::workspace_pages::READ_WINDOW_PAGES;
        assert!(q.max_read_blocks() as usize * VIRTIO_BLK_SECTOR_SIZE >= window);
        assert!(
            q.alloc_scratch(core::mem::size_of::<VirtioBlkReqHeader>(), 16)
                .is_some()
        );
        assert!(q.alloc_scratch(window, VIRTIO_BLK_SECTOR_SIZE).is_some());
        assert!(q.alloc_scratch(1, 1).is_some());
        let legacy = VirtioQueue::new(
            MAX_QUEUE_DEPTH as u16,
            0x800,
            StorageQueueLayoutV1::Standard,
        )
        .unwrap();
        // The standard four pages hold a short ring and 29 sectors of scratch.
        assert_eq!(legacy.max_read_blocks(), 29);
    }

    #[test]
    fn standard_queue_fits_the_reported_transfer_and_one_status_byte_at_every_depth() {
        let layout = StorageQueueLayoutV1::Standard;
        assert_eq!(MAX_QUEUE_DEPTH, 32);
        assert!(VirtioQueue::new(33, 0x800, layout).is_err());
        for depth in MAX_TEMP_DESC as u16..=MAX_QUEUE_DEPTH as u16 {
            let mut q = VirtioQueue::new(depth, 0x800, layout).unwrap();
            let used_end = q.used_phys
                + VRING_USED_HEADER
                + VRING_USED_ENTRY_SIZE * u64::from(depth)
                + VRING_USED_EVENT;
            assert_eq!(q.scratch_phys, used_end.next_multiple_of(64));
            assert_eq!(q.scratch_phys + q.scratch_len as u64, q.desc_phys + 16384);
            let blocks = q.max_read_blocks() as usize;
            assert!(blocks >= 29);
            let sector = VIRTIO_BLK_SECTOR_SIZE;
            let header = q
                .alloc_scratch(core::mem::size_of::<VirtioBlkReqHeader>(), 16)
                .unwrap();
            let data = q.alloc_scratch(blocks * sector, sector).unwrap();
            let status = q.alloc_scratch(1, 1).unwrap();
            assert_eq!(header.phys, q.scratch_phys);
            assert_eq!(header.len, 16);
            assert!(data.phys >= header.phys + 16);
            assert_eq!(data.phys % sector as u64, 0);
            assert_eq!(data.uva % sector, 0);
            assert_eq!(data.uva - q.desc_uva, (data.phys - q.desc_phys) as usize);
            assert_eq!(status.phys, data.phys + data.len as u64);
            assert!(status.phys < q.desc_phys + 16384);
            if depth == 16 || depth == 32 {
                assert_eq!(blocks, 29);
                assert_eq!(
                    header.phys - q.desc_phys,
                    if depth == 16 { 512 } else { 960 }
                );
                assert_eq!(data.phys - q.desc_phys, 1024);
                assert_eq!(status.phys - q.desc_phys, 15872);
            }
            q.reset_scratch();
            assert_eq!(q.alloc_scratch(16, 16).unwrap().phys, header.phys);
            // One more sector either exceeds the grant or leaves no status byte.
            if q.alloc_scratch((blocks + 1) * sector, sector).is_some() {
                assert!(q.alloc_scratch(1, 1).is_none());
            }
        }
    }

    #[test]
    fn capacity_includes_the_last_status_byte() {
        let mut q = VirtioQueue::new(32, 0x800, StorageQueueLayoutV1::Standard).unwrap();
        q.scratch_len = 64 + 512;
        assert_eq!(q.max_read_blocks(), 0);
        q.scratch_len += 1;
        assert_eq!(q.max_read_blocks(), 1);
        q.alloc_scratch(16, 16).unwrap();
        q.alloc_scratch(512, 512).unwrap();
        q.alloc_scratch(1, 1).unwrap();
        assert_eq!(q.scratch_offset, q.scratch_len);
        assert!(q.alloc_scratch(1, 1).is_none());
    }

    #[test]
    fn scratch_rejects_unaligned_dma_and_overflow_without_consuming_the_cursor() {
        let mut q = VirtioQueue::new(32, 0x800, StorageQueueLayoutV1::Standard).unwrap();
        q.alloc_scratch(16, 16).unwrap();
        assert!(q.alloc_scratch(0, 1).is_none());
        assert!(q.alloc_scratch(1, 3).is_none());
        assert!(q.alloc_scratch(usize::MAX, 512).is_none());
        q.scratch_phys += 16;
        assert_eq!(q.max_read_blocks(), 0);
        assert!(q.alloc_scratch(512, 512).is_none());
        q.scratch_phys -= 16;
        q.scratch_uva = usize::MAX - 16;
        assert!(q.alloc_scratch(512, 512).is_none());
        assert_eq!(q.scratch_offset, 16);
    }

    #[test]
    fn deeper_queue_doubles_complete_chains_without_descriptor_reuse() {
        for (depth, chains) in [(16u16, 5u16), (32, 10)] {
            let mut state = QueueState::new(depth);
            for chain in 0..chains {
                assert_eq!(state.requires_reincarnation(3), Ok(false));
                state.begin_request();
                let plan = state.plan_descriptor_chain(3).unwrap();
                let head = chain * 3;
                let receipts = [head, head + 1, head + 2].map(descriptor_receipt);
                plan.commit(&mut state, &receipts).unwrap();
                state.complete_request();
            }
            assert_eq!(state.requires_reincarnation(3), Ok(true));
            state.begin_request();
            assert!(state.plan_descriptor_chain(3).is_err());
        }
    }

    #[test]
    fn exact_used_receipt_rejects_gap_duplicate_wrong_id_and_wrong_len() {
        let elem = VirtqUsedElem { id: 7, len: 513 };
        assert_eq!(validate_exact_used_receipt_v1(9, 9, elem, 7, 513), Ok(None));
        assert_eq!(
            validate_exact_used_receipt_v1(9, 11, elem, 7, 513),
            Err(UsedReceiptViolationV1::Generation {
                expected: 10,
                observed: 11,
            })
        );
        assert_eq!(
            validate_exact_used_receipt_v1(9, 8, elem, 7, 513),
            Err(UsedReceiptViolationV1::Generation {
                expected: 10,
                observed: 8,
            })
        );
        assert_eq!(
            validate_exact_used_receipt_v1(
                9,
                10,
                VirtqUsedElem {
                    id: 0x1_0007,
                    len: 513,
                },
                7,
                513,
            ),
            Err(UsedReceiptViolationV1::DescriptorId {
                expected: 7,
                observed: 0x1_0007,
            })
        );
        assert_eq!(
            validate_exact_used_receipt_v1(9, 10, VirtqUsedElem { id: 7, len: 1 }, 7, 513),
            Err(UsedReceiptViolationV1::WrittenLength {
                expected: 513,
                observed: 1,
            })
        );
        assert_eq!(
            validate_exact_used_receipt_v1(9, 10, elem, 7, 513),
            Ok(Some(elem))
        );
        assert_eq!(
            validate_stable_observed_generation_v1(9, 10, 11),
            Err(UsedReceiptViolationV1::Generation {
                expected: 10,
                observed: 11,
            })
        );
        assert_eq!(
            validate_stable_used_element_v1(elem, VirtqUsedElem { id: 7, len: 1 }),
            Err(UsedReceiptViolationV1::UsedElementMutation {
                first_id: 7,
                first_len: 513,
                second_id: 7,
                second_len: 1,
            })
        );
    }

    #[test]
    fn descriptor_head_is_one_shot_within_an_incarnation() {
        let mut state = QueueState::new(8);
        state.begin_request();
        let first = state
            .plan_descriptor_chain(3)
            .expect("first descriptor plan");
        assert_eq!(first.index_at(0), Some(0));
        assert_eq!(first.index_at(1), Some(1));
        assert_eq!(first.index_at(2), Some(2));
        first
            .commit(
                &mut state,
                &[
                    descriptor_receipt(0),
                    descriptor_receipt(1),
                    descriptor_receipt(2),
                ],
            )
            .expect("first descriptor commit");
        state.complete_request();
        state.begin_request();
        let second = state
            .plan_descriptor_chain(3)
            .expect("second descriptor plan");
        assert_eq!(second.index_at(0), Some(3));
        assert_eq!(second.index_at(1), Some(4));
        assert_eq!(second.index_at(2), Some(5));
        second
            .commit(
                &mut state,
                &[
                    descriptor_receipt(3),
                    descriptor_receipt(4),
                    descriptor_receipt(5),
                ],
            )
            .expect("second descriptor commit");
        state.complete_request();
        assert_eq!(state.requires_reincarnation(3), Ok(true));
        assert_eq!(state.requires_reincarnation(2), Ok(false));
    }

    #[test]
    fn prepared_reincarnation_is_nonwrapping_and_resets_driver_cursors() {
        let mut descs = [VirtqDesc::default(); 4];
        let mut avail = [0u16; 10];
        let mut used = [0u16; 10];
        let mut owner = test_owner(&mut descs, &mut avail, &mut used, 4, 7);
        store_shared_word(&mut avail, 1, 1);
        store_shared_word(&mut used, 1, 1);
        {
            let queue = owner.queue.as_mut().expect("queue");
            queue.avail_idx = 1;
            queue.last_used_idx = 1;
        }
        {
            let state = owner.state.as_mut().expect("state");
            state.next_descriptor = 2;
            state.next_head = 2;
            state.next_avail = 1;
            state.last_used = 1;
        }

        let idle = owner
            .issue_exact_idle_receipt()
            .expect("idle owner receipt");
        let prepared = owner
            .prepare_reincarnation_from_receipt(&idle)
            .expect("owner-bound incarnation");
        prepared.commit(owner.state_mut().expect("state"));
        let state = owner.state().expect("state");
        assert_eq!(state.incarnation(), 2);
        assert_eq!(state.next_avail, 0);
        assert_eq!(state.last_used, 0);
        assert_eq!(state.next_descriptor, 0);
    }

    #[test]
    fn reincarnation_rejects_inflight_or_unconsumed_publication() {
        let mut descs = [VirtqDesc::default(); 8];
        let mut avail = [0u16; 10];
        let mut used = [0u16; 10];
        let mut owner = test_owner(&mut descs, &mut avail, &mut used, 8, 8);
        owner.state.as_mut().expect("state").descriptors_allocated = 1;
        let idle = owner
            .issue_exact_idle_receipt()
            .expect("cursor-idle receipt");
        assert!(matches!(
            owner.prepare_reincarnation_from_receipt(&idle),
            Err(QueueOwnerViolationV1::IdleCursor(
                UsedReceiptViolationV1::IncarnationState {
                    descriptors_allocated: 1,
                    ..
                }
            ))
        ));

        owner.state.as_mut().expect("state").descriptors_allocated = 0;
        owner.state.as_mut().expect("state").next_avail = 1;
        assert!(matches!(
            owner.issue_exact_idle_receipt(),
            Err(QueueOwnerViolationV1::IdleCursor(
                UsedReceiptViolationV1::IdleAvailCursor {
                    shared: 0,
                    queue: 0,
                    state: 1,
                }
            ))
        ));
    }

    #[test]
    fn avail_publication_uses_local_generation_and_rejects_shared_tamper() {
        let mut avail_words = [0u16; 10];
        let mut queue = VirtioQueue {
            len: 8,
            desc_uva: 0,
            avail_uva: avail_words.as_mut_ptr() as usize,
            used_uva: 0,
            desc_phys: 0,
            avail_phys: 0,
            used_phys: 0,
            scratch_uva: 0,
            scratch_phys: 0,
            scratch_len: 0,
            avail_idx: 0,
            last_used_idx: 0,
            scratch_offset: 0,
            base_pfn: 0,
        };
        let mut state = QueueState::new(8);

        let written = queue.write_avail_slot(5, &state).expect("slot write");
        assert_eq!(u16::from_le(avail_words[1]), 0);
        assert_eq!(u16::from_le(avail_words[2]), 5);
        let slot = queue
            .validate_avail_slot_after_cache(written)
            .expect("slot readback");
        let published = queue.publish_avail_index_indeterminate(&mut state, slot);
        queue
            .validate_avail_index_after_cache(&state, published)
            .expect("index readback");
        assert_eq!(u16::from_le(avail_words[1]), 1);
        assert_eq!(u16::from_le(avail_words[2]), 5);
        assert_eq!(queue.avail_idx, 1);
        assert_eq!(state.next_avail, 1);

        avail_words[1] = 4u16.to_le();
        assert_eq!(
            queue.write_avail_slot(6, &state),
            Err(UsedReceiptViolationV1::AvailGeneration {
                expected: 1,
                observed: 4,
            })
        );
        assert_eq!(queue.avail_idx, 1);
        assert_eq!(state.next_avail, 1);
        assert_eq!(u16::from_le(avail_words[3]), 0);

        store_shared_word(&mut avail_words, 1, 1);
        state.next_avail = 2;
        assert_eq!(
            queue.write_avail_slot(7, &state),
            Err(UsedReceiptViolationV1::AvailGeneration {
                expected: 1,
                observed: 2,
            })
        );
    }

    #[test]
    fn exact_idle_receipt_rejects_shared_avail_tamper_before_ring_clear() {
        let mut descs = [VirtqDesc::default(); 8];
        let mut avail_words = [0u16; 10];
        let mut used_words = [0u16; 10];
        let mut owner = test_owner(&mut descs, &mut avail_words, &mut used_words, 8, 9);
        store_shared_word(&mut avail_words, 1, 2);
        store_shared_word(&mut used_words, 1, 1);
        owner.queue.as_mut().expect("queue").avail_idx = 1;
        owner.queue.as_mut().expect("queue").last_used_idx = 1;
        owner.state.as_mut().expect("state").next_avail = 1;
        owner.state.as_mut().expect("state").last_used = 1;

        assert_eq!(
            owner.issue_exact_idle_receipt(),
            Err(QueueOwnerViolationV1::IdleCursor(
                UsedReceiptViolationV1::IdleAvailCursor {
                    shared: 2,
                    queue: 1,
                    state: 1,
                }
            ))
        );
        let (_, descriptor_len, _, _) = VirtioQueue::unpack_desc(&descs[0]);
        assert_eq!(descriptor_len, 0);
    }

    #[test]
    fn exact_idle_receipt_rejects_in_flight_without_mutation() {
        let mut descs = [VirtqDesc::default(); 8];
        let mut avail = [0u16; 10];
        let mut used = [0u16; 10];
        let mut owner = test_owner(&mut descs, &mut avail, &mut used, 8, 10);
        owner.in_flight = true;
        let before = owner_progress(&owner);
        assert_eq!(
            owner.issue_exact_idle_receipt(),
            Err(QueueOwnerViolationV1::InFlight)
        );
        assert_eq!(owner_progress(&owner), before);
    }

    #[test]
    fn exact_idle_receipt_rejects_each_six_cursor_mismatch_without_mutation() {
        for mismatch in 0..6 {
            let mut descs = [VirtqDesc::default(); 8];
            let mut avail = [0u16; 10];
            let mut used = [0u16; 10];
            let mut owner = test_owner(&mut descs, &mut avail, &mut used, 8, 20 + mismatch);
            let expected = match mismatch {
                0 => {
                    store_shared_word(&mut avail, 1, 1);
                    UsedReceiptViolationV1::IdleAvailCursor {
                        shared: 1,
                        queue: 0,
                        state: 0,
                    }
                }
                1 => {
                    owner.queue.as_mut().expect("queue").avail_idx = 1;
                    UsedReceiptViolationV1::IdleAvailCursor {
                        shared: 0,
                        queue: 1,
                        state: 0,
                    }
                }
                2 => {
                    owner.state.as_mut().expect("state").next_avail = 1;
                    UsedReceiptViolationV1::IdleAvailCursor {
                        shared: 0,
                        queue: 0,
                        state: 1,
                    }
                }
                3 => {
                    store_shared_word(&mut used, 1, 1);
                    UsedReceiptViolationV1::IdleUsedCursor {
                        shared: 1,
                        queue: 0,
                        state: 0,
                    }
                }
                4 => {
                    owner.queue.as_mut().expect("queue").last_used_idx = 1;
                    UsedReceiptViolationV1::IdleUsedCursor {
                        shared: 0,
                        queue: 1,
                        state: 0,
                    }
                }
                5 => {
                    owner.state.as_mut().expect("state").last_used = 1;
                    UsedReceiptViolationV1::IdleUsedCursor {
                        shared: 0,
                        queue: 0,
                        state: 1,
                    }
                }
                _ => unreachable!(),
            };
            let before = owner_progress(&owner);
            assert_eq!(
                owner.issue_exact_idle_receipt(),
                Err(QueueOwnerViolationV1::IdleCursor(expected))
            );
            assert_eq!(owner_progress(&owner), before, "mismatch case {mismatch}");
        }
    }

    #[test]
    fn stale_incarnation_receipt_cannot_start_reincarnation() {
        let mut descs = [VirtqDesc::default(); 8];
        let mut avail = [0u16; 10];
        let mut used = [0u16; 10];
        let mut owner = test_owner(&mut descs, &mut avail, &mut used, 8, 31);
        let stale = owner.issue_exact_idle_receipt().expect("initial receipt");
        owner.state.as_mut().expect("state").incarnation = 2;
        let before = owner_progress(&owner);
        assert!(matches!(
            owner.prepare_reincarnation_from_receipt(&stale),
            Err(QueueOwnerViolationV1::StaleIdleReceipt)
        ));
        assert_eq!(owner_progress(&owner), before);
    }

    #[test]
    fn idle_receipt_rejects_foreign_dma_or_mutated_queue_identity() {
        let mut descs = [VirtqDesc::default(); 8];
        let mut avail = [0u16; 10];
        let mut used = [0u16; 10];
        let queue = VirtioQueue::for_test_with_backing(
            8,
            descs.as_mut_ptr() as usize,
            avail.as_mut_ptr() as usize,
            used.as_mut_ptr() as usize,
        );
        assert!(matches!(
            StorageDeviceQueueOwnerV1::new(
                queue,
                QueueState::new(8),
                StorageQueueDmaOwnerIdentityV1::for_test(40, 1),
            ),
            Err((_queue, _state, QueueOwnerViolationV1::DmaIdentity))
        ));

        let mut owner = test_owner(&mut descs, &mut avail, &mut used, 8, 41);
        owner.queue.as_mut().expect("queue").desc_phys = 1;
        let before = owner_progress(&owner);
        assert_eq!(
            owner.issue_exact_idle_receipt(),
            Err(QueueOwnerViolationV1::QueueIdentity)
        );
        assert_eq!(owner_progress(&owner), before);
    }

    #[test]
    fn foreign_prepared_incarnation_is_rejected_by_owner_identity() {
        let mut descs_a = [VirtqDesc::default(); 8];
        let mut avail_a = [0u16; 10];
        let mut used_a = [0u16; 10];
        let owner_a = test_owner(&mut descs_a, &mut avail_a, &mut used_a, 8, 32);
        let idle_a = owner_a.issue_exact_idle_receipt().expect("owner A receipt");
        let prepared_a = owner_a
            .prepare_reincarnation_from_receipt(&idle_a)
            .expect("owner A prepared incarnation");

        let mut descs_b = [VirtqDesc::default(); 8];
        let mut avail_b = [0u16; 10];
        let mut used_b = [0u16; 10];
        let owner_b = test_owner(&mut descs_b, &mut avail_b, &mut used_b, 8, 33);
        assert!(!owner_b.validates_prepared_for_owner(&prepared_a));
    }

    #[test]
    fn descriptor_cache_batch_only_yields_contained_nonempty_receipts() {
        let batch = StorageCacheMaintenanceReceiptV1::new(4096, 48, 7, 1, 1);
        for start in [4096, 4112, 4128] {
            let receipt = batch.for_subrange(start, 16).unwrap();
            assert_eq!((receipt.start, receipt.len, receipt.op), (start, 16, 7));
        }
        for (start, len) in [(4095, 16), (4129, 16), (4112, 0), (usize::MAX, 1)] {
            assert!(batch.for_subrange(start, len).is_none());
        }
        let invalid = StorageCacheMaintenanceReceiptV1::new(usize::MAX - 4, 8, 7, 0, 1);
        assert!(invalid.for_subrange(usize::MAX - 3, 2).is_none());
    }

    #[test]
    fn descriptor_cache_or_readback_tamper_precedes_avail_mutation() {
        const TEST_CACHE_OP: u32 = 0x55;
        let mut descs = [VirtqDesc::default(); 8];
        let mut avail = [0u16; 10];
        let mut used = [0u16; 10];
        let owner = test_owner(&mut descs, &mut avail, &mut used, 8, 34);
        let expected = VirtqDesc {
            addr: 0x1000,
            len: 512,
            flags: VIRTQ_DESC_F_NEXT,
            next: 1,
        };

        let candidate = owner
            .queue()
            .expect("queue")
            .write_descriptor_staged(0, expected)
            .expect("descriptor candidate");
        let (ptr, len) = owner.queue().expect("queue").descriptor_range(&candidate);
        let before_cache_reject = owner_progress(&owner);
        assert!(matches!(
            owner
                .queue()
                .expect("queue")
                .validate_descriptor_after_cache(
                    candidate,
                    StorageCacheMaintenanceReceiptV1::new(
                        ptr as usize + 1,
                        len,
                        TEST_CACHE_OP,
                        0,
                        1
                    ),
                    TEST_CACHE_OP,
                ),
            Err(UsedReceiptViolationV1::DescriptorCacheReceipt { index: 0, .. })
        ));
        assert_eq!(owner_progress(&owner), before_cache_reject);

        let candidate = owner
            .queue()
            .expect("queue")
            .write_descriptor_staged(0, expected)
            .expect("descriptor candidate");
        let (ptr, len) = owner.queue().expect("queue").descriptor_range(&candidate);
        owner
            .queue()
            .expect("queue")
            .write_descriptor_staged(
                0,
                VirtqDesc {
                    len: 513,
                    ..expected
                },
            )
            .expect("synthetic descriptor tamper");
        let before_readback_reject = owner_progress(&owner);
        assert!(matches!(
            owner
                .queue()
                .expect("queue")
                .validate_descriptor_after_cache(
                    candidate,
                    StorageCacheMaintenanceReceiptV1::new(ptr as usize, len, TEST_CACHE_OP, 0, 1),
                    TEST_CACHE_OP,
                ),
            Err(UsedReceiptViolationV1::DescriptorMutation { index: 0, .. })
        ));
        assert_eq!(owner_progress(&owner), before_readback_reject);
        assert_eq!(u16::from_le(avail[1]), 0);
        assert!(!owner.in_flight);
    }

    #[test]
    fn descriptor_allocator_commit_rejection_has_no_partial_state() {
        let mut state = QueueState::new(8);
        state.begin_request();
        let plan = state.plan_descriptor_chain(3).expect("descriptor plan");
        let before = (
            state.next_descriptor,
            state.descriptors_allocated,
            state.next_head,
            state.next_avail,
            state.last_used,
        );
        assert!(matches!(
            plan.commit(
                &mut state,
                &[
                    descriptor_receipt(0),
                    descriptor_receipt(7),
                    descriptor_receipt(2)
                ],
            ),
            Err(UsedReceiptViolationV1::DescriptorId { .. })
        ));
        assert_eq!(
            (
                state.next_descriptor,
                state.descriptors_allocated,
                state.next_head,
                state.next_avail,
                state.last_used,
            ),
            before
        );
    }

    #[test]
    fn avail_slot_readback_rejection_does_not_publish_index_or_in_flight() {
        let mut descs = [VirtqDesc::default(); 8];
        let mut avail = [0u16; 10];
        let mut used = [0u16; 10];
        let owner = test_owner(&mut descs, &mut avail, &mut used, 8, 42);
        let slot = owner
            .queue()
            .expect("queue")
            .write_avail_slot(3, owner.state().expect("state"))
            .expect("slot candidate");
        avail[2] = 7u16.to_le();
        let before = owner_progress(&owner);
        assert!(matches!(
            owner
                .queue()
                .expect("queue")
                .validate_avail_slot_after_cache(slot),
            Err(UsedReceiptViolationV1::AvailPublication {
                expected: 3,
                observed: 7,
            })
        ));
        assert_eq!(owner_progress(&owner), before);
        assert_eq!(u16::from_le(avail[1]), 0);
        assert!(!owner.in_flight);
    }

    #[test]
    fn quarantine_owner_transfers_actual_queue_and_state_once() {
        let mut descs = [VirtqDesc::default(); 8];
        let mut avail = [0u16; 10];
        let mut used = [0u16; 10];
        let mut owner = test_owner(&mut descs, &mut avail, &mut used, 8, 35);
        let moved_queue = owner.queue.take().expect("exact queue owner");
        let moved_state = owner.state.take().expect("exact state owner");
        assert_eq!(moved_queue.desc_phys, 0);
        assert_eq!(moved_state.incarnation(), 1);
        assert!(!owner.is_complete());
    }
}
