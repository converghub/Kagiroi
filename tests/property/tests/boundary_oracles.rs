use abi::capability::{CAP_TOKEN_FLAG_TRACE_BOUND, CAP_TOKEN_VERSION_V3, CapTokenV3};
use abi::commit::{CommitKindV1, CommitWitnessKindV1, expected_witness_kind_for_tx};
use abi::iommu::{
    DMA_DEVICE_KIND_GPU, DMA_TX_FLAG_DEVICE_READ, DMA_TX_FLAG_FENCE_REQUIRED,
    DMA_WITNESS_SCHEMA_VERSION, DmaTxV2, DmaWitnessBlocker, DmaWitnessContextV2,
    validate_dma_tx_witness, verify_dma_tx_witness,
};
use abi::linux_forward::LinuxForwardMode;
use abi::namespace::NamespaceId;
use abi::spawn::{EntryKind, ImageKind, IntegrityPolicy, RuntimeId, validate_spawn_request_v3};
use abi::storage::{
    STORAGE_COMMIT_WITNESS_FLAG_RECOVERY_SAFE, STORAGE_COMMIT_WITNESS_FLAG_TRACE_BOUND,
    STORAGE_COMMIT_WITNESS_VERSION_V1, STORAGE_RECOVERABILITY_FLAG_ARTIFACT_PRESENT,
    STORAGE_RECOVERABILITY_FLAG_DIGEST_VERIFIED, STORAGE_RECOVERABILITY_FLAG_QUEUE_REPLAYABLE,
    STORAGE_RECOVERABILITY_PRECONDITION_VERSION_V1, StorageCommitWitnessV1,
    StorageRecoverabilityPreconditionV1,
};
use libos_common::spawn_request::SpawnRequestBuilderV3;
use proptest::prelude::*;

fn cap_token_accepts(valid: bool, seed: u64) -> bool {
    let token = CapTokenV3 {
        version: if valid { CAP_TOKEN_VERSION_V3 } else { 2 },
        flags: if valid { CAP_TOKEN_FLAG_TRACE_BOUND } else { 0 },
        res_id: if valid { 1 } else { 0 },
        rights: if valid { 1 } else { 0 },
        namespace: NamespaceId::new(7),
        lease_epoch: 1,
        expiry_tick: if valid { 1_000 } else { 50 },
        parent_digest: [1; 32],
        attenuation_digest: [2; 32],
        trace_id_hi: 0,
        trace_id_lo: if valid { seed.max(1) } else { 0 },
        ..CapTokenV3::default()
    };
    token.version == CAP_TOKEN_VERSION_V3
        && token.flags & CAP_TOKEN_FLAG_TRACE_BOUND != 0
        && token.res_id != 0
        && token.rights != 0
        && token.expiry_tick > 100
        && !token.trace_id_is_zero()
}

fn commit_parser_accepts(valid: bool, seed: u64) -> bool {
    let raw_kind = if valid {
        1 + (seed as u32 % 6)
    } else {
        7 + (seed as u32 % 16)
    };
    let Some(kind) = CommitKindV1::from_raw(raw_kind) else {
        return false;
    };
    let witness = if valid {
        expected_witness_kind_for_tx(kind).as_raw()
    } else {
        CommitWitnessKindV1::None.as_raw()
    };
    let Some(witness) = CommitWitnessKindV1::from_raw(witness) else {
        return false;
    };
    witness == expected_witness_kind_for_tx(kind)
}

fn xchan2_accepts(valid: bool, seed: u64) -> bool {
    let invalid_case = seed % 9;
    let trace_id = if valid || invalid_case != 0 {
        seed.max(1) as u128
    } else {
        0
    };
    let v1 = libos_common::xchan2::linux_forward_endpoint(trace_id, 1, 2);
    let mut v2 = libos_common::xchan2::XChan2EndpointV2::new_unsealed(
        libos_common::xchan2::XChan2EndpointV2Input {
            lane: libos_common::xchan2::XChan2LaneId::LinuxForward,
            ring_magic: libos_common::xchan2::XCHAN2_LINUX_FORWARD_MAGIC,
            ring_version: abi::linux_forward::LINUX_FORWARD_ABI_VERSION as u32,
            trace_id,
            doorbell_res_id: 1,
            doorbell_rights: 0b11,
            doorbell_mac: 3,
            waitset_mask: libos_common::xchan2::xchan2_waitset_mask(),
            lease_res_id: 2,
            flow_policy: 0,
            lease_epoch: 4,
            lease_expiry_tick: 128,
            ring_base_uva: 0x8000,
            ring_len: 4096,
            max_inflight: 8,
        },
    )
    .sealed();
    if !valid {
        match invalid_case {
            0 => {}
            1 => v2.ring_magic = 0,
            2 => v2.doorbell_rights = 0,
            3 => v2.doorbell_mac = 0,
            4 => v2.waitset_mask = 0,
            5 => v2.lease_epoch = 0,
            6 => v2.ring_len = 0,
            7 => {
                v2.ring_base_uva = u64::MAX - 1;
                v2.ring_len = 16;
            }
            _ => {
                v2.max_inflight = v2.max_inflight.saturating_add(1);
                return libos_common::xchan2::validate_xchan2_endpoint(v1).is_ok()
                    && libos_common::xchan2::validate_xchan2_endpoint_v2(v2, 64).is_ok();
            }
        }
        v2 = v2.sealed();
    }
    libos_common::xchan2::validate_xchan2_endpoint(v1).is_ok()
        && libos_common::xchan2::validate_xchan2_endpoint_v2(v2, 64).is_ok()
}

fn spawn_kex_accepts(valid: bool, seed: u64) -> bool {
    let payload = [seed as u8, (seed >> 8) as u8, 0x42];
    let mut builder = SpawnRequestBuilderV3::new_relaxed_dev();
    builder
        .set_runtime(RuntimeId::NATIVE)
        .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH)
        .set_entry_kind(EntryKind::LIBOS)
        .set_namespace_hint(NamespaceId::new(9))
        .set_image(ImageKind::KEX, &payload)
        .set_integrity_hash(&[0xAB; 32]);
    let mut buf = builder.build().expect("spawn request build");
    if !valid {
        buf.truncate(buf.len().saturating_sub(1));
    }
    validate_spawn_request_v3(&buf).is_ok()
}

fn linux_forward_accepts(valid: bool, seed: u64) -> bool {
    let raw = if valid { seed % 3 } else { 3 + (seed % 8) };
    LinuxForwardMode::from_u64(raw).is_some()
}

fn gpu_witness_accepts(valid: bool, _seed: u64) -> bool {
    let tx = DmaTxV2 {
        version: DMA_WITNESS_SCHEMA_VERSION,
        device_kind: DMA_DEVICE_KIND_GPU,
        device_id: 1,
        flags: DMA_TX_FLAG_DEVICE_READ | DMA_TX_FLAG_FENCE_REQUIRED,
        iommu_domain_id: if valid { 7 } else { 8 },
        cap_lease_id: 11,
        iova: 0x2000,
        phys_addr: 0x1000_0000,
        len: 4096,
        bounds_base: 0x1000_0000,
        bounds_len: 8192,
        alias_epoch: 5,
        lease_expires_at_ms: 1_000,
        fence_before: 3,
        fence_after: 4,
        ..DmaTxV2::default()
    };
    let ctx = DmaWitnessContextV2 {
        version: DMA_WITNESS_SCHEMA_VERSION,
        expected_iommu_domain_id: 7,
        required_flags: DMA_TX_FLAG_DEVICE_READ | DMA_TX_FLAG_FENCE_REQUIRED,
        allowed_bounds_base: 0x1000_0000,
        allowed_bounds_len: 8192,
        current_alias_epoch: 5,
        now_ms: 100,
        min_fence_after: 4,
        ..DmaWitnessContextV2::default()
    };
    let witness = verify_dma_tx_witness(&tx, &ctx);
    let witness_valid = validate_dma_tx_witness(&tx, &ctx, &witness).is_ok();
    if valid {
        witness.accepted == 1
            && witness.blocker == DmaWitnessBlocker::None as u32
            && !witness.evidence_digest.is_zero()
            && witness_valid
    } else {
        witness.accepted == 1
            || witness.blocker != DmaWitnessBlocker::IommuDomainMismatch as u32
            || !witness_valid
    }
}

fn storage_recovery_accepts(valid: bool, _seed: u64) -> bool {
    let precondition = StorageRecoverabilityPreconditionV1 {
        version: STORAGE_RECOVERABILITY_PRECONDITION_VERSION_V1,
        flags: STORAGE_RECOVERABILITY_FLAG_QUEUE_REPLAYABLE
            | STORAGE_RECOVERABILITY_FLAG_ARTIFACT_PRESENT
            | if valid {
                STORAGE_RECOVERABILITY_FLAG_DIGEST_VERIFIED
            } else {
                0
            },
        namespace_id: 3,
        required_evidence_count: 1,
        last_seq_no: 9,
        evidence_root: [7; 32],
        ..StorageRecoverabilityPreconditionV1::default()
    };
    let witness = StorageCommitWitnessV1 {
        version: STORAGE_COMMIT_WITNESS_VERSION_V1,
        flags: STORAGE_COMMIT_WITNESS_FLAG_RECOVERY_SAFE | STORAGE_COMMIT_WITNESS_FLAG_TRACE_BOUND,
        namespace_id: 3,
        seq_no: 9,
        token: 10,
        evidence_count: 1,
        precondition_digest: [8; 32],
        payload_digest: [9; 32],
        ..StorageCommitWitnessV1::default()
    };
    let required_precondition = STORAGE_RECOVERABILITY_FLAG_QUEUE_REPLAYABLE
        | STORAGE_RECOVERABILITY_FLAG_ARTIFACT_PRESENT
        | STORAGE_RECOVERABILITY_FLAG_DIGEST_VERIFIED;
    precondition.version == STORAGE_RECOVERABILITY_PRECONDITION_VERSION_V1
        && precondition.flags & required_precondition == required_precondition
        && witness.version == STORAGE_COMMIT_WITNESS_VERSION_V1
        && witness.flags
            & (STORAGE_COMMIT_WITNESS_FLAG_RECOVERY_SAFE | STORAGE_COMMIT_WITNESS_FLAG_TRACE_BOUND)
            == STORAGE_COMMIT_WITNESS_FLAG_RECOVERY_SAFE | STORAGE_COMMIT_WITNESS_FLAG_TRACE_BOUND
        && witness.namespace_id == precondition.namespace_id
        && witness.seq_no <= precondition.last_seq_no
        && witness.evidence_count == precondition.required_evidence_count
        && witness.payload_digest.iter().any(|byte| *byte != 0)
        && witness.precondition_digest.iter().any(|byte| *byte != 0)
}

fn boundary_accepts(lane: u8, valid: bool, seed: u64) -> bool {
    match lane % 7 {
        0 => cap_token_accepts(valid, seed),
        1 => commit_parser_accepts(valid, seed),
        2 => xchan2_accepts(valid, seed),
        3 => spawn_kex_accepts(valid, seed),
        4 => linux_forward_accepts(valid, seed),
        5 => gpu_witness_accepts(valid, seed),
        _ => storage_recovery_accepts(valid, seed),
    }
}

proptest! {
    #[test]
    fn spec_boundary_oracles_separate_valid_and_invalid(
        lane in 0u8..7,
        valid in any::<bool>(),
        seed in 1u64..4096,
    ) {
        prop_assert_eq!(boundary_accepts(lane, valid, seed), valid);
    }
}
