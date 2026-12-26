static WAYLAND_SERVICE_STAGE_LOG_COUNT: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);
static WAYLAND_BOOTSTRAP_SCHEDHINT_LOG_COUNT: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);
static WAYLAND_POST_XDG_BIND_EVENT_DELIVERY_LOG_COUNT: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);
static WAYLAND_XDG_BIND_PENDING_CLIENT_FLUSH_LOG_COUNT: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);
static WAYLAND_CONFIGURE_SENT_NO_ACK_EVENT_DELIVERY_LOG_COUNT: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);
static WAYLAND_ACK_SEEN_NO_COMMIT_EVENT_DELIVERY_LOG_COUNT: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);
static WAYLAND_PRESENTABLE_SURFACE_SCHED_SELECT_LOG_COUNT: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);
static WAYLAND_PRESENTABLE_SURFACE_SCHED_DECISION_LAST_KEY: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);
static WAYLAND_BOOTSTRAP_DEFER_LOG_COUNT: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);
static WAYLAND_XDG_BIND_PENDING_RECV_WOULDBLOCK_LOG_COUNT: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);
static WAYLAND_XDG_BIND_PENDING_SEND_WOULDBLOCK_LOG_COUNT: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);

#[derive(Clone, Copy, Default)]
struct WaylandStageLogContext {
    runtime_count: u32,
    lead_pid: u32,
    dbus_clients: usize,
    clients: usize,
    bootstrap_total: u64,
}

fn should_sample_wayland_stage(counter: &core::sync::atomic::AtomicU32) -> bool {
    let count = counter.fetch_add(1, AtomicOrdering::Relaxed) + 1;
    count <= 4 || count.is_power_of_two()
}

fn mix_presentable_surface_sched_key(mut hash: u64, value: u64) -> u64 {
    hash ^= value;
    hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    hash ^ (hash >> 32)
}

fn presentable_surface_scheduler_decision_key(
    hint: WaylandBootstrapSchedHint,
    _target_pid: u32,
    selected_tid: u32,
) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    hash = mix_presentable_surface_sched_key(hash, hint.session_id);
    hash = mix_presentable_surface_sched_key(hash, hint.wayland_endpoint_id);
    hash = mix_presentable_surface_sched_key(hash, hint.client_tag as u64);
    hash = mix_presentable_surface_sched_key(hash, selected_tid as u64);
    hash = mix_presentable_surface_sched_key(hash, hint.progress_target_pid as u64);
    hash = mix_presentable_surface_sched_key(hash, hint.lane_state as u64);
    hash = mix_presentable_surface_sched_key(hash, hint.reason_code as u64);
    hash.max(1)
}

fn should_emit_presentable_surface_scheduler_decision(
    hint: WaylandBootstrapSchedHint,
    target_pid: u32,
    selected_tid: u32,
) -> bool {
    let key = presentable_surface_scheduler_decision_key(hint, target_pid, selected_tid);
    WAYLAND_PRESENTABLE_SURFACE_SCHED_DECISION_LAST_KEY.swap(key, AtomicOrdering::Relaxed) != key
}

fn wayland_stage_log_context(runtime: &WaylandRuntime) -> WaylandStageLogContext {
    WaylandStageLogContext {
        runtime_count: runtime.runtime_count,
        lead_pid: runtime.lead_pid,
        dbus_clients: runtime.dbus_clients.len(),
        clients: runtime.clients.len(),
        bootstrap_total: runtime.bootstrap_progress_handoff_total,
    }
}

#[cfg(feature = "gio-proxy-diagnostic")]
pub(crate) fn gio_internal_bus_ready() -> bool {
    WAYLAND_RUNTIME
        .try_lock()
        .and_then(|guard| {
            guard.as_ref().map(|r| {
                gio_listener_state_ready(
                    r,
                    configured_session_services_mode(),
                    configured_dbus_socket_path(),
                )
            })
        })
        .unwrap_or(false)
}
#[cfg(feature = "gio-proxy-diagnostic")]
fn gio_listener_state_ready(r: &WaylandRuntime, mode: SessionServicesMode, path: &str) -> bool {
    gio_probe_bus_ready::ready(
        mode == SessionServicesMode::Integrated,
        path,
        r.dbus_listener_fd,
        r.dbus_listener_ready,
    )
}

fn current_wayland_stage_log_context() -> WaylandStageLogContext {
    let guard = WAYLAND_RUNTIME.lock();
    guard
        .as_ref()
        .map(wayland_stage_log_context)
        .unwrap_or_default()
}

fn log_wayland_service_stage(stage: &'static str, now_ms: u64) {
    let ctx = current_wayland_stage_log_context();
    crate::serial_println!(
        "[WAYLAND][SERVICE] stage={} now_ms={} runtime_count={} lead_pid={} dbus_clients={} clients={} bootstrap_total={}",
        stage,
        now_ms,
        ctx.runtime_count,
        ctx.lead_pid,
        ctx.dbus_clients,
        ctx.clients,
        ctx.bootstrap_total
    );
}

fn with_wayland_runtime_publish(
    now_ms: u64,
    update: impl FnOnce(&mut WaylandRuntime, u64),
) -> bool {
    let publish = {
        let mut guard = WAYLAND_RUNTIME.lock();
        if guard.is_none() {
            *guard = Some(WaylandRuntime::new());
        }
        if let Some(runtime) = guard.as_mut() {
            update(runtime, now_ms);
            runtime.prepare_state_emit_if_needed(now_ms)
        } else {
            None
        }
    };
    let runtime_active = publish
        .as_ref()
        .map(|plan| plan.snapshot.runtime_count > 0 || plan.snapshot.total_clients > 0)
        .unwrap_or(false);
    if let Some(plan) = publish {
        if let Err(err) = publish_wayland_runtime_state(plan) {
            let msg = format!("[WAYLAND] state write failed err={:?}", err);
            let mut guard = WAYLAND_RUNTIME.lock();
            if let Some(runtime) = guard.as_mut() {
                runtime.log_error_throttled(now_ms, msg.as_str());
            }
        }
    }
    runtime_active
}

fn publish_wayland_runtime_if_needed(now_ms: u64) -> bool {
    let (publish, runtime_active) = {
        let mut guard = WAYLAND_RUNTIME.lock();
        if guard.is_none() {
            *guard = Some(WaylandRuntime::new());
        }
        if let Some(runtime) = guard.as_mut() {
            let runtime_active = runtime.runtime_count > 0 || !runtime.clients.is_empty();
            (runtime.prepare_state_emit_if_needed(now_ms), runtime_active)
        } else {
            (None, false)
        }
    };
    let runtime_active = publish
        .as_ref()
        .map(|plan| plan.snapshot.runtime_count > 0 || plan.snapshot.total_clients > 0)
        .unwrap_or(runtime_active);
    if let Some(plan) = publish {
        if let Err(err) = publish_wayland_runtime_state(plan) {
            let msg = format!("[WAYLAND] state write failed err={:?}", err);
            let mut guard = WAYLAND_RUNTIME.lock();
            if let Some(runtime) = guard.as_mut() {
                runtime.log_error_throttled(now_ms, msg.as_str());
            }
        }
    }
    runtime_active
}

fn is_no_dbus_bootstrap_sched_prime_stage(stage: &str) -> bool {
    matches!(stage, "no_dbus" | "no_dbus_thread_escape")
}

fn no_dbus_bootstrap_has_empty_client_surface(plan: &WaylandRuntimeBootstrapPlan) -> bool {
    plan.runtime_count != 0 && plan.client_count == 0 && plan.dbus_client_count == 0
}

fn no_dbus_bootstrap_has_sched_prime_state(plan: &WaylandRuntimeBootstrapPlan) -> bool {
    matches!(
        plan.lead_state,
        ProcStateV1::Dormant | ProcStateV1::Runnable | ProcStateV1::Running
    )
}

fn should_prime_wayland_bootstrap_target(plan: &WaylandRuntimeBootstrapPlan) -> bool {
    plan.target_pid != 0
        && is_no_dbus_bootstrap_sched_prime_stage(plan.stage)
        && no_dbus_bootstrap_has_empty_client_surface(plan)
        && no_dbus_bootstrap_has_sched_prime_state(plan)
}

fn should_dual_prime_wayland_bootstrap_pre_hello(
    runtime: &WaylandRuntime,
    plan: &WaylandRuntimeBootstrapPlan,
) -> bool {
    let auth_ready = runtime
        .dbus_clients
        .iter()
        .any(|client| client.auth_state == DbusAuthState::Ready);
    plan.target_pid != 0
        && plan.stage == "dbus_early"
        && plan.runtime_count > 1
        && plan.client_count == 0
        && plan.dbus_client_count != 0
        && auth_ready
        && plan.dbus_hello_done_count == 0
        && plan.dbus_method_calls == 0
        && !runtime.runtime_runnable_thread_pids.is_empty()
        && !runtime.runtime_thread_pids.is_empty()
}

fn should_prime_post_xdg_bind_event_delivery(plan: &WaylandRuntimeBootstrapPlan) -> bool {
    plan.target_pid != 0
        && plan.runtime_count != 0
        && plan.client_count != 0
        && plan
            .stage
            .starts_with("wayland_xdg_bound_surface_role_pending")
        && plan
            .policy
            .starts_with("target_client_xdg_bound_surface_role_pending")
}

fn should_prime_xdg_bind_pending_client_flush(plan: &WaylandRuntimeBootstrapPlan) -> bool {
    plan.target_pid != 0
        && plan.runtime_count != 0
        && plan.client_count != 0
        && plan.stage == "wayland_xdg_bind_pending_client_flush_thread_escape"
        && (plan
            .policy
            .starts_with("target_client_xdg_bind_pending_client_flush")
            || plan
                .policy
                .starts_with("runtime_thread_rr_runnable_xdg_bind_pending_client_flush"))
}

fn should_prime_ack_seen_no_commit_event_delivery(plan: &WaylandRuntimeBootstrapPlan) -> bool {
    plan.target_pid != 0
        && plan.runtime_count != 0
        && plan.client_count != 0
        && plan.stage.starts_with("wayland_ack_seen_no_commit")
        && (plan.policy.starts_with("target_client_ack_seen_no_commit")
            || plan
                .policy
                .starts_with("runtime_thread_rr_runnable_ack_seen_no_commit")
            || plan
                .policy
                .starts_with("runtime_thread_rr_ack_seen_no_commit"))
}

fn should_prime_configure_sent_no_ack_event_delivery(plan: &WaylandRuntimeBootstrapPlan) -> bool {
    plan.target_pid != 0
        && plan.runtime_count != 0
        && plan.client_count != 0
        && plan.stage.starts_with("wayland_configure_sent_no_ack")
        && (plan
            .policy
            .starts_with("target_client_configure_sent_no_ack")
            || plan
                .policy
                .starts_with("runtime_thread_rr_runnable_configure_sent_no_ack")
            || plan
                .policy
                .starts_with("runtime_thread_rr_configure_sent_no_ack"))
}

fn pick_wayland_bootstrap_runtime_sibling_pid(runtime: &WaylandRuntime, target_pid: u32) -> u32 {
    for pid in target_runtime_sibling_thread_pids(
        runtime.runtime_all_thread_candidates.as_slice(),
        target_pid,
        true,
    ) {
        if pid != target_pid {
            return pid;
        }
    }
    for pid in target_runtime_sibling_thread_pids(
        runtime.runtime_all_thread_candidates.as_slice(),
        target_pid,
        false,
    ) {
        if pid != target_pid {
            return pid;
        }
    }
    0
}

fn pick_wayland_bootstrap_target_group_sched_pair(
    runtime: &WaylandRuntime,
    target_pid: u32,
) -> (u32, u32) {
    let target_tgid = runtime
        .runtime_all_thread_candidates
        .iter()
        .find(|candidate| candidate.pid == target_pid && candidate.tgid != 0)
        .map(|candidate| candidate.tgid)
        .or_else(|| {
            runtime
                .runtime_thread_pids
                .contains(&target_pid)
                .then_some(runtime.lead_pid)
        })
        .unwrap_or_else(|| normalize_peer_pid_to_runtime_tgid(target_pid));
    let leader_pid = if runtime.lead_pid != 0
        && normalize_peer_pid_to_runtime_tgid(runtime.lead_pid) == target_tgid
    {
        runtime.lead_pid
    } else {
        target_tgid
    };
    if leader_pid != 0 && leader_pid != target_pid {
        return (leader_pid, target_pid);
    }
    let sibling_pid = pick_wayland_bootstrap_runtime_sibling_pid(runtime, target_pid);
    if sibling_pid != 0 {
        return (target_pid, sibling_pid);
    }
    (target_pid, target_pid)
}

fn target_pair_forbidden_during_xdg_bind_pending(
    runtime: &WaylandRuntime,
    plan: &WaylandRuntimeBootstrapPlan,
    pair: (u32, u32),
) -> bool {
    if pair.0 != plan.target_pid || pair.1 != plan.target_pid {
        return false;
    }
    let oracle = PresentableSurfaceOracle::observe(runtime, plan);
    oracle.forbids_target_target() || should_prime_xdg_bind_pending_client_flush(plan)
}

#[derive(Clone, Copy)]
struct WaylandBootstrapSchedHint {
    core0_pid: u32,
    core1_pid: u32,
    progress_target_pid: u32,
    reason: &'static str,
    reason_code: u16,
    lane_source: &'static str,
    lane_state: u16,
    session_id: u64,
    wayland_endpoint_id: u64,
    client_tag: u32,
    strict_acceptance_blocker: &'static str,
    presentable_surface: bool,
}

fn select_wayland_bootstrap_sched_hints(
    runtime: Option<&WaylandRuntime>,
    plan: &WaylandRuntimeBootstrapPlan,
) -> Option<(u32, u32)> {
    select_wayland_bootstrap_sched_hint(runtime, plan).map(|hint| (hint.core0_pid, hint.core1_pid))
}

fn select_wayland_bootstrap_sched_hint(
    runtime: Option<&WaylandRuntime>,
    plan: &WaylandRuntimeBootstrapPlan,
) -> Option<WaylandBootstrapSchedHint> {
    if let Some(runtime) = runtime {
        if let Some(pair) =
            PresentableSurfaceOracle::observe(runtime, plan).select_sched_pair(runtime)
        {
            return Some(WaylandBootstrapSchedHint {
                core0_pid: pair.core0_pid,
                core1_pid: pair.core1_pid,
                progress_target_pid: pair.progress_target_pid,
                reason: pair.reason.label(),
                reason_code: pair.reason.code(),
                lane_source: pair.lane_source.label(),
                lane_state: pair.lane_state.code(),
                session_id: pair.session_id,
                wayland_endpoint_id: pair.wayland_endpoint_id,
                client_tag: pair.client_tag,
                strict_acceptance_blocker:
                    strict_presentable_surface_acceptance_blocker_for_lane_source(pair.lane_source),
                presentable_surface: true,
            });
        }
    }
    if should_prime_wayland_bootstrap_target(plan) {
        let pair = runtime
            .map(|runtime| pick_wayland_bootstrap_target_group_sched_pair(runtime, plan.target_pid))
            .unwrap_or((plan.target_pid, plan.target_pid));
        return Some(WaylandBootstrapSchedHint {
            core0_pid: pair.0,
            core1_pid: pair.1,
            progress_target_pid: plan.target_pid,
            reason: plan.policy,
            reason_code: 0,
            lane_source: "not_applicable",
            lane_state: 0,
            session_id: 0,
            wayland_endpoint_id: 0,
            client_tag: 0,
            strict_acceptance_blocker: "not_applicable",
            presentable_surface: false,
        });
    }
    let runtime = runtime?;
    if should_prime_post_xdg_bind_event_delivery(plan) {
        return Some(WaylandBootstrapSchedHint {
            core0_pid: plan.target_pid,
            core1_pid: plan.target_pid,
            progress_target_pid: plan.target_pid,
            reason: plan.policy,
            reason_code: 0,
            lane_source: "not_applicable",
            lane_state: 0,
            session_id: 0,
            wayland_endpoint_id: 0,
            client_tag: 0,
            strict_acceptance_blocker: "not_applicable",
            presentable_surface: false,
        });
    }
    if should_prime_xdg_bind_pending_client_flush(plan)
        || should_prime_configure_sent_no_ack_event_delivery(plan)
        || should_prime_ack_seen_no_commit_event_delivery(plan)
    {
        let pair = pick_wayland_bootstrap_target_group_sched_pair(runtime, plan.target_pid);
        if target_pair_forbidden_during_xdg_bind_pending(runtime, plan, pair) {
            return None;
        }
        return Some(WaylandBootstrapSchedHint {
            core0_pid: pair.0,
            core1_pid: pair.1,
            progress_target_pid: plan.target_pid,
            reason: plan.policy,
            reason_code: 0,
            lane_source: "not_applicable",
            lane_state: 0,
            session_id: 0,
            wayland_endpoint_id: 0,
            client_tag: 0,
            strict_acceptance_blocker: "not_applicable",
            presentable_surface: false,
        });
    }
    if !should_dual_prime_wayland_bootstrap_pre_hello(runtime, plan) {
        return None;
    }
    let sibling_pid = pick_wayland_bootstrap_runtime_sibling_pid(runtime, plan.target_pid);
    if sibling_pid == 0 {
        return None;
    }
    Some(WaylandBootstrapSchedHint {
        core0_pid: plan.target_pid,
        core1_pid: sibling_pid,
        progress_target_pid: plan.target_pid,
        reason: plan.policy,
        reason_code: 0,
        lane_source: "not_applicable",
        lane_state: 0,
        session_id: 0,
        wayland_endpoint_id: 0,
        client_tag: 0,
        strict_acceptance_blocker: "not_applicable",
        presentable_surface: false,
    })
}

fn select_wayland_bootstrap_progress_target_pid(
    runtime: Option<&WaylandRuntime>,
    plan: &WaylandRuntimeBootstrapPlan,
) -> u32 {
    select_wayland_bootstrap_sched_hint(runtime, plan)
        .map(|hint| hint.progress_target_pid)
        .filter(|pid| *pid != 0)
        .unwrap_or(plan.target_pid)
}

fn presentable_surface_active_no_progress_without_sched_candidate(
    runtime: &WaylandRuntime,
    plan: &WaylandRuntimeBootstrapPlan,
) -> bool {
    let oracle = PresentableSurfaceOracle::observe(runtime, plan);
    oracle.active_no_progress() && oracle.select_sched_pair(runtime).is_none()
}

fn prime_wayland_bootstrap_target(
    plan: &WaylandRuntimeBootstrapPlan,
) -> Option<WaylandBootstrapSchedHint> {
    let hint = {
        let guard = WAYLAND_RUNTIME.lock();
        select_wayland_bootstrap_sched_hint(guard.as_ref(), plan)
    };
    let hint = hint?;
    let core0_pid = hint.core0_pid;
    let core1_pid = hint.core1_pid;
    let post_xdg_bind_event_delivery = should_prime_post_xdg_bind_event_delivery(plan);
    let xdg_bind_pending_client_flush = should_prime_xdg_bind_pending_client_flush(plan);
    let configure_sent_no_ack_event_delivery =
        should_prime_configure_sent_no_ack_event_delivery(plan);
    let ack_seen_no_commit_event_delivery = should_prime_ack_seen_no_commit_event_delivery(plan);
    let _ = kagiroi_rt::process::sched_set_next(0, core0_pid);
    if core1_pid != 0 {
        let _ = kagiroi_rt::process::sched_set_next(1, core1_pid);
    }
    if post_xdg_bind_event_delivery
        || xdg_bind_pending_client_flush
        || configure_sent_no_ack_event_delivery
        || ack_seen_no_commit_event_delivery
    {
        let _ = kagiroi_rt::process::sched_ready_hint(core0_pid);
        if core1_pid != 0 && core1_pid != core0_pid {
            let _ = kagiroi_rt::process::sched_ready_hint(core1_pid);
            let _ = kagiroi_rt::process::sched_set_next(1, core1_pid);
        }
        if xdg_bind_pending_client_flush
            && should_sample_wayland_stage(&WAYLAND_XDG_BIND_PENDING_CLIENT_FLUSH_LOG_COUNT)
        {
            crate::serial_println!(
                "[WAYLAND][BOOT][XDG_BIND_PENDING_CLIENT_FLUSH] action=sched_ready_hint stage={} policy={} target_pid={} core0_pid={} core1_pid={} runtime_count={} clients={} dbus={} hello_done={} dbus_calls={}",
                plan.stage,
                plan.policy,
                plan.target_pid,
                core0_pid,
                core1_pid,
                plan.runtime_count,
                plan.client_count,
                plan.dbus_client_count,
                plan.dbus_hello_done_count,
                plan.dbus_method_calls
            );
        } else if post_xdg_bind_event_delivery
            && should_sample_wayland_stage(&WAYLAND_POST_XDG_BIND_EVENT_DELIVERY_LOG_COUNT)
        {
            crate::serial_println!(
                "[WAYLAND][BOOT][POST_XDG_BIND_EVENT_DELIVERY] action=sched_ready_hint stage={} policy={} target_pid={} core0_pid={} core1_pid={} runtime_count={} clients={} dbus={} hello_done={} dbus_calls={}",
                plan.stage,
                plan.policy,
                plan.target_pid,
                core0_pid,
                core1_pid,
                plan.runtime_count,
                plan.client_count,
                plan.dbus_client_count,
                plan.dbus_hello_done_count,
                plan.dbus_method_calls
            );
        } else if configure_sent_no_ack_event_delivery
            && should_sample_wayland_stage(&WAYLAND_CONFIGURE_SENT_NO_ACK_EVENT_DELIVERY_LOG_COUNT)
        {
            crate::serial_println!(
                "[WAYLAND][BOOT][CONFIGURE_SENT_NO_ACK_EVENT_DELIVERY] action=sched_ready_hint stage={} policy={} target_pid={} core0_pid={} core1_pid={} runtime_count={} clients={} dbus={} hello_done={} dbus_calls={}",
                plan.stage,
                plan.policy,
                plan.target_pid,
                core0_pid,
                core1_pid,
                plan.runtime_count,
                plan.client_count,
                plan.dbus_client_count,
                plan.dbus_hello_done_count,
                plan.dbus_method_calls
            );
        } else if ack_seen_no_commit_event_delivery
            && should_sample_wayland_stage(&WAYLAND_ACK_SEEN_NO_COMMIT_EVENT_DELIVERY_LOG_COUNT)
        {
            crate::serial_println!(
                "[WAYLAND][BOOT][ACK_SEEN_NO_COMMIT_EVENT_DELIVERY] action=sched_ready_hint stage={} policy={} target_pid={} core0_pid={} core1_pid={} runtime_count={} clients={} dbus={} hello_done={} dbus_calls={}",
                plan.stage,
                plan.policy,
                plan.target_pid,
                core0_pid,
                core1_pid,
                plan.runtime_count,
                plan.client_count,
                plan.dbus_client_count,
                plan.dbus_hello_done_count,
                plan.dbus_method_calls
            );
        }
        let selected_tid = hint.progress_target_pid;
        if hint.presentable_surface
            && should_emit_presentable_surface_scheduler_decision(
                hint,
                plan.target_pid,
                selected_tid,
            )
        {
            crate::trace::klog2::emit_presentable_surface_scheduler_decision(
                crate::trace::klog2::PresentableSurfaceSchedulerDecisionEvent {
                    session_id: hint.session_id,
                    wayland_endpoint_id: hint.wayland_endpoint_id,
                    client_tag: hint.client_tag,
                    target_pid: plan.target_pid,
                    selected_tid,
                    progress_target_pid: hint.progress_target_pid,
                    lane_state: hint.lane_state,
                    reason: hint.reason_code,
                    flags: 0,
                },
            );
        }
        if hint.presentable_surface {
            record_runtime_presentable_surface_writer_candidate_selected(hint);
        }
        if hint.presentable_surface
            && should_sample_wayland_stage(&WAYLAND_PRESENTABLE_SURFACE_SCHED_SELECT_LOG_COUNT)
        {
            crate::serial_println!(
                "[WAYLAND][PRESENTABLE_SURFACE][SCHED] action=select_pair stage={} policy={} reason={} lane_source={} strict_acceptance_blocker={} target_pid={} core0_pid={} core1_pid={} progress_target_pid={} runtime_count={} clients={} dbus={} hello_done={} dbus_calls={}",
                plan.stage,
                plan.policy,
                hint.reason,
                hint.lane_source,
                hint.strict_acceptance_blocker,
                plan.target_pid,
                core0_pid,
                core1_pid,
                hint.progress_target_pid,
                plan.runtime_count,
                plan.client_count,
                plan.dbus_client_count,
                plan.dbus_hello_done_count,
                plan.dbus_method_calls
            );
        }
    } else if core1_pid != core0_pid
        && should_sample_wayland_stage(&WAYLAND_BOOTSTRAP_SCHEDHINT_LOG_COUNT)
    {
        crate::serial_println!(
            "[WAYLAND][BOOT][SCHEDHINT] stage={} policy={} core0_pid={} core1_pid={} runtime_count={} dbus={} hello_done={} dbus_calls={}",
            plan.stage,
            plan.policy,
            core0_pid,
            core1_pid,
            plan.runtime_count,
            plan.dbus_client_count,
            plan.dbus_hello_done_count,
            plan.dbus_method_calls
        );
    }
    Some(hint)
}

fn record_runtime_presentable_surface_writer_candidate_selected(hint: WaylandBootstrapSchedHint) {
    if !hint.presentable_surface || hint.progress_target_pid == 0 {
        return;
    }
    let mut guard = WAYLAND_RUNTIME.lock();
    let Some(runtime) = guard.as_mut() else {
        return;
    };
    let Some(client) = runtime.clients.iter_mut().find(|client| {
        (hint.client_tag == 0 || client.tag == hint.client_tag)
            && (hint.session_id == 0 || client.display_session.id.raw() == hint.session_id)
            && (hint.wayland_endpoint_id == 0
                || client.runtime_presentable_surface_wayland_endpoint_id()
                    == hint.wayland_endpoint_id)
    }) else {
        return;
    };
    client.record_runtime_presentable_surface_writer_candidate_selected(hint.progress_target_pid);
}

fn should_defer_direct_wayland_bootstrap_run(
    runtime: Option<&WaylandRuntime>,
    plan: &WaylandRuntimeBootstrapPlan,
) -> bool {
    let Some(runtime) = runtime else {
        return false;
    };
    let stable_no_dbus_runtime_target = plan.policy == "runtime_rr_all"
        && should_prime_wayland_bootstrap_target(plan)
        && runtime.lead_pid == plan.target_pid
        && runtime.runtime_pids.contains(&plan.target_pid);
    if stable_no_dbus_runtime_target {
        return false;
    }
    plan.target_pid != 0
        && plan.stage == "no_dbus"
        && plan.client_count == 0
        && plan.dbus_client_count == 0
        && matches!(plan.lead_state, ProcStateV1::Dormant)
        && runtime.lead_pid == plan.target_pid
        && runtime.runtime_runnable_pids.is_empty()
}

fn log_wayland_bootstrap_defer(runtime: &WaylandRuntime, plan: &WaylandRuntimeBootstrapPlan) {
    if !should_sample_wayland_stage(&WAYLAND_BOOTSTRAP_DEFER_LOG_COUNT) {
        return;
    }
    crate::serial_println!(
        "[WAYLAND][BOOT][DEFER] stage={} policy={} pid={} lead_state={} runtime_count={} runtime_runnable={} runtime_threads={} clients={} dbus={}",
        plan.stage,
        plan.policy,
        plan.target_pid,
        proc_state_label(plan.lead_state),
        plan.runtime_count,
        runtime.runtime_runnable_pids.len(),
        runtime.runtime_thread_pids.len(),
        plan.client_count,
        plan.dbus_client_count
    );
}

fn normalize_wayland_bootstrap_outcome(
    plan: &WaylandRuntimeBootstrapPlan,
    outcome: crate::runtime::progress::ProgressResult,
) -> crate::runtime::progress::ProgressResult {
    if should_clear_bootstrap_progress_handoff_slot(outcome)
        && should_prime_wayland_bootstrap_target(plan)
    {
        crate::runtime::progress::clear(plan.target_pid);
        crate::runtime::progress::request_deferred_progress(
            crate::runtime::progress::ProgressTarget::WaylandRuntime(plan.target_pid),
            crate::runtime::progress::ProgressAction::ReadyHint,
            plan.min_interval_ms,
            crate::runtime::progress::ProgressReason::WaylandBootstrap,
        );
        let _ = prime_wayland_bootstrap_target(plan);
        return crate::runtime::progress::ProgressResult::Backpressured(
            crate::runtime::progress::ProgressBackpressure::KernelBusy,
        );
    }
    outcome
}

fn drive_wayland_bootstrap_plan(
    plan: &WaylandRuntimeBootstrapPlan,
) -> crate::runtime::progress::ProgressResult {
    let primed_hint = prime_wayland_bootstrap_target(plan);
    let presentable_surface_no_candidate = {
        let guard = WAYLAND_RUNTIME.lock();
        guard
            .as_ref()
            .map(|runtime| {
                presentable_surface_active_no_progress_without_sched_candidate(runtime, plan)
            })
            .unwrap_or(false)
    };
    if presentable_surface_no_candidate {
        crate::runtime::progress::clear(plan.target_pid);
        #[cfg(feature = "mac-graphics-workload")]
        crate::runtime::tasks::mac_graphics_gtk::observe_startup_bootstrap_outcome(
            plan.target_pid,
            None,
            false,
            crate::runtime::progress::ProgressResult::Deferred(
                crate::runtime::progress::ProgressDeferred::Backoff,
            ),
        );
        return crate::runtime::progress::ProgressResult::Deferred(
            crate::runtime::progress::ProgressDeferred::Backoff,
        );
    }
    let progress_target_pid = {
        let guard = WAYLAND_RUNTIME.lock();
        primed_hint
            .map(|hint| hint.progress_target_pid)
            .or_else(|| {
                guard.as_ref().map(|runtime| {
                    select_wayland_bootstrap_progress_target_pid(Some(runtime), plan)
                })
            })
            .filter(|pid| *pid != 0)
            .unwrap_or(plan.target_pid)
    };
    let should_defer = {
        let guard = WAYLAND_RUNTIME.lock();
        if let Some(runtime) = guard.as_ref() {
            let defer = should_defer_direct_wayland_bootstrap_run(Some(runtime), plan);
            if defer {
                log_wayland_bootstrap_defer(runtime, plan);
            }
            defer
        } else {
            false
        }
    };
    if should_defer {
        crate::runtime::progress::clear(progress_target_pid);
        #[cfg(feature = "mac-graphics-workload")]
        crate::runtime::tasks::mac_graphics_gtk::observe_startup_bootstrap_outcome(
            plan.target_pid,
            Some(progress_target_pid),
            false,
            crate::runtime::progress::ProgressResult::Deferred(
                crate::runtime::progress::ProgressDeferred::Backoff,
            ),
        );
        return crate::runtime::progress::ProgressResult::Deferred(
            crate::runtime::progress::ProgressDeferred::Backoff,
        );
    }
    #[cfg(feature = "mac-graphics-workload")]
    let bootstrap_observation = crate::runtime::tasks::mac_graphics_gtk::observe_bootstrap_enter(
        plan.target_pid,
        progress_target_pid,
    );
    let outcome = crate::runtime::progress::request_progress(
        crate::runtime::progress::ProgressTarget::WaylandRuntime(progress_target_pid),
        crate::runtime::progress::ProgressAction::RuntimeBootstrap {
            budget: plan.bootstrap_quantum,
        },
        plan.min_interval_ms,
        crate::runtime::progress::ProgressReason::WaylandBootstrap,
        "wayland_service",
    );
    #[cfg(feature = "mac-graphics-workload")]
    crate::runtime::tasks::mac_graphics_gtk::observe_startup_bootstrap_outcome(
        plan.target_pid,
        Some(progress_target_pid),
        true,
        outcome,
    );
    #[cfg(feature = "mac-graphics-workload")]
    crate::runtime::tasks::mac_graphics_gtk::observe_bootstrap_return(
        bootstrap_observation,
        outcome,
    );
    normalize_wayland_bootstrap_outcome(plan, outcome)
}

pub(crate) fn wayland_runtime_service_tick(now_ms: u64) {
    let service_sample = should_sample_wayland_stage(&WAYLAND_SERVICE_STAGE_LOG_COUNT);
    if service_sample {
        log_wayland_service_stage("service_enter", now_ms);
    }
    service_cycle::drive(
        || {
            #[cfg(feature = "mac-graphics-workload")]
            crate::runtime::tasks::mac_graphics_keymap_owner::pump_pending_spawn(now_ms);
        },
        || {
            let mut guard = WAYLAND_RUNTIME.lock();
            if guard.is_none() {
                *guard = Some(WaylandRuntime::new());
            }
            guard.as_mut().and_then(|runtime| {
                runtime.tick_control_plane(now_ms);
                runtime.tick_data_plane(now_ms);
                runtime.observe_spawn_metrics_change(now_ms);
                runtime.observe_stale_session_lingering(now_ms);
                runtime.prepare_runtime_bootstrap_plan(now_ms)
            })
        },
        |plan| drive_wayland_bootstrap_plan(&plan),
        || {
            let mut guard = WAYLAND_RUNTIME.lock();
            if let Some(runtime) = guard.as_mut() {
                runtime.tick_post_return_dbus_io(now_ms);
            }
        },
        |plan, outcome| {
            let mut guard = WAYLAND_RUNTIME.lock();
            if let Some(runtime) = guard.as_mut() {
                runtime.finish_runtime_bootstrap_plan(now_ms, plan, outcome);
                runtime.tick_data_plane(now_ms);
                runtime.observe_runtime_bootstrap_post_run_progress(now_ms, plan, outcome);
                runtime.observe_spawn_metrics_change(now_ms);
                runtime.observe_stale_session_lingering(now_ms);
            }
        },
    );
    publish_wayland_runtime_if_needed(now_ms);
    // Keep primary KLog2 evidence moving while the Wayland service loop owns progress.
    let _ = crate::trace::klog2::drain_log_mesh_tick();
    if service_sample {
        log_wayland_service_stage("service_after_publish", now_ms);
    }
}

pub(crate) fn wayland_runtime_control_tick(now_ms: u64) {
    let _ = with_wayland_runtime_publish(now_ms, |runtime, now_ms| {
        runtime.tick_control_plane(now_ms);
        runtime.observe_spawn_metrics_change(now_ms);
        runtime.observe_stale_session_lingering(now_ms);
    });
}

/// Enroll the shell's thread on the listeners and the clients' sockets
/// (`abi::poll_arm`, stage U-3): a connection, a client's send or its
/// hang-up then wakes the shell loop with `WaitSet::IPC_STOR`. Returns
/// whether the thread is enrolled (false when one is ready now, or nothing
/// is armed).
pub(crate) fn wayland_runtime_arm_wake() -> bool {
    let fds = {
        let guard = WAYLAND_RUNTIME.lock();
        let Some(runtime) = guard.as_ref() else {
            return false;
        };
        runtime.wake_fds()
    };
    !fds.is_empty() && matches!(unix_socket::arm_readable(&fds), Ok(0))
}

pub(crate) fn wayland_runtime_snapshot() -> WaylandRuntimeSnapshot {
    let guard = WAYLAND_RUNTIME.lock();
    guard
        .as_ref()
        .map(|runtime| runtime.snapshot())
        .unwrap_or_else(WaylandRuntimeSnapshot::empty)
}

fn sanitize_kv_value(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    for b in raw.as_bytes().iter() {
        if matches!(*b, b'\n' | b'\r') {
            continue;
        }
        out.push(*b as char);
    }
    out
}

#[cfg(not(feature = "mac-graphics-workload"))]
fn send_desktop_events(client: &mut WaylandClient) -> Result<usize, Error> {
    let plan = client.keymaps.next(client.sendq.len()).ok_or(Error::InvalidArgument)?;
    let packet = &client.sendq[..plan.len];
    let wrote = if let Some(channel) = client.channel.as_ref() {
        // A channel client gets no keymap descriptor (the probe binds none).
        if plan.attach {
            return Err(Error::InvalidArgument);
        }
        channel.lock().send(packet)?
    } else if plan.attach {
        // A short positive send transfers the FD, whereas EAGAIN transfers none.
        let fd = unix_socket::open_shared_data(c"/usr/share/kagiroi/dawn-us.xkb")?;
        let result = unix_socket::sendmsg_with_fds(client.fd, packet, &[fd]);
        unix_socket::close(fd).map_err(|_| Error::InvalidArgument)?;
        result?
    } else {
        unix_socket::send(client.fd, packet)?
    };
    client.keymaps.written(plan, wrote).ok_or(Error::InvalidArgument)?;
    Ok(wrote)
}

fn flush_send_queue(client: &mut WaylandClient, now_ms: u64) -> bool {
    while !client.sendq.is_empty() {
        let q_before = client.sendq.len();
        #[cfg(feature = "mac-graphics-workload")]
        let sent = mac_seat_send(client);
        #[cfg(not(feature = "mac-graphics-workload"))]
        let sent = send_desktop_events(client);
        match sent {
            Ok(0) => {
                crate::serial_println!(
                    "[WAYLAND][IO] send returned 0 tag={} pid={} fd={} q={}",
                    client.tag,
                    client.pid_hint,
                    client.fd,
                    client.sendq.len()
                );
                return false;
            }
            Ok(wrote) => {
                if let Some((pending_before, pending_after)) =
                    client.note_xdg_global_flush_progress(now_ms, wrote)
                {
                    emit_presentable_surface_wayland_client_edge(
                        client,
                        abi::klog2::KlogEventId::XdgGlobalFlushed,
                        0,
                        wrote as u64,
                    );
                    crate::serial_println!(
                        "[WAYLAND][XDGTRACE] tag={} pid={} kind=global_flushed pending_before={} pending_after={} wrote={} q_before={} q_after={}",
                        client.tag,
                        client.pid_hint,
                        pending_before,
                        pending_after,
                        wrote,
                        q_before,
                        q_before.saturating_sub(wrote)
                    );
                }
                if let Some((callback_id, pending_before, pending_after, flushed_count)) =
                    client.note_display_sync_callback_flush_progress(wrote)
                {
                    crate::serial_println!(
                        "[WAYLAND][SYNC_CALLBACK] tag={} pid={} phase=flushed callback={} pending_before={} pending_after={} wrote={} q_before={} q_after={} flushed_count={}",
                        client.tag,
                        client.pid_hint,
                        callback_id,
                        pending_before,
                        pending_after,
                        wrote,
                        q_before,
                        q_before.saturating_sub(wrote),
                        flushed_count
                    );
                }
                if let Some((
                    serial,
                    xdg_surface_id,
                    toplevel_id,
                    pending_before,
                    pending_after,
                    flushed_count,
                    queued_count,
                )) = client.note_xdg_configure_flush_progress(wrote)
                {
                    #[cfg(feature = "mac-graphics-interaction12")]
                    crate::runtime::tasks::mac_graphics_gtk::observe_startup_milestone(
                        client.peer_pid,
                        client.tag,
                        3,
                    );
                    #[cfg(feature = "mac-graphics-workload")]
                    crate::runtime::tasks::mac_graphics_gtk::observe_configure_cpu(
                        client.peer_pid,
                        client.tag,
                        xdg_surface_id,
                        serial,
                        false,
                    );
                    crate::serial_println!(
                        "[WAYLAND][XDG_CONFIGURE_WIRE] tag={} pid={} phase=flushed serial={} xdg_surface_id={} toplevel_id={} pending_before={} pending_after={} wrote={} q_before={} q_after={} flushed_count={} queued_count={}",
                        client.tag,
                        client.pid_hint,
                        serial,
                        xdg_surface_id,
                        toplevel_id,
                        pending_before,
                        pending_after,
                        wrote,
                        q_before,
                        q_before.saturating_sub(wrote),
                        flushed_count,
                        queued_count
                    );
                }
                if wrote >= client.sendq.len() {
                    client.sendq.clear();
                } else {
                    client.sendq.drain(..wrote);
                }
            }
            Err(Error::WouldBlock) => {
                if client_xdg_bind_pending_candidate(client) {
                    let count = WAYLAND_XDG_BIND_PENDING_SEND_WOULDBLOCK_LOG_COUNT
                        .fetch_add(1, AtomicOrdering::Relaxed)
                        + 1;
                    if count <= 4 || count.is_power_of_two() {
                        crate::serial_println!(
                            "[WAYLAND][IO] kind=client_send outcome=wouldblock_xdg_bind_pending tag={} pid={} fd={} sendq={} q_before={} first_registry_bind_ms={} first_xdg_global_flushed_ms={} xdg_client_request_after_global_flushed_count={} xdg_registry_bind_accepted_count={} count={}",
                            client.tag,
                            client.pid_hint,
                            client.fd,
                            client.sendq.len(),
                            q_before,
                            client.first_registry_bind_ms,
                            client.first_xdg_global_flushed_ms,
                            client.xdg_client_request_after_global_flushed_count,
                            client.xdg_registry_bind_accepted_count,
                            count
                        );
                    }
                }
                break;
            }
            Err(err) => {
                crate::serial_println!(
                    "[WAYLAND][IO] send err={:?} tag={} pid={} fd={} q={}",
                    err,
                    client.tag,
                    client.pid_hint,
                    client.fd,
                    client.sendq.len()
                );
                return false;
            }
        }
    }
    true
}

fn recv_client_data(client: &mut WaylandClient, now_ms: u64) -> bool {
    let mut buf = [0u8; WAYLAND_IO_CHUNK];
    let mut read_success_this_call = false;
    loop {
        let pre_bind_attempt = client.client_pre_bind_trace_active();
        let accepted_pre_registry_attempt = client.accepted_client_pre_registry_trace_active();
        if client.note_client_recv_attempt(now_ms, pre_bind_attempt) {
            crate::serial_println!(
                "[WAYLAND][IO] kind=client_recv outcome=attempt tag={} pid={} fd={} recv_buf={} sendq={} pending_fds={} pre_bind={} count={} pre_bind_count={} last_recv_attempt_ms={}",
                client.tag,
                client.pid_hint,
                client.fd,
                client.recv_buf.len(),
                client.sendq.len(),
                client.pending_fds.len(),
                if pre_bind_attempt { 1 } else { 0 },
                client.client_recv_attempt_count,
                client.client_recv_pre_bind_attempt_count,
                client.last_recv_attempt_ms
            );
        }
        if accepted_pre_registry_attempt && client.note_accepted_client_pre_registry_recv_attempt()
        {
            crate::serial_println!(
                "[WAYLAND][IO] kind=accepted_client_pre_registry outcome=recv_attempt tag={} pid={} fd={} connected_ms={} attach_ms={} recv_buf={} sendq={} pending_fds={} parsed={} registry_bind_decoded={} first_registry_roundtrip_ms={} count={}",
                client.tag,
                client.pid_hint,
                client.fd,
                client.connected_ms,
                client.first_attach_ms,
                client.recv_buf.len(),
                client.sendq.len(),
                client.pending_fds.len(),
                client.parse_request_decoded_count,
                client.registry_bind_decoded_count,
                client.first_registry_roundtrip_ms,
                client.accepted_client_pre_registry_recv_attempt_count
            );
        }
        let received = match client.channel.as_ref() {
            Some(channel) => channel
                .lock()
                .recv(&mut buf)
                .map(|read| (read, alloc::vec::Vec::new())),
            None => unix_socket::recvmsg_with_fds(
                client.fd,
                &mut buf,
                unix_socket::MAX_SCM_RIGHTS_COUNT,
                true,
            ),
        };
        match received {
            Ok((0, fds)) => {
                close_received_fds(fds);
                if client.note_client_recv_eof() {
                    crate::serial_println!(
                        "[WAYLAND][IO] kind=client_recv outcome=eof tag={} pid={} fd={} recv_buf={} sendq={} pending_fds={} pre_bind={} count={}",
                        client.tag,
                        client.pid_hint,
                        client.fd,
                        client.recv_buf.len(),
                        client.sendq.len(),
                        client.pending_fds.len(),
                        if pre_bind_attempt { 1 } else { 0 },
                        client.client_recv_eof_count
                    );
                }
                if accepted_pre_registry_attempt
                    && client.note_accepted_client_pre_registry_recv_eof()
                {
                    crate::serial_println!(
                        "[WAYLAND][IO] kind=accepted_client_pre_registry outcome=eof tag={} pid={} fd={} connected_ms={} attach_ms={} recv_buf={} sendq={} pending_fds={} parsed={} registry_bind_decoded={} first_registry_roundtrip_ms={} count={}",
                        client.tag,
                        client.pid_hint,
                        client.fd,
                        client.connected_ms,
                        client.first_attach_ms,
                        client.recv_buf.len(),
                        client.sendq.len(),
                        client.pending_fds.len(),
                        client.parse_request_decoded_count,
                        client.registry_bind_decoded_count,
                        client.first_registry_roundtrip_ms,
                        client.accepted_client_pre_registry_recv_eof_count
                    );
                }
                crate::serial_println!(
                    "[WAYLAND][IO] peer closed tag={} pid={} fd={} pending_rx={} pending_fd={}",
                    client.tag,
                    client.pid_hint,
                    client.fd,
                    client.recv_buf.len(),
                    client.pending_fds.len()
                );
                return false;
            }
            Ok((read, fds)) => {
                let recv_fds = fds.len();
                let recv_buf_before = client.recv_buf.len();
                if !stash_wayland_received_fds(client, fds) {
                    return false;
                }
                if read == 0 {
                    break;
                }
                let recv_buf_after = client.recv_buf.len().saturating_add(read);
                read_success_this_call = true;
                let pre_bind = client.client_pre_bind_trace_active();
                let post_xdg_bind = client.client_post_xdg_bind_trace_active();
                if client.note_client_recv_success(
                    read,
                    recv_buf_before,
                    recv_buf_after,
                    recv_fds,
                    pre_bind,
                    post_xdg_bind,
                ) {
                    crate::serial_println!(
                        "[WAYLAND][IO] kind=client_recv outcome=ok tag={} pid={} fd={} read={} recv_buf_before={} recv_buf_after={} recv_fds={} pending_fds={} pre_bind={} post_xdg_bind={} count={} pre_bind_count={} post_xdg_bind_count={}",
                        client.tag,
                        client.pid_hint,
                        client.fd,
                        read,
                        recv_buf_before,
                        recv_buf_after,
                        recv_fds,
                        client.pending_fds.len(),
                        if pre_bind { 1 } else { 0 },
                        if post_xdg_bind { 1 } else { 0 },
                        client.client_recv_success_count,
                        client.client_recv_pre_bind_success_count,
                        client.client_recv_post_xdg_bind_success_count
                    );
                }
                if client.accepted_client_pre_registry_trace_active()
                    && client.note_accepted_client_pre_registry_recv_success()
                {
                    crate::serial_println!(
                        "[WAYLAND][IO] kind=accepted_client_pre_registry outcome=recv_ok tag={} pid={} fd={} connected_ms={} attach_ms={} read={} recv_buf_before={} recv_buf_after={} sendq={} pending_fds={} parsed={} registry_bind_decoded={} first_registry_roundtrip_ms={} count={}",
                        client.tag,
                        client.pid_hint,
                        client.fd,
                        client.connected_ms,
                        client.first_attach_ms,
                        read,
                        recv_buf_before,
                        recv_buf_after,
                        client.sendq.len(),
                        client.pending_fds.len(),
                        client.parse_request_decoded_count,
                        client.registry_bind_decoded_count,
                        client.first_registry_roundtrip_ms,
                        client.accepted_client_pre_registry_recv_success_count
                    );
                }
                if client.first_xdg_global_flushed_ms != 0
                    && client.xdg_registry_bind_accepted_count == 0
                {
                    let count = client.note_client_request_after_xdg_global_flushed();
                    emit_presentable_surface_wayland_client_edge(
                        client,
                        abi::klog2::KlogEventId::ClientReadAfterXdgGlobal,
                        0,
                        read as u64,
                    );
                    crate::serial_println!(
                        "[WAYLAND][XDGTRACE] tag={} pid={} kind=client_request_after_global read={} recv_buf={} count={} first_xdg_global_flushed_ms={} xdg_bind_accepted={}",
                        client.tag,
                        client.pid_hint,
                        read,
                        client.recv_buf.len().saturating_add(read),
                        count,
                        client.first_xdg_global_flushed_ms,
                        client.xdg_registry_bind_accepted_count
                    );
                }
                client.recv_buf.extend_from_slice(&buf[..read]);
                client.last_active_ms = now_ms;
                if read < buf.len() {
                    break;
                }
            }
            Err(Error::WouldBlock) => {
                if !read_success_this_call
                    && client.client_pre_bind_trace_active()
                    && client.note_client_recv_wouldblock_pre_bind()
                {
                    crate::serial_println!(
                        "[WAYLAND][IO] kind=client_recv outcome=wouldblock_pre_bind tag={} pid={} fd={} recv_buf={} pending_fds={} first_registry_roundtrip_ms={} first_xdg_global_flushed_ms={} registry_bind_decoded={} count={}",
                        client.tag,
                        client.pid_hint,
                        client.fd,
                        client.recv_buf.len(),
                        client.pending_fds.len(),
                        client.first_registry_roundtrip_ms,
                        client.first_xdg_global_flushed_ms,
                        client.registry_bind_decoded_count,
                        client.client_recv_wouldblock_pre_bind_count
                    );
                }
                if !read_success_this_call
                    && client.accepted_client_pre_registry_trace_active()
                    && client.note_accepted_client_pre_registry_recv_wouldblock()
                {
                    crate::serial_println!(
                        "[WAYLAND][IO] kind=accepted_client_pre_registry outcome=recv_wouldblock tag={} pid={} fd={} connected_ms={} attach_ms={} recv_buf={} sendq={} pending_fds={} parsed={} registry_bind_decoded={} first_registry_roundtrip_ms={} count={}",
                        client.tag,
                        client.pid_hint,
                        client.fd,
                        client.connected_ms,
                        client.first_attach_ms,
                        client.recv_buf.len(),
                        client.sendq.len(),
                        client.pending_fds.len(),
                        client.parse_request_decoded_count,
                        client.registry_bind_decoded_count,
                        client.first_registry_roundtrip_ms,
                        client.accepted_client_pre_registry_recv_wouldblock_count
                    );
                }
                if !read_success_this_call && client_xdg_bind_pending_candidate(client) {
                    let count = WAYLAND_XDG_BIND_PENDING_RECV_WOULDBLOCK_LOG_COUNT
                        .fetch_add(1, AtomicOrdering::Relaxed)
                        + 1;
                    if count <= 4 || count.is_power_of_two() {
                        crate::serial_println!(
                            "[WAYLAND][IO] kind=client_recv outcome=wouldblock_xdg_bind_pending tag={} pid={} fd={} recv_buf={} sendq={} pending_fds={} first_registry_bind_ms={} first_xdg_global_flushed_ms={} xdg_client_request_after_global_flushed_count={} xdg_registry_bind_accepted_count={} count={}",
                            client.tag,
                            client.pid_hint,
                            client.fd,
                            client.recv_buf.len(),
                            client.sendq.len(),
                            client.pending_fds.len(),
                            client.first_registry_bind_ms,
                            client.first_xdg_global_flushed_ms,
                            client.xdg_client_request_after_global_flushed_count,
                            client.xdg_registry_bind_accepted_count,
                            count
                        );
                    }
                }
                if !read_success_this_call
                    && client.client_post_xdg_bind_trace_active()
                    && client.note_client_recv_wouldblock_post_xdg_bind()
                {
                    crate::serial_println!(
                        "[WAYLAND][IO] kind=client_recv outcome=wouldblock_post_xdg_bind tag={} pid={} fd={} recv_buf={} pending_fds={} first_xdg_registry_bind_ms={} xdg_registry_bind_accepted_count={} xdg_get_xdg_surface_attempt_count={} count={}",
                        client.tag,
                        client.pid_hint,
                        client.fd,
                        client.recv_buf.len(),
                        client.pending_fds.len(),
                        client.first_xdg_registry_bind_ms,
                        client.xdg_registry_bind_accepted_count,
                        client.xdg_get_xdg_surface_attempt_count,
                        client.client_recv_wouldblock_post_xdg_bind_count
                    );
                }
                break;
            }
            Err(err) => {
                if client.note_client_recv_error() {
                    crate::serial_println!(
                        "[WAYLAND][IO] kind=client_recv outcome=error tag={} pid={} fd={} recv_buf={} sendq={} pending_fds={} pre_bind={} count={} err={:?}",
                        client.tag,
                        client.pid_hint,
                        client.fd,
                        client.recv_buf.len(),
                        client.sendq.len(),
                        client.pending_fds.len(),
                        if pre_bind_attempt { 1 } else { 0 },
                        client.client_recv_error_count,
                        err
                    );
                }
                if accepted_pre_registry_attempt
                    && client.note_accepted_client_pre_registry_recv_error()
                {
                    crate::serial_println!(
                        "[WAYLAND][IO] kind=accepted_client_pre_registry outcome=error tag={} pid={} fd={} connected_ms={} attach_ms={} recv_buf={} sendq={} pending_fds={} parsed={} registry_bind_decoded={} first_registry_roundtrip_ms={} count={} err={:?}",
                        client.tag,
                        client.pid_hint,
                        client.fd,
                        client.connected_ms,
                        client.first_attach_ms,
                        client.recv_buf.len(),
                        client.sendq.len(),
                        client.pending_fds.len(),
                        client.parse_request_decoded_count,
                        client.registry_bind_decoded_count,
                        client.first_registry_roundtrip_ms,
                        client.accepted_client_pre_registry_recv_error_count,
                        err
                    );
                }
                crate::serial_println!(
                    "[WAYLAND][IO] recv err={:?} tag={} pid={} fd={}",
                    err,
                    client.tag,
                    client.pid_hint,
                    client.fd
                );
                return false;
            }
        }
    }
    client.recv_buf.len() <= WAYLAND_RX_MAX
}

fn close_received_fds(fds: impl IntoIterator<Item = i32>) {
    for fd in fds {
        close_runtime_socket_fd(fd);
    }
}

fn stash_wayland_received_fds(client: &mut WaylandClient, fds: Vec<i32>) -> bool {
    if fds.is_empty() {
        return true;
    }
    let recv_fds = fds.len();
    let available = WAYLAND_PENDING_FD_MAX.saturating_sub(client.pending_fds.len());
    if recv_fds > available {
        close_received_fds(fds);
        crate::serial_println!(
            "[WAYLAND][IO] pending fd overflow tag={} pid={} fd={} recv_fds={} pending_fd={} max={}",
            client.tag,
            client.pid_hint,
            client.fd,
            recv_fds,
            client.pending_fds.len(),
            WAYLAND_PENDING_FD_MAX
        );
        return false;
    }
    for fd in fds {
        client.pending_fds.push_back(fd);
    }
    true
}

#[cfg(feature = "mac-graphics-workload")]
fn mac_observe_dbus(
    client: &DbusClient,
    kind: u32,
    serial: u32,
    reply_serial: u32,
    interface: &str,
    member: &str,
    signature: &str,
    body: &[u8],
    wire: &[u8],
    queued_before: usize,
    pending_after: usize,
    written: usize,
    header_flags: Option<u8>,
) {
    use libos_common::mac_graphics_dbus_probe as p;
    use sha2::Digest;
    let peer = libos_common::process_identity::tgid_of(client.peer_pid).unwrap_or(client.peer_pid);
    // peer_pid originates in actual socket credentials; pid_hint is never used.
    let mut route = sha2::Sha256::new();
    for part in [interface, member, signature] {
        route.update(part.as_bytes());
        route.update([0]);
    }
    crate::runtime::tasks::mac_graphics_gtk::observe_dbus(p::Event {
        sequence: 0,
        kind,
        client_id: client.unique_id,
        peer_pid: peer,
        serial,
        reply_serial,
        method: if kind == 1 {
            p::method_code(interface, member)
        } else {
            0
        },
        signature: p::signature_code(signature),
        body_bytes: body.len() as u32,
        queued_before: queued_before as u64,
        pending_after: pending_after as u64,
        written: written as u64,
        body_digest: sha2::Sha256::digest(body).into(),
        route_digest: route.finalize().into(),
        wire_digest: sha2::Sha256::digest(wire).into(),
        header_flags,
    });
}

include!("dbus_transport.rs");

fn drive_dbus_client_io(
    client: &mut DbusClient,
    pending_messages: &mut Vec<DbusIncomingMessage>,
    budget: &mut dbus_budget::Budget,
) -> bool {
    if !flush_dbus_send_queue_with_budget(client, budget) {
        return false;
    }
    if !recv_dbus_data(client, budget) {
        return false;
    }
    if !process_dbus_auth(client) {
        return false;
    }
    if client.auth_state == DbusAuthState::Ready
        && !client.unix_fd_negotiated
        && !client.pending_fds.is_empty()
    {
        // Peer must not send SCM_RIGHTS unless NEGOTIATE_UNIX_FD succeeded.
        for fd_value in client.pending_fds.drain(..) {
            let _ = unix_socket::close(fd_value);
        }
        wayland_log!(
            "[WAYLAND][DBUS] dropped unexpected fds fd={} (unix-fd not negotiated)",
            client.fd
        );
    }
    if client.auth_state == DbusAuthState::Ready
        && !process_dbus_messages(client, pending_messages, budget)
    {
        return false;
    }
    true
}

include!("dbus_auth.rs");
include!("dbus_hello_observer.rs");

fn process_dbus_auth(client: &mut DbusClient) -> bool {
    #[cfg(feature = "mac-graphics-interaction12")]
    let connection = client.unique_id;
    #[cfg(feature = "mac-graphics-interaction12")]
    return process_dbus_auth_with_receive(client, |peer_pid| {
        let token = crate::runtime::tasks::mac_graphics_gtk::observe_startup_auth_connection(
            peer_pid, connection,
        );
        #[cfg(feature = "mac-graphics-workload")]
        crate::runtime::tasks::mac_graphics_gtk::observe_auth_external_accepted(peer_pid);
        token
    });
    #[cfg(not(feature = "mac-graphics-interaction12"))]
    process_dbus_auth_with_observer(client, |peer_pid| {
        #[cfg(feature = "mac-graphics-workload")]
        crate::runtime::tasks::mac_graphics_gtk::observe_auth_external_accepted(peer_pid);
        #[cfg(not(feature = "mac-graphics-workload"))]
        let _ = peer_pid;
    })
}

fn dbus_auth_state_label(state: DbusAuthState) -> &'static str {
    match state {
        DbusAuthState::AwaitAuth => "await_auth",
        DbusAuthState::AwaitData => "await_data",
        DbusAuthState::AwaitBegin => "await_begin",
        DbusAuthState::Ready => "ready",
    }
}

fn dbus_introspect_extract_nodes(xml: &str, limit: usize) -> Vec<String> {
    let key = "node name=";
    let mut out: Vec<String> = Vec::new();
    if limit == 0 {
        return out;
    }
    let mut s = xml;
    while let Some(pos) = s.find(key) {
        let start = pos.saturating_add(key.len());
        let rest = &s[start..];
        if rest.is_empty() {
            break;
        }
        let q = rest.as_bytes()[0] as char;
        if q != '"' && q != '\'' {
            s = &rest[1..];
            continue;
        }
        let rest = &rest[1..];
        let Some(end) = rest.find(q) else {
            break;
        };
        let name = &rest[..end];
        if !name.is_empty() {
            out.push(String::from(name));
            if out.len() >= limit {
                break;
            }
        }
        s = &rest[end + 1..];
    }
    out
}

fn dbus_introspect_find_method_iface(xml: &str, method: &str) -> Option<String> {
    if method.is_empty() {
        return None;
    }
    let key_iface = "<interface name=";
    let key_end = "</interface>";
    let key_method_dq = alloc::format!("method name=\"{}\"", method);
    let key_method_sq = alloc::format!("method name='{}'", method);
    let mut s = xml;
    while let Some(pos) = s.find(key_iface) {
        let start = pos.saturating_add(key_iface.len());
        let rest = &s[start..];
        if rest.is_empty() {
            break;
        }
        let q = rest.as_bytes()[0] as char;
        if q != '"' && q != '\'' {
            s = &rest[1..];
            continue;
        }
        let rest = &rest[1..];
        let Some(endq) = rest.find(q) else {
            break;
        };
        let iface = &rest[..endq];
        let after_name = &rest[endq + 1..];
        let Some(end_iface) = after_name.find(key_end) else {
            break;
        };
        let block = &after_name[..end_iface];
        if block.contains(key_method_dq.as_str()) || block.contains(key_method_sq.as_str()) {
            return Some(String::from(iface));
        }
        s = &after_name[end_iface + key_end.len()..];
    }
    None
}

fn dbus_introspect_iface_has_method(block: &str, method: &str) -> bool {
    if method.is_empty() {
        return false;
    }
    let mut s = block;
    while let Some(pos) = s.find("<method") {
        let rest = &s[pos.saturating_add(7)..];
        let Some(tag_end) = rest.find('>') else {
            break;
        };
        let tag = &rest[..tag_end];
        if let Some(name) = xml_attr_value(tag, "name") {
            if name == method {
                return true;
            }
        }
        s = &rest[tag_end.saturating_add(1)..];
    }
    false
}

fn dbus_introspect_iface_has_method_name(xml: &str, iface: &str, method: &str) -> bool {
    if iface.is_empty() || method.is_empty() {
        return false;
    }
    let key_iface = "<interface";
    let key_end = "</interface>";
    let mut s = xml;
    while let Some(pos) = s.find(key_iface) {
        let rest = &s[pos.saturating_add(key_iface.len())..];
        let Some(tag_end) = rest.find('>') else {
            break;
        };
        let tag = &rest[..tag_end];
        let Some(iface_name) = xml_attr_value(tag, "name") else {
            s = &rest[tag_end.saturating_add(1)..];
            continue;
        };
        let after_tag = &rest[tag_end.saturating_add(1)..];
        let Some(end_iface) = after_tag.find(key_end) else {
            break;
        };
        let block = &after_tag[..end_iface];
        if iface_name == iface && dbus_introspect_iface_has_method(block, method) {
            return true;
        }
        s = &after_tag[end_iface.saturating_add(key_end.len())..];
    }
    false
}

fn xml_attr_value<'a>(tag: &'a str, attr: &str) -> Option<&'a str> {
    if attr.is_empty() {
        return None;
    }
    let bytes = tag.as_bytes();
    let attr_bytes = attr.as_bytes();
    if bytes.len() < attr_bytes.len().saturating_add(3) {
        return None;
    }
    let mut i = 0usize;
    while i.saturating_add(attr_bytes.len()) < bytes.len() {
        if &bytes[i..i + attr_bytes.len()] != attr_bytes {
            i = i.saturating_add(1);
            continue;
        }
        if i != 0 {
            let prev = bytes[i - 1];
            if !prev.is_ascii_whitespace() && prev != b'<' {
                i = i.saturating_add(1);
                continue;
            }
        }
        let mut j = i.saturating_add(attr_bytes.len());
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j = j.saturating_add(1);
        }
        if j >= bytes.len() || bytes[j] != b'=' {
            i = i.saturating_add(1);
            continue;
        }
        j = j.saturating_add(1);
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j = j.saturating_add(1);
        }
        if j >= bytes.len() {
            return None;
        }
        let quote = bytes[j];
        if quote != b'"' && quote != b'\'' {
            i = i.saturating_add(1);
            continue;
        }
        let start = j.saturating_add(1);
        let mut end = start;
        while end < bytes.len() && bytes[end] != quote {
            end = end.saturating_add(1);
        }
        if end >= bytes.len() {
            return None;
        }
        return tag.get(start..end);
    }
    None
}

fn dbus_introspect_extract_method_in_sig(method_block: &str) -> String {
    let mut sig = String::new();
    let mut s = method_block;
    while let Some(pos) = s.find("<arg") {
        let rest = &s[pos.saturating_add(4)..];
        let Some(tag_end) = rest.find('>') else {
            break;
        };
        let tag = &rest[..tag_end];
        if let Some(arg_type) = xml_attr_value(tag, "type") {
            let direction = xml_attr_value(tag, "direction");
            let is_out = matches!(direction, Some("out"));
            if !is_out {
                sig.push_str(arg_type);
            }
        }
        s = &rest[tag_end.saturating_add(1)..];
    }
    sig
}

fn dbus_introspect_iface_has_method_sig(block: &str, method: &str, expected_sig: &str) -> bool {
    if method.is_empty() {
        return false;
    }
    let mut s = block;
    while let Some(pos) = s.find("<method") {
        let rest = &s[pos.saturating_add(7)..];
        let Some(tag_end) = rest.find('>') else {
            break;
        };
        let tag = &rest[..tag_end];
        let Some(name) = xml_attr_value(tag, "name") else {
            s = &rest[tag_end.saturating_add(1)..];
            continue;
        };
        let after_tag = &rest[tag_end.saturating_add(1)..];
        if name != method {
            s = after_tag;
            continue;
        }

        let tag_full = &rest[..tag_end.saturating_add(1)];
        if tag_full.trim_end().ends_with("/>") {
            if expected_sig.is_empty() {
                return true;
            }
            s = after_tag;
            continue;
        }

        let Some(end_method) = after_tag.find("</method>") else {
            break;
        };
        let method_block = &after_tag[..end_method];
        if dbus_introspect_extract_method_in_sig(method_block).as_str() == expected_sig {
            return true;
        }
        s = &after_tag[end_method.saturating_add("</method>".len())..];
    }
    false
}

fn dbus_introspect_find_method_iface_sig(
    xml: &str,
    iface_filter: Option<&str>,
    method: &str,
    expected_sig: &str,
) -> Option<String> {
    if method.is_empty() || expected_sig.is_empty() {
        return None;
    }
    let key_iface = "<interface";
    let key_end = "</interface>";
    let mut s = xml;
    while let Some(pos) = s.find(key_iface) {
        let rest = &s[pos.saturating_add(key_iface.len())..];
        let Some(tag_end) = rest.find('>') else {
            break;
        };
        let tag = &rest[..tag_end];
        let Some(iface_name) = xml_attr_value(tag, "name") else {
            s = &rest[tag_end.saturating_add(1)..];
            continue;
        };
        let after_tag = &rest[tag_end.saturating_add(1)..];
        let Some(end_iface) = after_tag.find(key_end) else {
            break;
        };
        let block = &after_tag[..end_iface];
        let matches_iface = iface_filter.map(|want| want == iface_name).unwrap_or(true);
        if matches_iface && dbus_introspect_iface_has_method_sig(block, method, expected_sig) {
            return Some(String::from(iface_name));
        }
        s = &after_tag[end_iface.saturating_add(key_end.len())..];
    }
    None
}

fn dbus_introspect_method_noreply(xml: &str, iface: &str, method: &str) -> bool {
    if iface.is_empty() || method.is_empty() {
        return false;
    }
    let key_iface = "<interface";
    let key_end_iface = "</interface>";
    let mut s = xml;
    while let Some(pos) = s.find(key_iface) {
        let rest = &s[pos.saturating_add(key_iface.len())..];
        let Some(tag_end) = rest.find('>') else {
            break;
        };
        let tag = &rest[..tag_end];
        let Some(iface_name) = xml_attr_value(tag, "name") else {
            s = &rest[tag_end.saturating_add(1)..];
            continue;
        };
        let after_tag = &rest[tag_end.saturating_add(1)..];
        let Some(end_iface) = after_tag.find(key_end_iface) else {
            break;
        };
        let block = &after_tag[..end_iface];
        if iface_name == iface && dbus_introspect_method_block_noreply(block, method) {
            return true;
        }
        s = &after_tag[end_iface.saturating_add(key_end_iface.len())..];
    }
    false
}

fn dbus_introspect_method_block_noreply(block: &str, method: &str) -> bool {
    let mut s = block;
    while let Some(pos) = s.find("<method") {
        let rest = &s[pos.saturating_add(7)..];
        let Some(tag_end) = rest.find('>') else {
            break;
        };
        let tag = &rest[..tag_end];
        let Some(name) = xml_attr_value(tag, "name") else {
            s = &rest[tag_end.saturating_add(1)..];
            continue;
        };
        let after_tag = &rest[tag_end.saturating_add(1)..];
        if name != method {
            s = after_tag;
            continue;
        }
        let tag_full = &rest[..tag_end.saturating_add(1)];
        if tag_full.trim_end().ends_with("/>") {
            return false;
        }
        let Some(end_method) = after_tag.find("</method>") else {
            break;
        };
        let method_block = &after_tag[..end_method];
        let mut ms = method_block;
        while let Some(apos) = ms.find("<annotation") {
            let arest = &ms[apos.saturating_add(11)..];
            let Some(aend) = arest.find('>') else {
                break;
            };
            let atag = &arest[..aend];
            let aname = xml_attr_value(atag, "name");
            let aval = xml_attr_value(atag, "value");
            if matches!(aname, Some("org.freedesktop.DBus.Method.NoReply"))
                && (matches!(aval, Some("true")) || matches!(aval, Some("1")))
            {
                return true;
            }
            ms = &arest[aend.saturating_add(1)..];
        }
        return false;
    }
    false
}

fn dbus_log_compact_snippet(input: &str, max_len: usize) -> String {
    if max_len == 0 || input.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    let mut prev_space = false;
    for ch in input.chars() {
        let norm = if ch == '\n' || ch == '\r' || ch == '\t' || ch.is_control() {
            ' '
        } else {
            ch
        };
        if norm == ' ' {
            if prev_space {
                continue;
            }
            prev_space = true;
        } else {
            prev_space = false;
        }
        out.push(norm);
        if out.len() >= max_len {
            break;
        }
    }
    out
}

fn dbus_hex_snippet(data: &[u8], max_bytes: usize) -> String {
    if data.is_empty() || max_bytes == 0 {
        return String::new();
    }
    let take = min(data.len(), max_bytes);
    let mut out = String::new();
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for (idx, b) in data[..take].iter().enumerate() {
        if idx != 0 {
            out.push(' ');
        }
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn dbus_introspect_method_snippet(xml: &str, method: &str, max_len: usize) -> String {
    if method.is_empty() || xml.is_empty() || max_len == 0 {
        return String::new();
    }
    let mut s = xml;
    while let Some(pos) = s.find("<method") {
        let rest = &s[pos.saturating_add(7)..];
        let Some(tag_end) = rest.find('>') else {
            break;
        };
        let tag = &rest[..tag_end];
        let Some(name) = xml_attr_value(tag, "name") else {
            s = &rest[tag_end.saturating_add(1)..];
            continue;
        };
        let after_tag = &rest[tag_end.saturating_add(1)..];
        if name != method {
            s = after_tag;
            continue;
        }
        let method_block = if rest[..tag_end.saturating_add(1)].trim_end().ends_with("/>") {
            &s[pos..pos
                .saturating_add(7)
                .saturating_add(tag_end)
                .saturating_add(1)]
        } else if let Some(end_method) = after_tag.find("</method>") {
            &s[pos..pos
                .saturating_add(7)
                .saturating_add(tag_end)
                .saturating_add(1)
                .saturating_add(end_method)
                .saturating_add("</method>".len())]
        } else {
            &s[pos..]
        };
        return dbus_log_compact_snippet(method_block, max_len);
    }
    String::new()
}

fn dbus_message_body_string(body: &[u8]) -> Option<String> {
    let (value, _) = dbus_read_string_value(body, 0)?;
    Some(value)
}

fn dbus_signal_arg0_string(signature: &str, body: &[u8]) -> Option<String> {
    if signature.as_bytes().first().copied() != Some(b's') {
        return None;
    }
    dbus_message_body_string(body)
}

fn dbus_message_body_string_u32(body: &[u8]) -> Option<(String, u32)> {
    let (value, next) = dbus_read_string_value(body, 0)?;
    let off = align_up_usize(next, 4);
    let flags = read_u32_at(body, off)?;
    Some((value, flags))
}

fn dbus_message_body_string_array(body: &[u8]) -> Option<Vec<String>> {
    let mut off = align_up_usize(0, 4);
    let payload_len = read_u32_at(body, off)? as usize;
    off = off.saturating_add(4);
    let mut cur = align_up_usize(off, 4);
    let end = cur.saturating_add(payload_len);
    if end > body.len() {
        return None;
    }
    let mut out = Vec::new();
    while cur < end {
        cur = align_up_usize(cur, 4);
        let (value, next) = dbus_read_string_value(body, cur)?;
        out.push(value);
        cur = next;
    }
    if cur != end {
        return None;
    }
    Some(out)
}

fn dbus_select_action_candidates(actions: &[String], limit: usize) -> Vec<String> {
    if limit == 0 {
        return Vec::new();
    }
    const NEEDLES: [&str; 12] = [
        "new-window",
        "app.new-window",
        "activate",
        "app.activate",
        "new",
        "window",
        "open",
        "show",
        "demo",
        "start",
        "launch",
        "quit",
    ];
    let mut out = Vec::new();
    for needle in NEEDLES.iter() {
        if out.len() >= limit {
            break;
        }
        for name in actions.iter() {
            if out.len() >= limit {
                break;
            }
            let lname = name.as_str().to_ascii_lowercase();
            if (lname == *needle || lname.contains(needle))
                && !out.iter().any(|v: &String| v.as_str() == name.as_str())
            {
                out.push(name.clone());
            }
        }
    }
    if out.len() < limit {
        for name in actions.iter() {
            if out.len() >= limit {
                break;
            }
            if !out.iter().any(|v: &String| v.as_str() == name.as_str()) {
                out.push(name.clone());
            }
        }
    }
    out
}

fn dbus_message_body_two_strings(body: &[u8]) -> Option<(String, String)> {
    let (first, next) = dbus_read_string_value(body, 0)?;
    let off = align_up_usize(next, 4);
    let (second, _) = dbus_read_string_value(body, off)?;
    Some((first, second))
}

fn dbus_unique_id_from_name(name: &str) -> Option<u32> {
    let raw = name.strip_prefix(":1.")?;
    raw.parse::<u32>().ok()
}

fn dbus_queue_method_return(
    client: &mut DbusClient,
    reply_serial: u32,
    destination: Option<&str>,
    signature: Option<&str>,
    body: &[u8],
) {
    dbus_queue_method_return_sender(
        client,
        reply_serial,
        destination,
        signature,
        body,
        DBUS_BUS_NAME,
    );
}

fn dbus_queue_method_return_sender(
    client: &mut DbusClient,
    reply_serial: u32,
    destination: Option<&str>,
    signature: Option<&str>,
    body: &[u8],
    sender: &str,
) {
    let serial = client.next_serial();
    let mut fields = Vec::new();
    dbus_push_header_field_u32(&mut fields, DBUS_FIELD_REPLY_SERIAL, reply_serial);
    dbus_push_header_field_string(&mut fields, DBUS_FIELD_SENDER, sender);
    if let Some(dest) = destination {
        if !dest.is_empty() {
            dbus_push_header_field_string(&mut fields, DBUS_FIELD_DESTINATION, dest);
        }
    }
    if let Some(sig) = signature {
        if !sig.is_empty() {
            dbus_push_header_field_signature(&mut fields, DBUS_FIELD_SIGNATURE, sig);
        }
    }
    let msg = dbus_build_message(DBUS_MSG_METHOD_RETURN, serial, fields.as_slice(), body);
    #[cfg(feature = "mac-graphics-workload")]
    mac_observe_dbus(
        client,
        2,
        serial,
        reply_serial,
        "",
        "",
        signature.unwrap_or(""),
        body,
        &msg,
        client.sendq.len(),
        client.sendq.len() + msg.len(),
        0,
        Some(msg[2]),
    );
    queue_dbus_method_return_bytes(client, reply_serial, serial, &msg);
}

fn dbus_queue_method_call_flags(client: &mut DbusClient, wire: DbusMethodCallWire<'_>) -> u32 {
    if wire.destination.is_empty() {
        return 0;
    }
    let serial = client.next_serial();
    let mut fields = Vec::new();
    dbus_push_header_field_object_path(&mut fields, DBUS_FIELD_PATH, wire.path);
    dbus_push_header_field_string(&mut fields, DBUS_FIELD_INTERFACE, wire.interface);
    dbus_push_header_field_string(&mut fields, DBUS_FIELD_MEMBER, wire.member);
    dbus_push_header_field_string(&mut fields, DBUS_FIELD_DESTINATION, wire.destination);
    let sender = wire.sender_override.unwrap_or(DBUS_BUS_NAME);
    dbus_push_header_field_string(&mut fields, DBUS_FIELD_SENDER, sender);
    if let Some(sig) = wire.signature {
        if !sig.is_empty() {
            dbus_push_header_field_signature(&mut fields, DBUS_FIELD_SIGNATURE, sig);
        }
    }
    let msg = dbus_build_message_with_flags(
        DBUS_MSG_METHOD_CALL,
        wire.flags,
        serial,
        fields.as_slice(),
        wire.body,
    );
    client.sendq.extend_from_slice(msg.as_slice());
    serial
}

fn dbus_queue_error_reply(
    client: &mut DbusClient,
    reply_serial: u32,
    destination: Option<&str>,
    error_name: &str,
    detail: &str,
) {
    dbus_queue_error_reply_sender(
        client,
        reply_serial,
        destination,
        error_name,
        detail,
        DBUS_BUS_NAME,
    );
}

fn dbus_queue_error_reply_sender(
    client: &mut DbusClient,
    reply_serial: u32,
    destination: Option<&str>,
    error_name: &str,
    detail: &str,
    sender: &str,
) {
    let serial = client.next_serial();
    let mut fields = Vec::new();
    dbus_push_header_field_u32(&mut fields, DBUS_FIELD_REPLY_SERIAL, reply_serial);
    dbus_push_header_field_string(&mut fields, DBUS_FIELD_ERROR_NAME, error_name);
    dbus_push_header_field_string(&mut fields, DBUS_FIELD_SENDER, sender);
    if let Some(dest) = destination {
        if !dest.is_empty() {
            dbus_push_header_field_string(&mut fields, DBUS_FIELD_DESTINATION, dest);
        }
    }
    dbus_push_header_field_signature(&mut fields, DBUS_FIELD_SIGNATURE, "s");
    let body = dbus_body_string(detail);
    let msg = dbus_build_message(DBUS_MSG_ERROR, serial, fields.as_slice(), body.as_slice());
    #[cfg(feature = "mac-graphics-workload")]
    mac_observe_dbus(
        client,
        3,
        serial,
        reply_serial,
        "",
        error_name,
        "s",
        &body,
        &msg,
        client.sendq.len(),
        client.sendq.len() + msg.len(),
        0,
        Some(msg[2]),
    );
    queue_dbus_error_reply_bytes(client, reply_serial, serial, &msg);
}

fn dbus_queue_signal(
    client: &mut DbusClient,
    destination: Option<&str>,
    path: &str,
    interface: &str,
    member: &str,
    signature: Option<&str>,
    body: &[u8],
) {
    let serial = client.next_serial();
    let mut fields = Vec::new();
    dbus_push_header_field_object_path(&mut fields, DBUS_FIELD_PATH, path);
    dbus_push_header_field_string(&mut fields, DBUS_FIELD_INTERFACE, interface);
    dbus_push_header_field_string(&mut fields, DBUS_FIELD_MEMBER, member);
    dbus_push_header_field_string(&mut fields, DBUS_FIELD_SENDER, DBUS_BUS_NAME);
    if let Some(dest) = destination {
        if !dest.is_empty() {
            dbus_push_header_field_string(&mut fields, DBUS_FIELD_DESTINATION, dest);
        }
    }
    if let Some(sig) = signature {
        if !sig.is_empty() {
            dbus_push_header_field_signature(&mut fields, DBUS_FIELD_SIGNATURE, sig);
        }
    }
    let msg = dbus_build_message(DBUS_MSG_SIGNAL, serial, fields.as_slice(), body);
    client.sendq.extend_from_slice(msg.as_slice());
}

fn dbus_queue_forwarded_message(
    client: &mut DbusClient,
    msg_type: u8,
    serial: u32,
    header: &DbusHeaderFields,
    body: &[u8],
) {
    let mut fields = Vec::new();
    match msg_type {
        DBUS_MSG_METHOD_CALL => {
            if !header.path.is_empty() {
                dbus_push_header_field_object_path(
                    &mut fields,
                    DBUS_FIELD_PATH,
                    header.path.as_str(),
                );
            }
            if !header.interface.is_empty() {
                dbus_push_header_field_string(
                    &mut fields,
                    DBUS_FIELD_INTERFACE,
                    header.interface.as_str(),
                );
            }
            if !header.member.is_empty() {
                dbus_push_header_field_string(
                    &mut fields,
                    DBUS_FIELD_MEMBER,
                    header.member.as_str(),
                );
            }
        }
        DBUS_MSG_METHOD_RETURN => {
            if header.reply_serial != 0 {
                dbus_push_header_field_u32(
                    &mut fields,
                    DBUS_FIELD_REPLY_SERIAL,
                    header.reply_serial,
                );
            }
        }
        DBUS_MSG_ERROR => {
            if !header.error_name.is_empty() {
                dbus_push_header_field_string(
                    &mut fields,
                    DBUS_FIELD_ERROR_NAME,
                    header.error_name.as_str(),
                );
            }
            if header.reply_serial != 0 {
                dbus_push_header_field_u32(
                    &mut fields,
                    DBUS_FIELD_REPLY_SERIAL,
                    header.reply_serial,
                );
            }
        }
        DBUS_MSG_SIGNAL => {
            if !header.path.is_empty() {
                dbus_push_header_field_object_path(
                    &mut fields,
                    DBUS_FIELD_PATH,
                    header.path.as_str(),
                );
            }
            if !header.interface.is_empty() {
                dbus_push_header_field_string(
                    &mut fields,
                    DBUS_FIELD_INTERFACE,
                    header.interface.as_str(),
                );
            }
            if !header.member.is_empty() {
                dbus_push_header_field_string(
                    &mut fields,
                    DBUS_FIELD_MEMBER,
                    header.member.as_str(),
                );
            }
        }
        _ => return,
    }
    if !header.destination.is_empty() {
        dbus_push_header_field_string(
            &mut fields,
            DBUS_FIELD_DESTINATION,
            header.destination.as_str(),
        );
    }
    if !header.sender.is_empty() {
        dbus_push_header_field_string(&mut fields, DBUS_FIELD_SENDER, header.sender.as_str());
    }
    if !header.signature.is_empty() {
        dbus_push_header_field_signature(
            &mut fields,
            DBUS_FIELD_SIGNATURE,
            header.signature.as_str(),
        );
    }
    let msg = dbus_build_message(msg_type, serial.max(1), fields.as_slice(), body);
    client.sendq.extend_from_slice(msg.as_slice());
}

fn dbus_build_message(msg_type: u8, serial: u32, fields: &[u8], body: &[u8]) -> Vec<u8> {
    dbus_build_message_with_flags(msg_type, 0, serial, fields, body)
}

fn dbus_build_message_with_flags(
    msg_type: u8,
    flags: u8,
    serial: u32,
    fields: &[u8],
    body: &[u8],
) -> Vec<u8> {
    let mut out = Vec::from([b'l', msg_type, flags, DBUS_PROTOCOL_VERSION]);
    push_u32(&mut out, body.len() as u32);
    push_u32(&mut out, serial);
    push_u32(&mut out, fields.len() as u32);
    out.extend_from_slice(fields);
    dbus_pad_to(&mut out, 8);
    out.extend_from_slice(body);
    out
}

fn dbus_object_path_from_bus_name(name: &str) -> String {
    // Desktop Entry derived object path: '.' -> '/', '-' -> '_'.
    let mut out = String::with_capacity(name.len().saturating_add(1));
    out.push('/');
    for ch in name.chars() {
        match ch {
            '.' => out.push('/'),
            '-' => out.push('_'),
            _ => out.push(ch),
        }
    }
    out
}

fn dbus_pad_to(out: &mut Vec<u8>, align: usize) {
    let padded = align_up_usize(out.len(), align);
    while out.len() < padded {
        out.push(0);
    }
}

fn dbus_push_string_value(out: &mut Vec<u8>, value: &str) {
    let bytes = value.as_bytes();
    push_u32(out, bytes.len() as u32);
    out.extend_from_slice(bytes);
    out.push(0);
}

fn dbus_push_signature_value(out: &mut Vec<u8>, value: &str) {
    let bytes = value.as_bytes();
    out.push(bytes.len().min(255) as u8);
    out.extend_from_slice(&bytes[..bytes.len().min(255)]);
    out.push(0);
}

fn dbus_push_header_field_u32(out: &mut Vec<u8>, code: u8, value: u32) {
    dbus_pad_to(out, 8);
    out.push(code);
    dbus_push_signature_value(out, "u");
    dbus_pad_to(out, 4);
    push_u32(out, value);
}

fn dbus_push_header_field_string(out: &mut Vec<u8>, code: u8, value: &str) {
    dbus_pad_to(out, 8);
    out.push(code);
    dbus_push_signature_value(out, "s");
    dbus_pad_to(out, 4);
    dbus_push_string_value(out, value);
}

fn dbus_push_header_field_object_path(out: &mut Vec<u8>, code: u8, value: &str) {
    dbus_pad_to(out, 8);
    out.push(code);
    dbus_push_signature_value(out, "o");
    dbus_pad_to(out, 4);
    dbus_push_string_value(out, value);
}

fn dbus_push_header_field_signature(out: &mut Vec<u8>, code: u8, value: &str) {
    dbus_pad_to(out, 8);
    out.push(code);
    dbus_push_signature_value(out, "g");
    dbus_push_signature_value(out, value);
}

fn dbus_body_string(value: &str) -> Vec<u8> {
    let mut out = Vec::new();
    dbus_pad_to(&mut out, 4);
    dbus_push_string_value(&mut out, value);
    out
}

fn dbus_body_u32(value: u32) -> Vec<u8> {
    let mut out = Vec::new();
    dbus_pad_to(&mut out, 4);
    push_u32(&mut out, value);
    out
}

fn dbus_body_bool(value: bool) -> Vec<u8> {
    dbus_body_u32(if value { 1 } else { 0 })
}

fn dbus_body_string_array(values: &[String]) -> Vec<u8> {
    let mut array = Vec::new();
    for value in values.iter() {
        dbus_pad_to(&mut array, 4);
        dbus_push_string_value(&mut array, value.as_str());
    }
    let mut out = Vec::new();
    dbus_pad_to(&mut out, 4);
    push_u32(&mut out, array.len() as u32);
    dbus_pad_to(&mut out, 4);
    out.extend_from_slice(array.as_slice());
    out
}

fn dbus_push_variant_u32(out: &mut Vec<u8>, value: u32) {
    dbus_push_signature_value(out, "u");
    dbus_pad_to(out, 4);
    push_u32(out, value);
}

fn dbus_push_variant_string(out: &mut Vec<u8>, value: &str) {
    dbus_push_signature_value(out, "s");
    dbus_pad_to(out, 4);
    dbus_push_string_value(out, value);
}

fn dbus_push_variant_byte_array(out: &mut Vec<u8>, value: &[u8]) {
    dbus_push_signature_value(out, "ay");
    dbus_pad_to(out, 4);
    push_u32(out, value.len() as u32);
    out.extend_from_slice(value);
}

fn dbus_push_variant_string_array(out: &mut Vec<u8>, values: &[String]) {
    dbus_push_signature_value(out, "as");
    dbus_pad_to(out, 4);
    let mut array = Vec::new();
    for value in values.iter() {
        dbus_pad_to(&mut array, 4);
        dbus_push_string_value(&mut array, value.as_str());
    }
    push_u32(out, array.len() as u32);
    dbus_pad_to(out, 4);
    out.extend_from_slice(array.as_slice());
}

fn dbus_body_variant_string_array(values: &[String]) -> Vec<u8> {
    let mut out = Vec::new();
    dbus_push_variant_string_array(&mut out, values);
    out
}

fn dbus_body_dict_sv_u32(entries: &[(&str, u32)]) -> Vec<u8> {
    let mut array = Vec::new();
    for (key, value) in entries.iter() {
        dbus_pad_to(&mut array, 8);
        let mut entry = Vec::new();
        dbus_pad_to(&mut entry, 4);
        dbus_push_string_value(&mut entry, key);
        dbus_push_variant_u32(&mut entry, *value);
        array.extend_from_slice(entry.as_slice());
    }
    let mut out = Vec::new();
    dbus_pad_to(&mut out, 4);
    push_u32(&mut out, array.len() as u32);
    dbus_pad_to(&mut out, 8);
    out.extend_from_slice(array.as_slice());
    out
}

fn dbus_push_dict_sv_string(out: &mut Vec<u8>, entries: &[(&str, &str)]) {
    let mut array = Vec::new();
    for (key, value) in entries.iter() {
        dbus_pad_to(&mut array, 8);
        let mut entry = Vec::new();
        dbus_pad_to(&mut entry, 4);
        dbus_push_string_value(&mut entry, key);
        dbus_push_variant_string(&mut entry, value);
        array.extend_from_slice(entry.as_slice());
    }
    dbus_pad_to(out, 4);
    push_u32(out, array.len() as u32);
    dbus_pad_to(out, 8);
    out.extend_from_slice(array.as_slice());
}

fn dbus_body_dict_sv_string(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut out = Vec::new();
    dbus_push_dict_sv_string(&mut out, entries);
    out
}

#[derive(Clone, Copy)]
enum DbusVariantValue<'a> {
    String(&'a str),
    ByteArray(&'a [u8]),
}

fn dbus_push_dict_sv_variant(out: &mut Vec<u8>, entries: &[(&str, DbusVariantValue<'_>)]) {
    let mut array = Vec::new();
    for (key, value) in entries.iter() {
        dbus_pad_to(&mut array, 8);
        let mut entry = Vec::new();
        dbus_pad_to(&mut entry, 4);
        dbus_push_string_value(&mut entry, key);
        match value {
            DbusVariantValue::String(value) => dbus_push_variant_string(&mut entry, value),
            DbusVariantValue::ByteArray(value) => dbus_push_variant_byte_array(&mut entry, value),
        }
        array.extend_from_slice(entry.as_slice());
    }
    dbus_pad_to(out, 4);
    push_u32(out, array.len() as u32);
    dbus_pad_to(out, 8);
    out.extend_from_slice(array.as_slice());
}

fn dbus_body_sava_sv(action_name: &str, platform_data_entries: &[(&str, &str)]) -> Vec<u8> {
    let mut out = Vec::new();
    // s
    dbus_pad_to(&mut out, 4);
    dbus_push_string_value(&mut out, action_name);
    // av (empty). Arrays align the payload to the element type after the byte-size field.
    // For ARRAY of VARIANT the element alignment is 1, so an empty av contributes only the
    // 4-byte length field; extra 8-byte padding here corrupts the following a{sv} argument.
    dbus_pad_to(&mut out, 4);
    push_u32(&mut out, 0);
    // a{sv}
    dbus_push_dict_sv_string(&mut out, platform_data_entries);
    out
}

fn dbus_body_gtk_command_line(
    command_line_path: &str,
    argv: &[String],
    cwd: &[u8],
    startup_id: &str,
) -> Vec<u8> {
    let mut out = Vec::new();
    // o
    dbus_pad_to(&mut out, 4);
    dbus_push_string_value(&mut out, command_line_path);

    // aay: argv as GLib bytestrings. Each ay value includes the terminating NUL.
    let mut argv_array = Vec::new();
    for arg in argv.iter() {
        dbus_pad_to(&mut argv_array, 4);
        let bytes = arg.as_bytes();
        push_u32(&mut argv_array, bytes.len().saturating_add(1) as u32);
        argv_array.extend_from_slice(bytes);
        argv_array.push(0);
    }
    dbus_pad_to(&mut out, 4);
    push_u32(&mut out, argv_array.len() as u32);
    dbus_pad_to(&mut out, 4);
    out.extend_from_slice(argv_array.as_slice());

    // a{sv}: cwd is an ay bytestring; desktop-startup-id is a string.
    dbus_push_dict_sv_variant(
        &mut out,
        &[
            ("cwd", DbusVariantValue::ByteArray(cwd)),
            ("desktop-startup-id", DbusVariantValue::String(startup_id)),
        ],
    );
    out
}

fn dbus_body_dict_sv_string_array(entries: &[(&str, &[String])]) -> Vec<u8> {
    let mut array = Vec::new();
    for (key, values) in entries.iter() {
        dbus_pad_to(&mut array, 8);
        let mut entry = Vec::new();
        dbus_pad_to(&mut entry, 4);
        dbus_push_string_value(&mut entry, key);
        dbus_push_variant_string_array(&mut entry, values);
        array.extend_from_slice(entry.as_slice());
    }
    let mut out = Vec::new();
    dbus_pad_to(&mut out, 4);
    push_u32(&mut out, array.len() as u32);
    dbus_pad_to(&mut out, 8);
    out.extend_from_slice(array.as_slice());
    out
}

fn dbus_body_byte_array(values: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    dbus_pad_to(&mut out, 4);
    push_u32(&mut out, values.len() as u32);
    out.extend_from_slice(values);
    out
}

fn dbus_body_name_owner_changed(name: &str, old_owner: &str, new_owner: &str) -> Vec<u8> {
    let mut out = Vec::new();
    dbus_pad_to(&mut out, 4);
    dbus_push_string_value(&mut out, name);
    dbus_pad_to(&mut out, 4);
    dbus_push_string_value(&mut out, old_owner);
    dbus_pad_to(&mut out, 4);
    dbus_push_string_value(&mut out, new_owner);
    out
}
