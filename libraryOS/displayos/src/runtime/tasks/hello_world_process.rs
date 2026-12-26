//! Existing embedded hello_world process, tracked output and terminal state.
//! These observations are execution facts, not hotload acceptance authority.

const OUTPUT_LIMIT: usize = abi::klog2::HELLO_WORLD_OBSERVATION_OUTPUT_MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
enum ObservationFailure {
    None = 0,
    SpawnResponse = 1,
    OutputBeforeChild = 2,
    OutputOverflow = 3,
    DuplicateExit = 4,
    ResponseLost = 5,
    Wait = 6,
    OutputLoss = 7,
    EvidencePublication = 8,
    Deadline = 9,
    LateResponse = 10,
    WorkspaceAuthorization = 11,
}

/// The public wait API has already translated errno to this libOS class.
/// These codes are diagnostic classes, never reconstructed raw errno values.
fn wait_error_class(error: libos_common::Error) -> u32 {
    match error {
        libos_common::Error::InvalidArgument => 1,
        libos_common::Error::PermissionDenied => 2,
        libos_common::Error::NotFound => 3,
        libos_common::Error::WouldBlock => 4,
        libos_common::Error::IOError => 5,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WaitFailureDiagnostic {
    error: libos_common::Error,
    observed_exit: Result<Option<i32>, libos_common::Error>,
}

impl WaitFailureDiagnostic {
    fn edges(self, trace: u64, req_seq: u64, pid: u32) -> [abi::klog2::KlogAppEffectEdge; 2] {
        // Both records carry the same full trace/PID. The first retains the
        // whole request sequence; the second carries class/outcome/status.
        // outcome 0=pending, 1=published terminal, 2=libOS error. This later
        // point observation is never the executor's consuming terminal.
        let (outcome, observed_error, status) = match self.observed_exit {
            Ok(None) => (0, 0, 0),
            Ok(Some(status)) => (1, 0, status as u32),
            Err(error) => (2, wait_error_class(error), 0),
        };
        [
            abi::klog2::KlogAppEffectEdge {
                line_seq: trace,
                effect_code: 0x484c_0005,
                status_code: req_seq as u32,
                target_entity_id: pid,
                flags: (req_seq >> 32) as u32,
            },
            abi::klog2::KlogAppEffectEdge {
                line_seq: trace,
                effect_code: 0x484c_0006,
                status_code: wait_error_class(self.error) | (outcome << 8) | (observed_error << 16),
                target_entity_id: pid,
                flags: status,
            },
        ]
    }
}

#[derive(Clone)]
struct Observation {
    trace: u64,
    req_seq: u64,
    pid: u32,
    image_digest: [u8; 32],
    output: [u8; OUTPUT_LIMIT],
    output_len: usize,
    service_output_bytes: u32,
    exit: Option<i32>,
    failed: bool,
    failure: ObservationFailure,
    spawn_status: u32,
    spawn_reason: u32,
    dispatch_checked: bool,
    workspace_authorized: bool,
    workspace_errno: i32,
    wait_failure_diagnostic: Option<WaitFailureDiagnostic>,
}

impl Observation {
    fn fail(&mut self, reason: ObservationFailure) {
        self.failed = true;
        if self.failure == ObservationFailure::None {
            self.failure = reason;
        }
    }
    fn record(&self) -> Option<abi::klog2::KlogHelloWorldProcessObservedV1> {
        if !self.complete(true, 0) {
            return None;
        }
        let mut record = abi::klog2::KlogHelloWorldProcessObservedV1 {
            spawn_trace_id: self.trace,
            spawn_req_seq: self.req_seq,
            pid: self.pid,
            exit_status: self.exit?,
            image_digest: abi::proof::Digest256::from_bytes(self.image_digest),
            output: self.output,
            output_len: self.output_len as u32,
            ..Default::default()
        };
        record.output_digest =
            libos_common::trace::klog2::hello_world_observation_digest_v1(&record)?;
        Some(record)
    }
    fn new(trace: u64, image_digest: [u8; 32]) -> Option<Self> {
        abi::spawn::spawn_trace_requires_stdout_sink_binding(trace).then_some(Self {
            trace,
            req_seq: 0,
            pid: 0,
            image_digest,
            output: [0; OUTPUT_LIMIT],
            output_len: 0,
            service_output_bytes: 0,
            exit: None,
            failed: false,
            failure: ObservationFailure::None,
            spawn_status: u32::MAX,
            spawn_reason: 0,
            dispatch_checked: false,
            workspace_authorized: false,
            workspace_errno: 0,
            wait_failure_diagnostic: None,
        })
    }
    fn spawned(&mut self, trace: u64, response: abi::spawn::SpawnResponseV2) -> bool {
        if trace == self.trace && self.req_seq == 0 {
            self.req_seq = response.req_seq;
            self.spawn_status = response.status;
            self.spawn_reason = response.reason;
        }
        if self.pid != 0
            || self.failed
            || trace != self.trace
            || response.status != abi::spawn::SPAWN_RESP_STATUS_OK
            || response.req_seq == 0
            || !abi::proc::is_dynamic_pid_v1(response.pid)
        {
            self.fail(ObservationFailure::SpawnResponse);
            return false;
        }
        self.req_seq = response.req_seq;
        self.pid = response.pid;
        true
    }
    fn append(&mut self, bytes: &[u8]) {
        if self.pid == 0 || self.failed {
            self.fail(ObservationFailure::OutputBeforeChild);
            return;
        }
        let count = bytes.len().min(OUTPUT_LIMIT - self.output_len);
        self.output[self.output_len..self.output_len + count].copy_from_slice(&bytes[..count]);
        self.output_len += count;
        if count != bytes.len() {
            self.fail(ObservationFailure::OutputOverflow);
        }
    }
    /// Keep the ordinary waited-child record intact. Only the dedicated
    /// service build can follow a successful driver frame with file bytes.
    fn consume_service_stdout(
        &mut self,
        mut bytes: &[u8],
        mut emit: impl FnMut(u32, &[u8]) -> bool,
    ) {
        if self.output_len < 64 {
            let n = bytes.len().min(64 - self.output_len);
            self.append(&bytes[..n]);
            bytes = &bytes[n..];
        }
        if bytes.is_empty() || self.failed {
            return;
        }
        if !self.output.starts_with(b"K237SUB2") {
            self.append(bytes);
            return;
        }
        let len = u32::from_le_bytes(self.output[32..36].try_into().unwrap()) as usize;
        if len > OUTPUT_LIMIT - 64 {
            self.fail(ObservationFailure::OutputOverflow);
            return;
        }
        let n = bytes.len().min(64 + len - self.output_len);
        self.append(&bytes[..n]);
        let rest = &bytes[n..];
        if rest.is_empty() {
            return;
        }
        if len != 148
            || &self.output[64..72] != b"K237S2B\x02"
            || rest.len()
                > abi::klog2::SELF_HOST_SERVICE_OUTPUT_MAX - self.service_output_bytes as usize
        {
            self.fail(ObservationFailure::OutputOverflow);
            return;
        }
        for fragment in rest.chunks(abi::klog2::SELF_HOST_SERVICE_FRAGMENT_BYTES) {
            if !emit(self.service_output_bytes, fragment) {
                self.fail(ObservationFailure::EvidencePublication);
                return;
            }
            self.service_output_bytes += fragment.len() as u32;
        }
    }

    fn exited(&mut self, status: i32) {
        if self.pid == 0 || self.exit.is_some() {
            self.fail(ObservationFailure::DuplicateExit);
            return;
        }
        self.exit = Some(status);
    }
    fn complete(&self, ring_empty: bool, loss: u32) -> bool {
        self.pid != 0
            && self.req_seq != 0
            && self.exit.is_some()
            && !self.failed
            && ring_empty
            && loss == 0
    }
}

use super::owned_child_cleanup::OwnedChildCleanup;

enum ResponsePoll {
    Pending,
    Lost,
    Ready(u64, abi::spawn::SpawnResponseV2),
}
trait Backend<H: Copy> {
    fn response(&self, handle: H) -> ResponsePoll;
    fn late(
        &self,
        handle: H,
        retain: impl FnOnce(&abi::spawn::SpawnResponseV2, Option<&abi::spawn::SpawnResponseV2>) -> bool,
    ) -> bool;
    fn drain(&self, consume: impl FnMut(&[u8])) -> bool;
    fn empty(&self) -> bool;
    fn loss(&self) -> u32;
    fn authorize_workspace(&self, _pid: u32) -> Result<(), i32> {
        Ok(())
    }
    fn wait(&self, pid: u32) -> Result<Option<i32>, libos_common::Error>;
    fn observe_exit_status(&self, pid: u32) -> Result<Option<i32>, libos_common::Error>;
    fn kill(&self, pid: u32) -> Result<(), ()>;
    fn forward(&self, bytes: &[u8]);
    fn consume_stdout(&self, observation: &mut Observation, bytes: &[u8]) {
        observation.append(bytes);
        self.forward(bytes);
    }
    fn completed(&self, observation: &Observation) -> bool;
    fn blocked(&self, observation: &Observation);
}
struct Active<H> {
    handle: H,
    observation: Observation,
    deadline: u64,
}
// Explicit diagnostic capacity. A new observation is refused before enqueue
// when retaining its older late-response owners would exceed this budget.
const RETIRED_OBSERVATION_CAPACITY: usize = 8;
struct Retired<H> {
    handle: H,
    observation: Observation,
    cleanup: OwnedChildCleanup,
    invalidated: bool,
}
struct State<H> {
    active: Option<Active<H>>,
    completed: Option<Observation>,
    blocked: bool,
    cleanup: OwnedChildCleanup,
    late: Option<H>,
    retired: [Option<Retired<H>>; RETIRED_OBSERVATION_CAPACITY],
}

#[cfg(any(feature = "hello-hotload", test))]
pub(crate) enum TrackedHelloPoll {
    Pending,
    Complete(abi::klog2::KlogHelloWorldProcessObservedV1),
    Invalid,
}

#[cfg(any(feature = "hello-hotload", test))]
pub(super) fn candidate_image<'a>(
    capsule: &'a [u8],
    expected: &[u8; 32],
) -> Option<(&'a [u8], [u8; 32])> {
    use abi::dev_hotload::{
        DEV_HOTLOAD_ARCH_AARCH64, DEV_HOTLOAD_SERVICE_HELLO_WORLD, parse_dev_hotload_capsule,
    };
    use sha2::{Digest, Sha256};
    if capsule.len() > 256 * 1024 || Sha256::digest(capsule).as_slice() != expected {
        return None;
    }
    let parsed = parse_dev_hotload_capsule(
        capsule,
        DEV_HOTLOAD_ARCH_AARCH64,
        DEV_HOTLOAD_SERVICE_HELLO_WORLD,
        None,
    )
    .ok()?;
    let header_len = u64::from(abi::dev_hotload::DEV_HOTLOAD_HEADER_LEN);
    let entry_len = u64::from(abi::dev_hotload::DEV_HOTLOAD_ENTRY_LEN);
    if parsed.header.entry_count != 1
        || parsed.header.entries_offset != header_len
        || parsed.header.entries_len != entry_len
        || parsed.entry.offset != header_len + entry_len
        || parsed.entry.offset.checked_add(parsed.entry.bytes) != Some(capsule.len() as u64)
        || Sha256::digest(parsed.elf).as_slice() != parsed.entry.sha256
    {
        return None;
    }
    Some((parsed.elf, parsed.entry.sha256))
}

impl<H: Copy> State<H> {
    #[cfg(any(feature = "hello-hotload", test))]
    fn poll_trace(&self, trace: u64) -> Option<TrackedHelloPoll> {
        if let Some(completed) = self
            .completed
            .as_ref()
            .filter(|record| record.trace == trace)
        {
            return Some(if self.blocked {
                TrackedHelloPoll::Invalid
            } else {
                completed
                    .record()
                    .map_or(TrackedHelloPoll::Invalid, TrackedHelloPoll::Complete)
            });
        }
        self.active
            .as_ref()
            .filter(|active| active.observation.trace == trace)
            .map(|active| {
                if self.blocked || active.observation.failed {
                    TrackedHelloPoll::Invalid
                } else {
                    TrackedHelloPoll::Pending
                }
            })
    }
    fn take_dispatch_candidate(&mut self) -> Option<u32> {
        let active = self.active.as_mut()?;
        let observed = &mut active.observation;
        if self.blocked
            || observed.failed
            || observed.pid == 0
            || observed.exit.is_some()
            || observed.dispatch_checked
        {
            return None;
        }
        // Reserve before leaving the lock; an uncertain effect is never replayed.
        observed.dispatch_checked = true;
        Some(observed.pid)
    }
    const fn new() -> Self {
        Self {
            active: None,
            completed: None,
            blocked: false,
            cleanup: OwnedChildCleanup::new(),
            late: None,
            retired: [const { None }; RETIRED_OBSERVATION_CAPACITY],
        }
    }
    fn available(&self) -> bool {
        !self.blocked
            && self.active.is_none()
            && (self.late.is_none() || self.retired.iter().any(Option::is_none))
            && self
                .completed
                .as_ref()
                .is_none_or(|value| value.exit.is_some() && !value.failed)
    }
    fn install(&mut self, active: Active<H>) {
        if let Some(handle) = self.late.take() {
            let observation = self
                .completed
                .take()
                .expect("available completed observation");
            let slot = self
                .retired
                .iter_mut()
                .find(|slot| slot.is_none())
                .expect("available retains prior response custody before enqueue");
            *slot = Some(Retired {
                handle,
                observation,
                cleanup: core::mem::replace(&mut self.cleanup, OwnedChildCleanup::new()),
                invalidated: false,
            });
        }
        self.cleanup = OwnedChildCleanup::new();
        self.late = Some(active.handle);
        self.active = Some(active);
    }
    fn block(&mut self, backend: &impl Backend<H>, active: &Active<H>, reason: ObservationFailure) {
        self.blocked = true;
        if active.observation.pid != 0 {
            if active.observation.exit.is_some() {
                let _ = self.cleanup.record_reaped(active.observation.pid);
            } else {
                let _ = self.cleanup.track(active.observation.pid);
            }
        }
        let mut observation = active.observation.clone();
        observation.fail(reason);
        backend.blocked(&observation);
    }
    fn tick(&mut self, backend: &impl Backend<H>, now_ms: u64) {
        let mut prior_late = false;
        for old in self.retired.iter_mut().flatten() {
            let observed = backend.late(old.handle, |response, conflicting| {
                old.cleanup.track_responses(response, conflicting)
            });
            if observed {
                prior_late = true;
                if !old.invalidated {
                    old.observation.fail(ObservationFailure::LateResponse);
                    backend.blocked(&old.observation);
                    old.invalidated = true;
                }
            }
            old.cleanup
                .poll(|pid| backend.wait(pid), |pid| backend.kill(pid));
        }
        if prior_late && !self.blocked {
            if let Some(active) = self.active.take() {
                self.block(backend, &active, ObservationFailure::LateResponse);
                self.active = Some(active);
            } else {
                self.blocked = true;
            }
        }
        if let Some(handle) = self.late {
            let observed = backend.late(handle, |response, conflicting| {
                self.cleanup.track_responses(response, conflicting)
            });
            if observed && !self.blocked {
                if let Some(active) = self.active.take() {
                    self.block(backend, &active, ObservationFailure::LateResponse);
                    self.active = Some(active);
                } else {
                    self.blocked = true;
                    if let Some(completed) = self.completed.as_ref() {
                        let mut invalid = completed.clone();
                        invalid.fail(ObservationFailure::LateResponse);
                        backend.blocked(&invalid);
                    }
                }
            }
        }
        self.cleanup
            .poll(|pid| backend.wait(pid), |pid| backend.kill(pid));
        if self.blocked {
            return;
        }
        let Some(mut active) = self.active.take() else {
            return;
        };
        if active.observation.pid == 0 {
            match backend.response(active.handle) {
                ResponsePoll::Pending => {}
                ResponsePoll::Lost => active.observation.fail(ObservationFailure::ResponseLost),
                ResponsePoll::Ready(trace, response) => {
                    active.observation.spawned(trace, response);
                }
            }
        }
        if active.observation.pid != 0 {
            if !active.observation.workspace_authorized {
                match backend.authorize_workspace(active.observation.pid) {
                    Ok(()) => active.observation.workspace_authorized = true,
                    Err(errno) => {
                        active.observation.workspace_errno = errno;
                        if errno != abi::errno::EAGAIN as i32 {
                            active
                                .observation
                                .fail(ObservationFailure::WorkspaceAuthorization);
                        }
                    }
                }
            }
            let mut empty = false;
            for _ in 0..8 {
                if !backend.drain(|bytes| {
                    backend.consume_stdout(&mut active.observation, bytes);
                }) {
                    empty = backend.empty();
                    break;
                }
            }
            if active.observation.exit.is_none() {
                match backend.wait(active.observation.pid) {
                    Ok(Some(status)) => {
                        active.observation.exited(status);
                        empty = false;
                    }
                    Ok(None) => {}
                    Err(error) => {
                        let first_failure = active.observation.failure == ObservationFailure::None;
                        active.observation.fail(ObservationFailure::Wait);
                        if first_failure {
                            // One failure-only, non-consuming point observation.
                            // Its outcome cannot change failure, exit, or cleanup.
                            active.observation.wait_failure_diagnostic =
                                Some(WaitFailureDiagnostic {
                                    error,
                                    observed_exit: backend
                                        .observe_exit_status(active.observation.pid),
                                });
                        }
                    }
                }
            }
            let loss = backend.loss();
            if loss != 0 {
                active.observation.fail(ObservationFailure::OutputLoss);
            }
            // The last write must be drained after the terminal observation.
            if active.observation.workspace_authorized && active.observation.complete(empty, loss) {
                let _ = self.cleanup.record_reaped(active.observation.pid);
                if backend.completed(&active.observation) {
                    self.completed = Some(active.observation);
                    return;
                }
                active
                    .observation
                    .fail(ObservationFailure::EvidencePublication);
            }
        }
        if active.observation.failed || now_ms >= active.deadline {
            self.block(backend, &active, ObservationFailure::Deadline);
        }
        self.active = Some(active);
    }
}

fn needs_initial_dispatch(state: abi::proc::ProcStateV1, last_run_tick: u64) -> bool {
    state == abi::proc::ProcStateV1::Dormant && last_run_tick == 0
}

#[cfg(target_os = "none")]
mod runtime {
    use super::*;
    use crate::log::output_capture::OutputCapture;
    use crate::orchestrator::spawn::{self, SpawnRequestHandle, SpawnTrackedResponsePoll};
    use crate::runtime::tasks::{HELLO_BIN, hello_observation_spawn_request, uproc};
    use abi::log::STDOUT_RING_HEADER_BYTES_V2;
    use spin::Mutex;
    // Leave two entries of the existing four-entry tracked response mailbox
    // for Guest Codex and AgentWorkspaceOS.
    static OUTPUTS: [OutputCapture<{ 4096 - STDOUT_RING_HEADER_BYTES_V2 }>; 2] =
        [const { OutputCapture::new() }; 2];
    static STATES: Mutex<[State<SpawnRequestHandle>; 2]> = Mutex::new([const { State::new() }; 2]);
    /// The image of the process IPC app, once it has been requested here.
    static PROC_IPC_IMAGE: Mutex<Option<[u8; 32]>> = Mutex::new(None);
    #[cfg(feature = "bignum-probe-capture")]
    static ADD_PROBE: Mutex<Option<(u64, alloc::string::String, Option<alloc::string::String>)>> =
        Mutex::new(None);
    #[cfg(feature = "bignum-probe-capture")]
    pub(crate) fn add_probe(nonce: &str, save: bool) -> bool {
        if nonce.len() != 12 || !nonce.bytes().all(|b| b.is_ascii_hexdigit()) {
            return false;
        }
        if save {
            let mut slot = ADD_PROBE.lock();
            let Some((_, expected, Some(data))) = slot.as_ref() else {
                return false;
            };
            if expected != nonce {
                return false;
            }
            if crate::ui::terminal::tuning::bench::export(&alloc::format!("sum{nonce}"), data) {
                *slot = None;
                return true;
            }
            return false;
        }
        if ADD_PROBE.lock().is_some() {
            return false;
        }
        let Ok(view) = ioos::kex::parse_kex(HELLO_BIN) else {
            return false;
        };
        if ioos::kex::verify_integrity(
            &view,
            abi::spawn::IntegrityPolicy::REQUIRE_HASH_AND_SIG,
            None,
        )
        .is_err()
        {
            return false;
        }
        let Ok(digest) = view.verified_image_digest() else {
            return false;
        };
        let Ok(payload) = hello_observation_spawn_request(&digest) else {
            return false;
        };
        start_request_with(payload, digest, None, |trace| {
            *ADD_PROBE.lock() = Some((trace, nonce.into(), None));
        })
        .is_some()
    }
    #[cfg(feature = "bignum-probe-capture")]
    fn retain_add_probe(record: &abi::klog2::KlogHelloWorldProcessObservedV1) {
        use core::fmt::Write;
        use libos_common::trace::klog2::KlogPod;
        let mut slot = ADD_PROBE.lock();
        let Some((trace, nonce, result)) = slot.as_mut() else {
            return;
        };
        if *trace != record.spawn_trace_id {
            return;
        }
        if record.exit_status != 0
            || record.output_len != 296
            || !record.output.starts_with(b"KBADDV01")
        {
            *slot = None;
            return;
        }
        let mut wire = [0u8; <abi::klog2::KlogHelloWorldProcessObservedV1 as KlogPod>::BYTE_LEN];
        record.encode_le(&mut wire);
        let mut hex = alloc::string::String::with_capacity(2 * wire.len());
        for b in wire {
            let _ = write!(&mut hex, "{b:02x}");
        }
        *result = Some(hex);
        crate::serial_println!("[DAWN_TRIAL_SYNC] added {nonce}");
    }

    const SPAWN_TIMEOUT_MS: u64 = 30_000;
    // S1a executes two compiler/linker jobs and two Cargo invocations after
    // spawning. Keep the ordinary hello and spawn-response deadlines intact.
    fn completion_timeout_ms() -> u64 {
        match option_env!("HELLO_WORLD_FEATURES") {
            Some("self-host-s3-probe") => {
                // Leave time for the capture owner to validate the result and reap the VM.
                abi::linux_workspace::EXTENDED_DISK_LIFETIME_TICKS
            }
            Some(
                "self-host-s2a-probe" | "self-host-s2b-probe" | "self-host-s2b-candidate-probe",
            ) => 3_420_000,
            Some("self-host-s1a-probe" | "self-host-s1b-probe") => 600_000,
            _ => SPAWN_TIMEOUT_MS,
        }
    }
    #[cfg(feature = "hello-hotload")]
    struct SelectedCandidate {
        elf: alloc::vec::Vec<u8>,
        digest: [u8; 32],
    }
    #[cfg(feature = "hello-hotload")]
    static SELECTED: Mutex<Option<SelectedCandidate>> = Mutex::new(None);
    #[cfg(feature = "hello-hotload")]
    const PINNED_CANDIDATE_ELF: &[u8] = include_bytes!(concat!(
        env!("KAGIROI_KEX_DIR"),
        "/hello_world.hello_hotload.elf"
    ));
    use crate::runtime::launch_report::{self, Origin};
    use crate::shell::terminal_sessions::LateOutput;

    #[derive(Clone, Copy)]
    struct Reply {
        trace: u64,
        origin: Origin,
    }
    static REPLIES: Mutex<[Option<Reply>; 2]> = Mutex::new([None; 2]);

    struct GuestBackend<'a> {
        terminal: bool,
        output: &'a OutputCapture<{ 4096 - STDOUT_RING_HEADER_BYTES_V2 }>,
    }
    impl Backend<SpawnRequestHandle> for GuestBackend<'_> {
        fn response(&self, handle: SpawnRequestHandle) -> ResponsePoll {
            match spawn::spawn_take_tracked_response(handle) {
                SpawnTrackedResponsePoll::Pending => ResponsePoll::Pending,
                SpawnTrackedResponsePoll::Lost => ResponsePoll::Lost,
                SpawnTrackedResponsePoll::Ready(reply) => {
                    ResponsePoll::Ready(reply.handle.trace_id(), reply.response)
                }
            }
        }
        fn late(
            &self,
            handle: SpawnRequestHandle,
            retain: impl FnOnce(
                &abi::spawn::SpawnResponseV2,
                Option<&abi::spawn::SpawnResponseV2>,
            ) -> bool,
        ) -> bool {
            let mut observed = false;
            let _ = spawn::spawn_take_tracked_late_response(handle, |late| {
                observed = true;
                retain(&late.response, late.conflicting_response.as_ref())
            });
            observed
        }
        fn drain(&self, consume: impl FnMut(&[u8])) -> bool {
            self.output.drain_one(consume)
        }
        fn empty(&self) -> bool {
            self.output.is_empty()
        }
        fn loss(&self) -> u32 {
            self.output.loss_count()
        }
        fn authorize_workspace(&self, pid: u32) -> Result<(), i32> {
            // Only the fixed, explicitly selected self-host observation with a
            // checked spawn response can request a grant for its own child.
            if self.terminal {
                return Ok(());
            }
            let bytes = match option_env!("HELLO_WORLD_FEATURES") {
                Some(
                    "self-host-s3-probe" | "self-host-s2b-probe" | "self-host-s2b-candidate-probe",
                ) if option_env!("STORAGEOS_FEATURES") == Some("self-host-image-volume") => {
                    abi::linux_workspace::DISK_WORKSPACE_BYTES
                }
                Some("self-host-m0b-probe")
                    if option_env!("STORAGEOS_FEATURES") == Some("self-host-workspace-mount") =>
                {
                    abi::linux_workspace::DISK_WORKSPACE_BYTES
                }
                Some(
                    "self-host-s2a-probe" | "self-host-s2b-probe" | "self-host-s2b-candidate-probe",
                ) => abi::linux_workspace::MAX_TEMP_WORKSPACE_BYTES,
                Some("self-host-s1b-probe") => abi::linux_workspace::BUILD_HELPER_WORKSPACE_BYTES,
                Some("self-host-m0b-probe" | "self-host-s1a-probe" | "home-persist-probe") => {
                    abi::linux_workspace::DEFAULT_TEMP_WORKSPACE_BYTES
                }
                _ => return Ok(()),
            };
            kagiroi_rt::sys::syscall6(
                abi::syscall::SYS_EXO_LINUX_WORKSPACE_CHANNEL_V1,
                abi::linux_workspace::AUTHORIZE_CHILD as usize,
                pid as usize,
                bytes,
                if bytes == abi::linux_workspace::DISK_WORKSPACE_BYTES
                    || matches!(
                        option_env!("HELLO_WORLD_FEATURES"),
                        Some(
                            "self-host-s2a-probe"
                                | "self-host-s2b-probe"
                                | "self-host-s2b-candidate-probe"
                        )
                    )
                {
                    completion_timeout_ms() as usize
                } else {
                    0
                },
                0,
                0,
            )
            .map(|_| ())
            .map_err(|status| status.errno)
        }
        fn wait(&self, pid: u32) -> Result<Option<i32>, libos_common::Error> {
            uproc::wait(pid, true)
        }
        fn observe_exit_status(&self, pid: u32) -> Result<Option<i32>, libos_common::Error> {
            kagiroi_compat_rt::observe_exit_status(pid)
        }
        fn kill(&self, pid: u32) -> Result<(), ()> {
            uproc::kill(pid).map_err(|_| ())
        }
        fn consume_stdout(&self, observation: &mut Observation, bytes: &[u8]) {
            if !self.terminal
                && matches!(
                    option_env!("HELLO_WORLD_FEATURES"),
                    Some("self-host-s2b-probe" | "self-host-s2b-candidate-probe")
                )
            {
                let (trace, seq, pid) = (observation.trace, observation.req_seq, observation.pid);
                observation.consume_service_stdout(bytes, |offset, fragment| {
                    crate::trace::klog2::emit_self_host_service_output(
                        trace, seq, pid, offset, fragment,
                    )
                });
            } else {
                observation.append(bytes);
                if !self.terminal {
                    self.forward(bytes);
                }
            }
        }
        fn forward(&self, bytes: &[u8]) {
            let _ = crate::syscall::sys_write(1, bytes.as_ptr(), bytes.len());
        }
        fn completed(&self, observation: &Observation) -> bool {
            let Some(record) = observation.record() else {
                return false;
            };
            if *PROC_IPC_IMAGE.lock() == Some(observation.image_digest) {
                // The status was taken once above. A second take is recorded
                // as the Kernel answered it: the status is not there twice.
                let again = kagiroi_rt::sys::syscall6(
                    abi::syscall::SYS_EXO_WAIT,
                    observation.pid as usize,
                    1,
                    0,
                    0,
                    0,
                    0,
                );
                let edge = orchestratoros::client::proc_ipc_observation::reap_edge(
                    observation.req_seq,
                    observation.pid,
                    observation.exit.unwrap_or(i32::MIN),
                    match again {
                        Ok(status) => status as i32,
                        Err(status) => -(status.errno as i32),
                    },
                );
                crate::trace::klog2::emit_app_effect_observed(
                    edge.line_seq,
                    edge.effect_code,
                    edge.status_code,
                    edge.target_entity_id,
                    edge.flags,
                );
            }
            if !crate::trace::klog2::emit_hello_world_process_observed(&record) {
                return false;
            }
            #[cfg(feature = "bignum-probe-capture")]
            retain_add_probe(&record);
            if self.terminal {
                return true;
            }
            crate::framebuffer::write_str(&alloc::format!(
                "[hello_world] pid={} exit={} bytes={} image={:02x}{:02x}{:02x}{:02x}...\n",
                observation.pid,
                observation.exit.unwrap_or(-1),
                observation.output_len,
                observation.image_digest[0],
                observation.image_digest[1],
                observation.image_digest[2],
                observation.image_digest[3]
            ));
            true
        }
        fn blocked(&self, observation: &Observation) {
            #[cfg(feature = "bignum-probe-capture")]
            {
                let mut slot = ADD_PROBE.lock();
                if slot
                    .as_ref()
                    .is_some_and(|(trace, _, _)| *trace == observation.trace)
                    && let Some((_, nonce, _)) = slot.take()
                {
                    crate::serial_println!("[DAWN_TRIAL_SYNC] add-failed {nonce}");
                }
            }
            crate::trace::klog2::emit_app_effect_observed(
                observation.trace,
                0x484c_0004,
                observation.failure as u32,
                observation.pid,
                observation.output_len as u32 | (u32::from(observation.exit.is_some()) << 16),
            );
            if observation.workspace_errno != 0 {
                crate::trace::klog2::emit_app_effect_observed(
                    observation.trace,
                    0x484c_0007,
                    observation.workspace_errno as u32,
                    observation.pid,
                    0,
                );
            }
            if matches!(
                option_env!("HELLO_WORLD_FEATURES"),
                Some(
                    "self-host-s1a-probe"
                        | "self-host-s1b-probe"
                        | "self-host-s3-probe"
                        | "self-host-s2a-probe"
                        | "self-host-s2b-probe"
                        | "self-host-s2b-candidate-probe"
                )
            ) {
                crate::trace::klog2::emit_self_host_failed_prefix(
                    observation.trace,
                    observation.req_seq,
                    observation.pid,
                    observation.failure as u32,
                    &observation.output[..observation.output_len],
                );
            }
            if let Some(diagnostic) = observation.wait_failure_diagnostic {
                for edge in
                    diagnostic.edges(observation.trace, observation.req_seq, observation.pid)
                {
                    crate::trace::klog2::emit_app_effect_observed(
                        edge.line_seq,
                        edge.effect_code,
                        edge.status_code,
                        edge.target_entity_id,
                        edge.flags,
                    );
                }
            }
            // Preserve the failed phase through the same diagnostic stream.
            // A missing terminal must not be conflated with empty/lost output.
            crate::trace::klog2::emit_app_effect_observed(
                observation.output_len as u64,
                0x484c_0003,
                observation.exit.map_or(u32::MAX, |status| status as u32),
                observation.pid,
                u32::from(observation.failed)
                    | (u32::from(self.empty()) << 1)
                    | (self.loss().min(0x3fff_ffff) << 2),
            );
            if observation.pid != 0 {
                let _ = sample(observation.pid);
            }
            crate::trace::klog2::emit_hello_world_process_invalidated(
                observation.trace,
                observation.req_seq,
                observation.pid,
                observation.spawn_status,
                observation.spawn_reason,
            );
            if self.terminal {
                return;
            }
            crate::framebuffer::write_str(
                "[hello_world] process/output observation failed; cleanup retained\n",
            );
        }
    }
    pub(crate) fn start() -> bool {
        start_selected(&[], None).is_some()
    }
    /// The embedded process IPC app, observed like the hello: its PID, exit,
    /// image and output. Its parent's side of the exchange is OrchestratorOS's.
    pub(crate) fn start_proc_ipc() -> bool {
        let image = crate::runtime::tasks::PROC_IPC_DEMO_BIN;
        let Ok(image_digest) =
            ioos::kex::parse_kex(image).and_then(|image| image.verified_image_digest())
        else {
            return false;
        };
        *PROC_IPC_IMAGE.lock() = Some(image_digest);
        crate::runtime::tasks::proc_ipc_observation_spawn_request(&image_digest)
            .ok()
            .and_then(|payload| start_request(payload, image_digest, None))
            .is_some()
    }
    #[cfg(feature = "hello-hotload")]
    pub(crate) fn start_baseline() -> Option<u64> {
        #[cfg(feature = "hello-hotload")]
        {
            SELECTED.lock().take();
        }
        start_selected(&[], None)
    }
    fn start_selected(argv: &[&str], origin: Option<Origin>) -> Option<u64> {
        #[cfg(kagiroi_linux_hello_probe)]
        if origin.is_none() && argv.is_empty() {
            use sha2::{Digest, Sha256};
            let elf = include_bytes!(concat!(env!("OUT_DIR"), "/linux-hello-probe.elf"));
            let digest = Sha256::digest(elf).into();
            let payload =
                crate::runtime::tasks::hello_candidate_spawn_request(elf, &digest, argv).ok()?;
            return start_request(payload, digest, origin);
        }
        #[cfg(feature = "hello-hotload")]
        {
            let selected = SELECTED.lock();
            if let Some(candidate) = selected.as_ref() {
                let payload = crate::runtime::tasks::hello_candidate_spawn_request(
                    &candidate.elf,
                    &candidate.digest,
                    argv,
                )
                .ok()?;
                let digest = candidate.digest;
                drop(selected);
                return start_request(payload, digest, origin);
            }
        }
        let Ok(image_digest) =
            ioos::kex::parse_kex(HELLO_BIN).and_then(|image| image.verified_image_digest())
        else {
            return None;
        };
        let request = if origin.is_some() {
            crate::runtime::tasks::hello_terminal_spawn_request(&image_digest, argv)
        } else {
            hello_observation_spawn_request(&image_digest)
        };
        let Ok(payload) = request else {
            return None;
        };
        start_request(payload, image_digest, origin)
    }
    #[cfg(feature = "hello-hotload")]
    pub(crate) fn start_candidate(capsule: &[u8], expected: &[u8; 32]) -> Option<u64> {
        let (elf, image_digest) = candidate_image(capsule, expected)?;
        if elf != PINNED_CANDIDATE_ELF {
            return None;
        }
        let mut owned = alloc::vec::Vec::new();
        owned.try_reserve_exact(elf.len()).ok()?;
        owned.extend_from_slice(elf);
        {
            let mut selected = SELECTED.lock();
            if selected.is_some() {
                return None;
            }
            *selected = Some(SelectedCandidate {
                elf: owned,
                digest: image_digest,
            });
        }
        // Use the same selected-image entry as subsequent ordinary observations.
        start_selected(&[], None)
    }
    #[cfg(feature = "hello-hotload")]
    pub(crate) fn current_image_digest() -> Option<[u8; 32]> {
        if let Some(candidate) = SELECTED.lock().as_ref() {
            return Some(candidate.digest);
        }
        ioos::kex::parse_kex(HELLO_BIN)
            .ok()?
            .verified_image_digest()
            .ok()
    }
    #[cfg(feature = "hello-hotload")]
    pub(crate) fn selected_ordinary_request(
        argv: &[&str],
    ) -> Result<Option<alloc::vec::Vec<u8>>, libos_common::spawn_request::SpawnBuildError> {
        use abi::spawn::{EntryKind, ImageKind, IntegrityPolicy, RuntimeId, SandboxServiceKind};
        let selected = SELECTED.lock();
        let Some(candidate) = selected.as_ref() else {
            return Ok(None);
        };
        let mut builder = libos_common::spawn_request::SpawnRequestBuilder::new();
        builder
            .set_runtime(RuntimeId::LINUX)
            .set_entry_kind(EntryKind::LIBOS)
            .set_sandbox_service(SandboxServiceKind::USER)
            .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH)
            .set_integrity_hash(&candidate.digest)
            .set_image(ImageKind::ELF, &candidate.elf);
        for arg in argv {
            builder.add_arg(arg);
        }
        builder.build().map(Some)
    }
    #[cfg(feature = "hello-hotload")]
    pub(crate) fn poll(trace: u64) -> TrackedHelloPoll {
        STATES
            .lock()
            .iter()
            .find_map(|state| state.poll_trace(trace))
            .unwrap_or(TrackedHelloPoll::Invalid)
    }
    fn start_request(
        payload: alloc::vec::Vec<u8>,
        image_digest: [u8; 32],
        origin: Option<Origin>,
    ) -> Option<u64> {
        start_request_with(payload, image_digest, origin, |_| {})
    }
    fn start_request_with(
        payload: alloc::vec::Vec<u8>,
        image_digest: [u8; 32],
        origin: Option<Origin>,
        registered: impl FnOnce(u64),
    ) -> Option<u64> {
        tick(crate::orchestrator::monotonic_ms());
        let mut states = STATES.lock();
        let mut replies = REPLIES.lock();
        let index = states
            .iter()
            .zip(replies.iter())
            .position(|(state, reply)| state.available() && reply.is_none())?;
        let Some(sink) = OUTPUTS[index].begin_capture() else {
            return None;
        };
        let handle = spawn::spawn_reserve_tracked_handle();
        let Some(observation) = Observation::new(handle.trace_id(), image_digest) else {
            return None;
        };
        if spawn::spawn_enqueue_payload_tracked(
            handle,
            payload,
            "shell_hello_world",
            Some(SPAWN_TIMEOUT_MS),
            sink,
        )
        .is_err()
        {
            return None;
        }
        states[index].install(Active {
            handle,
            observation,
            deadline: crate::orchestrator::monotonic_ms().saturating_add(completion_timeout_ms()),
        });
        replies[index] = origin.map(|origin| Reply {
            trace: handle.trace_id(),
            origin,
        });
        registered(handle.trace_id());
        Some(handle.trace_id())
    }

    pub(crate) fn start_terminal(argv: &[&str]) -> bool {
        if !libos_common::spawn_policy::hello_terminal_argv(argv.iter().copied()) {
            return false;
        }
        if option_env!("HELLO_WORLD_FEATURES").is_some_and(|features| !features.is_empty()) {
            return false;
        }
        start_selected(argv, Some(launch_report::origin())).is_some()
    }

    /// A hello result fits a single terminal write. Keep its observation slot
    /// until the origin has room or that terminal generation has ended.
    pub(crate) fn terminal_output(out: &mut LateOutput<'_>) {
        for index in 0..OUTPUTS.len() {
            let Some(reply) = REPLIES.lock()[index] else {
                continue;
            };
            let record = {
                let states = STATES.lock();
                let state = &states[index];
                if state.blocked {
                    None
                } else if let Some(record) =
                    state.completed.as_ref().filter(|r| r.trace == reply.trace)
                {
                    Some((record.output, record.output_len))
                } else {
                    continue;
                }
            };
            if crate::pty::is_open(reply.origin.session, reply.origin.generation) {
                let bytes = match &record {
                    Some((bytes, len)) => &bytes[..*len],
                    None => b"hello_world: child output unavailable\n".as_slice(),
                };
                if out.room(reply.origin) < bytes.len()
                    || out.write(reply.origin, bytes) != bytes.len()
                {
                    continue;
                }
            }
            REPLIES.lock()[index] = None;
        }
    }
    pub(crate) fn tick(now_ms: u64) {
        let mut states = STATES.lock();
        let mut dispatch = [None; 2];
        let terminal = REPLIES.lock().map(|r| r.is_some());
        for (index, ((state, output), candidate)) in states
            .iter_mut()
            .zip(&OUTPUTS)
            .zip(&mut dispatch)
            .enumerate()
        {
            state.tick(
                &GuestBackend {
                    output,
                    terminal: terminal[index],
                },
                now_ms,
            );
            *candidate = state.take_dispatch_candidate();
        }
        drop(states);
        for pid in dispatch.into_iter().flatten() {
            dispatch_initial_if_dormant(pid);
        }
    }

    fn sample(pid: u32) -> Option<abi::proc::ProcStatEntryV1> {
        let mut entries = [abi::proc::ProcStatEntryV1::default(); 32];
        let observed = ioos::sched::proc_stats(&mut entries).and_then(|(_, count)| {
            let mut matching = entries.iter().take(count).filter(|entry| entry.pid == pid);
            let first = matching.next().copied()?;
            matching.next().is_none().then_some(first)
        });
        crate::trace::klog2::emit_app_effect_observed(
            observed.map_or(0, |entry| entry.last_run_tick),
            0x484c_0001,
            u32::from(observed.is_some()),
            pid,
            observed.map_or(u32::MAX, |entry| entry.state as u32),
        );
        crate::trace::klog2::request_artifact_stream_snapshot_freeze();
        observed
    }

    pub(crate) fn dispatch_initial_if_dormant(pid: u32) {
        use crate::runtime::progress;
        let Some(before) = sample(pid) else {
            return;
        };
        if !needs_initial_dispatch(before.state, before.last_run_tick) {
            return;
        }
        let result = progress::try_progress_now(
            progress::ProgressTarget::RawPid(pid),
            progress::ProgressAction::RuntimeBootstrap { budget: 1 },
            0,
            progress::ProgressReason::OrchestratorSpawn,
            "hello_initial_dispatch",
        );
        let status = match result {
            progress::ProgressResult::Progressed => 0,
            progress::ProgressResult::Deferred(_) => 1,
            progress::ProgressResult::Backpressured(_) => 2,
            progress::ProgressResult::Rejected(_) => 3,
            progress::ProgressResult::Error(_) => 4,
        };
        crate::trace::klog2::emit_app_effect_observed(pid as u64, 0x484c_0002, status, pid, 0);
        let _ = sample(pid);
    }
}
#[cfg(all(target_os = "none", feature = "bignum-probe-capture"))]
pub(crate) use runtime::add_probe;
#[cfg(all(target_os = "none", feature = "hello-hotload"))]
pub(crate) use runtime::{
    current_image_digest, poll, selected_ordinary_request, start_baseline, start_candidate,
};
#[cfg(target_os = "none")]
pub(crate) use runtime::{
    dispatch_initial_if_dormant, start, start_proc_ipc, start_terminal, terminal_output, tick,
};

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn candidate_capsule_requires_exact_service_body_digest_and_canonical_extent() {
        use abi::dev_hotload::*;
        use sha2::{Digest, Sha256};
        let elf = b"\x7fELFfixed-candidate-posture-fixture";
        let offset = (DEV_HOTLOAD_HEADER_LEN + DEV_HOTLOAD_ENTRY_LEN) as usize;
        let header = DevHotloadHeaderV1 {
            magic: DEV_HOTLOAD_MAGIC,
            version: DEV_HOTLOAD_VERSION_V1,
            header_len: DEV_HOTLOAD_HEADER_LEN,
            flags: DEV_HOTLOAD_FLAG_STRICT,
            arch: DEV_HOTLOAD_ARCH_AARCH64,
            entry_count: 1,
            capsule_len: (offset + elf.len()) as u64,
            entries_offset: u64::from(DEV_HOTLOAD_HEADER_LEN),
            entries_len: u64::from(DEV_HOTLOAD_ENTRY_LEN),
            ..Default::default()
        };
        let entry = DevHotloadEntryV1 {
            service: DEV_HOTLOAD_SERVICE_HELLO_WORLD,
            image_kind: DEV_HOTLOAD_IMAGE_KIND_ELF,
            offset: offset as u64,
            bytes: elf.len() as u64,
            sha256: Sha256::digest(elf).into(),
            ..Default::default()
        };
        let mut capsule = vec![0; offset];
        write_dev_hotload_header(&header, &mut capsule).unwrap();
        write_dev_hotload_entry(&entry, &mut capsule[DEV_HOTLOAD_HEADER_LEN as usize..]).unwrap();
        capsule.extend_from_slice(elf);
        let hash = Sha256::digest(&capsule).into();
        assert_eq!(
            candidate_image(&capsule, &hash),
            Some((elf.as_slice(), entry.sha256))
        );
        assert!(candidate_image(&capsule, &[0; 32]).is_none());
        for case in 0..4 {
            let mut changed = capsule.clone();
            let mut entry = entry;
            let mut header = header;
            match case {
                0 => entry.service = DEV_HOTLOAD_SERVICE_DISPLAYOS,
                1 => entry.sha256 = [0; 32],
                2 => changed[offset + 5] ^= 1,
                3 => {
                    changed.push(0);
                    header.capsule_len += 1;
                }
                _ => unreachable!(),
            }
            write_dev_hotload_header(&header, &mut changed).unwrap();
            write_dev_hotload_entry(&entry, &mut changed[DEV_HOTLOAD_HEADER_LEN as usize..])
                .unwrap();
            // Even a coherently rehashed envelope cannot hide these violations.
            assert!(
                candidate_image(&changed, &Sha256::digest(&changed).into()).is_none(),
                "case {case}"
            );
        }
    }
    #[test]
    fn initial_dispatch_requires_exact_unrun_dormant_state() {
        use abi::proc::ProcStateV1;
        assert!(needs_initial_dispatch(ProcStateV1::Dormant, 0));
        assert!(!needs_initial_dispatch(ProcStateV1::Dormant, 1));
        assert!(!needs_initial_dispatch(ProcStateV1::Runnable, 0));
        assert!(!needs_initial_dispatch(ProcStateV1::Unknown, 0));
    }
    #[test]
    fn initial_dispatch_candidate_is_once_and_requires_tracked_live_child() {
        let mut state = State::<u64>::new();
        assert_eq!(state.take_dispatch_candidate(), None);
        let mut observed = Observation::new(TRACE, [1; 32]).unwrap();
        state.install(Active {
            handle: TRACE,
            observation: observed.clone(),
            deadline: 50,
        });
        assert_eq!(state.take_dispatch_candidate(), None);
        assert!(observed.spawned(TRACE, response()));
        state.active.as_mut().unwrap().observation = observed;
        assert_eq!(state.take_dispatch_candidate(), Some(response().pid));
        assert_eq!(state.take_dispatch_candidate(), None);
        state.active.as_mut().unwrap().observation.dispatch_checked = false;
        state.blocked = true;
        assert_eq!(state.take_dispatch_candidate(), None);
        state.blocked = false;
        state.active.as_mut().unwrap().observation.exited(0);
        assert_eq!(state.take_dispatch_candidate(), None);
    }
    const TRACE: u64 = abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 9;
    fn response() -> abi::spawn::SpawnResponseV2 {
        abi::spawn::SpawnResponseV2 {
            req_seq: 5,
            status: abi::spawn::SPAWN_RESP_STATUS_OK,
            pid: (1 << abi::proc::PID_INDEX_BITS_V1) | 7,
            ..Default::default()
        }
    }
    #[test]
    fn service_transfer_keeps_the_driver_receipt_and_emits_only_the_following_bytes() {
        let mut run = Observation::new(TRACE, [1; 32]).unwrap();
        run.pid = 4112;
        let mut receipt = [0u8; 212];
        receipt[..8].copy_from_slice(b"K237SUB2");
        receipt[32..36].copy_from_slice(&148u32.to_le_bytes());
        receipt[64..72].copy_from_slice(b"K237S2B\x02");
        let file = [0x55; 519];
        let mut stream = receipt.to_vec();
        stream.extend(file);
        let mut received = Vec::new();
        for part in stream.chunks(43) {
            run.consume_service_stdout(part, |offset, data| {
                assert_eq!(offset as usize, received.len());
                received.extend_from_slice(data);
                true
            });
        }
        assert_eq!(received, file);
        assert_eq!(run.output_len, receipt.len());
        assert_eq!(&run.output[..run.output_len], &receipt);
        run.consume_service_stdout(&[1], |_, _| false);
        assert_eq!(run.failure, ObservationFailure::EvidencePublication);
    }

    #[test]
    fn preserves_actual_bytes_and_waits_for_terminal_and_drain() {
        let mut run = Observation::new(TRACE, [1; 32]).unwrap();
        assert!(run.spawned(TRACE, response()));
        run.append(b"Hello ");
        run.append(b"world\n");
        assert_eq!(&run.output[..run.output_len], b"Hello world\n");
        assert!(!run.complete(true, 0));
        run.exited(0);
        assert!(!run.complete(false, 0));
        assert!(!run.complete(true, 1));
        assert!(run.complete(true, 0));
        assert_eq!(run.image_digest, [1; 32]);
    }
    #[test]
    fn response_mismatch_or_reserved_pid_never_establishes_a_child() {
        assert!(Observation::new(0, [0; 32]).is_none());
        for (trace, reply) in [
            (TRACE + 1, response()),
            (
                TRACE,
                abi::spawn::SpawnResponseV2 {
                    pid: 1,
                    ..response()
                },
            ),
            (
                TRACE,
                abi::spawn::SpawnResponseV2 {
                    req_seq: 0,
                    ..response()
                },
            ),
        ] {
            let mut run = Observation::new(TRACE, [1; 32]).unwrap();
            assert!(!run.spawned(trace, reply));
            assert_eq!(run.pid, 0);
            assert!(!run.complete(true, 0));
        }
    }
    #[test]
    fn overflow_and_duplicate_response_invalidate_completion() {
        let mut run = Observation::new(TRACE, [1; 32]).unwrap();
        assert!(run.spawned(TRACE, response()));
        run.append(&[7; OUTPUT_LIMIT + 1]);
        run.exited(0);
        assert_eq!(run.output_len, OUTPUT_LIMIT);
        assert!(!run.complete(true, 0));
        let mut duplicate = Observation::new(TRACE, [1; 32]).unwrap();
        assert!(duplicate.spawned(TRACE, response()));
        assert!(!duplicate.spawned(TRACE, response()));
        duplicate.exited(0);
        assert!(!duplicate.complete(true, 0));
    }

    #[test]
    fn rejected_spawn_preserves_transport_failure_without_claiming_a_child() {
        let mut observed = Observation::new(TRACE, [1; 32]).unwrap();
        let response = abi::spawn::SpawnResponseV2 {
            req_seq: 7,
            status: abi::spawn::SPAWN_RESP_STATUS_INVALID,
            reason: abi::spawn::SPAWN_REASON_BAD_REQUEST,
            pid: 0,
            ..Default::default()
        };
        assert!(!observed.spawned(TRACE, response));
        assert_eq!(
            (
                observed.req_seq,
                observed.spawn_status,
                observed.spawn_reason
            ),
            (7, response.status, response.reason)
        );
        assert_eq!(observed.pid, 0);
        assert!(observed.failed);
    }
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;
    struct Fake {
        response: RefCell<VecDeque<ResponsePoll>>,
        late: RefCell<
            Option<(
                abi::spawn::SpawnResponseV2,
                Option<abi::spawn::SpawnResponseV2>,
            )>,
        >,
        late_handle: Cell<Option<u64>>,
        output: RefCell<VecDeque<Vec<u8>>>,
        waits: RefCell<VecDeque<Result<Option<i32>, libos_common::Error>>>,
        observed_exit: Cell<Result<Option<i32>, libos_common::Error>>,
        observe_calls: RefCell<Vec<u32>>,
        loss: Cell<u32>,
        partial_record: Cell<bool>,
        kills: RefCell<Vec<u32>>,
        forwarded: RefCell<Vec<u8>>,
        completed: RefCell<Vec<Observation>>,
        response_calls: Cell<usize>,
        emit_failed: Cell<bool>,
        invalidated: RefCell<Vec<Observation>>,
    }
    impl Fake {
        fn new(reply: ResponsePoll) -> Self {
            Self {
                response: RefCell::new(VecDeque::from([reply])),
                late: RefCell::new(None),
                late_handle: Cell::new(None),
                output: RefCell::new(VecDeque::new()),
                waits: RefCell::new(VecDeque::new()),
                observed_exit: Cell::new(Ok(None)),
                observe_calls: RefCell::new(Vec::new()),
                loss: Cell::new(0),
                partial_record: Cell::new(false),
                kills: RefCell::new(Vec::new()),
                forwarded: RefCell::new(Vec::new()),
                completed: RefCell::new(Vec::new()),
                response_calls: Cell::new(0),
                emit_failed: Cell::new(false),
                invalidated: RefCell::new(Vec::new()),
            }
        }
    }
    impl Backend<u64> for Fake {
        fn response(&self, handle: u64) -> ResponsePoll {
            assert_eq!(handle, TRACE);
            self.response_calls.set(self.response_calls.get() + 1);
            self.response
                .borrow_mut()
                .pop_front()
                .unwrap_or(ResponsePoll::Pending)
        }
        fn late(
            &self,
            handle: u64,
            retain: impl FnOnce(
                &abi::spawn::SpawnResponseV2,
                Option<&abi::spawn::SpawnResponseV2>,
            ) -> bool,
        ) -> bool {
            if self
                .late_handle
                .get()
                .is_some_and(|expected| expected != handle)
            {
                return false;
            }
            let value = *self.late.borrow();
            if let Some((reply, conflict)) = value {
                if retain(&reply, conflict.as_ref()) {
                    self.late.borrow_mut().take();
                }
                true
            } else {
                false
            }
        }
        fn drain(&self, mut consume: impl FnMut(&[u8])) -> bool {
            let next = self.output.borrow_mut().pop_front();
            if let Some(bytes) = next {
                consume(&bytes);
                true
            } else {
                false
            }
        }
        fn loss(&self) -> u32 {
            self.loss.get()
        }
        fn empty(&self) -> bool {
            !self.partial_record.get() && self.output.borrow().is_empty()
        }
        fn wait(&self, pid: u32) -> Result<Option<i32>, libos_common::Error> {
            assert_eq!(pid, response().pid);
            self.waits.borrow_mut().pop_front().unwrap_or(Ok(None))
        }
        fn observe_exit_status(&self, pid: u32) -> Result<Option<i32>, libos_common::Error> {
            self.observe_calls.borrow_mut().push(pid);
            self.observed_exit.get()
        }
        fn kill(&self, pid: u32) -> Result<(), ()> {
            self.kills.borrow_mut().push(pid);
            Ok(())
        }
        fn forward(&self, bytes: &[u8]) {
            self.forwarded.borrow_mut().extend_from_slice(bytes);
        }
        fn completed(&self, observed: &Observation) -> bool {
            if self.emit_failed.get() {
                return false;
            }
            self.completed.borrow_mut().push(observed.clone());
            true
        }
        fn blocked(&self, value: &Observation) {
            self.invalidated.borrow_mut().push(value.clone());
        }
    }
    fn installed() -> State<u64> {
        let mut state = State::new();
        state.install(Active {
            handle: TRACE,
            observation: Observation::new(TRACE, [9; 32]).unwrap(),
            deadline: 10,
        });
        assert!(!state.available());
        state
    }
    #[test]
    fn replacing_completed_capture_retains_old_late_response_and_reap_custody() {
        let fake = Fake::new(ResponsePoll::Ready(TRACE, response()));
        fake.output.borrow_mut().push_back(b"done".to_vec());
        fake.waits.borrow_mut().push_back(Ok(Some(0)));
        let mut state = installed();
        state.tick(&fake, 0);
        state.tick(&fake, 1);
        assert!(state.available());
        state.install(Active {
            handle: TRACE + 1,
            observation: Observation::new(TRACE + 1, [8; 32]).unwrap(),
            deadline: 20,
        });
        fake.late_handle.set(Some(TRACE));
        *fake.late.borrow_mut() = Some((response(), None));
        fake.waits
            .borrow_mut()
            .push_back(Err(libos_common::Error::NotFound));
        state.tick(&fake, 2);
        assert!(state.blocked);
        assert!(fake.late.borrow().is_none());
        assert_eq!(
            fake.waits.borrow().len(),
            1,
            "old terminal was already reaped"
        );
        assert!(fake.kills.borrow().is_empty());
        assert!(
            fake.invalidated
                .borrow()
                .iter()
                .any(|event| event.trace == TRACE
                    && event.failure == ObservationFailure::LateResponse)
        );
        assert!(matches!(
            state.poll_trace(TRACE + 1),
            Some(TrackedHelloPoll::Invalid)
        ));
    }
    #[test]
    fn runtime_invalidation_preserves_wait_loss_publication_and_deadline_causes() {
        for reason in [
            ObservationFailure::Wait,
            ObservationFailure::OutputLoss,
            ObservationFailure::EvidencePublication,
            ObservationFailure::Deadline,
        ] {
            let fake = Fake::new(ResponsePoll::Ready(TRACE, response()));
            fake.output.borrow_mut().push_back(b"hello".to_vec());
            if reason == ObservationFailure::Wait {
                fake.waits
                    .borrow_mut()
                    .push_back(Err(libos_common::Error::NotFound));
            } else if reason == ObservationFailure::EvidencePublication {
                fake.waits.borrow_mut().push_back(Ok(Some(0)));
                fake.emit_failed.set(true);
            } else if reason == ObservationFailure::OutputLoss {
                fake.loss.set(1);
            }
            let mut state = installed();
            state.tick(&fake, 0);
            state.tick(&fake, 10);
            assert!(state.blocked);
            assert!(fake.completed.borrow().is_empty());
            let invalid = fake.invalidated.borrow();
            assert_eq!(invalid.len(), 1);
            assert_eq!(invalid[0].failure, reason);
            assert_eq!(invalid[0].pid, response().pid);
            assert_eq!(
                fake.observe_calls.borrow().len(),
                usize::from(reason == ObservationFailure::Wait)
            );
        }
    }
    #[test]
    fn wait_failure_observes_once_without_replacing_failure_or_consuming_terminal() {
        use libos_common::Error;
        for error in [
            Error::InvalidArgument,
            Error::PermissionDenied,
            Error::NotFound,
            Error::WouldBlock,
            Error::IOError,
        ] {
            for observed_exit in [
                Ok(None),
                Ok(Some(0)),
                Ok(Some(-7)),
                Err(Error::NotFound),
                Err(Error::PermissionDenied),
            ] {
                let fake = Fake::new(ResponsePoll::Ready(TRACE, response()));
                fake.waits.borrow_mut().push_back(Err(error));
                fake.observed_exit.set(observed_exit);
                let mut state = installed();
                state.tick(&fake, 0);
                // Existing cleanup can still consume the authoritative status.
                fake.waits.borrow_mut().push_back(Ok(Some(137)));
                state.tick(&fake, 1);
                state.tick(&fake, 2);
                assert!(state.blocked && !state.available());
                assert_eq!(*fake.observe_calls.borrow(), [response().pid]);
                assert!(fake.completed.borrow().is_empty());
                assert!(fake.kills.borrow().is_empty());
                let invalid = fake.invalidated.borrow();
                assert_eq!(invalid.len(), 1);
                assert_eq!(invalid[0].failure, ObservationFailure::Wait);
                assert_eq!(invalid[0].exit, None);
                assert_eq!(
                    invalid[0].wait_failure_diagnostic,
                    Some(WaitFailureDiagnostic {
                        error,
                        observed_exit
                    })
                );
                assert!(invalid[0].record().is_none());
            }
        }
    }
    #[test]
    fn wait_diagnostic_is_not_issued_for_an_earlier_failure_success_or_cleanup() {
        let fake = Fake::new(ResponsePoll::Ready(TRACE, response()));
        fake.output
            .borrow_mut()
            .push_back(vec![1; OUTPUT_LIMIT + 1]);
        fake.waits
            .borrow_mut()
            .push_back(Err(libos_common::Error::NotFound));
        let mut state = installed();
        state.tick(&fake, 0);
        fake.waits
            .borrow_mut()
            .push_back(Err(libos_common::Error::NotFound));
        state.tick(&fake, 1);
        assert_eq!(
            fake.invalidated.borrow()[0].failure,
            ObservationFailure::OutputOverflow
        );
        assert!(
            fake.invalidated.borrow()[0]
                .wait_failure_diagnostic
                .is_none()
        );
        assert!(fake.observe_calls.borrow().is_empty());

        let fake = Fake::new(ResponsePoll::Ready(TRACE, response()));
        fake.waits.borrow_mut().extend([Ok(None), Ok(Some(0))]);
        let mut state = installed();
        state.tick(&fake, 0);
        state.tick(&fake, 1);
        state.tick(&fake, 2);
        assert!(state.available());
        assert!(fake.observe_calls.borrow().is_empty());
    }
    #[test]
    fn wait_diagnostic_edges_retain_full_identity_and_explicit_libos_error_classes() {
        let req_seq = 0x8765_4321_1234_5678;
        for (observed_exit, outcome, observed_error, status) in [
            (Ok(None), 0, 0, 0),
            (Ok(Some(-7)), 1, 0, (-7i32) as u32),
            (Err(libos_common::Error::PermissionDenied), 2, 2, 0),
        ] {
            let edges = WaitFailureDiagnostic {
                error: libos_common::Error::NotFound,
                observed_exit,
            }
            .edges(TRACE, req_seq, response().pid);
            assert!(
                edges
                    .iter()
                    .all(|edge| edge.line_seq == TRACE && edge.target_entity_id == response().pid)
            );
            assert_eq!(edges[0].effect_code, 0x484c_0005);
            assert_eq!(
                u64::from(edges[0].status_code) | (u64::from(edges[0].flags) << 32),
                req_seq
            );
            assert_eq!(edges[1].effect_code, 0x484c_0006);
            assert_eq!(
                edges[1].status_code,
                3 | (outcome << 8) | (observed_error << 16)
            );
            assert_eq!(edges[1].flags, status);
        }
    }
    #[test]
    fn runtime_driver_waits_for_post_exit_drain_and_emits_exact_bytes_once() {
        let fake = Fake::new(ResponsePoll::Ready(TRACE, response()));
        fake.output.borrow_mut().push_back(b"first".to_vec());
        fake.waits.borrow_mut().push_back(Ok(Some(0)));
        let mut state = installed();
        state.tick(&fake, 0);
        assert!(fake.completed.borrow().is_empty());
        fake.output.borrow_mut().push_back(b"last".to_vec());
        state.tick(&fake, 1);
        state.tick(&fake, 2);
        assert!(state.available());
        assert_eq!(state.completed.as_ref().unwrap().output_len, 9);
        let completed = fake.completed.borrow();
        assert_eq!(completed.len(), 1);
        assert_eq!(
            &completed[0].output[..completed[0].output_len],
            b"firstlast"
        );
        assert_eq!(*fake.forwarded.borrow(), b"firstlast");
        assert!(fake.kills.borrow().is_empty());
    }
    #[test]
    fn hotload_poll_binds_trace_and_only_exposes_post_drain_observation() {
        let fake = Fake::new(ResponsePoll::Ready(TRACE, response()));
        fake.output.borrow_mut().push_back(b"actual".to_vec());
        fake.waits.borrow_mut().push_back(Ok(Some(0)));
        let mut state = installed();
        assert!(state.poll_trace(TRACE + 1).is_none());
        state.tick(&fake, 0);
        assert!(matches!(
            state.poll_trace(TRACE),
            Some(TrackedHelloPoll::Pending)
        ));
        fake.output.borrow_mut().push_back(b" bytes".to_vec());
        state.tick(&fake, 1);
        let Some(TrackedHelloPoll::Complete(record)) = state.poll_trace(TRACE) else {
            panic!("missing observed terminal");
        };
        assert_eq!(record.spawn_trace_id, TRACE);
        assert_eq!(record.spawn_req_seq, response().req_seq);
        assert_eq!(
            &record.output[..record.output_len as usize],
            b"actual bytes"
        );
        assert_eq!(record.exit_status, 0);
        assert_eq!(
            libos_common::trace::klog2::hello_world_observation_digest_v1(&record),
            Some(record.output_digest)
        );
        // A late conflicting response invalidates a previously observed result.
        *fake.late.borrow_mut() = Some((response(), None));
        state.tick(&fake, 2);
        assert!(matches!(
            state.poll_trace(TRACE),
            Some(TrackedHelloPoll::Invalid)
        ));
    }
    #[test]
    fn lost_response_never_restarts_or_reuses_the_capture() {
        let fake = Fake::new(ResponsePoll::Lost);
        let mut state = installed();
        state.tick(&fake, 0);
        state.tick(&fake, 1);
        assert!(!state.available());
        assert!(state.blocked);
        assert!(state.active.is_some());
        assert_eq!(fake.response_calls.get(), 1);
        assert!(fake.completed.borrow().is_empty());
    }

    #[test]
    fn failed_structured_emission_retains_reaped_child_and_actual_output() {
        let fake = Fake::new(ResponsePoll::Ready(TRACE, response()));
        fake.output.borrow_mut().push_back(b"hello".to_vec());
        fake.waits.borrow_mut().push_back(Ok(Some(0)));
        fake.emit_failed.set(true);
        let mut state = installed();
        state.tick(&fake, 0);
        state.tick(&fake, 1);
        state.tick(&fake, 2);
        assert!(state.blocked);
        assert!(!state.available());
        assert!(state.completed.is_none());
        assert_eq!(
            &state.active.as_ref().unwrap().observation.output[..5],
            b"hello"
        );
        assert!(fake.kills.borrow().is_empty());
    }

    #[test]
    fn incomplete_record_after_exit_is_not_an_empty_success() {
        let fake = Fake::new(ResponsePoll::Ready(TRACE, response()));
        fake.waits.borrow_mut().push_back(Ok(Some(0)));
        let mut state = installed();
        state.tick(&fake, 0);
        fake.partial_record.set(true);
        state.tick(&fake, 1);
        assert!(!state.available());
        assert!(fake.completed.borrow().is_empty());
        state.tick(&fake, 10);
        assert!(state.blocked);
        assert!(fake.completed.borrow().is_empty());
    }
    #[test]
    fn timeout_retains_pid_and_observes_cleanup_without_duplicate_signal() {
        let fake = Fake::new(ResponsePoll::Ready(TRACE, response()));
        let mut state = installed();
        state.tick(&fake, 0);
        state.tick(&fake, 10);
        state.tick(&fake, 11);
        state.tick(&fake, 12);
        assert_eq!(*fake.kills.borrow(), [response().pid]);
        fake.waits.borrow_mut().push_back(Ok(Some(137)));
        state.tick(&fake, 13);
        state.tick(&fake, 14);
        assert!(!state.available());
        assert!(fake.completed.borrow().is_empty());
        assert_eq!(*fake.kills.borrow(), [response().pid]);
    }
    #[test]
    fn refused_late_response_and_ring_loss_cannot_report_completion() {
        for corrupt_late in [false, true] {
            let fake = Fake::new(ResponsePoll::Ready(TRACE, response()));
            let mut state = installed();
            state.tick(&fake, 0);
            if corrupt_late {
                *fake.late.borrow_mut() = Some((
                    abi::spawn::SpawnResponseV2 {
                        req_seq: 0,
                        ..response()
                    },
                    None,
                ));
            } else {
                fake.loss.set(1);
            }
            state.tick(&fake, 1);
            assert!(state.blocked);
            assert!(!state.available());
            assert!(fake.completed.borrow().is_empty());
            if corrupt_late {
                assert!(fake.late.borrow().is_some());
            }
        }
    }
}
