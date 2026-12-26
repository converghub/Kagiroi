//! Retain the DisplayOS receipt produced by one fixed storage operation.

use abi::klog2::{
    ActorId, ArtifactAckV1, ArtifactStreamControlPageV1, ArtifactStreamDescriptorV1, KlogEventId,
    KlogStorageFileRejectedV1, event_class_of,
};
use abi::proof::TraceId128;
use abi::storage_channel::{
    STORAGE_CHANNEL_OP_FILE_LOAD_V1, STORAGE_CHANNEL_OP_FILE_SAVE_V1,
    STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1, file_name_digest, file_payload_digest,
};
use anyhow::{Context, Result, ensure};
use kagiroi_artifact_stream_host::initial_export_stream::InitialExportOperationWindow;
use kagiroi_proof::runtime_chunk::{
    RuntimeEvent, parse_single_runtime_chunk_events, validate_runtime_event_sequence,
};
use kagiroi_proof::storage_file::decode_storage_file_completed_payload_v1;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub(super) mod service;

const MAX_CHUNKS: usize = 1024;

#[derive(Clone, Copy)]
pub(crate) enum StorageOperation {
    Save,
    Read,
}

impl StorageOperation {
    fn opcode(self) -> u32 {
        match self {
            Self::Save => STORAGE_CHANNEL_OP_FILE_SAVE_V1,
            Self::Read => STORAGE_CHANNEL_OP_FILE_LOAD_V1,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum StorageFileVersion {
    Original,
    Replacement,
}

pub(crate) struct StorageFileProbe {
    /// Wait for an acknowledged route before a single-line action.
    confirm_route: bool,
    preceding: Vec<service::Expected>,
    operation: StorageOperation,
    command: Option<String>,
    name_digest: [u8; 32],
    payload_digest: [u8; 32],
    payload: String,
    build_volume: bool,
    pub(super) process_limit: Option<u32>,
}

impl StorageFileProbe {
    pub(super) fn new(
        run_id: &str,
        operation: StorageOperation,
        version: StorageFileVersion,
    ) -> Self {
        let nonce = hex::encode(&Sha256::digest(run_id.as_bytes())[..16]);
        let name = format!("reboot-{nonce}");
        let payload = match version {
            StorageFileVersion::Original => format!("kagiroi-{nonce}"),
            StorageFileVersion::Replacement => format!("updated-{nonce}"),
        };
        // Only source-fixed ASCII and the hex nonce can reach the guest.
        let command = match operation {
            StorageOperation::Save => format!("route 0\nstorage persist-write {name} {payload}\n"),
            StorageOperation::Read => format!("route 0\nstorage persist-read {name}\n"),
        };
        Self {
            confirm_route: false,
            preceding: Vec::new(),
            operation,
            command: Some(command),
            name_digest: file_name_digest(STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1, name.as_bytes()),
            payload_digest: file_payload_digest(payload.as_bytes()),
            payload,
            build_volume: false,
            process_limit: None,
        }
    }

    pub(super) fn shell_composition(operation: StorageOperation, remount: bool) -> Self {
        let payload = "side = left\nlight = dawn\nmotion = on\npanels = frame, services, leases, windows, counters\n";
        Self {
            confirm_route: false,
            preceding: Vec::new(),
            operation,
            command: match operation {
                StorageOperation::Save if remount => Some(
                    "route 0\nstorage unmount\nshell side left\nshell save\nstorage mount\n".into(),
                ),
                StorageOperation::Save => Some("route 0\nshell side left\nshell save\n".into()),
                // DisplayOS cold-loads the file without any host input.
                StorageOperation::Read => None,
            },
            name_digest: file_name_digest(STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1, b"shell.conf"),
            payload_digest: file_payload_digest(payload.as_bytes()),
            payload: payload.into(),
            build_volume: false,
            process_limit: None,
        }
    }

    pub(super) fn build_volume(
        volume: abi::storage::build_volume::BuildVolume,
        operation: StorageOperation,
    ) -> Self {
        let name = std::str::from_utf8(&volume.name).expect("hex name");
        let payload = hex::encode(volume.digest);
        let command = match operation {
            StorageOperation::Save => format!("route 0\nstorage build-copy {name} {payload}\n"),
            StorageOperation::Read => format!("route 0\nstorage build-verify {name}\n"),
        };
        Self {
            confirm_route: false,
            preceding: Vec::new(),
            operation,
            command: Some(command),
            name_digest: file_name_digest(STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1, name.as_bytes()),
            payload_digest: file_payload_digest(payload.as_bytes()),
            payload,
            build_volume: true,
            process_limit: None,
        }
    }
    fn opcode(&self) -> u32 {
        if self.build_volume {
            match self.operation {
                StorageOperation::Save => abi::storage::build_volume::COPY,
                StorageOperation::Read => abi::storage::build_volume::VERIFY,
            }
        } else {
            self.operation.opcode()
        }
    }
    pub(crate) fn name_digest(&self) -> [u8; 32] {
        self.name_digest
    }

    pub(crate) fn payload(&self) -> &[u8] {
        self.payload.as_bytes()
    }

    pub(crate) fn expected(&self) -> Value {
        let mut value = json!({
            "kind": if self.command.is_none() { "shell_composition_cold_restore" } else { "fixed_storage_file" },
            "opcode": self.opcode(),
            "name_digest": hex::encode(self.name_digest),
            "payload_digest": hex::encode(self.payload_digest),
            "byte_len": self.payload.len(),
        });
        if let Some(limit) = self.process_limit {
            value["diagnostics_process_limit"] = json!(limit);
        }
        value
    }
}

pub(crate) struct StorageFileWindow<'a> {
    probe: &'a StorageFileProbe,
    finish_on_dispatch: bool,
    service_frames: Vec<(u64, u32, u32)>,
    shell_ready_chunk: Option<u64>,
    route_sent: bool,
    route_chunk: Option<u64>,
    command_sent: bool,
    preceding_seen: usize,
    event: Option<RuntimeEvent>,
    stream_id: Option<TraceId128>,
    last_event_seq: u64,
    last_ack_cursor: u64,
    last_publication_seq: u64,
    chunks: Vec<Value>,
}

impl<'a> StorageFileWindow<'a> {
    pub(crate) fn new(probe: &'a StorageFileProbe, finish_on_dispatch: bool) -> Self {
        Self {
            probe,
            finish_on_dispatch,
            service_frames: Vec::new(),
            shell_ready_chunk: None,
            route_sent: false,
            route_chunk: None,
            command_sent: false,
            preceding_seen: 0,
            event: None,
            stream_id: None,
            last_event_seq: 0,
            last_ack_cursor: 0,
            last_publication_seq: 0,
            chunks: Vec::new(),
        }
    }

    pub(crate) fn finish(self) -> Result<Option<RuntimeEvent>> {
        if self.finish_on_dispatch {
            ensure!(
                self.command_sent
                    && self.event.is_none()
                    && self
                        .shell_ready_chunk
                        .is_some_and(|seq| self.chunks.len() as u64 == seq + 1),
                "STORAGE_CAPTURE_DISPATCH_NOT_ACKNOWLEDGED"
            );
            return Ok(None);
        }
        self.event
            .filter(|event| self.chunks.len() as u64 == event.chunk_seq + 1)
            .map(Some)
            .context("STORAGE_CAPTURE_TERMINAL_ACK_MISSING")
    }

    fn observe_route(&mut self, event: &RuntimeEvent) -> Result<()> {
        use kagiroi_artifact_stream_host::initial_export_stream::initial_export_shell_command_hash;
        let hash = initial_export_shell_command_hash("route 0");
        let b = &event.payload;
        ensure!(
            self.route_sent
                && self.route_chunk.is_none()
                && !self.command_sent
                && event.event_id == KlogEventId::ShellCommandParsed as u32
                && event.header_version == abi::klog2::KLOG2_EVENT_HEADER_VERSION_V2
                && event.entity_id == 0
                && event.payload_version == 1
                && b.len() == 24
                && event.payload_len == 24
                && b[..8] == 1u64.to_le_bytes()
                && b[8..16] == hash.to_le_bytes()
                && b[16..20] == 7u32.to_le_bytes()
                && b[20..22] == 2u16.to_le_bytes()
                && b[22] == 1
                && b[23] & 1 == 0
                && event.aux == hash
                && event.correlation_id_lo == 1
                && event.correlation_id_hi == 0,
            "STORAGE_ROUTE_COMMAND_NOT_SEPARATE"
        );
        self.route_chunk = Some(event.chunk_seq);
        Ok(())
    }

    fn observe_file_event(&mut self, event: RuntimeEvent) -> Result<()> {
        ensure!(
            (self.command_sent || self.probe.command.is_none()) && self.event.is_none(),
            "STORAGE_CAPTURE_FILE_EVENT_OUT_OF_ORDER"
        );
        if let Some(row) = self.probe.preceding.get(self.preceding_seen) {
            ensure!(
                row.matches(&event),
                "SERVICE_CAPTURE_STORAGE_ORDER_OR_DIGEST_MISMATCH at {}",
                self.preceding_seen
            );
            self.preceding_seen += 1;
            return Ok(());
        }
        let matches = if event.event_id == KlogEventId::StorageFileCompleted as u32 {
            let receipt = decode_storage_file_completed_payload_v1(&event.payload)
                .context("STORAGE_CAPTURE_COMPLETION_INVALID")?;
            receipt.opcode == self.probe.opcode()
                && receipt.name_digest == self.probe.name_digest
                && receipt.payload_digest == self.probe.payload_digest
                && receipt.byte_len as usize == self.probe.payload.len()
        } else {
            let receipt = KlogStorageFileRejectedV1::decode(&event.payload)
                .context("STORAGE_CAPTURE_REJECTION_INVALID")?;
            receipt.opcode == self.probe.opcode()
                && receipt.name_digest == self.probe.name_digest
                && (!matches!(self.probe.operation, StorageOperation::Save)
                    || receipt.payload_digest == self.probe.payload_digest)
        };
        ensure!(matches, "STORAGE_CAPTURE_FILE_EVENT_INPUT_MISMATCH");
        self.event = Some(event);
        Ok(())
    }
}

impl InitialExportOperationWindow for &mut StorageFileWindow<'_> {
    fn name(&self) -> &'static str {
        "storage-file"
    }

    fn set_stream(&mut self, stream: TraceId128) {
        self.stream_id = Some(stream);
    }

    fn observe_chunk(&mut self, bytes: &[u8], seq: u64) -> Result<()> {
        ensure!(
            self.stream_id.is_some()
                && seq == self.chunks.len() as u64
                && self.chunks.len() < MAX_CHUNKS,
            "STORAGE_CAPTURE_CHUNK_SEQUENCE_INVALID"
        );
        let events = parse_single_runtime_chunk_events(bytes).map_err(anyhow::Error::msg)?;
        self.last_event_seq = validate_runtime_event_sequence(
            events.iter().map(|e| e.timestamp_delta),
            self.last_event_seq,
        )
        .map_err(anyhow::Error::msg)?;
        for event in events {
            ensure!(
                event.producer_id == ActorId::DisplayOS as u32
                    && event.actor_id == ActorId::DisplayOS as u32
                    && event.chunk_seq == seq
                    && event.event_class == event_class_of(event.event_id) as u8,
                "STORAGE_CAPTURE_EVENT_PRODUCER_INVALID"
            );
            match event.event_id {
                id if id == KlogEventId::SelfHostServiceTelemetry as u32
                    && self.probe.process_limit.is_some() =>
                {
                    ensure!(
                        event.entity_id == libos_common::spawn_policy::DIAGNOSTICSOS_PID
                            && event.header_version == abi::klog2::KLOG2_EVENT_HEADER_VERSION_V2
                            && event.payload_version == 1
                            && event.payload_len == 24,
                        "GUEST_BUILD_TELEMETRY_EVENT"
                    );
                    let sample =
                        crate::cmd::klog2::service_frame_counters(event.aux, &event.payload)?;
                    if sample.1 > 2 && self.service_frames.len() < 2 {
                        ensure!(
                            self.service_frames.last().is_none_or(|p| p.0 < sample.0)
                                && Some(sample.2)
                                    == self.probe.process_limit.map(|n| n.min(sample.1)),
                            "GUEST_BUILD_TELEMETRY_LIMIT_MISMATCH"
                        );
                        self.service_frames.push(sample);
                    }
                }
                id if id == KlogEventId::ShellCommandParsed as u32
                    && self.probe.confirm_route
                    && !self.command_sent =>
                {
                    self.observe_route(&event)?;
                }
                id if id == KlogEventId::ShellCommandParsed as u32 && self.probe.confirm_route => {
                    anyhow::bail!("UNEXPECTED_STORAGE_FIXTURE_COMMAND");
                }
                id if id == KlogEventId::ShellReady as u32 => {
                    self.shell_ready_chunk.get_or_insert(seq);
                }
                id if id == KlogEventId::StorageFileCompleted as u32
                    || id == KlogEventId::StorageFileRejected as u32 =>
                {
                    self.observe_file_event(event)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn observe_ack(
        &mut self,
        ack: &ArtifactAckV1,
        record_seq: u64,
        next: u64,
        published: u64,
        status: &ArtifactStreamControlPageV1,
    ) -> Result<bool> {
        let seq = self.chunks.len() as u64;
        ensure!(
            ack.chunk_seq == seq
                && ack.host_commit_seq == seq + 1
                && status.dynamic_body.last_host_commit_seq == ack.host_commit_seq
                && published > self.last_ack_cursor
                && status.header.publication_seq > self.last_publication_seq,
            "STORAGE_CAPTURE_ACK_PROGRESS_INVALID"
        );
        self.chunks.push(json!({
            "record_seq": record_seq,
            "record_consumer_cursor": next,
            "chunk_seq": seq,
            "payload_len": ack.committed_offset,
            "payload_digest": hex::encode(ack.payload_digest.0),
            "host_commit_seq": ack.host_commit_seq,
            "guest_ack_consumer_cursor": published,
            "status_publication_seq": status.header.publication_seq,
        }));
        self.last_ack_cursor = published;
        self.last_publication_seq = status.header.publication_seq;
        Ok(self
            .event
            .as_ref()
            .is_some_and(|event| event.chunk_seq == seq)
            || (self.finish_on_dispatch && self.shell_ready_chunk == Some(seq)))
    }

    fn paced_serial_line(&self) -> bool {
        self.probe.confirm_route
    }

    fn command_to_send(&mut self) -> Option<&[u8]> {
        let shell_ready_acked = self
            .shell_ready_chunk
            .is_some_and(|seq| seq < self.chunks.len() as u64);
        if !shell_ready_acked
            || (self.probe.process_limit.is_some() && self.service_frames.len() != 2)
        {
            return None;
        }
        // A burst of two serial lines can be normalized into one paste,
        // swallowing the action as arguments to "route". Never resend it.
        let mut first = false;
        if self.probe.confirm_route {
            if !self.route_sent {
                self.route_sent = true;
                return Some(b"route 0\n");
            }
            if self
                .route_chunk
                .is_none_or(|seq| seq >= self.chunks.len() as u64)
            {
                return None;
            }
            first = !self.command_sent;
        }
        let command = if !self.command_sent {
            self.probe.command.as_ref()?.as_bytes()
        } else {
            return None;
        };
        self.command_sent = true;
        if first {
            command.strip_prefix(b"route 0\n")
        } else {
            Some(command)
        }
    }

    fn chunk_count(&self) -> usize {
        self.chunks.len()
    }

    fn diagnostic(&self) -> Value {
        let mut value = json!({
            "shell_ready_chunk": self.shell_ready_chunk,
            "command_sent": self.command_sent,
            "preceding_storage_receipts": self.preceding_seen,
            "completion_scope": if self.finish_on_dispatch { "acked_shell_dispatch" } else { "acked_storage_reply" },
            "service_telemetry_frames": self.service_frames,
            "last_producer_event_seq": self.last_event_seq,
            "chunks": self.chunks,
            "terminal_event": self.event.as_ref().map(|event| json!({
                "event_id": event.event_id,
                "chunk_seq": event.chunk_seq,
                "offset": event.offset,
                "event_seq": event.timestamp_delta,
                "payload_hex": hex::encode(&event.payload),
            })),
        });
        if self.probe.confirm_route {
            value["route_chunk"] = json!(self.route_chunk);
        }
        value
    }

    fn report(&self, descriptor: &ArtifactStreamDescriptorV1, binding: Value) -> Value {
        json!({
            "schema": "kagiroi.initial_export.storage_file_window_diagnostic.v1",
            "role": "diagnostic_fallback",
            "acceptance_eligible": false,
            "release_proof": false,
            "direct_merge": false,
            "binding": binding,
            "stream_id": hex::encode(descriptor.stream_id.0),
            "descriptor_digest": hex::encode(descriptor.descriptor_digest.0),
            "operation": self.probe.expected(),
            "window": self.diagnostic(),
        })
    }
}
