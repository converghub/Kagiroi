//! StorageOS server side of `storage.request_channel.v1`.
//!
//! OrchestratorOS allocates the channel as SharedData RAM and projects the
//! exact tokens through `BOOTREC_STORAGE_CAPS`. StorageOS owns the protocol:
//! it validates the projected range, maps it, initialises (or fail-closed
//! recovers) the header, binds the result into `StorageQueueAttachReceiptV1`,
//! and then serves requests in sequence order. Every request descriptor and
//! write payload is copied into StorageOS-owned memory before validation or
//! dispatch; the shared pages are never used as an execution input in place.

use crate::storage_core::completion::{CompletionReason, CompletionStatus};
use crate::storage_core::request::{FileOp, StorageRequest};
use abi::storage::StorageOpcode;
use abi::storage_channel::{
    STORAGE_CHANNEL_BLOCK_BYTES_V1, STORAGE_CHANNEL_FILE_NAME_MAX_V1, STORAGE_CHANNEL_MAGIC_V1,
    STORAGE_CHANNEL_MAX_BLOCKS_V1, STORAGE_CHANNEL_OP_FILE_LOAD_V1,
    STORAGE_CHANNEL_OP_FILE_SAVE_V1, STORAGE_CHANNEL_PAGE_BYTES_V1, STORAGE_CHANNEL_PAGES_V1,
    STORAGE_CHANNEL_SERVER_ATTACHED, STORAGE_CHANNEL_SERVER_DETACHED,
    STORAGE_CHANNEL_SERVER_QUARANTINED, STORAGE_CHANNEL_SERVER_UNATTACHED,
    STORAGE_CHANNEL_SLOT_COMPLETED, STORAGE_CHANNEL_SLOT_COUNT_V1,
    STORAGE_CHANNEL_SLOT_DATA_BYTES_V1, STORAGE_CHANNEL_SLOT_EMPTY,
    STORAGE_CHANNEL_SLOT_PROCESSING, STORAGE_CHANNEL_SLOT_SUBMITTED, STORAGE_CHANNEL_SLOT_WRITING,
    STORAGE_CHANNEL_VERSION_V1, StorageChannelHeaderV1, StorageChannelSlotV1,
    storage_channel_caps_valid_v1, storage_channel_slot_data_offset_v1,
    storage_channel_slot_for_seq_v1, storage_channel_slot_offset_v1,
};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicPtr, AtomicU32, AtomicU64, Ordering};
use libos_common::cap::Capability;
#[cfg(test)]
use libos_common::resid::ResId;
use sha2::{Digest, Sha256};

pub const STORAGE_QUEUE_ATTACH_RECEIPT_VERSION_V1: u16 = 1;
const ATTACH_RECEIPT_DOMAIN_V1: &[u8] = b"kagiroi.storage.queue_attach_receipt.v1\0";
#[cfg(test)]
pub const CHANNEL_BYTES: usize = STORAGE_CHANNEL_PAGES_V1 * STORAGE_CHANNEL_PAGE_BYTES_V1;

/// Typed reason the request channel stayed unattached (`NotMapped`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueAttachBlockReasonV1 {
    /// BootInfo carries no `BOOTREC_STORAGE_CAPS` range for this process.
    RangeAbsent,
    /// The range exists but is not the exact SharedData page set.
    RangeShapeInvalid,
    /// Mapping one projected page into this address space failed.
    MapFailed,
    /// The pages hold bytes that are neither zero nor a valid channel.
    HeaderInvalid,
}

impl QueueAttachBlockReasonV1 {
    pub const fn label(self) -> &'static str {
        match self {
            Self::RangeAbsent => "storage_queue_range_absent",
            Self::RangeShapeInvalid => "storage_queue_range_shape_invalid",
            Self::MapFailed => "storage_queue_map_failed",
            Self::HeaderInvalid => "storage_queue_header_invalid",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChannelPageIdentityV1 {
    pub res_id: u32,
    pub rights: u32,
}

/// StorageOS-local custody receipt for one attached channel generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StorageQueueAttachReceiptV1 {
    pub version: u16,
    pub page_count: u16,
    pub recovered_slots: u16,
    pub reattached: bool,
    pub generation: u64,
    pub base_uva: u64,
    pub pages: [ChannelPageIdentityV1; STORAGE_CHANNEL_PAGES_V1],
    pub digest: [u8; 32],
}

impl StorageQueueAttachReceiptV1 {
    fn seal(mut self) -> Self {
        self.digest = attach_receipt_digest(&self);
        self
    }

    pub fn verify(&self) -> bool {
        self.version == STORAGE_QUEUE_ATTACH_RECEIPT_VERSION_V1
            && self.page_count as usize == STORAGE_CHANNEL_PAGES_V1
            && self.generation != 0
            && self.digest == attach_receipt_digest(self)
    }
}

fn attach_receipt_digest(receipt: &StorageQueueAttachReceiptV1) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(ATTACH_RECEIPT_DOMAIN_V1);
    hasher.update(receipt.version.to_le_bytes());
    hasher.update(receipt.page_count.to_le_bytes());
    hasher.update(receipt.recovered_slots.to_le_bytes());
    hasher.update([receipt.reattached as u8]);
    hasher.update(receipt.generation.to_le_bytes());
    hasher.update(receipt.base_uva.to_le_bytes());
    for page in &receipt.pages {
        hasher.update(page.res_id.to_le_bytes());
        hasher.update(page.rights.to_le_bytes());
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&hasher.finalize());
    out
}

/// Exact rights of an Orchestrator SharedData allocation.
#[cfg(test)]
pub const fn shared_data_rights() -> u32 {
    abi::syscall::UnmappedRamModeV1::SharedData.rights()
}

/// Validate the projected range before any mapping effect.
pub fn validate_channel_caps(
    caps: &[Capability],
) -> Result<[ChannelPageIdentityV1; STORAGE_CHANNEL_PAGES_V1], QueueAttachBlockReasonV1> {
    if caps.is_empty() {
        return Err(QueueAttachBlockReasonV1::RangeAbsent);
    }
    if !storage_channel_caps_valid_v1(caps) {
        return Err(QueueAttachBlockReasonV1::RangeShapeInvalid);
    }
    let mut pages = [ChannelPageIdentityV1::default(); STORAGE_CHANNEL_PAGES_V1];
    for (index, cap) in caps.iter().enumerate() {
        pages[index] = ChannelPageIdentityV1 {
            res_id: cap.res_id,
            rights: cap.rights,
        };
    }
    Ok(pages)
}

/// One slot that a previous StorageOS incarnation accepted but did not
/// complete. It is completed fail-closed and never executed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecoveredSlot {
    pub slot: u16,
    pub seq: u64,
    pub namespace_id: u32,
    pub user_token: u64,
}

/// Mapped channel bytes. The caller guarantees the mapping outlives the view.
pub struct ChannelRegion {
    base: *mut u8,
}

// The region is owned by the single StorageOS service thread.
unsafe impl Send for ChannelRegion {}

impl ChannelRegion {
    /// # Safety
    /// `base` must be 8-byte aligned and valid for reads and writes of
    /// `CHANNEL_BYTES` for the lifetime of the region.
    pub unsafe fn from_raw(base: *mut u8) -> Self {
        Self { base }
    }

    fn header(&self) -> &StorageChannelHeaderV1 {
        unsafe { &*(self.base as *const StorageChannelHeaderV1) }
    }

    fn slot(&self, index: usize) -> Option<&StorageChannelSlotV1> {
        let offset = storage_channel_slot_offset_v1(index)?;
        Some(unsafe { &*(self.base.add(offset) as *const StorageChannelSlotV1) })
    }

    fn slot_data(&self, index: usize) -> Option<&[u8]> {
        let offset = storage_channel_slot_data_offset_v1(index)?;
        Some(unsafe {
            core::slice::from_raw_parts(self.base.add(offset), STORAGE_CHANNEL_SLOT_DATA_BYTES_V1)
        })
    }

    /// Copy as much of `data` as fits into the slot's data area. Returns the
    /// copied length.
    fn write_slot_data(&self, index: usize, data: &[u8]) -> Option<usize> {
        let offset = storage_channel_slot_data_offset_v1(index)?;
        let len = core::cmp::min(STORAGE_CHANNEL_SLOT_DATA_BYTES_V1, data.len());
        // SAFETY: `from_raw` makes the whole region valid for writes, and
        // `data` is this service's own memory, never the shared pages.
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), self.base.add(offset), len) };
        Some(len)
    }

    fn page0_is_zero(&self) -> bool {
        let page = unsafe { core::slice::from_raw_parts(self.base, STORAGE_CHANNEL_PAGE_BYTES_V1) };
        page.iter().all(|byte| *byte == 0)
    }

    fn write_completion(&self, index: usize, status: CompletionStatus, data: &[u8]) {
        let Some(slot) = self.slot(index) else {
            return;
        };
        let mut written = 0usize;
        if status == CompletionStatus::Ok && !data.is_empty() {
            written = self.write_slot_data(index, data).unwrap_or(0);
        }
        slot.payload_len.store(written as u32, Ordering::Relaxed);
        slot.completion_error
            .store(status.as_flag() as u32, Ordering::Relaxed);
        slot.completion_reason
            .store(status.reason_code() as u32, Ordering::Relaxed);
        slot.state
            .store(STORAGE_CHANNEL_SLOT_COMPLETED, Ordering::Release);
        self.header().completed.fetch_add(1, Ordering::AcqRel);
    }
}

/// What a stop needs to answer the client: the attached pages and the slot
/// being served. It lives outside the service state because the interrupted
/// code still borrows that, and it is read without allocating.
pub(crate) struct StopAnswer {
    base: AtomicPtr<u8>,
    generation: AtomicU64,
    slot: AtomicU32,
}

const NO_SLOT: u32 = u32::MAX;

pub(crate) static STOP_ANSWER: StopAnswer = StopAnswer::new();

impl StopAnswer {
    pub(crate) const fn new() -> Self {
        Self {
            base: AtomicPtr::new(core::ptr::null_mut()),
            generation: AtomicU64::new(0),
            slot: AtomicU32::new(NO_SLOT),
        }
    }

    pub(crate) fn attached(&self, channel: &AttachedChannel) {
        self.slot.store(NO_SLOT, Ordering::Relaxed);
        self.generation
            .store(channel.receipt.generation, Ordering::Relaxed);
        self.base.store(channel.region.base, Ordering::Release);
    }

    pub(crate) fn detached(&self) {
        self.base.store(core::ptr::null_mut(), Ordering::Release);
        self.slot.store(NO_SLOT, Ordering::Relaxed);
    }

    pub(crate) fn serving(&self, slot: u16) {
        self.slot.store(u32::from(slot), Ordering::Release);
    }

    pub(crate) fn served(&self) {
        self.slot.store(NO_SLOT, Ordering::Release);
    }

    /// Complete the request being served with a typed unknown outcome and
    /// close this channel generation, so that no client waits for a service
    /// that cannot answer any more. The device effect of the interrupted
    /// request is not known here. Returns whether a request was answered.
    pub(crate) fn answer_and_close(&self) -> bool {
        let base = self.base.swap(core::ptr::null_mut(), Ordering::AcqRel);
        if base.is_null() {
            return false;
        }
        // SAFETY: `attached` stored the base of a mapped channel, and
        // `detached` clears it before those pages are given up.
        let region = unsafe { ChannelRegion::from_raw(base) };
        let slot = self.slot.swap(NO_SLOT, Ordering::AcqRel);
        if region.header().generation.load(Ordering::Acquire)
            != self.generation.load(Ordering::Relaxed)
            || region.header().server_state.load(Ordering::Acquire)
                != STORAGE_CHANNEL_SERVER_ATTACHED
        {
            return false;
        }
        // A stop can interrupt the small interval between publishing the
        // result and clearing the slot in StopAnswer. Preserve that result.
        let pending = slot != NO_SLOT
            && region.slot(slot as usize).is_some_and(|s| {
                s.state.load(Ordering::Acquire) == STORAGE_CHANNEL_SLOT_PROCESSING
                    && s.generation.load(Ordering::Relaxed)
                        == self.generation.load(Ordering::Relaxed)
            });
        if pending {
            region.write_completion(
                slot as usize,
                CompletionStatus::typed(
                    libos_common::Error::IOError,
                    CompletionReason::RecoveryMissingPrecondition,
                ),
                &[],
            );
        }
        region
            .header()
            .server_state
            .store(STORAGE_CHANNEL_SERVER_DETACHED, Ordering::Release);
        pending
    }
}

/// Outcome of examining the next expected sequence.
#[derive(Debug)]
pub enum TakeOutcome {
    Idle,
    Request(StorageRequest),
    /// The request was completed with a typed error without dispatch.
    Rejected {
        seq: u64,
        status: CompletionStatus,
    },
    /// A sequence or generation violation invalidated this channel generation.
    Quarantined {
        seq: u64,
    },
}

// The channel uses payload_len first for the submitted request, then
// for the reply. Neither a partial publication nor a client update may
// change the descriptor that passed validation when the job was taken.
#[derive(Clone, Copy)]
struct Admission {
    seq: u64,
    opcode: u32,
    len: usize,
}

pub struct AttachedChannel {
    region: ChannelRegion,
    receipt: StorageQueueAttachReceiptV1,
    admitted: [Option<Admission>; STORAGE_CHANNEL_SLOT_COUNT_V1],
}

impl AttachedChannel {
    /// Initialise fresh (all-zero) pages or fail-closed recover a channel left
    /// by a previous StorageOS incarnation. Any other content is rejected.
    pub fn attach(
        region: ChannelRegion,
        pages: [ChannelPageIdentityV1; STORAGE_CHANNEL_PAGES_V1],
        base_uva: u64,
        primary_sectors: Option<u64>,
    ) -> Result<(Self, Vec<RecoveredSlot>), QueueAttachBlockReasonV1> {
        let header = region.header();
        let mut recovered = Vec::new();
        let (generation, next_seq, reattached) = if header.magic.load(Ordering::Acquire) == 0
            && region.page0_is_zero()
        {
            (1u64, 1u64, false)
        } else {
            let shape_ok = header.magic.load(Ordering::Acquire) == STORAGE_CHANNEL_MAGIC_V1
                && header.version.load(Ordering::Acquire) == STORAGE_CHANNEL_VERSION_V1
                && header.page_count.load(Ordering::Acquire) as usize == STORAGE_CHANNEL_PAGES_V1
                && header.slot_count.load(Ordering::Acquire) as usize
                    == STORAGE_CHANNEL_SLOT_COUNT_V1
                && header.slot_data_bytes.load(Ordering::Acquire) as usize
                    == STORAGE_CHANNEL_SLOT_DATA_BYTES_V1;
            let old_generation = header.generation.load(Ordering::Acquire);
            let old_next = header.next_seq.load(Ordering::Acquire);
            if !shape_ok || old_generation == 0 || old_next == 0 {
                return Err(QueueAttachBlockReasonV1::HeaderInvalid);
            }
            let generation = old_generation
                .checked_add(1)
                .ok_or(QueueAttachBlockReasonV1::HeaderInvalid)?;
            // A producer reserving after the scan must observe this close or
            // the new attachment. One that already validated can only publish
            // while its WRITING reservation still exists.
            header
                .server_state
                .store(STORAGE_CHANNEL_SERVER_UNATTACHED, Ordering::SeqCst);
            let mut next_seq = old_next;
            for index in 0..STORAGE_CHANNEL_SLOT_COUNT_V1 {
                let slot = region
                    .slot(index)
                    .ok_or(QueueAttachBlockReasonV1::HeaderInvalid)?;
                let state = match slot.state.compare_exchange(
                    STORAGE_CHANNEL_SLOT_WRITING,
                    STORAGE_CHANNEL_SLOT_EMPTY,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                ) {
                    Ok(_) => continue,
                    Err(state) => state,
                };
                if state == STORAGE_CHANNEL_SLOT_SUBMITTED
                    || state == STORAGE_CHANNEL_SLOT_PROCESSING
                {
                    let seq = slot.seq.load(Ordering::Acquire);
                    recovered.push(RecoveredSlot {
                        slot: index as u16,
                        seq,
                        namespace_id: slot.namespace_id.load(Ordering::Acquire),
                        user_token: slot.user_token.load(Ordering::Acquire),
                    });
                    if seq >= next_seq {
                        next_seq = seq.saturating_add(1);
                    }
                } else if state != STORAGE_CHANNEL_SLOT_EMPTY
                    && state != STORAGE_CHANNEL_SLOT_COMPLETED
                {
                    return Err(QueueAttachBlockReasonV1::HeaderInvalid);
                }
            }
            (generation, next_seq, true)
        };
        let receipt = StorageQueueAttachReceiptV1 {
            version: STORAGE_QUEUE_ATTACH_RECEIPT_VERSION_V1,
            page_count: STORAGE_CHANNEL_PAGES_V1 as u16,
            recovered_slots: recovered.len() as u16,
            reattached,
            generation,
            base_uva,
            pages,
            digest: [0; 32],
        }
        .seal();
        let channel = Self {
            region,
            receipt,
            admitted: [None; STORAGE_CHANNEL_SLOT_COUNT_V1],
        };
        for slot in &recovered {
            // Completed under the old generation; the client sees the typed
            // recovery reason and a generation change, never a success.
            channel.region.write_completion(
                slot.slot as usize,
                CompletionStatus::typed(
                    libos_common::Error::IOError,
                    CompletionReason::RecoveryMissingPrecondition,
                ),
                &[],
            );
        }
        let header = channel.region.header();
        header
            .magic
            .store(STORAGE_CHANNEL_MAGIC_V1, Ordering::Relaxed);
        header
            .version
            .store(STORAGE_CHANNEL_VERSION_V1, Ordering::Relaxed);
        header
            .page_count
            .store(STORAGE_CHANNEL_PAGES_V1 as u32, Ordering::Relaxed);
        header
            .slot_count
            .store(STORAGE_CHANNEL_SLOT_COUNT_V1 as u32, Ordering::Relaxed);
        header
            .slot_data_bytes
            .store(STORAGE_CHANNEL_SLOT_DATA_BYTES_V1 as u32, Ordering::Relaxed);
        header.next_seq.store(next_seq, Ordering::Relaxed);
        for (word, chunk) in header
            .attach_receipt_digest
            .iter()
            .zip(channel.receipt.digest.chunks_exact(8))
        {
            let mut bytes = [0u8; 8];
            bytes.copy_from_slice(chunk);
            word.store(u64::from_le_bytes(bytes), Ordering::Relaxed);
        }
        // A reader can still hold the preceding capacity_generation. If
        // it sees this size it must observe at least the close above when
        // rechecking the attachment before returning OutOfRange.
        header
            .primary_sectors
            .store(primary_sectors.unwrap_or(0), Ordering::Release);
        header
            .capacity_generation
            .store(generation, Ordering::Release);
        header.generation.store(generation, Ordering::Release);
        header
            .server_state
            .store(STORAGE_CHANNEL_SERVER_ATTACHED, Ordering::SeqCst);
        Ok((channel, recovered))
    }

    pub fn receipt(&self) -> &StorageQueueAttachReceiptV1 {
        &self.receipt
    }

    #[cfg(test)]
    pub fn server_state(&self) -> u32 {
        self.region.header().server_state.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub fn next_seq(&self) -> u64 {
        self.region.header().next_seq.load(Ordering::Acquire)
    }

    /// Mark the generation detached before this process stops serving it.
    pub fn detach(&self) {
        // Attach and revocation are serialized by the resource owner. A late
        // callback may retain the old mapping after the owner has moved on.
        if self.region.header().generation.load(Ordering::Acquire) != self.receipt.generation {
            return;
        }
        self.region
            .header()
            .server_state
            .store(STORAGE_CHANNEL_SERVER_DETACHED, Ordering::Release);
    }

    fn quarantine(&self) {
        self.region
            .header()
            .server_state
            .store(STORAGE_CHANNEL_SERVER_QUARANTINED, Ordering::Release);
    }

    /// Examine only the slot that must carry the next expected sequence.
    /// Requests execute strictly in sequence order; a wrong sequence or
    /// generation in that slot invalidates the channel generation.
    pub fn take_next(&mut self) -> TakeOutcome {
        let header = self.region.header();
        if header.server_state.load(Ordering::Acquire) != STORAGE_CHANNEL_SERVER_ATTACHED
            || header.generation.load(Ordering::Acquire) != self.receipt.generation
        {
            return TakeOutcome::Idle;
        }
        let expected = header.next_seq.load(Ordering::Acquire);
        let Some(next) = expected.checked_add(1) else {
            self.quarantine();
            return TakeOutcome::Quarantined { seq: expected };
        };
        let Some(index) = storage_channel_slot_for_seq_v1(expected) else {
            self.quarantine();
            return TakeOutcome::Quarantined { seq: expected };
        };
        let Some(slot) = self.region.slot(index) else {
            return TakeOutcome::Idle;
        };
        if slot.state.load(Ordering::Acquire) != STORAGE_CHANNEL_SLOT_SUBMITTED {
            return TakeOutcome::Idle;
        }
        // Snapshot the descriptor once; later client stores cannot change
        // what is validated and dispatched.
        let seq = slot.seq.load(Ordering::Acquire);
        let generation = slot.generation.load(Ordering::Acquire);
        let opcode_raw = slot.opcode.load(Ordering::Acquire);
        let namespace_id = slot.namespace_id.load(Ordering::Acquire);
        let block_count = slot.block_count.load(Ordering::Acquire);
        let lba = slot.lba.load(Ordering::Acquire);
        let user_token = slot.user_token.load(Ordering::Acquire);
        let payload_len = slot.payload_len.load(Ordering::Acquire) as usize;
        if seq != expected || generation != header.generation.load(Ordering::Acquire) {
            self.region.write_completion(
                index,
                CompletionStatus::typed(
                    libos_common::Error::InvalidArgument,
                    CompletionReason::ChannelSequenceViolation,
                ),
                &[],
            );
            self.quarantine();
            return TakeOutcome::Quarantined { seq };
        }
        slot.state
            .store(STORAGE_CHANNEL_SLOT_PROCESSING, Ordering::Release);
        header.next_seq.store(next, Ordering::Release);
        let shape = validate_request_shape(opcode_raw, block_count, payload_len);
        let (opcode, file) = match shape {
            Ok(shape) => shape,
            Err(status) => {
                self.region.write_completion(index, status, &[]);
                return TakeOutcome::Rejected { seq, status };
            }
        };
        let mut payload = Vec::new();
        if payload_len > 0 {
            let Some(data) = self.region.slot_data(index) else {
                return TakeOutcome::Idle;
            };
            if payload.try_reserve_exact(payload_len).is_err() {
                let status = CompletionStatus::typed(
                    libos_common::Error::IOError,
                    CompletionReason::IOError,
                );
                self.region.write_completion(index, status, &[]);
                return TakeOutcome::Rejected { seq, status };
            }
            payload.extend_from_slice(&data[..payload_len]);
        }
        self.admitted[index] = Some(Admission {
            seq,
            opcode: opcode_raw,
            len: payload_len,
        });
        TakeOutcome::Request(StorageRequest {
            slot: index as u16,
            seq_no: seq,
            opcode,
            namespace_id,
            lba,
            block_count,
            user_token,
            file,
            payload,
        })
    }

    fn processing(&self, request: &StorageRequest, reply_len: usize) -> bool {
        let index = request.slot as usize;
        let Some(slot) = self.region.slot(index) else {
            return false;
        };
        let Some(taken) = self.admitted[index] else {
            return false;
        };
        let len = slot.payload_len.load(Ordering::Acquire) as usize;
        self.region.header().server_state.load(Ordering::Acquire) == STORAGE_CHANNEL_SERVER_ATTACHED
            && self.region.header().generation.load(Ordering::Acquire) == self.receipt.generation
            && slot.state.load(Ordering::Acquire) == STORAGE_CHANNEL_SLOT_PROCESSING
            && slot.generation.load(Ordering::Relaxed) == self.receipt.generation
            && slot.seq.load(Ordering::Relaxed) == request.seq_no
            && slot.user_token.load(Ordering::Relaxed) == request.user_token
            && slot.namespace_id.load(Ordering::Relaxed) == request.namespace_id
            && slot.lba.load(Ordering::Relaxed) == request.lba
            && slot.block_count.load(Ordering::Relaxed) == request.block_count
            && taken.seq == request.seq_no
            && taken.opcode == slot.opcode.load(Ordering::Relaxed)
            && (len == taken.len || len == reply_len)
            && validate_request_shape(taken.opcode, request.block_count, taken.len)
                == Ok((request.opcode, request.file))
    }

    pub(crate) fn bound_peer(&self, request: &StorageRequest) -> Option<[u8; 32]> {
        (self.processing(
            request,
            abi::storage_channel::STORAGE_CHANNEL_FILE_SAVE_COMPLETION_BYTES_V1,
        ) && self.receipt.verify())
        .then_some(self.receipt.digest)
    }

    /// Publish the completion of a request returned by `take_next`.
    pub fn complete(
        &self,
        request: &StorageRequest,
        status: CompletionStatus,
        data: &[u8],
    ) -> bool {
        let size = if status == CompletionStatus::Ok {
            data.len().min(STORAGE_CHANNEL_SLOT_DATA_BYTES_V1)
        } else {
            0
        };
        if !self.processing(request, size) {
            return false;
        }
        self.region
            .write_completion(request.slot as usize, status, data);
        true
    }

    /// A re-entry after COMPLETED must not post again. A malformed
    /// descriptor in our still live attachment cannot be ignored either.
    pub(crate) fn quarantine_interrupted(&self, req: &StorageRequest) {
        let h = self.region.header();
        if h.generation.load(Ordering::Acquire) == self.receipt.generation
            && h.server_state.load(Ordering::Acquire) == STORAGE_CHANNEL_SERVER_ATTACHED
            && let Some(slot) = self.region.slot(req.slot as usize)
            && slot.state.load(Ordering::Acquire) == STORAGE_CHANNEL_SLOT_PROCESSING
            && self.admitted[req.slot as usize].is_some_and(|a| a.seq == req.seq_no)
        {
            self.quarantine();
        }
    }
}

fn validate_request_shape(
    opcode_raw: u32,
    block_count: u32,
    payload_len: usize,
) -> Result<(StorageOpcode, Option<FileOp>), CompletionStatus> {
    let invalid = CompletionStatus::typed(
        libos_common::Error::InvalidArgument,
        CompletionReason::ChannelRequestInvalid,
    );
    // Name length prefix plus at least one name byte.
    let file_min = 3usize;
    let file_name_max = 2 + STORAGE_CHANNEL_FILE_NAME_MAX_V1;
    if matches!(
        opcode_raw,
        abi::storage::build_volume::COPY | abi::storage::build_volume::VERIFY
    ) && !cfg!(feature = "self-host-build-volume")
    {
        return Err(invalid);
    }
    match opcode_raw {
        abi::storage_channel::STORAGE_CHANNEL_OP_READER_SELECTION_V1 => {
            return if cfg!(all(debug_assertions, feature = "reader-restart"))
                && block_count == 0
                && (file_min..=file_name_max).contains(&payload_len)
            {
                Ok((StorageOpcode::Write, Some(FileOp::ReaderSelection)))
            } else {
                Err(invalid)
            };
        }
        abi::storage_channel::STORAGE_CHANNEL_OP_READER_MODULE_V1 => {
            return if block_count == 0
                && ((file_min + 1)..=file_name_max + abi::storage::reader::MAX_MODULE_BYTES)
                    .contains(&payload_len)
            {
                Ok((StorageOpcode::Write, Some(FileOp::ReaderModule)))
            } else {
                Err(invalid)
            };
        }
        abi::storage_channel::STORAGE_CHANNEL_OP_READER_V1 => {
            return if block_count == 0 && (file_min..=file_name_max).contains(&payload_len) {
                Ok((StorageOpcode::Write, Some(FileOp::ReaderControl)))
            } else {
                Err(invalid)
            };
        }
        abi::storage::workspace_pages::ATTACH => {
            return if cfg!(feature = "self-host-workspace-mount")
                && block_count == 0
                && payload_len == 2 + b"workspace".len() + abi::linux_workspace::REGION_OFFER_BYTES
            {
                Ok((StorageOpcode::Write, Some(FileOp::WorkspaceAttach)))
            } else {
                Err(invalid)
            };
        }
        STORAGE_CHANNEL_OP_FILE_SAVE_V1
        | abi::storage::build_volume::COPY
        | abi::storage::owner_file::SAVE => {
            return if block_count == 0
                && (file_min..=STORAGE_CHANNEL_SLOT_DATA_BYTES_V1).contains(&payload_len)
            {
                Ok((
                    StorageOpcode::Write,
                    Some(match opcode_raw {
                        abi::storage::build_volume::COPY => FileOp::BuildCopy,
                        abi::storage::owner_file::SAVE => FileOp::OwnerSave,
                        _ => FileOp::Save,
                    }),
                ))
            } else {
                Err(invalid)
            };
        }
        STORAGE_CHANNEL_OP_FILE_LOAD_V1
        | abi::storage::build_volume::VERIFY
        | abi::storage::owner_file::LOAD => {
            return if block_count == 0 && (file_min..=file_name_max).contains(&payload_len) {
                Ok((
                    StorageOpcode::Read,
                    Some(match opcode_raw {
                        abi::storage::build_volume::VERIFY => FileOp::BuildVerify,
                        abi::storage::owner_file::LOAD => FileOp::OwnerLoad,
                        _ => FileOp::Load,
                    }),
                ))
            } else {
                Err(invalid)
            };
        }
        _ => {}
    }
    let opcode = StorageOpcode::from_raw(opcode_raw).ok_or(invalid)?;
    let block_bytes = (block_count as usize).saturating_mul(STORAGE_CHANNEL_BLOCK_BYTES_V1);
    let ok = match opcode {
        StorageOpcode::Write => {
            (1..=STORAGE_CHANNEL_MAX_BLOCKS_V1).contains(&block_count) && payload_len == block_bytes
        }
        StorageOpcode::Read => {
            (1..=STORAGE_CHANNEL_MAX_BLOCKS_V1).contains(&block_count) && payload_len == 0
        }
        StorageOpcode::Flush | StorageOpcode::Identify => block_count == 0 && payload_len == 0,
    };
    if ok { Ok((opcode, None)) } else { Err(invalid) }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use alloc::vec;

    pub(crate) struct TestChannel {
        words: Vec<u64>,
    }

    impl TestChannel {
        pub(crate) fn new() -> Self {
            Self {
                words: vec![0u64; CHANNEL_BYTES / 8],
            }
        }

        pub(crate) fn region(&mut self) -> ChannelRegion {
            unsafe { ChannelRegion::from_raw(self.words.as_mut_ptr().cast()) }
        }

        fn view(&mut self) -> ChannelRegion {
            self.region()
        }

        pub(crate) fn submit(
            &mut self,
            seq: u64,
            opcode: StorageOpcode,
            namespace_id: u32,
            lba: u64,
            block_count: u32,
            payload: &[u8],
        ) {
            self.submit_raw(seq, opcode as u32, namespace_id, lba, block_count, payload);
        }

        pub(crate) fn submit_raw(
            &mut self,
            seq: u64,
            opcode_raw: u32,
            namespace_id: u32,
            lba: u64,
            block_count: u32,
            payload: &[u8],
        ) {
            let region = self.view();
            let generation = region.header().generation.load(Ordering::Acquire);
            let index = storage_channel_slot_for_seq_v1(seq).unwrap();
            if !payload.is_empty() {
                assert_eq!(region.write_slot_data(index, payload), Some(payload.len()));
            }
            let slot = region.slot(index).unwrap();
            slot.seq.store(seq, Ordering::Relaxed);
            slot.generation.store(generation, Ordering::Relaxed);
            slot.opcode.store(opcode_raw, Ordering::Relaxed);
            slot.namespace_id.store(namespace_id, Ordering::Relaxed);
            slot.lba.store(lba, Ordering::Relaxed);
            slot.block_count.store(block_count, Ordering::Relaxed);
            slot.user_token.store(seq * 100, Ordering::Relaxed);
            slot.payload_len
                .store(payload.len() as u32, Ordering::Relaxed);
            slot.state
                .store(STORAGE_CHANNEL_SLOT_SUBMITTED, Ordering::Release);
        }

        pub(crate) fn completion(&mut self, seq: u64) -> (u32, u32, u32, Vec<u8>) {
            let region = self.view();
            let index = storage_channel_slot_for_seq_v1(seq).unwrap();
            let slot = region.slot(index).unwrap();
            let len = slot.payload_len.load(Ordering::Acquire) as usize;
            let data = region.slot_data(index).unwrap()[..len].to_vec();
            (
                slot.state.load(Ordering::Acquire),
                slot.completion_error.load(Ordering::Acquire),
                slot.completion_reason.load(Ordering::Acquire),
                data,
            )
        }

        pub(crate) fn consume(&mut self, seq: u64) {
            let region = self.view();
            let index = storage_channel_slot_for_seq_v1(seq).unwrap();
            region
                .slot(index)
                .unwrap()
                .state
                .store(STORAGE_CHANNEL_SLOT_EMPTY, Ordering::Release);
        }

        pub(crate) fn bytes_mut(&mut self) -> &mut [u8] {
            unsafe {
                core::slice::from_raw_parts_mut(self.words.as_mut_ptr().cast(), CHANNEL_BYTES)
            }
        }
    }

    pub(crate) fn caps() -> Vec<Capability> {
        (0..STORAGE_CHANNEL_PAGES_V1 as u32)
            .map(|index| Capability {
                res_id: ResId::make(0, 0x900 + index).0,
                rights: shared_data_rights(),
                mac: 0x77 + index as u64,
            })
            .collect()
    }

    pub(crate) fn attach(channel: &mut TestChannel) -> (AttachedChannel, Vec<RecoveredSlot>) {
        let pages = validate_channel_caps(&caps()).unwrap();
        AttachedChannel::attach(channel.region(), pages, 0x3_2400_0000, None).unwrap()
    }

    #[test]
    fn missing_or_misshaped_range_stays_unattached_with_typed_reason() {
        assert_eq!(
            validate_channel_caps(&[]),
            Err(QueueAttachBlockReasonV1::RangeAbsent)
        );
        let mut short = caps();
        short.pop();
        assert_eq!(
            validate_channel_caps(&short),
            Err(QueueAttachBlockReasonV1::RangeShapeInvalid)
        );
        let mut wrong_rights = caps();
        wrong_rights[2].rights |= 1 << 3;
        assert_eq!(
            validate_channel_caps(&wrong_rights),
            Err(QueueAttachBlockReasonV1::RangeShapeInvalid)
        );
        let mut duplicate = caps();
        duplicate[4].res_id = duplicate[0].res_id;
        assert_eq!(
            validate_channel_caps(&duplicate),
            Err(QueueAttachBlockReasonV1::RangeShapeInvalid)
        );
        let mut non_ram = caps();
        non_ram[1].res_id = ResId::make(2, 0x10).0;
        assert_eq!(
            validate_channel_caps(&non_ram),
            Err(QueueAttachBlockReasonV1::RangeShapeInvalid)
        );
    }

    #[test]
    fn reattaching_without_a_disk_size_clears_the_previous_hint() {
        let mut channel = TestChannel::new();
        let pages = validate_channel_caps(&caps()).unwrap();
        let (first, _) =
            AttachedChannel::attach(channel.region(), pages, 0x3_2400_0000, Some(128)).unwrap();
        let region = channel.region();
        assert_eq!(
            region.header().capacity_generation.load(Ordering::Acquire),
            first.receipt().generation
        );
        assert_eq!(region.header().primary_sectors.load(Ordering::Acquire), 128);
        first.detach();
        let (next, _) = attach(&mut channel);
        let region = channel.region();
        assert_eq!(next.receipt().generation, 2);
        assert_eq!(
            region.header().capacity_generation.load(Ordering::Acquire),
            2
        );
        assert_eq!(region.header().primary_sectors.load(Ordering::Acquire), 0);
    }

    #[test]
    fn fresh_pages_attach_with_a_sealed_receipt_bound_into_the_header() {
        let mut channel = TestChannel::new();
        let (attached, recovered) = attach(&mut channel);
        assert!(recovered.is_empty());
        let receipt = *attached.receipt();
        assert!(receipt.verify());
        assert_eq!(receipt.generation, 1);
        assert!(!receipt.reattached);
        assert_eq!(attached.server_state(), STORAGE_CHANNEL_SERVER_ATTACHED);
        assert_eq!(attached.next_seq(), 1);
        let header = channel.region();
        let mut digest = [0u8; 32];
        for (index, word) in header.header().attach_receipt_digest.iter().enumerate() {
            digest[index * 8..index * 8 + 8]
                .copy_from_slice(&word.load(Ordering::Acquire).to_le_bytes());
        }
        assert_eq!(digest, receipt.digest);
        let mut tampered = receipt;
        tampered.base_uva += 0x1000;
        assert!(!tampered.verify());
    }

    #[test]
    fn foreign_bytes_are_rejected_without_repair() {
        let mut channel = TestChannel::new();
        channel.bytes_mut()[17] = 0x5a;
        let pages = validate_channel_caps(&caps()).unwrap();
        let result = AttachedChannel::attach(channel.region(), pages, 0x1000, None);
        assert!(matches!(
            result,
            Err(QueueAttachBlockReasonV1::HeaderInvalid)
        ));
        assert_eq!(channel.bytes_mut()[17], 0x5a);
    }

    #[test]
    fn requests_are_copied_and_served_strictly_in_sequence_order() {
        let mut channel = TestChannel::new();
        let (mut attached, _) = attach(&mut channel);
        assert!(matches!(attached.take_next(), TakeOutcome::Idle));
        let payload = vec![0xa5u8; 512];
        channel.submit(1, StorageOpcode::Write, 0, 9, 1, &payload);
        let TakeOutcome::Request(request) = attached.take_next() else {
            panic!("expected request");
        };
        assert_eq!(request.seq_no, 1);
        assert_eq!(request.payload, payload);
        // The bounce copy is independent of later client stores.
        channel.bytes_mut()[STORAGE_CHANNEL_PAGE_BYTES_V1] = 0;
        assert_eq!(request.payload[0], 0xa5);
        attached.complete(&request, CompletionStatus::Ok, &[]);
        let (state, error, reason, _) = channel.completion(1);
        assert_eq!(
            (state, error, reason),
            (STORAGE_CHANNEL_SLOT_COMPLETED, 0, 0)
        );
        channel.consume(1);
        channel.submit(2, StorageOpcode::Read, 0, 9, 1, &[]);
        let TakeOutcome::Request(read) = attached.take_next() else {
            panic!("expected read");
        };
        attached.complete(&read, CompletionStatus::Ok, &payload);
        let (_, _, _, data) = channel.completion(2);
        assert_eq!(data, payload);
        assert_eq!(attached.next_seq(), 3);
    }

    #[test]
    fn sequence_or_generation_violation_quarantines_the_generation() {
        let mut channel = TestChannel::new();
        let (mut attached, _) = attach(&mut channel);
        // Sequence 5 maps to slot 0, but the server expects 1 there.
        channel.submit(5, StorageOpcode::Flush, 0, 0, 0, &[]);
        let index = storage_channel_slot_for_seq_v1(5).unwrap();
        assert_eq!(index, storage_channel_slot_for_seq_v1(1).unwrap());
        assert!(matches!(
            attached.take_next(),
            TakeOutcome::Quarantined { seq: 5 }
        ));
        assert_eq!(attached.server_state(), STORAGE_CHANNEL_SERVER_QUARANTINED);
        let (state, error, reason, _) = channel.completion(5);
        assert_eq!(state, STORAGE_CHANNEL_SLOT_COMPLETED);
        assert_ne!(error, 0);
        assert_eq!(
            reason,
            CompletionReason::ChannelSequenceViolation.code() as u32
        );
        // Nothing further executes in a quarantined generation.
        channel.consume(5);
        channel.submit(1, StorageOpcode::Flush, 0, 0, 0, &[]);
        assert!(matches!(attached.take_next(), TakeOutcome::Idle));
    }

    pub(crate) fn file_payload(name: &[u8], content: &[u8]) -> Vec<u8> {
        let mut payload = Vec::new();
        payload.extend_from_slice(&(name.len() as u16).to_le_bytes());
        payload.extend_from_slice(name);
        payload.extend_from_slice(content);
        payload
    }

    #[test]
    fn reader_control_cannot_be_confused_with_file_or_block_io() {
        let keep = abi::storage_channel::STORAGE_CHANNEL_OP_READER_SELECTION_V1;
        assert_eq!(
            validate_request_shape(keep, 0, 28).ok(),
            cfg!(all(debug_assertions, feature = "reader-restart"))
                .then_some((StorageOpcode::Write, Some(FileOp::ReaderSelection)))
        );
        for (blocks, len) in [(1, 28), (0, 2), (0, 67)] {
            assert!(validate_request_shape(keep, blocks, len).is_err());
        }
        let op = abi::storage_channel::STORAGE_CHANNEL_OP_READER_MODULE_V1;
        assert_eq!(
            validate_request_shape(op, 0, 48).unwrap(),
            (StorageOpcode::Write, Some(FileOp::ReaderModule))
        );
        for (blocks, len) in [
            (1, 43),
            (0, 3),
            (
                0,
                2 + STORAGE_CHANNEL_FILE_NAME_MAX_V1 + abi::storage::reader::MAX_MODULE_BYTES + 1,
            ),
        ] {
            assert!(validate_request_shape(op, blocks, len).is_err());
        }
        let op = abi::storage_channel::STORAGE_CHANNEL_OP_READER_V1;
        assert_eq!(
            validate_request_shape(op, 0, 8).unwrap(),
            (StorageOpcode::Write, Some(FileOp::ReaderControl))
        );
        for (blocks, len) in [(1, 8), (0, 2), (0, 67)] {
            assert!(validate_request_shape(op, blocks, len).is_err());
        }
    }

    #[test]
    fn file_operations_are_bounce_copied_and_typed_as_write_or_read_effects() {
        let mut channel = TestChannel::new();
        let (mut attached, _) = attach(&mut channel);
        let save = file_payload(b"memo.txt", "日本語のメモ".as_bytes());
        channel.submit_raw(1, STORAGE_CHANNEL_OP_FILE_SAVE_V1, 0, 0, 0, &save);
        let TakeOutcome::Request(request) = attached.take_next() else {
            panic!("expected file save");
        };
        assert_eq!(request.opcode, StorageOpcode::Write);
        assert_eq!(request.file, Some(FileOp::Save));
        assert_eq!(request.payload, save);
        attached.complete(&request, CompletionStatus::Ok, &[7u8; 64]);
        channel.consume(1);
        let load = file_payload(b"memo.txt", b"");
        channel.submit_raw(2, STORAGE_CHANNEL_OP_FILE_LOAD_V1, 0, 0, 0, &load);
        let TakeOutcome::Request(request) = attached.take_next() else {
            panic!("expected file load");
        };
        assert_eq!(request.opcode, StorageOpcode::Read);
        assert_eq!(request.file, Some(FileOp::Load));
        channel.consume(2);
        // A file op with a block count, or a load carrying content, is rejected.
        channel.submit_raw(3, STORAGE_CHANNEL_OP_FILE_SAVE_V1, 0, 0, 1, &save);
        assert!(matches!(
            attached.take_next(),
            TakeOutcome::Rejected { seq: 3, .. }
        ));
        channel.consume(3);
        let oversized_load = file_payload(&[b'n'; 64], b"extra");
        channel.submit_raw(4, STORAGE_CHANNEL_OP_FILE_LOAD_V1, 0, 0, 0, &oversized_load);
        assert!(matches!(
            attached.take_next(),
            TakeOutcome::Rejected { seq: 4, .. }
        ));
    }

    #[test]
    fn a_stop_answers_the_served_request_and_closes_the_channel() {
        let mut channel = TestChannel::new();
        let (mut attached, _) = attach(&mut channel);
        let stop = StopAnswer::new();
        assert!(!stop.answer_and_close(), "nothing attached");
        stop.attached(&attached);
        channel.submit(1, StorageOpcode::Write, 0, 9, 1, &[1u8; 512]);
        let TakeOutcome::Request(request) = attached.take_next() else {
            panic!("expected request");
        };
        stop.serving(request.slot);
        assert!(stop.answer_and_close());
        let (state, error, reason, data) = channel.completion(1);
        assert_eq!(state, STORAGE_CHANNEL_SLOT_COMPLETED);
        assert_ne!(error, 0);
        assert_eq!(
            reason,
            CompletionReason::RecoveryMissingPrecondition.code() as u32
        );
        assert!(data.is_empty());
        assert_eq!(attached.server_state(), STORAGE_CHANNEL_SERVER_DETACHED);
        // Nothing is served or answered a second time.
        assert!(!stop.answer_and_close());
        channel.submit(2, StorageOpcode::Flush, 0, 0, 0, &[]);
        assert!(matches!(attached.take_next(), TakeOutcome::Idle));
    }

    #[test]
    fn stop_before_clearing_the_slot_preserves_the_published_reply() {
        let mut pages = TestChannel::new();
        let (mut service, _) = attach(&mut pages);
        let stop = StopAnswer::new();
        stop.attached(&service);
        pages.submit(1, StorageOpcode::Read, 0, 2, 1, &[]);
        let TakeOutcome::Request(request) = service.take_next() else {
            panic!("read")
        };
        stop.serving(request.slot);
        service.complete(&request, CompletionStatus::Ok, &[7; 512]);
        assert!(!stop.answer_and_close());
        assert_eq!(
            pages.completion(1),
            (STORAGE_CHANNEL_SLOT_COMPLETED, 0, 0, vec![7; 512])
        );
        assert_eq!(pages.region().header().completed.load(Ordering::Acquire), 1);
    }

    #[test]
    fn a_stop_between_requests_leaves_the_answered_slot_alone() {
        let mut channel = TestChannel::new();
        let (mut attached, _) = attach(&mut channel);
        let stop = StopAnswer::new();
        stop.attached(&attached);
        channel.submit(1, StorageOpcode::Flush, 0, 0, 0, &[]);
        let TakeOutcome::Request(request) = attached.take_next() else {
            panic!("expected request");
        };
        stop.serving(request.slot);
        attached.complete(&request, CompletionStatus::Ok, &[]);
        stop.served();
        assert!(!stop.answer_and_close());
        let (state, error, reason, _) = channel.completion(1);
        assert_eq!(
            (state, error, reason),
            (STORAGE_CHANNEL_SLOT_COMPLETED, 0, 0)
        );
        assert_eq!(attached.server_state(), STORAGE_CHANNEL_SERVER_DETACHED);
        // After an orderly detach the pages are no longer this service's.
        stop.attached(&attached);
        stop.detached();
        stop.serving(0);
        assert!(!stop.answer_and_close());
    }

    #[test]
    fn misshaped_requests_complete_typed_without_dispatch() {
        let mut channel = TestChannel::new();
        let (mut attached, _) = attach(&mut channel);
        // Write payload shorter than its block count.
        channel.submit(1, StorageOpcode::Write, 0, 0, 2, &[1u8; 512]);
        assert!(matches!(
            attached.take_next(),
            TakeOutcome::Rejected { seq: 1, .. }
        ));
        let (_, error, reason, _) = channel.completion(1);
        assert_ne!(error, 0);
        assert_eq!(
            reason,
            CompletionReason::ChannelRequestInvalid.code() as u32
        );
        channel.consume(1);
        // Oversized read.
        channel.submit(2, StorageOpcode::Read, 0, 0, 9, &[]);
        assert!(matches!(
            attached.take_next(),
            TakeOutcome::Rejected { seq: 2, .. }
        ));
        assert_eq!(attached.next_seq(), 3);
    }

    #[test]
    fn reattachment_revokes_the_unpublished_slot_and_accepts_the_next_request() {
        let mut channel = TestChannel::new();
        let (old, _) = attach(&mut channel);
        let view = channel.region();
        let slot = view.slot(0).unwrap();
        slot.state
            .compare_exchange(
                STORAGE_CHANNEL_SLOT_EMPTY,
                STORAGE_CHANNEL_SLOT_WRITING,
                Ordering::SeqCst,
                Ordering::Relaxed,
            )
            .unwrap();
        drop(old);
        let (mut next, recovered) = attach(&mut channel);
        assert!(recovered.is_empty());
        assert_eq!(next.receipt().generation, 2);
        assert_eq!(next.next_seq(), 1);
        assert_eq!(
            slot.state.compare_exchange(
                STORAGE_CHANNEL_SLOT_WRITING,
                STORAGE_CHANNEL_SLOT_SUBMITTED,
                Ordering::Release,
                Ordering::Relaxed
            ),
            Err(STORAGE_CHANNEL_SLOT_EMPTY)
        );
        assert!(matches!(next.take_next(), TakeOutcome::Idle));
        channel.submit(1, StorageOpcode::Flush, 0, 0, 0, &[]);
        assert!(matches!(next.take_next(), TakeOutcome::Request(_)));
        assert_eq!(next.server_state(), STORAGE_CHANNEL_SERVER_ATTACHED);
    }

    #[test]
    fn old_detach_and_late_write_reply_cannot_cross_a_b_a() {
        let mut pages = TestChannel::new();
        let (mut a, _) = attach(&mut pages);
        let stop = StopAnswer::new();
        stop.attached(&a);
        a.detach();
        let (mut b, _) = attach(&mut pages);
        pages.submit(1, StorageOpcode::Write, 0, 40, 1, &[1; 512]);
        let TakeOutcome::Request(known) = b.take_next() else {
            panic!("first write")
        };
        b.complete(&known, CompletionStatus::Ok, &[]);
        let before = pages.completion(1);
        assert_eq!(before, (STORAGE_CHANNEL_SLOT_COMPLETED, 0, 0, Vec::new()));

        // Keep the first result unread. The second device operation may have
        // reached the disk, but B left no completion. Never submit it again.
        pages.submit(2, StorageOpcode::Write, 0, 41, 1, &[2; 512]);
        let TakeOutcome::Request(uncertain) = b.take_next() else {
            panic!("second write")
        };
        b.detach();
        let (mut current, recovered) = attach(&mut pages);
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].seq, 2);
        assert_eq!(current.next_seq(), 3);

        a.detach();
        a.detach();
        assert_eq!(current.server_state(), STORAGE_CHANNEL_SERVER_ATTACHED);
        assert!(!stop.answer_and_close());
        assert_eq!(current.server_state(), STORAGE_CHANNEL_SERVER_ATTACHED);
        b.complete(&uncertain, CompletionStatus::Ok, &[]);
        assert_eq!(pages.completion(1), before);
        assert_eq!(
            pages.completion(2).2,
            CompletionReason::RecoveryMissingPrecondition.code() as u32
        );
        assert_eq!(pages.region().header().completed.load(Ordering::Acquire), 2);
        assert!(matches!(current.take_next(), TakeOutcome::Idle));
        pages.submit(3, StorageOpcode::Flush, 0, 0, 0, &[]);
        assert!(matches!(a.take_next(), TakeOutcome::Idle));
        let TakeOutcome::Request(third) = current.take_next() else {
            panic!("next request")
        };
        current.complete(&third, CompletionStatus::Ok, &[]);
        current.complete(&third, CompletionStatus::Ok, &[]);
        assert_eq!(pages.region().header().completed.load(Ordering::Acquire), 3);
    }

    #[test]
    fn reentry_between_reply_length_and_completed_uses_the_original_descriptor() {
        for (opcode, blocks, payload, status, reply) in [
            (
                StorageOpcode::Read as u32,
                1,
                vec![],
                CompletionStatus::Ok,
                vec![7; 512],
            ),
            (
                StorageOpcode::Write as u32,
                1,
                vec![2; 512],
                CompletionStatus::Ok,
                vec![],
            ),
            (
                STORAGE_CHANNEL_OP_FILE_SAVE_V1,
                0,
                file_payload(b"lost", b"x"),
                CompletionStatus::Err(libos_common::Error::IOError),
                vec![],
            ),
            (
                STORAGE_CHANNEL_OP_FILE_SAVE_V1,
                0,
                file_payload(b"file", b"y"),
                CompletionStatus::Ok,
                vec![4; 64],
            ),
        ] {
            let mut pages = TestChannel::new();
            let (mut channel, _) = attach(&mut pages);
            pages.submit_raw(1, opcode, 0, 0, blocks, &payload);
            let TakeOutcome::Request(req) = channel.take_next() else {
                panic!("not taken")
            };
            let r = pages.region();
            // Publication was interrupted immediately before the release store.
            r.slot(0)
                .unwrap()
                .payload_len
                .store(reply.len() as u32, Ordering::Relaxed);
            assert!(channel.complete(&req.without_payload(), status, &reply));
            assert!(!channel.complete(&req.without_payload(), status, &reply));
            channel.quarantine_interrupted(&req);
            assert_eq!(channel.server_state(), STORAGE_CHANNEL_SERVER_ATTACHED);
            assert_eq!(pages.completion(1).3, reply);
            assert_eq!(r.header().completed.load(Ordering::Acquire), 1);
        }
    }

    #[test]
    fn damaged_processing_descriptor_quarantines_only_its_own_attachment() {
        let mut pages = TestChannel::new();
        let (mut channel, _) = attach(&mut pages);
        pages.submit(1, StorageOpcode::Read, 0, 0, 1, &[]);
        let TakeOutcome::Request(req) = channel.take_next() else {
            panic!("not taken")
        };
        pages
            .region()
            .slot(0)
            .unwrap()
            .namespace_id
            .store(7, Ordering::Relaxed);
        assert!(!channel.complete(&req, CompletionStatus::Ok, &[7; 512]));
        channel.quarantine_interrupted(&req);
        assert_eq!(channel.server_state(), STORAGE_CHANNEL_SERVER_QUARANTINED);
        let (next, _) = attach(&mut pages);
        channel.quarantine_interrupted(&req);
        assert_eq!(next.server_state(), STORAGE_CHANNEL_SERVER_ATTACHED);
    }

    #[test]
    fn completion_refuses_another_owner_or_changed_descriptor() {
        let mut pages = TestChannel::new();
        let (mut channel, _) = attach(&mut pages);
        pages.submit_raw(
            1,
            STORAGE_CHANNEL_OP_FILE_SAVE_V1,
            0,
            0,
            0,
            &file_payload(b"memo.txt", b"text"),
        );
        let TakeOutcome::Request(req) = channel.take_next() else {
            panic!("expected pending save")
        };
        let digest = channel.bound_peer(&req).unwrap();
        let page = pages.region();
        let slot = page.slot(req.slot as usize).unwrap();
        for field in [
            &slot.namespace_id,
            &slot.opcode,
            &slot.block_count,
            &slot.payload_len,
        ] {
            let old = field.swap(u32::MAX, Ordering::Relaxed);
            assert!(channel.bound_peer(&req).is_none());
            channel.complete(&req, CompletionStatus::Ok, &[7; 64]);
            assert_eq!(
                slot.state.load(Ordering::Acquire),
                STORAGE_CHANNEL_SLOT_PROCESSING
            );
            field.store(old, Ordering::Relaxed);
        }
        for field in [&slot.seq, &slot.user_token, &slot.lba, &slot.generation] {
            let old = field.swap(u64::MAX, Ordering::Relaxed);
            assert!(channel.bound_peer(&req).is_none());
            channel.complete(&req, CompletionStatus::Ok, &[7; 64]);
            assert_eq!(
                slot.state.load(Ordering::Acquire),
                STORAGE_CHANNEL_SLOT_PROCESSING
            );
            field.store(old, Ordering::Relaxed);
        }
        assert_eq!(channel.bound_peer(&req), Some(digest));
        channel.complete(&req, CompletionStatus::Ok, &[8; 64]);
        channel.complete(&req, CompletionStatus::Ok, &[9; 64]);
        assert!(channel.bound_peer(&req).is_none());
        assert_eq!(page.header().completed.load(Ordering::Acquire), 1);
        assert_eq!(pages.completion(1).3, [8; 64]);
    }

    #[test]
    fn lease_handoff_retains_the_known_reply_and_never_replays_uncertain_io() {
        use crate::{InflightRequest, StorageOs};

        for buffered in [
            None,
            Some((CompletionStatus::Ok, vec![0x71; 512])),
            Some((
                CompletionStatus::typed(
                    libos_common::Error::IOError,
                    CompletionReason::FileNotCommitted,
                ),
                Vec::new(),
            )),
        ] {
            let mut pages = TestChannel::new();
            let (mut old, _) = attach(&mut pages);
            pages.submit(1, StorageOpcode::Read, 0, 0, 1, &[]);
            let TakeOutcome::Request(request) = old.take_next() else {
                panic!("read was not taken");
            };
            let mut service = StorageOs {
                channel: Some(old),
                inflight: Some(InflightRequest {
                    request,
                    completion: buffered.clone(),
                    stamp: None,
                }),
                ..StorageOs::default()
            };
            service
                .teardown_for_lease_notice(&abi::lease::LeaseNoticeV1::default())
                .unwrap();
            assert!(service.channel.is_none());
            let (mut successor, recovered) = attach(&mut pages);
            // Late cleanup by the old incarnation must not detach its successor.
            service
                .teardown_for_lease_notice(&abi::lease::LeaseNoticeV1::default())
                .unwrap();
            drop(service);
            assert_eq!(successor.server_state(), STORAGE_CHANNEL_SERVER_ATTACHED);
            assert_eq!(recovered.len(), usize::from(buffered.is_none()));
            let (expected_status, expected_data) = buffered.unwrap_or_else(|| {
                (
                    CompletionStatus::typed(
                        libos_common::Error::IOError,
                        CompletionReason::RecoveryMissingPrecondition,
                    ),
                    Vec::new(),
                )
            });
            assert_eq!(
                pages.completion(1),
                (
                    STORAGE_CHANNEL_SLOT_COMPLETED,
                    expected_status.as_flag() as u32,
                    expected_status.reason_code() as u32,
                    expected_data
                )
            );
            assert_eq!(pages.region().header().completed.load(Ordering::Acquire), 1);
            assert_eq!(successor.next_seq(), 2);
            assert!(matches!(successor.take_next(), TakeOutcome::Idle));
        }
    }

    #[test]
    fn restart_completes_inflight_slots_fail_closed_under_a_new_generation() {
        let mut channel = TestChannel::new();
        let (mut attached, _) = attach(&mut channel);
        channel.submit(1, StorageOpcode::Write, 0, 0, 1, &[3u8; 512]);
        let TakeOutcome::Request(_taken) = attached.take_next() else {
            panic!("expected request");
        };
        channel.submit(2, StorageOpcode::Flush, 0, 0, 0, &[]);
        drop(attached);
        // A new StorageOS incarnation attaches the same pages.
        let pages = validate_channel_caps(&caps()).unwrap();
        let (attached, recovered) =
            AttachedChannel::attach(channel.region(), pages, 0x3_2400_0000, None).unwrap();
        assert_eq!(recovered.len(), 2);
        assert!(attached.receipt().reattached);
        assert_eq!(attached.receipt().generation, 2);
        assert_eq!(attached.next_seq(), 3);
        for seq in [1, 2] {
            let (state, error, reason, data) = channel.completion(seq);
            assert_eq!(state, STORAGE_CHANNEL_SLOT_COMPLETED);
            assert_ne!(error, 0);
            assert_eq!(
                reason,
                CompletionReason::RecoveryMissingPrecondition.code() as u32
            );
            assert!(data.is_empty());
        }
    }
}
