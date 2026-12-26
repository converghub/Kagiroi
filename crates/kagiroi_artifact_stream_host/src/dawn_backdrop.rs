//! Observe the product shell consuming a checked VirGL readback on the
//! retained DisplayOS stream. No commands or input are sent to the guest.
use crate::initial_export_stream::{
    InitialExportOperationWindow, parse_single_runtime_chunk_events,
    validate_runtime_chunk_event_sequence,
};
use abi::klog2::{
    ActorId, ArtifactAckV1, ArtifactStreamControlPageV1, ArtifactStreamDescriptorV1, EventClass,
    KlogEventId,
};
use abi::proof::TraceId128;
use anyhow::{Result, bail, ensure};
use libos_common::display_size::DisplaySize;
use libos_common::trace::klog2::artifact_chunk_payload_digest;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Observation made after the guest has published its response to this ACK.
#[derive(Serialize, Deserialize)]
pub struct SharedChunkAck {
    pub chunk_seq: u64,
    pub sha256: String,
    pub length: u32,
    payload_digest: [u8; 32],
    stream_id: [u8; 16],
    producer_id: u32,
    host_commit_seq: u64,
    published: u64,
    publication_seq: u64,
    guest_commit_seq: u64,
}

#[derive(Default)]
pub struct DawnBackdropWindow {
    stream: Option<TraceId128>,
    chunk: u64,
    event_seq: u64,
    cursor: u64,
    publication: u64,
    pending: Option<[u8; 32]>,
    witness: Option<Value>,
    scanout_configured: bool,
    program_ready: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    shared_chunk: Option<(u32, String)>,
    shared_acks: Vec<SharedChunkAck>,
    shared_pages: Vec<Value>,
    pending_gpu: Vec<(&'static str, Value)>,
    gpu_frames: Vec<Value>,
    prepared_frames: Vec<Value>,
    submissions: Vec<Value>,
    comparisons: Vec<Value>,
    window_comparisons: Vec<Value>,
    wayland_ready: Vec<Value>,
    surface_scanouts: Vec<Value>,
    desktop_comparisons: Vec<Value>,
    cells_comparisons: Vec<Value>,
    ink_comparisons: Vec<Value>,
    renderer: Option<Value>,
    frames: Vec<Value>,
    ready: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// The display the guest was started with. The witness, the scanout hint
    /// and every full-screen sample must name exactly this size.
    display: DisplaySize,
}

impl DawnBackdropWindow {
    /// Re-decode one retained chunk with the ACK and status bound by guest supervision.
    pub fn replay_shared_chunk(&mut self, bytes: &[u8], row: &SharedChunkAck) -> Result<bool> {
        ensure!(
            bytes.len() == row.length as usize && hex::encode(Sha256::digest(bytes)) == row.sha256,
            "DAWN_SHARED_ARCHIVE_DIGEST"
        );
        self.observe_chunk(bytes, row.chunk_seq)?;
        let ack = ArtifactAckV1 {
            stream_id: TraceId128(row.stream_id),
            producer_id: row.producer_id,
            chunk_seq: row.chunk_seq,
            committed_offset: row.length,
            payload_digest: abi::proof::Digest256(row.payload_digest),
            host_commit_seq: row.host_commit_seq,
        };
        self.acknowledge(
            &ack,
            row.published,
            row.publication_seq,
            row.guest_commit_seq,
        )
    }

    fn acknowledge(
        &mut self,
        ack: &ArtifactAckV1,
        published: u64,
        publication_seq: u64,
        guest_commit_seq: u64,
    ) -> Result<bool> {
        ensure!(
            self.stream == Some(ack.stream_id)
                && ack.producer_id == ActorId::DisplayOS as u32
                && ack.chunk_seq == self.chunk
                && self.pending == Some(ack.payload_digest.0)
                && ack.host_commit_seq == self.chunk + 1
                && published > self.cursor
                && publication_seq > self.publication
                && guest_commit_seq == ack.host_commit_seq,
            "DAWN_ACK_BINDING"
        );
        if let Some((length, sha256)) = self.shared_chunk.take() {
            ensure!(length == ack.committed_offset, "DAWN_SHARED_ACK_LENGTH");
            self.shared_acks.push(SharedChunkAck {
                chunk_seq: ack.chunk_seq,
                length,
                sha256,
                payload_digest: ack.payload_digest.0,
                stream_id: ack.stream_id.0,
                producer_id: ack.producer_id,
                host_commit_seq: ack.host_commit_seq,
                published,
                publication_seq,
                guest_commit_seq,
            });
        }
        self.pending = None;
        self.chunk += 1;
        self.cursor = published;
        self.publication = publication_seq;
        if (self.scanout_configured || self.witness.is_some())
            && let Some(signal) = &self.ready
        {
            signal.store(true, std::sync::atomic::Ordering::Release);
        }
        for (kind, row) in self.pending_gpu.drain(..) {
            match kind {
                "renderer" => self.renderer = Some(row),
                "ink_comparison" => self.ink_comparisons.push(row),
                "cells_comparison" => self.cells_comparisons.push(row),
                "desktop_comparison" => self.desktop_comparisons.push(row),
                "window_comparison" => self.window_comparisons.push(row),
                "wayland_ready" => {
                    ensure!(self.wayland_ready.len() < 128, "DAWN_SURFACE_READY_LIMIT");
                    self.wayland_ready.push(row);
                }
                "shared_page" => {
                    ensure!(
                        self.shared_pages.len() < 128
                            && self.window_comparisons.iter().any(|s| [
                                "generation",
                                "ordinal",
                                "readback_fence",
                                "gpu_sha256"
                            ]
                            .iter()
                            .all(|k| s[*k] == row[*k])
                                && s["flat_max"] == 0
                                && s["edge_max"].as_u64().is_some_and(|d| d <= 1)
                                && s["touched"].as_u64().is_some_and(|n| n > 0)),
                        "DAWN_SHARED_PIXEL_REFERENCE"
                    );
                    self.shared_pages.push(row);
                }
                "surface_scanout" => {
                    ensure!(
                        self.surface_scanouts.len() < 128
                            && crate::dawn_records::matches_surface_readback(
                                &self.wayland_ready,
                                &self.window_comparisons,
                                &row
                            ),
                        "DAWN_SURFACE_PIXEL_LINEAGE"
                    );
                    self.surface_scanouts.push(row);
                }
                "pixel_comparison" => self.comparisons.push(row),
                "submission" => {
                    ensure!(
                        self.submissions
                            .last()
                            .is_none_or(|last| last["generation"] == row["generation"]
                                && last["fence"].as_u64() < row["fence"].as_u64()
                                && last["ordinal"].as_u64() < row["ordinal"].as_u64()),
                        "DAWN_SUBMISSION_ORDER"
                    );
                    self.submissions.push(row);
                }
                "prepared_frame" => {
                    ensure!(
                        row["motion"] == 2
                            && row["upload_bytes"].as_u64().is_some_and(|b| b > 0)
                            && self
                                .prepared_frames
                                .last()
                                .is_none_or(|last| last["generation"] == row["generation"]
                                    && last["fence"].as_u64() < row["fence"].as_u64()),
                        "DAWN_BOOT_PREPARATION_BINDING"
                    );
                    self.prepared_frames.push(row);
                }
                "gpu_frame" => {
                    if let Some(last) = self.gpu_frames.last() {
                        ensure!(
                            last["generation"] == row["generation"]
                                && last["ordinal"].as_u64() < row["ordinal"].as_u64()
                                && last["fence"].as_u64() < row["fence"].as_u64()
                                && last["completed_ticks"].as_u64()
                                    < row["completed_ticks"].as_u64(),
                            "DAWN_GPU_COMPLETION_ORDER"
                        );
                    }
                    self.gpu_frames.push(row);
                }
                _ => bail!("DAWN_GPU_EVENT_KIND"),
            }
        }
        let drawn = self.frames.len() >= 3;
        if let Some(signal) = &self.program_ready {
            signal.store(drawn, std::sync::atomic::Ordering::Release);
        }
        Ok(drawn
            && self.shared_pages.iter().any(|w| {
                w["kind"] == 1
                    && self.surface_scanouts.iter().any(|s| {
                        [
                            "generation",
                            "session",
                            "client",
                            "surface",
                            "commit",
                            "buffer",
                            "ordinal",
                            "readback_fence",
                            "flush",
                            "gpu_sha256",
                        ]
                        .iter()
                        .all(|k| s[*k] == w[*k])
                    })
                    && self.shared_pages.iter().any(|c| {
                        c["kind"] == 2
                            && ["generation", "session", "client", "domain"]
                                .iter()
                                .all(|k| w[*k] == c[*k])
                            && w["surface"] != c["surface"]
                            && w["buffer"] != c["buffer"]
                    })
            }))
    }

    /// Raise `ready` when the shell is drawn and the input program may start.
    pub fn with_program_signal(
        mut self,
        ready: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Self {
        self.program_ready = Some(ready);
        self
    }

    /// Expect a display other than the default one.
    pub fn with_display(mut self, display: DisplaySize) -> Self {
        self.display = display;
        self
    }
    pub fn with_scanout_signal(ready: std::sync::Arc<std::sync::atomic::AtomicBool>) -> Self {
        Self {
            ready: Some(ready),
            ..Self::default()
        }
    }
}

impl InitialExportOperationWindow for DawnBackdropWindow {
    fn set_stream(&mut self, stream: TraceId128) {
        self.stream = Some(stream);
    }
    fn observe_chunk(&mut self, bytes: &[u8], seq: u64) -> Result<()> {
        ensure!(
            self.stream.is_some() && self.pending.is_none() && seq == self.chunk && seq < 1024,
            "DAWN_STREAM_SEQUENCE"
        );
        let events = parse_single_runtime_chunk_events(bytes)?;
        self.event_seq = validate_runtime_chunk_event_sequence(&events, self.event_seq)?;
        for e in events {
            ensure!(
                e.producer_id == ActorId::DisplayOS as u32
                    && e.actor_id == e.producer_id
                    && e.chunk_seq == seq,
                "DAWN_STREAM_OWNER"
            );
            if e.event_id == KlogEventId::TraceLoss as u32
                || e.event_id == KlogEventId::ArtifactStreamInvalidated as u32
            {
                bail!("DAWN_STREAM_LOSS");
            }
            let record = match crate::dawn_records::surface_record(&e)? {
                Some(surface) => Some(surface),
                None => crate::dawn_records::renderer_record(&e)?,
            };
            if let Some(record) = record {
                ensure!(
                    self.pending_gpu.len() < 512 && self.gpu_frames.len() < 4096,
                    "DAWN_GPU_RECORD_LIMIT"
                );
                self.pending_gpu.push(record);
            }
            // Start sampling while the first 3D frames are still ahead of
            // the stream reader. This hint never closes a frame witness.
            if e.event_id == KlogEventId::DisplayFrameDigest as u32
                && e.event_class == EventClass::Proof as u8
                && e.payload.len() == 96
                && e.payload[24..28] == self.display.width.to_le_bytes()
                && e.payload[28..32] == self.display.height.to_le_bytes()
            {
                self.scanout_configured = true;
            }
            if e.event_id == KlogEventId::DawnCompositeFrame as u32 {
                let p = &e.payload;
                ensure!(
                    self.witness.is_some()
                        && p.len() == 112
                        && e.entity_id == 6
                        && e.event_class == EventClass::Proof as u8,
                    "DAWN_FRAME_SHAPE"
                );
                let word = |i: usize| u64::from_le_bytes(p[i * 8..i * 8 + 8].try_into().unwrap());
                let [generation, ordinal, bg, ui, read, flush] = [0, 1, 2, 3, 4, 5].map(word);
                let prior = self.frames.last().map_or(
                    self.witness.as_ref().unwrap()["readback_fence"]
                        .as_u64()
                        .unwrap(),
                    |f| f["flush"].as_u64().unwrap(),
                );
                ensure!(
                    e.correlation_id == generation
                        && self.witness.as_ref().unwrap()["generation"] == generation
                        && ordinal == self.frames.len() as u64 + 1
                        && prior < bg
                        && bg < ui
                        && ui < read
                        && read < flush
                        && e.aux == flush
                        && p[48..80].iter().any(|b| *b != 0)
                        && p[80..].iter().any(|b| *b != 0),
                    "DAWN_FRAME_BINDING"
                );
                self.frames.push(json!({"ordinal":ordinal,"background_draw":bg,"ui_draw":ui,"readback":read,"flush":flush,
                    "margin_rgb_sha256":hex::encode(&p[48..80]),"output_rgb_sha256":format!("sha256:{}",hex::encode(&p[80..])),"chunk_seq":seq}));
                continue;
            }
            if e.event_id != KlogEventId::DawnBackdropDrawn as u32 {
                continue;
            }
            ensure!(
                self.witness.is_none()
                    && e.entity_id == 6
                    && e.event_class == EventClass::Proof as u8
                    && e.payload.len() == 104,
                "DAWN_WITNESS_SHAPE"
            );
            let p = e.payload.as_slice();
            let wide = |n: usize| u64::from_le_bytes(p[n..n + 8].try_into().unwrap());
            let word = |n: usize| u32::from_le_bytes(p[n..n + 4].try_into().unwrap());
            let (generation, blit, readback) = (wide(0), wide(8), wide(16));
            let (width, height) = (word(32), word(36));
            ensure!(
                generation != 0
                    && e.correlation_id == generation
                    && blit > 0
                    && readback > blit
                    && e.aux == readback
                    && word(24) == 128
                    && word(28) == 128
                    && (width, height) == (self.display.width, self.display.height)
                    && p[40..72].iter().any(|v| *v != 0)
                    && p[72..].iter().any(|v| *v != 0),
                "DAWN_WITNESS_FIELDS"
            );
            self.witness = Some(
                json!({"generation":generation,"blit_fence":blit,"readback_fence":readback,"texture_sha256":format!("sha256:{}",hex::encode(&p[40..72])),"margin_rgb_sha256":hex::encode(&p[72..]),"surface_width":width,"surface_height":height,"chunk_seq":seq}),
            );
        }
        self.shared_chunk = Some((bytes.len().try_into()?, hex::encode(Sha256::digest(bytes))));
        self.pending = Some(artifact_chunk_payload_digest(bytes));
        Ok(())
    }
    fn observe_ack(
        &mut self,
        ack: &ArtifactAckV1,
        _record: u64,
        _next: u64,
        published: u64,
        status: &ArtifactStreamControlPageV1,
    ) -> Result<bool> {
        self.acknowledge(
            ack,
            published,
            status.header.publication_seq,
            status.dynamic_body.last_host_commit_seq,
        )
    }
    fn command_to_send(&mut self) -> Option<&[u8]> {
        None
    }
    fn chunk_count(&self) -> usize {
        self.chunk as usize
    }
    fn name(&self) -> &'static str {
        "dawn_backdrop"
    }
    fn diagnostic(&self) -> Value {
        json!({"chunk_count":self.chunk,"submissions":self.submissions,"preparation_frames":self.prepared_frames,"gpu_frames":self.gpu_frames,"pixel_comparisons":self.comparisons,"ink_comparisons":self.ink_comparisons,"cells_comparisons":self.cells_comparisons,"desktop_comparisons":self.desktop_comparisons,"window_comparisons":self.window_comparisons,"wayland_ready":self.wayland_ready,"surface_scanouts":self.surface_scanouts,"shared_pages":self.shared_pages,"renderer":self.renderer,"frames":self.frames,"witness":self.witness})
    }
    fn report(&self, descriptor: &ArtifactStreamDescriptorV1, binding: Value) -> Value {
        json!({"shared_chunk_acks":self.shared_acks,"schema":"kagiroi.dawn.composition_readback.v2","frames":self.frames,"witness":self.witness,"binding":binding,
        "submissions":self.submissions,"preparation_frames":self.prepared_frames,"gpu_frames":self.gpu_frames,"pixel_comparisons":self.comparisons,"ink_comparisons":self.ink_comparisons,"cells_comparisons":self.cells_comparisons,"desktop_comparisons":self.desktop_comparisons,"window_comparisons":self.window_comparisons,"wayland_ready":self.wayland_ready,"surface_scanouts":self.surface_scanouts,"shared_pages":self.shared_pages,"renderer":self.renderer,"stream_id":hex::encode(descriptor.stream_id.0),"consumed_chunks":self.chunk,"cursor":self.cursor,
        "acceptance_eligible":false,"release_proof":false,"direct_merge":false,"role":"diagnostic_fallback"})
    }
}

/// Same ordering as the guest projection of the verified texture. These
/// seven exposed columns are unaffected by the CPU work area and panels.
pub fn scanout_margin_digest(rgb: &[u8], display: DisplaySize) -> Option<String> {
    use sha2::{Digest, Sha256};
    if rgb.len() as u64 != display.rgb_bytes() || !display.has_dawn_margin() {
        return None;
    }
    let mut hash = Sha256::new();
    for i in display.dawn_margin_offsets(display.width as usize * 3, 3) {
        hash.update(&rgb[i..i + 3]);
    }
    Some(hex::encode(hash.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::klog2::{ActorId, ArtifactAckV1, ArtifactStreamControlPageV1};
    use abi::proof::{Digest256, TraceId128};

    #[test]
    fn a_readback_cannot_close_on_an_ack_for_different_bytes() {
        let id = TraceId128([7; 16]);
        let mut window = DawnBackdropWindow::default();
        window.set_stream(id);
        window.pending = Some([3; 32]);
        window.witness = Some(json!({"generation":1}));
        window.frames = vec![
            json!({"ordinal":1}),
            json!({"ordinal":2}),
            json!({"ordinal":3}),
        ];
        let mut status = ArtifactStreamControlPageV1 {
            header: Default::default(),
            static_body: Default::default(),
            dynamic_body: Default::default(),
            slots: [abi::klog2::ArtifactStreamControlPageSlotV1::ZERO; 8],
            reserved: [0; 3008],
        };
        status.header.publication_seq = 1;
        status.dynamic_body.last_host_commit_seq = 1;
        let mut ack = ArtifactAckV1::default();
        ack.stream_id = id;
        ack.producer_id = ActorId::DisplayOS as u32;
        ack.host_commit_seq = 1;
        ack.payload_digest = Digest256([4; 32]);
        assert!(window.observe_ack(&ack, 1, 1, 1, &status).is_err());
        assert_eq!(window.chunk_count(), 0);
        ack.payload_digest = Digest256([3; 32]);
        // Accepted, but without a shared page the run is not complete yet.
        assert!(!window.observe_ack(&ack, 1, 1, 1, &status).unwrap());
        assert_eq!(window.chunk_count(), 1);
        assert!(window.observe_ack(&ack, 1, 1, 1, &status).is_err());
    }

    #[test]
    fn the_entire_exposed_margin_must_match() {
        let display = DisplaySize::DEFAULT;
        let mut rgb = vec![0; 1280 * 720 * 3];
        let reference = scanout_margin_digest(&rgb, display).unwrap();
        rgb[0] = 1;
        assert_eq!(
            scanout_margin_digest(&rgb, display).as_ref(),
            Some(&reference)
        );
        rgb[(371 * 1280 + 1275) * 3] = 1;
        assert_ne!(
            scanout_margin_digest(&rgb, display).as_ref(),
            Some(&reference)
        );
        assert!(scanout_margin_digest(&rgb[3..], display).is_none());
    }
}
