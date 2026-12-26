#![no_std]
#![deny(unsafe_code)]

// `input-bootstrap-export` hands the single initial export to DiagnosticsOS
// for the fixed Mac graphics and GIO diagnostic profiles only. The plain
// input-bootstrap profile was retired with the dedicated input VM capture,
// which now observes the standard build from outside (Display export).
#[cfg(all(
    feature = "input-bootstrap-export",
    not(any(feature = "mac-graphics-workload", feature = "gio-proxy-diagnostic"))
))]
compile_error!(
    "input-bootstrap-export requires mac-graphics-workload or gio-proxy-diagnostic; the plain input bootstrap profile is retired"
);

extern crate alloc;

pub mod app_launch;
pub mod boot_handover;
#[cfg(all(feature = "standalone", not(target_arch = "wasm32")))]
mod bootinfo_lite;
mod capability;
pub mod capability_grant;
pub mod capability_manifest;
pub mod capability_resolver;
pub mod client;
mod health;
#[cfg(all(feature = "standalone", not(target_arch = "wasm32")))]
mod importer;
#[cfg(all(feature = "standalone", not(target_arch = "wasm32")))]
#[cfg_attr(
    not(any(test, all(target_arch = "aarch64", target_os = "none"))),
    allow(
        dead_code,
        reason = "input readiness/lifecycle callers exist only in the aarch64-unknown-none service and host tests; dead_code stays denied in both"
    )
)]
mod iommu_bootstrap;
mod planner;
pub mod proc_ipc_observation;
pub mod proc_ipc_receiver;
#[cfg(all(feature = "standalone", not(target_arch = "wasm32")))]
mod runtime;
#[cfg(all(feature = "standalone", not(target_arch = "wasm32")))]
mod serial;
mod service_registry;
#[cfg(all(feature = "standalone", not(target_arch = "wasm32")))]
mod spawn_server;
#[cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    feature = "resident-images"
))]
pub use spawn_server::resident::resident_turn;
mod synthesis;
pub mod topology;
mod topology_loader;
#[cfg(all(feature = "standalone", not(target_arch = "wasm32")))]
mod virtio_pci_transport;

use abi::namespace::NamespaceConfig;
use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;
use health::HeartbeatRegistry;

pub use capability::{
    CapabilityError, CapabilityLease, CapabilityManager, CapabilityReceipt,
    CapabilityReconfigureStats,
};
pub use capability_grant::{
    CapabilityDenial, CapabilityDenialReason, CapabilityEnforcementError, CapabilityGrantSet,
    CapabilityKind,
};
pub use capability_manifest::{
    AppPersonality, CapabilityManifest, CapabilityManifestError, DbusRequirement, DisplayProtocol,
    DisplayRequirement, DisplaySurfaceRequirement, DisplayWindowRequirement, IpcRequirement,
    NetworkRequirement, SpawnRequirement,
};
pub use capability_resolver::{CapabilityResolution, CapabilityResolveError, CapabilityResolver};
pub use client::{
    ClientNode, ORCH_CAP_STORAGE_NAMESPACE, ORCH_CAP_STORAGE_QUEUE, ORCH_NODE_DIAGNOSTICS,
    ORCH_NODE_DISPLAY, ORCH_NODE_DISPLAY_CORE, ORCH_NODE_DISPLAY_INTERACTIVE, ORCH_NODE_NETWORK,
    ORCH_NODE_STORAGE, ORCH_NODE_WAYLAND_SESSION,
};
pub use health::{HeartbeatState, HeartbeatStatus};
pub use planner::{PlannerError, PlannerReconfigureStats, SpawnPlanner};
#[cfg(all(feature = "standalone", not(target_arch = "wasm32")))]
pub use runtime::{handle_alloc_error, handle_panic};
pub use service_registry::{
    NamespaceSnapshot, ServiceRecord, ServiceRegistry, ServiceRegistryError,
    ServiceRegistryReconfigureStats, ServiceStatus,
};
pub use topology::{
    AutoScriptEntry, CapabilitySet, DependencySpec, GateDropPolicy, GateSpec, HealthSpec,
    MilestoneState, NodeSpec, RecoveryPolicy, RecoverySpec, Topology, TopologyError, UnlockSpec,
};
pub use topology_loader::{
    TopologyLoadError, topology_from_toml_str, topology_from_toml_str_strict,
};

#[cfg(all(feature = "standalone", not(target_arch = "wasm32")))]
#[inline(always)]
fn early_boot_log(line: &[u8]) {
    let _ = kagiroi_rt::io::write(1, line);
    let _ = kagiroi_rt::io::write(1, b"\n");
}

#[cfg(all(feature = "standalone", not(target_arch = "wasm32")))]
pub fn entry_main() -> ! {
    enter_services(spawn_server::compiled_display_image())
}

/// Start the same services without the normal boot image's DisplayOS capsule.
#[cfg(all(feature = "standalone", not(target_arch = "wasm32")))]
pub fn recovery_entry_main() -> ! {
    enter_services(&[])
}

#[cfg(all(feature = "standalone", not(target_arch = "wasm32")))]
fn enter_services(display: &'static [u8]) -> ! {
    spawn_server::bind_display_image(display);
    early_boot_log(b"[ORCH][BOOT][CHK] entry-main-begin");
    runtime::init_heap();
    early_boot_log(b"[ORCH][BOOT][CHK] entry-main-after-heap");
    iommu_bootstrap::run();
    spawn_server::run()
}

#[cfg(not(any(feature = "standalone", target_arch = "wasm32")))]
pub fn entry_main() -> ! {
    loop {
        core::hint::spin_loop();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoragePhase {
    Idle,
    WaitNamespace,
    Grant,
    Identify,
    IdentifyWait,
    IdentifyBackoff,
    Mount,
}

impl StoragePhase {
    pub const fn label(self) -> &'static str {
        match self {
            StoragePhase::Idle => "idle",
            StoragePhase::WaitNamespace => "wait_namespace",
            StoragePhase::Grant => "grant",
            StoragePhase::Identify => "identify",
            StoragePhase::IdentifyWait => "identify_wait",
            StoragePhase::IdentifyBackoff => "identify_backoff",
            StoragePhase::Mount => "mount",
        }
    }
}

#[cfg(test)]
extern crate std;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::topology::sample_topology;
    use alloc::string::ToString;
    use alloc::vec;

    #[test]
    fn failure_event_forces_degraded() {
        let mut orch = Orchestrator::new();
        orch.apply_event("storage_ready", OrchestratorEvent::StorageReady);
        assert_eq!(orch.state(), OrchestratorState::Identify);
        orch.apply_event(
            "failure_identify",
            OrchestratorEvent::Failure {
                stage: FailureStage::Identify,
            },
        );
        assert_eq!(orch.state(), OrchestratorState::Degraded);
        assert_eq!(orch.failure_stage(), Some(FailureStage::Identify));
        // 再度の正常イベントでも Degraded を維持することを確認
        orch.apply_event("runtime_unlock", OrchestratorEvent::RuntimeUnlocked);
        assert_eq!(orch.state(), OrchestratorState::Degraded);
    }

    #[test]
    fn identify_nonzero_status_marks_failure() {
        let mut orch = Orchestrator::new();
        orch.apply_event(
            "identify_complete_err",
            OrchestratorEvent::IdentifyComplete {
                seq: 1,
                status: 0xdead,
            },
        );
        assert_eq!(orch.state(), OrchestratorState::Degraded);
        assert_eq!(orch.failure_stage(), Some(FailureStage::Identify));
    }

    #[test]
    fn trace_epoch_increments_on_reset_paths() {
        let mut orch = Orchestrator::new();
        assert_eq!(orch.trace_epoch(), 1);
        orch.apply_event("storage_ready", OrchestratorEvent::StorageReady);
        assert_eq!(orch.trace_epoch(), 1);
        orch.apply_event("recovery_done", OrchestratorEvent::RecoveryComplete);
        assert_eq!(orch.state(), OrchestratorState::ColdBoot);
        assert_eq!(orch.trace_epoch(), 2);
    }

    #[test]
    fn scripts_reach_runtime_only_after_the_mount() {
        for done in [
            OrchestratorEvent::AutoscriptComplete,
            OrchestratorEvent::SwaptestComplete,
        ] {
            let mut orch = Orchestrator::new();
            orch.apply_event("script_complete", done);
            assert_eq!(orch.state(), OrchestratorState::ColdBoot);
            orch.apply_event("mount_complete", OrchestratorEvent::MountComplete);
            orch.apply_event("script_complete", done);
            assert_eq!(orch.state(), OrchestratorState::Runtime);
        }
    }

    #[test]
    fn spawn_follows_the_topology_and_the_mounted_storage() {
        let mut storage = NodeSpec::basic("storage", "storage", 10);
        storage.caps.provide = vec!["storage.queue".to_string()];

        let mut display = NodeSpec::basic("display", "display", 20);
        display.depends_on.push(DependencySpec {
            node: "storage".to_string(),
            state: MilestoneState::Mount,
            timeout_ms: None,
            backoff_ms: None,
        });
        display.caps.require = vec!["storage.queue".to_string()];

        let topo = Topology::new(vec![storage, display]).unwrap();
        let mut sys = OrchestratorSystem::new(topo).unwrap();

        let ready = sys.ready_to_spawn();
        assert_eq!(ready.len(), 1);
        assert_eq!(ready[0].name, "storage");
        sys.mark_spawned("storage").unwrap();

        sys.apply_event("storage_ready", OrchestratorEvent::StorageReady);
        assert!(sys.ready_to_spawn().is_empty());
        sys.apply_event("mount_complete", OrchestratorEvent::MountComplete);
        // display also waits for the queue that storage lends it.
        assert!(sys.ready_to_spawn().is_empty());
        sys.grant_capability("storage", "display", "storage.queue")
            .unwrap();
        let ready = sys.ready_to_spawn();
        assert_eq!(ready.len(), 1);
        assert_eq!(ready[0].name, "display");
        sys.mark_spawned("display").unwrap();
        assert!(sys.ready_to_spawn().is_empty());
    }

    #[test]
    fn service_registry_tracks_spawn_pid_namespace_and_heartbeat() {
        let topo = sample_topology();
        let mut sys = OrchestratorSystem::new(topo).unwrap();
        sys.mark_spawned_with_pid("storage", 42).unwrap();
        sys.record_service_namespace("storage", abi::namespace::NamespaceConfig::root())
            .expect("record namespace");
        assert_eq!(sys.heartbeat("storage", 100), HeartbeatStatus::Healthy);

        let record = sys.service_record("storage").expect("storage record");
        assert_eq!(record.pid, Some(42));
        assert_eq!(record.namespace.map(|ns| ns.fs), Some(0));
        assert_eq!(record.last_heartbeat_ms, Some(100));
        assert_eq!(record.status, ServiceStatus::Healthy);
    }

    #[test]
    fn recovery_driver_replays_after_failure() {
        let mut storage = NodeSpec::basic("storage", "storage", 1);
        storage.caps.provide = vec!["storage.queue".to_string()];
        let mut display = NodeSpec::basic("display", "display", 2);
        display.depends_on.push(DependencySpec {
            node: "storage".to_string(),
            state: MilestoneState::Mount,
            timeout_ms: None,
            backoff_ms: None,
        });
        display.caps.require = vec!["storage.queue".to_string()];
        let topo = Topology::new(vec![storage, display]).unwrap();
        let mut sys = OrchestratorSystem::new(topo).unwrap();

        sys.apply_event("storage_ready", OrchestratorEvent::StorageReady);
        sys.apply_event("mount_complete", OrchestratorEvent::MountComplete);
        sys.apply_event("runtime_unlock", OrchestratorEvent::RuntimeUnlocked);
        assert_eq!(sys.state(), OrchestratorState::Runtime);

        sys.apply_event(
            "failure",
            OrchestratorEvent::Failure {
                stage: FailureStage::Mount,
            },
        );
        assert_eq!(sys.state(), OrchestratorState::Degraded);
        // recovery action should be ready immediately without time hints
        let action = sys.recovery_action_with(0, |_| true);
        assert!(matches!(action, Some(OrchestratorEvent::RecoveryStart)));
        sys.apply_event_timed(
            "recovery_auto_start",
            OrchestratorEvent::RecoveryStart,
            Some(0),
        );
        assert_eq!(sys.state(), OrchestratorState::Recovery);
        sys.apply_event_timed(
            "recovery_auto_complete",
            OrchestratorEvent::RecoveryComplete,
            Some(100),
        );
        assert_eq!(sys.state(), OrchestratorState::ColdBoot);
        sys.apply_event("storage_ready", OrchestratorEvent::StorageReady);
        sys.apply_event("mount_complete", OrchestratorEvent::MountComplete);
        sys.apply_event("runtime_unlock", OrchestratorEvent::RuntimeUnlocked);
        assert_eq!(sys.state(), OrchestratorState::Runtime);
        assert!(sys.leases().iter().all(|l| !l.active));
    }

    #[test]
    fn recovery_backoff_waits_until_deadline() {
        let topo = sample_topology();
        let mut sys = OrchestratorSystem::new(topo).unwrap();
        sys.apply_event_timed(
            "failure",
            OrchestratorEvent::Failure {
                stage: FailureStage::Identify,
            },
            Some(0),
        );
        assert!(sys.recovery_action_with(1_000, |_| true).is_none());
        assert!(matches!(
            sys.recovery_action_with(5_100, |_| true),
            Some(OrchestratorEvent::RecoveryStart)
        ));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrchestratorState {
    ColdBoot,
    Identify,
    Mount,
    Runtime,
    Degraded,
    Recovery,
}

impl OrchestratorState {
    pub const fn label(self) -> &'static str {
        match self {
            OrchestratorState::ColdBoot => "cold_boot",
            OrchestratorState::Identify => "identify",
            OrchestratorState::Mount => "mount",
            OrchestratorState::Runtime => "runtime",
            OrchestratorState::Degraded => "degraded",
            OrchestratorState::Recovery => "recovery",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureStage {
    Identify,
    Mount,
    Swaptest,
    LinuxCompatServer,
    Unknown,
}

impl FailureStage {
    pub const fn label(self) -> &'static str {
        match self {
            FailureStage::Identify => "identify",
            FailureStage::Mount => "mount",
            FailureStage::Swaptest => "swaptest",
            FailureStage::LinuxCompatServer => "linux_compat_server",
            FailureStage::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrchestratorEvent {
    StoragePhase(StoragePhase),
    StorageReady,
    IdentifyComplete { seq: u64, status: u16 },
    MountComplete,
    AutoscriptComplete,
    SwaptestComplete,
    RuntimeUnlocked,
    Failure { stage: FailureStage },
    RecoveryStart,
    RecoveryComplete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransitionRecord {
    pub trace_epoch: u64,
    pub reason: &'static str,
    pub event: OrchestratorEvent,
    pub prev_state: OrchestratorState,
    pub next_state: OrchestratorState,
    pub prev_storage_phase: StoragePhase,
    pub next_storage_phase: StoragePhase,
    pub failure_stage: Option<FailureStage>,
}

pub type LogFn = fn(&TransitionRecord);

pub struct Orchestrator {
    state: OrchestratorState,
    stable_state: OrchestratorState,
    storage_phase: StoragePhase,
    trace_epoch: u64,
    logger: Option<LogFn>,
    storage_ready: bool,
    identify_complete: bool,
    identify_seq: Option<u64>,
    identify_status: Option<u16>,
    mount_complete: bool,
    autoscript_complete: bool,
    swaptest_complete: bool,
    runtime_unlocked: bool,
    failure_stage: Option<FailureStage>,
    recovering: bool,
}

impl Orchestrator {
    pub const fn new() -> Self {
        Self {
            state: OrchestratorState::ColdBoot,
            stable_state: OrchestratorState::ColdBoot,
            storage_phase: StoragePhase::Idle,
            trace_epoch: 1,
            logger: None,
            storage_ready: false,
            identify_complete: false,
            identify_seq: None,
            identify_status: None,
            mount_complete: false,
            autoscript_complete: false,
            swaptest_complete: false,
            runtime_unlocked: false,
            failure_stage: None,
            recovering: false,
        }
    }

    pub fn state(&self) -> OrchestratorState {
        self.state
    }

    pub fn stable_state(&self) -> OrchestratorState {
        self.stable_state
    }

    pub fn storage_phase(&self) -> StoragePhase {
        self.storage_phase
    }

    pub fn trace_epoch(&self) -> u64 {
        self.trace_epoch
    }

    pub fn logger(&self) -> Option<LogFn> {
        self.logger
    }

    pub fn failure_stage(&self) -> Option<FailureStage> {
        self.failure_stage
    }

    pub fn identify_status(&self) -> Option<u16> {
        self.identify_status
    }

    pub fn set_logger(&mut self, logger: LogFn) {
        self.logger = Some(logger);
    }

    pub fn reset(&mut self) {
        self.trace_epoch = self.trace_epoch.saturating_add(1);
        self.state = OrchestratorState::ColdBoot;
        self.storage_phase = StoragePhase::Idle;
        self.storage_ready = false;
        self.identify_complete = false;
        self.identify_seq = None;
        self.identify_status = None;
        self.mount_complete = false;
        self.autoscript_complete = false;
        self.swaptest_complete = false;
        self.runtime_unlocked = false;
        self.failure_stage = None;
        self.recovering = false;
    }

    pub fn record_storage_phase(
        &mut self,
        reason: &'static str,
        phase: StoragePhase,
    ) -> OrchestratorState {
        let prev_state = self.state;
        let prev_phase = self.storage_phase;
        self.storage_phase = phase;
        self.recompute_state();
        self.log(
            reason,
            OrchestratorEvent::StoragePhase(phase),
            prev_state,
            prev_phase,
        );
        self.state
    }

    pub fn apply_event(
        &mut self,
        reason: &'static str,
        event: OrchestratorEvent,
    ) -> OrchestratorState {
        let prev_state = self.state;
        let prev_phase = self.storage_phase;
        match event {
            OrchestratorEvent::StoragePhase(phase) => {
                self.storage_phase = phase;
            }
            OrchestratorEvent::StorageReady => {
                self.storage_ready = true;
            }
            OrchestratorEvent::IdentifyComplete { seq, status } => {
                self.identify_complete = true;
                self.identify_seq = Some(seq);
                self.identify_status = Some(status);
                if status != 0 {
                    self.failure_stage = Some(FailureStage::Identify);
                }
            }
            OrchestratorEvent::MountComplete => {
                self.mount_complete = true;
            }
            OrchestratorEvent::AutoscriptComplete => {
                self.autoscript_complete = true;
            }
            OrchestratorEvent::SwaptestComplete => {
                self.swaptest_complete = true;
            }
            OrchestratorEvent::RuntimeUnlocked => {
                self.runtime_unlocked = true;
            }
            OrchestratorEvent::Failure { stage } => {
                self.failure_stage = Some(stage);
            }
            OrchestratorEvent::RecoveryStart => {
                self.recovering = true;
            }
            OrchestratorEvent::RecoveryComplete => {
                self.reset();
            }
        }
        self.recompute_state();
        self.log(reason, event, prev_state, prev_phase);
        self.state
    }

    fn recompute_state(&mut self) {
        if self.recovering {
            self.state = OrchestratorState::Recovery;
            return;
        }
        if self.failure_stage.is_some() {
            self.state = OrchestratorState::Degraded;
            return;
        }
        let mut next_state = match self.storage_phase {
            StoragePhase::Mount => OrchestratorState::Mount,
            StoragePhase::WaitNamespace
            | StoragePhase::Grant
            | StoragePhase::Identify
            | StoragePhase::IdentifyWait
            | StoragePhase::IdentifyBackoff => OrchestratorState::Identify,
            StoragePhase::Idle => OrchestratorState::ColdBoot,
        };
        let seen_identify = self.storage_ready || self.identify_complete;
        if matches!(next_state, OrchestratorState::ColdBoot) && seen_identify {
            next_state = OrchestratorState::Identify;
        }
        if matches!(
            next_state,
            OrchestratorState::Identify | OrchestratorState::ColdBoot
        ) && self.mount_complete
        {
            next_state = OrchestratorState::Mount;
        }
        if matches!(next_state, OrchestratorState::Mount)
            && (self.runtime_unlocked || self.autoscript_complete || self.swaptest_complete)
        {
            next_state = OrchestratorState::Runtime;
        }
        self.state = next_state;
        self.stable_state = next_state;
    }

    fn log(
        &self,
        reason: &'static str,
        event: OrchestratorEvent,
        prev_state: OrchestratorState,
        prev_phase: StoragePhase,
    ) {
        if let Some(logger) = self.logger {
            let record = TransitionRecord {
                trace_epoch: self.trace_epoch,
                reason,
                event,
                prev_state,
                next_state: self.state,
                prev_storage_phase: prev_phase,
                next_storage_phase: self.storage_phase,
                failure_stage: self.failure_stage,
            };
            logger(&record);
        }
    }
}

impl Default for Orchestrator {
    fn default() -> Self {
        Self::new()
    }
}

const MIN_COOLDOWN_MS: u64 = 10;

const fn default_recovery_spec() -> RecoverySpec {
    RecoverySpec {
        policy: RecoveryPolicy::Cold,
        max_retries: 3,
        backoff_ms: 2_000,
        backoff_scale: Some(1_500),
        cooldown_ms: Some(1_000),
    }
}

#[derive(Debug, Clone)]
struct RecoveryDriver {
    spec: RecoverySpec,
    next_start_ms: Option<u64>,
    next_complete_ms: Option<u64>,
    attempts: u32,
}

impl RecoveryDriver {
    fn new(mut spec: RecoverySpec) -> Self {
        if spec.max_retries == 0 {
            spec.max_retries = 1;
        }
        Self {
            spec,
            next_start_ms: None,
            next_complete_ms: None,
            attempts: 0,
        }
    }

    fn reset(&mut self) {
        self.next_start_ms = None;
        self.next_complete_ms = None;
        self.attempts = 0;
    }

    fn backoff_ms(&self) -> u64 {
        let mut backoff = self.spec.backoff_ms.max(1);
        if let Some(scale) = self.spec.backoff_scale {
            let scaled = scale.max(1) as u64;
            for _ in 0..self.attempts {
                backoff = backoff.saturating_mul(scaled).saturating_add(999) / 1000;
            }
        }
        backoff
    }

    fn schedule_failure(&mut self, now_ms: Option<u64>) {
        self.next_complete_ms = None;
        self.next_start_ms = now_ms.map(|now| now.saturating_add(self.backoff_ms()));
    }

    fn ready_to_start(&self, now_ms: u64) -> bool {
        if self.attempts >= self.spec.max_retries {
            return false;
        }
        self.next_start_ms
            .map(|deadline| now_ms >= deadline)
            .unwrap_or(true)
    }

    fn mark_started(&mut self, now_ms: Option<u64>) {
        self.attempts = self.attempts.saturating_add(1);
        let cooldown = self
            .spec
            .cooldown_ms
            .unwrap_or(self.spec.backoff_ms / 2)
            .max(MIN_COOLDOWN_MS);
        self.next_complete_ms = now_ms.map(|now| now.saturating_add(cooldown));
        self.next_start_ms = None;
    }

    fn ready_to_complete(&self, now_ms: u64) -> bool {
        self.next_complete_ms
            .map(|deadline| now_ms >= deadline)
            .unwrap_or(false)
    }

    fn policy(&self) -> RecoveryPolicy {
        self.spec.policy
    }
}

/// Orchestrator の状態機械に、起動の順番、権限の貸し出し、サービスの登録を組み合わせた入れ物。
pub struct OrchestratorSystem {
    orch: Orchestrator,
    topology: Topology,
    planner: SpawnPlanner,
    capabilities: CapabilityManager,
    health: HeartbeatRegistry,
    recovery: RecoveryDriver,
    registry: ServiceRegistry,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecoveryReadiness {
    pub all_spawned: bool,
    pub deps_ready: bool,
    pub caps_ready: bool,
    pub health_ready: bool,
}

impl RecoveryReadiness {
    pub fn is_ready(self) -> bool {
        self.all_spawned && self.deps_ready && self.caps_ready && self.health_ready
    }
}

impl OrchestratorSystem {
    pub fn new(topology: Topology) -> Result<Self, PlannerError> {
        let planner = SpawnPlanner::new(topology.clone())?;
        let capabilities = CapabilityManager::from_topology(&topology);
        let health_specs = topology
            .nodes()
            .iter()
            .filter_map(|n| n.health.as_ref().map(|spec| (n.name.clone(), spec.clone())));
        let health = HeartbeatRegistry::new(health_specs);
        let recovery_spec = topology
            .nodes()
            .iter()
            .find_map(|n| n.recovery.clone())
            .unwrap_or_else(default_recovery_spec);
        let recovery = RecoveryDriver::new(recovery_spec);
        let registry = ServiceRegistry::from_topology(&topology);
        Ok(Self {
            orch: Orchestrator::new(),
            topology,
            planner,
            capabilities,
            health,
            recovery,
            registry,
        })
    }

    pub fn state(&self) -> OrchestratorState {
        self.orch.state()
    }

    pub fn topology_clone(&self) -> Topology {
        self.topology.clone()
    }

    pub fn trace_epoch(&self) -> u64 {
        self.orch.trace_epoch()
    }

    pub fn storage_phase(&self) -> StoragePhase {
        self.orch.storage_phase()
    }

    pub fn identify_status(&self) -> Option<u16> {
        self.orch.identify_status()
    }

    pub fn failure_stage(&self) -> Option<FailureStage> {
        self.orch.failure_stage()
    }

    pub fn cap_epoch(&self) -> u64 {
        self.capabilities.cap_epoch()
    }

    pub fn apply_event(
        &mut self,
        reason: &'static str,
        event: OrchestratorEvent,
    ) -> OrchestratorState {
        self.apply_event_timed(reason, event, None)
    }

    pub fn apply_event_timed(
        &mut self,
        reason: &'static str,
        event: OrchestratorEvent,
        now_ms: Option<u64>,
    ) -> OrchestratorState {
        self.apply_event_inner(reason, event, now_ms)
    }

    pub fn record_storage_phase(
        &mut self,
        reason: &'static str,
        phase: StoragePhase,
    ) -> OrchestratorState {
        self.record_storage_phase_timed(reason, phase, None)
    }

    pub fn record_storage_phase_timed(
        &mut self,
        reason: &'static str,
        phase: StoragePhase,
        now_ms: Option<u64>,
    ) -> OrchestratorState {
        self.apply_event_inner(reason, OrchestratorEvent::StoragePhase(phase), now_ms)
    }

    pub fn heartbeat(&mut self, node: &str, now_ms: u64) -> HeartbeatStatus {
        let status = if self.health.is_empty() {
            HeartbeatStatus::Healthy
        } else {
            self.health.beat(node, now_ms)
        };
        let _ = self
            .registry
            .record_heartbeat(node, now_ms, status, self.orch.trace_epoch());
        status
    }

    /// health spec を持つノードのハートビートを進め、Degraded になったノード名を返す。
    pub fn health_tick(&mut self, now_ms: u64) -> Vec<String> {
        if self.health.is_empty() {
            return Vec::new();
        }
        self.health
            .elapse_spawned(now_ms, |name| self.planner.is_spawned(name))
    }

    /// Degraded/Recovery 状態に応じて RecoveryStart/RecoveryComplete のトリガ有無を返す。
    pub fn recovery_action_with<F>(&mut self, now_ms: u64, required: F) -> Option<OrchestratorEvent>
    where
        F: FnMut(&str) -> bool,
    {
        match self.orch.state() {
            OrchestratorState::Degraded => {
                if self.recovery.ready_to_start(now_ms) {
                    return Some(OrchestratorEvent::RecoveryStart);
                }
            }
            OrchestratorState::Recovery => {
                if self.recovery_complete_ready_with(now_ms, required) {
                    return Some(OrchestratorEvent::RecoveryComplete);
                }
            }
            _ => {}
        }
        None
    }

    pub fn ready_to_spawn(&self) -> Vec<&NodeSpec> {
        self.planner
            .ready(self.orch.stable_state())
            .into_iter()
            .filter(|n| self.capabilities.consumer_requirements_met(&n.name))
            .collect()
    }

    pub fn is_spawned(&self, name: &str) -> bool {
        self.planner.is_spawned(name)
    }

    pub fn mark_spawned(&mut self, name: &str) -> Result<(), PlannerError> {
        self.mark_spawned_with_pid(name, 0)
    }

    pub fn mark_spawned_with_pid(&mut self, name: &str, pid: u32) -> Result<(), PlannerError> {
        self.planner.mark_spawned(name)?;
        let _ = self.registry.mark_spawned(
            name,
            if pid == 0 { None } else { Some(pid) },
            self.orch.trace_epoch(),
        );
        Ok(())
    }

    pub fn rollback_spawned_with_pid(&mut self, name: &str, pid: u32) -> bool {
        if self.registry.rollback_spawned_exact(name, pid).is_err() {
            return false;
        }
        self.planner.rollback_spawned(name)
    }

    pub fn record_service_namespace(
        &mut self,
        name: &str,
        namespace: NamespaceConfig,
    ) -> Result<(), ServiceRegistryError> {
        self.registry
            .record_namespace(name, namespace, self.orch.trace_epoch())
    }

    pub fn service_record(&self, name: &str) -> Option<&ServiceRecord> {
        self.registry.get(name)
    }

    pub fn grant_capability(
        &mut self,
        provider: &str,
        consumer: &str,
        cap: &str,
    ) -> Result<(), CapabilityError> {
        self.capabilities.grant(provider, consumer, cap)
    }

    pub fn revoke_capability(
        &mut self,
        provider: &str,
        consumer: &str,
        cap: &str,
    ) -> Result<(), CapabilityError> {
        self.capabilities.revoke(provider, consumer, cap)
    }

    pub fn leases(&self) -> &[CapabilityLease] {
        self.capabilities.leases()
    }

    pub fn recovery_policy(&self) -> RecoveryPolicy {
        self.recovery.policy()
    }

    pub fn recovery_readiness_with<F>(&self, mut required: F) -> RecoveryReadiness
    where
        F: FnMut(&str) -> bool,
    {
        let mut all_spawned = true;
        let mut deps_ready = true;
        let mut caps_ready = true;
        let mut required_nodes = BTreeSet::new();
        let state = self.orch.stable_state();
        for node in self.topology.nodes() {
            if !required(node.name.as_str()) {
                continue;
            }
            required_nodes.insert(node.name.clone());
            if !self.planner.is_spawned(node.name.as_str()) {
                all_spawned = false;
            }
            if !self
                .planner
                .dependencies_satisfied_for(node.name.as_str(), state)
            {
                deps_ready = false;
            }
            if !self
                .capabilities
                .consumer_requirements_met(node.name.as_str())
            {
                caps_ready = false;
            }
        }
        let health_ready = self.health.all_healthy_seen_if(|name| {
            required_nodes.contains(name) && self.planner.is_spawned(name)
        });
        RecoveryReadiness {
            all_spawned,
            deps_ready,
            caps_ready,
            health_ready,
        }
    }

    pub fn recovery_complete_ready_with<F>(&self, now_ms: u64, required: F) -> bool
    where
        F: FnMut(&str) -> bool,
    {
        self.recovery.ready_to_complete(now_ms) && self.recovery_readiness_with(required).is_ready()
    }

    fn apply_event_inner(
        &mut self,
        reason: &'static str,
        event: OrchestratorEvent,
        now_ms: Option<u64>,
    ) -> OrchestratorState {
        let prev_state = self.orch.state();
        let state = match event {
            OrchestratorEvent::StoragePhase(phase) => self.orch.record_storage_phase(reason, phase),
            _ => self.orch.apply_event(reason, event),
        };
        self.handle_event_side_effects(&event, prev_state, state, now_ms);
        state
    }

    fn handle_event_side_effects(
        &mut self,
        event: &OrchestratorEvent,
        prev_state: OrchestratorState,
        next_state: OrchestratorState,
        now_ms: Option<u64>,
    ) {
        let policy = self.recovery.policy();
        match event {
            OrchestratorEvent::Failure { .. } => {
                self.recovery.schedule_failure(now_ms);
                self.registry
                    .mark_degraded_where(self.orch.trace_epoch(), |name| {
                        self.planner.is_spawned(name)
                    });
                match policy {
                    RecoveryPolicy::Cold => {
                        self.capabilities.deactivate_all();
                        self.planner.reset();
                        self.health.reset();
                    }
                    RecoveryPolicy::Warm => {
                        self.health.reset();
                    }
                    RecoveryPolicy::None => {}
                }
            }
            OrchestratorEvent::RecoveryStart => {
                self.recovery.mark_started(now_ms);
                self.registry
                    .mark_degraded_where(self.orch.trace_epoch(), |name| {
                        self.planner.is_spawned(name)
                    });
                match policy {
                    RecoveryPolicy::Cold => {
                        self.capabilities.deactivate_all();
                        self.planner.reset();
                        self.health.reset();
                    }
                    RecoveryPolicy::Warm => {
                        self.health.reset();
                    }
                    RecoveryPolicy::None => {}
                }
            }
            OrchestratorEvent::RecoveryComplete => {
                self.recovery.reset();
                if matches!(policy, RecoveryPolicy::Cold) {
                    self.capabilities.deactivate_all();
                    self.planner.reset();
                    self.health.reset();
                }
            }
            _ => {}
        }
        if !matches!(
            next_state,
            OrchestratorState::Degraded | OrchestratorState::Recovery
        ) {
            self.recovery.reset();
        }
        if !matches!(prev_state, OrchestratorState::ColdBoot)
            && matches!(next_state, OrchestratorState::ColdBoot)
        {
            self.capabilities.deactivate_all();
            self.planner.reset();
            self.health.reset();
            self.registry.reset_runtime_state(self.orch.trace_epoch());
        }
    }
}
