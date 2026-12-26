//! Display's explicit initial-export adapter. Copied grant fields are consumed
//! only after the caller supplies the process's sealed, read-only BootInfo.
//! Host-owned pages are copied through volatile reads, never borrowed mutably.

use abi::initial_image_export::InitialImageExportBootGrantV1;
use abi::klog2::{ArtifactAckV1, ArtifactChunkFrameV1, ArtifactStreamDescriptorV1};
use abi::proof::{Digest256, TraceId128};
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use libos_common::artifact_stream::{
    ARTIFACT_STREAM_SPLIT_CURSOR_OFFSET_V2, ARTIFACT_STREAM_SPLIT_LOSS_OFFSET_V2,
    ARTIFACT_STREAM_SPLIT_PAGE_BYTES_V2, ArtifactStreamAckDrainStats,
    ArtifactStreamSplitRecordBytesV2, ArtifactStreamSplitRingBindingV2,
    ArtifactStreamSplitRingErrorV2 as Error, ArtifactStreamSplitRingKindV2 as Kind,
    ArtifactStreamSplitRingSnapshotV2, artifact_stream_descriptor_digest,
    init_split_ring_consumer_page_v2, init_split_ring_producer_page_v2,
};
use libos_common::cap::Capability;
use libos_common::trace::klog2::{KlogArtifactStreamInvalidationReason, KlogRing};
use spin::Mutex;

static ADAPTER: Mutex<Option<Adapter>> = Mutex::new(None);
#[cfg(not(test))]
static INITIALIZATION: spin::Once<Result<bool, &'static str>> = spin::Once::new();

struct Adapter {
    grant: InitialImageExportBootGrantV1,
    projection: Capability,
    stream: Capability,
    ack: Capability,
    record_prod: u64,
    record_cons: u64,
    ack_prod: u64,
    ack_cons: u64,
    record_seq: u64,
    ack_seq: u64,
    next_chunk_seq: Option<u64>,
    record_peer_ready: bool,
    ack_peer_ready: bool,
    failed: bool,
}

#[cfg(not(test))]
pub(super) fn initialize() -> Result<bool, &'static str> {
    *INITIALIZATION.call_once(|| {
        // BOOTINFO_UVA is the initial-image Kernel-sealed mapping, retained for
        // this process lifetime. The syscall PID is independent of the grant.
        let boot = unsafe {
            libos_common::bootinfo::BootInfo::from_ptr(
                libos_common::bootinfo::BOOTINFO_UVA as *const u8,
            )
        }
        .filter(|boot| boot.is_valid_tlv())
        .ok_or("initial_export_bootinfo_invalid")?;
        if !boot.has_abi_feature(abi::version::EXO_ABI_FEATURE_INITIAL_IMAGE_EXPORT_V1) {
            return Ok(false);
        }
        // Reserved services use the native syscall ABI. Linux AArch64 getpid
        // (172) is intentionally not admitted for this process.
        let pid = kagiroi_rt::process::getpid().map_err(|_| "initial_export_pid_unavailable")?;
        let request = libos_common::artifact_stream::display_initial_image_export_request_v1();
        let Some(grant) = unsafe { boot.initial_image_export_grant_v1(&request, pid) }
            .map_err(|_| "initial_export_grant_invalid")?
        else {
            // The feature advertises a Kernel mechanism, not a per-image
            // grant. Direct boot has no creator-requested export. A present
            // invalid grant stays an error and never selects the old path.
            return Ok(false);
        };
        if pid != libos_common::spawn_policy::DISPLAYOS_PID {
            return Err("initial_export_target_invalid");
        }
        let caps = unsafe { boot.cap_array() };
        let mut adapter = Adapter::new(
            grant,
            caps[grant.projection_cap.offset as usize],
            caps[grant.stream_eventtx.offset as usize],
            caps[grant.ack_eventtx.offset as usize],
        );
        if adapter.descriptor(0).stream_id.is_zero() {
            return Err("initial_export_stream_identity_invalid");
        }
        unsafe { adapter.initialize_owned_pages() }
            .map_err(|_| "initial_export_owned_page_invalid")?;
        *ADAPTER.lock() = Some(adapter);
        Ok(true)
    })
}

#[cfg(test)]
pub(super) fn initialize() -> Result<bool, &'static str> {
    // Unit/integration fixtures invoke the actual Adapter methods on owned
    // host pages below; they never dereference a guest BOOTINFO_UVA.
    Ok(false)
}

impl Adapter {
    fn new(
        grant: InitialImageExportBootGrantV1,
        projection: Capability,
        stream: Capability,
        ack: Capability,
    ) -> Self {
        Self {
            grant,
            projection,
            stream,
            ack,
            record_prod: 0,
            record_cons: 0,
            ack_prod: 0,
            ack_cons: 0,
            record_seq: 1,
            ack_seq: 1,
            next_chunk_seq: None,
            record_peer_ready: false,
            ack_peer_ready: false,
            failed: false,
        }
    }

    fn binding(&self, kind: Kind) -> ArtifactStreamSplitRingBindingV2 {
        ArtifactStreamSplitRingBindingV2 {
            kind,
            export_generation: self.grant.export_generation,
            export_identity_digest: self.grant.export_identity_digest,
        }
    }

    /// Only regions 1 and 4 are initialized here. KlogRing owns region 0 and
    /// the existing control-page producer owns region 5. Regions 2/3/6 are
    /// never written by this adapter, including during initialization.
    unsafe fn initialize_owned_pages(&mut self) -> Result<(), Error> {
        for (index, kind, producer) in
            [(1, Kind::Records, true), (4, Kind::Acknowledgements, false)]
        {
            let base = self.grant.regions[index].start_va as usize;
            for offset in 0..ARTIFACT_STREAM_SPLIT_PAGE_BYTES_V2 {
                if unsafe { core::ptr::read_volatile((base + offset) as *const u8) } != 0 {
                    return Err(Error::AlreadyInitialized);
                }
            }
            let mut page = [0u8; ARTIFACT_STREAM_SPLIT_PAGE_BYTES_V2];
            if producer {
                init_split_ring_producer_page_v2(&mut page, self.binding(kind))?;
            } else {
                init_split_ring_consumer_page_v2(&mut page, self.binding(kind))?;
            }
            // Publish magic last, after the immutable header and zero cursor.
            // The host uses the same acquire-magic/then-acquire-cursor rule.
            for (offset, byte) in page.iter().enumerate().skip(4) {
                unsafe { core::ptr::write_volatile((base + offset) as *mut u8, *byte) };
            }
            unsafe { &*(base as *const AtomicU32) }.store(
                u32::from_le_bytes(page[..4].try_into().unwrap()).to_le(),
                Ordering::Release,
            );
        }
        Ok(())
    }

    fn descriptor(&self, chunk_seq_start: u64) -> ArtifactStreamDescriptorV1 {
        // Correlation derives from the token-free export identity; CapTokens
        // stay local and are never serialized to endpoint handoff artifacts.
        let mut id = [0; 16];
        id.copy_from_slice(&self.grant.export_identity_digest.0[..16]);
        let mut descriptor = ArtifactStreamDescriptorV1 {
            schema_version: 1,
            flags: abi::klog2::ARTIFACT_STREAM_DESCRIPTOR_FLAG_CONTROL_PAGE_V1,
            stream_id: TraceId128::from_bytes(id),
            producer_id: self.grant.target_full_pid,
            producer_kind: abi::klog2::KlogProducerKind::DisplayOS as u16,
            chunk_size: abi::klog2::KLOG2_DEFAULT_CHUNK_SIZE,
            ring_base_res_id: self.projection.res_id,
            ring_len: self.grant.regions[0].byte_len as u32,
            doorbell_res_id: self.stream.res_id,
            ack_doorbell_res_id: self.ack.res_id,
            chunk_seq_start,
            max_inflight_chunks: libos_common::trace::klog2::KLOG2_MAX_FROZEN_CHUNK_SLOTS as u16,
            max_fragment_bytes: u16::MAX,
            xchan2_lane: libos_common::xchan2::XChan2LaneId::ArtifactStream.as_raw(),
            xchan2_reserved: 0,
            // Payload protocol identity is unchanged. The explicit grant path
            // selects the version-2 split envelope, never a V1 shared header.
            xchan2_ring_magic: abi::klog2::KLOG2_ARTIFACT_STREAM_RING_MAGIC,
            xchan2_ring_version: abi::klog2::KLOG2_ARTIFACT_STREAM_RING_VERSION_V1,
            descriptor_digest: Digest256::zero(),
        };
        descriptor.descriptor_digest =
            Digest256::from_bytes(artifact_stream_descriptor_digest(&descriptor));
        descriptor
    }

    fn push(&mut self, record: &ArtifactStreamSplitRecordBytesV2) -> Result<(), Error> {
        if self.failed {
            return Err(Error::InvalidEnvelope);
        }
        let result = (|| {
            let producer = unsafe { snapshot_page(self.grant.regions[1].start_va as usize) }?;
            let consumer = unsafe { snapshot_page(self.grant.regions[2].start_va as usize) }?;
            let snapshot = ArtifactStreamSplitRingSnapshotV2::validate(
                &producer,
                &consumer,
                self.binding(Kind::Records),
            )?;
            if snapshot.producer_cursor() != self.record_prod
                || snapshot.consumer_cursor() < self.record_cons
            {
                return Err(Error::InvalidCursor);
            }
            self.record_peer_ready = true;
            self.record_cons = snapshot.consumer_cursor();
            let next_seq = self
                .record_seq
                .checked_add(1)
                .ok_or(Error::CursorExhausted)?;
            let next = snapshot.producer_cursor_after(record)?;
            for (offset, bytes) in snapshot.record_writes(record)? {
                for (index, byte) in bytes.iter().enumerate() {
                    unsafe {
                        core::ptr::write_volatile(
                            (self.grant.regions[1].start_va as usize + offset + index) as *mut u8,
                            *byte,
                        )
                    };
                }
            }
            // All payload copies happen before the sole producer publication.
            unsafe { cursor(self.grant.regions[1].start_va as usize) }
                .store(next.to_le(), Ordering::Release);
            self.record_prod = next;
            self.record_seq = next_seq;
            Ok(())
        })();
        if let Err(error) = result {
            if error != Error::Full && !(error == Error::NotReady && !self.record_peer_ready) {
                self.failed = true;
            }
        }
        result
    }

    fn push_descriptor(&mut self, value: &ArtifactStreamDescriptorV1) -> Result<(), Error> {
        if self.next_chunk_seq.is_some() || *value != self.descriptor(value.chunk_seq_start) {
            self.failed = true;
            return Err(Error::InvalidRecord);
        }
        self.push(&ArtifactStreamSplitRecordBytesV2::descriptor(
            self.record_seq,
            value,
        ))?;
        self.next_chunk_seq = Some(value.chunk_seq_start);
        Ok(())
    }

    fn push_frame(&mut self, value: &ArtifactChunkFrameV1) -> Result<(), Error> {
        if self.next_chunk_seq != Some(value.chunk_seq)
            || value.stream_id != self.descriptor(0).stream_id
            || value.producer_id != self.grant.target_full_pid
            || value.offset != 0
            || value.len != value.total_len
            || value.len == 0
            || value.total_len > abi::klog2::KLOG2_DEFAULT_CHUNK_SIZE
        {
            self.failed = true;
            return Err(Error::InvalidRecord);
        }
        let Some(next) = value.chunk_seq.checked_add(1) else {
            self.failed = true;
            return Err(Error::CursorExhausted);
        };
        self.push(&ArtifactStreamSplitRecordBytesV2::frame(
            self.record_seq,
            value,
        ))?;
        self.next_chunk_seq = Some(next);
        Ok(())
    }

    fn drain_acks(
        &mut self,
        ring: &mut KlogRing<'_>,
        descriptor: &ArtifactStreamDescriptorV1,
        mut record_accepted: impl FnMut(&mut KlogRing<'_>, &ArtifactAckV1) -> bool,
    ) -> ArtifactStreamAckDrainStats {
        let mut stats = ArtifactStreamAckDrainStats::default();
        for _ in 0..libos_common::trace::klog2::KLOG2_MAX_FROZEN_CHUNK_SLOTS {
            if self.failed {
                break;
            }
            let read = (|| {
                let producer = unsafe { snapshot_page(self.grant.regions[3].start_va as usize) }?;
                let consumer = unsafe { snapshot_page(self.grant.regions[4].start_va as usize) }?;
                let snapshot = ArtifactStreamSplitRingSnapshotV2::validate(
                    &producer,
                    &consumer,
                    self.binding(Kind::Acknowledgements),
                )?;
                if snapshot.consumer_cursor() != self.ack_cons
                    || snapshot.producer_cursor() < self.ack_prod
                {
                    return Err(Error::InvalidCursor);
                }
                self.ack_peer_ready = true;
                self.ack_prod = snapshot.producer_cursor();
                snapshot.read_record()
            })();
            let (record, next_cons) = match read {
                Ok(record) => record,
                Err(Error::Empty) => break,
                Err(Error::NotReady) if !self.ack_peer_ready => break,
                Err(_) => {
                    stats.pop_errors += 1;
                    stats.last_error = Some("initial_export_ack_envelope_invalid");
                    self.failed = true;
                    break;
                }
            };
            stats.records_seen += 1;
            stats.ack_records += 1;
            let next_seq = match self.ack_seq.checked_add(1) {
                Some(next) if record.record_seq == self.ack_seq => next,
                _ => {
                    stats.rejected_acks += 1;
                    stats.last_error = Some("initial_export_ack_sequence_invalid");
                    self.failed = true;
                    break;
                }
            };
            let ack = match record.ack() {
                Ok(ack) => ack,
                Err(_) => {
                    stats.decode_errors += 1;
                    stats.last_error = Some("initial_export_ack_decode_invalid");
                    self.failed = true;
                    break;
                }
            };
            if !self.next_chunk_seq.is_some_and(|next| ack.chunk_seq < next)
                || !(0..libos_common::trace::klog2::KLOG2_MAX_FROZEN_CHUNK_SLOTS)
                    .filter_map(|index| ring.frozen_chunk_snapshot(index))
                    .any(|snapshot| snapshot.chunk_seq == ack.chunk_seq)
            {
                stats.rejected_acks += 1;
                stats.last_error = Some("initial_export_ack_unpublished_chunk");
                self.failed = true;
                break;
            }
            // The existing semantic consumer checks stream/PID/chunk/digest
            // and replay before it releases any frozen slot. Never pop first.
            if let Err(error) =
                ring.artifact_accept_host_ack(ack, descriptor.stream_id, descriptor.producer_id)
            {
                stats.rejected_acks += 1;
                stats.last_error = Some(error.as_str());
                self.failed = true;
                break;
            }
            if !record_accepted(ring, &ack) {
                stats.rejected_acks += 1;
                stats.last_error = Some("ack_event_emit_failed");
                self.failed = true;
                break;
            }
            unsafe { cursor(self.grant.regions[4].start_va as usize) }
                .store(next_cons.to_le(), Ordering::Release);
            self.ack_cons = next_cons;
            self.ack_seq = next_seq;
            stats.accepted_acks += 1;
        }
        if self.failed {
            ring.invalidate_artifact_stream_with_event_if_space(
                descriptor.stream_id,
                abi::klog2::ActorId::DisplayOS as u32,
                descriptor.producer_id,
                KlogArtifactStreamInvalidationReason::ProofDataLoss,
            );
        }
        stats
    }
}

unsafe fn cursor(base: usize) -> &'static AtomicU64 {
    unsafe { &*((base + ARTIFACT_STREAM_SPLIT_CURSOR_OFFSET_V2) as *const AtomicU64) }
}

/// Read the publication words atomically and all other bytes into private
/// storage. No Rust reference to a concurrently host-written page escapes.
unsafe fn snapshot_page(base: usize) -> Result<[u8; ARTIFACT_STREAM_SPLIT_PAGE_BYTES_V2], Error> {
    let magic = u32::from_le(unsafe { &*(base as *const AtomicU32) }.load(Ordering::Acquire));
    if magic == 0 {
        return Err(Error::NotReady);
    }
    let published = u64::from_le(unsafe { cursor(base) }.load(Ordering::Acquire));
    let loss = u32::from_le(
        unsafe { &*((base + ARTIFACT_STREAM_SPLIT_LOSS_OFFSET_V2) as *const AtomicU32) }
            .load(Ordering::Acquire),
    );
    let mut bytes = [0u8; ARTIFACT_STREAM_SPLIT_PAGE_BYTES_V2];
    for (offset, byte) in bytes.iter_mut().enumerate().skip(4) {
        if !(ARTIFACT_STREAM_SPLIT_CURSOR_OFFSET_V2..ARTIFACT_STREAM_SPLIT_LOSS_OFFSET_V2 + 4)
            .contains(&offset)
        {
            *byte = unsafe { core::ptr::read_volatile((base + offset) as *const u8) };
        }
    }
    bytes[..4].copy_from_slice(&magic.to_le_bytes());
    bytes[ARTIFACT_STREAM_SPLIT_CURSOR_OFFSET_V2..ARTIFACT_STREAM_SPLIT_CURSOR_OFFSET_V2 + 8]
        .copy_from_slice(&published.to_le_bytes());
    bytes[ARTIFACT_STREAM_SPLIT_LOSS_OFFSET_V2..ARTIFACT_STREAM_SPLIT_LOSS_OFFSET_V2 + 4]
        .copy_from_slice(&loss.to_le_bytes());
    if u32::from_le(unsafe { &*(base as *const AtomicU32) }.load(Ordering::Acquire)) != magic {
        return Err(Error::InvalidEnvelope);
    }
    Ok(bytes)
}

pub(super) fn selected() -> bool {
    ADAPTER.lock().is_some()
}
pub(super) fn failed() -> bool {
    ADAPTER
        .lock()
        .as_ref()
        .is_some_and(|adapter| adapter.failed)
}
pub(super) fn frozen_base() -> Option<usize> {
    ADAPTER
        .lock()
        .as_ref()
        .map(|a| a.grant.regions[0].start_va as usize)
}
pub(super) fn status_base() -> Option<usize> {
    ADAPTER
        .lock()
        .as_ref()
        .map(|a| a.grant.regions[5].start_va as usize)
}
pub(super) fn grant() -> Option<InitialImageExportBootGrantV1> {
    ADAPTER.lock().as_ref().map(|a| a.grant)
}
pub(super) fn doorbells() -> Option<(Capability, Capability)> {
    ADAPTER.lock().as_ref().map(|a| (a.stream, a.ack))
}
pub(super) fn descriptor(chunk_seq_start: u64) -> Option<ArtifactStreamDescriptorV1> {
    ADAPTER
        .lock()
        .as_ref()
        .map(|a| a.descriptor(chunk_seq_start))
}
pub(super) fn push_descriptor(value: &ArtifactStreamDescriptorV1) -> Option<Result<(), Error>> {
    ADAPTER
        .lock()
        .as_mut()
        .map(|adapter| adapter.push_descriptor(value))
}
pub(super) fn push_frame(value: &ArtifactChunkFrameV1) -> Option<Result<(), Error>> {
    ADAPTER
        .lock()
        .as_mut()
        .map(|adapter| adapter.push_frame(value))
}
pub(super) fn drain_acks(
    ring: &mut KlogRing<'_>,
    descriptor: &ArtifactStreamDescriptorV1,
    record_accepted: impl FnMut(&mut KlogRing<'_>, &ArtifactAckV1) -> bool,
) -> Option<ArtifactStreamAckDrainStats> {
    ADAPTER
        .lock()
        .as_mut()
        .map(|adapter| adapter.drain_acks(ring, descriptor, record_accepted))
}

/// Fixed-capacity ordering shared by the actual publisher and wrap regression.
pub(super) fn frames_in_sequence(
    mut frames: [Option<ArtifactChunkFrameV1>;
        libos_common::trace::klog2::KLOG2_MAX_FROZEN_CHUNK_SLOTS],
) -> [Option<ArtifactChunkFrameV1>; libos_common::trace::klog2::KLOG2_MAX_FROZEN_CHUNK_SLOTS] {
    frames.sort_unstable_by_key(|frame| frame.map(|frame| frame.chunk_seq).unwrap_or(u64::MAX));
    frames
}

#[cfg(test)]
mod tests {
    use super::*;
    use libos_common::trace::klog2::KlogAlignedBuffer;

    #[repr(align(4096))]
    struct Page([u8; 4096]);

    // Host-owned aligned byte fixtures only. These do not stand in for Kernel
    // allocation, a sealed BootInfo origin, PFNs, or a runtime acceptance proof.
    fn fixture() -> (std::vec::Vec<Page>, Adapter) {
        let mut pages: std::vec::Vec<_> = (0..134).map(|_| Page([0; 4096])).collect();
        let mut grant = InitialImageExportBootGrantV1 {
            target_full_pid: 2,
            export_generation: 7,
            export_identity_digest: Digest256::from_bytes([0x45; 32]),
            ..InitialImageExportBootGrantV1::default()
        };
        for (index, page) in [0, 128, 129, 130, 131, 132, 133].into_iter().enumerate() {
            grant.regions[index].start_va = pages[page].0.as_mut_ptr() as u64;
            grant.regions[index].byte_len = if index == 0 { 524288 } else { 4096 };
        }
        let cap = |res_id| Capability {
            res_id,
            rights: 0x13,
            mac: 0x1234,
        };
        (
            pages,
            Adapter::new(grant, cap(0x8000_0011), cap(0xd000_0012), cap(0xd000_0013)),
        )
    }

    fn initialize_peer(pages: &mut [Page], adapter: &Adapter) {
        init_split_ring_consumer_page_v2(&mut pages[129].0, adapter.binding(Kind::Records))
            .unwrap();
        init_split_ring_producer_page_v2(
            &mut pages[130].0,
            adapter.binding(Kind::Acknowledgements),
        )
        .unwrap();
    }

    fn emit_and_freeze(ring: &mut KlogRing<'_>) {
        let payload = ArtifactAckV1 {
            stream_id: TraceId128::from_bytes([1; 16]),
            producer_id: 2,
            chunk_seq: ring.chunk_seq(),
            committed_offset: 1,
            payload_digest: Digest256::from_bytes([2; 32]),
            host_commit_seq: 1,
        };
        ring.emit_pod(
            abi::klog2::KlogEventId::ArtifactChunkAcked as u32,
            abi::klog2::ActorId::DisplayOS as u32,
            2,
            1,
            1,
            &payload,
        )
        .unwrap();
        ring.freeze_current_chunk_for_artifact_snapshot().unwrap();
    }

    fn ack_for(frame: ArtifactChunkFrameV1, host_commit_seq: u64) -> ArtifactAckV1 {
        ArtifactAckV1 {
            stream_id: frame.stream_id,
            producer_id: frame.producer_id,
            chunk_seq: frame.chunk_seq,
            committed_offset: frame.total_len,
            payload_digest: frame.payload_digest,
            host_commit_seq,
        }
    }

    fn host_push_ack(adapter: &Adapter, ack: &ArtifactAckV1, record_seq: u64) {
        let base = adapter.grant.regions[3].start_va as usize;
        let producer = unsafe { snapshot_page(base) }.unwrap();
        let consumer =
            unsafe { snapshot_page(adapter.grant.regions[4].start_va as usize) }.unwrap();
        let snapshot = ArtifactStreamSplitRingSnapshotV2::validate(
            &producer,
            &consumer,
            adapter.binding(Kind::Acknowledgements),
        )
        .unwrap();
        let record = ArtifactStreamSplitRecordBytesV2::ack(record_seq, ack);
        let next = snapshot.producer_cursor_after(&record).unwrap();
        for (offset, bytes) in snapshot.record_writes(&record).unwrap() {
            for (index, byte) in bytes.iter().enumerate() {
                unsafe { core::ptr::write_volatile((base + offset + index) as *mut u8, *byte) };
            }
        }
        unsafe { cursor(base) }.store(next.to_le(), Ordering::Release);
    }

    #[test]
    fn initial_export_initialization_writes_only_display_split_pages() {
        let (mut pages, mut adapter) = fixture();
        for index in 0..134 {
            if index != 128 && index != 131 {
                pages[index].0.fill(0x59);
            }
        }
        unsafe { adapter.initialize_owned_pages() }.unwrap();
        for (index, page) in pages.iter().enumerate() {
            if index != 128 && index != 131 {
                assert!(
                    page.0.iter().all(|byte| *byte == 0x59),
                    "foreign page {index} changed"
                );
            }
        }
        let mut peer = [0; 4096];
        init_split_ring_consumer_page_v2(&mut peer, adapter.binding(Kind::Records)).unwrap();
        assert!(
            ArtifactStreamSplitRingSnapshotV2::validate(
                &pages[128].0,
                &peer,
                adapter.binding(Kind::Records)
            )
            .is_ok()
        );
        assert_eq!(
            unsafe { adapter.initialize_owned_pages() },
            Err(Error::AlreadyInitialized)
        );
    }

    #[test]
    fn initial_export_records_publish_body_before_cursor_and_preserve_peer() {
        let (mut pages, mut adapter) = fixture();
        unsafe { adapter.initialize_owned_pages() }.unwrap();
        initialize_peer(&mut pages, &adapter);
        let before_consumer = pages[129].0;
        let descriptor = adapter.descriptor(0);
        adapter.push_descriptor(&descriptor).unwrap();
        let producer =
            unsafe { snapshot_page(adapter.grant.regions[1].start_va as usize) }.unwrap();
        let consumer =
            unsafe { snapshot_page(adapter.grant.regions[2].start_va as usize) }.unwrap();
        let snapshot = ArtifactStreamSplitRingSnapshotV2::validate(
            &producer,
            &consumer,
            adapter.binding(Kind::Records),
        )
        .unwrap();
        let (record, next) = snapshot.read_record().unwrap();
        assert_eq!(record.record_seq, 1);
        assert_eq!(record.descriptor().unwrap(), descriptor);
        assert_eq!(snapshot.producer_cursor(), next);
        assert_eq!(adapter.record_seq, 2);
        assert_eq!(pages[129].0, before_consumer);
    }

    #[test]
    fn initial_export_ack_acceptance_precedes_consumer_cursor_and_credit_is_digest_bound() {
        for bad_digest in [false, true] {
            let (mut pages, mut adapter) = fixture();
            unsafe { adapter.initialize_owned_pages() }.unwrap();
            initialize_peer(&mut pages, &adapter);
            let mut active = std::boxed::Box::new(KlogAlignedBuffer::<65536>::zeroed());
            let frozen = unsafe {
                core::slice::from_raw_parts_mut(
                    adapter.grant.regions[0].start_va as *mut u8,
                    524288,
                )
            };
            let mut ring = KlogRing::init_v2_with_frozen_chunks(
                active.as_mut_slice(),
                frozen,
                65536,
                2,
                abi::klog2::KlogProducerKind::DisplayOS,
                0,
            )
            .unwrap();
            emit_and_freeze(&mut ring);
            let descriptor = adapter.descriptor(0);
            adapter.push_descriptor(&descriptor).unwrap();
            let frame = ring
                .artifact_publish_frame(descriptor.stream_id, 2, 0)
                .unwrap();
            adapter.push_frame(&frame).unwrap();
            let mut ack = ack_for(frame, 1);
            if bad_digest {
                ack.payload_digest.0[0] ^= 1;
            }
            host_push_ack(&adapter, &ack, 1);
            let consumer_base = adapter.grant.regions[4].start_va as usize;
            let producer_before = pages[130].0;
            let mut callbacks = 0;
            let stats = adapter.drain_acks(&mut ring, &descriptor, |ring, _| {
                callbacks += 1;
                assert_eq!(
                    ring.frozen_chunk_count(),
                    0,
                    "semantic acceptance already released exact credit"
                );
                assert_eq!(
                    unsafe { cursor(consumer_base) }.load(Ordering::Acquire),
                    0,
                    "consumer must still be unchanged during accepted-event callback"
                );
                true
            });
            assert_eq!(
                pages[130].0, producer_before,
                "guest never writes AckProducer"
            );
            if bad_digest {
                assert_eq!(callbacks, 0);
                assert_eq!(stats.accepted_acks, 0);
                assert_eq!(ring.frozen_chunk_count(), 1);
                assert_eq!(unsafe { cursor(consumer_base) }.load(Ordering::Acquire), 0);
                assert!(ring.artifact_stream_status().invalidated);
            } else {
                assert_eq!(callbacks, 1);
                assert_eq!(stats.accepted_acks, 1);
                assert!(unsafe { cursor(consumer_base) }.load(Ordering::Acquire) > 0);
                assert_eq!(ring.frozen_chunk_count(), 0);
            }
        }
    }

    #[test]
    fn initial_export_ack_rejects_sequence_identity_loss_and_unpublished_chunks_without_cursor() {
        for mutation in 0..6 {
            let (mut pages, mut adapter) = fixture();
            unsafe { adapter.initialize_owned_pages() }.unwrap();
            initialize_peer(&mut pages, &adapter);
            let mut active = std::boxed::Box::new(KlogAlignedBuffer::<65536>::zeroed());
            let frozen = unsafe {
                core::slice::from_raw_parts_mut(
                    adapter.grant.regions[0].start_va as *mut u8,
                    524288,
                )
            };
            let mut ring = KlogRing::init_v2_with_frozen_chunks(
                active.as_mut_slice(),
                frozen,
                65536,
                2,
                abi::klog2::KlogProducerKind::DisplayOS,
                0,
            )
            .unwrap();
            emit_and_freeze(&mut ring);
            let descriptor = adapter.descriptor(0);
            adapter.push_descriptor(&descriptor).unwrap();
            let frame = ring
                .artifact_publish_frame(descriptor.stream_id, 2, 0)
                .unwrap();
            if mutation != 5 {
                adapter.push_frame(&frame).unwrap();
            }
            let mut ack = ack_for(frame, 1);
            if mutation == 1 {
                ack.producer_id = 3;
            }
            if mutation == 2 {
                ack.stream_id.0[0] ^= 1;
            }
            host_push_ack(&adapter, &ack, if mutation == 0 { 2 } else { 1 });
            if mutation == 3 {
                pages[130].0[32] ^= 1;
            }
            if mutation == 4 {
                pages[130].0[ARTIFACT_STREAM_SPLIT_LOSS_OFFSET_V2] = 1;
            }
            let stats = adapter.drain_acks(&mut ring, &descriptor, |_, _| {
                panic!("invalid ACK reached callback")
            });
            assert_eq!(stats.accepted_acks, 0);
            assert_eq!(ring.frozen_chunk_count(), 1);
            assert_eq!(adapter.ack_cons, 0);
            assert_eq!(
                unsafe { cursor(adapter.grant.regions[4].start_va as usize) }
                    .load(Ordering::Acquire),
                0
            );
            assert!(ring.artifact_stream_status().invalidated);
        }
    }

    #[test]
    fn initial_export_ack_event_failure_and_replay_never_advance_unaccepted_records() {
        for event_ok in [false, true] {
            let (mut pages, mut adapter) = fixture();
            unsafe { adapter.initialize_owned_pages() }.unwrap();
            initialize_peer(&mut pages, &adapter);
            let mut active = std::boxed::Box::new(KlogAlignedBuffer::<65536>::zeroed());
            let frozen = unsafe {
                core::slice::from_raw_parts_mut(
                    adapter.grant.regions[0].start_va as *mut u8,
                    524288,
                )
            };
            let mut ring = KlogRing::init_v2_with_frozen_chunks(
                active.as_mut_slice(),
                frozen,
                65536,
                2,
                abi::klog2::KlogProducerKind::DisplayOS,
                0,
            )
            .unwrap();
            emit_and_freeze(&mut ring);
            let descriptor = adapter.descriptor(0);
            adapter.push_descriptor(&descriptor).unwrap();
            let frame = ring
                .artifact_publish_frame(descriptor.stream_id, 2, 0)
                .unwrap();
            adapter.push_frame(&frame).unwrap();
            let ack = ack_for(frame, 1);
            host_push_ack(&adapter, &ack, 1);
            let stats = adapter.drain_acks(&mut ring, &descriptor, |_, _| event_ok);
            if event_ok {
                assert_eq!(stats.accepted_acks, 1);
                let consumed = adapter.ack_cons;
                host_push_ack(&adapter, &ack, 2);
                let replay =
                    adapter.drain_acks(&mut ring, &descriptor, |_, _| panic!("replay callback"));
                assert_eq!(replay.accepted_acks, 0);
                assert_eq!(adapter.ack_cons, consumed);
            } else {
                // Semantic ACK succeeded but its structured event did not:
                // invalidate permanently and do not advertise cursor progress.
                assert_eq!(stats.last_error, Some("ack_event_emit_failed"));
                assert_eq!(adapter.ack_cons, 0);
            }
            assert!(adapter.failed);
            assert!(ring.artifact_stream_status().invalidated);
        }
    }

    #[test]
    fn initial_export_not_ready_and_full_preserve_publication_cursors_and_sequences() {
        let (mut pages, mut adapter) = fixture();
        unsafe { adapter.initialize_owned_pages() }.unwrap();
        let descriptor = adapter.descriptor(0);
        assert_eq!(adapter.push_descriptor(&descriptor), Err(Error::NotReady));
        assert_eq!((adapter.record_prod, adapter.record_seq), (0, 1));
        assert!(!adapter.failed);
        initialize_peer(&mut pages, &adapter);
        adapter.push_descriptor(&descriptor).unwrap();
        let record = ArtifactStreamSplitRecordBytesV2::descriptor(2, &descriptor);
        while adapter.push(&record).is_ok() {}
        let (prod, seq) = (adapter.record_prod, adapter.record_seq);
        assert_eq!(adapter.push(&record), Err(Error::Full));
        assert_eq!((adapter.record_prod, adapter.record_seq), (prod, seq));
        assert!(!adapter.failed);
        pages[129].0
            [ARTIFACT_STREAM_SPLIT_CURSOR_OFFSET_V2..ARTIFACT_STREAM_SPLIT_CURSOR_OFFSET_V2 + 8]
            .copy_from_slice(&(prod + 8).to_le_bytes());
        assert_eq!(adapter.push(&record), Err(Error::InvalidCursor));
        assert!(adapter.failed);
    }

    #[test]
    fn initial_export_actual_frozen_slot_wrap_publishes_all_ready_chunks_in_sequence() {
        let (mut pages, mut adapter) = fixture();
        unsafe { adapter.initialize_owned_pages() }.unwrap();
        initialize_peer(&mut pages, &adapter);
        let mut active = std::boxed::Box::new(KlogAlignedBuffer::<65536>::zeroed());
        let frozen = unsafe {
            core::slice::from_raw_parts_mut(adapter.grant.regions[0].start_va as *mut u8, 524288)
        };
        let mut ring = KlogRing::init_v2_with_frozen_chunks(
            active.as_mut_slice(),
            frozen,
            65536,
            2,
            abi::klog2::KlogProducerKind::DisplayOS,
            0,
        )
        .unwrap();
        let descriptor = adapter.descriptor(0);
        adapter.push_descriptor(&descriptor).unwrap();
        for _ in 0..8 {
            emit_and_freeze(&mut ring);
        }
        for seq in 0..7 {
            let frame = ring
                .artifact_publish_frame(descriptor.stream_id, 2, seq)
                .unwrap();
            adapter.push_frame(&frame).unwrap();
            host_push_ack(&adapter, &ack_for(frame, seq + 1), seq + 1);
            assert_eq!(
                adapter
                    .drain_acks(&mut ring, &descriptor, |_, _| true)
                    .accepted_acks,
                1
            );
        }
        for _ in 0..7 {
            emit_and_freeze(&mut ring);
        }
        assert_eq!(ring.frozen_chunk_snapshot(0).unwrap().chunk_seq, 8);
        assert_eq!(ring.frozen_chunk_snapshot(7).unwrap().chunk_seq, 7);
        let physical = core::array::from_fn(|index| {
            ring.frozen_chunk_snapshot(index).and_then(|snapshot| {
                ring.artifact_publish_frame(descriptor.stream_id, 2, snapshot.chunk_seq)
            })
        });
        let sorted = frames_in_sequence(physical);
        assert_eq!(
            sorted.map(|frame| frame.unwrap().chunk_seq),
            [7, 8, 9, 10, 11, 12, 13, 14]
        );
        for frame in sorted.into_iter().flatten() {
            adapter.push_frame(&frame).unwrap();
        }
        assert_eq!(adapter.next_chunk_seq, Some(15));
        assert!(!adapter.failed);
    }
}
