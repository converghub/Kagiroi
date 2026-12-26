#[cfg(feature = "gio-proxy-diagnostic")]
pub(crate) mod gio_transport;
mod presentable_surface_publication;
pub(crate) use presentable_surface_publication::{
    ArtifactStreamPublishedChunkIdentity, PresentableSurfaceArtifactPublication,
    drive_presentable_surface_closure_publication,
};

use crate::util::sync::Mutex;
use abi::klog2::{
    ARTIFACT_STREAM_CONTROL_PAGE_BYTES_V1, ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_BACKPRESSURE,
    ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_COMPLETE,
    ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_COMPLETION_ALLOWED,
    ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_COMPLETION_DEFERRED,
    ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_FORCE_FREEZE_PENDING,
    ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_INVALIDATED,
    ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_SLOT_IDENTITIES_PENDING,
    ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_OFFSET_V1, ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1,
    ARTIFACT_STREAM_CONTROL_PAGE_SLOT_FLAG_OCCUPIED, ARTIFACT_STREAM_CONTROL_PAGE_SLOTS_OFFSET_V1,
    ARTIFACT_STREAM_CONTROL_PAGE_STATIC_OFFSET_V1, ARTIFACT_STREAM_CONTROL_PAGE_VERSION_V1,
    ActorId, ArtifactAckV1, ArtifactChunkFrameV1, ArtifactStreamControlPageDynamicV1,
    ArtifactStreamControlPageSlotV1, ArtifactStreamControlPageStaticV1, ArtifactStreamDescriptorV1,
    KLOG2_DEFAULT_CHUNK_SIZE, KlogAppEffectEdge, KlogDisplayFrameDigestV1, KlogEventId,
    KlogGuestCodexAuthProjectionLifecycleV1, KlogGuestCodexTaskLifecycleV1,
    KlogGuestCommandCompletedV1, KlogGuestCommandInvalidatedV1,
    KlogGuestCommandLinuxCompatProvenanceV1, KlogGuestCommandOutputChunkV1,
    KlogGuestCommandPlannedV1, KlogGuestCommandSpawnedV1, KlogPresentableSurfaceProcessEdge,
    KlogPresentableSurfaceSchedulerDecision, KlogProducerKind, KlogShellCommandEdge,
    KlogWaylandEdge, KlogWaylandWindowReady, ProofAuthority,
};
#[cfg(test)]
use abi::klog2::{
    ARTIFACT_STREAM_DESCRIPTOR_FLAG_CONTROL_PAGE_V1, KLOG2_ARTIFACT_STREAM_RING_MAGIC,
    KLOG2_ARTIFACT_STREAM_RING_VERSION_V1,
};
use abi::mapping_lease::{
    MappingLeaseBoundV1, MappingLeaseInvalidatedV1, validate_mapping_lease_bound_v1,
    validate_mapping_lease_invalidated_v1,
};
use abi::proof::{Correlation128, Digest256, TraceId128};
use core::cell::UnsafeCell;
use core::fmt::Write;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use libos_common::artifact_stream::{
    ArtifactStreamAckDrainStats, ArtifactStreamRecordKind, ArtifactStreamRecordV1,
    ArtifactStreamSharedRingError, artifact_stream_control_page_producer_generation,
    artifact_stream_control_page_static_binding_digest, artifact_stream_descriptor_digest,
    init_shared_ring as init_artifact_stream_shared_ring, pop_record as pop_artifact_stream_record,
    push_descriptor_record as push_artifact_stream_descriptor_record,
    push_frame_record as push_artifact_stream_frame_record, shared_ring_drops_total,
    shared_ring_invalid_records_total, shared_ring_ready,
};
use libos_common::cap::Capability;
#[cfg(test)]
use libos_common::cap::Rights;
use libos_common::eventtx;
use libos_common::spawn_policy;
use libos_common::trace::klog2::{
    KLOG2_MAX_FROZEN_CHUNK_SLOTS, KlogAlignedBuffer, KlogArtifactStreamInvalidationReason,
    KlogClock, KlogEmitError, KlogPod, KlogRing,
};
#[cfg(test)]
use libos_common::xchan2::XChan2LaneId;
use libos_common::xchan2::{
    XChan2EndpointV2, XChan2EndpointV2Binding, artifact_stream_endpoint_v2,
};
use sha2::{Digest, Sha256};

mod artifact_stream_control_page;
mod artifact_stream_control_page_integration;
mod initial_export;
mod snapshot_freeze_request;

const DISPLAYOS_KLOG2_BUFFER_SIZE: usize = KLOG2_DEFAULT_CHUNK_SIZE as usize;
const DISPLAYOS_KLOG2_FROZEN_SLOT_COUNT: usize = KLOG2_MAX_FROZEN_CHUNK_SLOTS;
// The fixed GPU reader persists and ACKs one chunk at a time. Leave the
// remaining slots available for natural rotations during the Wayland burst.
const REQUESTED_SNAPSHOT_LIMIT: usize = if cfg!(any(
    feature = "dawn-virgl-motion",
    feature = "dawn-virgl-shared"
)) {
    1
} else {
    KLOG2_MAX_FROZEN_CHUNK_SLOTS
};
const DISPLAYOS_KLOG2_FROZEN_BUFFER_SIZE: usize =
    DISPLAYOS_KLOG2_BUFFER_SIZE * DISPLAYOS_KLOG2_FROZEN_SLOT_COUNT;
const DISPLAYOS_ARTIFACT_STREAM_SCHEMA_VERSION: u16 = 1;
#[cfg(test)]
const DISPLAYOS_ARTIFACT_STREAM_RING_RES_ID: u32 = 0x6002_0001;
#[cfg(test)]
const DISPLAYOS_ARTIFACT_STREAM_DOORBELL_RES_ID: u32 = 0xD002_0002;
#[cfg(test)]
const DISPLAYOS_ARTIFACT_STREAM_ACK_DOORBELL_RES_ID: u32 = 0xD002_0003;
const DISPLAYOS_ARTIFACT_STREAM_RECORD_RING_SIZE: usize = 4096;
const DISPLAYOS_ARTIFACT_STREAM_RECORD_RING_WORDS: usize =
    DISPLAYOS_ARTIFACT_STREAM_RECORD_RING_SIZE.div_ceil(core::mem::size_of::<u64>());
const DISPLAYOS_ARTIFACT_STREAM_MAX_INFLIGHT: u16 = KLOG2_MAX_FROZEN_CHUNK_SLOTS as u16;
#[cfg(test)]
const DISPLAYOS_ARTIFACT_STREAM_HOST_PAGE_SIZE: usize = 4096;
const DISPLAYOS_ARTIFACT_STREAM_HANDOFF_BUFFER_SIZE: usize = 4096;
const DISPLAYOS_ARTIFACT_STREAM_DOORBELL_BLOCKED_DIAGNOSTIC_V1: &[u8] =
    b"{\"schema\":\"kagiroi.displayos.artifact_stream.doorbell_blocked.v1\",\"role\":\"diagnostic_fallback\",\"acceptance_eligible\":false,\"release_proof\":false,\"blocked\":true,\"blocking_reason\":\"eventtx_pair_atomic_create_unavailable\"}";
const DISPLAYOS_ARTIFACT_STREAM_STATUS_REFRESH_TICKS: usize = 32;
const LOG_MESH_FRAGMENT_BYTES: usize = 256;
const LOG_MESH_FRAGMENT_RECORDS_PER_TICK: usize = 1;

struct KlogBuffer<const N: usize>(UnsafeCell<KlogAlignedBuffer<N>>);

// DisplayOS owns this ring as a single producer. The mutex also serializes
// debug drains/dumps so they cannot observe a partially committed event.
unsafe impl<const N: usize> Sync for KlogBuffer<N> {}

static INIT: AtomicBool = AtomicBool::new(false);
// This is the stream-epoch lower bound. It must not follow the live ring
// cursor when descriptor/status publication happens after chunks were frozen.
static ARTIFACT_STREAM_CHUNK_SEQ_START: AtomicU64 = AtomicU64::new(u64::MAX);
static LOG_MESH_DRAIN_OFFSET: AtomicUsize = AtomicUsize::new(0);
static LOG_MESH_DRAIN_CHUNK_SEQ: AtomicUsize = AtomicUsize::new(usize::MAX);
static LOG_MESH_DRAIN_GENERATION: AtomicUsize = AtomicUsize::new(0);
// The active producer buffer stays private. The explicit initial-export path
// uses its Kernel-retained FrozenPayload; unadvertised/V1 callers retain the
// link-time frozen slab. Neither path exposes live remapping.
static BUFFER: KlogBuffer<DISPLAYOS_KLOG2_BUFFER_SIZE> =
    KlogBuffer(UnsafeCell::new(KlogAlignedBuffer::<
        DISPLAYOS_KLOG2_BUFFER_SIZE,
    >::zeroed()));
static FROZEN_BUFFER: KlogBuffer<DISPLAYOS_KLOG2_FROZEN_BUFFER_SIZE> =
    KlogBuffer(UnsafeCell::new(KlogAlignedBuffer::<
        DISPLAYOS_KLOG2_FROZEN_BUFFER_SIZE,
    >::zeroed()));
static RING: Mutex<Option<KlogRing<'static>>> = Mutex::new(None);
static DISPLAYOS_KLOG_CLOCK: DisplayOsKlogClock = DisplayOsKlogClock;

#[repr(align(4096))]
struct ArtifactStreamRecordBuffer<const N: usize>(UnsafeCell<[u64; N]>);

unsafe impl<const N: usize> Sync for ArtifactStreamRecordBuffer<N> {}

#[repr(align(64))]
struct ArtifactStreamHandoffBuffer<const N: usize>(UnsafeCell<[u8; N]>);

unsafe impl<const N: usize> Sync for ArtifactStreamHandoffBuffer<N> {}

static ARTIFACT_STREAM_RECORD_RING_INIT: AtomicBool = AtomicBool::new(false);
static ARTIFACT_STREAM_RECORD_SEQ: AtomicUsize = AtomicUsize::new(1);
static ARTIFACT_STREAM_LAST_PUBLISHED_CHUNK: Mutex<Option<ArtifactStreamPublishedChunkIdentity>> =
    Mutex::new(None);
// Existing V1 callers retain these process-lifetime static record/ACK rings.
// The explicit surface-capture path uses separate producer/consumer pages from its grant.
static ARTIFACT_STREAM_RECORD_RING: ArtifactStreamRecordBuffer<
    DISPLAYOS_ARTIFACT_STREAM_RECORD_RING_WORDS,
> = ArtifactStreamRecordBuffer(UnsafeCell::new(
    [0u64; DISPLAYOS_ARTIFACT_STREAM_RECORD_RING_WORDS],
));
static ARTIFACT_STREAM_ACK_RECORD_RING_INIT: AtomicBool = AtomicBool::new(false);
static ARTIFACT_STREAM_ACK_RECORD_SEQ: AtomicUsize = AtomicUsize::new(1);
static ARTIFACT_STREAM_ACK_RECORD_RING: ArtifactStreamRecordBuffer<
    DISPLAYOS_ARTIFACT_STREAM_RECORD_RING_WORDS,
> = ArtifactStreamRecordBuffer(UnsafeCell::new(
    [0u64; DISPLAYOS_ARTIFACT_STREAM_RECORD_RING_WORDS],
));
static ARTIFACT_STREAM_DESCRIPTOR_PUBLISHED: AtomicBool = AtomicBool::new(false);
static ARTIFACT_STREAM_COMPLETED: AtomicBool = AtomicBool::new(false);
static ARTIFACT_STREAM_ACK_FRONTIER_EXPORTED: AtomicBool = AtomicBool::new(false);
static ARTIFACT_STREAM_TERMINAL_ACK_OBSERVED: AtomicBool = AtomicBool::new(false);
static ARTIFACT_STREAM_COMPLETION_DEFERRED: AtomicBool = AtomicBool::new(true);
static ARTIFACT_STREAM_COMPLETION_ALLOWED: AtomicBool = AtomicBool::new(false);
static ARTIFACT_STREAM_STATUS_EMITTED: AtomicBool = AtomicBool::new(false);
static ARTIFACT_STREAM_STATUS_EMIT_TICK: AtomicUsize = AtomicUsize::new(0);
static ARTIFACT_STREAM_FORCE_FREEZE_REQUESTS: AtomicUsize = AtomicUsize::new(0);
static ARTIFACT_STREAM_ACCEPTED_ACK_PROGRESS: AtomicUsize = AtomicUsize::new(0);
static ARTIFACT_STREAM_HANDOFF_BUFFER: ArtifactStreamHandoffBuffer<
    DISPLAYOS_ARTIFACT_STREAM_HANDOFF_BUFFER_SIZE,
> = ArtifactStreamHandoffBuffer(UnsafeCell::new(
    [0u8; DISPLAYOS_ARTIFACT_STREAM_HANDOFF_BUFFER_SIZE],
));
static ARTIFACT_STREAM_HANDOFF_LEN: AtomicUsize = AtomicUsize::new(0);
static ARTIFACT_STREAM_DOORBELL_BLOCKED_DIAGNOSTIC_PUBLISHED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, PartialEq, Eq)]
struct ArtifactStreamDoorbellPair {
    stream: Capability,
    ack: Capability,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ArtifactStreamDoorbellPairError {
    PairAtomicCreateUnavailable,
}

struct DisplayOsKlogClock;

impl KlogClock for DisplayOsKlogClock {
    fn counter(&self) -> u64 {
        crate::orchestrator::monotonic_ms()
    }
}

pub(crate) fn init() -> Result<(), KlogEmitError> {
    if INIT.load(Ordering::Acquire) {
        return Ok(());
    }
    let mut slot = RING.lock();
    if let Some(ring) = slot.as_ref() {
        let _ = ARTIFACT_STREAM_CHUNK_SEQ_START.compare_exchange(
            u64::MAX,
            ring.chunk_seq(),
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        INIT.store(true, Ordering::Release);
        return Ok(());
    }
    if initial_export::initialize().is_err() {
        let _ = persist_artifact_stream_handoff_lines(&[
            b"{\"schema\":\"kagiroi.displayos.artifact_stream.initial_export_blocked.v1\",\"role\":\"diagnostic_fallback\",\"acceptance_eligible\":false,\"release_proof\":false,\"blocked\":true,\"blocking_reason\":\"sealed_initial_export_invalid\"}",
        ]);
        return Err(KlogEmitError::BufferTooSmall);
    }
    unsafe {
        // Only the Display-written FrozenPayload is borrowed by KlogRing.
        // Host-written split pages never enter a shared mutable Rust slice.
        let frozen = match initial_export::frozen_base() {
            Some(base) => {
                core::slice::from_raw_parts_mut(base as *mut u8, DISPLAYOS_KLOG2_FROZEN_BUFFER_SIZE)
            }
            None => (*FROZEN_BUFFER.0.get()).as_mut_slice(),
        };
        let ring = KlogRing::init_v2_with_frozen_chunks_and_clock(
            (*BUFFER.0.get()).as_mut_slice(),
            frozen,
            DISPLAYOS_KLOG2_BUFFER_SIZE,
            ActorId::DisplayOS as u32,
            KlogProducerKind::DisplayOS,
            &DISPLAYOS_KLOG_CLOCK,
        )?;
        ARTIFACT_STREAM_CHUNK_SEQ_START.store(ring.chunk_seq(), Ordering::Release);
        *slot = Some(ring);
    }
    INIT.store(true, Ordering::Release);
    Ok(())
}

#[inline(always)]
fn with_ring<T>(f: impl FnOnce(&mut KlogRing<'static>) -> T) -> Option<T> {
    if !INIT.load(Ordering::Relaxed) {
        let _ = init();
    }
    if !INIT.load(Ordering::Acquire) {
        return None;
    }
    let mut slot = RING.lock();
    slot.as_mut().map(f)
}

fn artifact_stream_record_ring_base() -> usize {
    unsafe { (*ARTIFACT_STREAM_RECORD_RING.0.get()).as_mut_ptr() as usize }
}

fn artifact_stream_record_ring_ready() -> bool {
    if !ARTIFACT_STREAM_RECORD_RING_INIT.load(Ordering::Acquire) {
        let base = artifact_stream_record_ring_base();
        if init_artifact_stream_shared_ring(base, DISPLAYOS_ARTIFACT_STREAM_RECORD_RING_SIZE)
            .is_err()
        {
            return false;
        }
        ARTIFACT_STREAM_RECORD_SEQ.store(1, Ordering::Release);
        ARTIFACT_STREAM_RECORD_RING_INIT.store(true, Ordering::Release);
    }
    shared_ring_ready(artifact_stream_record_ring_base())
}

fn artifact_stream_next_record_seq() -> u64 {
    ARTIFACT_STREAM_RECORD_SEQ.fetch_add(1, Ordering::Relaxed) as u64
}

fn artifact_stream_frame_already_published(frame: &ArtifactChunkFrameV1) -> bool {
    artifact_stream_snapshot_already_published(ArtifactStreamPublishedChunkIdentity::from_frame(
        frame,
    ))
}

fn artifact_stream_snapshot_already_published(
    snapshot: ArtifactStreamPublishedChunkIdentity,
) -> bool {
    presentable_surface_publication::snapshot_already_published(
        snapshot,
        *ARTIFACT_STREAM_LAST_PUBLISHED_CHUNK.lock(),
    )
}

fn artifact_stream_mark_frame_published(frame: &ArtifactChunkFrameV1) {
    *ARTIFACT_STREAM_LAST_PUBLISHED_CHUNK.lock() =
        Some(ArtifactStreamPublishedChunkIdentity::from_frame(frame));
}

fn artifact_stream_push_descriptor_record(descriptor: &ArtifactStreamDescriptorV1) -> bool {
    if let Some(result) = initial_export::push_descriptor(descriptor) {
        return result.is_ok();
    }
    if !artifact_stream_record_ring_ready() {
        return false;
    }
    push_artifact_stream_descriptor_record(
        artifact_stream_record_ring_base(),
        artifact_stream_next_record_seq(),
        descriptor,
    )
    .is_ok()
}

fn artifact_stream_push_frame_record(frame: &ArtifactChunkFrameV1) -> bool {
    if let Some(result) = initial_export::push_frame(frame) {
        return result.is_ok();
    }
    if !artifact_stream_record_ring_ready() {
        return false;
    }
    push_artifact_stream_frame_record(
        artifact_stream_record_ring_base(),
        artifact_stream_next_record_seq(),
        frame,
    )
    .is_ok()
}

fn artifact_stream_ack_record_ring_base() -> usize {
    unsafe { (*ARTIFACT_STREAM_ACK_RECORD_RING.0.get()).as_mut_ptr() as usize }
}

fn artifact_stream_ack_record_ring_ready() -> bool {
    if !ARTIFACT_STREAM_ACK_RECORD_RING_INIT.load(Ordering::Acquire) {
        let base = artifact_stream_ack_record_ring_base();
        if init_artifact_stream_shared_ring(base, DISPLAYOS_ARTIFACT_STREAM_RECORD_RING_SIZE)
            .is_err()
        {
            return false;
        }
        ARTIFACT_STREAM_ACK_RECORD_SEQ.store(1, Ordering::Release);
        ARTIFACT_STREAM_ACK_RECORD_RING_INIT.store(true, Ordering::Release);
    }
    shared_ring_ready(artifact_stream_ack_record_ring_base())
}

fn artifact_stream_record_ring_drop_count() -> u32 {
    if initial_export::selected() {
        return 0;
    }
    if !artifact_stream_record_ring_ready() {
        return 0;
    }
    shared_ring_drops_total(artifact_stream_record_ring_base())
}

fn artifact_stream_ack_record_ring_drop_count() -> u32 {
    if initial_export::selected() {
        return 0;
    }
    if !artifact_stream_ack_record_ring_ready() {
        return 0;
    }
    shared_ring_drops_total(artifact_stream_ack_record_ring_base())
}

fn artifact_stream_record_ring_invalid_count() -> u32 {
    if initial_export::selected() {
        return u32::from(initial_export::failed());
    }
    if !artifact_stream_record_ring_ready() {
        return 0;
    }
    shared_ring_invalid_records_total(artifact_stream_record_ring_base())
}

fn artifact_stream_ack_record_ring_invalid_count() -> u32 {
    if initial_export::selected() {
        return u32::from(initial_export::failed());
    }
    if !artifact_stream_ack_record_ring_ready() {
        return 0;
    }
    shared_ring_invalid_records_total(artifact_stream_ack_record_ring_base())
}

#[cfg(not(test))]
fn artifact_stream_doorbell_pair_exact()
-> Result<ArtifactStreamDoorbellPair, ArtifactStreamDoorbellPairError> {
    if let Some((stream, ack)) = initial_export::doorbells() {
        return Ok(ArtifactStreamDoorbellPair { stream, ack });
    }
    // `event_create` publishes one live EventTx at a time, but no typed
    // user-facing EventTx destroy/rollback or pair-atomic create contract is
    // available. Starting the first create would therefore leak authority if
    // the second create failed. Keep the producer disabled until that exact
    // lifecycle prerequisite exists; generic revoke is not an EventTx custody
    // substitute.
    Err(ArtifactStreamDoorbellPairError::PairAtomicCreateUnavailable)
}

#[cfg(test)]
fn artifact_stream_doorbell_pair_exact()
-> Result<ArtifactStreamDoorbellPair, ArtifactStreamDoorbellPairError> {
    let rights = (Rights::R | Rights::W | Rights::S).bits();
    Ok(ArtifactStreamDoorbellPair {
        stream: Capability {
            res_id: DISPLAYOS_ARTIFACT_STREAM_DOORBELL_RES_ID,
            rights,
            mac: 0xDA11_0002,
        },
        ack: Capability {
            res_id: DISPLAYOS_ARTIFACT_STREAM_ACK_DOORBELL_RES_ID,
            rights,
            mac: 0xDA11_0003,
        },
    })
}

fn artifact_stream_doorbell_pair() -> Option<ArtifactStreamDoorbellPair> {
    match artifact_stream_doorbell_pair_exact() {
        Ok(pair) => Some(pair),
        Err(error) => {
            if !ARTIFACT_STREAM_DOORBELL_BLOCKED_DIAGNOSTIC_PUBLISHED.swap(true, Ordering::AcqRel) {
                let _ = persist_artifact_stream_handoff_lines(&[
                    artifact_stream_doorbell_pair_error_diagnostic(error),
                ]);
            }
            None
        }
    }
}

fn artifact_stream_doorbell_pair_error_diagnostic(
    error: ArtifactStreamDoorbellPairError,
) -> &'static [u8] {
    match error {
        ArtifactStreamDoorbellPairError::PairAtomicCreateUnavailable => {
            DISPLAYOS_ARTIFACT_STREAM_DOORBELL_BLOCKED_DIAGNOSTIC_V1
        }
    }
}

fn artifact_stream_doorbell_pair_has_authority(pair: ArtifactStreamDoorbellPair) -> bool {
    pair.stream.res_id != 0
        && pair.stream.rights != 0
        && pair.stream.mac != 0
        && pair.ack.res_id != 0
        && pair.ack.rights != 0
        && pair.ack.mac != 0
        && pair.stream.res_id != pair.ack.res_id
}

fn artifact_stream_signal(cap: Capability) -> bool {
    eventtx::event_id_of(&cap) != 0 && eventtx::event_signal(&cap).is_ok()
}

fn artifact_stream_frozen_ring_base() -> usize {
    if let Some(base) = initial_export::frozen_base() {
        return base;
    }
    unsafe { (*FROZEN_BUFFER.0.get()).as_mut_slice().as_ptr() as usize }
}

fn artifact_stream_trace_id_as_u128(stream_id: TraceId128) -> u128 {
    u128::from_be_bytes(stream_id.0)
}

fn artifact_stream_id_for_doorbell_pair(pair: ArtifactStreamDoorbellPair) -> TraceId128 {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.displayos.klog2.presentable_surface.artifact_stream.v2\0");
    hasher.update(spawn_policy::DISPLAYOS_PID.to_le_bytes());
    hasher.update(pair.stream.res_id.to_le_bytes());
    hasher.update(pair.stream.rights.to_le_bytes());
    hasher.update(pair.stream.mac.to_le_bytes());
    hasher.update(pair.ack.res_id.to_le_bytes());
    hasher.update(pair.ack.rights.to_le_bytes());
    hasher.update(pair.ack.mac.to_le_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    TraceId128::from_bytes(bytes)
}

fn artifact_stream_id() -> Option<TraceId128> {
    if let Some(descriptor) = initial_export::descriptor(0) {
        return Some(descriptor.stream_id);
    }
    artifact_stream_doorbell_pair()
        .filter(|pair| artifact_stream_doorbell_pair_has_authority(*pair))
        .map(artifact_stream_id_for_doorbell_pair)
}

fn artifact_stream_descriptor_for_ring_with_start(
    ring: &KlogRing<'_>,
    chunk_seq_start: u64,
) -> Option<ArtifactStreamDescriptorV1> {
    #[cfg(not(test))]
    {
        if let Some(descriptor) = initial_export::descriptor(chunk_seq_start) {
            return Some(descriptor);
        }
        let _ = (ring, chunk_seq_start);
        let _ = artifact_stream_doorbell_pair();
        // Phase 4 intentionally has no production ring authority.  A
        // descriptor becomes constructible only after Phase 5 supplies the
        // typed protected-ring receipt; a GenericFs resource ID is never a
        // compatibility substitute.
        None
    }
    #[cfg(test)]
    {
        artifact_stream_descriptor_for_ring_with_start_and_pair(
            ring,
            chunk_seq_start,
            artifact_stream_doorbell_pair(),
        )
    }
}

#[cfg(test)]
fn artifact_stream_descriptor_for_ring_with_start_and_pair(
    ring: &KlogRing<'_>,
    chunk_seq_start: u64,
    doorbells: Option<ArtifactStreamDoorbellPair>,
) -> Option<ArtifactStreamDescriptorV1> {
    let doorbells = doorbells?;
    if !artifact_stream_doorbell_pair_has_authority(doorbells) {
        return None;
    }
    let mut descriptor = ArtifactStreamDescriptorV1 {
        schema_version: DISPLAYOS_ARTIFACT_STREAM_SCHEMA_VERSION,
        flags: ARTIFACT_STREAM_DESCRIPTOR_FLAG_CONTROL_PAGE_V1,
        stream_id: artifact_stream_id_for_doorbell_pair(doorbells),
        producer_id: spawn_policy::DISPLAYOS_PID,
        producer_kind: KlogProducerKind::DisplayOS as u16,
        chunk_size: DISPLAYOS_KLOG2_BUFFER_SIZE as u32,
        ring_base_res_id: DISPLAYOS_ARTIFACT_STREAM_RING_RES_ID,
        ring_len: DISPLAYOS_KLOG2_FROZEN_BUFFER_SIZE as u32,
        doorbell_res_id: doorbells.stream.res_id,
        ack_doorbell_res_id: doorbells.ack.res_id,
        chunk_seq_start,
        max_inflight_chunks: DISPLAYOS_ARTIFACT_STREAM_MAX_INFLIGHT,
        max_fragment_bytes: DISPLAYOS_KLOG2_BUFFER_SIZE.min(u16::MAX as usize) as u16,
        xchan2_lane: XChan2LaneId::ArtifactStream.as_raw(),
        xchan2_reserved: 0,
        xchan2_ring_magic: KLOG2_ARTIFACT_STREAM_RING_MAGIC,
        xchan2_ring_version: KLOG2_ARTIFACT_STREAM_RING_VERSION_V1,
        descriptor_digest: Digest256::zero(),
    };
    descriptor.descriptor_digest =
        Digest256::from_bytes(artifact_stream_descriptor_digest(&descriptor));
    Some(descriptor)
}

fn artifact_stream_descriptor_for_ring(ring: &KlogRing<'_>) -> Option<ArtifactStreamDescriptorV1> {
    #[cfg(not(test))]
    let chunk_seq_start = {
        let captured = ARTIFACT_STREAM_CHUNK_SEQ_START.load(Ordering::Acquire);
        if captured == u64::MAX {
            // with_ring initializes the singleton first. Keep this fallback
            // non-panicking for bootstrap diagnostics without mutating epoch
            // authority at descriptor publication time.
            ring.chunk_seq()
        } else {
            captured
        }
    };
    #[cfg(test)]
    let chunk_seq_start = 0;
    artifact_stream_descriptor_for_ring_with_start(ring, chunk_seq_start)
}

fn artifact_stream_endpoint_authority_for_descriptor(
    descriptor: &ArtifactStreamDescriptorV1,
) -> Option<(XChan2EndpointV2, XChan2EndpointV2)> {
    let pair = artifact_stream_doorbell_pair()?;
    if !artifact_stream_doorbell_pair_has_authority(pair) {
        return None;
    }
    Some(artifact_stream_endpoint_authority_for_descriptor_and_pair(
        descriptor, pair,
    ))
}

fn artifact_stream_endpoint_authority_for_descriptor_and_pair(
    descriptor: &ArtifactStreamDescriptorV1,
    pair: ArtifactStreamDoorbellPair,
) -> (XChan2EndpointV2, XChan2EndpointV2) {
    let stream = artifact_stream_endpoint_v2(XChan2EndpointV2Binding {
        trace_id: artifact_stream_trace_id_as_u128(descriptor.stream_id),
        doorbell_res_id: pair.stream.res_id,
        doorbell_rights: pair.stream.rights,
        doorbell_mac: pair.stream.mac,
        lease_res_id: pair.ack.res_id,
        lease_epoch: eventtx::event_id_of(&pair.ack).max(1) as u64,
        lease_expiry_tick: 0,
        ring_base_uva: artifact_stream_frozen_ring_base() as u64,
        ring_len: descriptor.ring_len,
        max_inflight: descriptor.max_inflight_chunks as u32,
    });
    let ack = artifact_stream_endpoint_v2(XChan2EndpointV2Binding {
        trace_id: artifact_stream_trace_id_as_u128(descriptor.stream_id),
        doorbell_res_id: pair.ack.res_id,
        doorbell_rights: pair.ack.rights,
        doorbell_mac: pair.ack.mac,
        lease_res_id: pair.stream.res_id,
        lease_epoch: eventtx::event_id_of(&pair.stream).max(1) as u64,
        lease_expiry_tick: 0,
        ring_base_uva: artifact_stream_ack_record_ring_base() as u64,
        ring_len: DISPLAYOS_ARTIFACT_STREAM_RECORD_RING_SIZE as u32,
        max_inflight: descriptor.max_inflight_chunks as u32,
    });
    (stream, ack)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ArtifactStreamPublishTickResult {
    emitted: usize,
    frames_published: usize,
    required_snapshot_published: bool,
}

fn publish_artifact_stream_tick() -> usize {
    // The sealed artifact transport has its own pages and peer readiness.
    // Diagnostic log-mesh availability cannot gate its publisher.
    with_ring(|ring| publish_artifact_stream_tick_with_ring(ring, None))
        .map(|result| result.emitted)
        .unwrap_or(0)
}

/// One publish tick for a process that is about to exit. Returns whether this
/// tick published a chunk, and whether every frozen chunk has been
/// acknowledged by a reader and released. Accepted acknowledgements are
/// reflected in the status page before returning.
pub(crate) fn artifact_stream_handoff_tick() -> (bool, bool) {
    let published = publish_artifact_stream_tick() != 0;
    let _ = take_artifact_stream_accepted_ack_progress_since_last_check();
    (
        published,
        with_ring(|ring| ring.frozen_chunk_count() == 0).unwrap_or(true),
    )
}

pub(crate) fn artifact_stream_descriptor_published() -> bool {
    ARTIFACT_STREAM_DESCRIPTOR_PUBLISHED.load(Ordering::Acquire)
}

pub(crate) fn request_artifact_stream_snapshot_freeze() {
    if ARTIFACT_STREAM_COMPLETED.load(Ordering::Acquire) {
        return;
    }
    if let Err(reason) = artifact_stream_control_page_integration::increment_force_freeze_request()
    {
        let _ = with_ring(|ring| {
            if let Some(descriptor) = artifact_stream_descriptor_for_ring(ring) {
                emit_artifact_stream_status_error_line(&descriptor, reason);
            }
        });
        return;
    }
    let completion_deferred = artifact_stream_completion_deferred_pending();
    let _ = with_ring(|ring| {
        let Some(descriptor) = artifact_stream_descriptor_for_ring(ring) else {
            return;
        };
        if !completion_deferred && ring.frozen_chunk_count() < KLOG2_MAX_FROZEN_CHUNK_SLOTS {
            let _ = ring.freeze_current_chunk_for_artifact_snapshot();
        }
        if let Err(reason) = artifact_stream_control_page_integration::publish(
            &descriptor,
            ring,
            [ArtifactStreamControlPageSlotV1::default();
                ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1],
        ) {
            emit_artifact_stream_status_error_line(&descriptor, reason);
        }
    });
}

fn record_artifact_stream_accepted_ack_progress(accepted_acks: u32) {
    let accepted_acks = accepted_acks as usize;
    if accepted_acks == 0 {
        return;
    }
    ARTIFACT_STREAM_TERMINAL_ACK_OBSERVED.store(true, Ordering::Release);
    let _ = ARTIFACT_STREAM_ACCEPTED_ACK_PROGRESS.fetch_update(
        Ordering::AcqRel,
        Ordering::Acquire,
        |current| Some(current.saturating_add(accepted_acks)),
    );
}

pub(crate) fn take_artifact_stream_accepted_ack_progress_since_last_check() -> usize {
    let progress = ARTIFACT_STREAM_ACCEPTED_ACK_PROGRESS.swap(0, Ordering::AcqRel);
    if progress != 0 {
        artifact_stream_control_page_integration::refresh_if_initialized();
    }
    progress
}

fn freeze_artifact_stream_ack_event_frontier_if_ready(
    ring: &mut KlogRing<'_>,
    accepted_acks: u32,
) -> bool {
    if accepted_acks == 0
        || ARTIFACT_STREAM_ACK_FRONTIER_EXPORTED.load(Ordering::Acquire)
        || ARTIFACT_STREAM_COMPLETED.load(Ordering::Acquire)
        || ring.frozen_chunk_count() >= KLOG2_MAX_FROZEN_CHUNK_SLOTS
    {
        return false;
    }
    if ring.freeze_current_chunk_for_artifact_snapshot().is_some() {
        ARTIFACT_STREAM_ACK_FRONTIER_EXPORTED.store(true, Ordering::Release);
        true
    } else {
        false
    }
}

pub(crate) fn publish_presentable_surface_runtime_artifact_stream_snapshot()
-> PresentableSurfaceArtifactPublication {
    with_ring(publish_presentable_surface_runtime_artifact_stream_snapshot_with_ring)
        .unwrap_or_default()
}

/// Whether a presentable-surface replay can take its snapshot now (see
/// `KlogRing::artifact_snapshot_ready`); both replay paths wait on it.
pub(crate) fn presentable_surface_artifact_snapshot_ready() -> bool {
    with_ring(|ring| {
        ring.artifact_snapshot_ready(ARTIFACT_STREAM_COMPLETED.load(Ordering::Acquire))
    })
    .unwrap_or(false)
}

pub(crate) fn resume_presentable_surface_artifact_stream_snapshot(
    snapshot: ArtifactStreamPublishedChunkIdentity,
) -> PresentableSurfaceArtifactPublication {
    with_ring(|ring| resume_presentable_surface_artifact_stream_snapshot_with_ring(ring, snapshot))
        .unwrap_or_default()
}

fn resume_presentable_surface_artifact_stream_snapshot_with_ring(
    ring: &mut KlogRing<'static>,
    snapshot: ArtifactStreamPublishedChunkIdentity,
) -> PresentableSurfaceArtifactPublication {
    let Some(descriptor) = artifact_stream_descriptor_for_ring(ring) else {
        return PresentableSurfaceArtifactPublication::default();
    };
    let retained_frame = ring.artifact_publish_frame(
        descriptor.stream_id,
        descriptor.producer_id,
        snapshot.chunk_seq,
    );
    let identity_matches = snapshot.stream_id == descriptor.stream_id
        && snapshot.producer_id == descriptor.producer_id
        && retained_frame.as_ref().map_or_else(
            || artifact_stream_snapshot_already_published(snapshot),
            |frame| ArtifactStreamPublishedChunkIdentity::from_frame(frame) == snapshot,
        );
    if !identity_matches {
        return PresentableSurfaceArtifactPublication {
            retained_snapshot: Some(snapshot),
            invalidated: true,
            ..PresentableSurfaceArtifactPublication::default()
        };
    }
    let result = publish_artifact_stream_tick_with_ring(ring, Some(snapshot));
    PresentableSurfaceArtifactPublication {
        emitted: result.emitted,
        frames_published: result.frames_published,
        required_snapshot_published: artifact_stream_snapshot_already_published(snapshot),
        retained_snapshot: Some(snapshot),
        invalidated: ring.artifact_stream_status().invalidated,
        invalidation_event_emitted: false,
    }
}

pub(crate) fn defer_artifact_stream_completion_until_ready() {
    ARTIFACT_STREAM_COMPLETION_DEFERRED.store(true, Ordering::Release);
    artifact_stream_control_page_integration::refresh_if_initialized();
}

mod dawn_completion;
use dawn_completion::*;
static DAWN_PROGRAM_EVIDENCE: AtomicU32 = AtomicU32::new(0);

fn allow_dawn_program_completion(evidence: u32) {
    if cfg!(any(
        feature = "dawn-virgl-shared",
        feature = "dawn-virgl-motion"
    )) && dawn_program_reached_terminal(&DAWN_PROGRAM_EVIDENCE, evidence)
    {
        ARTIFACT_STREAM_COMPLETION_ALLOWED.store(true, Ordering::Release);
        artifact_stream_control_page_integration::refresh_if_initialized();
    }
}

pub(crate) fn allow_artifact_stream_completion() {
    if cfg!(any(
        feature = "dawn-virgl-shared",
        feature = "dawn-virgl-motion"
    )) {
        allow_dawn_program_completion(DAWN_PROGRAM_TERMINAL_REQUEST);
    } else {
        ARTIFACT_STREAM_COMPLETION_ALLOWED.store(true, Ordering::Release);
        artifact_stream_control_page_integration::refresh_if_initialized();
    }
}

#[cfg(test)]
pub(crate) fn set_artifact_stream_completion_state_for_test(
    deferred: bool,
    allowed: bool,
    completed: bool,
) {
    ARTIFACT_STREAM_COMPLETION_DEFERRED.store(deferred, Ordering::Release);
    ARTIFACT_STREAM_COMPLETION_ALLOWED.store(allowed, Ordering::Release);
    ARTIFACT_STREAM_COMPLETED.store(completed, Ordering::Release);
}

#[cfg(test)]
pub(crate) fn artifact_stream_completion_allowed_for_test() -> bool {
    ARTIFACT_STREAM_COMPLETION_ALLOWED.load(Ordering::Acquire)
}

fn artifact_stream_completion_deferred_pending() -> bool {
    ARTIFACT_STREAM_COMPLETION_DEFERRED.load(Ordering::Acquire)
        && !ARTIFACT_STREAM_COMPLETION_ALLOWED.load(Ordering::Acquire)
}

fn publish_presentable_surface_runtime_artifact_stream_snapshot_with_ring(
    ring: &mut KlogRing<'static>,
) -> PresentableSurfaceArtifactPublication {
    let Some(descriptor) = artifact_stream_descriptor_for_ring(ring) else {
        return PresentableSurfaceArtifactPublication::default();
    };
    if ARTIFACT_STREAM_COMPLETED.load(Ordering::Acquire) {
        let result = publish_artifact_stream_tick_with_ring(ring, None);
        return PresentableSurfaceArtifactPublication {
            emitted: result.emitted,
            frames_published: result.frames_published,
            required_snapshot_published: false,
            retained_snapshot: None,
            invalidated: ring.artifact_stream_status().invalidated,
            invalidation_event_emitted: false,
        };
    }
    let ack_stats = drain_displayos_artifact_stream_ack_records_for_descriptor(ring, &descriptor);
    let ack_emitted = ack_stats.accepted_acks as usize;
    if ring.artifact_snapshot_freeze_blocked_by_backpressure() {
        let control_page_published = artifact_stream_control_page_integration::publish(
            &descriptor,
            ring,
            [ArtifactStreamControlPageSlotV1::default();
                ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1],
        );
        match control_page_published {
            Ok(_) => {
                let status_due = !ARTIFACT_STREAM_STATUS_EMITTED.load(Ordering::Acquire)
                    || artifact_stream_status_refresh_due();
                if status_due {
                    match emit_artifact_stream_status_line(ring, &descriptor) {
                        Ok(()) => ARTIFACT_STREAM_STATUS_EMITTED.store(true, Ordering::Release),
                        Err(reason) => emit_artifact_stream_status_error_line(&descriptor, reason),
                    }
                }
            }
            Err(reason) => emit_artifact_stream_status_error_line(&descriptor, reason),
        }
        emit_artifact_stream_status_error_line(
            &descriptor,
            "frozen_slot_backpressure_waiting_for_host_ack",
        );
        return PresentableSurfaceArtifactPublication {
            emitted: ack_emitted,
            frames_published: 0,
            required_snapshot_published: false,
            retained_snapshot: None,
            invalidated: ring.artifact_stream_status().invalidated,
            invalidation_event_emitted: false,
        };
    }
    let required_snapshot = if ring.frozen_chunk_count() < REQUESTED_SNAPSHOT_LIMIT {
        ring.freeze_current_chunk_for_artifact_snapshot()
    } else {
        None
    };
    let required_snapshot_identity = required_snapshot.and_then(|snapshot| {
        ring.artifact_publish_frame(
            descriptor.stream_id,
            spawn_policy::DISPLAYOS_PID,
            snapshot.chunk_seq,
        )
        .map(|frame| ArtifactStreamPublishedChunkIdentity::from_frame(&frame))
    });

    let result = publish_artifact_stream_tick_with_ring(ring, required_snapshot_identity);
    PresentableSurfaceArtifactPublication {
        emitted: ack_emitted.saturating_add(result.emitted),
        frames_published: result.frames_published,
        required_snapshot_published: result.required_snapshot_published,
        retained_snapshot: required_snapshot_identity,
        invalidated: ring.artifact_stream_status().invalidated,
        invalidation_event_emitted: false,
    }
}

fn publish_artifact_stream_tick_with_ring(
    ring: &mut KlogRing<'static>,
    required_snapshot: Option<ArtifactStreamPublishedChunkIdentity>,
) -> ArtifactStreamPublishTickResult {
    let mut emitted = 0usize;
    let mut frames_published = 0usize;
    let mut required_snapshot_published = false;
    let Some(descriptor) = artifact_stream_descriptor_for_ring(ring) else {
        return ArtifactStreamPublishTickResult::default();
    };
    let descriptor_record_written = if !ARTIFACT_STREAM_DESCRIPTOR_PUBLISHED.load(Ordering::Acquire)
    {
        // A split peer may not have initialized its own page yet. Only a
        // successful record publication closes this one-shot descriptor.
        if !artifact_stream_push_descriptor_record(&descriptor) {
            if initial_export::failed() {
                ring.invalidate_artifact_stream_with_event_if_space(
                    descriptor.stream_id,
                    ActorId::DisplayOS as u32,
                    descriptor.producer_id,
                    KlogArtifactStreamInvalidationReason::ProofDataLoss,
                );
            }
            let _ = artifact_stream_control_page_integration::publish(
                &descriptor,
                ring,
                [ArtifactStreamControlPageSlotV1::default();
                    ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1],
            );
            return ArtifactStreamPublishTickResult::default();
        }
        ARTIFACT_STREAM_DESCRIPTOR_PUBLISHED.store(true, Ordering::Release);
        let _ = ring.emit_pod(
            KlogEventId::ArtifactStreamOpened as u32,
            ActorId::DisplayOS as u32,
            spawn_policy::DISPLAYOS_PID,
            descriptor.chunk_seq_start,
            descriptor.chunk_seq_start,
            &descriptor,
        );
        let _ = ring.emit_pod(
            KlogEventId::ArtifactStreamDescriptorVerified as u32,
            ActorId::DisplayOS as u32,
            spawn_policy::DISPLAYOS_PID,
            descriptor.chunk_seq_start,
            descriptor.chunk_seq_start,
            &descriptor,
        );
        true
    } else {
        false
    };
    if descriptor_record_written {
        emitted = emitted.saturating_add(1);
        if let Some(pair) = artifact_stream_doorbell_pair() {
            let _ = artifact_stream_signal(pair.stream);
        }
    }

    let ack_stats = drain_displayos_artifact_stream_ack_records_for_descriptor(ring, &descriptor);
    emitted = emitted.saturating_add(ack_stats.accepted_acks as usize);
    if ARTIFACT_STREAM_COMPLETED.load(Ordering::Acquire) && ring.frozen_chunk_count() == 0 {
        let _ = artifact_stream_control_page_integration::publish(
            &descriptor,
            ring,
            [ArtifactStreamControlPageSlotV1::default();
                ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1],
        );
        return ArtifactStreamPublishTickResult {
            emitted,
            frames_published,
            required_snapshot_published,
        };
    }
    let ack_event_frontier_frozen =
        freeze_artifact_stream_ack_event_frontier_if_ready(ring, ack_stats.accepted_acks);

    if complete_artifact_stream_after_acks_if_ready(&descriptor, ring, ack_stats.accepted_acks) {
        emitted = emitted.saturating_add(1);
        if let Err(reason) = artifact_stream_control_page_integration::publish(
            &descriptor,
            ring,
            [ArtifactStreamControlPageSlotV1::default();
                ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1],
        ) {
            emit_artifact_stream_status_error_line(&descriptor, reason);
            emitted = emitted.saturating_add(1);
        }
        return ArtifactStreamPublishTickResult {
            emitted,
            frames_published,
            required_snapshot_published,
        };
    }

    let completion_deferred = artifact_stream_completion_deferred_pending();
    let stream_completed = ARTIFACT_STREAM_COMPLETED.load(Ordering::Acquire);
    let auto_freeze = !completion_deferred && ring.frozen_chunk_count() == 0;
    if !stream_completed && !ack_event_frontier_frozen && auto_freeze {
        let _ = ring.freeze_current_chunk_for_artifact_snapshot();
    }
    // A force-freeze request stays latched until a tick can serve it; a tick
    // with every frozen slot occupied no longer drops it.
    let _ = snapshot_freeze_request::service_snapshot_freeze_requests(
        &ARTIFACT_STREAM_FORCE_FREEZE_REQUESTS,
        ring,
        stream_completed,
        !ack_event_frontier_frozen,
        REQUESTED_SNAPSHOT_LIMIT,
    );
    let mut control_page_slots =
        [ArtifactStreamControlPageSlotV1::default(); ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1];
    let mut frames = [None; KLOG2_MAX_FROZEN_CHUNK_SLOTS];
    for slot_index in 0..KLOG2_MAX_FROZEN_CHUNK_SLOTS {
        let Some(snapshot) = ring.frozen_chunk_snapshot(slot_index) else {
            continue;
        };
        let Some(frame) = ring.artifact_publish_frame(
            descriptor.stream_id,
            spawn_policy::DISPLAYOS_PID,
            snapshot.chunk_seq,
        ) else {
            continue;
        };
        if slot_index < ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1 {
            control_page_slots[slot_index] =
                artifact_stream_control_page_integration::slot_from_frame(&frame);
        }
        frames[slot_index] = Some(frame);
    }
    // Publish the frozen identities before any frame's release cursor makes
    // them visible to the host. A failed status publication cannot expose a
    // frame whose coherent slot identity the peer has not yet received.
    if let Err(reason) =
        artifact_stream_control_page_integration::publish(&descriptor, ring, control_page_slots)
    {
        emit_artifact_stream_status_error_line(&descriptor, reason);
        return ArtifactStreamPublishTickResult {
            emitted: emitted.saturating_add(1),
            frames_published,
            required_snapshot_published,
        };
    }
    // Physical slots are reused independently of sequence order after ACKs.
    // Publish in sequence and stop on backpressure before any later frame.
    for frame in initial_export::frames_in_sequence(frames)
        .into_iter()
        .flatten()
    {
        if artifact_stream_frame_already_published(&frame) {
            continue;
        }
        let frame_identity = ArtifactStreamPublishedChunkIdentity::from_frame(&frame);
        if artifact_stream_push_frame_record(&frame) {
            artifact_stream_mark_frame_published(&frame);
            emitted = emitted.saturating_add(1);
            frames_published = frames_published.saturating_add(1);
            if required_snapshot == Some(frame_identity) {
                required_snapshot_published = true;
            }
            if !ARTIFACT_STREAM_COMPLETED.load(Ordering::Acquire) {
                let _ = ring.emit_pod(
                    KlogEventId::ArtifactChunkPublished as u32,
                    ActorId::DisplayOS as u32,
                    spawn_policy::DISPLAYOS_PID,
                    frame.chunk_seq,
                    frame.chunk_seq,
                    &frame,
                );
            }
        } else {
            break;
        }
    }
    if initial_export::failed() {
        ring.invalidate_artifact_stream_with_event_if_space(
            descriptor.stream_id,
            ActorId::DisplayOS as u32,
            descriptor.producer_id,
            KlogArtifactStreamInvalidationReason::ProofDataLoss,
        );
    }
    let control_page_publish_error =
        artifact_stream_control_page_integration::publish(&descriptor, ring, control_page_slots)
            .err();

    if artifact_stream_status_refresh_due() {
        let status_result = match control_page_publish_error {
            Some(reason) => Err(reason),
            None => emit_artifact_stream_status_line(ring, &descriptor),
        };
        match status_result {
            Ok(()) => {
                ARTIFACT_STREAM_STATUS_EMITTED.store(true, Ordering::Release);
                emitted = emitted.saturating_add(1);
            }
            Err(reason) => {
                emit_artifact_stream_status_error_line(&descriptor, reason);
                emitted = emitted.saturating_add(1);
            }
        }
    }
    ArtifactStreamPublishTickResult {
        emitted,
        frames_published,
        required_snapshot_published,
    }
}

fn complete_artifact_stream_after_acks_if_ready(
    descriptor: &ArtifactStreamDescriptorV1,
    ring: &mut KlogRing<'_>,
    accepted_acks: u32,
) -> bool {
    // The notification is advisory: after exact closure publication, its
    // consumer may have retired. Only retained bytes and actual ACK custody
    // gate completion; the completion chunk still needs its own host ACK.
    if !presentable_surface_publication::completion_ready(
        !artifact_stream_completion_deferred_pending(),
        accepted_acks != 0 || ARTIFACT_STREAM_TERMINAL_ACK_OBSERVED.load(Ordering::Acquire),
        ring.frozen_chunk_count(),
        ARTIFACT_STREAM_COMPLETED.load(Ordering::Acquire),
        ring.artifact_stream_status().invalidated,
    ) {
        return false;
    }
    // Nothing the run asked for is pending: observe the bounded idle window
    // first, so its result reaches the host in this same stream.
    #[cfg(feature = "task-permit-runner")]
    if !crate::runtime::idle_window::completion_allowed() {
        return false;
    }
    let status = ring.artifact_stream_status();
    let ack = ArtifactAckV1 {
        stream_id: descriptor.stream_id,
        producer_id: spawn_policy::DISPLAYOS_PID,
        chunk_seq: status.active_chunk_seq,
        committed_offset: status.active_committed_offset,
        payload_digest: Digest256::zero(),
        host_commit_seq: 0,
    };
    if ring
        .emit_pod(
            KlogEventId::ArtifactStreamCompleted as u32,
            ActorId::DisplayOS as u32,
            spawn_policy::DISPLAYOS_PID,
            status.active_chunk_seq,
            status.active_chunk_seq,
            &ack,
        )
        .is_err()
    {
        return false;
    }
    if ring.freeze_current_chunk_for_artifact_snapshot().is_none() {
        return false;
    }
    ARTIFACT_STREAM_COMPLETED.store(true, Ordering::Release);
    ARTIFACT_STREAM_TERMINAL_ACK_OBSERVED.store(false, Ordering::Release);
    true
}

fn artifact_stream_status_refresh_due() -> bool {
    let tick = ARTIFACT_STREAM_STATUS_EMIT_TICK.fetch_add(1, Ordering::AcqRel);
    tick == 0 || tick.is_multiple_of(DISPLAYOS_ARTIFACT_STREAM_STATUS_REFRESH_TICKS)
}

fn drain_displayos_artifact_stream_ack_records_for_descriptor(
    ring: &mut KlogRing<'_>,
    descriptor: &ArtifactStreamDescriptorV1,
) -> ArtifactStreamAckDrainStats {
    let ack_stats = if let Some(stats) =
        initial_export::drain_acks(ring, descriptor, |ring, ack| {
            // The terminal chunk's ACK still advances the exact guest cursor,
            // but emitting another KLog2 ACK after Completed would create
            // unacknowledged active data and make status.complete impossible.
            ARTIFACT_STREAM_COMPLETED.load(Ordering::Acquire)
                || emit_displayos_artifact_ack_event(
                    ring,
                    KlogEventId::ArtifactChunkAcked as u32,
                    ack,
                )
        }) {
        stats
    } else {
        let _ = artifact_stream_ack_record_ring_ready();
        drain_displayos_artifact_stream_ack_records_into_klog_ring(
            artifact_stream_ack_record_ring_base(),
            ring,
            descriptor.stream_id,
            spawn_policy::DISPLAYOS_PID,
        )
    };
    if ack_stats.accepted_acks > 0 {
        record_artifact_stream_accepted_ack_progress(ack_stats.accepted_acks);
        if let Some(pair) = artifact_stream_doorbell_pair() {
            let _ = artifact_stream_signal(pair.ack);
        }
    }
    ack_stats
}

fn drain_displayos_artifact_stream_ack_records_into_klog_ring(
    base_uva: usize,
    ring: &mut KlogRing<'_>,
    expected_stream_id: TraceId128,
    expected_producer_id: u32,
) -> ArtifactStreamAckDrainStats {
    let mut stats = ArtifactStreamAckDrainStats::default();
    if !shared_ring_ready(base_uva) {
        stats.pop_errors = 1;
        stats.last_error = Some("not_ready");
        return stats;
    }

    let mut record = ArtifactStreamRecordV1::default();
    loop {
        match pop_artifact_stream_record(base_uva, &mut record) {
            Ok(()) => {
                stats.records_seen = stats.records_seen.saturating_add(1);
                if record.kind != ArtifactStreamRecordKind::HostAck {
                    stats.skipped_non_ack_records = stats.skipped_non_ack_records.saturating_add(1);
                    continue;
                }
                stats.ack_records = stats.ack_records.saturating_add(1);
                match record.ack() {
                    Ok(ack) => match ring.artifact_accept_host_ack(
                        ack,
                        expected_stream_id,
                        expected_producer_id,
                    ) {
                        Ok(()) => {
                            if ARTIFACT_STREAM_COMPLETED.load(Ordering::Acquire)
                                || emit_displayos_artifact_ack_event(
                                    ring,
                                    KlogEventId::ArtifactChunkAcked as u32,
                                    &ack,
                                )
                            {
                                stats.accepted_acks = stats.accepted_acks.saturating_add(1);
                            } else {
                                stats.rejected_acks = stats.rejected_acks.saturating_add(1);
                                stats.last_error = Some("ack_event_emit_failed");
                            }
                        }
                        Err(err) => {
                            stats.rejected_acks = stats.rejected_acks.saturating_add(1);
                            stats.last_error = Some(err.as_str());
                            let _ = emit_displayos_artifact_ack_event(
                                ring,
                                KlogEventId::ArtifactAckRejected as u32,
                                &ack,
                            );
                        }
                    },
                    Err(err) => {
                        stats.decode_errors = stats.decode_errors.saturating_add(1);
                        stats.last_error = Some(artifact_stream_shared_ring_error_name(err));
                    }
                }
            }
            Err(ArtifactStreamSharedRingError::Empty) => break,
            Err(err) => {
                stats.pop_errors = stats.pop_errors.saturating_add(1);
                stats.last_error = Some(artifact_stream_shared_ring_error_name(err));
                if err == ArtifactStreamSharedRingError::NotReady {
                    break;
                }
            }
        }
    }
    stats
}

fn emit_displayos_artifact_ack_event(
    ring: &mut KlogRing<'_>,
    event_id: u32,
    ack: &ArtifactAckV1,
) -> bool {
    let emit = |ring: &mut KlogRing<'_>| {
        ring.emit_pod(
            event_id,
            ActorId::DisplayOS as u32,
            spawn_policy::DISPLAYOS_PID,
            ack.chunk_seq,
            ack.chunk_seq,
            ack,
        )
    };
    match emit(ring) {
        Ok(()) => true,
        Err(KlogEmitError::RingFull) => {
            let _ = ring.freeze_current_chunk_for_artifact_snapshot();
            emit(ring).is_ok()
        }
        Err(_) => false,
    }
}

fn artifact_stream_shared_ring_error_name(err: ArtifactStreamSharedRingError) -> &'static str {
    match err {
        ArtifactStreamSharedRingError::NotReady => "not_ready",
        ArtifactStreamSharedRingError::Empty => "empty",
        ArtifactStreamSharedRingError::Full => "full",
        ArtifactStreamSharedRingError::TooLarge => "too_large",
        ArtifactStreamSharedRingError::InvalidRecord => "invalid_record",
        ArtifactStreamSharedRingError::WrongRecordKind => "wrong_record_kind",
    }
}

fn persist_artifact_stream_handoff_lines(lines: &[&[u8]]) -> usize {
    let mut offset = 0usize;
    unsafe {
        let buffer = (*ARTIFACT_STREAM_HANDOFF_BUFFER.0.get()).as_mut_ptr();
        for index in 0..DISPLAYOS_ARTIFACT_STREAM_HANDOFF_BUFFER_SIZE {
            ptr::write_volatile(buffer.add(index), 0);
        }
        'write: for line in lines {
            for &byte in *line {
                if offset >= DISPLAYOS_ARTIFACT_STREAM_HANDOFF_BUFFER_SIZE.saturating_sub(1) {
                    break 'write;
                }
                ptr::write_volatile(buffer.add(offset), byte);
                offset = offset.saturating_add(1);
            }
            if offset >= DISPLAYOS_ARTIFACT_STREAM_HANDOFF_BUFFER_SIZE {
                break;
            }
            ptr::write_volatile(buffer.add(offset), b'\n');
            offset = offset.saturating_add(1);
        }
    }
    ARTIFACT_STREAM_HANDOFF_LEN.store(offset, Ordering::Release);
    offset
}

fn emit_artifact_stream_status_line(
    ring: &KlogRing<'_>,
    descriptor: &ArtifactStreamDescriptorV1,
) -> Result<(), &'static str> {
    let binding = artifact_stream_control_page_integration::ensure_initialized(descriptor)?;
    let shared_pa = binding.record_ring_base_pa;
    let ack_pa = binding.ack_ring_base_pa;
    let stream_ring_pa = binding.stream_ring_base_pa;
    let stream_ring_page_count = binding.stream_ring_page_count;
    let control_page_pa = binding.control_page_self_pa;
    let control_page_publication_seq = artifact_stream_control_page::publication_seq();
    if control_page_publication_seq == 0 || control_page_publication_seq & 1 != 0 {
        return Err("control_page_publication_in_progress");
    }
    let static_binding_digest = binding.static_binding_digest;
    let producer_generation = binding.producer_generation;
    let mut line = heapless::String::<1024>::new();
    let status = ring.artifact_stream_status();
    write!(
        line,
        "{{\"schema\":\"kagiroi.displayos.klog2.artifact_stream_status.v1\",\"marker\":\"displayos.klog2.xchan2.artifact_stream\",\"role\":\"control_plane\",\"acceptance_eligible\":false,\"accepted\":true,\"producer_id\":{},\"producer_kind\":{},\"stream_id\":\"",
        descriptor.producer_id,
        descriptor.producer_kind,
    )
    .map_err(|_| "status_line_overflow")?;
    write_hex(&mut line, &descriptor.stream_id.0).map_err(|_| "status_line_overflow")?;
    write!(
        line,
        "\",\"chunk_seq_start\":{},\"active_chunk_seq\":{},\"frozen_chunk_count\":{},\"complete\":{},\"invalidated\":{},\"invalidation_reason\":\"{}\",\"stream_ring_len\":{},\"stream_ring_page_count\":{},\"stream_ring_physical_pages\":[{{\"index\":0,\"pa\":\"0x{:x}\",\"bytes\":{}}}],\"ack_record_ring_len\":{},\"shared_record_ring_len\":{},\"shared_record_ring_physical_pages\":[{{\"index\":0,\"pa\":\"0x{:x}\"}}],\"ack_record_ring_physical_pages\":[{{\"index\":0,\"pa\":\"0x{:x}\"}}],\"max_inflight_chunks\":{}",
        descriptor.chunk_seq_start,
        status.active_chunk_seq,
        status.frozen_chunk_count,
        if status.complete { "true" } else { "false" },
        if status.invalidated { "true" } else { "false" },
        status.invalidation_reason.as_str(),
        binding.stream_ring_len,
        stream_ring_page_count,
        stream_ring_pa,
        binding.stream_ring_len,
        binding.ack_ring_len,
        binding.record_ring_len,
        shared_pa,
        ack_pa,
        descriptor.max_inflight_chunks,
    )
    .map_err(|_| "status_line_overflow")?;
    write!(
        line,
        ",\"record_drops\":{},\"record_invalid_records\":{},\"ack_record_drops\":{},\"ack_record_invalid_records\":{}}}",
        artifact_stream_record_ring_drop_count(),
        artifact_stream_record_ring_invalid_count(),
        artifact_stream_ack_record_ring_drop_count(),
        artifact_stream_ack_record_ring_invalid_count(),
    )
    .map_err(|_| "status_line_overflow")?;
    if initial_export::selected() {
        // The surface-capture host binds the seven regions from Kernel export authority.
        // Do not manufacture XChan2 lease placeholders or expose EventTx MACs.
        let mut locator = heapless::String::<1024>::new();
        artifact_stream_control_page_integration::write_locator(
            &mut locator,
            descriptor,
            control_page_pa,
            control_page_publication_seq,
            producer_generation,
            static_binding_digest,
        )
        .ok_or("control_page_locator_line_overflow")?;
        let _ = persist_artifact_stream_handoff_lines(&[line.as_bytes(), locator.as_bytes()]);
        crate::log_mesh::push_record(line.as_bytes());
        crate::log_mesh::push_record(locator.as_bytes());
        return Ok(());
    }
    let (stream_endpoint, ack_endpoint) =
        artifact_stream_endpoint_authority_for_descriptor(descriptor)
            .ok_or("endpoint_authority_unavailable")?;
    let mut stream_endpoint_line = heapless::String::<1024>::new();
    write_artifact_stream_endpoint_handoff_line(
        &mut stream_endpoint_line,
        "stream",
        stream_endpoint,
    )
    .ok_or("stream_endpoint_line_overflow")?;
    let mut ack_endpoint_line = heapless::String::<1024>::new();
    write_artifact_stream_endpoint_handoff_line(&mut ack_endpoint_line, "ack", ack_endpoint)
        .ok_or("ack_endpoint_line_overflow")?;
    let mut control_page_locator_line = heapless::String::<1024>::new();
    artifact_stream_control_page_integration::write_locator(
        &mut control_page_locator_line,
        descriptor,
        control_page_pa,
        control_page_publication_seq,
        producer_generation,
        static_binding_digest,
    )
    .ok_or("control_page_locator_line_overflow")?;

    let _ = persist_artifact_stream_handoff_lines(&[
        line.as_bytes(),
        stream_endpoint_line.as_bytes(),
        ack_endpoint_line.as_bytes(),
        control_page_locator_line.as_bytes(),
    ]);

    crate::log_mesh::push_record(line.as_bytes());
    crate::log_mesh::push_record(stream_endpoint_line.as_bytes());
    crate::log_mesh::push_record(ack_endpoint_line.as_bytes());
    crate::log_mesh::push_record(control_page_locator_line.as_bytes());
    Ok(())
}

fn emit_artifact_stream_status_error_line(
    descriptor: &ArtifactStreamDescriptorV1,
    reason: &'static str,
) {
    let mut line = heapless::String::<384>::new();
    if write!(
        line,
        "{{\"schema\":\"kagiroi.displayos.klog2.artifact_stream_status_error.v1\",\"marker\":\"displayos.klog2.xchan2.artifact_stream.error\",\"role\":\"diagnostic_fallback\",\"acceptance_eligible\":false,\"release_proof\":false,\"accepted\":false,\"producer_id\":{},\"producer_kind\":{},\"reason\":\"{}\",\"stream_id\":\"",
        descriptor.producer_id,
        descriptor.producer_kind,
        reason,
    )
    .is_err()
    {
        return;
    }
    if write_hex(&mut line, &descriptor.stream_id.0).is_err() {
        return;
    }
    if line.push_str("\"}").is_err() {
        return;
    }
    crate::log_mesh::push_record(line.as_bytes());
}

fn write_artifact_stream_endpoint_handoff_line<const N: usize>(
    line: &mut heapless::String<N>,
    endpoint_role: &str,
    endpoint: XChan2EndpointV2,
) -> Option<()> {
    write!(
        line,
        "{{\"schema\":\"kagiroi.displayos.klog2.artifact_endpoint_v2.v1\",\"marker\":\"displayos.klog2.xchan2.artifact_stream.endpoint_v2\",\"role\":\"control_plane\",\"acceptance_eligible\":false,\"accepted\":true,\"endpoint_role\":\"{}\",\"version\":{},\"lane\":{},\"flags\":{},\"ring_magic\":{},\"ring_version\":{},\"trace_id_hi\":{},\"trace_id_lo\":{},\"doorbell_res_id\":{},\"doorbell_rights\":{},\"doorbell_mac\":{},\"waitset_mask\":{},\"lease_res_id\":{},\"flow_policy\":{},\"lease_epoch\":{},\"lease_expiry_tick\":{},\"ring_base_uva\":{},\"ring_len\":{},\"max_inflight\":{},\"descriptor_hash\":\"",
        endpoint_role,
        endpoint.version,
        endpoint.lane,
        endpoint.flags,
        endpoint.ring_magic,
        endpoint.ring_version,
        endpoint.trace_id_hi,
        endpoint.trace_id_lo,
        endpoint.doorbell_res_id,
        endpoint.doorbell_rights,
        endpoint.doorbell_mac,
        endpoint.waitset_mask,
        endpoint.lease_res_id,
        endpoint.flow_policy,
        endpoint.lease_epoch,
        endpoint.lease_expiry_tick,
        endpoint.ring_base_uva,
        endpoint.ring_len,
        endpoint.max_inflight,
    )
    .ok()?;
    write_hex(line, &endpoint.descriptor_hash).ok()?;
    line.push_str("\"}").ok()?;
    write!(line, " trace_id={}", endpoint.trace_id_lo).ok()?;
    Some(())
}

#[cfg(test)]
fn artifact_stream_physical_span_if_contiguous(base: usize, len: usize) -> Option<(u64, usize)> {
    let page_base = base & !(DISPLAYOS_ARTIFACT_STREAM_HOST_PAGE_SIZE - 1);
    let base_offset = base.checked_sub(page_base)?;
    let end = base.checked_add(len)?;
    let page_count = end
        .checked_sub(page_base)?
        .checked_add(DISPLAYOS_ARTIFACT_STREAM_HOST_PAGE_SIZE - 1)?
        / DISPLAYOS_ARTIFACT_STREAM_HOST_PAGE_SIZE;
    if page_count == 0 {
        return None;
    }
    let first_pa = 0x4000_0000u64.checked_add(page_base as u64)?;
    let exact_pa = first_pa.checked_add(base_offset as u64)?;
    Some((exact_pa, page_count))
}

#[derive(Clone, Copy)]
pub(crate) struct WaylandEdgeEvent {
    pub(crate) event: KlogEventId,
    pub(crate) session_id: u64,
    pub(crate) client_id: u32,
    pub(crate) surface_id: u32,
    pub(crate) object_id: u32,
    pub(crate) serial: u32,
    pub(crate) level: u16,
    pub(crate) flags: u16,
}

pub(crate) fn emit_wayland_edge(edge: WaylandEdgeEvent) {
    let payload = KlogWaylandEdge {
        session_id: edge.session_id.min(u32::MAX as u64) as u32,
        client_id: edge.client_id,
        surface_id: edge.surface_id,
        object_id: edge.object_id,
        serial: edge.serial,
        level: edge.level,
        flags: edge.flags,
    };
    let entity_id = if edge.surface_id != 0 {
        edge.surface_id
    } else {
        edge.client_id
    };
    let _ = with_ring(|ring| {
        ring.emit_pod_v2(
            edge.event as u32,
            ActorId::DisplayOS as u32,
            entity_id,
            presentable_surface_lane_correlation_id(
                edge.session_id,
                edge.client_id,
                0,
                edge.surface_id,
            ),
            edge.serial as u64,
            &payload,
        )
    });
}

#[derive(Clone, Copy)]
pub(crate) struct PresentableSurfaceProcessEdgeEvent {
    pub(crate) event: KlogEventId,
    pub(crate) tgid: u32,
    pub(crate) tid: u32,
    pub(crate) session_id: u64,
    pub(crate) client_id: u32,
    pub(crate) endpoint_hash_lo: u64,
    pub(crate) resource_id: u64,
    pub(crate) aux: u64,
}

pub(crate) fn emit_presentable_surface_process_edge(edge: PresentableSurfaceProcessEdgeEvent) {
    let endpoint_hash_lo = presentable_surface_process_endpoint_hash_for_event(
        edge.event,
        edge.endpoint_hash_lo,
        edge.session_id,
        edge.client_id,
        edge.tgid,
        edge.tid,
    );
    let payload = KlogPresentableSurfaceProcessEdge {
        session_id: edge.session_id.min(u32::MAX as u64) as u32,
        client_id: edge.client_id,
        tgid: edge.tgid,
        tid: edge.tid,
        fd: 0,
        reserved: 0,
        endpoint_hash_lo,
        resource_id: edge.resource_id,
        aux: edge.aux,
    };
    let _ = with_ring(|ring| {
        ring.emit_pod_v2(
            edge.event as u32,
            ActorId::DisplayOS as u32,
            edge.tid,
            presentable_surface_lane_correlation_id(
                edge.session_id,
                edge.client_id,
                endpoint_hash_lo,
                0,
            ),
            edge.aux,
            &payload,
        )
    });
}

#[derive(Clone, Copy)]
pub(crate) struct PresentableSurfaceSchedulerDecisionEvent {
    pub(crate) session_id: u64,
    pub(crate) wayland_endpoint_id: u64,
    pub(crate) client_tag: u32,
    pub(crate) target_pid: u32,
    pub(crate) selected_tid: u32,
    pub(crate) progress_target_pid: u32,
    pub(crate) lane_state: u16,
    pub(crate) reason: u16,
    pub(crate) flags: u32,
}

pub(crate) fn emit_presentable_surface_scheduler_decision(
    decision: PresentableSurfaceSchedulerDecisionEvent,
) {
    let payload = KlogPresentableSurfaceSchedulerDecision {
        session_id: decision.session_id,
        wayland_endpoint_id: decision.wayland_endpoint_id,
        client_tag: decision.client_tag,
        target_pid: decision.target_pid,
        selected_tid: decision.selected_tid,
        progress_target_pid: decision.progress_target_pid,
        lane_state: decision.lane_state,
        reason: decision.reason,
        flags: decision.flags,
    };
    let _ = with_ring(|ring| {
        ring.emit_pod_v2(
            KlogEventId::WriterCandidateSelected as u32,
            ActorId::DisplayOS as u32,
            decision.selected_tid,
            presentable_surface_lane_correlation_id(
                decision.session_id,
                decision.client_tag,
                decision.wayland_endpoint_id,
                0,
            ),
            decision.progress_target_pid as u64,
            &payload,
        )
    });
}

const fn presentable_surface_process_endpoint_hash_for_event(
    event: KlogEventId,
    endpoint_hash_lo: u64,
    session_id: u64,
    client_id: u32,
    tgid: u32,
    tid: u32,
) -> u64 {
    if endpoint_hash_lo != 0 {
        return endpoint_hash_lo;
    }
    match event {
        KlogEventId::WriterCandidateSelected | KlogEventId::WriterCandidateStarved => 0,
        _ => presentable_surface_process_endpoint_hash(session_id, client_id, tgid, tid),
    }
}

pub(crate) const fn presentable_surface_process_endpoint_hash(
    session_id: u64,
    client_id: u32,
    tgid: u32,
    tid: u32,
) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    hash = (hash ^ session_id).wrapping_mul(0x0000_0100_0000_01b3);
    hash = (hash ^ client_id as u64).wrapping_mul(0x0000_0100_0000_01b3);
    hash = (hash ^ tgid as u64).wrapping_mul(0x0000_0100_0000_01b3);
    hash = (hash ^ tid as u64).wrapping_mul(0x0000_0100_0000_01b3);
    if hash == 0 { 1 } else { hash }
}

pub(crate) fn presentable_surface_lane_correlation_id(
    session_id: u64,
    client_id: u32,
    endpoint_hash_lo: u64,
    surface_id: u32,
) -> Correlation128 {
    let mut hi = 0xcbf2_9ce4_8422_2325u64;
    hi = (hi ^ session_id).wrapping_mul(0x0000_0100_0000_01b3);
    hi = (hi ^ client_id as u64).wrapping_mul(0x0000_0100_0000_01b3);
    hi = (hi ^ endpoint_hash_lo).wrapping_mul(0x0000_0100_0000_01b3);
    hi = (hi ^ surface_id as u64).wrapping_mul(0x0000_0100_0000_01b3);
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&hi.to_be_bytes());
    bytes[8..].copy_from_slice(&session_id.to_be_bytes());
    Correlation128::from_bytes(bytes)
}

pub(crate) fn emit_wayland_window_ready(
    session_id: u64,
    client_id: u32,
    surface_id: u32,
    xdg_surface_id: u32,
    xdg_toplevel_id: u32,
    configure_serial: u32,
    lifecycle_level: u16,
) {
    let payload = KlogWaylandWindowReady {
        session_id: session_id.min(u32::MAX as u64) as u32,
        client_id,
        surface_id,
        xdg_surface_id,
        xdg_toplevel_id,
        configure_serial,
        proof_authority: ProofAuthority::DisplayObserved as u16,
        role: 1,
        lifecycle_level,
        reserved: 0,
    };
    let _ = with_ring(|ring| {
        ring.emit_pod_v2(
            KlogEventId::PresentableSurfaceReady as u32,
            ActorId::DisplayOS as u32,
            surface_id,
            presentable_surface_lane_correlation_id(session_id, client_id, 0, surface_id),
            configure_serial as u64,
            &payload,
        )
    });
}

pub(crate) fn emit_shell_ready(initial_entry: bool) {
    let payload = KlogWaylandEdge {
        session_id: 0,
        client_id: 0,
        surface_id: 0,
        object_id: 0,
        serial: 0,
        level: 1,
        flags: if initial_entry { 1 } else { 0 },
    };
    let _ = with_ring(|ring| {
        ring.emit_pod(
            KlogEventId::ShellReady as u32,
            ActorId::DisplayOS as u32,
            0,
            0,
            initial_entry as u64,
            &payload,
        )
    });
}

#[derive(Clone, Copy)]
pub(crate) struct DisplayFrameDigestEvent {
    pub(crate) run_id: u64,
    pub(crate) frame_id: u64,
    pub(crate) surface_id: u64,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) stride_bytes: u32,
    pub(crate) damage_rect_count: u32,
    pub(crate) damage_bytes: u64,
    pub(crate) present_count: u64,
    pub(crate) source: u32,
    pub(crate) flags: u32,
    pub(crate) frame_digest: [u8; 32],
}

static DISPLAY_ENTRY_COUNTER: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

pub(crate) fn mark_display_entry(counter: u64) {
    DISPLAY_ENTRY_COUNTER.store(counter, core::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn observe_frame_timing(start: u64, composed: u64, end: u64, hz: u64) {
    // Both callers observed a successful present. A deferred compose or a
    // failed submission must never count as an actual foreground frame.
    #[cfg(target_os = "none")]
    crate::ui::terminal::tuning::bench::present(start, composed, end);
    use core::sync::atomic::{AtomicU64, Ordering};
    static PRESENTS: AtomicU64 = AtomicU64::new(0);
    let ordinal = PRESENTS.fetch_add(1, Ordering::Relaxed) + 1;
    // Bound performance instrumentation in the normal product.
    if ordinal > 8 && !ordinal.is_multiple_of(64) {
        return;
    }
    let entry = DISPLAY_ENTRY_COUNTER.load(Ordering::Relaxed);
    if entry == 0 || start < entry || end < start || hz == 0 {
        return;
    }
    let payload = abi::klog2::KlogDawnFrameTimingV1 {
        ordinal,
        service_entry: entry,
        draw_start: start,
        present_return: end,
        counter_hz: hz,
    };
    let sent = with_ring(|ring| {
        ring.emit_pod(
            KlogEventId::DawnFrameTiming as u32,
            ActorId::DisplayOS as u32,
            6,
            ordinal,
            ordinal,
            &payload,
        )
    });
    if ordinal == 1 && sent.is_some_and(|r| r.is_ok()) {
        request_artifact_stream_snapshot_freeze();
    }
}

pub(crate) fn emit_dawn_shared_page(value: &abi::klog2::DawnSharedPageScanout) -> bool {
    let sent = with_ring(|r| {
        r.emit_pod(
            KlogEventId::DawnSharedPageScanout as u32,
            ActorId::DisplayOS as u32,
            value.surface,
            value.ordinal,
            value.flush,
            value,
        )
    })
    .is_some_and(|r| r.is_ok());
    if sent {
        request_artifact_stream_snapshot_freeze();
        if cfg!(feature = "dawn-virgl-shared") {
            match value.kind {
                1 => allow_dawn_program_completion(DAWN_SHARED_WINDOW),
                2 => allow_dawn_program_completion(DAWN_SHARED_CURSOR),
                _ => {}
            }
        }
    }
    sent
}
pub(crate) fn emit_dawn_surface_scanout(value: &abi::klog2::KlogDawnSurfaceScanoutV1) -> bool {
    let sent = with_ring(|r| {
        r.emit_pod(
            KlogEventId::DawnSurfaceScanout as u32,
            ActorId::DisplayOS as u32,
            value.source.surface,
            value.ordinal,
            value.flush,
            value,
        )
    })
    .is_some_and(|r| r.is_ok());
    if sent {
        request_artifact_stream_snapshot_freeze();
        allow_dawn_program_completion(DAWN_PROGRAM_SURFACE_FLUSHED);
    }
    sent
}
pub(crate) fn emit_dawn_submission(v: &abi::klog2::KlogDawnFrameSubmissionV1) {
    let _ = with_ring(|r| {
        r.emit_pod(
            KlogEventId::DawnFrameSubmission as u32,
            ActorId::DisplayOS as u32,
            6,
            v.ordinal,
            v.fence,
            v,
        )
    });
}
pub(crate) fn emit_dawn_gpu_frame(value: &abi::klog2::KlogDawnGpuFrameV1, preparing: bool) {
    let event = if preparing {
        KlogEventId::DawnPreparedFrame
    } else {
        KlogEventId::DawnGpuFrame
    };
    let _ = with_ring(|r| {
        r.emit_pod(
            event as u32,
            ActorId::DisplayOS as u32,
            6,
            value.ordinal,
            value.fence,
            value,
        )
    });
}
pub(crate) fn emit_dawn_pixel_comparison(
    id: KlogEventId,
    value: &abi::klog2::KlogDawnPixelComparisonV1,
) {
    if with_ring(|r| {
        r.emit_pod(
            id as u32,
            ActorId::DisplayOS as u32,
            6,
            value.ordinal,
            value.readback_fence,
            value,
        )
    })
    .is_some_and(|r| r.is_ok())
    {
        request_artifact_stream_snapshot_freeze();
    }
}
pub(crate) fn emit_dawn_renderer_selected(value: &abi::klog2::KlogDawnRendererSelectedV1) {
    if with_ring(|ring| {
        ring.emit_pod(
            KlogEventId::DawnRendererSelected as u32,
            ActorId::DisplayOS as u32,
            6,
            value.generation,
            u64::from(value.backend),
            value,
        )
    })
    .is_some_and(|r| r.is_ok())
    {
        request_artifact_stream_snapshot_freeze();
    }
}

pub(crate) fn emit_dawn_animation_timing(payload: &abi::klog2::KlogDawnAnimationTimingV1) {
    let sent = with_ring(|ring| {
        ring.emit_pod(
            KlogEventId::DawnAnimationTiming as u32,
            ActorId::DisplayOS as u32,
            6,
            payload.start_ticks,
            u64::from(payload.kind),
            payload,
        )
    });
    if sent.is_some_and(|r| r.is_ok()) && payload.kind != 5 {
        request_artifact_stream_snapshot_freeze();
        if payload.kind == 2 && payload.ran_whole == 1 {
            allow_dawn_program_completion(DAWN_PROGRAM_REPLAY_FINISHED);
        }
    }
}

pub(crate) fn emit_dawn_composite_frame(
    generation: u64,
    facts: &crate::drivers::virtio_gpu::CompositionFrameFactsV1,
    margin: [u8; 32],
) {
    let ([Some(bg), Some(ui)], Some(read), Some(flush), Some(pixels)) =
        (facts.draws, facts.readback, facts.flush, facts.pixels)
    else {
        return;
    };
    let payload = abi::klog2::KlogDawnCompositeFrameV1 {
        generation,
        ordinal: u64::from(facts.ordinal),
        background_draw: bg.fence_id,
        ui_draw: ui.fence_id,
        readback: read.fence_id,
        flush: flush.fence_id,
        margin_rgb_sha256: margin,
        output_rgb_sha256: pixels.rgb,
    };
    if with_ring(|r| {
        r.emit_pod(
            KlogEventId::DawnCompositeFrame as u32,
            ActorId::DisplayOS as u32,
            6,
            generation,
            flush.fence_id,
            &payload,
        )
    })
    .is_some_and(|r| r.is_ok())
    {
        request_artifact_stream_snapshot_freeze();
    }
}

pub(crate) fn emit_dawn_backdrop_drawn(value: &abi::klog2::KlogDawnBackdropDrawnV2) -> bool {
    let sent = with_ring(|ring| {
        ring.emit_pod(
            KlogEventId::DawnBackdropDrawn as u32,
            ActorId::DisplayOS as u32,
            6,
            value.generation,
            value.readback_fence,
            value,
        )
    })
    .is_some_and(|r| r.is_ok());
    if sent {
        request_artifact_stream_snapshot_freeze();
    }
    sent
}

pub(crate) fn emit_display_frame_digest(event: DisplayFrameDigestEvent) {
    let payload = KlogDisplayFrameDigestV1 {
        run_id: event.run_id,
        frame_id: event.frame_id,
        surface_id: event.surface_id,
        width: event.width,
        height: event.height,
        stride_bytes: event.stride_bytes,
        damage_rect_count: event.damage_rect_count,
        damage_bytes: event.damage_bytes,
        present_count: event.present_count,
        source: event.source,
        flags: event.flags,
        frame_digest: Digest256::from_bytes(event.frame_digest),
    };
    let mut correlation_bytes = [0u8; 16];
    correlation_bytes[..8].copy_from_slice(&event.run_id.to_be_bytes());
    correlation_bytes[8..].copy_from_slice(&event.frame_id.to_be_bytes());
    let _ = with_ring(|ring| {
        ring.emit_pod_v2(
            KlogEventId::DisplayFrameDigest as u32,
            ActorId::DisplayOS as u32,
            event.surface_id.min(u32::MAX as u64) as u32,
            Correlation128::from_bytes(correlation_bytes),
            event.present_count,
            &payload,
        )
    });
    request_artifact_stream_snapshot_freeze();
}

pub(crate) fn emit_shell_command_parsed(
    line_seq: u64,
    command_hash: u64,
    command_len: u32,
    token_count: u16,
    source: u8,
    flags: u8,
) {
    let payload = KlogShellCommandEdge {
        line_seq,
        command_hash,
        command_len,
        token_count,
        source,
        flags,
    };
    let emitted = with_ring(|ring| {
        ring.emit_pod(
            KlogEventId::ShellCommandParsed as u32,
            ActorId::DisplayOS as u32,
            0,
            line_seq,
            command_hash,
            &payload,
        )
    })
    .is_some_and(|result| result.is_ok());
    // A host window waits for this record. Under deferred completion the
    // publish tick freezes only on request, so the record asks for its own
    // snapshot instead of riding on an unrelated later freeze.
    if emitted {
        request_artifact_stream_snapshot_freeze();
    }
}

/// Proof-class line-editor transition. The payload is projected by
/// `shell::line_editor_observation` from the shell's own line buffer.
/// Shell pointer on the edit line; requests its own snapshot freeze.
pub(crate) fn emit_shell_pointer_observed(payload: &abi::klog2::KlogShellPointerV1) -> bool {
    let emitted = with_ring(|ring| {
        ring.emit_pod(
            KlogEventId::ShellPointerObserved as u32,
            ActorId::DisplayOS as u32,
            0,
            payload.pointer_seq,
            u64::from(payload.transition),
            payload,
        )
    })
    .is_some_and(|result| result.is_ok());
    if emitted {
        request_artifact_stream_snapshot_freeze();
    }
    emitted
}

/// Like `ShellCommandParsed`, the record requests its own snapshot freeze.
pub(crate) fn emit_shell_line_editor_observed(payload: &abi::klog2::KlogShellLineEditorV1) -> bool {
    let emitted = with_ring(|ring| {
        ring.emit_pod(
            KlogEventId::ShellLineEditorObserved as u32,
            ActorId::DisplayOS as u32,
            0,
            payload.editor_seq,
            u64::from(payload.transition),
            payload,
        )
    })
    .is_some_and(|result| result.is_ok());
    if emitted {
        request_artifact_stream_snapshot_freeze();
    }
    emitted
}

pub(crate) fn emit_storage_file_completed(payload: &abi::klog2::KlogStorageFileCompletedV1) {
    let emitted = with_ring(|ring| {
        ring.emit_pod(
            KlogEventId::StorageFileCompleted as u32,
            ActorId::DisplayOS as u32,
            0,
            payload.request_seq,
            payload.channel_generation,
            payload,
        )
    })
    .is_some_and(|result| result.is_ok());
    if emitted {
        request_artifact_stream_snapshot_freeze();
    }
}

/// Version, operation (load 1, save 2), neutral-fixture flag, success flag.
pub(crate) fn emit_owner_file_outcome(job: u64, loading: bool, fixture: bool, success: bool) {
    let bytes = [
        1u8,
        if loading { 1 } else { 2 },
        u8::from(fixture),
        u8::from(success),
    ];
    let emitted = with_ring(|ring| {
        // SAFETY: these four initialized bytes stay live through this synchronous copy.
        unsafe {
            ring.emit_raw(libos_common::trace::klog2::KlogRawEventInput {
                event_id: KlogEventId::DawnOwnerFileOutcome as u32,
                meta: 0,
                actor_id: ActorId::DisplayOS as u32,
                entity_id: 0,
                correlation_id: job,
                aux: 0,
                payload_ptr: bytes.as_ptr(),
                payload_len: bytes.len() as u16,
            })
        }
    })
    .is_some_and(|r| r.is_ok());
    if emitted {
        request_artifact_stream_snapshot_freeze();
    }
}

#[cfg(all(
    feature = "resident-images",
    target_arch = "aarch64",
    target_os = "none"
))]
pub(crate) fn emit_display_image(row: &abi::klog2::KlogDisplayImageV1) -> bool {
    row.valid()
        && emit_trial_event(
            KlogEventId::DisplayImageObserved,
            row.pid,
            row.job,
            row.marker(),
            &row.encode(),
        )
}

#[cfg(all(
    feature = "resident-images",
    target_arch = "aarch64",
    target_os = "none"
))]
pub(crate) fn emit_supervisor_image(row: abi::supervisor_turn::Receipt) -> bool {
    let Some(data) = row.encode() else {
        return false;
    };
    emit_trial_event(
        KlogEventId::SupervisorImageObserved,
        row.pid,
        row.request.edge.job,
        row.request.marker(),
        &data,
    )
}

#[cfg(all(
    feature = "resident-files",
    target_arch = "aarch64",
    target_os = "none"
))]
pub(crate) fn emit_compat_image(obs: abi::compat_turn::Observed) -> bool {
    obs.encode().is_some_and(|bytes| {
        emit_trial_event(
            KlogEventId::CompatImageObserved,
            obs.row.server,
            obs.job,
            u64::from(obs.row.ordinal),
            &bytes,
        )
    })
}

pub(crate) fn emit_reader_stream(row: &abi::klog2::KlogReaderStreamV1) -> bool {
    emit_trial_event(
        KlogEventId::ReaderStreamObserved,
        row.pid,
        row.job,
        u64::from(row.generation),
        &row.encode(),
    )
}

pub(crate) fn emit_reader_lab(row: &abi::storage::reader_lab::Reply) -> bool {
    emit_trial_event(
        KlogEventId::ReaderLabObserved,
        row.score.pid,
        row.score.job,
        row.score.request_seq,
        &row.encode(),
    )
}

pub(crate) fn emit_network_image(row: &abi::net::resident::Receipt) -> bool {
    emit_trial_event(
        KlogEventId::NetworkImageObserved,
        row.pid,
        row.request.job,
        row.request.marker(),
        &row.encode(),
    )
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(crate) fn emit_diagnostic_image(row: &abi::diagnostic_turn::Receipt, bytes: &[u8]) -> bool {
    emit_trial_event(
        KlogEventId::DiagnosticsImageObserved,
        row.pid,
        row.request.job,
        row.request.generation.into(),
        bytes,
    )
}

pub(crate) fn network_image_failed(request: abi::net::resident::Request, reason: u64) {
    emit_trial_event(
        KlogEventId::NetworkImageFailed,
        libos_common::spawn_policy::NETWORKOS_PID,
        request.job,
        reason,
        &request.encode(),
    );
}

fn emit_trial_event(kind: KlogEventId, entity: u32, job: u64, aux: u64, bytes: &[u8]) -> bool {
    let emitted = with_ring(|ring| {
        // SAFETY: the fully initialized wire bytes live through this copy.
        unsafe {
            ring.emit_raw(libos_common::trace::klog2::KlogRawEventInput {
                event_id: kind as u32,
                meta: 0,
                actor_id: ActorId::DisplayOS as u32,
                entity_id: entity,
                correlation_id: job,
                aux,
                payload_ptr: bytes.as_ptr(),
                payload_len: bytes.len() as u16,
            })
        }
    })
    .is_some_and(|result| result.is_ok());
    if emitted {
        request_artifact_stream_snapshot_freeze();
    }
    emitted
}

pub(crate) fn emit_storage_reader_observed(payload: &abi::klog2::KlogStorageReaderObservedV1) {
    let mut buf = [0; abi::klog2::KlogStorageReaderObservedV1::MAX_BYTES];
    let bytes = payload.encode(&mut buf);
    let emitted = with_ring(|ring| {
        // SAFETY: the complete fixed-size encoding lives through the synchronous copy.
        unsafe {
            ring.emit_raw(libos_common::trace::klog2::KlogRawEventInput {
                event_id: KlogEventId::StorageReaderObserved as u32,
                meta: 0,
                actor_id: ActorId::DisplayOS as u32,
                entity_id: 0,
                correlation_id: payload.request_seq,
                aux: payload.channel_generation,
                payload_ptr: bytes.as_ptr(),
                payload_len: bytes.len() as u16,
            })
        }
    })
    .is_some_and(|result| result.is_ok());
    if emitted {
        request_artifact_stream_snapshot_freeze();
    }
}

pub(crate) fn emit_storage_file_rejected(payload: &abi::klog2::KlogStorageFileRejectedV1) {
    let emitted = with_ring(|ring| {
        ring.emit_pod(
            KlogEventId::StorageFileRejected as u32,
            ActorId::DisplayOS as u32,
            0,
            payload.request_seq,
            payload.channel_generation,
            payload,
        )
    })
    .is_some_and(|result| result.is_ok());
    if emitted {
        request_artifact_stream_snapshot_freeze();
    }
}

pub(crate) fn emit_app_effect_observed(
    line_seq: u64,
    effect_code: u32,
    status_code: u32,
    target_entity_id: u32,
    flags: u32,
) {
    let payload = KlogAppEffectEdge {
        line_seq,
        effect_code,
        status_code,
        target_entity_id,
        flags,
    };
    let _ = with_ring(|ring| {
        ring.emit_pod(
            KlogEventId::AppEffectObserved as u32,
            ActorId::DisplayOS as u32,
            target_entity_id,
            line_seq,
            effect_code as u64,
            &payload,
        )
    });
}

/// WaitSet bits as one u32 edge field: bits 0..=30 as is, CANCEL (bit 63)
/// folded into bit 31. The full u64 also travels in the event `aux`.
fn wait_edge_bits(bits: u64) -> u32 {
    const CANCEL: u64 = abi::waitset::WAITSET_CANCEL;
    (bits as u32 & 0x7fff_ffff) | if bits & CANCEL != 0 { 1 << 31 } else { 0 }
}

/// Registration edge of one registered pid0 wait (see
/// `KlogEventId::RegisteredWaitArmed`). Diagnostic, lossy-with-counter.
pub(crate) fn emit_registered_wait_armed(seq: u64, requested: u64, mark: u32) {
    let payload = KlogAppEffectEdge {
        line_seq: seq,
        effect_code: wait_edge_bits(requested),
        status_code: 0,
        target_entity_id: mark,
        flags: 0,
    };
    let _ = with_ring(|ring| {
        ring.emit_pod(
            KlogEventId::RegisteredWaitArmed as u32,
            ActorId::DisplayOS as u32,
            0,
            seq,
            requested,
            &payload,
        )
    });
}

/// Resume edge of the same wait: errno, elapsed ms and the Kernel's
/// completion bits (see `KlogEventId::RegisteredWaitResumed`).
pub(crate) fn emit_registered_wait_resumed(
    seq: u64,
    requested: u64,
    errno: u32,
    elapsed_ms: u64,
    completion: u64,
) {
    let payload = KlogAppEffectEdge {
        line_seq: seq,
        effect_code: wait_edge_bits(requested),
        status_code: errno,
        target_entity_id: elapsed_ms.min(u64::from(u32::MAX)) as u32,
        flags: wait_edge_bits(completion),
    };
    let _ = with_ring(|ring| {
        ring.emit_pod(
            KlogEventId::RegisteredWaitResumed as u32,
            ActorId::DisplayOS as u32,
            0,
            seq,
            completion,
            &payload,
        )
    });
}

/// Result of the bounded idle window (see `KlogEventId::IdleWindowObserved`,
/// `IdleWindowServiceTicks`, `IdleWindowShellWork` and `IdleWindowSite`).
/// Diagnostic, lossless within the stream.
pub(crate) fn emit_idle_window(
    result: &crate::runtime::idle_window_core::IdleWindowResult,
    sites: &crate::runtime::idle_window_core::SiteTable,
    sites_busy: u32,
) {
    use crate::runtime::idle_window_core::IDLE_WINDOW_SERVICE_PIDS;
    let clamp = |value: u64| value.min(u64::from(u32::MAX)) as u32;
    let summary = KlogAppEffectEdge {
        line_seq: result.window_ms,
        effect_code: clamp(result.registered),
        status_code: clamp(result.event_wakes),
        target_entity_id: clamp(result.timer_wakes),
        flags: clamp(result.nohang),
    };
    let _ = with_ring(|ring| {
        ring.emit_pod(
            KlogEventId::IdleWindowObserved as u32,
            ActorId::DisplayOS as u32,
            clamp(result.cooperate),
            result.boundary_crossings_per_second(),
            result.scheduler_ticks,
            &summary,
        )
    });
    let work = KlogAppEffectEdge {
        line_seq: result.window_ms,
        effect_code: clamp(result.work.registered_wait_ms),
        status_code: clamp(result.work.presents),
        target_entity_id: clamp(result.work.draws),
        flags: result.work.state,
    };
    let _ = with_ring(|ring| {
        ring.emit_pod(
            KlogEventId::IdleWindowShellWork as u32,
            ActorId::DisplayOS as u32,
            clamp(result.work.deadline_waits),
            result.work.deadline_ms_sum,
            result.scheduler_ticks,
            &work,
        )
    });
    for (i, pid) in IDLE_WINDOW_SERVICE_PIDS.iter().enumerate() {
        let ticks = result.service_ticks[i];
        let payload = KlogAppEffectEdge {
            line_seq: result.window_ms,
            effect_code: *pid,
            status_code: u32::from(ticks == u64::MAX),
            target_entity_id: if ticks == u64::MAX { 0 } else { clamp(ticks) },
            flags: 0,
        };
        let _ = with_ring(|ring| {
            ring.emit_pod(
                KlogEventId::IdleWindowServiceTicks as u32,
                ActorId::DisplayOS as u32,
                *pid,
                u64::from(*pid),
                result.scheduler_ticks,
                &payload,
            )
        });
    }
    // Overflow = sites without a free slot plus notes dropped on re-entry.
    let overflow = u64::from(sites.overflow()) + u64::from(sites_busy);
    for (slot, site) in sites.entries().iter().enumerate() {
        let payload = KlogAppEffectEdge {
            line_seq: result.window_ms,
            effect_code: site.kind,
            status_code: site.count,
            target_entity_id: site.key,
            flags: site.line,
        };
        let _ = with_ring(|ring| {
            ring.emit_pod(
                KlogEventId::IdleWindowSite as u32,
                ActorId::DisplayOS as u32,
                slot as u32,
                overflow,
                result.scheduler_ticks,
                &payload,
            )
        });
    }
}

fn guest_command_correlation(run_id: TraceId128, command_seq: u64) -> Correlation128 {
    let mut bytes = run_id.0;
    for (dst, src) in bytes[8..].iter_mut().zip(command_seq.to_be_bytes()) {
        *dst ^= src;
    }
    Correlation128::from_bytes(bytes)
}

fn mapping_lease_correlation(receipt_digest: Digest256) -> Correlation128 {
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&receipt_digest.as_bytes()[..16]);
    Correlation128::from_bytes(bytes)
}

fn emit_mapping_lease_pod<T: KlogPod>(
    ring: &mut KlogRing<'_>,
    event_id: KlogEventId,
    lease_id: u64,
    receipt_digest: Digest256,
    payload: &T,
) -> bool {
    let emitted = ring.emit_pod_v2(
        event_id as u32,
        // This is a DisplayOS projection of a validated Kernel syscall receipt.
        // It is not a direct Kernel producer event and cannot independently
        // promote the pinned-mapping feature or host strict acceptance.
        ActorId::DisplayOS as u32,
        spawn_policy::DISPLAYOS_PID,
        mapping_lease_correlation(receipt_digest),
        lease_id,
        payload,
    );
    if emitted.is_err()
        && let Some(stream_id) = artifact_stream_id()
    {
        let _ = ring.invalidate_artifact_stream_with_event_if_space(
            stream_id,
            ActorId::DisplayOS as u32,
            spawn_policy::DISPLAYOS_PID,
            KlogArtifactStreamInvalidationReason::MappingLeaseProjectionLost,
        );
    }
    emitted.is_ok()
}

fn emit_mapping_lease_invalidated_with_ring(
    ring: &mut KlogRing<'_>,
    payload: &MappingLeaseInvalidatedV1,
) -> bool {
    if validate_mapping_lease_invalidated_v1(payload).is_err() {
        return false;
    }
    emit_mapping_lease_pod(
        ring,
        KlogEventId::MappingLeaseInvalidated,
        payload.lease_id,
        payload.receipt_digest,
        payload,
    )
}

fn emit_guest_command_pod<T: KlogPod>(
    event_id: KlogEventId,
    run_id: TraceId128,
    command_seq: u64,
    entity_id: u32,
    aux: u64,
    payload: &T,
) -> bool {
    with_ring(|ring| {
        ring.emit_pod_v2(
            event_id as u32,
            ActorId::DisplayOS as u32,
            entity_id,
            guest_command_correlation(run_id, command_seq),
            aux,
            payload,
        )
    })
    .is_some_and(|result| result.is_ok())
}

pub(crate) fn emit_guest_command_planned(payload: &KlogGuestCommandPlannedV1) -> bool {
    let emitted = emit_guest_command_pod(
        KlogEventId::GuestCommandPlanned,
        payload.run_id,
        payload.command_seq,
        0,
        u64::from(payload.command_kind),
        payload,
    );
    request_artifact_stream_snapshot_freeze();
    emitted
}

#[cfg(all(target_arch = "aarch64", target_os = "none", feature = "hello-hotload"))]
pub(crate) fn emit_hello_hotload<T: libos_common::trace::klog2::KlogPod>(
    event: KlogEventId,
    request: &[u8; 32],
    payload: &T,
) -> bool {
    if !matches!(
        event,
        KlogEventId::HelloHotloadMailboxReady
            | KlogEventId::HelloHotloadCapsuleCopied
            | KlogEventId::HelloHotloadPhaseObserved
            | KlogEventId::HelloHotloadInvalidated
            | KlogEventId::HelloHotloadDiagnosticsReceipt
    ) || *request == [0; 32]
    {
        return false;
    }
    let correlation = u128::from_le_bytes(request[..16].try_into().unwrap());
    let emitted = with_ring(|ring| {
        ring.emit_pod_v2(
            event as u32,
            ActorId::DisplayOS as u32,
            crate::DISPLAYOS_PID,
            Correlation128::from_u128(correlation),
            0,
            payload,
        )
    })
    .is_some_and(|result| result.is_ok());
    request_artifact_stream_snapshot_freeze();
    emitted
}

#[cfg(feature = "self-host-service-trial")]
pub(crate) fn emit_service_trial_telemetry(frame: &libos_common::telemetry_ring::TelemetryFrameV2) {
    let header = &frame.proc_header;
    let payload = KlogAppEffectEdge {
        line_seq: frame.seq,
        effect_code: header.active_count,
        status_code: header.returned_count,
        target_entity_id: header.truncated_count,
        flags: header.version,
    };
    let _ = with_ring(|ring| {
        ring.emit_pod_v2(
            KlogEventId::SelfHostServiceTelemetry as u32,
            ActorId::DisplayOS as u32,
            libos_common::spawn_policy::DIAGNOSTICSOS_PID,
            Correlation128::from_u128(0),
            frame.seq,
            &payload,
        )
    });
    request_artifact_stream_snapshot_freeze();
}

pub(crate) fn emit_self_host_service_output(
    trace: u64,
    req_seq: u64,
    pid: u32,
    offset: u32,
    bytes: &[u8],
) -> bool {
    use abi::klog2::{KlogSelfHostServiceOutputV1, SELF_HOST_SERVICE_FRAGMENT_BYTES};
    if bytes.is_empty() || bytes.len() > SELF_HOST_SERVICE_FRAGMENT_BYTES {
        return false;
    }
    let mut payload = KlogSelfHostServiceOutputV1 {
        offset,
        len: bytes.len() as u32,
        data: [0; SELF_HOST_SERVICE_FRAGMENT_BYTES],
    };
    payload.data[..bytes.len()].copy_from_slice(bytes);
    let emitted = with_ring(|ring| {
        ring.emit_pod_v2(
            KlogEventId::SelfHostServiceOutput as u32,
            ActorId::DisplayOS as u32,
            pid,
            Correlation128::from_u128(u128::from(trace)),
            req_seq,
            &payload,
        )
    })
    .is_some_and(|result| result.is_ok());
    if offset / 8192 != (offset + payload.len) / 8192 {
        request_artifact_stream_snapshot_freeze();
    }
    emitted
}

pub(crate) fn emit_hello_world_process_observed(
    payload: &abi::klog2::KlogHelloWorldProcessObservedV1,
) -> bool {
    if !abi::klog2::hello_world_observation_shape_valid_v1(payload)
        || libos_common::trace::klog2::hello_world_observation_digest_v1(payload)
            != Some(payload.output_digest)
    {
        return false;
    }
    let emitted = with_ring(|ring| {
        ring.emit_pod_v2(
            KlogEventId::HelloWorldProcessObserved as u32,
            ActorId::DisplayOS as u32,
            payload.pid,
            Correlation128::from_u128(u128::from(payload.spawn_trace_id)),
            payload.spawn_req_seq,
            payload,
        )
    })
    .is_some_and(|result| result.is_ok());
    request_artifact_stream_snapshot_freeze();
    emitted
}

pub(crate) fn emit_endpoint_mmio_cpu_read_observed(
    payload: &abi::endpoint_mmio::ProcessObservationV1,
) -> bool {
    if !payload.canonical() {
        return false;
    }
    let emitted = with_ring(|ring| {
        ring.emit_pod_v2(
            KlogEventId::EndpointMmioCpuReadObserved as u32,
            ActorId::DisplayOS as u32,
            payload.read.pid,
            Correlation128::from_u128(u128::from(payload.spawn_trace_id)),
            payload.spawn_req_seq,
            payload,
        )
    })
    .is_some_and(|result| result.is_ok());
    request_artifact_stream_snapshot_freeze();
    emitted
}

pub(crate) fn emit_endpoint_mmio_unproject_observed(
    payload: &abi::endpoint_mmio::UnprojectProcessObservationV1,
) -> bool {
    if !payload.canonical() {
        return false;
    }
    let emitted = with_ring(|ring| {
        ring.emit_pod_v2(
            KlogEventId::EndpointMmioUnprojectObserved as u32,
            ActorId::DisplayOS as u32,
            payload.process.read.pid,
            Correlation128::from_u128(u128::from(payload.process.spawn_trace_id)),
            payload.process.spawn_req_seq,
            payload,
        )
    })
    .is_some_and(|r| r.is_ok());
    request_artifact_stream_snapshot_freeze();
    emitted
}
#[cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    not(any(feature = "mac-graphics-workload", feature = "gio-proxy-diagnostic"))
))]
pub(crate) fn emit_root_graphics_observation(
    record: &abi::klog2::KlogRootGraphicsDisplayInfoV1,
) -> bool {
    let emitted = with_ring(|ring| {
        ring.emit_pod(
            KlogEventId::RootGraphicsDisplayInfoObserved as u32,
            ActorId::DisplayOS as u32,
            libos_common::spawn_policy::ORCHESTRATOROS_PID,
            record.nonce,
            record.generation,
            record,
        )
    })
    .is_some_and(|result| result.is_ok());
    if emitted {
        request_artifact_stream_snapshot_freeze();
    }
    emitted
}
/// Caller supplies the canonical, fixed-length frontend CPU-close record.
pub(crate) fn emit_gpu_probe_cpu_closed(
    trace: u64,
    seq: u64,
    pid: u32,
    record: &[u8; 320],
) -> bool {
    let emitted = with_ring(|ring| {
        // SAFETY: record is initialized and alive for the synchronous copy.
        unsafe {
            ring.emit_raw(libos_common::trace::klog2::KlogRawEventInput {
                event_id: KlogEventId::GpuProbeCpuClosedObserved as u32,
                meta: 0,
                actor_id: ActorId::DisplayOS as u32,
                entity_id: pid,
                correlation_id: trace,
                aux: seq,
                payload_ptr: record.as_ptr(),
                payload_len: 320,
            })
        }
    })
    .is_some_and(|r| r.is_ok());
    request_artifact_stream_snapshot_freeze();
    emitted
}
pub(crate) fn emit_gpu_prepare_progress(value: &abi::gpu_progress::ProgressV1) -> bool {
    if !value.canonical() {
        return false;
    }
    let bytes = value.encode();
    let emitted = with_ring(|ring| {
        // SAFETY: fixed initialized bytes remain live for this synchronous copy.
        unsafe {
            ring.emit_raw(libos_common::trace::klog2::KlogRawEventInput {
                event_id: KlogEventId::GpuPrepareProgressObserved as u32,
                meta: 0,
                actor_id: ActorId::DisplayOS as u32,
                entity_id: value.pid,
                correlation_id: value.trace,
                aux: value.request_seq,
                payload_ptr: bytes.as_ptr(),
                payload_len: bytes.len() as u16,
            })
        }
    })
    .is_some_and(|r| r.is_ok());
    request_artifact_stream_snapshot_freeze();
    emitted
}

pub(crate) fn emit_gpu_probe_invalidated(
    trace: u64,
    seq: u64,
    pid: u32,
    reason: u32,
    detail: u32,
) -> bool {
    if !(1..=10).contains(&reason) {
        return false;
    }
    let mut bytes = [0u8; 20];
    bytes[..4].copy_from_slice(&0x31585047u32.to_le_bytes());
    bytes[4..8].copy_from_slice(&[1, 0, 20, 0]);
    bytes[8..12].copy_from_slice(&7u32.to_le_bytes());
    bytes[12..16].copy_from_slice(&reason.to_le_bytes());
    bytes[16..20].copy_from_slice(&detail.to_le_bytes());
    let emitted = with_ring(|ring| unsafe {
        // Fixed initialized GPX1 diagnostic bytes; copied synchronously.
        ring.emit_raw(libos_common::trace::klog2::KlogRawEventInput {
            event_id: KlogEventId::GpuProbeCycleInvalidated as u32,
            meta: 0,
            actor_id: ActorId::DisplayOS as u32,
            entity_id: pid,
            correlation_id: trace,
            aux: seq,
            payload_ptr: bytes.as_ptr(),
            payload_len: bytes.len() as u16,
        })
    })
    .is_some_and(|r| r.is_ok());
    request_artifact_stream_snapshot_freeze();
    emitted
}

pub(crate) fn emit_gpu_mapped_completion(
    value: &libos_common::virtio::gpu_probe::completion::CompletionV1,
) -> bool {
    if !value.canonical() {
        return false;
    }
    let bytes = value.encode();
    let emitted = with_ring(|ring| unsafe {
        ring.emit_raw(libos_common::trace::klog2::KlogRawEventInput {
            event_id: KlogEventId::GpuMappedCommandCompleted as u32,
            meta: 0,
            actor_id: ActorId::DisplayOS as u32,
            entity_id: value.pid,
            correlation_id: value.trace,
            aux: value.seq,
            payload_ptr: bytes.as_ptr(),
            payload_len: bytes.len() as u16,
        })
    })
    .is_some_and(|r| r.is_ok());
    request_artifact_stream_snapshot_freeze();
    emitted
}

pub(crate) fn emit_gpu_scanout(
    value: &libos_common::virtio::gpu_probe::scanout::ScanoutV3,
) -> bool {
    if !value.canonical() {
        return false;
    }
    let bytes = value.encode();
    let emitted = with_ring(|ring| unsafe {
        ring.emit_raw(libos_common::trace::klog2::KlogRawEventInput {
            event_id: KlogEventId::GpuScanoutCompleted as u32,
            meta: 0,
            actor_id: ActorId::DisplayOS as u32,
            entity_id: value.pid,
            correlation_id: value.trace,
            aux: value.seq,
            payload_ptr: bytes.as_ptr(),
            payload_len: bytes.len() as u16,
        })
    })
    .is_some_and(|r| r.is_ok());
    request_artifact_stream_snapshot_freeze();
    emitted
}

pub(crate) fn emit_gpu_parent_observation(
    value: &libos_common::virtio::gpu_probe::observation::GpuObservationV3,
) -> bool {
    use libos_common::virtio::gpu_probe::observation::GpuObservationV3;
    if !value.canonical() {
        return false;
    }
    let id = match value {
        GpuObservationV3::FaultObserved(_) => KlogEventId::GpuFaultObserved,
        GpuObservationV3::IsolationClosed(_) => KlogEventId::GpuIsolationClosed,
        GpuObservationV3::Failure(_) => KlogEventId::GpuFaultDiagnosticFailure,
        _ => return false,
    };
    let (bytes, len) = value.encode();
    let armed = value.armed();
    let emitted = with_ring(|ring| unsafe {
        ring.emit_raw(libos_common::trace::klog2::KlogRawEventInput {
            event_id: id as u32,
            meta: 0,
            actor_id: ActorId::DisplayOS as u32,
            entity_id: armed.pid,
            correlation_id: armed.spawn_trace,
            aux: armed.spawn_seq,
            payload_ptr: bytes.as_ptr(),
            payload_len: len as u16,
        })
    })
    .is_some_and(|r| r.is_ok());
    request_artifact_stream_snapshot_freeze();
    emitted
}

pub(crate) fn emit_gpu_armed(value: &abi::gpu_arm::Observation) -> bool {
    if !value.canonical() {
        return false;
    }
    let bytes = value.encode();
    let emitted = with_ring(|ring| unsafe {
        // Fixed initialized data is synchronously copied. It grants no CAP.
        ring.emit_raw(libos_common::trace::klog2::KlogRawEventInput {
            event_id: KlogEventId::GpuProbeArmedObserved as u32,
            meta: 0,
            actor_id: ActorId::DisplayOS as u32,
            entity_id: value.pid,
            correlation_id: value.spawn_trace,
            aux: value.spawn_seq,
            payload_ptr: bytes.as_ptr(),
            payload_len: bytes.len() as u16,
        })
    })
    .is_some_and(|r| r.is_ok());
    request_artifact_stream_snapshot_freeze();
    emitted
}

pub(crate) fn emit_gpu_parent_state(value: &abi::gpu_parent_state::ObservationV1) -> bool {
    if !value.canonical() {
        return false;
    }
    let bytes = value.encode();
    let emitted = with_ring(|ring| unsafe {
        // Fixed diagnostic bytes copied synchronously; no root/CAP is exposed.
        ring.emit_raw(libos_common::trace::klog2::KlogRawEventInput {
            event_id: KlogEventId::GpuProbeParentStateObserved as u32,
            meta: 0,
            actor_id: ActorId::DisplayOS as u32,
            entity_id: 1,
            correlation_id: value.trace,
            aux: value.request_seq,
            payload_ptr: bytes.as_ptr(),
            payload_len: bytes.len() as u16,
        })
    })
    .is_some_and(|r| r.is_ok());
    request_artifact_stream_snapshot_freeze();
    emitted
}

pub(crate) fn emit_endpoint_mmio_invalidated(trace: u64, seq: u64, pid: u32, loss: u32) -> bool {
    let edge = KlogAppEffectEdge {
        line_seq: seq,
        effect_code: 1,
        status_code: loss,
        target_entity_id: pid,
        flags: 0,
    };
    let emitted = with_ring(|ring| {
        ring.emit_pod_v2(
            KlogEventId::EndpointMmioCycleInvalidated as u32,
            ActorId::DisplayOS as u32,
            pid,
            Correlation128::from_u128(u128::from(trace)),
            seq,
            &edge,
        )
    })
    .is_some_and(|r| r.is_ok());
    request_artifact_stream_snapshot_freeze();
    emitted
}

/// Diagnostic-only byte prefix from an already failed, bound observer.
pub(crate) fn emit_self_host_failed_prefix(
    trace: u64,
    seq: u64,
    pid: u32,
    failure: u32,
    bytes: &[u8],
) {
    if trace == 0
        || seq == 0
        || !abi::proc::is_dynamic_pid_v1(pid)
        || bytes.is_empty()
        || bytes.len() > abi::klog2::HELLO_WORLD_OBSERVATION_OUTPUT_MAX
    {
        return;
    }
    let mut payload = [0u8; 16 + abi::klog2::HELLO_WORLD_OBSERVATION_OUTPUT_MAX];
    payload[..8].copy_from_slice(b"K237OUT1");
    payload[8..12].copy_from_slice(&failure.to_le_bytes());
    payload[12..16].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
    payload[16..16 + bytes.len()].copy_from_slice(bytes);
    let _ = with_ring(|ring| unsafe {
        ring.emit_raw(libos_common::trace::klog2::KlogRawEventInput {
            event_id: KlogEventId::SelfHostFailedOutputPrefix as u32,
            meta: 0,
            actor_id: ActorId::DisplayOS as u32,
            entity_id: pid,
            correlation_id: trace,
            aux: seq,
            payload_ptr: payload.as_ptr(),
            payload_len: (16 + bytes.len()) as u16,
        })
    });
}

pub(crate) fn emit_hello_world_process_invalidated(
    trace: u64,
    seq: u64,
    pid: u32,
    status: u32,
    reason: u32,
) {
    let payload = KlogAppEffectEdge {
        line_seq: seq,
        effect_code: 1,
        status_code: status,
        target_entity_id: pid,
        flags: reason,
    };
    let _ = with_ring(|ring| {
        ring.emit_pod_v2(
            KlogEventId::HelloWorldProcessInvalidated as u32,
            ActorId::DisplayOS as u32,
            pid,
            Correlation128::from_u128(u128::from(trace)),
            seq,
            &payload,
        )
    });
    request_artifact_stream_snapshot_freeze();
}

pub(crate) fn emit_guest_command_spawned(payload: &KlogGuestCommandSpawnedV1) -> bool {
    let emitted = emit_guest_command_pod(
        KlogEventId::GuestCommandSpawned,
        payload.run_id,
        payload.command_seq,
        payload.pid,
        payload.spawn_req_seq,
        payload,
    );
    request_artifact_stream_snapshot_freeze();
    emitted
}

pub(crate) fn emit_guest_command_output_chunk(payload: &KlogGuestCommandOutputChunkV1) -> bool {
    let emitted = emit_guest_command_pod(
        KlogEventId::GuestCommandOutputChunk,
        payload.run_id,
        payload.command_seq,
        0,
        payload.chunk_seq,
        payload,
    );
    // Keep enough headroom that a proof-class append never relies on loss or
    // a text-log fallback while the host ACK lane drains frozen chunks.
    if payload.chunk_seq % 32 == 31 {
        request_artifact_stream_snapshot_freeze();
    }
    emitted
}

pub(crate) fn emit_guest_command_completed(payload: &KlogGuestCommandCompletedV1) -> bool {
    let emitted = emit_guest_command_pod(
        KlogEventId::GuestCommandCompleted,
        payload.run_id,
        payload.command_seq,
        payload.pid,
        payload.output_bytes,
        payload,
    );
    request_artifact_stream_snapshot_freeze();
    emitted
}

pub(crate) fn emit_guest_command_invalidated(payload: &KlogGuestCommandInvalidatedV1) -> bool {
    let emitted = emit_guest_command_pod(
        KlogEventId::GuestCommandInvalidated,
        payload.run_id,
        payload.command_seq,
        payload.pid,
        u64::from(payload.reason_code),
        payload,
    );
    request_artifact_stream_snapshot_freeze();
    emitted
}

pub(crate) fn emit_guest_command_linux_compat_provenance(
    payload: &KlogGuestCommandLinuxCompatProvenanceV1,
) -> bool {
    let emitted = emit_guest_command_pod(
        KlogEventId::GuestCommandLinuxCompatProvenance,
        payload.run_id,
        payload.command_seq,
        payload.linux_compat_pid,
        payload.binding_generation,
        payload,
    );
    request_artifact_stream_snapshot_freeze();
    emitted
}

pub(crate) fn emit_guest_codex_task_lifecycle(payload: &KlogGuestCodexTaskLifecycleV1) -> bool {
    let emitted = emit_guest_command_pod(
        KlogEventId::GuestCodexTaskLifecycle,
        payload.run_id,
        payload.command_seq,
        0,
        u64::from(payload.transition),
        payload,
    );
    request_artifact_stream_snapshot_freeze();
    emitted
}

pub(crate) fn emit_guest_codex_auth_projection_lifecycle(
    payload: &KlogGuestCodexAuthProjectionLifecycleV1,
) -> bool {
    let emitted = emit_guest_command_pod(
        KlogEventId::GuestCodexAuthProjectionLifecycle,
        payload.run_id,
        payload.transition_sequence,
        0,
        (u64::from(payload.phase) << 32) | u64::from(payload.reason),
        payload,
    );
    request_artifact_stream_snapshot_freeze();
    emitted
}

pub(crate) fn invalidate_guest_command_artifact_stream() {
    let _ = with_ring(|ring| {
        if let Some(stream_id) = artifact_stream_id() {
            let _ = ring.invalidate_artifact_stream_with_event_if_space(
                stream_id,
                ActorId::DisplayOS as u32,
                spawn_policy::DISPLAYOS_PID,
                KlogArtifactStreamInvalidationReason::GuestCommandInvalidated,
            );
        }
    });
    request_artifact_stream_snapshot_freeze();
}

fn emit_display_contract_edge(
    event: KlogEventId,
    session_id: u64,
    surface_id: u32,
    object_id: u32,
    serial: u32,
    level: u16,
    flags: u16,
) {
    let payload = KlogWaylandEdge {
        session_id: session_id.min(u32::MAX as u64) as u32,
        client_id: 0,
        surface_id,
        object_id,
        serial,
        level,
        flags,
    };
    let entity_id = if surface_id != 0 {
        surface_id
    } else {
        object_id
    };
    let _ = with_ring(|ring| {
        ring.emit_pod(
            event as u32,
            ActorId::DisplayOS as u32,
            entity_id,
            session_id,
            serial as u64,
            &payload,
        )
    });
}

pub(crate) fn emit_display_session_created(session_id: u64) {
    emit_display_contract_edge(
        KlogEventId::DisplaySessionCreated,
        session_id,
        0,
        session_id.min(u32::MAX as u64) as u32,
        0,
        1,
        0,
    );
}

pub(crate) fn emit_input_device_ready(device_kind: u16, device_id: u32) {
    emit_display_contract_edge(
        KlogEventId::InputDeviceReady,
        0,
        0,
        device_id,
        0,
        1,
        device_kind,
    );
}

pub(crate) fn emit_focus_route_changed(surface_id: u32, owner_pid: u32) {
    emit_display_contract_edge(
        KlogEventId::FocusRouteChanged,
        0,
        surface_id,
        owner_pid,
        0,
        1,
        0,
    );
}

pub(crate) fn emit_input_event_routed(
    surface_id: u32,
    owner_pid: u32,
    input_kind: u16,
    flags: u16,
) {
    emit_display_contract_edge(
        KlogEventId::InputEventRouted,
        0,
        surface_id,
        owner_pid,
        input_kind as u32,
        1,
        flags,
    );
}

#[derive(Clone, Copy)]
pub(crate) struct DisplayAuthorityEvent {
    pub(crate) event: KlogEventId,
    pub(crate) session_id: u64,
    pub(crate) surface_id: u64,
    pub(crate) serial: Option<u32>,
    pub(crate) role: u16,
    pub(crate) readiness_level: u16,
    pub(crate) commit_sequence: Option<u64>,
    pub(crate) frame_sequence: Option<u64>,
    pub(crate) flags: u32,
}

pub(crate) fn emit_display_authority_event(authority: DisplayAuthorityEvent) {
    if matches!(
        authority.event,
        KlogEventId::WindowReady | KlogEventId::PresentableSurfaceReady
    ) {
        let payload = KlogWaylandWindowReady {
            session_id: authority.session_id.min(u32::MAX as u64) as u32,
            client_id: 0,
            surface_id: authority.surface_id.min(u32::MAX as u64) as u32,
            xdg_surface_id: 0,
            xdg_toplevel_id: 0,
            configure_serial: authority.serial.unwrap_or(0),
            proof_authority: ProofAuthority::DisplayObserved as u16,
            role: authority.role,
            lifecycle_level: authority.readiness_level,
            reserved: 0,
        };
        let _ = with_ring(|ring| {
            ring.emit_pod(
                authority.event as u32,
                ActorId::DisplayOS as u32,
                payload.surface_id,
                authority.session_id,
                authority.serial.unwrap_or(0) as u64,
                &payload,
            )
        });
        return;
    }
    let object_id = authority
        .frame_sequence
        .or(authority.commit_sequence)
        .unwrap_or(authority.surface_id)
        .min(u32::MAX as u64) as u32;
    let payload = KlogWaylandEdge {
        session_id: authority.session_id.min(u32::MAX as u64) as u32,
        client_id: 0,
        surface_id: authority.surface_id.min(u32::MAX as u64) as u32,
        object_id,
        serial: authority.serial.unwrap_or(0),
        level: authority.readiness_level,
        flags: authority.flags.min(u16::MAX as u32) as u16,
    };
    let _ = with_ring(|ring| {
        ring.emit_pod(
            authority.event as u32,
            ActorId::DisplayOS as u32,
            payload.surface_id,
            authority.session_id,
            authority.serial.unwrap_or(0) as u64,
            &payload,
        )
    });
}

pub(crate) fn drain_log_mesh_tick() -> usize {
    let published = publish_artifact_stream_tick();
    if published != 0 {
        // A chunk publication is the clock-independent cadence of the probe
        // progress snapshots; it runs whether or not the spawn tick runs.
        crate::orchestrator::spawn::observe_wayland_probe_progress_counters();
    }
    published.saturating_add(drain_log_mesh_fragments(LOG_MESH_FRAGMENT_RECORDS_PER_TICK))
}

fn drain_log_mesh_fragments(max_fragments: usize) -> usize {
    if max_fragments == 0 || !INIT.load(Ordering::Acquire) || !crate::log_mesh::is_ready() {
        return 0;
    }

    let mut emitted = 0usize;
    for _ in 0..max_fragments {
        let mut fragment = [0u8; LOG_MESH_FRAGMENT_BYTES];
        let Some(snapshot) = next_log_mesh_drain_fragment(&mut fragment) else {
            break;
        };

        let generation = log_mesh_generation_for_chunk(snapshot.chunk_seq);
        let mut line = heapless::String::<960>::new();
        if write_displayos_dump_fragment_line(
            &mut line,
            DisplayosDumpFragmentLine {
                generation,
                snapshot,
                fragment: &fragment[..snapshot.returned_bytes],
            },
        )
        .is_err()
        {
            break;
        }
        crate::log_mesh::push_record(line.as_bytes());
        advance_log_mesh_diagnostic_cursor(snapshot);
        emitted = emitted.saturating_add(1);
    }
    emitted
}

#[derive(Clone, Copy)]
struct LogMeshDrainFragment {
    chunk_seq: u64,
    offset: usize,
    returned_bytes: usize,
    total_bytes: usize,
    next_offset: usize,
    dropped_proof: u64,
    dropped_diag: u64,
    dropped_perf: u64,
    source: &'static str,
}

struct DisplayosDumpFragmentLine<'a> {
    generation: usize,
    snapshot: LogMeshDrainFragment,
    fragment: &'a [u8],
}

fn next_log_mesh_drain_fragment(
    fragment: &mut [u8; LOG_MESH_FRAGMENT_BYTES],
) -> Option<LogMeshDrainFragment> {
    with_ring(|ring| next_active_log_mesh_fragment(ring, fragment)).flatten()
}

fn next_active_log_mesh_fragment(
    ring: &mut KlogRing<'static>,
    fragment: &mut [u8; LOG_MESH_FRAGMENT_BYTES],
) -> Option<LogMeshDrainFragment> {
    let chunk_seq = ring.chunk_seq();
    let committed = ring.committed_bytes();
    if committed.is_empty() {
        return None;
    }
    let chunk_seq_usize = chunk_seq.min(usize::MAX as u64) as usize;
    if LOG_MESH_DRAIN_CHUNK_SEQ.load(Ordering::Acquire) != chunk_seq_usize {
        LOG_MESH_DRAIN_OFFSET.store(0, Ordering::Release);
    }
    let mut offset = LOG_MESH_DRAIN_OFFSET.load(Ordering::Acquire);
    if offset > committed.len() {
        offset = 0;
    }
    if offset >= committed.len() {
        return None;
    }
    let returned_bytes = core::cmp::min(LOG_MESH_FRAGMENT_BYTES, committed.len() - offset);
    fragment[..returned_bytes].copy_from_slice(&committed[offset..offset + returned_bytes]);
    Some(LogMeshDrainFragment {
        chunk_seq,
        offset,
        returned_bytes,
        total_bytes: committed.len(),
        next_offset: offset + returned_bytes,
        dropped_proof: ring.dropped_proof(),
        dropped_diag: ring.dropped_diag(),
        dropped_perf: ring.dropped_perf(),
        source: "active",
    })
}

fn log_mesh_generation_for_chunk(chunk_seq: u64) -> usize {
    let chunk_seq = chunk_seq.min(usize::MAX as u64) as usize;
    if LOG_MESH_DRAIN_CHUNK_SEQ.load(Ordering::Acquire) != chunk_seq {
        LOG_MESH_DRAIN_CHUNK_SEQ.store(chunk_seq, Ordering::Release);
        LOG_MESH_DRAIN_OFFSET.store(0, Ordering::Release);
        LOG_MESH_DRAIN_GENERATION.fetch_add(1, Ordering::AcqRel) + 1
    } else {
        LOG_MESH_DRAIN_GENERATION.load(Ordering::Acquire)
    }
}

fn advance_log_mesh_diagnostic_cursor(snapshot: LogMeshDrainFragment) {
    if snapshot.source == "active" {
        LOG_MESH_DRAIN_OFFSET.store(snapshot.next_offset, Ordering::Release);
    }
}

fn write_displayos_dump_fragment_line<W: Write>(
    out: &mut W,
    line: DisplayosDumpFragmentLine<'_>,
) -> core::fmt::Result {
    let snapshot = line.snapshot;
    write!(
        out,
        "{{\"fmt\":\"klog2-chunk-hex\",\"p\":\"displayos\",\"src\":\"{}\",\"m\":\"trace_id=0\",\"g\":{},\"q\":{},\"o\":{},\"r\":{},\"t\":{},\"n\":{},\"c\":{},\"dp\":{},\"dd\":{},\"df\":{},\"h\":\"",
        snapshot.source,
        line.generation,
        snapshot.chunk_seq,
        snapshot.offset,
        snapshot.returned_bytes,
        snapshot.total_bytes,
        snapshot.next_offset,
        if snapshot.next_offset >= snapshot.total_bytes {
            1
        } else {
            0
        },
        snapshot.dropped_proof,
        snapshot.dropped_diag,
        snapshot.dropped_perf
    )?;
    write_hex(out, line.fragment)?;
    out.write_str("\"}")
}

fn write_hex<W: Write>(out: &mut W, bytes: &[u8]) -> core::fmt::Result {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for &byte in bytes {
        out.write_char(HEX[(byte >> 4) as usize] as char)?;
        out.write_char(HEX[(byte & 0x0f) as usize] as char)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn artifact_stream_descriptor_requires_doorbell_pair() {
        let mut backing = KlogAlignedBuffer::<512>::zeroed();
        let ring = KlogRing::init_v2(
            backing.as_mut_slice(),
            spawn_policy::DISPLAYOS_PID,
            KlogProducerKind::DisplayOS,
            0,
        )
        .expect("ring");
        assert!(
            artifact_stream_descriptor_for_ring_with_start_and_pair(&ring, 0, None).is_none(),
            "pair-blocked DisplayOS path must not publish a descriptor"
        );
    }

    #[test]
    fn artifact_stream_doorbell_blocker_is_diagnostic_only() {
        let diagnostic = artifact_stream_doorbell_pair_error_diagnostic(
            ArtifactStreamDoorbellPairError::PairAtomicCreateUnavailable,
        );
        for required in [
            b"\"role\":\"diagnostic_fallback\"".as_slice(),
            b"\"acceptance_eligible\":false".as_slice(),
            b"\"release_proof\":false".as_slice(),
            b"\"blocked\":true".as_slice(),
            b"\"blocking_reason\":\"eventtx_pair_atomic_create_unavailable\"".as_slice(),
        ] {
            assert!(
                diagnostic
                    .windows(required.len())
                    .any(|window| window == required),
                "doorbell blocker diagnostic lost required fail-closed field"
            );
        }
    }
}
