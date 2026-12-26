//! Observe the Root's completed GET_DISPLAY_INFO through the Display-owned
//! initial-export stream. No guest command or input is injected by this window.
use crate::initial_export_stream::{
    InitialExportDiagnosticWindowV1, InitialExportOperationWindow,
    parse_single_runtime_chunk_events, validate_runtime_chunk_event_sequence,
};
use abi::{
    klog2::{
        ActorId, ArtifactAckV1, ArtifactStreamControlPageV1, ArtifactStreamDescriptorV1,
        EventClass, KlogEventId, KlogRootGraphicsDisplayInfoV1,
    },
    proof::TraceId128,
};
use anyhow::{Context, Result, bail, ensure};
use kagiroi_proof::runtime_chunk::RuntimeEvent;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub const ROOT_GRAPHICS_CAPTURE_MODE: &str = "fixed_root_pci_graphics";
pub const ROOT_GRAPHICS_SCHEMA: &str = "kagiroi.orchestratoros.root_pci_graphics_observation.v1";
/// The third PCI endpoint of the qualification cohort, 00:05.0.
pub const ROOT_GRAPHICS_ENDPOINT: u32 = 5 << 3;
/// The Root graphics endpoint without a size; `root_graphics_device` adds it.
const ROOT_GRAPHICS_DEVICE_BASE: &str =
    "virtio-gpu-pci,id=video0,addr=05.0,iommu_platform=on,disable-legacy=on,edid=off";
/// The endpoint as QEMU creates it for a display of the given size. The
/// observation reads GET_DISPLAY_INFO only, so any size is admitted.
pub fn root_graphics_device(display: libos_common::display_size::DisplaySize) -> String {
    format!(
        "{ROOT_GRAPHICS_DEVICE_BASE},xres={},yres={}",
        display.width, display.height
    )
}

pub fn root_graphics_operation() -> Result<Value> {
    Ok(
        json!({"kind":ROOT_GRAPHICS_CAPTURE_MODE, "command":"GET_DISPLAY_INFO","endpoint":ROOT_GRAPHICS_ENDPOINT,
        "cohort":["virtio-keyboard-pci","virtio-mouse-pci","virtio-gpu-pci"],
        "producer":"DisplayOS","subject":"OrchestratorOS","event_id":KlogEventId::RootGraphicsDisplayInfoObserved as u32}),
    )
}
fn root_graphics_event(event: &RuntimeEvent, seq: u64) -> Result<Value> {
    let record = KlogRootGraphicsDisplayInfoV1::decode(&event.payload)
        .context("ROOT_GRAPHICS_OBSERVATION_INVALID")?;
    ensure!(
        event.chunk_seq == seq
            && event.event_id == KlogEventId::RootGraphicsDisplayInfoObserved as u32
            && event.header_version == abi::klog2::KLOG2_EVENT_HEADER_VERSION_V2
            && event.event_class == EventClass::Proof as u8
            && event.payload_version == 1
            && usize::from(event.payload_len) == KlogRootGraphicsDisplayInfoV1::WIRE_BYTES
            && event.actor_id == ActorId::DisplayOS as u32
            && event.producer_id == event.actor_id
            && event.entity_id == libos_common::spawn_policy::ORCHESTRATOROS_PID
            && event.correlation_id_hi == 0
            && event.correlation_id_lo == record.nonce
            && event.aux == record.generation
            && record.endpoint == ROOT_GRAPHICS_ENDPOINT,
        "ROOT_GRAPHICS_OBSERVATION_UNBOUND"
    );
    Ok(
        json!({"wire_hex":hex::encode(record.encode()), "chunk_seq":seq, "event_seq":event.timestamp_delta,
        "producer_id":event.producer_id,"subject_pid":event.entity_id,
        "nonce":record.nonce,"generation":record.generation,"identity":hex::encode(record.identity.0),
        "backend_incarnation":record.backend_incarnation,"endpoint":record.endpoint,
        "endpoint_resource":record.endpoint_resource,"endpoint_generation":record.endpoint_generation,
        "mapping_generation":record.mapping_generation,"address_incarnation":record.address_incarnation,
        "enabled_scanouts":record.enabled_scanouts, "response_digest":hex::encode(record.response_digest.0),
        "activation_commit_digest":hex::encode(record.activation_commit_digest.0)}),
    )
}

/// Recheck the saved immutable KLog2 bytes against the same session's receipt.
/// The caller supplies the original chunk from that run's capture directory.
pub fn verify_root_graphics_chunk(capture: &Value, bytes: &[u8]) -> Result<()> {
    let receipt = &capture["root_graphics"];
    let seq = receipt["chunk_seq"]
        .as_u64()
        .context("ROOT_GRAPHICS_CHUNK_SEQUENCE_MISSING")?;
    let index = usize::try_from(seq)?;
    let digest = hex::encode(Sha256::digest(bytes));
    let ack = &capture["chunks"][index];
    ensure!(
        capture["raw_chunk_sha256"][index] == format!("sha256:{digest}")
            && ack["chunk_seq"].as_u64() == Some(seq)
            && ack["payload_digest"]
                == hex::encode(libos_common::trace::klog2::artifact_chunk_payload_digest(
                    bytes
                ))
            && ack["payload_len"].as_u64() == Some(bytes.len() as u64)
            && ack["host_commit_seq"].as_u64() == seq.checked_add(1)
            && capture["stream_descriptor"]["producer_id"].as_u64()
                == Some(ActorId::DisplayOS as u64),
        "ROOT_GRAPHICS_RAW_CHUNK_UNBOUND"
    );
    let events = parse_single_runtime_chunk_events(bytes)?;
    let mut matches = events
        .iter()
        .filter(|e| e.event_id == KlogEventId::RootGraphicsDisplayInfoObserved as u32);
    let event = matches.next().context("ROOT_GRAPHICS_EVENT_MISSING")?;
    ensure!(
        matches.next().is_none() && *receipt == root_graphics_event(event, seq)?,
        "ROOT_GRAPHICS_RECEIPT_MISMATCH"
    );
    Ok(())
}

const MAX_CHUNKS: u64 = 4096;

pub struct RootGraphicsWindow {
    stream: Option<TraceId128>,
    progress: InitialExportDiagnosticWindowV1,
    last_event: u64,
    raw_hashes: Vec<String>,
    observation: Option<Value>,
}
impl Default for RootGraphicsWindow {
    fn default() -> Self {
        Self {
            stream: None,
            progress: InitialExportDiagnosticWindowV1::with_chunk_limit(MAX_CHUNKS),
            last_event: 0,
            raw_hashes: Vec::new(),
            observation: None,
        }
    }
}
impl RootGraphicsWindow {
    pub fn complete(&self) -> bool {
        self.observation.is_some() && self.progress.chunks().len() == self.raw_hashes.len()
    }
}
impl InitialExportOperationWindow for RootGraphicsWindow {
    fn name(&self) -> &'static str {
        "root_graphics"
    }
    fn set_stream(&mut self, stream: TraceId128) {
        self.stream = Some(stream);
    }
    fn chunk_count(&self) -> usize {
        self.raw_hashes.len()
    }
    fn observe_chunk(&mut self, bytes: &[u8], seq: u64) -> Result<()> {
        ensure!(
            self.stream.is_some()
                && seq == self.raw_hashes.len() as u64
                && seq < MAX_CHUNKS
                && self.progress.chunks().len() == self.raw_hashes.len(),
            "ROOT_GRAPHICS_CHUNK_ORDER"
        );
        let events = parse_single_runtime_chunk_events(bytes)?;
        let last_event = validate_runtime_chunk_event_sequence(&events, self.last_event)?;
        let mut observed = None;
        for event in events {
            ensure!(
                event.chunk_seq == seq
                    && event.producer_id == ActorId::DisplayOS as u32
                    && event.actor_id == event.producer_id,
                "ROOT_GRAPHICS_FOREIGN_PRODUCER"
            );
            if event.event_id == KlogEventId::RootGraphicsDisplayInfoObserved as u32 {
                ensure!(
                    self.observation.is_none() && observed.is_none(),
                    "ROOT_GRAPHICS_OBSERVATION_DUPLICATE"
                );
                observed = Some(root_graphics_event(&event, seq)?);
            } else if event.event_id == KlogEventId::TraceLoss as u32
                || event.event_id == KlogEventId::ArtifactStreamInvalidated as u32
            {
                bail!("ROOT_GRAPHICS_STREAM_INVALIDATED");
            }
        }
        self.last_event = last_event;
        if let Some(record) = observed {
            self.observation = Some(record);
        }
        self.raw_hashes
            .push(format!("sha256:{:x}", Sha256::digest(bytes)));
        Ok(())
    }
    fn observe_ack(
        &mut self,
        ack: &ArtifactAckV1,
        record_seq: u64,
        next: u64,
        consumed: u64,
        status: &ArtifactStreamControlPageV1,
    ) -> Result<bool> {
        ensure!(
            Some(ack.stream_id) == self.stream
                && ack.producer_id == ActorId::DisplayOS as u32
                && self.raw_hashes.len() == self.progress.chunks().len() + 1,
            "ROOT_GRAPHICS_ACK_BINDING"
        );
        self.progress
            .observe_consumed_ack(ack, record_seq, next, consumed, status)?;
        Ok(self.complete())
    }
    fn command_to_send(&mut self) -> Option<&[u8]> {
        None
    }
    fn diagnostic(&self) -> Value {
        json!({"root_graphics":self.observation,"observed_chunks":self.raw_hashes.len(),"acknowledged_chunks":self.progress.chunks().len()})
    }
    fn report(&self, d: &ArtifactStreamDescriptorV1, binding: Value) -> Value {
        json!({"schema":ROOT_GRAPHICS_SCHEMA,"window":"descriptor_to_root_display_info_ack",
            "verdict":if self.complete(){"pass"}else{"fail"},
            "expected_operation":root_graphics_operation().ok(),"role":"local_runtime_diagnostic",
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false,
            "binding":binding,"root_graphics":self.observation,"raw_chunk_sha256":self.raw_hashes,
            "chunks":self.progress.chunks(),"durable_chunk_count": self.progress.chunks().len(),
            "stream_descriptor":{"stream_id":hex::encode(d.stream_id.0),"producer_id":d.producer_id,"descriptor_digest":format!("sha256:{}",hex::encode(d.descriptor_digest.0))}})
    }
}
