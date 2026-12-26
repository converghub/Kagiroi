use super::RX_HDR_LEN_MRG;
use crate::arch::{flush_cache_range, mfence, mfence_lfence};
use crate::serial_println;
use alloc::vec::Vec;
use core::mem;
use core::ptr;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct VirtqDesc {
    pub(super) addr: u64,
    pub(super) len: u32,
    pub(super) flags: u16,
    pub(super) next: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct VirtqUsedElem {
    pub(super) id: u32,
    pub(super) len: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct VirtioNetHdr {
    pub(super) flags: u8,
    pub(super) gso_type: u8,
    pub(super) hdr_len: u16,
    pub(super) gso_size: u16,
    pub(super) csum_start: u16,
    pub(super) csum_offset: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct VirtioNetHdrMrgRxbuf {
    pub(super) hdr: VirtioNetHdr,
    pub(super) num_buffers: u16,
}

pub(crate) struct DmaArena {
    virt_base: usize,
    phys_base: u64,
    cursor: usize,
    len: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum QueueTransactionPhaseV1 {
    Idle,
    Prepared,
    AvailPublished,
    NotifySubmitted,
    UsedObserved,
    Indeterminate,
    Retired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum QueueContractFailureV1 {
    InvalidDescriptorId,
    InvalidTransition,
    InvalidLength,
    DescriptorCorrupt,
    UsedIndexGap,
    WrongQueue,
    WrongGeneration,
    DuplicateCompletion,
    PublicationIdentityMismatch,
    AvailIndexMismatch,
    AvailSlotReadbackMismatch,
    AvailIndexReadbackMismatch,
    DescriptorAlreadyConsumed,
    QueueIncarnationExhausted,
    CleanupCustodyAlreadyTaken,
    QueueResetUnconfirmed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct QueuePublicationIdentityV1 {
    pub(crate) queue_index: u16,
    pub(crate) descriptor_id: u16,
    pub(crate) device_generation: u64,
    pub(crate) queue_epoch: u64,
    pub(crate) avail_sequence: u16,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct QueuePreparedPublicationV1 {
    publication: QueuePublicationIdentityV1,
    descriptor: QueueDescriptorIdentityV1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct QueueUsedReceiptV1 {
    pub(crate) queue_index: u16,
    pub(crate) descriptor_id: u16,
    pub(crate) device_generation: u64,
    pub(crate) queue_epoch: u64,
    #[allow(
        dead_code,
        reason = "publication sequence remains receipt provenance for future structured queue evidence"
    )]
    pub(crate) avail_sequence: u16,
    pub(crate) used_sequence: u16,
    pub(crate) len: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct QueueDescriptorIdentityV1 {
    addr: u64,
    len: u32,
    flags: u16,
    next: u16,
}

fn validate_descriptor_identity_v1(
    expected: QueueDescriptorIdentityV1,
    observed: QueueDescriptorIdentityV1,
) -> core::result::Result<(), QueueContractFailureV1> {
    if observed == expected {
        Ok(())
    } else {
        Err(QueueContractFailureV1::DescriptorCorrupt)
    }
}

#[derive(Debug, PartialEq, Eq)]
struct QueueTransactionV1 {
    phase: QueueTransactionPhaseV1,
    queue_index: u16,
    descriptor_id: u16,
    device_generation: u64,
    queue_epoch: u64,
    avail_sequence: u16,
    min_used_len: u32,
    max_used_len: u32,
    descriptor: QueueDescriptorIdentityV1,
}

impl QueueTransactionV1 {
    const fn idle(queue_index: u16, descriptor_id: u16, device_generation: u64) -> Self {
        Self {
            phase: QueueTransactionPhaseV1::Idle,
            queue_index,
            descriptor_id,
            device_generation,
            queue_epoch: 0,
            avail_sequence: 0,
            min_used_len: 0,
            max_used_len: 0,
            descriptor: QueueDescriptorIdentityV1 {
                addr: 0,
                len: 0,
                flags: 0,
                next: 0,
            },
        }
    }

    fn prepare(
        &mut self,
        avail_sequence: u16,
        min_used_len: u32,
        max_used_len: u32,
        descriptor: QueueDescriptorIdentityV1,
    ) -> core::result::Result<(), QueueContractFailureV1> {
        if self.phase == QueueTransactionPhaseV1::Retired {
            return Err(QueueContractFailureV1::DescriptorAlreadyConsumed);
        }
        if self.phase != QueueTransactionPhaseV1::Idle {
            return Err(QueueContractFailureV1::InvalidTransition);
        }
        if min_used_len > max_used_len || max_used_len > descriptor.len || descriptor.len == 0 {
            return Err(QueueContractFailureV1::InvalidLength);
        }
        self.avail_sequence = avail_sequence;
        self.min_used_len = min_used_len;
        self.max_used_len = max_used_len;
        self.descriptor = descriptor;
        self.phase = QueueTransactionPhaseV1::Prepared;
        Ok(())
    }

    fn validate_publication_identity(
        &self,
        publication: QueuePublicationIdentityV1,
    ) -> core::result::Result<(), QueueContractFailureV1> {
        if publication.queue_index != self.queue_index
            || publication.descriptor_id != self.descriptor_id
            || publication.device_generation != self.device_generation
            || publication.queue_epoch != self.queue_epoch
            || publication.avail_sequence != self.avail_sequence
        {
            Err(QueueContractFailureV1::PublicationIdentityMismatch)
        } else {
            Ok(())
        }
    }

    const fn publication_identity(&self) -> QueuePublicationIdentityV1 {
        QueuePublicationIdentityV1 {
            queue_index: self.queue_index,
            descriptor_id: self.descriptor_id,
            device_generation: self.device_generation,
            queue_epoch: self.queue_epoch,
            avail_sequence: self.avail_sequence,
        }
    }

    fn publish(
        &mut self,
        publication: QueuePublicationIdentityV1,
    ) -> core::result::Result<(), QueueContractFailureV1> {
        if self.phase != QueueTransactionPhaseV1::Prepared {
            return Err(QueueContractFailureV1::InvalidTransition);
        }
        self.validate_publication_identity(publication)?;
        self.phase = QueueTransactionPhaseV1::AvailPublished;
        Ok(())
    }

    fn publication_indeterminate(
        &mut self,
        publication: QueuePublicationIdentityV1,
    ) -> core::result::Result<(), QueueContractFailureV1> {
        if self.phase != QueueTransactionPhaseV1::Prepared {
            return Err(QueueContractFailureV1::InvalidTransition);
        }
        self.validate_publication_identity(publication)?;
        self.phase = QueueTransactionPhaseV1::Indeterminate;
        Ok(())
    }

    fn notify_submitted(
        &mut self,
        publication: QueuePublicationIdentityV1,
    ) -> core::result::Result<(), QueueContractFailureV1> {
        if self.phase != QueueTransactionPhaseV1::AvailPublished {
            return Err(QueueContractFailureV1::InvalidTransition);
        }
        self.validate_publication_identity(publication)?;
        self.phase = QueueTransactionPhaseV1::NotifySubmitted;
        Ok(())
    }

    fn notify_indeterminate(
        &mut self,
        publication: QueuePublicationIdentityV1,
    ) -> core::result::Result<(), QueueContractFailureV1> {
        if self.phase != QueueTransactionPhaseV1::AvailPublished {
            return Err(QueueContractFailureV1::InvalidTransition);
        }
        self.validate_publication_identity(publication)?;
        self.phase = QueueTransactionPhaseV1::Indeterminate;
        Ok(())
    }

    fn observe_used(
        &mut self,
        queue_index: u16,
        descriptor_id: u16,
        device_generation: u64,
        len: u32,
    ) -> core::result::Result<(), QueueContractFailureV1> {
        if queue_index != self.queue_index {
            return Err(QueueContractFailureV1::WrongQueue);
        }
        if descriptor_id != self.descriptor_id {
            return Err(QueueContractFailureV1::InvalidDescriptorId);
        }
        if device_generation != self.device_generation {
            return Err(QueueContractFailureV1::WrongGeneration);
        }
        if self.phase == QueueTransactionPhaseV1::Idle
            || self.phase == QueueTransactionPhaseV1::UsedObserved
            || self.phase == QueueTransactionPhaseV1::Retired
        {
            return Err(QueueContractFailureV1::DuplicateCompletion);
        }
        if !matches!(
            self.phase,
            QueueTransactionPhaseV1::NotifySubmitted | QueueTransactionPhaseV1::Indeterminate
        ) {
            return Err(QueueContractFailureV1::InvalidTransition);
        }
        if len < self.min_used_len || len > self.max_used_len {
            return Err(QueueContractFailureV1::InvalidLength);
        }
        self.phase = QueueTransactionPhaseV1::UsedObserved;
        Ok(())
    }

    fn retire_used(&mut self) -> core::result::Result<(), QueueContractFailureV1> {
        if self.phase != QueueTransactionPhaseV1::UsedObserved {
            return Err(QueueContractFailureV1::InvalidTransition);
        }
        // A virtio used element carries only the descriptor id. Reusing that
        // id in the same device incarnation would make a delayed duplicate
        // indistinguishable from the new publication. Retirement is therefore
        // one-shot until an exact device reset establishes a new generation.
        self.phase = QueueTransactionPhaseV1::Retired;
        Ok(())
    }

    const fn device_owned(&self) -> bool {
        matches!(
            self.phase,
            QueueTransactionPhaseV1::AvailPublished
                | QueueTransactionPhaseV1::NotifySubmitted
                | QueueTransactionPhaseV1::Indeterminate
        )
    }
}

#[allow(
    dead_code,
    reason = "quarantine owns the complete non-copyable queue state and DMA identity"
)]
pub(crate) struct QueueCleanupCustodyV1 {
    queue_index: u16,
    device_generation: u64,
    size: u16,
    desc_addr: usize,
    avail_addr: usize,
    used_addr: usize,
    desc_phys: u64,
    avail_phys: u64,
    used_phys: u64,
    driver_avail_idx: u16,
    device_used_idx: u16,
    buf_phys_base: u64,
    buf_virt_base: usize,
    buf_stride: usize,
    transactions: Vec<QueueTransactionV1>,
}

#[allow(
    dead_code,
    reason = "quarantine must own RX and TX cleanup as one non-copyable authority"
)]
pub(crate) struct QueuePairCleanupCustodyV1 {
    rx: QueueCleanupCustodyV1,
    tx: QueueCleanupCustodyV1,
}

fn validate_avail_publication_readback_v1(
    expected_before: u16,
    shared_before: u16,
    expected_descriptor: u16,
    slot_after: u16,
    expected_after: u16,
    shared_after: u16,
) -> core::result::Result<(), QueueContractFailureV1> {
    if shared_before != expected_before {
        return Err(QueueContractFailureV1::AvailIndexMismatch);
    }
    if slot_after != expected_descriptor {
        return Err(QueueContractFailureV1::AvailSlotReadbackMismatch);
    }
    if shared_after != expected_after {
        return Err(QueueContractFailureV1::AvailIndexReadbackMismatch);
    }
    Ok(())
}

impl DmaArena {
    pub(crate) fn new(virt_base: usize, phys_base: u64, len: usize) -> Self {
        Self {
            virt_base,
            phys_base,
            cursor: 0,
            len,
        }
    }

    pub(crate) fn alloc(&mut self, size: usize, align: usize) -> Option<(usize, u64)> {
        let aligned = (self.cursor + (align - 1)) & !(align - 1);
        let end = aligned.checked_add(size)?;
        if end > self.len {
            return None;
        }
        let virt = self.virt_base + aligned;
        let phys = self.phys_base + aligned as u64;
        self.cursor = end;
        Some((virt, phys))
    }
}

#[inline(always)]
const fn align_up(val: usize, align: usize) -> usize {
    (val + (align - 1)) & !(align - 1)
}

pub(crate) struct Queue {
    pub(super) queue_index: u16,
    pub(super) device_generation: u64,
    pub(super) queue_epoch: u64,
    pub(super) size: u16,
    pub(super) desc: *mut VirtqDesc,
    pub(super) avail: *mut u8,
    pub(super) used: *mut u8,
    pub(super) desc_phys: u64,
    pub(super) avail_phys: u64,
    pub(super) used_phys: u64,
    pub(super) driver_avail_idx: u16,
    pub(super) device_used_idx: u16,
    pub(super) buf_phys_base: u64,
    pub(super) buf_virt_base: usize,
    pub(super) buf_stride: usize,
    transactions: Vec<QueueTransactionV1>,
    cleanup_custody_taken: bool,
}

// The used ring starts on a page boundary. Its trailing byte count only
// needs cache-line separation from the following packet buffer.
fn split_ring_bytes(size: u16) -> (usize, usize, usize) {
    let n = usize::from(size);
    (
        align_up(n * mem::size_of::<VirtqDesc>(), 64),
        align_up(6 + 2 * n, 64),
        align_up(6 + 8 * n, 64),
    )
}

impl Queue {
    pub(crate) fn new(
        arena: &mut DmaArena,
        queue_index: u16,
        device_generation: u64,
        size: u16,
        buf_stride: usize,
        buf_count: usize,
    ) -> Option<Self> {
        if size == 0 || buf_stride == 0 || buf_count != usize::from(size) {
            return None;
        }
        let (desc_bytes, avail_bytes, used_bytes) = split_ring_bytes(size);

        let (desc_virt, desc_phys) = match arena.alloc(desc_bytes, 64) {
            Some(v) => v,
            None => {
                serial_println!(
                    "[NET][alloc] desc fail size={} align=64 cursor={} len={}",
                    desc_bytes,
                    arena.cursor,
                    arena.len
                );
                return None;
            }
        };
        let (avail_virt, avail_phys) = match arena.alloc(avail_bytes, 64) {
            Some(v) => v,
            None => {
                serial_println!(
                    "[NET][alloc] avail fail size={} align=64 cursor={} len={}",
                    avail_bytes,
                    arena.cursor,
                    arena.len
                );
                return None;
            }
        };
        let (used_virt, used_phys) = match arena.alloc(used_bytes, 4096) {
            Some(v) => v,
            None => {
                serial_println!(
                    "[NET][alloc] used fail size={} align=4096 cursor={} len={}",
                    used_bytes,
                    arena.cursor,
                    arena.len
                );
                return None;
            }
        };
        let buf_bytes = buf_stride.checked_mul(buf_count)?;
        let (buf_virt, buf_phys) = match arena.alloc(buf_bytes, 16) {
            Some(v) => v,
            None => {
                serial_println!(
                    "[NET][alloc] buf fail size={} align=16 cursor={} len={}",
                    buf_bytes,
                    arena.cursor,
                    arena.len
                );
                return None;
            }
        };

        unsafe {
            ptr::write_bytes(
                desc_virt as *mut u8,
                0,
                size as usize * mem::size_of::<VirtqDesc>(),
            );
            ptr::write_bytes(avail_virt as *mut u8, 0, 4 + 2 * size as usize);
            ptr::write_bytes(used_virt as *mut u8, 0, 4 + 8 * size as usize);
        }

        let mut transactions = Vec::new();
        if transactions.try_reserve_exact(size as usize).is_err() {
            return None;
        }
        for descriptor_id in 0..size {
            transactions.push(QueueTransactionV1::idle(
                queue_index,
                descriptor_id,
                device_generation,
            ));
        }

        Some(Self {
            queue_index,
            device_generation,
            queue_epoch: 0,
            size,
            desc: desc_virt as *mut VirtqDesc,
            avail: avail_virt as *mut u8,
            used: used_virt as *mut u8,
            desc_phys,
            avail_phys,
            used_phys,
            driver_avail_idx: 0,
            device_used_idx: 0,
            buf_phys_base: buf_phys,
            buf_virt_base: buf_virt,
            buf_stride,
            transactions,
            cleanup_custody_taken: false,
        })
    }

    pub(crate) fn desc_mut(&self, idx: u16) -> *mut VirtqDesc {
        unsafe { self.desc.add(idx as usize) }
    }

    pub(crate) fn avail_ring(&self) -> *mut u16 {
        unsafe { self.avail.add(4) as *mut u16 }
    }

    pub(crate) fn avail_idx_ptr(&self) -> *mut u16 {
        unsafe { self.avail.add(2) as *mut u16 }
    }

    pub(crate) fn used_ring(&self) -> *mut VirtqUsedElem {
        unsafe { self.used.add(4) as *mut VirtqUsedElem }
    }

    pub(crate) fn used_idx_ptr(&self) -> *mut u16 {
        unsafe { self.used.add(2) as *mut u16 }
    }

    pub(crate) fn prepare_descriptor(
        &mut self,
        desc_index: u16,
        min_used_len: u32,
        max_used_len: u32,
    ) -> core::result::Result<QueuePreparedPublicationV1, QueueContractFailureV1> {
        if usize::from(desc_index) >= self.transactions.len() {
            return Err(QueueContractFailureV1::InvalidDescriptorId);
        }
        let descriptor_ptr = self.desc_mut(desc_index);
        let descriptor = QueueDescriptorIdentityV1 {
            addr: unsafe { ptr::read_volatile(&(*descriptor_ptr).addr) },
            len: unsafe { ptr::read_volatile(&(*descriptor_ptr).len) },
            flags: unsafe { ptr::read_volatile(&(*descriptor_ptr).flags) },
            next: unsafe { ptr::read_volatile(&(*descriptor_ptr).next) },
        };
        let avail_sequence = self.driver_avail_idx;
        let transaction = self
            .transactions
            .get_mut(usize::from(desc_index))
            .ok_or(QueueContractFailureV1::InvalidDescriptorId)?;
        transaction.prepare(avail_sequence, min_used_len, max_used_len, descriptor)?;
        Ok(QueuePreparedPublicationV1 {
            publication: transaction.publication_identity(),
            descriptor,
        })
    }

    pub(crate) fn publish_prepared(
        &mut self,
        prepared: QueuePreparedPublicationV1,
    ) -> core::result::Result<QueuePublicationIdentityV1, QueueContractFailureV1> {
        let publication = prepared.publication;
        let desc_index = publication.descriptor_id;
        let transaction = self
            .transactions
            .get(usize::from(desc_index))
            .ok_or(QueueContractFailureV1::InvalidDescriptorId)?;
        if transaction.phase != QueueTransactionPhaseV1::Prepared {
            return Err(QueueContractFailureV1::InvalidTransition);
        }
        transaction.validate_publication_identity(publication)?;
        validate_descriptor_identity_v1(transaction.descriptor, prepared.descriptor)?;
        if publication.queue_index != self.queue_index
            || publication.device_generation != self.device_generation
            || publication.queue_epoch != self.queue_epoch
            || publication.avail_sequence != self.driver_avail_idx
        {
            return Err(QueueContractFailureV1::PublicationIdentityMismatch);
        }
        let desc = self.desc_mut(desc_index);
        let observed_descriptor = QueueDescriptorIdentityV1 {
            addr: unsafe { ptr::read_volatile(&(*desc).addr) },
            len: unsafe { ptr::read_volatile(&(*desc).len) },
            flags: unsafe { ptr::read_volatile(&(*desc).flags) },
            next: unsafe { ptr::read_volatile(&(*desc).next) },
        };
        validate_descriptor_identity_v1(prepared.descriptor, observed_descriptor)?;
        let ring_pos = (self.driver_avail_idx % self.size) as usize;
        let shared_before = unsafe { ptr::read_volatile(self.avail_idx_ptr()) };
        if shared_before != self.driver_avail_idx {
            return Err(QueueContractFailureV1::AvailIndexMismatch);
        }
        let expected_after = self.driver_avail_idx.wrapping_add(1);
        // Descriptor/buffer contents must become visible before the avail slot.
        mfence();
        unsafe {
            let ring = self.avail_ring();
            ptr::write_volatile(ring.add(ring_pos), desc_index);
            mfence_lfence();
            let slot_after = ptr::read_volatile(ring.add(ring_pos));
            if slot_after != desc_index {
                return Err(QueueContractFailureV1::AvailSlotReadbackMismatch);
            }
            // The device must never observe the new idx before its ring slot.
            mfence();
            ptr::write_volatile(self.avail_idx_ptr(), expected_after);
            mfence_lfence();
            let shared_after = ptr::read_volatile(self.avail_idx_ptr());
            if let Err(failure) = validate_avail_publication_readback_v1(
                self.driver_avail_idx,
                shared_before,
                desc_index,
                slot_after,
                expected_after,
                shared_after,
            ) {
                // The idx write was attempted, so device ownership is no
                // longer knowable. Preserve the exact publication identity.
                self.driver_avail_idx = expected_after;
                self.transactions[usize::from(desc_index)]
                    .publication_indeterminate(publication)?;
                return Err(failure);
            }
        }
        self.driver_avail_idx = expected_after;
        let transaction = &mut self.transactions[usize::from(desc_index)];
        transaction.publish(publication)?;
        Ok(publication)
    }

    pub(crate) fn record_notify_submitted(
        &mut self,
        publication: QueuePublicationIdentityV1,
    ) -> core::result::Result<(), QueueContractFailureV1> {
        self.transactions
            .get_mut(usize::from(publication.descriptor_id))
            .ok_or(QueueContractFailureV1::InvalidDescriptorId)?
            .notify_submitted(publication)
    }

    pub(crate) fn record_notify_indeterminate(
        &mut self,
        publication: QueuePublicationIdentityV1,
    ) -> core::result::Result<(), QueueContractFailureV1> {
        self.transactions
            .get_mut(usize::from(publication.descriptor_id))
            .ok_or(QueueContractFailureV1::InvalidDescriptorId)?
            .notify_indeterminate(publication)
    }

    pub(crate) fn observe_next_used(
        &mut self,
    ) -> core::result::Result<Option<QueueUsedReceiptV1>, QueueContractFailureV1> {
        let used_idx = unsafe { ptr::read_volatile(self.used_idx_ptr()) };
        if self.device_used_idx == used_idx {
            return Ok(None);
        }
        let pending = used_idx.wrapping_sub(self.device_used_idx);
        let device_owned = self
            .transactions
            .iter()
            .filter(|transaction| transaction.device_owned())
            .count();
        if pending > self.size || usize::from(pending) > device_owned {
            return Err(QueueContractFailureV1::UsedIndexGap);
        }
        // The device publishes used elements before used.idx. Acquire that
        // ordering before reading the selected element.
        mfence_lfence();
        let slot = (self.device_used_idx % self.size) as usize;
        let (id, len) = unsafe {
            let elem = self.used_ring().add(slot);
            let id = ptr::read_volatile(&(*elem).id);
            let len = ptr::read_volatile(&(*elem).len);
            (id, len)
        };
        let descriptor_id = u16::try_from(id)
            .ok()
            .filter(|id| *id < self.size)
            .ok_or(QueueContractFailureV1::InvalidDescriptorId)?;
        let expected_descriptor = self
            .transactions
            .get(usize::from(descriptor_id))
            .ok_or(QueueContractFailureV1::InvalidDescriptorId)?
            .descriptor;
        let descriptor_ptr = self.desc_mut(descriptor_id);
        let observed_descriptor = QueueDescriptorIdentityV1 {
            addr: unsafe { ptr::read_volatile(&(*descriptor_ptr).addr) },
            len: unsafe { ptr::read_volatile(&(*descriptor_ptr).len) },
            flags: unsafe { ptr::read_volatile(&(*descriptor_ptr).flags) },
            next: unsafe { ptr::read_volatile(&(*descriptor_ptr).next) },
        };
        validate_descriptor_identity_v1(expected_descriptor, observed_descriptor)?;
        let queue_index = self.queue_index;
        let device_generation = self.device_generation;
        let used_sequence = self.device_used_idx;
        let avail_sequence = {
            let transaction = self
                .transactions
                .get_mut(usize::from(descriptor_id))
                .ok_or(QueueContractFailureV1::InvalidDescriptorId)?;
            transaction.observe_used(queue_index, descriptor_id, device_generation, len)?;
            transaction.avail_sequence
        };
        let receipt = QueueUsedReceiptV1 {
            queue_index,
            descriptor_id,
            device_generation,
            queue_epoch: self.queue_epoch,
            avail_sequence,
            used_sequence,
            len,
        };
        // Cursor advance is the final, infallible suffix after every identity
        // and length check above has succeeded.
        self.device_used_idx = self.device_used_idx.wrapping_add(1);
        Ok(Some(receipt))
    }

    pub(crate) fn retire_used(
        &mut self,
        descriptor_id: u16,
    ) -> core::result::Result<(), QueueContractFailureV1> {
        self.transactions
            .get_mut(usize::from(descriptor_id))
            .ok_or(QueueContractFailureV1::InvalidDescriptorId)?
            .retire_used()
    }

    pub(crate) fn validate_used_receipt_binding(
        &self,
        receipt: QueueUsedReceiptV1,
    ) -> core::result::Result<(), QueueContractFailureV1> {
        if receipt.queue_index != self.queue_index {
            return Err(QueueContractFailureV1::WrongQueue);
        }
        if receipt.device_generation != self.device_generation
            || receipt.queue_epoch != self.queue_epoch
        {
            return Err(QueueContractFailureV1::WrongGeneration);
        }
        if receipt.descriptor_id >= self.size {
            return Err(QueueContractFailureV1::InvalidDescriptorId);
        }
        if receipt.used_sequence.wrapping_add(1) != self.device_used_idx {
            return Err(QueueContractFailureV1::UsedIndexGap);
        }
        Ok(())
    }

    pub(crate) fn next_idle_descriptor(&self) -> Option<u16> {
        self.transactions
            .iter()
            .position(|transaction| transaction.phase == QueueTransactionPhaseV1::Idle)
            .and_then(|index| u16::try_from(index).ok())
    }

    /// Reclaim completions that the device published before a transmit attempt.
    /// No descriptor becomes reusable until the queue reset is acknowledged.
    pub(crate) fn retire_completed_tx(
        &mut self,
        budget: usize,
    ) -> Result<(), QueueContractFailureV1> {
        if self.queue_index != 1 {
            return Err(QueueContractFailureV1::WrongQueue);
        }
        for _ in 0..budget {
            let Some(receipt) = self.observe_next_used()? else {
                break;
            };
            self.validate_used_receipt_binding(receipt)?;
            self.retire_used(receipt.descriptor_id)?;
        }
        Ok(())
    }

    pub(crate) fn is_full(&self) -> bool {
        self.next_idle_descriptor().is_none()
    }

    pub(crate) fn is_incarnation_exhausted(&self) -> bool {
        self.transactions
            .iter()
            .all(|transaction| transaction.phase == QueueTransactionPhaseV1::Retired)
    }

    /// Device reset completion fences old DMA before these same pages are reused.
    pub(super) fn renew_retired_with(
        &mut self,
        reset: impl FnOnce(u16) -> Result<(), QueueContractFailureV1>,
    ) -> Result<(), QueueContractFailureV1> {
        if self.cleanup_custody_taken
            || self.device_generation == 0
            || !self.is_incarnation_exhausted()
        {
            return Err(QueueContractFailureV1::InvalidTransition);
        }
        let epoch = self
            .queue_epoch
            .checked_add(1)
            .ok_or(QueueContractFailureV1::QueueIncarnationExhausted)?;
        reset(self.queue_index)?;
        let size = usize::from(self.size);
        unsafe {
            ptr::write_bytes(self.desc, 0, size);
            ptr::write_bytes(self.avail, 0, 4 + 2 * size);
            ptr::write_bytes(self.used, 0, 4 + 8 * size);
        }
        self.driver_avail_idx = 0;
        self.device_used_idx = 0;
        self.queue_epoch = epoch;
        for (id, transaction) in self.transactions.iter_mut().enumerate() {
            *transaction =
                QueueTransactionV1::idle(self.queue_index, id as u16, self.device_generation);
            transaction.queue_epoch = epoch;
        }
        self.flush_cache();
        Ok(())
    }

    fn preflight_cleanup_custody(&self) -> core::result::Result<(), QueueContractFailureV1> {
        if self.cleanup_custody_taken {
            Err(QueueContractFailureV1::CleanupCustodyAlreadyTaken)
        } else {
            Ok(())
        }
    }

    fn take_cleanup_custody_after_pair_preflight(&mut self) -> QueueCleanupCustodyV1 {
        debug_assert!(!self.cleanup_custody_taken);
        self.cleanup_custody_taken = true;
        let custody = QueueCleanupCustodyV1 {
            queue_index: self.queue_index,
            device_generation: self.device_generation,
            size: self.size,
            desc_addr: self.desc as usize,
            avail_addr: self.avail as usize,
            used_addr: self.used as usize,
            desc_phys: self.desc_phys,
            avail_phys: self.avail_phys,
            used_phys: self.used_phys,
            driver_avail_idx: self.driver_avail_idx,
            device_used_idx: self.device_used_idx,
            buf_phys_base: self.buf_phys_base,
            buf_virt_base: self.buf_virt_base,
            buf_stride: self.buf_stride,
            transactions: core::mem::take(&mut self.transactions),
        };
        // The returned value is now the sole queue authority. Poison every
        // source-side address and identity so an accidental post-transfer use
        // cannot masquerade as a second owner.
        self.queue_index = u16::MAX;
        self.device_generation = 0;
        self.size = 0;
        self.desc = ptr::null_mut();
        self.avail = ptr::null_mut();
        self.used = ptr::null_mut();
        self.desc_phys = 0;
        self.avail_phys = 0;
        self.used_phys = 0;
        self.driver_avail_idx = 0;
        self.device_used_idx = 0;
        self.buf_phys_base = 0;
        self.buf_virt_base = 0;
        self.buf_stride = 0;
        custody
    }

    pub(crate) fn buf_ptr(&self, idx: u16) -> (*mut u8, u64) {
        let off = idx as usize * self.buf_stride;
        let virt = self.buf_virt_base + off;
        let phys = self.buf_phys_base + off as u64;
        (virt as *mut u8, phys)
    }

    pub(crate) fn flush_cache(&self) {
        let buf_len = self.buf_stride * self.size as usize;
        let (desc_bytes, avail_bytes, used_bytes) = split_ring_bytes(self.size);
        flush_cache_range(self.desc as *const u8, desc_bytes);
        flush_cache_range(self.avail as *const u8, avail_bytes);
        flush_cache_range(self.used as *const u8, used_bytes);
        flush_cache_range(self.buf_virt_base as *const u8, buf_len);
    }
}

impl QueuePairCleanupCustodyV1 {
    pub(crate) fn take_cleanup_pair(
        rx: &mut Queue,
        tx: &mut Queue,
    ) -> core::result::Result<Self, QueueContractFailureV1> {
        // Both checks complete before either queue is mutated. After this
        // point each move is deliberately infallible, so cleanup authority can
        // never be manufactured for only one side of the device generation.
        rx.preflight_cleanup_custody()?;
        tx.preflight_cleanup_custody()?;
        Ok(Self {
            rx: rx.take_cleanup_custody_after_pair_preflight(),
            tx: tx.take_cleanup_custody_after_pair_preflight(),
        })
    }
}

#[inline(always)]
pub(crate) fn clear_net_hdr(buf_ptr: *mut u8) {
    unsafe {
        ptr::write_bytes(buf_ptr, 0, RX_HDR_LEN_MRG);
    }
}

#[cfg(test)]
mod queue_transaction_tests {
    use super::*;

    #[derive(Debug, PartialEq, Eq)]
    struct QueueOwnerStateSnapshotV1 {
        queue_index: u16,
        device_generation: u64,
        size: u16,
        desc: usize,
        avail: usize,
        used: usize,
        desc_phys: u64,
        avail_phys: u64,
        used_phys: u64,
        driver_avail_idx: u16,
        device_used_idx: u16,
        buf_phys_base: u64,
        buf_virt_base: usize,
        buf_stride: usize,
        transactions_ptr: usize,
        transactions_len: usize,
        transactions_capacity: usize,
        transactions: Vec<(
            QueueTransactionPhaseV1,
            u16,
            u16,
            u64,
            u16,
            u32,
            u32,
            QueueDescriptorIdentityV1,
        )>,
        cleanup_custody_taken: bool,
    }

    fn queue_owner_state_snapshot_v1(queue: &Queue) -> QueueOwnerStateSnapshotV1 {
        QueueOwnerStateSnapshotV1 {
            queue_index: queue.queue_index,
            device_generation: queue.device_generation,
            size: queue.size,
            desc: queue.desc as usize,
            avail: queue.avail as usize,
            used: queue.used as usize,
            desc_phys: queue.desc_phys,
            avail_phys: queue.avail_phys,
            used_phys: queue.used_phys,
            driver_avail_idx: queue.driver_avail_idx,
            device_used_idx: queue.device_used_idx,
            buf_phys_base: queue.buf_phys_base,
            buf_virt_base: queue.buf_virt_base,
            buf_stride: queue.buf_stride,
            transactions_ptr: queue.transactions.as_ptr() as usize,
            transactions_len: queue.transactions.len(),
            transactions_capacity: queue.transactions.capacity(),
            transactions: queue
                .transactions
                .iter()
                .map(|transaction| {
                    (
                        transaction.phase,
                        transaction.queue_index,
                        transaction.descriptor_id,
                        transaction.device_generation,
                        transaction.avail_sequence,
                        transaction.min_used_len,
                        transaction.max_used_len,
                        transaction.descriptor,
                    )
                })
                .collect(),
            cleanup_custody_taken: queue.cleanup_custody_taken,
        }
    }

    fn queue_pair_v1() -> (Vec<u64>, Queue, Queue) {
        let mut backing = alloc::vec![0u64; 4 * 1024];
        let mut arena = DmaArena::new(
            backing.as_mut_ptr() as usize,
            0x30_0000,
            backing.len() * core::mem::size_of::<u64>(),
        );
        let rx = Queue::new(&mut arena, 0, 42, 1, 128, 1).expect("RX test queue");
        let tx = Queue::new(&mut arena, 1, 42, 1, 128, 1).expect("TX test queue");
        (backing, rx, tx)
    }

    const fn descriptor() -> QueueDescriptorIdentityV1 {
        QueueDescriptorIdentityV1 {
            addr: 0x1000,
            len: 128,
            flags: 0,
            next: 0,
        }
    }

    const fn descriptor_with_len(len: u32) -> QueueDescriptorIdentityV1 {
        QueueDescriptorIdentityV1 {
            len,
            ..descriptor()
        }
    }

    fn prepared_transaction(transaction: &QueueTransactionV1) -> QueuePublicationIdentityV1 {
        transaction.publication_identity()
    }

    #[test]
    fn notify_error_retains_indeterminate_custody_until_exact_used() {
        let mut transaction = QueueTransactionV1::idle(1, 3, 41);
        transaction
            .prepare(9, 0, 128, descriptor())
            .expect("prepare");
        let publication = prepared_transaction(&transaction);
        transaction.publish(publication).expect("publish");
        transaction
            .notify_indeterminate(publication)
            .expect("indeterminate");
        assert_eq!(transaction.phase, QueueTransactionPhaseV1::Indeterminate);
        assert_eq!(
            transaction.notify_submitted(publication),
            Err(QueueContractFailureV1::InvalidTransition)
        );
        assert_eq!(transaction.phase, QueueTransactionPhaseV1::Indeterminate);
        transaction
            .observe_used(1, 3, 41, 64)
            .expect("exact used closes indeterminate publication");
        assert_eq!(transaction.phase, QueueTransactionPhaseV1::UsedObserved);
        transaction.retire_used().expect("retire");
        assert_eq!(transaction.phase, QueueTransactionPhaseV1::Retired);
        assert_eq!(
            transaction.prepare(10, 0, 128, descriptor()),
            Err(QueueContractFailureV1::DescriptorAlreadyConsumed)
        );
    }

    #[test]
    fn used_before_notify_outcome_is_rejected() {
        let mut transaction = QueueTransactionV1::idle(0, 1, 17);
        transaction
            .prepare(2, 0, 128, descriptor())
            .expect("prepare");
        let publication = prepared_transaction(&transaction);
        transaction.publish(publication).expect("publish");
        assert_eq!(
            transaction.observe_used(0, 1, 17, 64),
            Err(QueueContractFailureV1::InvalidTransition)
        );
        assert_eq!(transaction.phase, QueueTransactionPhaseV1::AvailPublished);
    }

    #[test]
    fn used_identity_and_length_are_validated_before_transition() {
        let mut transaction = QueueTransactionV1::idle(0, 2, 73);
        transaction
            .prepare(4, 12, 1600, descriptor_with_len(1600))
            .expect("prepare");
        let publication = prepared_transaction(&transaction);
        transaction.publish(publication).expect("publish");
        transaction
            .notify_submitted(publication)
            .expect("notify submitted");
        assert_eq!(
            transaction.observe_used(1, 2, 73, 100),
            Err(QueueContractFailureV1::WrongQueue)
        );
        assert_eq!(
            transaction.observe_used(0, 2, 74, 100),
            Err(QueueContractFailureV1::WrongGeneration)
        );
        assert_eq!(
            transaction.observe_used(0, 3, 73, 100),
            Err(QueueContractFailureV1::InvalidDescriptorId)
        );
        assert_eq!(
            transaction.observe_used(0, 2, 73, 1601),
            Err(QueueContractFailureV1::InvalidLength)
        );
        assert_eq!(transaction.phase, QueueTransactionPhaseV1::NotifySubmitted);
    }

    #[test]
    fn used_length_contract_must_fit_descriptor_capacity() {
        let mut transaction = QueueTransactionV1::idle(0, 0, 11);
        assert_eq!(
            transaction.prepare(0, 0, 129, descriptor()),
            Err(QueueContractFailureV1::InvalidLength)
        );
        assert_eq!(transaction.phase, QueueTransactionPhaseV1::Idle);
        assert_eq!(
            transaction.prepare(0, 65, 64, descriptor()),
            Err(QueueContractFailureV1::InvalidLength)
        );
        assert_eq!(transaction.phase, QueueTransactionPhaseV1::Idle);
    }

    #[test]
    fn duplicate_completion_is_rejected() {
        let mut transaction = QueueTransactionV1::idle(0, 0, 5);
        assert_eq!(
            transaction.observe_used(0, 0, 5, 0),
            Err(QueueContractFailureV1::DuplicateCompletion)
        );
        transaction.prepare(0, 0, 0, descriptor()).expect("prepare");
        let publication = prepared_transaction(&transaction);
        transaction.publish(publication).expect("publish");
        transaction
            .notify_submitted(publication)
            .expect("notify submitted");
        transaction.observe_used(0, 0, 5, 0).expect("first used");
        assert_eq!(
            transaction.observe_used(0, 0, 5, 0),
            Err(QueueContractFailureV1::DuplicateCompletion)
        );
    }

    #[test]
    fn descriptor_identity_mismatch_is_rejected() {
        let expected = descriptor();
        assert_eq!(
            validate_descriptor_identity_v1(
                expected,
                QueueDescriptorIdentityV1 {
                    len: expected.len + 1,
                    ..expected
                },
            ),
            Err(QueueContractFailureV1::DescriptorCorrupt)
        );
        let mut transaction = QueueTransactionV1::idle(0, 0, 1);
        assert_eq!(
            transaction.prepare(0, 0, 1, QueueDescriptorIdentityV1 { len: 0, ..expected },),
            Err(QueueContractFailureV1::InvalidLength)
        );
    }

    #[test]
    fn publication_requires_driver_generation_and_exact_shared_readback() {
        assert_eq!(
            validate_avail_publication_readback_v1(7, 6, 2, 2, 8, 8),
            Err(QueueContractFailureV1::AvailIndexMismatch)
        );
        assert_eq!(
            validate_avail_publication_readback_v1(7, 7, 2, 3, 8, 8),
            Err(QueueContractFailureV1::AvailSlotReadbackMismatch)
        );
        assert_eq!(
            validate_avail_publication_readback_v1(7, 7, 2, 2, 8, 9),
            Err(QueueContractFailureV1::AvailIndexReadbackMismatch)
        );
        assert_eq!(
            validate_avail_publication_readback_v1(7, 7, 2, 2, 8, 8),
            Ok(())
        );
    }

    #[test]
    fn publication_and_notify_require_the_exact_identity() {
        let mut transaction = QueueTransactionV1::idle(1, 3, 41);
        transaction
            .prepare(9, 0, 128, descriptor())
            .expect("prepare");
        let exact = transaction.publication_identity();
        let stale = QueuePublicationIdentityV1 {
            avail_sequence: exact.avail_sequence.wrapping_add(1),
            ..exact
        };
        assert_eq!(
            transaction.publish(stale),
            Err(QueueContractFailureV1::PublicationIdentityMismatch)
        );
        transaction.publish(exact).expect("exact publish");
        assert_eq!(
            transaction.notify_submitted(stale),
            Err(QueueContractFailureV1::PublicationIdentityMismatch)
        );
        transaction
            .notify_submitted(exact)
            .expect("exact notify outcome");
    }

    #[test]
    fn only_observed_reset_reopens_a_retired_queue_and_old_receipts_stay_stale() {
        let (_backing, mut rx, _tx) = queue_pair_v1();
        let submit = |queue: &mut Queue| {
            let (_, addr) = queue.buf_ptr(0);
            unsafe {
                ptr::write_volatile(
                    queue.desc_mut(0),
                    VirtqDesc {
                        addr,
                        len: 64,
                        flags: 2,
                        next: 0,
                    },
                );
            }
            let prepared = queue.prepare_descriptor(0, 1, 64).unwrap();
            let publication = queue.publish_prepared(prepared).unwrap();
            queue.record_notify_submitted(publication).unwrap();
            publication
        };
        let first = submit(&mut rx);
        assert!(
            rx.renew_retired_with(|_| panic!("active queue reset"))
                .is_err()
        );
        unsafe {
            ptr::write_volatile(rx.used_ring(), VirtqUsedElem { id: 0, len: 16 });
            ptr::write_volatile(rx.used_idx_ptr(), 1);
        }
        let receipt = rx.observe_next_used().unwrap().unwrap();
        rx.validate_used_receipt_binding(receipt).unwrap();
        rx.retire_used(receipt.descriptor_id).unwrap();
        assert_eq!(
            rx.renew_retired_with(|_| Err(QueueContractFailureV1::QueueResetUnconfirmed)),
            Err(QueueContractFailureV1::QueueResetUnconfirmed)
        );
        assert!(rx.is_incarnation_exhausted());
        assert_eq!(rx.queue_epoch, first.queue_epoch);
        rx.renew_retired_with(|index| {
            assert_eq!(index, 0);
            Ok(())
        })
        .unwrap();
        let second = submit(&mut rx);
        assert_eq!(first.descriptor_id, second.descriptor_id);
        assert_eq!(first.avail_sequence, second.avail_sequence);
        assert_ne!(first.queue_epoch, second.queue_epoch);
        assert!(rx.record_notify_submitted(first).is_err());
        assert!(rx.validate_used_receipt_binding(receipt).is_err());
        assert_eq!(rx.observe_next_used(), Ok(None));
    }

    #[test]
    fn short_used_length_keeps_cursor_unchanged() {
        let mut backing = alloc::vec![0u64; 2 * 1024];
        let mut arena = DmaArena::new(
            backing.as_mut_ptr() as usize,
            0x20_0000,
            backing.len() * core::mem::size_of::<u64>(),
        );
        let mut queue = Queue::new(&mut arena, 0, 9, 1, 128, 1).expect("test queue");
        let (buf_ptr, buf_phys) = queue.buf_ptr(0);
        unsafe {
            ptr::write_volatile(
                queue.desc_mut(0),
                VirtqDesc {
                    addr: buf_phys,
                    len: 128,
                    flags: 2,
                    next: 0,
                },
            );
            ptr::write_bytes(buf_ptr, 0, 128);
        }
        let prepared = queue
            .prepare_descriptor(0, 26, 128)
            .expect("prepare Ethernet-bearing RX descriptor");
        let publication = queue.publish_prepared(prepared).expect("publish");
        queue
            .record_notify_submitted(publication)
            .expect("notify submitted");
        unsafe {
            ptr::write_volatile(queue.used_ring(), VirtqUsedElem { id: 0, len: 25 });
            ptr::write_volatile(queue.used_idx_ptr(), 1);
        }

        assert_eq!(queue.device_used_idx, 0);
        assert_eq!(
            queue.observe_next_used(),
            Err(QueueContractFailureV1::InvalidLength)
        );
        assert_eq!(queue.device_used_idx, 0);
    }

    #[test]
    fn transmit_pressure_observes_completion_before_requesting_a_reset() {
        let (_backing, mut rx, mut tx) = queue_pair_v1();
        assert_eq!(
            rx.retire_completed_tx(1),
            Err(QueueContractFailureV1::WrongQueue)
        );
        let (_, addr) = tx.buf_ptr(0);
        unsafe {
            ptr::write_volatile(
                tx.desc_mut(0),
                VirtqDesc {
                    addr,
                    len: 64,
                    flags: 0,
                    next: 0,
                },
            );
        }
        let prepared = tx.prepare_descriptor(0, 0, 64).unwrap();
        let publication = tx.publish_prepared(prepared).unwrap();
        tx.record_notify_submitted(publication).unwrap();
        assert!(tx.is_full());
        tx.retire_completed_tx(1).unwrap();
        assert!(!tx.is_incarnation_exhausted());
        unsafe {
            ptr::write_volatile(tx.used_ring(), VirtqUsedElem { id: 0, len: 0 });
            ptr::write_volatile(tx.used_idx_ptr(), 1);
        }
        tx.retire_completed_tx(1).unwrap();
        assert!(tx.is_incarnation_exhausted());
        assert!(tx.next_idle_descriptor().is_none());
        tx.renew_retired_with(|index| {
            assert_eq!(index, 1);
            Ok(())
        })
        .unwrap();
        assert_eq!(tx.next_idle_descriptor(), Some(0));
    }

    #[test]
    fn tx_cleanup_pre_taken_leaves_rx_owner_state_exactly_unchanged() {
        let (_backing, mut rx, mut tx) = queue_pair_v1();
        tx.cleanup_custody_taken = true;
        let rx_before = queue_owner_state_snapshot_v1(&rx);
        let tx_before = queue_owner_state_snapshot_v1(&tx);

        assert!(matches!(
            QueuePairCleanupCustodyV1::take_cleanup_pair(&mut rx, &mut tx),
            Err(QueueContractFailureV1::CleanupCustodyAlreadyTaken)
        ));

        assert_eq!(queue_owner_state_snapshot_v1(&rx), rx_before);
        assert_eq!(queue_owner_state_snapshot_v1(&tx), tx_before);
    }

    #[test]
    fn rx_cleanup_pre_taken_leaves_tx_owner_state_exactly_unchanged() {
        let (_backing, mut rx, mut tx) = queue_pair_v1();
        rx.cleanup_custody_taken = true;
        let rx_before = queue_owner_state_snapshot_v1(&rx);
        let tx_before = queue_owner_state_snapshot_v1(&tx);

        assert!(matches!(
            QueuePairCleanupCustodyV1::take_cleanup_pair(&mut rx, &mut tx),
            Err(QueueContractFailureV1::CleanupCustodyAlreadyTaken)
        ));

        assert_eq!(queue_owner_state_snapshot_v1(&rx), rx_before);
        assert_eq!(queue_owner_state_snapshot_v1(&tx), tx_before);
    }

    #[test]
    fn cleanup_pair_moves_exact_queue_incarnation_and_rejects_duplicate() {
        let (_backing, mut rx, mut tx) = queue_pair_v1();
        rx.driver_avail_idx = 7;
        rx.device_used_idx = 5;
        tx.driver_avail_idx = 11;
        tx.device_used_idx = 9;

        let custody = QueuePairCleanupCustodyV1::take_cleanup_pair(&mut rx, &mut tx)
            .expect("pair extraction owns both queue ledgers");
        assert_eq!(custody.rx.queue_index, 0);
        assert_eq!(custody.tx.queue_index, 1);
        assert_eq!(custody.rx.device_generation, 42);
        assert_eq!(custody.tx.device_generation, 42);
        assert_eq!(
            (custody.rx.driver_avail_idx, custody.rx.device_used_idx),
            (7, 5)
        );
        assert_eq!(
            (custody.tx.driver_avail_idx, custody.tx.device_used_idx),
            (11, 9)
        );
        assert_eq!(custody.rx.transactions.len(), 1);
        assert_eq!(custody.tx.transactions.len(), 1);
        for queue in [&rx, &tx] {
            assert!(queue.cleanup_custody_taken);
            assert_eq!(queue.queue_index, u16::MAX);
            assert_eq!(queue.device_generation, 0);
            assert_eq!(queue.size, 0);
            assert!(queue.desc.is_null());
            assert!(queue.avail.is_null());
            assert!(queue.used.is_null());
            assert!(queue.transactions.is_empty());
        }
        let rx_poisoned = queue_owner_state_snapshot_v1(&rx);
        let tx_poisoned = queue_owner_state_snapshot_v1(&tx);

        assert!(matches!(
            QueuePairCleanupCustodyV1::take_cleanup_pair(&mut rx, &mut tx),
            Err(QueueContractFailureV1::CleanupCustodyAlreadyTaken)
        ));
        assert_eq!(queue_owner_state_snapshot_v1(&rx), rx_poisoned);
        assert_eq!(queue_owner_state_snapshot_v1(&tx), tx_poisoned);
    }
}
