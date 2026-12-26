//! Protocol checks for the exact initial-export reader. These copied records
//! carry no RAM authority. The retained reader owns all live memory operations.

use abi::klog2::{
    ARTIFACT_STREAM_CONTROL_PAGE_SLOT_FLAG_OCCUPIED, ActorId, ArtifactAckV1, ArtifactChunkFrameV1,
    ArtifactStreamControlPageV1, ArtifactStreamDescriptorV1, KLOG2_DEFAULT_CHUNK_SIZE, KlogEventId,
};
use abi::proof::Digest256;
use anyhow::{Context, Result, bail, ensure};
use libos_common::artifact_stream::{
    ArtifactStreamRecordKind, ArtifactStreamRecordV1, ArtifactStreamRing,
    ArtifactStreamSplitRecordBytesV2,
};
use libos_common::trace::klog2::artifact_chunk_payload_digest;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::path::Path;

// A bounded diagnostic expectation fixed before the guest starts. The second
// chunk is produced after the guest consumes the first host ACK. This is not a
// completeness boundary for the DisplayOS stream.
pub const INITIAL_EXPORT_DIAGNOSTIC_WINDOW_END: u64 = 2;
const INITIAL_EXPORT_PRESENTABLE_SURFACE_MAX_CHUNKS: usize = 1024;
const INITIAL_EXPORT_PRESENTABLE_SURFACE_COMMAND: &str = "wayland probe xdg-toplevel";
const INITIAL_EXPORT_PRESENTABLE_SURFACE_SERIAL_INPUT: &[u8] =
    b"route 0\nwayland probe xdg-toplevel\n";
const INITIAL_EXPORT_PRESENTABLE_SURFACE_CHANNEL_COMMAND: &str =
    "wayland probe xdg-toplevel channel";
const INITIAL_EXPORT_PRESENTABLE_SURFACE_CHANNEL_SERIAL_INPUT: &[u8] =
    b"route 0\nwayland probe xdg-toplevel channel\n";

/// Which fixed probe operation the window types. The checks of the window
/// and of `wayland.presentable_surface.v1` are the same for both; only the
/// command text (and so its hash, length and token count) differs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InitialExportPresentableSurfaceProbeV1 {
    /// `wayland probe xdg-toplevel`: the probe connects over AF_UNIX.
    #[default]
    UnixSocket,
    /// `wayland probe xdg-toplevel channel` (experimental): the probe is
    /// introduced over shared-page rings and never opens AF_UNIX.
    SharedRingChannel,
}

impl InitialExportPresentableSurfaceProbeV1 {
    pub const fn command(self) -> &'static str {
        match self {
            Self::UnixSocket => INITIAL_EXPORT_PRESENTABLE_SURFACE_COMMAND,
            Self::SharedRingChannel => INITIAL_EXPORT_PRESENTABLE_SURFACE_CHANNEL_COMMAND,
        }
    }

    const fn serial_input(self) -> &'static [u8] {
        match self {
            Self::UnixSocket => INITIAL_EXPORT_PRESENTABLE_SURFACE_SERIAL_INPUT,
            Self::SharedRingChannel => INITIAL_EXPORT_PRESENTABLE_SURFACE_CHANNEL_SERIAL_INPUT,
        }
    }

    const fn token_count(self) -> u16 {
        match self {
            Self::UnixSocket => 3,
            Self::SharedRingChannel => 4,
        }
    }
}

pub fn initial_export_presentable_surface_expected_operation_for(
    probe: InitialExportPresentableSurfaceProbeV1,
) -> serde_json::Value {
    json!({
        "command": probe.command(),
        "command_hash": initial_export_shell_command_hash(probe.command()),
        "producer_id": ActorId::DisplayOS as u32,
        "chunk_seq_start": 0, "maximum_chunks": INITIAL_EXPORT_PRESENTABLE_SURFACE_MAX_CHUNKS,
        "window": "descriptor_to_artifact_stream_completed",
    })
}
const INITIAL_EXPORT_PRESENTABLE_SURFACE_QUEUE_EFFECT_CODE: u32 = 0x5750_0001;
const INITIAL_EXPORT_PRESENTABLE_SURFACE_SPAWN_EFFECT_CODE: u32 = 0x5750_0002;
const INITIAL_EXPORT_PRESENTABLE_SURFACE_TERMINAL_EFFECT_CODE: u32 = 0x5750_0003;
const INITIAL_EXPORT_PRESENTABLE_SURFACE_PROC_SAMPLE_EFFECT_CODE: u32 = 0x5750_0004;
const INITIAL_EXPORT_PRESENTABLE_SURFACE_INITIAL_DISPATCH_EFFECT_CODE: u32 = 0x5750_0005;
const INITIAL_EXPORT_PRESENTABLE_SURFACE_REQUEST_DISPATCH_EFFECT_CODE: u32 = 0x5750_0006;
const INITIAL_EXPORT_PRESENTABLE_SURFACE_REQUEST_CURSOR_EFFECT_CODE: u32 = 0x5750_0007;
/// Bounds of the probe evidence that may arrive before the parent consumes the
/// spawn response: distinct process-leader attaches and presentable windows.
const INITIAL_EXPORT_PRESENTABLE_SURFACE_EARLY_ATTACH_MAX: usize = 4;
const INITIAL_EXPORT_PRESENTABLE_SURFACE_EARLY_PRESENTABLE_MAX: usize = 8;

#[derive(Default)]
pub struct InitialExportPresentableSurfaceWindowV1 {
    probe: InitialExportPresentableSurfaceProbeV1,
    last_event_seq: u64,
    shell_ready: bool,
    command_sent: bool,
    command_parsed: bool,
    probe_queued: bool,
    probe_spawned: bool,
    probe_pid: u32,
    probe_client: Option<(u32, u32)>,
    expected_stream_id: Option<abi::proof::TraceId128>,
    probe_terminal_exit_code: Option<i32>,
    probe_terminal_unknown: bool,
    probe_proc_samples: Vec<serde_json::Value>,
    probe_initial_dispatch: Option<serde_json::Value>,
    probe_orchestrator_dispatch: Option<serde_json::Value>,
    probe_request_cursor: Option<serde_json::Value>,
    presentable_surface_ready: bool,
    /// True when the probe's matched window arrived before the parent
    /// consumed its spawn response. Arrival order is reported, not rewritten.
    presentable_before_spawn_result: bool,
    /// True when the probe's clean exit arrived before its matched window.
    /// Arrival order is reported, not rewritten.
    probe_terminal_before_presentable: bool,
    /// Process-leader attaches observed after the probe was queued and before
    /// its client binding is known: (tgid, (session, client)).
    early_attaches: Vec<(u32, (u32, u32))>,
    /// Presentable windows observed before the probe's client binding is
    /// known, with whether each arrived before the spawn result.
    early_presentables: Vec<(kagiroi_proof::runtime_chunk::RuntimeEvent, bool)>,
    stream_completed: bool,
    last_guest_ack_cursor: u64,
    last_status_publication_seq: u64,
    chunks: Vec<serde_json::Value>,
    payload_hasher: Sha256,
    raw_chunk_sha256: Vec<String>,
    payload_bytes: u64,
}

impl InitialExportPresentableSurfaceWindowV1 {
    /// The window for one fixed probe operation; `Default` is the AF_UNIX one.
    pub fn for_probe(probe: InitialExportPresentableSurfaceProbeV1) -> Self {
        Self {
            probe,
            ..Self::default()
        }
    }
}

impl InitialExportPresentableSurfaceWindowV1 {
    pub fn diagnostic(&self) -> serde_json::Value {
        json!({
            "shell_ready": self.shell_ready,
            "command_sent": self.command_sent,
            "command_parsed": self.command_parsed,
            "probe_queued": self.probe_queued,
            "probe_spawned": self.probe_spawned,
            "probe_pid": self.probe_pid,
            "probe_terminal_exit_code": self.probe_terminal_exit_code,
            "probe_terminal_unknown": self.probe_terminal_unknown,
            "probe_proc_samples": self.probe_proc_samples.clone(),
            "probe_initial_dispatch": self.probe_initial_dispatch.clone(),
            "probe_orchestrator_dispatch": self.probe_orchestrator_dispatch.clone(),
            "probe_request_cursor": self.probe_request_cursor.clone(),
            "presentable_surface_ready": self.presentable_surface_ready,
            "presentable_before_spawn_result": self.presentable_before_spawn_result,
            "probe_terminal_before_presentable": self.probe_terminal_before_presentable,
            "early_attach_retained": self.early_attaches.len(),
            "early_presentable_retained": self.early_presentables.len(),
            "stream_completed": self.stream_completed,
            "acknowledged_chunk_count": self.chunks.len(),
            "last_guest_ack_cursor": self.last_guest_ack_cursor,
            "last_producer_event_seq": self.last_event_seq,
        })
    }

    pub fn observe_chunk(&mut self, bytes: &[u8], chunk_seq: u64) -> Result<()> {
        if chunk_seq != self.raw_chunk_sha256.len() as u64 {
            bail!("INITIAL_EXPORT_PRESENTABLE_SURFACE_PAYLOAD_SEQUENCE_INVALID");
        }
        let events = parse_single_runtime_chunk_events(bytes)?;
        let last_event_seq = validate_runtime_chunk_event_sequence(&events, self.last_event_seq)?;
        for event in events {
            if event.producer_id != ActorId::DisplayOS as u32
                || event.actor_id != ActorId::DisplayOS as u32
                || event.chunk_seq != chunk_seq
            {
                bail!("INITIAL_EXPORT_PRESENTABLE_SURFACE_EVENT_PRODUCER_INVALID");
            }
            match event.event_id {
                id if id == KlogEventId::ShellReady as u32 => {
                    if event.event_class != abi::klog2::EventClass::Proof as u8 {
                        bail!("INITIAL_EXPORT_PRESENTABLE_SURFACE_SHELL_READY_CLASS_INVALID");
                    }
                    self.shell_ready = true;
                }
                id if id == KlogEventId::ShellCommandParsed as u32 => {
                    if event.event_class != abi::klog2::EventClass::Proof as u8
                        || event.payload.len() != 24
                    {
                        bail!("INITIAL_EXPORT_PRESENTABLE_SURFACE_COMMAND_EVENT_INVALID");
                    }
                    let command_hash = u64::from_le_bytes(event.payload[8..16].try_into()?);
                    let command_len = u32::from_le_bytes(event.payload[16..20].try_into()?);
                    let token_count = u16::from_le_bytes(event.payload[20..22].try_into()?);
                    if command_hash == initial_export_shell_command_hash(self.probe.command()) {
                        if !self.command_sent
                            || command_len as usize != self.probe.command().len()
                            || token_count != self.probe.token_count()
                            || self.command_parsed
                        {
                            bail!("INITIAL_EXPORT_PRESENTABLE_SURFACE_COMMAND_CAUSALITY_INVALID");
                        }
                        self.command_parsed = true;
                    }
                }
                id if id == KlogEventId::AppEffectObserved as u32 => {
                    if event.event_class != abi::klog2::EventClass::Proof as u8
                        || event.payload.len() != 24
                    {
                        bail!("INITIAL_EXPORT_PRESENTABLE_SURFACE_QUEUE_EVENT_INVALID");
                    }
                    let effect_code = u32::from_le_bytes(event.payload[8..12].try_into()?);
                    if effect_code == INITIAL_EXPORT_PRESENTABLE_SURFACE_QUEUE_EFFECT_CODE {
                        let status_code = u32::from_le_bytes(event.payload[12..16].try_into()?);
                        if !self.command_parsed || self.probe_queued || status_code != 2 {
                            bail!("INITIAL_EXPORT_PRESENTABLE_SURFACE_PROBE_ENQUEUE_REJECTED");
                        }
                        self.probe_queued = true;
                    } else if effect_code == INITIAL_EXPORT_PRESENTABLE_SURFACE_SPAWN_EFFECT_CODE {
                        let request_seq = u64::from_le_bytes(event.payload[0..8].try_into()?);
                        let status_code = u32::from_le_bytes(event.payload[12..16].try_into()?);
                        let pid = u32::from_le_bytes(event.payload[16..20].try_into()?);
                        let reason = u32::from_le_bytes(event.payload[20..24].try_into()?);
                        if status_code != 4
                            || pid == 0
                            || reason != 0
                            || self.probe_spawned
                            || self
                                .probe_orchestrator_dispatch
                                .as_ref()
                                .is_some_and(|dispatch| {
                                    dispatch["request_seq"].as_u64() != Some(request_seq)
                                })
                        {
                            bail!("INITIAL_EXPORT_PRESENTABLE_SURFACE_PROBE_SPAWN_REJECTED");
                        }
                        self.probe_spawned = true;
                        self.probe_pid = pid;
                        self.reconcile_early_probe_evidence()?;
                    } else if effect_code
                        == INITIAL_EXPORT_PRESENTABLE_SURFACE_REQUEST_DISPATCH_EFFECT_CODE
                    {
                        let request_seq = u64::from_le_bytes(event.payload[0..8].try_into()?);
                        let status_code = u32::from_le_bytes(event.payload[12..16].try_into()?);
                        let pid = u32::from_le_bytes(event.payload[16..20].try_into()?);
                        let detail = u32::from_le_bytes(event.payload[20..24].try_into()?);
                        if !self.command_parsed
                            || self.probe_spawned
                            || self.probe_orchestrator_dispatch.is_some()
                            || request_seq == 0
                            || pid != 1
                            // 17 = publication-time request doorbell; detail
                            // is its outcome (signalled/coalesced/failed/absent).
                            || !matches!((status_code, detail), (17, 1..=4))
                        {
                            bail!(
                                "INITIAL_EXPORT_PRESENTABLE_SURFACE_PROBE_REQUEST_DISPATCH_INVALID"
                            );
                        }
                        self.probe_orchestrator_dispatch = Some(json!({
                            "request_seq": request_seq,
                            "status_code": status_code,
                            "target_pid": pid,
                            "detail": detail,
                        }));
                    } else if effect_code
                        == INITIAL_EXPORT_PRESENTABLE_SURFACE_REQUEST_CURSOR_EFFECT_CODE
                    {
                        let request_seq = u64::from_le_bytes(event.payload[0..8].try_into()?);
                        let status_code = u32::from_le_bytes(event.payload[12..16].try_into()?);
                        let pid = u32::from_le_bytes(event.payload[16..20].try_into()?);
                        let remaining = u32::from_le_bytes(event.payload[20..24].try_into()?);
                        if self.probe_request_cursor.is_some()
                            || self
                                .probe_orchestrator_dispatch
                                .as_ref()
                                .and_then(|dispatch| dispatch["request_seq"].as_u64())
                                != Some(request_seq)
                            || pid != 1
                            || !matches!((status_code, remaining), (14, 0) | (15, 1..) | (16, 0))
                        {
                            bail!(
                                "INITIAL_EXPORT_PRESENTABLE_SURFACE_PROBE_REQUEST_CURSOR_INVALID"
                            );
                        }
                        self.probe_request_cursor = Some(json!({
                            "request_seq": request_seq,
                            "status_code": status_code,
                            "target_pid": pid,
                            "remaining_to_probe": remaining,
                            "point_observation_only": true,
                        }));
                    } else if effect_code == INITIAL_EXPORT_PRESENTABLE_SURFACE_TERMINAL_EFFECT_CODE
                    {
                        let status_code = u32::from_le_bytes(event.payload[12..16].try_into()?);
                        let pid = u32::from_le_bytes(event.payload[16..20].try_into()?);
                        let exit_status = u32::from_le_bytes(event.payload[20..24].try_into()?);
                        if !self.probe_spawned || pid != self.probe_pid {
                            bail!(
                                "INITIAL_EXPORT_PRESENTABLE_SURFACE_PROBE_TERMINAL_IDENTITY_INVALID"
                            );
                        }
                        if self.probe_terminal_exit_code.is_some() || self.probe_terminal_unknown {
                            bail!("INITIAL_EXPORT_PRESENTABLE_SURFACE_PROBE_TERMINAL_DUPLICATE");
                        }
                        if status_code == 6 {
                            self.probe_terminal_exit_code = Some(exit_status as i32);
                        } else if status_code == 7 {
                            self.probe_terminal_unknown = true;
                        } else {
                            bail!(
                                "INITIAL_EXPORT_PRESENTABLE_SURFACE_PROBE_TERMINAL_STATUS_INVALID"
                            );
                        }
                        // The probe exits as soon as it has committed after
                        // configure. DisplayOS observes the exit in its spawn
                        // tick and the window in its Wayland tick, so their
                        // stream order is not causal. Only a clean exit is
                        // kept; closure still needs the matched window and
                        // the completion below.
                        if status_code != 6 || exit_status != 0 {
                            bail!(
                                "INITIAL_EXPORT_PRESENTABLE_SURFACE_PROBE_TERMINATED_BEFORE_CLOSURE"
                            );
                        }
                        self.probe_terminal_before_presentable = !self.presentable_surface_ready;
                    } else if effect_code
                        == INITIAL_EXPORT_PRESENTABLE_SURFACE_PROC_SAMPLE_EFFECT_CODE
                    {
                        let last_run_tick = u64::from_le_bytes(event.payload[0..8].try_into()?);
                        let status_code = u32::from_le_bytes(event.payload[12..16].try_into()?);
                        let pid = u32::from_le_bytes(event.payload[16..20].try_into()?);
                        let state = u32::from_le_bytes(event.payload[20..24].try_into()?);
                        if !self.probe_spawned
                            || pid != self.probe_pid
                            || self.probe_proc_samples.len() >= 2
                            || !matches!(status_code, 8 | 9)
                            || (status_code == 9 && (last_run_tick != 0 || state != 0))
                        {
                            bail!("INITIAL_EXPORT_PRESENTABLE_SURFACE_PROBE_PROC_SAMPLE_INVALID");
                        }
                        self.probe_proc_samples.push(json!({
                            "status_code": status_code,
                            "pid": pid,
                            "state": state,
                            "last_run_tick": last_run_tick,
                        }));
                    } else if effect_code
                        == INITIAL_EXPORT_PRESENTABLE_SURFACE_INITIAL_DISPATCH_EFFECT_CODE
                    {
                        let status_code = u32::from_le_bytes(event.payload[12..16].try_into()?);
                        let pid = u32::from_le_bytes(event.payload[16..20].try_into()?);
                        let detail = u32::from_le_bytes(event.payload[20..24].try_into()?);
                        if !self.probe_spawned
                            || pid != self.probe_pid
                            || self.probe_initial_dispatch.is_some()
                            || self.probe_proc_samples.len() != 1
                            || self.probe_proc_samples[0]["last_run_tick"] != 0
                            || !matches!((status_code, detail), (10, 0) | (11, 1..=4))
                        {
                            bail!(
                                "INITIAL_EXPORT_PRESENTABLE_SURFACE_PROBE_INITIAL_DISPATCH_INVALID"
                            );
                        }
                        self.probe_initial_dispatch = Some(json!({
                            "pid": pid,
                            "status_code": status_code,
                            "detail": detail,
                        }));
                    }
                }
                id if id == KlogEventId::WaylandClientAttached as u32 => {
                    if event.event_class != abi::klog2::EventClass::Proof as u8
                        || event.payload.len() != 48
                    {
                        bail!("INITIAL_EXPORT_PRESENTABLE_SURFACE_CLIENT_BINDING_INVALID");
                    }
                    let pid = u32::from_le_bytes(event.payload[8..12].try_into()?);
                    let tid = u32::from_le_bytes(event.payload[12..16].try_into()?);
                    let binding = (
                        u32::from_le_bytes(event.payload[0..4].try_into()?),
                        u32::from_le_bytes(event.payload[4..8].try_into()?),
                    );
                    if self.probe_spawned && pid == self.probe_pid && tid == self.probe_pid {
                        if binding.0 == 0
                            || binding.1 == 0
                            || self
                                .probe_client
                                .is_some_and(|previous| previous != binding)
                        {
                            bail!("INITIAL_EXPORT_PRESENTABLE_SURFACE_CLIENT_BINDING_AMBIGUOUS");
                        }
                        self.probe_client = Some(binding);
                        self.reconcile_early_probe_evidence()?;
                    } else if self.probe_queued && !self.probe_spawned && pid != 0 && pid == tid {
                        // The child may connect before the parent consumes the
                        // spawn response. Keep the leader attach; the spawn
                        // result alone decides which process it belongs to.
                        if !self.early_attaches.contains(&(pid, binding)) {
                            if self.early_attaches.len()
                                >= INITIAL_EXPORT_PRESENTABLE_SURFACE_EARLY_ATTACH_MAX
                            {
                                bail!(
                                    "INITIAL_EXPORT_PRESENTABLE_SURFACE_EARLY_EVIDENCE_CAPACITY_EXCEEDED"
                                );
                            }
                            self.early_attaches.push((pid, binding));
                        }
                    }
                }
                id if id == KlogEventId::PresentableSurfaceReady as u32 => {
                    if event.event_class != abi::klog2::EventClass::Proof as u8
                        || !self.probe_queued
                    {
                        bail!("INITIAL_EXPORT_PRESENTABLE_SURFACE_CAUSALITY_INVALID");
                    }
                    match self.probe_client.filter(|_| self.probe_spawned) {
                        Some((session, client)) => {
                            if kagiroi_proof::runtime_chunk::typed_presentable_surface_terminal_matches_client(
                                &event, session, client,
                            ) {
                                self.presentable_surface_ready = true;
                            }
                        }
                        None => {
                            // Not yet attributable: the spawn result or the
                            // probe's client binding has not been consumed.
                            if self.early_presentables.len()
                                >= INITIAL_EXPORT_PRESENTABLE_SURFACE_EARLY_PRESENTABLE_MAX
                            {
                                bail!("INITIAL_EXPORT_PRESENTABLE_SURFACE_EARLY_EVIDENCE_CAPACITY_EXCEEDED");
                            }
                            self.early_presentables
                                .push((event.clone(), !self.probe_spawned));
                        }
                    }
                }
                id if id == KlogEventId::ArtifactStreamCompleted as u32 => {
                    if event.event_class != abi::klog2::EventClass::Proof as u8
                        || !self.command_parsed
                        || !self.probe_queued
                        || !self.probe_spawned
                        || !self.presentable_surface_ready
                        || self.stream_completed
                    {
                        bail!("INITIAL_EXPORT_PRESENTABLE_SURFACE_COMPLETION_CAUSALITY_INVALID");
                    }
                    let stream = self
                        .expected_stream_id
                        .context("INITIAL_EXPORT_PRESENTABLE_SURFACE_COMPLETION_STREAM_MISSING")?;
                    let producer_offset = core::mem::offset_of!(ArtifactAckV1, producer_id);
                    let seq_offset = core::mem::offset_of!(ArtifactAckV1, chunk_seq);
                    if event.payload_version != 1
                        || event.payload.len() != core::mem::size_of::<ArtifactAckV1>()
                        || event.payload[..16] != stream.0
                        || u32::from_le_bytes(
                            event.payload[producer_offset..producer_offset + 4].try_into()?,
                        ) != ActorId::DisplayOS as u32
                        || u64::from_le_bytes(event.payload[seq_offset..seq_offset + 8].try_into()?)
                            != chunk_seq
                    {
                        bail!("INITIAL_EXPORT_PRESENTABLE_SURFACE_COMPLETION_BINDING_INVALID");
                    }
                    self.stream_completed = true;
                }
                _ => {}
            }
        }
        self.last_event_seq = last_event_seq;
        self.payload_hasher.update(bytes);
        self.raw_chunk_sha256
            .push(format!("sha256:{:x}", Sha256::digest(bytes)));
        self.payload_bytes = self
            .payload_bytes
            .checked_add(bytes.len() as u64)
            .context("INITIAL_EXPORT_PRESENTABLE_SURFACE_PAYLOAD_SIZE_OVERFLOW")?;
        Ok(())
    }

    /// Attributes evidence retained before the probe's spawn result or client
    /// binding. Only the spawned PID's leader attach binds the client (more
    /// than one distinct binding is ambiguous), and only windows of exactly
    /// that session and client count as the probe's; the rest are dropped.
    fn reconcile_early_probe_evidence(&mut self) -> Result<()> {
        if !self.probe_spawned {
            return Ok(());
        }
        if self.probe_client.is_none() {
            let pid = self.probe_pid;
            let mut bindings = self
                .early_attaches
                .iter()
                .filter(|(tgid, _)| *tgid == pid)
                .map(|(_, binding)| *binding);
            if let Some(first) = bindings.next() {
                if first.0 == 0 || first.1 == 0 || bindings.any(|binding| binding != first) {
                    bail!("INITIAL_EXPORT_PRESENTABLE_SURFACE_CLIENT_BINDING_AMBIGUOUS");
                }
                self.probe_client = Some(first);
            }
        }
        // After the spawn result, attaches take the exact-PID path above.
        self.early_attaches.clear();
        if let Some((session, client)) = self.probe_client {
            for (event, before_spawn_result) in core::mem::take(&mut self.early_presentables) {
                if kagiroi_proof::runtime_chunk::typed_presentable_surface_terminal_matches_client(
                    &event, session, client,
                ) {
                    self.presentable_surface_ready = true;
                    self.presentable_before_spawn_result |= before_spawn_result;
                }
            }
        }
        Ok(())
    }

    pub fn observe_consumed_ack(
        &mut self,
        ack: &ArtifactAckV1,
        record_seq: u64,
        record_consumer_cursor: u64,
        guest_ack_cursor: u64,
        status: &ArtifactStreamControlPageV1,
    ) -> Result<bool> {
        if self.chunks.len() >= INITIAL_EXPORT_PRESENTABLE_SURFACE_MAX_CHUNKS
            || ack.chunk_seq != self.chunks.len() as u64
            || ack.host_commit_seq != self.chunks.len() as u64 + 1
            || guest_ack_cursor <= self.last_guest_ack_cursor
            || status.header.publication_seq <= self.last_status_publication_seq
            || status.dynamic_body.last_host_commit_seq != ack.host_commit_seq
        {
            bail!("INITIAL_EXPORT_PRESENTABLE_SURFACE_ACK_CURSOR_PROGRESS_INVALID");
        }
        self.chunks.push(json!({
            "record_seq": record_seq,
            "record_consumer_cursor": record_consumer_cursor,
            "chunk_seq": ack.chunk_seq,
            "payload_len": ack.committed_offset,
            "payload_digest": hex::encode(ack.payload_digest.0),
            "host_commit_seq": ack.host_commit_seq,
            "guest_ack_consumer_cursor": guest_ack_cursor,
            "status_publication_seq": status.header.publication_seq,
        }));
        self.last_guest_ack_cursor = guest_ack_cursor;
        self.last_status_publication_seq = status.header.publication_seq;
        Ok(self.stream_completed)
    }
}

pub trait InitialExportOperationWindow {
    fn bind_export(
        &mut self,
        _export: &abi::initial_image_export::InitialImageExportAuthorityPageV1,
    ) -> Result<()> {
        Ok(())
    }
    fn set_stream(&mut self, stream: abi::proof::TraceId128);
    fn observe_chunk(&mut self, bytes: &[u8], seq: u64) -> Result<()>;
    fn observe_ack(
        &mut self,
        ack: &ArtifactAckV1,
        record_seq: u64,
        next: u64,
        published: u64,
        status: &ArtifactStreamControlPageV1,
    ) -> Result<bool>;
    fn command_to_send(&mut self) -> Option<&[u8]>;
    /// Opt in only for source-fixed single lines with a checked guest reply.
    /// The default preserves an owner's one-shot write contract.
    fn paced_serial_line(&self) -> bool {
        false
    }
    /// The next source-fixed input-program step, released only after the
    /// confirming guest event is durable, ACKed and guest-consumed.
    fn input_step_to_send(&mut self) -> Option<crate::FixedInputStepV1> {
        None
    }
    fn check_deadline(&self) -> Result<()> {
        Ok(())
    }
    fn mailbox_input(&mut self) -> Option<crate::hello_hotload::MailboxInput<'_>> {
        None
    }
    fn chunk_count(&self) -> usize;
    fn diagnostic(&self) -> serde_json::Value;
    fn report(
        &self,
        descriptor: &ArtifactStreamDescriptorV1,
        binding: serde_json::Value,
    ) -> serde_json::Value;
    fn name(&self) -> &'static str;
}
impl InitialExportOperationWindow for InitialExportPresentableSurfaceWindowV1 {
    fn name(&self) -> &'static str {
        "presentable_surface"
    }
    fn set_stream(&mut self, stream: abi::proof::TraceId128) {
        self.expected_stream_id = Some(stream);
    }
    fn observe_chunk(&mut self, bytes: &[u8], seq: u64) -> Result<()> {
        self.observe_chunk(bytes, seq)
    }
    fn observe_ack(
        &mut self,
        ack: &ArtifactAckV1,
        record_seq: u64,
        next: u64,
        published: u64,
        status: &ArtifactStreamControlPageV1,
    ) -> Result<bool> {
        self.observe_consumed_ack(ack, record_seq, next, published, status)
    }
    fn command_to_send(&mut self) -> Option<&[u8]> {
        if self.shell_ready && !self.command_sent {
            self.command_sent = true;
            Some(self.probe.serial_input())
        } else {
            None
        }
    }
    fn chunk_count(&self) -> usize {
        self.chunks.len()
    }
    fn diagnostic(&self) -> serde_json::Value {
        self.diagnostic()
    }
    fn report(
        &self,
        descriptor: &ArtifactStreamDescriptorV1,
        binding: serde_json::Value,
    ) -> serde_json::Value {
        json!({
            "stream_descriptor": {
                "stream_id": hex::encode(descriptor.stream_id.0),
                "producer_id": descriptor.producer_id,
                "descriptor_digest": format!("sha256:{}", hex::encode(descriptor.descriptor_digest.0)),
            },
            "schema": "kagiroi.initial_export.presentable_surface_window_diagnostic.v1",
            "role": "diagnostic_fallback",
            "acceptance_eligible": false,
            "release_proof": false,
            "direct_merge": false,
            "binding": binding,
            "fixed_command": self.probe.command(),
            "fixed_command_hash": initial_export_shell_command_hash(self.probe.command()),
            "expected_chunk_seq_start": 0,
            "observed_chunk_seq_end_exclusive": self.chunks.len(),
            "chunks": self.chunks.clone(),
            "raw_chunk_sha256": self.raw_chunk_sha256.clone(),
            "payload_digest": format!("sha256:{:x}", self.payload_hasher.clone().finalize()),
            "payload_bytes": self.payload_bytes,
            "probe_client": self.probe_client,
            "loss_invalidation_covered": true,
            "durable_chunk_count": self.chunks.len(),
            "shell_ready": self.shell_ready,
            "command_sent": self.command_sent,
            "command_parsed": self.command_parsed,
            "probe_queued": self.probe_queued,
            "probe_spawned": self.probe_spawned,
            "probe_pid": self.probe_pid,
            "probe_terminal_exit_code": self.probe_terminal_exit_code,
            "probe_terminal_unknown": self.probe_terminal_unknown,
            "probe_proc_samples": self.probe_proc_samples.clone(),
            "probe_orchestrator_dispatch": self.probe_orchestrator_dispatch.clone(),
            "probe_request_cursor": self.probe_request_cursor.clone(),
            "probe_initial_dispatch": self.probe_initial_dispatch.clone(),
            "presentable_surface_ready": self.presentable_surface_ready,
            "presentable_before_spawn_result": self.presentable_before_spawn_result,
            "probe_terminal_before_presentable": self.probe_terminal_before_presentable,
            "early_attach_retained": self.early_attaches.len(),
            "early_presentable_retained": self.early_presentables.len(),
            "stream_completed": self.stream_completed,
            "window": "descriptor_to_artifact_stream_completed",
            "last_producer_event_seq": self.last_event_seq,
        })
    }
}

/// Do not put a whole line into a small UART FIFO at once. The spacing is
/// flow control, never the completion condition. A failed part ends the
/// operation, including a failure after an earlier part was delivered.
fn write_paced_line(
    line: &[u8],
    budget: std::time::Duration,
    mut write: impl FnMut(&[u8], std::time::Duration) -> Result<()>,
) -> Result<()> {
    use std::time::{Duration, Instant};
    ensure!(
        (2..=512).contains(&line.len())
            && line.ends_with(b"\n")
            && line[..line.len() - 1]
                .iter()
                .all(|b| (0x20..=0x7e).contains(b)),
        "FIXED_SERIAL_LINE_INVALID"
    );
    let start = Instant::now();
    for (i, part) in line.chunks(8).enumerate() {
        if i != 0 {
            std::thread::sleep(Duration::from_millis(5));
        }
        let remaining = budget.saturating_sub(start.elapsed());
        ensure!(!remaining.is_zero(), "FIXED_SERIAL_LINE_DEADLINE");
        write(part, remaining)?;
    }
    Ok(())
}

pub fn initial_export_shell_command_hash(command: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for ch in command.chars() {
        for byte in (ch as u32).to_le_bytes() {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

pub struct InitialExportDiagnosticWindowV1 {
    chunk_limit: u64,
    next_chunk_seq: u64,
    next_host_commit_seq: u64,
    last_guest_ack_cursor: u64,
    last_status_publication_seq: u64,
    chunks: Vec<serde_json::Value>,
}

impl InitialExportDiagnosticWindowV1 {
    pub fn new() -> Self {
        Self::with_chunk_limit(INITIAL_EXPORT_DIAGNOSTIC_WINDOW_END)
    }

    pub(crate) fn with_chunk_limit(chunk_limit: u64) -> Self {
        Self {
            chunk_limit,
            next_chunk_seq: 0,
            next_host_commit_seq: 1,
            last_guest_ack_cursor: 0,
            last_status_publication_seq: 0,
            chunks: Vec::new(),
        }
    }

    pub fn observe_consumed_ack(
        &mut self,
        ack: &ArtifactAckV1,
        record_seq: u64,
        record_consumer_cursor: u64,
        guest_ack_cursor: u64,
        status: &ArtifactStreamControlPageV1,
    ) -> Result<bool> {
        if self.next_chunk_seq >= self.chunk_limit
            || ack.chunk_seq != self.next_chunk_seq
            || ack.host_commit_seq != self.next_host_commit_seq
            || guest_ack_cursor <= self.last_guest_ack_cursor
            || status.header.publication_seq <= self.last_status_publication_seq
            || status.dynamic_body.last_host_commit_seq != ack.host_commit_seq
        {
            bail!("INITIAL_EXPORT_DIAGNOSTIC_WINDOW_PROGRESS_INVALID");
        }
        self.chunks.push(json!({
            "record_seq": record_seq,
            "record_consumer_cursor": record_consumer_cursor,
            "chunk_seq": ack.chunk_seq,
            "payload_len": ack.committed_offset,
            "payload_digest": hex::encode(ack.payload_digest.0),
            "host_commit_seq": ack.host_commit_seq,
            "ack_producer_cursor": guest_ack_cursor,
            "guest_ack_consumer_cursor": guest_ack_cursor,
            "status_publication_seq": status.header.publication_seq,
        }));
        self.next_chunk_seq += 1;
        self.next_host_commit_seq += 1;
        self.last_guest_ack_cursor = guest_ack_cursor;
        self.last_status_publication_seq = status.header.publication_seq;
        Ok(self.next_chunk_seq == self.chunk_limit)
    }
}

#[derive(Default)]
pub struct InitialExportStreamCollectorV1 {
    descriptor: Option<ArtifactStreamDescriptorV1>,
    next_record_seq: u64,
    next_chunk_seq: u64,
    host_commit_seq: u64,
}

pub enum InitialExportPreparedRecordV1 {
    Descriptor(ArtifactStreamDescriptorV1),
    Chunk {
        frame: ArtifactChunkFrameV1,
        slot_index: usize,
    },
}

impl InitialExportStreamCollectorV1 {
    pub fn new() -> Self {
        Self {
            next_record_seq: 1,
            ..Self::default()
        }
    }

    /// A status page has already been checked against the real Kernel export.
    /// Preparing a record never consumes it or changes local stream progress.
    pub fn prepare(
        &self,
        record: &ArtifactStreamRecordV1,
        status: &ArtifactStreamControlPageV1,
    ) -> Result<InitialExportPreparedRecordV1> {
        if record.record_seq != self.next_record_seq || self.next_record_seq == u64::MAX {
            bail!("initial export record sequence gap, replay or exhaustion");
        }
        match record.kind {
            ArtifactStreamRecordKind::Descriptor => {
                if self.descriptor.is_some() {
                    bail!("initial export duplicate descriptor");
                }
                let descriptor = record
                    .descriptor()
                    .map_err(|error| anyhow::anyhow!("initial export descriptor: {error:?}"))?;
                ArtifactStreamRing::<8>::new(descriptor)
                    .map_err(|error| anyhow::anyhow!("initial export descriptor: {error:?}"))?;
                let binding = &status.static_body;
                if descriptor.descriptor_digest != binding.descriptor_digest
                    || descriptor.producer_id != binding.producer_id
                    || descriptor.stream_id != binding.stream_id
                    || descriptor.chunk_seq_start != binding.chunk_seq_start
                    || descriptor.chunk_size != KLOG2_DEFAULT_CHUNK_SIZE
                    || descriptor.max_inflight_chunks != 8
                {
                    bail!("initial export descriptor differs from bound status");
                }
                Ok(InitialExportPreparedRecordV1::Descriptor(descriptor))
            }
            ArtifactStreamRecordKind::ChunkFrame => {
                let descriptor = self
                    .descriptor
                    .as_ref()
                    .context("initial export frame before descriptor")?;
                if status.static_body.descriptor_digest != descriptor.descriptor_digest {
                    bail!("initial export stream identity changed");
                }
                let frame = record
                    .frame()
                    .map_err(|error| anyhow::anyhow!("initial export frame: {error:?}"))?;
                if frame.stream_id != descriptor.stream_id
                    || frame.producer_id != descriptor.producer_id
                    || frame.chunk_seq != self.next_chunk_seq
                    || frame.chunk_seq == u64::MAX
                    || frame.offset != 0
                    || frame.len == 0
                    || frame.len != frame.total_len
                    || frame.total_len > descriptor.chunk_size
                    || frame.flags != 0
                    || frame.event_seq_first > frame.event_seq_last
                    || frame.payload_digest.is_zero()
                {
                    bail!("initial export frame identity, sequence or bounds invalid");
                }
                let mut matching = status.slots.iter().enumerate().filter(|(_, slot)| {
                    slot.flags == ARTIFACT_STREAM_CONTROL_PAGE_SLOT_FLAG_OCCUPIED
                        && slot.chunk_seq == frame.chunk_seq
                        && slot.committed_offset == frame.total_len
                        && slot.event_seq_first == frame.event_seq_first
                        && slot.event_seq_last == frame.event_seq_last
                        && slot.payload_digest == frame.payload_digest
                });
                let slot_index = matching
                    .next()
                    .context("initial export frame is not in a frozen slot")?
                    .0;
                if matching.next().is_some() {
                    bail!("initial export duplicate frozen slot");
                }
                Ok(InitialExportPreparedRecordV1::Chunk { frame, slot_index })
            }
            ArtifactStreamRecordKind::ConfiguredHostAck | ArtifactStreamRecordKind::HostAck => {
                bail!("initial export ACK on record lane")
            }
        }
    }

    /// Returns an ACK only after the exact payload and record are durably saved.
    /// Publishing it to RAM remains a separate operation of the retained reader.
    /// The record's files (chunk payload, record, receipt) go to the sink as
    /// one call, in publication order; the ACK exists only after it returns.
    pub fn persist_with(
        &self,
        prepared: &InitialExportPreparedRecordV1,
        payload: Option<&[u8]>,
        artifact_dir: &Path,
        export_identity: Digest256,
        sink: &impl ImmutableEvidenceSink,
    ) -> Result<Option<ArtifactAckV1>> {
        if export_identity.is_zero() {
            bail!("initial export artifact identity missing");
        }
        let prefix = artifact_dir
            .join("klog2/initial-export")
            .join(hex::encode(export_identity.0));
        let (record, payload_file, payload_sha, ack) = match prepared {
            InitialExportPreparedRecordV1::Descriptor(descriptor) => {
                if payload.is_some() || self.descriptor.is_some() {
                    bail!("initial export descriptor payload or state invalid");
                }
                (
                    ArtifactStreamSplitRecordBytesV2::descriptor(self.next_record_seq, descriptor),
                    None,
                    None,
                    None,
                )
            }
            InitialExportPreparedRecordV1::Chunk { frame, .. } => {
                let bytes = payload.context("initial export frozen payload missing")?;
                if bytes.len() != frame.total_len as usize
                    || artifact_chunk_payload_digest(bytes) != frame.payload_digest.0
                {
                    bail!("initial export frozen payload length or digest mismatch");
                }
                let sha = hex::encode(Sha256::digest(bytes));
                let path = prefix.join(format!("chunk-{:020}-{sha}.klog", frame.chunk_seq));
                let host_commit_seq = self
                    .host_commit_seq
                    .checked_add(1)
                    .context("initial export host commit sequence exhausted")?;
                let ack = ArtifactAckV1 {
                    stream_id: frame.stream_id,
                    producer_id: frame.producer_id,
                    chunk_seq: frame.chunk_seq,
                    committed_offset: frame.total_len,
                    payload_digest: frame.payload_digest,
                    host_commit_seq,
                };
                (
                    ArtifactStreamSplitRecordBytesV2::frame(self.next_record_seq, frame),
                    Some((path, bytes)),
                    Some(sha),
                    Some(ack),
                )
            }
        };
        let payload_path = payload_file.as_ref().map(|(path, _)| path.clone());
        let record_path = prefix.join(format!("record-{:020}.bin", self.next_record_seq));
        let receipt = json!({
            "schema": "kagiroi.initial_export.durable_record.v1",
            "role": "diagnostic_fallback", "acceptance_eligible": false, "release_proof": false,
            "export_identity_digest": hex::encode(export_identity.0),
            "record_seq": self.next_record_seq,
            "record_sha256": hex::encode(Sha256::digest(record.as_bytes())),
            "payload_path": payload_path,
            "payload_sha256": payload_sha,
            "host_commit_seq": ack.as_ref().map(|value| value.host_commit_seq),
            "ack_published": false,
        });
        let receipt_path = prefix.join(format!("record-{:020}.json", self.next_record_seq));
        let receipt_bytes = serde_json::to_vec(&receipt)?;
        // Publication order is unchanged: payload, record, then the receipt
        // that names both. No ACK is returned unless the whole set is durable.
        let mut files: Vec<(&Path, &[u8])> = Vec::with_capacity(3);
        if let Some((path, bytes)) = payload_file.as_ref() {
            files.push((path.as_path(), *bytes));
        }
        files.push((record_path.as_path(), record.as_bytes()));
        files.push((receipt_path.as_path(), receipt_bytes.as_slice()));
        sink.persist_record(artifact_dir, &files)?;
        Ok(ack)
    }

    /// Call only after the retained reader has published the consumer cursor.
    pub fn consumed(&mut self, prepared: InitialExportPreparedRecordV1) {
        match prepared {
            InitialExportPreparedRecordV1::Descriptor(descriptor) => {
                self.next_chunk_seq = descriptor.chunk_seq_start;
                self.descriptor = Some(descriptor);
            }
            InitialExportPreparedRecordV1::Chunk { frame, .. } => {
                self.next_chunk_seq = frame.chunk_seq + 1;
                self.host_commit_seq += 1;
            }
        }
        self.next_record_seq += 1;
    }
}

impl InitialExportStreamCollectorV1 {
    pub fn descriptor(&self) -> Option<&ArtifactStreamDescriptorV1> {
        self.descriptor.as_ref()
    }
    pub fn host_commit_seq(&self) -> u64 {
        self.host_commit_seq
    }
    pub fn counters(&self) -> (u64, u64, u64) {
        (
            self.next_record_seq,
            self.next_chunk_seq,
            self.host_commit_seq,
        )
    }
}
impl InitialExportDiagnosticWindowV1 {
    pub fn chunks(&self) -> &[serde_json::Value] {
        &self.chunks
    }
}
pub(crate) fn parse_single_runtime_chunk_events(
    bytes: &[u8],
) -> Result<Vec<kagiroi_proof::runtime_chunk::RuntimeEvent>> {
    kagiroi_proof::runtime_chunk::parse_single_runtime_chunk_events(bytes)
        .map_err(anyhow::Error::msg)
}
pub(crate) fn validate_runtime_chunk_event_sequence(
    events: &[kagiroi_proof::runtime_chunk::RuntimeEvent],
    last: u64,
) -> Result<u64> {
    kagiroi_proof::runtime_chunk::validate_runtime_event_sequence(
        events.iter().map(|e| e.timestamp_delta),
        last,
    )
    .map_err(anyhow::Error::msg)
}
#[cfg(test)]
mod tests {

    use super::*;
    use abi::klog2::{
        ARTIFACT_STREAM_DESCRIPTOR_FLAG_CONTROL_PAGE_V1, ArtifactStreamControlPageDynamicV1,
        ArtifactStreamControlPageHeaderV1, ArtifactStreamControlPageSlotV1,
        ArtifactStreamControlPageStaticV1, KLOG2_ARTIFACT_STREAM_RING_MAGIC,
        KLOG2_ARTIFACT_STREAM_RING_VERSION_V1, KlogAppEffectEdge, KlogProducerKind,
        KlogShellCommandEdge, KlogWaylandEdge, KlogWaylandWindowReady,
    };
    use abi::proof::TraceId128;
    use libos_common::artifact_stream::artifact_stream_descriptor_digest;
    use libos_common::trace::klog2::{KlogAlignedBuffer, KlogPod, KlogRing};
    use libos_common::xchan2::XChan2LaneId;

    /// Records what the collector hands to its sink.
    #[derive(Default)]
    struct RecordingSink {
        single_files: std::cell::RefCell<Vec<std::path::PathBuf>>,
        records: std::cell::RefCell<Vec<Vec<(std::path::PathBuf, Vec<u8>)>>>,
        fail_records: bool,
    }

    impl ImmutableEvidenceSink for RecordingSink {
        fn persist(&self, _root: &Path, path: &Path, _bytes: &[u8]) -> Result<()> {
            self.single_files.borrow_mut().push(path.to_path_buf());
            Ok(())
        }

        fn persist_record(&self, _root: &Path, files: &[(&Path, &[u8])]) -> Result<()> {
            self.records.borrow_mut().push(
                files
                    .iter()
                    .map(|(path, bytes)| (path.to_path_buf(), bytes.to_vec()))
                    .collect(),
            );
            if self.fail_records {
                bail!("record batch not durable");
            }
            Ok(())
        }
    }

    #[test]
    fn one_record_reaches_the_sink_as_one_ordered_set_and_the_ack_follows_it() {
        let root = Path::new("/evidence");
        let identity = Digest256::from_bytes([5; 32]);
        let prefix = root
            .join("klog2/initial-export")
            .join(hex::encode(identity.0));
        let frame = ArtifactChunkFrameV1 {
            stream_id: TraceId128::from_bytes([3; 16]),
            producer_id: 2,
            chunk_seq: 4,
            len: 4,
            total_len: 4,
            payload_digest: Digest256::from_bytes(artifact_chunk_payload_digest(b"data")),
            ..Default::default()
        };
        let prepared = InitialExportPreparedRecordV1::Chunk {
            frame,
            slot_index: 0,
        };
        let collector = InitialExportStreamCollectorV1::new();

        let sink = RecordingSink::default();
        let ack = collector
            .persist_with(&prepared, Some(b"data"), root, identity, &sink)
            .unwrap()
            .expect("a chunk record returns its ACK");
        assert_eq!(ack.chunk_seq, 4);
        assert_eq!(ack.host_commit_seq, 1);
        assert!(sink.single_files.borrow().is_empty());
        let records = sink.records.borrow();
        assert_eq!(records.len(), 1, "one sink call per record");
        let names: Vec<_> = records[0].iter().map(|(path, _)| path.clone()).collect();
        let sha = hex::encode(Sha256::digest(b"data"));
        assert_eq!(
            names,
            [
                prefix.join(format!("chunk-{:020}-{sha}.klog", 4)),
                prefix.join(format!("record-{:020}.bin", 1)),
                prefix.join(format!("record-{:020}.json", 1)),
            ],
            "payload, record, then the receipt that names both"
        );
        assert_eq!(records[0][0].1, b"data");
        let receipt: serde_json::Value = serde_json::from_slice(&records[0][2].1).unwrap();
        assert_eq!(receipt["payload_sha256"], sha);
        assert_eq!(receipt["host_commit_seq"], 1);
        assert_eq!(receipt["ack_published"], false);

        // A set that did not become durable yields no ACK.
        let failing = RecordingSink {
            fail_records: true,
            ..Default::default()
        };
        assert!(
            collector
                .persist_with(&prepared, Some(b"data"), root, identity, &failing)
                .is_err()
        );
        assert_eq!(failing.records.borrow().len(), 1);

        // A plain per-file function still works; it saves the same set in order.
        let seen = std::cell::RefCell::new(Vec::new());
        let per_file = |_: &Path, path: &Path, _: &[u8]| -> Result<()> {
            seen.borrow_mut().push(path.to_path_buf());
            Ok(())
        };
        collector
            .persist_with(&prepared, Some(b"data"), root, identity, &per_file)
            .unwrap();
        assert_eq!(*seen.borrow(), names);
    }

    #[test]
    fn initial_export_event_sequence_rejects_gap_duplicate_and_reorder_before_ack() {
        let mut backing = KlogAlignedBuffer::<4096>::zeroed();
        let mut frozen = [0; 4096 * 8];
        let mut ring = KlogRing::init_v2_with_frozen_chunks(
            backing.as_mut_slice(),
            &mut frozen,
            4096,
            ActorId::DisplayOS as u32,
            KlogProducerKind::DisplayOS,
            0,
        )
        .unwrap();
        ring.emit_pod(
            KlogEventId::ShellReady as u32,
            ActorId::DisplayOS as u32,
            0,
            0,
            0,
            &KlogWaylandEdge::default(),
        )
        .unwrap();
        let first = ring.freeze_current_chunk_for_artifact_snapshot().unwrap();
        let first = ring
            .frozen_chunk_bytes(first.slot_index as usize)
            .unwrap()
            .to_vec();
        for _ in 0..2 {
            ring.emit_pod(
                KlogEventId::InputDeviceReady as u32,
                ActorId::DisplayOS as u32,
                0,
                0,
                0,
                &KlogWaylandEdge::default(),
            )
            .unwrap();
        }
        let second = ring.freeze_current_chunk_for_artifact_snapshot().unwrap();
        let second = ring
            .frozen_chunk_bytes(second.slot_index as usize)
            .unwrap()
            .to_vec();
        let mut valid = InitialExportPresentableSurfaceWindowV1::default();
        valid.observe_chunk(&first, 0).unwrap();
        valid.observe_chunk(&second, 1).unwrap();
        assert_eq!(valid.last_event_seq, 3);
        for (first_seq, second_seq) in [(1u64, 3u64), (0, 3), (3, 4), (2, 2), (2, 4), (3, 2)] {
            let mut bad = second.clone();
            bad[72..80].copy_from_slice(&first_seq.to_le_bytes());
            bad[160..168].copy_from_slice(&second_seq.to_le_bytes());
            // Encoding remains valid. Only cross-/intra-chunk causal order changed.
            parse_single_runtime_chunk_events(&bad).unwrap();
            let mut window = InitialExportPresentableSurfaceWindowV1::default();
            window.observe_chunk(&first, 0).unwrap();
            assert!(
                window.observe_chunk(&bad, 1).is_err(),
                "accepted {first_seq}, {second_seq}"
            );
            assert!(window.chunks.is_empty(), "no ACK can be credited");
            assert_eq!(window.last_event_seq, 1);
            assert_eq!(window.raw_chunk_sha256.len(), 1);
        }

        // Even a terminal chunk cannot exhaust the producer sequence namespace.
        let mut exhausted = first.clone();
        exhausted[72..80].copy_from_slice(&u64::MAX.to_le_bytes());
        let events = parse_single_runtime_chunk_events(&exhausted).unwrap();
        assert_eq!(
            validate_runtime_chunk_event_sequence(&events, u64::MAX - 1)
                .unwrap_err()
                .to_string(),
            "INITIAL_EXPORT_EVENT_SEQUENCE_EXHAUSTED"
        );
        assert!(validate_runtime_chunk_event_sequence(&[], u64::MAX).is_err());

        // The generic diagnostic parser may stop at a short tail. Live control
        // must account for every committed byte before it can acknowledge it.
        for len in [1, 7, 8, 32, 63] {
            let mut tail = second.clone();
            tail.extend_from_slice(&vec![0x5a; len]);
            let committed = tail.len() as u32;
            tail[36..40].copy_from_slice(&committed.to_le_bytes());
            assert!(parse_single_runtime_chunk_events(&tail).is_err());
        }
    }

    #[test]
    fn presentable_surface_window_requires_exact_command_then_presentable_then_completion() {
        let mut backing = KlogAlignedBuffer::<4096>::zeroed();
        let mut frozen = [0u8; 4096 * 8];
        let mut ring = KlogRing::init_v2_with_frozen_chunks(
            backing.as_mut_slice(),
            &mut frozen,
            4096,
            ActorId::DisplayOS as u32,
            KlogProducerKind::DisplayOS,
            0,
        )
        .unwrap();
        ring.emit_pod(
            KlogEventId::ShellReady as u32,
            ActorId::DisplayOS as u32,
            0,
            0,
            1,
            &KlogWaylandEdge::default(),
        )
        .unwrap();
        let first = ring.freeze_current_chunk_for_artifact_snapshot().unwrap();
        let first_bytes = ring
            .frozen_chunk_bytes(first.slot_index as usize)
            .unwrap()
            .to_vec();
        let mut window = InitialExportPresentableSurfaceWindowV1 {
            expected_stream_id: Some(TraceId128::from_bytes([7; 16])),
            ..Default::default()
        };
        window.observe_chunk(&first_bytes, 0).unwrap();
        assert!(window.shell_ready);
        assert!(!window.command_parsed);

        let command = KlogShellCommandEdge {
            line_seq: 1,
            command_hash: initial_export_shell_command_hash(
                INITIAL_EXPORT_PRESENTABLE_SURFACE_COMMAND,
            ),
            command_len: INITIAL_EXPORT_PRESENTABLE_SURFACE_COMMAND.len() as u32,
            token_count: 3,
            source: 1,
            flags: 0,
        };
        ring.emit_pod(
            KlogEventId::ShellCommandParsed as u32,
            ActorId::DisplayOS as u32,
            0,
            1,
            command.command_hash,
            &command,
        )
        .unwrap();
        ring.emit_pod(
            KlogEventId::AppEffectObserved as u32,
            ActorId::DisplayOS as u32,
            0,
            1,
            1,
            &KlogAppEffectEdge {
                line_seq: 1,
                effect_code: INITIAL_EXPORT_PRESENTABLE_SURFACE_QUEUE_EFFECT_CODE,
                status_code: 2,
                target_entity_id: 0,
                flags: 0,
            },
        )
        .unwrap();
        ring.emit_pod(
            KlogEventId::AppEffectObserved as u32,
            ActorId::DisplayOS as u32,
            0,
            2,
            2,
            &KlogAppEffectEdge {
                line_seq: 2,
                effect_code: INITIAL_EXPORT_PRESENTABLE_SURFACE_SPAWN_EFFECT_CODE,
                status_code: 4,
                target_entity_id: 4103,
                flags: 0,
            },
        )
        .unwrap();
        ring.emit_pod(
            KlogEventId::AppEffectObserved as u32,
            ActorId::DisplayOS as u32,
            0,
            10,
            10,
            &KlogAppEffectEdge {
                line_seq: 10,
                effect_code: INITIAL_EXPORT_PRESENTABLE_SURFACE_PROC_SAMPLE_EFFECT_CODE,
                status_code: 8,
                target_entity_id: 4103,
                flags: 2,
            },
        )
        .unwrap();
        ring.emit_pod(
            KlogEventId::WaylandClientAttached as u32,
            ActorId::DisplayOS as u32,
            4103,
            1,
            0,
            &abi::klog2::KlogPresentableSurfaceProcessEdge {
                session_id: 1,
                client_id: 1,
                tgid: 4103,
                tid: 4103,
                ..abi::klog2::KlogPresentableSurfaceProcessEdge::default()
            },
        )
        .unwrap();
        ring.emit_pod(
            KlogEventId::PresentableSurfaceReady as u32,
            ActorId::DisplayOS as u32,
            1,
            1,
            1,
            &KlogWaylandWindowReady {
                session_id: 1,
                client_id: 1,
                surface_id: 4,
                xdg_surface_id: 6,
                xdg_toplevel_id: 7,
                configure_serial: 2,
                proof_authority: abi::klog2::ProofAuthority::DisplayObserved as u16,
                role: 1,
                lifecycle_level: 1,
                reserved: 0,
            },
        )
        .unwrap();
        ring.emit_pod(
            KlogEventId::ArtifactStreamCompleted as u32,
            ActorId::DisplayOS as u32,
            2,
            2,
            2,
            &ArtifactAckV1 {
                stream_id: TraceId128::from_bytes([7; 16]),
                producer_id: 2,
                chunk_seq: 1,
                ..Default::default()
            },
        )
        .unwrap();
        let second = ring.freeze_current_chunk_for_artifact_snapshot().unwrap();
        let second_bytes = ring
            .frozen_chunk_bytes(second.slot_index as usize)
            .unwrap()
            .to_vec();
        let mut before_send = InitialExportPresentableSurfaceWindowV1::default();
        assert!(before_send.observe_chunk(&second_bytes, 1).is_err());
        for stream in [None, Some(TraceId128::from_bytes([8; 16]))] {
            let mut rebound = InitialExportPresentableSurfaceWindowV1 {
                expected_stream_id: stream,
                ..Default::default()
            };
            rebound.observe_chunk(&first_bytes, 0).unwrap();
            rebound.command_sent = true;
            assert!(rebound.observe_chunk(&second_bytes, 1).is_err());
            assert!(!rebound.stream_completed);
        }
        let parsed = parse_single_runtime_chunk_events(&second_bytes).unwrap();
        let terminal = parsed
            .iter()
            .find(|e| e.event_id == KlogEventId::PresentableSurfaceReady as u32)
            .unwrap();
        assert!(
            kagiroi_proof::runtime_chunk::typed_presentable_surface_terminal_matches_client(
                terminal, 1, 1
            )
        );
        assert!(
            !kagiroi_proof::runtime_chunk::typed_presentable_surface_terminal_matches_client(
                terminal, 1, 2
            )
        );
        assert!(
            !kagiroi_proof::runtime_chunk::typed_presentable_surface_terminal_matches_client(
                terminal, 2, 1
            )
        );
        window.command_sent = true;
        window.observe_chunk(&second_bytes, 1).unwrap();
        assert!(window.command_parsed);
        assert!(window.probe_queued);
        assert!(window.probe_spawned);
        assert_eq!(window.probe_pid, 4103);
        assert_eq!(window.probe_proc_samples[0]["last_run_tick"], 10);
        assert!(window.presentable_surface_ready);
        assert!(window.stream_completed);
    }

    fn fixture() -> (
        ArtifactStreamDescriptorV1,
        ArtifactStreamControlPageV1,
        ArtifactChunkFrameV1,
    ) {
        let mut descriptor = ArtifactStreamDescriptorV1 {
            schema_version: 1,
            flags: ARTIFACT_STREAM_DESCRIPTOR_FLAG_CONTROL_PAGE_V1,
            stream_id: TraceId128::from_bytes([3; 16]),
            producer_id: 2,
            producer_kind: KlogProducerKind::DisplayOS as u16,
            chunk_size: KLOG2_DEFAULT_CHUNK_SIZE,
            ring_base_res_id: 0x8000_1000,
            ring_len: 8 * KLOG2_DEFAULT_CHUNK_SIZE,
            doorbell_res_id: 0xd000_1000,
            ack_doorbell_res_id: 0xd000_1001,
            chunk_seq_start: 4,
            max_inflight_chunks: 8,
            max_fragment_bytes: 4096,
            xchan2_lane: XChan2LaneId::ArtifactStream.as_raw(),
            xchan2_ring_magic: KLOG2_ARTIFACT_STREAM_RING_MAGIC,
            xchan2_ring_version: KLOG2_ARTIFACT_STREAM_RING_VERSION_V1,
            ..Default::default()
        };
        descriptor.descriptor_digest =
            Digest256::from_bytes(artifact_stream_descriptor_digest(&descriptor));
        let frame = ArtifactChunkFrameV1 {
            stream_id: descriptor.stream_id,
            producer_id: descriptor.producer_id,
            chunk_seq: 4,
            len: 4,
            total_len: 4,
            payload_digest: Digest256::from_bytes(artifact_chunk_payload_digest(b"data")),
            ..Default::default()
        };
        let mut page = ArtifactStreamControlPageV1 {
            header: ArtifactStreamControlPageHeaderV1::default(),
            static_body: ArtifactStreamControlPageStaticV1 {
                producer_id: descriptor.producer_id,
                stream_id: descriptor.stream_id,
                chunk_seq_start: descriptor.chunk_seq_start,
                descriptor_digest: descriptor.descriptor_digest,
                ..Default::default()
            },
            dynamic_body: ArtifactStreamControlPageDynamicV1::default(),
            slots: [ArtifactStreamControlPageSlotV1::ZERO; 8],
            reserved: [0; 3008],
        };
        page.slots[7] = ArtifactStreamControlPageSlotV1 {
            flags: ARTIFACT_STREAM_CONTROL_PAGE_SLOT_FLAG_OCCUPIED,
            chunk_seq: 4,
            committed_offset: 4,
            payload_digest: frame.payload_digest,
            ..Default::default()
        };
        (descriptor, page, frame)
    }

    fn record<T: KlogPod>(
        kind: ArtifactStreamRecordKind,
        seq: u64,
        value: &T,
    ) -> ArtifactStreamRecordV1 {
        let mut record = ArtifactStreamRecordV1 {
            kind,
            record_seq: seq,
            payload_len: T::BYTE_LEN as u32,
            ..Default::default()
        };
        value.encode_le(&mut record.payload[..T::BYTE_LEN]);
        record
    }

    #[test]
    fn initial_export_protocol_rejects_gap_foreign_digest_and_reused_slots_without_consuming() {
        let (descriptor, mut page, frame) = fixture();
        let mut collector = InitialExportStreamCollectorV1::new();
        let descriptor_record = record(ArtifactStreamRecordKind::Descriptor, 1, &descriptor);
        let prepared = collector.prepare(&descriptor_record, &page).unwrap();
        assert_eq!(collector.next_record_seq, 1);
        collector.consumed(prepared);
        assert!(collector.prepare(&descriptor_record, &page).is_err());
        let frame_record = record(ArtifactStreamRecordKind::ChunkFrame, 2, &frame);
        let prepared = collector.prepare(&frame_record, &page).unwrap();
        assert!(matches!(
            prepared,
            InitialExportPreparedRecordV1::Chunk { slot_index: 7, .. }
        ));
        let mut bad = frame_record;
        bad.record_seq = 3;
        assert!(collector.prepare(&bad, &page).is_err());
        let mut wrong = frame;
        wrong.producer_id += 1;
        assert!(
            collector
                .prepare(
                    &record(ArtifactStreamRecordKind::ChunkFrame, 2, &wrong),
                    &page
                )
                .is_err()
        );
        wrong = frame;
        wrong.chunk_seq += 1;
        assert!(
            collector
                .prepare(
                    &record(ArtifactStreamRecordKind::ChunkFrame, 2, &wrong),
                    &page
                )
                .is_err()
        );
        page.slots[7].payload_digest = Digest256::from_bytes([8; 32]);
        assert!(collector.prepare(&frame_record, &page).is_err());
        assert_eq!(
            (
                collector.next_record_seq,
                collector.next_chunk_seq,
                collector.host_commit_seq
            ),
            (2, 4, 0)
        );
    }

    /// One DisplayOS event of a probe-order scenario fed to the real window.
    #[derive(Clone, Copy, Debug)]
    enum ProbeOrderEvent {
        /// WAYLAND_PROBE_SPAWN_RESULT for `request_seq` (status 4 = spawned).
        Spawn {
            request_seq: u64,
            pid: u32,
            status: u32,
        },
        /// WaylandClientAttached of process `tgid`/`tid` on `session`/`client`.
        Attach {
            tgid: u32,
            tid: u32,
            session: u32,
            client: u32,
        },
        /// PresentableSurfaceReady of `session`/`client`.
        Presentable { session: u32, client: u32 },
        /// WAYLAND_PROBE_TERMINAL of `pid` (status 6 = exited with `exit`,
        /// 7 = terminal custody unknown).
        Terminal { pid: u32, status: u32, exit: u32 },
        /// ArtifactStreamCompleted bound to `stream`.
        Completed { stream: u8 },
    }

    const PROBE_ORDER_STREAM: u8 = 7;
    const PROBE_ORDER_REQUEST: u64 = 8;
    const PROBE_ORDER_PID: u32 = 4103;

    /// Runs the fixed prefix (shell ready, exact command, queued probe,
    /// Orchestrator dispatch of request 8) and then `events` through
    /// `InitialExportPresentableSurfaceWindowV1::observe_chunk`, in one producer chunk.
    fn run_probe_order(
        events: &[ProbeOrderEvent],
    ) -> (InitialExportPresentableSurfaceWindowV1, Result<()>) {
        let mut backing = KlogAlignedBuffer::<4096>::zeroed();
        let mut frozen = [0u8; 4096 * 8];
        let mut ring = KlogRing::init_v2_with_frozen_chunks(
            backing.as_mut_slice(),
            &mut frozen,
            4096,
            ActorId::DisplayOS as u32,
            KlogProducerKind::DisplayOS,
            0,
        )
        .unwrap();
        let effect =
            |line_seq: u64, effect_code: u32, status_code: u32, target: u32, flags: u32| {
                KlogAppEffectEdge {
                    line_seq,
                    effect_code,
                    status_code,
                    target_entity_id: target,
                    flags,
                }
            };
        ring.emit_pod(
            KlogEventId::ShellReady as u32,
            ActorId::DisplayOS as u32,
            0,
            0,
            1,
            &KlogWaylandEdge::default(),
        )
        .unwrap();
        let command = KlogShellCommandEdge {
            line_seq: 1,
            command_hash: initial_export_shell_command_hash(
                INITIAL_EXPORT_PRESENTABLE_SURFACE_COMMAND,
            ),
            command_len: INITIAL_EXPORT_PRESENTABLE_SURFACE_COMMAND.len() as u32,
            token_count: 3,
            source: 1,
            flags: 0,
        };
        ring.emit_pod(
            KlogEventId::ShellCommandParsed as u32,
            ActorId::DisplayOS as u32,
            0,
            1,
            command.command_hash,
            &command,
        )
        .unwrap();
        for edge in [
            effect(
                1,
                INITIAL_EXPORT_PRESENTABLE_SURFACE_QUEUE_EFFECT_CODE,
                2,
                0,
                0,
            ),
            effect(
                PROBE_ORDER_REQUEST,
                INITIAL_EXPORT_PRESENTABLE_SURFACE_REQUEST_DISPATCH_EFFECT_CODE,
                17,
                1,
                1,
            ),
        ] {
            ring.emit_pod(
                KlogEventId::AppEffectObserved as u32,
                ActorId::DisplayOS as u32,
                0,
                1,
                1,
                &edge,
            )
            .unwrap();
        }
        for event in events {
            match *event {
                ProbeOrderEvent::Spawn {
                    request_seq,
                    pid,
                    status,
                } => ring.emit_pod(
                    KlogEventId::AppEffectObserved as u32,
                    ActorId::DisplayOS as u32,
                    pid,
                    request_seq,
                    request_seq,
                    &effect(
                        request_seq,
                        INITIAL_EXPORT_PRESENTABLE_SURFACE_SPAWN_EFFECT_CODE,
                        status,
                        pid,
                        0,
                    ),
                ),
                ProbeOrderEvent::Attach {
                    tgid,
                    tid,
                    session,
                    client,
                } => ring.emit_pod(
                    KlogEventId::WaylandClientAttached as u32,
                    ActorId::DisplayOS as u32,
                    tgid,
                    u64::from(client),
                    0,
                    &abi::klog2::KlogPresentableSurfaceProcessEdge {
                        session_id: session,
                        client_id: client,
                        tgid,
                        tid,
                        ..abi::klog2::KlogPresentableSurfaceProcessEdge::default()
                    },
                ),
                ProbeOrderEvent::Presentable { session, client } => ring.emit_pod(
                    KlogEventId::PresentableSurfaceReady as u32,
                    ActorId::DisplayOS as u32,
                    client,
                    u64::from(session),
                    1,
                    &KlogWaylandWindowReady {
                        session_id: session,
                        client_id: client,
                        surface_id: 4,
                        xdg_surface_id: 6,
                        xdg_toplevel_id: 7,
                        configure_serial: 2,
                        proof_authority: abi::klog2::ProofAuthority::DisplayObserved as u16,
                        role: 1,
                        lifecycle_level: 1,
                        reserved: 0,
                    },
                ),
                ProbeOrderEvent::Terminal { pid, status, exit } => ring.emit_pod(
                    KlogEventId::AppEffectObserved as u32,
                    ActorId::DisplayOS as u32,
                    pid,
                    u64::from(pid),
                    u64::from(pid),
                    &effect(
                        u64::from(pid),
                        INITIAL_EXPORT_PRESENTABLE_SURFACE_TERMINAL_EFFECT_CODE,
                        status,
                        pid,
                        exit,
                    ),
                ),
                ProbeOrderEvent::Completed { stream } => ring.emit_pod(
                    KlogEventId::ArtifactStreamCompleted as u32,
                    ActorId::DisplayOS as u32,
                    2,
                    2,
                    2,
                    &ArtifactAckV1 {
                        stream_id: TraceId128::from_bytes([stream; 16]),
                        producer_id: 2,
                        chunk_seq: 0,
                        ..Default::default()
                    },
                ),
            }
            .unwrap();
        }
        let snapshot = ring.freeze_current_chunk_for_artifact_snapshot().unwrap();
        let bytes = ring
            .frozen_chunk_bytes(snapshot.slot_index as usize)
            .unwrap()
            .to_vec();
        let mut window = InitialExportPresentableSurfaceWindowV1 {
            expected_stream_id: Some(TraceId128::from_bytes([PROBE_ORDER_STREAM; 16])),
            command_sent: true,
            ..Default::default()
        };
        let result = window.observe_chunk(&bytes, 0);
        (window, result)
    }

    fn probe_spawned() -> ProbeOrderEvent {
        ProbeOrderEvent::Spawn {
            request_seq: PROBE_ORDER_REQUEST,
            pid: PROBE_ORDER_PID,
            status: 4,
        }
    }

    fn probe_attached() -> ProbeOrderEvent {
        ProbeOrderEvent::Attach {
            tgid: PROBE_ORDER_PID,
            tid: PROBE_ORDER_PID,
            session: 1,
            client: 1,
        }
    }

    fn probe_presentable() -> ProbeOrderEvent {
        ProbeOrderEvent::Presentable {
            session: 1,
            client: 1,
        }
    }

    fn probe_exited(exit: u32) -> ProbeOrderEvent {
        ProbeOrderEvent::Terminal {
            pid: PROBE_ORDER_PID,
            status: 6,
            exit,
        }
    }

    fn completed() -> ProbeOrderEvent {
        ProbeOrderEvent::Completed {
            stream: PROBE_ORDER_STREAM,
        }
    }

    fn assert_probe_closed(window: &InitialExportPresentableSurfaceWindowV1, result: &Result<()>) {
        assert!(result.is_ok(), "{result:?}");
        assert!(window.probe_spawned);
        assert_eq!(window.probe_pid, PROBE_ORDER_PID);
        assert_eq!(window.probe_client, Some((1, 1)));
        assert!(window.presentable_surface_ready);
        assert!(window.stream_completed);
    }

    fn assert_rejected(result: &Result<()>, reason: &str) {
        let error = result.as_ref().expect_err("must not close").to_string();
        assert_eq!(error, reason);
    }

    /// The spawn result is the parent's consumption of the response; the
    /// child may already run, attach and present before it. Each order is
    /// accepted only when the same request, PID and client bind together.
    #[test]
    fn presentable_surface_window_reconciles_probe_evidence_independent_of_arrival_order() {
        // Spawn result first: the existing order.
        let (window, result) = run_probe_order(&[
            probe_spawned(),
            probe_attached(),
            probe_presentable(),
            completed(),
        ]);
        assert_probe_closed(&window, &result);
        assert!(!window.presentable_before_spawn_result);

        // The child attaches before the parent consumes the spawn response.
        let (window, result) = run_probe_order(&[
            probe_attached(),
            probe_spawned(),
            probe_presentable(),
            completed(),
        ]);
        assert_probe_closed(&window, &result);
        assert!(!window.presentable_before_spawn_result);

        // The reported surface-capture order: attach and present before the spawn result.
        let (window, result) = run_probe_order(&[
            probe_attached(),
            probe_presentable(),
            probe_spawned(),
            completed(),
        ]);
        assert_probe_closed(&window, &result);
        assert!(
            window.presentable_before_spawn_result,
            "arrival order is kept, not rewritten"
        );

        // Presentable before the spawn result and the probe's attach after it.
        let (window, result) = run_probe_order(&[
            probe_presentable(),
            probe_spawned(),
            probe_attached(),
            completed(),
        ]);
        assert_probe_closed(&window, &result);
        assert!(window.presentable_before_spawn_result);
    }

    #[test]
    fn presentable_surface_window_does_not_close_on_a_failed_unknown_duplicate_or_foreign_exit() {
        let terminal = |pid, status| ProbeOrderEvent::Terminal {
            pid,
            status,
            exit: 0,
        };
        let failed = "INITIAL_EXPORT_PRESENTABLE_SURFACE_PROBE_TERMINATED_BEFORE_CLOSURE";
        let foreign = "INITIAL_EXPORT_PRESENTABLE_SURFACE_PROBE_TERMINAL_IDENTITY_INVALID";
        for (events, reason) in [
            // A nonzero exit after the window, and terminal custody unknown.
            (
                &[probe_attached(), probe_presentable(), probe_exited(12)][..],
                failed,
            ),
            (
                &[probe_attached(), terminal(PROBE_ORDER_PID, 7)][..],
                failed,
            ),
            // DisplayOS observes one terminal per spawned PID.
            (
                &[probe_exited(0), probe_exited(0)][..],
                "INITIAL_EXPORT_PRESENTABLE_SURFACE_PROBE_TERMINAL_DUPLICATE",
            ),
            // Another PID and a reused slot of the probe PID.
            (&[terminal(PROBE_ORDER_PID + 1, 6)][..], foreign),
            (
                &[terminal(
                    PROBE_ORDER_PID + (1 << abi::proc::PID_INDEX_BITS_V1),
                    6,
                )][..],
                foreign,
            ),
            // A clean exit does not stand in for the probe's own window.
            (
                &[probe_attached(), probe_exited(0), completed()][..],
                "INITIAL_EXPORT_PRESENTABLE_SURFACE_COMPLETION_CAUSALITY_INVALID",
            ),
        ] {
            let events = [&[probe_spawned()][..], events].concat();
            let (window, result) = run_probe_order(&events);
            assert_rejected(&result, reason);
            assert!(!window.stream_completed);
        }
    }

    #[test]
    fn presentable_surface_window_does_not_close_on_foreign_or_missing_probe_evidence() {
        let attach = |tgid, tid| ProbeOrderEvent::Attach {
            tgid,
            tid,
            session: 1,
            client: 1,
        };
        let presentable = |session, client| ProbeOrderEvent::Presentable { session, client };
        // PIDs are generation-tagged: the same slot in another generation is another process.
        let reused_slot = PROBE_ORDER_PID + (1 << abi::proc::PID_INDEX_BITS_V1);
        for events in [
            // Another client's window, and the same client id in another session.
            &[probe_attached(), presentable(1, 2), probe_spawned()][..],
            &[probe_attached(), presentable(2, 1), probe_spawned()][..],
            // Another process, a reused slot, and a thread that is not the leader.
            &[
                attach(PROBE_ORDER_PID + 1, PROBE_ORDER_PID + 1),
                probe_presentable(),
                probe_spawned(),
            ][..],
            &[
                attach(reused_slot, reused_slot),
                probe_presentable(),
                probe_spawned(),
            ][..],
            &[
                attach(PROBE_ORDER_PID, PROBE_ORDER_PID + 1),
                probe_presentable(),
                probe_spawned(),
            ][..],
            // No spawn result at all.
            &[probe_attached(), probe_presentable()][..],
        ] {
            let events = [events, &[completed()][..]].concat();
            let (window, result) = run_probe_order(&events);
            assert_rejected(
                &result,
                "INITIAL_EXPORT_PRESENTABLE_SURFACE_COMPLETION_CAUSALITY_INVALID",
            );
            assert!(!window.presentable_surface_ready);
        }
    }

    #[test]
    fn initial_export_diagnostic_requires_both_distinct_consumed_acks() {
        let (descriptor, mut status, frame) = fixture();
        let first = ArtifactAckV1 {
            stream_id: descriptor.stream_id,
            producer_id: descriptor.producer_id,
            chunk_seq: 0,
            committed_offset: frame.total_len,
            payload_digest: frame.payload_digest,
            host_commit_seq: 1,
        };
        status.header.publication_seq = 2;
        status.dynamic_body.last_host_commit_seq = 1;
        let mut window = InitialExportDiagnosticWindowV1::new();
        assert!(
            !window
                .observe_consumed_ack(&first, 2, 232, 96, &status)
                .unwrap()
        );
        assert_eq!(window.chunks.len(), 1);

        let second = ArtifactAckV1 {
            chunk_seq: 1,
            host_commit_seq: 2,
            ..first
        };
        status.header.publication_seq = 4;
        status.dynamic_body.last_host_commit_seq = 2;
        for invalid in [
            ArtifactAckV1 {
                chunk_seq: 0,
                ..second
            },
            ArtifactAckV1 {
                chunk_seq: 2,
                ..second
            },
            ArtifactAckV1 {
                host_commit_seq: 1,
                ..second
            },
        ] {
            assert!(
                window
                    .observe_consumed_ack(&invalid, 3, 464, 192, &status)
                    .is_err()
            );
            assert_eq!(window.chunks.len(), 1);
        }
        assert!(
            window
                .observe_consumed_ack(&second, 3, 464, 96, &status)
                .is_err()
        );
        status.header.publication_seq = 2;
        assert!(
            window
                .observe_consumed_ack(&second, 3, 464, 192, &status)
                .is_err()
        );
        status.header.publication_seq = 4;
        assert!(
            window
                .observe_consumed_ack(&second, 3, 464, 192, &status)
                .unwrap()
        );
        assert_eq!(window.chunks.len(), 2);
        assert!(
            window
                .observe_consumed_ack(&second, 3, 464, 288, &status)
                .is_err()
        );
    }

    #[test]
    fn presentable_surface_window_rejects_mismatched_request_status_run_and_ambiguous_binding() {
        // A spawn result for another request than the dispatched one.
        let wrong_request = ProbeOrderEvent::Spawn {
            request_seq: PROBE_ORDER_REQUEST + 1,
            pid: PROBE_ORDER_PID,
            status: 4,
        };
        let (_, result) = run_probe_order(&[
            probe_attached(),
            probe_presentable(),
            wrong_request,
            completed(),
        ]);
        assert_rejected(
            &result,
            "INITIAL_EXPORT_PRESENTABLE_SURFACE_PROBE_SPAWN_REJECTED",
        );

        // A failed spawn result after early evidence.
        let failed = ProbeOrderEvent::Spawn {
            request_seq: PROBE_ORDER_REQUEST,
            pid: 0,
            status: 5,
        };
        let (_, result) = run_probe_order(&[probe_attached(), probe_presentable(), failed]);
        assert_rejected(
            &result,
            "INITIAL_EXPORT_PRESENTABLE_SURFACE_PROBE_SPAWN_REJECTED",
        );

        // Completion of another run's stream.
        let other_run = ProbeOrderEvent::Completed {
            stream: PROBE_ORDER_STREAM + 1,
        };
        let (_, result) = run_probe_order(&[
            probe_attached(),
            probe_presentable(),
            probe_spawned(),
            other_run,
        ]);
        assert_rejected(
            &result,
            "INITIAL_EXPORT_PRESENTABLE_SURFACE_COMPLETION_BINDING_INVALID",
        );

        // One process announcing two different clients before the result.
        let rebound = ProbeOrderEvent::Attach {
            tgid: PROBE_ORDER_PID,
            tid: PROBE_ORDER_PID,
            session: 1,
            client: 2,
        };
        let (_, result) = run_probe_order(&[probe_attached(), rebound, probe_spawned()]);
        assert_rejected(
            &result,
            "INITIAL_EXPORT_PRESENTABLE_SURFACE_CLIENT_BINDING_AMBIGUOUS",
        );
    }

    #[test]
    fn presentable_surface_window_accepts_only_publication_doorbell_dispatch_records() {
        let observe = |status_code: u32, detail: u32| {
            let mut backing = KlogAlignedBuffer::<4096>::zeroed();
            let mut frozen = [0u8; 4096 * 8];
            let mut ring = KlogRing::init_v2_with_frozen_chunks(
                backing.as_mut_slice(),
                &mut frozen,
                4096,
                ActorId::DisplayOS as u32,
                KlogProducerKind::DisplayOS,
                0,
            )
            .unwrap();
            ring.emit_pod(
                KlogEventId::AppEffectObserved as u32,
                ActorId::DisplayOS as u32,
                0,
                7,
                7,
                &KlogAppEffectEdge {
                    line_seq: 7,
                    effect_code: INITIAL_EXPORT_PRESENTABLE_SURFACE_REQUEST_DISPATCH_EFFECT_CODE,
                    status_code,
                    target_entity_id: 1,
                    flags: detail,
                },
            )
            .unwrap();
            let chunk = ring.freeze_current_chunk_for_artifact_snapshot().unwrap();
            let bytes = ring
                .frozen_chunk_bytes(chunk.slot_index as usize)
                .unwrap()
                .to_vec();
            let mut window = InitialExportPresentableSurfaceWindowV1 {
                command_parsed: true,
                ..Default::default()
            };
            window.observe_chunk(&bytes, 0).map(|()| window)
        };
        for detail in 1..=4 {
            let window = observe(17, detail).unwrap();
            assert_eq!(
                window.probe_orchestrator_dispatch.as_ref().unwrap()["detail"],
                detail
            );
        }
        // The retired handoff outcomes and undefined doorbell details are
        // rejected; there is no dual acceptance of the old contract.
        for (status_code, detail) in [
            (12, 0),
            (13, 1),
            (13, 2),
            (13, 3),
            (13, 4),
            (17, 0),
            (17, 5),
        ] {
            assert!(
                observe(status_code, detail).is_err(),
                "({status_code}, {detail}) must be rejected"
            );
        }
    }
}

#[cfg(unix)]
pub fn capture_initial_export_operation_once<R: crate::InitialExportRuntime>(
    artifact_dir: std::path::PathBuf,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    timeout: std::time::Duration,
    runtime: &R,
    custody: crate::reader::InitialExportRamReaderCustodyV1,
    window: impl InitialExportOperationWindow,
    persist_immutable: impl Fn(&Path, &Path, &[u8]) -> Result<()>,
) -> Result<serde_json::Value> {
    capture_initial_export_operation_with_sink_once(
        artifact_dir,
        stop,
        timeout,
        runtime,
        custody,
        window,
        persist_immutable,
    )
}

/// [`capture_initial_export_operation_once`] for a sink that can save one
/// record's files as a set (see [`ImmutableEvidenceSink::persist_record`]).
#[cfg(unix)]
pub fn capture_initial_export_operation_with_sink_once<R: crate::InitialExportRuntime>(
    artifact_dir: std::path::PathBuf,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    timeout: std::time::Duration,
    runtime: &R,
    custody: crate::reader::InitialExportRamReaderCustodyV1,
    mut window: impl InitialExportOperationWindow,
    sink: impl ImmutableEvidenceSink,
) -> Result<serde_json::Value> {
    use crate::InitialExportExecution;
    use crate::reader::InitialExportAuthorityObservationV1 as Observation;
    use std::time::Instant;

    let startup_deadline = Instant::now()
        .checked_add(timeout)
        .context("INITIAL_EXPORT_OPERATION_STARTUP_DEADLINE_OVERFLOW")?;
    let started = runtime
        .wait_started(startup_deadline, &stop)
        .map_err(|error| {
            anyhow::anyhow!("INITIAL_EXPORT_OPERATION_EXECUTION_NOT_STARTED: {error}")
        })?;
    let deadline = started
        .execution_epoch()
        .checked_add(timeout)
        .context("INITIAL_EXPORT_OPERATION_EXECUTION_DEADLINE_OVERFLOW")?;
    let mut reader = custody
        .bind(started.clone())?
        .context("INITIAL_EXPORT_OPERATION_KERNEL_CONTRACT_MISSING")?;
    loop {
        match reader.observe()? {
            Observation::Observed(_) => break,
            Observation::Unpublished | Observation::ClosedOrChanging => {
                wait_capture_tick(deadline, &stop, "operation_export_publication")?;
            }
        }
    }
    let mut capture = reader.into_capture()?;
    window.bind_export(capture.export())?;
    let export_identity = capture.export().export_identity_digest;
    let mut collector = InitialExportStreamCollectorV1::new();
    // The ACK whose guest consumption is being awaited, for the failure record.
    let mut ack_wait: Option<AckConsumptionWaitV1> = None;
    let mut pacing = RecordPacingV1::default();
    let result: Result<serde_json::Value> = (|| {
        loop {
            check_capture_deadline(deadline, &stop, "operation_record")?;
            window.check_deadline()?;
            let Some((record, next)) = capture.peek_record()? else {
                wait_capture_tick(deadline, &stop, "operation_record")?;
                continue;
            };
            let Some(status) = capture.status()? else {
                wait_capture_tick(deadline, &stop, "operation_status")?;
                continue;
            };
            let prepared = collector.prepare(&record, &status)?;
            if let InitialExportPreparedRecordV1::Descriptor(descriptor) = &prepared {
                if descriptor.chunk_seq_start != 0 {
                    bail!("INITIAL_EXPORT_OPERATION_WINDOW_START_INVALID");
                }
                window.set_stream(descriptor.stream_id);
            }
            let payload = match &prepared {
                InitialExportPreparedRecordV1::Descriptor(_) => None,
                InitialExportPreparedRecordV1::Chunk { frame, slot_index } => {
                    Some(capture.frozen_payload(*slot_index, frame.total_len)?)
                }
            };
            let persist_started = Instant::now();
            let ack = collector.persist_with(
                &prepared,
                payload.as_deref(),
                &artifact_dir,
                export_identity,
                &sink,
            )?;
            pacing.observe(persist_started.elapsed(), &status);
            if let (InitialExportPreparedRecordV1::Chunk { frame, .. }, Some(bytes)) =
                (&prepared, payload.as_deref())
            {
                window.observe_chunk(bytes, frame.chunk_seq)?;
            }
            check_capture_deadline(deadline, &stop, "operation_durable_record")?;
            let published = capture.commit_record(&record, next, ack.as_ref())?;
            collector.consumed(prepared);
            let Some((ack, published)) = ack.zip(published) else {
                continue;
            };
            ack_wait = Some(AckConsumptionWaitV1::published(
                ack.host_commit_seq,
                status.dynamic_body.status_generation,
            ));
            let mut next_status_check =
                std::time::Instant::now() + std::time::Duration::from_millis(250);
            loop {
                check_capture_deadline(deadline, &stop, "operation_guest_ack_consumption")?;
                window.check_deadline()?;
                if capture.ack_consumed(published)? {
                    if let Some(final_status) = capture.status()? {
                        if final_status.dynamic_body.last_host_commit_seq > ack.host_commit_seq {
                            bail!("INITIAL_EXPORT_OPERATION_UNEXPECTED_HOST_COMMIT");
                        }
                        if final_status.dynamic_body.last_host_commit_seq == ack.host_commit_seq
                            && final_status.dynamic_body.last_host_commit_seq
                                > status.dynamic_body.last_host_commit_seq
                        {
                            let complete = window.observe_ack(
                                &ack,
                                record.record_seq,
                                next,
                                published,
                                &final_status,
                            )?;
                            if let Some(input) = window.mailbox_input() {
                                capture.publish_hello_hotload_input(input)?;
                            }
                            let paced = window.paced_serial_line();
                            if let Some(command) = window.command_to_send() {
                                let budget = std::time::Duration::from_secs(5);
                                if paced {
                                    write_paced_line(command, budget, |part, left| {
                                        started.write_serial_bounded(part, left)
                                    })?;
                                } else {
                                    started.write_serial_bounded(command, budget)?;
                                }
                            }
                            if let Some(input) = window.input_step_to_send() {
                                started.send_fixed_input_step(
                                    &input,
                                    std::time::Duration::from_secs(20),
                                )?;
                            }
                            if complete {
                                if collector.host_commit_seq() != window.chunk_count() as u64 {
                                    bail!("INITIAL_EXPORT_OPERATION_COMMIT_COUNT_INVALID");
                                }
                                let descriptor = collector
                                    .descriptor()
                                    .context("INITIAL_EXPORT_OPERATION_DESCRIPTOR_MISSING")?;
                                let mut report =
                                    window.report(descriptor, capture.diagnostic_binding());
                                report["unpublished_status_observations"] =
                                    json!(capture.unpublished_status_observations());
                                report["pending_status_observations"] =
                                    json!(capture.pending_status_observations());
                                let path = artifact_dir
                                    .join("klog2/initial-export")
                                    .join(hex::encode(export_identity.0))
                                    .join(format!("{}-window-diagnostic.json", window.name()));
                                sink.persist(&artifact_dir, &path, &serde_json::to_vec(&report)?)?;
                                return Ok(report);
                            }
                            break;
                        }
                    }
                }
                // An invalidated producer can no longer consume this ACK.
                // Validate a fresh page on a slow wait so the failure records
                // the current guest state rather than the pre-ACK frontier.
                if std::time::Instant::now() >= next_status_check {
                    if let (Some(current), Some(wait)) = (capture.status()?, ack_wait.as_mut()) {
                        wait.observe(current.dynamic_body.status_generation);
                    }
                    next_status_check =
                        std::time::Instant::now() + std::time::Duration::from_millis(250);
                }
                wait_capture_tick(deadline, &stop, "operation_guest_ack_consumption")?;
            }
            ack_wait = None;
        }
    })();
    if let Err(error) = &result {
        let report = json!({
            "schema": format!("kagiroi.initial_export.{}_capture_failure.v1", window.name()),
            "role": "diagnostic_fallback",
            "acceptance_eligible": false,
            "release_proof": false,
            "direct_merge": false,
            "error": error.to_string(),
            "milestones": window.diagnostic(),
            "last_observed": capture.diagnostic_progress(),
            // Present only when the run ended while an ACK awaited the guest.
            "ack_consumption_wait": ack_wait.as_ref().map(AckConsumptionWaitV1::diagnostic),
            "host_record_pacing": pacing.diagnostic(),
        });
        sink.persist(
            &artifact_dir,
            &artifact_dir.join(format!(
                "initial-export-{}-capture-failure.json",
                window.name()
            )),
            &serde_json::to_vec(&report)?,
        )?;
    }
    result
}

/// Where a capture saves immutable evidence under its root.
///
/// `persist` returns only when the file's content and its published name are
/// durable. `persist_record` takes every file of one stream record in
/// publication order and returns only when all of them are durable, so the
/// caller may publish the record's ACK afterwards. The default saves them one
/// by one; a sink may make the set one durability batch, never less durable.
pub trait ImmutableEvidenceSink {
    fn persist(&self, root: &Path, path: &Path, bytes: &[u8]) -> Result<()>;

    fn persist_record(&self, root: &Path, files: &[(&Path, &[u8])]) -> Result<()> {
        for (path, bytes) in files {
            self.persist(root, path, bytes)?;
        }
        Ok(())
    }
}

impl<F> ImmutableEvidenceSink for F
where
    F: Fn(&Path, &Path, &[u8]) -> Result<()>,
{
    fn persist(&self, root: &Path, path: &Path, bytes: &[u8]) -> Result<()> {
        self(root, path, bytes)
    }
}

/// Host-side point observations of one wait for the guest to consume a
/// published ACK. The status generation is the guest publisher's own counter:
/// it advances on every publish tick, so a wait in which it stays still is a
/// guest that stopped publishing, and one in which it advances is a guest
/// that published without consuming. Diagnostic only; nothing waits on it.
struct AckConsumptionWaitV1 {
    host_commit_seq: u64,
    published_at: std::time::Instant,
    status_generation_before_publication: u64,
    first_status_generation: Option<u64>,
    last_status_generation: Option<u64>,
    last_status_generation_change: Option<std::time::Instant>,
    status_observations: u64,
}

impl AckConsumptionWaitV1 {
    fn published(host_commit_seq: u64, status_generation_before_publication: u64) -> Self {
        Self {
            host_commit_seq,
            published_at: std::time::Instant::now(),
            status_generation_before_publication,
            first_status_generation: None,
            last_status_generation: None,
            last_status_generation_change: None,
            status_observations: 0,
        }
    }

    fn observe(&mut self, status_generation: u64) {
        self.status_observations = self.status_observations.saturating_add(1);
        self.first_status_generation
            .get_or_insert(status_generation);
        if self
            .last_status_generation
            .unwrap_or(self.status_generation_before_publication)
            != status_generation
        {
            self.last_status_generation_change = Some(std::time::Instant::now());
        }
        self.last_status_generation = Some(status_generation);
    }

    fn diagnostic(&self) -> serde_json::Value {
        let now = std::time::Instant::now();
        let millis = |since: std::time::Instant| {
            u64::try_from(now.saturating_duration_since(since).as_millis()).unwrap_or(u64::MAX)
        };
        json!({
            "host_commit_seq": self.host_commit_seq,
            "ms_since_ack_publication": millis(self.published_at),
            "status_generation_before_ack_publication": self.status_generation_before_publication,
            "first_status_generation_in_wait": self.first_status_generation,
            "last_status_generation_in_wait": self.last_status_generation,
            "ms_since_last_status_generation_change": self
                .last_status_generation_change
                .map(millis),
            "status_observations_in_wait": self.status_observations,
            "point_observation_only": true,
        })
    }
}

/// Host-side pace of this capture up to its end: how long the durable step of
/// one record took, and how full the guest's frozen slots were in the status
/// read with each record. Diagnostic only; nothing waits on it.
#[derive(Default)]
struct RecordPacingV1 {
    records: u64,
    persist_ms_last: u64,
    persist_ms_max: u64,
    persist_ms_total: u64,
    peak_frozen_chunk_count: u16,
    peak_occupied_slot_count: u16,
}

impl RecordPacingV1 {
    fn observe(&mut self, persist: std::time::Duration, status: &ArtifactStreamControlPageV1) {
        let millis = u64::try_from(persist.as_millis()).unwrap_or(u64::MAX);
        self.records = self.records.saturating_add(1);
        self.persist_ms_last = millis;
        self.persist_ms_max = self.persist_ms_max.max(millis);
        self.persist_ms_total = self.persist_ms_total.saturating_add(millis);
        self.peak_frozen_chunk_count = self
            .peak_frozen_chunk_count
            .max(status.dynamic_body.frozen_chunk_count);
        self.peak_occupied_slot_count = self
            .peak_occupied_slot_count
            .max(status.dynamic_body.occupied_slot_count);
    }

    fn diagnostic(&self) -> serde_json::Value {
        json!({
            "durable_records": self.records,
            "persist_ms_last": self.persist_ms_last,
            "persist_ms_max": self.persist_ms_max,
            "persist_ms_total": self.persist_ms_total,
            "peak_frozen_chunk_count": self.peak_frozen_chunk_count,
            "peak_occupied_slot_count": self.peak_occupied_slot_count,
            "point_observation_only": true,
        })
    }
}

#[cfg(unix)]
pub fn check_capture_deadline(
    deadline: std::time::Instant,
    stop: &std::sync::atomic::AtomicBool,
    stage: &str,
) -> Result<()> {
    if stop.load(std::sync::atomic::Ordering::SeqCst) {
        bail!("INITIAL_EXPORT_CAPTURE_STOPPED: {stage}");
    }
    if std::time::Instant::now() >= deadline {
        bail!("INITIAL_EXPORT_CAPTURE_INCOMPLETE: {stage}");
    }
    Ok(())
}

#[cfg(unix)]
pub fn wait_capture_tick(
    deadline: std::time::Instant,
    stop: &std::sync::atomic::AtomicBool,
    stage: &str,
) -> Result<()> {
    check_capture_deadline(deadline, stop, stage)?;
    std::thread::sleep(
        std::time::Duration::from_millis(5)
            .min(deadline.saturating_duration_since(std::time::Instant::now())),
    );
    Ok(())
}
