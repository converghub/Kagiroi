use sha2::{Digest as GuestCommandDigest, Sha256 as GuestCommandSha256};

const GUEST_COMMAND_SPAWN_TIMEOUT_MS: u64 = 30_000;
const GUEST_COMMAND_VERSION_TIMEOUT_MS: u64 = 120_000;
const GUEST_COMMAND_BACKEND_TIMEOUT_MS: u64 = 360_000;
const GUEST_CODEX_TURN_TWO_CONTINUATION_TIMEOUT_MS_V1: u64 = 360_000;
const GUEST_COMMAND_BACKEND_JSONL_MAX_BYTES: usize = 256 * 1024;
const GUEST_COMMAND_BACKEND_JSONL_MAX_LINE_BYTES: usize = 64 * 1024;

#[derive(Clone, PartialEq, Eq)]
struct GuestCommandTurnBinding {
    task_id: [u8; 16],
    request_nonce: [u8; 16],
    turn: u8,
    prompt_digest: abi::proof::Digest256,
    resume_thread_id: Option<String>,
    previous_response_digest: Option<abi::proof::Digest256>,
}

impl GuestCommandTurnBinding {
    fn from_collaboration(
        collaboration: &libos_common::spawn_policy::OfficialCodexCollaborationTurn,
    ) -> Self {
        Self {
            task_id: collaboration.task_id(),
            request_nonce: collaboration.request_nonce(),
            turn: collaboration.turn(),
            prompt_digest: collaboration.prompt_digest(),
            resume_thread_id: collaboration.resume_thread_id().map(String::from),
            previous_response_digest: collaboration.previous_response_digest(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct GuestCommandIdentity {
    proof: libos_common::spawn_policy::OfficialCodexActualProofArgs,
    command_seq: u64,
}

impl GuestCommandIdentity {
    fn from_proof(
        proof: libos_common::spawn_policy::OfficialCodexActualProofArgs,
        command_seq: u64,
    ) -> Option<Self> {
        match (proof.command_kind, command_seq) {
            (abi::klog2::GUEST_COMMAND_KIND_VERSION, 1)
            | (abi::klog2::GUEST_COMMAND_KIND_BACKEND_EXEC, 2 | 3) => {}
            _ => return None,
        }
        Some(Self { proof, command_seq })
    }

    fn same_run(self, other: Self) -> bool {
        self.proof.run_id == other.proof.run_id
            && self.proof.source_generation == other.proof.source_generation
            && self.proof.challenge_digest == other.proof.challenge_digest
    }
}

struct GuestCommandRequest {
    identity: GuestCommandIdentity,
    payload: Vec<u8>,
    command_digest: abi::proof::Digest256,
    image_digest: abi::proof::Digest256,
    workspace_digest: abi::proof::Digest256,
    argv_count: u16,
    flags: u32,
    collaboration: Option<GuestCommandTurnBinding>,
    lifecycle_committed_receipt: Option<abi::proof::Digest256>,
    auth_projection_authorized: bool,
}

impl Drop for GuestCommandRequest {
    fn drop(&mut self) {
        for byte in self.payload.iter_mut() {
            unsafe { core::ptr::write_volatile(byte, 0) };
        }
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
        self.payload.clear();
    }
}

struct GuestCommandActive {
    request: GuestCommandRequest,
    handle: Option<crate::orchestrator::spawn::SpawnRequestHandle>,
    stdout_sink_capability: Option<abi::log::LogSinkCapabilityV1>,
    spawn_req_seq: u64,
    pid: u32,
    started_ms: u64,
    deadline_ms: u64,
    output_hasher: GuestCommandSha256,
    output_bytes: u64,
    output_chunks: u32,
    partial: [u8; abi::klog2::GUEST_COMMAND_OUTPUT_CHUNK_BYTES],
    partial_len: usize,
    exit_status: Option<i32>,
    structured_output: Option<Vec<u8>>,
    lifecycle: Option<GuestCodexLifecycleState>,
}

impl GuestCommandActive {
    fn new(request: GuestCommandRequest) -> Self {
        let captures_structured_output =
            request.identity.proof.command_kind == abi::klog2::GUEST_COMMAND_KIND_BACKEND_EXEC;
        let lifecycle = request.lifecycle_committed_receipt.map(|receipt| {
            GuestCodexLifecycleState::new(
                receipt,
                request
                    .collaboration
                    .as_ref()
                    .and_then(|binding| binding.resume_thread_id.clone()),
            )
        });
        let mut output_hasher = GuestCommandSha256::new();
        output_hasher.update(b"kagiroi.guest_command.output.v1\0");
        output_hasher.update(request.identity.proof.run_id.0);
        output_hasher.update(request.identity.command_seq.to_le_bytes());
        output_hasher.update(request.command_digest.0);
        Self {
            request,
            handle: None,
            stdout_sink_capability: None,
            spawn_req_seq: 0,
            pid: 0,
            started_ms: 0,
            deadline_ms: 0,
            output_hasher,
            output_bytes: 0,
            output_chunks: 0,
            partial: [0; abi::klog2::GUEST_COMMAND_OUTPUT_CHUNK_BYTES],
            partial_len: 0,
            exit_status: None,
            structured_output: captures_structured_output.then(Vec::new),
            lifecycle,
        }
    }

    fn timeout_ms(&self) -> u64 {
        match self.request.identity.proof.command_kind {
            abi::klog2::GUEST_COMMAND_KIND_VERSION => GUEST_COMMAND_VERSION_TIMEOUT_MS,
            _ => GUEST_COMMAND_BACKEND_TIMEOUT_MS,
        }
    }

    fn output_digest(&self) -> abi::proof::Digest256 {
        digest256(self.output_hasher.clone().finalize())
    }
}

struct GuestCodexTurnReceipt {
    thread_id: String,
    agent_message_digest: abi::proof::Digest256,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct GuestCodexLifecycleObservation {
    transition: abi::klog2::GuestCodexTaskLifecycleTransitionV1,
    response_digest: abi::proof::Digest256,
}

struct GuestCodexStreamingParser {
    expected_thread_id: Option<String>,
    line: Vec<u8>,
    phase: u8,
    thread_id: Option<String>,
    agent_message_digest: Option<abi::proof::Digest256>,
    event_count: usize,
}

impl GuestCodexStreamingParser {
    fn new(expected_thread_id: Option<String>) -> Self {
        Self {
            expected_thread_id,
            line: Vec::new(),
            phase: 0,
            thread_id: None,
            agent_message_digest: None,
            event_count: 0,
        }
    }
}

struct GuestCodexLifecycleState {
    previous_transition_receipt: abi::proof::Digest256,
    next_transition: u16,
    parser: GuestCodexStreamingParser,
}

impl GuestCodexLifecycleState {
    fn new(committed_receipt: abi::proof::Digest256, expected_thread_id: Option<String>) -> Self {
        Self {
            previous_transition_receipt: committed_receipt,
            next_transition: abi::klog2::GuestCodexTaskLifecycleTransitionV1::TaskAccepted as u16,
            parser: GuestCodexStreamingParser::new(expected_thread_id),
        }
    }

    fn emit_observation(
        &mut self,
        request: &GuestCommandRequest,
        observation: GuestCodexLifecycleObservation,
    ) -> bool {
        if observation.transition as u16 != self.next_transition {
            return false;
        }
        let Some(receipt) = emit_guest_codex_lifecycle_transition(
            request,
            observation.transition,
            observation.response_digest,
            self.previous_transition_receipt,
        ) else {
            return false;
        };
        self.previous_transition_receipt = receipt;
        self.next_transition = self.next_transition.saturating_add(1);
        true
    }
}

struct GuestCodexTurnOneComplete {
    identity: GuestCommandIdentity,
    image_digest: abi::proof::Digest256,
    workspace_digest: abi::proof::Digest256,
    task_id: [u8; 16],
    request_nonce: [u8; 16],
    thread_id: String,
    response_digest: abi::proof::Digest256,
    auth_projection_authorized: bool,
    continuation_deadline_ms: u64,
}

struct GuestCommandExecutorState {
    active: Option<GuestCommandActive>,
    queued_backend: Option<GuestCommandRequest>,
    version_complete: Option<GuestCommandIdentity>,
    turn_one_complete: Option<GuestCodexTurnOneComplete>,
    turn_two_complete: Option<GuestCodexTurnReceipt>,
    late_cleanup_handle: Option<crate::orchestrator::spawn::SpawnRequestHandle>,
    child_cleanup: owned_child_cleanup::OwnedChildCleanup,
    invalidated: bool,
}

impl GuestCommandExecutorState {
    const fn new() -> Self {
        Self {
            active: None,
            queued_backend: None,
            version_complete: None,
            turn_one_complete: None,
            turn_two_complete: None,
            late_cleanup_handle: None,
            child_cleanup: owned_child_cleanup::OwnedChildCleanup::new(),
            invalidated: false,
        }
    }
}

static GUEST_COMMAND_EXECUTOR: Mutex<GuestCommandExecutorState> =
    Mutex::new(GuestCommandExecutorState::new());

fn digest256(bytes: impl AsRef<[u8]>) -> abi::proof::Digest256 {
    let bytes = bytes.as_ref();
    let mut out = [0u8; 32];
    out.copy_from_slice(bytes);
    abi::proof::Digest256::from_bytes(out)
}

fn digest_len_prefixed(hasher: &mut GuestCommandSha256, value: &[u8]) {
    hasher.update((value.len() as u64).to_le_bytes());
    hasher.update(value);
}

fn workspace_digest(cwd: &str) -> abi::proof::Digest256 {
    libos_common::spawn_policy::guest_command_workspace_digest(cwd)
}

fn command_digest(
    command_kind: u16,
    image_digest: abi::proof::Digest256,
    path: &str,
    cwd: &str,
    argv: &[&str],
    collaboration: Option<&libos_common::spawn_policy::OfficialCodexCollaborationTurn>,
) -> abi::proof::Digest256 {
    match collaboration {
        Some(collaboration) => libos_common::spawn_policy::guest_command_collaboration_plan_digest(
            command_kind,
            image_digest,
            path,
            cwd,
            argv,
            collaboration,
        ),
        None => libos_common::spawn_policy::guest_command_plan_digest(
            command_kind,
            image_digest,
            path,
            cwd,
            argv,
        ),
    }
}

fn exact_guest_command_argv(
    command_kind: u16,
    command_seq: u64,
    argv: &[&str],
    collaboration: Option<&libos_common::spawn_policy::OfficialCodexCollaborationTurn>,
) -> bool {
    match (command_kind, command_seq, collaboration) {
        (abi::klog2::GUEST_COMMAND_KIND_VERSION, 1, None) => argv == ["codex", "--version"],
        (abi::klog2::GUEST_COMMAND_KIND_BACKEND_EXEC, 2, None) => {
            argv == [
                "codex",
                "exec",
                "--skip-git-repo-check",
                "--ignore-user-config",
                "--json",
                "ping",
            ]
        }
        (abi::klog2::GUEST_COMMAND_KIND_BACKEND_EXEC, 2, Some(turn)) if turn.turn() == 1 => {
            argv.len() == 6
                && argv[..5]
                    == [
                        "codex",
                        "exec",
                        "--skip-git-repo-check",
                        "--ignore-user-config",
                        "--json",
                    ]
                && argv[5] == turn.prompt()
                && libos_common::spawn_policy::official_codex_collaboration_prompt_digest(argv[5])
                    == turn.prompt_digest()
        }
        (abi::klog2::GUEST_COMMAND_KIND_BACKEND_EXEC, 3, Some(turn)) if turn.turn() == 2 => {
            let Some(thread_id) = turn.resume_thread_id() else {
                return false;
            };
            argv.len() == 8
                && argv[..6]
                    == [
                        "codex",
                        "exec",
                        "--skip-git-repo-check",
                        "--ignore-user-config",
                        "--json",
                        "resume",
                    ]
                && argv[6] == thread_id
                && argv[7] == turn.prompt()
                && turn.previous_response_digest().is_some()
                && libos_common::spawn_policy::official_codex_collaboration_prompt_digest(argv[7])
                    == turn.prompt_digest()
        }
        _ => false,
    }
}

fn planned_payload(request: &GuestCommandRequest) -> abi::klog2::KlogGuestCommandPlannedV1 {
    abi::klog2::KlogGuestCommandPlannedV1 {
        run_id: request.identity.proof.run_id,
        source_generation: request.identity.proof.source_generation,
        challenge_digest: request.identity.proof.challenge_digest,
        command_digest: request.command_digest,
        image_digest: request.image_digest,
        workspace_digest: request.workspace_digest,
        command_seq: request.identity.command_seq,
        command_kind: request.identity.proof.command_kind,
        argv_count: request.argv_count,
        flags: request.flags,
    }
}

fn emit_planned(request: &GuestCommandRequest) -> bool {
    crate::trace::klog2::emit_guest_command_planned(&planned_payload(request))
}

fn guest_codex_lifecycle_payload(
    request: &GuestCommandRequest,
    transition: abi::klog2::GuestCodexTaskLifecycleTransitionV1,
    response_digest: abi::proof::Digest256,
    previous_transition_receipt: abi::proof::Digest256,
) -> Option<abi::klog2::KlogGuestCodexTaskLifecycleV1> {
    let collaboration = request.collaboration.as_ref()?;
    Some(abi::klog2::KlogGuestCodexTaskLifecycleV1 {
        run_id: request.identity.proof.run_id,
        source_generation: request.identity.proof.source_generation,
        challenge_digest: request.identity.proof.challenge_digest,
        command_seq: request.identity.command_seq,
        task_id: abi::proof::TraceId128::from_bytes(collaboration.task_id),
        request_nonce: abi::proof::TraceId128::from_bytes(collaboration.request_nonce),
        command_digest: request.command_digest,
        response_digest,
        previous_transition_receipt,
        receipt_digest: abi::proof::Digest256::zero(),
        transition: transition as u16,
        flags: 0,
        reserved: 0,
    })
}

fn guest_codex_lifecycle_receipt_digest(
    payload: &abi::klog2::KlogGuestCodexTaskLifecycleV1,
) -> abi::proof::Digest256 {
    let mut canonical = *payload;
    canonical.receipt_digest = abi::proof::Digest256::zero();
    let mut encoded = [0u8; core::mem::size_of::<abi::klog2::KlogGuestCodexTaskLifecycleV1>()];
    <abi::klog2::KlogGuestCodexTaskLifecycleV1 as libos_common::trace::klog2::KlogPod>::encode_le(
        &canonical,
        &mut encoded,
    );
    let mut hasher = GuestCommandSha256::new();
    hasher.update(b"kagiroi.guest_codex_task_lifecycle.receipt.v1\0");
    hasher.update(encoded);
    digest256(hasher.finalize())
}

fn emit_guest_codex_lifecycle_transition(
    request: &GuestCommandRequest,
    transition: abi::klog2::GuestCodexTaskLifecycleTransitionV1,
    response_digest: abi::proof::Digest256,
    previous_transition_receipt: abi::proof::Digest256,
) -> Option<abi::proof::Digest256> {
    let mut payload = guest_codex_lifecycle_payload(
        request,
        transition,
        response_digest,
        previous_transition_receipt,
    )?;
    payload.receipt_digest = guest_codex_lifecycle_receipt_digest(&payload);
    crate::trace::klog2::emit_guest_codex_task_lifecycle(&payload).then_some(payload.receipt_digest)
}

fn commit_guest_codex_lifecycle(request: &mut GuestCommandRequest) -> bool {
    let Some(collaboration) = request.collaboration.as_ref() else {
        return false;
    };
    let exact_turn = match request.identity.command_seq {
        2 => {
            collaboration.turn == 1
                && collaboration.resume_thread_id.is_none()
                && collaboration.previous_response_digest.is_none()
        }
        3 => {
            collaboration.turn == 2
                && collaboration.resume_thread_id.is_some()
                && collaboration.previous_response_digest.is_some()
        }
        _ => false,
    };
    if request.lifecycle_committed_receipt.is_some()
        || request.identity.proof.command_kind != abi::klog2::GUEST_COMMAND_KIND_BACKEND_EXEC
        || !exact_turn
    {
        return false;
    }
    let Some(receipt) = emit_guest_codex_lifecycle_transition(
        request,
        abi::klog2::GuestCodexTaskLifecycleTransitionV1::TaskRequestCommitted,
        abi::proof::Digest256::zero(),
        abi::proof::Digest256::zero(),
    ) else {
        return false;
    };
    request.lifecycle_committed_receipt = Some(receipt);
    true
}

fn guest_codex_auth_turn_one_gate(
    request: &GuestCommandRequest,
) -> Option<GuestCodexAuthTurnOneGateV1> {
    let collaboration = request.collaboration.as_ref()?;
    (request.identity.command_seq == 2 && collaboration.turn == 1).then_some(
        GuestCodexAuthTurnOneGateV1 {
            run_id: request.identity.proof.run_id.0,
            source_generation: *request.identity.proof.source_generation.as_bytes(),
            challenge: *request.identity.proof.challenge_digest.as_bytes(),
            task_id: collaboration.task_id,
            request_nonce: collaboration.request_nonce,
        },
    )
}

fn guest_codex_auth_turn_two_gate(
    request: &GuestCommandRequest,
) -> Option<GuestCodexAuthTurnTwoGateV1> {
    let collaboration = request.collaboration.as_ref()?;
    (request.identity.command_seq == 3 && collaboration.turn == 2).then_some(
        GuestCodexAuthTurnTwoGateV1 {
            run_id: request.identity.proof.run_id.0,
            task_id: collaboration.task_id,
            request_nonce: collaboration.request_nonce,
        },
    )
}

fn guest_codex_auth_terminal_gate(
    request: &GuestCommandRequest,
) -> Option<GuestCodexAuthTerminalGateV1> {
    let collaboration = request.collaboration.as_ref()?;
    Some(GuestCodexAuthTerminalGateV1 {
        run_id: request.identity.proof.run_id.0,
        task_id: collaboration.task_id,
        request_nonce: collaboration.request_nonce,
    })
}

type GuestCodexAuthCommandAdmissionInvalidatorV1 =
    fn(GuestCodexAuthCommandGateInvalidationV1) -> Result<(), GuestCodexAuthCommandGateErrorV1>;
type GuestCodexAuthCommandAdmissionProjectionProbeV1 = fn() -> bool;

#[cfg(test)]
fn guest_codex_auth_projection_armed_for_admission_test_v1() -> bool {
    true
}

#[cfg(test)]
fn guest_codex_auth_projection_unarmed_for_admission_test_v1() -> bool {
    false
}

/// Linear custody for one proof-bearing collaboration command while it is
/// still being admitted.  An armed projection must not remain installed when
/// shell parsing, product gating, payload construction, or executor admission
/// returns early.  Only this module can transfer the custody after the exact
/// request has become executor-owned.
#[must_use = "dropping pre-admission custody invalidates an armed Codex auth projection"]
pub(crate) struct GuestCodexAuthCommandAdmissionCustodyV1 {
    custody_live: bool,
    invalidation_reason: GuestCodexAuthCommandGateInvalidationV1,
    invalidator: GuestCodexAuthCommandAdmissionInvalidatorV1,
    projection_armed: GuestCodexAuthCommandAdmissionProjectionProbeV1,
}

impl GuestCodexAuthCommandAdmissionCustodyV1 {
    pub(crate) fn arm_for_proof_bearing_collaboration_v1() -> Self {
        Self {
            custody_live: true,
            invalidation_reason: GuestCodexAuthCommandGateInvalidationV1::Unavailable,
            invalidator: guest_codex_auth_projection_invalidate_command_gate_v1,
            projection_armed: guest_codex_auth_projection_is_armed_v1,
        }
    }

    pub(crate) fn projection_requires_immediate_transfer_v1(&self) -> bool {
        self.custody_live && (self.projection_armed)()
    }

    pub(crate) fn set_invalidation_reason_v1(
        &mut self,
        reason: GuestCodexAuthCommandGateInvalidationV1,
    ) {
        self.invalidation_reason = reason;
    }

    fn transfer_to_executor_v1(mut self) {
        self.custody_live = false;
    }

    #[cfg(test)]
    fn armed_for_test_v1(
        invalidation_reason: GuestCodexAuthCommandGateInvalidationV1,
        invalidator: GuestCodexAuthCommandAdmissionInvalidatorV1,
        projection_armed: bool,
    ) -> Self {
        Self {
            custody_live: true,
            invalidation_reason,
            invalidator,
            projection_armed: if projection_armed {
                guest_codex_auth_projection_armed_for_admission_test_v1
            } else {
                guest_codex_auth_projection_unarmed_for_admission_test_v1
            },
        }
    }
}

impl Drop for GuestCodexAuthCommandAdmissionCustodyV1 {
    fn drop(&mut self) {
        if self.custody_live && (self.projection_armed)() {
            let _ = (self.invalidator)(self.invalidation_reason);
        }
        self.custody_live = false;
    }
}

/// `Some(false)` is the unchanged legacy/unarmed lane, `Some(true)` is one
/// exact successful projection authorization, and `None` is fail-closed.
fn authorize_guest_codex_auth_projection(request: &GuestCommandRequest) -> Option<bool> {
    if !guest_codex_auth_projection_is_armed_v1() {
        return Some(false);
    }
    match request.identity.command_seq {
        2 => {
            guest_codex_auth_projection_authorize_turn_one_v1(guest_codex_auth_turn_one_gate(
                request,
            )?)
            .ok()?;
        }
        3 => {
            guest_codex_auth_projection_authorize_turn_two_v1(guest_codex_auth_turn_two_gate(
                request,
            )?)
            .ok()?;
        }
        _ => return None,
    }
    Some(true)
}

fn guest_codex_auth_projection_authorization_matches_phase(
    authorized: bool,
    armed: bool,
    phase: GuestCodexAuthProjectionPhaseV1,
) -> bool {
    if authorized {
        armed && phase == GuestCodexAuthProjectionPhaseV1::Installed
    } else {
        !armed && phase == GuestCodexAuthProjectionPhaseV1::Waiting
    }
}

fn guest_codex_auth_projection_authorization_still_valid(request: &GuestCommandRequest) -> bool {
    if request.collaboration.is_none() {
        return true;
    }
    guest_codex_auth_projection_authorization_matches_phase(
        request.auth_projection_authorized,
        guest_codex_auth_projection_is_armed_v1(),
        guest_codex_auth_projection_observation_v1().phase,
    )
}

fn revoke_guest_codex_auth_projection(request: &GuestCommandRequest) -> bool {
    if !request.auth_projection_authorized {
        return true;
    }
    guest_codex_auth_terminal_gate(request)
        .is_some_and(|gate| guest_codex_auth_projection_revoke_after_terminal_v1(gate).is_ok())
}

fn guest_codex_auth_terminal_gate_from_state(
    state: &GuestCommandExecutorState,
) -> Option<GuestCodexAuthTerminalGateV1> {
    state
        .active
        .as_ref()
        .map(|active| &active.request)
        .filter(|request| request.auth_projection_authorized)
        .and_then(guest_codex_auth_terminal_gate)
        .or_else(|| {
            state
                .queued_backend
                .as_ref()
                .filter(|request| request.auth_projection_authorized)
                .and_then(guest_codex_auth_terminal_gate)
        })
        .or_else(|| {
            state.turn_one_complete.as_ref().and_then(|turn_one| {
                turn_one
                    .auth_projection_authorized
                    .then_some(GuestCodexAuthTerminalGateV1 {
                        run_id: turn_one.identity.proof.run_id.0,
                        task_id: turn_one.task_id,
                        request_nonce: turn_one.request_nonce,
                    })
            })
        })
}

fn invalidate_guest_codex_collaboration_gate(
    state: &mut GuestCommandExecutorState,
    auth_reason: GuestCodexAuthCommandGateInvalidationV1,
) {
    // This helper is used only by pre-active admission paths.  Invalidate the
    // command gate before generic executor cleanup can interpret an admitted
    // identity as a successful terminal revocation.
    if guest_codex_auth_projection_is_armed_v1() {
        let _ = guest_codex_auth_projection_invalidate_command_gate_v1(auth_reason);
    }
    if state.active.is_none() {
        state.queued_backend = None;
        state.version_complete = None;
        state.turn_one_complete = None;
        state.turn_two_complete = None;
        state.invalidated = true;
        crate::trace::klog2::invalidate_guest_command_artifact_stream();
        return;
    }
    invalidate_active(state, abi::klog2::ReasonCode::GuestCommandSequenceInvalid);
}

fn emit_linux_compat_provenance(request: &GuestCommandRequest) -> bool {
    let Some(ready) = crate::shell::commands::codex_linux_compat_provenance() else {
        return false;
    };
    crate::trace::klog2::emit_guest_command_linux_compat_provenance(
        &abi::klog2::KlogGuestCommandLinuxCompatProvenanceV1 {
            run_id: request.identity.proof.run_id,
            source_generation: request.identity.proof.source_generation,
            challenge_digest: request.identity.proof.challenge_digest,
            endpoint_role_digest: ready.descriptor.endpoint_role_digest,
            handoff_digest: ready.descriptor.handoff_digest,
            command_seq: request.identity.command_seq,
            ready_request_seq: ready.req_seq,
            binding_generation: ready.descriptor.binding_generation,
            linux_compat_pid: ready.pid,
            reserved: 0,
        },
    )
}

fn build_guest_command_request(
    proof: libos_common::spawn_policy::OfficialCodexActualProofArgs,
    command_seq: u64,
    collaboration: Option<&libos_common::spawn_policy::OfficialCodexCollaborationTurn>,
    path: &str,
    cwd: &str,
    argv: &[&str],
    image_digest: abi::proof::Digest256,
    payload: Vec<u8>,
) -> Option<GuestCommandRequest> {
    let identity = GuestCommandIdentity::from_proof(proof, command_seq)?;
    if cwd != libos_common::spawn_policy::OFFICIAL_CODEX_CLI_WORKSPACE_CWD
        || !libos_common::spawn_policy::official_codex_cli_path_allowed(path)
        || !exact_guest_command_argv(proof.command_kind, command_seq, argv, collaboration)
        || payload.is_empty()
    {
        return None;
    }
    let mut flags = abi::klog2::GUEST_COMMAND_FLAG_OFFICIAL_IMAGE
        | abi::klog2::GUEST_COMMAND_FLAG_WORKSPACE_BOUND
        | abi::klog2::GUEST_COMMAND_FLAG_COMBINED_STDOUT_STDERR
        | abi::klog2::GUEST_COMMAND_FLAG_STRICT_STDOUT_SINK_CAPABILITY;
    if proof.command_kind == abi::klog2::GUEST_COMMAND_KIND_BACKEND_EXEC {
        flags |= abi::klog2::GUEST_COMMAND_FLAG_VERSION_PRECEDED;
    }
    Some(GuestCommandRequest {
        identity,
        command_digest: command_digest(
            proof.command_kind,
            image_digest,
            path,
            cwd,
            argv,
            collaboration,
        ),
        image_digest,
        workspace_digest: workspace_digest(cwd),
        argv_count: argv.len().min(u16::MAX as usize) as u16,
        flags,
        payload,
        collaboration: collaboration.map(GuestCommandTurnBinding::from_collaboration),
        lifecycle_committed_receipt: None,
        auth_projection_authorized: false,
    })
}

fn exact_guest_command_sequence_pair(
    version: &GuestCommandRequest,
    backend: &GuestCommandRequest,
) -> bool {
    libos_common::spawn_policy::official_codex_actual_sequence_pair_allowed(
        version.identity.proof,
        backend.identity.proof,
    ) && version.identity.command_seq == 1
        && backend.identity.command_seq == 2
        && version.image_digest == backend.image_digest
        && version.workspace_digest == backend.workspace_digest
        && backend
            .collaboration
            .as_ref()
            .is_none_or(|collaboration| collaboration.turn == 1)
}

fn install_guest_command_sequence_state(
    state: &mut GuestCommandExecutorState,
    version: GuestCommandRequest,
    backend: GuestCommandRequest,
) -> bool {
    if state.invalidated
        || state.active.is_some()
        || state.queued_backend.is_some()
        || state.version_complete.is_some()
        || state.turn_one_complete.is_some()
        || state.turn_two_complete.is_some()
        || !exact_guest_command_sequence_pair(&version, &backend)
    {
        return false;
    }
    state.active = Some(GuestCommandActive::new(version));
    state.queued_backend = Some(backend);
    true
}

/// Installs the exact version -> backend sequence from one proof-bearing shell
/// request. Both payloads and their shared identity are validated before the
/// existing executor mutex is mutated.
pub(crate) fn guest_command_enqueue_sequence(
    mut admission_custody: GuestCodexAuthCommandAdmissionCustodyV1,
    proof: libos_common::spawn_policy::OfficialCodexActualProofArgs,
    collaboration: libos_common::spawn_policy::OfficialCodexCollaborationTurn,
    path: &str,
    cwd: &str,
    version_argv: &[&str],
    backend_argv: &[&str],
    image_digest: [u8; 32],
    version_payload: Vec<u8>,
    backend_payload: Vec<u8>,
) -> bool {
    if !libos_common::spawn_policy::official_codex_collaboration_proof_allowed(
        proof,
        &collaboration,
    ) || collaboration.turn() != 1
    {
        admission_custody
            .set_invalidation_reason_v1(GuestCodexAuthCommandGateInvalidationV1::Mismatch);
        let mut state = GUEST_COMMAND_EXECUTOR.lock();
        invalidate_guest_codex_collaboration_gate(
            &mut state,
            GuestCodexAuthCommandGateInvalidationV1::Mismatch,
        );
        return false;
    }
    let image_digest = abi::proof::Digest256::from_bytes(image_digest);
    let Some(version) = build_guest_command_request(
        proof,
        1,
        None,
        path,
        cwd,
        version_argv,
        image_digest,
        version_payload,
    ) else {
        let mut state = GUEST_COMMAND_EXECUTOR.lock();
        invalidate_guest_codex_collaboration_gate(
            &mut state,
            GuestCodexAuthCommandGateInvalidationV1::Unavailable,
        );
        return false;
    };
    let backend_proof = libos_common::spawn_policy::OfficialCodexActualProofArgs {
        command_kind: abi::klog2::GUEST_COMMAND_KIND_BACKEND_EXEC,
        followup_kind: None,
        ..proof
    };
    let Some(mut backend) = build_guest_command_request(
        backend_proof,
        2,
        Some(&collaboration),
        path,
        cwd,
        backend_argv,
        image_digest,
        backend_payload,
    ) else {
        let mut state = GUEST_COMMAND_EXECUTOR.lock();
        invalidate_guest_codex_collaboration_gate(
            &mut state,
            GuestCodexAuthCommandGateInvalidationV1::Unavailable,
        );
        return false;
    };
    if !exact_guest_command_sequence_pair(&version, &backend) {
        admission_custody
            .set_invalidation_reason_v1(GuestCodexAuthCommandGateInvalidationV1::Mismatch);
        let mut state = GUEST_COMMAND_EXECUTOR.lock();
        invalidate_guest_codex_collaboration_gate(
            &mut state,
            GuestCodexAuthCommandGateInvalidationV1::Mismatch,
        );
        return false;
    }

    let mut state = GUEST_COMMAND_EXECUTOR.lock();
    if state.invalidated
        || state.active.is_some()
        || state.queued_backend.is_some()
        || state.version_complete.is_some()
        || state.turn_one_complete.is_some()
        || state.turn_two_complete.is_some()
    {
        admission_custody
            .set_invalidation_reason_v1(GuestCodexAuthCommandGateInvalidationV1::Replay);
        invalidate_guest_codex_collaboration_gate(
            &mut state,
            GuestCodexAuthCommandGateInvalidationV1::Replay,
        );
        return false;
    }
    let Some(auth_projection_authorized) = authorize_guest_codex_auth_projection(&backend) else {
        invalidate_guest_codex_collaboration_gate(
            &mut state,
            GuestCodexAuthCommandGateInvalidationV1::Unavailable,
        );
        return false;
    };
    backend.auth_projection_authorized = auth_projection_authorized;
    if !emit_linux_compat_provenance(&version) {
        state.active = Some(GuestCommandActive::new(version));
        state.queued_backend = Some(backend);
        invalidate_guest_codex_collaboration_gate(
            &mut state,
            GuestCodexAuthCommandGateInvalidationV1::Unavailable,
        );
        return false;
    }
    if !emit_planned(&version) {
        state.active = Some(GuestCommandActive::new(version));
        state.queued_backend = Some(backend);
        invalidate_guest_codex_collaboration_gate(
            &mut state,
            GuestCodexAuthCommandGateInvalidationV1::Unavailable,
        );
        return false;
    }
    if !install_guest_command_sequence_state(&mut state, version, backend) {
        admission_custody
            .set_invalidation_reason_v1(GuestCodexAuthCommandGateInvalidationV1::Replay);
        invalidate_guest_codex_collaboration_gate(
            &mut state,
            GuestCodexAuthCommandGateInvalidationV1::Replay,
        );
        return false;
    }
    admission_custody.transfer_to_executor_v1();
    true
}

/// Preserves the existing bounded version -> fixed `ping` diagnostic sequence.
/// This lane has no collaboration identity and is accepted only while the
/// guest auth projection has never been armed.
pub(crate) fn guest_command_enqueue_legacy_sequence(
    proof: libos_common::spawn_policy::OfficialCodexActualProofArgs,
    path: &str,
    cwd: &str,
    version_argv: &[&str],
    backend_argv: &[&str],
    image_digest: [u8; 32],
    version_payload: Vec<u8>,
    backend_payload: Vec<u8>,
) -> bool {
    if guest_codex_auth_projection_is_armed_v1() {
        let mut state = GUEST_COMMAND_EXECUTOR.lock();
        invalidate_guest_codex_collaboration_gate(
            &mut state,
            GuestCodexAuthCommandGateInvalidationV1::Unavailable,
        );
        return false;
    }
    if proof.command_kind != abi::klog2::GUEST_COMMAND_KIND_VERSION
        || proof.followup_kind != Some(abi::klog2::GUEST_COMMAND_KIND_BACKEND_EXEC)
    {
        return false;
    }
    let image_digest = abi::proof::Digest256::from_bytes(image_digest);
    let Some(version) = build_guest_command_request(
        proof,
        1,
        None,
        path,
        cwd,
        version_argv,
        image_digest,
        version_payload,
    ) else {
        return false;
    };
    let backend_proof = libos_common::spawn_policy::OfficialCodexActualProofArgs {
        command_kind: abi::klog2::GUEST_COMMAND_KIND_BACKEND_EXEC,
        followup_kind: None,
        ..proof
    };
    let Some(backend) = build_guest_command_request(
        backend_proof,
        2,
        None,
        path,
        cwd,
        backend_argv,
        image_digest,
        backend_payload,
    ) else {
        return false;
    };
    if !exact_guest_command_sequence_pair(&version, &backend) {
        return false;
    }
    let mut state = GUEST_COMMAND_EXECUTOR.lock();
    if state.invalidated
        || state.active.is_some()
        || state.queued_backend.is_some()
        || state.version_complete.is_some()
        || state.turn_one_complete.is_some()
        || state.turn_two_complete.is_some()
        || !emit_linux_compat_provenance(&version)
        || !emit_planned(&version)
    {
        return false;
    }
    install_guest_command_sequence_state(&mut state, version, backend)
}

/// Accepts the exact standalone version command. The two-turn collaboration
/// path uses the sequence and resume entry points below.
pub(crate) fn guest_command_enqueue(
    proof: libos_common::spawn_policy::OfficialCodexActualProofArgs,
    path: &str,
    cwd: &str,
    argv: &[&str],
    image_digest: [u8; 32],
    payload: Vec<u8>,
) -> bool {
    if guest_codex_auth_projection_is_armed_v1() {
        let mut state = GUEST_COMMAND_EXECUTOR.lock();
        invalidate_guest_codex_collaboration_gate(
            &mut state,
            GuestCodexAuthCommandGateInvalidationV1::Unavailable,
        );
        return false;
    }
    if proof.command_kind != abi::klog2::GUEST_COMMAND_KIND_VERSION || proof.followup_kind.is_some()
    {
        return false;
    }
    let image_digest = abi::proof::Digest256::from_bytes(image_digest);
    let Some(request) =
        build_guest_command_request(proof, 1, None, path, cwd, argv, image_digest, payload)
    else {
        return false;
    };
    let mut state = GUEST_COMMAND_EXECUTOR.lock();
    if state.invalidated
        || state.active.is_some()
        || state.queued_backend.is_some()
        || state.version_complete.is_some()
        || state.turn_one_complete.is_some()
        || state.turn_two_complete.is_some()
        || !emit_linux_compat_provenance(&request)
        || !emit_planned(&request)
    {
        return false;
    }
    state.active = Some(GuestCommandActive::new(request));
    true
}

fn turn_two_request_matches(
    request: &GuestCommandRequest,
    turn_one: &GuestCodexTurnOneComplete,
) -> bool {
    request.collaboration.as_ref().is_some_and(|binding| {
        binding.turn == 2
            && binding.task_id == turn_one.task_id
            && binding.request_nonce != turn_one.request_nonce
            && binding.resume_thread_id.as_deref() == Some(turn_one.thread_id.as_str())
            && binding.previous_response_digest == Some(turn_one.response_digest)
    }) && request.identity.same_run(turn_one.identity)
        && request.image_digest == turn_one.image_digest
        && request.workspace_digest == turn_one.workspace_digest
}

fn guest_codex_auth_turn_two_continuation_expired(
    turn_one: Option<&GuestCodexTurnOneComplete>,
    now_ms: u64,
) -> bool {
    turn_one.is_some_and(|turn_one| {
        turn_one.auth_projection_authorized
            && turn_one.continuation_deadline_ms != 0
            && now_ms >= turn_one.continuation_deadline_ms
    })
}

fn guest_codex_turn_two_state_is_replay(state: &GuestCommandExecutorState) -> bool {
    state.invalidated
        || state.active.is_some()
        || state.queued_backend.is_some()
        || state.turn_two_complete.is_some()
}

fn retain_guest_codex_turn_one_timeout_tombstone(state: &mut GuestCommandExecutorState) {
    state.queued_backend = None;
    state.version_complete = None;
    // Retain the non-secret turn-one identity so a late exact turn-two command
    // is classified as Replay rather than becoming an unbound missing-state
    // failure. The projection capability remains solely in projection state.
    state.turn_two_complete = None;
    state.invalidated = true;
}

pub(crate) fn guest_command_turn_two_admission_is_replay_v1() -> bool {
    let now_ms = crate::orchestrator::monotonic_ms();
    let mut state = GUEST_COMMAND_EXECUTOR.lock();
    let _ = expire_guest_codex_turn_two_continuation_if_due(&mut state, now_ms);
    state.invalidated && state.active.is_none() && state.turn_one_complete.is_some()
}

fn invalidate_guest_codex_turn_two_continuation_timeout(state: &mut GuestCommandExecutorState) {
    if guest_codex_auth_projection_is_armed_v1() {
        let _ = guest_codex_auth_projection_invalidate_command_gate_v1(
            GuestCodexAuthCommandGateInvalidationV1::ContinuationTimedOut,
        );
    }
    retain_guest_codex_turn_one_timeout_tombstone(state);
    crate::trace::klog2::invalidate_guest_command_artifact_stream();
}

fn expire_guest_codex_turn_two_continuation_if_due(
    state: &mut GuestCommandExecutorState,
    now_ms: u64,
) -> bool {
    if state.invalidated
        || state.active.is_some()
        || !guest_codex_auth_turn_two_continuation_expired(state.turn_one_complete.as_ref(), now_ms)
    {
        return false;
    }
    invalidate_guest_codex_turn_two_continuation_timeout(state);
    true
}

/// Installs turn 2 only after turn 1 completed in this guest. The host-provided
/// thread and previous-response identities are compared with the guest's own
/// JSONL parse before the resume child is made active.
pub(crate) fn guest_command_enqueue_collaboration_turn(
    mut admission_custody: GuestCodexAuthCommandAdmissionCustodyV1,
    proof: libos_common::spawn_policy::OfficialCodexActualProofArgs,
    collaboration: libos_common::spawn_policy::OfficialCodexCollaborationTurn,
    path: &str,
    cwd: &str,
    argv: &[&str],
    image_digest: [u8; 32],
    payload: Vec<u8>,
) -> bool {
    if !libos_common::spawn_policy::official_codex_collaboration_proof_allowed(
        proof,
        &collaboration,
    ) || collaboration.turn() != 2
    {
        admission_custody
            .set_invalidation_reason_v1(GuestCodexAuthCommandGateInvalidationV1::Mismatch);
        let mut state = GUEST_COMMAND_EXECUTOR.lock();
        invalidate_guest_codex_collaboration_gate(
            &mut state,
            GuestCodexAuthCommandGateInvalidationV1::Mismatch,
        );
        return false;
    }
    let image_digest = abi::proof::Digest256::from_bytes(image_digest);
    let Some(mut request) = build_guest_command_request(
        proof,
        3,
        Some(&collaboration),
        path,
        cwd,
        argv,
        image_digest,
        payload,
    ) else {
        let mut state = GUEST_COMMAND_EXECUTOR.lock();
        invalidate_guest_codex_collaboration_gate(
            &mut state,
            GuestCodexAuthCommandGateInvalidationV1::Unavailable,
        );
        return false;
    };

    let mut state = GUEST_COMMAND_EXECUTOR.lock();
    let _ = expire_guest_codex_turn_two_continuation_if_due(
        &mut state,
        crate::orchestrator::monotonic_ms(),
    );
    let Some(turn_one) = state.turn_one_complete.as_ref() else {
        admission_custody
            .set_invalidation_reason_v1(GuestCodexAuthCommandGateInvalidationV1::Replay);
        invalidate_guest_codex_collaboration_gate(
            &mut state,
            GuestCodexAuthCommandGateInvalidationV1::Replay,
        );
        return false;
    };
    let turn_one_matches = turn_two_request_matches(&request, turn_one);
    let turn_one_auth_projection_authorized = turn_one.auth_projection_authorized;
    if guest_codex_turn_two_state_is_replay(&state) {
        admission_custody
            .set_invalidation_reason_v1(GuestCodexAuthCommandGateInvalidationV1::Replay);
        invalidate_guest_codex_collaboration_gate(
            &mut state,
            GuestCodexAuthCommandGateInvalidationV1::Replay,
        );
        return false;
    }
    if !turn_one_matches {
        admission_custody
            .set_invalidation_reason_v1(GuestCodexAuthCommandGateInvalidationV1::Mismatch);
        invalidate_guest_codex_collaboration_gate(
            &mut state,
            GuestCodexAuthCommandGateInvalidationV1::Mismatch,
        );
        return false;
    }
    let Some(auth_projection_authorized) = authorize_guest_codex_auth_projection(&request) else {
        invalidate_guest_codex_collaboration_gate(
            &mut state,
            GuestCodexAuthCommandGateInvalidationV1::Unavailable,
        );
        return false;
    };
    request.auth_projection_authorized = auth_projection_authorized;
    if auth_projection_authorized != turn_one_auth_projection_authorized {
        admission_custody
            .set_invalidation_reason_v1(GuestCodexAuthCommandGateInvalidationV1::Replay);
        state.active = Some(GuestCommandActive::new(request));
        invalidate_guest_codex_collaboration_gate(
            &mut state,
            GuestCodexAuthCommandGateInvalidationV1::Replay,
        );
        return false;
    }
    if !emit_planned(&request) || !commit_guest_codex_lifecycle(&mut request) {
        state.active = Some(GuestCommandActive::new(request));
        invalidate_guest_codex_collaboration_gate(
            &mut state,
            GuestCodexAuthCommandGateInvalidationV1::Unavailable,
        );
        return false;
    }
    state.active = Some(GuestCommandActive::new(request));
    admission_custody.transfer_to_executor_v1();
    true
}

fn output_chunk_digest(active: &GuestCommandActive, data: &[u8]) -> abi::proof::Digest256 {
    let mut hasher = GuestCommandSha256::new();
    hasher.update(b"kagiroi.guest_command.output_chunk.v1\0");
    hasher.update(active.request.identity.proof.run_id.0);
    hasher.update(active.request.identity.command_seq.to_le_bytes());
    hasher.update(active.output_chunks.to_le_bytes());
    hasher.update(active.output_bytes.to_le_bytes());
    digest_len_prefixed(&mut hasher, data);
    digest256(hasher.finalize())
}

fn emit_partial_output(active: &mut GuestCommandActive) -> bool {
    if active.partial_len == 0 {
        return true;
    }
    let data_len = active.partial_len;
    let data_digest = output_chunk_digest(active, &active.partial[..data_len]);
    let payload = abi::klog2::KlogGuestCommandOutputChunkV1 {
        run_id: active.request.identity.proof.run_id,
        source_generation: active.request.identity.proof.source_generation,
        challenge_digest: active.request.identity.proof.challenge_digest,
        command_digest: active.request.command_digest,
        command_seq: active.request.identity.command_seq,
        chunk_seq: u64::from(active.output_chunks),
        stream_offset: active.output_bytes.saturating_sub(data_len as u64),
        data_digest,
        cumulative_digest: active.output_digest(),
        data_len: data_len as u16,
        flags: 0,
        reserved: 0,
        data: active.partial,
    };
    let emitted = crate::trace::klog2::emit_guest_command_output_chunk(&payload);
    if emitted {
        active.output_chunks = active.output_chunks.saturating_add(1);
        active.partial = [0; abi::klog2::GUEST_COMMAND_OUTPUT_CHUNK_BYTES];
        active.partial_len = 0;
    }
    emitted
}

fn consume_guest_codex_lifecycle_output(active: &mut GuestCommandActive, bytes: &[u8]) -> bool {
    if active.request.collaboration.is_none() {
        return true;
    }
    let Some(mut lifecycle) = active.lifecycle.take() else {
        return false;
    };
    let Some(observations) = lifecycle.parser.push_bytes(bytes) else {
        active.lifecycle = Some(lifecycle);
        return false;
    };
    for observation in observations {
        if !lifecycle.emit_observation(&active.request, observation) {
            active.lifecycle = Some(lifecycle);
            return false;
        }
    }
    active.lifecycle = Some(lifecycle);
    true
}

fn append_output(active: &mut GuestCommandActive, mut bytes: &[u8]) -> bool {
    if active.structured_output.is_some() {
        let Some(next_len) = active
            .structured_output
            .as_ref()
            .and_then(|output| output.len().checked_add(bytes.len()))
        else {
            return false;
        };
        if next_len > GUEST_COMMAND_BACKEND_JSONL_MAX_BYTES {
            return false;
        }
        if !consume_guest_codex_lifecycle_output(active, bytes) {
            return false;
        }
        let Some(output) = active.structured_output.as_mut() else {
            return false;
        };
        output.extend_from_slice(bytes);
    }
    while !bytes.is_empty() {
        let available = active.partial.len().saturating_sub(active.partial_len);
        let take = available.min(bytes.len());
        let dst = &mut active.partial[active.partial_len..active.partial_len + take];
        dst.copy_from_slice(&bytes[..take]);
        active.output_hasher.update(&bytes[..take]);
        active.output_bytes = active.output_bytes.saturating_add(take as u64);
        active.partial_len += take;
        bytes = &bytes[take..];
        if active.partial_len == active.partial.len() && !emit_partial_output(active) {
            return false;
        }
    }
    true
}

fn drain_output(active: &mut GuestCommandActive, max_records: usize) -> bool {
    let mut emitted = true;
    for _ in 0..max_records {
        let drained = crate::log::guest_command_output::drain_one(|bytes| {
            if emitted && !append_output(active, bytes) {
                emitted = false;
            }
        });
        if !drained {
            break;
        }
    }
    emitted && crate::log::guest_command_output::loss_count() == 0
}

use crate::util::json_cursor::JsonCursor;

struct ParsedCodexJsonEvent {
    event_type: String,
    thread_id: Option<String>,
    item_type: Option<String>,
    item_text: Option<String>,
}

fn parse_codex_item(cursor: &mut JsonCursor<'_>) -> Option<(Option<String>, Option<String>)> {
    if !cursor.consume(b'{') {
        return None;
    }
    let mut item_type = None;
    let mut item_text = None;
    cursor.skip_ws();
    if cursor.peek() == Some(b'}') {
        cursor.advance();
        return Some((item_type, item_text));
    }
    loop {
        let key = cursor.parse_string()?;
        if !cursor.consume(b':') {
            return None;
        }
        match key.as_str() {
            "type" => {
                if item_type.is_some() {
                    return None;
                }
                item_type = Some(cursor.parse_string()?);
            }
            "text" => {
                if item_text.is_some() {
                    return None;
                }
                item_text = Some(cursor.parse_string()?);
            }
            _ if !cursor.skip_value(1) => return None,
            _ => {}
        }
        cursor.skip_ws();
        match cursor.peek() {
            Some(b',') => cursor.advance(),
            Some(b'}') => {
                cursor.advance();
                return Some((item_type, item_text));
            }
            _ => return None,
        }
    }
}

fn parse_codex_json_event(line: &[u8]) -> Option<ParsedCodexJsonEvent> {
    let mut cursor = JsonCursor::new(line);
    if !cursor.consume(b'{') {
        return None;
    }
    let mut event_type = None;
    let mut thread_id = None;
    let mut item_type = None;
    let mut item_text = None;
    let mut saw_item = false;
    cursor.skip_ws();
    if cursor.peek() == Some(b'}') {
        return None;
    }
    loop {
        let key = cursor.parse_string()?;
        if !cursor.consume(b':') {
            return None;
        }
        match key.as_str() {
            "type" => {
                if event_type.is_some() {
                    return None;
                }
                event_type = Some(cursor.parse_string()?);
            }
            "thread_id" => {
                if thread_id.is_some() {
                    return None;
                }
                thread_id = Some(cursor.parse_string()?);
            }
            "item" => {
                if saw_item {
                    return None;
                }
                saw_item = true;
                (item_type, item_text) = parse_codex_item(&mut cursor)?;
            }
            _ if !cursor.skip_value(1) => return None,
            _ => {}
        }
        cursor.skip_ws();
        match cursor.peek() {
            Some(b',') => cursor.advance(),
            Some(b'}') => {
                cursor.advance();
                break;
            }
            _ => return None,
        }
    }
    cursor.skip_ws();
    if !cursor.at_end() {
        return None;
    }
    Some(ParsedCodexJsonEvent {
        event_type: event_type?,
        thread_id,
        item_type,
        item_text,
    })
}

fn trim_jsonl_line(mut line: &[u8]) -> &[u8] {
    while line.first().is_some_and(u8::is_ascii_whitespace) {
        line = &line[1..];
    }
    while line.last().is_some_and(u8::is_ascii_whitespace) {
        line = &line[..line.len() - 1];
    }
    line
}

impl GuestCodexStreamingParser {
    fn process_line(&mut self, raw_line: &[u8]) -> Option<Option<GuestCodexLifecycleObservation>> {
        let line = trim_jsonl_line(raw_line);
        if line.is_empty() {
            return Some(None);
        }
        let event = parse_codex_json_event(line)?;
        self.event_count = self.event_count.checked_add(1)?;
        if event.event_type == "error" || event.event_type.ends_with(".failed") {
            return None;
        }
        if self.phase != 0
            && event
                .thread_id
                .as_deref()
                .is_some_and(|event_thread| self.thread_id.as_deref() != Some(event_thread))
        {
            return None;
        }
        match event.event_type.as_str() {
            "thread.started" => {
                if self.phase != 0 || self.thread_id.is_some() {
                    return None;
                }
                let parsed = event.thread_id?;
                if !libos_common::spawn_policy::official_codex_thread_id_allowed(parsed.as_str())
                    || self
                        .expected_thread_id
                        .as_deref()
                        .is_some_and(|expected| expected != parsed.as_str())
                {
                    return None;
                }
                self.thread_id = Some(parsed);
                self.phase = 1;
                Some(None)
            }
            "turn.started" => {
                if self.phase != 1 {
                    return None;
                }
                self.phase = 2;
                Some(Some(GuestCodexLifecycleObservation {
                    transition: abi::klog2::GuestCodexTaskLifecycleTransitionV1::TaskAccepted,
                    response_digest: abi::proof::Digest256::zero(),
                }))
            }
            "item.completed" => {
                if self.phase != 2 || event.item_type.is_none() {
                    return None;
                }
                if event.item_type.as_deref() != Some("agent_message") {
                    return Some(None);
                }
                if self.agent_message_digest.is_some() {
                    return None;
                }
                let text = event.item_text?;
                if text.trim().is_empty() {
                    return None;
                }
                let response_digest =
                    libos_common::spawn_policy::official_codex_agent_message_digest(text.as_str());
                self.agent_message_digest = Some(response_digest);
                Some(None)
            }
            "turn.completed" => {
                if self.phase != 2 {
                    return None;
                }
                let response_digest = self.agent_message_digest?;
                self.phase = 3;
                Some(Some(GuestCodexLifecycleObservation {
                    transition:
                        abi::klog2::GuestCodexTaskLifecycleTransitionV1::BackendResponseProduced,
                    response_digest,
                }))
            }
            _ if self.phase != 2 => None,
            _ => Some(None),
        }
    }

    fn push_bytes(&mut self, bytes: &[u8]) -> Option<Vec<GuestCodexLifecycleObservation>> {
        let mut observations = Vec::new();
        for byte in bytes {
            if *byte == b'\n' {
                let line = core::mem::take(&mut self.line);
                if let Some(observation) = self.process_line(line.as_slice())? {
                    observations.push(observation);
                }
            } else {
                if self.line.len() >= GUEST_COMMAND_BACKEND_JSONL_MAX_LINE_BYTES {
                    return None;
                }
                self.line.push(*byte);
            }
        }
        Some(observations)
    }

    fn finish(&mut self) -> Option<(Vec<GuestCodexLifecycleObservation>, GuestCodexTurnReceipt)> {
        let mut observations = Vec::new();
        if !self.line.is_empty() {
            let line = core::mem::take(&mut self.line);
            if let Some(observation) = self.process_line(line.as_slice())? {
                observations.push(observation);
            }
        }
        if self.phase != 3 || self.event_count < 4 {
            return None;
        }
        Some((
            observations,
            GuestCodexTurnReceipt {
                thread_id: self.thread_id.clone()?,
                agent_message_digest: self.agent_message_digest?,
            },
        ))
    }
}

#[cfg(test)]
fn parse_guest_codex_turn(
    bytes: &[u8],
    expected_thread_id: Option<&str>,
) -> Option<GuestCodexTurnReceipt> {
    let mut parser = GuestCodexStreamingParser::new(expected_thread_id.map(String::from));
    let observations = parser.push_bytes(bytes)?;
    let (tail_observations, receipt) = parser.finish()?;
    if observations
        .iter()
        .chain(tail_observations.iter())
        .map(|observation| observation.transition as u16)
        .ne([
            abi::klog2::GuestCodexTaskLifecycleTransitionV1::TaskAccepted as u16,
            abi::klog2::GuestCodexTaskLifecycleTransitionV1::BackendResponseProduced as u16,
        ])
    {
        return None;
    }
    Some(receipt)
}

fn receipt_digest(payload: &abi::klog2::KlogGuestCommandCompletedV1) -> abi::proof::Digest256 {
    let mut canonical = *payload;
    canonical.receipt_digest = abi::proof::Digest256::zero();
    let mut encoded = [0u8; core::mem::size_of::<abi::klog2::KlogGuestCommandCompletedV1>()];
    <abi::klog2::KlogGuestCommandCompletedV1 as libos_common::trace::klog2::KlogPod>::encode_le(
        &canonical,
        &mut encoded,
    );
    let mut hasher = GuestCommandSha256::new();
    hasher.update(b"kagiroi.guest_command.receipt.v1\0");
    hasher.update(encoded);
    digest256(hasher.finalize())
}

fn invalidate_active(state: &mut GuestCommandExecutorState, reason: abi::klog2::ReasonCode) {
    let auth_terminal_gate = guest_codex_auth_terminal_gate_from_state(state);
    let Some(mut active) = state.active.take() else {
        if let Some(gate) = auth_terminal_gate {
            let _ = guest_codex_auth_projection_revoke_after_terminal_v1(gate);
        }
        state.queued_backend = None;
        state.version_complete = None;
        state.turn_one_complete = None;
        state.turn_two_complete = None;
        state.invalidated = true;
        crate::trace::klog2::invalidate_guest_command_artifact_stream();
        return;
    };
    state.late_cleanup_handle = active.handle;
    let retain_active = if active.pid == 0 {
        false
    } else if active.exit_status.is_none() {
        !state.child_cleanup.track(active.pid)
    } else {
        !state.child_cleanup.record_reaped(active.pid)
    };
    state
        .child_cleanup
        .poll(|pid| uproc::wait(pid, true), uproc::kill);
    let _ = drain_output(&mut active, usize::MAX);
    let _ = emit_partial_output(&mut active);
    let payload = abi::klog2::KlogGuestCommandInvalidatedV1 {
        run_id: active.request.identity.proof.run_id,
        source_generation: active.request.identity.proof.source_generation,
        challenge_digest: active.request.identity.proof.challenge_digest,
        command_digest: active.request.command_digest,
        output_digest: active.output_digest(),
        command_seq: active.request.identity.command_seq,
        spawn_trace_id: active.handle.map(|handle| handle.trace_id()).unwrap_or(0),
        output_bytes: active.output_bytes,
        pid: active.pid,
        reason_code: reason as u32,
        sink_dropped: crate::log::guest_command_output::loss_count(),
        flags: active.request.flags,
    };
    let _ = crate::trace::klog2::emit_guest_command_invalidated(&payload);
    if let Some(gate) = auth_terminal_gate {
        let _ = guest_codex_auth_projection_revoke_after_terminal_v1(gate);
    }
    crate::trace::klog2::invalidate_guest_command_artifact_stream();
    state.queued_backend = None;
    state.version_complete = None;
    state.turn_one_complete = None;
    state.turn_two_complete = None;
    state.invalidated = true;
    if retain_active {
        // Capacity violation is quarantined, never a reason to lose a PID.
        // The invalidated executor cannot execute this request again.
        state.active = Some(active);
    }
}

fn cleanup_late_spawn_response(state: &mut GuestCommandExecutorState) {
    let Some(handle) = state.late_cleanup_handle else {
        return;
    };
    // Keep the trace: later duplicates/conflicts are cleanup-only and cannot
    // reopen the invalidated command or silently lose a newly observed PID.
    let _ = crate::orchestrator::spawn::spawn_take_tracked_late_response(handle, |late| {
        state
            .child_cleanup
            .track_responses(&late.response, late.conflicting_response.as_ref())
    });
}

fn start_active(state: &mut GuestCommandExecutorState, now_ms: u64) -> bool {
    let Some(active) = state.active.as_mut() else {
        return true;
    };
    if active.handle.is_some() {
        return true;
    }
    let Some(sink_capability) = crate::log::guest_command_output::begin_capture() else {
        invalidate_active(state, abi::klog2::ReasonCode::GuestCommandSpawnRejected);
        return false;
    };
    let handle = crate::orchestrator::spawn::spawn_reserve_tracked_handle();
    let payload = core::mem::take(&mut active.request.payload);
    match crate::orchestrator::spawn::spawn_enqueue_payload_tracked(
        handle,
        payload,
        "guest_codex_actual",
        Some(GUEST_COMMAND_SPAWN_TIMEOUT_MS),
        sink_capability,
    ) {
        Ok(()) => {
            active.handle = Some(handle);
            active.stdout_sink_capability = Some(sink_capability);
            active.started_ms = now_ms;
            active.deadline_ms = now_ms.saturating_add(active.timeout_ms());
            true
        }
        Err(_) => {
            invalidate_active(state, abi::klog2::ReasonCode::GuestCommandSpawnRejected);
            false
        }
    }
}

fn poll_spawn_response(state: &mut GuestCommandExecutorState) -> bool {
    let Some(active) = state.active.as_mut() else {
        return true;
    };
    let Some(handle) = active.handle else {
        return true;
    };
    if active.pid != 0 {
        return true;
    }
    match crate::orchestrator::spawn::spawn_take_tracked_response(handle) {
        crate::orchestrator::spawn::SpawnTrackedResponsePoll::Pending => true,
        crate::orchestrator::spawn::SpawnTrackedResponsePoll::Lost => {
            invalidate_active(state, abi::klog2::ReasonCode::GuestCommandSpawnRejected);
            false
        }
        crate::orchestrator::spawn::SpawnTrackedResponsePoll::Ready(tracked) => {
            let response = tracked.response;
            if tracked.handle != handle
                || response.status != abi::spawn::SPAWN_RESP_STATUS_OK
                || response.req_seq == 0
                || !abi::proc::is_dynamic_pid_v1(response.pid)
            {
                invalidate_active(state, abi::klog2::ReasonCode::GuestCommandSpawnRejected);
                return false;
            }
            // Take exact child custody before the fallible auth bookkeeping.
            // Any failure below must be able to kill/wait this already-started
            // process rather than treating its consumed response as late.
            active.pid = response.pid;
            active.spawn_req_seq = response.req_seq;
            if active.request.auth_projection_authorized
                && guest_codex_auth_projection_note_consumer_bound_v1(response.pid).is_err()
            {
                invalidate_active(state, abi::klog2::ReasonCode::GuestCommandSpawnRejected);
                return false;
            }
            let Some(sink_capability) = active.stdout_sink_capability else {
                invalidate_active(state, abi::klog2::ReasonCode::GuestCommandSpawnRejected);
                return false;
            };
            let payload = abi::klog2::KlogGuestCommandSpawnedV1 {
                run_id: active.request.identity.proof.run_id,
                source_generation: active.request.identity.proof.source_generation,
                challenge_digest: active.request.identity.proof.challenge_digest,
                command_digest: active.request.command_digest,
                image_digest: active.request.image_digest,
                command_seq: active.request.identity.command_seq,
                spawn_trace_id: handle.trace_id(),
                spawn_req_seq: response.req_seq,
                pid: response.pid,
                stdout_sink_id: sink_capability.sink_id,
                stdout_sink_owner_pid: sink_capability.owner_pid,
                stdout_sink_generation: sink_capability.generation,
                flags: active.request.flags,
                reserved: 0,
            };
            if !crate::trace::klog2::emit_guest_command_spawned(&payload) {
                invalidate_active(state, abi::klog2::ReasonCode::GuestCommandOutputLoss);
                return false;
            }
            true
        }
    }
}

fn finish_active_codex_turn(
    active: &mut GuestCommandActive,
    turn_one: Option<&GuestCodexTurnOneComplete>,
) -> Option<GuestCodexTurnReceipt> {
    let binding = active.request.collaboration.as_ref()?;
    match active.request.identity.command_seq {
        2 => {
            if binding.turn != 1
                || binding.resume_thread_id.is_some()
                || binding.previous_response_digest.is_some()
                || turn_one.is_some()
            {
                return None;
            }
        }
        3 => {
            let prior = turn_one?;
            if binding.turn != 2
                || binding.task_id != prior.task_id
                || binding.request_nonce == prior.request_nonce
                || binding.resume_thread_id.as_deref() != Some(prior.thread_id.as_str())
                || binding.previous_response_digest != Some(prior.response_digest)
                || !active.request.identity.same_run(prior.identity)
                || active.request.image_digest != prior.image_digest
                || active.request.workspace_digest != prior.workspace_digest
            {
                return None;
            }
        }
        _ => return None,
    }
    if active
        .structured_output
        .as_ref()
        .map(|output| output.len() as u64)
        != Some(active.output_bytes)
    {
        return None;
    }
    let mut lifecycle = active.lifecycle.take()?;
    let result = (|| {
        let (tail_observations, receipt) = lifecycle.parser.finish()?;
        for observation in tail_observations {
            if !lifecycle.emit_observation(&active.request, observation) {
                return None;
            }
        }
        if !lifecycle.emit_observation(
            &active.request,
            GuestCodexLifecycleObservation {
                transition: abi::klog2::GuestCodexTaskLifecycleTransitionV1::GuestResponseConsumed,
                response_digest: receipt.agent_message_digest,
            },
        ) {
            return None;
        }
        Some(receipt)
    })();
    active.lifecycle = Some(lifecycle);
    result
}

fn complete_guest_codex_lifecycle(
    active: &mut GuestCommandActive,
    response_digest: abi::proof::Digest256,
) -> bool {
    let Some(mut lifecycle) = active.lifecycle.take() else {
        return false;
    };
    let emitted = lifecycle.emit_observation(
        &active.request,
        GuestCodexLifecycleObservation {
            transition: abi::klog2::GuestCodexTaskLifecycleTransitionV1::CommandCompleted,
            response_digest,
        },
    );
    active.lifecycle = Some(lifecycle);
    emitted
}

fn complete_active(state: &mut GuestCommandExecutorState, now_ms: u64) -> bool {
    let Some(mut active) = state.active.take() else {
        return true;
    };
    if !drain_output(&mut active, usize::MAX) || !emit_partial_output(&mut active) {
        state.active = Some(active);
        invalidate_active(state, abi::klog2::ReasonCode::GuestCommandOutputLoss);
        return false;
    }
    let exit_status = active.exit_status.unwrap_or(i32::MIN);
    if exit_status != 0 || active.output_bytes == 0 {
        state.active = Some(active);
        invalidate_active(state, abi::klog2::ReasonCode::GuestCommandExitFailure);
        return false;
    }
    let turn_receipt = if active.request.identity.proof.command_kind
        == abi::klog2::GUEST_COMMAND_KIND_BACKEND_EXEC
        && active.request.collaboration.is_some()
    {
        let Some(receipt) = finish_active_codex_turn(&mut active, state.turn_one_complete.as_ref())
        else {
            state.active = Some(active);
            invalidate_active(state, abi::klog2::ReasonCode::GuestCommandSequenceInvalid);
            return false;
        };
        Some(receipt)
    } else {
        None
    };
    // Releasing the exact turn-one consumer is part of successful command
    // completion. Keep both terminal lifecycle events unobservable until this
    // fallible authority transition has committed.
    if active.request.identity.command_seq == 2
        && active.request.auth_projection_authorized
        && guest_codex_auth_projection_release_consumer_v1(active.pid).is_err()
    {
        state.active = Some(active);
        invalidate_active(state, abi::klog2::ReasonCode::GuestCommandSequenceInvalid);
        return false;
    }
    let flags = active.request.flags
        | abi::klog2::GUEST_COMMAND_FLAG_OUTPUT_COMPLETE
        | abi::klog2::GUEST_COMMAND_FLAG_OUTPUT_LOSS_FREE;
    let mut completed = abi::klog2::KlogGuestCommandCompletedV1 {
        run_id: active.request.identity.proof.run_id,
        source_generation: active.request.identity.proof.source_generation,
        challenge_digest: active.request.identity.proof.challenge_digest,
        command_digest: active.request.command_digest,
        image_digest: active.request.image_digest,
        output_digest: active.output_digest(),
        receipt_digest: abi::proof::Digest256::zero(),
        command_seq: active.request.identity.command_seq,
        spawn_trace_id: active.handle.map(|handle| handle.trace_id()).unwrap_or(0),
        spawn_req_seq: active.spawn_req_seq,
        output_bytes: active.output_bytes,
        pid: active.pid,
        exit_status,
        output_chunks: active.output_chunks,
        sink_dropped: 0,
        flags,
        reserved: 0,
    };
    completed.receipt_digest = receipt_digest(&completed);
    if let Some(turn_receipt) = turn_receipt.as_ref()
        && !complete_guest_codex_lifecycle(&mut active, turn_receipt.agent_message_digest)
    {
        state.active = Some(active);
        invalidate_active(state, abi::klog2::ReasonCode::GuestCommandOutputLoss);
        return false;
    }
    if !crate::trace::klog2::emit_guest_command_completed(&completed) {
        state.active = Some(active);
        invalidate_active(state, abi::klog2::ReasonCode::GuestCommandOutputLoss);
        return false;
    }

    match active.request.identity.command_seq {
        1 => {
            state.version_complete = Some(active.request.identity);
            if let Some(mut backend) = state.queued_backend.take() {
                if !backend.identity.same_run(active.request.identity)
                    || !guest_codex_auth_projection_authorization_still_valid(&backend)
                    || !emit_planned(&backend)
                    || (backend.collaboration.is_some()
                        && !commit_guest_codex_lifecycle(&mut backend))
                {
                    state.active = Some(GuestCommandActive::new(backend));
                    invalidate_active(state, abi::klog2::ReasonCode::GuestCommandSequenceInvalid);
                    return false;
                }
                state.active = Some(GuestCommandActive::new(backend));
            }
        }
        2 => {
            if let (Some(receipt), Some(collaboration)) =
                (turn_receipt, active.request.collaboration.as_ref())
            {
                state.turn_one_complete = Some(GuestCodexTurnOneComplete {
                    identity: active.request.identity,
                    image_digest: active.request.image_digest,
                    workspace_digest: active.request.workspace_digest,
                    task_id: collaboration.task_id,
                    request_nonce: collaboration.request_nonce,
                    thread_id: receipt.thread_id,
                    response_digest: receipt.agent_message_digest,
                    auth_projection_authorized: active.request.auth_projection_authorized,
                    continuation_deadline_ms: now_ms
                        .saturating_add(GUEST_CODEX_TURN_TWO_CONTINUATION_TIMEOUT_MS_V1),
                });
            } else if active.request.collaboration.is_none() {
                crate::trace::klog2::allow_artifact_stream_completion();
            } else {
                state.active = Some(active);
                invalidate_active(state, abi::klog2::ReasonCode::GuestCommandSequenceInvalid);
                return false;
            }
        }
        3 => {
            if !revoke_guest_codex_auth_projection(&active.request) {
                state.turn_two_complete = None;
                state.invalidated = true;
                crate::trace::klog2::invalidate_guest_command_artifact_stream();
                return false;
            }
            state.turn_two_complete = turn_receipt;
            crate::trace::klog2::allow_artifact_stream_completion();
        }
        _ => {
            state.active = Some(active);
            invalidate_active(state, abi::klog2::ReasonCode::GuestCommandSequenceInvalid);
            return false;
        }
    }
    true
}

pub(crate) fn guest_command_executor_tick(now_ms: u64) {
    let mut state = GUEST_COMMAND_EXECUTOR.lock();
    cleanup_late_spawn_response(&mut state);
    state
        .child_cleanup
        .poll(|pid| uproc::wait(pid, true), uproc::kill);
    if state.invalidated {
        return;
    }
    if state.active.is_none() {
        let _ = expire_guest_codex_turn_two_continuation_if_due(&mut state, now_ms);
        return;
    }
    if !start_active(&mut state, now_ms) || !poll_spawn_response(&mut state) {
        return;
    }
    let Some(active) = state.active.as_mut() else {
        return;
    };
    if active.pid == 0 {
        if now_ms >= active.deadline_ms && active.deadline_ms != 0 {
            invalidate_active(
                &mut state,
                abi::klog2::ReasonCode::GuestCommandSpawnTimedOut,
            );
        }
        return;
    }
    if !drain_output(active, 16) {
        invalidate_active(&mut state, abi::klog2::ReasonCode::GuestCommandOutputLoss);
        return;
    }
    if active.exit_status.is_none() {
        match uproc::wait(active.pid, true) {
            Ok(Some(status)) => active.exit_status = Some(status),
            Ok(None) => {}
            Err(_) => {
                invalidate_active(&mut state, abi::klog2::ReasonCode::GuestCommandExitFailure);
                return;
            }
        }
    }
    if state
        .active
        .as_ref()
        .is_some_and(|active| active.exit_status.is_some())
    {
        let _ = complete_active(&mut state, now_ms);
        return;
    }
    if state
        .active
        .as_ref()
        .is_some_and(|active| now_ms >= active.deadline_ms && active.deadline_ms != 0)
    {
        invalidate_active(
            &mut state,
            abi::klog2::ReasonCode::GuestCommandSpawnTimedOut,
        );
    }
}

#[cfg(test)]
mod guest_command_executor_tests {
    use super::*;

    const THREAD_ID: &str = "0199a213-81c0-7800-8aa1-bbab2a035a53";
    static ADMISSION_TEST_LOCK: crate::util::sync::Mutex<()> = crate::util::sync::Mutex::new(());
    static ADMISSION_INVALIDATION_COUNT: core::sync::atomic::AtomicUsize =
        core::sync::atomic::AtomicUsize::new(0);
    static ADMISSION_INVALIDATION_REASON: core::sync::atomic::AtomicU8 =
        core::sync::atomic::AtomicU8::new(0);

    fn record_admission_invalidation(
        reason: GuestCodexAuthCommandGateInvalidationV1,
    ) -> Result<(), GuestCodexAuthCommandGateErrorV1> {
        let reason = match reason {
            GuestCodexAuthCommandGateInvalidationV1::Unavailable => 1,
            GuestCodexAuthCommandGateInvalidationV1::Mismatch => 2,
            GuestCodexAuthCommandGateInvalidationV1::Replay => 3,
            GuestCodexAuthCommandGateInvalidationV1::ContinuationTimedOut => 4,
        };
        ADMISSION_INVALIDATION_REASON.store(reason, core::sync::atomic::Ordering::SeqCst);
        ADMISSION_INVALIDATION_COUNT.fetch_add(1, core::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    fn admission_invalidation_code(reason: GuestCodexAuthCommandGateInvalidationV1) -> u8 {
        match reason {
            GuestCodexAuthCommandGateInvalidationV1::Unavailable => 1,
            GuestCodexAuthCommandGateInvalidationV1::Mismatch => 2,
            GuestCodexAuthCommandGateInvalidationV1::Replay => 3,
            GuestCodexAuthCommandGateInvalidationV1::ContinuationTimedOut => 4,
        }
    }

    fn reset_admission_invalidation_record() {
        ADMISSION_INVALIDATION_COUNT.store(0, core::sync::atomic::Ordering::SeqCst);
        ADMISSION_INVALIDATION_REASON.store(0, core::sync::atomic::Ordering::SeqCst);
    }

    fn lower_hex_string(bytes: &[u8]) -> String {
        let mut encoded = String::new();
        for byte in bytes {
            for nibble in [byte >> 4, byte & 0x0f] {
                encoded.push(match nibble {
                    0..=9 => (b'0' + nibble) as char,
                    _ => (b'a' + nibble - 10) as char,
                });
            }
        }
        encoded
    }

    fn digest_arg(digest: abi::proof::Digest256) -> String {
        alloc::format!("sha256:{}", lower_hex_string(digest.as_bytes()))
    }

    fn collaboration(
        turn: u8,
        prompt: &str,
        thread_id: Option<&str>,
        previous_response: Option<abi::proof::Digest256>,
    ) -> libos_common::spawn_policy::OfficialCodexCollaborationTurn {
        let request_nonce = match turn {
            1 => "102132435465768798a9bacbdcedfe0f",
            2 => "112233445566778899aabbccddeeff00",
            _ => "102132435465768798a9bacbdcedfe0f",
        };
        let mut args = alloc::vec![
            String::from("codex_task_id=00112233445566778899aabbccddeeff"),
            alloc::format!("codex_request_nonce={request_nonce}"),
            alloc::format!("codex_turn={turn}"),
            String::from("codex_prompt_chunks=1"),
            alloc::format!(
                "codex_prompt_digest={}",
                digest_arg(
                    libos_common::spawn_policy::official_codex_collaboration_prompt_digest(prompt,)
                )
            ),
            alloc::format!(
                "codex_prompt_chunk_0={}",
                lower_hex_string(prompt.as_bytes())
            ),
        ];
        if let Some(thread_id) = thread_id {
            args.push(alloc::format!("codex_thread_id={thread_id}"));
        }
        if let Some(previous_response) = previous_response {
            args.push(alloc::format!(
                "codex_previous_response={}",
                digest_arg(previous_response)
            ));
        }
        let refs = args.iter().map(|arg| arg.as_str()).collect::<Vec<_>>();
        let (collaboration, rest) =
            libos_common::spawn_policy::extract_official_codex_collaboration_args(refs.as_slice())
                .expect("collaboration args");
        assert!(rest.is_empty());
        collaboration.expect("collaboration")
    }

    fn sequence_proof() -> libos_common::spawn_policy::OfficialCodexActualProofArgs {
        libos_common::spawn_policy::OfficialCodexActualProofArgs {
            run_id: abi::proof::TraceId128::from_bytes([1; 16]),
            source_generation: abi::proof::Digest256::from_bytes([2; 32]),
            challenge_digest: abi::proof::Digest256::from_bytes([3; 32]),
            command_kind: abi::klog2::GUEST_COMMAND_KIND_VERSION,
            followup_kind: Some(abi::klog2::GUEST_COMMAND_KIND_BACKEND_EXEC),
        }
    }

    fn sequence_requests(backend_run_id: [u8; 16]) -> (GuestCommandRequest, GuestCommandRequest) {
        let path = "/opt/kagiroi/codex/aarch64-unknown-linux-musl/bin/codex";
        let cwd = libos_common::spawn_policy::OFFICIAL_CODEX_CLI_WORKSPACE_CWD;
        let image = abi::proof::Digest256::from_bytes([4; 32]);
        let version = build_guest_command_request(
            sequence_proof(),
            1,
            None,
            path,
            cwd,
            &["codex", "--version"],
            image,
            alloc::vec![1],
        )
        .expect("version request");
        let mut backend_proof = sequence_proof();
        backend_proof.run_id = abi::proof::TraceId128::from_bytes(backend_run_id);
        backend_proof.command_kind = abi::klog2::GUEST_COMMAND_KIND_BACKEND_EXEC;
        backend_proof.followup_kind = None;
        let collaboration = collaboration(1, "turn one", None, None);
        let backend_argv_owned =
            libos_common::spawn_policy::official_codex_collaboration_argv(&collaboration);
        let backend_argv = backend_argv_owned
            .iter()
            .map(|arg| arg.as_str())
            .collect::<Vec<_>>();
        let backend = build_guest_command_request(
            backend_proof,
            2,
            Some(&collaboration),
            path,
            cwd,
            backend_argv.as_slice(),
            image,
            alloc::vec![2],
        )
        .expect("backend request");
        (version, backend)
    }

    fn legacy_sequence_requests() -> (GuestCommandRequest, GuestCommandRequest) {
        let path = "/opt/kagiroi/codex/aarch64-unknown-linux-musl/bin/codex";
        let cwd = libos_common::spawn_policy::OFFICIAL_CODEX_CLI_WORKSPACE_CWD;
        let image = abi::proof::Digest256::from_bytes([4; 32]);
        let version = build_guest_command_request(
            sequence_proof(),
            1,
            None,
            path,
            cwd,
            &["codex", "--version"],
            image,
            alloc::vec![1],
        )
        .expect("legacy version request");
        let backend_proof = libos_common::spawn_policy::OfficialCodexActualProofArgs {
            command_kind: abi::klog2::GUEST_COMMAND_KIND_BACKEND_EXEC,
            followup_kind: None,
            ..sequence_proof()
        };
        let backend = build_guest_command_request(
            backend_proof,
            2,
            None,
            path,
            cwd,
            &[
                "codex",
                "exec",
                "--skip-git-repo-check",
                "--ignore-user-config",
                "--json",
                "ping",
            ],
            image,
            alloc::vec![2],
        )
        .expect("legacy backend request");
        (version, backend)
    }

    #[test]
    fn exact_argv_contract_rejects_aliases_and_missing_backend_args() {
        let turn_one = collaboration(1, "turn one", None, None);
        let turn_one_owned =
            libos_common::spawn_policy::official_codex_collaboration_argv(&turn_one);
        let turn_one_argv = turn_one_owned
            .iter()
            .map(|arg| arg.as_str())
            .collect::<Vec<_>>();
        assert!(exact_guest_command_argv(
            abi::klog2::GUEST_COMMAND_KIND_VERSION,
            1,
            &["codex", "--version"],
            None,
        ));
        assert!(exact_guest_command_argv(
            abi::klog2::GUEST_COMMAND_KIND_BACKEND_EXEC,
            2,
            turn_one_argv.as_slice(),
            Some(&turn_one),
        ));
        assert!(exact_guest_command_argv(
            abi::klog2::GUEST_COMMAND_KIND_BACKEND_EXEC,
            2,
            &[
                "codex",
                "exec",
                "--skip-git-repo-check",
                "--ignore-user-config",
                "--json",
                "ping",
            ],
            None,
        ));
        assert!(!exact_guest_command_argv(
            abi::klog2::GUEST_COMMAND_KIND_VERSION,
            1,
            &["codex", "version"],
            None,
        ));
        assert!(!exact_guest_command_argv(
            abi::klog2::GUEST_COMMAND_KIND_BACKEND_EXEC,
            2,
            &["codex", "exec", "ping"],
            Some(&turn_one),
        ));
        assert!(!exact_guest_command_argv(
            abi::klog2::GUEST_COMMAND_KIND_BACKEND_EXEC,
            2,
            &[
                "codex",
                "exec",
                "--skip-git-repo-check",
                "--ignore-user-config",
                "--json",
                "pong",
            ],
            None,
        ));

        let previous =
            libos_common::spawn_policy::official_codex_agent_message_digest("turn one response");
        let turn_two = collaboration(2, "turn two", Some(THREAD_ID), Some(previous));
        let turn_two_owned =
            libos_common::spawn_policy::official_codex_collaboration_argv(&turn_two);
        let turn_two_argv = turn_two_owned
            .iter()
            .map(|arg| arg.as_str())
            .collect::<Vec<_>>();
        assert!(exact_guest_command_argv(
            abi::klog2::GUEST_COMMAND_KIND_BACKEND_EXEC,
            3,
            turn_two_argv.as_slice(),
            Some(&turn_two),
        ));
        assert!(!exact_guest_command_argv(
            abi::klog2::GUEST_COMMAND_KIND_BACKEND_EXEC,
            3,
            &[
                "codex",
                "exec",
                "resume",
                "--skip-git-repo-check",
                "--ignore-user-config",
                "--json",
                THREAD_ID,
                "turn two",
            ],
            Some(&turn_two),
        ));
    }

    #[test]
    fn command_digest_binds_kind_image_path_cwd_and_every_argv() {
        let image = abi::proof::Digest256::from_bytes([7; 32]);
        let argv = ["codex", "--version"];
        let base = command_digest(
            1,
            image,
            "/opt/kagiroi/codex/t/bin/codex",
            "/workspace/kagiroi",
            &argv,
            None,
        );
        assert_ne!(
            base,
            command_digest(
                2,
                image,
                "/opt/kagiroi/codex/t/bin/codex",
                "/workspace/kagiroi",
                &argv,
                None,
            )
        );
        assert_ne!(
            base,
            command_digest(
                1,
                image,
                "/opt/kagiroi/codex/t/bin/codex",
                "/workspace/other",
                &argv,
                None,
            )
        );
        assert_ne!(
            base,
            command_digest(
                1,
                image,
                "/opt/kagiroi/codex/t/bin/codex",
                "/workspace/kagiroi",
                &["codex", "version"],
                None,
            )
        );
    }

    #[test]
    fn sequence_install_is_atomic_exact_and_duplicate_safe() {
        let (wrong_version, wrong_backend) = sequence_requests([9; 16]);
        let mut wrong_state = GuestCommandExecutorState::new();
        assert!(!install_guest_command_sequence_state(
            &mut wrong_state,
            wrong_version,
            wrong_backend
        ));
        assert!(wrong_state.active.is_none());
        assert!(wrong_state.queued_backend.is_none());

        let (legacy_version, legacy_backend) = legacy_sequence_requests();
        let mut legacy_state = GuestCommandExecutorState::new();
        assert!(install_guest_command_sequence_state(
            &mut legacy_state,
            legacy_version,
            legacy_backend,
        ));
        assert!(
            legacy_state
                .queued_backend
                .as_ref()
                .is_some_and(|request| request.collaboration.is_none())
        );

        let (version, backend) = sequence_requests([1; 16]);
        let mut state = GuestCommandExecutorState::new();
        assert!(install_guest_command_sequence_state(
            &mut state, version, backend
        ));
        assert_eq!(
            state
                .active
                .as_ref()
                .map(|active| active.request.identity.command_seq),
            Some(1)
        );
        assert_eq!(
            state
                .queued_backend
                .as_ref()
                .map(|request| request.identity.command_seq),
            Some(2)
        );

        let (duplicate_version, duplicate_backend) = sequence_requests([1; 16]);
        assert!(!install_guest_command_sequence_state(
            &mut state,
            duplicate_version,
            duplicate_backend
        ));
        assert_eq!(
            state
                .active
                .as_ref()
                .map(|active| active.request.identity.command_seq),
            Some(1)
        );
        assert_eq!(
            state
                .queued_backend
                .as_ref()
                .map(|request| request.identity.command_seq),
            Some(2)
        );
    }

    #[test]
    fn collaboration_auth_gates_bind_exact_turn_and_terminal_identity() {
        let (version, mut turn_one) = sequence_requests([1; 16]);
        let binding = turn_one
            .collaboration
            .as_ref()
            .expect("turn one collaboration");
        let gate = guest_codex_auth_turn_one_gate(&turn_one).expect("turn one auth gate");
        assert_eq!(gate.run_id, turn_one.identity.proof.run_id.0);
        assert_eq!(gate.source_generation, [2; 32]);
        assert_eq!(gate.challenge, [3; 32]);
        assert_eq!(gate.task_id, binding.task_id);
        assert_eq!(gate.request_nonce, binding.request_nonce);
        assert!(guest_codex_auth_turn_two_gate(&turn_one).is_none());

        turn_one.auth_projection_authorized = true;
        let expected_terminal =
            guest_codex_auth_terminal_gate(&turn_one).expect("authorized turn one terminal gate");
        let mut state = GuestCommandExecutorState::new();
        assert!(install_guest_command_sequence_state(
            &mut state, version, turn_one
        ));
        let state_terminal = guest_codex_auth_terminal_gate_from_state(&state)
            .expect("queued authorization survives version execution");
        assert_eq!(state_terminal.run_id, expected_terminal.run_id);
        assert_eq!(state_terminal.task_id, expected_terminal.task_id);
        assert_eq!(
            state_terminal.request_nonce,
            expected_terminal.request_nonce
        );

        let (_, mut turn_two) = sequence_requests([1; 16]);
        turn_two.identity.command_seq = 3;
        let turn_two_binding = turn_two
            .collaboration
            .as_mut()
            .expect("turn two collaboration shape");
        turn_two_binding.turn = 2;
        turn_two_binding.request_nonce = [0xcc; 16];
        let turn_two_task_id = turn_two_binding.task_id;
        let turn_two_gate = guest_codex_auth_turn_two_gate(&turn_two).expect("turn two auth gate");
        assert_eq!(turn_two_gate.run_id, turn_two.identity.proof.run_id.0);
        assert_eq!(turn_two_gate.task_id, turn_two_task_id);
        assert_eq!(turn_two_gate.request_nonce, [0xcc; 16]);
        assert!(guest_codex_auth_turn_one_gate(&turn_two).is_none());

        let (version, backend) = sequence_requests([1; 16]);
        let mut legacy_unarmed = GuestCommandExecutorState::new();
        assert!(install_guest_command_sequence_state(
            &mut legacy_unarmed,
            version,
            backend
        ));
        assert!(guest_codex_auth_terminal_gate_from_state(&legacy_unarmed).is_none());
    }

    #[test]
    fn collaboration_auth_authorization_cannot_survive_wrong_projection_phase() {
        assert!(guest_codex_auth_projection_authorization_matches_phase(
            false,
            false,
            GuestCodexAuthProjectionPhaseV1::Waiting,
        ));
        assert!(guest_codex_auth_projection_authorization_matches_phase(
            true,
            true,
            GuestCodexAuthProjectionPhaseV1::Installed,
        ));
        for phase in [
            GuestCodexAuthProjectionPhaseV1::Waiting,
            GuestCodexAuthProjectionPhaseV1::Ready,
            GuestCodexAuthProjectionPhaseV1::Revoked,
            GuestCodexAuthProjectionPhaseV1::Invalidated,
        ] {
            assert!(!guest_codex_auth_projection_authorization_matches_phase(
                true, true, phase,
            ));
        }
        assert!(!guest_codex_auth_projection_authorization_matches_phase(
            false,
            true,
            GuestCodexAuthProjectionPhaseV1::Ready,
        ));
    }

    #[test]
    fn pre_active_admission_custody_invalidates_every_bounded_failure_shape() {
        let _test_lock = ADMISSION_TEST_LOCK.lock();
        for (failure, reason) in [
            (
                "proof_mismatch",
                GuestCodexAuthCommandGateInvalidationV1::Mismatch,
            ),
            (
                "product_blocked",
                GuestCodexAuthCommandGateInvalidationV1::Unavailable,
            ),
            (
                "product_defer_rejected",
                GuestCodexAuthCommandGateInvalidationV1::Unavailable,
            ),
            (
                "turn_two_argv_mismatch",
                GuestCodexAuthCommandGateInvalidationV1::Mismatch,
            ),
            (
                "image_hash_failure",
                GuestCodexAuthCommandGateInvalidationV1::Unavailable,
            ),
            (
                "payload_build_failure",
                GuestCodexAuthCommandGateInvalidationV1::Unavailable,
            ),
            (
                "image_digest_failure",
                GuestCodexAuthCommandGateInvalidationV1::Unavailable,
            ),
            (
                "turn_two_continuation_timeout",
                GuestCodexAuthCommandGateInvalidationV1::ContinuationTimedOut,
            ),
        ] {
            reset_admission_invalidation_record();
            {
                let _custody = GuestCodexAuthCommandAdmissionCustodyV1::armed_for_test_v1(
                    reason,
                    record_admission_invalidation,
                    true,
                );
            }
            assert_eq!(
                ADMISSION_INVALIDATION_COUNT.load(core::sync::atomic::Ordering::SeqCst),
                1,
                "{failure} must invalidate exactly once",
            );
            assert_eq!(
                ADMISSION_INVALIDATION_REASON.load(core::sync::atomic::Ordering::SeqCst),
                admission_invalidation_code(reason),
                "{failure} must preserve its typed reason",
            );
        }
    }

    #[test]
    fn admission_custody_transfers_only_on_executor_ownership_and_leaves_unarmed_lane_unchanged() {
        let _test_lock = ADMISSION_TEST_LOCK.lock();
        reset_admission_invalidation_record();
        let transferred = GuestCodexAuthCommandAdmissionCustodyV1::armed_for_test_v1(
            GuestCodexAuthCommandGateInvalidationV1::Unavailable,
            record_admission_invalidation,
            true,
        );
        assert!(transferred.projection_requires_immediate_transfer_v1());
        transferred.transfer_to_executor_v1();
        assert_eq!(
            ADMISSION_INVALIDATION_COUNT.load(core::sync::atomic::Ordering::SeqCst),
            0,
        );

        let unarmed = GuestCodexAuthCommandAdmissionCustodyV1::armed_for_test_v1(
            GuestCodexAuthCommandGateInvalidationV1::Unavailable,
            record_admission_invalidation,
            false,
        );
        assert!(!unarmed.projection_requires_immediate_transfer_v1());
        drop(unarmed);
        assert_eq!(
            ADMISSION_INVALIDATION_COUNT.load(core::sync::atomic::Ordering::SeqCst),
            0,
        );
    }

    #[test]
    fn auth_turn_two_continuation_deadline_is_bounded_and_unarmed_lane_is_unchanged() {
        let mut proof = sequence_proof();
        proof.command_kind = abi::klog2::GUEST_COMMAND_KIND_BACKEND_EXEC;
        proof.followup_kind = None;
        let mut turn_one = GuestCodexTurnOneComplete {
            identity: GuestCommandIdentity::from_proof(proof, 2).expect("turn one identity"),
            image_digest: abi::proof::Digest256::from_bytes([4; 32]),
            workspace_digest: abi::proof::Digest256::from_bytes([5; 32]),
            task_id: [6; 16],
            request_nonce: [7; 16],
            thread_id: String::from(THREAD_ID),
            response_digest: abi::proof::Digest256::from_bytes([8; 32]),
            auth_projection_authorized: true,
            continuation_deadline_ms: 500,
        };
        assert!(!guest_codex_auth_turn_two_continuation_expired(
            Some(&turn_one),
            499,
        ));
        assert!(guest_codex_auth_turn_two_continuation_expired(
            Some(&turn_one),
            500,
        ));
        turn_one.auth_projection_authorized = false;
        assert!(!guest_codex_auth_turn_two_continuation_expired(
            Some(&turn_one),
            u64::MAX,
        ));
        assert!(!guest_codex_auth_turn_two_continuation_expired(
            None,
            u64::MAX,
        ));

        turn_one.auth_projection_authorized = true;
        let mut state = GuestCommandExecutorState::new();
        state.turn_one_complete = Some(turn_one);
        retain_guest_codex_turn_one_timeout_tombstone(&mut state);
        assert!(state.turn_one_complete.is_some());
        assert!(state.invalidated);
        assert_eq!(
            guest_codex_turn_two_state_is_replay(&state)
                .then_some(GuestCodexAuthCommandGateInvalidationV1::Replay),
            Some(GuestCodexAuthCommandGateInvalidationV1::Replay),
        );
    }

    #[test]
    fn jsonl_parser_consumes_exact_thread_and_one_decoded_agent_message() {
        let jsonl = concat!(
            "{\"type\":\"thread.started\",\"thread_id\":\"0199a213-81c0-7800-8aa1-bbab2a035a53\"}\n",
            "{\"type\":\"turn.started\"}\n",
            "{\"type\":\"item.started\",\"item\":{\"id\":\"item_1\",\"type\":\"reasoning\",\"status\":\"in_progress\"}}\n",
            "{\"type\":\"item.completed\",\"item\":{\"id\":\"item_2\",\"type\":\"agent_message\",\"text\":\"家族\\nrocket \\ud83d\\ude80\"}}\n",
            "{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":10,\"output_tokens\":3}}\n",
        );
        let receipt = parse_guest_codex_turn(jsonl.as_bytes(), Some(THREAD_ID))
            .expect("valid official JSONL");
        assert_eq!(receipt.thread_id, THREAD_ID);
        assert_eq!(
            receipt.agent_message_digest,
            libos_common::spawn_policy::official_codex_agent_message_digest("家族\nrocket 🚀")
        );
    }

    #[test]
    fn jsonl_parser_rejects_failures_duplicates_conflicts_and_incomplete_turns() {
        let prefix = concat!(
            "{\"type\":\"thread.started\",\"thread_id\":\"0199a213-81c0-7800-8aa1-bbab2a035a53\"}\n",
            "{\"type\":\"turn.started\"}\n",
        );
        let duplicate_agent = alloc::format!(
            "{}{{\"type\":\"item.completed\",\"item\":{{\"type\":\"agent_message\",\"text\":\"one\"}}}}\n{{\"type\":\"item.completed\",\"item\":{{\"type\":\"agent_message\",\"text\":\"two\"}}}}\n{{\"type\":\"turn.completed\"}}\n",
            prefix
        );
        assert!(parse_guest_codex_turn(duplicate_agent.as_bytes(), Some(THREAD_ID)).is_none());

        let failed = alloc::format!(
            "{}{{\"type\":\"turn.failed\",\"error\":{{\"message\":\"no\"}}}}\n",
            prefix
        );
        assert!(parse_guest_codex_turn(failed.as_bytes(), Some(THREAD_ID)).is_none());
        assert!(parse_guest_codex_turn(prefix.as_bytes(), Some(THREAD_ID)).is_none());
        assert!(
            parse_guest_codex_turn(
                prefix.as_bytes(),
                Some("0199a213-81c0-7800-8aa1-bbab2a035a54")
            )
            .is_none()
        );
        assert!(parse_codex_json_event(
            b"{\"type\":\"thread.started\",\"thread_id\":\"0199a213-81c0-7800-8aa1-bbab2a035a53\",\"thread_id\":\"0199a213-81c0-7800-8aa1-bbab2a035a54\"}"
        )
        .is_none());
        let conflicting_thread = alloc::format!(
            "{}{{\"type\":\"item.started\",\"thread_id\":\"0199a213-81c0-7800-8aa1-bbab2a035a54\",\"item\":{{\"type\":\"reasoning\"}}}}\n",
            prefix
        );
        assert!(parse_guest_codex_turn(conflicting_thread.as_bytes(), Some(THREAD_ID)).is_none());
        assert!(parse_codex_json_event(b"{\"type\":\"turn.started\"").is_none());
    }

    #[test]
    fn streaming_parser_observes_acceptance_and_response_before_terminal_finish() {
        let mut parser = GuestCodexStreamingParser::new(Some(String::from(THREAD_ID)));
        assert!(parser
            .push_bytes(
                b"{\"type\":\"thread.started\",\"thread_id\":\"0199a213-81c0-7800-8aa1-bbab2a035a53\"}"
            )
            .expect("partial thread event")
            .is_empty());
        let accepted = parser
            .push_bytes(b"\n{\"type\":\"turn.started\"}\n")
            .expect("ordered turn start");
        assert_eq!(accepted.len(), 1);
        assert_eq!(
            accepted[0].transition,
            abi::klog2::GuestCodexTaskLifecycleTransitionV1::TaskAccepted
        );

        let agent_message = parser
            .push_bytes(
                b"{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"family\"}}\n"
            )
            .expect("single agent message");
        assert!(agent_message.is_empty());
        let produced = parser
            .push_bytes(b"{\"type\":\"turn.completed\"}\n")
            .expect("turn completion seals exactly one response");
        assert_eq!(produced.len(), 1);
        assert_eq!(
            produced[0].transition,
            abi::klog2::GuestCodexTaskLifecycleTransitionV1::BackendResponseProduced
        );
        assert_eq!(
            produced[0].response_digest,
            libos_common::spawn_policy::official_codex_agent_message_digest("family")
        );
        let (tail, receipt) = parser.finish().expect("complete strict stream");
        assert!(tail.is_empty());
        assert_eq!(receipt.thread_id, THREAD_ID);
        assert_eq!(receipt.agent_message_digest, produced[0].response_digest);
    }

    #[test]
    fn streaming_parser_rejects_missing_reordered_and_duplicate_transitions() {
        let mut reordered = GuestCodexStreamingParser::new(None);
        assert!(
            reordered
                .push_bytes(b"{\"type\":\"turn.started\"}\n")
                .is_none()
        );

        let mut missing = GuestCodexStreamingParser::new(None);
        assert!(missing
            .push_bytes(
                b"{\"type\":\"thread.started\",\"thread_id\":\"0199a213-81c0-7800-8aa1-bbab2a035a53\"}\n{\"type\":\"turn.started\"}\n{\"type\":\"turn.completed\"}\n"
            )
            .is_none());

        let mut duplicate = GuestCodexStreamingParser::new(None);
        duplicate
            .push_bytes(
                b"{\"type\":\"thread.started\",\"thread_id\":\"0199a213-81c0-7800-8aa1-bbab2a035a53\"}\n{\"type\":\"turn.started\"}\n{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"one\"}}\n"
            )
            .expect("valid prefix");
        assert!(duplicate
            .push_bytes(
                b"{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"two\"}}\n"
            )
            .is_none());
    }

    #[test]
    fn backend_capture_is_bounded_before_output_can_be_accepted() {
        let (_, backend) = sequence_requests([1; 16]);
        let mut active = GuestCommandActive::new(backend);
        let oversized = alloc::vec![b'x'; GUEST_COMMAND_BACKEND_JSONL_MAX_BYTES + 1];
        assert!(!append_output(&mut active, oversized.as_slice()));
        assert_eq!(active.output_bytes, 0);
        assert_eq!(active.structured_output.as_deref(), Some(&[] as &[u8]));
    }

    #[test]
    fn turn_two_request_must_match_guest_parsed_thread_and_response_digest() {
        let path = "/opt/kagiroi/codex/aarch64-unknown-linux-musl/bin/codex";
        let cwd = libos_common::spawn_policy::OFFICIAL_CODEX_CLI_WORKSPACE_CWD;
        let image = abi::proof::Digest256::from_bytes([4; 32]);
        let response_digest =
            libos_common::spawn_policy::official_codex_agent_message_digest("turn one response");
        let mut proof = sequence_proof();
        proof.command_kind = abi::klog2::GUEST_COMMAND_KIND_BACKEND_EXEC;
        proof.followup_kind = None;
        let turn_one = collaboration(1, "turn one", None, None);
        let turn_two = collaboration(2, "turn two", Some(THREAD_ID), Some(response_digest));
        let argv_owned = libos_common::spawn_policy::official_codex_collaboration_argv(&turn_two);
        let argv = argv_owned
            .iter()
            .map(|arg| arg.as_str())
            .collect::<Vec<_>>();
        let request = build_guest_command_request(
            proof,
            3,
            Some(&turn_two),
            path,
            cwd,
            argv.as_slice(),
            image,
            alloc::vec![3],
        )
        .expect("turn two request");
        let prior = GuestCodexTurnOneComplete {
            identity: GuestCommandIdentity::from_proof(proof, 2).expect("turn one identity"),
            image_digest: image,
            workspace_digest: workspace_digest(cwd),
            task_id: turn_one.task_id(),
            request_nonce: turn_one.request_nonce(),
            thread_id: String::from(THREAD_ID),
            response_digest,
            auth_projection_authorized: false,
            continuation_deadline_ms: 0,
        };
        assert!(turn_two_request_matches(&request, &prior));

        let wrong_turn = collaboration(
            2,
            "turn two",
            Some(THREAD_ID),
            Some(libos_common::spawn_policy::official_codex_agent_message_digest("wrong response")),
        );
        let wrong_argv_owned =
            libos_common::spawn_policy::official_codex_collaboration_argv(&wrong_turn);
        let wrong_argv = wrong_argv_owned
            .iter()
            .map(|arg| arg.as_str())
            .collect::<Vec<_>>();
        let wrong_request = build_guest_command_request(
            proof,
            3,
            Some(&wrong_turn),
            path,
            cwd,
            wrong_argv.as_slice(),
            image,
            alloc::vec![3],
        )
        .expect("well-formed but stale turn two request");
        assert!(!turn_two_request_matches(&wrong_request, &prior));

        let mut wrong_task = request;
        wrong_task
            .collaboration
            .as_mut()
            .expect("turn two collaboration")
            .task_id[0] ^= 1;
        assert!(!turn_two_request_matches(&wrong_task, &prior));

        let mut replayed_nonce = wrong_request;
        replayed_nonce
            .collaboration
            .as_mut()
            .expect("turn two collaboration")
            .request_nonce = prior.request_nonce;
        assert!(!turn_two_request_matches(&replayed_nonce, &prior));
    }

    #[test]
    fn turn_one_and_turn_two_start_disjoint_lifecycle_receipt_chains() {
        let (_, turn_one_request) = sequence_requests([1; 16]);
        let image = turn_one_request.image_digest;
        let response_digest =
            libos_common::spawn_policy::official_codex_agent_message_digest("turn one response");
        let turn_two = collaboration(2, "turn two", Some(THREAD_ID), Some(response_digest));
        let argv_owned = libos_common::spawn_policy::official_codex_collaboration_argv(&turn_two);
        let argv = argv_owned
            .iter()
            .map(|arg| arg.as_str())
            .collect::<Vec<_>>();
        let mut proof = sequence_proof();
        proof.command_kind = abi::klog2::GUEST_COMMAND_KIND_BACKEND_EXEC;
        proof.followup_kind = None;
        let turn_two_request = build_guest_command_request(
            proof,
            3,
            Some(&turn_two),
            "/opt/kagiroi/codex/aarch64-unknown-linux-musl/bin/codex",
            libos_common::spawn_policy::OFFICIAL_CODEX_CLI_WORKSPACE_CWD,
            argv.as_slice(),
            image,
            alloc::vec![3],
        )
        .expect("turn two request");

        let turn_one_committed = guest_codex_lifecycle_payload(
            &turn_one_request,
            abi::klog2::GuestCodexTaskLifecycleTransitionV1::TaskRequestCommitted,
            abi::proof::Digest256::zero(),
            abi::proof::Digest256::zero(),
        )
        .expect("turn one committed payload");
        let turn_two_committed = guest_codex_lifecycle_payload(
            &turn_two_request,
            abi::klog2::GuestCodexTaskLifecycleTransitionV1::TaskRequestCommitted,
            abi::proof::Digest256::zero(),
            abi::proof::Digest256::zero(),
        )
        .expect("turn two committed payload");

        assert_eq!(
            turn_one_committed.previous_transition_receipt,
            abi::proof::Digest256::zero()
        );
        assert_eq!(
            turn_two_committed.previous_transition_receipt,
            abi::proof::Digest256::zero()
        );
        assert_eq!(turn_one_committed.command_seq, 2);
        assert_eq!(turn_two_committed.command_seq, 3);
        assert_eq!(turn_one_committed.task_id, turn_two_committed.task_id);
        assert_ne!(
            turn_one_committed.request_nonce,
            turn_two_committed.request_nonce
        );
        assert_ne!(
            guest_codex_lifecycle_receipt_digest(&turn_one_committed),
            guest_codex_lifecycle_receipt_digest(&turn_two_committed)
        );

        let turn_two_committed_receipt = guest_codex_lifecycle_receipt_digest(&turn_two_committed);
        let accepted = guest_codex_lifecycle_payload(
            &turn_two_request,
            abi::klog2::GuestCodexTaskLifecycleTransitionV1::TaskAccepted,
            abi::proof::Digest256::zero(),
            turn_two_committed_receipt,
        )
        .expect("accepted payload");
        assert_eq!(
            accepted.previous_transition_receipt,
            turn_two_committed_receipt
        );
        let produced = guest_codex_lifecycle_payload(
            &turn_two_request,
            abi::klog2::GuestCodexTaskLifecycleTransitionV1::BackendResponseProduced,
            response_digest,
            guest_codex_lifecycle_receipt_digest(&accepted),
        )
        .expect("produced payload");
        let mut wrong_task = produced;
        wrong_task.task_id.0[0] ^= 1;
        let mut wrong_nonce = produced;
        wrong_nonce.request_nonce.0[0] ^= 1;
        let mut wrong_response = produced;
        wrong_response.response_digest =
            libos_common::spawn_policy::official_codex_agent_message_digest("wrong response");
        assert_ne!(
            guest_codex_lifecycle_receipt_digest(&produced),
            guest_codex_lifecycle_receipt_digest(&wrong_task)
        );
        assert_ne!(
            guest_codex_lifecycle_receipt_digest(&produced),
            guest_codex_lifecycle_receipt_digest(&wrong_nonce)
        );
        assert_ne!(
            guest_codex_lifecycle_receipt_digest(&produced),
            guest_codex_lifecycle_receipt_digest(&wrong_response)
        );
    }
}
