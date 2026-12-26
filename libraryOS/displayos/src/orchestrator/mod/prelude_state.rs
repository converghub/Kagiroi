#[derive(Clone, Copy, Debug, Default)]
struct LinuxCompatBindingConfig {
    bind_enabled: Option<bool>,
    target_pid: Option<u32>,
}

impl LinuxCompatBindingConfig {
    fn with_defaults(self, defaults: Self) -> Self {
        Self {
            bind_enabled: self.bind_enabled.or(defaults.bind_enabled),
            target_pid: self.target_pid.or(defaults.target_pid),
        }
    }

    fn target(self) -> Option<u32> {
        self.target_pid.filter(|_| self.bind_enabled == Some(true))
    }
}

fn parse_env_bool(raw: &str) -> Option<bool> {
    let value = raw.trim();
    if value.eq_ignore_ascii_case("1")
        || value.eq_ignore_ascii_case("true")
        || value.eq_ignore_ascii_case("on")
        || value.eq_ignore_ascii_case("yes")
    {
        return Some(true);
    }
    if value.eq_ignore_ascii_case("0")
        || value.eq_ignore_ascii_case("false")
        || value.eq_ignore_ascii_case("off")
        || value.eq_ignore_ascii_case("no")
    {
        return Some(false);
    }
    None
}

fn parse_env_u64(raw: &str) -> Option<u64> {
    let value = raw.trim();
    if let Some(hex) = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        return u64::from_str_radix(hex, 16).ok();
    }
    value.parse::<u64>().ok()
}

fn parse_linux_compat_binding_config(input: &str) -> LinuxCompatBindingConfig {
    let mut cfg = LinuxCompatBindingConfig::default();
    for line in input.lines() {
        let Some(rest) = line.trim().strip_prefix("#@linux_forward.") else {
            continue;
        };
        let Some((key, value)) = rest.split_once('=') else {
            continue;
        };
        let value = value.trim().trim_matches('"');
        match key.trim() {
            "bind" => cfg.bind_enabled = parse_env_bool(value),
            "pid" => {
                cfg.target_pid = parse_env_u64(value)
                    .and_then(|pid| u32::try_from(pid).ok())
                    .filter(|pid| *pid != 0);
            }
            _ => {}
        }
    }
    cfg
}

mod runtime_impl {

    use core::num::NonZeroU64;
    use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};

    use super::{
        LinuxCompatBindingConfig, parse_env_bool, parse_env_u64, parse_linux_compat_binding_config,
        runtime_report::{OrchestratorView, RuntimeUnlockAnswer},
    };
    use crate::util::sync::Mutex;
    use crate::{
        drivers::framebuffer,
        shell_storage_log,
        storage_bootstrap::{StorageBootstrapPhase, storage_phase_tag},
        storage_bootstrap_phase_label,
    };
    use alloc::vec::Vec;
    #[cfg(not(test))]
    use ioos::sched;
    use orchestratoros::client::{
        ClientNode, OrchestratorEvent as OrchEvent, StoragePhase as OrchStoragePhase,
    };
    pub(crate) use orchestratoros::client::{
        FailureStage, ORCH_CAP_STORAGE_NAMESPACE, ORCH_CAP_STORAGE_QUEUE, ORCH_NODE_DIAGNOSTICS,
        ORCH_NODE_DISPLAY, ORCH_NODE_DISPLAY_CORE, ORCH_NODE_DISPLAY_INTERACTIVE,
        ORCH_NODE_NETWORK, ORCH_NODE_STORAGE, ORCH_NODE_WAYLAND_SESSION, OrchestratorState,
    };

    pub(crate) struct OrchestratorStateTracker {
        state: AtomicU8,
        storage_phase: AtomicU8,
    }

    impl OrchestratorStateTracker {
        pub const fn new() -> Self {
            Self {
                state: AtomicU8::new(OrchestratorState::ColdBoot as u8),
                storage_phase: AtomicU8::new(storage_phase_tag(StorageBootstrapPhase::Idle)),
            }
        }

        pub(crate) fn state(&self) -> OrchestratorState {
            tracker_state_from_u8(self.state.load(Ordering::Acquire))
        }

        pub(crate) fn storage_phase(&self) -> StorageBootstrapPhase {
            StorageBootstrapPhase::from_u8(self.storage_phase.load(Ordering::Acquire))
        }

        fn promote(&self, candidate: OrchestratorState) -> OrchestratorState {
            let mut current = self.state.load(Ordering::Acquire);
            loop {
                let current_state = tracker_state_from_u8(current);
                if current_state as u8 >= candidate as u8 {
                    return current_state;
                }
                match self.state.compare_exchange(
                    current,
                    candidate as u8,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => return candidate,
                    Err(prev) => current = prev,
                }
            }
        }

        pub(crate) fn promote_state(&self, candidate: OrchestratorState) -> OrchestratorState {
            self.promote(candidate)
        }

        pub(crate) fn update_from_storage_phase(
            &self,
            phase: StorageBootstrapPhase,
        ) -> OrchestratorState {
            self.storage_phase
                .store(storage_phase_tag(phase), Ordering::Release);
            let candidate = match phase {
                StorageBootstrapPhase::Mount => Some(OrchestratorState::Mount),
                StorageBootstrapPhase::WaitNamespace
                | StorageBootstrapPhase::Grant
                | StorageBootstrapPhase::Identify { .. }
                | StorageBootstrapPhase::IdentifyWait { .. }
                | StorageBootstrapPhase::IdentifyBackoff { .. } => {
                    Some(OrchestratorState::Identify)
                }
                StorageBootstrapPhase::Idle => None,
            };
            if let Some(candidate_state) = candidate {
                self.promote(candidate_state)
            } else {
                self.state()
            }
        }

        fn set_from_orch(&self, state: OrchestratorState, phase: StorageBootstrapPhase) {
            self.state.store(state as u8, Ordering::Release);
            self.storage_phase
                .store(storage_phase_tag(phase), Ordering::Release);
        }
    }

    fn tracker_state_from_u8(value: u8) -> OrchestratorState {
        match value {
            1 => OrchestratorState::Identify,
            2 => OrchestratorState::Mount,
            3 => OrchestratorState::Runtime,
            4 => OrchestratorState::Degraded,
            5 => OrchestratorState::Recovery,
            _ => OrchestratorState::ColdBoot,
        }
    }

    static ORCHESTRATOR_STATE: OrchestratorStateTracker = OrchestratorStateTracker::new();
    /// OrchestratorOS's answer to the runtime report (`RuntimeUnlockAnswer` as u8).
    static ORCH_RUNTIME_UNLOCK_ANSWER: AtomicU8 = AtomicU8::new(RuntimeUnlockAnswer::Pending as u8);
    /// OrchestratorOS has accepted one of this process's control requests.
    static ORCH_ANSWERED: AtomicBool = AtomicBool::new(false);
    /// When OrchestratorOS last accepted a control request; zero before.
    static ORCH_ANSWERED_MS: AtomicU64 = AtomicU64::new(0);
    /// When the runtime report was handed to the control lane (0: not yet).
    static ORCH_RUNTIME_REPORT_MS: AtomicU64 = AtomicU64::new(0);
    const ORCH_TOPO_PATH: &str = "/orch/topology.toml";
    static ORCH_TOPO_HASH: AtomicU64 = AtomicU64::new(0);
    static ORCH_AUTO_FAIL_DEADLINE_MS: core::sync::atomic::AtomicU64 =
        core::sync::atomic::AtomicU64::new(0);
    static ORCH_AUTO_FAIL_TRIGGERED: core::sync::atomic::AtomicBool =
        core::sync::atomic::AtomicBool::new(false);
    static ORCH_AUTO_RECOVERY_START_DEADLINE_MS: core::sync::atomic::AtomicU64 =
        core::sync::atomic::AtomicU64::new(0);
    static ORCH_AUTO_RECOVERY_COMPLETE_DEADLINE_MS: core::sync::atomic::AtomicU64 =
        core::sync::atomic::AtomicU64::new(0);
    static ORCH_AUTO_RECOVERY_STARTED: core::sync::atomic::AtomicBool =
        core::sync::atomic::AtomicBool::new(false);
    static ORCH_AUTO_RECOVERY_COMPLETED: core::sync::atomic::AtomicBool =
        core::sync::atomic::AtomicBool::new(false);
    static ORCH_RUNTIME_SEEN: core::sync::atomic::AtomicBool =
        core::sync::atomic::AtomicBool::new(false);
    static ORCH_MONO_LAST_MS: AtomicU64 = AtomicU64::new(0);
    static ORCH_SOFT_TICK_MS: AtomicU64 = AtomicU64::new(0);
    const ORCH_SOFT_TICK_STEP_MS: u64 = 16;
    static DISPLAY_LAST_RENDER_MS: AtomicU64 = AtomicU64::new(0);
    static DISPLAY_LAST_REPORTED_MS: AtomicU64 = AtomicU64::new(0);
    const DISPLAY_HEARTBEAT_STALL_MS: u64 = 2_500;
    const WAYLAND_STALL_THRESHOLD_MS: u64 = 3_000;
    const WAYLAND_STALL_RETRIGGER_MS: u64 = 2_000;
    const WAYLAND_SPAWN_STALL_THRESHOLD_MS: u64 = 2_500;
    const WAYLAND_SPAWN_STALL_FAIL_CLOSED_THRESHOLD_MS: u64 = 8_000;
    const WAYLAND_SPAWN_STALL_RETRIGGER_MS: u64 = 2_000;
    const LINUX_COMPAT_BIND_TICK_MS: u64 = 250;
    static NETWORK_HEARTBEAT_INIT_PENDING: AtomicBool = AtomicBool::new(false);
    static NETWORK_HEARTBEAT_INIT_NEXT_MS: AtomicU64 = AtomicU64::new(0);
    static NETWORK_HEARTBEAT_POLL_NEXT_MS: AtomicU64 = AtomicU64::new(0);
    static NETWORK_HEARTBEAT_FAIL_CLOSED_ERR: AtomicU32 = AtomicU32::new(0);
    static NETWORK_HEARTBEAT_FAIL_REPORTED: AtomicBool = AtomicBool::new(false);
    static NETWORK_HEARTBEAT_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
    const NETWORK_HEARTBEAT_INIT_RETRY_MS: u64 = 200;
    const NETWORK_HEARTBEAT_POLL_INTERVAL_MS: u64 = 250;

    #[derive(Clone, Copy, Debug, Default)]
    struct WaylandStallTracker {
        stall_since_ms: u64,
        last_trigger_ms: u64,
        spawn_stall_since_ms: u64,
        spawn_last_trigger_ms: u64,
        last_clients: u32,
        last_surfaces: u32,
        last_toplevels: u32,
        last_commits: u64,
        last_window_ready_clients: u32,
        last_dbus_method_calls: u32,
        last_spawn_attempt_count: u64,
        last_spawn_last_pid: u32,
    }

    static WAYLAND_STALL_TRACKER: Mutex<WaylandStallTracker> = Mutex::new(WaylandStallTracker {
        stall_since_ms: 0,
        last_trigger_ms: 0,
        spawn_stall_since_ms: 0,
        spawn_last_trigger_ms: 0,
        last_clients: 0,
        last_surfaces: 0,
        last_toplevels: 0,
        last_commits: 0,
        last_window_ready_clients: 0,
        last_dbus_method_calls: 0,
        last_spawn_attempt_count: 0,
        last_spawn_last_pid: 0,
    });

    struct LinuxCompatBindingController {
        topology_hash_loaded: Option<u64>,
        config: LinuxCompatBindingConfig,
        last_tick_ms: Option<u64>,
    }

    static LINUX_COMPAT_BINDING: Mutex<LinuxCompatBindingController> =
        Mutex::new(LinuxCompatBindingController {
            topology_hash_loaded: None,
            config: LinuxCompatBindingConfig {
                bind_enabled: None,
                target_pid: None,
            },
            last_tick_ms: None,
        });

    // TVD/flow telemetry (DisplayOS node gates only)
    static GATE_INPUT_LAST_EPOCH: AtomicU64 = AtomicU64::new(0);
    static GATE_INPUT_LAST_ENTRIES: AtomicU32 = AtomicU32::new(0);
    static GATE_INPUT_LAST_REMAIN: AtomicU32 = AtomicU32::new(0);
    static GATE_INPUT_LAST_REASON: AtomicU32 = AtomicU32::new(0);
    static GATE_INPUT_TOTAL_DRAINED: AtomicU64 = AtomicU64::new(0);

    static GATE_AUTOSCRIPT_LAST_EPOCH: AtomicU64 = AtomicU64::new(0);
    static GATE_AUTOSCRIPT_LAST_ENTRIES: AtomicU32 = AtomicU32::new(0);
    static GATE_AUTOSCRIPT_LAST_REMAIN: AtomicU32 = AtomicU32::new(0);
    static GATE_AUTOSCRIPT_LAST_REASON: AtomicU32 = AtomicU32::new(0);
    static GATE_AUTOSCRIPT_TOTAL_DRAINED: AtomicU64 = AtomicU64::new(0);

    pub(crate) fn gate_flow_telemetry_snapshot() -> libos_common::flow_telemetry::GateFlowTelemetryV1
    {
        use libos_common::flow_telemetry::{
            GATE_FLOW_TELEMETRY_VERSION_V1, GateDrainReasonV1, GateFlowTelemetryV1,
            GateQueueDrainTelemetryV1,
        };

        let reason_from_u32 = |raw: u32| match raw {
            1 => GateDrainReasonV1::StateRelease,
            2 => GateDrainReasonV1::Tick,
            _ => GateDrainReasonV1::Unknown,
        };

        GateFlowTelemetryV1 {
            version: GATE_FLOW_TELEMETRY_VERSION_V1,
            input: GateQueueDrainTelemetryV1 {
                last_epoch: GATE_INPUT_LAST_EPOCH.load(Ordering::Relaxed),
                last_entries: GATE_INPUT_LAST_ENTRIES.load(Ordering::Relaxed),
                last_remain: GATE_INPUT_LAST_REMAIN.load(Ordering::Relaxed),
                last_reason: reason_from_u32(GATE_INPUT_LAST_REASON.load(Ordering::Relaxed)),
                total_drained: GATE_INPUT_TOTAL_DRAINED.load(Ordering::Relaxed),
            },
            autoscript: GateQueueDrainTelemetryV1 {
                last_epoch: GATE_AUTOSCRIPT_LAST_EPOCH.load(Ordering::Relaxed),
                last_entries: GATE_AUTOSCRIPT_LAST_ENTRIES.load(Ordering::Relaxed),
                last_remain: GATE_AUTOSCRIPT_LAST_REMAIN.load(Ordering::Relaxed),
                last_reason: reason_from_u32(GATE_AUTOSCRIPT_LAST_REASON.load(Ordering::Relaxed)),
                total_drained: GATE_AUTOSCRIPT_TOTAL_DRAINED.load(Ordering::Relaxed),
            },
        }
    }

    pub(crate) fn frame_clock_ms() -> Option<u64> {
        const SCHED_HZ: u64 = if cfg!(target_arch = "aarch64") {
            1000
        } else {
            100
        };
        super::native_clock::scheduler_ms(
            sched::telemetry_snapshot().map(|tel| tel.scheduler_ticks),
            SCHED_HZ,
        )
    }

    pub(crate) fn monotonic_ms() -> u64 {
        #[cfg(test)]
        {
            let last = ORCH_MONO_LAST_MS.load(Ordering::Relaxed);
            let soft = ORCH_SOFT_TICK_MS.load(Ordering::Relaxed);
            let soft_next = if soft > last {
                soft
            } else {
                ORCH_SOFT_TICK_MS
                    .fetch_add(ORCH_SOFT_TICK_STEP_MS, Ordering::AcqRel)
                    .saturating_add(ORCH_SOFT_TICK_STEP_MS)
            };
            let next = if soft_next > last { soft_next } else { last };
            ORCH_MONO_LAST_MS.store(next, Ordering::Relaxed);
            next
        }

        #[cfg(not(test))]
        {
            let scheduler = || {
                sched::telemetry_snapshot().map(|tel| {
                    const SCHED_HZ: u64 = if cfg!(target_arch = "aarch64") {
                        1000
                    } else {
                        100
                    };
                    tel.scheduler_ticks
                        .saturating_mul(1000)
                        .saturating_div(SCHED_HZ)
                })
            };
            let fallback = || {
                let tsc_hz = framebuffer::hud_tsc_hz();
                let last = ORCH_MONO_LAST_MS.load(Ordering::Relaxed);
                if crate::runtime::tasks::hud_tsc_reliable() && tsc_hz > 0 {
                    let tsc = crate::ui::runtime::rdtsc();
                    let cycles_per_ms = (tsc_hz / 1_000).max(1);
                    let ms = tsc / cycles_per_ms;
                    let next = if ms > last { ms } else { last };
                    if next > last {
                        return next;
                    }
                }
                let soft = ORCH_SOFT_TICK_MS.load(Ordering::Relaxed);
                let soft_next = if soft > last {
                    soft
                } else {
                    ORCH_SOFT_TICK_MS
                        .fetch_add(ORCH_SOFT_TICK_STEP_MS, Ordering::AcqRel)
                        .saturating_add(ORCH_SOFT_TICK_STEP_MS)
                };
                let next = if soft_next > last { soft_next } else { last };
                next
            };
            #[cfg(all(target_arch = "aarch64", target_os = "none"))]
            {
                static LAST_INTERVAL: AtomicU64 = AtomicU64::new(0);
                super::native_clock::sample_monotonic_ms(
                    &ORCH_MONO_LAST_MS,
                    &LAST_INTERVAL,
                    super::native_clock::virtual_sample_interval(),
                    scheduler,
                    fallback,
                )
            }
            #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
            super::native_clock::observe(&ORCH_MONO_LAST_MS, scheduler(), fallback)
        }
    }

    pub(crate) fn soft_tick_once() {
        // Orchestrator 無効時でも monotonic_ms のタイムアウト進行は必要。
        // soft tick を止めると shell の同期ループが無限待ちになるため常に前進させる。
        let step = ORCH_SOFT_TICK_STEP_MS;
        let mut prev = ORCH_SOFT_TICK_MS.load(Ordering::Relaxed);
        loop {
            let base = prev.max(ORCH_MONO_LAST_MS.load(Ordering::Relaxed));
            let next = base.saturating_add(step);
            match ORCH_SOFT_TICK_MS.compare_exchange(
                prev,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(current) => prev = current,
            }
        }
    }

    #[derive(Clone, Copy, Debug)]
    pub(crate) struct OrchEpochSnapshot {
        pub trace_epoch: u64,
        pub gate_epoch: u64,
        pub cap_epoch: u64,
    }

    pub(crate) fn orch_epoch_snapshot() -> OrchEpochSnapshot {
        OrchEpochSnapshot {
            trace_epoch: 0,
            gate_epoch: 0,
            cap_epoch: 0,
        }
    }

    #[derive(Clone, Debug)]
    pub(crate) struct OrchLeaseSnapshot {
        pub provider: alloc::string::String,
        pub consumer: alloc::string::String,
        pub cap: alloc::string::String,
        pub active: bool,
        pub grant_epoch: u64,
        pub revoke_epoch: Option<u64>,
    }

    pub(crate) fn orch_leases_snapshot(limit: usize) -> Vec<OrchLeaseSnapshot> {
        let _ = limit;
        Vec::new()
    }

    /// The orchestrator events this DisplayOS has handed to OrchestratorOS's
    /// control lane, folded into the compatibility state. It is what this
    /// process reported, not OrchestratorOS's own state.
    pub(crate) fn orchestrator_state() -> OrchestratorState {
        ORCHESTRATOR_STATE.state()
    }

    /// Record OrchestratorOS's answer to the runtime report.
    pub(crate) fn note_runtime_unlock_answer(answer: RuntimeUnlockAnswer) {
        ORCH_RUNTIME_UNLOCK_ANSWER.store(answer as u8, Ordering::Release);
    }

    /// Record that OrchestratorOS accepted one of this process's control
    /// requests: it is up and serving its control lane.
    pub(crate) fn note_orchestrator_answered() {
        ORCH_ANSWERED_MS.store(monotonic_ms().max(1), Ordering::Release);
        ORCH_ANSWERED.store(true, Ordering::Release);
    }

    /// How old OrchestratorOS's last answer is; `None` before the first.
    pub(crate) fn orchestrator_answer_age_ms() -> Option<u64> {
        let answered_ms = ORCH_ANSWERED_MS.load(Ordering::Acquire);
        (answered_ms != 0).then(|| monotonic_ms().saturating_sub(answered_ms))
    }

    #[derive(Clone, Copy, Debug)]
    pub(crate) struct OrchestratorHudSnapshot {
        pub(crate) state: OrchestratorState,
        pub(crate) storage_phase: StorageBootstrapPhase,
        pub(crate) failure_stage: Option<FailureStage>,
        pub(crate) view: OrchestratorView,
    }

    impl OrchestratorHudSnapshot {
        pub(crate) const fn label(&self) -> &'static str {
            self.view.label()
        }
    }

    pub(crate) fn orchestrator_hud_snapshot() -> OrchestratorHudSnapshot {
        use crate::storage_bootstrap::{StorageBootstrapStatus, storage_bootstrap_status};
        let state = ORCHESTRATOR_STATE.state();
        let runtime_answer =
            RuntimeUnlockAnswer::from_u8(ORCH_RUNTIME_UNLOCK_ANSWER.load(Ordering::Acquire));
        let reported_ms = ORCH_RUNTIME_REPORT_MS.load(Ordering::Acquire);
        OrchestratorHudSnapshot {
            state,
            storage_phase: ORCHESTRATOR_STATE.storage_phase(),
            failure_stage: orchestrator_failure_stage(),
            view: OrchestratorView {
                state,
                runtime_answer,
                answered: ORCH_ANSWERED.load(Ordering::Acquire),
                pulse: crate::orchestrator::spawn::unanswered(monotonic_ms())
                    .pulse(ORCH_ANSWERED_MS.load(Ordering::Acquire), monotonic_ms()),
                answer_overdue: runtime_answer == RuntimeUnlockAnswer::Pending
                    && reported_ms != 0
                    && monotonic_ms().saturating_sub(reported_ms)
                        >= crate::orchestrator::spawn::SPAWN_TIMEOUT_MS_DEFAULT,
                storage_settled: matches!(
                    storage_bootstrap_status(),
                    StorageBootstrapStatus::Ready
                        | StorageBootstrapStatus::NoDevice
                        | StorageBootstrapStatus::Degraded(_)
                ),
            },
        }
    }

    pub(crate) fn orchestrator_failure_stage() -> Option<FailureStage> {
        None
    }

    pub(crate) fn record_storage_phase_transition(
        reason: &'static str,
        phase: StorageBootstrapPhase,
    ) -> OrchestratorState {
        apply_and_log_event(
            reason,
            OrchEvent::StoragePhase(to_orch_storage_phase(phase)),
        )
    }

    /// Report once that this boot reached runtime. The state reaches
    /// `Runtime` only when such a report was handed to the control lane, so a
    /// later call (a second storage completion, an unmount) reports nothing.
    pub(crate) fn record_runtime_unlock(reason: &'static str) -> OrchestratorState {
        static BOOTCHK_RUNTIME_LOGGED: AtomicBool = AtomicBool::new(false);
        let current = ORCHESTRATOR_STATE.state();
        if current == OrchestratorState::Runtime {
            return current;
        }
        let state = apply_and_log_event(reason, OrchEvent::RuntimeUnlocked);
        if state == OrchestratorState::Runtime {
            ORCH_RUNTIME_REPORT_MS.store(monotonic_ms().max(1), Ordering::Release);
        }
        if BOOTCHK_RUNTIME_LOGGED
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            libos_common::telemetry_ring::diag_flags_mark(
                libos_common::telemetry_ring::DIAG_FLAG_BOOTCHK_RUNTIME_PREUNLOCK,
            );
            crate::serial_println!(
                "{}",
                abi::bootchk::BootchkOk {
                    phase: "runtime-preunlock",
                    mask: abi::bootchk::BOOTCHK_MASK_RUNTIME
                }
            );
        }
        state
    }

    pub(crate) fn record_storage_ready(reason: &'static str) -> OrchestratorState {
        apply_and_log_event(reason, OrchEvent::StorageReady)
    }

    pub(crate) fn record_identify_complete(
        reason: &'static str,
        seq: u64,
        status: u16,
    ) -> OrchestratorState {
        apply_and_log_event(reason, OrchEvent::IdentifyComplete { seq, status })
    }

    pub(crate) fn record_mount_complete(reason: &'static str) -> OrchestratorState {
        apply_and_log_event(reason, OrchEvent::MountComplete)
    }

    pub(crate) fn record_swaptest_complete(reason: &'static str) -> OrchestratorState {
        apply_and_log_event(reason, OrchEvent::SwaptestComplete)
    }

    pub(crate) fn record_failure(reason: &'static str, stage: FailureStage) -> OrchestratorState {
        apply_and_log_event(reason, OrchEvent::Failure { stage })
    }

    pub(crate) fn record_recovery_start(reason: &'static str) -> OrchestratorState {
        apply_and_log_event(reason, OrchEvent::RecoveryStart)
    }

    pub(crate) fn record_recovery_complete(reason: &'static str) -> OrchestratorState {
        ORCH_RUNTIME_SEEN.store(false, core::sync::atomic::Ordering::Relaxed);
        apply_and_log_event(reason, OrchEvent::RecoveryComplete)
    }

    pub(crate) fn record_display_heartbeat(ts_ms: u64) {
        DISPLAY_LAST_RENDER_MS.store(ts_ms, Ordering::Release);
    }

    pub(crate) fn record_diagnostics_heartbeat(now_ms: u64) {
        let _ = crate::orchestrator::spawn::spawn_enqueue_control_heartbeat(
            ORCH_NODE_DIAGNOSTICS,
            now_ms,
            "diag_heartbeat",
        );
    }

    pub(crate) fn orchestrator_health_beat_display(now_ms: u64) {
        if option_env!("KAGIROI_GPU_PERF_MODE").is_some() {
            return;
        }
        static LOGGED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
        let last = DISPLAY_LAST_RENDER_MS.load(Ordering::Acquire);
        if last == 0 {
            return;
        }
        let stale = now_ms.saturating_sub(last) > DISPLAY_HEARTBEAT_STALL_MS;
        if stale {
            // Heartbeat を一時停止して health miss を誘発し、オーケストレータに再起動判断を委ねる
            if !LOGGED.swap(true, Ordering::Relaxed) {
                shell_storage_log("orch_display_heartbeat_stall", |log| {
                    log.dec("now_ms", now_ms);
                    log.dec("last_render_ms", last);
                });
            }
            return;
        }
        LOGGED.store(false, Ordering::Relaxed);
        let reported = DISPLAY_LAST_REPORTED_MS.load(Ordering::Acquire);
        if reported != last {
            DISPLAY_LAST_REPORTED_MS.store(last, Ordering::Release);
            let _ = crate::orchestrator::spawn::spawn_enqueue_control_heartbeat(
                ORCH_NODE_DISPLAY_CORE,
                now_ms,
                "display_heartbeat",
            );
        }
    }

    pub(crate) fn orchestrator_health_tick(now_ms: u64) {
        orchestrator_verify_auto_fail_tick(now_ms);
        orchestrator_verify_auto_recovery_tick(now_ms);
        match drive_network_heartbeat(now_ms) {
            Ok(true) => {
                let _ = crate::orchestrator::spawn::spawn_enqueue_control_heartbeat(
                    ORCH_NODE_NETWORK,
                    now_ms,
                    "network_heartbeat",
                );
            }
            Ok(false) => {}
            Err(err) => {
                if !NETWORK_HEARTBEAT_FAIL_REPORTED.swap(true, Ordering::AcqRel) {
                    crate::serial_println!(
                        "[ORCH][NET] heartbeat surfaced fail-closed err={:?}",
                        err
                    );
                    let _ = record_failure("network_heartbeat_fail_closed", FailureStage::Unknown);
                }
            }
        }
        orchestrator_linux_compat_binding_tick(now_ms);
        orchestrator_wayland_stall_tick(now_ms);
    }

    fn verify_auto_fail_delay_ms() -> u64 {
        option_env!("KAGIROI_VERIFY_ORCH_AUTO_FAIL_DELAY_MS")
            .and_then(parse_env_u64)
            .unwrap_or(14_000)
    }

    fn verify_auto_recovery_start_delay_ms() -> u64 {
        2_000
    }

    fn verify_auto_recovery_complete_delay_ms() -> u64 {
        1_000
    }

    fn verify_auto_fail_enabled() -> bool {
        match option_env!("KAGIROI_VERIFY_ORCH_AUTO_FAIL") {
            Some(raw) => {
                let value = raw.trim();
                !value.eq_ignore_ascii_case("0")
                    && !value.eq_ignore_ascii_case("false")
                    && !value.eq_ignore_ascii_case("off")
                    && !value.eq_ignore_ascii_case("no")
            }
            None => cfg!(feature = "verify-orch-recovery"),
        }
    }

    fn verify_auto_fail_stage() -> FailureStage {
        let raw = option_env!("KAGIROI_VERIFY_ORCH_AUTO_FAIL_STAGE").unwrap_or("unknown");
        let value = raw.trim();
        if value.eq_ignore_ascii_case("identify") {
            FailureStage::Identify
        } else if value.eq_ignore_ascii_case("mount") {
            FailureStage::Mount
        } else if value.eq_ignore_ascii_case("swaptest") {
            FailureStage::Swaptest
        } else if value.eq_ignore_ascii_case("linux_compat_server")
            || value.eq_ignore_ascii_case("linux-compat-server")
            || value.eq_ignore_ascii_case("linuxcompatserver")
        {
            FailureStage::LinuxCompatServer
        } else {
            FailureStage::Unknown
        }
    }

    fn orchestrator_verify_auto_fail_tick(now_ms: u64) {
        if !verify_auto_fail_enabled()
            || ORCH_AUTO_FAIL_TRIGGERED.load(Ordering::Acquire)
            || !crate::runtime::tasks::interactive_ready()
        {
            return;
        }

        let deadline = ORCH_AUTO_FAIL_DEADLINE_MS.load(Ordering::Acquire);
        if deadline == 0 {
            let armed_deadline = now_ms.saturating_add(verify_auto_fail_delay_ms());
            ORCH_AUTO_FAIL_DEADLINE_MS.store(armed_deadline, Ordering::Release);
            crate::serial_println!(
                "[ORCH][VERIFY] auto_fail armed stage={} deadline_ms={}",
                verify_auto_fail_stage().label(),
                armed_deadline
            );
            return;
        }
        if now_ms < deadline {
            return;
        }

        ORCH_AUTO_FAIL_TRIGGERED.store(true, Ordering::Release);
        let next = record_failure("verify_orch_auto_fail", verify_auto_fail_stage());
        crate::serial_println!(
            "[ORCH][VERIFY] auto_fail fired stage={} state={}",
            verify_auto_fail_stage().label(),
            next.label()
        );
        ORCH_AUTO_RECOVERY_START_DEADLINE_MS.store(
            now_ms.saturating_add(verify_auto_recovery_start_delay_ms()),
            Ordering::Release,
        );
    }

    fn orchestrator_verify_auto_recovery_tick(now_ms: u64) {
        if !verify_auto_fail_enabled()
            || !ORCH_AUTO_FAIL_TRIGGERED.load(Ordering::Acquire)
            || ORCH_AUTO_RECOVERY_COMPLETED.load(Ordering::Acquire)
        {
            return;
        }

        if !ORCH_AUTO_RECOVERY_STARTED.load(Ordering::Acquire) {
            let deadline = ORCH_AUTO_RECOVERY_START_DEADLINE_MS.load(Ordering::Acquire);
            if deadline == 0 || now_ms < deadline {
                return;
            }
            ORCH_AUTO_RECOVERY_STARTED.store(true, Ordering::Release);
            let next = record_recovery_start("verify_orch_auto_recovery_start");
            ORCH_AUTO_RECOVERY_COMPLETE_DEADLINE_MS.store(
                now_ms.saturating_add(verify_auto_recovery_complete_delay_ms()),
                Ordering::Release,
            );
            crate::serial_println!("[ORCH][VERIFY] auto_recovery start state={}", next.label());
            return;
        }

        let deadline = ORCH_AUTO_RECOVERY_COMPLETE_DEADLINE_MS.load(Ordering::Acquire);
        if deadline == 0 || now_ms < deadline {
            return;
        }
        ORCH_AUTO_RECOVERY_COMPLETED.store(true, Ordering::Release);
        let next = record_recovery_complete("verify_orch_auto_recovery_complete");
        crate::serial_println!(
            "[ORCH][VERIFY] auto_recovery complete state={}",
            next.label()
        );
    }

    fn refresh_linux_compat_binding_config(ctrl: &mut LinuxCompatBindingController) {
        let topology_hash = ORCH_TOPO_HASH.load(Ordering::Acquire);
        if ctrl
            .topology_hash_loaded
            .is_some_and(|loaded| topology_hash == 0 || topology_hash == loaded)
        {
            return;
        }

        let topology = crate::fs_shell::ramfs()
            .read_all(ORCH_TOPO_PATH)
            .ok()
            .and_then(|bytes| {
                core::str::from_utf8(&bytes)
                    .ok()
                    .map(parse_linux_compat_binding_config)
            })
            .unwrap_or_default();
        let defaults = LinuxCompatBindingConfig {
            bind_enabled: option_env!("KAGIROI_LINUX_COMPAT_SERVER_BIND").and_then(parse_env_bool),
            target_pid: option_env!("KAGIROI_LINUX_COMPAT_SERVER_PID")
                .and_then(|raw| raw.trim().parse::<u32>().ok())
                .filter(|pid| *pid != 0),
        };
        ctrl.config = topology.with_defaults(defaults);
        ctrl.topology_hash_loaded = Some(topology_hash);

        let source = if topology.bind_enabled.is_some() || topology.target_pid.is_some() {
            "topology"
        } else {
            "env"
        };
        if let Some(pid) = ctrl.config.target() {
            crate::serial_println!(
                "[ORCH][LINUX_FWD] control configured source={} pid={}",
                source,
                pid
            );
        } else if ctrl.config.bind_enabled == Some(true) {
            crate::serial_println!(
                "[ORCH][LINUX_FWD] control enabled but pid missing source={}",
                source
            );
        }
    }

    fn orchestrator_linux_compat_binding_tick(now_ms: u64) {
        let target_pid = {
            let mut ctrl = LINUX_COMPAT_BINDING.lock();
            refresh_linux_compat_binding_config(&mut ctrl);
            if ctrl
                .last_tick_ms
                .is_some_and(|last| now_ms.saturating_sub(last) < LINUX_COMPAT_BIND_TICK_MS)
            {
                return;
            }
            ctrl.last_tick_ms = Some(now_ms);
            let Some(target_pid) = ctrl.config.target() else {
                return;
            };
            target_pid
        };

        let bound_pid = match kagiroi_rt::linux_forward::bound_pid() {
            Ok(pid) => pid,
            Err(err) => {
                crate::serial_println!("[ORCH][LINUX_FWD] bound_pid err={:?}", err);
                return;
            }
        };
        if bound_pid == target_pid {
            return;
        }
        match kagiroi_rt::linux_forward::bind(target_pid) {
            Ok(()) => crate::serial_println!(
                "[ORCH][LINUX_FWD] bind pid={} prev={}",
                target_pid,
                bound_pid
            ),
            Err(err) => crate::serial_println!(
                "[ORCH][LINUX_FWD] bind err={:?} pid={} prev={}",
                err,
                target_pid,
                bound_pid
            ),
        }
    }

    fn wayland_spawn_progressed_hard(runtime_count: u32, spawn_inflight: bool) -> bool {
        runtime_count != 0 || !spawn_inflight
    }

    fn wayland_spawn_progressed_soft(
        spawn_attempt_count: u64,
        last_spawn_attempt_count: u64,
        spawn_last_pid: u32,
        last_spawn_last_pid: u32,
    ) -> bool {
        spawn_attempt_count > last_spawn_attempt_count || spawn_last_pid != last_spawn_last_pid
    }

    fn should_reset_wayland_spawn_stall(
        spawn_stall_candidate: bool,
        runtime_count: u32,
        spawn_inflight: bool,
    ) -> bool {
        !spawn_stall_candidate || wayland_spawn_progressed_hard(runtime_count, spawn_inflight)
    }

    fn wayland_spawn_stall_fail_closed(spawn_stall_candidate: bool, stalled_ms: u64) -> bool {
        spawn_stall_candidate && stalled_ms >= WAYLAND_SPAWN_STALL_FAIL_CLOSED_THRESHOLD_MS
    }

    fn orchestrator_wayland_stall_tick(now_ms: u64) {
        let wl = crate::runtime::tasks::wayland_runtime_snapshot();
        let window_stall_candidate = wl.listener_ready
            && wl.runtime_count > 0
            && wl.total_toplevels == 0
            && wl.window_ready_clients == 0;
        let spawn_stall_candidate = wl.listener_ready && wl.spawn_inflight && wl.runtime_count == 0;
        let mut tracker = WAYLAND_STALL_TRACKER.lock();
        let progressed_window = wl.total_clients > tracker.last_clients
            || wl.total_surfaces > tracker.last_surfaces
            || wl.total_toplevels > tracker.last_toplevels
            || wl.total_commits > tracker.last_commits
            || wl.window_ready_clients > tracker.last_window_ready_clients
            || wl.dbus_method_calls > tracker.last_dbus_method_calls;
        let progressed_spawn_hard =
            wayland_spawn_progressed_hard(wl.runtime_count, wl.spawn_inflight);
        let progressed_spawn_soft = wayland_spawn_progressed_soft(
            wl.spawn_attempt_count,
            tracker.last_spawn_attempt_count,
            wl.spawn_last_pid,
            tracker.last_spawn_last_pid,
        );
        tracker.last_clients = wl.total_clients;
        tracker.last_surfaces = wl.total_surfaces;
        tracker.last_toplevels = wl.total_toplevels;
        tracker.last_commits = wl.total_commits;
        tracker.last_window_ready_clients = wl.window_ready_clients;
        tracker.last_dbus_method_calls = wl.dbus_method_calls;
        tracker.last_spawn_attempt_count = wl.spawn_attempt_count;
        tracker.last_spawn_last_pid = wl.spawn_last_pid;

        if !window_stall_candidate || progressed_window {
            tracker.stall_since_ms = 0;
        }
        if should_reset_wayland_spawn_stall(
            spawn_stall_candidate,
            wl.runtime_count,
            wl.spawn_inflight,
        ) {
            tracker.spawn_stall_since_ms = 0;
        }

        if window_stall_candidate && tracker.stall_since_ms == 0 {
            tracker.stall_since_ms = now_ms;
        }
        if spawn_stall_candidate && tracker.spawn_stall_since_ms == 0 {
            tracker.spawn_stall_since_ms = now_ms;
        }

        let window_stalled_ms = if tracker.stall_since_ms == 0 {
            0
        } else {
            now_ms.saturating_sub(tracker.stall_since_ms)
        };
        let spawn_stalled_ms = if tracker.spawn_stall_since_ms == 0 {
            0
        } else {
            now_ms.saturating_sub(tracker.spawn_stall_since_ms)
        };

        let window_stalled =
            window_stall_candidate && window_stalled_ms >= WAYLAND_STALL_THRESHOLD_MS;
        let spawn_stalled =
            spawn_stall_candidate && spawn_stalled_ms >= WAYLAND_SPAWN_STALL_THRESHOLD_MS;
        let spawn_fail_closed =
            wayland_spawn_stall_fail_closed(spawn_stall_candidate, spawn_stalled_ms);
        if window_stalled
            && now_ms.saturating_sub(tracker.last_trigger_ms) >= WAYLAND_STALL_RETRIGGER_MS
        {
            tracker.last_trigger_ms = now_ms;
            drop(tracker);
            shell_storage_log("orch_wayland_stall", |log| {
                log.dec("runtime_count", wl.runtime_count as u64);
                log.dec("clients", wl.total_clients as u64);
                log.dec("surfaces", wl.total_surfaces as u64);
                log.dec("toplevels", wl.total_toplevels as u64);
                log.dec("dbus_method_calls", wl.dbus_method_calls as u64);
                log.dec("stalled_ms", window_stalled_ms);
                log.dec("lead_pid", wl.lead_pid as u64);
            });
            crate::serial_println!(
                "[ORCH][WAYLAND] stall detected stalled_ms={} runtime_count={} clients={} surfaces={} toplevels={} dbus_calls={} lead_pid={}",
                window_stalled_ms,
                wl.runtime_count,
                wl.total_clients,
                wl.total_surfaces,
                wl.total_toplevels,
                wl.dbus_method_calls,
                wl.lead_pid
            );
            return;
        }

        if spawn_fail_closed
            && now_ms.saturating_sub(tracker.spawn_last_trigger_ms)
                >= WAYLAND_SPAWN_STALL_RETRIGGER_MS
        {
            tracker.spawn_last_trigger_ms = now_ms;
            drop(tracker);
            shell_storage_log("orch_spawn_runtime_pid_stall", |log| {
                log.dec("runtime_count", wl.runtime_count as u64);
                log.bool_flag("spawn_inflight", wl.spawn_inflight);
                log.dec("spawn_attempt_count", wl.spawn_attempt_count);
                log.dec("spawn_last_pid", wl.spawn_last_pid as u64);
                log.dec("stalled_ms", spawn_stalled_ms);
                log.bool_flag("soft_progress", progressed_spawn_soft);
                log.dec(
                    "fail_closed_threshold_ms",
                    WAYLAND_SPAWN_STALL_FAIL_CLOSED_THRESHOLD_MS,
                );
            });
            crate::serial_println!(
                "[ORCH][WAYLAND] spawn-runtime stall stalled_ms={} spawn_inflight={} runtime_count={} spawn_attempt_count={} spawn_last_pid={} soft_progress={} fail_closed_threshold_ms={}",
                spawn_stalled_ms,
                wl.spawn_inflight as u8,
                wl.runtime_count,
                wl.spawn_attempt_count,
                wl.spawn_last_pid,
                progressed_spawn_soft as u8,
                WAYLAND_SPAWN_STALL_FAIL_CLOSED_THRESHOLD_MS
            );
        }
    }

    pub(crate) fn orchestrator_spawn_tick(now_ms: u64) {
        let _ = now_ms;
        // Boot default keeps DisplayOS orchestrator disabled. Keep this as a compatibility shim
        // until spawn ownership moves to OrchestratorOS and service-local owners.
    }

    include!("recovery_gate.rs");
    include!("grant_policy.rs");
    include!("runtime_tick_tail.rs");
}

pub(crate) use runtime_impl::*;
