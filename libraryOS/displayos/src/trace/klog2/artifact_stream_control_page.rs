use abi::klog2::{
    ARTIFACT_STREAM_CONTROL_PAGE_BYTES_V1, ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_OFFSET_V1,
    ARTIFACT_STREAM_CONTROL_PAGE_MAGIC_V1, ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1,
    ARTIFACT_STREAM_CONTROL_PAGE_SLOTS_OFFSET_V1, ARTIFACT_STREAM_CONTROL_PAGE_STATIC_OFFSET_V1,
    ARTIFACT_STREAM_CONTROL_PAGE_VERSION_V1, ARTIFACT_STREAM_DESCRIPTOR_FLAG_CONTROL_PAGE_V1,
    ArtifactStreamControlPageDynamicV1, ArtifactStreamControlPageHeaderV1,
    ArtifactStreamControlPageSlotV1, ArtifactStreamControlPageStaticV1,
    ArtifactStreamControlPageV1,
};
use abi::proof::Digest256;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU64, Ordering};
use libos_common::artifact_stream::{
    artifact_stream_control_page_producer_generation,
    artifact_stream_control_page_static_binding_digest,
};
use spin::Mutex;

const PINNED_BINDING_IDENTITY_DIGEST_MISSING: &str =
    "control_page_pinned_mapping_identity_digest_missing";
const PINNED_BINDING_IDENTITY_DRIFT: &str = "control_page_pinned_mapping_identity_drift";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PublishError {
    ControlPageLayoutMismatch,
    DescriptorFlagMissing,
    NotInitialized,
    OccupiedSlotCountMismatch,
    PublicationInProgress,
    PublicationSequenceExhausted,
    PublicationSequenceZero,
    StaticBindingDigestMissing,
    StaticBindingMismatch,
}

impl PublishError {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::ControlPageLayoutMismatch => "control_page_layout_mismatch",
            Self::DescriptorFlagMissing => "control_page_descriptor_flag_missing",
            Self::NotInitialized => "control_page_not_initialized",
            Self::OccupiedSlotCountMismatch => "control_page_occupied_slot_count_mismatch",
            Self::PublicationInProgress => "control_page_publication_in_progress",
            Self::PublicationSequenceExhausted => "control_page_publication_sequence_exhausted",
            Self::PublicationSequenceZero => "control_page_publication_sequence_zero",
            Self::StaticBindingDigestMissing => "control_page_static_binding_digest_missing",
            Self::StaticBindingMismatch => "control_page_static_binding_mismatch",
        }
    }
}

#[repr(align(4096))]
struct Storage(UnsafeCell<[u8; ARTIFACT_STREAM_CONTROL_PAGE_BYTES_V1]>);

// DisplayOS has one ArtifactStream producer. Readers use publication_seq as a
// seqlock and never receive authorization from this page.
unsafe impl Sync for Storage {}

static STORAGE: Storage = Storage(UnsafeCell::new(
    [0u8; ARTIFACT_STREAM_CONTROL_PAGE_BYTES_V1],
));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PinnedBindingIdentity {
    pub(super) identity_digest: Digest256,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PinnedBindingState<T> {
    Uninitialized,
    Bound {
        identity_digest: Digest256,
        binding: T,
    },
    Failed {
        identity_digest: Digest256,
        reason: &'static str,
    },
}

struct PinnedBindingCache<T> {
    state: PinnedBindingState<T>,
}

impl<T: Copy> PinnedBindingCache<T> {
    const fn new() -> Self {
        Self {
            state: PinnedBindingState::Uninitialized,
        }
    }

    fn get_or_bind<F>(
        &mut self,
        identity: PinnedBindingIdentity,
        bind: F,
    ) -> Result<T, &'static str>
    where
        F: FnOnce() -> Result<T, &'static str>,
    {
        match self.state {
            PinnedBindingState::Uninitialized => {
                if identity.identity_digest.is_zero() {
                    return Err(PINNED_BINDING_IDENTITY_DIGEST_MISSING);
                }
                match bind() {
                    Ok(binding) => {
                        self.state = PinnedBindingState::Bound {
                            identity_digest: identity.identity_digest,
                            binding,
                        };
                        Ok(binding)
                    }
                    Err(reason) => {
                        self.state = PinnedBindingState::Failed {
                            identity_digest: identity.identity_digest,
                            reason,
                        };
                        Err(reason)
                    }
                }
            }
            PinnedBindingState::Bound {
                identity_digest,
                binding,
            } => {
                if identity.identity_digest == identity_digest {
                    Ok(binding)
                } else {
                    self.state = PinnedBindingState::Failed {
                        identity_digest,
                        reason: PINNED_BINDING_IDENTITY_DRIFT,
                    };
                    Err(PINNED_BINDING_IDENTITY_DRIFT)
                }
            }
            PinnedBindingState::Failed {
                identity_digest,
                reason,
            } => {
                if identity.identity_digest == identity_digest {
                    Err(reason)
                } else {
                    self.state = PinnedBindingState::Failed {
                        identity_digest,
                        reason: PINNED_BINDING_IDENTITY_DRIFT,
                    };
                    Err(PINNED_BINDING_IDENTITY_DRIFT)
                }
            }
        }
    }
}

// Static V1 buffers or the selected initial export have one pinned identity
// for the full DisplayOS address-space lifetime. There is deliberately no
// production reset/rebind API.
static PINNED_STATIC_BINDING: Mutex<PinnedBindingCache<ArtifactStreamControlPageStaticV1>> =
    Mutex::new(PinnedBindingCache::new());

struct ControlPageProducerState {
    static_binding: Option<ArtifactStreamControlPageStaticV1>,
    committed_even_seq: u64,
    slots: [ArtifactStreamControlPageSlotV1; ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1],
    writer_active: bool,
    #[cfg(test)]
    exported_page_readbacks: usize,
}

impl ControlPageProducerState {
    const fn new() -> Self {
        Self {
            static_binding: None,
            committed_even_seq: 0,
            slots: [ArtifactStreamControlPageSlotV1::ZERO;
                ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1],
            writer_active: false,
            #[cfg(test)]
            exported_page_readbacks: 0,
        }
    }
}

static PRODUCER_STATE: Mutex<ControlPageProducerState> =
    Mutex::new(ControlPageProducerState::new());

pub(super) fn pinned_static_binding<F>(
    identity: PinnedBindingIdentity,
    bind: F,
) -> Result<ArtifactStreamControlPageStaticV1, &'static str>
where
    F: FnOnce() -> Result<ArtifactStreamControlPageStaticV1, &'static str>,
{
    PINNED_STATIC_BINDING.lock().get_or_bind(identity, bind)
}

pub(super) fn base() -> usize {
    #[cfg(not(test))]
    if let Some(base) = super::initial_export::status_base() {
        return base;
    }
    unsafe { (*STORAGE.0.get()).as_mut_ptr() as usize }
}

fn page_ptr() -> *mut ArtifactStreamControlPageV1 {
    base() as *mut ArtifactStreamControlPageV1
}

fn sequence_ptr(page: *mut ArtifactStreamControlPageV1) -> *const AtomicU64 {
    unsafe { core::ptr::addr_of!((*page).header.publication_seq) as *const AtomicU64 }
}

pub(super) fn publication_seq() -> u64 {
    PRODUCER_STATE.lock().committed_even_seq
}

pub(super) fn is_initialized() -> bool {
    PRODUCER_STATE.lock().static_binding.is_some()
}

pub(super) fn private_slots()
-> [ArtifactStreamControlPageSlotV1; ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1] {
    PRODUCER_STATE.lock().slots
}

fn page_for_static_body(
    static_body: ArtifactStreamControlPageStaticV1,
) -> ArtifactStreamControlPageV1 {
    ArtifactStreamControlPageV1 {
        header: ArtifactStreamControlPageHeaderV1 {
            magic: ARTIFACT_STREAM_CONTROL_PAGE_MAGIC_V1,
            version: ARTIFACT_STREAM_CONTROL_PAGE_VERSION_V1,
            header_len: core::mem::size_of::<ArtifactStreamControlPageHeaderV1>() as u16,
            page_len: ARTIFACT_STREAM_CONTROL_PAGE_BYTES_V1 as u32,
            publication_seq: 1,
            static_offset: ARTIFACT_STREAM_CONTROL_PAGE_STATIC_OFFSET_V1,
            static_len: core::mem::size_of::<ArtifactStreamControlPageStaticV1>() as u16,
            dynamic_offset: ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_OFFSET_V1,
            dynamic_len: core::mem::size_of::<ArtifactStreamControlPageDynamicV1>() as u16,
            slots_offset: ARTIFACT_STREAM_CONTROL_PAGE_SLOTS_OFFSET_V1,
            slot_len: core::mem::size_of::<ArtifactStreamControlPageSlotV1>() as u16,
            slot_count: ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1 as u16,
            reserved0: 0,
            generation: static_body.producer_generation,
            reserved: [0; 16],
        },
        static_body,
        dynamic_body: ArtifactStreamControlPageDynamicV1::default(),
        slots: [ArtifactStreamControlPageSlotV1::default();
            ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1],
        reserved: [0; 3008],
    }
}

fn write_initial_state_at(
    page: *mut ArtifactStreamControlPageV1,
    state: &mut ControlPageProducerState,
    static_body: ArtifactStreamControlPageStaticV1,
) {
    unsafe {
        core::ptr::write(page, page_for_static_body(static_body));
    }
    core::sync::atomic::fence(Ordering::SeqCst);
    unsafe { &*sequence_ptr(page) }.store(2, Ordering::Release);
    state.static_binding = Some(static_body);
    state.committed_even_seq = 2;
    state.slots =
        [ArtifactStreamControlPageSlotV1::ZERO; ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1];
    state.writer_active = false;
}

fn validate_static_binding(
    static_body: ArtifactStreamControlPageStaticV1,
) -> Result<(), PublishError> {
    if static_body.descriptor_flags & ARTIFACT_STREAM_DESCRIPTOR_FLAG_CONTROL_PAGE_V1 == 0 {
        return Err(PublishError::DescriptorFlagMissing);
    }
    if static_body.static_binding_digest.is_zero() {
        return Err(PublishError::StaticBindingDigestMissing);
    }
    if static_body.producer_generation == 0
        || static_body.lease_id == 0
        || static_body.address_space_incarnation == 0
        || static_body.mapping_epoch == 0
        || static_body.mapping_receipt_digest.is_zero()
        || static_body.mapping_spans_digest.is_zero()
        || static_body.reserved5 != 0
        || static_body.control_page_self_pa == 0
        || static_body.control_page_len != ARTIFACT_STREAM_CONTROL_PAGE_BYTES_V1 as u32
        || static_body.control_page_version != ARTIFACT_STREAM_CONTROL_PAGE_VERSION_V1
        || static_body.control_page_header_len
            != core::mem::size_of::<ArtifactStreamControlPageHeaderV1>() as u16
        || static_body.control_page_static_offset != ARTIFACT_STREAM_CONTROL_PAGE_STATIC_OFFSET_V1
        || static_body.control_page_static_len
            != core::mem::size_of::<ArtifactStreamControlPageStaticV1>() as u16
        || static_body.control_page_dynamic_offset != ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_OFFSET_V1
        || static_body.control_page_dynamic_len
            != core::mem::size_of::<ArtifactStreamControlPageDynamicV1>() as u16
        || static_body.control_page_slots_offset != ARTIFACT_STREAM_CONTROL_PAGE_SLOTS_OFFSET_V1
        || static_body.control_page_slot_len
            != core::mem::size_of::<ArtifactStreamControlPageSlotV1>() as u16
        || static_body.control_page_slot_count != ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1 as u16
    {
        return Err(PublishError::ControlPageLayoutMismatch);
    }
    if artifact_stream_control_page_producer_generation(&static_body)
        != static_body.producer_generation
        || Digest256::from_bytes(artifact_stream_control_page_static_binding_digest(
            &static_body,
        )) != static_body.static_binding_digest
    {
        return Err(PublishError::StaticBindingMismatch);
    }
    Ok(())
}

fn initialize_state_at(
    page: *mut ArtifactStreamControlPageV1,
    state: &mut ControlPageProducerState,
    static_body: ArtifactStreamControlPageStaticV1,
) -> Result<(), PublishError> {
    validate_static_binding(static_body)?;
    if let Some(current) = state.static_binding {
        return if current == static_body {
            Ok(())
        } else {
            Err(PublishError::StaticBindingMismatch)
        };
    }

    write_initial_state_at(page, state, static_body);
    Ok(())
}

pub(super) fn initialize(
    static_body: ArtifactStreamControlPageStaticV1,
) -> Result<(), PublishError> {
    let mut state = PRODUCER_STATE.lock();
    initialize_state_at(page_ptr(), &mut state, static_body)
}

fn publish_state_at(
    page: *mut ArtifactStreamControlPageV1,
    state: &mut ControlPageProducerState,
    dynamic: ArtifactStreamControlPageDynamicV1,
    slots: [ArtifactStreamControlPageSlotV1; ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1],
) -> Result<u64, PublishError> {
    if state.static_binding.is_none() {
        return Err(PublishError::NotInitialized);
    }
    if state.writer_active {
        return Err(PublishError::PublicationInProgress);
    }
    let current = state.committed_even_seq;
    if current == 0 {
        return Err(PublishError::PublicationSequenceZero);
    }
    if current & 1 != 0 {
        return Err(PublishError::PublicationInProgress);
    }
    let published = current
        .checked_add(2)
        .ok_or(PublishError::PublicationSequenceExhausted)?;
    let publishing = current + 1;
    state.writer_active = true;
    let sequence = unsafe { &*sequence_ptr(page) };
    sequence.store(publishing, Ordering::Release);
    core::sync::atomic::fence(Ordering::SeqCst);
    unsafe {
        core::ptr::write_volatile(core::ptr::addr_of_mut!((*page).dynamic_body), dynamic);
        core::ptr::write_volatile(core::ptr::addr_of_mut!((*page).slots), slots);
    }
    core::sync::atomic::fence(Ordering::SeqCst);
    sequence.store(published, Ordering::Release);
    state.committed_even_seq = published;
    state.slots = slots;
    state.writer_active = false;
    Ok(published)
}

pub(super) fn publish(
    dynamic: ArtifactStreamControlPageDynamicV1,
    slots: [ArtifactStreamControlPageSlotV1; ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1],
) -> Result<u64, PublishError> {
    let occupied_slot_count = slots
        .iter()
        .filter(|slot| {
            slot.flags & abi::klog2::ARTIFACT_STREAM_CONTROL_PAGE_SLOT_FLAG_OCCUPIED != 0
        })
        .count()
        .min(u16::MAX as usize) as u16;
    if dynamic.occupied_slot_count != occupied_slot_count {
        return Err(PublishError::OccupiedSlotCountMismatch);
    }
    let mut state = PRODUCER_STATE.lock();
    publish_state_at(page_ptr(), &mut state, dynamic, slots)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_static_body() -> ArtifactStreamControlPageStaticV1 {
        let mut body = ArtifactStreamControlPageStaticV1 {
            descriptor_flags: ARTIFACT_STREAM_DESCRIPTOR_FLAG_CONTROL_PAGE_V1,
            descriptor_digest: Digest256::from_bytes([0xa5; 32]),
            lease_id: 0x11,
            address_space_incarnation: 0x22,
            mapping_epoch: 0x33,
            mapping_receipt_digest: Digest256::from_bytes([0xb4; 32]),
            mapping_spans_digest: Digest256::from_bytes([0xc5; 32]),
            control_page_self_pa: 0x4000_1000,
            control_page_len: ARTIFACT_STREAM_CONTROL_PAGE_BYTES_V1 as u32,
            control_page_version: ARTIFACT_STREAM_CONTROL_PAGE_VERSION_V1,
            control_page_header_len: core::mem::size_of::<ArtifactStreamControlPageHeaderV1>()
                as u16,
            control_page_static_offset: ARTIFACT_STREAM_CONTROL_PAGE_STATIC_OFFSET_V1,
            control_page_static_len: core::mem::size_of::<ArtifactStreamControlPageStaticV1>()
                as u16,
            control_page_dynamic_offset: ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_OFFSET_V1,
            control_page_dynamic_len: core::mem::size_of::<ArtifactStreamControlPageDynamicV1>()
                as u16,
            control_page_slots_offset: ARTIFACT_STREAM_CONTROL_PAGE_SLOTS_OFFSET_V1,
            control_page_slot_len: core::mem::size_of::<ArtifactStreamControlPageSlotV1>() as u16,
            control_page_slot_count: ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1 as u16,
            ..ArtifactStreamControlPageStaticV1::default()
        };
        body.producer_generation = artifact_stream_control_page_producer_generation(&body);
        body.static_binding_digest =
            Digest256::from_bytes(artifact_stream_control_page_static_binding_digest(&body));
        body
    }

    fn read_exported_page_for_test(
        page: *mut ArtifactStreamControlPageV1,
        state: &mut ControlPageProducerState,
    ) -> ArtifactStreamControlPageV1 {
        state.exported_page_readbacks = state.exported_page_readbacks.saturating_add(1);
        unsafe { core::ptr::read_volatile(page) }
    }

    fn pinned_identity(byte: u8) -> PinnedBindingIdentity {
        PinnedBindingIdentity {
            identity_digest: Digest256::from_bytes([byte; 32]),
        }
    }

    #[test]
    fn pinned_binding_success_is_bound_once_across_thousand_calls() {
        let mut cache = PinnedBindingCache::new();
        let identity = pinned_identity(0x11);
        let mut bind_calls = 0usize;

        for _ in 0..1_000 {
            assert_eq!(
                cache.get_or_bind(identity, || {
                    bind_calls = bind_calls.saturating_add(1);
                    Ok(0x4000u64)
                }),
                Ok(0x4000)
            );
        }

        assert_eq!(bind_calls, 1);
        assert_eq!(
            cache.state,
            PinnedBindingState::Bound {
                identity_digest: identity.identity_digest,
                binding: 0x4000,
            }
        );
    }

    #[test]
    fn pinned_binding_failure_is_negative_cached_across_thousand_calls() {
        let mut cache = PinnedBindingCache::<u64>::new();
        let identity = pinned_identity(0x22);
        let mut bind_calls = 0usize;

        for _ in 0..1_000 {
            assert_eq!(
                cache.get_or_bind(identity, || {
                    bind_calls = bind_calls.saturating_add(1);
                    Err("synthetic_pte_span_missing")
                }),
                Err("synthetic_pte_span_missing")
            );
        }

        assert_eq!(bind_calls, 1);
        assert_eq!(
            cache.state,
            PinnedBindingState::Failed {
                identity_digest: identity.identity_digest,
                reason: "synthetic_pte_span_missing",
            }
        );
    }

    #[test]
    fn pinned_binding_identity_drift_latches_failure_without_rebind() {
        let original = pinned_identity(0x33);
        let identity_drift = pinned_identity(0x44);
        let mut cache = PinnedBindingCache::new();
        let mut bind_calls = 0usize;
        assert_eq!(
            cache.get_or_bind(original, || {
                bind_calls = bind_calls.saturating_add(1);
                Ok(7u64)
            }),
            Ok(7)
        );
        assert_eq!(
            cache.get_or_bind(identity_drift, || {
                bind_calls = bind_calls.saturating_add(1);
                Ok(9)
            }),
            Err(PINNED_BINDING_IDENTITY_DRIFT)
        );
        assert_eq!(
            cache.get_or_bind(original, || {
                bind_calls = bind_calls.saturating_add(1);
                Ok(11)
            }),
            Err(PINNED_BINDING_IDENTITY_DRIFT)
        );
        assert_eq!(bind_calls, 1);

        let mut failed = PinnedBindingCache::<u64>::new();
        let mut bind_calls = 0usize;
        assert_eq!(
            failed.get_or_bind(original, || {
                bind_calls = bind_calls.saturating_add(1);
                Err("synthetic_bind_failure")
            }),
            Err("synthetic_bind_failure")
        );
        assert_eq!(
            failed.get_or_bind(identity_drift, || {
                bind_calls = bind_calls.saturating_add(1);
                Ok(13)
            }),
            Err(PINNED_BINDING_IDENTITY_DRIFT)
        );
        assert_eq!(bind_calls, 1);
    }

    #[test]
    fn pinned_binding_rejects_incomplete_initial_identity_without_binding() {
        let identities = [PinnedBindingIdentity {
            identity_digest: Digest256::zero(),
        }];

        for identity in identities {
            let mut cache = PinnedBindingCache::new();
            let mut bind_calls = 0usize;
            assert!(
                cache
                    .get_or_bind(identity, || {
                        bind_calls = bind_calls.saturating_add(1);
                        Ok(17u64)
                    })
                    .is_err()
            );
            assert_eq!(bind_calls, 0);
            assert_eq!(cache.state, PinnedBindingState::Uninitialized);
        }
    }

    #[test]
    fn storage_and_wire_layout_are_one_aligned_page() {
        assert_eq!(base() % ARTIFACT_STREAM_CONTROL_PAGE_BYTES_V1, 0);
        assert_eq!(core::mem::size_of::<Storage>(), 4096);
        assert_eq!(core::mem::align_of::<Storage>(), 4096);
        assert_eq!(core::mem::size_of::<ArtifactStreamControlPageV1>(), 4096);
        assert_eq!(
            core::mem::size_of::<ArtifactStreamControlPageStaticV1>(),
            384
        );
        assert_eq!(
            core::mem::offset_of!(ArtifactStreamControlPageHeaderV1, publication_seq),
            16
        );
        assert_eq!(
            core::mem::offset_of!(ArtifactStreamControlPageV1, static_body),
            ARTIFACT_STREAM_CONTROL_PAGE_STATIC_OFFSET_V1 as usize
        );
        assert_eq!(
            core::mem::offset_of!(ArtifactStreamControlPageV1, dynamic_body),
            ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_OFFSET_V1 as usize
        );
        assert_eq!(
            core::mem::offset_of!(ArtifactStreamControlPageV1, slots),
            ARTIFACT_STREAM_CONTROL_PAGE_SLOTS_OFFSET_V1 as usize
        );
    }

    #[test]
    fn page_initialization_binds_static_body_and_publishes_even() {
        let storage = Storage(UnsafeCell::new(
            [0u8; ARTIFACT_STREAM_CONTROL_PAGE_BYTES_V1],
        ));
        let page = storage.0.get() as *mut ArtifactStreamControlPageV1;
        let mut state = ControlPageProducerState::new();
        let static_body = valid_static_body();

        initialize_state_at(page, &mut state, static_body).expect("initialize");
        let snapshot = read_exported_page_for_test(page, &mut state);

        assert_eq!(snapshot.header.magic, ARTIFACT_STREAM_CONTROL_PAGE_MAGIC_V1);
        assert_eq!(
            snapshot.header.version,
            ARTIFACT_STREAM_CONTROL_PAGE_VERSION_V1
        );
        assert_eq!(snapshot.header.publication_seq, 2);
        assert_eq!(state.committed_even_seq, 2);
        assert_eq!(snapshot.header.generation, static_body.producer_generation);
        assert_eq!(snapshot.static_body, static_body);
        assert_eq!(state.exported_page_readbacks, 1);
    }

    #[test]
    fn mutation_preserves_static_body_and_finishes_even() {
        let storage = Storage(UnsafeCell::new(
            [0u8; ARTIFACT_STREAM_CONTROL_PAGE_BYTES_V1],
        ));
        let page = storage.0.get() as *mut ArtifactStreamControlPageV1;
        let static_body = valid_static_body();
        let mut state = ControlPageProducerState::new();
        initialize_state_at(page, &mut state, static_body).expect("initialize");
        let dynamic = ArtifactStreamControlPageDynamicV1 {
            active_chunk_seq: 7,
            active_committed_offset: 512,
            frozen_chunk_count: 1,
            occupied_slot_count: 1,
            status_generation: 9,
            ..ArtifactStreamControlPageDynamicV1::default()
        };
        let mut slots = [ArtifactStreamControlPageSlotV1::default();
            ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1];
        slots[0] = ArtifactStreamControlPageSlotV1 {
            chunk_seq: 6,
            committed_offset: 384,
            flags: 1,
            event_seq_first: 10,
            event_seq_last: 12,
            payload_digest: Digest256::from_bytes([0x5a; 32]),
        };

        let published = publish_state_at(page, &mut state, dynamic, slots).expect("publish bodies");
        let snapshot = read_exported_page_for_test(page, &mut state);

        assert_eq!(published, 4);
        assert_eq!(published & 1, 0);
        assert_eq!(snapshot.header.publication_seq, published);
        assert_eq!(snapshot.static_body, static_body);
        assert_eq!(snapshot.dynamic_body, dynamic);
        assert_eq!(snapshot.slots, slots);
        assert_eq!(state.slots, slots);
        assert_eq!(state.exported_page_readbacks, 1);
    }

    #[test]
    fn reinitialization_compares_private_binding_without_page_readback() {
        let storage = Storage(UnsafeCell::new(
            [0u8; ARTIFACT_STREAM_CONTROL_PAGE_BYTES_V1],
        ));
        let page = storage.0.get() as *mut ArtifactStreamControlPageV1;
        let mut state = ControlPageProducerState::new();
        let static_body = valid_static_body();
        initialize_state_at(page, &mut state, static_body).expect("initial binding");
        assert_eq!(initialize_state_at(page, &mut state, static_body), Ok(()));

        let mut drifted = static_body;
        drifted.descriptor_digest = Digest256::from_bytes([0x3c; 32]);
        assert_eq!(
            initialize_state_at(page, &mut state, drifted),
            Err(PublishError::StaticBindingMismatch)
        );
        assert_eq!(state.static_binding, Some(static_body));
        assert_eq!(state.committed_even_seq, 2);
    }

    fn publication_error(sequence: u64, writer_active: bool) -> PublishError {
        let storage = Storage(UnsafeCell::new(
            [0u8; ARTIFACT_STREAM_CONTROL_PAGE_BYTES_V1],
        ));
        let page = storage.0.get() as *mut ArtifactStreamControlPageV1;
        let mut state = ControlPageProducerState {
            static_binding: Some(ArtifactStreamControlPageStaticV1::default()),
            committed_even_seq: sequence,
            slots: [ArtifactStreamControlPageSlotV1::ZERO;
                ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1],
            writer_active,
            exported_page_readbacks: 0,
        };
        publish_state_at(
            page,
            &mut state,
            ArtifactStreamControlPageDynamicV1::default(),
            [ArtifactStreamControlPageSlotV1::ZERO; ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1],
        )
        .expect_err("sequence must fail closed")
    }

    #[test]
    fn publication_sequence_corruption_fails_closed() {
        assert_eq!(
            publication_error(0, false),
            PublishError::PublicationSequenceZero
        );
        assert_eq!(
            publication_error(3, false),
            PublishError::PublicationInProgress
        );
        assert_eq!(
            publication_error(2, true),
            PublishError::PublicationInProgress
        );
        assert_eq!(
            publication_error(u64::MAX - 1, false),
            PublishError::PublicationSequenceExhausted
        );
    }

    #[test]
    fn thousand_publishes_use_private_state_without_exported_page_readback() {
        let storage = Storage(UnsafeCell::new(
            [0u8; ARTIFACT_STREAM_CONTROL_PAGE_BYTES_V1],
        ));
        let page = storage.0.get() as *mut ArtifactStreamControlPageV1;
        let mut state = ControlPageProducerState::new();
        initialize_state_at(page, &mut state, valid_static_body()).expect("initialize");
        let slots =
            [ArtifactStreamControlPageSlotV1::ZERO; ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1];

        for generation in 1..=1_000 {
            let dynamic = ArtifactStreamControlPageDynamicV1 {
                status_generation: generation,
                ..ArtifactStreamControlPageDynamicV1::default()
            };
            publish_state_at(page, &mut state, dynamic, slots).expect("publish");
        }

        assert_eq!(state.committed_even_seq, 2_002);
        assert_eq!(state.slots, slots);
        assert!(!state.writer_active);
        assert_eq!(state.exported_page_readbacks, 0);
    }
}
