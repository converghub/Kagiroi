use abi::guest_codex_auth::{
    GuestCodexAuthFrameBindingsV1, guest_codex_auth_projection_binding_digest_v1,
};
use abi::klog2::{
    ActorId, EventClass, GUEST_COMMAND_OUTPUT_CHUNK_BYTES, GateVerdictCode,
    KLOG2_ARTIFACT_STREAM_RING_MAGIC, KLOG2_ARTIFACT_STREAM_RING_VERSION_V1,
    KLOG2_CHUNK_FLAG_EVENT_HEADER_V2, KLOG2_EVENT_HEADER_VERSION_V2, KLOG2_MAGIC,
    KLOG2_SCHEMA_ID_V1, KLOG2_VERSION, KlogChunkKind, KlogEventId,
    KlogGuestCodexAuthProjectionLifecycleV1, KlogGuestCodexTaskLifecycleV1,
    KlogGuestCommandAgentWorkspaceProvenanceV1, KlogGuestCommandCompletedV1,
    KlogGuestCommandInvalidatedV1, KlogGuestCommandLinuxCompatProvenanceV1,
    KlogGuestCommandOutputChunkV1, KlogGuestCommandPlannedV1, KlogGuestCommandSpawnedV1,
    ReasonCode, event_class_of, event_id_from_schema_event, event_name, reason_name,
    schema_id_from_schema_event,
};
use abi::proof::{Digest256, TraceId128};
use anyhow::{Context, Result, bail, ensure};
use clap::ValueEnum;
use kagiroi_proof::{EvidenceEvent, EvidenceEventInput, EvidenceGraph, ObservedEdge};
use libos_common::xchan2::XChan2LaneId;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self};
use std::path::{Path, PathBuf};

pub(crate) mod gpu_probe;

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum Klog2RenderFormat {
    Text,
    Markdown,
    Json,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Klog2AuditGate {
    #[value(name = "wayland.presentable_surface.v1", alias = "presentable_surface")]
    PresentableSurface,
}

impl Klog2AuditGate {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::PresentableSurface => "wayland.presentable_surface.v1",
        }
    }

    fn from_gate_str(value: &str) -> Option<Self> {
        match value {
            "wayland.presentable_surface.v1" | "presentable_surface" => {
                Some(Self::PresentableSurface)
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ParsedTrace {
    pub(crate) input_files: Vec<String>,
    chunks: Vec<ParsedChunk>,
    pub(crate) events: Vec<ParsedEvent>,
    pub(crate) errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
struct ParsedChunk {
    file: String,
    offset: usize,
    producer_id: u32,
    producer_kind: u16,
    chunk_seq: u64,
    /// Chunk header `base_counter`; V2 events add `monotonic_counter_delta`
    /// to it only when the producer had a clock provider.
    base_counter: u64,
    committed_offset: u32,
    event_count: u32,
    dropped_count: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct ParsedEvent {
    pub(crate) file: String,
    pub(crate) offset: usize,
    pub(crate) producer_id: u32,
    pub(crate) chunk_seq: u64,
    pub(crate) event_id: u32,
    event_name: &'static str,
    pub(crate) actor_id: u32,
    actor_name: &'static str,
    entity_id: u32,
    header_version: u16,
    correlation_id: u64,
    correlation_id_hi: u64,
    correlation_id_lo: u64,
    timestamp_delta: u64,
    monotonic_counter_delta: u64,
    pub(crate) event_class: String,
    aux: u64,
    pub(crate) payload_len: u16,
    pub(crate) payload_version: u8,
    pub(crate) payload: Vec<u8>,
}

/// Decode the counters from a v2 frame after DisplayOS actually popped it.
pub(crate) fn service_trial_telemetry(event: &ParsedEvent) -> Result<(u64, u32, u32)> {
    ensure!(
        event.event_id == KlogEventId::SelfHostServiceTelemetry as u32
            && event.actor_id == ActorId::DisplayOS as u32
            && event.producer_id == event.actor_id
            && event.entity_id == libos_common::spawn_policy::DIAGNOSTICSOS_PID
            && event.header_version == KLOG2_EVENT_HEADER_VERSION_V2
            && event.event_class == "diagnostic"
            && event.payload_version == 1
            && event.payload.len() == 24
            && event.payload_len == 24,
        "SERVICE_TRIAL_EVENT_INVALID"
    );
    service_frame_counters(event.aux, &event.payload)
}

pub(crate) fn service_frame_counters(aux: u64, payload: &[u8]) -> Result<(u64, u32, u32)> {
    ensure!(payload.len() == 24, "SERVICE_TRIAL_FRAME_SIZE");
    let seq = u64::from_le_bytes(payload[..8].try_into()?);
    let [active, returned, truncated, version]: [u32; 4] =
        <[[u8; 4]; 4]>::try_from(payload[8..].as_chunks::<4>().0)?.map(u32::from_le_bytes);
    ensure!(
        seq != 0
            && aux == seq
            && version == 1
            && returned != 0
            && returned.checked_add(truncated) == Some(active),
        "SERVICE_TRIAL_FRAME_INVALID"
    );
    Ok((seq, active, returned))
}

/// (Full PID, spawn trace, spawn request), stream offset, and meaningful bytes.
pub(crate) fn self_host_service_fragment(
    event: &ParsedEvent,
) -> Result<((u32, u64, u64), usize, &[u8])> {
    ensure!(
        event.event_id == KlogEventId::SelfHostServiceOutput as u32
            && event.producer_id == ActorId::DisplayOS as u32
            && event.actor_id == event.producer_id
            && event.header_version == KLOG2_EVENT_HEADER_VERSION_V2
            && event.event_class == "diagnostic"
            && event.payload_version == 1
            && event.entity_id != 0
            && event.correlation_id_hi == 0
            && event.correlation_id_lo != 0
            && event.aux != 0
            && event.payload.len() == 8 + abi::klog2::SELF_HOST_SERVICE_FRAGMENT_BYTES
            && usize::from(event.payload_len) == event.payload.len(),
        "SELF_HOST_OUTPUT_ENVELOPE_INVALID"
    );
    let offset = u32::from_le_bytes(event.payload[..4].try_into()?) as usize;
    let len = u32::from_le_bytes(event.payload[4..8].try_into()?) as usize;
    ensure!(
        (1..=abi::klog2::SELF_HOST_SERVICE_FRAGMENT_BYTES).contains(&len)
            && event.payload[8 + len..].iter().all(|b| *b == 0),
        "SELF_HOST_OUTPUT_LENGTH_INVALID"
    );
    Ok((
        (event.entity_id, event.correlation_id_lo, event.aux),
        offset,
        &event.payload[8..8 + len],
    ))
}

pub(crate) fn hello_world_observation_from_event(
    event: &ParsedEvent,
) -> Result<abi::klog2::KlogHelloWorldProcessObservedV1> {
    let value = libos_common::trace::klog2::decode_hello_world_observation_v1(&event.payload)
        .context("INITIAL_EXPORT_HELLO_PAYLOAD_INVALID")?;
    if event.event_id != KlogEventId::HelloWorldProcessObserved as u32
        || event.producer_id != ActorId::DisplayOS as u32
        || event.actor_id != ActorId::DisplayOS as u32
        || event.header_version != KLOG2_EVENT_HEADER_VERSION_V2
        || event.event_class != "diagnostic"
        || event.payload_version != 1
        || event.entity_id != value.pid
        || event.correlation_id_hi != 0
        || event.correlation_id_lo != value.spawn_trace_id
        || event.aux != value.spawn_req_seq
    {
        bail!("INITIAL_EXPORT_HELLO_EVENT_BINDING_INVALID");
    }
    Ok(value)
}

pub(crate) fn endpoint_mmio_observation_from_event(
    event: &ParsedEvent,
) -> Result<abi::endpoint_mmio::ProcessObservationV1> {
    let value =
        libos_common::trace::klog2::decode_endpoint_mmio_process_observation_v1(&event.payload)
            .context("ENDPOINT_MMIO_OBSERVATION_PAYLOAD_INVALID")?;
    if event.event_id != KlogEventId::EndpointMmioCpuReadObserved as u32
        || event.producer_id != ActorId::DisplayOS as u32
        || event.actor_id != ActorId::DisplayOS as u32
        || event.header_version != KLOG2_EVENT_HEADER_VERSION_V2
        || event.event_class != "diagnostic"
        || event.payload_version != 1
        || event.entity_id != value.read.pid
        || event.correlation_id_hi != 0
        || event.correlation_id_lo != value.spawn_trace_id
        || event.aux != value.spawn_req_seq
    {
        bail!("ENDPOINT_MMIO_OBSERVATION_EVENT_BINDING_INVALID");
    }
    Ok(value)
}

pub(crate) fn endpoint_mmio_unproject_from_event(
    event: &ParsedEvent,
) -> Result<abi::endpoint_mmio::UnprojectProcessObservationV1> {
    let value =
        libos_common::trace::klog2::decode_endpoint_mmio_unproject_observation_v1(&event.payload)
            .context("ENDPOINT_MMIO_UNPROJECT_PAYLOAD_INVALID")?;
    if event.event_id != KlogEventId::EndpointMmioUnprojectObserved as u32
        || event.producer_id != ActorId::DisplayOS as u32
        || event.actor_id != ActorId::DisplayOS as u32
        || event.header_version != KLOG2_EVENT_HEADER_VERSION_V2
        || event.event_class != "diagnostic"
        || event.payload_version != 1
        || event.entity_id != value.process.read.pid
        || event.correlation_id_hi != 0
        || event.correlation_id_lo != value.process.spawn_trace_id
        || event.aux != value.process.spawn_req_seq
    {
        bail!("ENDPOINT_MMIO_UNPROJECT_EVENT_BINDING_INVALID");
    }
    Ok(value)
}

pub(crate) fn hello_world_invalidation_from_event(event: &ParsedEvent) -> Result<Value> {
    if event.event_id != KlogEventId::HelloWorldProcessInvalidated as u32
        || event.producer_id != ActorId::DisplayOS as u32
        || event.actor_id != ActorId::DisplayOS as u32
        || event.header_version != KLOG2_EVENT_HEADER_VERSION_V2
        || event.event_class != "diagnostic"
        || event.payload_version != 1
        || event.payload.len() != 24
        || event.correlation_id_hi != 0
        || !abi::spawn::spawn_trace_requires_stdout_sink_binding(event.correlation_id_lo)
    {
        bail!("INITIAL_EXPORT_HELLO_INVALIDATION_EVENT_INVALID");
    }
    let seq = u64::from_le_bytes(event.payload[..8].try_into()?);
    let effect = u32::from_le_bytes(event.payload[8..12].try_into()?);
    let status = u32::from_le_bytes(event.payload[12..16].try_into()?);
    let pid = u32::from_le_bytes(event.payload[16..20].try_into()?);
    let reason = u32::from_le_bytes(event.payload[20..24].try_into()?);
    if effect != 1 || seq != event.aux || pid != event.entity_id {
        bail!("INITIAL_EXPORT_HELLO_INVALIDATION_BINDING_INVALID");
    }
    Ok(
        serde_json::json!({"spawn_trace_id": event.correlation_id_lo, "spawn_req_seq": seq,
        "pid": pid, "spawn_status": status, "spawn_reason": reason, "invalidated": true}),
    )
}

/// Decodes one exact guest-observed Codex lifecycle record. Presence with a
/// legacy header, diagnostic class, wrong fixed size, or non-zero reserved
/// field is an error rather than an unknown event.
pub(crate) fn guest_codex_task_lifecycle_record_from_event(
    event: &ParsedEvent,
) -> Result<Option<KlogGuestCodexTaskLifecycleV1>> {
    if event.event_id != KlogEventId::GuestCodexTaskLifecycle as u32 {
        return Ok(None);
    }
    if event.producer_id != ActorId::DisplayOS as u32
        || event.actor_id != ActorId::DisplayOS as u32
        || event.header_version != KLOG2_EVENT_HEADER_VERSION_V2
        || event.event_class != "proof"
        || event.payload_version != 1
        || event.payload_len as usize != 256
        || event.payload.len() != 256
        || read_u32(&event.payload, 252) != 0
    {
        bail!("GUEST_CODEX_TASK_LIFECYCLE_EVENT_SHAPE_INVALID");
    }
    Ok(Some(KlogGuestCodexTaskLifecycleV1 {
        run_id: TraceId128::from_bytes(copy_16(&event.payload[0..16])),
        source_generation: Digest256::from_bytes(copy_32(&event.payload[16..48])),
        challenge_digest: Digest256::from_bytes(copy_32(&event.payload[48..80])),
        command_seq: read_u64(&event.payload, 80),
        task_id: TraceId128::from_bytes(copy_16(&event.payload[88..104])),
        request_nonce: TraceId128::from_bytes(copy_16(&event.payload[104..120])),
        command_digest: Digest256::from_bytes(copy_32(&event.payload[120..152])),
        response_digest: Digest256::from_bytes(copy_32(&event.payload[152..184])),
        previous_transition_receipt: Digest256::from_bytes(copy_32(&event.payload[184..216])),
        receipt_digest: Digest256::from_bytes(copy_32(&event.payload[216..248])),
        transition: read_u16(&event.payload, 248),
        flags: read_u16(&event.payload, 250),
        reserved: 0,
    }))
}

fn guest_codex_auth_projection_record_from_event(
    event: &ParsedEvent,
) -> Result<Option<KlogGuestCodexAuthProjectionLifecycleV1>> {
    if event.event_id != KlogEventId::GuestCodexAuthProjectionLifecycle as u32 {
        return Ok(None);
    }
    if event.producer_id != ActorId::DisplayOS as u32
        || event.actor_id != ActorId::DisplayOS as u32
        || event.header_version != KLOG2_EVENT_HEADER_VERSION_V2
        || event.event_class != "proof"
        || event.payload_version != 1
        || event.payload_len as usize != 272
        || event.payload.len() != 272
        || read_u32(&event.payload, 4) != 0
    {
        bail!("GUEST_CODEX_AUTH_PROJECTION_EVENT_SHAPE_INVALID");
    }
    let phase = read_u16(&event.payload, 0);
    let reason = read_u16(&event.payload, 2);
    let phase_reason_valid = match phase {
        1..=3 => reason == 0,
        4 => (1..=22).contains(&reason),
        _ => false,
    };
    let transition_sequence = read_u64(&event.payload, 8);
    if !phase_reason_valid || transition_sequence == 0 {
        bail!("GUEST_CODEX_AUTH_PROJECTION_PHASE_REASON_INVALID");
    }
    let bindings = GuestCodexAuthFrameBindingsV1 {
        run_id: copy_16(&event.payload[16..32]),
        source_generation: copy_32(&event.payload[32..64]),
        challenge: copy_32(&event.payload[64..96]),
        task_id: copy_16(&event.payload[96..112]),
        turn_one_nonce: copy_16(&event.payload[112..128]),
        qemu_start_digest: copy_32(&event.payload[128..160]),
        endpoint_digest: copy_32(&event.payload[160..192]),
        projection_id: copy_16(&event.payload[192..208]),
        auth_metadata_digest: copy_32(&event.payload[208..240]),
    };
    let canonical_binding_digest = copy_32(&event.payload[240..272]);
    if !bindings.is_valid()
        || canonical_binding_digest != guest_codex_auth_projection_binding_digest_v1(&bindings)
    {
        bail!("GUEST_CODEX_AUTH_PROJECTION_BINDING_INVALID");
    }
    Ok(Some(KlogGuestCodexAuthProjectionLifecycleV1 {
        phase,
        reason,
        reserved: 0,
        transition_sequence,
        run_id: TraceId128::from_bytes(bindings.run_id),
        source_generation: Digest256::from_bytes(bindings.source_generation),
        challenge_digest: Digest256::from_bytes(bindings.challenge),
        task_id: TraceId128::from_bytes(bindings.task_id),
        turn_one_nonce: TraceId128::from_bytes(bindings.turn_one_nonce),
        qemu_start_digest: Digest256::from_bytes(bindings.qemu_start_digest),
        endpoint_digest: Digest256::from_bytes(bindings.endpoint_digest),
        projection_id: TraceId128::from_bytes(bindings.projection_id),
        auth_metadata_digest: Digest256::from_bytes(bindings.auth_metadata_digest),
        canonical_binding_digest: Digest256::from_bytes(canonical_binding_digest),
    }))
}

#[derive(Debug, Clone, Serialize)]
struct RenderedEvent<'a> {
    event: &'a ParsedEvent,
    decoded: serde_json::Value,
}

#[derive(Debug, Clone, Serialize)]
struct ExplainReport {
    schema: &'static str,
    verdict: String,
    primary_blocker: String,
    trace_loss_count: usize,
    event_count: usize,
    causal_chain: Vec<CausalEvent>,
    not_suspected: Vec<&'static str>,
    minimal_files_to_inspect: Vec<&'static str>,
    next_probe: NextProbe,
}

#[derive(Debug, Clone, Serialize)]
struct Klog2GateAuditReport {
    schema: &'static str,
    gate: &'static str,
    verdict: String,
    primary_blocker: String,
    blockers: Vec<String>,
    trace_loss_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    full_trace_loss_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    segment_source: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    segment_start_event: Option<&'static str>,
    event_count: usize,
    observed_edges: Vec<&'static str>,
    observed_edge_provenance: Vec<Klog2ObservedEdgeReport>,
    missing_edges: Vec<&'static str>,
    parse_errors: Vec<String>,
    input_files: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
struct Klog2ObservedEdgeReport {
    name: &'static str,
    provenance: &'static str,
}

#[derive(Debug, Clone, Serialize)]
struct CausalEvent {
    event: &'static str,
    t: u64,
    actor: &'static str,
    entity: String,
    correlation_id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    missing: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    blocker: Option<&'static str>,
}

#[derive(Debug, Clone, Serialize)]
struct NextProbe {
    enable_events: Vec<&'static str>,
    run: String,
}

pub fn write_registry_markdown(out: &Path) -> Result<()> {
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut text = String::new();
    text.push_str("---\n");
    text.push_str("doc_id: REF-KLOG2-EVENT-REGISTRY\n");
    text.push_str("type: reference\nstatus: active\n");
    text.push_str("owner:\n  - diagnostics\n  - displayos\n  - xtask\n");
    text.push_str("version: klog2-v1\nsource_of_truth: docs\n");
    text.push_str("applies_to:\n");
    text.push_str("  - abi/src/klog2.rs\n");
    text.push_str("  - libraryOS/common/src/trace/klog2.rs\n");
    text.push_str("  - xtask/src/cmd/klog2.rs\n");
    text.push_str("related_tests:\n");
    text.push_str("  - abi/src/klog2.rs\n");
    text.push_str("  - libraryOS/common/src/trace/klog2.rs\n");
    text.push_str("  - xtask/src/cmd/klog2.rs\n");
    text.push_str("supersedes: []\n");
    text.push_str(
        "validated_at:\n  commit: pending-klog2-closeout\n  ci_job: local-focused-klog2\n",
    );
    text.push_str("replaced_by: null\ngenerated_from: abi/src/klog2.rs\n---\n\n");
    text.push_str("# KLog2 Event Registry\n");
    text.push_str("最終更新: 2026-05-06 (JST)\n\n");
    text.push_str("KLog2 v1 event IDs are compile-time constants. Runtime writers must not perform string lookup, dynamic schema lookup, formatting, allocation, JSON serialization, compression, checksum, syscall, serial write, or global-lock acquisition on the emit hot path.\n\n");
    text.push_str("| Event | ID | Class | Overflow policy | Primary owner |\n");
    text.push_str("|---|---:|---|---|---|\n");
    for (event_id, owner) in registry_events() {
        let class = class_name(event_class_of(event_id));
        let policy = policy_name(abi::klog2::overflow_policy_of(event_id));
        text.push_str(&format!(
            "| `{}` | `0x{event_id:08x}` | `{class}` | `{policy}` | `{owner}` |\n",
            event_name(event_id)
        ));
    }
    text.push_str("\n## Fail-closed notes\n\n");
    text.push_str("- `Proof` and `Emergency` events use `LosslessOrInvalidate`; if the ring cannot store them, the writer records `TraceLoss` when space remains and increments proof drop counters.\n");
    text.push_str("- `Diagnostic` events may be dropped with counters.\n");
    text.push_str(
        "- `Perf` events are sampling candidates and may be dropped without invalidating gates.\n",
    );
    text.push_str("- Kernel-owned events are primitive protection/isolation/resource facts only. Wayland, DBus, GTK, RemoteOps protocol, and WindowReady semantics remain libOS/service authority.\n");
    text.push_str("- `WindowReady` and `B7_*` reason codes are deprecated compatibility-only records for old traces. Strict `wayland.presentable_surface.v1` acceptance uses `PresentableSurfaceReady` and canonical `PRESENTABLE_SURFACE_*` reason codes, including `PRESENTABLE_SURFACE_INVALID_TRACE_INCOMPLETE`, `PRESENTABLE_SURFACE_DERIVED_STATE_AHEAD_OF_EVENT_LOG`, and `PRESENTABLE_SURFACE_LEGACY_BOOTSTRAP_FALLBACK_USED`.\n");
    fs::write(out, text)
        .with_context(|| format!("registry markdown を書けません: {}", out.display()))?;
    Ok(())
}

pub fn render(
    input: &Path,
    format: Klog2RenderFormat,
    gate: Option<&str>,
    entity: Option<&str>,
) -> Result<()> {
    let trace = parse_trace(input)?;
    let events = filter_render_events(&trace.events, gate, entity);
    match format {
        Klog2RenderFormat::Text => {
            for event in events {
                println!("{}", render_text_line(event));
            }
        }
        Klog2RenderFormat::Markdown => {
            println!("| t(raw) | actor | entity | event | corr | aux | decoded |");
            println!("|---:|---|---:|---|---:|---:|---|");
            for event in events {
                let decoded = decode_event(event);
                println!(
                    "| {} | `{}` | {} | `{}` | {} | {} | `{}` |",
                    event.timestamp_delta,
                    event.actor_name,
                    event.entity_id,
                    event.event_name,
                    event.correlation_id,
                    event.aux,
                    decoded
                );
            }
        }
        Klog2RenderFormat::Json => {
            let rendered = events
                .into_iter()
                .map(|event| RenderedEvent {
                    event,
                    decoded: decode_event_value(event),
                })
                .collect::<Vec<_>>();
            println!("{}", serde_json::to_string_pretty(&rendered)?);
        }
    }
    Ok(())
}

pub fn query(input: &Path, where_expr: &str, json: bool) -> Result<()> {
    let trace = parse_trace(input)?;
    let predicates = parse_predicates(where_expr)?;
    let matches = trace
        .events
        .iter()
        .filter(|event| predicates.iter().all(|predicate| predicate.matches(event)))
        .collect::<Vec<_>>();

    if json {
        println!("{}", serde_json::to_string_pretty(&matches)?);
    } else {
        for event in matches {
            println!("{}", render_text_line(event));
        }
    }
    Ok(())
}

pub fn is_klog2_input(input: &Path) -> bool {
    if input.is_file() {
        return input.extension().and_then(|ext| ext.to_str()) == Some("klog");
    }
    if input.is_dir() {
        return fs::read_dir(input)
            .ok()
            .into_iter()
            .flatten()
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .any(|path| path.extension().and_then(|ext| ext.to_str()) == Some("klog"));
    }
    false
}

pub fn audit(
    input: &Path,
    gate: Klog2AuditGate,
    out: Option<&Path>,
    json: bool,
    strict: bool,
) -> Result<()> {
    let report = audit_gate_report(input, gate)?;
    let pretty = serde_json::to_string_pretty(&report)?;
    if let Some(path) = out {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, &pretty)
            .with_context(|| format!("KLog2 audit JSON を書けません: {}", path.display()))?;
    }
    if json {
        println!("{pretty}");
    } else {
        println!("input: {}", input.display());
        println!("gate: {}", report.gate);
        println!("verdict: {}", report.verdict);
        if report.verdict != "pass" {
            println!("blocker: {}", report.primary_blocker);
            if !report.missing_edges.is_empty() {
                println!("missing_edges: {}", report.missing_edges.join(","));
            }
        }
        if let Some(path) = out {
            println!("report: {}", path.display());
        }
    }
    if strict && report.verdict != "pass" {
        bail!(
            "KLog2 audit strict gate failed: gate={} blocker={}",
            report.gate,
            report.primary_blocker
        );
    }
    Ok(())
}

pub fn audit_gate_value(input: &Path, gate: Klog2AuditGate) -> Result<serde_json::Value> {
    let report = audit_gate_report(input, gate)?;
    serde_json::to_value(report).context("KLog2 audit report の JSON 化に失敗")
}

/// One chunk header as recorded, for the observation timeline.
pub(crate) struct KlogObservationChunkV1 {
    pub(crate) file: String,
    pub(crate) offset: usize,
    pub(crate) producer_id: u32,
    pub(crate) producer_kind: u16,
    pub(crate) chunk_seq: u64,
    pub(crate) base_counter: u64,
    pub(crate) committed_offset: u32,
    /// Ring-cumulative drop counter written into this chunk header.
    pub(crate) dropped_count: u32,
}

/// One event as recorded, for the observation timeline (`xtask observe`).
/// `event_seq` is the producer-local order key (the V1 `timestamp_delta`
/// field or the V2 `event_seq` field); it is never a time. The clock fields
/// are passed through unchanged and no time is inferred here.
pub(crate) struct KlogObservationEventV1 {
    pub(crate) file: String,
    pub(crate) offset: usize,
    pub(crate) chunk_seq: u64,
    /// Index into `KlogObservationTraceV1::chunks` of the chunk holding it.
    pub(crate) chunk_index: Option<usize>,
    pub(crate) header_version: u16,
    pub(crate) event_seq: u64,
    pub(crate) monotonic_counter_delta: u64,
    pub(crate) event_id: u32,
    pub(crate) event_name: &'static str,
    pub(crate) actor_name: &'static str,
    pub(crate) entity_id: u32,
    pub(crate) correlation_id_hi: u64,
    pub(crate) correlation_id_lo: u64,
    pub(crate) event_class: String,
    pub(crate) aux: u64,
    pub(crate) payload_version: u8,
    pub(crate) payload: Vec<u8>,
    pub(crate) decoded: Value,
}

/// Read-only projection of one KLog2 input for the observation timeline.
/// It reuses `parse_trace`, the event decoder and the ArtifactStream report
/// of this module; the report keeps its own meaning and authority fields.
pub(crate) struct KlogObservationTraceV1 {
    pub(crate) input_files: Vec<String>,
    pub(crate) chunks: Vec<KlogObservationChunkV1>,
    pub(crate) events: Vec<KlogObservationEventV1>,
    pub(crate) errors: Vec<String>,
    pub(crate) artifact_stream_report: Value,
}

pub(crate) fn observation_trace(input: &Path) -> Result<KlogObservationTraceV1> {
    let trace = parse_trace(input)?;
    let artifact_stream_report = build_artifact_stream_report(&trace);
    let chunks = trace
        .chunks
        .iter()
        .map(|chunk| KlogObservationChunkV1 {
            file: chunk.file.clone(),
            offset: chunk.offset,
            producer_id: chunk.producer_id,
            producer_kind: chunk.producer_kind,
            chunk_seq: chunk.chunk_seq,
            base_counter: chunk.base_counter,
            committed_offset: chunk.committed_offset,
            dropped_count: chunk.dropped_count,
        })
        .collect::<Vec<_>>();
    let events = trace
        .events
        .iter()
        .map(|event| KlogObservationEventV1 {
            file: event.file.clone(),
            offset: event.offset,
            chunk_seq: event.chunk_seq,
            chunk_index: chunks.iter().position(|chunk| {
                chunk.file == event.file
                    && chunk.producer_id == event.producer_id
                    && chunk.chunk_seq == event.chunk_seq
                    && chunk.offset < event.offset
                    && event.offset < chunk.offset + chunk.committed_offset as usize
            }),
            header_version: event.header_version,
            event_seq: producer_event_seq(event),
            monotonic_counter_delta: event.monotonic_counter_delta,
            event_id: event.event_id,
            event_name: event.event_name,
            actor_name: event.actor_name,
            entity_id: event.entity_id,
            correlation_id_hi: event.correlation_id_hi,
            correlation_id_lo: event.correlation_id_lo,
            event_class: event.event_class.clone(),
            aux: event.aux,
            payload_version: event.payload_version,
            payload: event.payload.clone(),
            decoded: decode_event_value(event),
        })
        .collect();
    Ok(KlogObservationTraceV1 {
        input_files: trace.input_files,
        chunks,
        events,
        errors: trace.errors,
        artifact_stream_report,
    })
}

fn producer_event_seq(event: &ParsedEvent) -> u64 {
    // KlogEventHeaderV1/V2 offset +8 is producer-local event_seq. The legacy
    // parser field name predates that contract; monotonic_counter_delta is a
    // diagnostic clock and is deliberately not used for causal ordering here.
    event.timestamp_delta
}

pub fn explain(
    input: &Path,
    gate: Option<&str>,
    budget: usize,
    json_out: Option<&Path>,
) -> Result<()> {
    let trace = parse_trace(input)?;
    let report = build_explain_report(&trace, gate, budget);
    let text = serde_json::to_string_pretty(&report)?;
    if let Some(path) = json_out {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, &text)
            .with_context(|| format!("ai-summary を書けません: {}", path.display()))?;
    } else {
        println!("{text}");
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum ArtifactCollectSemanticDomain {
    #[value(name = "presentable_surface")]
    PresentableSurface,
    GuestCommand,
    NetworkOs,
}

pub(crate) fn parse_trace(input: &Path) -> Result<ParsedTrace> {
    let files = collect_trace_files(input)?;
    if files.is_empty() {
        bail!("KLog2 input が見つかりません: {}", input.display());
    }
    let mut trace = ParsedTrace {
        input_files: files.iter().map(|p| p.display().to_string()).collect(),
        chunks: Vec::new(),
        events: Vec::new(),
        errors: Vec::new(),
    };
    for file in files {
        let bytes = fs::read(&file)
            .with_context(|| format!("KLog2 file を読めません: {}", file.display()))?;
        parse_file_chunks(&file, &bytes, &mut trace);
    }
    Ok(trace)
}

/// Runtime control may inspect only one already-durable initial-export chunk.
/// This does not issue a Contract VM verdict or grant acceptance authority.
pub(crate) fn parse_single_runtime_chunk_events(bytes: &[u8]) -> Result<Vec<ParsedEvent>> {
    let events = kagiroi_proof::runtime_chunk::parse_single_runtime_chunk_events(bytes)
        .map_err(|error| anyhow::anyhow!(error))?;
    Ok(events
        .into_iter()
        .map(|event| ParsedEvent {
            file: "initial-export-runtime-chunk".into(),
            offset: event.offset,
            producer_id: event.producer_id,
            chunk_seq: event.chunk_seq,
            event_id: event.event_id,
            event_name: event_name(event.event_id),
            actor_id: event.actor_id,
            actor_name: actor_name(event.actor_id),
            entity_id: event.entity_id,
            header_version: event.header_version,
            correlation_id: event.correlation_id,
            correlation_id_hi: event.correlation_id_hi,
            correlation_id_lo: event.correlation_id_lo,
            timestamp_delta: event.timestamp_delta,
            monotonic_counter_delta: event.monotonic_counter_delta,
            event_class: event_class_name(event.event_class).into(),
            aux: event.aux,
            payload_len: event.payload_len,
            payload_version: event.payload_version,
            payload: event.payload,
        })
        .collect())
}

pub(crate) fn validate_runtime_chunk_event_sequence(
    events: &[ParsedEvent],
    last_event_seq: u64,
) -> Result<u64> {
    kagiroi_proof::runtime_chunk::validate_runtime_event_sequence(
        events.iter().map(producer_event_seq),
        last_event_seq,
    )
    .map_err(|error| anyhow::anyhow!(error))
}

fn collect_trace_files(input: &Path) -> Result<Vec<PathBuf>> {
    if input.is_file() {
        return Ok(vec![input.to_path_buf()]);
    }
    if !input.exists() {
        bail!("KLog2 input が存在しません: {}", input.display());
    }
    let mut files = fs::read_dir(input)?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("klog")
        })
        .collect::<Vec<_>>();
    files.sort();
    Ok(files)
}

fn parse_file_chunks(path: &Path, bytes: &[u8], trace: &mut ParsedTrace) {
    let mut cursor = 0usize;
    while cursor + 64 <= bytes.len() {
        if &bytes[cursor..cursor + 4] != KLOG2_MAGIC.as_slice() {
            trace
                .errors
                .push(format!("{}:{} invalid magic", path.display(), cursor));
            break;
        }
        let version = read_u16(bytes, cursor + 4);
        let chunk_kind = read_u16(bytes, cursor + 6);
        let chunk_seq = read_u64(bytes, cursor + 8);
        let producer_id = read_u32(bytes, cursor + 16);
        let producer_kind = read_u16(bytes, cursor + 20);
        let chunk_flags = read_u16(bytes, cursor + 22);
        let base_counter = read_u64(bytes, cursor + 24);
        let committed_offset = read_u32(bytes, cursor + 36);
        let event_count = read_u32(bytes, cursor + 40);
        let dropped_count = read_u32(bytes, cursor + 44);
        if version != KLOG2_VERSION {
            trace.errors.push(format!(
                "{}:{} unsupported version {}",
                path.display(),
                cursor,
                version
            ));
            break;
        }
        if chunk_kind != KlogChunkKind::Event as u16 {
            trace.errors.push(format!(
                "{}:{} unsupported chunk kind {}",
                path.display(),
                cursor,
                chunk_kind
            ));
            break;
        }
        if chunk_flags & !KLOG2_CHUNK_FLAG_EVENT_HEADER_V2 != 0 {
            trace.errors.push(format!(
                "{}:{} unsupported chunk flags 0x{:x}",
                path.display(),
                cursor,
                chunk_flags
            ));
            break;
        }
        let committed = committed_offset as usize;
        if committed < 64 || cursor + committed > bytes.len() {
            trace.errors.push(format!(
                "{}:{} invalid committed_offset {}",
                path.display(),
                cursor,
                committed_offset
            ));
            break;
        }
        trace.chunks.push(ParsedChunk {
            file: path.display().to_string(),
            offset: cursor,
            producer_id,
            producer_kind,
            chunk_seq,
            base_counter,
            committed_offset,
            event_count,
            dropped_count,
        });
        let chunk_start = cursor;
        let chunk_end = cursor + committed;
        let mut off = chunk_start + 64;
        let event_header_v2 = chunk_flags & KLOG2_CHUNK_FLAG_EVENT_HEADER_V2 != 0;
        let header_len = if event_header_v2 { 64 } else { 48 };
        while off + header_len <= chunk_end {
            let schema_event = read_u32(bytes, off);
            let schema_id = schema_id_from_schema_event(schema_event);
            let event_id = event_id_from_schema_event(schema_event);
            let (
                header_version,
                timestamp_delta,
                monotonic_counter_delta,
                actor_id,
                entity_id,
                correlation_id_hi,
                correlation_id_lo,
                payload_len,
                payload_version,
                event_class_raw,
                aux,
            ) = if event_header_v2 {
                let correlation = read_u128_be(bytes, off + 32);
                (
                    KLOG2_EVENT_HEADER_VERSION_V2,
                    read_u64(bytes, off + 8),
                    read_u64(bytes, off + 16),
                    read_u32(bytes, off + 24),
                    read_u32(bytes, off + 28),
                    (correlation >> 64) as u64,
                    correlation as u64,
                    read_u16(bytes, off + 48),
                    bytes[off + 50],
                    bytes[off + 51],
                    read_u64(bytes, off + 56),
                )
            } else {
                let correlation = read_u64(bytes, off + 24);
                (
                    1,
                    read_u64(bytes, off + 8),
                    0,
                    read_u32(bytes, off + 16),
                    read_u32(bytes, off + 20),
                    0,
                    correlation,
                    read_u16(bytes, off + 32),
                    bytes[off + 34],
                    bytes[off + 35],
                    read_u64(bytes, off + 40),
                )
            };
            let correlation_id = correlation_id_lo;
            let total = align_up(header_len + payload_len as usize, 8);
            if schema_id != KLOG2_SCHEMA_ID_V1 {
                trace.errors.push(format!(
                    "{}:{} schema mismatch {}",
                    path.display(),
                    off,
                    schema_id
                ));
                break;
            }
            if off + total > chunk_end {
                trace.errors.push(format!(
                    "{}:{} payload overruns chunk payload_len={}",
                    path.display(),
                    off,
                    payload_len
                ));
                break;
            }
            let payload_start = off + header_len;
            let payload = bytes[payload_start..payload_start + payload_len as usize].to_vec();
            trace.events.push(ParsedEvent {
                file: path.display().to_string(),
                offset: off,
                producer_id,
                chunk_seq,
                event_id,
                event_name: event_name(event_id),
                actor_id,
                actor_name: actor_name(actor_id),
                entity_id,
                header_version,
                correlation_id,
                correlation_id_hi,
                correlation_id_lo,
                timestamp_delta,
                monotonic_counter_delta,
                event_class: event_class_name(event_class_raw).to_string(),
                aux,
                payload_len,
                payload_version,
                payload,
            });
            off += total;
        }
        cursor += committed;
    }
}

fn filter_render_events<'a>(
    events: &'a [ParsedEvent],
    gate: Option<&str>,
    entity: Option<&str>,
) -> Vec<&'a ParsedEvent> {
    events
        .iter()
        .filter(|event| {
            gate.map(|gate| gate_matches(event, gate)).unwrap_or(true)
                && entity
                    .map(|entity| entity_matches(event, entity))
                    .unwrap_or(true)
        })
        .collect()
}

fn gate_matches(event: &ParsedEvent, gate: &str) -> bool {
    if is_proof_critical_loss_event(event) {
        return true;
    }
    match gate {
        "wayland.presentable_surface.v1" | "presentable_surface" => matches!(
            event.event_id,
            x if x == KlogEventId::WaylandGlobalAdvertised as u32
                || x == KlogEventId::WaylandRegistryBind as u32
                || x == KlogEventId::XdgBound as u32
                || x == KlogEventId::GetXdgSurface as u32
                || x == KlogEventId::GetToplevel as u32
                || x == KlogEventId::ConfigureSent as u32
                || x == KlogEventId::AckConfigureSeen as u32
                || x == KlogEventId::CommitAfterAckSeen as u32
                || x == KlogEventId::WindowReady as u32
                || x == KlogEventId::PresentableSurfaceReady as u32
                || x == KlogEventId::FirstFrameReady as u32
                || x == KlogEventId::WaylandBlocker as u32
                || x == KlogEventId::WaylandRuntimeObserved as u32
                || x == KlogEventId::WaylandClientAttached as u32
                || x == KlogEventId::WaylandRegistrySeen as u32
                || x == KlogEventId::WlCompositorAdvertised as u32
                || x == KlogEventId::WlCompositorBound as u32
                || x == KlogEventId::WlSurfaceCreated as u32
                || x == KlogEventId::XdgWmBaseAdvertised as u32
                || x == KlogEventId::XdgGlobalQueued as u32
                || x == KlogEventId::XdgGlobalFlushed as u32
                || x == KlogEventId::ClientReadAfterXdgGlobal as u32
                || x == KlogEventId::XdgRegistryBindIntentObserved as u32
                || x == KlogEventId::KernelWriteAfterXdgBindIntent as u32
                || x == KlogEventId::GetXdgSurfaceIntentObserved as u32
                || x == KlogEventId::KernelWriteGetXdgSurface as u32
                || x == KlogEventId::XdgSurfaceCreated as u32
                || x == KlogEventId::GetToplevelIntentObserved as u32
                || x == KlogEventId::KernelWriteGetToplevel as u32
                || x == KlogEventId::XdgToplevelCreated as u32
                || x == KlogEventId::ConfigureReadObserved as u32
                || x == KlogEventId::ConfigureDispatchObserved as u32
                || x == KlogEventId::AckConfigureIntentObserved as u32
                || x == KlogEventId::AckConfigureOutboundQueued as u32
                || x == KlogEventId::AckConfigureFlushIntent as u32
                || x == KlogEventId::KernelWriteAckConfigure as u32
                || x == KlogEventId::ServerDecodedAckConfigure as u32
                || x == KlogEventId::PpollWaitRegistered as u32
                || x == KlogEventId::WaylandFdPolloutReady as u32
                || x == KlogEventId::WaylandFdOmittedFromPpoll as u32
                || x == KlogEventId::KernelReventsMissingForRequestedPollout as u32
                || x == KlogEventId::FdRegistered as u32
                || x == KlogEventId::FdIdentityMismatch as u32
                || x == KlogEventId::WriterCandidateSelected as u32
                || x == KlogEventId::WriterCandidateStarved as u32
                || x == KlogEventId::WriterCandidateBlockedOnFutex as u32
                || x == KlogEventId::GateVerdict as u32
                || x == KlogEventId::TraceLoss as u32
                || x == KlogEventId::RingSnapshotBoundary as u32
        ),
        "PRESENTABLE_SURFACE_L5_SURFACE_READY_STRICT"
        | "presentable-surface-l5"
        | "presentable_surface_l5"
        | "l5-surface-ready" => matches!(
            event.event_id,
            x if x == KlogEventId::DisplaySessionCreated as u32
                || x == KlogEventId::WaylandGlobalAdvertised as u32
                || x == KlogEventId::WaylandRegistryBind as u32
                || x == KlogEventId::WlCompositorAdvertised as u32
                || x == KlogEventId::WlCompositorBound as u32
                || x == KlogEventId::WlSurfaceCreated as u32
                || x == KlogEventId::SurfaceCreated as u32
                || x == KlogEventId::WaylandBlocker as u32
                || x == KlogEventId::GateVerdict as u32
                || x == KlogEventId::TraceLoss as u32
                || x == KlogEventId::RingSnapshotBoundary as u32
        ),
        "FD_READINESS_HANDOFF_STRICT"
        | "fd-handoff"
        | "fd_readiness_handoff"
        | "fd-readiness-handoff" => matches!(
            event.event_id,
            x if x == KlogEventId::FdRegistered as u32
                || x == KlogEventId::PpollWaitRegistered as u32
                || x == KlogEventId::FdReadinessChanged as u32
                || x == KlogEventId::WaitsetSnapshot as u32
                || x == KlogEventId::PpollWaitResumed as u32
                || x == KlogEventId::EventFdWrite as u32
                || x == KlogEventId::EventFdWake as u32
                || x == KlogEventId::FdIdentityMismatch as u32
                || x == KlogEventId::WaylandFdPolloutReady as u32
                || x == KlogEventId::WaylandFdOmittedFromPpoll as u32
                || x == KlogEventId::KernelReventsMissingForRequestedPollout as u32
                || x == KlogEventId::GateVerdict as u32
                || x == KlogEventId::TraceLoss as u32
                || x == KlogEventId::RingSnapshotBoundary as u32
        ),
        "display-contract" | "interactive-desktop" => matches!(
            event.event_id,
            x if x == KlogEventId::DisplaySessionCreated as u32
                || x == KlogEventId::InputDeviceReady as u32
                || x == KlogEventId::FocusRouteChanged as u32
                || x == KlogEventId::InputEventRouted as u32
                || x == KlogEventId::SurfaceCreated as u32
                || x == KlogEventId::WindowReady as u32
                || x == KlogEventId::PresentableSurfaceReady as u32
                || x == KlogEventId::FirstFrameReady as u32
                || x == KlogEventId::ShellReady as u32
                || x == KlogEventId::ShellCommandParsed as u32
                || x == KlogEventId::AppEffectObserved as u32
                || x == KlogEventId::GateVerdict as u32
                || x == KlogEventId::TraceLoss as u32
                || x == KlogEventId::RingSnapshotBoundary as u32
        ),
        "display-contract.wayland-probe-xdg-toplevel"
        | "display-contract-probe"
        | "wayland-probe-xdg-toplevel" => matches!(
            event.event_id,
            x if x == KlogEventId::DisplaySessionCreated as u32
                || x == KlogEventId::SurfaceCreated as u32
                || x == KlogEventId::PresentableSurfaceReady as u32
                || x == KlogEventId::FirstFrameReady as u32
                || x == KlogEventId::GateVerdict as u32
                || x == KlogEventId::TraceLoss as u32
                || x == KlogEventId::RingSnapshotBoundary as u32
        ),
        _ => true,
    }
}

fn entity_matches(event: &ParsedEvent, entity: &str) -> bool {
    if let Some((_, value)) = entity.split_once(':') {
        return value.parse::<u32>().ok() == Some(event.entity_id);
    }
    entity.parse::<u32>().ok() == Some(event.entity_id)
}

fn render_text_line(event: &ParsedEvent) -> String {
    format!(
        "[{} raw][{}][entity:{}][corr:{}] {} aux={} {}",
        event.timestamp_delta,
        event.actor_name,
        event.entity_id,
        event.correlation_id,
        event.event_name,
        event.aux,
        decode_event(event)
    )
}

fn decode_event(event: &ParsedEvent) -> String {
    decode_event_value(event).to_string()
}

fn decode_event_value(event: &ParsedEvent) -> serde_json::Value {
    if event.event_id == KlogEventId::GateVerdict as u32 && event.payload.len() >= 16 {
        let verdict = read_u16(&event.payload, 4);
        let blocker_code = read_u32(&event.payload, 8);
        return serde_json::json!({
            "gate_id": read_u32(&event.payload, 0),
            "verdict": verdict_name(verdict),
            "blocker": reason_name(blocker_code),
            "missing_edge_count": read_u16(&event.payload, 12),
            "trace_loss_count": read_u16(&event.payload, 14),
        });
    }
    if event.event_id == KlogEventId::TraceLoss as u32 && event.payload.len() >= 16 {
        return serde_json::json!({
            "dropped_event": event_name(read_u32(&event.payload, 0)),
            "dropped_class": event_class_name(event.payload[4]),
            "overflow_policy": event.payload[5],
            "dropped_count": read_u32(&event.payload, 8),
            "reason": reason_name(read_u32(&event.payload, 12)),
        });
    }
    if event.event_id == KlogEventId::RingSnapshotBoundary as u32 && event.payload.len() >= 40 {
        return serde_json::json!({
            "old_chunk_seq": read_u64(&event.payload, 0),
            "new_chunk_seq": read_u64(&event.payload, 8),
            "old_committed_offset": read_u32(&event.payload, 16),
            "observed_drain_offset": read_u32(&event.payload, 20),
            "lost_bytes": read_u32(&event.payload, 24),
            "lost_event_count_estimate": read_u32(&event.payload, 28),
            "reason": reason_name(read_u32(&event.payload, 32)),
        });
    }
    if matches!(
        event.event_id,
        x if x == KlogEventId::ArtifactStreamOpened as u32
            || x == KlogEventId::ArtifactStreamDescriptorVerified as u32
    ) && event.payload.len() >= 104
    {
        return serde_json::json!({
            "payload_schema": "artifact_stream_descriptor.v1",
            "schema_version": read_u16(&event.payload, 0),
            "flags": read_u16(&event.payload, 2),
            "stream_id": hex_lower(&event.payload[4..20]),
            "producer_id": read_u32(&event.payload, 20),
            "producer_kind": read_u16(&event.payload, 24),
            "chunk_size": read_u32(&event.payload, 28),
            "ring_base_res_id": read_u32(&event.payload, 32),
            "ring_len": read_u32(&event.payload, 36),
            "doorbell_res_id": read_u32(&event.payload, 40),
            "ack_doorbell_res_id": read_u32(&event.payload, 44),
            "chunk_seq_start": read_u64(&event.payload, 48),
            "max_inflight_chunks": read_u16(&event.payload, 56),
            "max_fragment_bytes": read_u16(&event.payload, 58),
            "xchan2_lane": read_u16(&event.payload, 60),
            "xchan2_reserved": read_u16(&event.payload, 62),
            "xchan2_ring_magic": read_u32(&event.payload, 64),
            "xchan2_ring_version": read_u32(&event.payload, 68),
            "descriptor_digest": hex_lower(&event.payload[72..104]),
        });
    }
    if event.event_id == KlogEventId::ArtifactChunkPublished as u32 && event.payload.len() >= 96 {
        return serde_json::json!({
            "payload_schema": "artifact_chunk_frame.v1",
            "stream_id": hex_lower(&event.payload[0..16]),
            "producer_id": read_u32(&event.payload, 16),
            "chunk_seq": read_u64(&event.payload, 24),
            "offset": read_u32(&event.payload, 32),
            "len": read_u32(&event.payload, 36),
            "total_len": read_u32(&event.payload, 40),
            "flags": read_u32(&event.payload, 44),
            "event_seq_first": read_u64(&event.payload, 48),
            "event_seq_last": read_u64(&event.payload, 56),
            "payload_digest": hex_lower(&event.payload[64..96]),
        });
    }
    if matches!(
        event.event_id,
        x if x == KlogEventId::ArtifactChunkAcked as u32
            || x == KlogEventId::ArtifactAckRejected as u32
            || x == KlogEventId::ArtifactStreamCompleted as u32
            || x == KlogEventId::ArtifactStreamInvalidated as u32
    ) && event.payload.len() >= 80
    {
        return serde_json::json!({
            "payload_schema": "artifact_ack.v1",
            "stream_id": hex_lower(&event.payload[0..16]),
            "producer_id": read_u32(&event.payload, 16),
            "chunk_seq": read_u64(&event.payload, 24),
            "committed_offset": read_u32(&event.payload, 32),
            "payload_digest": hex_lower(&event.payload[36..68]),
            "host_commit_seq": read_u64(&event.payload, 72),
        });
    }
    if event.event_id == KlogEventId::DisplayFrameDigest as u32 && event.payload.len() >= 96 {
        return serde_json::json!({
            "payload_schema": "display_frame_digest.v1",
            "run_id": read_u64(&event.payload, 0),
            "frame_id": read_u64(&event.payload, 8),
            "surface_id": read_u64(&event.payload, 16),
            "width": read_u32(&event.payload, 24),
            "height": read_u32(&event.payload, 28),
            "stride_bytes": read_u32(&event.payload, 32),
            "damage_rect_count": read_u32(&event.payload, 36),
            "damage_bytes": read_u64(&event.payload, 40),
            "present_count": read_u64(&event.payload, 48),
            "source": read_u32(&event.payload, 56),
            "flags": read_u32(&event.payload, 60),
            "frame_digest": format!("sha256:{}", hex_lower(&event.payload[64..96])),
        });
    }
    if event.event_id == KlogEventId::GuestCommandPlanned as u32
        && guest_command_v1_payload_is_exact(
            event,
            core::mem::size_of::<KlogGuestCommandPlannedV1>(),
        )
    {
        return serde_json::json!({
            "payload_schema": "guest_command_planned.v1",
            "run_id": hex_lower(&event.payload[0..16]),
            "source_generation": sha256_hex(&event.payload[16..48]),
            "challenge_digest": sha256_hex(&event.payload[48..80]),
            "command_digest": sha256_hex(&event.payload[80..112]),
            "image_digest": sha256_hex(&event.payload[112..144]),
            "workspace_digest": sha256_hex(&event.payload[144..176]),
            "command_seq": read_u64(&event.payload, 176),
            "command_kind": read_u16(&event.payload, 184),
            "command_kind_name": guest_command_kind_name(read_u16(&event.payload, 184)),
            "argv_count": read_u16(&event.payload, 186),
            "flags": read_u32(&event.payload, 188),
        });
    }
    if event.event_id == KlogEventId::GuestCommandSpawned as u32
        && guest_command_v1_payload_is_exact(
            event,
            core::mem::size_of::<KlogGuestCommandSpawnedV1>(),
        )
    {
        return serde_json::json!({
            "payload_schema": "guest_command_spawned.v1",
            "run_id": hex_lower(&event.payload[0..16]),
            "source_generation": sha256_hex(&event.payload[16..48]),
            "challenge_digest": sha256_hex(&event.payload[48..80]),
            "command_digest": sha256_hex(&event.payload[80..112]),
            "image_digest": sha256_hex(&event.payload[112..144]),
            "command_seq": read_u64(&event.payload, 144),
            "spawn_trace_id": read_u64(&event.payload, 152),
            "spawn_req_seq": read_u64(&event.payload, 160),
            "pid": read_u32(&event.payload, 168),
            "stdout_sink_id": read_u32(&event.payload, 172),
            "stdout_sink_owner_pid": read_u32(&event.payload, 176),
            "stdout_sink_generation": read_u32(&event.payload, 180),
            "flags": read_u32(&event.payload, 184),
            "reserved": read_u32(&event.payload, 188),
        });
    }
    if event.event_id == KlogEventId::GuestCommandOutputChunk as u32
        && guest_command_v1_payload_is_exact(
            event,
            core::mem::size_of::<KlogGuestCommandOutputChunkV1>(),
        )
    {
        let data_len = usize::from(read_u16(&event.payload, 200));
        let data_capacity = event
            .payload
            .len()
            .saturating_sub(208)
            .min(GUEST_COMMAND_OUTPUT_CHUNK_BYTES);
        let data_len_valid = data_len <= data_capacity;
        let meaningful_data_len = data_len.min(data_capacity);
        return serde_json::json!({
            "payload_schema": "guest_command_output_chunk.v1",
            "run_id": hex_lower(&event.payload[0..16]),
            "source_generation": sha256_hex(&event.payload[16..48]),
            "challenge_digest": sha256_hex(&event.payload[48..80]),
            "command_digest": sha256_hex(&event.payload[80..112]),
            "command_seq": read_u64(&event.payload, 112),
            "chunk_seq": read_u64(&event.payload, 120),
            "stream_offset": read_u64(&event.payload, 128),
            "data_digest": sha256_hex(&event.payload[136..168]),
            "cumulative_digest": sha256_hex(&event.payload[168..200]),
            "data_len": data_len,
            "data_len_valid": data_len_valid,
            "flags": read_u16(&event.payload, 202),
            "reserved": read_u32(&event.payload, 204),
            "data_hex": hex_lower(&event.payload[208..208 + meaningful_data_len]),
            "raw_data_hex": hex_lower(&event.payload[208..208 + data_capacity]),
        });
    }
    if event.event_id == KlogEventId::GuestCommandCompleted as u32
        && guest_command_v1_payload_is_exact(
            event,
            core::mem::size_of::<KlogGuestCommandCompletedV1>(),
        )
    {
        return serde_json::json!({
            "payload_schema": "guest_command_completed.v1",
            "run_id": hex_lower(&event.payload[0..16]),
            "source_generation": sha256_hex(&event.payload[16..48]),
            "challenge_digest": sha256_hex(&event.payload[48..80]),
            "command_digest": sha256_hex(&event.payload[80..112]),
            "image_digest": sha256_hex(&event.payload[112..144]),
            "output_digest": sha256_hex(&event.payload[144..176]),
            "receipt_digest": sha256_hex(&event.payload[176..208]),
            "command_seq": read_u64(&event.payload, 208),
            "spawn_trace_id": read_u64(&event.payload, 216),
            "spawn_req_seq": read_u64(&event.payload, 224),
            "output_bytes": read_u64(&event.payload, 232),
            "pid": read_u32(&event.payload, 240),
            "exit_status": read_u32(&event.payload, 244) as i32,
            "output_chunks": read_u32(&event.payload, 248),
            "sink_dropped": read_u32(&event.payload, 252),
            "flags": read_u32(&event.payload, 256),
            "reserved": read_u32(&event.payload, 260),
        });
    }
    if event.event_id == KlogEventId::GuestCommandInvalidated as u32
        && guest_command_v1_payload_is_exact(
            event,
            core::mem::size_of::<KlogGuestCommandInvalidatedV1>(),
        )
    {
        let reason_code = read_u32(&event.payload, 172);
        return serde_json::json!({
            "payload_schema": "guest_command_invalidated.v1",
            "run_id": hex_lower(&event.payload[0..16]),
            "source_generation": sha256_hex(&event.payload[16..48]),
            "challenge_digest": sha256_hex(&event.payload[48..80]),
            "command_digest": sha256_hex(&event.payload[80..112]),
            "output_digest": sha256_hex(&event.payload[112..144]),
            "command_seq": read_u64(&event.payload, 144),
            "spawn_trace_id": read_u64(&event.payload, 152),
            "output_bytes": read_u64(&event.payload, 160),
            "pid": read_u32(&event.payload, 168),
            "reason_code": reason_code,
            "reason": reason_name(reason_code),
            "sink_dropped": read_u32(&event.payload, 176),
            "flags": read_u32(&event.payload, 180),
        });
    }
    if let Ok(Some(record)) = guest_codex_auth_projection_record_from_event(event) {
        return serde_json::json!({
            "payload_schema": "guest_codex_auth_projection_lifecycle.v1",
            "phase": record.phase,
            "phase_name": guest_codex_auth_projection_phase_name(record.phase),
            "reason": record.reason,
            "reason_name": guest_codex_auth_projection_reason_name(record.reason),
            "reserved": record.reserved,
            "transition_sequence": record.transition_sequence,
            "run_id": hex_lower(&record.run_id.0),
            "source_generation": sha256_hex(record.source_generation.as_bytes()),
            "challenge_digest": sha256_hex(record.challenge_digest.as_bytes()),
            "task_id": hex_lower(&record.task_id.0),
            "turn_one_nonce": hex_lower(&record.turn_one_nonce.0),
            "qemu_start_digest": sha256_hex(record.qemu_start_digest.as_bytes()),
            "endpoint_digest": sha256_hex(record.endpoint_digest.as_bytes()),
            "projection_id": hex_lower(&record.projection_id.0),
            "auth_metadata_digest": sha256_hex(record.auth_metadata_digest.as_bytes()),
            "canonical_binding_digest": sha256_hex(
                record.canonical_binding_digest.as_bytes(),
            ),
            "guest_observed": true,
            "host_synthesized": false,
            "contains_secret_material": false,
        });
    }
    if let Ok(Some(record)) = guest_codex_task_lifecycle_record_from_event(event) {
        return serde_json::json!({
            "payload_schema": "guest_codex_task_lifecycle.v1",
            "run_id": hex_lower(&record.run_id.0),
            "source_generation": sha256_hex(record.source_generation.as_bytes()),
            "challenge_digest": sha256_hex(record.challenge_digest.as_bytes()),
            "command_seq": record.command_seq,
            "task_id": hex_lower(&record.task_id.0),
            "request_nonce": hex_lower(&record.request_nonce.0),
            "command_digest": sha256_hex(record.command_digest.as_bytes()),
            "response_digest": sha256_hex(record.response_digest.as_bytes()),
            "previous_transition_receipt": sha256_hex(
                record.previous_transition_receipt.as_bytes(),
            ),
            "receipt_digest": sha256_hex(record.receipt_digest.as_bytes()),
            "transition": record.transition,
            "transition_name": guest_codex_task_lifecycle_transition_name(record.transition),
            "flags": record.flags,
            "reserved": record.reserved,
            "guest_observed": true,
            "host_synthesized": false,
        });
    }
    if event.event_id == KlogEventId::GuestCommandLinuxCompatProvenance as u32
        && guest_command_v1_payload_is_exact(
            event,
            core::mem::size_of::<KlogGuestCommandLinuxCompatProvenanceV1>(),
        )
        && read_u32(&event.payload, 172) == 0
    {
        return serde_json::json!({
            "payload_schema": "guest_command_linux_compat_provenance.v1",
            "run_id": hex_lower(&event.payload[0..16]),
            "source_generation": sha256_hex(&event.payload[16..48]),
            "challenge_digest": sha256_hex(&event.payload[48..80]),
            "endpoint_role_digest": sha256_hex(&event.payload[80..112]),
            "handoff_digest": sha256_hex(&event.payload[112..144]),
            "command_seq": read_u64(&event.payload, 144),
            "ready_request_seq": read_u64(&event.payload, 152),
            "binding_generation": read_u64(&event.payload, 160),
            "linux_compat_pid": read_u32(&event.payload, 168),
        });
    }
    if event.event_id == KlogEventId::GuestCommandAgentWorkspaceProvenance as u32
        && guest_command_v1_payload_is_exact(
            event,
            core::mem::size_of::<KlogGuestCommandAgentWorkspaceProvenanceV1>(),
        )
    {
        return serde_json::json!({
            "payload_schema": "guest_command_agentworkspace_provenance.v1",
            "run_id": hex_lower(&event.payload[0..16]),
            "source_generation": sha256_hex(&event.payload[16..48]),
            "challenge_digest": sha256_hex(&event.payload[48..80]),
            "broker_image_digest": sha256_hex(&event.payload[80..112]),
            "command_seq": read_u64(&event.payload, 112),
            "broker_pid": read_u32(&event.payload, 120),
            "state_flags": read_u32(&event.payload, 124),
        });
    }
    if is_network_transport_loss_event_id(event.event_id) && event.payload.len() >= 44 {
        return serde_json::json!({
            "payload_schema": "network_socket_loss.v1",
            "service_id": read_u32(&event.payload, 0),
            "sock_id": read_u32(&event.payload, 4),
            "local_port": read_u16(&event.payload, 8),
            "queue_kind": read_u16(&event.payload, 10),
            "queue_depth": read_u16(&event.payload, 12),
            "queue_capacity": read_u16(&event.payload, 14),
            "dropped_datagrams": read_u32(&event.payload, 16),
            "dropped_bytes": read_u32(&event.payload, 20),
            "first_drop_seq": read_u64(&event.payload, 24),
            "last_drop_seq": read_u64(&event.payload, 32),
            "reason": reason_name(read_u32(&event.payload, 40)),
        });
    }
    if event.event_id == KlogEventId::NetworkSocketReceipt as u32 && event.payload.len() >= 160 {
        return serde_json::json!({
            "payload_schema": "network_socket_receipt.v1",
            "version": read_u32(&event.payload, 0),
            "phase": socket_receipt_phase_name(read_u32(&event.payload, 4)),
            "phase_code": read_u32(&event.payload, 4),
            "opcode": read_u32(&event.payload, 8),
            "errno": read_u32(&event.payload, 12) as i32,
            "namespace_id": read_u32(&event.payload, 16),
            "socket_id": read_u32(&event.payload, 20),
            "local_port": read_u16(&event.payload, 24),
            "remote_port": read_u16(&event.payload, 26),
            "req_id": read_u64(&event.payload, 32),
            "trace_id": read_u64(&event.payload, 40),
            "payload_len": read_u32(&event.payload, 48),
            "source": read_u32(&event.payload, 52),
            "sequence": read_u64(&event.payload, 56),
            "payload_digest": hex_lower(&event.payload[64..96]),
            "event_digest": hex_lower(&event.payload[96..128]),
            "receipt_digest": hex_lower(&event.payload[128..160]),
        });
    }
    if event.event_id == KlogEventId::NetworkSocketRequestConsumed as u32
        && event.payload.len() >= 168
    {
        return serde_json::json!({
            "payload_schema": "network_socket_request_consumed.v1",
            "version": read_u32(&event.payload, 0),
            "slot_index": read_u32(&event.payload, 4),
            "opcode": read_u32(&event.payload, 8),
            "namespace_id": read_u32(&event.payload, 12),
            "client_pid": read_u32(&event.payload, 16),
            "socket_id": read_u32(&event.payload, 20),
            "local_port": read_u16(&event.payload, 24),
            "remote_port": read_u16(&event.payload, 26),
            "req_id": read_u64(&event.payload, 32),
            "trace_id": read_u64(&event.payload, 40),
            "req_head": read_u32(&event.payload, 48),
            "req_tail": read_u32(&event.payload, 52),
            "payload_len": read_u32(&event.payload, 56),
            "source": read_u32(&event.payload, 60),
            "sequence": read_u64(&event.payload, 64),
            "payload_digest": hex_lower(&event.payload[72..104]),
            "event_digest": hex_lower(&event.payload[104..136]),
            "witness_digest": hex_lower(&event.payload[136..168]),
        });
    }
    if event.event_id == KlogEventId::NetworkBackpressureReport as u32 && event.payload.len() >= 168
    {
        return serde_json::json!({
            "payload_schema": "network_backpressure_report.v1",
            "version": read_u32(&event.payload, 0),
            "reason_code": read_u16(&event.payload, 4),
            "reason": network_backpressure_reason_name(read_u16(&event.payload, 4)),
            "queue_kind": read_u16(&event.payload, 6),
            "queue_kind_name": network_queue_kind_name(read_u16(&event.payload, 6)),
            "namespace_id": read_u32(&event.payload, 8),
            "socket_id": read_u32(&event.payload, 12),
            "local_port": read_u16(&event.payload, 16),
            "remote_port": read_u16(&event.payload, 18),
            "req_id": read_u64(&event.payload, 24),
            "trace_id": read_u64(&event.payload, 32),
            "observed_depth": read_u32(&event.payload, 40),
            "capacity": read_u32(&event.payload, 44),
            "waitset_bits": read_u64(&event.payload, 48),
            "source": read_u32(&event.payload, 56),
            "reserved0": read_u32(&event.payload, 60),
            "sequence": read_u64(&event.payload, 64),
            "drop_range_digest": hex_lower(&event.payload[72..104]),
            "evidence_digest": hex_lower(&event.payload[104..136]),
            "report_digest": hex_lower(&event.payload[136..168]),
        });
    }
    if event.event_id == KlogEventId::NetworkWaitsetReadiness as u32 && event.payload.len() >= 128 {
        return serde_json::json!({
            "payload_schema": "network_waitset_readiness.v1",
            "version": read_u32(&event.payload, 0),
            "reason_code": read_u16(&event.payload, 4),
            "reason": network_waitset_readiness_reason_name(read_u16(&event.payload, 4)),
            "queue_kind": read_u16(&event.payload, 6),
            "queue_kind_name": network_queue_kind_name(read_u16(&event.payload, 6)),
            "namespace_id": read_u32(&event.payload, 8),
            "socket_id": read_u32(&event.payload, 12),
            "local_port": read_u16(&event.payload, 16),
            "remote_port": read_u16(&event.payload, 18),
            "req_id": read_u64(&event.payload, 24),
            "trace_id": read_u64(&event.payload, 32),
            "waitset_bits": read_u64(&event.payload, 40),
            "wake_reason": read_u32(&event.payload, 48),
            "source": read_u32(&event.payload, 52),
            "sequence": read_u64(&event.payload, 56),
            "evidence_digest": hex_lower(&event.payload[64..96]),
            "readiness_digest": hex_lower(&event.payload[96..128]),
        });
    }
    if event.event_id == KlogEventId::NetworkReplayCursor as u32 && event.payload.len() >= 136 {
        return serde_json::json!({
            "payload_schema": "network_replay_cursor.v1",
            "version": read_u32(&event.payload, 0),
            "namespace_id": read_u32(&event.payload, 4),
            "socket_id": read_u32(&event.payload, 8),
            "source": read_u32(&event.payload, 12),
            "stream_id": read_u64(&event.payload, 16),
            "first_seq": read_u64(&event.payload, 24),
            "next_seq": read_u64(&event.payload, 32),
            "ack_frontier": read_u64(&event.payload, 40),
            "last_global_seq": read_u64(&event.payload, 48),
            "cursor_epoch": read_u64(&event.payload, 56),
            "dropped_range_count": read_u32(&event.payload, 64),
            "reserved0": read_u32(&event.payload, 68),
            "stream_root": hex_lower(&event.payload[72..104]),
            "cursor_digest": hex_lower(&event.payload[104..136]),
        });
    }
    if is_presentable_surface_ready_event_id(event.event_id) && event.payload.len() >= 32 {
        return serde_json::json!({
            "session_id": read_u32(&event.payload, 0),
            "client_id": read_u32(&event.payload, 4),
            "surface_id": read_u32(&event.payload, 8),
            "xdg_surface_id": read_u32(&event.payload, 12),
            "xdg_toplevel_id": read_u32(&event.payload, 16),
            "configure_serial": read_u32(&event.payload, 20),
            "proof_authority": proof_authority_name(read_u16(&event.payload, 24)),
            "role": read_u16(&event.payload, 26),
            "lifecycle_level": read_u16(&event.payload, 28),
        });
    }
    if event.event_id == KlogEventId::WriterCandidateSelected as u32 && event.payload.len() == 40 {
        return serde_json::json!({
            "payload_schema": "presentable_surface_scheduler_decision.v1",
            "session_id": read_u64(&event.payload, 0),
            "wayland_endpoint_id": read_u64(&event.payload, 8),
            "client_tag": read_u32(&event.payload, 16),
            "target_pid": read_u32(&event.payload, 20),
            "selected_tid": read_u32(&event.payload, 24),
            "progress_target_pid": read_u32(&event.payload, 28),
            "lane_state": read_u16(&event.payload, 32),
            "reason": read_u16(&event.payload, 34),
            "flags": read_u32(&event.payload, 36),
        });
    }
    if is_presentable_surface_process_payload_event_id(event.event_id) && event.payload.len() >= 48
    {
        return serde_json::json!({
            "payload_schema": "presentable_surface_process_edge.v1",
            "session_id": read_u32(&event.payload, 0),
            "client_id": read_u32(&event.payload, 4),
            "tgid": read_u32(&event.payload, 8),
            "tid": read_u32(&event.payload, 12),
            "fd": read_u32(&event.payload, 16) as i32,
            "endpoint_hash_lo": read_u64(&event.payload, 24),
            "resource_id": read_u64(&event.payload, 32),
            "aux": read_u64(&event.payload, 40),
        });
    }
    if matches!(
        event.event_id,
        x if x == KlogEventId::NetworkTransportAuthority as u32
            || x == KlogEventId::LaneFailedClosed as u32
    ) && event.payload.len() >= 28
    {
        return serde_json::json!({
            "service_id": read_u32(&event.payload, 0),
            "namespace_id": read_u32(&event.payload, 4),
            "request_ring_state": read_u16(&event.payload, 8),
            "response_ring_state": read_u16(&event.payload, 10),
            "response_doorbell_state": read_u16(&event.payload, 12),
            "lane_state": read_u16(&event.payload, 14),
            "last_response_seq": read_u32(&event.payload, 16),
            "last_signal_seq": read_u32(&event.payload, 20),
            "failed_closed_reason": read_u32(&event.payload, 24),
        });
    }
    if event.event_id == KlogEventId::ShellCommandParsed as u32 && event.payload.len() >= 24 {
        return serde_json::json!({
            "line_seq": read_u64(&event.payload, 0),
            "command_hash": read_u64(&event.payload, 8),
            "command_len": read_u32(&event.payload, 16),
            "token_count": read_u16(&event.payload, 20),
            "source": event.payload[22],
            "flags": event.payload[23],
        });
    }
    if (event.event_id == KlogEventId::RegisteredWaitArmed as u32
        || event.event_id == KlogEventId::RegisteredWaitResumed as u32)
        && event.payload.len() == 24
    {
        return serde_json::json!({
            "payload_schema": "registered_wait_edge.v1",
            "wait_seq": read_u64(&event.payload, 0),
            "requested_waitset": read_u32(&event.payload, 8) & 0x7fff_ffff,
            "requested_cancel": read_u32(&event.payload, 8) >> 31 == 1,
            "errno": read_u32(&event.payload, 12),
            "elapsed_ms": read_u32(&event.payload, 16),
            "completion_waitset": read_u32(&event.payload, 20) & 0x7fff_ffff,
            "completion_cancel": read_u32(&event.payload, 20) >> 31 == 1,
        });
    }
    if event.event_id == KlogEventId::IdleWindowObserved as u32 && event.payload.len() == 24 {
        let window_ms = read_u64(&event.payload, 0);
        return serde_json::json!({
            "payload_schema": "idle_window_observed.v1",
            "window_ms": window_ms,
            "registered_resumes": read_u32(&event.payload, 8),
            "event_wakes": read_u32(&event.payload, 12),
            "timer_wakes": read_u32(&event.payload, 16),
            "nohang_boundaries": read_u32(&event.payload, 20),
            "cooperate_waits": event.entity_id,
            "boundary_crossings_per_second": event.correlation_id,
            "scheduler_ticks": event.aux,
        });
    }
    if event.event_id == KlogEventId::IdleWindowServiceTicks as u32 && event.payload.len() == 24 {
        return serde_json::json!({
            "payload_schema": "idle_window_service_ticks.v1",
            "window_ms": read_u64(&event.payload, 0),
            "pid": read_u32(&event.payload, 8),
            "absent": read_u32(&event.payload, 12) == 1,
            "total_ticks_delta": read_u32(&event.payload, 16),
            "scheduler_ticks": event.aux,
        });
    }
    if event.event_id == KlogEventId::IdleWindowShellWork as u32 && event.payload.len() == 24 {
        let state = read_u32(&event.payload, 20);
        return serde_json::json!({
            "payload_schema": "idle_window_shell_work.v1",
            "window_ms": read_u64(&event.payload, 0),
            "registered_wait_ms": read_u32(&event.payload, 8),
            "presents": read_u32(&event.payload, 12),
            "draw_calls": read_u32(&event.payload, 16),
            "compositor_dirty": state & 1 != 0,
            "render_pending": state & 2 != 0,
            "wayland_listener_ready": state & 4 != 0,
            "wayland_runtime_active": state & 8 != 0,
            "surfv2_active": state & 16 != 0,
            "deadline_waits": event.entity_id,
            "deadline_ms_sum": event.correlation_id,
            "scheduler_ticks": event.aux,
        });
    }
    if event.event_id == KlogEventId::IdleWindowSite as u32 && event.payload.len() == 24 {
        let kind = match read_u32(&event.payload, 8) {
            1 => "draw_all",
            2 => "render_request",
            3 => "dirty_tag",
            4 => "dirty",
            5 => "timer_arm",
            _ => "unknown",
        };
        return serde_json::json!({
            "payload_schema": "idle_window_site.v1",
            "window_ms": read_u64(&event.payload, 0),
            "kind": kind,
            "calls": read_u32(&event.payload, 12),
            "site_key_fnv1a32": read_u32(&event.payload, 16),
            "line": read_u32(&event.payload, 20),
            "slot": event.entity_id,
            "calls_without_slot": event.correlation_id,
            "scheduler_ticks": event.aux,
        });
    }
    if event.event_id == KlogEventId::AppEffectObserved as u32 && event.payload.len() >= 24 {
        return serde_json::json!({
            "line_seq": read_u64(&event.payload, 0),
            "effect_code": read_u32(&event.payload, 8),
            "status_code": read_u32(&event.payload, 12),
            "target_entity_id": read_u32(&event.payload, 16),
            "flags": read_u32(&event.payload, 20),
        });
    }
    if event.event_id == KlogEventId::SupervisorImageObserved as u32
        && event.payload_version == 1
        && let Some(row) = abi::supervisor_turn::Receipt::decode(&event.payload)
    {
        return serde_json::json!({"payload_schema":"supervisor_image_observed.v1",
            "generation":row.request.edge.generation,"incoming":row.request.incoming,"image":row.image,
            "job":row.request.edge.job,"storage_seq":row.request.edge.storage_seq,
            "network_rpc":row.request.edge.network_rpc,"endpoint":row.endpoint,
            "binding_generation":row.binding.binding_generation,"sequence":row.sequence,
            "trace":row.trace,"passes":row.passes,"rechecks":row.rechecks,
            "waits":row.waits,"service":row.service,"text_sha256":hex::encode(row.code)});
    }
    if event.event_id == KlogEventId::DisplayImageObserved as u32
        && event.payload_version == 1
        && let Some(row) = abi::klog2::KlogDisplayImageV1::decode(&event.payload)
    {
        return serde_json::json!({"payload_schema":"display_image_observed.v1",
            "generation":row.generation,"incoming":row.incoming,"image":row.image,
            "step":row.step,"request_seq":row.request_seq,"job":row.job,"child":row.child,
            "session":row.session,"terminal_generation":row.terminal_generation,
            "window":row.window,"focus":row.focus,"rect":row.rect,
            "length":row.length,"cursor":row.cursor,"undo":row.undo,
            "text_sha256":hex::encode(row.code),"draft_sha256":hex::encode(row.draft),
            "signed_digest":hex::encode(row.signed_digest),"spawn_seq":row.spawn_seq});
    }
    if event.event_id == KlogEventId::ReaderLabObserved as u32 {
        if event.payload_version == 1
            && let Some(row) = abi::storage::reader_lab::Reply::decode(&event.payload)
        {
            return serde_json::json!({"payload_schema":"reader_lab_observed.v1",
                "job":row.score.job,"pid":row.score.pid,"request_seq":row.score.request_seq,
                "generation":row.score.generation,"reads":row.score.reads,"candidate_transfers":row.score.transfers,
                "kind":format!("{:?}",row.kind),"predicted_per_read":row.predicted,
                "source":String::from_utf8_lossy(row.source()),"module_hex":hex_lower(row.module()),
                "previous":hex_lower(&row.score.previous),"reply_digest":hex_lower(&row.digest())});
        }
        return serde_json::json!({"payload_schema":"reader_lab_observed.v1","payload_valid":false});
    }
    if event.event_id == KlogEventId::DiagnosticsImageObserved as u32 {
        use abi::diagnostic_turn::{Frame, Receipt};
        if event.payload_version == 1
            && let Some((head, tail)) = event.payload.split_at_checked(Receipt::SIZE)
            && let Some(row) = Receipt::decode(head)
            && tail.len() % Frame::SIZE == 0
        {
            return serde_json::json!({"payload_schema":"diagnostics_image_observed.v1",
                "job":row.request.job,"generation":row.request.generation,"pid":row.pid,
                "first_seq":row.start,"storage_seq":row.request.storage_seq,"network_rpc":row.request.network_rpc,
                "frames":tail.len()/Frame::SIZE,"before":row.before,"after":row.after,
                "text_sha256":row.code.map(hex::encode),"checkpoints":row.checkpoints.map(hex::encode)});
        }
        return serde_json::json!({"payload_schema":"diagnostics_image_observed.v1","payload_valid":false});
    }
    if event.event_id == KlogEventId::NetworkImageObserved as u32 {
        if event.payload_version == 1
            && let Some(row) = abi::net::resident::Receipt::decode(&event.payload)
        {
            return serde_json::json!({
                "payload_schema":"network_image_observed.v1","pid":row.pid,
                "image":row.image,"text_sha256":hex_lower(&row.code),"job":row.request.job,
                "generation":row.request.generation,"phase":format!("{:?}",row.request.phase),
                "storage_seq":row.request.storage_seq,"connection":row.pair.connection,
                "sender":row.pair.sender,"receiver":row.pair.receiver,"namespace":row.pair.namespace,
                "queued":row.queued,"queued_sha256":hex_lower(&row.queued_sha256),"consumed":row.consumed,
                "rpc":row.rpc,"trace":row.trace,
            });
        }
        return serde_json::json!({"payload_schema":"network_image_observed.v1","payload_valid":false});
    }
    if event.event_id == KlogEventId::NetworkImageFailed as u32 {
        return serde_json::json!({"payload_schema":"network_image_failed.v1","reason":event.aux,
            "payload_valid": event.payload_version==1 && abi::net::resident::Request::decode(&event.payload).is_some()});
    }
    if event.event_id == KlogEventId::ReaderStreamObserved as u32 {
        if event.payload_version == 1
            && let Some(value) = abi::klog2::KlogReaderStreamV1::decode(&event.payload)
        {
            return serde_json::json!({
                "payload_schema":"reader_stream_observed.v1",
                "generation":value.generation, "request_seq":value.request_seq,
                "job":value.job, "pid":value.pid,
                "nonce":String::from_utf8_lossy(&value.nonce),
                "send_fd":value.send_fd, "receive_fd":value.receive_fd,
                "file_fd":value.file_fd, "position":value.position,
                "source_port":value.source_port, "listener_port":value.listener_port,
                "received_hash":hex_lower(&value.received_hash),
            });
        }
        return serde_json::json!({"payload_schema":"reader_stream_observed.v1","payload_valid":false});
    }
    if event.event_id == KlogEventId::StorageReaderObserved as u32 {
        if event.payload_version == 1
            && let Some(value) = abi::klog2::KlogStorageReaderObservedV1::decode(&event.payload)
        {
            use abi::storage::reader::ReaderOutcomeV1;
            let mut row = serde_json::json!({
                "payload_schema": "storage_reader_observed.v1",
                "request_seq": value.request_seq,
                "channel_generation": value.channel_generation,
                "attach_receipt_digest": hex_lower(&value.attach_receipt_digest),
                "command_digest": hex_lower(&value.command_digest),
            });
            row["outcome"] = match value.outcome {
                ReaderOutcomeV1::Stale => serde_json::json!("stale_generation"),
                ReaderOutcomeV1::Missing => serde_json::json!("file_not_found"),
                ReaderOutcomeV1::InvalidProgram => serde_json::json!("invalid_program"),
                ReaderOutcomeV1::NotReady => serde_json::json!("not_qualified"),
                ReaderOutcomeV1::State(state) => serde_json::json!({
                    "generation": state.generation,
                    "widths": state.widths,
                    "original_reads": state.original_reads,
                    "candidate_reads": state.candidate_reads,
                    "candidate_transfers": state.candidate_transfers,
                    "module_sha256": (state.module_digest != [0;32]).then(||hex_lower(&state.module_digest)),
                    "resident":state.resident.map(|r|serde_json::json!({
                        "pid":r.pid,"image":r.image,"request_seq":r.request_seq,
                        "dispatched":r.dispatched,"text_sha256":hex_lower(&r.text_digest),
                    })),
                    "faults": state.faults,
                }),
            };
            return row;
        }
        return serde_json::json!({
            "payload_schema": "storage_reader_observed.v1", "payload_valid": false,
        });
    }
    if event.event_id == KlogEventId::StorageFileCompleted as u32 {
        if event.payload_version == 1
            && let Some(value) =
                kagiroi_proof::storage_file::decode_storage_file_completed_payload_v1(
                    &event.payload,
                )
        {
            return serde_json::json!({
                "payload_schema": "storage_file_completed.v1",
                "request_seq": value.request_seq,
                "channel_generation": value.channel_generation,
                "opcode": value.opcode,
                "byte_len": value.byte_len,
                "attach_receipt_digest": hex_lower(&value.attach_receipt_digest),
                "name_digest": hex_lower(&value.name_digest),
                "payload_digest": hex_lower(&value.payload_digest),
                "save_receipt_digest": hex_lower(&value.save_receipt_digest),
            });
        }
        return serde_json::json!({
            "payload_schema": "storage_file_completed.v1",
            "payload_valid": false,
        });
    }
    if event.event_id == KlogEventId::StorageFileRejected as u32 {
        if event.payload_version == 1
            && let Some(value) = abi::klog2::KlogStorageFileRejectedV1::decode(&event.payload)
        {
            return serde_json::json!({
                "payload_schema": "storage_file_rejected.v1",
                "request_seq": value.request_seq,
                "channel_generation": value.channel_generation,
                "opcode": value.opcode,
                "reason": format!("{:?}", value.reason),
                "reason_code": value.reason as u32,
                "attach_receipt_digest": hex_lower(&value.attach_receipt_digest),
                "name_digest": hex_lower(&value.name_digest),
                "payload_digest": hex_lower(&value.payload_digest),
            });
        }
        return serde_json::json!({
            "payload_schema": "storage_file_rejected.v1",
            "payload_valid": false,
        });
    }
    serde_json::json!({
        "payload_len": event.payload_len,
        "payload_version": event.payload_version,
    })
}

fn build_explain_report(trace: &ParsedTrace, gate: Option<&str>, budget: usize) -> ExplainReport {
    let audit_gate = gate.and_then(Klog2AuditGate::from_gate_str);
    let gate_audit = audit_gate.map(|gate| evaluate_gate_trace(trace, gate));
    let events = filter_render_events(&trace.events, gate, None);
    let event_trace_loss_count = events
        .iter()
        .filter(|event| is_proof_critical_loss_event(event))
        .count();
    let mut verdict = "unknown";
    let mut primary_blocker = "not_applicable".to_string();
    for event in &events {
        if is_proof_critical_loss_event(event) {
            verdict = "invalid";
            primary_blocker = "TRACE_LOSS_PROOF_CRITICAL".to_string();
            break;
        }
        if event.event_id == KlogEventId::GateVerdict as u32 && event.payload.len() >= 16 {
            let v = read_u16(&event.payload, 4);
            let blocker = read_u32(&event.payload, 8);
            match v {
                x if x == GateVerdictCode::Pass as u16 => {
                    if verdict == "unknown" {
                        verdict = "pass";
                    }
                }
                x if x == GateVerdictCode::Invalid as u16 => {
                    verdict = "invalid";
                    primary_blocker = reason_name(blocker).to_string();
                    break;
                }
                x if x == GateVerdictCode::Fail as u16 => {
                    verdict = "fail";
                    primary_blocker = reason_name(blocker).to_string();
                }
                _ => {}
            }
        }
    }
    if verdict == "unknown" && !trace.errors.is_empty() {
        verdict = "invalid";
        primary_blocker = "TRACE_PARSE_ERROR".to_string();
    }
    if let Some(audit) = gate_audit.as_ref() {
        verdict = audit.verdict.as_str();
        primary_blocker = audit.primary_blocker.clone();
    }

    let max_events = (budget / 96).clamp(8, 96);
    let mut causal_chain = events
        .iter()
        .take(max_events)
        .map(|event| CausalEvent {
            event: event.event_name,
            t: event.timestamp_delta,
            actor: event.actor_name,
            entity: format!("entity:{}", event.entity_id),
            correlation_id: event.correlation_id,
            missing: None,
            blocker: if event.event_id == KlogEventId::GateVerdict as u32
                && event.payload.len() >= 16
            {
                Some(reason_name(read_u32(&event.payload, 8)))
            } else {
                None
            },
        })
        .collect::<Vec<_>>();
    if let Some(audit) = gate_audit.as_ref() {
        let remaining = max_events.saturating_sub(causal_chain.len());
        for edge in audit.missing_edges.iter().take(remaining) {
            causal_chain.push(CausalEvent {
                event: edge,
                t: 0,
                actor: "missing",
                entity: "missing".to_string(),
                correlation_id: 0,
                missing: Some(true),
                blocker: None,
            });
        }
    }

    let has_wayland = events.iter().any(|event| {
        matches!(
            event.event_id,
            x if x == KlogEventId::WaylandRegistryBind as u32
                || x == KlogEventId::XdgBound as u32
                || x == KlogEventId::WindowReady as u32
                || x == KlogEventId::PresentableSurfaceReady as u32
        )
    });

    let mut minimal_files = Vec::new();
    if audit_gate.is_some() || has_wayland {
        minimal_files.push("libraryOS/displayos/src/session/mod.rs");
        minimal_files.push("libraryOS/displayos/src/runtime/tasks/wayland_runtime/core.rs");
    }
    if audit_gate.is_some() {
        minimal_files.push("kernel/src/ipc/resident_channel.rs");
    }
    if minimal_files.is_empty() {
        minimal_files.push("xtask/src/cmd/klog2.rs");
    }

    let mut not_suspected = Vec::new();
    if !has_wayland && audit_gate.is_none() {
        not_suspected.push("wayland");
    }
    let next_probe_events = if let Some(audit) = gate_audit.as_ref() {
        if audit.missing_edges.is_empty() {
            PRESENTABLE_SURFACE_EDGES.to_vec()
        } else {
            audit.missing_edges.clone()
        }
    } else {
        vec![
            "ConfigureSent",
            "AckConfigureSeen",
            "CommitAfterAckSeen",
            "WindowReady",
            "GateVerdict",
            "TraceLoss",
        ]
    };
    let gate_name = audit_gate
        .map(Klog2AuditGate::as_str)
        .or(gate)
        .unwrap_or("wayland.presentable_surface.v1");

    ExplainReport {
        schema: "kagiroi.klog2.ai_summary.v1",
        verdict: verdict.to_string(),
        primary_blocker,
        trace_loss_count: gate_audit
            .as_ref()
            .map(|audit| audit.trace_loss_count)
            .unwrap_or(event_trace_loss_count),
        event_count: trace.events.len(),
        causal_chain,
        not_suspected,
        minimal_files_to_inspect: minimal_files,
        next_probe: NextProbe {
            enable_events: next_probe_events,
            run: format!(
                "cargo run --package xtask -- logs explain --input out/trace/episode-001 --gate {gate_name} --json-out out/review/ai-summary.json"
            ),
        },
    }
}

fn is_rotation_loss_event(event: &ParsedEvent) -> bool {
    if event.event_id != KlogEventId::RingSnapshotBoundary as u32 {
        return false;
    }
    if event.payload.len() < 40 {
        return true;
    }
    read_u32(&event.payload, 24) > 0
        || read_u32(&event.payload, 32) == ReasonCode::ChunkRotationLoss as u32
}

fn is_artifact_transport_invalidation_event(event: &ParsedEvent) -> bool {
    event.event_id == KlogEventId::ArtifactStreamInvalidated as u32
        || event.event_id == KlogEventId::ArtifactAckRejected as u32
        || is_network_transport_loss_event_id(event.event_id)
}

fn is_proof_critical_loss_event(event: &ParsedEvent) -> bool {
    event.event_id == KlogEventId::TraceLoss as u32
        || is_rotation_loss_event(event)
        || is_artifact_transport_invalidation_event(event)
}

fn is_network_transport_loss_event_id(event_id: u32) -> bool {
    matches!(
        event_id,
        x if x == KlogEventId::NetworkTransportLossObserved as u32
            || x == KlogEventId::NetworkSocketRxQueueOverflow as u32
            || x == KlogEventId::NetworkSocketDatagramDropped as u32
    )
}

fn is_presentable_surface_ready_event_id(event_id: u32) -> bool {
    event_id == KlogEventId::PresentableSurfaceReady as u32
        || event_id == KlogEventId::WindowReady as u32
}

fn is_presentable_surface_process_payload_event_id(event_id: u32) -> bool {
    event_id == KlogEventId::WaylandRuntimeObserved as u32
        || event_id == KlogEventId::WaylandClientAttached as u32
        || event_id == KlogEventId::XdgGlobalFlushed as u32
        || event_id == KlogEventId::ClientReadAfterXdgGlobal as u32
        || event_id == KlogEventId::XdgRegistryBindIntentObserved as u32
        || event_id == KlogEventId::KernelWriteAfterXdgBindIntent as u32
        || event_id == KlogEventId::GetXdgSurfaceIntentObserved as u32
        || event_id == KlogEventId::KernelWriteGetXdgSurface as u32
        || event_id == KlogEventId::GetToplevelIntentObserved as u32
        || event_id == KlogEventId::KernelWriteGetToplevel as u32
        || event_id == KlogEventId::ConfigureReadObserved as u32
        || event_id == KlogEventId::ConfigureDispatchObserved as u32
        || event_id == KlogEventId::AckConfigureIntentObserved as u32
        || event_id == KlogEventId::AckConfigureOutboundQueued as u32
        || event_id == KlogEventId::AckConfigureFlushIntent as u32
        || event_id == KlogEventId::KernelWriteAckConfigure as u32
        || event_id == KlogEventId::WaylandFdPolloutReady as u32
        || event_id == KlogEventId::WaylandFdOmittedFromPpoll as u32
        || event_id == KlogEventId::KernelReventsMissingForRequestedPollout as u32
        || event_id == KlogEventId::FdIdentityMismatch as u32
        || event_id == KlogEventId::WriterCandidateSelected as u32
        || event_id == KlogEventId::WriterCandidateStarved as u32
        || event_id == KlogEventId::WriterCandidateBlockedOnFutex as u32
}

fn audit_gate_report(input: &Path, gate: Klog2AuditGate) -> Result<Klog2GateAuditReport> {
    let trace = parse_trace(input)?;
    Ok(evaluate_gate_trace(&trace, gate))
}

#[derive(Debug, Default)]
struct ArtifactPublishedChunk {
    total_len: u32,
    published_end: u32,
    payload_digest: String,
    frame_count: u32,
    duplicate_count: u32,
    digest_conflict_count: u32,
    bounds_invalid_count: u32,
}

#[derive(Debug, Default)]
struct ArtifactStreamTrack {
    stream_id: String,
    producer_id: u32,
    producer_kind: Option<u16>,
    ring_base_res_id: Option<u32>,
    ring_len: Option<u32>,
    doorbell_res_id: Option<u32>,
    ack_doorbell_res_id: Option<u32>,
    max_inflight_chunks: Option<u16>,
    max_fragment_bytes: Option<u16>,
    xchan2_lane: Option<u16>,
    xchan2_ring_magic: Option<u32>,
    xchan2_ring_version: Option<u32>,
    opened: bool,
    descriptor_verified: bool,
    completed_count: u32,
    invalidated_count: u32,
    ack_rejected_count: u32,
    ack_digest_mismatch_count: u32,
    ack_regressing_offset_count: u32,
    ack_without_chunk_count: u32,
    descriptor_digest_mismatch_count: u32,
    descriptor_identity_mismatch_count: u32,
    chunk_seq_start: Option<u64>,
    descriptor_digest: Option<String>,
    chunks: BTreeMap<u64, ArtifactPublishedChunk>,
    acked_chunks: BTreeSet<u64>,
    opened_event_index: Option<usize>,
    completed_event_index: Option<usize>,
    invalidated_event_index: Option<usize>,
}

#[derive(Debug)]
struct NetworkTransportLossPoint {
    event_index: usize,
    event_id: u32,
}

struct ArtifactDescriptorFields {
    stream_id: String,
    producer_id: u32,
    producer_kind: u16,
    ring_base_res_id: u32,
    ring_len: u32,
    doorbell_res_id: u32,
    ack_doorbell_res_id: u32,
    chunk_seq_start: u64,
    max_inflight_chunks: u16,
    max_fragment_bytes: u16,
    xchan2_lane: u16,
    xchan2_ring_magic: u32,
    xchan2_ring_version: u32,
    descriptor_digest_matches: bool,
    descriptor_identity_matches: bool,
    descriptor_digest: String,
}

struct ArtifactChunkFields {
    stream_id: String,
    producer_id: u32,
    chunk_seq: u64,
    offset: u32,
    len: u32,
    total_len: u32,
    payload_digest: String,
}

struct ArtifactAckFields {
    stream_id: String,
    producer_id: u32,
    chunk_seq: u64,
    committed_offset: u32,
    payload_digest: String,
}

fn build_artifact_stream_report(trace: &ParsedTrace) -> serde_json::Value {
    let mut streams: BTreeMap<(String, u32), ArtifactStreamTrack> = BTreeMap::new();
    let mut network_transport_loss_points = Vec::<NetworkTransportLossPoint>::new();
    let mut artifact_event_count = 0u32;

    for (event_index, event) in trace.events.iter().enumerate() {
        match event.event_id {
            x if x == KlogEventId::ArtifactStreamOpened as u32
                || x == KlogEventId::ArtifactStreamDescriptorVerified as u32 =>
            {
                let Some(fields) = artifact_descriptor_fields(event) else {
                    continue;
                };
                artifact_event_count = artifact_event_count.saturating_add(1);
                let track = artifact_track_mut(&mut streams, &fields.stream_id, fields.producer_id);
                track.producer_kind = Some(fields.producer_kind);
                track.ring_base_res_id = Some(fields.ring_base_res_id);
                track.ring_len = Some(fields.ring_len);
                track.doorbell_res_id = Some(fields.doorbell_res_id);
                track.ack_doorbell_res_id = Some(fields.ack_doorbell_res_id);
                track.max_inflight_chunks = Some(fields.max_inflight_chunks);
                track.max_fragment_bytes = Some(fields.max_fragment_bytes);
                track.xchan2_lane = Some(fields.xchan2_lane);
                track.xchan2_ring_magic = Some(fields.xchan2_ring_magic);
                track.xchan2_ring_version = Some(fields.xchan2_ring_version);
                track.chunk_seq_start = Some(fields.chunk_seq_start);
                track.descriptor_digest = Some(fields.descriptor_digest);
                if !fields.descriptor_digest_matches {
                    track.descriptor_digest_mismatch_count =
                        track.descriptor_digest_mismatch_count.saturating_add(1);
                }
                if !fields.descriptor_identity_matches {
                    track.descriptor_identity_mismatch_count =
                        track.descriptor_identity_mismatch_count.saturating_add(1);
                }
                if event.event_id == KlogEventId::ArtifactStreamOpened as u32 {
                    track.opened = true;
                    track.opened_event_index.get_or_insert(event_index);
                } else {
                    track.descriptor_verified = true;
                }
            }
            x if x == KlogEventId::ArtifactChunkPublished as u32 => {
                let Some(fields) = artifact_chunk_fields(event) else {
                    continue;
                };
                artifact_event_count = artifact_event_count.saturating_add(1);
                let track = artifact_track_mut(&mut streams, &fields.stream_id, fields.producer_id);
                let chunk = track.chunks.entry(fields.chunk_seq).or_insert_with(|| {
                    ArtifactPublishedChunk {
                        total_len: fields.total_len,
                        payload_digest: fields.payload_digest.clone(),
                        ..ArtifactPublishedChunk::default()
                    }
                });
                if chunk.frame_count > 0 {
                    chunk.duplicate_count = chunk.duplicate_count.saturating_add(1);
                }
                if chunk.payload_digest != fields.payload_digest {
                    chunk.digest_conflict_count = chunk.digest_conflict_count.saturating_add(1);
                }
                let frame_end = fields.offset.checked_add(fields.len);
                if frame_end.map(|end| end > fields.total_len).unwrap_or(true) {
                    chunk.bounds_invalid_count = chunk.bounds_invalid_count.saturating_add(1);
                }
                chunk.total_len = chunk.total_len.max(fields.total_len);
                chunk.published_end = chunk
                    .published_end
                    .max(fields.offset.saturating_add(fields.len));
                chunk.frame_count = chunk.frame_count.saturating_add(1);
            }
            x if x == KlogEventId::ArtifactChunkAcked as u32
                || x == KlogEventId::ArtifactAckRejected as u32
                || x == KlogEventId::ArtifactStreamCompleted as u32
                || x == KlogEventId::ArtifactStreamInvalidated as u32 =>
            {
                let Some(fields) = artifact_ack_fields(event) else {
                    continue;
                };
                artifact_event_count = artifact_event_count.saturating_add(1);
                let track = artifact_track_mut(&mut streams, &fields.stream_id, fields.producer_id);
                if event.event_id == KlogEventId::ArtifactAckRejected as u32 {
                    track.ack_rejected_count = track.ack_rejected_count.saturating_add(1);
                }
                if event.event_id == KlogEventId::ArtifactStreamInvalidated as u32 {
                    track.invalidated_count = track.invalidated_count.saturating_add(1);
                    track.invalidated_event_index.get_or_insert(event_index);
                }
                if event.event_id == KlogEventId::ArtifactStreamCompleted as u32 {
                    track.completed_count = track.completed_count.saturating_add(1);
                    track.completed_event_index.get_or_insert(event_index);
                }
                if event.event_id == KlogEventId::ArtifactChunkAcked as u32 {
                    if let Some(chunk) = track.chunks.get(&fields.chunk_seq) {
                        if chunk.payload_digest != fields.payload_digest {
                            track.ack_digest_mismatch_count =
                                track.ack_digest_mismatch_count.saturating_add(1);
                        } else if fields.committed_offset >= chunk.total_len {
                            track.acked_chunks.insert(fields.chunk_seq);
                        } else {
                            track.ack_regressing_offset_count =
                                track.ack_regressing_offset_count.saturating_add(1);
                        }
                    } else {
                        track.ack_without_chunk_count =
                            track.ack_without_chunk_count.saturating_add(1);
                    }
                }
            }
            x if is_network_transport_loss_event_id(x) => {
                artifact_event_count = artifact_event_count.saturating_add(1);
                network_transport_loss_points.push(NetworkTransportLossPoint {
                    event_index,
                    event_id: x,
                });
            }
            _ => {}
        }
    }

    let network_transport_loss_total_count =
        network_transport_loss_points.len().min(u32::MAX as usize) as u32;
    let network_transport_loss_count = network_transport_loss_points
        .iter()
        .filter(|loss| {
            streams
                .values()
                .any(|track| artifact_loss_overlaps_stream(track, loss.event_index))
        })
        .count()
        .min(u32::MAX as usize) as u32;
    let network_transport_loss_outside_stream_count =
        network_transport_loss_total_count.saturating_sub(network_transport_loss_count);
    let network_transport_loss_events = network_transport_loss_points
        .iter()
        .map(|loss| {
            serde_json::json!({
                "event_index": loss.event_index,
                "event": event_name(loss.event_id),
                "overlaps_artifact_stream": streams
                    .values()
                    .any(|track| artifact_loss_overlaps_stream(track, loss.event_index)),
            })
        })
        .collect::<Vec<_>>();

    let mut stream_values = Vec::new();
    let mut missing_ack_count = 0u32;
    let mut incomplete_chunk_count = 0u32;
    let mut sequence_gap_count = 0u32;
    let mut duplicate_chunk_count = 0u32;
    let mut digest_mismatch_count = 0u32;
    let mut frame_bounds_invalid_count = 0u32;
    let mut ack_regressing_offset_count = 0u32;
    let mut ack_without_chunk_count = 0u32;
    let mut stream_invalidated_count = 0u32;
    let mut ack_rejected_count = 0u32;
    let mut descriptor_missing_count = 0u32;
    let mut descriptor_digest_mismatch_count = 0u32;
    let mut descriptor_identity_mismatch_count = 0u32;
    let mut stream_not_completed_count = 0u32;
    let mut chunks_received = 0u32;
    let mut host_acks_sent = 0u32;

    for track in streams.values() {
        let missing_ack_chunks = track
            .chunks
            .keys()
            .filter(|seq| !track.acked_chunks.contains(seq))
            .copied()
            .collect::<Vec<_>>();
        let incomplete_chunks = track
            .chunks
            .iter()
            .filter_map(|(seq, chunk)| (chunk.published_end < chunk.total_len).then_some(*seq))
            .collect::<Vec<_>>();
        let stream_sequence_gap_count = artifact_stream_sequence_gap_count(track);
        let stream_duplicate_count = track
            .chunks
            .values()
            .map(|chunk| chunk.duplicate_count)
            .sum::<u32>();
        let stream_digest_mismatch_count = track.ack_digest_mismatch_count
            + track
                .chunks
                .values()
                .map(|chunk| chunk.digest_conflict_count)
                .sum::<u32>();
        let stream_frame_bounds_invalid_count = track
            .chunks
            .values()
            .map(|chunk| chunk.bounds_invalid_count)
            .sum::<u32>();
        let descriptor_missing = !track.opened || !track.descriptor_verified;
        let stream_not_completed = track.completed_count == 0;
        let stream_chunks_received = track.chunks.len() as u32;
        let stream_host_acks_sent = track.acked_chunks.len() as u32;

        missing_ack_count = missing_ack_count.saturating_add(missing_ack_chunks.len() as u32);
        incomplete_chunk_count =
            incomplete_chunk_count.saturating_add(incomplete_chunks.len() as u32);
        sequence_gap_count = sequence_gap_count.saturating_add(stream_sequence_gap_count);
        duplicate_chunk_count = duplicate_chunk_count.saturating_add(stream_duplicate_count);
        digest_mismatch_count = digest_mismatch_count.saturating_add(stream_digest_mismatch_count);
        frame_bounds_invalid_count =
            frame_bounds_invalid_count.saturating_add(stream_frame_bounds_invalid_count);
        ack_regressing_offset_count =
            ack_regressing_offset_count.saturating_add(track.ack_regressing_offset_count);
        ack_without_chunk_count =
            ack_without_chunk_count.saturating_add(track.ack_without_chunk_count);
        stream_invalidated_count = stream_invalidated_count.saturating_add(track.invalidated_count);
        ack_rejected_count = ack_rejected_count.saturating_add(track.ack_rejected_count);
        descriptor_missing_count =
            descriptor_missing_count.saturating_add(u32::from(descriptor_missing));
        descriptor_digest_mismatch_count =
            descriptor_digest_mismatch_count.saturating_add(track.descriptor_digest_mismatch_count);
        descriptor_identity_mismatch_count = descriptor_identity_mismatch_count
            .saturating_add(track.descriptor_identity_mismatch_count);
        stream_not_completed_count =
            stream_not_completed_count.saturating_add(u32::from(stream_not_completed));
        chunks_received = chunks_received.saturating_add(stream_chunks_received);
        host_acks_sent = host_acks_sent.saturating_add(stream_host_acks_sent);

        stream_values.push(serde_json::json!({
            "stream_id": track.stream_id,
            "producer_id": track.producer_id,
            "producer_kind": track.producer_kind,
            "ring_base_res_id": track.ring_base_res_id,
            "ring_len": track.ring_len,
            "doorbell_res_id": track.doorbell_res_id,
            "ack_doorbell_res_id": track.ack_doorbell_res_id,
            "max_inflight_chunks": track.max_inflight_chunks,
            "max_fragment_bytes": track.max_fragment_bytes,
            "xchan2_lane": track.xchan2_lane,
            "xchan2_ring_magic": track.xchan2_ring_magic,
            "xchan2_ring_version": track.xchan2_ring_version,
            "opened": track.opened,
            "descriptor_verified": track.descriptor_verified,
            "descriptor_digest": track.descriptor_digest,
            "descriptor_digest_mismatch_count": track.descriptor_digest_mismatch_count,
            "descriptor_identity_mismatch_count": track.descriptor_identity_mismatch_count,
            "chunk_seq_start": track.chunk_seq_start,
            "chunks_published": track.chunks.len(),
            "chunks_acked": track.acked_chunks.len(),
            "chunks_received": stream_chunks_received,
            "host_acks_sent": stream_host_acks_sent,
            "missing_ack_chunks": missing_ack_chunks,
            "incomplete_chunks": incomplete_chunks,
            "sequence_gap_count": stream_sequence_gap_count,
            "sequence_gaps": stream_sequence_gap_count,
            "duplicate_chunk_count": stream_duplicate_count,
            "duplicates": stream_duplicate_count,
            "digest_mismatch_count": stream_digest_mismatch_count,
            "digest_mismatches": stream_digest_mismatch_count,
            "frame_bounds_invalid_count": stream_frame_bounds_invalid_count,
            "ack_regressing_offset_count": track.ack_regressing_offset_count,
            "ack_without_chunk_count": track.ack_without_chunk_count,
            "ack_rejected_count": track.ack_rejected_count,
            "invalidated_count": track.invalidated_count,
            "completed": !stream_not_completed,
            "complete": !stream_not_completed && missing_ack_chunks.is_empty() && incomplete_chunks.is_empty(),
            "completed_count": track.completed_count,
            "opened_event_index": track.opened_event_index,
            "terminal_event_index": track.completed_event_index.or(track.invalidated_event_index),
        }));
    }

    let (verdict, primary_reason) = if !trace.errors.is_empty() {
        ("invalid", "KLOG2_PARSE_ERROR")
    } else if streams.is_empty() {
        ("invalid", "ARTIFACT_STREAM_MISSING")
    } else if network_transport_loss_count > 0 {
        ("invalid", "NETWORK_TRANSPORT_LOSS_OBSERVED")
    } else if stream_invalidated_count > 0 {
        ("invalid", "ARTIFACT_STREAM_INVALIDATED")
    } else if ack_rejected_count > 0 {
        ("invalid", "ARTIFACT_ACK_REJECTED")
    } else if descriptor_missing_count > 0 {
        ("invalid", "ARTIFACT_DESCRIPTOR_MISSING")
    } else if descriptor_identity_mismatch_count > 0 {
        ("invalid", "ARTIFACT_DESCRIPTOR_IDENTITY_MISMATCH")
    } else if descriptor_digest_mismatch_count > 0 {
        ("invalid", "ARTIFACT_DESCRIPTOR_DIGEST_MISMATCH")
    } else if digest_mismatch_count > 0 {
        ("invalid", "ARTIFACT_DIGEST_MISMATCH")
    } else if frame_bounds_invalid_count > 0 {
        ("invalid", "ARTIFACT_FRAME_BOUNDS_INVALID")
    } else if sequence_gap_count > 0 {
        ("invalid", "ARTIFACT_SEQUENCE_GAP")
    } else if incomplete_chunk_count > 0 {
        ("invalid", "ARTIFACT_CHUNK_INCOMPLETE")
    } else if ack_regressing_offset_count > 0 {
        ("invalid", "ARTIFACT_ACK_REGRESSING_OFFSET")
    } else if missing_ack_count > 0 {
        ("invalid", "ARTIFACT_ACK_MISSING")
    } else if ack_without_chunk_count > 0 {
        ("invalid", "ARTIFACT_ACK_WITHOUT_CHUNK")
    } else if stream_not_completed_count > 0 {
        ("invalid", "ARTIFACT_STREAM_NOT_COMPLETED")
    } else if chunks_received == 0 {
        ("invalid", "ARTIFACT_CHUNK_MISSING")
    } else {
        ("pass", "not_applicable")
    };

    serde_json::json!({
      "schema": "kagiroi.klog2.artifact_stream_report.v1",
      "source": "xchan2.artifact_stream",
      "contract": "klog2.artifact_stream.v1",
      "acceptance_eligible": verdict == "pass",
      "verdict": verdict,
      "primary_reason": primary_reason,
      "artifact_event_count": artifact_event_count,
      "stream_count": streams.len(),
      "chunks_received": chunks_received,
      "chunks_missing": missing_ack_count.saturating_add(incomplete_chunk_count),
      "duplicates": duplicate_chunk_count,
      "digest_mismatches": digest_mismatch_count,
      "frame_bounds_invalid_count": frame_bounds_invalid_count,
      "sequence_gaps": sequence_gap_count,
      "host_acks_sent": host_acks_sent,
      "complete": verdict == "pass",
      "network_transport_loss_count": network_transport_loss_count,
      "network_transport_loss_overlap_count": network_transport_loss_count,
      "network_transport_loss_total_count": network_transport_loss_total_count,
      "network_transport_loss_outside_stream_count": network_transport_loss_outside_stream_count,
      "network_transport_loss_events": network_transport_loss_events,
      "stream_invalidated_count": stream_invalidated_count,
      "ack_rejected_count": ack_rejected_count,
      "descriptor_missing_count": descriptor_missing_count,
      "ack_regressing_offset_count": ack_regressing_offset_count,
      "descriptor_identity_mismatch_count": descriptor_identity_mismatch_count,
      "descriptor_digest_mismatch_count": descriptor_digest_mismatch_count,
      "sequence_gap_count": sequence_gap_count,
      "duplicate_chunk_count": duplicate_chunk_count,
      "digest_mismatch_count": digest_mismatch_count,
      "incomplete_chunk_count": incomplete_chunk_count,
      "missing_ack_count": missing_ack_count,
      "ack_without_chunk_count": ack_without_chunk_count,
      "stream_not_completed_count": stream_not_completed_count,
      "parse_errors": trace.errors,
      "streams": stream_values,
    })
}

fn artifact_track_mut<'a>(
    streams: &'a mut BTreeMap<(String, u32), ArtifactStreamTrack>,
    stream_id: &str,
    producer_id: u32,
) -> &'a mut ArtifactStreamTrack {
    streams
        .entry((stream_id.to_string(), producer_id))
        .or_insert_with(|| ArtifactStreamTrack {
            stream_id: stream_id.to_string(),
            producer_id,
            ..ArtifactStreamTrack::default()
        })
}

fn artifact_descriptor_fields(event: &ParsedEvent) -> Option<ArtifactDescriptorFields> {
    (event.payload.len() >= 104).then(|| {
        let xchan2_lane = read_u16(&event.payload, 60);
        let xchan2_reserved = read_u16(&event.payload, 62);
        let xchan2_ring_magic = read_u32(&event.payload, 64);
        let xchan2_ring_version = read_u32(&event.payload, 68);
        let actual_digest = artifact_descriptor_digest_from_payload(&event.payload)
            .map(|digest| hex_lower(&digest))
            .unwrap_or_default();
        let descriptor_digest = hex_lower(&event.payload[72..104]);
        ArtifactDescriptorFields {
            stream_id: hex_lower(&event.payload[4..20]),
            producer_id: read_u32(&event.payload, 20),
            producer_kind: read_u16(&event.payload, 24),
            ring_base_res_id: read_u32(&event.payload, 32),
            ring_len: read_u32(&event.payload, 36),
            doorbell_res_id: read_u32(&event.payload, 40),
            ack_doorbell_res_id: read_u32(&event.payload, 44),
            chunk_seq_start: read_u64(&event.payload, 48),
            max_inflight_chunks: read_u16(&event.payload, 56),
            max_fragment_bytes: read_u16(&event.payload, 58),
            xchan2_lane,
            xchan2_ring_magic,
            xchan2_ring_version,
            descriptor_digest_matches: descriptor_digest == actual_digest,
            descriptor_identity_matches: xchan2_lane == XChan2LaneId::ArtifactStream.as_raw()
                && xchan2_reserved == 0
                && xchan2_ring_magic == KLOG2_ARTIFACT_STREAM_RING_MAGIC
                && xchan2_ring_version == KLOG2_ARTIFACT_STREAM_RING_VERSION_V1,
            descriptor_digest,
        }
    })
}

fn artifact_descriptor_digest_from_payload(payload: &[u8]) -> Option<[u8; 32]> {
    if payload.len() < 104 {
        return None;
    }
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.artifact_stream.descriptor.v1\0");
    hasher.update(&payload[0..2]);
    hasher.update(&payload[2..4]);
    hasher.update(&payload[4..20]);
    hasher.update(&payload[20..24]);
    hasher.update(&payload[24..26]);
    hasher.update(&payload[28..32]);
    hasher.update(&payload[32..36]);
    hasher.update(&payload[36..40]);
    hasher.update(&payload[40..44]);
    hasher.update(&payload[44..48]);
    hasher.update(&payload[48..56]);
    hasher.update(&payload[56..58]);
    hasher.update(&payload[58..60]);
    hasher.update(&payload[60..62]);
    hasher.update(&payload[62..64]);
    hasher.update(&payload[64..68]);
    hasher.update(&payload[68..72]);
    let digest = hasher.finalize();
    let mut bytes = [0u8; 32];
    bytes.copy_from_slice(&digest[..]);
    Some(bytes)
}

fn artifact_chunk_fields(event: &ParsedEvent) -> Option<ArtifactChunkFields> {
    (event.payload.len() >= 96).then(|| ArtifactChunkFields {
        stream_id: hex_lower(&event.payload[0..16]),
        producer_id: read_u32(&event.payload, 16),
        chunk_seq: read_u64(&event.payload, 24),
        offset: read_u32(&event.payload, 32),
        len: read_u32(&event.payload, 36),
        total_len: read_u32(&event.payload, 40),
        payload_digest: hex_lower(&event.payload[64..96]),
    })
}

fn artifact_ack_fields(event: &ParsedEvent) -> Option<ArtifactAckFields> {
    (event.payload.len() >= 80).then(|| ArtifactAckFields {
        stream_id: hex_lower(&event.payload[0..16]),
        producer_id: read_u32(&event.payload, 16),
        chunk_seq: read_u64(&event.payload, 24),
        committed_offset: read_u32(&event.payload, 32),
        payload_digest: hex_lower(&event.payload[36..68]),
    })
}

fn copy_16(input: &[u8]) -> [u8; 16] {
    let mut out = [0u8; 16];
    out.copy_from_slice(&input[..16]);
    out
}

fn copy_32(input: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    out.copy_from_slice(&input[..32]);
    out
}

fn artifact_stream_sequence_gap_count(track: &ArtifactStreamTrack) -> u32 {
    let mut iter = track.chunks.keys().copied();
    let Some(first) = iter.next() else {
        return 0;
    };
    let mut expected = track.chunk_seq_start.unwrap_or(first);
    let mut gaps = 0u32;
    for seq in std::iter::once(first).chain(iter) {
        if seq > expected {
            gaps = gaps.saturating_add((seq - expected).min(u32::MAX as u64) as u32);
        }
        expected = seq.saturating_add(1);
    }
    gaps
}

fn artifact_loss_overlaps_stream(track: &ArtifactStreamTrack, loss_event_index: usize) -> bool {
    let Some(opened_event_index) = track.opened_event_index else {
        return false;
    };
    let terminal_event_index = track
        .completed_event_index
        .or(track.invalidated_event_index)
        .unwrap_or(usize::MAX);
    opened_event_index <= loss_event_index && loss_event_index <= terminal_event_index
}

fn evaluate_gate_trace(trace: &ParsedTrace, gate: Klog2AuditGate) -> Klog2GateAuditReport {
    let mut evidence = evidence_graph_from_trace(trace).evaluate_presentable_surface();
    let whole_trace_loss_count = evidence.trace_loss_count;
    let mut segment_source = None;
    let mut segment_start_event = None;
    if let Some(segment_trace) = presentable_surface_post_loss_replay_segment_trace(trace) {
        let segment_evidence =
            evidence_graph_from_trace(&segment_trace).evaluate_presentable_surface();
        if segment_evidence.verdict.as_str() == "pass" && segment_evidence.trace_loss_count == 0 {
            evidence = segment_evidence;
            segment_source = Some("post_loss_replay_segment");
            segment_start_event = Some("DisplaySessionCreated");
        }
    }
    let gate_blockers = trace
        .events
        .iter()
        .filter(|event| event.event_id == KlogEventId::GateVerdict as u32)
        .filter_map(gate_verdict_blocker)
        .collect::<Vec<_>>();

    let mut blockers = Vec::new();
    let (verdict, primary_blocker) = if !trace.errors.is_empty() {
        ("invalid".to_string(), "KLOG2_PARSE_ERROR".to_string())
    } else if let Some((verdict, blocker)) = gate_blockers
        .iter()
        .find(|(verdict, _)| *verdict == "invalid" || *verdict == "fail")
    {
        ((*verdict).to_string(), (*blocker).to_string())
    } else {
        (
            evidence.verdict.as_str().to_string(),
            evidence.primary_blocker.clone(),
        )
    };

    if primary_blocker != "not_applicable" {
        blockers.push(primary_blocker.clone());
    }
    for blocker in evidence.blockers {
        if blocker != "not_applicable" && !blockers.iter().any(|existing| existing == &blocker) {
            blockers.push(blocker);
        }
    }
    for (_, blocker) in gate_blockers {
        if blocker != "not_applicable" && !blockers.iter().any(|existing| existing == blocker) {
            blockers.push(blocker.to_string());
        }
    }

    Klog2GateAuditReport {
        schema: "kagiroi.klog2.gate_audit.v1",
        gate: gate.as_str(),
        verdict,
        primary_blocker,
        blockers,
        trace_loss_count: evidence.trace_loss_count,
        full_trace_loss_count: segment_source.map(|_| whole_trace_loss_count),
        segment_source,
        segment_start_event,
        event_count: trace.events.len(),
        observed_edges: evidence.observed_edges,
        observed_edge_provenance: evidence
            .observed_edge_provenance
            .into_iter()
            .map(klog2_observed_edge_report)
            .collect(),
        missing_edges: evidence.missing_edges,
        parse_errors: trace.errors.clone(),
        input_files: trace.input_files.clone(),
    }
}

fn presentable_surface_post_loss_replay_segment_trace(trace: &ParsedTrace) -> Option<ParsedTrace> {
    if !trace.errors.is_empty() {
        return None;
    }
    let loss_index = trace
        .events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| {
            presentable_surface_replay_segment_loss_boundary(event).then_some(index)
        })
        .last()?;
    let start_index = trace
        .events
        .iter()
        .enumerate()
        .skip(loss_index.saturating_add(1))
        .find_map(|(index, event)| {
            (event.event_id == KlogEventId::DisplaySessionCreated as u32).then_some(index)
        })?;
    let events = trace.events[start_index..].to_vec();
    if events.is_empty() {
        return None;
    }
    let chunk_keys = events
        .iter()
        .map(|event| (event.producer_id, event.chunk_seq))
        .collect::<std::collections::BTreeSet<_>>();
    let chunks = trace
        .chunks
        .iter()
        .filter(|chunk| chunk_keys.contains(&(chunk.producer_id, chunk.chunk_seq)))
        .cloned()
        .collect::<Vec<_>>();
    Some(ParsedTrace {
        input_files: trace.input_files.clone(),
        chunks,
        events,
        errors: Vec::new(),
    })
}

fn presentable_surface_replay_segment_loss_boundary(event: &ParsedEvent) -> bool {
    event.event_id == KlogEventId::TraceLoss as u32
        || event.event_id == KlogEventId::RingSnapshotBoundary as u32
}

fn klog2_observed_edge_report(edge: ObservedEdge) -> Klog2ObservedEdgeReport {
    Klog2ObservedEdgeReport {
        name: edge.name,
        provenance: edge.provenance.as_str(),
    }
}

fn evidence_graph_from_trace(trace: &ParsedTrace) -> EvidenceGraph {
    EvidenceGraph::from_events(
        trace
            .events
            .iter()
            .enumerate()
            .map(|(order, event)| {
                EvidenceEvent::new(EvidenceEventInput {
                    event_id: event.event_id,
                    actor_id: event.actor_id,
                    entity_id: event.entity_id,
                    correlation_id: event.correlation_id,
                    timestamp_delta: event.timestamp_delta,
                    order_key: ((order as u64) << 32) | ((event.offset as u64) & 0xffff_ffff),
                    aux: event.aux,
                    event_class: event_class_raw(event.event_id),
                    payload: event.payload.clone(),
                })
                .with_source_order(
                    event.producer_id,
                    event.chunk_seq,
                    event.offset as u64,
                )
            })
            .collect(),
    )
}

fn event_class_raw(event_id: u32) -> u8 {
    match event_class_of(event_id) {
        EventClass::Proof => EventClass::Proof as u8,
        EventClass::Diagnostic => EventClass::Diagnostic as u8,
        EventClass::Perf => EventClass::Perf as u8,
        EventClass::Emergency => EventClass::Emergency as u8,
    }
}

/// The steps of a presentable surface, in order.
const PRESENTABLE_SURFACE_EDGES: &[&str] = &[
    "WaylandGlobalAdvertised",
    "WaylandRegistryBind",
    "XdgBound",
    "GetXdgSurface",
    "GetToplevel",
    "ConfigureSent",
    "ConfigureReadObserved",
    "ConfigureDispatchObserved",
    "AckConfigureIntentObserved",
    "AckConfigureOutboundQueued",
    "AckConfigureFlushIntent",
    "KernelWriteAckConfigure",
    "ServerDecodedAckConfigure",
    "AckConfigureSeen",
    "CommitAfterAckSeen",
    "PresentableSurfaceReady",
];

fn gate_verdict_blocker(event: &ParsedEvent) -> Option<(&'static str, &'static str)> {
    if event.payload.len() < 16 {
        return Some(("invalid", "PAYLOAD_SIZE_MISMATCH"));
    }
    let verdict = verdict_name(read_u16(&event.payload, 4));
    let blocker = reason_name(read_u32(&event.payload, 8));
    if verdict == "pass" {
        Some(("pass", "not_applicable"))
    } else {
        Some((verdict, blocker))
    }
}

#[derive(Debug, Clone)]
enum Predicate {
    Event(String),
    Actor(String),
    Class(String),
    Entity(u32),
    Correlation(u64),
}

impl Predicate {
    fn matches(&self, event: &ParsedEvent) -> bool {
        match self {
            Predicate::Event(value) => {
                event.event_name.eq_ignore_ascii_case(value)
                    || parse_number(value).ok() == Some(event.event_id as u64)
            }
            Predicate::Actor(value) => {
                event.actor_name.eq_ignore_ascii_case(value)
                    || parse_number(value).ok() == Some(event.actor_id as u64)
            }
            Predicate::Class(value) => event.event_class.eq_ignore_ascii_case(value),
            Predicate::Entity(value) => event.entity_id == *value,
            Predicate::Correlation(value) => event.correlation_id == *value,
        }
    }
}

fn parse_predicates(expr: &str) -> Result<Vec<Predicate>> {
    let mut predicates = Vec::new();
    for part in expr.split("&&") {
        let part = part.trim();
        let Some((key, value)) = part.split_once('=') else {
            bail!("unsupported predicate: {part}");
        };
        let key = key.trim();
        let value = value.trim().trim_matches('"').trim_matches('\'');
        let predicate = match key {
            "event" => Predicate::Event(value.to_string()),
            "actor" => Predicate::Actor(value.to_string()),
            "class" => Predicate::Class(value.to_string()),
            "entity" => Predicate::Entity(parse_entity(value)?),
            "corr" | "correlation" | "correlation_id" => {
                Predicate::Correlation(parse_number(value)?)
            }
            _ => bail!("unsupported predicate key: {key}"),
        };
        predicates.push(predicate);
    }
    Ok(predicates)
}

fn parse_entity(value: &str) -> Result<u32> {
    let raw = value.split_once(':').map(|(_, v)| v).unwrap_or(value);
    Ok(parse_number(raw)? as u32)
}

fn parse_number(value: &str) -> Result<u64> {
    if let Some(hex) = value.strip_prefix("0x") {
        Ok(u64::from_str_radix(hex, 16)?)
    } else {
        Ok(value.parse::<u64>()?)
    }
}

fn registry_events() -> Vec<(u32, &'static str)> {
    vec![
        (KlogEventId::BootStage as u32, "kernel"),
        (KlogEventId::CapabilityGrant as u32, "kernel"),
        (KlogEventId::CapabilityReject as u32, "kernel"),
        (KlogEventId::SpawnPlanCreated as u32, "orchestrator"),
        (KlogEventId::ProcessCreated as u32, "orchestrator"),
        (KlogEventId::AppLifecycle as u32, "displayos"),
        (KlogEventId::DisplaySessionCreated as u32, "displayos"),
        (KlogEventId::SurfaceCreated as u32, "displayos"),
        (KlogEventId::WindowRoleAssigned as u32, "displayos"),
        (KlogEventId::ConfigureSent as u32, "displayos"),
        (KlogEventId::ConfigureReadObserved as u32, "displayos"),
        (KlogEventId::ConfigureDispatchObserved as u32, "displayos"),
        (KlogEventId::AckConfigureIntentObserved as u32, "displayos"),
        (KlogEventId::AckConfigureOutboundQueued as u32, "displayos"),
        (KlogEventId::AckConfigureFlushIntent as u32, "displayos"),
        (KlogEventId::KernelWriteAckConfigure as u32, "displayos"),
        (KlogEventId::ServerDecodedAckConfigure as u32, "displayos"),
        (KlogEventId::AckConfigureSeen as u32, "displayos"),
        (KlogEventId::CommitAfterAckSeen as u32, "displayos"),
        (KlogEventId::WindowReady as u32, "displayos"),
        (KlogEventId::PresentableSurfaceReady as u32, "displayos"),
        (KlogEventId::FirstFrameReady as u32, "displayos"),
        (KlogEventId::FocusRouteChanged as u32, "displayos"),
        (KlogEventId::InputEventRouted as u32, "displayos"),
        (KlogEventId::InputDeviceReady as u32, "displayos"),
        (KlogEventId::ShellReady as u32, "displayos"),
        (KlogEventId::WaylandGlobalAdvertised as u32, "displayos"),
        (KlogEventId::WaylandRegistryBind as u32, "displayos"),
        (KlogEventId::XdgBound as u32, "displayos"),
        (KlogEventId::GetXdgSurface as u32, "displayos"),
        (KlogEventId::GetToplevel as u32, "displayos"),
        (KlogEventId::WaylandLadder as u32, "displayos"),
        (KlogEventId::WaylandBlocker as u32, "displayos"),
        (KlogEventId::NetworkTransportAuthority as u32, "networkos"),
        (KlogEventId::LaneFailedClosed as u32, "networkos"),
        (KlogEventId::GateVerdict as u32, "xtask"),
        (KlogEventId::TraceLoss as u32, "traceos"),
        (KlogEventId::TraceEpisodeStarted as u32, "traceos"),
        (KlogEventId::TraceEpisodeEnded as u32, "traceos"),
        (KlogEventId::RingSnapshotBoundary as u32, "traceos"),
        (KlogEventId::ProducerHeartbeat as u32, "traceos"),
        (KlogEventId::SchemaDictionaryPublished as u32, "traceos"),
        (KlogEventId::EntityDictionaryPublished as u32, "traceos"),
        (KlogEventId::GateEvaluationStarted as u32, "hostcollector"),
        (KlogEventId::GateEvaluationFinished as u32, "hostcollector"),
        (KlogEventId::GateCandidateObserved as u32, "hostcollector"),
        (KlogEventId::GateEdgeMissing as u32, "hostcollector"),
        (KlogEventId::GateInvalidated as u32, "hostcollector"),
        (KlogEventId::ReplaySegmentStarted as u32, "hostcollector"),
        (KlogEventId::ReplaySegmentDiverged as u32, "hostcollector"),
        (KlogEventId::ProbeDecisionIssued as u32, "hostcollector"),
        (KlogEventId::PatchHypothesisIssued as u32, "hostcollector"),
        (KlogEventId::FdRegistered as u32, "kernel"),
        (KlogEventId::FdReadinessChanged as u32, "kernel"),
        (KlogEventId::PpollWaitRegistered as u32, "kernel"),
        (KlogEventId::PpollWaitResumed as u32, "kernel"),
        (KlogEventId::EventFdWrite as u32, "kernel"),
        (KlogEventId::EventFdWake as u32, "kernel"),
        (KlogEventId::FdIdentityMismatch as u32, "kernel"),
        (KlogEventId::SchedulerTickSample as u32, "kernel"),
        (KlogEventId::SchedulerHandoff as u32, "kernel"),
        (KlogEventId::WaitsetSnapshot as u32, "kernel"),
        (KlogEventId::WriterCandidateSelected as u32, "displayos"),
        (KlogEventId::WriterCandidateStarved as u32, "displayos"),
        (
            KlogEventId::WriterCandidateBlockedOnFutex as u32,
            "displayos",
        ),
        (KlogEventId::RegisteredWaitArmed as u32, "displayos"),
        (KlogEventId::RegisteredWaitResumed as u32, "displayos"),
        (KlogEventId::IdleWindowObserved as u32, "displayos"),
        (KlogEventId::IdleWindowServiceTicks as u32, "displayos"),
        (KlogEventId::IdleWindowShellWork as u32, "displayos"),
        (KlogEventId::IdleWindowSite as u32, "displayos"),
        (KlogEventId::ShellCommandParsed as u32, "displayos"),
        (KlogEventId::AppEffectObserved as u32, "displayos"),
        (KlogEventId::StorageFileCompleted as u32, "displayos"),
        (KlogEventId::StorageReaderObserved as u32, "displayos"),
        (KlogEventId::ReaderStreamObserved as u32, "displayos"),
        (KlogEventId::ReaderLabObserved as u32, "displayos"),
        (KlogEventId::DisplayImageObserved as u32, "displayos"),
        (KlogEventId::SupervisorImageObserved as u32, "displayos"),
        (KlogEventId::DiagnosticsImageObserved as u32, "displayos"),
        (KlogEventId::NetworkImageObserved as u32, "displayos"),
        (KlogEventId::NetworkImageFailed as u32, "displayos"),
        (KlogEventId::StorageFileRejected as u32, "displayos"),
        (
            KlogEventId::RootGraphicsDisplayInfoObserved as u32,
            "displayos",
        ),
    ]
}

fn actor_name(actor_id: u32) -> &'static str {
    match actor_id {
        x if x == ActorId::Kernel as u32 => "kernel",
        x if x == ActorId::DisplayOS as u32 => "displayos",
        x if x == ActorId::NetworkOS as u32 => "networkos",
        x if x == ActorId::DiagnosticsOS as u32 => "diagnosticsos",
        x if x == ActorId::OrchestratorOS as u32 => "orchestratoros",
        x if x == ActorId::TraceOS as u32 => "traceos",
        x if x == ActorId::HostCollector as u32 => "host",
        _ => "actor",
    }
}

fn class_name(class: EventClass) -> &'static str {
    match class {
        EventClass::Proof => "proof",
        EventClass::Diagnostic => "diagnostic",
        EventClass::Perf => "perf",
        EventClass::Emergency => "emergency",
    }
}

fn event_class_name(class: u8) -> &'static str {
    match class {
        x if x == EventClass::Proof as u8 => "proof",
        x if x == EventClass::Diagnostic as u8 => "diagnostic",
        x if x == EventClass::Perf as u8 => "perf",
        x if x == EventClass::Emergency as u8 => "emergency",
        _ => "unknown",
    }
}

fn policy_name(policy: abi::klog2::OverflowPolicy) -> &'static str {
    match policy {
        abi::klog2::OverflowPolicy::LosslessOrInvalidate => "lossless-or-invalidate",
        abi::klog2::OverflowPolicy::LossyWithCounter => "lossy-with-counter",
        abi::klog2::OverflowPolicy::SampledDrop => "sampled-drop",
    }
}

fn verdict_name(verdict: u16) -> &'static str {
    match verdict {
        x if x == GateVerdictCode::Pass as u16 => "pass",
        x if x == GateVerdictCode::Fail as u16 => "fail",
        x if x == GateVerdictCode::Invalid as u16 => "invalid",
        x if x == GateVerdictCode::Skipped as u16 => "skipped",
        _ => "unknown",
    }
}

fn proof_authority_name(value: u16) -> &'static str {
    match value {
        1 => "display_observed",
        2 => "orchestrator_observed",
        3 => "diagnostics_observed",
        4 => "network_observed",
        5 => "kernel_primitive",
        _ => "unknown",
    }
}

fn socket_receipt_phase_name(value: u32) -> &'static str {
    match value {
        x if x == abi::net::NETWORK_SOCKET_RECEIPT_PHASE_OPEN => "open",
        x if x == abi::net::NETWORK_SOCKET_RECEIPT_PHASE_SEND => "send",
        x if x == abi::net::NETWORK_SOCKET_RECEIPT_PHASE_RECV => "recv",
        x if x == abi::net::NETWORK_SOCKET_RECEIPT_PHASE_CLOSE => "close",
        _ => "unknown",
    }
}

fn network_backpressure_reason_name(value: u16) -> &'static str {
    match value {
        x if x == abi::net::NETWORK_BACKPRESSURE_REASON_NONE => "none",
        x if x == abi::net::NETWORK_BACKPRESSURE_REASON_TX_QUEUE_FULL => "tx_queue_full",
        x if x == abi::net::NETWORK_BACKPRESSURE_REASON_RX_QUEUE_FULL => "rx_queue_full",
        x if x == abi::net::NETWORK_BACKPRESSURE_REASON_PEER_NOT_READY => "peer_not_ready",
        _ => "unknown",
    }
}

fn network_waitset_readiness_reason_name(value: u16) -> &'static str {
    match value {
        x if x == abi::net::NETWORK_WAITSET_READINESS_REASON_RESPONSE_DEFERRED => {
            "response_deferred"
        }
        x if x == abi::net::NETWORK_WAITSET_READINESS_REASON_RESPONSE_SENT => "response_sent",
        x if x == abi::net::NETWORK_WAITSET_READINESS_REASON_RX_READY_PUBLISHED => {
            "rx_ready_published"
        }
        x if x == abi::net::NETWORK_WAITSET_READINESS_REASON_RX_READY_CLEARED => "rx_ready_cleared",
        _ => "unknown",
    }
}

fn network_queue_kind_name(value: u16) -> &'static str {
    match value {
        x if x == abi::net::NETWORK_BACKPRESSURE_QUEUE_KIND_RESPONSE_LANE => "response_lane",
        x if x == abi::net::NETWORK_BACKPRESSURE_QUEUE_KIND_RX_READY_HINT => "rx_ready_hint",
        _ => "unknown",
    }
}

fn guest_command_v1_payload_is_exact(event: &ParsedEvent, expected_len: usize) -> bool {
    event.payload_version == 1 && event.payload.len() == expected_len
}

fn guest_command_kind_name(value: u16) -> &'static str {
    match value {
        x if x == abi::klog2::GUEST_COMMAND_KIND_VERSION => "version",
        x if x == abi::klog2::GUEST_COMMAND_KIND_BACKEND_EXEC => "backend_exec",
        _ => "unknown",
    }
}

fn guest_codex_auth_projection_phase_name(value: u16) -> &'static str {
    match value {
        1 => "Ready",
        2 => "Installed",
        3 => "Revoked",
        4 => "Invalidated",
        _ => "unknown",
    }
}

fn guest_codex_auth_projection_reason_name(value: u16) -> &'static str {
    match value {
        0 => "None",
        1 => "FeatureUnavailable",
        2 => "LeaseAcquireFailed",
        3 => "LeaseReadFailed",
        4 => "LeaseReleaseFailed",
        5 => "ReceiveTimedOut",
        6 => "FrameTruncated",
        7 => "FrameOversized",
        8 => "FrameAllocationFailed",
        9 => "FrameTrailingBytes",
        10 => "FrameMalformed",
        11 => "FrameBindingMismatch",
        12 => "FrameCommitmentMismatch",
        13 => "FrameHmacMismatch",
        14 => "FrameReplay",
        15 => "PublishFailed",
        16 => "CommandGateUnavailable",
        17 => "CommandGateMismatch",
        18 => "CommandGateReplay",
        19 => "RevokeFailed",
        20 => "EvidenceEmitFailed",
        21 => "ContinuationTimedOut",
        22 => "RevokeNamespacePoisoned",
        _ => "unknown",
    }
}

fn guest_codex_task_lifecycle_transition_name(value: u16) -> &'static str {
    match value {
        x if x == abi::klog2::GuestCodexTaskLifecycleTransitionV1::TaskRequestCommitted as u16 => {
            "TaskRequestCommitted"
        }
        x if x == abi::klog2::GuestCodexTaskLifecycleTransitionV1::TaskAccepted as u16 => {
            "TaskAccepted"
        }
        x if x
            == abi::klog2::GuestCodexTaskLifecycleTransitionV1::BackendResponseProduced as u16 =>
        {
            "BackendResponseProduced"
        }
        x if x == abi::klog2::GuestCodexTaskLifecycleTransitionV1::GuestResponseConsumed as u16 => {
            "GuestResponseConsumed"
        }
        x if x == abi::klog2::GuestCodexTaskLifecycleTransitionV1::CommandCompleted as u16 => {
            "CommandCompleted"
        }
        _ => "unknown",
    }
}

fn read_u16(bytes: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([bytes[off], bytes[off + 1]])
}

fn read_u32(bytes: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
}

fn read_u64(bytes: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        bytes[off],
        bytes[off + 1],
        bytes[off + 2],
        bytes[off + 3],
        bytes[off + 4],
        bytes[off + 5],
        bytes[off + 6],
        bytes[off + 7],
    ])
}

fn read_u128_be(bytes: &[u8], off: usize) -> u128 {
    u128::from_be_bytes([
        bytes[off],
        bytes[off + 1],
        bytes[off + 2],
        bytes[off + 3],
        bytes[off + 4],
        bytes[off + 5],
        bytes[off + 6],
        bytes[off + 7],
        bytes[off + 8],
        bytes[off + 9],
        bytes[off + 10],
        bytes[off + 11],
        bytes[off + 12],
        bytes[off + 13],
        bytes[off + 14],
        bytes[off + 15],
    ])
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("sha256:{}", hex_lower(bytes))
}

const fn align_up(value: usize, align: usize) -> usize {
    (value + (align - 1)) & !(align - 1)
}

#[cfg(test)]
#[path = "klog2_tests.rs"]
mod tests;
