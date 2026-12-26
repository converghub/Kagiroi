use crate::shell::outcome::Outcome;
use crate::ui::runtime as ui_runtime;
use crate::ui::runtime::RenderRequest;
use crate::*;
use abi::namespace::NamespaceConfig;
use abi::spawn::{
    APP_PACKAGE_STORE_NIX, AppRuntimeProfile, DBUS_POLICY_FLAG_INTERNAL_BUS, EntryKind,
    IMAGE_REF_FLAG_PATH_REF, IME_POLICY_FLAG_ENABLED, ImageKind, IntegrityPolicy,
    PORTAL_POLICY_FLAG_BRIDGE, RuntimeId, SandboxServiceKind, WAYLAND_SESSION_FLAG_REQUIRED,
};
use alloc::string::{String, ToString};
use ioos::cap;
use kagiroi_compat_rt as lc_spawn_proc;

static POWER_SUSPENDED: AtomicBool = AtomicBool::new(false);

const WAYLAND_PROBE_QUEUE_EFFECT_CODE_V1: u32 = 0x5750_0001;

fn wayland_probe_xdg_toplevel() -> bool {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    let (kind, image, digest) = {
        use sha2::{Digest, Sha256};

        let image: &[u8] = include_bytes!(concat!(
            env!("OUT_DIR"),
            "/wayland_probe_xdg_toplevel.elf"
        ));
        (ImageKind::ELF, image, <[u8; 32]>::from(Sha256::digest(image)))
    };
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    let (kind, image, digest) = {
        let image = WAYLAND_PROBE_XDG_TOPLEVEL_BIN;
        let Ok(digest) = ioos::kex::parse_kex(image).and_then(|image| image.verified_image_digest())
        else {
            return false;
        };
        (ImageKind::KEX, image, digest)
    };
    if !crate::orchestrator::spawn::reserve_wayland_probe_diagnostic() {
        framebuffer::write_str("[wayland probe] already pending\n");
        return false;
    }
    let mut request = libos_common::spawn_request::SpawnRequestBuilder::new();
    request
        .set_runtime(RuntimeId::LINUX)
        .set_entry_kind(EntryKind::LIBOS)
        .set_sandbox_service(SandboxServiceKind::USER)
        .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH)
        .set_integrity_hash(&digest)
        .set_image(kind, image);
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    request.add_arg("--socket");
    let queued = request.build().is_ok_and(|payload| {
        crate::orchestrator::spawn::spawn_enqueue_payload(
            payload,
            crate::orchestrator::spawn::WAYLAND_PROBE_DIAGNOSTIC_SOURCE,
            None,
        )
    });
    framebuffer::write_str(if queued {
        "[wayland probe] queued\n"
    } else {
        "[wayland probe] enqueue failed\n"
    });
    if !queued {
        crate::orchestrator::spawn::release_unqueued_wayland_probe_diagnostic();
    }
    queued
}

/// Experimental: launches the Wayland probe with a shared-page channel
/// instead of AF_UNIX (`WAYLAND_SESSION_FLAG_CHANNEL_V1`).
fn wayland_probe_xdg_toplevel_channel() -> bool {
    let Ok(digest) = ioos::kex::parse_kex(WAYLAND_PROBE_XDG_TOPLEVEL_BIN)
        .and_then(|image| image.verified_image_digest())
    else {
        framebuffer::write_str("[wayland probe channel] image digest failed\n");
        return false;
    };
    if !crate::orchestrator::spawn::reserve_wayland_probe_diagnostic() {
        framebuffer::write_str("[wayland probe] already pending\n");
        return false;
    }
    match crate::runtime::tasks::wayland_channel_clients::launch_with_channel(
        WAYLAND_PROBE_XDG_TOPLEVEL_BIN,
        &digest,
        crate::orchestrator::spawn::WAYLAND_PROBE_DIAGNOSTIC_SOURCE,
    ) {
        Ok(()) => {
            framebuffer::write_str("[wayland probe channel] queued\n");
            true
        }
        Err(error) => {
            crate::orchestrator::spawn::release_unqueued_wayland_probe_diagnostic();
            crate::serial_println!(
                "[WAYLAND][CHANNEL] launch failed error={:?} role=diagnostic_fallback acceptance_eligible=0 direct_merge=0 release_proof=0",
                error
            );
            framebuffer::write_str("[wayland probe channel] launch failed\n");
            false
        }
    }
}

fn storage_acl_test() {
    let cfg = lc_spawn_proc::exo_namespace_query(0).unwrap_or_else(|_| NamespaceConfig::root());
    let current = cfg.fs;
    let mut deny_raw = current.raw().wrapping_add(1);
    if deny_raw == 0 || deny_raw == current.raw() {
        deny_raw = current.raw().wrapping_add(2);
        if deny_raw == 0 {
            deny_raw = 1;
        }
    }
    let mask = 0x1u32;
    let deny_primary = lc_spawn_proc::storage_namespace_grant(deny_raw, mask);
    match deny_primary {
        Err(err) => {
            crate::serial_println!("[FS] storage acl deny ok ns=0x{:x} err={:?}", deny_raw, err);
        }
        Ok(()) => {
            crate::serial_println!(
                "[FS] storage acl deny bypass ns=0x{:x} note=cross_allowed",
                deny_raw
            );
            let invalid_mask = 1u32 << 31;
            match lc_spawn_proc::storage_namespace_grant(deny_raw, invalid_mask) {
                Err(err) => {
                    crate::serial_println!(
                        "[FS] storage acl deny ok ns=0x{:x} err={:?} note=invalid_mask",
                        deny_raw,
                        err
                    );
                }
                Ok(()) => {
                    crate::serial_println!(
                        "[FS] storage acl deny unexpected ns=0x{:x} note=invalid_mask_allowed",
                        deny_raw
                    );
                }
            }
        }
    }
    match lc_spawn_proc::storage_namespace_grant(current.raw(), mask) {
        Ok(()) => {
            crate::serial_println!("[FS] storage acl grant ok ns=0x{:x}", current.raw());
        }
        Err(err) => {
            crate::serial_println!(
                "[FS] storage acl grant failed ns=0x{:x} err={:?}",
                current.raw(),
                err
            );
        }
    }
}

const CODEX_LINUX_COMPAT_TIMEOUT_MS: u64 = 12_000;
const CODEX_DEFERRED_PRODUCT_CAPACITY: usize = 4;

use crate::orchestrator::spawn::{SpawnRequestHandle, SpawnTrackedResponsePoll};
use crate::util::sync::Mutex;
use core::sync::atomic::{AtomicBool, Ordering};

struct CodexDeferredCommand {
    command: alloc::vec::Vec<char>,
    line_seq: u64,
    source: u8,
}

static CODEX_DEFERRED_COMMANDS: Mutex<alloc::collections::VecDeque<CodexDeferredCommand>> =
    Mutex::new(alloc::collections::VecDeque::new());
static CODEX_DEFERRED_RELEASE_ACTIVE: AtomicBool = AtomicBool::new(false);

pub(crate) enum CodexLinuxCompatGate {
    Ready { pid: u32, req_seq: u64 },
    Defer { phase: &'static str },
    Blocked { reason: &'static str },
}

#[derive(Clone, Copy)]
pub(crate) struct CodexLinuxCompatProvenance {
    pub(crate) pid: u32,
    pub(crate) req_seq: u64,
    pub(crate) descriptor: abi::spawn::LinuxCompatReadyV1,
    handle: SpawnRequestHandle,
}

#[derive(Clone, Copy)]
enum CodexLinuxCompatState {
    Idle,
    Awaiting {
        handle: SpawnRequestHandle,
        deadline_ms: u64,
    },
    Ready(CodexLinuxCompatProvenance),
    Blocked(&'static str),
}

static CODEX_LINUX_COMPAT: Mutex<CodexLinuxCompatState> = Mutex::new(CodexLinuxCompatState::Idle);
static CODEX_LINUX_COMPAT_ASKED_IN: Mutex<Option<crate::runtime::launch_report::Origin>> =
    Mutex::new(None);

fn live_linux_compat(pid: u32) -> bool {
    abi::proc::exact_pid_identity_is_valid_v1(pid)
        && kagiroi_rt::linux_forward::bound_pid().is_ok_and(|bound| bound == pid)
}

pub(crate) fn codex_linux_compat_provenance() -> Option<CodexLinuxCompatProvenance> {
    match *CODEX_LINUX_COMPAT.lock() {
        CodexLinuxCompatState::Ready(proof) if live_linux_compat(proof.pid) => Some(proof),
        _ => None,
    }
}

pub(crate) fn codex_linux_compat_product_gate() -> CodexLinuxCompatGate {
    codex_linux_compat_tick();
    match *CODEX_LINUX_COMPAT.lock() {
        CodexLinuxCompatState::Ready(proof) => CodexLinuxCompatGate::Ready {
            pid: proof.pid,
            req_seq: proof.req_seq,
        },
        CodexLinuxCompatState::Idle => CodexLinuxCompatGate::Defer { phase: "idle" },
        CodexLinuxCompatState::Awaiting { .. } => CodexLinuxCompatGate::Defer { phase: "awaiting" },
        CodexLinuxCompatState::Blocked(reason) => CodexLinuxCompatGate::Blocked { reason },
    }
}

pub(crate) fn codex_defer_product_command(command: &[char], line_seq: u64, source: u8) -> bool {
    let mut queue = CODEX_DEFERRED_COMMANDS.lock();
    if queue.iter().any(|pending| pending.line_seq == line_seq && pending.source == source) {
        return true;
    }
    if queue.len() >= CODEX_DEFERRED_PRODUCT_CAPACITY {
        return false;
    }
    queue.push_back(CodexDeferredCommand { command: command.to_vec(), line_seq, source });
    true
}

fn codex_linux_compat_say(text: &str) {
    let origin = (*CODEX_LINUX_COMPAT_ASKED_IN.lock())
        .unwrap_or_else(crate::runtime::launch_report::origin);
    crate::runtime::launch_report::say(origin, &format!("[codex] {text}"));
}

fn codex_linux_compat_report_blocked(reason: &'static str) {
    let mut queue = CODEX_DEFERRED_COMMANDS.lock();
    while let Some(pending) = queue.pop_front() {
        crate::serial_println!(
            "[CODEX][LINUX_COMPAT] phase=blocked reason={} line_seq={} source={}",
            reason, pending.line_seq, pending.source
        );
    }
    drop(queue);
    codex_linux_compat_say(&format!("LinuxCompat の準備を確認できませんでした ({reason})。"));
}

fn codex_release_one_deferred_command() {
    if CODEX_DEFERRED_RELEASE_ACTIVE.swap(true, Ordering::AcqRel) {
        return;
    }
    if codex_linux_compat_provenance().is_some() {
        let pending = CODEX_DEFERRED_COMMANDS.lock().pop_front();
        if let Some(pending) = pending {
            handle_command_vec_with_meta(&pending.command, false, pending.line_seq, pending.source);
        }
    }
    CODEX_DEFERRED_RELEASE_ACTIVE.store(false, Ordering::Release);
}

pub(crate) fn codex_linux_compat_tick() {
    use crate::orchestrator::spawn::{spawn_take_tracked_late_response, spawn_take_tracked_response};

    let next = {
        let mut state = CODEX_LINUX_COMPAT.lock();
        let next = match *state {
            CodexLinuxCompatState::Awaiting { handle, deadline_ms } => {
                match spawn_take_tracked_response(handle) {
                    SpawnTrackedResponsePoll::Pending if crate::orchestrator::monotonic_ms() < deadline_ms => None,
                    SpawnTrackedResponsePoll::Pending => Some(CodexLinuxCompatState::Blocked("readiness_timeout")),
                    SpawnTrackedResponsePoll::Lost => Some(CodexLinuxCompatState::Blocked("readiness_response_lost")),
                    SpawnTrackedResponsePoll::Ready(tracked) => {
                        let response = tracked.response;
                        let proof = tracked.linux_compat_ready.filter(|_| {
                            tracked.handle == handle
                                && response.status == abi::spawn::SPAWN_RESP_STATUS_OK
                                && response.reason == abi::spawn::SPAWN_REASON_NONE
                                && response.cap_count == 0
                                && response.req_seq != 0
                                && live_linux_compat(response.pid)
                        });
                        Some(match proof {
                            Some(descriptor) => CodexLinuxCompatState::Ready(CodexLinuxCompatProvenance {
                                pid: response.pid, req_seq: response.req_seq, descriptor, handle,
                            }),
                            None => CodexLinuxCompatState::Blocked("linux_compat_not_ready"),
                        })
                    }
                }
            }
            CodexLinuxCompatState::Ready(proof) if !live_linux_compat(proof.pid)
                || spawn_take_tracked_late_response(proof.handle, |_| true).is_some() =>
            {
                Some(CodexLinuxCompatState::Blocked("linux_compat_binding_changed"))
            }
            _ => None,
        };
        if let Some(next) = next {
            *state = next;
        }
        next
    };
    match next {
        Some(CodexLinuxCompatState::Ready(proof)) => {
            crate::serial_println!("[CODEX][LINUX_COMPAT] phase=ready pid={} req_seq={}", proof.pid, proof.req_seq);
            codex_linux_compat_say("LinuxCompat が準備できました。");
        }
        Some(CodexLinuxCompatState::Blocked(reason)) => codex_linux_compat_report_blocked(reason),
        _ => {}
    }
    codex_release_one_deferred_command();
}

fn codex_linux_compat_prepare() {
    use crate::orchestrator::spawn::{spawn_enqueue_linux_compat_ready, spawn_reserve_tracked_handle};

    codex_linux_compat_tick();
    let mut state = CODEX_LINUX_COMPAT.lock();
    match *state {
        CodexLinuxCompatState::Ready(_) => framebuffer::write_str("[codex] LinuxCompat は準備済みです。\n"),
        CodexLinuxCompatState::Awaiting { .. } => framebuffer::write_str("[codex] LinuxCompat の準備を確認しています。\n"),
        CodexLinuxCompatState::Blocked(reason) => {
            let reason = format!("[codex] LinuxCompat の準備を確認できませんでした ({reason})。\n");
            framebuffer::write_str(&reason);
        }
        CodexLinuxCompatState::Idle => {
            let handle = spawn_reserve_tracked_handle();
            let deadline_ms = crate::orchestrator::monotonic_ms().saturating_add(CODEX_LINUX_COMPAT_TIMEOUT_MS);
            *CODEX_LINUX_COMPAT_ASKED_IN.lock() = Some(crate::runtime::launch_report::origin());
            if spawn_enqueue_linux_compat_ready(handle, deadline_ms).is_err() {
                *state = CodexLinuxCompatState::Blocked("readiness_enqueue_failed");
                drop(state);
                codex_linux_compat_report_blocked("readiness_enqueue_failed");
                return;
            }
            *state = CodexLinuxCompatState::Awaiting { handle, deadline_ms: deadline_ms.saturating_add(1_000) };
            framebuffer::write_str("[codex] LinuxCompat の準備を確認しています。\n");
        }
    }
}
