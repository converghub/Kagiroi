//! Spawn-time policy constants shared across libOS components.

extern crate alloc;

use abi::capability::CapabilityDomain;
use abi::klog2::{GUEST_COMMAND_KIND_BACKEND_EXEC, GUEST_COMMAND_KIND_VERSION};
use abi::proof::{Digest256, TraceId128};
use abi::spawn::{RuntimeId, SandboxServiceKind};
use alloc::string::String;
use alloc::vec::Vec;
use sha2::{Digest as _, Sha256};

use crate::resid::ResId;

/// Spawn/whitelist policy revision (bump on behavioral changes).
pub const POLICY_REV: u32 = 6;

/// Reserved PIDs for core libOS services.
pub const ORCHESTRATOROS_PID: u32 = 1;
pub const DISPLAYOS_PID: u32 = 2;
pub const STORAGEOS_PID: u32 = 3;
pub const NETWORKOS_PID: u32 = 4;
pub const DIAGNOSTICSOS_PID: u32 = 5;

/// Canonical PID namespace of the fixed Display bootstrap plan. Service
/// namespace hints cannot rebase this membership.
pub const fn display_bootstrap_pid_namespace_v1() -> abi::namespace::NamespaceId {
    abi::namespace::NamespaceId::new(DISPLAYOS_PID)
}

/// Pre-seeded USER namespace used for strict OCI staging / import before a
/// caller-specific namespace exists in the current shell context.
pub const USER_NAMESPACE_OCI_STAGING_ID: u32 = 3;

/// Reserved xchan v1 slot indices.
pub const NET_SLOT_NETWORK: usize = abi::net::NET_XCHAN_V1_SLOT_NETWORK;
pub const NET_SLOT_USER_APP: usize = abi::net::NET_XCHAN_V1_SLOT_USER_APP;
pub const NET_SLOT_DIAGNOSTICS: usize = abi::net::NET_XCHAN_V1_SLOT_DIAGNOSTICS;

/// Narrow review-lineage contract for the official Codex CLI imported into the
/// Linux personality. This is not an official backend self-host claim; it only
/// marks the one user process that may receive the NetworkOS app socket slot.
pub const DAWN_BROWSER_ELF_PATH: &str = "/usr/lib/chromium/chromium";
/// Dawn starts with its own browser profile and has no profile to import.
pub const DAWN_CHROMIUM_NO_FIRST_RUN: &str = "--no-first-run";
/// The Dawn Wayland display presents wl_shm buffers and exposes no DRM render node.
pub const DAWN_CHROMIUM_SOFTWARE_RENDERING: &str = "--disable-gpu";
/// CPU-only wl_shm presentation does not compile device shaders.
pub const DAWN_CHROMIUM_NO_SHADER_DISK_CACHE: &str = "--disable-gpu-shader-disk-cache";
/// Each enrolled browser owns a fresh, in-memory /tmp generation. This regular
/// profile lasts for that browser's lifetime and is separate from its default.
pub const DAWN_CHROMIUM_LOGIN_PROFILE: &str = "--user-data-dir=/tmp/dawn/codex-login";
/// The guest uses TCP for external HTTPS. Keep background security updates enabled.
pub const DAWN_CHROMIUM_LOGIN_TRANSPORT: &str = "--disable-quic";
/// The ordinary local account in the Dawn Chromium rootfs.
pub const DAWN_DESKTOP_USER_ID: u32 = 1000;

/// Environment for the ordinary local user of the signed Dawn Chromium image.
pub fn set_dawn_desktop_user_env(env: &mut [String]) {
    for entry in env {
        let replacement = match entry.split_once('=').map(|(k, _)| k) {
            Some("HOME") => "HOME=/tmp/dawn",
            Some("USER") => "USER=dawn",
            Some("LOGNAME") => "LOGNAME=dawn",
            _ => continue,
        };
        *entry = String::from(replacement);
    }
}

pub const DAWN_WAYLAND_SERVER: &[u8] = b"/run/user/0/wayland-0\0";

pub const DAWN_FIREFOX_ESR_ELF: &str = "/usr/lib/firefox-esr/firefox-esr";
pub const GOOGLE_CHROME_STABLE_ELF: &str = "/opt/google/chrome/chrome";

pub fn is_chromium_browser_elf(path: &str) -> bool {
    matches!(path, DAWN_BROWSER_ELF_PATH | GOOGLE_CHROME_STABLE_ELF)
}

pub const OFFICIAL_CODEX_CLI_APP_ID: &str = "tech.kagiroi.codex";
pub const OFFICIAL_CODEX_CLI_ID_ENV_KEY: &str = "KAGIROI_CODEX_APP_ID";
pub const OFFICIAL_CODEX_CLI_ID_ENV: &str = "KAGIROI_CODEX_APP_ID=tech.kagiroi.codex";
pub const OFFICIAL_CODEX_CLI_NET_ENV_KEY: &str = "KAGIROI_CODEX_NET";
pub const OFFICIAL_CODEX_CLI_NET_ENV_VALUE: &str = "app";
pub const OFFICIAL_CODEX_CLI_NET_ENV_LEGACY_VALUE: &str = "slot1";
pub const OFFICIAL_CODEX_CLI_NET_ENV: &str = "KAGIROI_CODEX_NET=app";
pub const OFFICIAL_CODEX_CLI_CA_BUNDLE: &str = "/etc/ssl/certs/ca-certificates.crt";
pub const OFFICIAL_CODEX_CLI_SSL_CERT_FILE_ENV: &str =
    "SSL_CERT_FILE=/etc/ssl/certs/ca-certificates.crt";
pub const OFFICIAL_CODEX_CLI_GIT_SSL_CAINFO_ENV: &str =
    "GIT_SSL_CAINFO=/etc/ssl/certs/ca-certificates.crt";
pub const OFFICIAL_CODEX_CLI_CURL_CA_BUNDLE_ENV: &str =
    "CURL_CA_BUNDLE=/etc/ssl/certs/ca-certificates.crt";
pub const OFFICIAL_CODEX_CLI_GIT_CONFIG_COUNT_ENV: &str = "GIT_CONFIG_COUNT=2";
pub const OFFICIAL_CODEX_CLI_GIT_CONFIG_KEY_0_ENV: &str = "GIT_CONFIG_KEY_0=http.version";
pub const OFFICIAL_CODEX_CLI_GIT_CONFIG_VALUE_0_ENV: &str = "GIT_CONFIG_VALUE_0=HTTP/1.1";
pub const OFFICIAL_CODEX_CLI_GIT_CONFIG_KEY_1_ENV: &str = "GIT_CONFIG_KEY_1=protocol.version";
pub const OFFICIAL_CODEX_CLI_GIT_CONFIG_VALUE_1_ENV: &str = "GIT_CONFIG_VALUE_1=0";
pub const OFFICIAL_CODEX_AARCH64_PATH: &str =
    "/opt/kagiroi/codex/aarch64-unknown-linux-musl/bin/codex";
/// Ordinary hello argv accepted by the terminal and its scoped output observer.
pub fn hello_terminal_argv<'a>(mut args: impl Iterator<Item = &'a str>) -> bool {
    args.next() == Some("hello_world")
        && args
            .next()
            .is_none_or(|s| !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control))
        && args.next().is_none()
}

pub const OFFICIAL_CODEX_CLI_PATH_PREFIX: &str = "/opt/kagiroi/codex/";
pub const OFFICIAL_CODEX_CLI_PATH_SUFFIX: &str = "/bin/codex";
pub const AGENT_WORKSPACE_CWD_PREFIX: &str = "/workspace/";
pub const OFFICIAL_CODEX_CLI_WORKSPACE_CWD: &str = "/workspace/kagiroi";
pub const OFFICIAL_CODEX_COLLABORATION_MAX_TURNS: u8 = 2;
pub const OFFICIAL_CODEX_COLLABORATION_MAX_PROMPT_BYTES: usize = 1024;
pub const OFFICIAL_CODEX_COLLABORATION_MAX_PROMPT_CHUNKS: usize = 10;
pub const OFFICIAL_CODEX_COLLABORATION_MAX_PROMPT_CHUNK_HEX_BYTES: usize = 224;
pub const OFFICIAL_CODEX_CLI_TRUST_ENV: [&str; 10] = [
    OFFICIAL_CODEX_CLI_NET_ENV,
    OFFICIAL_CODEX_CLI_ID_ENV,
    OFFICIAL_CODEX_CLI_SSL_CERT_FILE_ENV,
    OFFICIAL_CODEX_CLI_GIT_SSL_CAINFO_ENV,
    OFFICIAL_CODEX_CLI_CURL_CA_BUNDLE_ENV,
    OFFICIAL_CODEX_CLI_GIT_CONFIG_COUNT_ENV,
    OFFICIAL_CODEX_CLI_GIT_CONFIG_KEY_0_ENV,
    OFFICIAL_CODEX_CLI_GIT_CONFIG_VALUE_0_ENV,
    OFFICIAL_CODEX_CLI_GIT_CONFIG_KEY_1_ENV,
    OFFICIAL_CODEX_CLI_GIT_CONFIG_VALUE_1_ENV,
];

fn guest_command_digest_len_prefixed(hasher: &mut Sha256, value: &[u8]) {
    hasher.update((value.len() as u64).to_le_bytes());
    hasher.update(value);
}

/// Canonical workspace identity shared by the guest producer and host
/// verifiers. Keeping this in one no_std-capable module prevents a producer
/// and verifier from silently accepting different digest domains.
pub fn guest_command_workspace_digest(cwd: &str) -> Digest256 {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.guest_command.workspace.v1\0");
    guest_command_digest_len_prefixed(&mut hasher, cwd.as_bytes());
    Digest256::from_bytes(hasher.finalize().into())
}

/// Canonical GuestCommand plan identity shared by DisplayOS and every host
/// consumer. Policy selects the command; this helper only binds its exact
/// typed inputs into the contract digest.
pub fn guest_command_plan_digest(
    command_kind: u16,
    image_digest: Digest256,
    path: &str,
    cwd: &str,
    argv: &[&str],
) -> Digest256 {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.guest_command.plan.v1\0");
    hasher.update(command_kind.to_le_bytes());
    hasher.update(image_digest.as_bytes());
    guest_command_digest_len_prefixed(&mut hasher, path.as_bytes());
    guest_command_digest_len_prefixed(&mut hasher, cwd.as_bytes());
    hasher.update((argv.len() as u64).to_le_bytes());
    for arg in argv {
        guest_command_digest_len_prefixed(&mut hasher, arg.as_bytes());
    }
    Digest256::from_bytes(hasher.finalize().into())
}

/// Digest domain for a decoded collaboration prompt. The encoded shell
/// envelope is transport only; the decoded bytes are what the guest executes.
pub fn official_codex_collaboration_prompt_digest(prompt: &str) -> Digest256 {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.official_codex.collaboration_prompt.v1\0");
    guest_command_digest_len_prefixed(&mut hasher, prompt.as_bytes());
    Digest256::from_bytes(hasher.finalize().into())
}

/// Canonical identity for the one completed assistant message consumed by the
/// guest. JSON escaping is removed before this digest is computed.
pub fn official_codex_agent_message_digest(message: &str) -> Digest256 {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.official_codex.agent_message.v1\0");
    guest_command_digest_len_prefixed(&mut hasher, message.as_bytes());
    Digest256::from_bytes(hasher.finalize().into())
}

/// Extends the existing command-plan identity with the non-argv continuity
/// inputs used by the two-turn collaboration contract.
pub fn guest_command_collaboration_plan_digest(
    command_kind: u16,
    image_digest: Digest256,
    path: &str,
    cwd: &str,
    argv: &[&str],
    collaboration: &OfficialCodexCollaborationTurn,
) -> Digest256 {
    let base = guest_command_plan_digest(command_kind, image_digest, path, cwd, argv);
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.guest_command.collaboration_plan.v1\0");
    hasher.update(base.as_bytes());
    hasher.update(collaboration.task_id);
    hasher.update(collaboration.request_nonce);
    hasher.update([collaboration.turn]);
    hasher.update(collaboration.prompt_digest.as_bytes());
    match collaboration.resume_thread_id.as_deref() {
        Some(thread_id) => {
            hasher.update([1]);
            guest_command_digest_len_prefixed(&mut hasher, thread_id.as_bytes());
        }
        None => hasher.update([0]),
    }
    match collaboration.previous_response_digest {
        Some(digest) => {
            hasher.update([1]);
            hasher.update(digest.as_bytes());
        }
        None => hasher.update([0]),
    }
    Digest256::from_bytes(hasher.finalize().into())
}

pub fn official_codex_cli_path_allowed(path: &str) -> bool {
    path.starts_with(OFFICIAL_CODEX_CLI_PATH_PREFIX)
        && path.ends_with(OFFICIAL_CODEX_CLI_PATH_SUFFIX)
        && !path.split('/').any(|component| component == "..")
        && !path.as_bytes().contains(&0)
}

pub fn official_codex_cli_process_image_helper_path_allowed(path: &str) -> bool {
    if path.as_bytes().contains(&0) || path.split('/').any(|component| component == "..") {
        return false;
    }
    matches!(
        path,
        "/usr/bin/git"
            | "/usr/lib/git-core/git"
            | "/usr/lib/git-core/git-remote-http"
            | "/usr/lib/git-core/git-remote-https"
    )
}

pub fn official_codex_cli_network_path_allowed(path: &str) -> bool {
    official_codex_cli_path_allowed(path)
        || official_codex_cli_process_image_helper_path_allowed(path)
}

fn chars_start_with(value: &[char], prefix: &str) -> bool {
    value.len() >= prefix.len() && value.iter().take(prefix.len()).copied().eq(prefix.chars())
}

/// Allocation-free early detector for shell redaction. This does not validate
/// or decode the envelope; the strict decoder remains authoritative later in
/// dispatch. A true result only says that raw command/history logging must not
/// record the reversible prompt chunks.
pub fn official_codex_collaboration_envelope_chars(raw: &[char]) -> bool {
    let mut cursor = 0usize;
    let mut token_index = 0usize;
    let mut command_matches = false;
    let mut saw_turn = false;
    let mut saw_prompt_digest = false;
    let mut saw_prompt_chunks = false;
    let mut saw_prompt_chunk_zero = false;
    let mut saw_reversible_prompt_chunk = false;

    while cursor < raw.len() {
        while cursor < raw.len() && matches!(raw[cursor], ' ' | '\t') {
            cursor += 1;
        }
        if cursor == raw.len() {
            break;
        }
        let start = cursor;
        while cursor < raw.len() && !matches!(raw[cursor], ' ' | '\t') {
            cursor += 1;
        }
        let token = &raw[start..cursor];
        if token_index == 0 {
            command_matches = token.iter().copied().eq("spawn-elf-path".chars());
            if !command_matches {
                return false;
            }
        } else {
            saw_turn |= chars_start_with(token, "codex_turn=");
            saw_prompt_digest |= chars_start_with(token, "codex_prompt_digest=sha256:");
            saw_prompt_chunks |= chars_start_with(token, "codex_prompt_chunks=");
            saw_prompt_chunk_zero |= chars_start_with(token, "codex_prompt_chunk_0=");
            // Redaction is deliberately more conservative than envelope
            // validation. Even a truncated or otherwise invalid envelope can
            // contain reversible prompt bytes and must never reach history or
            // diagnostic logs. The strict decoder below remains the authority
            // for whether the command may execute.
            saw_reversible_prompt_chunk |= chars_start_with(token, "codex_prompt_chunk_");
        }
        token_index += 1;
    }

    command_matches
        && (saw_reversible_prompt_chunk
            || (saw_turn && saw_prompt_digest && saw_prompt_chunks && saw_prompt_chunk_zero))
}

pub fn agent_workspace_cwd_allowed(cwd: &str) -> bool {
    if cwd.trim() != cwd
        || cwd.is_empty()
        || !cwd.starts_with(AGENT_WORKSPACE_CWD_PREFIX)
        || cwd.as_bytes().contains(&0)
        || cwd.bytes().any(|byte| byte.is_ascii_control())
    {
        return false;
    }
    let relative = &cwd[AGENT_WORKSPACE_CWD_PREFIX.len()..];
    !relative.is_empty()
        && relative
            .split('/')
            .all(|component| !component.is_empty() && component != "." && component != "..")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OfficialCodexCliNetArgError {
    InvalidOption,
    DuplicateOption,
    MissingAppId,
    PathDenied,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentWorkspaceCwdArgError {
    InvalidOption,
    DuplicateOption,
}

/// A decoded, bounded host-to-guest collaboration turn. Deliberately omits
/// `Debug`: callers must not accidentally print the decoded prompt.
#[derive(Clone, PartialEq, Eq)]
pub struct OfficialCodexCollaborationTurn {
    task_id: [u8; 16],
    request_nonce: [u8; 16],
    turn: u8,
    prompt: String,
    prompt_digest: Digest256,
    resume_thread_id: Option<String>,
    previous_response_digest: Option<Digest256>,
}

impl OfficialCodexCollaborationTurn {
    pub fn task_id(&self) -> [u8; 16] {
        self.task_id
    }

    pub fn request_nonce(&self) -> [u8; 16] {
        self.request_nonce
    }

    pub fn turn(&self) -> u8 {
        self.turn
    }

    pub fn prompt(&self) -> &str {
        self.prompt.as_str()
    }

    pub fn prompt_digest(&self) -> Digest256 {
        self.prompt_digest
    }

    pub fn resume_thread_id(&self) -> Option<&str> {
        self.resume_thread_id.as_deref()
    }

    pub fn previous_response_digest(&self) -> Option<Digest256> {
        self.previous_response_digest
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OfficialCodexCollaborationArgError {
    InvalidOption,
    DuplicateOption,
    PartialEnvelope,
    PromptTooLarge,
    PromptDigestMismatch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OfficialCodexActualProofArgs {
    pub run_id: TraceId128,
    pub source_generation: Digest256,
    pub challenge_digest: Digest256,
    pub command_kind: u16,
    /// Optional one-shot follow-up installed atomically with the version plan.
    pub followup_kind: Option<u16>,
}

/// Validate the typed identity of an atomic version -> backend sequence.
/// Capability, image, path, workspace and payload validation remain with the
/// DisplayOS executor that owns those resources.
pub fn official_codex_actual_sequence_pair_allowed(
    version: OfficialCodexActualProofArgs,
    backend: OfficialCodexActualProofArgs,
) -> bool {
    version.command_kind == GUEST_COMMAND_KIND_VERSION
        && version.followup_kind == Some(GUEST_COMMAND_KIND_BACKEND_EXEC)
        && backend.command_kind == GUEST_COMMAND_KIND_BACKEND_EXEC
        && backend.followup_kind.is_none()
        && version.run_id == backend.run_id
        && version.source_generation == backend.source_generation
        && version.challenge_digest == backend.challenge_digest
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OfficialCodexActualProofArgError {
    InvalidOption,
    DuplicateOption,
    PartialContext,
    MissingAppId,
    PathDenied,
}

pub fn parse_official_codex_cli_net_option_value(raw: &str) -> Option<&str> {
    let (key, value) = raw.split_once('=')?;
    let normalized = key.trim().replace('-', "_").to_ascii_lowercase();
    if normalized == "codex_net" || normalized == "codex_network" {
        Some(value)
    } else {
        None
    }
}

pub fn parse_official_codex_cli_net_enabled(raw: &str) -> Option<bool> {
    let normalized = raw.trim().to_ascii_lowercase();
    if matches!(
        normalized.as_str(),
        "1" | "true" | "on" | "yes" | "user-app" | "user_app"
    ) || normalized == OFFICIAL_CODEX_CLI_NET_ENV_VALUE
        || normalized == OFFICIAL_CODEX_CLI_NET_ENV_LEGACY_VALUE
    {
        Some(true)
    } else if matches!(normalized.as_str(), "0" | "false" | "off" | "no" | "none") {
        Some(false)
    } else {
        None
    }
}

pub fn parse_agent_workspace_cwd_option_value(raw: &str) -> Option<&str> {
    let (key, value) = raw.split_once('=')?;
    let normalized = key.trim().replace('-', "_").to_ascii_lowercase();
    if normalized == "cwd" || normalized == "workdir" || normalized == "workspace_cwd" {
        Some(value)
    } else {
        None
    }
}

pub fn extract_agent_workspace_cwd_args<'a>(
    args: &[&'a str],
) -> core::result::Result<(Option<&'a str>, Vec<&'a str>), AgentWorkspaceCwdArgError> {
    let mut cwd: Option<&'a str> = None;
    let mut rest: Vec<&'a str> = Vec::new();
    for arg in args {
        if let Some(value) = parse_agent_workspace_cwd_option_value(arg) {
            if cwd.is_some() {
                return Err(AgentWorkspaceCwdArgError::DuplicateOption);
            }
            let trimmed = value.trim();
            if !agent_workspace_cwd_allowed(trimmed) {
                return Err(AgentWorkspaceCwdArgError::InvalidOption);
            }
            cwd = Some(trimmed);
            continue;
        }
        rest.push(*arg);
    }
    Ok((cwd, rest))
}

pub fn official_codex_cli_net_env_requests_app_slot(raw: &str) -> bool {
    let Some((key, value)) = raw.split_once('=') else {
        return false;
    };
    key == OFFICIAL_CODEX_CLI_NET_ENV_KEY
        && parse_official_codex_cli_net_enabled(value) == Some(true)
}

pub fn extract_official_codex_cli_net_args<'a>(
    path: &str,
    app_id: Option<&str>,
    args: &[&'a str],
) -> core::result::Result<(bool, Vec<&'a str>), OfficialCodexCliNetArgError> {
    let mut saw_codex_net = false;
    let mut codex_net_enabled = false;
    let mut rest: Vec<&'a str> = Vec::new();
    for arg in args {
        if let Some(value) = parse_official_codex_cli_net_option_value(arg) {
            if saw_codex_net {
                return Err(OfficialCodexCliNetArgError::DuplicateOption);
            }
            codex_net_enabled = parse_official_codex_cli_net_enabled(value)
                .ok_or(OfficialCodexCliNetArgError::InvalidOption)?;
            saw_codex_net = true;
            continue;
        }
        rest.push(*arg);
    }
    if codex_net_enabled {
        if app_id.is_some() && app_id != Some(OFFICIAL_CODEX_CLI_APP_ID) {
            return Err(OfficialCodexCliNetArgError::MissingAppId);
        }
        if !official_codex_cli_path_allowed(path) {
            return Err(OfficialCodexCliNetArgError::PathDenied);
        }
    }
    Ok((codex_net_enabled, rest))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OfficialCodexActualProofOption {
    Enabled,
    RunId,
    SourceGeneration,
    Challenge,
    Command,
    Followup,
}

fn official_codex_actual_proof_option(raw: &str) -> Option<(OfficialCodexActualProofOption, &str)> {
    let (key, value) = raw.split_once('=')?;
    let option = match key {
        "codex_actual" => OfficialCodexActualProofOption::Enabled,
        "codex_run_id" => OfficialCodexActualProofOption::RunId,
        "codex_source_generation" => OfficialCodexActualProofOption::SourceGeneration,
        "codex_challenge" => OfficialCodexActualProofOption::Challenge,
        "codex_command" => OfficialCodexActualProofOption::Command,
        "codex_followup" => OfficialCodexActualProofOption::Followup,
        _ => return None,
    };
    Some((option, value))
}

fn lower_hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

fn decode_lower_hex<const N: usize>(raw: &str) -> Option<[u8; N]> {
    if raw.len() != N * 2 {
        return None;
    }
    let bytes = raw.as_bytes();
    let mut decoded = [0u8; N];
    let mut idx = 0usize;
    while idx < N {
        let hi = lower_hex_nibble(bytes[idx * 2])?;
        let lo = lower_hex_nibble(bytes[idx * 2 + 1])?;
        decoded[idx] = (hi << 4) | lo;
        idx += 1;
    }
    Some(decoded)
}

fn decode_sha256_arg(raw: &str) -> Option<Digest256> {
    let hex = raw.strip_prefix("sha256:")?;
    decode_lower_hex::<32>(hex).map(Digest256::from_bytes)
}

fn decode_nonzero_collaboration_identity(raw: &str) -> Option<[u8; 16]> {
    let identity = decode_lower_hex::<16>(raw)?;
    (!identity.iter().all(|byte| *byte == 0)).then_some(identity)
}

pub fn official_codex_thread_id_allowed(value: &str) -> bool {
    if value.len() != 36 || !matches!(value.as_bytes().get(19), Some(b'8' | b'9' | b'a' | b'b')) {
        return false;
    }
    value.bytes().enumerate().all(|(index, byte)| match index {
        8 | 13 | 18 | 23 => byte == b'-',
        _ => byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte),
    })
}

fn collaboration_prompt_chunk_index(key: &str) -> Option<usize> {
    let suffix = key.strip_prefix("codex_prompt_chunk_")?;
    if suffix.is_empty() || (suffix.len() > 1 && suffix.starts_with('0')) {
        return None;
    }
    let index = suffix.parse::<usize>().ok()?;
    (index < OFFICIAL_CODEX_COLLABORATION_MAX_PROMPT_CHUNKS).then_some(index)
}

fn append_lower_hex(raw: &str, decoded: &mut Vec<u8>) -> bool {
    if raw.is_empty()
        || raw.len() > OFFICIAL_CODEX_COLLABORATION_MAX_PROMPT_CHUNK_HEX_BYTES
        || raw.len() % 2 != 0
    {
        return false;
    }
    for pair in raw.as_bytes().chunks_exact(2) {
        let Some(hi) = lower_hex_nibble(pair[0]) else {
            return false;
        };
        let Some(lo) = lower_hex_nibble(pair[1]) else {
            return false;
        };
        decoded.push((hi << 4) | lo);
        if decoded.len() > OFFICIAL_CODEX_COLLABORATION_MAX_PROMPT_BYTES {
            return false;
        }
    }
    true
}

/// Decode and remove a collaboration envelope from shell argv. Prompts are
/// transported as ordered lowercase-hex chunks because the shell has no
/// quoting contract. The decoded prompt is bounded and digest-checked before
/// it can become a child argv entry.
pub fn extract_official_codex_collaboration_args<'a>(
    args: &[&'a str],
) -> core::result::Result<
    (Option<OfficialCodexCollaborationTurn>, Vec<&'a str>),
    OfficialCodexCollaborationArgError,
> {
    let mut task_id = None;
    let mut request_nonce = None;
    let mut turn = None;
    let mut prompt_chunks = None;
    let mut prompt_digest = None;
    let mut resume_thread_id: Option<String> = None;
    let mut previous_response_digest = None;
    let mut chunks: Vec<Option<&str>> = (0..OFFICIAL_CODEX_COLLABORATION_MAX_PROMPT_CHUNKS)
        .map(|_| None)
        .collect();
    let mut saw_envelope = false;
    let mut rest = Vec::new();

    for arg in args {
        let Some((key, value)) = arg.split_once('=') else {
            rest.push(*arg);
            continue;
        };
        match key {
            "codex_task_id" => {
                saw_envelope = true;
                if task_id.is_some() {
                    return Err(OfficialCodexCollaborationArgError::DuplicateOption);
                }
                task_id = Some(
                    decode_nonzero_collaboration_identity(value)
                        .ok_or(OfficialCodexCollaborationArgError::InvalidOption)?,
                );
            }
            "codex_request_nonce" => {
                saw_envelope = true;
                if request_nonce.is_some() {
                    return Err(OfficialCodexCollaborationArgError::DuplicateOption);
                }
                request_nonce = Some(
                    decode_nonzero_collaboration_identity(value)
                        .ok_or(OfficialCodexCollaborationArgError::InvalidOption)?,
                );
            }
            "codex_turn" => {
                saw_envelope = true;
                if turn.is_some() {
                    return Err(OfficialCodexCollaborationArgError::DuplicateOption);
                }
                turn = Some(match value {
                    "1" => 1,
                    "2" => 2,
                    _ => return Err(OfficialCodexCollaborationArgError::InvalidOption),
                });
            }
            "codex_prompt_chunks" => {
                saw_envelope = true;
                if prompt_chunks.is_some() {
                    return Err(OfficialCodexCollaborationArgError::DuplicateOption);
                }
                let count = value
                    .parse::<usize>()
                    .ok()
                    .filter(|count| {
                        (1..=OFFICIAL_CODEX_COLLABORATION_MAX_PROMPT_CHUNKS).contains(count)
                    })
                    .ok_or(OfficialCodexCollaborationArgError::InvalidOption)?;
                prompt_chunks = Some(count);
            }
            "codex_prompt_digest" => {
                saw_envelope = true;
                if prompt_digest.is_some() {
                    return Err(OfficialCodexCollaborationArgError::DuplicateOption);
                }
                prompt_digest = Some(
                    decode_sha256_arg(value)
                        .ok_or(OfficialCodexCollaborationArgError::InvalidOption)?,
                );
            }
            "codex_thread_id" => {
                saw_envelope = true;
                if resume_thread_id.is_some() {
                    return Err(OfficialCodexCollaborationArgError::DuplicateOption);
                }
                if !official_codex_thread_id_allowed(value) {
                    return Err(OfficialCodexCollaborationArgError::InvalidOption);
                }
                resume_thread_id = Some(String::from(value));
            }
            "codex_previous_response" => {
                saw_envelope = true;
                if previous_response_digest.is_some() {
                    return Err(OfficialCodexCollaborationArgError::DuplicateOption);
                }
                previous_response_digest = Some(
                    decode_sha256_arg(value)
                        .ok_or(OfficialCodexCollaborationArgError::InvalidOption)?,
                );
            }
            _ if key.starts_with("codex_prompt_chunk_") => {
                saw_envelope = true;
                let index = collaboration_prompt_chunk_index(key)
                    .ok_or(OfficialCodexCollaborationArgError::InvalidOption)?;
                if chunks[index].is_some() {
                    return Err(OfficialCodexCollaborationArgError::DuplicateOption);
                }
                chunks[index] = Some(value);
            }
            _ => rest.push(*arg),
        }
    }

    if !saw_envelope {
        return Ok((None, rest));
    }
    let task_id = task_id.ok_or(OfficialCodexCollaborationArgError::PartialEnvelope)?;
    let request_nonce = request_nonce.ok_or(OfficialCodexCollaborationArgError::PartialEnvelope)?;
    let turn = turn.ok_or(OfficialCodexCollaborationArgError::PartialEnvelope)?;
    let prompt_chunks = prompt_chunks.ok_or(OfficialCodexCollaborationArgError::PartialEnvelope)?;
    let expected_prompt_digest =
        prompt_digest.ok_or(OfficialCodexCollaborationArgError::PartialEnvelope)?;
    if chunks
        .iter()
        .enumerate()
        .any(|(index, chunk)| (index < prompt_chunks) != chunk.is_some())
    {
        return Err(OfficialCodexCollaborationArgError::PartialEnvelope);
    }

    let mut decoded = Vec::new();
    for chunk in chunks.iter().take(prompt_chunks) {
        if !append_lower_hex(
            chunk.ok_or(OfficialCodexCollaborationArgError::PartialEnvelope)?,
            &mut decoded,
        ) {
            return Err(OfficialCodexCollaborationArgError::PromptTooLarge);
        }
    }
    let prompt = String::from_utf8(decoded)
        .map_err(|_| OfficialCodexCollaborationArgError::InvalidOption)?;
    if prompt.trim().is_empty() || prompt.as_bytes().contains(&0) {
        return Err(OfficialCodexCollaborationArgError::InvalidOption);
    }
    let actual_prompt_digest = official_codex_collaboration_prompt_digest(prompt.as_str());
    if actual_prompt_digest != expected_prompt_digest {
        return Err(OfficialCodexCollaborationArgError::PromptDigestMismatch);
    }
    match turn {
        1 if resume_thread_id.is_some() || previous_response_digest.is_some() => {
            return Err(OfficialCodexCollaborationArgError::InvalidOption);
        }
        2 if resume_thread_id.is_none() || previous_response_digest.is_none() => {
            return Err(OfficialCodexCollaborationArgError::PartialEnvelope);
        }
        1 | 2 => {}
        _ => return Err(OfficialCodexCollaborationArgError::InvalidOption),
    }

    Ok((
        Some(OfficialCodexCollaborationTurn {
            task_id,
            request_nonce,
            turn,
            prompt,
            prompt_digest: actual_prompt_digest,
            resume_thread_id,
            previous_response_digest,
        }),
        rest,
    ))
}

/// Exact child argv for one official Codex collaboration turn. The caller must
/// not log the returned vector because it contains the decoded prompt.
pub fn official_codex_collaboration_argv(
    collaboration: &OfficialCodexCollaborationTurn,
) -> Vec<String> {
    let mut argv = Vec::new();
    argv.push(String::from("codex"));
    argv.push(String::from("exec"));
    argv.push(String::from("--skip-git-repo-check"));
    argv.push(String::from("--ignore-user-config"));
    argv.push(String::from("--json"));
    if collaboration.turn == 2 {
        argv.push(String::from("resume"));
    }
    if let Some(thread_id) = collaboration.resume_thread_id.as_deref() {
        argv.push(String::from(thread_id));
    }
    argv.push(collaboration.prompt.clone());
    argv
}

/// Proof shape and collaboration turn must agree before any child payload is
/// built. Turn 1 is installed atomically behind version; turn 2 is a later
/// same-run resume request.
pub fn official_codex_collaboration_proof_allowed(
    proof: OfficialCodexActualProofArgs,
    collaboration: &OfficialCodexCollaborationTurn,
) -> bool {
    match collaboration.turn {
        1 => {
            proof.command_kind == GUEST_COMMAND_KIND_VERSION
                && proof.followup_kind == Some(GUEST_COMMAND_KIND_BACKEND_EXEC)
        }
        2 => proof.command_kind == GUEST_COMMAND_KIND_BACKEND_EXEC && proof.followup_kind.is_none(),
        _ => false,
    }
}

/// Removes host-provided proof context from child argv and returns its typed
/// representation. A partial or ambiguous context is rejected fail-closed.
/// These values bind evidence only; they never grant capability or permission.
pub fn extract_official_codex_actual_proof_args<'a>(
    path: &str,
    app_id: Option<&str>,
    args: &[&'a str],
) -> core::result::Result<
    (Option<OfficialCodexActualProofArgs>, Vec<&'a str>),
    OfficialCodexActualProofArgError,
> {
    let mut enabled = None;
    let mut run_id = None;
    let mut source_generation = None;
    let mut challenge_digest = None;
    let mut command_kind = None;
    let mut followup_kind = None;
    let mut rest = Vec::new();

    for arg in args {
        let Some((option, value)) = official_codex_actual_proof_option(arg) else {
            rest.push(*arg);
            continue;
        };
        match option {
            OfficialCodexActualProofOption::Enabled => {
                if enabled.is_some() {
                    return Err(OfficialCodexActualProofArgError::DuplicateOption);
                }
                enabled = Some(match value {
                    "on" => true,
                    _ => return Err(OfficialCodexActualProofArgError::InvalidOption),
                });
            }
            OfficialCodexActualProofOption::RunId => {
                if run_id.is_some() {
                    return Err(OfficialCodexActualProofArgError::DuplicateOption);
                }
                run_id = Some(
                    decode_lower_hex::<16>(value)
                        .map(TraceId128::from_bytes)
                        .ok_or(OfficialCodexActualProofArgError::InvalidOption)?,
                );
            }
            OfficialCodexActualProofOption::SourceGeneration => {
                if source_generation.is_some() {
                    return Err(OfficialCodexActualProofArgError::DuplicateOption);
                }
                source_generation = Some(
                    decode_sha256_arg(value)
                        .ok_or(OfficialCodexActualProofArgError::InvalidOption)?,
                );
            }
            OfficialCodexActualProofOption::Challenge => {
                if challenge_digest.is_some() {
                    return Err(OfficialCodexActualProofArgError::DuplicateOption);
                }
                challenge_digest = Some(
                    decode_sha256_arg(value)
                        .ok_or(OfficialCodexActualProofArgError::InvalidOption)?,
                );
            }
            OfficialCodexActualProofOption::Command => {
                if command_kind.is_some() {
                    return Err(OfficialCodexActualProofArgError::DuplicateOption);
                }
                command_kind = Some(match value {
                    "version" => GUEST_COMMAND_KIND_VERSION,
                    "backend_exec" => GUEST_COMMAND_KIND_BACKEND_EXEC,
                    _ => return Err(OfficialCodexActualProofArgError::InvalidOption),
                });
            }
            OfficialCodexActualProofOption::Followup => {
                if followup_kind.is_some() {
                    return Err(OfficialCodexActualProofArgError::DuplicateOption);
                }
                followup_kind = Some(match value {
                    "backend_exec" => GUEST_COMMAND_KIND_BACKEND_EXEC,
                    _ => return Err(OfficialCodexActualProofArgError::InvalidOption),
                });
            }
        }
    }

    let any = enabled.is_some()
        || run_id.is_some()
        || source_generation.is_some()
        || challenge_digest.is_some()
        || command_kind.is_some()
        || followup_kind.is_some();
    if !any {
        return Ok((None, rest));
    }
    if enabled != Some(true)
        || run_id.is_none()
        || source_generation.is_none()
        || challenge_digest.is_none()
        || command_kind.is_none()
    {
        return Err(OfficialCodexActualProofArgError::PartialContext);
    }
    if app_id != Some(OFFICIAL_CODEX_CLI_APP_ID) {
        return Err(OfficialCodexActualProofArgError::MissingAppId);
    }
    if !official_codex_cli_path_allowed(path) {
        return Err(OfficialCodexActualProofArgError::PathDenied);
    }
    if followup_kind.is_some() && command_kind != Some(GUEST_COMMAND_KIND_VERSION) {
        return Err(OfficialCodexActualProofArgError::InvalidOption);
    }

    Ok((
        Some(OfficialCodexActualProofArgs {
            run_id: run_id.expect("checked"),
            source_generation: source_generation.expect("checked"),
            challenge_digest: challenge_digest.expect("checked"),
            command_kind: command_kind.expect("checked"),
            followup_kind,
        }),
        rest,
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CapWhitelistEntry {
    pub res_id: u32,
    pub rights: u32,
    pub domain: CapabilityDomain,
}

impl CapWhitelistEntry {
    pub const fn new(res_id: u32, rights: u32, domain: CapabilityDomain) -> Self {
        Self {
            res_id,
            rights,
            domain,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BudgetLimits {
    pub cpu_weight: u32,
    pub mem_bytes: u64,
    pub io_bytes_per_sec: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ManifestCapRule {
    pub name: &'static str,
    pub res_id: u32,
    pub rights: u32,
    pub domain: CapabilityDomain,
    pub service_mask: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NamespaceHintTargets {
    pub fs: bool,
    pub net: bool,
    pub pid: bool,
}

const SERIAL_RES_ID: u32 = ResId::make(0x2, 0x3f8).0;
// Fresh generic claims are transactional and therefore require S before the
// Kernel may mint either the RES owner or CapSlot. D remains the delegation
// authority used by the spawn plan.
const SERIAL_RIGHTS: u32 = (1 << 2) | (1 << 5) | (1 << 6); // X | S | D

const CAP_WHITELIST_COMMON: &[CapWhitelistEntry] = &[CapWhitelistEntry::new(
    SERIAL_RES_ID,
    SERIAL_RIGHTS,
    CapabilityDomain::GENERIC,
)];

const SERVICE_USER: u32 = 1 << 0;
const SERVICE_DISPLAY: u32 = 1 << 1;
const SERVICE_STORAGE: u32 = 1 << 2;
const SERVICE_NETWORK: u32 = 1 << 3;
const SERVICE_DIAGNOSTICS: u32 = 1 << 4;
const SERVICE_AGENTWORKSPACEOS_BROKER: u32 = 1 << 5;
const SERVICE_ALL: u32 = SERVICE_USER
    | SERVICE_DISPLAY
    | SERVICE_STORAGE
    | SERVICE_NETWORK
    | SERVICE_DIAGNOSTICS
    | SERVICE_AGENTWORKSPACEOS_BROKER;

const MANIFEST_RULES: &[ManifestCapRule] = &[
    ManifestCapRule {
        name: "serial",
        res_id: SERIAL_RES_ID,
        rights: SERIAL_RIGHTS,
        domain: CapabilityDomain::GENERIC,
        service_mask: SERVICE_ALL,
    },
    ManifestCapRule {
        name: "com1",
        res_id: SERIAL_RES_ID,
        rights: SERIAL_RIGHTS,
        domain: CapabilityDomain::GENERIC,
        service_mask: SERVICE_ALL,
    },
];

const BUDGET_LIMITS_SERVICE: BudgetLimits = BudgetLimits {
    cpu_weight: 200,
    mem_bytes: 512 * 1024 * 1024,
    io_bytes_per_sec: 128 * 1024 * 1024,
};

const BUDGET_LIMITS_USER: BudgetLimits = BudgetLimits {
    cpu_weight: 100,
    mem_bytes: 1024 * 1024 * 1024,
    io_bytes_per_sec: 64 * 1024 * 1024,
};

pub fn runtime_allowed_for_service(kind: SandboxServiceKind, runtime: RuntimeId) -> bool {
    match kind {
        SandboxServiceKind::STORAGE
        | SandboxServiceKind::NETWORK
        | SandboxServiceKind::DIAGNOSTICS
        | SandboxServiceKind::DISPLAY
        | SandboxServiceKind::AGENTWORKSPACEOS_BROKER => runtime == RuntimeId::NATIVE,
        _ => matches!(
            runtime,
            RuntimeId::NATIVE | RuntimeId::LINUX | RuntimeId::WINDOWS | RuntimeId::WASI
        ),
    }
}

pub fn cap_whitelist_for_service(_kind: SandboxServiceKind) -> &'static [CapWhitelistEntry] {
    CAP_WHITELIST_COMMON
}

pub fn cap_manifest_rule(kind: SandboxServiceKind, name: &str) -> Option<&'static ManifestCapRule> {
    let kind_mask = match kind {
        SandboxServiceKind::DISPLAY => SERVICE_DISPLAY,
        SandboxServiceKind::STORAGE => SERVICE_STORAGE,
        SandboxServiceKind::NETWORK => SERVICE_NETWORK,
        SandboxServiceKind::DIAGNOSTICS => SERVICE_DIAGNOSTICS,
        SandboxServiceKind::AGENTWORKSPACEOS_BROKER => SERVICE_AGENTWORKSPACEOS_BROKER,
        _ => SERVICE_USER,
    };
    MANIFEST_RULES
        .iter()
        .find(|rule| (rule.service_mask & kind_mask) != 0 && rule.name == name)
}

pub fn namespace_hint_targets_for_service(kind: SandboxServiceKind) -> NamespaceHintTargets {
    match kind {
        SandboxServiceKind::USER => NamespaceHintTargets {
            fs: true,
            // v0 fail-closed:
            // namespace hint only rebases fs/pid for USER. net stays at plan default.
            net: false,
            pid: true,
        },
        _ => NamespaceHintTargets {
            fs: false,
            net: false,
            pid: false,
        },
    }
}

pub fn budget_limits_for_service(kind: SandboxServiceKind) -> BudgetLimits {
    match kind {
        SandboxServiceKind::STORAGE
        | SandboxServiceKind::NETWORK
        | SandboxServiceKind::DIAGNOSTICS
        | SandboxServiceKind::DISPLAY
        | SandboxServiceKind::AGENTWORKSPACEOS_BROKER => BUDGET_LIMITS_SERVICE,
        _ => BUDGET_LIMITS_USER,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    const COLLABORATION_TASK_ID: &str = "00112233445566778899aabbccddeeff";
    const COLLABORATION_TURN_ONE_NONCE: &str = "102132435465768798a9bacbdcedfe0f";
    const COLLABORATION_TURN_TWO_NONCE: &str = "112233445566778899aabbccddeeff00";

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

    fn sha256_arg(digest: Digest256) -> String {
        alloc::format!("sha256:{}", lower_hex_string(digest.as_bytes()))
    }

    fn collaboration_args(
        turn: u8,
        prompt: &str,
        thread_id: Option<&str>,
        previous_response: Option<Digest256>,
    ) -> Vec<String> {
        let request_nonce = match turn {
            1 => COLLABORATION_TURN_ONE_NONCE,
            2 => COLLABORATION_TURN_TWO_NONCE,
            _ => COLLABORATION_TURN_ONE_NONCE,
        };
        collaboration_args_with_identity(
            turn,
            prompt,
            thread_id,
            previous_response,
            COLLABORATION_TASK_ID,
            request_nonce,
        )
    }

    fn collaboration_args_with_identity(
        turn: u8,
        prompt: &str,
        thread_id: Option<&str>,
        previous_response: Option<Digest256>,
        task_id: &str,
        request_nonce: &str,
    ) -> Vec<String> {
        let mut args = vec![
            alloc::format!("codex_task_id={task_id}"),
            alloc::format!("codex_request_nonce={request_nonce}"),
            alloc::format!("codex_turn={turn}"),
            String::from("codex_prompt_chunks=1"),
            alloc::format!(
                "codex_prompt_digest={}",
                sha256_arg(official_codex_collaboration_prompt_digest(prompt))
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
                sha256_arg(previous_response)
            ));
        }
        args
    }

    #[test]
    fn official_codex_cli_net_args_are_narrowly_scoped() {
        let args = ["codex_net=on", "exec"];
        let (enabled, rest) = extract_official_codex_cli_net_args(
            "/opt/kagiroi/codex/aarch64-unknown-linux-musl/bin/codex",
            Some(OFFICIAL_CODEX_CLI_APP_ID),
            &args,
        )
        .expect("canonical Codex CLI path with app id may request app socket slot");

        assert!(enabled);
        assert_eq!(rest, vec!["exec"]);
        assert_eq!(
            extract_official_codex_cli_net_args(
                "/usr/bin/codex",
                Some(OFFICIAL_CODEX_CLI_APP_ID),
                &args,
            ),
            Err(OfficialCodexCliNetArgError::PathDenied)
        );
        assert_eq!(
            extract_official_codex_cli_net_args(
                "/opt/kagiroi/codex/../bin/codex",
                Some(OFFICIAL_CODEX_CLI_APP_ID),
                &args,
            ),
            Err(OfficialCodexCliNetArgError::PathDenied)
        );
        let (enabled_without_wayland_app_id, rest_without_wayland_app_id) =
            extract_official_codex_cli_net_args(
                "/opt/kagiroi/codex/aarch64-unknown-linux-musl/bin/codex",
                None,
                &args,
            )
            .expect("canonical Codex CLI path may request app socket slot without Wayland app_id");
        assert!(enabled_without_wayland_app_id);
        assert_eq!(rest_without_wayland_app_id, vec!["exec"]);
        assert_eq!(
            extract_official_codex_cli_net_args(
                "/opt/kagiroi/codex/aarch64-unknown-linux-musl/bin/codex",
                Some("org.example.Other"),
                &args,
            ),
            Err(OfficialCodexCliNetArgError::MissingAppId)
        );
    }

    #[test]
    fn official_codex_cli_net_args_preserve_backend_exec_prompt() {
        let path = "/opt/kagiroi/codex/aarch64-unknown-linux-musl/bin/codex";
        let args = [
            "codex_net=on",
            "exec",
            "--skip-git-repo-check",
            "--ignore-user-config",
            "--json",
            "ping",
        ];
        let (enabled, rest) =
            extract_official_codex_cli_net_args(path, Some(OFFICIAL_CODEX_CLI_APP_ID), &args)
                .expect("codex_net filtering must preserve backend exec argv");

        assert!(enabled);
        assert_eq!(
            rest,
            vec![
                "exec",
                "--skip-git-repo-check",
                "--ignore-user-config",
                "--json",
                "ping"
            ]
        );
    }

    #[test]
    fn official_codex_cli_trust_env_points_to_guest_ca_bundle() {
        assert_eq!(
            OFFICIAL_CODEX_CLI_TRUST_ENV,
            [
                OFFICIAL_CODEX_CLI_NET_ENV,
                OFFICIAL_CODEX_CLI_ID_ENV,
                OFFICIAL_CODEX_CLI_SSL_CERT_FILE_ENV,
                OFFICIAL_CODEX_CLI_GIT_SSL_CAINFO_ENV,
                OFFICIAL_CODEX_CLI_CURL_CA_BUNDLE_ENV,
                OFFICIAL_CODEX_CLI_GIT_CONFIG_COUNT_ENV,
                OFFICIAL_CODEX_CLI_GIT_CONFIG_KEY_0_ENV,
                OFFICIAL_CODEX_CLI_GIT_CONFIG_VALUE_0_ENV,
                OFFICIAL_CODEX_CLI_GIT_CONFIG_KEY_1_ENV,
                OFFICIAL_CODEX_CLI_GIT_CONFIG_VALUE_1_ENV,
            ]
        );
        assert_eq!(
            OFFICIAL_CODEX_CLI_SSL_CERT_FILE_ENV,
            "SSL_CERT_FILE=/etc/ssl/certs/ca-certificates.crt"
        );
        assert_eq!(
            OFFICIAL_CODEX_CLI_GIT_SSL_CAINFO_ENV,
            "GIT_SSL_CAINFO=/etc/ssl/certs/ca-certificates.crt"
        );
        assert_eq!(
            OFFICIAL_CODEX_CLI_CURL_CA_BUNDLE_ENV,
            "CURL_CA_BUNDLE=/etc/ssl/certs/ca-certificates.crt"
        );
        for entry in [
            OFFICIAL_CODEX_CLI_SSL_CERT_FILE_ENV,
            OFFICIAL_CODEX_CLI_GIT_SSL_CAINFO_ENV,
            OFFICIAL_CODEX_CLI_CURL_CA_BUNDLE_ENV,
        ] {
            let (_, value) = entry.split_once('=').expect("env key/value");
            assert_eq!(value, OFFICIAL_CODEX_CLI_CA_BUNDLE);
            assert!(value.starts_with("/etc/ssl/certs/"));
            assert!(!value.contains(".."));
            assert!(!entry.contains("GIT_SSL_NO_VERIFY"));
            assert!(!entry.contains("release_proof=true"));
        }
        assert_eq!(
            OFFICIAL_CODEX_CLI_GIT_CONFIG_COUNT_ENV,
            "GIT_CONFIG_COUNT=2"
        );
        assert_eq!(
            OFFICIAL_CODEX_CLI_GIT_CONFIG_KEY_0_ENV,
            "GIT_CONFIG_KEY_0=http.version"
        );
        assert_eq!(
            OFFICIAL_CODEX_CLI_GIT_CONFIG_VALUE_0_ENV,
            "GIT_CONFIG_VALUE_0=HTTP/1.1"
        );
        assert_eq!(
            OFFICIAL_CODEX_CLI_GIT_CONFIG_KEY_1_ENV,
            "GIT_CONFIG_KEY_1=protocol.version"
        );
        assert_eq!(
            OFFICIAL_CODEX_CLI_GIT_CONFIG_VALUE_1_ENV,
            "GIT_CONFIG_VALUE_1=0"
        );
        for entry in [
            OFFICIAL_CODEX_CLI_GIT_CONFIG_COUNT_ENV,
            OFFICIAL_CODEX_CLI_GIT_CONFIG_KEY_0_ENV,
            OFFICIAL_CODEX_CLI_GIT_CONFIG_VALUE_0_ENV,
            OFFICIAL_CODEX_CLI_GIT_CONFIG_KEY_1_ENV,
            OFFICIAL_CODEX_CLI_GIT_CONFIG_VALUE_1_ENV,
        ] {
            assert!(!entry.contains(".."));
            assert!(!entry.contains("GIT_SSL_NO_VERIFY"));
            assert!(!entry.contains("release_proof=true"));
        }
    }

    #[test]
    fn agent_workspace_cwd_policy_rejects_ambiguous_paths() {
        assert!(agent_workspace_cwd_allowed(
            OFFICIAL_CODEX_CLI_WORKSPACE_CWD
        ));
        assert!(agent_workspace_cwd_allowed("/workspace/kagiroi/subdir"));

        for cwd in [
            "",
            "/",
            "/workspace/",
            "/workspace//kagiroi",
            "/workspace/kagiroi/",
            "/workspace/./kagiroi",
            "/workspace/../root",
            "/tmp/kagiroi",
            " /workspace/kagiroi",
            "/workspace/kagiroi\n",
        ] {
            assert!(!agent_workspace_cwd_allowed(cwd), "{cwd:?}");
        }
    }

    #[test]
    fn agent_workspace_cwd_args_preserve_rest_and_reject_shortcuts() {
        let args = ["cwd=/workspace/kagiroi", "exec", "--json", "ping"];
        let (cwd, rest) = extract_agent_workspace_cwd_args(&args).expect("cwd parse");
        assert_eq!(cwd, Some(OFFICIAL_CODEX_CLI_WORKSPACE_CWD));
        assert_eq!(rest, vec!["exec", "--json", "ping"]);

        assert_eq!(
            extract_agent_workspace_cwd_args(&["cwd=/"]),
            Err(AgentWorkspaceCwdArgError::InvalidOption)
        );
        assert_eq!(
            extract_agent_workspace_cwd_args(&["cwd=/workspace/../root"]),
            Err(AgentWorkspaceCwdArgError::InvalidOption)
        );
        assert_eq!(
            extract_agent_workspace_cwd_args(&[
                "cwd=/workspace/kagiroi",
                "workdir=/workspace/kagiroi"
            ]),
            Err(AgentWorkspaceCwdArgError::DuplicateOption)
        );
    }

    #[test]
    fn official_codex_cli_net_args_reject_malformed_options() {
        let path = "/opt/kagiroi/codex/aarch64-unknown-linux-musl/bin/codex";

        assert_eq!(
            extract_official_codex_cli_net_args(
                path,
                Some(OFFICIAL_CODEX_CLI_APP_ID),
                &["codex_net=maybe"],
            ),
            Err(OfficialCodexCliNetArgError::InvalidOption)
        );
        assert_eq!(
            extract_official_codex_cli_net_args(
                path,
                Some(OFFICIAL_CODEX_CLI_APP_ID),
                &["codex_net=on", "codex_network=app"],
            ),
            Err(OfficialCodexCliNetArgError::DuplicateOption)
        );
        assert_eq!(
            extract_official_codex_cli_net_args(path, None, &["codex_net=off", "--version"])
                .expect("disabled option does not require Codex app id"),
            (false, vec!["--version"])
        );
    }

    #[test]
    fn official_codex_actual_proof_args_are_complete_typed_and_removed_from_argv() {
        let path = "/opt/kagiroi/codex/aarch64-unknown-linux-musl/bin/codex";
        let args = [
            "codex_actual=on",
            "codex_run_id=00112233445566778899aabbccddeeff",
            "codex_source_generation=sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "codex_challenge=sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "codex_command=version",
            "--version",
        ];
        let (proof, rest) =
            extract_official_codex_actual_proof_args(path, Some(OFFICIAL_CODEX_CLI_APP_ID), &args)
                .expect("complete proof context");
        let proof = proof.expect("proof enabled");

        assert_eq!(
            proof.run_id,
            TraceId128::from_bytes([
                0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
                0xee, 0xff,
            ])
        );
        assert_eq!(proof.source_generation, Digest256::from_bytes([0xaa; 32]));
        assert_eq!(proof.challenge_digest, Digest256::from_bytes([0xbb; 32]));
        assert_eq!(proof.command_kind, GUEST_COMMAND_KIND_VERSION);
        assert_eq!(proof.followup_kind, None);
        assert_eq!(rest, vec!["--version"]);
    }

    #[test]
    fn official_codex_actual_sequence_option_is_exact_and_fail_closed() {
        let path = "/opt/kagiroi/codex/aarch64-unknown-linux-musl/bin/codex";
        let prefix = [
            "codex_actual=on",
            "codex_run_id=00112233445566778899aabbccddeeff",
            "codex_source_generation=sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "codex_challenge=sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        ];
        let mut valid = prefix.to_vec();
        valid.extend([
            "codex_command=version",
            "codex_followup=backend_exec",
            "--version",
        ]);
        let (proof, rest) = extract_official_codex_actual_proof_args(
            path,
            Some(OFFICIAL_CODEX_CLI_APP_ID),
            valid.as_slice(),
        )
        .expect("exact sequence proof");
        let proof = proof.expect("proof enabled");
        assert_eq!(proof.command_kind, GUEST_COMMAND_KIND_VERSION);
        assert_eq!(proof.followup_kind, Some(GUEST_COMMAND_KIND_BACKEND_EXEC));
        assert_eq!(rest, vec!["--version"]);

        let backend = OfficialCodexActualProofArgs {
            command_kind: GUEST_COMMAND_KIND_BACKEND_EXEC,
            followup_kind: None,
            ..proof
        };
        assert!(official_codex_actual_sequence_pair_allowed(proof, backend));
        let wrong_run = OfficialCodexActualProofArgs {
            run_id: TraceId128::from_bytes([9; 16]),
            ..backend
        };
        assert!(!official_codex_actual_sequence_pair_allowed(
            proof, wrong_run
        ));
        let duplicate_followup = OfficialCodexActualProofArgs {
            followup_kind: Some(GUEST_COMMAND_KIND_BACKEND_EXEC),
            ..backend
        };
        assert!(!official_codex_actual_sequence_pair_allowed(
            proof,
            duplicate_followup
        ));

        let mut partial = prefix.to_vec();
        partial.push("codex_followup=backend_exec");
        assert_eq!(
            extract_official_codex_actual_proof_args(
                path,
                Some(OFFICIAL_CODEX_CLI_APP_ID),
                partial.as_slice(),
            ),
            Err(OfficialCodexActualProofArgError::PartialContext)
        );

        let mut duplicate = valid.clone();
        duplicate.push("codex_followup=backend_exec");
        assert_eq!(
            extract_official_codex_actual_proof_args(
                path,
                Some(OFFICIAL_CODEX_CLI_APP_ID),
                duplicate.as_slice(),
            ),
            Err(OfficialCodexActualProofArgError::DuplicateOption)
        );

        let mut wrong_pairing = prefix.to_vec();
        wrong_pairing.extend([
            "codex_command=backend_exec",
            "codex_followup=backend_exec",
            "exec",
        ]);
        assert_eq!(
            extract_official_codex_actual_proof_args(
                path,
                Some(OFFICIAL_CODEX_CLI_APP_ID),
                wrong_pairing.as_slice(),
            ),
            Err(OfficialCodexActualProofArgError::InvalidOption)
        );
    }

    #[test]
    fn guest_command_contract_digests_bind_kind_image_workspace_and_argv() {
        let image = Digest256::from_bytes([0x5a; 32]);
        let path = "/opt/kagiroi/codex/aarch64-unknown-linux-musl/bin/codex";
        let version = ["codex", "--version"];
        let base = guest_command_plan_digest(
            GUEST_COMMAND_KIND_VERSION,
            image,
            path,
            OFFICIAL_CODEX_CLI_WORKSPACE_CWD,
            &version,
        );
        assert!(!base.is_zero());
        assert_ne!(
            base,
            guest_command_plan_digest(
                GUEST_COMMAND_KIND_BACKEND_EXEC,
                image,
                path,
                OFFICIAL_CODEX_CLI_WORKSPACE_CWD,
                &version,
            )
        );
        assert_ne!(
            base,
            guest_command_plan_digest(
                GUEST_COMMAND_KIND_VERSION,
                Digest256::from_bytes([0x5b; 32]),
                path,
                OFFICIAL_CODEX_CLI_WORKSPACE_CWD,
                &version,
            )
        );
        assert_ne!(
            base,
            guest_command_plan_digest(
                GUEST_COMMAND_KIND_VERSION,
                image,
                path,
                "/workspace/other",
                &version,
            )
        );
        assert_ne!(
            base,
            guest_command_plan_digest(
                GUEST_COMMAND_KIND_VERSION,
                image,
                path,
                OFFICIAL_CODEX_CLI_WORKSPACE_CWD,
                &["codex", "version"],
            )
        );
        assert_ne!(
            guest_command_workspace_digest(OFFICIAL_CODEX_CLI_WORKSPACE_CWD),
            guest_command_workspace_digest("/workspace/other")
        );
    }

    #[test]
    fn official_codex_actual_proof_args_reject_partial_duplicate_or_unauthorized_context() {
        let path = "/opt/kagiroi/codex/aarch64-unknown-linux-musl/bin/codex";
        assert_eq!(
            extract_official_codex_actual_proof_args(
                path,
                Some(OFFICIAL_CODEX_CLI_APP_ID),
                &["codex_actual=on", "--version"],
            ),
            Err(OfficialCodexActualProofArgError::PartialContext)
        );
        assert_eq!(
            extract_official_codex_actual_proof_args(
                path,
                Some(OFFICIAL_CODEX_CLI_APP_ID),
                &["codex_actual=on", "codex_actual=on"],
            ),
            Err(OfficialCodexActualProofArgError::DuplicateOption)
        );

        let complete = [
            "codex_actual=on",
            "codex_run_id=00112233445566778899aabbccddeeff",
            "codex_source_generation=sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "codex_challenge=sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "codex_command=backend_exec",
            "exec",
        ];
        assert_eq!(
            extract_official_codex_actual_proof_args(path, Some("org.example.Other"), &complete),
            Err(OfficialCodexActualProofArgError::MissingAppId)
        );
        assert_eq!(
            extract_official_codex_actual_proof_args(
                "/usr/bin/codex",
                Some(OFFICIAL_CODEX_CLI_APP_ID),
                &complete,
            ),
            Err(OfficialCodexActualProofArgError::PathDenied)
        );
        assert_eq!(
            extract_official_codex_actual_proof_args(
                path,
                Some(OFFICIAL_CODEX_CLI_APP_ID),
                &["codex_run_id=00112233445566778899AABBCCDDEEFF"],
            ),
            Err(OfficialCodexActualProofArgError::InvalidOption)
        );
    }

    #[test]
    fn collaboration_envelope_decodes_bounded_prompt_and_builds_exact_exec_argv() {
        let prompt = "workspace digest を確認\n家族的に返答";
        let owned = collaboration_args(1, prompt, None, None);
        let refs = owned.iter().map(String::as_str).collect::<Vec<_>>();
        let (collaboration, rest) =
            extract_official_codex_collaboration_args(refs.as_slice()).expect("turn one");
        let collaboration = collaboration.expect("collaboration envelope");

        assert_eq!(
            collaboration.task_id(),
            decode_lower_hex::<16>(COLLABORATION_TASK_ID).expect("task id")
        );
        assert_eq!(
            collaboration.request_nonce(),
            decode_lower_hex::<16>(COLLABORATION_TURN_ONE_NONCE).expect("request nonce")
        );
        assert_eq!(collaboration.turn(), 1);
        assert_eq!(collaboration.prompt(), prompt);
        assert_eq!(
            collaboration.prompt_digest(),
            official_codex_collaboration_prompt_digest(prompt)
        );
        assert!(collaboration.resume_thread_id().is_none());
        assert!(collaboration.previous_response_digest().is_none());
        assert!(rest.is_empty());
        let child_argv = official_codex_collaboration_argv(&collaboration);
        assert_eq!(
            child_argv,
            vec![
                String::from("codex"),
                String::from("exec"),
                String::from("--skip-git-repo-check"),
                String::from("--ignore-user-config"),
                String::from("--json"),
                String::from(prompt),
            ]
        );
        assert!(child_argv.iter().all(|arg| {
            !arg.starts_with("codex_task_id=") && !arg.starts_with("codex_request_nonce=")
        }));
    }

    #[test]
    fn collaboration_turn_two_requires_prior_binding_and_places_resume_after_flags() {
        let thread_id = "0199a213-81c0-7800-8aa1-bbab2a035a53";
        let previous = official_codex_agent_message_digest("turn one response");
        let owned = collaboration_args(2, "remember turn one", Some(thread_id), Some(previous));
        let refs = owned.iter().map(String::as_str).collect::<Vec<_>>();
        let (collaboration, rest) =
            extract_official_codex_collaboration_args(refs.as_slice()).expect("turn two");
        let collaboration = collaboration.expect("collaboration envelope");

        assert_eq!(
            collaboration.task_id(),
            decode_lower_hex::<16>(COLLABORATION_TASK_ID).expect("task id")
        );
        assert_eq!(
            collaboration.request_nonce(),
            decode_lower_hex::<16>(COLLABORATION_TURN_TWO_NONCE).expect("request nonce")
        );
        assert_eq!(collaboration.turn(), 2);
        assert_eq!(collaboration.resume_thread_id(), Some(thread_id));
        assert_eq!(collaboration.previous_response_digest(), Some(previous));
        assert!(rest.is_empty());
        assert_eq!(
            official_codex_collaboration_argv(&collaboration),
            vec![
                String::from("codex"),
                String::from("exec"),
                String::from("--skip-git-repo-check"),
                String::from("--ignore-user-config"),
                String::from("--json"),
                String::from("resume"),
                String::from(thread_id),
                String::from("remember turn one"),
            ]
        );

        let proof = OfficialCodexActualProofArgs {
            run_id: TraceId128::from_bytes([1; 16]),
            source_generation: Digest256::from_bytes([2; 32]),
            challenge_digest: Digest256::from_bytes([3; 32]),
            command_kind: GUEST_COMMAND_KIND_BACKEND_EXEC,
            followup_kind: None,
        };
        assert!(official_codex_collaboration_proof_allowed(
            proof,
            &collaboration
        ));
    }

    #[test]
    fn collaboration_envelope_rejects_digest_chunk_and_continuity_ambiguity() {
        let wrong_digest = [
            "codex_task_id=00112233445566778899aabbccddeeff",
            "codex_request_nonce=102132435465768798a9bacbdcedfe0f",
            "codex_turn=1",
            "codex_prompt_chunks=1",
            "codex_prompt_digest=sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "codex_prompt_chunk_0=68656c6c6f",
        ];
        assert!(matches!(
            extract_official_codex_collaboration_args(&wrong_digest),
            Err(OfficialCodexCollaborationArgError::PromptDigestMismatch)
        ));

        let missing_chunk = [
            "codex_task_id=00112233445566778899aabbccddeeff",
            "codex_request_nonce=102132435465768798a9bacbdcedfe0f",
            "codex_turn=1",
            "codex_prompt_chunks=2",
            "codex_prompt_digest=sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "codex_prompt_chunk_0=68656c6c6f",
        ];
        assert!(matches!(
            extract_official_codex_collaboration_args(&missing_chunk),
            Err(OfficialCodexCollaborationArgError::PartialEnvelope)
        ));

        let turn_two_without_prior = collaboration_args(2, "hello", None, None);
        let refs = turn_two_without_prior
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>();
        assert!(matches!(
            extract_official_codex_collaboration_args(refs.as_slice()),
            Err(OfficialCodexCollaborationArgError::PartialEnvelope)
        ));

        let invalid_variant = "0199a213-81c0-7800-7aa1-bbab2a035a53";
        let invalid_thread = collaboration_args(
            2,
            "hello",
            Some(invalid_variant),
            Some(official_codex_agent_message_digest("turn one response")),
        );
        let refs = invalid_thread
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>();
        assert!(matches!(
            extract_official_codex_collaboration_args(refs.as_slice()),
            Err(OfficialCodexCollaborationArgError::InvalidOption)
        ));
    }

    #[test]
    fn collaboration_envelope_rejects_missing_invalid_zero_and_duplicate_identities() {
        for missing_prefix in ["codex_task_id=", "codex_request_nonce="] {
            let mut args = collaboration_args(1, "hello", None, None);
            args.retain(|arg| !arg.starts_with(missing_prefix));
            let refs = args.iter().map(String::as_str).collect::<Vec<_>>();
            assert!(matches!(
                extract_official_codex_collaboration_args(refs.as_slice()),
                Err(OfficialCodexCollaborationArgError::PartialEnvelope)
            ));
        }

        for (key, invalid) in [
            ("codex_task_id", "00112233445566778899AABBCCDDEEFF"),
            ("codex_task_id", "00000000000000000000000000000000"),
            ("codex_task_id", "00112233445566778899aabbccddee"),
            ("codex_task_id", "00112233445566778899aabbccddeefg"),
            ("codex_request_nonce", "102132435465768798A9BACBDCEDFE0F"),
            ("codex_request_nonce", "00000000000000000000000000000000"),
            ("codex_request_nonce", "102132435465768798a9bacbdcedfe"),
            ("codex_request_nonce", "102132435465768798a9bacbdcedfe0g"),
        ] {
            let prefix = alloc::format!("{key}=");
            let mut args = collaboration_args(1, "hello", None, None);
            let field = args
                .iter_mut()
                .find(|arg| arg.starts_with(prefix.as_str()))
                .expect("identity field");
            *field = alloc::format!("{key}={invalid}");
            let refs = args.iter().map(String::as_str).collect::<Vec<_>>();
            assert!(matches!(
                extract_official_codex_collaboration_args(refs.as_slice()),
                Err(OfficialCodexCollaborationArgError::InvalidOption)
            ));
        }

        for (key, value) in [
            ("codex_task_id", COLLABORATION_TASK_ID),
            ("codex_request_nonce", COLLABORATION_TURN_ONE_NONCE),
        ] {
            let mut args = collaboration_args(1, "hello", None, None);
            args.push(alloc::format!("{key}={value}"));
            let refs = args.iter().map(String::as_str).collect::<Vec<_>>();
            assert!(matches!(
                extract_official_codex_collaboration_args(refs.as_slice()),
                Err(OfficialCodexCollaborationArgError::DuplicateOption)
            ));
        }
    }

    #[test]
    fn collaboration_plan_digest_binds_prior_response_task_and_nonce_without_argv_exposure() {
        let thread_id = "0199a213-81c0-7800-8aa1-bbab2a035a53";
        let previous = official_codex_agent_message_digest("turn one response");
        let owned = collaboration_args(2, "turn two", Some(thread_id), Some(previous));
        let refs = owned.iter().map(String::as_str).collect::<Vec<_>>();
        let (collaboration, _) =
            extract_official_codex_collaboration_args(refs.as_slice()).expect("turn two");
        let collaboration = collaboration.expect("collaboration");
        let argv_owned = official_codex_collaboration_argv(&collaboration);
        let argv = argv_owned.iter().map(String::as_str).collect::<Vec<_>>();
        let base = guest_command_collaboration_plan_digest(
            GUEST_COMMAND_KIND_BACKEND_EXEC,
            Digest256::from_bytes([4; 32]),
            "/opt/kagiroi/codex/aarch64-unknown-linux-musl/bin/codex",
            OFFICIAL_CODEX_CLI_WORKSPACE_CWD,
            argv.as_slice(),
            &collaboration,
        );

        let changed_owned = collaboration_args(
            2,
            "turn two",
            Some(thread_id),
            Some(official_codex_agent_message_digest("different response")),
        );
        let changed_refs = changed_owned.iter().map(String::as_str).collect::<Vec<_>>();
        let (changed, _) = extract_official_codex_collaboration_args(changed_refs.as_slice())
            .expect("changed turn two");
        let changed = changed.expect("changed collaboration");
        assert_ne!(
            base,
            guest_command_collaboration_plan_digest(
                GUEST_COMMAND_KIND_BACKEND_EXEC,
                Digest256::from_bytes([4; 32]),
                "/opt/kagiroi/codex/aarch64-unknown-linux-musl/bin/codex",
                OFFICIAL_CODEX_CLI_WORKSPACE_CWD,
                argv.as_slice(),
                &changed,
            )
        );

        for changed_owned in [
            collaboration_args_with_identity(
                2,
                "turn two",
                Some(thread_id),
                Some(previous),
                "11112233445566778899aabbccddeeff",
                COLLABORATION_TURN_TWO_NONCE,
            ),
            collaboration_args_with_identity(
                2,
                "turn two",
                Some(thread_id),
                Some(previous),
                COLLABORATION_TASK_ID,
                "212233445566778899aabbccddeeff00",
            ),
        ] {
            let changed_refs = changed_owned.iter().map(String::as_str).collect::<Vec<_>>();
            let (changed, rest) =
                extract_official_codex_collaboration_args(changed_refs.as_slice())
                    .expect("changed identity collaboration");
            assert!(rest.is_empty());
            let changed = changed.expect("changed identity");
            assert_eq!(official_codex_collaboration_argv(&changed), argv_owned);
            assert_ne!(
                base,
                guest_command_collaboration_plan_digest(
                    GUEST_COMMAND_KIND_BACKEND_EXEC,
                    Digest256::from_bytes([4; 32]),
                    "/opt/kagiroi/codex/aarch64-unknown-linux-musl/bin/codex",
                    OFFICIAL_CODEX_CLI_WORKSPACE_CWD,
                    argv.as_slice(),
                    &changed,
                )
            );
        }
    }

    #[test]
    fn collaboration_envelope_detector_is_allocation_free_shape_only() {
        let command = "spawn-elf-path /opt/kagiroi/codex/aarch64-unknown-linux-musl/bin/codex codex_turn=1 codex_prompt_chunks=1 codex_prompt_digest=sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa codex_prompt_chunk_0=68656c6c6f";
        let chars = command.chars().collect::<Vec<_>>();
        assert!(official_codex_collaboration_envelope_chars(
            chars.as_slice()
        ));

        for non_envelope in [
            "spawn-elf-path /bin/app codex_turn=1",
            "spawn-elf-path /bin/app codex_turn=1 codex_prompt_chunks=1 codex_prompt_digest=sha256:aa",
            "echo codex_turn=1 codex_prompt_chunks=1 codex_prompt_digest=sha256:aa codex_prompt_chunk_0=aa",
        ] {
            let chars = non_envelope.chars().collect::<Vec<_>>();
            assert!(!official_codex_collaboration_envelope_chars(
                chars.as_slice()
            ));
        }

        let truncated_sensitive = "spawn-elf-path /bin/app codex_prompt_chunk_0=736563726574";
        let chars = truncated_sensitive.chars().collect::<Vec<_>>();
        assert!(official_codex_collaboration_envelope_chars(
            chars.as_slice()
        ));
    }
}
#[test]
fn serial_policy_v6_carries_fresh_claim_rollback_authority() {
    assert_eq!(POLICY_REV, 6);
    assert_ne!(SERIAL_RIGHTS & (1 << 5), 0);
    assert!(
        CAP_WHITELIST_COMMON
            .iter()
            .all(|entry| entry.rights & (1 << 5) != 0)
    );
    assert!(
        MANIFEST_RULES
            .iter()
            .filter(|rule| matches!(rule.name, "serial" | "com1"))
            .all(|rule| rule.rights & (1 << 5) != 0)
    );
}
