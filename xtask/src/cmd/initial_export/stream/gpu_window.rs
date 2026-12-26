//! Fixed CPU-close and actual parent-retirement observation. No DMA proof.
use super::*;
use crate::cmd::klog2::gpu_probe::Observation;
use abi::proof::TraceId128;
const MAX_CHUNKS: usize = 1024;
pub(crate) fn initial_export_gpu_expected_operation(
    image: Digest256,
    mode: abi::gpu_arm::Mode,
) -> serde_json::Value {
    json!({"command":mode.shell_command(),"command_hash":initial_export_shell_command_hash(mode.shell_command()),
        "image_digest":format!("sha256:{}",hex::encode(image.0)),"producer_id":ActorId::DisplayOS as u32,
        "endpoint":24,"maximum_chunks":MAX_CHUNKS,"window":"descriptor_to_gpu_parent_retirement_ack",
        "arm":mode.has_arm(),"gpu_rendering_proven":false,"parent_ram_retirement_proven":false,
        "parent_retirement_observation_required":true})
}
pub(super) struct GpuWindow {
    image: Digest256,
    mode: abi::gpu_arm::Mode,
    armed: Option<abi::gpu_arm::Observation>,
    dma: Option<libos_common::virtio::gpu_probe::completion::CompletionV1>,
    scanout: Option<libos_common::virtio::gpu_probe::scanout::ScanoutV3>,
    fault: Option<libos_common::virtio::gpu_probe::observation::FaultObserved>,
    isolation: Option<libos_common::virtio::gpu_probe::observation::IsolationClosed>,
    stream: Option<TraceId128>,
    ready: bool,
    sent: bool,
    parsed: bool,
    invalid: bool,
    observed: Option<Observation>,
    progress: Vec<abi::gpu_progress::ProgressV1>,
    retired: Option<abi::gpu_progress::ProgressV1>,
    parent_states: Vec<abi::gpu_parent_state::ObservationV1>,
    first_failure: Option<serde_json::Value>,
    last_event: u64,
    hashes: Vec<String>,
    chunks: Vec<serde_json::Value>,
    hasher: Sha256,
    bytes: u64,
    cursor: u64,
    publication: u64,
}
impl GpuWindow {
    fn accept_parent_state(&mut self, v: abi::gpu_parent_state::ObservationV1) -> Result<()> {
        let p = self
            .progress
            .last()
            .context("GPU_PARENT_STATE_WITHOUT_REQUEST_PROGRESS")?;
        anyhow::ensure!(
            v.canonical()
                && self.parsed
                && self.parent_states.len() < 3
                && v.image == self.image.0
                && v.trace == p.trace
                && v.request_seq == p.request_seq
                && v.target_pid == p.pid,
            "GPU_PARENT_STATE_CONTEXT_INVALID"
        );
        self.parent_states.push(v);
        Ok(())
    }
    pub(super) fn new(image: Digest256, mode: abi::gpu_arm::Mode) -> Result<Self> {
        anyhow::ensure!(!image.is_zero(), "GPU_PROBE_BUILD_IMAGE_MISSING");
        Ok(Self {
            image,
            mode,
            armed: None,
            dma: None,
            scanout: None,
            fault: None,
            isolation: None,
            stream: None,
            ready: false,
            sent: false,
            parsed: false,
            invalid: false,
            observed: None,
            progress: Vec::new(),
            retired: None,
            parent_states: Vec::new(),
            first_failure: None,
            last_event: 0,
            hashes: vec![],
            chunks: vec![],
            hasher: Sha256::new(),
            bytes: 0,
            cursor: 0,
            publication: 0,
        })
    }
}
impl InitialExportOperationWindow for GpuWindow {
    fn name(&self) -> &'static str {
        "gpu"
    }
    fn set_stream(&mut self, stream: TraceId128) {
        if self.stream.is_some() {
            self.invalid = true;
        } else {
            self.stream = Some(stream);
        }
    }
    fn chunk_count(&self) -> usize {
        self.chunks.len()
    }
    fn observe_chunk(&mut self, bytes: &[u8], seq: u64) -> Result<()> {
        anyhow::ensure!(!self.invalid, "GPU_PROBE_WINDOW_INVALIDATED");
        self.invalid = true;
        anyhow::ensure!(
            self.stream.is_some()
                && seq == self.hashes.len() as u64
                && self.hashes.len() < MAX_CHUNKS,
            "GPU_PROBE_CHUNK_SEQUENCE_INVALID"
        );
        let events = crate::cmd::klog2::parse_single_runtime_chunk_events(bytes)?;
        let last =
            crate::cmd::klog2::validate_runtime_chunk_event_sequence(&events, self.last_event)?;
        for event in events {
            anyhow::ensure!(
                event.producer_id == ActorId::DisplayOS as u32
                    && event.actor_id == ActorId::DisplayOS as u32
                    && event.chunk_seq == seq,
                "GPU_PROBE_CHUNK_PRODUCER_INVALID"
            );
            match event.event_id {
                id if id == KlogEventId::ShellReady as u32 => {
                    anyhow::ensure!(
                        event.event_class == "proof",
                        "GPU_PROBE_SHELL_CLASS_INVALID"
                    );
                    self.ready = true;
                }
                id if id == KlogEventId::ShellCommandParsed as u32 => {
                    anyhow::ensure!(
                        event.event_class == "proof"
                            && event.payload_version == 1
                            && event.payload.len() == 24,
                        "GPU_PROBE_COMMAND_PAYLOAD_INVALID"
                    );
                    if u64::from_le_bytes(event.payload[8..16].try_into()?)
                        == initial_export_shell_command_hash(self.mode.shell_command())
                    {
                        anyhow::ensure!(
                            self.sent
                                && !self.parsed
                                && u32::from_le_bytes(event.payload[16..20].try_into()?) as usize
                                    == self.mode.shell_command().len()
                                && u16::from_le_bytes(event.payload[20..22].try_into()?) == 2,
                            "GPU_PROBE_COMMAND_CAUSALITY_INVALID"
                        );
                        self.parsed = true;
                    }
                }
                id if id == KlogEventId::GpuPrepareProgressObserved as u32 => {
                    let value = crate::cmd::klog2::gpu_probe::progress_from_event(&event)?;
                    anyhow::ensure!(
                        self.parsed
                            && value.image == self.image.0
                            && self.progress.len() < 512
                            && self.retired.is_none(),
                        "GPU_PROGRESS_CONTEXT_INVALID"
                    );
                    anyhow::ensure!(
                        self.progress.last().is_some()
                            || value.sample_seq <= u64::from(value.loss) + 1,
                        "GPU_PROGRESS_INITIAL_GAP_UNEXPLAINED"
                    );
                    if let Some(old) = self.progress.last() {
                        anyhow::ensure!(value.follows(old), "GPU_PROGRESS_SEQUENCE_INVALID");
                    }
                    if value.stage == abi::gpu_progress::PARENT_RETIRED {
                        anyhow::ensure!(
                            self.observed.as_ref().is_none_or(|cpu| {
                                cpu.pid == value.pid
                                    && cpu.trace == value.trace
                                    && cpu.seq == value.request_seq
                                    && cpu.image.0 == value.image
                            }),
                            "GPU_RETIREMENT_CPU_IDENTITY_INVALID"
                        );
                        self.retired = Some(value);
                    }
                    self.progress.push(value);
                }
                id if id == KlogEventId::GpuProbeParentStateObserved as u32 => {
                    let v = crate::cmd::klog2::gpu_probe::parent_state_from_event(&event)?;
                    self.accept_parent_state(v)?;
                }
                id if id == KlogEventId::GpuProbeArmedObserved as u32 => {
                    let value = crate::cmd::klog2::gpu_probe::armed_from_event(&event)?;
                    anyhow::ensure!(
                        self.mode.has_arm()
                            && self.armed.is_none()
                            && self.parsed
                            && self.observed.is_none()
                            && value.image == self.image.0
                            && self.progress.last().is_some_and(|p| p.pid == value.pid
                                && p.trace == value.spawn_trace
                                && p.request_seq == value.spawn_seq),
                        "GPU_ARMED_CAUSALITY_INVALID"
                    );
                    self.armed = Some(value);
                }
                id if id == KlogEventId::GpuMappedCommandCompleted as u32 => {
                    let value = crate::cmd::klog2::gpu_probe::mapped_completion_from_event(&event)?;
                    let arm = self.armed.as_ref().context("GPU_DMA_WITHOUT_ARMED")?;
                    anyhow::ensure!(
                        self.mode.has_mapped_command()
                            && self.dma.is_none()
                            && self.observed.is_none()
                            && value.pid == arm.pid
                            && value.trace == arm.spawn_trace
                            && value.seq == arm.spawn_seq
                            && value.image == arm.image
                            && value.nonce == arm.nonce
                            && value.projection == arm.projection_generation
                            && value.fence == value.seq,
                        "GPU_DMA_CONTEXT_INVALID"
                    );
                    self.dma = Some(value);
                }
                id if id == KlogEventId::GpuScanoutCompleted as u32 => {
                    let v = crate::cmd::klog2::gpu_probe::scanout_from_event(&event)?;
                    let d = self
                        .dma
                        .as_ref()
                        .context("GPU_SCANOUT_WITHOUT_MAPPED_COMMAND")?;
                    anyhow::ensure!(
                        self.mode.has_scanout()
                            && self.scanout.is_none()
                            && self.observed.is_none()
                            && v.mode == self.mode
                            && v.pid == d.pid
                            && v.trace == d.trace
                            && v.seq == d.seq
                            && v.nonce == d.nonce
                            && v.projection == d.projection
                            && v.mapping == d.mapping_generation,
                        "GPU_SCANOUT_CONTEXT_INVALID"
                    );
                    self.scanout = Some(v);
                }
                id if id == KlogEventId::GpuFaultDiagnosticFailure as u32 => {
                    let value =
                        crate::cmd::klog2::gpu_probe::parent_observation_from_event(&event)?;
                    if let libos_common::virtio::gpu_probe::observation::GpuObservationV3::Failure(
                        v,
                    ) = value
                    {
                        anyhow::ensure!(
                            self.mode == abi::gpu_arm::Mode::NegativeFaultClose
                                && self.parsed
                                && self.armed == Some(v.armed)
                                && self.observed.is_none(),
                            "GPU_FAILURE_CONTEXT_INVALID"
                        );
                        self.first_failure = Some(
                            json!({"role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,
                            "point":v.point,"status":v.status,"polls":v.polls,"observe_called":v.observe_called,
                            "observe_status":if v.observe_called{Some(v.observe_status)}else{None},"window_state":v.actual.window_state,"reason":v.actual.fault_reason,
                            "guard_iova":v.actual.guard_iova,"actual_address":v.actual.actual_address,"raw_fault":hex::encode(v.actual.raw_fault),
                            "audit_called":v.audit_called,
                            "audit_status":if v.audit_called {Some(v.audit_status)}else{None},
                            "fault_batch":v.audit.map(|a|json!({
                                "window_state":a.window_state,"observed_ordinal":a.observed_ordinal,
                                "rejected_ordinal":a.rejected_ordinal,"observed_present":a.observed_present,
                                "rejected_present":a.rejected_present,"queue_invalidated":a.queue_invalidated,
                                "last_used":a.last_used,"count":a.count,"capacity":a.capacity,
                                "queue_rejected_present":a.queue_rejected_present,
                                "queue_rejected_used":a.queue_rejected_used,"queue_rejected_head":a.queue_rejected_head,
                                "queue_rejected_len":a.queue_rejected_len,
                                "queue_rejected_digest":if a.queue_rejected_digest_present==1 {
                                    Some(hex::encode(a.queue_rejected_digest))
                                }else{None},
                                "records":a.records[..usize::from(a.count)].iter().map(|r|json!({
                                    "backend":r.backend,"ordinal":r.ordinal,"head":r.head,
                                    "raw":hex::encode(r.raw),"digest":hex::encode(r.digest),
                                })).collect::<Vec<_>>()
                            })),
                            "fault_digest":hex::encode(v.actual.fault_digest),"expected_terminal_ordinal":v.actual.expected_terminal_ordinal,
                            "actual_ordinal":v.actual.actual_ordinal,"actual_head":v.actual.actual_head}),
                        );
                    }
                    anyhow::bail!("GPU_PARENT_FAULT_DIAGNOSTIC_FAILURE");
                }
                id if id == KlogEventId::GpuFaultObserved as u32
                    || id == KlogEventId::GpuIsolationClosed as u32 =>
                {
                    use libos_common::virtio::gpu_probe::observation::GpuObservationV3;
                    let v = crate::cmd::klog2::gpu_probe::parent_observation_from_event(&event)?;
                    anyhow::ensure!(
                        self.mode == abi::gpu_arm::Mode::NegativeFaultClose
                            && self.armed == Some(v.armed())
                            && self.observed.is_none(),
                        "GPU_NEGATIVE_PARENT_CONTEXT_INVALID"
                    );
                    match v {
                        GpuObservationV3::FaultObserved(v) => {
                            anyhow::ensure!(
                                self.fault.is_none() && v.actual.expected_count == 2,
                                "GPU_NEGATIVE_DUPLICATE_OR_WRONG_COUNT_FAULT"
                            );
                            self.fault = Some(v);
                        }
                        GpuObservationV3::IsolationClosed(v) => {
                            let f = self.fault.as_ref().context("GPU_ISOLATION_WITHOUT_FAULT")?;
                            anyhow::ensure!(
                                self.isolation.is_none() && v.matches_fault(f),
                                "GPU_NEGATIVE_ISOLATION_CONTEXT_INVALID"
                            );
                            self.isolation = Some(v);
                        }
                        _ => unreachable!(),
                    }
                }
                id if id == KlogEventId::GpuProbeCpuClosedObserved as u32 => {
                    anyhow::ensure!(
                        self.parsed && self.observed.is_none(),
                        "GPU_PROBE_OBSERVATION_CAUSALITY_INVALID"
                    );
                    let v = crate::cmd::klog2::gpu_probe::from_event(&event)?;
                    anyhow::ensure!(
                        v.image == self.image && v.ready.endpoint == 24,
                        "GPU_PROBE_OBSERVATION_CONTEXT_INVALID"
                    );
                    if let Some(last) = self.progress.last() {
                        anyhow::ensure!(
                            last.pid == v.pid && last.trace == v.trace && last.request_seq == v.seq,
                            "GPU_PROGRESS_FINAL_IDENTITY_INVALID"
                        );
                    }
                    anyhow::ensure!(
                        self.retired.as_ref().is_none_or(|retired| {
                            retired.pid == v.pid
                                && retired.trace == v.trace
                                && retired.request_seq == v.seq
                                && retired.image == v.image.0
                        }),
                        "GPU_CPU_RETIREMENT_IDENTITY_INVALID"
                    );
                    if self.mode.has_arm() {
                        let arm = self.armed.as_ref().context("GPU_CLOSED_WITHOUT_ARMED")?;
                        anyhow::ensure!(
                            arm.pid == v.pid
                                && arm.spawn_trace == v.trace
                                && arm.spawn_seq == v.seq
                                && arm.image == v.image.0
                                && arm.nonce == v.closed.nonce
                                && arm.projection_generation == v.ready.projection_generation
                                && arm.endpoint == v.ready.endpoint
                                && v.controls[0].1 < arm.arm_seq
                                && arm.arm_seq < v.controls[1].1
                                && arm.arm_trace != v.controls[0].0
                                && arm.arm_trace != v.controls[1].0,
                            "GPU_ARM_CLOSE_CORRELATION_INVALID"
                        );
                    }
                    if self.mode.has_mapped_command() {
                        let dma = self
                            .dma
                            .as_ref()
                            .context("GPU_CLOSE_WITHOUT_MAPPED_COMPLETION")?;
                        anyhow::ensure!(
                            dma.mapping_generation == v.ready.ram_mapping_generation
                                && dma.nonce == v.closed.nonce,
                            "GPU_DMA_CLOSE_BINDING_INVALID"
                        );
                    }
                    if self.mode.has_scanout() {
                        anyhow::ensure!(self.scanout.is_some(), "GPU_CLOSED_WITHOUT_SCANOUT");
                    }
                    if self.mode == abi::gpu_arm::Mode::NegativeFaultClose {
                        let i = self
                            .isolation
                            .as_ref()
                            .context("GPU_CLOSED_WITHOUT_GUARD_ISOLATION")?;
                        anyhow::ensure!(
                            self.fault.is_some()
                                && i.fault.armed.nonce == v.closed.nonce
                                && i.control_trace == v.controls[1].0
                                && i.control_seq == v.controls[1].1,
                            "GPU_NEGATIVE_CLOSE_BINDING_INVALID"
                        );
                    }
                    self.observed = Some(v);
                }
                id if id == KlogEventId::GpuProbeCycleInvalidated as u32 => {
                    self.first_failure =
                        Some(crate::cmd::klog2::gpu_probe::failure_from_event(&event)?);
                    bail!("GPU_PROBE_CYCLE_INVALIDATED")
                }
                id if id == KlogEventId::TraceLoss as u32
                    || id == KlogEventId::ArtifactStreamInvalidated as u32 =>
                {
                    bail!("GPU_PROBE_STREAM_LOSS_OR_INVALIDATION")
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
            .context("GPU_PROBE_BYTES_OVERFLOW")?;
        self.invalid = false;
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
        anyhow::ensure!(!self.invalid, "GPU_PROBE_WINDOW_INVALIDATED");
        self.invalid = true;
        anyhow::ensure!(
            self.stream == Some(ack.stream_id)
                && ack.producer_id == ActorId::DisplayOS as u32
                && ack.chunk_seq == self.chunks.len() as u64
                && ack.host_commit_seq == self.chunks.len() as u64 + 1
                && self.hashes.len() == self.chunks.len() + 1
                && published > self.cursor
                && status.header.publication_seq > self.publication
                && status.dynamic_body.last_host_commit_seq == ack.host_commit_seq,
            "GPU_PROBE_ACK_PROGRESS_INVALID"
        );
        self.chunks.push(json!({"record_seq":record_seq,"record_consumer_cursor":next,"chunk_seq":ack.chunk_seq,
            "payload_len":ack.committed_offset,"payload_digest":hex::encode(ack.payload_digest.0),"host_commit_seq":ack.host_commit_seq,
            "guest_ack_consumer_cursor":published,"status_publication_seq":status.header.publication_seq}));
        self.cursor = published;
        self.publication = status.header.publication_seq;
        self.invalid = false;
        Ok(self
            .observed
            .as_ref()
            .zip(self.retired.as_ref())
            .is_some_and(|(cpu, retired)| {
                cpu.pid == retired.pid
                    && cpu.trace == retired.trace
                    && cpu.seq == retired.request_seq
                    && cpu.image.0 == retired.image
            }))
    }
    fn command_to_send(&mut self) -> Option<&[u8]> {
        if !self.invalid
            && self.ready
            && !self.sent
            && !self.chunks.is_empty()
            && self.hashes.len() == self.chunks.len()
        {
            self.sent = true;
            Some(self.mode.command())
        } else {
            None
        }
    }
    fn diagnostic(&self) -> serde_json::Value {
        json!({"invalidated":self.invalid,"shell_ready":self.ready,"command_sent":self.sent,
        "command_parsed":self.parsed,"cpu_close_observed":self.observed.is_some(),
        "parent_retirement_observed":self.retired.is_some(),
        "arm_observed":self.armed.is_some(),
        "mapped_command_dma_observed":self.dma.is_some(),"scanout_sequence_observed":self.scanout.is_some(),
        "first_failure":self.first_failure,
        "parent_states":self.parent_states.iter().map(crate::cmd::klog2::gpu_probe::parent_state_json).collect::<Vec<_>>(),
        "last_prepare_progress":self.progress.last().map(crate::cmd::klog2::gpu_probe::progress_json),
        "progress_history_complete":self.progress.first().is_some_and(|p|p.sample_seq==1) && self.progress.iter().all(|p|p.loss==0),"last_event_seq":self.last_event,
        "acknowledged_chunk_count":self.chunks.len(),"last_guest_ack_cursor":self.cursor})
    }
    fn report(
        &self,
        descriptor: &ArtifactStreamDescriptorV1,
        binding: serde_json::Value,
    ) -> serde_json::Value {
        json!({"schema":"kagiroi.initial_export.gpu_parent_retirement_diagnostic.v1","role":"diagnostic_fallback",
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false,"stream_completed":false,
            "window":"descriptor_to_gpu_parent_retirement_ack","binding":binding,"expected_operation":initial_export_gpu_expected_operation(self.image, self.mode),
            "stream_descriptor":{"stream_id":hex::encode(descriptor.stream_id.0),"producer_id":descriptor.producer_id,"descriptor_digest":format!("sha256:{}",hex::encode(descriptor.descriptor_digest.0))},
            "observation":self.observed.as_ref().map(|v|json!({"pid":v.pid,"spawn_trace":v.trace,"spawn_seq":v.seq,
                "image_digest":hex::encode(v.image.0),"prepare":v.controls[0],"close":v.controls[1],
                "ready_wire_hex":hex::encode(v.ready.encode()),"closed_wire_hex":hex::encode(v.closed.encode())})),
            "negative_fault":self.fault.as_ref().map(|v|json!({"pid":v.armed.pid,"nonce":v.armed.nonce,
                "first_ordinal":v.actual.first_ordinal,"expected_count":v.actual.expected_count,"prefix_count":v.actual.prefix_count,
                "fault_batch":audit_json(&v.audit),
                "endpoint":v.actual.endpoint,"guard_iova":v.actual.guard_iova,"backend_incarnation":v.actual.backend_incarnation,
                "expected_terminal_ordinal":v.actual.expected_terminal_ordinal,"actual_ordinal":v.actual.actual_ordinal,"actual_head":v.actual.actual_head,
                "reason":v.actual.fault_reason,"flags":v.actual.fault_flags,"address_valid":v.actual.address_valid,
                "actual_address":v.actual.actual_address,"raw_fault":hex::encode(v.actual.raw_fault),"fault_digest":hex::encode(v.actual.fault_digest),
                "control_trace":v.control_trace,"control_seq":v.control_seq})),
            "guard_isolation":self.isolation.as_ref().map(|v|json!({"before":hex::encode(v.before),"after":hex::encode(v.after),
                "sealed_fault_batch":audit_json(&v.sealed_audit),"known_close_and_full_prefix_match":true,
                "close_trace":v.control_trace,"close_seq":v.control_seq,"normal_dma_activation_proven":false})),
            "scanout":self.scanout.as_ref().map(|v|json!({"pid":v.pid,"trace":v.trace,"seq":v.seq,
                "nonce":v.nonce,"projection":v.projection,"mapping_generation":v.mapping,
                "width":320,"height":240,"used_index":v.used,"command_count":v.used,"mode":v.mode as u32,"frame_count":v.frame_count,"first_present_ms":v.first_present_ms,"last_present_ms":v.last_present_ms,"frame_transcript_digest":hex::encode(v.frames),"composition":"guest_cpu_alpha_blit","cpu_surface_buffer_count":if v.mode == abi::gpu_arm::Mode::FrameCycleClose {2} else {0},"physical_input_proven":false,"cursor_used_index":v.cursor_used,"cursor_command_count":3,"cursor_digest":hex::encode(v.cursor_digest),
                "first_frame_digest":hex::encode(v.first_frame),"second_frame_digest":hex::encode(v.second_frame),
                "response_transcript_digest":hex::encode(v.responses),"gpu_composition_proven":false})),
            "mapped_dma":self.dma.as_ref().map(|v|json!({"pid":v.pid,"trace":v.trace,"seq":v.seq,"image_digest":hex::encode(v.image),
                "nonce":v.nonce,"projection":v.projection,"mapping_generation":v.mapping_generation,"fence":v.fence,
                "used_index":v.used_index,"used_id":v.used_id,"used_len":v.used_len,"response_digest":hex::encode(v.response_digest)})),
            "prepare_progress":self.progress.iter().map(crate::cmd::klog2::gpu_probe::progress_json).collect::<Vec<_>>(),
            "parent_retirement":self.retired.as_ref().map(crate::cmd::klog2::gpu_probe::progress_json),
            "armed":self.armed.as_ref().map(|v|json!({"pid":v.pid,"spawn_trace":v.spawn_trace,"spawn_seq":v.spawn_seq,
                "image_digest":hex::encode(v.image),"arm_trace":v.arm_trace,"arm_seq":v.arm_seq,"nonce":v.nonce,
                "backend_incarnation":v.backend_incarnation,"projection_generation":v.projection_generation,
                "guard_iova":v.guard_iova,"endpoint":v.endpoint,"phase":abi::iommu_probe::ARMED})),
            "chunks":self.chunks,"raw_chunk_sha256":self.hashes,"payload_digest":format!("sha256:{:x}",self.hasher.clone().finalize()),
            "payload_bytes":self.bytes,"durable_chunk_count":self.chunks.len(),"milestones":self.diagnostic(),
            "gpu_rendering_proven":false,"dma_proven":false,"parent_ram_retirement_proven":false})
    }
}

fn audit_json(a: &abi::iommu_probe::FaultAuditV2) -> serde_json::Value {
    json!({"version":a.version,"window_state":a.window_state,"nonce":a.nonce,
        "backend":a.backend,"endpoint":a.endpoint,"target_pid":a.target_pid,
        "first_ordinal":a.first_ordinal,"expected_count":a.expected_count,"prefix_count":a.prefix_count,
        "count":a.count,"last_used":a.last_used,"queue_invalidated":a.queue_invalidated,
        "observed_ordinal":a.observed_ordinal,"rejected_ordinal":a.rejected_ordinal,
        "records":a.records[..usize::from(a.count)].iter().map(|r|json!({
            "backend":r.backend,"ordinal":r.ordinal,"head":r.head,
            "raw":hex::encode(r.raw),"digest":hex::encode(r.digest)})).collect::<Vec<_>>()})
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::klog2::{KlogProducerKind, KlogShellCommandEdge, KlogWaylandEdge};
    use libos_common::trace::klog2::{KlogAlignedBuffer, KlogRawEventInput, KlogRing};
    fn chunks(case: u8) -> Vec<Vec<u8>> {
        chunks_for(case, abi::gpu_arm::Mode::CpuClose)
    }
    fn chunks_for(case: u8, mode: abi::gpu_arm::Mode) -> Vec<Vec<u8>> {
        // Keep this fixture's complete ordered window, including the new
        // 2864-byte retained audit, in its one data chunk. Production uses 64KiB.
        let mut backing = KlogAlignedBuffer::<8192>::zeroed();
        let mut frozen = [0; 8192 * 4];
        let mut ring = KlogRing::init_v2_with_frozen_chunks(
            backing.as_mut_slice(),
            &mut frozen,
            8192,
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
                    command_hash: initial_export_shell_command_hash(mode.shell_command()),
                    command_len: mode.shell_command().len() as u32,
                    token_count: 2,
                    ..Default::default()
                },
            )
            .unwrap();
        }
        let mut bytes = crate::cmd::klog2::gpu_probe::tests::wire();
        if case == 2 {
            bytes[32] ^= 1;
        }
        if (5..=11).contains(&case) {
            for sample in 1u64..=2 {
                let value = abi::gpu_progress::ProgressV1 {
                    pid: u32::from_le_bytes(bytes[12..16].try_into().unwrap()),
                    trace: u64::from_le_bytes(bytes[16..24].try_into().unwrap()),
                    request_seq: 4,
                    image: [7; 32],
                    stage: abi::gpu_progress::PREPARED,
                    transition: if sample == 1 {
                        abi::gpu_progress::ENTER
                    } else {
                        abi::gpu_progress::RETURNED
                    },
                    ordinal: 0,
                    completed: (sample - 1) as u32,
                    status: 0,
                    monotonic_ms: sample,
                    sample_seq: if case == 6 && sample == 2 { 3 } else { sample },
                    loss: u32::from(case == 7),
                };
                let payload = value.encode();
                unsafe {
                    ring.emit_raw(KlogRawEventInput {
                        event_id: KlogEventId::GpuPrepareProgressObserved as u32,
                        meta: 0,
                        actor_id: ActorId::DisplayOS as u32,
                        entity_id: value.pid,
                        correlation_id: value.trace,
                        aux: value.request_seq,
                        payload_ptr: payload.as_ptr(),
                        payload_len: payload.len() as u16,
                    })
                    .unwrap();
                }
            }
        }
        if mode.has_arm() {
            let base = crate::cmd::klog2::gpu_probe::tests::wire();
            let u64_at = |o| u64::from_le_bytes(base[o..o + 8].try_into().unwrap());
            bytes[80..88].copy_from_slice(&(u64_at(80) + 1).to_le_bytes());
            bytes[88..96].copy_from_slice(&7u64.to_le_bytes());
            let progress = abi::gpu_progress::ProgressV1 {
                pid: u32::from_le_bytes(base[12..16].try_into().unwrap()),
                trace: u64_at(16),
                request_seq: 4,
                image: [7; 32],
                stage: abi::gpu_progress::PREPARED,
                transition: abi::gpu_progress::RETURNED,
                ordinal: 0,
                completed: 1,
                status: 0,
                monotonic_ms: 1,
                sample_seq: 1,
                loss: 0,
            };
            let payload = progress.encode();
            unsafe {
                ring.emit_raw(KlogRawEventInput {
                    event_id: KlogEventId::GpuPrepareProgressObserved as u32,
                    meta: 0,
                    actor_id: ActorId::DisplayOS as u32,
                    entity_id: progress.pid,
                    correlation_id: progress.trace,
                    aux: 4,
                    payload_ptr: payload.as_ptr(),
                    payload_len: payload.len() as u16,
                })
                .unwrap();
            }
            let armed = abi::gpu_arm::Observation {
                pid: progress.pid,
                spawn_trace: progress.trace,
                spawn_seq: 4,
                image: [7; 32],
                arm_trace: u64_at(80),
                arm_seq: 6,
                nonce: u64_at(296),
                backend_incarnation: 1,
                projection_generation: u64_at(152),
                guard_iova: 0x1000,
                endpoint: 24,
            };
            if case != 12 {
                let mut value = armed;
                if case == 13 {
                    value.nonce += 1;
                }
                let payload = value.encode();
                for _ in 0..if case == 14 { 2 } else { 1 } {
                    unsafe {
                        ring.emit_raw(KlogRawEventInput {
                            event_id: KlogEventId::GpuProbeArmedObserved as u32,
                            meta: 0,
                            actor_id: ActorId::DisplayOS as u32,
                            entity_id: value.pid,
                            correlation_id: value.spawn_trace,
                            aux: value.spawn_seq,
                            payload_ptr: payload.as_ptr(),
                            payload_len: payload.len() as u16,
                        })
                        .unwrap();
                    }
                }
            }
            if mode.has_mapped_command() && case != 15 {
                let mut v = libos_common::virtio::gpu_probe::completion::CompletionV1 {
                    pid: armed.pid,
                    trace: armed.spawn_trace,
                    seq: armed.spawn_seq,
                    image: armed.image,
                    nonce: armed.nonce,
                    projection: armed.projection_generation,
                    mapping_generation: u64_at(192),
                    fence: armed.spawn_seq,
                    used_index: 1,
                    used_id: 0,
                    used_len: 408,
                    response_digest: [9; 32],
                };
                match case {
                    17 => v.nonce += 1,
                    18 => v.mapping_generation += 1,
                    19 => v.fence += 1,
                    20 => v.image[0] ^= 1,
                    _ => {}
                }
                let payload = v.encode();
                for _ in 0..if case == 16 { 2 } else { 1 } {
                    unsafe {
                        ring.emit_raw(KlogRawEventInput {
                            event_id: KlogEventId::GpuMappedCommandCompleted as u32,
                            meta: 0,
                            actor_id: ActorId::DisplayOS as u32,
                            entity_id: v.pid,
                            correlation_id: v.trace,
                            aux: v.seq,
                            payload_ptr: payload.as_ptr(),
                            payload_len: payload.len() as u16,
                        })
                        .unwrap();
                    }
                }
            }
        }
        if mode.has_scanout() && case != 21 {
            let n = |o| u64::from_le_bytes(bytes[o..o + 8].try_into().unwrap());
            let mut v = libos_common::virtio::gpu_probe::scanout::ScanoutV3 {
                mode,
                frame_count: libos_common::virtio::gpu_probe::scanout::frame_count(mode),
                first_present_ms: 1,
                last_present_ms: 1200,
                frames: [5; 32],
                pid: u32::from_le_bytes(bytes[12..16].try_into().unwrap()),
                trace: n(16),
                seq: 4,
                nonce: n(296),
                projection: n(152),
                mapping: n(192),
                used: libos_common::virtio::gpu_probe::scanout::command_count(mode),
                cursor_used: 3,
                cursor_digest: [4; 32],
                first_frame: [1; 32],
                second_frame: [2; 32],
                responses: [3; 32],
            };
            if case == 22 {
                v.mapping += 1;
            }
            let payload = v.encode();
            for _ in 0..if case == 23 { 2 } else { 1 } {
                unsafe {
                    ring.emit_raw(KlogRawEventInput {
                        event_id: KlogEventId::GpuScanoutCompleted as u32,
                        meta: 0,
                        actor_id: ActorId::DisplayOS as u32,
                        entity_id: v.pid,
                        correlation_id: v.trace,
                        aux: v.seq,
                        payload_ptr: payload.as_ptr(),
                        payload_len: payload.len() as u16,
                    })
                    .unwrap();
                }
            }
        }
        if mode == abi::gpu_arm::Mode::NegativeFaultClose {
            use libos_common::virtio::gpu_probe::observation::{
                FaultObserved, GpuObservationV3, IsolationClosed,
            };
            let n = |o| u64::from_le_bytes(bytes[o..o + 8].try_into().unwrap());
            let arm = abi::gpu_arm::Observation {
                pid: u32::from_le_bytes(bytes[12..16].try_into().unwrap()),
                spawn_trace: n(16),
                spawn_seq: 4,
                image: [7; 32],
                arm_trace: n(80) - 1,
                arm_seq: 6,
                nonce: n(296),
                backend_incarnation: 1,
                projection_generation: n(152),
                guard_iova: 0x1000,
                endpoint: 24,
            };
            let mut actual = abi::iommu_probe::Observation {
                version: abi::iommu_probe::VERSION,
                size: 176,
                flags: 7,
                phase: abi::iommu_probe::ARMED,
                window_state: abi::iommu_probe::WINDOW_PREFIX_COMPLETE,
                nonce: arm.nonce,
                backend_incarnation: 1,
                projection_generation: arm.projection_generation,
                guard_iova: arm.guard_iova,
                endpoint: 24,
                target_pid: arm.pid,
                expected_terminal_ordinal: 2,
                first_ordinal: 1,
                expected_count: 2,
                prefix_count: 2,
                last_record_present: 1,
                actual_ordinal: 2,
                actual_head: 8,
                fault_reason: 2,
                fault_flags: 1 << 8,
                address_valid: 1,
                actual_address: arm.guard_iova,
                ..abi::iommu_probe::Observation::default()
            };
            actual.raw_fault[0] = 2;
            actual.raw_fault[4..8].copy_from_slice(&actual.fault_flags.to_le_bytes());
            actual.raw_fault[8..12].copy_from_slice(&24u32.to_le_bytes());
            actual.raw_fault[16..24].copy_from_slice(&arm.guard_iova.to_le_bytes());
            actual.fault_digest = Sha256::digest(actual.raw_fault).into();
            let mut audit = abi::iommu_probe::FaultAuditV2 {
                version: abi::iommu_probe::VERSION,
                size: 2432,
                flags: 7,
                nonce: arm.nonce,
                backend: arm.backend_incarnation,
                endpoint: arm.endpoint,
                target_pid: arm.pid,
                window_state: abi::iommu_probe::WINDOW_PREFIX_COMPLETE,
                observed_present: 1,
                observed_ordinal: 2,
                first_ordinal: 1,
                expected_count: 2,
                prefix_count: 2,
                count: 2,
                last_used: 2,
                capacity: 32,
                ..abi::iommu_probe::FaultAuditV2::default()
            };
            for (index, record) in audit.records.iter_mut().take(2).enumerate() {
                *record = abi::iommu_probe::FaultAuditRecordV1 {
                    backend: arm.backend_incarnation,
                    ordinal: index as u16 + 1,
                    head: index as u16 + 7,
                    raw: actual.raw_fault,
                    digest: actual.fault_digest,
                    ..abi::iommu_probe::FaultAuditRecordV1::default()
                };
            }
            let mut sealed_audit = audit;
            sealed_audit.window_state = abi::iommu_probe::WINDOW_CLOSED_SEALED;
            let f = FaultObserved {
                armed: arm,
                control_trace: arm.arm_trace + 1,
                control_seq: 7,
                actual,
                audit,
            };
            bytes[80..88].copy_from_slice(&(arm.arm_trace + 2).to_le_bytes());
            bytes[88..96].copy_from_slice(&8u64.to_le_bytes());
            let mut i = IsolationClosed {
                fault: f.details(),
                sealed_audit,
                control_trace: arm.arm_trace + 2,
                control_seq: 8,
                before: [9; 32],
                after: [9; 32],
            };
            if case == 26 {
                i.after[0] ^= 1;
            }
            if (28..=31).contains(&case) {
                let mut original = arm;
                match case {
                    29 => original.pid += 1,
                    30 => original.image[0] ^= 1,
                    31 => original.nonce += 1,
                    _ => {}
                }
                let v = libos_common::virtio::gpu_probe::observation::FaultFailure {
                    armed: original,
                    control_trace: arm.arm_trace + 1,
                    control_seq: 7,
                    point: 3,
                    status: -5,
                    polls: 0,
                    observe_called: false,
                    observe_status: 0,
                    actual: abi::iommu_probe::Observation::default(),
                    deadline: 2000,
                    before_clock: 1000,
                    after_clock: None,
                    audit_called: false,
                    audit_status: 0,
                    audit: None,
                };
                let (payload, len) = GpuObservationV3::Failure(v).encode();
                unsafe {
                    ring.emit_raw(KlogRawEventInput {
                        event_id: KlogEventId::GpuFaultDiagnosticFailure as u32,
                        meta: 0,
                        actor_id: ActorId::DisplayOS as u32,
                        entity_id: original.pid,
                        correlation_id: original.spawn_trace,
                        aux: original.spawn_seq,
                        payload_ptr: payload.as_ptr(),
                        payload_len: len as u16,
                    })
                    .unwrap();
                }
            }
            for v in [
                GpuObservationV3::FaultObserved(f),
                GpuObservationV3::IsolationClosed(i),
            ]
            .into_iter()
            .filter(|_| !(28..=31).contains(&case))
            {
                // Failure is terminal; it cannot have successful report tails.
                if case == 24 && matches!(v, GpuObservationV3::FaultObserved(_))
                    || case == 25 && matches!(v, GpuObservationV3::IsolationClosed(_))
                {
                    continue;
                }
                let (id, count) = match v {
                    GpuObservationV3::FaultObserved(_) => (
                        KlogEventId::GpuFaultObserved,
                        if case == 27 { 2 } else { 1 },
                    ),
                    _ => (KlogEventId::GpuIsolationClosed, 1),
                };
                let (payload, len) = v.encode();
                for _ in 0..count {
                    unsafe {
                        ring.emit_raw(KlogRawEventInput {
                            event_id: id as u32,
                            meta: 0,
                            actor_id: ActorId::DisplayOS as u32,
                            entity_id: arm.pid,
                            correlation_id: arm.spawn_trace,
                            aux: arm.spawn_seq,
                            payload_ptr: payload.as_ptr(),
                            payload_len: len as u16,
                        })
                        .unwrap();
                    }
                }
            }
        }
        let count = if case == 9 {
            0
        } else if case == 3 {
            2
        } else {
            1
        };
        for _ in 0..count {
            unsafe {
                ring.emit_raw(KlogRawEventInput {
                    event_id: KlogEventId::GpuProbeCpuClosedObserved as u32,
                    meta: 0,
                    actor_id: ActorId::DisplayOS as u32,
                    entity_id: u32::from_le_bytes(bytes[12..16].try_into().unwrap()),
                    correlation_id: u64::from_le_bytes(bytes[16..24].try_into().unwrap()),
                    aux: 4,
                    payload_ptr: bytes.as_ptr(),
                    payload_len: 320,
                })
                .unwrap();
            }
        }
        if case != 8 {
            let mut value = abi::gpu_progress::ProgressV1 {
                pid: u32::from_le_bytes(bytes[12..16].try_into().unwrap()),
                trace: u64::from_le_bytes(bytes[16..24].try_into().unwrap()),
                request_seq: 4,
                image: [7; 32],
                stage: abi::gpu_progress::PARENT_RETIRED,
                transition: abi::gpu_progress::RETURNED,
                ordinal: 9,
                completed: 10,
                status: 0,
                monotonic_ms: 3,
                sample_seq: if mode.has_arm() {
                    2
                } else if case >= 5 {
                    3
                } else {
                    1
                },
                loss: u32::from(case == 7),
            };
            if case == 11 {
                value.pid += 1;
            }
            let payload = value.encode();
            for _ in 0..if case == 10 { 2 } else { 1 } {
                unsafe {
                    ring.emit_raw(KlogRawEventInput {
                        event_id: KlogEventId::GpuPrepareProgressObserved as u32,
                        meta: 0,
                        actor_id: ActorId::DisplayOS as u32,
                        entity_id: value.pid,
                        correlation_id: value.trace,
                        aux: value.request_seq,
                        payload_ptr: payload.as_ptr(),
                        payload_len: payload.len() as u16,
                    })
                    .unwrap();
                }
            }
        }
        if case == 4 {
            ring.emit_pod(
                KlogEventId::GpuProbeCycleInvalidated as u32,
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
        vec![first, second]
    }
    fn ack(w: &mut GpuWindow, seq: u64, cursor: u64) -> Result<bool> {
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
    fn window() -> GpuWindow {
        let mut w = GpuWindow::new(Digest256([7; 32]), abi::gpu_arm::Mode::CpuClose).unwrap();
        w.set_stream(TraceId128([7; 16]));
        w
    }
    #[test]
    fn arm_window_requires_actual_armed_same_nonce_and_complete_retirement() {
        for case in [0, 12, 13, 14] {
            let data = chunks_for(case, abi::gpu_arm::Mode::ArmClose);
            let mut w = GpuWindow::new(Digest256([7; 32]), abi::gpu_arm::Mode::ArmClose).unwrap();
            w.set_stream(TraceId128([7; 16]));
            w.observe_chunk(&data[0], 0).unwrap();
            ack(&mut w, 0, 96).unwrap();
            w.command_to_send();
            let result = w.observe_chunk(&data[1], 1);
            if case == 0 {
                result.unwrap();
                assert!(ack(&mut w, 1, 192).unwrap());
                assert!(w.armed.is_some());
            } else {
                assert!(result.is_err(), "missing/wrong/duplicate ARM {case}");
                assert!(w.invalid);
            }
        }
        let data = chunks_for(0, abi::gpu_arm::Mode::ArmClose);
        let mut cpu = window();
        cpu.observe_chunk(&data[0], 0).unwrap();
        ack(&mut cpu, 0, 96).unwrap();
        cpu.command_to_send();
        assert!(cpu.observe_chunk(&data[1], 1).is_err());
    }

    #[test]
    fn mapped_window_requires_actual_dma_same_arm_mapping_and_complete_retirement() {
        for case in [0, 12, 15, 16, 17, 18, 19, 20] {
            let data = chunks_for(case, abi::gpu_arm::Mode::MappedDmaClose);
            let mut w =
                GpuWindow::new(Digest256([7; 32]), abi::gpu_arm::Mode::MappedDmaClose).unwrap();
            w.set_stream(TraceId128([7; 16]));
            w.observe_chunk(&data[0], 0).unwrap();
            ack(&mut w, 0, 96).unwrap();
            w.command_to_send();
            let result = w.observe_chunk(&data[1], 1);
            if case == 0 {
                result.unwrap();
                assert!(ack(&mut w, 1, 192).unwrap());
                assert!(w.dma.is_some());
                assert_eq!(w.diagnostic()["mapped_command_dma_observed"], true);
            } else {
                assert!(result.is_err(), "mapped window case {case}");
                assert!(w.invalid);
            }
        }
    }
    #[test]
    fn failure_window_refuses_foreign_job_image_nonce_before_assigning_cause() {
        for case in 28..=31 {
            let data = chunks_for(case, abi::gpu_arm::Mode::NegativeFaultClose);
            let mut w =
                GpuWindow::new(Digest256([7; 32]), abi::gpu_arm::Mode::NegativeFaultClose).unwrap();
            w.set_stream(TraceId128([7; 16]));
            w.observe_chunk(&data[0], 0).unwrap();
            ack(&mut w, 0, 96).unwrap();
            w.command_to_send();
            assert!(w.observe_chunk(&data[1], 1).is_err());
            assert!(w.invalid);
            assert_eq!(
                w.first_failure.is_some(),
                case == 28,
                "foreignfailuremustnotbecomeourcause{case}"
            );
        }
    }
    #[test]
    fn negative_window_requires_direct_parent_fault_guard_and_same_close() {
        for case in [0, 24, 25, 26, 27] {
            let data = chunks_for(case, abi::gpu_arm::Mode::NegativeFaultClose);
            let mut w =
                GpuWindow::new(Digest256([7; 32]), abi::gpu_arm::Mode::NegativeFaultClose).unwrap();
            w.set_stream(TraceId128([7; 16]));
            w.observe_chunk(&data[0], 0).unwrap();
            ack(&mut w, 0, 96).unwrap();
            w.command_to_send();
            let result = w.observe_chunk(&data[1], 1);
            if case == 0 {
                result.unwrap();
                assert!(w.fault.is_some());
                assert!(w.isolation.is_some());
                assert!(ack(&mut w, 1, 192).unwrap());
            } else {
                assert!(result.is_err(), "negative case {case}");
                assert!(w.invalid);
            }
        }
    }
    #[test]
    fn scanout_window_requires_actual_sequence_before_same_close_and_retirement() {
        for (mode, case) in [
            abi::gpu_arm::Mode::ScanoutClose,
            abi::gpu_arm::Mode::FrameCycleClose,
        ]
        .into_iter()
        .flat_map(|mode| {
            [0, 15, 21, 22, 23]
                .into_iter()
                .map(move |case| (mode, case))
        }) {
            let data = chunks_for(case, mode);
            let mut w = GpuWindow::new(Digest256([7; 32]), mode).unwrap();
            w.set_stream(TraceId128([7; 16]));
            w.observe_chunk(&data[0], 0).unwrap();
            ack(&mut w, 0, 96).unwrap();
            w.command_to_send();
            let result = w.observe_chunk(&data[1], 1);
            if case == 0 {
                result.unwrap();
                assert!(w.scanout.is_some());
                assert!(ack(&mut w, 1, 192).unwrap());
            } else {
                assert!(result.is_err(), "scanout case {case}");
                assert!(w.invalid);
            }
        }
    }

    #[test]
    fn gpu_parent_observation_is_request_bound_bounded_and_cannot_complete_cpu_close() {
        let mut w = window();
        w.parsed = true;
        let p = abi::gpu_progress::ProgressV1 {
            pid: 0x1007,
            trace: (1 << 63) | 7,
            request_seq: 7,
            image: [7; 32],
            stage: 13,
            transition: 2,
            ordinal: 0,
            completed: 1,
            status: 0,
            monotonic_ms: 80,
            sample_seq: 1,
            loss: 0,
        };
        let v = abi::gpu_parent_state::ObservationV1 {
            target_pid: p.pid,
            lookup: abi::gpu_parent_state::FOUND,
            state: 2,
            current_core: -1,
            trace: p.trace,
            request_seq: p.request_seq,
            observed_tick: 80,
            last_run_tick: 70,
            total_ticks: 30,
            image: p.image,
        };
        assert!(w.accept_parent_state(v).is_err());
        w.progress.push(p);
        for mutation in 0..4 {
            let mut bad = v;
            match mutation {
                0 => bad.image[0] ^= 1,
                1 => bad.trace += 1,
                2 => bad.request_seq += 1,
                _ => bad.target_pid += 1,
            }
            assert!(w.accept_parent_state(bad).is_err());
        }
        for _ in 0..3 {
            w.accept_parent_state(v).unwrap();
        }
        assert!(w.accept_parent_state(v).is_err());
        assert!(w.observed.is_none());
        assert_eq!(w.diagnostic()["cpu_close_observed"], false);
    }
    #[test]
    fn gpu_progress_window_preserves_typed_stages_and_rejects_loss_or_gap() {
        for case in 5..=7 {
            let data = chunks(case);
            let mut w = window();
            w.observe_chunk(&data[0], 0).unwrap();
            ack(&mut w, 0, 96).unwrap();
            w.command_to_send();
            let result = w.observe_chunk(&data[1], 1);
            if case == 5 || case == 7 {
                result.unwrap();
                assert_eq!(w.progress.len(), 3);
                assert_eq!(w.diagnostic()["progress_history_complete"], case == 5);
                assert!(ack(&mut w, 1, 192).unwrap());
                assert_eq!(
                    w.diagnostic()["last_prepare_progress"]["stage"],
                    abi::gpu_progress::PARENT_RETIRED
                );
            } else {
                assert!(result.is_err());
                assert!(w.invalid);
            }
        }
    }
    #[test]
    fn gpu_probe_window_requires_durable_ready_ack_before_once_dispatch_and_closure_ack() {
        let data = chunks(0);
        let mut w = window();
        w.observe_chunk(&data[0], 0).unwrap();
        assert!(w.command_to_send().is_none());
        assert!(!ack(&mut w, 0, 96).unwrap());
        assert!(w.command_to_send().is_some());
        assert!(w.command_to_send().is_none());
        w.observe_chunk(&data[1], 1).unwrap();
        assert!(ack(&mut w, 1, 192).unwrap());
        let r = w.report(
            &ArtifactStreamDescriptorV1::default(),
            serde_json::Value::Null,
        );
        assert_eq!(r["acceptance_eligible"], false);
        assert_eq!(r["gpu_rendering_proven"], false);
        assert_eq!(r["parent_ram_retirement_proven"], false);
    }
    #[test]
    fn gpu_parent_retirement_needs_both_cpu_and_known_terminal_before_ack_close() {
        for case in [8, 9] {
            let data = chunks(case);
            let mut w = window();
            w.observe_chunk(&data[0], 0).unwrap();
            ack(&mut w, 0, 96).unwrap();
            w.command_to_send();
            w.observe_chunk(&data[1], 1).unwrap();
            assert!(!ack(&mut w, 1, 192).unwrap(), "incomplete frontier {case}");
        }
        for case in [10, 11] {
            let data = chunks(case);
            let mut w = window();
            w.observe_chunk(&data[0], 0).unwrap();
            ack(&mut w, 0, 96).unwrap();
            w.command_to_send();
            assert!(
                w.observe_chunk(&data[1], 1).is_err(),
                "invalid retirement {case}"
            );
            assert!(w.invalid);
        }
    }
    #[test]
    fn gpu_probe_window_wrong_image_duplicate_loss_and_missing_command_are_sticky() {
        for case in 1..=4 {
            let data = chunks(case);
            let mut w = window();
            w.observe_chunk(&data[0], 0).unwrap();
            ack(&mut w, 0, 96).unwrap();
            w.command_to_send();
            assert!(w.observe_chunk(&data[1], 1).is_err(), "case {case}");
            assert!(w.invalid);
            assert!(w.command_to_send().is_none());
            assert!(ack(&mut w, 1, 192).is_err());
        }
        let data = chunks(0);
        let mut w = window();
        w.observe_chunk(&data[0], 0).unwrap();
        ack(&mut w, 0, 96).unwrap();
        assert!(w.observe_chunk(&data[1], 1).is_err());
    }
    #[test]
    fn gpu_probe_window_rejects_cursor_replay_and_sequence_gap() {
        let data = chunks(0);
        let mut w = window();
        assert!(w.observe_chunk(&data[0], 1).is_err());
        let mut w = window();
        w.observe_chunk(&data[0], 0).unwrap();
        assert!(ack(&mut w, 0, 0).is_err());
        assert!(w.command_to_send().is_none());
    }
}
