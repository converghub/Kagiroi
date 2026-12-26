//! Independent re-read of durable payloads through the existing Contract VM.
//! A passing audit does not establish runtime origin or grant acceptance.
use crate::rooted_io::RootedDir;
use anyhow::{Context, Result, ensure};
use kagiroi_proof::{EvidenceEvent, EvidenceEventInput, EvidenceGraph, EvidenceVerdict};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;

fn canonical_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
pub fn audit_presentable_surface_window(root: &Path, capture: &Value) -> Result<Value> {
    ensure!(
        capture["acceptance_eligible"] == false
            && capture["release_proof"] == false
            && capture["direct_merge"] == false,
        "SURFACE_CAPTURE_AUDIT_DIAGNOSTIC_DATA_REQUIRED"
    );
    let identity = capture["binding"]["export_identity_digest"]
        .as_str()
        .context("SURFACE_CAPTURE_AUDIT_EXPORT_ID_MISSING")?;
    ensure!(
        canonical_hex(identity),
        "SURFACE_CAPTURE_AUDIT_EXPORT_ID_INVALID"
    );
    let hashes = capture["raw_chunk_sha256"]
        .as_array()
        .context("SURFACE_CAPTURE_AUDIT_HASHES_MISSING")?;
    let chunks = capture["chunks"]
        .as_array()
        .context("SURFACE_CAPTURE_AUDIT_CHUNKS_MISSING")?;
    ensure!(
        !hashes.is_empty() && hashes.len() <= 1024 && hashes.len() == chunks.len(),
        "SURFACE_CAPTURE_AUDIT_WINDOW_SIZE_INVALID"
    );
    let rooted = RootedDir::open(root)?;
    let mut events = Vec::new();
    let mut frontier = 0;
    let mut all_hash = Sha256::new();
    let mut total = 0u64;
    for (seq, (hash, chunk)) in hashes.iter().zip(chunks).enumerate() {
        let hash = hash
            .as_str()
            .and_then(|v| v.strip_prefix("sha256:"))
            .context("SURFACE_CAPTURE_AUDIT_CHUNK_HASH_INVALID")?;
        ensure!(
            canonical_hex(hash) && chunk["chunk_seq"] == seq as u64,
            "SURFACE_CAPTURE_AUDIT_CHUNK_SEQUENCE_INVALID"
        );
        let len = chunk["payload_len"]
            .as_u64()
            .context("SURFACE_CAPTURE_AUDIT_CHUNK_LENGTH_MISSING")?;
        let file = root
            .join("klog2/initial-export")
            .join(identity)
            .join(format!("chunk-{seq:020}-{hash}.klog"));
        let bytes = rooted.read_bound_parts(
            &file,
            len,
            hash,
            abi::klog2::KLOG2_DEFAULT_CHUNK_SIZE as u64,
        )?;
        let parsed = kagiroi_proof::runtime_chunk::parse_single_runtime_chunk_events(&bytes)
            .map_err(anyhow::Error::msg)?;
        frontier = kagiroi_proof::runtime_chunk::validate_runtime_event_sequence(
            parsed.iter().map(|e| e.timestamp_delta),
            frontier,
        )
        .map_err(anyhow::Error::msg)?;
        for event in parsed {
            ensure!(
                event.chunk_seq == seq as u64
                    && event.producer_id == abi::klog2::ActorId::DisplayOS as u32
                    && event.actor_id == abi::klog2::ActorId::DisplayOS as u32,
                "SURFACE_CAPTURE_AUDIT_PRODUCER_INVALID"
            );
            // Unlike a projection of an event ID to its declared class, retain
            // and validate the actual class from the durable wire header.
            ensure!(
                event.event_class == abi::klog2::event_class_of(event.event_id) as u8,
                "SURFACE_CAPTURE_AUDIT_EVENT_CLASS_INVALID"
            );
            let order = events.len() as u64;
            events.push(
                EvidenceEvent::new(EvidenceEventInput {
                    event_id: event.event_id,
                    actor_id: event.actor_id,
                    entity_id: event.entity_id,
                    correlation_id: event.correlation_id,
                    timestamp_delta: event.timestamp_delta,
                    order_key: (order << 32) | ((event.offset as u64) & 0xffff_ffff),
                    aux: event.aux,
                    event_class: event.event_class,
                    payload: event.payload,
                })
                .with_source_order(
                    event.producer_id,
                    event.chunk_seq,
                    event.offset as u64,
                ),
            );
        }
        all_hash.update(&bytes);
        total = total
            .checked_add(len)
            .context("SURFACE_CAPTURE_AUDIT_BYTES_OVERFLOW")?;
    }
    let payload_digest = format!("sha256:{}", hex::encode(all_hash.finalize()));
    ensure!(
        capture["payload_bytes"] == total
            && capture["payload_digest"] == payload_digest
            && capture["last_producer_event_seq"] == frontier,
        "SURFACE_CAPTURE_AUDIT_PAYLOAD_OR_FRONTIER_MISMATCH"
    );
    let event_count = events.len();
    let report = EvidenceGraph::from_events(events).evaluate_presentable_surface();
    ensure!(
        report.verdict == EvidenceVerdict::Pass
            && report.trace_loss_count == 0
            && report.missing_edges.is_empty(),
        "SURFACE_CAPTURE_CONTRACT_VM_REJECTED: {}",
        report.primary_blocker
    );
    Ok(
        json!({"schema":"kagiroi.surface.contract_vm_audit.v1","contract":report.contract_id,"verdict":report.verdict.as_str(),"event_count":event_count,"trace_loss_count":report.trace_loss_count,"observed_edges":report.observed_edges,"missing_edges":report.missing_edges,"payload_bytes":total,"payload_digest":payload_digest,"acceptance_eligible":false,"release_proof":false,"direct_merge":false}),
    )
}
