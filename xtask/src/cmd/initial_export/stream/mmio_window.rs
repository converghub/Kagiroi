//! Fixed non-proof CPU read operation on the existing retained stream reader.
use super::*;
use abi::proof::TraceId128;
const COMMAND: &str = "spawn mmio-probe";
const INPUT: &[u8] = b"route 0\nspawn mmio-probe\n";
const MAX_CHUNKS: usize = 1024;
pub(crate) fn initial_export_mmio_expected_operation(image: Digest256) -> serde_json::Value {
    json!({"command": COMMAND,"command_hash":initial_export_shell_command_hash(COMMAND),
        "image_digest":format!("sha256:{}",hex::encode(image.0)),"producer_id":ActorId::DisplayOS as u32,
        "expected_exit_status":0,"expected_virtual_start":0x3_3400_0000u64,"maximum_chunks":MAX_CHUNKS,
        "requires_unproject_response":true,"requires_known_parent_release_response":true,
        "window":"descriptor_to_endpoint_mmio_parent_release_ack"})
}
pub(super) struct MmioWindow {
    image: Digest256,
    stream: Option<TraceId128>,
    ready: bool,
    sent: bool,
    parsed: bool,
    observed: Option<abi::endpoint_mmio::ProcessObservationV1>,
    unprojected: Option<abi::endpoint_mmio::UnprojectProcessObservationV1>,
    last_event: u64,
    hashes: Vec<String>,
    chunks: Vec<serde_json::Value>,
    hasher: Sha256,
    bytes: u64,
    cursor: u64,
    publication: u64,
}
impl MmioWindow {
    pub(super) fn new(image: Digest256) -> Result<Self> {
        if image.is_zero() {
            bail!("ENDPOINT_MMIO_BUILD_IMAGE_MISSING");
        }
        Ok(Self {
            image,
            stream: None,
            ready: false,
            sent: false,
            parsed: false,
            observed: None,
            unprojected: None,
            last_event: 0,
            hashes: Vec::new(),
            chunks: Vec::new(),
            hasher: Sha256::new(),
            bytes: 0,
            cursor: 0,
            publication: 0,
        })
    }
}
impl InitialExportOperationWindow for MmioWindow {
    fn name(&self) -> &'static str {
        "mmio"
    }
    fn set_stream(&mut self, stream: TraceId128) {
        self.stream = Some(stream);
    }
    fn chunk_count(&self) -> usize {
        self.chunks.len()
    }
    fn observe_chunk(&mut self, bytes: &[u8], seq: u64) -> Result<()> {
        if self.stream.is_none()
            || seq != self.hashes.len() as u64
            || self.hashes.len() >= MAX_CHUNKS
        {
            bail!("ENDPOINT_MMIO_CHUNK_SEQUENCE_INVALID");
        }
        let events = crate::cmd::klog2::parse_single_runtime_chunk_events(bytes)?;
        let last =
            crate::cmd::klog2::validate_runtime_chunk_event_sequence(&events, self.last_event)?;
        for event in events {
            if event.producer_id != ActorId::DisplayOS as u32
                || event.actor_id != ActorId::DisplayOS as u32
                || event.chunk_seq != seq
            {
                bail!("ENDPOINT_MMIO_CHUNK_PRODUCER_INVALID");
            }
            match event.event_id {
                id if id == KlogEventId::ShellReady as u32 => {
                    if event.event_class != "proof" {
                        bail!("ENDPOINT_MMIO_SHELL_CLASS_INVALID");
                    }
                    self.ready = true;
                }
                id if id == KlogEventId::ShellCommandParsed as u32 => {
                    if event.event_class != "proof"
                        || event.payload_version != 1
                        || event.payload.len() != 24
                    {
                        bail!("ENDPOINT_MMIO_COMMAND_PAYLOAD_INVALID");
                    }
                    if u64::from_le_bytes(event.payload[8..16].try_into()?)
                        == initial_export_shell_command_hash(COMMAND)
                    {
                        if !self.sent
                            || self.parsed
                            || u32::from_le_bytes(event.payload[16..20].try_into()?) as usize
                                != COMMAND.len()
                            || u16::from_le_bytes(event.payload[20..22].try_into()?) != 2
                        {
                            bail!("ENDPOINT_MMIO_COMMAND_CAUSALITY_INVALID");
                        }
                        self.parsed = true;
                    }
                }
                id if id == KlogEventId::EndpointMmioCpuReadObserved as u32 => {
                    if !self.parsed || self.observed.is_some() {
                        bail!("ENDPOINT_MMIO_OBSERVATION_CAUSALITY_INVALID");
                    }
                    let v = crate::cmd::klog2::endpoint_mmio_observation_from_event(&event)?;
                    if v.image_digest != self.image
                        || v.read.descriptor.virtual_start != 0x3_3400_0000
                        || v.read.descriptor.byte_len != 4096
                        || v.read.descriptor.permissions != 1
                    {
                        bail!("ENDPOINT_MMIO_OBSERVATION_CONTEXT_INVALID");
                    }
                    self.observed = Some(v);
                }
                id if id == KlogEventId::EndpointMmioUnprojectObserved as u32 => {
                    let value = crate::cmd::klog2::endpoint_mmio_unproject_from_event(&event)?;
                    if self.unprojected.is_some() || self.observed != Some(value.process) {
                        bail!("ENDPOINT_MMIO_UNPROJECT_CAUSALITY_INVALID");
                    }
                    self.unprojected = Some(value);
                }
                id if id == KlogEventId::TraceLoss as u32
                    || id == KlogEventId::EndpointMmioCycleInvalidated as u32
                    || id == KlogEventId::ArtifactStreamInvalidated as u32 =>
                {
                    bail!("ENDPOINT_MMIO_STREAM_LOSS_OR_INVALIDATION");
                }
                _ => {}
            }
        }
        self.last_event = last;
        self.hashes
            .push(format!("sha256:{:x}", Sha256::digest(bytes)));
        self.hasher.update(bytes);
        self.bytes = self
            .bytes
            .checked_add(bytes.len() as u64)
            .context("ENDPOINT_MMIO_BYTES_OVERFLOW")?;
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
        if self.stream != Some(ack.stream_id)
            || ack.producer_id != ActorId::DisplayOS as u32
            || ack.chunk_seq != self.chunks.len() as u64
            || ack.host_commit_seq != self.chunks.len() as u64 + 1
            || self.hashes.len() != self.chunks.len() + 1
            || published <= self.cursor
            || status.header.publication_seq <= self.publication
            || status.dynamic_body.last_host_commit_seq != ack.host_commit_seq
        {
            bail!("ENDPOINT_MMIO_ACK_PROGRESS_INVALID");
        }
        self.chunks.push(json!({"record_seq":record_seq,"record_consumer_cursor":next,"chunk_seq":ack.chunk_seq,
            "payload_len":ack.committed_offset,"payload_digest":hex::encode(ack.payload_digest.0),
            "host_commit_seq":ack.host_commit_seq,"guest_ack_consumer_cursor":published,"status_publication_seq":status.header.publication_seq}));
        self.cursor = published;
        self.publication = status.header.publication_seq;
        Ok(self.unprojected.is_some())
    }
    fn command_to_send(&mut self) -> Option<&[u8]> {
        if self.ready
            && !self.sent
            && !self.chunks.is_empty()
            && self.hashes.len() == self.chunks.len()
        {
            self.sent = true;
            Some(INPUT)
        } else {
            None
        }
    }
    fn diagnostic(&self) -> serde_json::Value {
        json!({"shell_ready":self.ready,"command_sent":self.sent,"command_parsed":self.parsed,
        "observation_received":self.observed.is_some(),"unproject_observed":self.unprojected.is_some(),"last_event_seq":self.last_event,"acknowledged_chunk_count":self.chunks.len(),"last_guest_ack_cursor":self.cursor})
    }
    fn report(
        &self,
        descriptor: &ArtifactStreamDescriptorV1,
        binding: serde_json::Value,
    ) -> serde_json::Value {
        let observed=self.observed.map(|v| json!({"spawn_trace_id":v.spawn_trace_id,"spawn_req_seq":v.spawn_req_seq,"pid":v.read.pid,
            "image_digest":format!("sha256:{}",hex::encode(v.image_digest.0)),"exit_status":v.exit_status,
            "cpu_read_wire_hex":hex::encode(v.read.encode()),"projection_generation":v.read.descriptor.generation,
            "endpoint_resource":v.read.descriptor.endpoint_resource,"endpoint":v.read.descriptor.endpoint,
            "endpoint_incarnation":v.read.descriptor.endpoint_incarnation,"address_space_incarnation":v.read.descriptor.address_space_incarnation,
            "virtual_start":v.read.descriptor.virtual_start,"byte_len":v.read.descriptor.byte_len,"register_offset":v.read.register_offset,"value":v.read.value}));
        json!({"schema":"kagiroi.initial_export.endpoint_mmio_cycle_diagnostic.v1","role":"diagnostic_fallback",
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false,"stream_completed":false,
            "window":"descriptor_to_endpoint_mmio_parent_release_ack","binding":binding,"expected_operation":initial_export_mmio_expected_operation(self.image),
            "stream_descriptor":{"stream_id":hex::encode(descriptor.stream_id.0),"producer_id":descriptor.producer_id,"descriptor_digest":format!("sha256:{}",hex::encode(descriptor.descriptor_digest.0))},
            "observation":observed,"unproject":self.unprojected.map(|v|json!({"control_trace_id":v.control_trace_id,"control_req_seq":v.control_req_seq,"post_unproject_query_status":v.query_status,"parent_release_response_status":0})),"chunks":self.chunks,"raw_chunk_sha256":self.hashes,"payload_digest":format!("sha256:{:x}",self.hasher.clone().finalize()),
            "payload_bytes":self.bytes,"durable_chunk_count":self.chunks.len(),"milestones":self.diagnostic()})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::klog2::{KlogProducerKind, KlogShellCommandEdge, KlogWaylandEdge};
    use abi::proof::Correlation128;
    use libos_common::trace::klog2::{KlogAlignedBuffer, KlogRing};
    fn chunks(case: u8) -> Vec<Vec<u8>> {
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
        if case != 1 {
            ring.emit_pod(
                KlogEventId::ShellCommandParsed as u32,
                ActorId::DisplayOS as u32,
                0,
                0,
                0,
                &KlogShellCommandEdge {
                    command_hash: initial_export_shell_command_hash(COMMAND),
                    command_len: COMMAND.len() as u32,
                    token_count: 2,
                    ..Default::default()
                },
            )
            .unwrap();
        }
        let pid = (1 << abi::proc::PID_INDEX_BITS_V1) | 7;
        let mut value = abi::endpoint_mmio::ProcessObservationV1 {
            version: 1,
            size: 152,
            diagnostic_fallback: 1,
            spawn_trace_id: abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 9,
            spawn_req_seq: 4,
            image_digest: Digest256([3; 32]),
            read: abi::endpoint_mmio::CpuReadObservationV1 {
                magic: abi::endpoint_mmio::CpuReadObservationV1::MAGIC,
                version: 1,
                size: 88,
                pid,
                descriptor: abi::endpoint_mmio::Descriptor {
                    version: 1,
                    size: 64,
                    flags: 3,
                    generation: 2,
                    endpoint_resource: 0xf0000001,
                    endpoint: 24,
                    virtual_start: 0x3_3400_0000,
                    byte_len: 4096,
                    permissions: 1,
                    page_count: 1,
                    endpoint_incarnation: 3,
                    address_space_incarnation: 4,
                },
                value: 0xa5,
                ..Default::default()
            },
            ..Default::default()
        };
        match case {
            4 => value.image_digest = Digest256([4; 32]),
            5 => value.exit_status = 1,
            6 => value.release_proof = 1,
            _ => {}
        }
        for _ in 0..if case == 2 { 2 } else { 1 } {
            ring.emit_pod_v2(
                KlogEventId::EndpointMmioCpuReadObserved as u32,
                ActorId::DisplayOS as u32,
                if case == 3 { 1 } else { pid },
                Correlation128::from_u128(u128::from(value.spawn_trace_id)),
                value.spawn_req_seq,
                &value,
            )
            .unwrap();
        }
        if case != 7 {
            let cycle = abi::endpoint_mmio::UnprojectProcessObservationV1 {
                process: value,
                control_trace_id: abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 10,
                control_req_seq: 5,
                query_status: -abi::errno::EPERM as i32,
                reserved: 0,
            };
            ring.emit_pod_v2(
                KlogEventId::EndpointMmioUnprojectObserved as u32,
                ActorId::DisplayOS as u32,
                pid,
                Correlation128::from_u128(u128::from(value.spawn_trace_id)),
                value.spawn_req_seq,
                &cycle,
            )
            .unwrap();
        }
        let second = ring.freeze_current_chunk_for_artifact_snapshot().unwrap();
        vec![
            first,
            ring.frozen_chunk_bytes(second.slot_index as usize)
                .unwrap()
                .to_vec(),
        ]
    }
    fn window() -> MmioWindow {
        let mut w = MmioWindow::new(Digest256([3; 32])).unwrap();
        w.set_stream(TraceId128([7; 16]));
        w
    }
    fn ack(w: &mut MmioWindow, seq: u64, cursor: u64) -> Result<bool> {
        let mut status = ArtifactStreamControlPageV1 {
            header: Default::default(),
            static_body: Default::default(),
            dynamic_body: Default::default(),
            slots: [abi::klog2::ArtifactStreamControlPageSlotV1::ZERO; 8],
            reserved: [0; 3008],
        };
        status.header.publication_seq = (seq + 1) * 2;
        status.dynamic_body.last_host_commit_seq = seq + 1;
        w.observe_ack(
            &ArtifactAckV1 {
                stream_id: TraceId128([7; 16]),
                producer_id: ActorId::DisplayOS as u32,
                chunk_seq: seq,
                host_commit_seq: seq + 1,
                ..Default::default()
            },
            seq,
            (seq + 1) * 96,
            cursor,
            &status,
        )
    }
    #[test]
    fn mmio_observation_requires_ready_command_exact_image_and_post_ack_cursor() {
        let data = chunks(0);
        let mut w = window();
        w.observe_chunk(&data[0], 0).unwrap();
        assert!(w.command_to_send().is_none());
        assert!(!ack(&mut w, 0, 96).unwrap());
        assert_eq!(w.command_to_send(), Some(INPUT));
        assert!(w.command_to_send().is_none());
        w.observe_chunk(&data[1], 1).unwrap();
        assert!(ack(&mut w, 1, 96).is_err());
        assert!(ack(&mut w, 1, 192).unwrap());
        let report = w.report(&ArtifactStreamDescriptorV1::default(), json!({}));
        assert_eq!(report["acceptance_eligible"], false);
        assert_eq!(report["release_proof"], false);
        assert_eq!(report["direct_merge"], false);
        assert_eq!(
            report["observation"]["pid"],
            (1 << abi::proc::PID_INDEX_BITS_V1) | 7
        );
    }
    #[test]
    fn mmio_rejects_missing_command_duplicate_wrong_pid_image_exit_and_proof() {
        for case in 1..=6 {
            let data = chunks(case);
            let mut w = window();
            w.observe_chunk(&data[0], 0).unwrap();
            ack(&mut w, 0, 96).unwrap();
            w.command_to_send();
            assert!(w.observe_chunk(&data[1], 1).is_err(), "case {case}");
        }
        let data = chunks(0);
        let mut w = window();
        assert!(w.observe_chunk(&data[0], 1).is_err());
        let data = chunks(7);
        let mut w = window();
        w.observe_chunk(&data[0], 0).unwrap();
        ack(&mut w, 0, 96).unwrap();
        w.command_to_send();
        w.observe_chunk(&data[1], 1).unwrap();
        assert!(
            !ack(&mut w, 1, 192).unwrap(),
            "CPU-only never closes UNPROJECT window"
        );
    }
    #[test]
    fn mmio_event_rejects_wrong_producer_class_version_and_correlation() {
        let data = chunks(0);
        let event = crate::cmd::klog2::parse_single_runtime_chunk_events(&data[1])
            .unwrap()
            .into_iter()
            .find(|e| e.event_id == KlogEventId::EndpointMmioCpuReadObserved as u32)
            .unwrap();
        assert!(crate::cmd::klog2::endpoint_mmio_observation_from_event(&event).is_ok());
        for case in 0..4 {
            let mut bad = event.clone();
            match case {
                0 => bad.producer_id += 1,
                1 => bad.event_class = "proof".into(),
                2 => bad.payload_version += 1,
                _ => bad.actor_id += 1,
            }
            assert!(crate::cmd::klog2::endpoint_mmio_observation_from_event(&bad).is_err());
        }
    }
}
