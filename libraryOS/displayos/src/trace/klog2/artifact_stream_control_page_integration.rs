use super::*;

static STATUS_GENERATION: AtomicU64 = AtomicU64::new(0);
#[cfg(test)]
static PTE_QUERY_CALLS: AtomicUsize = AtomicUsize::new(0);
const STATIC_LEASE_RANGE_COUNT: usize = 4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum MappingLeaseBoundProjectionState {
    #[default]
    Empty,
    Pending(MappingLeaseBoundV1),
    Emitted(MappingLeaseBoundV1),
    Invalidated(MappingLeaseBoundV1),
}

// This state records a DisplayOS projection of the validated Kernel syscall
// receipt. It deliberately does not claim a direct Kernel KLog2 producer or
// make the feature acceptance-eligible.
static MAPPING_LEASE_BOUND_PROJECTION: Mutex<MappingLeaseBoundProjectionState> =
    Mutex::new(MappingLeaseBoundProjectionState::Empty);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
enum StaticLeaseRangeKind {
    Stream = 0,
    Record = 1,
    Ack = 2,
    ControlPage = 3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct StaticLeaseRangeSpec {
    kind: StaticLeaseRangeKind,
    exact_start: u64,
    exact_len: u64,
    range: abi::mapping_lease::MappingLeaseRangeV1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct StaticLeaseProjection {
    exact_physical: [u64; STATIC_LEASE_RANGE_COUNT],
    page_count: [u32; STATIC_LEASE_RANGE_COUNT],
    lease_id: u64,
    address_space_incarnation: u64,
    mapping_epoch: u64,
    receipt_digest: Digest256,
    spans_digest: Digest256,
}

fn mapping_lease_bound_from_binding(
    binding: &libos_common::mapping_lease::MappingLeaseBindingV1,
) -> Result<MappingLeaseBoundV1, &'static str> {
    let payload = MappingLeaseBoundV1 {
        version: abi::mapping_lease::MAPPING_LEASE_VERSION_V1,
        size: core::mem::size_of::<MappingLeaseBoundV1>() as u16,
        flags: 0,
        lease_id: binding.receipt.lease_id,
        address_space_incarnation: binding.receipt.address_space_incarnation,
        mapping_epoch: binding.receipt.mapping_epoch,
        range_count: binding.receipt.range_count,
        span_count: binding.receipt.span_count,
        receipt_digest: binding.receipt.receipt_digest,
    };
    validate_mapping_lease_bound_v1(&payload)
        .map_err(|_| "control_page_mapping_lease_bound_event_invalid")?;
    Ok(payload)
}

fn latch_mapping_lease_bound_projection(payload: MappingLeaseBoundV1) -> Result<(), &'static str> {
    let mut state = MAPPING_LEASE_BOUND_PROJECTION.lock();
    match *state {
        MappingLeaseBoundProjectionState::Empty => {
            *state = MappingLeaseBoundProjectionState::Pending(payload);
            Ok(())
        }
        MappingLeaseBoundProjectionState::Pending(current)
        | MappingLeaseBoundProjectionState::Emitted(current)
        | MappingLeaseBoundProjectionState::Invalidated(current)
            if current == payload =>
        {
            Ok(())
        }
        _ => Err("control_page_mapping_lease_bound_event_identity_drift"),
    }
}

fn emit_mapping_lease_bound_projection_once(ring: &mut KlogRing<'_>) -> bool {
    let payload = match *MAPPING_LEASE_BOUND_PROJECTION.lock() {
        MappingLeaseBoundProjectionState::Pending(payload) => payload,
        MappingLeaseBoundProjectionState::Emitted(_) => return true,
        MappingLeaseBoundProjectionState::Empty
        | MappingLeaseBoundProjectionState::Invalidated(_) => return false,
    };
    let emitted = emit_mapping_lease_pod(
        ring,
        KlogEventId::MappingLeaseBound,
        payload.lease_id,
        payload.receipt_digest,
        &payload,
    );
    let mut state = MAPPING_LEASE_BOUND_PROJECTION.lock();
    if matches!(*state, MappingLeaseBoundProjectionState::Pending(current) if current == payload) {
        *state = if emitted {
            MappingLeaseBoundProjectionState::Emitted(payload)
        } else {
            MappingLeaseBoundProjectionState::Invalidated(payload)
        };
    }
    if emitted {
        // Put the one-shot projection on the bulk artifact path immediately
        // when credit is available. If all slots are occupied, the active
        // chunk remains intact until the normal ACK-driven freeze path runs.
        let _ = ring.freeze_current_chunk_for_artifact_snapshot();
    }
    emitted
}

pub(super) fn slot_from_frame(frame: &ArtifactChunkFrameV1) -> ArtifactStreamControlPageSlotV1 {
    ArtifactStreamControlPageSlotV1 {
        chunk_seq: frame.chunk_seq,
        committed_offset: frame.total_len,
        flags: ARTIFACT_STREAM_CONTROL_PAGE_SLOT_FLAG_OCCUPIED,
        event_seq_first: frame.event_seq_first,
        event_seq_last: frame.event_seq_last,
        payload_digest: frame.payload_digest,
    }
}

fn slot_matches_snapshot(
    slot: ArtifactStreamControlPageSlotV1,
    chunk_seq: u64,
    committed_offset: u32,
) -> bool {
    slot.flags & ARTIFACT_STREAM_CONTROL_PAGE_SLOT_FLAG_OCCUPIED != 0
        && slot.chunk_seq == chunk_seq
        && slot.committed_offset == committed_offset
}

fn slots_for_ring_with_cache(
    ring: &KlogRing<'_>,
    descriptor: &ArtifactStreamDescriptorV1,
    observed_slots: [ArtifactStreamControlPageSlotV1; ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1],
    cached_slots: [ArtifactStreamControlPageSlotV1; ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1],
) -> (
    [ArtifactStreamControlPageSlotV1; ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1],
    usize,
) {
    let mut slots =
        [ArtifactStreamControlPageSlotV1::default(); ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1];
    let mut occupied_slot_count = 0usize;
    for slot_index in 0..ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1 {
        let Some(snapshot) = ring.frozen_chunk_snapshot(slot_index) else {
            continue;
        };
        let candidate = if slot_matches_snapshot(
            observed_slots[slot_index],
            snapshot.chunk_seq,
            snapshot.committed_offset,
        ) {
            Some(observed_slots[slot_index])
        } else if slot_matches_snapshot(
            cached_slots[slot_index],
            snapshot.chunk_seq,
            snapshot.committed_offset,
        ) {
            Some(cached_slots[slot_index])
        } else {
            ring.artifact_publish_frame(
                descriptor.stream_id,
                descriptor.producer_id,
                snapshot.chunk_seq,
            )
            .map(|frame| slot_from_frame(&frame))
        };
        if let Some(candidate) = candidate {
            slots[slot_index] = candidate;
            occupied_slot_count = occupied_slot_count.saturating_add(1);
        }
    }
    (slots, occupied_slot_count)
}

fn slots_for_ring(
    ring: &KlogRing<'_>,
    descriptor: &ArtifactStreamDescriptorV1,
    observed_slots: [ArtifactStreamControlPageSlotV1; ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1],
) -> (
    [ArtifactStreamControlPageSlotV1; ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1],
    usize,
) {
    slots_for_ring_with_cache(
        ring,
        descriptor,
        observed_slots,
        artifact_stream_control_page::private_slots(),
    )
}

fn page_covered_range(
    kind: StaticLeaseRangeKind,
    exact_start: usize,
    exact_len: usize,
) -> Result<StaticLeaseRangeSpec, &'static str> {
    let exact_start = u64::try_from(exact_start).map_err(|_| "control_page_range_start_invalid")?;
    let exact_len = u64::try_from(exact_len).map_err(|_| "control_page_range_len_invalid")?;
    let exact_end = exact_start
        .checked_add(exact_len)
        .ok_or("control_page_range_overflow")?;
    let range_start = exact_start & !(abi::mapping_lease::MAPPING_LEASE_PAGE_SIZE_V1 - 1);
    let range_end = exact_end
        .checked_add(abi::mapping_lease::MAPPING_LEASE_PAGE_SIZE_V1 - 1)
        .map(|end| end & !(abi::mapping_lease::MAPPING_LEASE_PAGE_SIZE_V1 - 1))
        .ok_or("control_page_range_overflow")?;
    let byte_len = range_end
        .checked_sub(range_start)
        .filter(|len| *len != 0)
        .ok_or("control_page_range_empty")?;
    Ok(StaticLeaseRangeSpec {
        kind,
        exact_start,
        exact_len,
        range: abi::mapping_lease::MappingLeaseRangeV1 {
            start_va: range_start,
            byte_len,
            required_perms: abi::mapping_lease::MAPPING_LEASE_PERM_READ
                | abi::mapping_lease::MAPPING_LEASE_PERM_WRITE,
            reserved0: 0,
        },
    })
}

fn static_lease_range_specs(
    descriptor: &ArtifactStreamDescriptorV1,
) -> Result<[StaticLeaseRangeSpec; STATIC_LEASE_RANGE_COUNT], &'static str> {
    let mut specs = [
        page_covered_range(
            StaticLeaseRangeKind::Stream,
            artifact_stream_frozen_ring_base(),
            descriptor.ring_len as usize,
        )?,
        page_covered_range(
            StaticLeaseRangeKind::Record,
            artifact_stream_record_ring_base(),
            DISPLAYOS_ARTIFACT_STREAM_RECORD_RING_SIZE,
        )?,
        page_covered_range(
            StaticLeaseRangeKind::Ack,
            artifact_stream_ack_record_ring_base(),
            DISPLAYOS_ARTIFACT_STREAM_RECORD_RING_SIZE,
        )?,
        page_covered_range(
            StaticLeaseRangeKind::ControlPage,
            artifact_stream_control_page::base(),
            ARTIFACT_STREAM_CONTROL_PAGE_BYTES_V1,
        )?,
    ];
    for right in 1..specs.len() {
        let mut index = right;
        while index != 0 && specs[index].range.start_va < specs[index - 1].range.start_va {
            specs.swap(index, index - 1);
            index -= 1;
        }
    }
    Ok(specs)
}

fn static_lease_client_request_id(
    descriptor: &ArtifactStreamDescriptorV1,
    doorbells: ArtifactStreamDoorbellPair,
    specs: &[StaticLeaseRangeSpec; STATIC_LEASE_RANGE_COUNT],
) -> u64 {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.displayos.artifact_stream.mapping_lease.request.v1\0");
    hasher.update(descriptor.descriptor_digest.0);
    hasher.update(doorbells.stream.res_id.to_le_bytes());
    hasher.update(doorbells.stream.mac.to_le_bytes());
    hasher.update(doorbells.ack.res_id.to_le_bytes());
    hasher.update(doorbells.ack.mac.to_le_bytes());
    for spec in specs {
        hasher.update((spec.kind as u32).to_le_bytes());
        hasher.update(spec.exact_start.to_le_bytes());
        hasher.update(spec.exact_len.to_le_bytes());
        hasher.update(spec.range.start_va.to_le_bytes());
        hasher.update(spec.range.byte_len.to_le_bytes());
    }
    let digest = hasher.finalize();
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&digest[..8]);
    let value = u64::from_le_bytes(bytes);
    if value == 0 { 1 } else { value }
}

#[cfg(not(test))]
fn bind_static_mapping_lease(
    client_request_id: u64,
    specs: &[StaticLeaseRangeSpec; STATIC_LEASE_RANGE_COUNT],
) -> Result<libos_common::mapping_lease::MappingLeaseBindingV1, &'static str> {
    let boot_info = unsafe {
        libos_common::bootinfo::BootInfo::from_ptr(
            libos_common::bootinfo::BOOTINFO_UVA as *const u8,
        )
    }
    .ok_or("control_page_mapping_lease_bootinfo_missing")?;
    let ranges: [abi::mapping_lease::MappingLeaseRangeV1; STATIC_LEASE_RANGE_COUNT] =
        core::array::from_fn(|index| specs[index].range);
    libos_common::mapping_lease::bind_current_address_space_v1(
        boot_info,
        client_request_id,
        0,
        &ranges,
    )
    .map_err(|error| match error {
        libos_common::mapping_lease::MappingLeaseClientErrorV1::FeatureUnavailable => {
            "control_page_mapping_lease_unavailable"
        }
        libos_common::mapping_lease::MappingLeaseClientErrorV1::InvalidRequest(_) => {
            "control_page_mapping_lease_request_invalid"
        }
        libos_common::mapping_lease::MappingLeaseClientErrorV1::AllocationFailed => {
            "control_page_mapping_lease_allocation_failed"
        }
        libos_common::mapping_lease::MappingLeaseClientErrorV1::SyscallFailed(_) => {
            "control_page_mapping_lease_bind_failed"
        }
        libos_common::mapping_lease::MappingLeaseClientErrorV1::InvalidReceipt(_) => {
            "control_page_mapping_lease_receipt_invalid"
        }
    })
}

#[cfg(test)]
fn bind_static_mapping_lease(
    client_request_id: u64,
    specs: &[StaticLeaseRangeSpec; STATIC_LEASE_RANGE_COUNT],
) -> Result<libos_common::mapping_lease::MappingLeaseBindingV1, &'static str> {
    let ranges: alloc::vec::Vec<_> = specs.iter().map(|spec| spec.range).collect();
    let request = abi::mapping_lease::MappingLeaseBindRequestV1 {
        version: abi::mapping_lease::MAPPING_LEASE_VERSION_V1,
        header_len: core::mem::size_of::<abi::mapping_lease::MappingLeaseBindRequestV1>() as u16,
        flags: 0,
        range_count: ranges.len() as u32,
        reserved0: 0,
        client_request_id,
        expected_address_space_incarnation: 0,
    };
    let mut spans = alloc::vec::Vec::new();
    for (range_index, spec) in specs.iter().enumerate() {
        let (physical_base, page_count) = artifact_stream_physical_span_if_contiguous(
            spec.range.start_va as usize,
            spec.range.byte_len as usize,
        )
        .ok_or("control_page_test_mapping_span_missing")?;
        spans.push(abi::mapping_lease::MappingLeasePhysicalSpanV1 {
            range_index: range_index as u32,
            first_page_index: 0,
            physical_base,
            page_count: page_count as u32,
            actual_perms: spec.range.required_perms,
        });
    }
    let page_count = ranges
        .iter()
        .map(|range| range.byte_len / abi::mapping_lease::MAPPING_LEASE_PAGE_SIZE_V1)
        .sum::<u64>() as u32;
    let mut receipt = abi::mapping_lease::MappingLeaseReceiptV1 {
        version: abi::mapping_lease::MAPPING_LEASE_VERSION_V1,
        size: core::mem::size_of::<abi::mapping_lease::MappingLeaseReceiptV1>() as u16,
        flags: 0,
        lease_id: 0x11,
        client_request_id,
        address_space_incarnation: 0x22,
        mapping_epoch: 0x33,
        range_count: ranges.len() as u32,
        page_count,
        span_count: spans.len() as u32,
        required_span_count: spans.len() as u32,
        reserved0: 0,
        receipt_digest: Digest256::zero(),
    };
    receipt.receipt_digest =
        abi::mapping_lease::mapping_lease_receipt_digest_v1(&request, &ranges, &receipt, &spans)
            .map_err(|_| "control_page_test_mapping_receipt_invalid")?;
    Ok(libos_common::mapping_lease::MappingLeaseBindingV1 {
        request,
        ranges,
        receipt,
        spans,
    })
}

fn project_static_mapping_lease(
    specs: &[StaticLeaseRangeSpec; STATIC_LEASE_RANGE_COUNT],
    binding: &libos_common::mapping_lease::MappingLeaseBindingV1,
) -> Result<StaticLeaseProjection, &'static str> {
    if binding.ranges.len() != specs.len()
        || binding
            .ranges
            .iter()
            .zip(specs)
            .any(|(range, spec)| *range != spec.range)
    {
        return Err("control_page_mapping_lease_range_drift");
    }
    let mut exact_physical = [0u64; STATIC_LEASE_RANGE_COUNT];
    let mut page_count = [0u32; STATIC_LEASE_RANGE_COUNT];
    for (range_index, spec) in specs.iter().enumerate() {
        let mut matching = binding
            .spans
            .iter()
            .filter(|span| span.range_index as usize == range_index);
        let span = matching
            .next()
            .ok_or("control_page_mapping_lease_span_missing")?;
        let expected_pages = spec.range.byte_len / abi::mapping_lease::MAPPING_LEASE_PAGE_SIZE_V1;
        if matching.next().is_some()
            || span.first_page_index != 0
            || u64::from(span.page_count) != expected_pages
        {
            return Err("control_page_mapping_lease_span_noncontiguous");
        }
        let offset = spec
            .exact_start
            .checked_sub(spec.range.start_va)
            .ok_or("control_page_mapping_lease_span_offset_invalid")?;
        exact_physical[spec.kind as usize] = span
            .physical_base
            .checked_add(offset)
            .ok_or("control_page_mapping_lease_physical_overflow")?;
        page_count[spec.kind as usize] = span.page_count;
    }
    Ok(StaticLeaseProjection {
        exact_physical,
        page_count,
        lease_id: binding.receipt.lease_id,
        address_space_incarnation: binding.receipt.address_space_incarnation,
        mapping_epoch: binding.receipt.mapping_epoch,
        receipt_digest: binding.receipt.receipt_digest,
        spans_digest: Digest256::from_bytes(
            libos_common::mapping_lease::mapping_lease_spans_digest_v1(&binding.spans),
        ),
    })
}

fn static_body_for_pinned_identity(
    descriptor: &ArtifactStreamDescriptorV1,
    doorbells: ArtifactStreamDoorbellPair,
) -> Result<ArtifactStreamControlPageStaticV1, &'static str> {
    if !artifact_stream_doorbell_pair_has_authority(doorbells) {
        return Err("control_page_endpoint_authority_unavailable");
    }
    let specs = static_lease_range_specs(descriptor)?;
    let client_request_id = static_lease_client_request_id(descriptor, doorbells, &specs);
    let mut identity_hasher = Sha256::new();
    identity_hasher.update(b"kagiroi.displayos.control_page.pinned_mapping_identity.v1\0");
    identity_hasher.update(artifact_stream_descriptor_digest(descriptor));
    identity_hasher.update(descriptor.descriptor_digest.0);
    identity_hasher.update(doorbells.stream.res_id.to_le_bytes());
    identity_hasher.update(doorbells.stream.rights.to_le_bytes());
    identity_hasher.update(doorbells.stream.mac.to_le_bytes());
    identity_hasher.update(doorbells.ack.res_id.to_le_bytes());
    identity_hasher.update(doorbells.ack.rights.to_le_bytes());
    identity_hasher.update(doorbells.ack.mac.to_le_bytes());
    identity_hasher.update(client_request_id.to_le_bytes());
    for spec in &specs {
        identity_hasher.update((spec.kind as u32).to_le_bytes());
        identity_hasher.update(spec.range.start_va.to_le_bytes());
        identity_hasher.update(spec.range.byte_len.to_le_bytes());
    }
    let identity_digest = identity_hasher.finalize();
    let mut identity_digest_bytes = [0u8; 32];
    identity_digest_bytes.copy_from_slice(&identity_digest);
    let identity = artifact_stream_control_page::PinnedBindingIdentity {
        identity_digest: Digest256::from_bytes(identity_digest_bytes),
    };
    // The bind closure is executed once per DisplayOS address space. Both a
    // successful bind and the first PTE/span failure are latched by the
    // mechanism; there is no live remap or production reset path.
    artifact_stream_control_page::pinned_static_binding(identity, || {
        let lease = bind_static_mapping_lease(client_request_id, &specs)?;
        let mapping = project_static_mapping_lease(&specs, &lease)?;
        latch_mapping_lease_bound_projection(mapping_lease_bound_from_binding(&lease)?)?;
        let (stream_endpoint, ack_endpoint) =
            artifact_stream_endpoint_authority_for_descriptor_and_pair(descriptor, doorbells);
        static_body_for_projection(
            descriptor,
            &mapping,
            [
                Digest256::from_bytes(stream_endpoint.descriptor_hash),
                Digest256::from_bytes(ack_endpoint.descriptor_hash),
            ],
        )
    })
}

fn static_body_for_projection(
    descriptor: &ArtifactStreamDescriptorV1,
    mapping: &StaticLeaseProjection,
    endpoint_hashes: [Digest256; 2],
) -> Result<ArtifactStreamControlPageStaticV1, &'static str> {
    let mut static_body = ArtifactStreamControlPageStaticV1 {
        descriptor_schema_version: descriptor.schema_version,
        descriptor_flags: descriptor.flags,
        producer_kind: descriptor.producer_kind,
        xchan2_lane: descriptor.xchan2_lane,
        producer_id: descriptor.producer_id,
        ring_base_res_id: descriptor.ring_base_res_id,
        stream_id: descriptor.stream_id,
        chunk_seq_start: descriptor.chunk_seq_start,
        chunk_size: descriptor.chunk_size,
        ring_len: descriptor.ring_len,
        doorbell_res_id: descriptor.doorbell_res_id,
        ack_doorbell_res_id: descriptor.ack_doorbell_res_id,
        max_inflight_chunks: descriptor.max_inflight_chunks,
        max_fragment_bytes: descriptor.max_fragment_bytes,
        xchan2_ring_magic: descriptor.xchan2_ring_magic,
        xchan2_ring_version: descriptor.xchan2_ring_version,
        reserved0: 0,
        descriptor_digest: descriptor.descriptor_digest,
        stream_endpoint_descriptor_hash: endpoint_hashes[0],
        ack_endpoint_descriptor_hash: endpoint_hashes[1],
        stream_ring_base_pa: mapping.exact_physical[StaticLeaseRangeKind::Stream as usize],
        stream_ring_len: descriptor.ring_len,
        stream_ring_page_count: u16::try_from(
            mapping.page_count[StaticLeaseRangeKind::Stream as usize],
        )
        .map_err(|_| "control_page_mapping_lease_page_count_overflow")?,
        reserved1: 0,
        record_ring_base_pa: mapping.exact_physical[StaticLeaseRangeKind::Record as usize],
        record_ring_len: DISPLAYOS_ARTIFACT_STREAM_RECORD_RING_SIZE as u32,
        reserved2: 0,
        ack_ring_base_pa: mapping.exact_physical[StaticLeaseRangeKind::Ack as usize],
        ack_ring_len: DISPLAYOS_ARTIFACT_STREAM_RECORD_RING_SIZE as u32,
        lease_id: mapping.lease_id,
        address_space_incarnation: mapping.address_space_incarnation,
        mapping_epoch: mapping.mapping_epoch,
        mapping_receipt_digest: mapping.receipt_digest,
        mapping_spans_digest: mapping.spans_digest,
        control_page_self_pa: mapping.exact_physical[StaticLeaseRangeKind::ControlPage as usize],
        control_page_len: ARTIFACT_STREAM_CONTROL_PAGE_BYTES_V1 as u32,
        control_page_version: ARTIFACT_STREAM_CONTROL_PAGE_VERSION_V1,
        control_page_header_len: core::mem::size_of::<abi::klog2::ArtifactStreamControlPageHeaderV1>(
        ) as u16,
        producer_generation: 0,
        control_page_static_offset: ARTIFACT_STREAM_CONTROL_PAGE_STATIC_OFFSET_V1,
        control_page_static_len: core::mem::size_of::<ArtifactStreamControlPageStaticV1>() as u16,
        control_page_dynamic_offset: ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_OFFSET_V1,
        control_page_dynamic_len: core::mem::size_of::<ArtifactStreamControlPageDynamicV1>() as u16,
        control_page_slots_offset: ARTIFACT_STREAM_CONTROL_PAGE_SLOTS_OFFSET_V1,
        control_page_slot_len: core::mem::size_of::<ArtifactStreamControlPageSlotV1>() as u16,
        control_page_slot_count: ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1 as u16,
        reserved4: 0,
        reserved5: 0,
        static_binding_digest: Digest256::zero(),
    };
    static_body.producer_generation =
        artifact_stream_control_page_producer_generation(&static_body);
    static_body.static_binding_digest = Digest256::from_bytes(
        artifact_stream_control_page_static_binding_digest(&static_body),
    );
    Ok(static_body)
}

fn static_body(
    descriptor: &ArtifactStreamDescriptorV1,
) -> Result<ArtifactStreamControlPageStaticV1, &'static str> {
    if let Some(grant) = initial_export::grant() {
        // This is a Display projection of the already retained seven-region
        // Kernel lease. No current-address-space bind or PTE query occurs.
        let mut identity_hash = Sha256::new();
        identity_hash.update(b"kagiroi.displayos.initial_export.control_page.v1\0");
        identity_hash.update(grant.export_identity_digest.0);
        identity_hash.update(descriptor.descriptor_digest.0);
        let identity = artifact_stream_control_page::PinnedBindingIdentity {
            identity_digest: Digest256::from_bytes(identity_hash.finalize().into()),
        };
        return artifact_stream_control_page::pinned_static_binding(identity, || {
            let receipt = grant.mapping_receipt;
            let bound = MappingLeaseBoundV1 {
                version: abi::mapping_lease::MAPPING_LEASE_VERSION_V1,
                size: core::mem::size_of::<MappingLeaseBoundV1>() as u16,
                flags: 0,
                lease_id: receipt.lease_id,
                address_space_incarnation: receipt.address_space_incarnation,
                mapping_epoch: receipt.mapping_epoch,
                range_count: receipt.range_count,
                span_count: receipt.span_count,
                receipt_digest: receipt.receipt_digest,
            };
            validate_mapping_lease_bound_v1(&bound)
                .map_err(|_| "initial_export_mapping_projection_invalid")?;
            latch_mapping_lease_bound_projection(bound)?;
            let mapping = StaticLeaseProjection {
                exact_physical: [
                    grant.regions[0].physical_base,
                    grant.regions[1].physical_base,
                    grant.regions[3].physical_base,
                    grant.regions[5].physical_base,
                ],
                page_count: [grant.regions[0].page_count, 1, 1, 1],
                lease_id: receipt.lease_id,
                address_space_incarnation: receipt.address_space_incarnation,
                mapping_epoch: receipt.mapping_epoch,
                receipt_digest: receipt.receipt_digest,
                spans_digest: Digest256::from_bytes(
                    libos_common::mapping_lease::mapping_lease_spans_digest_v1(
                        &abi::initial_image_export::initial_image_export_mapping_spans_v1(&grant),
                    ),
                ),
            };
            // There is no surface-capture XChan2EndpointV2. Zero means no such descriptor;
            // these fields never borrow another EventTx as a lease identity.
            // The host must bind the explicit split pages from Kernel export
            // authority, not promote this Display-authored KACP projection.
            static_body_for_projection(descriptor, &mapping, [Digest256::zero(); 2])
        });
    }
    let doorbells = artifact_stream_doorbell_pair()
        .filter(|pair| artifact_stream_doorbell_pair_has_authority(*pair))
        .ok_or("control_page_endpoint_authority_unavailable")?;
    static_body_for_pinned_identity(descriptor, doorbells)
}

pub(super) fn ensure_initialized(
    descriptor: &ArtifactStreamDescriptorV1,
) -> Result<ArtifactStreamControlPageStaticV1, &'static str> {
    let binding = static_body(descriptor)?;
    artifact_stream_control_page::initialize(binding).map_err(|error| error.as_str())?;
    Ok(binding)
}

fn dynamic_body(
    ring: &KlogRing<'_>,
    occupied_slot_count: usize,
) -> Result<ArtifactStreamControlPageDynamicV1, &'static str> {
    let status = ring.artifact_stream_status();
    let mut flags = 0u32;
    if status.complete {
        flags |= ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_COMPLETE;
    }
    if status.invalidated {
        flags |= ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_INVALIDATED;
    }
    if ring.artifact_snapshot_freeze_blocked_by_backpressure() {
        flags |= ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_BACKPRESSURE;
    }
    if ARTIFACT_STREAM_COMPLETION_DEFERRED.load(Ordering::Acquire) {
        flags |= ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_COMPLETION_DEFERRED;
    }
    if ARTIFACT_STREAM_COMPLETION_ALLOWED.load(Ordering::Acquire) {
        flags |= ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_COMPLETION_ALLOWED;
    }
    if occupied_slot_count != status.frozen_chunk_count as usize {
        flags |= ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_SLOT_IDENTITIES_PENDING;
    }
    if ARTIFACT_STREAM_FORCE_FREEZE_REQUESTS.load(Ordering::Acquire) != 0 {
        flags |= ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_FORCE_FREEZE_PENDING;
    }
    let status_generation = next_status_generation(&STATUS_GENERATION)?;
    Ok(ArtifactStreamControlPageDynamicV1 {
        active_chunk_seq: status.active_chunk_seq,
        active_committed_offset: status.active_committed_offset,
        frozen_chunk_count: status.frozen_chunk_count.min(u16::MAX as u32) as u16,
        occupied_slot_count: occupied_slot_count.min(u16::MAX as usize) as u16,
        last_host_commit_seq: status.last_host_commit_seq,
        record_drops: artifact_stream_record_ring_drop_count() as u64,
        record_invalid_records: artifact_stream_record_ring_invalid_count() as u64,
        ack_record_drops: artifact_stream_ack_record_ring_drop_count() as u64,
        ack_record_invalid_records: artifact_stream_ack_record_ring_invalid_count() as u64,
        accepted_ack_progress: ARTIFACT_STREAM_ACCEPTED_ACK_PROGRESS.load(Ordering::Acquire) as u64,
        flags,
        invalidation_reason: status.invalidation_reason as u16 as u32,
        status_generation,
        reserved: [0; 48],
    })
}

fn next_status_generation(counter: &AtomicU64) -> Result<u64, &'static str> {
    counter
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |current| {
            current.checked_add(1)
        })
        .map(|previous| previous + 1)
        .map_err(|_| "control_page_status_generation_exhausted")
}

pub(super) fn increment_force_freeze_request() -> Result<usize, &'static str> {
    increment_force_freeze_counter(&ARTIFACT_STREAM_FORCE_FREEZE_REQUESTS)
}

fn increment_force_freeze_counter(counter: &AtomicUsize) -> Result<usize, &'static str> {
    counter
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |current| {
            current.checked_add(1)
        })
        .map(|previous| previous + 1)
        .map_err(|_| "control_page_force_freeze_counter_exhausted")
}

pub(super) fn publish(
    descriptor: &ArtifactStreamDescriptorV1,
    ring: &mut KlogRing<'_>,
    observed_slots: [ArtifactStreamControlPageSlotV1; ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1],
) -> Result<u64, &'static str> {
    let _ = ensure_initialized(descriptor)?;
    if !emit_mapping_lease_bound_projection_once(ring)
        && matches!(
            *MAPPING_LEASE_BOUND_PROJECTION.lock(),
            MappingLeaseBoundProjectionState::Invalidated(_)
        )
    {
        return Err("control_page_mapping_lease_bound_event_invalidated");
    }
    let (slots, occupied_slot_count) = slots_for_ring(ring, descriptor, observed_slots);
    artifact_stream_control_page::publish(dynamic_body(ring, occupied_slot_count)?, slots)
        .map_err(|error| error.as_str())
}

pub(super) fn refresh() {
    let _ = with_ring(|ring| {
        let Some(descriptor) = artifact_stream_descriptor_for_ring(ring) else {
            return;
        };
        if let Err(reason) = publish(
            &descriptor,
            ring,
            [ArtifactStreamControlPageSlotV1::default();
                ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1],
        ) {
            emit_artifact_stream_status_error_line(&descriptor, reason);
        }
    });
}

pub(super) fn refresh_if_initialized() {
    if artifact_stream_control_page::is_initialized() {
        refresh();
    }
}

pub(super) fn write_locator<const N: usize>(
    line: &mut heapless::String<N>,
    descriptor: &ArtifactStreamDescriptorV1,
    control_page_pa: u64,
    publication_seq: u64,
    producer_generation: u64,
    static_binding_digest: Digest256,
) -> Option<()> {
    write!(
        line,
        "{{\"schema\":\"kagiroi.displayos.klog2.artifact_stream_control_page_locator.v1\",\"marker\":\"displayos.klog2.xchan2.artifact_stream.control_page\",\"role\":\"diagnostic_fallback\",\"acceptance_eligible\":false,\"release_proof\":false,\"accepted\":false,\"producer_id\":{},\"producer_kind\":{},\"stream_id\":\"",
        descriptor.producer_id,
        descriptor.producer_kind,
    )
    .ok()?;
    write_hex(line, &descriptor.stream_id.0).ok()?;
    write!(
        line,
        "\",\"control_page_pa\":\"0x{:x}\",\"control_page_len\":{},\"control_page_version\":{},\"producer_generation\":{},\"publication_seq\":{},\"static_offset\":{},\"dynamic_offset\":{},\"slots_offset\":{},\"slot_count\":{},\"descriptor_digest\":\"",
        control_page_pa,
        ARTIFACT_STREAM_CONTROL_PAGE_BYTES_V1,
        ARTIFACT_STREAM_CONTROL_PAGE_VERSION_V1,
        producer_generation,
        publication_seq,
        ARTIFACT_STREAM_CONTROL_PAGE_STATIC_OFFSET_V1,
        ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_OFFSET_V1,
        ARTIFACT_STREAM_CONTROL_PAGE_SLOTS_OFFSET_V1,
        ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1,
    )
    .ok()?;
    write_hex(line, &descriptor.descriptor_digest.0).ok()?;
    line.push_str("\",\"static_binding_digest\":\"").ok()?;
    write_hex(line, &static_binding_digest.0).ok()?;
    line.push_str("\"}").ok()?;
    Some(())
}

#[cfg(test)]
pub(super) fn record_pte_query() {
    PTE_QUERY_CALLS.fetch_add(1, Ordering::Relaxed);
}
