use super::ram_backend::generation_path;
use super::stream::NativePersist;
use super::*;
use abi::klog2::{
    ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_COMPLETE,
    ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_OFFSET_V1, ARTIFACT_STREAM_CONTROL_PAGE_MAGIC_V1,
    ARTIFACT_STREAM_CONTROL_PAGE_SLOT_FLAG_OCCUPIED, ARTIFACT_STREAM_CONTROL_PAGE_SLOTS_OFFSET_V1,
    ARTIFACT_STREAM_CONTROL_PAGE_STATIC_OFFSET_V1, ARTIFACT_STREAM_DESCRIPTOR_FLAG_CONTROL_PAGE_V1,
    ArtifactStreamControlPageDynamicV1, ArtifactStreamControlPageHeaderV1,
    ArtifactStreamControlPageSlotV1, ArtifactStreamControlPageStaticV1,
    ArtifactStreamControlPageV1, ArtifactStreamDescriptorV1, KLOG2_ARTIFACT_STREAM_RING_MAGIC,
    KLOG2_ARTIFACT_STREAM_RING_VERSION_V1,
};
use abi::proof::{Digest256, TraceId128};
use libos_common::artifact_stream::{
    artifact_stream_control_page_producer_generation,
    artifact_stream_control_page_static_binding_digest, artifact_stream_descriptor_digest,
};

type ReaderV1 = kagiroi_artifact_stream_host::reader::InitialExportRamReaderV1<
    crate::qemu::run::ExactPrimarySerialStartedV1,
>;

/// One page is enough: the lease checks identity, length and custody, not contents.
const LEN: u64 = 4096;

fn lease(dir: &Path) -> Result<(PathBuf, CaptureRamLease)> {
    fs::create_dir_all(dir.join("klog2"))?;
    let (backend, inner) = ram_backend::prepare(dir, LEN)?;
    Ok((backend, CaptureRamLease::from_inner(dir, inner)))
}

#[test]
fn primary_ram_backend_cleanup_lease_reclaims_exact_generation_and_keeps_tombstone()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (backend, mut cleanup) = lease(dir.path())?;
    let generation = generation_path(dir.path());

    let tombstone = cleanup.closeout("unit_test", false, None, None, false, true)?;

    assert!(backend.exists());
    assert_eq!(fs::metadata(&backend)?.len(), 0);
    assert!(generation.exists());
    let receipt: Value = serde_json::from_slice(&fs::read(&tombstone.path)?)?;
    assert_eq!(receipt["schema"], "kagiroi.initial_export.ram_cleanup.v1");
    assert_eq!(receipt["terminal_kind"], "unit_test");
    assert_eq!(
        receipt["cleanup"]["reclaim_method"],
        "ftruncate_retained_generation_fd"
    );
    assert_eq!(receipt["cleanup"]["payload_reclaimed"], true);
    assert_eq!(receipt["cleanup"]["payload_bytes_after"], 0);
    assert_eq!(receipt["cleanup"]["name_unlink_performed"], false);
    assert_eq!(
        receipt["cleanup"]["canonical_name_mutation_performed"],
        false
    );
    assert_eq!(receipt["status"], "done");
    assert_eq!(receipt["blocked"], false);
    assert_eq!(receipt["blocking_reason"], "not_applicable");
    assert_eq!(receipt["payload_retained"], false);
    assert_eq!(receipt["extracted_artifacts_retained"], false);
    assert_eq!(receipt["acceptance_eligible"], false);
    assert_eq!(receipt["release_proof"], false);
    assert_eq!(receipt["receipt_digest"].as_str().map(str::len), Some(64));
    let mut digest_input = receipt.clone();
    let receipt_digest = digest_input
        .as_object_mut()
        .and_then(|object| object.remove("receipt_digest"))
        .and_then(|value| value.as_str().map(str::to_owned))
        .context("cleanup receipt digest missing")?;
    assert_eq!(json_digest(&digest_input)?, receipt_digest);
    let binding = tombstone.binding_json();
    assert_eq!(binding["receipt_digest"], receipt["receipt_digest"]);
    assert_eq!(binding["blocked"], false);
    assert_eq!(binding["embedded_receipt"], receipt);
    assert_eq!(
        binding["receipt_locator"]["retained_directory_identity"],
        receipt["receipt_directory_identity"]
    );
    assert_eq!(
        binding["receipt_locator"]["ambient_path_authoritative"],
        false
    );
    Ok(())
}

#[test]
fn primary_ram_backend_cleanup_lease_publishes_blocked_retention_receipt_without_cleanup()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (backend, mut cleanup) = lease(dir.path())?;

    let tombstone = cleanup.retain_without_cleanup(
        "lifecycle_not_terminal_test",
        false,
        None,
        None,
        false,
        false,
    )?;

    assert!(backend.exists());
    assert_eq!(fs::metadata(&backend)?.len(), LEN);
    assert!(tombstone.blocked());
    assert_eq!(tombstone.value["status"], "blocked");
    assert_eq!(
        tombstone.value["blocking_reason"],
        "primary_ram_backend_lifecycle_not_terminal"
    );
    assert_eq!(tombstone.value["cleanup_attempted"], false);
    assert_eq!(tombstone.value["payload_retained"], true);
    assert_eq!(
        tombstone.binding_json()["embedded_receipt"],
        tombstone.value
    );
    let retry = lease(dir.path())
        .err()
        .expect("retained nonterminal payload must block a later prepare");
    assert!(format!("{retry:#}").contains("unresolved nonempty generation custody"));
    Ok(())
}

#[test]
fn primary_ram_backend_cleanup_lease_holds_exclusive_lifecycle_lock() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (_backend, mut cleanup) = lease(dir.path())?;

    let error = lease(dir.path())
        .err()
        .expect("second prepare must not enter a held backend lifecycle");
    assert!(format!("{error:#}").contains("lifecycle lock is already held"));

    cleanup.closeout("lifecycle_lock_test", false, None, None, false, true)?;
    Ok(())
}

#[test]
fn primary_ram_backend_cleanup_receipt_persistence_failure_remains_target_bindable()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (_backend, mut cleanup) = lease(dir.path())?;
    let generation: Value = serde_json::from_slice(&fs::read(generation_path(dir.path()))?)?;
    let generation_id = generation["generation_id"]
        .as_str()
        .context("generation id missing")?;
    let collision = dir.path().join("klog2").join(format!(
        "artifact-stream-primary-ram-cleanup-{generation_id}.json"
    ));
    fs::write(&collision, b"collision")?;

    let receipt = cleanup.closeout(
        "receipt_persistence_failure_test",
        false,
        None,
        None,
        false,
        true,
    )?;

    assert!(receipt.blocked());
    assert_eq!(
        receipt.value["blocking_reason"],
        "primary_ram_backend_cleanup_receipt_persistence_failed"
    );
    assert_eq!(receipt.value["payload_retained"], false);
    assert!(receipt.value["receipt_persistence_error"].is_string());
    assert_eq!(receipt.binding_json()["embedded_receipt"], receipt.value);
    assert_eq!(fs::read(&collision)?, b"collision");
    Ok(())
}

#[test]
fn primary_ram_backend_cleanup_does_not_mutate_sibling_names() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (backend, mut cleanup) = lease(dir.path())?;
    let generation: Value = serde_json::from_slice(&fs::read(generation_path(dir.path()))?)?;
    let generation_id = generation["generation_id"]
        .as_str()
        .context("generation id missing")?;
    let sibling = dir.path().join("klog2").join(format!(
        ".artifact-stream-primary-ram-cleanup-{generation_id}"
    ));
    fs::write(&sibling, b"sibling")?;

    let receipt = cleanup.closeout("no_name_mutation_test", false, None, None, false, true)?;

    assert!(!receipt.blocked());
    assert_eq!(receipt.value["payload_retained"], false);
    assert_eq!(
        receipt.value["cleanup"]["canonical_name_mutation_performed"],
        false
    );
    assert_eq!(fs::metadata(&backend)?.len(), 0);
    assert_eq!(fs::read(&sibling)?, b"sibling");
    let (prepared_again, _lease) = lease(dir.path())?;
    assert_eq!(fs::metadata(prepared_again)?.len(), LEN);
    Ok(())
}

#[test]
fn primary_ram_backend_cleanup_lease_rejects_same_length_path_swap() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (backend, mut cleanup) = lease(dir.path())?;
    let original = backend.with_extension("retained-test-original");
    fs::rename(&backend, &original)?;
    let replacement = fs::File::create(&backend)?;
    replacement.set_len(LEN)?;

    let receipt = cleanup.closeout("unit_test_path_swap", false, None, None, false, true)?;

    assert!(receipt.blocked());
    assert_eq!(receipt.value["payload_retained"], true);
    assert_eq!(
        receipt.value["blocking_reason"],
        "primary_ram_backend_cleanup_failed"
    );
    assert!(
        receipt.value["cleanup_error"]
            .as_str()
            .is_some_and(|error| error.contains("cleanup identity changed"))
    );
    assert!(backend.exists());
    assert!(original.exists());
    assert!(receipt.path.exists());
    Ok(())
}

#[test]
fn primary_ram_backend_cleanup_lease_rejects_added_hardlink() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (backend, mut cleanup) = lease(dir.path())?;
    let extra_link = backend.with_extension("retained-test-link");
    fs::hard_link(&backend, &extra_link)?;

    let receipt = cleanup.closeout("unit_test_hardlink", false, None, None, false, true)?;

    assert!(receipt.blocked());
    assert!(
        receipt.value["cleanup_error"]
            .as_str()
            .is_some_and(|error| error.contains("cleanup identity changed"))
    );
    assert!(backend.exists());
    assert!(extra_link.exists());
    Ok(())
}

#[test]
fn primary_ram_backend_cleanup_lease_rejects_same_inode_new_generation() -> anyhow::Result<()> {
    use std::os::unix::fs::MetadataExt as _;

    let dir = tempfile::tempdir()?;
    let (backend, mut cleanup) = lease(dir.path())?;
    let first_identity = fs::metadata(&backend)?;

    ram_backend::write_generation(dir.path(), &backend)?;
    let second_identity = fs::metadata(&backend)?;
    assert_eq!(first_identity.dev(), second_identity.dev());
    assert_eq!(first_identity.ino(), second_identity.ino());

    let receipt = cleanup.closeout("unit_test_generation_reuse", false, None, None, false, true)?;

    assert!(receipt.blocked());
    assert_eq!(receipt.value["payload_retained"], true);
    assert!(
        receipt.value["cleanup_error"]
            .as_str()
            .is_some_and(|error| error.contains("generation changed"))
    );
    assert!(backend.exists());
    Ok(())
}

/// The memory file of a guest that may still be running is never emptied.
#[test]
fn custody_empties_the_file_only_after_the_reader_and_the_guest_have_ended() -> Result<()> {
    for (name, started, joined, child, emptied) in [
        ("never started", false, false, None, true),
        ("no child was made", true, true, Some((false, false)), true),
        ("guest ended", true, true, Some((true, true)), true),
        ("guest end not seen", true, true, Some((true, false)), false),
        ("guest state unknown", true, true, None, false),
        (
            "reader still running",
            true,
            false,
            Some((true, true)),
            false,
        ),
    ] {
        let dir = tempfile::tempdir()?;
        let (backend, lease) = lease(dir.path())?;
        let mut custody = CaptureRamCustody::new(lease);
        if started {
            custody.run_started();
        }
        if joined {
            custody.reader_joined();
        }
        if let Some((spawned, terminal)) = child {
            custody.child_state(spawned, terminal);
        }
        assert_eq!(custody.close("test").is_ok(), emptied, "{name}");
        let left = if emptied { 0 } else { LEN };
        assert_eq!(fs::metadata(&backend)?.len(), left, "{name}");
        let receipt = custody.receipt().context("receipt")?;
        assert_eq!(receipt.value["payload_retained"], !emptied, "{name}");
        custody.close("a second close does nothing")?;
    }
    // A run that unwinds without closing keeps a possibly live guest's memory.
    let dir = tempfile::tempdir()?;
    let (backend, lease) = lease(dir.path())?;
    let mut custody = CaptureRamCustody::new(lease);
    custody.run_started();
    drop(custody);
    assert_eq!(fs::metadata(&backend)?.len(), LEN);
    Ok(())
}

#[test]
fn primary_ram_backend_prepare_rejects_symlink_without_truncating_target() -> anyhow::Result<()> {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir()?;
    let backend = ram_backend_path(dir.path());
    fs::create_dir_all(backend.parent().context("backend parent")?)?;
    let sentinel = dir.path().join("sentinel.bin");
    let sentinel_bytes = b"must-not-be-truncated";
    fs::write(&sentinel, sentinel_bytes)?;
    symlink(&sentinel, &backend)?;

    assert!(lease(dir.path()).is_err());
    assert_eq!(fs::read(&sentinel)?, sentinel_bytes);
    assert!(!generation_path(dir.path()).exists());
    Ok(())
}

fn fixture(publication_seq: u64) -> ArtifactStreamControlPageV1 {
    let mut descriptor = ArtifactStreamDescriptorV1 {
        schema_version: 1,
        flags: ARTIFACT_STREAM_DESCRIPTOR_FLAG_CONTROL_PAGE_V1,
        stream_id: TraceId128([0x11; 16]),
        producer_id: 5,
        producer_kind: 2,
        chunk_size: 4096,
        ring_base_res_id: 7,
        ring_len: 32768,
        doorbell_res_id: 8,
        ack_doorbell_res_id: 9,
        chunk_seq_start: 10,
        max_inflight_chunks: 8,
        max_fragment_bytes: 4096,
        xchan2_lane: 4,
        xchan2_reserved: 0,
        xchan2_ring_magic: KLOG2_ARTIFACT_STREAM_RING_MAGIC,
        xchan2_ring_version: KLOG2_ARTIFACT_STREAM_RING_VERSION_V1,
        descriptor_digest: Digest256::zero(),
    };
    descriptor.descriptor_digest =
        Digest256::from_bytes(artifact_stream_descriptor_digest(&descriptor));
    let mut binding = ArtifactStreamControlPageStaticV1 {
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
        descriptor_digest: descriptor.descriptor_digest,
        stream_endpoint_descriptor_hash: Digest256::from_bytes([0x22; 32]),
        ack_endpoint_descriptor_hash: Digest256::from_bytes([0x33; 32]),
        stream_ring_base_pa: 0x4001_0000,
        stream_ring_len: descriptor.ring_len,
        stream_ring_page_count: 8,
        record_ring_base_pa: 0x4002_0000,
        record_ring_len: 4096,
        ack_ring_base_pa: 0x4003_0000,
        ack_ring_len: 4096,
        lease_id: 0x11,
        address_space_incarnation: 0x22,
        mapping_epoch: 0x33,
        mapping_receipt_digest: Digest256::from_bytes([0x44; 32]),
        mapping_spans_digest: Digest256::from_bytes([0x55; 32]),
        control_page_self_pa: 0x4000_2000,
        control_page_len: 4096,
        control_page_version: 1,
        control_page_header_len: 64,
        control_page_static_offset: ARTIFACT_STREAM_CONTROL_PAGE_STATIC_OFFSET_V1,
        control_page_static_len: core::mem::size_of::<ArtifactStreamControlPageStaticV1>() as u16,
        control_page_dynamic_offset: ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_OFFSET_V1,
        control_page_dynamic_len: 128,
        control_page_slots_offset: ARTIFACT_STREAM_CONTROL_PAGE_SLOTS_OFFSET_V1,
        control_page_slot_len: 64,
        control_page_slot_count: 8,
        ..ArtifactStreamControlPageStaticV1::default()
    };
    binding.producer_generation = artifact_stream_control_page_producer_generation(&binding);
    binding.static_binding_digest =
        Digest256::from_bytes(artifact_stream_control_page_static_binding_digest(&binding));
    let mut slots = [ArtifactStreamControlPageSlotV1::ZERO; 8];
    for (index, slot) in slots.iter_mut().take(2).enumerate() {
        *slot = ArtifactStreamControlPageSlotV1 {
            chunk_seq: 10 + index as u64,
            committed_offset: 1024,
            flags: ARTIFACT_STREAM_CONTROL_PAGE_SLOT_FLAG_OCCUPIED,
            event_seq_first: 0,
            event_seq_last: 4,
            payload_digest: Digest256::from_bytes([0x40 + index as u8; 32]),
        };
    }
    let page = ArtifactStreamControlPageV1 {
        header: ArtifactStreamControlPageHeaderV1 {
            magic: ARTIFACT_STREAM_CONTROL_PAGE_MAGIC_V1,
            version: 1,
            header_len: 64,
            page_len: 4096,
            publication_seq,
            static_offset: ARTIFACT_STREAM_CONTROL_PAGE_STATIC_OFFSET_V1,
            static_len: core::mem::size_of::<ArtifactStreamControlPageStaticV1>() as u16,
            dynamic_offset: ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_OFFSET_V1,
            dynamic_len: 128,
            slots_offset: ARTIFACT_STREAM_CONTROL_PAGE_SLOTS_OFFSET_V1,
            slot_len: 64,
            slot_count: 8,
            reserved0: 0,
            generation: binding.producer_generation,
            reserved: [0; 16],
        },
        static_body: binding,
        dynamic_body: ArtifactStreamControlPageDynamicV1 {
            active_chunk_seq: 12,
            active_committed_offset: 64,
            frozen_chunk_count: 2,
            occupied_slot_count: 2,
            flags: ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_COMPLETE,
            status_generation: 1,
            ..ArtifactStreamControlPageDynamicV1::default()
        },
        slots,
        reserved: [0; 3008],
    };
    page
}

fn refresh_static_binding(page: &mut ArtifactStreamControlPageV1) {
    page.static_body.producer_generation =
        artifact_stream_control_page_producer_generation(&page.static_body);
    page.static_body.static_binding_digest = Digest256::from_bytes(
        artifact_stream_control_page_static_binding_digest(&page.static_body),
    );
    page.header.generation = page.static_body.producer_generation;
}

fn page_bytes(page: &ArtifactStreamControlPageV1) -> [u8; 4096] {
    let mut bytes = [0u8; 4096];
    unsafe {
        core::ptr::copy_nonoverlapping(
            (page as *const ArtifactStreamControlPageV1).cast::<u8>(),
            bytes.as_mut_ptr(),
            bytes.len(),
        );
    }
    bytes
}

/// Only the exact loaded-image fixture calls this driver. The host uses the
/// production mmap adapter; FileExt writes model a quiescent guest between
/// calls, not concurrent live atomic publication or a Kernel authority mint.
#[cfg(unix)]
pub(crate) fn exercise_initial_export_capture_fixture(
    reader: ReaderV1,
    ram: &std::fs::File,
    artifact_dir: &std::path::Path,
    stop_run: impl FnOnce(),
) -> anyhow::Result<()> {
    use abi::klog2::{ArtifactChunkFrameV1, KlogProducerKind};
    use kagiroi_artifact_stream_host::initial_export_stream::{
        InitialExportPreparedRecordV1, InitialExportStreamCollectorV1,
    };
    use libos_common::artifact_stream::{
        ARTIFACT_STREAM_SPLIT_CURSOR_OFFSET_V2 as CURSOR, ArtifactStreamSplitRecordBytesV2 as Wire,
        ArtifactStreamSplitRingBindingV2 as Binding, ArtifactStreamSplitRingKindV2 as Kind,
        ArtifactStreamSplitRingSnapshotV2 as Snapshot, init_split_ring_consumer_page_v2,
        init_split_ring_producer_page_v2,
    };
    use libos_common::trace::klog2::artifact_chunk_payload_digest;
    use std::os::unix::fs::FileExt;
    let mut capture = reader.into_capture()?;
    let export = *capture.export();
    let offset = |index: usize| export.regions[index].physical_base - 0x4000_0000;
    let read = |index: usize| -> anyhow::Result<[u8; 4096]> {
        let mut bytes = [0; 4096];
        ram.read_exact_at(&mut bytes, offset(index))?;
        Ok(bytes)
    };
    let cursor = |index: usize| -> anyhow::Result<u64> {
        Ok(u64::from_le_bytes(
            read(index)?[CURSOR..CURSOR + 8].try_into().unwrap(),
        ))
    };
    let binding = |kind| Binding {
        kind,
        export_generation: export.export_generation,
        export_identity_digest: export.export_identity_digest,
    };
    let ring_error = |e| anyhow::anyhow!("fixture split ring: {e:?}");
    // Only the two host-owned pages have been initialized.
    for index in [0, 1, 4, 5] {
        assert!(read(index)?.iter().all(|b| *b == 0));
    }
    assert_ne!(&read(2)?[..4], &[0; 4]);
    assert_ne!(&read(3)?[..4], &[0; 4]);
    assert_eq!((cursor(2)?, cursor(3)?), (0, 0));
    assert!(capture.peek_record()?.is_none());
    assert!(capture.status()?.is_none());
    for (index, kind, producer) in [(1, Kind::Records, true), (4, Kind::Acknowledgements, false)] {
        let mut bytes = [0; 4096];
        if producer {
            init_split_ring_producer_page_v2(&mut bytes, binding(kind))
        } else {
            init_split_ring_consumer_page_v2(&mut bytes, binding(kind))
        }
        .map_err(ring_error)?;
        ram.write_all_at(&bytes, offset(index))?;
    }
    let publish = |wire: &Wire| -> anyhow::Result<()> {
        let mut producer = read(1)?;
        let consumer = read(2)?;
        let ring =
            Snapshot::validate(&producer, &consumer, binding(Kind::Records)).map_err(ring_error)?;
        let next = ring.producer_cursor_after(wire).map_err(ring_error)?;
        let writes = ring.record_writes(wire).map_err(ring_error)?;
        for (start, bytes) in writes {
            producer[start..start + bytes.len()].copy_from_slice(bytes);
        }
        ram.write_all_at(&producer, offset(1))?;
        ram.write_all_at(&next.to_le_bytes(), offset(1) + CURSOR as u64)?;
        Ok(())
    };

    let mut fixture = fixture(2);
    let b = &mut fixture.static_body;
    b.producer_id = export.target_full_pid;
    b.producer_kind = KlogProducerKind::DisplayOS as u16;
    b.xchan2_lane = libos_common::xchan2::XChan2LaneId::ArtifactStream.as_raw();
    b.stream_id = TraceId128::from_bytes(export.export_identity_digest.0[..16].try_into().unwrap());
    b.chunk_seq_start = 7;
    b.chunk_size = 65536;
    b.ring_len = 524288;
    b.max_inflight_chunks = 8;
    b.stream_ring_len = 524288;
    b.stream_ring_page_count = 128;
    b.ring_base_res_id = export.projection.resource_id;
    b.doorbell_res_id = export.events[0].resource_id;
    b.ack_doorbell_res_id = export.events[1].resource_id;
    b.stream_endpoint_descriptor_hash = Digest256::zero();
    b.ack_endpoint_descriptor_hash = Digest256::zero();
    b.stream_ring_base_pa = export.regions[0].physical_base;
    b.record_ring_base_pa = export.regions[1].physical_base;
    b.ack_ring_base_pa = export.regions[3].physical_base;
    b.control_page_self_pa = export.regions[5].physical_base;
    b.lease_id = export.mapping_receipt.lease_id;
    b.address_space_incarnation = export.address_space_incarnation;
    b.mapping_epoch = export.mapping_receipt.mapping_epoch;
    b.mapping_receipt_digest = export.mapping_receipt.receipt_digest;
    let spans = export
        .regions
        .map(|r| abi::mapping_lease::MappingLeasePhysicalSpanV1 {
            range_index: u32::from(r.index),
            first_page_index: 0,
            physical_base: r.physical_base,
            page_count: r.page_count,
            actual_perms: r.guest_perms,
        });
    b.mapping_spans_digest = Digest256::from_bytes(
        libos_common::mapping_lease::mapping_lease_spans_digest_v1(&spans),
    );
    let mut descriptor = ArtifactStreamDescriptorV1 {
        schema_version: b.descriptor_schema_version,
        flags: b.descriptor_flags,
        stream_id: b.stream_id,
        producer_id: b.producer_id,
        producer_kind: b.producer_kind,
        chunk_size: b.chunk_size,
        ring_base_res_id: b.ring_base_res_id,
        ring_len: b.ring_len,
        doorbell_res_id: b.doorbell_res_id,
        ack_doorbell_res_id: b.ack_doorbell_res_id,
        chunk_seq_start: b.chunk_seq_start,
        max_inflight_chunks: b.max_inflight_chunks,
        max_fragment_bytes: b.max_fragment_bytes,
        xchan2_lane: b.xchan2_lane,
        xchan2_ring_magic: b.xchan2_ring_magic,
        xchan2_ring_version: b.xchan2_ring_version,
        ..Default::default()
    };
    descriptor.descriptor_digest =
        Digest256::from_bytes(artifact_stream_descriptor_digest(&descriptor));
    b.descriptor_digest = descriptor.descriptor_digest;
    refresh_static_binding(&mut fixture);
    fixture.slots = [ArtifactStreamControlPageSlotV1::ZERO; 8];
    fixture.dynamic_body = ArtifactStreamControlPageDynamicV1 {
        active_chunk_seq: 7,
        status_generation: 1,
        ..Default::default()
    };
    ram.write_all_at(&page_bytes(&fixture), offset(5))?;
    let status = capture.status()?.unwrap();
    for mutation in 0..3 {
        let mut foreign = fixture;
        match mutation {
            0 => foreign.static_body.lease_id += 1,
            1 => foreign.static_body.record_ring_base_pa = export.regions[2].physical_base,
            _ => foreign.static_body.producer_id += 1,
        }
        refresh_static_binding(&mut foreign);
        ram.write_all_at(&page_bytes(&foreign), offset(5))?;
        assert!(capture.status().is_err(), "foreign status case {mutation}");
        assert_eq!((cursor(2)?, cursor(3)?), (0, 0));
    }
    ram.write_all_at(&page_bytes(&fixture), offset(5))?;
    assert_eq!(capture.status()?.unwrap(), status);
    let mut collector = InitialExportStreamCollectorV1::new();
    publish(&Wire::descriptor(1, &descriptor))?;
    let (record, next) = capture.peek_record()?.unwrap();
    let prepared = collector.prepare(&record, &status)?;
    assert!(
        collector
            .persist(&prepared, None, artifact_dir, export.export_identity_digest)?
            .is_none()
    );
    assert!(capture.commit_record(&record, next + 8, None).is_err());
    assert_eq!(cursor(2)?, 0);
    assert!(capture.commit_record(&record, next, None)?.is_none());
    collector.consumed(prepared);
    // Host-owned cursor drift cannot silently change the held-record baseline.
    ram.write_all_at(&0_u64.to_le_bytes(), offset(2) + CURSOR as u64)?;
    assert!(capture.peek_record().is_err());
    ram.write_all_at(&next.to_le_bytes(), offset(2) + CURSOR as u64)?;

    let mut last_ack = 0;
    for (chunk_seq, slot) in [(7_u64, 7_usize), (8, 0)] {
        let payload = format!("fixture-chunk-{chunk_seq}").into_bytes();
        let frame = ArtifactChunkFrameV1 {
            stream_id: descriptor.stream_id,
            producer_id: descriptor.producer_id,
            chunk_seq,
            len: payload.len() as u32,
            total_len: payload.len() as u32,
            event_seq_first: chunk_seq,
            event_seq_last: chunk_seq,
            payload_digest: Digest256::from_bytes(artifact_chunk_payload_digest(&payload)),
            ..Default::default()
        };
        ram.write_all_at(&payload, offset(0) + slot as u64 * 65536)?;
        fixture.header.publication_seq += 2;
        fixture.dynamic_body.status_generation += 1;
        fixture.dynamic_body.active_chunk_seq = chunk_seq + 1;
        fixture.dynamic_body.frozen_chunk_count = 1;
        fixture.dynamic_body.occupied_slot_count = 1;
        fixture.slots = [ArtifactStreamControlPageSlotV1::ZERO; 8];
        fixture.slots[slot] = ArtifactStreamControlPageSlotV1 {
            chunk_seq,
            committed_offset: frame.total_len,
            flags: ARTIFACT_STREAM_CONTROL_PAGE_SLOT_FLAG_OCCUPIED,
            event_seq_first: frame.event_seq_first,
            event_seq_last: frame.event_seq_last,
            payload_digest: frame.payload_digest,
        };
        // Required producer causal order: KACP before frame release.
        ram.write_all_at(&page_bytes(&fixture), offset(5))?;
        publish(&Wire::frame(chunk_seq - 5, &frame))?;
        let (record, next) = capture.peek_record()?.unwrap();
        let status = capture.status()?.unwrap();
        let prepared = collector.prepare(&record, &status)?;
        assert!(
            matches!(&prepared, InitialExportPreparedRecordV1::Chunk { slot_index, .. } if *slot_index == slot)
        );
        let bytes = capture.frozen_payload(slot, frame.total_len)?;
        assert_eq!(bytes, payload);
        assert!(capture.frozen_payload(8, 1).is_err());
        assert!(capture.frozen_payload(0, 65537).is_err());
        let consumer_before = cursor(2)?;
        assert!(
            collector
                .persist(
                    &prepared,
                    Some(b"wrong"),
                    artifact_dir,
                    export.export_identity_digest
                )
                .is_err()
        );
        assert_eq!((cursor(2)?, cursor(3)?), (consumer_before, last_ack));
        let ack = collector
            .persist(
                &prepared,
                Some(&bytes),
                artifact_dir,
                export.export_identity_digest,
            )?
            .unwrap();
        let prefix = artifact_dir
            .join("klog2/initial-export")
            .join(hex::encode(export.export_identity_digest.0));
        assert!(
            prefix
                .join(format!("record-{:020}.bin", record.record_seq))
                .is_file()
        );
        let receipt: Value = serde_json::from_slice(&fs::read(
            prefix.join(format!("record-{:020}.json", record.record_seq)),
        )?)?;
        assert_eq!(receipt["ack_published"], false);
        assert_eq!(
            cursor(3)?,
            last_ack,
            "durable save itself cannot publish an ACK"
        );
        let mut wrong_ack = ack;
        wrong_ack.payload_digest = Digest256::from_bytes([0xee; 32]);
        assert!(
            capture
                .commit_record(&record, next, Some(&wrong_ack))
                .is_err()
        );
        assert_eq!((cursor(2)?, cursor(3)?), (consumer_before, last_ack));
        last_ack = capture.commit_record(&record, next, Some(&ack))?.unwrap();
        collector.consumed(prepared);
        assert_eq!(cursor(2)?, next);
        assert!(!capture.ack_consumed(last_ack)?);
        let producer = read(3)?;
        let consumer = read(4)?;
        let ring = Snapshot::validate(&producer, &consumer, binding(Kind::Acknowledgements))
            .map_err(ring_error)?;
        let (received, consumed) = ring.read_record().map_err(ring_error)?;
        assert_eq!(
            received
                .ack()
                .map_err(|e| anyhow::anyhow!("fixture ACK: {e:?}"))?,
            ack
        );
        assert_eq!(consumed, last_ack);
        ram.write_all_at(&consumed.to_le_bytes(), offset(4) + CURSOR as u64)?;
        assert!(capture.ack_consumed(last_ack)?);
    }
    // Both ACKs are accepted; presentable-surface can consume its pending notification later.
    fixture.header.publication_seq += 2;
    fixture.dynamic_body.status_generation += 1;
    fixture.dynamic_body.last_host_commit_seq = 2;
    fixture.dynamic_body.accepted_ack_progress = 1;
    fixture.dynamic_body.frozen_chunk_count = 0;
    fixture.dynamic_body.occupied_slot_count = 0;
    fixture.slots = [ArtifactStreamControlPageSlotV1::ZERO; 8];
    ram.write_all_at(&page_bytes(&fixture), offset(5))?;
    assert_eq!(
        capture
            .status()?
            .unwrap()
            .dynamic_body
            .accepted_ack_progress,
        1
    );
    fixture.dynamic_body.accepted_ack_progress = 0;
    ram.write_all_at(&page_bytes(&fixture), offset(5))?;
    assert!(
        capture.status().is_err(),
        "unpublished pending reset is invalid"
    );
    fixture.header.publication_seq += 2;
    fixture.dynamic_body.status_generation += 1;
    ram.write_all_at(&page_bytes(&fixture), offset(5))?;
    let reset_status = capture.status()?.unwrap();
    assert_eq!(reset_status.dynamic_body.accepted_ack_progress, 0);
    assert_eq!(reset_status.dynamic_body.last_host_commit_seq, 2);
    // A foreign peer cannot regress a consumer cursor already observed live.
    ram.write_all_at(&0_u64.to_le_bytes(), offset(4) + CURSOR as u64)?;
    assert!(capture.ack_consumed(last_ack).is_err());
    ram.write_all_at(&last_ack.to_le_bytes(), offset(4) + CURSOR as u64)?;
    let host_pages = [read(2)?, read(3)?];
    stop_run();
    assert!(capture.status().is_err());
    assert!(capture.peek_record().is_err());
    assert!(capture.frozen_payload(0, 1).is_err());
    assert!(capture.ack_consumed(last_ack).is_err());
    assert_eq!([read(2)?, read(3)?], host_pages);
    drop(capture); // Existing caller then closes the retained lease and checks truncate.
    Ok(())
}

#[test]
fn initial_export_status_requires_kernel_ranges_lease_and_token_free_binding() {
    use abi::capability::Rights;
    use abi::initial_image_export::*;
    use abi::mapping_lease::*;
    let request = libos_common::artifact_stream::display_initial_image_export_request_v1();
    let mut grant = InitialImageExportBootGrantV1 {
        mapping_request: MappingLeaseBindRequestV1 {
            version: 1,
            header_len: 32,
            range_count: 7,
            client_request_id: 8,
            ..Default::default()
        },
        mapping_receipt: MappingLeaseReceiptV1 {
            version: 1,
            size: 96,
            lease_id: 9,
            client_request_id: 8,
            address_space_incarnation: 4,
            mapping_epoch: 10,
            range_count: 7,
            page_count: 134,
            span_count: 7,
            required_span_count: 7,
            ..Default::default()
        },
        regions: core::array::from_fn(|i| {
            let requested = request.regions[i];
            let mut region = InitialImageExportRegionProjectionV1 {
                index: i as u16,
                writer_domain: requested.writer_domain,
                guest_perms: requested.guest_perms,
                start_va: requested.start_va,
                byte_len: requested.byte_len,
                allocation_generation: i as u64 + 1,
                physical_base: 0x4100_0000 + i as u64 * 0x100000,
                page_count: (requested.byte_len / 4096) as u32,
                ..Default::default()
            };
            region.extent_digest = initial_image_export_extent_digest_v1(&region);
            region
        }),
        ..Default::default()
    };
    let spans = initial_image_export_mapping_spans_v1(&grant);
    grant.mapping_receipt.receipt_digest = mapping_lease_receipt_digest_v1(
        &grant.mapping_request,
        &initial_image_export_mapping_ranges_v1(&grant),
        &grant.mapping_receipt,
        &spans,
    )
    .unwrap();
    let export = InitialImageExportAuthorityPageV1 {
        magic: INITIAL_IMAGE_EXPORT_AUTHORITY_PAGE_MAGIC_V1,
        version: 1,
        size: 4096,
        creator_pid: 1,
        target_full_pid: 2,
        target_root: 0x4000_2000,
        root_generation: 19,
        address_revision: 3,
        address_space_incarnation: 4,
        export_generation: 5,
        region_count: 7,
        event_count: 2,
        scalar_count: 4,
        creation_input_digest: Digest256::from_bytes([1; 32]),
        export_identity_digest: Digest256::from_bytes([2; 32]),
        projection: InitialImageExportResourceProjectionV1 {
            resource_id: 0x8000_0010,
            rights: Rights::R.bits(),
        },
        events: core::array::from_fn(|i| InitialImageExportEventProjectionV1 {
            resource_id: 0xd000_0011 + i as u32,
            rights: (Rights::R | Rights::W | Rights::S).bits(),
            generation: 6 + i as u64,
        }),
        scalar_cells: InitialImageExportScalarCellsV1 {
            creation_admission_pa: 0x4000_3000,
            proc_pid_pa: 0x4000_4000,
            proc_root_pa: 0x4000_5000,
            proc_address_revision_pa: 0x4000_6000,
        },
        mapping_request: grant.mapping_request,
        mapping_receipt: grant.mapping_receipt,
        regions: grant.regions,
        ..Default::default()
    };
    validate_initial_image_export_authority_page_v1(&export).unwrap();
    let mut fixture = fixture(2);
    let binding = &mut fixture.static_body;
    binding.producer_id = export.target_full_pid;
    binding.ring_base_res_id = export.projection.resource_id;
    binding.doorbell_res_id = export.events[0].resource_id;
    binding.ack_doorbell_res_id = export.events[1].resource_id;
    binding.stream_endpoint_descriptor_hash = Digest256::zero();
    binding.ack_endpoint_descriptor_hash = Digest256::zero();
    binding.chunk_size = 65536;
    binding.ring_len = 524288;
    binding.stream_ring_len = 524288;
    binding.stream_ring_page_count = 128;
    binding.stream_ring_base_pa = export.regions[0].physical_base;
    binding.record_ring_base_pa = export.regions[1].physical_base;
    binding.ack_ring_base_pa = export.regions[3].physical_base;
    binding.control_page_self_pa = export.regions[5].physical_base;
    binding.lease_id = export.mapping_receipt.lease_id;
    binding.address_space_incarnation = export.address_space_incarnation;
    binding.mapping_epoch = export.mapping_receipt.mapping_epoch;
    binding.mapping_receipt_digest = export.mapping_receipt.receipt_digest;
    binding.mapping_spans_digest = Digest256::from_bytes(
        libos_common::mapping_lease::mapping_lease_spans_digest_v1(&spans),
    );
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
        xchan2_ring_magic: binding.xchan2_ring_magic,
        xchan2_ring_version: binding.xchan2_ring_version,
        ..Default::default()
    };
    binding.descriptor_digest =
        Digest256::from_bytes(artifact_stream_descriptor_digest(&descriptor));
    refresh_static_binding(&mut fixture);
    use kagiroi_artifact_stream_host::validate::decode_initial_export_status_page;
    assert!(decode_initial_export_status_page(&page_bytes(&fixture), &export).is_ok());
    let mut foreign = export;
    foreign.target_full_pid = 5;
    assert!(decode_initial_export_status_page(&page_bytes(&fixture), &foreign).is_err());
    // Recomputed guest hashes cannot authorize a different region or lease.
    for mutation in 0..5 {
        let mut changed = fixture;
        match mutation {
            0 => changed.static_body.record_ring_base_pa = export.regions[2].physical_base,
            1 => changed.static_body.mapping_epoch += 1,
            2 => changed.static_body.mapping_receipt_digest = Digest256::from_bytes([9; 32]),
            3 => {
                changed.static_body.stream_endpoint_descriptor_hash = Digest256::from_bytes([9; 32])
            }
            _ => changed.static_body.control_page_self_pa += 4096,
        }
        refresh_static_binding(&mut changed);
        assert!(
            decode_initial_export_status_page(&page_bytes(&changed), &export).is_err(),
            "case {mutation}"
        );
    }
    let mut invalidated = fixture;
    invalidated.dynamic_body.invalidation_reason = 1;
    assert!(decode_initial_export_status_page(&page_bytes(&invalidated), &export).is_err());
}
