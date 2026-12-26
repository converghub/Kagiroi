//! Consumed startup and framebuffer present markers for the scanout diagnostic.

use super::InitialExportOperationWindow;
use abi::klog2::{
    ActorId, ArtifactAckV1, ArtifactStreamControlPageV1, ArtifactStreamDescriptorV1, EventClass,
    KLOG2_EVENT_HEADER_VERSION_V2, KlogDisplayFrameDigestV1, KlogEventId, KlogWaylandEdge,
};
use abi::proof::TraceId128;
use anyhow::{Context, Result, ensure};
use kagiroi_proof::runtime_chunk::{
    RuntimeEvent, parse_single_runtime_chunk_events, validate_runtime_event_sequence,
};
use serde_json::{Value, json};
use std::mem::size_of;

const STARTUP_CHUNKS: usize = 128;
const MOTION_CHUNKS: usize = 1024;
const DISPLAYOS: u32 = ActorId::DisplayOS as u32;

#[derive(Default)]
pub(super) struct DawnReadyWindow {
    measurement: Measurement,
    motion: [Option<Value>; 5],
    renderer: Option<Value>,
    stream: Option<TraceId128>,
    pending: Option<PendingChunk>,
    chunks: Vec<Value>,
    last_event_seq: u64,
    last_ack_cursor: u64,
    last_status_publication: u64,
    ready_event_seq: Option<u64>,
    first_present: Option<Value>,
    timings: Vec<Value>,
    /// The display the guest was built and started with.
    display: libos_common::display_size::DisplaySize,
}

#[derive(Default)]
enum Measurement {
    #[default]
    FirstPresent,
    Boot,
    Motion(std::sync::Arc<std::sync::atomic::AtomicBool>),
}

pub(crate) fn dawn_boot_timing_window() -> impl InitialExportOperationWindow {
    DawnReadyWindow {
        measurement: Measurement::Boot,
        ..DawnReadyWindow::default()
    }
}

struct PendingChunk {
    motion: [Option<Value>; 5],
    renderer: Option<Value>,
    len: usize,
    boot_chunk_sha256: Option<String>,
    ready_event_seq: Option<u64>,
    first_present: Option<Value>,
    timings: Vec<Value>,
}

fn validate_initial_shell_ready(event: &RuntimeEvent) -> Result<()> {
    ensure!(
        event.header_version == KLOG2_EVENT_HEADER_VERSION_V2
            && event.event_class == EventClass::Proof as u8
            && event.payload_version == 1
            && event.entity_id == 0
            && event.correlation_id_hi == 0
            && event.correlation_id_lo == 0
            && usize::from(event.payload_len) == size_of::<KlogWaylandEdge>()
            && event.payload.len() == size_of::<KlogWaylandEdge>(),
        "DAWN_READY_SHELL_EVENT_INVALID"
    );
    let level = u16::from_le_bytes(event.payload[20..22].try_into()?);
    let flags = u16::from_le_bytes(event.payload[22..24].try_into()?);
    ensure!(
        event.payload[..20] == [0; 20] && level == 1 && flags == 1 && event.aux == 1,
        "DAWN_READY_INITIAL_SHELL_ENTRY_INVALID"
    );
    Ok(())
}

fn framebuffer_present(
    event: &RuntimeEvent,
    display: libos_common::display_size::DisplaySize,
) -> Result<Option<Value>> {
    let payload = event.payload.as_slice();
    ensure!(
        event.header_version == KLOG2_EVENT_HEADER_VERSION_V2
            && event.event_class == EventClass::Proof as u8
            && event.payload_version == 1
            && usize::from(event.payload_len) == size_of::<KlogDisplayFrameDigestV1>()
            && payload.len() == size_of::<KlogDisplayFrameDigestV1>(),
        "DAWN_READY_PRESENT_EVENT_INVALID"
    );
    let u32_at = |offset: usize| {
        u32::from_le_bytes(
            payload[offset..offset + 4]
                .try_into()
                .expect("fixed payload"),
        )
    };
    let u64_at = |offset: usize| {
        u64::from_le_bytes(
            payload[offset..offset + 8]
                .try_into()
                .expect("fixed payload"),
        )
    };
    let source = u32_at(56);
    const FRAMEBUFFER_PRESENT_DAMAGE: u32 = 2;
    if source != FRAMEBUFFER_PRESENT_DAMAGE {
        return Ok(None);
    }
    let width = u32_at(24);
    let height = u32_at(28);
    let present_count = u64_at(48);
    // An image built for another size than the one asked for stops here.
    ensure!(
        (width, height) == (display.width, display.height),
        "DAWN_READY_DISPLAY_SIZE_MISMATCH: the guest presents {width}x{height}, the capture expects {display}"
    );
    ensure!(
        event.entity_id == 0
            && u64_at(16) == 0
            && u32_at(32) >= width * 4
            && u32_at(36) > 0
            && u64_at(40) > 0
            && present_count > 0
            && event.aux == present_count
            && u32_at(60) == 1
            && payload[64..96].iter().any(|&byte| byte != 0),
        "DAWN_READY_FRAMEBUFFER_PRESENT_INVALID"
    );
    Ok(Some(json!({
        "event_seq": event.timestamp_delta,
        "frame_id": u64_at(8),
        "present_count": present_count,
        "width": width,
        "height": height,
        "frame_digest": hex::encode(&payload[64..96]),
    })))
}

impl DawnReadyWindow {
    fn window_complete(&self) -> bool {
        let presented = self.first_present.is_some() && !self.timings.is_empty();
        match &self.measurement {
            Measurement::Boot => {
                self.ready_event_seq.is_some()
                    && !self.timings.is_empty()
                    && self.motion[0].is_some()
            }
            Measurement::FirstPresent => presented,
            Measurement::Motion(signal) => {
                signal.store(presented, std::sync::atomic::Ordering::Release);
                presented && self.motion.iter().all(Option::is_some)
            }
        }
    }

    fn chunk_limit(&self) -> usize {
        if !matches!(self.measurement, Measurement::FirstPresent) {
            MOTION_CHUNKS
        } else {
            STARTUP_CHUNKS
        }
    }

    pub(super) fn measuring(
        ready: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
        display: libos_common::display_size::DisplaySize,
    ) -> Self {
        Self {
            measurement: ready.map_or(Measurement::FirstPresent, Measurement::Motion),
            display,
            ..Self::default()
        }
    }
}

impl InitialExportOperationWindow for DawnReadyWindow {
    fn name(&self) -> &'static str {
        if matches!(self.measurement, Measurement::Boot) {
            "dawn_boot_timing"
        } else {
            "dawn_ready"
        }
    }

    fn set_stream(&mut self, stream: TraceId128) {
        self.stream = Some(stream);
    }

    fn chunk_count(&self) -> usize {
        self.chunks.len()
    }

    fn observe_chunk(&mut self, bytes: &[u8], seq: u64) -> Result<()> {
        ensure!(
            self.stream.is_some() && self.pending.is_none() && seq == self.chunks.len() as u64,
            "DAWN_READY_CHUNK_SEQUENCE_INVALID"
        );
        ensure!(
            self.chunks.len() < self.chunk_limit(),
            "DAWN_READY_CHUNK_LIMIT"
        );

        let events = parse_single_runtime_chunk_events(bytes).map_err(anyhow::Error::msg)?;
        ensure!(
            !events.is_empty()
                && events.iter().all(|event| {
                    event.producer_id == DISPLAYOS
                        && event.actor_id == DISPLAYOS
                        && event.chunk_seq == seq
                }),
            "DAWN_READY_CHUNK_ORIGIN_INVALID"
        );
        // The runtime decoder's timestamp_delta is the producer-local event sequence.
        let last_event_seq = validate_runtime_event_sequence(
            events.iter().map(|event| event.timestamp_delta),
            self.last_event_seq,
        )
        .map_err(anyhow::Error::msg)?;

        let mut ready_event_seq = self.ready_event_seq;
        let mut first_present = self.first_present.clone();
        let mut timings = Vec::new();
        let mut motion = self.motion.clone();
        let mut renderer = self.renderer.clone();
        for event in &events {
            ensure!(
                event.event_id != KlogEventId::TraceLoss as u32
                    && event.event_id != KlogEventId::ArtifactStreamInvalidated as u32,
                "DAWN_READY_STREAM_INVALIDATED"
            );
            if event.event_id == KlogEventId::DawnRendererSelected as u32
                && let Some(("renderer", row)) =
                    kagiroi_artifact_stream_host::dawn_records::renderer_record(event)?
            {
                renderer = Some(row);
            }
            if !matches!(self.measurement, Measurement::FirstPresent)
                && let Some((slot, row)) =
                    kagiroi_artifact_stream_host::dawn_records::sample(event)?
            {
                motion[slot] = Some(row);
            }
            if event.event_id == KlogEventId::DawnFrameTiming as u32 {
                let p = &event.payload;
                ensure!(
                    p.len() == 40
                        && event.entity_id == 6
                        && event.event_class == EventClass::Perf as u8
                        && event.payload_version == 1,
                    "DAWN_TIMING_SHAPE"
                );
                let field = |i: usize| u64::from_le_bytes(p[i * 8..i * 8 + 8].try_into().unwrap());
                let (n, entry, start, end, hz) = (field(0), field(1), field(2), field(3), field(4));
                let last = timings
                    .last()
                    .or(self.timings.last())
                    .and_then(|v: &Value| v["ordinal"].as_u64());
                ensure!(
                    entry > 0
                        && start >= entry
                        && end >= start
                        && hz > 0
                        && n == event.aux
                        && n == event.correlation_id_lo
                        && last.map_or(n == 1, |prev| n > prev),
                    "DAWN_TIMING_VALUES"
                );
                let us = |ticks: u64| u64::try_from(u128::from(ticks) * 1_000_000 / u128::from(hz));
                timings.push(json!({"ordinal":n,"frame_us":us(end-start)?,"since_display_entry_us":us(end-entry)?,"counter_hz":hz}));
            } else if event.event_id == KlogEventId::ShellReady as u32 {
                validate_initial_shell_ready(event)?;
                ensure!(
                    ready_event_seq.is_none(),
                    "DAWN_READY_SHELL_EVENT_DUPLICATE"
                );
                ready_event_seq = Some(event.timestamp_delta);
            } else if event.event_id == KlogEventId::DisplayFrameDigest as u32
                && ready_event_seq.is_some()
                && first_present.is_none()
            {
                first_present = framebuffer_present(event, self.display)?;
            }
        }

        self.last_event_seq = last_event_seq;
        let boot_chunk_sha256 = (matches!(self.measurement, Measurement::Boot)
            && motion[0]
                .as_ref()
                .is_some_and(|row| row["chunk_seq"].as_u64() == Some(seq)))
        .then(|| {
            use sha2::Digest;
            hex::encode(sha2::Sha256::digest(bytes))
        });
        self.pending = Some(PendingChunk {
            boot_chunk_sha256,
            renderer,
            motion,
            len: bytes.len(),
            ready_event_seq,
            first_present,
            timings,
        });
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
        let pending = self
            .pending
            .as_ref()
            .context("DAWN_READY_ACK_WITHOUT_OBSERVED_CHUNK")?;
        let chunk_seq = self.chunks.len() as u64;
        // The shared collector has already verified the frame's payload digest
        // against the durable raw bytes and observed guest consumption.
        ensure!(
            self.stream == Some(ack.stream_id)
                && ack.producer_id == DISPLAYOS
                && ack.chunk_seq == chunk_seq
                && ack.committed_offset as usize == pending.len
                && ack.host_commit_seq == chunk_seq + 1
                && published > self.last_ack_cursor
                && status.header.publication_seq > self.last_status_publication
                && status.dynamic_body.last_host_commit_seq == ack.host_commit_seq,
            "DAWN_READY_ACK_PROGRESS_INVALID"
        );
        let pending = self
            .pending
            .take()
            .context("DAWN_READY_ACK_WITHOUT_OBSERVED_CHUNK")?;
        self.ready_event_seq = pending.ready_event_seq;
        self.first_present = pending.first_present;
        self.timings.extend(pending.timings);
        self.motion = pending.motion;
        self.renderer = pending.renderer;
        self.last_ack_cursor = published;
        self.last_status_publication = status.header.publication_seq;
        self.chunks.push(json!({
            "boot_chunk_sha256": pending.boot_chunk_sha256,
            "record_seq": record_seq,
            "record_consumer_cursor": next,
            "chunk_seq": ack.chunk_seq,
            "payload_len": ack.committed_offset,
            "payload_digest": hex::encode(ack.payload_digest.0),
            "host_commit_seq": ack.host_commit_seq,
            "guest_ack_consumer_cursor": published,
            "status_publication_seq": status.header.publication_seq,
        }));
        Ok(self.window_complete())
    }

    fn command_to_send(&mut self) -> Option<&[u8]> {
        None
    }

    fn diagnostic(&self) -> Value {
        json!({
            "pending_initial_shell_ready_event_seq": self.pending.as_ref().and_then(|chunk| chunk.ready_event_seq),
            "acknowledged_initial_shell_ready_event_seq": self.ready_event_seq,
            "acknowledged_framebuffer_present": self.first_present,
            "frame_timings": self.timings,
            "animation_timings": self.motion,
            "renderer":self.renderer,
            "first_present_since_display_entry_us": self.timings.first().map(|v| &v["since_display_entry_us"]),
            "last_event_seq": self.last_event_seq,
            "acknowledged_chunk_count": self.chunks.len(),
            "last_guest_ack_cursor": self.last_ack_cursor,
        })
    }

    fn report(&self, descriptor: &ArtifactStreamDescriptorV1, binding: Value) -> Value {
        json!({
            "schema": "kagiroi.initial_export.dawn_ready_diagnostic.v1",
            "role": "diagnostic_fallback",
            "acceptance_eligible": false,
            "release_proof": false,
            "direct_merge": false,
            "dawn_display_proven": false,
            "stream_completed": false,
            "binding": binding,
            "window": match self.measurement {
                Measurement::Boot => "descriptor_to_acknowledged_boot_animation",
                Measurement::Motion(_) => "descriptor_to_acknowledged_motion_program",
                Measurement::FirstPresent => "descriptor_to_first_framebuffer_present_after_initial_shell_ready_ack",
            },
            "maximum_chunks": self.chunk_limit(),
            "stream_descriptor": {
                "stream_id": hex::encode(descriptor.stream_id.0),
                "producer_id": descriptor.producer_id,
                "descriptor_digest": hex::encode(descriptor.descriptor_digest.0),
            },
            "chunks": self.chunks,
            "milestones": self.diagnostic(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::klog2::{ArtifactStreamControlPageSlotV1, KlogProducerKind};
    use libos_common::trace::klog2::{KlogAlignedBuffer, KlogRing, artifact_chunk_payload_digest};

    const STREAM: TraceId128 = TraceId128([7; 16]);

    #[test]
    fn software_boot_verifies_the_codec_without_a_virtio_frame_digest() {
        let mut w = DawnReadyWindow {
            measurement: Measurement::Boot,
            ..Default::default()
        };
        w.ready_event_seq = Some(1);
        w.timings.push(json!({"ordinal":1}));
        assert!(!w.window_complete());
        w.motion[0] = Some(json!({"kind":"boot"}));
        assert!(w.window_complete());
        w.measurement = Measurement::FirstPresent;
        assert!(!w.window_complete());
    }

    fn frozen_chunks(producer: u32, actor: u32, aux: u64, flags: u16, count: u8) -> [Vec<u8>; 3] {
        let mut backing = KlogAlignedBuffer::<4096>::zeroed();
        let mut frozen = [0; 4096 * 8];
        let mut ring = KlogRing::init_v2_with_frozen_chunks(
            backing.as_mut_slice(),
            &mut frozen,
            4096,
            producer,
            KlogProducerKind::DisplayOS,
            0,
        )
        .unwrap();
        let payload = KlogWaylandEdge {
            level: 1,
            ..Default::default()
        };
        ring.emit_pod(
            KlogEventId::DisplaySessionCreated as u32,
            actor,
            0,
            0,
            0,
            &payload,
        )
        .unwrap();
        let first = ring.freeze_current_chunk_for_artifact_snapshot().unwrap();
        let first = ring
            .frozen_chunk_bytes(first.slot_index as usize)
            .unwrap()
            .to_vec();
        for _ in 0..count {
            ring.emit_pod(
                KlogEventId::ShellReady as u32,
                actor,
                0,
                0,
                aux,
                &KlogWaylandEdge { flags, ..payload },
            )
            .unwrap();
        }
        let second = ring.freeze_current_chunk_for_artifact_snapshot().unwrap();
        let second = ring
            .frozen_chunk_bytes(second.slot_index as usize)
            .unwrap()
            .to_vec();
        let frame = KlogDisplayFrameDigestV1 {
            run_id: 1,
            frame_id: 1,
            width: 1280,
            height: 720,
            stride_bytes: 5120,
            damage_rect_count: 1,
            damage_bytes: 1280 * 720 * 4,
            present_count: 1,
            source: 2,
            flags: 1,
            frame_digest: abi::proof::Digest256::from_bytes([7; 32]),
            ..Default::default()
        };
        ring.emit_pod(
            KlogEventId::DisplayFrameDigest as u32,
            actor,
            0,
            0,
            1,
            &frame,
        )
        .unwrap();
        let timing = abi::klog2::KlogDawnFrameTimingV1 {
            ordinal: 1,
            service_entry: 100,
            draw_start: 150,
            present_return: 190,
            counter_hz: 1_000_000,
        };
        ring.emit_pod(KlogEventId::DawnFrameTiming as u32, actor, 6, 1, 1, &timing)
            .unwrap();
        let third = ring.freeze_current_chunk_for_artifact_snapshot().unwrap();
        let third = ring
            .frozen_chunk_bytes(third.slot_index as usize)
            .unwrap()
            .to_vec();
        [first, second, third]
    }

    fn window() -> DawnReadyWindow {
        let mut window = DawnReadyWindow::default();
        window.set_stream(STREAM);
        window
    }

    fn ack(bytes: &[u8], seq: u64) -> ArtifactAckV1 {
        ArtifactAckV1 {
            stream_id: STREAM,
            producer_id: DISPLAYOS,
            chunk_seq: seq,
            committed_offset: bytes.len() as u32,
            payload_digest: abi::proof::Digest256(artifact_chunk_payload_digest(bytes)),
            host_commit_seq: seq + 1,
        }
    }

    fn consume(window: &mut DawnReadyWindow, ack: &ArtifactAckV1, cursor: u64) -> Result<bool> {
        let mut status = ArtifactStreamControlPageV1 {
            header: Default::default(),
            static_body: Default::default(),
            dynamic_body: Default::default(),
            slots: [ArtifactStreamControlPageSlotV1::ZERO; 8],
            reserved: [0; 3008],
        };
        status.header.publication_seq = ack.host_commit_seq * 2;
        status.dynamic_body.last_host_commit_seq = ack.host_commit_seq;
        window.observe_ack(
            ack,
            ack.host_commit_seq,
            ack.host_commit_seq * 96,
            cursor,
            &status,
        )
    }

    #[test]
    fn dawn_ready_requires_the_matching_consumed_ack_and_sends_no_input() {
        let [first, second, third] = frozen_chunks(DISPLAYOS, DISPLAYOS, 1, 1, 1);
        let mut window = window();
        assert!(consume(&mut window, &ack(&first, 0), 96).is_err());
        window.observe_chunk(&first, 0).unwrap();
        assert!(!consume(&mut window, &ack(&first, 0), 96).unwrap());
        window.observe_chunk(&second, 1).unwrap();
        assert!(window.diagnostic()["acknowledged_initial_shell_ready_event_seq"].is_null());
        assert!(window.observe_chunk(&second, 1).is_err());
        let mut mismatched = ack(&second, 1);
        mismatched.stream_id = TraceId128([8; 16]);
        assert!(consume(&mut window, &mismatched, 192).is_err());
        assert!(consume(&mut window, &ack(&second, 1), 96).is_err());
        assert!(!consume(&mut window, &ack(&second, 1), 192).unwrap());
        window.observe_chunk(&third, 2).unwrap();
        assert!(window.diagnostic()["acknowledged_framebuffer_present"].is_null());
        assert!(consume(&mut window, &ack(&third, 2), 288).unwrap());
        assert!(window.command_to_send().is_none());

        let report = window.report(&ArtifactStreamDescriptorV1::default(), json!({}));
        assert_eq!(report["role"], "diagnostic_fallback");
        assert_eq!(report["dawn_display_proven"], false);
        assert_eq!(report["acceptance_eligible"], false);
        assert_eq!(report["release_proof"], false);
        assert_eq!(report["chunks"][1]["guest_ack_consumer_cursor"], 192);
        assert!(report["milestones"]["acknowledged_initial_shell_ready_event_seq"].is_u64());
        assert_eq!(
            report["milestones"]["acknowledged_framebuffer_present"]["present_count"],
            1
        );
    }

    #[test]
    fn dawn_ready_rejects_reentry_inconsistent_flags_duplicates_and_wrong_origin() {
        for (aux, flags, count) in [(0, 0, 1), (1, 0, 1), (0, 1, 1), (1, 1, 2)] {
            let [first, second, _] = frozen_chunks(DISPLAYOS, DISPLAYOS, aux, flags, count);
            let mut window = window();
            window.observe_chunk(&first, 0).unwrap();
            assert!(!consume(&mut window, &ack(&first, 0), 96).unwrap());
            assert!(window.observe_chunk(&second, 1).is_err());
            assert!(window.diagnostic()["acknowledged_initial_shell_ready_event_seq"].is_null());
        }
        for (producer, actor) in [(DISPLAYOS + 1, DISPLAYOS), (DISPLAYOS, DISPLAYOS + 1)] {
            let [first, _, _] = frozen_chunks(producer, actor, 1, 1, 1);
            assert!(window().observe_chunk(&first, 0).is_err());
        }
    }
}
