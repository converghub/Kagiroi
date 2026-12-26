//! Fixed no-network/no-secret GTK workload. Ordinary OCI V3 admission remains
//! owned by OrchestratorOS; no tracked stdout-sink contract is bypassed here.
use super::mac_graphics_gtk_contract::{
    Failure, LaunchIdentity, LaunchState, SpawnBinding, SpawnReceipt, SurfaceState,
};
use crate::util::sync::Mutex;
#[cfg(not(feature = "gtk-cold-search119"))]
use abi::spawn::AppRuntimeProfile;
use abi::spawn::SpawnResponseV2;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

#[cfg(feature = "gtk-cold-search119")]
pub(crate) use super::mac_graphics_gtk_contract::tracked_stdout_control_source;
pub(crate) use super::mac_graphics_gtk_contract::{APP_ID, SOURCE, dispatch_main_transport};
#[cfg(not(feature = "gtk-cold-search119"))]
static LAUNCH: Mutex<LaunchState> = Mutex::new(LaunchState::new());
#[cfg(feature = "gtk-cold-search119")]
static LAUNCH: Mutex<LaunchState> = Mutex::new(LaunchState::new_with_tracked_stdout());
static SURFACE: Mutex<SurfaceState> = Mutex::new(SurfaceState::new());
static DBUS_PROBE: Mutex<libos_common::mac_graphics_dbus_probe::Recorder> =
    Mutex::new(libos_common::mac_graphics_dbus_probe::Recorder::new());
static CONFIGURE_CPU: Mutex<super::mac_graphics_gtk_contract::ConfigureCpuProbe> =
    Mutex::new(super::mac_graphics_gtk_contract::ConfigureCpuProbe::new());
static GTK_PROGRESS_ATTEMPTED: AtomicBool = AtomicBool::new(false);
static GTK_PROGRESS: Mutex<Option<libos_common::mac_graphics_gtk_progress::ProgressV1>> =
    Mutex::new(None);
static GTK_LIFECYCLE_ATTEMPTED: AtomicBool = AtomicBool::new(false);
static GTK_LIFECYCLE: Mutex<Option<libos_common::mac_graphics_gtk_lifecycle::LifecycleV1>> =
    Mutex::new(None);
pub(crate) fn gtk_lifecycle_observation()
-> Option<libos_common::mac_graphics_gtk_lifecycle::LifecycleV1> {
    *GTK_LIFECYCLE.lock()
}
fn observe_gtk_lifecycle_once(spawn: &SpawnReceipt) {
    if GTK_LIFECYCLE_ATTEMPTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let value = super::mac_graphics_gtk_contract::read_gtk_lifecycle(
        spawn.response.pid,
        spawn.binding,
        kagiroi_compat_rt::observe_exit_status,
    );
    *GTK_LIFECYCLE.lock() = value;
}
pub(crate) fn gtk_progress_observation()
-> Option<libos_common::mac_graphics_gtk_progress::ProgressV1> {
    *GTK_PROGRESS.lock()
}
fn observe_gtk_progress_once(spawn: &SpawnReceipt, now: u64) {
    if GTK_PROGRESS_ATTEMPTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let key = match CONFIGURE_CPU.try_lock() {
        None => Err(()),
        Some(probe) => Ok(probe.key()),
    };
    // The configure guard has ended before the Core try-only read.
    let observation = super::mac_graphics_gtk_contract::read_configure_progress(
        spawn.response.pid,
        spawn.binding,
        key,
        |key| crate::runtime::tasks::gtk_progress_for_configure(key, now),
    );
    *GTK_PROGRESS.lock() = Some(observation);
}
static APP_ID_OBSERVED: AtomicBool = AtomicBool::new(false);
static STARTUP_CPU: Mutex<super::mac_graphics_gtk_contract::StartupCpuProbe> =
    Mutex::new(super::mac_graphics_gtk_contract::StartupCpuProbe::new());
static WAIT_GUARD: Mutex<Result<libos_common::mac_graphics_gtk_surface::GtkWaitGuardV1, ()>> =
    Mutex::new(Ok(
        libos_common::mac_graphics_gtk_surface::GtkWaitGuardV1::not_applicable(),
    ));

pub(crate) fn wait_guard_observation()
-> Result<libos_common::mac_graphics_gtk_surface::GtkWaitGuardV1, ()> {
    *WAIT_GUARD.lock()
}

fn observe_wait_guard_end(key: super::mac_graphics_gtk_contract::StartupCpuKey) {
    use kagiroi_rt::dispatch_wait::QueryOutcomeV1;
    use libos_common::mac_graphics_gtk_surface::GtkWaitGuardV1;
    {
        let mut slot = WAIT_GUARD.lock();
        let Ok(current) = *slot else {
            return;
        };
        if current.target_pid != key.pid
            || current.request_seq != key.request_seq
            || current.request_trace != key.request_trace
        {
            *slot = Err(());
            return;
        }
        *slot = Err(()); // an in-flight or unknown effect cannot masquerade as NotQueried
    }
    let value = match kagiroi_rt::dispatch_wait::query_once(key.pid) {
        QueryOutcomeV1::InvalidTarget => None,
        QueryOutcomeV1::UnsupportedAbi => {
            GtkWaitGuardV1::unsupported_abi(key.pid, key.request_seq, key.request_trace)
        }
        QueryOutcomeV1::AbiQueryUnavailable { raw_result } => {
            GtkWaitGuardV1::abi_query_unavailable(
                key.pid,
                key.request_seq,
                key.request_trace,
                raw_result,
            )
        }
        QueryOutcomeV1::Attempted { raw_result, reply } => GtkWaitGuardV1::from_query(
            key.pid,
            key.request_seq,
            key.request_trace,
            raw_result,
            &reply,
        ),
    };
    *WAIT_GUARD.lock() = value.ok_or(());
}

fn startup_cpu_query(
    pid: u32,
) -> (
    Option<super::mac_graphics_gtk_contract::StartupCpuSample>,
    &'static str,
) {
    use super::mac_graphics_gtk_contract::{STARTUP_PEERS_MAX, StartupCpuSample, StartupPeerCpu};
    let mut entries = [abi::proc::ProcStatEntryV1::default(); 64];
    let Some((header, count)) = ioos::sched::proc_stats(&mut entries) else {
        return (None, "snapshot_unavailable");
    };
    if header.version != abi::proc::SNAPSHOT_VERSION_V1
        || count > entries.len()
        || header.returned_count as usize != count
    {
        return (None, "snapshot_shape_invalid");
    }
    let mut found = entries[..count].iter().filter(|entry| entry.pid == pid);
    let Some(entry) = found.next() else {
        return (None, "main_entry_not_present");
    };
    if found.next().is_some() || entry.linux_tgid != pid {
        return (None, "main_identity_mismatch_or_duplicate");
    }
    let mut peers = [StartupPeerCpu::EMPTY; STARTUP_PEERS_MAX];
    let mut peer_count = 0usize;
    let mut peer_dropped = 0u32;
    for peer in entries[..count].iter().filter(|e| e.pid != pid) {
        if peer_count < STARTUP_PEERS_MAX {
            peers[peer_count] = StartupPeerCpu {
                pid: peer.pid,
                linux_tgid: peer.linux_tgid,
                total_ticks: peer.total_ticks,
                last_run_tick: peer.last_run_tick,
                state: peer.state as u32,
                current_core: peer.current_core,
            };
            peer_count += 1;
        } else {
            peer_dropped += 1;
        }
    }
    (
        Some(StartupCpuSample {
            scheduler_ticks: header.scheduler_ticks,
            total_ticks: entry.total_ticks,
            last_run_tick: entry.last_run_tick,
            state: entry.state as u32,
            current_core: entry.current_core,
            active_count: header.active_count,
            returned_count: header.returned_count,
            truncated_count: header.truncated_count,
            peer_count: peer_count as u32,
            peer_dropped,
            peers,
        }),
        if header.truncated_count == 0 {
            "main_present"
        } else {
            "main_present_snapshot_truncated"
        },
    )
}
fn observe_startup_cpu_start(
    key: super::mac_graphics_gtk_contract::StartupCpuKey,
    controller_ms: u64,
) {
    if !STARTUP_CPU.lock().reserve_start(key) {
        return;
    }
    *WAIT_GUARD.lock() = libos_common::mac_graphics_gtk_surface::GtkWaitGuardV1::not_queried(
        key.pid,
        key.request_seq,
        key.request_trace,
    )
    .ok_or(());
    let (sample, status) = startup_cpu_query(key.pid);
    let real_clock_ms = crate::orchestrator::frame_clock_ms();
    STARTUP_CPU
        .lock()
        .retain_start(key, sample, status, controller_ms, real_clock_ms);
}
/// Called only after AwaitAuth accepted AUTH EXTERNAL for a bound DBus peer.
/// The returned reservation carries the original full PID/request/trace key.
pub(crate) fn observe_auth_external_accepted(peer_pid: u32) {
    super::mac_graphics_gtk_contract::observe_auth_midpoint(
        &STARTUP_CPU,
        peer_pid,
        crate::orchestrator::frame_clock_ms,
    );
}

#[cfg(feature = "mac-graphics-interaction12")]
pub(crate) fn observe_startup_auth_connection(
    peer_pid: u32,
    connection: u32,
) -> Option<libos_common::control_retirement_probe::HelloToken> {
    let first = STARTUP_CPU.lock().note_milestone_auth(peer_pid, connection);
    crate::orchestrator::retirement::auth(peer_pid, connection, first)
}

#[cfg(feature = "mac-graphics-interaction12")]
pub(crate) fn observe_startup_milestone(peer_pid: u32, connection: u32, stage: usize) {
    super::mac_graphics_gtk_contract::observe_startup_milestone(
        &STARTUP_CPU,
        peer_pid,
        connection,
        stage,
        libos_common::mac_graphics_physical_clock::sample_ms,
    );
}

#[cfg(feature = "mac-graphics-interaction12")]
pub(crate) fn startup_milestones_for(
    surface: &libos_common::mac_graphics_gtk_surface::GtkSurfaceV1,
) -> Option<libos_common::mac_graphics_interaction::StartupMilestonesV2> {
    STARTUP_CPU.lock().milestones_for(surface)
}

pub(crate) fn observe_control_entry() {
    super::mac_graphics_gtk_contract::observe_control_entry(
        &STARTUP_CPU,
        crate::orchestrator::frame_clock_ms,
    );
}

fn observe_startup_cpu_end(
    spawn: &SpawnReceipt,
    end: super::mac_graphics_gtk_contract::StartupCpuEnd,
    controller_ms: u64,
) {
    use super::mac_graphics_gtk_contract::{StartupCpuEnd, StartupCpuKey, StartupCpuSample};
    let key = StartupCpuKey {
        pid: spawn.response.pid,
        request_seq: spawn.binding.request_seq,
        request_trace: spawn.binding.request_trace,
    };
    if !STARTUP_CPU.lock().reserve_end(key, end) {
        return;
    }
    observe_wait_guard_end(key); // sole terminal reservation; ABI metadata once, target once
    let (after, after_status) = startup_cpu_query(key.pid);
    let real_after_ms = crate::orchestrator::frame_clock_ms();
    STARTUP_CPU.lock().span_freeze(key, real_after_ms); // reuse existing terminal query
    let (before, before_status, start_ms, real_before_ms) = STARTUP_CPU.lock().start();
    let handoffs = STARTUP_CPU.lock().handoffs();
    let (auth, service) = {
        let probe = STARTUP_CPU.lock();
        (
            probe.auth_at_terminal(real_after_ms),
            probe.service_terminal(),
        )
    };
    let projected = super::mac_graphics_gtk_contract::startup_projection(
        key,
        end,
        before,
        before_status,
        after,
        after_status,
        real_before_ms,
        real_after_ms,
        handoffs,
        auth,
        service,
    );
    STARTUP_CPU.lock().retain_terminal(key, projected);
    let sample_json = |value: Option<StartupCpuSample>| {
        value.map_or_else(||String::from("null"),|s| {
            let peers=s.peers[..s.peer_count as usize].iter().map(|p|alloc::format!(
                "{{\"pid\":{},\"linux_tgid\":{},\"total_ticks\":{},\"last_run_tick\":{},\"state\":{},\"current_core\":{}}}",
                p.pid,p.linux_tgid,p.total_ticks,p.last_run_tick,p.state,p.current_core)).collect::<Vec<_>>().join(",");
            alloc::format!("{{\"scheduler_ticks\":{},\"main_total_ticks\":{},\"main_last_run_tick\":{},\"main_state\":{},\"main_current_core\":{},\"active_count\":{},\"returned_count\":{},\"truncated_count\":{},\"peer_retained_count\":{},\"peer_omitted_count\":{},\"peers\":[{}]}}",
                s.scheduler_ticks,s.total_ticks,s.last_run_tick,s.state,s.current_core,s.active_count,s.returned_count,s.truncated_count,s.peer_count,s.peer_dropped,peers)
        })
    };
    let handoff_json = alloc::format!(
        "{{\"planned_main\":{},\"redirected_main\":{},\"not_requested_main\":{},\"requested_main\":{},\"raw_progressed\":{},\"raw_deferred\":{},\"raw_rejected\":{},\"raw_kernel_throttle\":{},\"raw_kernel_busy\":{},\"raw_error\":{},\"overflowed\":{}}}",
        handoffs.planned_main,
        handoffs.redirected_main,
        handoffs.no_request_main,
        handoffs.requested_main,
        handoffs.outcomes[0],
        handoffs.outcomes[1],
        handoffs.outcomes[2],
        handoffs.outcomes[3],
        handoffs.outcomes[4],
        handoffs.outcomes[5],
        handoffs.overflowed
    );
    let peer_deltas_json = match (before, after) {
        (Some(before), Some(after)) => {
            let rows = before.peers[..before.peer_count as usize]
                .iter()
                .map(|peer| {
                    let mut ends = after.peers[..after.peer_count as usize]
                        .iter()
                        .filter(|end| end.pid == peer.pid);
                    let found = ends.next().copied();
                    let delta = if ends.next().is_none() {
                        found.and_then(|end| end.delta_from(*peer))
                    } else {
                        None
                    };
                    let value =
                        delta.map_or_else(|| String::from("null"), |n| alloc::format!("{}", n));
                    alloc::format!(
                        "{{\"pid\":{},\"total_ticks_delta\":{},\"status\":\"{}\"}}",
                        peer.pid,
                        value,
                        if delta.is_some() {
                            "matched_full_pid_tgid"
                        } else {
                            "missing_ambiguous_identity_changed_or_regressed"
                        }
                    )
                })
                .collect::<Vec<_>>()
                .join(",");
            alloc::format!("[{}]", rows)
        }
        _ => String::from("null"),
    };
    let start_json = start_ms.map_or_else(|| String::from("null"), |v| alloc::format!("{}", v));
    let real_before_json =
        real_before_ms.map_or_else(|| String::from("null"), |v| alloc::format!("{}", v));
    let real_after_json =
        real_after_ms.map_or_else(|| String::from("null"), |v| alloc::format!("{}", v));
    crate::serial_println!(
        "[GTK_STARTUP_CPU] {{\"schema\":\"kagiroi.mac_graphics.startup_cpu_diagnostic.v2\",\"role\":\"diagnostic_fallback\",\"pid\":{},\"request_seq\":{},\"request_trace\":{},\"start_transition\":\"accepted_spawn_response\",\"end_transition\":\"{}\",\"controller_start_ms\":{},\"controller_end_ms\":{},\"controller_clock_model\":\"orchestrator_deadline_clock_may_include_soft_fallback\",\"real_scheduler_clock_start_ms\":{},\"real_scheduler_clock_end_ms\":{},\"real_clock_source\":\"frame_clock_ms_actual_scheduler_telemetry\",\"before_status\":\"{}\",\"after_status\":\"{}\",\"before\":{},\"after\":{},\"bootstrap_handoffs\":{},\"peer_start_rows_deltas\":{},\"peer_deltas_whole_process_set_proven\":false,\"proc_stat_query_limit\":2,\"real_clock_query_limit\":3,\"queries_retried\":false,\"main_pid_only\":true,\"whole_threadgroup_cpu_proven\":false,\"host_guest_clock_synchronized\":false,\"acceptance_eligible\":false,\"release_proof\":false,\"direct_merge\":false}}",
        key.pid,
        key.request_seq,
        key.request_trace,
        match end {
            StartupCpuEnd::FirstOwnedSurface => "first_owned_surface",
            StartupCpuEnd::SurfaceDeadline => "surface_deadline",
            StartupCpuEnd::BootstrapTransportFailure => "bootstrap_transport_failure",
        },
        start_json,
        controller_ms,
        real_before_json,
        real_after_json,
        before_status,
        after_status,
        sample_json(before),
        sample_json(after),
        handoff_json,
        peer_deltas_json
    );
}

pub(crate) fn observe_startup_bootstrap_outcome(
    planned: u32,
    actual: Option<u32>,
    requested: bool,
    outcome: crate::runtime::progress::ProgressResult,
) {
    use super::mac_graphics_gtk_contract::StartupOutcome;
    use crate::runtime::progress::{ProgressBackpressure, ProgressResult};
    let kind = match outcome {
        ProgressResult::Progressed => StartupOutcome::Progressed,
        ProgressResult::Deferred(_) => StartupOutcome::Deferred,
        ProgressResult::Rejected(_) => StartupOutcome::Rejected,
        ProgressResult::Backpressured(ProgressBackpressure::KernelThrottle) => {
            StartupOutcome::Throttle
        }
        ProgressResult::Backpressured(ProgressBackpressure::KernelBusy) => StartupOutcome::Busy,
        ProgressResult::Error(_) => StartupOutcome::Error,
    };
    STARTUP_CPU
        .lock()
        .note_handoff(planned, actual, requested, kind);
}

pub(crate) fn startup_observation() -> Option<libos_common::mac_graphics_startup::StartupV3> {
    STARTUP_CPU.lock().terminal()
}
pub(crate) fn bootstrap_span_observation()
-> Option<libos_common::mac_graphics_bootstrap_span::Snapshot> {
    STARTUP_CPU.lock().span_terminal()
}
pub(crate) struct BootstrapObservation {
    startup: Option<u32>,
    keymap: Option<libos_common::mac_graphics_keymap::spawn::ProgressV1>,
}
pub(crate) fn observe_bootstrap_enter(target: u32, progress: u32) -> BootstrapObservation {
    use super::mac_graphics_keymap_owner as keymap;
    let scope = keymap::handoff_clock_scope();
    let wanted = STARTUP_CPU.lock().span_wanted(target) || scope.is_some();
    let clock = libos_common::mac_graphics_bootstrap_span::scoped_clock(
        wanted,
        crate::orchestrator::frame_clock_ms,
    );
    BootstrapObservation {
        startup: STARTUP_CPU.lock().span_enter(target, progress, clock),
        keymap: scope.and_then(|p| keymap::observe_handoff_enter(p, target, progress, clock)),
    }
}
pub(crate) fn observe_bootstrap_return(
    token: BootstrapObservation,
    outcome: crate::runtime::progress::ProgressResult,
) {
    use super::mac_graphics_keymap_owner as keymap;
    use crate::runtime::progress::ProgressResult;
    let wanted = token
        .startup
        .is_some_and(|t| STARTUP_CPU.lock().span_return_wanted(t))
        || token.keymap.is_some_and(keymap::handoff_return_wanted);
    let clock = libos_common::mac_graphics_bootstrap_span::scoped_clock(
        wanted,
        crate::orchestrator::frame_clock_ms,
    );
    let result = match outcome {
        ProgressResult::Progressed => 1,
        ProgressResult::Deferred(_) => 2,
        ProgressResult::Backpressured(_) => 3,
        ProgressResult::Rejected(_) => 4,
        ProgressResult::Error(_) => 5,
    };
    if let Some(t) = token.startup {
        STARTUP_CPU.lock().span_return(t, result, clock);
    }
    if let Some(t) = token.keymap {
        keymap::observe_handoff_exit(t, outcome, clock);
    }
}

pub(crate) fn observe_app_id(peer: u32, client: u32, value: &str) {
    let Ok(Some(spawn)) = spawn_ready() else {
        return;
    };
    let process = if peer == spawn.response.pid {
        Some(peer)
    } else {
        libos_common::process_identity::tgid_of(peer)
    };
    if process != Some(spawn.response.pid)
        || client == 0
        || APP_ID_OBSERVED.swap(true, Ordering::AcqRel)
    {
        return;
    }
    let (escaped, truncated) = super::mac_graphics_gtk_contract::app_id_diagnostic_json(value);
    crate::serial_println!(
        "[GTK_APP_ID] {{\"schema\":\"kagiroi.mac_graphics.app_id_diagnostic.v1\",\"role\":\"diagnostic_fallback\",\"pid\":{},\"request_seq\":{},\"request_trace\":{},\"client\":{},\"byte_len\":{},\"value\":{},\"truncated\":{},\"acceptance_eligible\":false,\"release_proof\":false,\"direct_merge\":false}}",
        spawn.response.pid,
        spawn.binding.request_seq,
        spawn.binding.request_trace,
        client,
        value.len(),
        escaped,
        truncated
    );
}

/// Exactly two diagnostic queries at actual configure flush and matching ACK.
/// Main-PID accounting is not threadgroup CPU time or first-surface proof.
pub(crate) fn observe_configure_cpu(
    peer: u32,
    client: u32,
    xdg_surface: u32,
    serial: u32,
    ack: bool,
) {
    use super::mac_graphics_gtk_contract::{ConfigureCpuKey, ConfigureCpuSample};
    let Ok(Some(spawn)) = spawn_ready() else {
        return;
    };
    let process = if peer == spawn.response.pid {
        Some(peer)
    } else {
        libos_common::process_identity::tgid_of(peer)
    };
    if process != Some(spawn.response.pid) {
        return;
    }
    let key = ConfigureCpuKey {
        pid: spawn.response.pid,
        request_seq: spawn.binding.request_seq,
        request_trace: spawn.binding.request_trace,
        client,
        xdg_surface,
        serial,
    };
    let reserved = {
        let mut probe = CONFIGURE_CPU.lock();
        if ack {
            probe.reserve_ack(key)
        } else {
            probe.reserve_flush(key)
        }
    };
    if !reserved {
        return;
    }
    let mut entries = [abi::proc::ProcStatEntryV1::default(); 64];
    let sample = ioos::sched::proc_stats(&mut entries).and_then(|(header, count)| {
        if header.version != abi::proc::SNAPSHOT_VERSION_V1 || count > entries.len() {
            return None;
        }
        let mut matching = entries[..count].iter().filter(|entry| entry.pid == key.pid);
        let entry = matching.next()?;
        if matching.next().is_some() || entry.linux_tgid != key.pid {
            return None;
        }
        Some(ConfigureCpuSample {
            scheduler_ticks: header.scheduler_ticks,
            total_ticks: entry.total_ticks,
            last_run_tick: entry.last_run_tick,
            state: entry.state as u32,
        })
    });
    if !ack {
        CONFIGURE_CPU.lock().retain_flush(key, sample);
    }
    let sample_json = |value: Option<ConfigureCpuSample>| {
        value.map_or_else(|| String::from("null"), |v| alloc::format!(
        "{{\"scheduler_ticks\":{},\"total_ticks\":{},\"last_run_tick\":{},\"state\":{}}}",
        v.scheduler_ticks, v.total_ticks, v.last_run_tick, v.state))
    };
    let flush = sample_json(CONFIGURE_CPU.lock().flush());
    let ack_sample = sample_json(if ack { sample } else { None });
    crate::serial_println!(
        "[GTK_CPU_PAIR] {{\"schema\":\"kagiroi.mac_graphics.configure_cpu_diagnostic.v1\",\"role\":\"diagnostic_fallback\",\"pid\":{},\"request_seq\":{},\"request_trace\":{},\"client\":{},\"xdg_surface\":{},\"serial\":{},\"ack_observed\":{},\"flush\":{},\"ack\":{},\"acceptance_eligible\":false,\"release_proof\":false,\"direct_merge\":false}}",
        key.pid,
        key.request_seq,
        key.request_trace,
        key.client,
        key.xdg_surface,
        key.serial,
        ack,
        flush,
        ack_sample
    );
}

pub(crate) fn observe_dbus(event: libos_common::mac_graphics_dbus_probe::Event) {
    DBUS_PROBE.lock().record(event);
}
pub(crate) fn dbus_snapshot() -> Option<libos_common::mac_graphics_dbus_probe::Snapshot> {
    DBUS_PROBE.lock().snapshot()
}

#[cfg(feature = "gtk-cold-search119")]
fn prepare() -> Result<(Vec<u8>, LaunchIdentity), Failure> {
    let recipe =
        ioos::oci::gtk_cold_search119::prepare_launch(ioos::elf::read_kernel_rootfs_only_file)
            .ok_or(Failure::Preparation)?;
    Ok((
        recipe.v3,
        LaunchIdentity {
            namespace: libos_common::spawn_policy::USER_NAMESPACE_OCI_STAGING_ID,
            launch_digest: recipe.launch_digest,
            entry_digest: ioos::oci::sealed_kernel_config::GTK_ENTRY_SHA256,
        },
    ))
}
#[cfg(not(feature = "gtk-cold-search119"))]
fn prepare() -> Result<(Vec<u8>, LaunchIdentity), Failure> {
    use crate::orchestrator::oci_user_launch::{
        OciUserLaunchOptions, OciUserSource, build_oci_user_spawn_v3,
    };
    use abi::spawn::{
        DBUS_POLICY_FLAG_INTERNAL_BUS, IME_POLICY_FLAG_ENABLED, PORTAL_POLICY_FLAG_BRIDGE,
        WAYLAND_SESSION_FLAG_REQUIRED,
    };
    use ioos::oci::sealed_kernel_config::{
        GTK_ENTRY_SHA256, SealedKernelConfigV1, gtk_config, gtk_runtime_hints, resolve_gtk_source,
    };
    use sha2::Digest;

    let namespace =
        abi::namespace::NamespaceId::new(libos_common::spawn_policy::USER_NAMESPACE_OCI_STAGING_ID);
    let bundle_ref = crate::orchestrator::oci_user_launch::user_bundle_ref(
        Some(APP_ID),
        super::mac_graphics_gtk_contract::ENTRY_PATH,
    );
    let config = gtk_config();
    let source =
        SealedKernelConfigV1::encode(namespace, &bundle_ref, config.as_bytes(), GTK_ENTRY_SHA256)
            .map_err(|_| Failure::Preparation)?;
    let resolved = resolve_gtk_source(
        &source,
        namespace,
        &bundle_ref,
        ioos::elf::read_kernel_rootfs_only_file,
    )
    .map_err(|_| Failure::Preparation)?;
    let entry_digest: [u8; 32] = sha2::Sha256::digest(&resolved.image_bytes).into();
    if !super::mac_graphics_gtk_contract::entry_identity_valid(
        resolved.image_kind,
        resolved.argv.iter().map(String::as_str),
        &entry_digest,
    ) {
        return Err(Failure::InvalidIdentity);
    }
    let hints = gtk_runtime_hints();
    let allow = alloc::vec![String::from("portal")];
    let interfaces = alloc::vec![String::from("file")];
    let payload = build_oci_user_spawn_v3(
        &resolved,
        &[],
        &hints,
        OciUserLaunchOptions {
            source: OciUserSource::SealedKernelConfigV1(&source),
            namespace,
            image_ref: bundle_ref.as_str(),
            profile: AppRuntimeProfile::GTK4_STRICT,
            app_id: Some(APP_ID),
            wayland_flags: WAYLAND_SESSION_FLAG_REQUIRED,
            dbus_flags: DBUS_POLICY_FLAG_INTERNAL_BUS,
            portal_flags: PORTAL_POLICY_FLAG_BRIDGE,
            ime_method: Some("ime"),
            ime_flags: IME_POLICY_FLAG_ENABLED,
            dbus_allow: &allow,
            dbus_deny: &[],
            portal_ifaces: &interfaces,
            package_app_id: Some(APP_ID),
        },
    )
    .map_err(|_| Failure::Preparation)?;
    let request =
        abi::spawn::validate_spawn_request_v3(&payload).map_err(|_| Failure::InvalidIdentity)?;
    let digest = ioos::oci::compute_launch_digest(&resolved, &[], Some(&hints));
    if request.integrity_hash_bytes() != digest {
        return Err(Failure::InvalidIdentity);
    }
    let identity = LaunchIdentity {
        namespace: namespace.raw(),
        launch_digest: digest,
        entry_digest,
    };
    Ok((payload, identity))
}

pub(crate) fn start() -> Result<(), Failure> {
    let now = crate::orchestrator::monotonic_ms();
    {
        let mut state = LAUNCH.lock();
        if !state.begin(now) {
            return Err(state.poll(now).err().unwrap_or(Failure::PublicationReplay));
        }
    }
    #[cfg(feature = "gtk-cold-search119")]
    super::gtk_cold_search119::startup_begin();
    let (payload, identity) = match prepare() {
        Ok(prepared) => prepared,
        Err(error) => {
            LAUNCH.lock().invalidate(error);
            return Err(error);
        }
    };
    if !LAUNCH.lock().prepared(identity) {
        return Err(Failure::InvalidIdentity);
    }
    #[cfg(feature = "gtk-cold-search119")]
    super::gtk_cold_search119::startup_prepared(
        identity.namespace,
        identity.launch_digest,
        identity.entry_digest,
    );
    let remaining = LAUNCH
        .lock()
        .remaining_ms(crate::orchestrator::monotonic_ms())?;
    // The existing queue may defer an unpublished request. This entry point
    // itself is never retried, including unknown publication outcomes.
    #[cfg(feature = "gtk-cold-search119")]
    let enqueued = super::gtk_cold_search119::enqueue(payload, remaining);
    #[cfg(not(feature = "gtk-cold-search119"))]
    let enqueued =
        crate::orchestrator::spawn::spawn_enqueue_payload(payload, SOURCE, Some(remaining));
    if !enqueued {
        LAUNCH.lock().invalidate(Failure::EnqueueUnknown);
        return Err(Failure::EnqueueUnknown);
    }
    Ok(())
}

pub(crate) fn ready() -> Result<Option<SpawnReceipt>, Failure> {
    let spawn = spawn_ready()?;
    let controller_ms = crate::orchestrator::monotonic_ms();
    let observed = SURFACE.lock().poll(controller_ms);
    let surface = match observed {
        Ok(v) => v,
        Err(failure) => {
            if failure == Failure::SurfaceDeadline {
                if let Some(spawn) = spawn {
                    observe_gtk_lifecycle_once(&spawn);
                    observe_gtk_progress_once(&spawn, controller_ms);
                    observe_startup_cpu_end(
                        &spawn,
                        super::mac_graphics_gtk_contract::StartupCpuEnd::SurfaceDeadline,
                        controller_ms,
                    );
                }
            }
            LAUNCH.lock().invalidate(failure);
            return Err(failure);
        }
    };
    Ok(spawn.filter(|v| {
        surface.is_some_and(|s| super::mac_graphics_gtk_contract::surface_matches_spawn(&s, v))
    }))
}

pub(crate) fn spawn_ready() -> Result<Option<SpawnReceipt>, Failure> {
    LAUNCH.lock().poll(crate::orchestrator::monotonic_ms())
}

pub(crate) fn note_owned_surface(
    surface: libos_common::mac_graphics_gtk_surface::GtkSurfaceV1,
) -> Option<libos_common::mac_graphics_gtk_surface::GtkSurfaceV1> {
    let Ok(Some(spawn)) = spawn_ready() else {
        return None;
    };
    let controller_ms = crate::orchestrator::monotonic_ms();
    let (result, canonical, original, _first_observed) = {
        let mut state = SURFACE.lock();
        let first_observed = state.original_receipt().is_none();
        let result = state.committed(surface, &spawn, controller_ms);
        let canonical = result.as_ref().ok().and_then(|_| {
            state.original_receipt().filter(|receipt| {
                receipt.same_source(&surface)
                    && receipt.commit_sequence == surface.commit_sequence
                    && receipt.buffer_id == surface.buffer_id
                    && receipt.pixels_bgra_digest == surface.pixels_bgra_digest
            })
        });
        (result, canonical, state.original_receipt(), first_observed)
    }; // Drop SURFACE before the startup collector or the caller's publication hook.
    if let Err(failure) = result {
        LAUNCH.lock().invalidate(failure);
    } else if let Some(_original) = original {
        #[cfg(feature = "gtk-cold-search119")]
        if _first_observed {
            super::gtk_cold_search119::startup_owned(
                _original.pid,
                _original.request_seq,
                _original.request_trace,
            );
        }
        #[cfg(feature = "mac-graphics-interaction12")]
        let retirement_frozen = crate::orchestrator::retirement::first_surface(_original);
        observe_startup_cpu_end(
            &spawn,
            super::mac_graphics_gtk_contract::StartupCpuEnd::FirstOwnedSurface,
            controller_ms,
        );
        #[cfg(feature = "mac-graphics-interaction12")]
        if retirement_frozen {
            crate::orchestrator::retirement::publish_frozen_snapshot();
        }
    }
    canonical
}

pub(crate) fn note_surface_gone(client: u32, toplevel: u32) {
    let mut state = SURFACE.lock();
    if state
        .original_receipt()
        .is_some_and(|s| s.client_tag == client && s.toplevel_id == toplevel)
    {
        let _ = state.invalidate::<()>(Failure::SurfaceGone);
        LAUNCH.lock().invalidate(Failure::SurfaceGone);
    }
}

pub(crate) fn invalidate_input() {
    let _ = SURFACE.lock().invalidate::<()>(Failure::SeatTransport);
    LAUNCH.lock().invalidate(Failure::SeatTransport);
}

pub(crate) fn note_seat_bootstrap_failure(
    peer_pid: u32,
    client: u32,
    keyboard: u32,
    stage: &'static str,
    raw_return: Option<isize>,
    close_return: Option<isize>,
) {
    let Some(spawn) = LAUNCH
        .lock()
        .seat_bootstrap_failed(peer_pid, client, keyboard)
    else {
        return;
    };
    let _ = SURFACE.lock().invalidate::<()>(Failure::SeatTransport);
    observe_startup_cpu_end(
        &spawn,
        super::mac_graphics_gtk_contract::StartupCpuEnd::BootstrapTransportFailure,
        crate::orchestrator::monotonic_ms(),
    );
    let raw = raw_return.map_or_else(|| alloc::string::String::from("null"), |v| format!("{v}"));
    let close =
        close_return.map_or_else(|| alloc::string::String::from("null"), |v| format!("{v}"));
    crate::serial_println!(
        "[GTK_SEAT_BOOTSTRAP_FAILURE] {{\"schema\":\"kagiroi.mac_graphics.seat_bootstrap_failure.v1\",\"role\":\"diagnostic_fallback\",\"pid\":{},\"request_seq\":{},\"request_trace\":{},\"client\":{},\"keyboard\":{},\"stage\":\"{}\",\"raw_return\":{},\"close_return\":{},\"retry\":false,\"acceptance_eligible\":false,\"release_proof\":false}}",
        peer_pid,
        spawn.binding.request_seq,
        spawn.binding.request_trace,
        client,
        keyboard,
        stage,
        raw,
        close,
    );
}

pub(crate) fn input_surface_updated(
    before: &libos_common::mac_graphics_gtk_surface::GtkSurfaceV1,
    seat: &libos_common::mac_graphics_seat::GtkSeatV1,
) -> Result<bool, Failure> {
    let Some(after) = surface_receipt()? else {
        return Ok(false);
    };
    if !seat.matches_before(before) || !after.same_source(before) {
        invalidate_input();
        return Err(Failure::SeatTransport);
    }
    Ok(seat.matches_after(before, &after))
}

pub(crate) fn surface_receipt()
-> Result<Option<libos_common::mac_graphics_gtk_surface::GtkSurfaceV1>, Failure> {
    ready()?;
    SURFACE.lock().poll(crate::orchestrator::monotonic_ms())
}

pub(crate) struct OwnedGtkSnapshot {
    pub(crate) receipt: libos_common::mac_graphics_gtk_surface::GtkSurfaceV1,
    pub(crate) rect: crate::ui::window::Rect,
    pub(crate) pixels: Vec<u32>,
}

pub(crate) fn owned_snapshot() -> Result<Option<OwnedGtkSnapshot>, Failure> {
    let Some(spawn) = ready()? else {
        return Ok(None);
    };
    let Some(receipt) = SURFACE.lock().original_receipt() else {
        return Ok(None);
    };
    if receipt.pid != spawn.response.pid {
        return Err(Failure::InvalidIdentity);
    }
    let mut snapshot = None;
    crate::ui::compositor::with_window_mut(receipt.window_id as u16, |win| {
        if win.ext.is_some()
            || !win.visible
            || win.surf_w != receipt.span.width as i32
            || win.surf_h != receipt.span.height as i32
            || !win
                .owner
                .is_some_and(|lease| lease.belongs_to(receipt.client_tag, receipt.toplevel_id))
        {
            return false;
        }
        let Some(pixels) = crate::ui::window::surf_slice(win.surf_off, win.surf_w, win.surf_h)
        else {
            return false;
        };
        let pixels = pixels.to_vec();
        if super::mac_graphics_pixels::bgra_digest(&pixels) == receipt.pixels_bgra_digest {
            snapshot = Some(OwnedGtkSnapshot {
                receipt,
                rect: win.client_rect(),
                pixels,
            });
        }
        false // read-only observation under the window owner lock
    });
    if SURFACE.lock().original_receipt() != Some(receipt) || snapshot.is_none() {
        let _ = SURFACE.lock().invalidate::<()>(Failure::SurfaceCopy);
        LAUNCH.lock().invalidate(Failure::SurfaceCopy);
        return Err(Failure::SurfaceCopy);
    }
    Ok(snapshot)
}

pub(crate) fn failure_observation() -> Option<libos_common::mac_graphics_frame::GtkLaunchFailureV1>
{
    LAUNCH.lock().failure_observation()
}

pub(crate) fn publish_on_ring(
    source: &str,
    user: bool,
    tracked: bool,
    trace: u64,
    write: impl FnOnce() -> Result<
        libos_common::spawn_transport::SpawnRingPushReceiptV2,
        libos_common::spawn_transport::SpawnRingError,
    >,
) -> Result<
    libos_common::spawn_transport::SpawnRingPushReceiptV2,
    libos_common::spawn_transport::SpawnRingError,
> {
    LAUNCH.lock().publish_on_ring(
        source,
        user,
        tracked,
        trace,
        crate::orchestrator::monotonic_ms(),
        || {
            #[cfg(feature = "gtk-cold-search119")]
            let before = libos_common::control_retirement_probe::sample_counter();
            let result = write();
            #[cfg(feature = "gtk-cold-search119")]
            if let Ok(receipt) = result.as_ref() {
                let after = libos_common::control_retirement_probe::sample_counter();
                super::gtk_cold_search119::startup_ring(trace, receipt.sequence, before, after);
            }
            // A successful effect is never made retryable by observation.
            result
        },
    )
}

pub(crate) fn note_response(
    source: &str,
    user: bool,
    tracked: bool,
    seq: u64,
    request_trace: u64,
    kind: u32,
    payload_len: usize,
    entry_trace: u64,
    owner: u32,
    response: SpawnResponseV2,
    now_ms: u64,
    activation: Option<abi::initial_image_activation::FailureObservationV1>,
) -> bool {
    let mut surface = SURFACE.lock();
    let mut launch = LAUNCH.lock();
    let accepted = launch.response(
        source,
        user,
        tracked,
        SpawnBinding {
            request_seq: seq,
            request_trace,
        },
        kind,
        payload_len,
        entry_trace,
        owner,
        response,
        now_ms,
        activation,
    );
    let mut functional_trace = request_trace;
    if accepted {
        #[cfg(feature = "gtk-cold-search119")]
        if !launch
            .transport_receipt()
            .is_some_and(super::gtk_cold_search119::accepted)
        {
            launch.invalidate(Failure::InvalidIdentity);
            return false;
        }
        let functional = launch.poll(now_ms).ok().flatten();
        let Some(functional) = functional else {
            return false;
        };
        functional_trace = functional.binding.request_trace;
        DBUS_PROBE.lock().begin(response.pid, seq, functional_trace);
        if let Err(failure) = surface.begin_after_spawn(now_ms) {
            launch.invalidate(failure);
            return false;
        }
    }
    drop(launch);
    drop(surface);
    if accepted {
        let request_trace = functional_trace;
        #[cfg(feature = "mac-graphics-interaction12")]
        crate::orchestrator::retirement::accepted(response.pid, seq, request_trace);
        observe_startup_cpu_start(
            super::mac_graphics_gtk_contract::StartupCpuKey {
                pid: response.pid,
                request_seq: seq,
                request_trace,
            },
            now_ms,
        );
    }
    accepted
}

pub(crate) fn activation_failure_observation()
-> Result<Option<abi::initial_image_activation::FailureObservationV1>, ()> {
    LAUNCH
        .lock()
        .activation_failure_observation()
        .map_err(|_| ())
}

pub(crate) fn note_malformed(trace: u64) {
    LAUNCH.lock().malformed(trace);
}

pub(crate) fn note_orphan(trace: u64, seq: u64) {
    LAUNCH.lock().orphan(trace, seq);
}
