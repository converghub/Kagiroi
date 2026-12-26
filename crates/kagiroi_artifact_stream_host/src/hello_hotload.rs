//! Fixed hello apply/restore observations inside the complete presentable-surface window.
//! This reader reports diagnostic data. Only the live execution owner can
//! perform the separate fresh closeout after runtime/domain cleanup.
use crate::initial_export_stream::{
    InitialExportOperationWindow, InitialExportPresentableSurfaceWindowV1,
    initial_export_shell_command_hash,
};
use abi::klog2::{
    ActorId, ArtifactAckV1, ArtifactStreamControlPageV1, ArtifactStreamDescriptorV1, KlogEventId,
    KlogHelloWorldProcessObservedV1,
};
use abi::proof::TraceId128;
use anyhow::{Context, Result, ensure};
use libos_common::hello_hotload as wire;
use libos_common::trace::klog2::{KlogPod, decode_hello_world_observation_v1};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

pub struct Inputs {
    pub request: wire::Request,
    pub capsule: Vec<u8>,
    pub manifest: Vec<u8>,
    pub mailbox_virtual_address: u64,
}
impl Inputs {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            wire::Request::decode(&self.request.encode()) == Some(self.request),
            "HELLO_HOTLOAD_REQUEST_INVALID"
        );
        ensure!(
            self.mailbox_virtual_address == wire::MAILBOX_UVA,
            "HELLO_HOTLOAD_EXPECTED_MAILBOX_INVALID"
        );
        ensure!(
            self.capsule.len() as u64 == self.request.capsule_len
                && self.manifest.len() as u64 == self.request.manifest_len,
            "HELLO_HOTLOAD_INPUT_LENGTH_MISMATCH"
        );
        ensure!(
            Sha256::digest(&self.capsule).as_slice() == self.request.capsule
                && Sha256::digest(&self.manifest).as_slice() == self.request.manifest,
            "HELLO_HOTLOAD_INPUT_DIGEST_MISMATCH"
        );
        let parsed = abi::dev_hotload::parse_dev_hotload_capsule(
            &self.capsule,
            abi::dev_hotload::DEV_HOTLOAD_ARCH_AARCH64,
            abi::dev_hotload::DEV_HOTLOAD_SERVICE_HELLO_WORLD,
            Some(&self.request.candidate_image),
        )
        .map_err(|error| anyhow::anyhow!("HELLO_HOTLOAD_CAPSULE_INVALID: {error:?}"))?;
        ensure!(
            parsed.header.entry_count == 1
                && parsed.entry.offset == 128
                && parsed.entry.offset + parsed.entry.bytes == self.capsule.len() as u64
                && Sha256::digest(parsed.elf).as_slice() == self.request.candidate_image,
            "HELLO_HOTLOAD_CAPSULE_BODY_INVALID"
        );
        let manifest: Value = serde_json::from_slice(&self.manifest)?;
        ensure!(
            manifest["schema"] == "kagiroi.dev-hotload.manifest.v1"
                && manifest["version"] == 1
                && manifest["service"] == "hello_world"
                && manifest["arch"] == "aarch64-unknown-none"
                && manifest["dev_only"] == true
                && manifest["release_proof"] == false,
            "HELLO_HOTLOAD_MANIFEST_POSTURE_INVALID"
        );
        ensure!(
            manifest["capsule"]["sha256"] == hex::encode(self.request.capsule)
                && manifest["capsule"]["bytes"] == self.request.capsule_len,
            "HELLO_HOTLOAD_MANIFEST_CAPSULE_MISMATCH"
        );
        let entries = manifest["entries"]
            .as_array()
            .context("HELLO_HOTLOAD_MANIFEST_ENTRIES_MISSING")?;
        ensure!(
            entries.len() == 1
                && entries[0]["service"] == "hello_world"
                && entries[0]["format"] == "elf"
                && entries[0]["sha256"] == hex::encode(self.request.candidate_image)
                && entries[0]["bytes"] == parsed.entry.bytes
                && entries[0]["offset"] == parsed.entry.offset,
            "HELLO_HOTLOAD_MANIFEST_IMAGE_MISMATCH"
        );
        Ok(())
    }
}
pub struct MailboxInput<'a> {
    pub inputs: &'a Inputs,
    pub ready: &'a wire::MailboxReady,
}
fn pod<T: Copy>(bytes: &[u8]) -> Result<T> {
    ensure!(
        cfg!(target_endian = "little") && bytes.len() == std::mem::size_of::<T>(),
        "HELLO_HOTLOAD_WIRE_SIZE_OR_ENDIAN_INVALID"
    );
    Ok(unsafe { std::ptr::read_unaligned(bytes.as_ptr().cast::<T>()) })
}
fn encoded<T: KlogPod>(value: &T) -> Vec<u8> {
    let mut bytes = vec![0; T::BYTE_LEN];
    value.encode_le(&mut bytes);
    bytes
}

#[derive(Clone, Copy)]
struct WaitFailureIdentity {
    trace: u64,
    pid: u32,
    req_seq: u64,
    chunk: u64,
    event_seq: u64,
}

fn wait_error_class_name(code: u32) -> Option<&'static str> {
    match code {
        1 => Some("InvalidArgument"),
        2 => Some("PermissionDenied"),
        3 => Some("NotFound"),
        4 => Some("WouldBlock"),
        5 => Some("IOError"),
        _ => None,
    }
}

pub struct Window {
    inputs: Inputs,
    presentable_surface: InitialExportPresentableSurfaceWindowV1,
    command: Vec<u8>,
    shell_ready: bool,
    command_sent: bool,
    command_parsed: bool,
    ready: Option<wire::MailboxReady>,
    input_attempted: bool,
    copied: bool,
    executions: BTreeMap<u64, KlogHelloWorldProcessObservedV1>,
    phases: Vec<wire::PhaseObserved>,
    receipt: Option<wire::DiagnosticsReceipt>,
    phase_chunks: Vec<u64>,
    receipt_chunk: Option<u64>,
    stage_since: Instant,
    stage_timeout: Duration,
    presentable_surface_started: bool,
    execution_failures: Vec<Value>,
    pending_wait_failure: Option<WaitFailureIdentity>,
    wait_failure_diagnostics: Vec<Value>,
}
impl Window {
    pub fn new(inputs: Inputs) -> Result<Self> {
        inputs.validate()?;
        let command = format!(
            "route 0\nspawn hotload-hello {}\n",
            hex::encode(inputs.request.digest())
        )
        .into_bytes();
        Ok(Self {
            inputs,
            presentable_surface: InitialExportPresentableSurfaceWindowV1::default(),
            command,
            shell_ready: false,
            command_sent: false,
            command_parsed: false,
            ready: None,
            input_attempted: false,
            copied: false,
            executions: BTreeMap::new(),
            phases: Vec::new(),
            receipt: None,
            phase_chunks: Vec::new(),
            receipt_chunk: None,
            stage_since: Instant::now(),
            stage_timeout: Duration::from_secs(120),
            presentable_surface_started: false,
            execution_failures: Vec::new(),
            pending_wait_failure: None,
            wait_failure_diagnostics: Vec::new(),
        })
    }
    fn advance(&mut self, seconds: u64) {
        self.stage_since = Instant::now();
        self.stage_timeout = Duration::from_secs(seconds);
    }
    fn hello_hotload_report(&self) -> Value {
        json!({"schema":"kagiroi.hello_hotload.guest_window_observation.v1","role":"diagnostic_guest_data","acceptance_eligible":false,"release_proof":false,"direct_merge":false,
            "request_wire_hex":hex::encode(self.inputs.request.encode()),"request_digest":hex::encode(self.inputs.request.digest()),
            "mailbox_virtual_address":self.inputs.mailbox_virtual_address,"mailbox_ready_wire_hex":self.ready.as_ref().map(|ready|hex::encode(encoded(ready))),
            "command_sent":self.command_sent,"command_parsed":self.command_parsed,"input_write_attempted":self.input_attempted,"copied":self.copied,
            "phase_wire_hex":self.phases.iter().map(|phase|hex::encode(encoded(phase))).collect::<Vec<_>>(),"phase_chunks":self.phase_chunks,
            "diagnostics_receipt_wire_hex":self.receipt.as_ref().map(|receipt|hex::encode(encoded(receipt))),"diagnostics_receipt_chunk":self.receipt_chunk,
            "execution_failures":self.execution_failures,"wait_failure_diagnostics":self.wait_failure_diagnostics,
            "pending_wait_failure_identity":self.pending_wait_failure.map(|v|json!({"trace_id":v.trace,"pid":v.pid,"req_seq":v.req_seq,"chunk":v.chunk,"event_seq":v.event_seq})),
            "transport_actor":"DisplayOS","semantic_producer":"DiagnosticsOS","hello_trip_observed":self.receipt.is_some()})
    }
    fn observe_wait_failure_diagnostic(
        &mut self,
        event: &kagiroi_proof::runtime_chunk::RuntimeEvent,
        chunk: u64,
    ) -> Result<()> {
        let trace = u64::from_le_bytes(event.payload[..8].try_into()?);
        let effect = u32::from_le_bytes(event.payload[8..12].try_into()?);
        let status = u32::from_le_bytes(event.payload[12..16].try_into()?);
        let pid = u32::from_le_bytes(event.payload[16..20].try_into()?);
        let flags = u32::from_le_bytes(event.payload[20..24].try_into()?);
        ensure!(
            event.header_version == abi::klog2::KLOG2_EVENT_HEADER_VERSION_V2
                && event.payload_version == 1
                && event.correlation_id_lo == trace
                && event.correlation_id_hi == 0
                && event.entity_id == pid
                && event.aux == u64::from(effect)
                && abi::spawn::spawn_trace_requires_stdout_sink_binding(trace)
                && abi::proc::is_dynamic_pid_v1(pid)
                && self.execution_failures.iter().any(|failure| {
                    failure["trace_id"] == trace && failure["pid"] == pid && failure["reason"] == 6
                }),
            "HELLO_HOTLOAD_WAIT_DIAGNOSTIC_BINDING_INVALID"
        );
        if effect == 0x484c_0005 {
            let req_seq = u64::from(status) | (u64::from(flags) << 32);
            ensure!(
                req_seq != 0
                    && self.pending_wait_failure.is_none()
                    && self.wait_failure_diagnostics.len() < 8
                    && !self
                        .wait_failure_diagnostics
                        .iter()
                        .any(|value| { value["trace_id"] == trace && value["pid"] == pid }),
                "HELLO_HOTLOAD_WAIT_DIAGNOSTIC_IDENTITY_INVALID"
            );
            self.pending_wait_failure = Some(WaitFailureIdentity {
                trace,
                pid,
                req_seq,
                chunk,
                event_seq: event.timestamp_delta,
            });
            return Ok(());
        }
        let identity = self
            .pending_wait_failure
            .context("HELLO_HOTLOAD_WAIT_DIAGNOSTIC_IDENTITY_MISSING")?;
        ensure!(
            effect == 0x484c_0006
                && identity.trace == trace
                && identity.pid == pid
                && identity.event_seq < event.timestamp_delta,
            "HELLO_HOTLOAD_WAIT_DIAGNOSTIC_RESULT_BINDING_INVALID"
        );
        // These are explicit libOS classes after errno_translate, not errno.
        let wait_error = wait_error_class_name(status & 0xff)
            .context("HELLO_HOTLOAD_WAIT_DIAGNOSTIC_ERROR_CLASS_INVALID")?;
        let outcome = (status >> 8) & 0xff;
        let observed_error = (status >> 16) & 0xff;
        ensure!(
            status >> 24 == 0
                && match outcome {
                    0 => observed_error == 0 && flags == 0,
                    1 => observed_error == 0,
                    2 => wait_error_class_name(observed_error).is_some() && flags == 0,
                    _ => false,
                },
            "HELLO_HOTLOAD_WAIT_DIAGNOSTIC_OUTCOME_INVALID"
        );
        self.wait_failure_diagnostics.push(json!({
            "trace_id":trace,"pid":pid,"req_seq":identity.req_seq,
            "error_domain":"libos_common::Error","raw_errno_available":false,"wait_error_class":wait_error,
            "observe_exit_status":{"outcome":match outcome { 0 => "pending", 1 => "published_terminal", _ => "error" },
                "exit_status":(outcome == 1).then_some(flags as i32),
                "error_class":if outcome == 2 { wait_error_class_name(observed_error) } else { None }},
            "identity_chunk":identity.chunk,"identity_event_seq":identity.event_seq,
            "result_chunk":chunk,"result_event_seq":event.timestamp_delta,
            "role":"diagnostic_only","acceptance_eligible":false,"release_proof":false,"direct_merge":false
        }));
        self.pending_wait_failure = None;
        Ok(())
    }
}
impl InitialExportOperationWindow for Window {
    fn name(&self) -> &'static str {
        "hello_hotload"
    }
    fn set_stream(&mut self, stream: TraceId128) {
        self.presentable_surface.set_stream(stream);
    }
    fn check_deadline(&self) -> Result<()> {
        ensure!(
            self.stage_since.elapsed() < self.stage_timeout,
            "HELLO_HOTLOAD_CURRENT_STAGE_DEADLINE_EXCEEDED"
        );
        Ok(())
    }
    fn observe_chunk(&mut self, bytes: &[u8], seq: u64) -> Result<()> {
        self.check_deadline()?;
        self.presentable_surface.observe_chunk(bytes, seq)?;
        for event in kagiroi_proof::runtime_chunk::parse_single_runtime_chunk_events(bytes)
            .map_err(anyhow::Error::msg)?
        {
            ensure!(
                event.producer_id == ActorId::DisplayOS as u32
                    && event.actor_id == ActorId::DisplayOS as u32,
                "HELLO_HOTLOAD_TRANSPORT_ACTOR_MISMATCH"
            );
            ensure!(
                event.event_class == abi::klog2::event_class_of(event.event_id) as u8,
                "HELLO_HOTLOAD_EVENT_CLASS_MISMATCH"
            );
            if (KlogEventId::HelloHotloadMailboxReady as u32
                ..=KlogEventId::HelloHotloadDiagnosticsReceipt as u32)
                .contains(&event.event_id)
            {
                let request = self.inputs.request.digest();
                ensure!(
                    event.header_version == abi::klog2::KLOG2_EVENT_HEADER_VERSION_V2
                        && event.payload_version == 1
                        && event.entity_id == libos_common::spawn_policy::DISPLAYOS_PID
                        && event.correlation_id_lo == u64::from_le_bytes(request[..8].try_into()?)
                        && event.correlation_id_hi
                            == u64::from_le_bytes(request[8..16].try_into()?),
                    "HELLO_HOTLOAD_EVENT_OPERATION_BINDING_INVALID"
                );
            }
            match event.event_id {
                id if id == KlogEventId::AppEffectObserved as u32
                    && event.payload.len() == 24
                    && matches!(
                        u32::from_le_bytes(event.payload[8..12].try_into()?),
                        0x484c_0005 | 0x484c_0006
                    ) =>
                {
                    self.observe_wait_failure_diagnostic(&event, seq)?;
                }
                id if id == KlogEventId::AppEffectObserved as u32
                    && event.payload.len() == 24
                    && u32::from_le_bytes(event.payload[8..12].try_into()?) == 0x484c_0004 =>
                {
                    ensure!(
                        self.execution_failures.len() < 8,
                        "HELLO_HOTLOAD_FAILURE_DIAGNOSTIC_LIMIT"
                    );
                    let flags = u32::from_le_bytes(event.payload[20..24].try_into()?);
                    self.execution_failures.push(json!({
                        "trace_id":u64::from_le_bytes(event.payload[..8].try_into()?),
                        "reason":u32::from_le_bytes(event.payload[12..16].try_into()?),
                        "pid":u32::from_le_bytes(event.payload[16..20].try_into()?),
                        "output_bytes":flags & 0xffff, "terminal_observed":flags & (1 << 16) != 0,
                        "chunk":seq, "role":"diagnostic_only"
                    }));
                }
                id if id == KlogEventId::ShellReady as u32 => self.shell_ready = true,
                id if id == KlogEventId::ShellCommandParsed as u32 => {
                    ensure!(
                        event.payload.len() == 24,
                        "HELLO_HOTLOAD_COMMAND_EVENT_SIZE_INVALID"
                    );
                    let text = std::str::from_utf8(&self.command[8..self.command.len() - 1])?;
                    if u64::from_le_bytes(event.payload[8..16].try_into()?)
                        == initial_export_shell_command_hash(text)
                    {
                        ensure!(
                            self.command_sent
                                && !self.command_parsed
                                && u32::from_le_bytes(event.payload[16..20].try_into()?) as usize
                                    == text.len()
                                && u16::from_le_bytes(event.payload[20..22].try_into()?) == 3,
                            "HELLO_HOTLOAD_COMMAND_CAUSALITY_INVALID"
                        );
                        self.command_parsed = true;
                    }
                }
                id if id == KlogEventId::HelloHotloadMailboxReady as u32 => {
                    let ready: wire::MailboxReady = pod(&event.payload)?;
                    ensure!(
                        self.command_parsed
                            && self.ready.is_none()
                            && ready.valid(
                                &self.inputs.request.digest(),
                                libos_common::spawn_policy::DISPLAYOS_PID
                            )
                            && ready.start_va == self.inputs.mailbox_virtual_address,
                        "HELLO_HOTLOAD_MAILBOX_BINDING_INVALID"
                    );
                    self.ready = Some(ready);
                    self.advance(30);
                }
                id if id == KlogEventId::HelloHotloadCapsuleCopied as u32 => {
                    ensure!(
                        self.input_attempted
                            && !self.copied
                            && wire::Request::decode(&event.payload) == Some(self.inputs.request),
                        "HELLO_HOTLOAD_COPY_BINDING_INVALID"
                    );
                    self.copied = true;
                    self.advance(30);
                }
                id if id == KlogEventId::HelloWorldProcessObserved as u32 => {
                    let observed = decode_hello_world_observation_v1(&event.payload)
                        .context("HELLO_HOTLOAD_EXECUTION_RECORD_INVALID")?;
                    ensure!(
                        event.entity_id == observed.pid
                            && event.correlation_id_lo == observed.spawn_trace_id
                            && event.correlation_id_hi == 0
                            && event.aux == observed.spawn_req_seq,
                        "HELLO_HOTLOAD_EXECUTION_HEADER_BINDING_INVALID"
                    );
                    ensure!(
                        self.executions.len() < 16
                            && self
                                .executions
                                .insert(observed.spawn_trace_id, observed)
                                .is_none(),
                        "HELLO_HOTLOAD_EXECUTION_DUPLICATED_OR_EXCESSIVE"
                    );
                }
                id if id == KlogEventId::HelloHotloadPhaseObserved as u32 => {
                    let phase: wire::PhaseObserved = pod(&event.payload)?;
                    ensure!(
                        self.copied
                            && self.phases.len() < 3
                            && phase.phase == self.phases.len() as u32 + 1
                            && phase.valid(&self.inputs.request)
                            && self.executions.get(&phase.execution.spawn_trace_id)
                                == Some(&phase.execution),
                        "HELLO_HOTLOAD_PHASE_OR_ACTUAL_EXECUTION_MISMATCH"
                    );
                    self.phases.push(phase);
                    self.phase_chunks.push(seq);
                    self.advance(30);
                }
                id if id == KlogEventId::HelloHotloadDiagnosticsReceipt as u32 => {
                    let receipt: wire::DiagnosticsReceipt = pod(&event.payload)?;
                    let phases: [wire::PhaseObserved; 3] = self
                        .phases
                        .as_slice()
                        .try_into()
                        .context("HELLO_HOTLOAD_PHASES_INCOMPLETE")?;
                    ensure!(
                        self.receipt.is_none()
                            && receipt.request_digest == self.inputs.request.digest()
                            && receipt.producer_pid
                                == libos_common::spawn_policy::DIAGNOSTICSOS_PID
                            && receipt.status == 0
                            && receipt.consumed_sequence == 1
                            && Some(receipt.phases_digest)
                                == wire::phases_digest(&self.inputs.request, &phases),
                        "HELLO_HOTLOAD_DIAGNOSTICS_RECEIPT_INVALID"
                    );
                    self.receipt = Some(receipt);
                    self.receipt_chunk = Some(seq);
                    self.advance(30);
                }
                id if id == KlogEventId::HelloHotloadInvalidated as u32
                    || id == KlogEventId::HelloWorldProcessInvalidated as u32 =>
                {
                    anyhow::bail!(
                        "HELLO_HOTLOAD_GUEST_INVALIDATED: event={id} payload={}",
                        hex::encode(event.payload)
                    )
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
        self.check_deadline()?;
        let complete = self
            .presentable_surface
            .observe_ack(ack, record_seq, next, published, status)?;
        if complete {
            ensure!(
                self.receipt.is_some() && self.presentable_surface_started,
                "HELLO_HOTLOAD_PRESENTABLE_SURFACE_CLOSED_BEFORE_HELLO_TRIP"
            );
        }
        Ok(complete)
    }
    fn command_to_send(&mut self) -> Option<&[u8]> {
        if self.shell_ready && !self.command_sent {
            self.command_sent = true;
            self.advance(30);
            return Some(&self.command);
        }
        if self.receipt.is_some() && !self.presentable_surface_started {
            self.presentable_surface_started = true;
            self.advance(120);
            return self.presentable_surface.command_to_send();
        }
        None
    }
    fn mailbox_input(&mut self) -> Option<MailboxInput<'_>> {
        if self.input_attempted || self.ready.is_none() {
            return None;
        }
        self.input_attempted = true;
        self.advance(30);
        Some(MailboxInput {
            inputs: &self.inputs,
            ready: self.ready.as_ref()?,
        })
    }
    fn chunk_count(&self) -> usize {
        self.presentable_surface.chunk_count()
    }
    fn diagnostic(&self) -> Value {
        let mut value = self.presentable_surface.diagnostic();
        value["hello_hotload"] = self.hello_hotload_report();
        value
    }
    fn report(&self, descriptor: &ArtifactStreamDescriptorV1, binding: Value) -> Value {
        let mut value = self.presentable_surface.report(descriptor, binding);
        value["hello_hotload"] = self.hello_hotload_report();
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::dev_hotload::*;
    use abi::klog2::{KlogProducerKind, KlogShellCommandEdge, KlogWaylandEdge};
    use abi::proof::Correlation128;
    use libos_common::trace::klog2::{KlogAlignedBuffer, KlogRing};

    fn inputs() -> Inputs {
        let elf = b"\x7fELFfixed-envelope-fixture";
        let image: [u8; 32] = Sha256::digest(elf).into();
        let mut capsule = vec![0; 128 + elf.len()];
        write_dev_hotload_header(
            &DevHotloadHeaderV1 {
                magic: DEV_HOTLOAD_MAGIC,
                version: DEV_HOTLOAD_VERSION_V1,
                header_len: DEV_HOTLOAD_HEADER_LEN,
                flags: DEV_HOTLOAD_FLAG_STRICT,
                arch: DEV_HOTLOAD_ARCH_AARCH64,
                entry_count: 1,
                capsule_len: capsule.len() as u64,
                entries_offset: u64::from(DEV_HOTLOAD_HEADER_LEN),
                entries_len: u64::from(DEV_HOTLOAD_ENTRY_LEN),
                ..Default::default()
            },
            &mut capsule,
        )
        .unwrap();
        write_dev_hotload_entry(
            &DevHotloadEntryV1 {
                service: DEV_HOTLOAD_SERVICE_HELLO_WORLD,
                image_kind: DEV_HOTLOAD_IMAGE_KIND_ELF,
                offset: 128,
                bytes: elf.len() as u64,
                sha256: image,
                ..Default::default()
            },
            &mut capsule[DEV_HOTLOAD_HEADER_LEN as usize..],
        )
        .unwrap();
        capsule[128..].copy_from_slice(elf);
        let digest: [u8; 32] = Sha256::digest(&capsule).into();
        let manifest = serde_json::to_vec(&json!({
            "schema":"kagiroi.dev-hotload.manifest.v1", "version":1,
            "service":"hello_world", "arch":"aarch64-unknown-none", "dev_only":true, "release_proof":false,
            "capsule":{"sha256":hex::encode(digest),"bytes":capsule.len()},
            "entries":[{"service":"hello_world","format":"elf","sha256":hex::encode(image),"bytes":elf.len(),"offset":128}]
        })).unwrap();
        Inputs {
            request: wire::Request {
                capsule_len: capsule.len() as u64,
                manifest_len: manifest.len() as u64,
                source: [1; 32],
                run: [2; 32],
                nonce: [3; 32],
                capsule: digest,
                manifest: Sha256::digest(&manifest).into(),
                candidate_image: image,
                baseline_image: [4; 32],
            },
            capsule,
            manifest,
            mailbox_virtual_address: wire::MAILBOX_UVA,
        }
    }
    fn ready(request: &wire::Request) -> wire::MailboxReady {
        wire::MailboxReady {
            version: 1,
            flags: 0,
            request_digest: request.digest(),
            owner_pid: 2,
            page_count: wire::MAILBOX_PAGES as u32,
            start_va: wire::MAILBOX_UVA,
            physical_base: 0x50000000,
            first_resource: 0x50000,
            rights: abi::syscall::UnmappedRamModeV1::SharedData.rights(),
            claims_digest: [9; 32],
        }
    }
    fn emit<T: KlogPod>(
        ring: &mut KlogRing<'_>,
        id: KlogEventId,
        request: &wire::Request,
        payload: &T,
    ) {
        ring.emit_pod_v2(
            id as u32,
            ActorId::DisplayOS as u32,
            2,
            Correlation128::from_u128(u128::from_le_bytes(
                request.digest()[..16].try_into().unwrap(),
            )),
            0,
            payload,
        )
        .unwrap();
    }
    fn freeze(ring: &mut KlogRing<'_>) -> Vec<u8> {
        let chunk = ring.freeze_current_chunk_for_artifact_snapshot().unwrap();
        ring.frozen_chunk_bytes(chunk.slot_index as usize)
            .unwrap()
            .to_vec()
    }
    #[test]
    fn inputs_reject_tampering_rehashed_wrong_posture_and_mailbox_alias() {
        inputs().validate().unwrap();
        for case in 0..5 {
            let mut input = inputs();
            match case {
                0 => input.capsule[130] ^= 1,
                1 => input.mailbox_virtual_address += 4096,
                2 => input.request.baseline_image = input.request.candidate_image,
                3 | 4 => {
                    let mut manifest: Value = serde_json::from_slice(&input.manifest).unwrap();
                    if case == 3 {
                        manifest["release_proof"] = json!(true);
                    } else {
                        manifest["entries"][0]["service"] = json!("displayos");
                    }
                    input.manifest = serde_json::to_vec(&manifest).unwrap();
                    input.request.manifest_len = input.manifest.len() as u64;
                    input.request.manifest = Sha256::digest(&input.manifest).into();
                }
                _ => unreachable!(),
            }
            assert!(input.validate().is_err(), "case {case}");
        }
    }
    #[test]
    fn real_encoded_events_require_command_then_mailbox_then_single_copy() {
        let input = inputs();
        let request = input.request;
        let mut window = Window::new(input).unwrap();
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
        emit(
            &mut ring,
            KlogEventId::ShellReady,
            &request,
            &KlogWaylandEdge::default(),
        );
        window.observe_chunk(&freeze(&mut ring), 0).unwrap();
        let command = window.command_to_send().unwrap().to_vec();
        assert!(window.mailbox_input().is_none());
        let text = std::str::from_utf8(&command[8..command.len() - 1]).unwrap();
        emit(
            &mut ring,
            KlogEventId::ShellCommandParsed,
            &request,
            &KlogShellCommandEdge {
                line_seq: 1,
                command_hash: initial_export_shell_command_hash(text),
                command_len: text.len() as u32,
                token_count: 3,
                ..Default::default()
            },
        );
        emit(
            &mut ring,
            KlogEventId::HelloHotloadMailboxReady,
            &request,
            &ready(&request),
        );
        window.observe_chunk(&freeze(&mut ring), 1).unwrap();
        assert!(window.mailbox_input().is_some());
        assert!(window.mailbox_input().is_none());
        emit(
            &mut ring,
            KlogEventId::HelloHotloadCapsuleCopied,
            &request,
            &request,
        );
        window.observe_chunk(&freeze(&mut ring), 2).unwrap();
        assert!(window.copied);
        emit(
            &mut ring,
            KlogEventId::HelloHotloadCapsuleCopied,
            &request,
            &request,
        );
        assert!(window.observe_chunk(&freeze(&mut ring), 3).is_err());
        assert!(
            !window.hello_hotload_report()["hello_trip_observed"]
                .as_bool()
                .unwrap()
        );
    }
}
