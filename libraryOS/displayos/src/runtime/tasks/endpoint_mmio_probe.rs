//! One-shot Linux EndpointBound CPU probe with a separate binary stdout sink.
//! All failure paths retain the tracked response/child cleanup; no retry or
//! hello/hello-hotload state is reused. This observation remains diagnostic-only.
use abi::endpoint_mmio::{
    CpuReadObservationV1, ProcessObservationV1, UnprojectProcessObservationV1, UnprojectReportV1,
    UnprojectSelfObservationV1,
};

struct Observation {
    trace: u64,
    seq: u64,
    pid: u32,
    image: [u8; 32],
    bytes: [u8; CpuReadObservationV1::BYTE_LEN + UnprojectSelfObservationV1::BYTE_LEN],
    len: usize,
    exit: Option<i32>,
    invalid: bool,
    dispatch_checked: bool,
    control_sent: bool,
    control_trace: u64,
    control_seq: u64,
    failure_reason: u32,
}
impl Observation {
    fn new(trace: u64, image: [u8; 32]) -> Self {
        Self {
            trace,
            seq: 0,
            pid: 0,
            image,
            bytes: [0; CpuReadObservationV1::BYTE_LEN + UnprojectSelfObservationV1::BYTE_LEN],
            len: 0,
            exit: None,
            invalid: false,
            dispatch_checked: false,
            control_sent: false,
            control_trace: 0,
            control_seq: 0,
            failure_reason: 0,
        }
    }
    fn append(&mut self, bytes: &[u8]) {
        if self.pid == 0 || bytes.len() > self.bytes.len() - self.len {
            self.invalid = true;
            return;
        }
        self.bytes[self.len..self.len + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
    }
    fn take_dispatch_candidate(&mut self) -> Option<u32> {
        if self.invalid
            || self.exit.is_some()
            || self.dispatch_checked
            || self.seq == 0
            || !abi::proc::is_dynamic_pid_v1(self.pid)
            || !abi::spawn::spawn_trace_requires_stdout_sink_binding(self.trace)
        {
            return None;
        }
        self.dispatch_checked = true;
        Some(self.pid)
    }
    fn take_unproject_candidate(&mut self, empty: bool, loss: u32) -> Option<UnprojectReportV1> {
        if self.invalid
            || self.control_sent
            || self.exit.is_some()
            || !empty
            || loss != 0
            || self.len != CpuReadObservationV1::BYTE_LEN
        {
            return None;
        }
        let read = CpuReadObservationV1::decode(&self.bytes[..88])?;
        if read.pid != self.pid {
            self.invalid = true;
            return None;
        }
        let report = UnprojectReportV1 {
            abi_version: abi::spawn::SPAWN_CONTROL_REQUEST_ABI_V1,
            operation: abi::spawn::SPAWN_CTRL_OP_ENDPOINT_MMIO_UNPROJECT,
            spawn_trace_id: self.trace,
            spawn_req_seq: self.seq,
            image_digest: abi::proof::Digest256::from_bytes(self.image),
            read,
        };
        if !report.canonical() {
            self.invalid = true;
            return None;
        }
        self.control_sent = true;
        Some(report)
    }
    fn accept_control(&mut self, trace: u64, reply: abi::spawn::SpawnResponseV2) {
        if !self.control_sent
            || self.control_seq != 0
            || trace != self.control_trace
            || trace == self.trace
            || !abi::spawn::spawn_trace_requires_stdout_sink_binding(trace)
            || reply.status != abi::spawn::SPAWN_RESP_STATUS_OK
            || reply.reason != abi::spawn::SPAWN_REASON_NONE
            || reply.pid != self.pid
            || reply.cap_count != 0
            || reply.req_seq <= self.seq
        {
            self.failure_reason = if reply.reason != 0 {
                reply.reason
            } else {
                0x4d00_0002
            };
            self.invalid = true;
            return;
        }
        self.control_seq = reply.req_seq;
    }
    fn record(&self, empty: bool, loss: u32) -> Option<UnprojectProcessObservationV1> {
        if self.invalid || self.len != self.bytes.len() || !empty || loss != 0 {
            return None;
        }
        let read = CpuReadObservationV1::decode(&self.bytes[..88])?;
        let removed = UnprojectSelfObservationV1::decode(&self.bytes[88..])?;
        if read.pid != self.pid
            || removed.pid != self.pid
            || removed.generation != read.descriptor.generation
        {
            return None;
        }
        let value = ProcessObservationV1 {
            version: 1,
            size: 152,
            diagnostic_fallback: 1,
            acceptance_eligible: 0,
            release_proof: 0,
            direct_merge: 0,
            spawn_trace_id: self.trace,
            spawn_req_seq: self.seq,
            image_digest: abi::proof::Digest256::from_bytes(self.image),
            exit_status: self.exit?,
            reserved: 0,
            read,
        };
        let cycle = UnprojectProcessObservationV1 {
            process: value,
            control_trace_id: self.control_trace,
            control_req_seq: self.control_seq,
            query_status: removed.query_status,
            reserved: 0,
        };
        cycle.canonical().then_some(cycle)
    }
}

#[cfg(target_os = "none")]
mod guest {
    use super::super::owned_child_cleanup::OwnedChildCleanup;
    use super::*;
    use crate::log::output_capture::OutputCapture;
    use crate::orchestrator::spawn::{self, SpawnRequestHandle, SpawnTrackedResponsePoll};
    use abi::spawn::{EntryKind, ImageKind, IntegrityPolicy, RuntimeId, SandboxServiceKind};
    const TIMEOUT_MS: u64 = 30_000;
    static IMAGE: &[u8] =
        include_bytes!(concat!(env!("KAGIROI_KEX_DIR"), "/endpoint_mmio_probe.kex"));
    static OUTPUT: OutputCapture<{ 4096 - abi::log::STDOUT_RING_HEADER_BYTES_V2 }> =
        OutputCapture::new();
    struct State {
        started: bool,
        handle: Option<SpawnRequestHandle>,
        observation: Option<Observation>,
        deadline: u64,
        cleanup: OwnedChildCleanup,
        emitted: bool,
        response_received: bool,
        control_handle: Option<SpawnRequestHandle>,
        control_response_received: bool,
        invalidation_emitted: bool,
    }
    static STATE: spin::Mutex<State> = spin::Mutex::new(State {
        started: false,
        handle: None,
        observation: None,
        deadline: 0,
        cleanup: OwnedChildCleanup::new(),
        emitted: false,
        response_received: false,
        control_handle: None,
        control_response_received: false,
        invalidation_emitted: false,
    });

    pub(crate) fn start() -> bool {
        let Ok(digest) =
            ioos::kex::parse_kex(IMAGE).and_then(|image| image.verified_image_digest())
        else {
            return false;
        };
        let mut builder = libos_common::spawn_request::SpawnRequestBuilderV2::new();
        builder
            .set_runtime(RuntimeId::LINUX)
            .set_entry_kind(EntryKind::LIBOS)
            .set_sandbox_service(SandboxServiceKind::USER)
            .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH)
            .set_integrity_hash(&digest)
            .set_image(ImageKind::KEX, IMAGE);
        let Ok(payload) = builder.build() else {
            return false;
        };
        let mut state = STATE.lock();
        if state.started {
            return false;
        }
        let Some(sink) = OUTPUT.begin_capture() else {
            return false;
        };
        let handle = spawn::spawn_reserve_tracked_handle();
        state.started = true;
        state.handle = Some(handle);
        state.observation = Some(Observation::new(handle.trace_id(), digest));
        state.deadline = crate::orchestrator::monotonic_ms().saturating_add(TIMEOUT_MS);
        if spawn::spawn_enqueue_payload_tracked(
            handle,
            payload,
            "endpoint_mmio_cpu_probe",
            Some(TIMEOUT_MS),
            sink,
        )
        .is_err()
        {
            state.observation.as_mut().unwrap().invalid = true;
            return false;
        }
        true
    }
    pub(crate) fn tick(now_ms: u64) {
        let mut state = STATE.lock();
        let Some(handle) = state.handle else {
            return;
        };
        if !state.response_received {
            match spawn::spawn_take_tracked_response(handle) {
                SpawnTrackedResponsePoll::Pending => {}
                SpawnTrackedResponsePoll::Lost => {
                    state.observation.as_mut().unwrap().invalid = true;
                }
                SpawnTrackedResponsePoll::Ready(reply) => {
                    state.response_received = true;
                    if reply.handle != handle
                        || !state.cleanup.track_responses(&reply.response, None)
                    {
                        state.observation.as_mut().unwrap().invalid = true;
                    } else {
                        let observation = state.observation.as_mut().unwrap();
                        observation.pid = reply.response.pid;
                        observation.seq = reply.response.req_seq;
                    }
                }
            }
        }
        let _ = spawn::spawn_take_tracked_late_response(handle, |late| {
            state.observation.as_mut().unwrap().invalid = true;
            state
                .cleanup
                .track_responses(&late.response, late.conflicting_response.as_ref())
        });
        if state.observation.as_ref().unwrap().pid != 0 {
            while OUTPUT.drain_one(|bytes| state.observation.as_mut().unwrap().append(bytes)) {}
            if let Some(report) = state
                .observation
                .as_mut()
                .unwrap()
                .take_unproject_candidate(OUTPUT.is_empty(), OUTPUT.loss_count())
            {
                let control = spawn::spawn_reserve_tracked_handle();
                state.observation.as_mut().unwrap().control_trace = control.trace_id();
                state.control_handle = Some(control);
                if spawn::spawn_enqueue_mmio_unproject_tracked(control, &report, state.deadline)
                    .is_err()
                {
                    state.observation.as_mut().unwrap().invalid = true;
                }
            }
            if let Some(control) = state.control_handle {
                if !state.control_response_received {
                    match spawn::spawn_take_tracked_response(control) {
                        SpawnTrackedResponsePoll::Pending => {}
                        SpawnTrackedResponsePoll::Lost => {
                            state.observation.as_mut().unwrap().invalid = true
                        }
                        SpawnTrackedResponsePoll::Ready(reply) => {
                            state.control_response_received = true;
                            if reply.handle != control {
                                state.observation.as_mut().unwrap().invalid = true;
                            } else {
                                state
                                    .observation
                                    .as_mut()
                                    .unwrap()
                                    .accept_control(control.trace_id(), reply.response);
                            }
                        }
                    }
                }
                let _ = spawn::spawn_take_tracked_late_response(control, |_| {
                    state.observation.as_mut().unwrap().invalid = true;
                    true // no child/authority is created by a control response.
                });
            }
            let pid = state.observation.as_ref().unwrap().pid;
            if state.observation.as_ref().unwrap().exit.is_none() {
                match ioos::proc::wait(pid, true) {
                    Ok(Some(status)) => {
                        state.observation.as_mut().unwrap().exit = Some(status);
                        let _ = state.cleanup.record_reaped(pid);
                    }
                    Ok(None) => {}
                    Err(_) => {
                        state.observation.as_mut().unwrap().invalid = true;
                    }
                }
            }
        }
        if now_ms >= state.deadline && state.observation.as_ref().unwrap().exit.is_none() {
            state.observation.as_mut().unwrap().invalid = true;
        }
        if OUTPUT.loss_count() != 0 {
            state.observation.as_mut().unwrap().invalid = true;
        }
        if state.observation.as_ref().unwrap().invalid {
            if !state.invalidation_emitted {
                state.invalidation_emitted = true;
                let observation = state.observation.as_ref().unwrap();
                let _ = crate::trace::klog2::emit_endpoint_mmio_invalidated(
                    observation.trace,
                    observation.seq,
                    observation.pid,
                    if observation.failure_reason != 0 {
                        observation.failure_reason
                    } else {
                        OUTPUT.loss_count()
                    },
                );
            }
            state.cleanup.poll(
                |pid| ioos::proc::wait(pid, true),
                |pid| ioos::proc::kill(pid),
            );
        }
        if !state.emitted
            && let Some(record) = state
                .observation
                .as_ref()
                .unwrap()
                .record(OUTPUT.is_empty(), OUTPUT.loss_count())
        {
            state.emitted = true;
            if !crate::trace::klog2::emit_endpoint_mmio_cpu_read_observed(&record.process)
                || !crate::trace::klog2::emit_endpoint_mmio_unproject_observed(&record)
            {
                state.observation.as_mut().unwrap().invalid = true;
            }
        }
        let dispatch = state
            .observation
            .as_mut()
            .unwrap()
            .take_dispatch_candidate();
        drop(state);
        if let Some(pid) = dispatch {
            super::super::hello_world_process::dispatch_initial_if_dormant(pid);
        }
    }
}
#[cfg(target_os = "none")]
pub(crate) use guest::{start, tick};

#[cfg(test)]
mod tests {
    use super::*;
    fn read(pid: u32) -> CpuReadObservationV1 {
        CpuReadObservationV1 {
            magic: CpuReadObservationV1::MAGIC,
            version: 1,
            size: 88,
            pid,
            register_offset: 0,
            descriptor: abi::endpoint_mmio::Descriptor {
                version: 1,
                size: 64,
                flags: 3,
                generation: 2,
                endpoint_resource: 0xf0000001,
                endpoint: 24,
                virtual_start: 0x0000_0003_3400_0000,
                byte_len: 4096,
                permissions: 1,
                page_count: 1,
                endpoint_incarnation: 3,
                address_space_incarnation: 4,
            },
            value: 0xa5,
            reserved: 0,
        }
    }
    #[test]
    fn binary_read_is_bound_to_spawn_and_lossless_terminal() {
        let pid = (1 << abi::proc::PID_INDEX_BITS_V1) | 7;
        let mut observation = Observation::new(
            abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 5,
            [7; 32],
        );
        observation.pid = pid;
        observation.seq = 8;
        let bytes = read(pid).encode();
        for chunk in bytes.chunks(3) {
            observation.append(chunk);
        }
        assert!(observation.record(true, 0).is_none());
        assert!(observation.take_unproject_candidate(true, 0).is_some());
        assert!(observation.take_unproject_candidate(true, 0).is_none());
        observation.control_trace = abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 6;
        observation.accept_control(
            observation.control_trace,
            abi::spawn::SpawnResponseV2 {
                status: 0,
                reason: 0,
                pid,
                cap_count: 0,
                req_seq: 9,
            },
        );
        observation.append(
            &UnprojectSelfObservationV1 {
                magic: UnprojectSelfObservationV1::MAGIC,
                version: 1,
                size: 24,
                pid,
                query_status: -abi::errno::EPERM as i32,
                generation: 2,
            }
            .encode(),
        );
        observation.exit = Some(0);
        let record = observation.record(true, 0).unwrap();
        assert_eq!(record.process.read, read(pid));
        assert_eq!(record.process.acceptance_eligible, 0);
        assert!(observation.record(false, 0).is_none());
        assert!(observation.record(true, 1).is_none());
        observation.exit = Some(1);
        assert!(observation.record(true, 0).is_none());
        observation.exit = Some(0);
        observation.bytes[..88].copy_from_slice(&read(pid + 1).encode());
        assert!(observation.record(true, 0).is_none());
    }
    #[test]
    fn initial_dispatch_requires_exact_response_and_is_never_replayed() {
        let pid = (1 << abi::proc::PID_INDEX_BITS_V1) | 7;
        let mut observation = Observation::new(
            abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 5,
            [7; 32],
        );
        assert_eq!(observation.take_dispatch_candidate(), None);
        observation.pid = pid;
        assert_eq!(observation.take_dispatch_candidate(), None);
        observation.seq = 3;
        observation.invalid = true;
        assert_eq!(observation.take_dispatch_candidate(), None);
        observation.invalid = false;
        observation.exit = Some(0);
        assert_eq!(observation.take_dispatch_candidate(), None);
        observation.exit = None;
        assert_eq!(observation.take_dispatch_candidate(), Some(pid));
        assert_eq!(observation.take_dispatch_candidate(), None);
    }
    #[test]
    fn prefix_overflow_or_output_before_identity_cannot_pass() {
        let mut observation = Observation::new(1, [7; 32]);
        observation.append(&[0]);
        assert!(observation.invalid);
        observation.pid = (1 << abi::proc::PID_INDEX_BITS_V1) | 7;
        observation.invalid = false;
        observation.append(
            &[0; CpuReadObservationV1::BYTE_LEN + UnprojectSelfObservationV1::BYTE_LEN + 1],
        );
        assert!(observation.invalid);
        assert_eq!(observation.len, 0);
    }
    #[test]
    fn self_denial_without_exact_parent_control_cannot_prove_unproject() {
        let pid = (1 << abi::proc::PID_INDEX_BITS_V1) | 7;
        let mut observation = Observation::new(
            abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 5,
            [7; 32],
        );
        observation.pid = pid;
        observation.seq = 8;
        observation.append(&read(pid).encode());
        observation.append(
            &UnprojectSelfObservationV1 {
                magic: UnprojectSelfObservationV1::MAGIC,
                version: 1,
                size: 24,
                pid,
                query_status: -abi::errno::EPERM as i32,
                generation: 2,
            }
            .encode(),
        );
        observation.exit = Some(0);
        assert!(observation.record(true, 0).is_none());
        observation.accept_control(
            observation.trace,
            abi::spawn::SpawnResponseV2 {
                pid,
                req_seq: 9,
                ..Default::default()
            },
        );
        assert!(observation.invalid);
    }
}
