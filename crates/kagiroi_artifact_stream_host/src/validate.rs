use super::locator::ArtifactStreamControlPageLocator;
use super::{ControlPageReadError, ControlPageReadErrorKind, ReadResult};
use abi::klog2::{
    ARTIFACT_STREAM_CONTROL_PAGE_BYTES_V1, ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_BACKPRESSURE,
    ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_COMPLETE,
    ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_COMPLETION_ALLOWED,
    ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_COMPLETION_DEFERRED,
    ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_FORCE_FREEZE_PENDING,
    ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_INVALIDATED,
    ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_SLOT_IDENTITIES_PENDING,
    ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_OFFSET_V1, ARTIFACT_STREAM_CONTROL_PAGE_MAGIC_V1,
    ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1, ARTIFACT_STREAM_CONTROL_PAGE_SLOT_FLAG_OCCUPIED,
    ARTIFACT_STREAM_CONTROL_PAGE_SLOTS_OFFSET_V1, ARTIFACT_STREAM_CONTROL_PAGE_STATIC_OFFSET_V1,
    ARTIFACT_STREAM_CONTROL_PAGE_VERSION_V1, ARTIFACT_STREAM_DESCRIPTOR_FLAG_CONTROL_PAGE_V1,
    ArtifactStreamControlPageDynamicV1, ArtifactStreamControlPageHeaderV1,
    ArtifactStreamControlPageSlotV1, ArtifactStreamControlPageStaticV1,
    ArtifactStreamControlPageV1, ArtifactStreamDescriptorV1, KLOG2_ARTIFACT_STREAM_RING_MAGIC,
    KLOG2_ARTIFACT_STREAM_RING_VERSION_V1, KlogProducerKind,
};
use abi::proof::Digest256;
use libos_common::artifact_stream::{
    artifact_stream_control_page_producer_generation,
    artifact_stream_control_page_static_binding_digest, artifact_stream_descriptor_digest,
};

fn authority_error(detail: impl Into<String>) -> ControlPageReadError {
    ControlPageReadError::new(ControlPageReadErrorKind::AuthorityMismatch, detail)
}

fn validate_header(
    header: &ArtifactStreamControlPageHeaderV1,
    locator: &ArtifactStreamControlPageLocator,
) -> ReadResult<()> {
    if header.publication_seq == 0 || header.publication_seq & 1 != 0 {
        return Err(ControlPageReadError::new(
            ControlPageReadErrorKind::PublicationSequenceOdd,
            "control page publication sequence is zero or odd",
        ));
    }
    if header.publication_seq < locator.publication_seq {
        return Err(ControlPageReadError::new(
            ControlPageReadErrorKind::LocatorSequenceAhead,
            "control page publication sequence is behind its cached locator",
        ));
    }
    if header.magic != ARTIFACT_STREAM_CONTROL_PAGE_MAGIC_V1
        || header.version != ARTIFACT_STREAM_CONTROL_PAGE_VERSION_V1
        || header.header_len != core::mem::size_of::<ArtifactStreamControlPageHeaderV1>() as u16
        || header.page_len != ARTIFACT_STREAM_CONTROL_PAGE_BYTES_V1 as u32
        || header.static_offset != ARTIFACT_STREAM_CONTROL_PAGE_STATIC_OFFSET_V1
        || header.static_len != core::mem::size_of::<ArtifactStreamControlPageStaticV1>() as u16
        || header.dynamic_offset != ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_OFFSET_V1
        || header.dynamic_len != core::mem::size_of::<ArtifactStreamControlPageDynamicV1>() as u16
        || header.slots_offset != ARTIFACT_STREAM_CONTROL_PAGE_SLOTS_OFFSET_V1
        || header.slot_len != core::mem::size_of::<ArtifactStreamControlPageSlotV1>() as u16
        || header.slot_count != ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1 as u16
        || header.generation != locator.producer_generation
        || header.reserved0 != 0
        || header.reserved.iter().any(|byte| *byte != 0)
    {
        return Err(ControlPageReadError::new(
            ControlPageReadErrorKind::HeaderInvalid,
            "control page header layout or generation is invalid",
        ));
    }
    Ok(())
}

fn validate_static_content(
    binding: &ArtifactStreamControlPageStaticV1,
    locator: &ArtifactStreamControlPageLocator,
) -> ReadResult<()> {
    if binding.reserved0 != 0
        || binding.reserved1 != 0
        || binding.reserved2 != 0
        || binding.lease_id == 0
        || binding.address_space_incarnation == 0
        || binding.mapping_epoch == 0
        || binding.mapping_receipt_digest.is_zero()
        || binding.mapping_spans_digest.is_zero()
        || binding.reserved4 != 0
        || binding.reserved5 != 0
        || binding.descriptor_flags != ARTIFACT_STREAM_DESCRIPTOR_FLAG_CONTROL_PAGE_V1
        || binding.producer_id == 0
        || binding.producer_kind != KlogProducerKind::DisplayOS as u16
        || binding.stream_id.is_zero()
        || binding.producer_generation == 0
        || binding.control_page_self_pa != locator.control_page_pa
        || binding.control_page_len != ARTIFACT_STREAM_CONTROL_PAGE_BYTES_V1 as u32
        || binding.control_page_version != ARTIFACT_STREAM_CONTROL_PAGE_VERSION_V1
        || binding.control_page_header_len
            != core::mem::size_of::<ArtifactStreamControlPageHeaderV1>() as u16
        || binding.control_page_static_offset != ARTIFACT_STREAM_CONTROL_PAGE_STATIC_OFFSET_V1
        || binding.control_page_static_len
            != core::mem::size_of::<ArtifactStreamControlPageStaticV1>() as u16
        || binding.control_page_dynamic_offset != ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_OFFSET_V1
        || binding.control_page_dynamic_len
            != core::mem::size_of::<ArtifactStreamControlPageDynamicV1>() as u16
        || binding.control_page_slots_offset != ARTIFACT_STREAM_CONTROL_PAGE_SLOTS_OFFSET_V1
        || binding.control_page_slot_len
            != core::mem::size_of::<ArtifactStreamControlPageSlotV1>() as u16
        || binding.control_page_slot_count != ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1 as u16
        || binding.producer_generation != locator.producer_generation
        || binding.static_binding_digest.0 != locator.static_binding_digest
        || artifact_stream_control_page_producer_generation(binding) != binding.producer_generation
        || artifact_stream_control_page_static_binding_digest(binding)
            != binding.static_binding_digest.0
    {
        return Err(ControlPageReadError::new(
            ControlPageReadErrorKind::StaticBindingInvalid,
            "control page static content-addressed binding is invalid",
        ));
    }
    Ok(())
}

/// Decodes copied status bytes against the independently loaded Kernel export.
/// The caller retains the actual RAM owner and obtains a coherent page snapshot;
/// this value check alone grants neither a mapping nor strict event authority.
pub fn decode_initial_export_status_page(
    bytes: &[u8; ARTIFACT_STREAM_CONTROL_PAGE_BYTES_V1],
    export: &abi::initial_image_export::InitialImageExportAuthorityPageV1,
) -> ReadResult<ArtifactStreamControlPageV1> {
    validate_initial_export_policy(export)?;
    let page =
        unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast::<ArtifactStreamControlPageV1>()) };
    let binding = &page.static_body;
    let locator = ArtifactStreamControlPageLocator {
        producer_id: export.target_full_pid,
        producer_kind: KlogProducerKind::DisplayOS as u16,
        stream_id: binding.stream_id.0,
        control_page_pa: export.regions[5].physical_base,
        producer_generation: binding.producer_generation,
        publication_seq: page.header.publication_seq,
        descriptor_digest: binding.descriptor_digest.0,
        static_binding_digest: binding.static_binding_digest.0,
    };
    validate_header(&page.header, &locator)?;
    validate_static_content(binding, &locator)?;
    validate_descriptor_binding(binding, &locator)?;
    let spans: [abi::mapping_lease::MappingLeasePhysicalSpanV1; 7] =
        core::array::from_fn(|index| abi::mapping_lease::MappingLeasePhysicalSpanV1 {
            range_index: index as u32,
            first_page_index: 0,
            physical_base: export.regions[index].physical_base,
            page_count: export.regions[index].page_count,
            actual_perms: export.regions[index].guest_perms,
        });
    if binding.producer_id != export.target_full_pid
        || binding.ring_base_res_id != export.projection.resource_id
        || binding.doorbell_res_id != export.events[0].resource_id
        || binding.ack_doorbell_res_id != export.events[1].resource_id
        || !binding.stream_endpoint_descriptor_hash.is_zero()
        || !binding.ack_endpoint_descriptor_hash.is_zero()
        || binding.stream_ring_base_pa != export.regions[0].physical_base
        || u64::from(binding.stream_ring_len) != export.regions[0].byte_len
        || binding.record_ring_base_pa != export.regions[1].physical_base
        || u64::from(binding.record_ring_len) != export.regions[1].byte_len
        || binding.ack_ring_base_pa != export.regions[3].physical_base
        || u64::from(binding.ack_ring_len) != export.regions[3].byte_len
        || binding.lease_id != export.mapping_receipt.lease_id
        || binding.address_space_incarnation != export.mapping_receipt.address_space_incarnation
        || binding.mapping_epoch != export.mapping_receipt.mapping_epoch
        || binding.mapping_receipt_digest != export.mapping_receipt.receipt_digest
        || binding.mapping_spans_digest.0
            != libos_common::mapping_lease::mapping_lease_spans_digest_v1(&spans)
        || page.reserved.iter().any(|byte| *byte != 0)
    {
        return Err(authority_error(
            "status page disagrees with the exact Kernel export",
        ));
    }
    validate_dynamic_and_slots(&page)?;
    Ok(page)
}

pub fn validate_initial_export_policy(
    export: &abi::initial_image_export::InitialImageExportAuthorityPageV1,
) -> ReadResult<()> {
    abi::initial_image_export::validate_initial_image_export_authority_page_v1(export)
        .map_err(|_| authority_error("initial export authority wire is invalid"))?;
    if export.target_full_pid != libos_common::spawn_policy::DISPLAYOS_PID {
        return Err(authority_error(
            "initial export target is not the reserved native Display",
        ));
    }
    let request = libos_common::artifact_stream::display_initial_image_export_request_v1();
    for (region, expected) in export.regions.iter().zip(request.regions) {
        if region.start_va != expected.start_va
            || region.byte_len != expected.byte_len
            || region.writer_domain != expected.writer_domain
            || region.guest_perms != expected.guest_perms
        {
            return Err(authority_error(
                "initial export does not match native Display policy",
            ));
        }
    }
    Ok(())
}

fn validate_descriptor_binding(
    binding: &ArtifactStreamControlPageStaticV1,
    locator: &ArtifactStreamControlPageLocator,
) -> ReadResult<()> {
    let descriptor = ArtifactStreamDescriptorV1 {
        schema_version: binding.descriptor_schema_version,
        flags: binding.descriptor_flags,
        stream_id: binding.stream_id,
        producer_id: binding.producer_id,
        producer_kind: binding.producer_kind,
        chunk_size: binding.chunk_size,
        ring_base_res_id: binding.ring_base_res_id,
        ring_len: binding.ring_len,
        doorbell_res_id: binding.doorbell_res_id,
        ack_doorbell_res_id: binding.ack_doorbell_res_id,
        chunk_seq_start: binding.chunk_seq_start,
        max_inflight_chunks: binding.max_inflight_chunks,
        max_fragment_bytes: binding.max_fragment_bytes,
        xchan2_lane: binding.xchan2_lane,
        xchan2_reserved: 0,
        xchan2_ring_magic: binding.xchan2_ring_magic,
        xchan2_ring_version: binding.xchan2_ring_version,
        descriptor_digest: Digest256::zero(),
    };
    let descriptor_digest = artifact_stream_descriptor_digest(&descriptor);
    if descriptor_digest != binding.descriptor_digest.0
        || descriptor_digest != locator.descriptor_digest
        || binding.descriptor_schema_version == 0
        || binding.chunk_size == 0
        || binding.max_fragment_bytes == 0
        || binding.max_fragment_bytes as u32 > binding.chunk_size
        || binding.max_inflight_chunks == 0
        || binding.max_inflight_chunks as usize > ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1
        || binding.xchan2_ring_magic != KLOG2_ARTIFACT_STREAM_RING_MAGIC
        || binding.xchan2_ring_version != KLOG2_ARTIFACT_STREAM_RING_VERSION_V1
        || binding.ring_len
            != binding
                .chunk_size
                .checked_mul(binding.max_inflight_chunks as u32)
                .unwrap_or(0)
        || binding.stream_ring_len != binding.ring_len
        || binding.stream_ring_base_pa < crate::QEMU_AARCH64_GUEST_RAM_BASE
        || binding.record_ring_base_pa < crate::QEMU_AARCH64_GUEST_RAM_BASE
        || binding.ack_ring_base_pa < crate::QEMU_AARCH64_GUEST_RAM_BASE
        || binding.record_ring_len == 0
        || binding.ack_ring_len == 0
        || physical_page_count(binding.stream_ring_base_pa, binding.stream_ring_len)
            != Some(binding.stream_ring_page_count)
    {
        return Err(ControlPageReadError::new(
            ControlPageReadErrorKind::DescriptorBindingMismatch,
            "control page descriptor or physical ring binding is invalid",
        ));
    }
    Ok(())
}

fn physical_page_count(base_pa: u64, len: u32) -> Option<u16> {
    base_pa.checked_add(len as u64)?;
    let offset = base_pa % ARTIFACT_STREAM_CONTROL_PAGE_BYTES_V1 as u64;
    let span = offset.checked_add(len as u64)?;
    let pages = span.checked_add(ARTIFACT_STREAM_CONTROL_PAGE_BYTES_V1 as u64 - 1)?
        / ARTIFACT_STREAM_CONTROL_PAGE_BYTES_V1 as u64;
    u16::try_from(pages).ok()
}

fn validate_dynamic_and_slots(page: &ArtifactStreamControlPageV1) -> ReadResult<()> {
    let dynamic = &page.dynamic_body;
    const KNOWN_FLAGS: u32 = ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_COMPLETE
        | ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_INVALIDATED
        | ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_BACKPRESSURE
        | ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_COMPLETION_DEFERRED
        | ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_COMPLETION_ALLOWED
        | ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_SLOT_IDENTITIES_PENDING
        | ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_FORCE_FREEZE_PENDING;
    if dynamic.flags & ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_INVALIDATED != 0
        || dynamic.invalidation_reason != 0
    {
        // The producer's own reason and counters at the invalidated
        // publication: this page is never cached as an accepted status.
        return Err(ControlPageReadError::new(
            ControlPageReadErrorKind::StreamInvalidated,
            format!(
                "control page reports ArtifactStream invalidation: invalidation_reason={} flags=0x{:x} status_generation={} publication_seq={} active_chunk_seq={} active_committed_offset={} frozen_chunk_count={} occupied_slot_count={} last_host_commit_seq={} record_drops={} ack_record_drops={}",
                dynamic.invalidation_reason,
                dynamic.flags,
                dynamic.status_generation,
                page.header.publication_seq,
                dynamic.active_chunk_seq,
                dynamic.active_committed_offset,
                dynamic.frozen_chunk_count,
                dynamic.occupied_slot_count,
                dynamic.last_host_commit_seq,
                dynamic.record_drops,
                dynamic.ack_record_drops,
            ),
        ));
    }
    // Display's initializer publishes exact static authority at sequence 2,
    // before the first dynamic generation. This is not a ready status.
    if page.header.publication_seq == 2
        && *dynamic == ArtifactStreamControlPageDynamicV1::default()
        && page
            .slots
            .iter()
            .all(|slot| *slot == ArtifactStreamControlPageSlotV1::ZERO)
    {
        return Err(ControlPageReadError::new(
            ControlPageReadErrorKind::DynamicStatusUnpublished,
            "static authority published; first dynamic generation is not published",
        ));
    }
    if dynamic.flags & !KNOWN_FLAGS != 0
        || dynamic.status_generation == 0
        || dynamic.active_chunk_seq < page.static_body.chunk_seq_start
        || dynamic.active_committed_offset > page.static_body.chunk_size
        || dynamic.frozen_chunk_count > page.static_body.max_inflight_chunks
        || dynamic.occupied_slot_count > page.static_body.max_inflight_chunks
        || dynamic.record_drops != 0
        || dynamic.record_invalid_records != 0
        || dynamic.ack_record_drops != 0
        || dynamic.ack_record_invalid_records != 0
        || dynamic.reserved.iter().any(|byte| *byte != 0)
    {
        return Err(ControlPageReadError::new(
            ControlPageReadErrorKind::DynamicStateInvalid,
            format!(
                "control page dynamic state invalid: flags={} generation={} active={} offset={} frozen={} occupied={} record_drops={} invalid_records={} ack_drops={} ack_invalid={}",
                dynamic.flags,
                dynamic.status_generation,
                dynamic.active_chunk_seq,
                dynamic.active_committed_offset,
                dynamic.frozen_chunk_count,
                dynamic.occupied_slot_count,
                dynamic.record_drops,
                dynamic.record_invalid_records,
                dynamic.ack_record_drops,
                dynamic.ack_record_invalid_records
            ),
        ));
    }
    validate_slots(page)?;
    if dynamic.flags & ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_SLOT_IDENTITIES_PENDING != 0 {
        if dynamic.flags & ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_COMPLETE != 0 {
            return Err(ControlPageReadError::new(
                ControlPageReadErrorKind::DynamicStateInvalid,
                "complete status cannot have pending slot identities",
            ));
        }
        return Err(ControlPageReadError::new(
            ControlPageReadErrorKind::SlotIdentitiesPending,
            "producer has not published all frozen slot identities; no payload or ACK may be credited",
        ));
    }
    Ok(())
}

fn validate_slots(page: &ArtifactStreamControlPageV1) -> ReadResult<()> {
    let occupied_count = page
        .slots
        .iter()
        .filter(|slot| slot.flags & ARTIFACT_STREAM_CONTROL_PAGE_SLOT_FLAG_OCCUPIED != 0)
        .count();
    if occupied_count != page.dynamic_body.occupied_slot_count as usize
        || (page.dynamic_body.flags
            & ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_SLOT_IDENTITIES_PENDING
            == 0
            && page.dynamic_body.frozen_chunk_count != page.dynamic_body.occupied_slot_count)
    {
        return Err(ControlPageReadError::new(
            ControlPageReadErrorKind::SlotBitmapMismatch,
            "slot occupied bitmap and dynamic counts disagree",
        ));
    }
    let mut sequences = Vec::with_capacity(occupied_count);
    for slot in page.slots {
        if slot.flags & ARTIFACT_STREAM_CONTROL_PAGE_SLOT_FLAG_OCCUPIED == 0 {
            if slot != ArtifactStreamControlPageSlotV1::ZERO {
                return Err(ControlPageReadError::new(
                    ControlPageReadErrorKind::SlotBitmapMismatch,
                    "unoccupied physical slot contains nonzero identity",
                ));
            }
            continue;
        }
        if slot.flags != ARTIFACT_STREAM_CONTROL_PAGE_SLOT_FLAG_OCCUPIED
            || slot.chunk_seq < page.static_body.chunk_seq_start
            || slot.chunk_seq >= page.dynamic_body.active_chunk_seq
            || slot.committed_offset == 0
            || slot.committed_offset > page.static_body.chunk_size
            || slot.event_seq_first > slot.event_seq_last
            || slot.payload_digest.is_zero()
        {
            return Err(ControlPageReadError::new(
                ControlPageReadErrorKind::SlotIdentityInvalid,
                "occupied physical slot identity is invalid",
            ));
        }
        sequences.push(slot.chunk_seq);
    }
    sequences.sort_unstable();
    if sequences.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(ControlPageReadError::new(
            ControlPageReadErrorKind::SlotSequenceDuplicate,
            "occupied chunk sequence set contains a duplicate",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn pending() -> ArtifactStreamControlPageV1 {
        // Wire POD has only integers and byte arrays; zero is a valid Rust representation.
        let mut page: ArtifactStreamControlPageV1 = unsafe { core::mem::zeroed() };
        page.static_body.max_inflight_chunks = 8;
        page.static_body.chunk_size = 65536;
        page.dynamic_body.status_generation = 1;
        page.dynamic_body.active_chunk_seq = 1;
        page.dynamic_body.frozen_chunk_count = 1;
        page.dynamic_body.flags = ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_SLOT_IDENTITIES_PENDING;
        page
    }
    #[test]
    fn pending_slots_never_validate_as_ready_and_do_not_hide_loss_or_invalid_state() {
        let page = pending();
        assert_eq!(
            validate_dynamic_and_slots(&page).unwrap_err().kind,
            ControlPageReadErrorKind::SlotIdentitiesPending
        );
        for case in 0..10 {
            let mut bad = page;
            match case {
                0 => bad.dynamic_body.record_drops = 1,
                1 => bad.dynamic_body.record_invalid_records = 1,
                2 => bad.dynamic_body.ack_record_drops = 1,
                3 => bad.dynamic_body.ack_record_invalid_records = 1,
                4 => {
                    bad.dynamic_body.flags |= ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_INVALIDATED
                }
                5 => bad.dynamic_body.flags |= ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_COMPLETE,
                6 => bad.dynamic_body.flags |= 1 << 31,
                7 => bad.dynamic_body.frozen_chunk_count = 9,
                8 => bad.dynamic_body.status_generation = 0,
                _ => bad.slots[0].chunk_seq = 1,
            }
            assert_ne!(
                validate_dynamic_and_slots(&bad).unwrap_err().kind,
                ControlPageReadErrorKind::SlotIdentitiesPending,
                "case {case}"
            );
        }
        let mut no_flag = page;
        no_flag.dynamic_body.flags = 0;
        assert_eq!(
            validate_dynamic_and_slots(&no_flag).unwrap_err().kind,
            ControlPageReadErrorKind::SlotBitmapMismatch
        );
        let mut ready = no_flag;
        ready.dynamic_body.frozen_chunk_count = 0;
        validate_dynamic_and_slots(&ready).unwrap();
    }

    #[test]
    fn static_only_publication_is_not_ready_and_rejects_mutation_or_later_reset() {
        let mut page = pending();
        page.header.publication_seq = 2;
        page.dynamic_body = ArtifactStreamControlPageDynamicV1::default();
        assert_eq!(
            validate_dynamic_and_slots(&page).unwrap_err().kind,
            ControlPageReadErrorKind::DynamicStatusUnpublished
        );
        for case in 0..8 {
            let mut bad = page;
            match case {
                0 => bad.header.publication_seq = 4,
                1 => bad.dynamic_body.record_drops = 1,
                2 => bad.dynamic_body.last_host_commit_seq = 1,
                3 => bad.dynamic_body.active_chunk_seq = 1,
                4 => bad.dynamic_body.flags = ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_COMPLETE,
                5 => bad.dynamic_body.reserved[0] = 1,
                6 => bad.slots[0].chunk_seq = 1,
                _ => bad.dynamic_body.invalidation_reason = 1,
            }
            assert_ne!(
                validate_dynamic_and_slots(&bad).unwrap_err().kind,
                ControlPageReadErrorKind::DynamicStatusUnpublished,
                "case {case}"
            );
        }
        page.header.publication_seq = 4;
        page.dynamic_body.status_generation = 1;
        validate_dynamic_and_slots(&page).unwrap();
    }

    #[test]
    fn occupied_slots_need_a_complete_identity_and_a_chunk_of_their_own() {
        let mut page = pending();
        page.dynamic_body.flags = 0;
        page.dynamic_body.active_chunk_seq = 13;
        page.dynamic_body.frozen_chunk_count = 2;
        page.dynamic_body.occupied_slot_count = 2;
        // Chunk 11 went to the host already, so the held ones need not be neighbours.
        for (slot, chunk_seq) in [(0, 10), (2, 12)] {
            page.slots[slot] = ArtifactStreamControlPageSlotV1 {
                flags: ARTIFACT_STREAM_CONTROL_PAGE_SLOT_FLAG_OCCUPIED,
                chunk_seq,
                committed_offset: 64,
                payload_digest: Digest256::from_bytes([1; 32]),
                ..ArtifactStreamControlPageSlotV1::ZERO
            };
        }
        validate_dynamic_and_slots(&page).unwrap();
        use ControlPageReadErrorKind::{SlotIdentityInvalid, SlotSequenceDuplicate};
        for (case, expected) in [
            SlotSequenceDuplicate,
            SlotIdentityInvalid,
            SlotIdentityInvalid,
            SlotIdentityInvalid,
            SlotIdentityInvalid,
            SlotIdentityInvalid,
        ]
        .into_iter()
        .enumerate()
        {
            let mut bad = page;
            let slot = &mut bad.slots[2];
            match case {
                0 => slot.chunk_seq = 10,
                1 => slot.chunk_seq = 13,
                2 => slot.committed_offset = 0,
                3 => slot.committed_offset = 65537,
                4 => slot.event_seq_first = 1,
                _ => slot.payload_digest = Digest256::from_bytes([0; 32]),
            }
            assert_eq!(
                validate_dynamic_and_slots(&bad).unwrap_err().kind,
                expected,
                "case {case}"
            );
        }
    }
}
