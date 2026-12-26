extern crate alloc;

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::mem::size_of;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

#[cfg(any(test, target_arch = "aarch64"))]
mod post_drain_idle {
    include!("post_drain_idle.rs");
}

#[cfg(feature = "mac-graphics-interaction12")]
pub(crate) mod startup_wait_observation {
    include!("startup_wait_observation.rs");
}
#[cfg(feature = "mac-graphics-interaction12")]
pub(crate) mod retirement_observation {
    include!("retirement_observation.rs");
}

use abi::capability::CapabilityDomain;
use abi::namespace::{NamespaceConfig, NamespaceId};
use abi::proof::Digest256;
use abi::sched::{RESERVATION_VERSION_V1, SCHED_RES_FLAG_BEST_EFFORT, SchedReservationV1};
#[cfg(test)]
use abi::spawn::SPAWN_BOOTSTRAP_SCRATCH_WINDOW_BYTES_AARCH64;
#[cfg(any(test, target_arch = "aarch64"))]
use abi::spawn::SpawnRingEntryV2;
use abi::spawn::{
    BudgetSpecV1, EntryKind, IMAGE_REF_FLAG_PATH_REF, ImageKind, IntegrityPolicy,
    KEX_CAP_BIND_OPTIONAL, KEX_CAP_BIND_REQUIRED, KEX_CAP_POLICY_STRICT, KEX_MAGIC,
    KEX_SEG_KIND_CODE, KEX_SEG_KIND_DATA, KEX_SEG_KIND_RODATA, KEX_SEG_PERM_R, KEX_SEG_PERM_W,
    KEX_SEG_PERM_X, KEX_VERSION_V1, KexArch, KexHashDescV1, KexHeaderV1, KexSegmentDesc, MountKind,
    RootFsKind, RuntimeId, SPAWN_MSG_KIND_REQUEST, SPAWN_MSG_KIND_RESPONSE, SPAWN_REASON_BAD_IMAGE,
    SPAWN_REASON_BAD_INTEGRITY, SPAWN_REASON_BAD_REQUEST, SPAWN_REASON_INTERNAL, SPAWN_REASON_NONE,
    SPAWN_REASON_POLICY_DENY, SPAWN_REASON_RESOURCE_EXHAUSTED, SPAWN_REQUEST_ABI_V1,
    SPAWN_REQUEST_ABI_V2, SPAWN_REQUEST_ABI_V3, SPAWN_RESP_STATUS_DENIED, SPAWN_RESP_STATUS_ERROR,
    SPAWN_RESP_STATUS_INVALID, SPAWN_RESP_STATUS_OK, SandboxServiceKind, SpawnResponseV2,
    validate_spawn_request_v1, validate_spawn_request_v2, validate_spawn_request_v3,
};
use ioos::{cap, elf as uelf, kex as ukex, pe as upe, proc as uproc, sched};
use kagiroi_compat_rt::{
    SchedReservationAttachStatusV1, net_socket::NetSockServerIpcV1Slot, storage_ipc_shm_init,
    sys_sched_reservation_attach_typed, sys_sched_reservation_create, sys_sched_reservation_stats,
};
use kagiroi_rt::wait::wait;
#[cfg(not(target_arch = "aarch64"))]
use kagiroi_rt::wait::wait_nohang;
use libos_common::bootinfo::{BOOTINFO_UVA, BootInfo};
use libos_common::cap::{Capability, Perm, Rights};
use libos_common::eventtx;
use libos_common::log_ring;
use libos_common::namespace_plan::{CapabilityRollbackPosture, NamespaceProvisioningPlan};
use libos_common::proc::{ProcStatEntryV1, ProcStateV1};
use libos_common::resid::ResId;
use libos_common::scheduler::{QosClassV1, QosProfileV1, QosReservationHintV1};
use libos_common::spawn_policy::{self, BudgetLimits, CapWhitelistEntry};
use libos_common::spawn_request::{SpawnBuildError, SpawnRequestBuilderV2};
use libos_common::spawn_transport::{
    SPAWN_RING_ENTRY_COUNT, SPAWN_RING_ENTRY_STRIDE, SPAWN_RING_HEADER_BYTES, SPAWN_RING_PAGE_SIZE,
    SpawnRing, SpawnRingConsumeDecisionV2, SpawnRingConsumeSinkV2, SpawnRingCpuMappingV1,
    SpawnRingEntryView, SpawnRingError, SpawnRingLaneV2, publish_doorbell_cap,
    select_spawn_ring_caps_from_bootinfo, spawn_request_base, spawn_response_base,
    spawn_ring_header_ready, try_load_doorbell_cap,
};
#[cfg(test)]
use libos_common::spawn_transport::{SPAWN_RING_MAP_BYTES, SPAWN_RING_PAGE_COUNT};
use libos_common::task::WaitSet;
use libos_common::telemetry_ring;
use libos_common::xchan::{DoorbellDecision, DoorbellGovernor, DoorbellGovernorConfig};
use sha2::{Digest, Sha256};
use spin::Mutex;

use crate::bootinfo_lite::{
    self, BootInfoCreationTargetV1, BootInfoLiteKind, BootInfoMount, BootInfoRootFs,
};
use crate::importer;
use crate::serial::{serial_println, serial_write_line};
use crate::spawn_server::initial_image_admission_custody::{
    InitialImageAdmissionBoundTargetV1, InitialImageAdmissionSelectionV1,
    InitialImageCreateIntentV1,
};
use crate::spawn_server::initial_image_cleanup::{
    InitialImageAbortReceiptReplayV1, InitialImageCleanupArmedReservationV1,
    InitialImageCleanupCapacityReservationV1, InitialImageCleanupErrorV1,
    InitialImageCleanupHooksV1, InitialImageCleanupKnownAbsentReservationV1,
    InitialImageCleanupLedgerV1, InitialImagePolicyCleanupKeyV1, InitialImagePolicyReclaimV1,
    InitialImageTargetObservationV1, InitialImageTargetOperationV1, InitialImageTargetReapV1,
};
use crate::spawn_server::namespace_lease::{
    DynamicNamespaceAbortAttemptV1, DynamicNamespaceLeaseV1, NamespaceLeaseErrorV1,
    NamespaceLeaseIdentityV1, reserve_namespace_lease_v1,
};
use crate::{
    ORCH_NODE_DIAGNOSTICS, ORCH_NODE_DISPLAY_CORE, ORCH_NODE_DISPLAY_INTERACTIVE,
    ORCH_NODE_NETWORK, ORCH_NODE_STORAGE, ORCH_NODE_WAYLAND_SESSION, OrchestratorSystem,
    topology_from_toml_str_strict,
};

const DEFAULT_STACK_PAGES_SERVICE: usize = 256;
const DEFAULT_STACK_PAGES_NETWORK_SERVICE: usize = 1024;
const DEFAULT_STACK_PAGES_USER: usize = 256;
const ORCH_BOOT_LOG_LIMIT: u32 = 4;
const EI_CLASS: usize = 4;
const EI_DATA: usize = 5;
const ELFCLASS64: u8 = 2;
const ELFDATA2LSB: u8 = 1;
const ET_EXEC: u16 = 2;
const ET_DYN: u16 = 3;
#[cfg(target_arch = "x86_64")]
const EM_X86_64: u16 = 62;
#[cfg(target_arch = "aarch64")]
const EM_AARCH64: u16 = 183;
const PT_LOAD: u32 = 1;
const PF_X: u32 = 1;
const PF_W: u32 = 2;
const PF_R: u32 = 4;
const KEX_CAS_ROOTFS_DIR: &str = "/var/lib/kagiroi/kex-cas";
const KEX_CAS_TMPFS_DIR: &str = "/tmp/kagiroi/kex-cas";
#[inline(always)]
fn reservation_v1_enabled() -> bool {
    fn parse_flag(raw: Option<&'static str>) -> Option<bool> {
        let v = raw?.trim();
        if v.is_empty() {
            return None;
        }
        if matches!(v, "0" | "off" | "false" | "OFF" | "FALSE") {
            return Some(false);
        }
        if matches!(v, "1" | "on" | "true" | "ON" | "TRUE") {
            return Some(true);
        }
        Some(true)
    }
    if let Some(enabled) = parse_flag(option_env!("KAGIROI_SCHED_RESERVATION_V1")) {
        return enabled;
    }
    if let Some(enabled) = parse_flag(option_env!("SCHED_RESERVATION_V1")) {
        return enabled;
    }
    true
}

#[cfg(all(not(test), target_os = "none", not(feature = "resident-images")))]
macro_rules! include_user_kex {
    ($name:literal) => {
        include_bytes!(concat!(env!("KAGIROI_KEX_DIR"), "/", $name, ".kex"))
    };
}

#[cfg(all(not(test), target_os = "none", feature = "resident-images"))]
macro_rules! include_user_kex {
    ($name:literal) => {{
        const IMAGE: &[u8] = include_bytes!(concat!(env!("KAGIROI_KEX_DIR"), "/", $name, ".kex"));
        // SAFETY: xtask verifies a single R-only package load at a common VA.
        #[unsafe(link_section = ".resident.packages")]
        static FILE: [u8; IMAGE.len()] =
            *include_bytes!(concat!(env!("KAGIROI_KEX_DIR"), "/", $name, ".kex"));
        &FILE
    }};
}

#[cfg(any(test, not(target_os = "none")))]
macro_rules! include_user_kex {
    ($name:literal) => {
        &[]
    };
}

#[cfg(all(feature = "embed-display-kex", target_os = "none", not(test)))]
use orchestratoros_display_kex::DISPLAYOS_KEX;
#[cfg(not(all(feature = "embed-display-kex", target_os = "none", not(test))))]
static DISPLAYOS_KEX: &[u8] = &[];
pub(super) fn compiled_display_image() -> &'static [u8] {
    DISPLAYOS_KEX
}

// The process entry selects its signed image before the service loop starts.
// The recovery entry does not reference the linked DisplayOS payload.
static BOOT_DISPLAY_IMAGE: spin::Once<&'static [u8]> = spin::Once::new();

pub(super) fn bind_display_image(image: &'static [u8]) {
    let bound = *BOOT_DISPLAY_IMAGE.call_once(|| image);
    assert!(core::ptr::eq(bound, image), "display image already bound");
}

fn display_image() -> &'static [u8] {
    BOOT_DISPLAY_IMAGE.get().copied().unwrap_or(&[])
}

static STORAGEOS_KEX: &[u8] = include_user_kex!("storageos");
static NETWORKOS_KEX: &[u8] = include_user_kex!("networkos");
static DIAGNOSTICSOS_KEX: &[u8] = include_user_kex!("diagnosticsos");
#[cfg(all(not(test), target_os = "none", feature = "bignum-release-consumer"))]
static HELLO_WORLD_KEX: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/release-hello.kex"));
#[cfg(not(all(not(test), target_os = "none", feature = "bignum-release-consumer")))]
static HELLO_WORLD_KEX: &[u8] = include_user_kex!("hello_world");
static VIRTIO_GPU_PROBE_KEX: &[u8] = include_user_kex!("virtio_gpu_probe");
static ENDPOINT_MMIO_PROBE_KEX: &[u8] = include_user_kex!("endpoint_mmio_probe");
static PROC_IPC_DEMO_KEX: &[u8] = include_user_kex!("proc_ipc_demo");

/// Select bytes through the actual immutable slice slot in the load image.
/// The storage-image verifier follows this slot into the signed KEX. A
/// normal read can be folded to a pointer/length constant, erasing the
/// linked slot and leaving no way to verify this consumer's selected image.
#[inline]
fn linked_boot_kex(slot: &&'static [u8]) -> &'static [u8] {
    // SAFETY: this is a shared reference to one immutable static slice.
    unsafe { core::ptr::read_volatile(slot) }
}

// The fixed hello-hotload build stages this reference from its validated hello capsule.
// Runtime request bytes must match it exactly before a strict sink is admitted.
#[cfg(all(feature = "hello-hotload", not(test), target_os = "none"))]
static HELLO_HOTLOAD_CANDIDATE_ELF: &[u8] = include_bytes!(concat!(
    env!("KAGIROI_KEX_DIR"),
    "/hello_world.hello_hotload.elf"
));
#[cfg(all(feature = "hello-hotload", any(test, not(target_os = "none"))))]
static HELLO_HOTLOAD_CANDIDATE_ELF: &[u8] = &[];

static STARTED: AtomicBool = AtomicBool::new(false);
static BOOT_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
static BOOTSTRAP_DONE: AtomicBool = AtomicBool::new(false);
static BOOTSTRAP_SEQ: AtomicU64 = AtomicU64::new(1);
static BOOTSTRAP_DISPLAY: AtomicBool = AtomicBool::new(false);
static BOOTSTRAP_STORAGE: AtomicBool = AtomicBool::new(false);
static BOOTSTRAP_NETWORK: AtomicBool = AtomicBool::new(false);
static BOOTSTRAP_DIAG: AtomicBool = AtomicBool::new(false);
static BOOT_AVAILABLE_AFFINITY_MASK: AtomicU64 = AtomicU64::new(0);
static SPAWN_AUTHORITY_LAST_MS: AtomicU64 = AtomicU64::new(0);
const GENERATED_BOOTSTRAP_TOPOLOGY: &str = include_str!("../../../../gen/orch_topology.toml");

const USER_NAMESPACE_REGISTRY_MAX: usize = 32;
const SEEDED_USER_NAMESPACE_IDS: &[u32] = &[spawn_policy::USER_NAMESPACE_OCI_STAGING_ID];

#[derive(Clone, Copy)]
struct BootstrapTarget {
    node: &'static str,
    service_flag: &'static AtomicBool,
    kind: Option<SandboxServiceKind>,
    image: &'static [u8],
    label: &'static str,
}

impl BootstrapTarget {
    fn completed(self) -> bool {
        self.service_flag.load(Ordering::Acquire)
    }

    fn mark_completed(self) {
        self.service_flag.store(true, Ordering::Release);
    }
}

fn bootstrap_target_for_node(node: &str) -> Option<BootstrapTarget> {
    match node {
        ORCH_NODE_STORAGE => Some(BootstrapTarget {
            node: ORCH_NODE_STORAGE,
            service_flag: &BOOTSTRAP_STORAGE,
            kind: Some(SandboxServiceKind::STORAGE),
            image: linked_boot_kex(&STORAGEOS_KEX),
            label: "storageos",
        }),
        ORCH_NODE_DISPLAY_CORE => Some(BootstrapTarget {
            node: ORCH_NODE_DISPLAY_CORE,
            service_flag: &BOOTSTRAP_DISPLAY,
            kind: Some(SandboxServiceKind::DISPLAY),
            image: display_image(),
            label: "displayos",
        }),
        ORCH_NODE_DISPLAY_INTERACTIVE => Some(BootstrapTarget {
            node: ORCH_NODE_DISPLAY_INTERACTIVE,
            service_flag: &BOOTSTRAP_DISPLAY,
            kind: None,
            image: &[],
            label: "displayos",
        }),
        ORCH_NODE_WAYLAND_SESSION => Some(BootstrapTarget {
            node: ORCH_NODE_WAYLAND_SESSION,
            service_flag: &BOOTSTRAP_DISPLAY,
            kind: None,
            image: &[],
            label: "displayos",
        }),
        ORCH_NODE_DIAGNOSTICS => Some(BootstrapTarget {
            node: ORCH_NODE_DIAGNOSTICS,
            service_flag: &BOOTSTRAP_DIAG,
            kind: Some(SandboxServiceKind::DIAGNOSTICS),
            image: linked_boot_kex(&DIAGNOSTICSOS_KEX),
            label: "diagnosticsos",
        }),
        ORCH_NODE_NETWORK => Some(BootstrapTarget {
            node: ORCH_NODE_NETWORK,
            service_flag: &BOOTSTRAP_NETWORK,
            kind: Some(SandboxServiceKind::NETWORK),
            image: linked_boot_kex(&NETWORKOS_KEX),
            label: "networkos",
        }),
        _ => None,
    }
}

fn fallback_bootstrap_targets() -> Vec<BootstrapTarget> {
    vec![
        bootstrap_target_for_node(ORCH_NODE_STORAGE).unwrap(),
        bootstrap_target_for_node(ORCH_NODE_DISPLAY_CORE).unwrap(),
        bootstrap_target_for_node(ORCH_NODE_DISPLAY_INTERACTIVE).unwrap(),
        bootstrap_target_for_node(ORCH_NODE_WAYLAND_SESSION).unwrap(),
        bootstrap_target_for_node(ORCH_NODE_DIAGNOSTICS).unwrap(),
        bootstrap_target_for_node(ORCH_NODE_NETWORK).unwrap(),
    ]
}

fn bootstrap_targets() -> Vec<BootstrapTarget> {
    strict_bootstrap_targets().unwrap_or_else(fallback_bootstrap_targets)
}

fn strict_bootstrap_targets() -> Option<Vec<BootstrapTarget>> {
    strict_bootstrap_targets_with_endpoint_receiver(false, false)
}

fn strict_bootstrap_targets_with_endpoint_receiver(
    for_display: bool,
    for_storage: bool,
) -> Option<Vec<BootstrapTarget>> {
    let Ok(topology) = topology_from_toml_str_strict(GENERATED_BOOTSTRAP_TOPOLOGY) else {
        return None;
    };
    let topology = bootstrap_topology_with_endpoint_receiver(topology, for_display, for_storage)?;
    let Ok(order) = topology.spawn_order() else {
        return None;
    };
    let mut targets = Vec::with_capacity(order.len());
    for node in order {
        if let Some(target) = bootstrap_target_for_node(node.name.as_str()) {
            targets.push(target);
        }
    }
    if targets.is_empty() {
        return None;
    }
    Some(targets)
}

fn bootstrap_topology_with_endpoint_receiver(
    topology: crate::Topology,
    for_display: bool,
    for_storage: bool,
) -> Option<crate::Topology> {
    use crate::topology::{DependencySpec, MilestoneState};
    if !for_display && !for_storage {
        return Some(topology);
    }
    let mut nodes = topology.nodes().to_vec();
    let receiver = nodes
        .iter_mut()
        .find(|node| node.name == ORCH_NODE_DIAGNOSTICS)?;
    if for_storage {
        // This copy is consumed only by spawn_order. The original runtime
        // topology retains the Storage mount milestone dependency.
        receiver
            .depends_on
            .retain(|edge| edge.node != ORCH_NODE_STORAGE || edge.state != MilestoneState::Mount);
    }
    for (required, node_name) in [
        (for_display, ORCH_NODE_DISPLAY_CORE),
        (for_storage, ORCH_NODE_STORAGE),
    ] {
        if !required {
            continue;
        }
        let target = nodes.iter_mut().find(|node| node.name == node_name)?;
        if !target
            .depends_on
            .iter()
            .any(|edge| edge.node == ORCH_NODE_DIAGNOSTICS)
        {
            target.depends_on.push(DependencySpec {
                node: ORCH_NODE_DIAGNOSTICS.into(),
                state: MilestoneState::ColdBoot,
                timeout_ms: None,
                backoff_ms: None,
            });
        }
    }
    crate::Topology::new(nodes).ok()
}

#[cfg(test)]
mod input_receiver_order_tests {
    use super::*;
    use crate::Topology;
    use crate::topology::{DependencySpec, MilestoneState, NodeSpec};
    fn dependency(name: &str) -> DependencySpec {
        DependencySpec {
            node: name.into(),
            state: MilestoneState::ColdBoot,
            timeout_ms: None,
            backoff_ms: None,
        }
    }
    #[test]
    fn receiver_dependency_preserves_original_edges_and_rejects_a_cycle() {
        let storage = NodeSpec::basic(ORCH_NODE_STORAGE, "storage", 10);
        let display = NodeSpec::basic(ORCH_NODE_DISPLAY_CORE, "display", 20);
        let mut diag = NodeSpec::basic(ORCH_NODE_DIAGNOSTICS, "diagnostics", 25);
        diag.depends_on.push(dependency(ORCH_NODE_STORAGE));
        let base = Topology::new(vec![storage.clone(), display.clone(), diag.clone()]).unwrap();
        let same = bootstrap_topology_with_endpoint_receiver(base.clone(), false, false).unwrap();
        assert_eq!(same, base);
        let ordered = bootstrap_topology_with_endpoint_receiver(base, true, false).unwrap();
        let names: Vec<_> = ordered
            .spawn_order()
            .unwrap()
            .iter()
            .map(|n| n.name.as_str())
            .collect();
        assert_eq!(
            names,
            vec![
                ORCH_NODE_STORAGE,
                ORCH_NODE_DIAGNOSTICS,
                ORCH_NODE_DISPLAY_CORE
            ]
        );
        assert!(
            ordered
                .nodes()
                .iter()
                .find(|n| n.name == ORCH_NODE_DIAGNOSTICS)
                .unwrap()
                .depends_on
                .iter()
                .any(|d| d.node == ORCH_NODE_STORAGE)
        );
        diag.depends_on.push(dependency(ORCH_NODE_DISPLAY_CORE));
        assert!(
            bootstrap_topology_with_endpoint_receiver(
                Topology::new(vec![storage, display.clone(), diag]).unwrap(),
                true,
                false,
            )
            .is_none()
        );
        assert!(
            bootstrap_topology_with_endpoint_receiver(
                Topology::new(vec![display]).unwrap(),
                true,
                false,
            )
            .is_none()
        );
    }

    #[test]
    fn discovered_storage_starts_the_receiver_before_its_own_creation() {
        let base = topology_from_toml_str_strict(GENERATED_BOOTSTRAP_TOPOLOGY).unwrap();
        let ordered = bootstrap_topology_with_endpoint_receiver(base.clone(), true, true).unwrap();
        let order = ordered.spawn_order().unwrap();
        let index = |name| order.iter().position(|node| node.name == name).unwrap();
        assert!(index(ORCH_NODE_DIAGNOSTICS) < index(ORCH_NODE_STORAGE));
        assert!(index(ORCH_NODE_DIAGNOSTICS) < index(ORCH_NODE_DISPLAY_CORE));

        let diagnostics = base
            .nodes()
            .iter()
            .find(|node| node.name == ORCH_NODE_DIAGNOSTICS);
        assert!(
            diagnostics.unwrap().depends_on.iter().any(|edge| {
                edge.node == ORCH_NODE_STORAGE && edge.state == MilestoneState::Mount
            })
        );
    }
}

struct UserNamespaceRegistry {
    ids: [u32; USER_NAMESPACE_REGISTRY_MAX],
    len: usize,
}

impl UserNamespaceRegistry {
    const fn new() -> Self {
        let mut ids = [0; USER_NAMESPACE_REGISTRY_MAX];
        let mut len = 0usize;
        while len < SEEDED_USER_NAMESPACE_IDS.len() && len < USER_NAMESPACE_REGISTRY_MAX {
            ids[len] = SEEDED_USER_NAMESPACE_IDS[len];
            len += 1;
        }
        Self { ids, len }
    }

    fn record(&mut self, ns: NamespaceId) {
        let raw = ns.raw();
        if raw == NamespaceId::root().raw() || ns.is_unbound() {
            return;
        }
        if self.ids[..self.len].contains(&raw) {
            return;
        }
        if self.len < self.ids.len() {
            self.ids[self.len] = raw;
            self.len += 1;
        } else {
            let idx = (raw as usize) % self.ids.len();
            self.ids[idx] = raw;
        }
    }

    fn contains(&self, ns: NamespaceId) -> bool {
        let raw = ns.raw();
        self.ids[..self.len].contains(&raw)
    }
}

static USER_NAMESPACE_REGISTRY: Mutex<UserNamespaceRegistry> =
    Mutex::new(UserNamespaceRegistry::new());

fn record_user_namespace(ns: NamespaceId) {
    USER_NAMESPACE_REGISTRY.lock().record(ns);
}

fn known_user_namespace(ns: NamespaceId) -> bool {
    USER_NAMESPACE_REGISTRY.lock().contains(ns)
}

fn bootstrap_diag_enabled() -> bool {
    fn parse(raw: Option<&'static str>) -> Option<bool> {
        let v = raw?.trim();
        if v.is_empty() {
            return None;
        }
        if matches!(v, "0" | "off" | "false" | "OFF" | "FALSE") {
            return Some(false);
        }
        if matches!(v, "1" | "on" | "true" | "ON" | "TRUE") {
            return Some(true);
        }
        Some(false)
    }
    // DiagnosticsOS is the canonical owner for RemoteOps/diagnostics duties.
    // Keep bootstrap enabled by default and allow explicit opt-out only.
    parse(option_env!("KAGIROI_BOOTSTRAP_DIAGNOSTICS")).unwrap_or(true)
}

fn bootstrap_network_enabled() -> bool {
    fn parse(raw: Option<&'static str>) -> Option<bool> {
        let v = raw?.trim();
        if v.is_empty() {
            return None;
        }
        if matches!(v, "0" | "off" | "false" | "OFF" | "FALSE") {
            return Some(false);
        }
        if matches!(v, "1" | "on" | "true" | "ON" | "TRUE") {
            return Some(true);
        }
        Some(false)
    }
    // NetworkOS bootstrap stays enabled by default and can be explicitly deferred per lane.
    parse(option_env!("KAGIROI_BOOTSTRAP_NETWORK")).unwrap_or(true)
}

#[inline(always)]
fn diagnostics_remoteops_boost_enabled() -> bool {
    fn parse(raw: Option<&'static str>) -> Option<bool> {
        let v = raw?.trim();
        if v.is_empty() {
            return None;
        }
        if matches!(v, "0" | "off" | "false" | "OFF" | "FALSE") {
            return Some(false);
        }
        if matches!(v, "1" | "on" | "true" | "ON" | "TRUE") {
            return Some(true);
        }
        Some(true)
    }
    #[cfg(target_arch = "aarch64")]
    let default_enabled = true;
    #[cfg(not(target_arch = "aarch64"))]
    let default_enabled = false;
    parse(option_env!("KAGIROI_REMOTEOPS_BOOST_DIAGNOSTICS")).unwrap_or(default_enabled)
}

static SPAWN_AUTHORITY_SYS: Mutex<Option<OrchestratorSystem>> = Mutex::new(None);
#[cfg(test)]
static SPAWN_AUTHORITY_TEST_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SpawnFlavor {
    UserPosix,
    UserWindows,
    Storage,
    Network,
    Diagnostics,
    Display,
    AgentWorkspaceBroker,
}

impl SpawnFlavor {
    fn label(self) -> &'static str {
        match self {
            SpawnFlavor::UserPosix => "user",
            SpawnFlavor::UserWindows => "win",
            SpawnFlavor::Storage => "storage",
            SpawnFlavor::Network => "network",
            SpawnFlavor::Diagnostics => "diagnostics",
            SpawnFlavor::Display => "display",
            SpawnFlavor::AgentWorkspaceBroker => "agentworkspaceos_broker",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SpawnWarmupMode {
    HintOnly { repeats: usize },
    HandoffOnce,
}

const NETWORK_SPAWN_WARMUP_STEPS: usize = 16;

fn spawn_warmup_mode(flavor: SpawnFlavor) -> SpawnWarmupMode {
    if matches!(flavor, SpawnFlavor::Network) {
        SpawnWarmupMode::HintOnly {
            repeats: NETWORK_SPAWN_WARMUP_STEPS,
        }
    } else {
        SpawnWarmupMode::HandoffOnce
    }
}

fn sched_hint_spawn_target(pid: u32) {
    let _ = kagiroi_rt::process::sched_ready_hint(pid);
}

fn hint_spawn_target_ready(flavor: SpawnFlavor, pid: u32) {
    if pid == 0 {
        return;
    }
    sched_hint_spawn_target(pid);
    match spawn_warmup_mode(flavor) {
        SpawnWarmupMode::HintOnly { repeats } => {
            for _ in 0..repeats {
                sched_hint_spawn_target(pid);
            }
        }
        SpawnWarmupMode::HandoffOnce => {}
    }
}

fn blocking_bootstrap_spawn_handoff_once(flavor: SpawnFlavor, pid: u32) {
    // Phase 8 boundary: only synchronous bootstrap keeps the legacy bounded
    // handoff so early service progress and reservation gating stay unchanged.
    if let Err(err) = kagiroi_rt::process::sched_handoff_to(pid, 1) {
        serial_println!(
            "[ORCH][SPAWN] bootstrap handoff err pid={} flavor={} err={:?}",
            pid,
            flavor.label(),
            err
        );
    }
}

fn warmup_bootstrap_spawn_target(flavor: SpawnFlavor, pid: u32) {
    if pid == 0 {
        return;
    }
    hint_spawn_target_ready(flavor, pid);
    if matches!(spawn_warmup_mode(flavor), SpawnWarmupMode::HandoffOnce) {
        blocking_bootstrap_spawn_handoff_once(flavor, pid);
    }
}

fn warmup_spawn_response(flavor: SpawnFlavor, packet: &SpawnResponsePacket) {
    let resp: SpawnResponseV2 = unsafe { read_unaligned(&packet.payload, 0) };
    if resp.status == SPAWN_RESP_STATUS_OK && resp.pid != 0 {
        hint_spawn_target_ready(flavor, resp.pid);
    }
}


fn authority_node_for_flavor(flavor: SpawnFlavor) -> Option<&'static str> {
    match flavor {
        SpawnFlavor::Storage => Some(ORCH_NODE_STORAGE),
        SpawnFlavor::Network => Some(ORCH_NODE_NETWORK),
        SpawnFlavor::Diagnostics => Some(ORCH_NODE_DIAGNOSTICS),
        SpawnFlavor::Display => Some(ORCH_NODE_DISPLAY_CORE),
        SpawnFlavor::UserPosix | SpawnFlavor::UserWindows | SpawnFlavor::AgentWorkspaceBroker => {
            None
        }
    }
}

fn authority_node_from_control(node: u32) -> Option<&'static str> {
    match node {
        abi::spawn::SPAWN_CTRL_NODE_STORAGE => Some(ORCH_NODE_STORAGE),
        abi::spawn::SPAWN_CTRL_NODE_DISPLAY_CORE => Some(ORCH_NODE_DISPLAY_CORE),
        abi::spawn::SPAWN_CTRL_NODE_DISPLAY_INTERACTIVE => Some(ORCH_NODE_DISPLAY_INTERACTIVE),
        abi::spawn::SPAWN_CTRL_NODE_WAYLAND_SESSION => Some(ORCH_NODE_WAYLAND_SESSION),
        abi::spawn::SPAWN_CTRL_NODE_NETWORK => Some(ORCH_NODE_NETWORK),
        abi::spawn::SPAWN_CTRL_NODE_DIAGNOSTICS => Some(ORCH_NODE_DIAGNOSTICS),
        _ => None,
    }
}

fn build_spawn_authority_system() -> Result<OrchestratorSystem, &'static str> {
    let topo = topology_from_toml_str_strict(GENERATED_BOOTSTRAP_TOPOLOGY)
        .map_err(|_| "topology_parse_failed")?;
    OrchestratorSystem::new(topo).map_err(|_| "system_init_failed")
}

fn with_spawn_authority_system<T>(
    f: impl FnOnce(&mut OrchestratorSystem) -> T,
) -> Result<T, &'static str> {
    let mut guard = SPAWN_AUTHORITY_SYS.lock();
    if guard.is_none() {
        *guard = Some(build_spawn_authority_system()?);
    }
    Ok(f(guard.as_mut().expect("spawn authority just initialized")))
}

fn record_spawn_success_authority(
    flavor: SpawnFlavor,
    pid: u32,
    namespace: NamespaceConfig,
) -> Result<(), &'static str> {
    let Some(node) = authority_node_for_flavor(flavor) else {
        return Ok(());
    };
    match with_spawn_authority_system(|sys| {
        sys.mark_spawned_with_pid(node, pid)
            .map_err(|_| "planner_error")?;
        sys.record_service_namespace(node, namespace)
            .map_err(|_| "registry_namespace_commit_failed")?;
        if !sys.is_spawned(node)
            || sys.service_record(node).and_then(|record| record.pid) != Some(pid)
        {
            return Err("registry_exact_pid_commit_failed");
        }
        Ok::<(), &'static str>(())
    }) {
        Ok(Ok(())) => Ok(()),
        Ok(Err(reason)) | Err(reason) => {
            serial_println!(
                "[ORCH][AUTH] spawn_success commit unavailable node={} pid={} reason={}",
                node,
                pid,
                reason
            );
            Err(reason)
        }
    }
}

fn record_spawned_authority_node(node: &str, pid: u32) -> Result<(), &'static str> {
    match with_spawn_authority_system(|sys| {
        sys.mark_spawned_with_pid(node, pid)?;
        Ok::<(), crate::PlannerError>(())
    }) {
        Ok(Ok(())) => Ok(()),
        Ok(Err(err)) => {
            serial_println!(
                "[ORCH][AUTH] mark_spawned update failed node={} pid={} err={:?}",
                node,
                pid,
                err
            );
            Err("planner_error")
        }
        Err(reason) => {
            serial_println!(
                "[ORCH][AUTH] mark_spawned authority unavailable node={} pid={} reason={}",
                node,
                pid,
                reason
            );
            Err(reason)
        }
    }
}

fn rollback_spawn_success_authority(flavor: SpawnFlavor, pid: u32) -> bool {
    let Some(node) = authority_node_for_flavor(flavor) else {
        return true;
    };
    with_spawn_authority_system(|sys| sys.rollback_spawned_with_pid(node, pid)).unwrap_or(false)
}

fn record_control_mark_spawned(node: u32, pid: u32) -> Result<(), &'static str> {
    let node = authority_node_from_control(node).ok_or("unknown_node")?;
    record_spawned_authority_node(node, pid)
}

fn control_now_ms(req: &abi::spawn::SpawnControlRequestV1) -> u64 {
    let req_now_ms = ((req.reserved1 as u64) << 32) | (req.reserved0 as u64);
    let last = SPAWN_AUTHORITY_LAST_MS.load(Ordering::Acquire);
    let next = req_now_ms.max(last);
    SPAWN_AUTHORITY_LAST_MS.store(next, Ordering::Release);
    next
}

fn record_control_heartbeat(node: u32, now_ms: u64) -> Result<(), &'static str> {
    let node = authority_node_from_control(node).ok_or("unknown_node")?;
    match with_spawn_authority_system(|sys| sys.heartbeat(node, now_ms)) {
        Ok(_) => Ok(()),
        Err(reason) => {
            serial_println!(
                "[ORCH][AUTH] heartbeat authority unavailable node={} now_ms={} reason={}",
                node,
                now_ms,
                reason
            );
            Err(reason)
        }
    }
}

fn control_failure_stage(raw: u32) -> Option<crate::FailureStage> {
    match raw {
        0 => Some(crate::FailureStage::Identify),
        1 => Some(crate::FailureStage::Mount),
        2 => Some(crate::FailureStage::Swaptest),
        3 => Some(crate::FailureStage::LinuxCompatServer),
        4 => Some(crate::FailureStage::Unknown),
        _ => None,
    }
}

fn control_storage_phase(raw: u32) -> Option<crate::StoragePhase> {
    match raw {
        0 => Some(crate::StoragePhase::Idle),
        1 => Some(crate::StoragePhase::WaitNamespace),
        2 => Some(crate::StoragePhase::Grant),
        3 => Some(crate::StoragePhase::Identify),
        4 => Some(crate::StoragePhase::IdentifyWait),
        5 => Some(crate::StoragePhase::IdentifyBackoff),
        6 => Some(crate::StoragePhase::Mount),
        _ => None,
    }
}

fn record_control_orch_event(req: &abi::spawn::SpawnControlRequestV1) -> Result<(), &'static str> {
    let now_ms = control_now_ms(req);
    let reason = match req.node {
        abi::spawn::SPAWN_CTRL_EVENT_STORAGE_PHASE => "spawn_authority_storage_phase",
        abi::spawn::SPAWN_CTRL_EVENT_STORAGE_READY => "spawn_authority_storage_ready",
        abi::spawn::SPAWN_CTRL_EVENT_IDENTIFY_COMPLETE => "spawn_authority_identify_complete",
        abi::spawn::SPAWN_CTRL_EVENT_MOUNT_COMPLETE => "spawn_authority_mount_complete",
        abi::spawn::SPAWN_CTRL_EVENT_RUNTIME_UNLOCKED => "spawn_authority_runtime_unlocked",
        abi::spawn::SPAWN_CTRL_EVENT_FAILURE => "spawn_authority_failure",
        abi::spawn::SPAWN_CTRL_EVENT_RECOVERY_START => "spawn_authority_recovery_start",
        abi::spawn::SPAWN_CTRL_EVENT_RECOVERY_COMPLETE => "spawn_authority_recovery_complete",
        _ => return Err("unknown_event"),
    };
    with_spawn_authority_system(|sys| match req.node {
        abi::spawn::SPAWN_CTRL_EVENT_STORAGE_PHASE => {
            let phase = control_storage_phase(req.pid).ok_or("bad_storage_phase")?;
            let _ = sys.record_storage_phase_timed(reason, phase, Some(now_ms));
            Ok::<(), &'static str>(())
        }
        abi::spawn::SPAWN_CTRL_EVENT_STORAGE_READY => {
            let _ =
                sys.apply_event_timed(reason, crate::OrchestratorEvent::StorageReady, Some(now_ms));
            Ok(())
        }
        abi::spawn::SPAWN_CTRL_EVENT_IDENTIFY_COMPLETE => {
            let _ = sys.apply_event_timed(
                reason,
                crate::OrchestratorEvent::IdentifyComplete {
                    seq: 0,
                    status: req.pid as u16,
                },
                Some(now_ms),
            );
            Ok(())
        }
        abi::spawn::SPAWN_CTRL_EVENT_MOUNT_COMPLETE => {
            let _ = sys.apply_event_timed(
                reason,
                crate::OrchestratorEvent::MountComplete,
                Some(now_ms),
            );
            Ok(())
        }
        abi::spawn::SPAWN_CTRL_EVENT_RUNTIME_UNLOCKED => {
            let _ = sys.apply_event_timed(
                reason,
                crate::OrchestratorEvent::RuntimeUnlocked,
                Some(now_ms),
            );
            Ok(())
        }
        abi::spawn::SPAWN_CTRL_EVENT_FAILURE => {
            let stage = control_failure_stage(req.pid).ok_or("bad_failure_stage")?;
            let _ = sys.apply_event_timed(
                reason,
                crate::OrchestratorEvent::Failure { stage },
                Some(now_ms),
            );
            Ok(())
        }
        abi::spawn::SPAWN_CTRL_EVENT_RECOVERY_START => {
            let _ = sys.apply_event_timed(
                reason,
                crate::OrchestratorEvent::RecoveryStart,
                Some(now_ms),
            );
            Ok(())
        }
        abi::spawn::SPAWN_CTRL_EVENT_RECOVERY_COMPLETE => {
            let _ = sys.apply_event_timed(
                reason,
                crate::OrchestratorEvent::RecoveryComplete,
                Some(now_ms),
            );
            Ok(())
        }
        _ => Err("unknown_event"),
    })?
}

fn authority_now_ms() -> u64 {
    let last = SPAWN_AUTHORITY_LAST_MS.load(Ordering::Acquire);
    let next = if let Some(tel) = ioos::sched::telemetry_snapshot() {
        let sched_hz = if cfg!(target_arch = "aarch64") {
            1000
        } else {
            100
        };
        let ms = tel
            .scheduler_ticks
            .saturating_mul(1000)
            .saturating_div(sched_hz.max(1));
        ms.max(last)
    } else {
        last
    };
    SPAWN_AUTHORITY_LAST_MS.store(next, Ordering::Release);
    next
}

fn spawn_authority_tick(now_ms: u64) {
    let Ok((state, failure_stage, degraded_count, action)) =
        with_spawn_authority_system(|sys| {
            let degraded = if matches!(
                sys.state(),
                crate::OrchestratorState::Degraded | crate::OrchestratorState::Recovery
            ) {
                Vec::new()
            } else {
                sys.health_tick(now_ms)
            };
            if !degraded.is_empty() {
                let _ = sys.apply_event_timed(
                    "spawn_authority_health_timeout",
                    crate::OrchestratorEvent::Failure {
                        stage: crate::FailureStage::Unknown,
                    },
                    Some(now_ms),
                );
            }
            let action = sys.recovery_action_with(now_ms, |_| true);
            if let Some(event) = action {
                let reason = match event {
                    crate::OrchestratorEvent::RecoveryStart => "spawn_authority_recovery_start",
                    crate::OrchestratorEvent::RecoveryComplete => {
                        "spawn_authority_recovery_complete"
                    }
                    _ => "spawn_authority_recovery",
                };
                let _ = sys.apply_event_timed(reason, event, Some(now_ms));
            }
            (
                sys.state(),
                sys.failure_stage(),
                degraded.len(),
                action,
            )
        })
    else {
        return;
    };
    if degraded_count != 0 || action.is_some() {
        serial_println!(
            "[ORCH][AUTH] tick now_ms={} state={:?} failure={:?} degraded={} action={:?}",
            now_ms,
            state,
            failure_stage,
            degraded_count,
            action
        );
    }
}

#[cfg(test)]
fn reset_spawn_authority_for_tests() {
    *SPAWN_AUTHORITY_SYS.lock() = None;
    SPAWN_AUTHORITY_LAST_MS.store(0, Ordering::Release);
}

#[cfg(test)]
fn lock_spawn_authority_for_tests() -> spin::MutexGuard<'static, ()> {
    let guard = SPAWN_AUTHORITY_TEST_LOCK.lock();
    reset_spawn_authority_for_tests();
    guard
}

#[cfg(test)]
fn spawn_authority_service_record(name: &str) -> Option<crate::ServiceRecord> {
    with_spawn_authority_system(|sys| sys.service_record(name).cloned())
        .ok()
        .flatten()
}

fn pick_nth_core_mask(mask: u64, n: usize) -> u64 {
    if mask == 0 {
        return 0;
    }
    let mut idx = 0usize;
    for bit in 0..64 {
        if (mask & (1u64 << bit)) != 0 {
            if idx == n {
                return 1u64 << bit;
            }
            idx = idx.saturating_add(1);
        }
    }
    0
}

fn default_affinity_mask() -> u64 {
    let cached = BOOT_AVAILABLE_AFFINITY_MASK.load(Ordering::Acquire);
    if cached != 0 {
        cached
    } else {
        libos_common::scheduler::default_affinity_mask()
    }
}

fn capture_boot_affinity_mask() -> u64 {
    let observed = normalize_affinity_mask(libos_common::scheduler::default_affinity_mask());
    let previous = BOOT_AVAILABLE_AFFINITY_MASK.load(Ordering::Acquire);
    if previous == 0
        && BOOT_AVAILABLE_AFFINITY_MASK
            .compare_exchange(0, observed, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    {
        return observed;
    }
    let merged = BOOT_AVAILABLE_AFFINITY_MASK.load(Ordering::Acquire) | observed;
    BOOT_AVAILABLE_AFFINITY_MASK.store(merged, Ordering::Release);
    merged
}

fn normalize_affinity_mask(mask: u64) -> u64 {
    if mask != 0 { mask } else { 1 }
}

fn is_single_core_mask(mask: u64) -> bool {
    normalize_affinity_mask(mask).count_ones() <= 1
}

fn display_core_mask(available: u64) -> u64 {
    let available = normalize_affinity_mask(available);
    let primary = pick_nth_core_mask(available, 0);
    let secondary = pick_nth_core_mask(available, 1);
    let mask = if primary != 0 {
        if secondary != 0 {
            primary | secondary
        } else {
            primary
        }
    } else {
        available
    };
    if mask != 0 { mask } else { available }
}

fn core_mask_for_flavor(flavor: SpawnFlavor, available: u64) -> u64 {
    let available = normalize_affinity_mask(available);
    let primary = pick_nth_core_mask(available, 0);
    let non_primary = if primary != 0 {
        available & !primary
    } else {
        available
    };
    let mask = match flavor {
        SpawnFlavor::Display => display_core_mask(available),
        SpawnFlavor::Storage => {
            let preferred = pick_nth_core_mask(available, 3)
                | pick_nth_core_mask(available, 2)
                | pick_nth_core_mask(available, 1);
            let selected = if preferred != 0 {
                preferred
            } else if non_primary != 0 {
                non_primary
            } else {
                available
            };
            #[cfg(target_arch = "aarch64")]
            {
                // aarch64/HVF では実行可能 core 判定が過大になるケースがあり、
                // primary を外した reservation だと StorageOS が進行不能になる。
                // Storage bootstrap の identify completion が返るよう primary を残す。
                selected | primary
            }
            #[cfg(not(target_arch = "aarch64"))]
            {
                selected
            }
        }
        SpawnFlavor::Network => {
            // NetworkOS services socket RPC for every Linux user thread.  If
            // user tasks can run on a core that NetworkOS cannot run on, a
            // blocked send/recv handoff falls back to the generic run queue and
            // can miss short resolver deadlines.  Keep the resource policy in
            // OrchestratorOS, but make the service affinity cover all online
            // cores so same-core service handoff remains valid.
            available
        }
        SpawnFlavor::Diagnostics => {
            if diagnostics_remoteops_boost_enabled() {
                // RemoteOps 経路の import/query 詰まり回避を優先し、
                // diagnostics を全 online core で実行可能にする。
                return available;
            }
            // Display の primary/secondary を避け、background 診断処理は残り core に寄せる。
            let display_mask = display_core_mask(available);
            let background_mask = available & !display_mask;
            let selected = if background_mask != 0 {
                background_mask
            } else if non_primary != 0 {
                non_primary
            } else {
                available
            };
            #[cfg(target_arch = "aarch64")]
            {
                // aarch64 では fixed PID サービス(1..=5)の affinity が table 外になりやすく、
                // reservation の core_mask だけで実行可能性が決まる。HVF/bring-up 条件で
                // online mask が過大な場合に Diagnostics が完全停止しないよう primary を残す。
                selected | primary
            }
            #[cfg(not(target_arch = "aarch64"))]
            {
                selected
            }
        }
        SpawnFlavor::UserPosix | SpawnFlavor::UserWindows | SpawnFlavor::AgentWorkspaceBroker => {
            let selected = if non_primary != 0 {
                non_primary
            } else {
                available
            };
            #[cfg(target_arch = "aarch64")]
            {
                // HVF/bring-up 条件では secondary core が実行不可でも online と判定される
                // ケースがあるため、user runtime は primary を常に許可して進行不能を防ぐ。
                selected | primary
            }
            #[cfg(not(target_arch = "aarch64"))]
            {
                selected
            }
        }
    };
    if mask != 0 { mask } else { available }
}

fn storage_multicore_budget_ns(profile: Option<&str>) -> u64 {
    // The cold image builder continuously forwards compiler I/O to StorageOS.
    // Its dedicated mount and boot profile need a larger slice than desktop
    // storage. Keep the existing period and allow the rest of the CPU to run
    // other work when the provider sleeps.
    if profile == Some("self-host-image-volume") {
        8_000_000
    } else {
        2_000_000
    }
}

fn reservation_spec_for_flavor(
    flavor: SpawnFlavor,
    core_mask: u64,
    single_core: bool,
) -> Option<SchedReservationV1> {
    if core_mask == 0 {
        return None;
    }
    let (period_ns, budget_ns, flags) = if single_core {
        match flavor {
            SpawnFlavor::Display => (16_666_666u64, 10_000_000u64, 0),
            SpawnFlavor::Storage => (20_000_000u64, 1_000_000u64, SCHED_RES_FLAG_BEST_EFFORT),
            SpawnFlavor::Network => (20_000_000u64, 1_000_000u64, SCHED_RES_FLAG_BEST_EFFORT),
            SpawnFlavor::Diagnostics => {
                if diagnostics_remoteops_boost_enabled() {
                    (20_000_000u64, 2_000_000u64, SCHED_RES_FLAG_BEST_EFFORT)
                } else {
                    (50_000_000u64, 500_000u64, SCHED_RES_FLAG_BEST_EFFORT)
                }
            }
            // The share a user program's first thread asks for on the one
            // core. It is not a ceiling: that thread alone would wait out
            // each period while its other threads, which carry no
            // reservation, and an idle core were free to run.
            SpawnFlavor::UserPosix
            | SpawnFlavor::UserWindows
            | SpawnFlavor::AgentWorkspaceBroker => {
                (20_000_000u64, 8_000_000u64, SCHED_RES_FLAG_BEST_EFFORT)
            }
        }
    } else {
        match flavor {
            SpawnFlavor::Display => (16_666_666, 10_000_000, 0),
            SpawnFlavor::Storage => {
                let profile = if cfg!(all(target_arch = "aarch64", target_os = "none")) {
                    option_env!("STORAGEOS_FEATURES")
                } else {
                    None
                };
                (10_000_000, storage_multicore_budget_ns(profile), 0)
            }
            SpawnFlavor::Network => (10_000_000u64, 4_000_000u64, 0),
            SpawnFlavor::Diagnostics => {
                if diagnostics_remoteops_boost_enabled() {
                    (10_000_000u64, 2_000_000u64, 0)
                } else {
                    (20_000_000u64, 1_000_000u64, SCHED_RES_FLAG_BEST_EFFORT)
                }
            }
            SpawnFlavor::UserPosix
            | SpawnFlavor::UserWindows
            | SpawnFlavor::AgentWorkspaceBroker => (10_000_000u64, 4_000_000u64, 0),
        }
    };
    Some(SchedReservationV1 {
        version: RESERVATION_VERSION_V1,
        flags,
        period_ns,
        budget_ns,
        deadline_ns: 0,
        core_mask,
    })
}

fn qos_profile_for_flavor(flavor: SpawnFlavor, core_mask: u64, single_core: bool) -> QosProfileV1 {
    let (class, latency_budget_ms, reclaim_protect) = match flavor {
        SpawnFlavor::Display => (QosClassV1::LatencyCritical, 12, true),
        SpawnFlavor::Storage => (QosClassV1::Interactive, 18, false),
        SpawnFlavor::Network => (QosClassV1::Interactive, 20, false),
        SpawnFlavor::Diagnostics => {
            if diagnostics_remoteops_boost_enabled() {
                (QosClassV1::Interactive, 24, false)
            } else {
                (QosClassV1::Background, 80, false)
            }
        }
        SpawnFlavor::UserPosix | SpawnFlavor::UserWindows | SpawnFlavor::AgentWorkspaceBroker => {
            (QosClassV1::Interactive, 16, false)
        }
    };
    let reservation_hint =
        reservation_spec_for_flavor(flavor, core_mask, single_core).map(|spec| {
            QosReservationHintV1 {
                period_ns: spec.period_ns,
                budget_ns: spec.budget_ns,
                flags: spec.flags,
            }
        });
    QosProfileV1 {
        class,
        latency_budget_ms,
        affinity_mask: core_mask,
        reservation_hint,
        reclaim_protect,
    }
}

#[must_use = "QoS publication receipt must be consumed with scheduler activation"]
struct SpawnInitialImageQosReceiptV1 {
    pid: u32,
}

fn maybe_apply_qos_for_pid(
    flavor: SpawnFlavor,
    pid: u32,
) -> libos_common::Result<SpawnInitialImageQosReceiptV1> {
    let available = normalize_affinity_mask(default_affinity_mask());
    let single_core = is_single_core_mask(available);
    let core_mask = core_mask_for_flavor(flavor, available);
    if flavor == SpawnFlavor::Diagnostics {
        let boost = diagnostics_remoteops_boost_enabled();
        serial_println!(
            "[ORCH][QOS] diagnostics boost flag={} pid={} env=KAGIROI_REMOTEOPS_BOOST_DIAGNOSTICS",
            boost as u8,
            pid
        );
        if boost {
            serial_println!(
                "[ORCH][QOS] diagnostics boost enabled pid={} env=KAGIROI_REMOTEOPS_BOOST_DIAGNOSTICS",
                pid
            );
        }
    }
    let profile = qos_profile_for_flavor(flavor, core_mask, single_core);
    match libos_common::scheduler::apply_qos_profile(Some(pid), &profile) {
        Ok(applied) => {
            serial_println!(
                "[ORCH][QOS] applied flavor={} pid={} class={:?} mask=0x{:x} slice={} nice={} prio={} protect={}",
                flavor.label(),
                pid,
                applied.class,
                applied.applied_affinity_mask,
                applied.base_timeslice_ticks,
                applied.nice,
                applied.priority,
                applied.reclaim_protect
            );
        }
        Err(err) => {
            serial_println!(
                "[ORCH][QOS] apply failed flavor={} pid={} err={:?}",
                flavor.label(),
                pid,
                err
            );
            return Err(err);
        }
    }
    // Phase 8: the reservation gate is still evaluated by the synchronous
    // bootstrap handoff; non-blocking spawn responses only publish ready hints.
    maybe_attach_reservation_for_pid(flavor, pid)?;
    Ok(SpawnInitialImageQosReceiptV1 { pid })
}

const ORCHESTRATOR_SCHED_RESERVATION_POOL_CAPACITY_V1: usize = 32;

static ORCHESTRATOR_SCHED_RESERVATION_POOL_V1: sched_reservation_pool_v1::SchedReservationPoolV1<
    ORCHESTRATOR_SCHED_RESERVATION_POOL_CAPACITY_V1,
> = sched_reservation_pool_v1::SchedReservationPoolV1::new();

struct KernelSchedReservationPoolHooksV1;

impl sched_reservation_pool_v1::SchedReservationPoolHooksV1 for KernelSchedReservationPoolHooksV1 {
    type CreateError = libos_common::Error;
    type StatsError = libos_common::Error;
    type AttachError = libos_common::Error;

    fn create(
        &self,
        canonical_spec: &SchedReservationV1,
    ) -> core::result::Result<Capability, Self::CreateError> {
        sys_sched_reservation_create(canonical_spec)
    }

    fn stats(
        &self,
        capability: &Capability,
    ) -> core::result::Result<abi::sched::SchedReservationStatsV1, Self::StatsError> {
        sys_sched_reservation_stats(capability)
    }

    fn attach(
        &self,
        capability: &Capability,
        pid: u32,
    ) -> core::result::Result<
        sched_reservation_pool_v1::SchedReservationAttachOutcomeV1,
        Self::AttachError,
    > {
        match sys_sched_reservation_attach_typed(capability, pid)? {
            SchedReservationAttachStatusV1::Attached => {
                Ok(sched_reservation_pool_v1::SchedReservationAttachOutcomeV1::Attached)
            }
            SchedReservationAttachStatusV1::Busy => {
                Ok(sched_reservation_pool_v1::SchedReservationAttachOutcomeV1::Busy)
            }
        }
    }
}

fn maybe_apply_qos_self(pid: u32) {
    let available = normalize_affinity_mask(default_affinity_mask());
    let single_core = is_single_core_mask(available);
    let secondary = pick_nth_core_mask(available, 1);
    let primary = pick_nth_core_mask(available, 0);
    let mut mask = if secondary != 0 {
        secondary
    } else if primary != 0 {
        primary
    } else {
        available
    };
    if mask == 0 {
        mask = 1;
    }

    let (res_period_ns, res_budget_ns, res_flags) = if single_core {
        (20_000_000u64, 800_000u64, SCHED_RES_FLAG_BEST_EFFORT)
    } else {
        (10_000_000u64, 2_000_000u64, 0u32)
    };

    let profile = QosProfileV1 {
        class: QosClassV1::Interactive,
        latency_budget_ms: 24,
        affinity_mask: mask,
        reservation_hint: Some(QosReservationHintV1 {
            period_ns: res_period_ns,
            budget_ns: res_budget_ns,
            flags: res_flags,
        }),
        reclaim_protect: true,
    };
    let applied = libos_common::scheduler::apply_qos_profile(None, &profile)
        .or_else(|_| libos_common::scheduler::apply_qos_profile(Some(pid), &profile));
    match applied {
        Ok(applied) => {
            serial_println!(
                "[ORCH][QOS] self applied pid={} class={:?} mask=0x{:x} slice={} nice={} prio={} protect={}",
                pid,
                applied.class,
                applied.applied_affinity_mask,
                applied.base_timeslice_ticks,
                applied.nice,
                applied.priority,
                applied.reclaim_protect
            );
        }
        Err(err) => {
            let _ = err;
            serial_println!(
                "[ORCH][QOS] self apply skipped pid={} reason=unavailable",
                pid
            );
        }
    }
}

fn maybe_attach_reservation_for_pid(flavor: SpawnFlavor, pid: u32) -> libos_common::Result<()> {
    if !reservation_v1_enabled() {
        serial_println!(
            "[ORCH][RES] skip flavor={} pid={} reason=disabled",
            flavor.label(),
            pid
        );
        return Ok(());
    }
    let available = normalize_affinity_mask(default_affinity_mask());
    let single_core = is_single_core_mask(available);
    let core_mask = core_mask_for_flavor(flavor, available);
    if core_mask == 0 {
        serial_println!(
            "[ORCH][RES] skip flavor={} pid={} reason=core_mask_zero available=0x{:x}",
            flavor.label(),
            pid,
            available
        );
        return Err(libos_common::Error::InvalidArgument);
    }
    let Some(spec) = reservation_spec_for_flavor(flavor, core_mask, single_core) else {
        serial_println!(
            "[ORCH][RES] skip flavor={} pid={} reason=no_spec core_mask=0x{:x}",
            flavor.label(),
            pid,
            core_mask
        );
        return Ok(());
    };
    match ORCHESTRATOR_SCHED_RESERVATION_POOL_V1.attach_or_create(
        &KernelSchedReservationPoolHooksV1,
        spec,
        pid,
    ) {
        Ok(receipt) => {
            serial_println!(
                "[ORCH][RES] attached flavor={} pid={} source={:?} slot={} core_mask=0x{:x} period_ns={} budget_ns={}",
                flavor.label(),
                pid,
                receipt.source,
                receipt.slot_index,
                receipt.canonical_spec.core_mask,
                receipt.canonical_spec.period_ns,
                receipt.canonical_spec.budget_ns
            );
            Ok(())
        }
        Err(err) => {
            serial_println!(
                "[ORCH][RES] pool attach unavailable flavor={} pid={} err={:?} state={:?}",
                flavor.label(),
                pid,
                err,
                ORCHESTRATOR_SCHED_RESERVATION_POOL_V1.state_counts()
            );
            Err(libos_common::Error::IOError)
        }
    }
}

fn maybe_attach_reservation_self(pid: u32) {
    if !reservation_v1_enabled() {
        return;
    }
    let available = normalize_affinity_mask(default_affinity_mask());
    let single_core = is_single_core_mask(available);
    let core_mask = pick_nth_core_mask(available, 1) | pick_nth_core_mask(available, 0);
    if core_mask == 0 {
        return;
    }
    let (period_ns, budget_ns, flags) = if single_core {
        (20_000_000u64, 800_000u64, SCHED_RES_FLAG_BEST_EFFORT)
    } else {
        (10_000_000, 2_000_000, 0)
    };
    let spec = SchedReservationV1 {
        version: RESERVATION_VERSION_V1,
        flags,
        period_ns,
        budget_ns,
        deadline_ns: 0,
        core_mask,
    };
    match ORCHESTRATOR_SCHED_RESERVATION_POOL_V1.attach_or_create(
        &KernelSchedReservationPoolHooksV1,
        spec,
        pid,
    ) {
        Ok(receipt) => {
            serial_println!(
                "[ORCH][RES] attached self pid={} source={:?} slot={} core_mask=0x{:x} period_ns={} budget_ns={}",
                pid,
                receipt.source,
                receipt.slot_index,
                receipt.canonical_spec.core_mask,
                receipt.canonical_spec.period_ns,
                receipt.canonical_spec.budget_ns
            );
        }
        Err(err) => {
            serial_println!(
                "[ORCH][RES] pool attach unavailable self pid={} err={:?} state={:?}",
                pid,
                err,
                ORCHESTRATOR_SCHED_RESERVATION_POOL_V1.state_counts()
            );
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct EffectiveBudget {
    cpu_weight: u32,
    mem_bytes: u64,
    io_bytes_per_sec: u64,
}

struct SpawnPlan {
    plan: NamespaceProvisioningPlan,
    cap_count: u32,
    budget: EffectiveBudget,
    dynamic_namespace_lease: Option<DynamicNamespaceLeaseV1>,
    fresh_claim_owners: Option<FreshClaimOwnerInventoryV1>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FreshClaimCustodyTransitionV1 {
    Consumed,
    AlreadyTerminal,
}

impl SpawnPlan {
    fn active_claim_parts_mut(
        &mut self,
    ) -> Option<(
        &mut NamespaceProvisioningPlan,
        &mut FreshClaimOwnerInventoryV1,
    )> {
        let fresh_claim_owners = self.fresh_claim_owners.as_mut()?;
        Some((&mut self.plan, fresh_claim_owners))
    }

    fn take_fresh_claim_owners(&mut self) -> Option<FreshClaimOwnerInventoryV1> {
        self.fresh_claim_owners.take()
    }

    fn terminalize_fresh_claim_owners_on_success(&mut self) -> FreshClaimCustodyTransitionV1 {
        let Some(owners) = self.take_fresh_claim_owners() else {
            return FreshClaimCustodyTransitionV1::AlreadyTerminal;
        };
        owners.terminalize_spawn_success();
        FreshClaimCustodyTransitionV1::Consumed
    }

    fn dynamic_namespace_identity(&self) -> Option<NamespaceLeaseIdentityV1> {
        self.dynamic_namespace_lease
            .as_ref()
            .map(DynamicNamespaceLeaseV1::identity)
    }

    /// Transfer the exact precommit lease into the creation transaction.
    ///
    /// The caller must either publish it after the matching process/policy
    /// commit or explicitly abort it before returning. Merely dropping the
    /// returned owner quarantines the exact namespace deny-all.
    fn take_dynamic_namespace_lease(&mut self) -> Option<DynamicNamespaceLeaseV1> {
        self.dynamic_namespace_lease.take()
    }

    /// Revalidate the exact reserved identity against the final immutable
    /// plan and its digest immediately before Kernel commit.
    #[allow(dead_code)] // consumed by the initial-image cleanup transaction integration
    fn validate_dynamic_namespace_precommit_exact(
        &self,
        expected_plan_digest: Digest256,
    ) -> Result<Option<NamespaceLeaseIdentityV1>, NamespaceLeaseErrorV1> {
        let Some(lease) = self.dynamic_namespace_lease.as_ref() else {
            return Ok(None);
        };
        validate_dynamic_namespace_lease_for_plan_exact(&self.plan, lease, expected_plan_digest)
            .map(Some)
    }

    fn abort_dynamic_namespace_precommit(&mut self) {
        let Some(lease) = self.take_dynamic_namespace_lease() else {
            return;
        };
        let identity = lease.identity();
        match lease.abort_precommit() {
            DynamicNamespaceAbortAttemptV1::Aborted => {}
            DynamicNamespaceAbortAttemptV1::Retained { owner, error } => {
                // Preserve the exact owner until unwinding reaches this plan's
                // field Drop; that owner performs the typed deny-closed
                // prepublication quarantine without reconstructing authority.
                self.dynamic_namespace_lease = Some(owner);
                panic!(
                    "dynamic namespace abort failed namespace={} generation={} err={:?}",
                    identity.namespace_id, identity.generation, error
                );
            }
        }
    }
}

#[allow(dead_code)] // consumed by the initial-image cleanup transaction integration
fn validate_dynamic_namespace_lease_for_plan_exact(
    plan: &NamespaceProvisioningPlan,
    lease: &DynamicNamespaceLeaseV1,
    expected_plan_digest: Digest256,
) -> Result<NamespaceLeaseIdentityV1, NamespaceLeaseErrorV1> {
    let exact_plan_digest =
        libos_common::initial_image_registration::initial_image_plan_digest_v1(plan);
    if expected_plan_digest.is_zero() {
        return Err(NamespaceLeaseErrorV1::ZeroPlanDigest);
    }
    if exact_plan_digest != expected_plan_digest {
        return Err(NamespaceLeaseErrorV1::BindingMismatch);
    }

    let identity = lease.identity();
    let namespace = plan.namespace_config();
    let domain_matches = plan
        .libos_domain()
        .is_some_and(|domain| u32::from(domain) == identity.namespace_id);
    if namespace.fs.raw() != identity.namespace_id
        || namespace.pid.raw() != identity.namespace_id
        || !domain_matches
    {
        return Err(NamespaceLeaseErrorV1::BindingMismatch);
    }
    lease.validate_reserved_exact(identity)?;
    Ok(identity)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SpawnInitialImageCustodySetupErrorV1 {
    NamespaceLease(NamespaceLeaseErrorV1),
    NamespaceAcl(libos_common::fs::NamespaceAclPublicationErrorV1),
    CleanupLedger(InitialImageCleanupErrorV1),
}

/// Product-path custody shared by Spawn V1 and V2 from target creation until
/// the exact `mark_prepared` frontier. Every field is linear: an unexpected
/// Drop quarantines the target, prepared ACL, dynamic namespace lease, and
/// fixed-ledger entry instead of reconstructing cleanup from weak PID state.
struct SpawnInitialImageTargetCustodyV1 {
    target: Option<uproc::InitialImageCreatingOwnerV1>,
    cleanup: Option<InitialImageCleanupArmedReservationV1<'static>>,
}

struct SpawnInitialImageCleanupFactoryV1 {
    capacity: InitialImageCleanupCapacityReservationV1<'static>,
    admission_intent: InitialImageCreateIntentV1,
    binding_owner:
        Option<alloc::sync::Arc<libos_common::iommu_binding_custody::IommuBindingCleanupCustodyV2>>,
    endpoint_projection_owner:
        Option<alloc::sync::Arc<crate::iommu_bootstrap::EndpointProjectionOwner>>,
    input_lifecycle_owner: Option<alloc::sync::Arc<crate::iommu_bootstrap::InputLifecycleOwner>>,
}

fn all_plan_binding_slots_prepared_v1(
    plan: &NamespaceProvisioningPlan,
    mut state: impl FnMut(usize) -> Option<libos_common::iommu_binding_custody::BindingSlotStateV2>,
) -> bool {
    let count = plan.iommu_bindings().len();
    count != 0
        && count <= abi::iommu_bootinfo::MAX_BINDINGS
        && (0..count).all(|slot| {
            state(slot) == Some(libos_common::iommu_binding_custody::BindingSlotStateV2::Prepared)
        })
}

struct SpawnInitialImageCreatingCustodyV1 {
    target: Option<uproc::InitialImageCreatingOwnerV1>,
    policy: Option<SpawnInitialImagePolicyCustodyV1>,
    admission: InitialImageAdmissionSelectionV1,
}

struct SpawnInitialImagePreparedCustodyV1 {
    target: Option<uproc::InitialImagePreparedOwnerV1>,
    policy: Option<SpawnInitialImagePolicyCustodyV1>,
    admission: InitialImageAdmissionSelectionV1,
}

struct SpawnInitialImagePolicyCustodyV1 {
    cleanup: InitialImageCleanupArmedReservationV1<'static>,
    policy_key: Option<InitialImagePolicyCleanupKeyV1>,
    plan_digest: Digest256,
    acl_scope: libos_common::fs::NamespaceAclScopeV1,
    expected_pid: u32,
    bootstrap_precommit: Option<BootstrapSpawnPrecommitIdentityV1>,
}

struct SpawnInitialImageCommittedCustodyV1 {
    proc_cap: uproc::ProcCap,
    cleanup: InitialImageCleanupArmedReservationV1<'static>,
    scheduler_stage: sched::StagedTaskIdentityV1,
    bootstrap_publication: Option<uproc::BootstrapInitialImageKernelPublicationV1>,
    bootstrap_precommit: Option<BootstrapSpawnPrecommitIdentityV1>,
}

#[derive(Clone, Copy)]
struct BootstrapSpawnPrecommitIdentityV1 {
    scheduler_stage: sched::StagedTaskIdentityV1,
    qos_pid: u32,
    delivery_epoch: u64,
    pending_plan_digest: Digest256,
}

impl SpawnInitialImagePolicyCustodyV1 {
    fn bootstrap_pending_key(&self) -> Option<BootstrapSpawnPendingKeyV1> {
        self.bootstrap_precommit
            .map(|identity| BootstrapSpawnPendingKeyV1 {
                pid: self.expected_pid,
                delivery_epoch: identity.delivery_epoch,
                cleanup_epoch: self.cleanup.custody_epoch(),
                scheduler_stage: identity.scheduler_stage,
                plan_digest: identity.pending_plan_digest,
            })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BootstrapSpawnPendingKeyV1 {
    pid: u32,
    delivery_epoch: u64,
    cleanup_epoch: u64,
    scheduler_stage: sched::StagedTaskIdentityV1,
    plan_digest: Digest256,
}

/// These owners remain local custody after a possibly published Kernel call.
/// Keeping the entire plan also keeps its fresh-claim rollback owners intact.
struct BootstrapSpawnPendingOwnersV1 {
    stage: Option<sched::StagedTask>,
    plan: SpawnPlan,
    qos: Option<SpawnInitialImageQosReceiptV1>,
    exact_consumer: Option<ExactEphemeralPrivateFileConsumerBindingV1>,
}

enum BootstrapSpawnPendingSlotV1 {
    Vacant,
    Reserved {
        key: BootstrapSpawnPendingKeyV1,
        frontier: BootstrapSpawnPendingFrontierV1,
    },
    Retained {
        key: BootstrapSpawnPendingKeyV1,
        _owners: BootstrapSpawnPendingOwnersV1,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BootstrapSpawnPendingFrontierV1 {
    Precommit,
    ConfirmedAbort,
    PublicationAttempted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BootstrapSpawnFailureV1 {
    Precommit(libos_common::Error),
    ConfirmedAbort(libos_common::Error),
    PublicationUnknown(libos_common::Error),
}

fn rollback_bootstrap_precommit_registry_with_v1(
    failure: BootstrapSpawnFailureV1,
    rollback: impl FnOnce() -> bool,
) -> bool {
    match failure {
        BootstrapSpawnFailureV1::Precommit(_) | BootstrapSpawnFailureV1::ConfirmedAbort(_) => {
            rollback()
        }
        BootstrapSpawnFailureV1::PublicationUnknown(_) => false,
    }
}

fn advance_bootstrap_pending_frontier_infallible(
    key: BootstrapSpawnPendingKeyV1,
    next: BootstrapSpawnPendingFrontierV1,
) {
    let mut slots = BOOTSTRAP_SPAWN_PENDING_V1.lock();
    match &mut slots[key.pid as usize] {
        BootstrapSpawnPendingSlotV1::Reserved {
            key: actual,
            frontier,
        } if *actual == key
            && *frontier == BootstrapSpawnPendingFrontierV1::Precommit
            && next != BootstrapSpawnPendingFrontierV1::Precommit =>
        {
            *frontier = next;
        }
        _ => bootstrap_pending_custody_fail_stop(&key),
    }
}

static BOOTSTRAP_SPAWN_PENDING_V1: Mutex<
    [BootstrapSpawnPendingSlotV1; abi::proc::PID_RESERVED_SERVICE_BOUND_V1],
> = Mutex::new(
    [const { BootstrapSpawnPendingSlotV1::Vacant }; abi::proc::PID_RESERVED_SERVICE_BOUND_V1],
);

struct BootstrapSpawnPendingGuardV1 {
    key: BootstrapSpawnPendingKeyV1,
    owners: Option<BootstrapSpawnPendingOwnersV1>,
}

impl BootstrapSpawnPendingGuardV1 {
    fn reserve(
        key: BootstrapSpawnPendingKeyV1,
        owners: BootstrapSpawnPendingOwnersV1,
    ) -> libos_common::Result<Self> {
        if key.pid == 0
            || key.pid as usize >= abi::proc::PID_RESERVED_SERVICE_BOUND_V1
            || key.delivery_epoch == 0
            || key.delivery_epoch > abi::proc::BOOTSTRAP_INITIAL_IMAGE_DELIVERY_EPOCH_MAX_V1
            || key.cleanup_epoch == 0
            || key.scheduler_stage.pid != key.pid
            || key.scheduler_stage.stage_epoch == 0
            || owners.stage.as_ref().map(sched::StagedTask::identity) != Some(key.scheduler_stage)
            || owners.qos.as_ref().map(|qos| qos.pid) != Some(key.pid)
            || libos_common::initial_image_registration::initial_image_plan_digest_v1(
                &owners.plan.plan,
            ) != key.plan_digest
            || owners.plan.dynamic_namespace_lease.is_some()
            || owners.plan.fresh_claim_owners.is_none()
            || owners
                .exact_consumer
                .as_ref()
                .is_some_and(|binding| binding.consumer_pid != key.pid)
        {
            return Err(libos_common::Error::PermissionDenied);
        }
        let mut slots = BOOTSTRAP_SPAWN_PENDING_V1.lock();
        match &slots[key.pid as usize] {
            BootstrapSpawnPendingSlotV1::Vacant => {}
            BootstrapSpawnPendingSlotV1::Reserved { key: occupied, .. }
            | BootstrapSpawnPendingSlotV1::Retained { key: occupied, .. } => {
                // A retained unknown publication blocks reuse of its exact
                // reserved PID. A foreign identity in that slot is corruption,
                // not a reason to discard the retained owners or adopt it.
                if occupied.pid != key.pid || occupied.scheduler_stage.pid != occupied.pid {
                    bootstrap_pending_custody_fail_stop(occupied);
                }
                return Err(libos_common::Error::WouldBlock);
            }
        }
        slots[key.pid as usize] = BootstrapSpawnPendingSlotV1::Reserved {
            key,
            frontier: BootstrapSpawnPendingFrontierV1::Precommit,
        };
        Ok(Self {
            key,
            owners: Some(owners),
        })
    }

    fn failure(&self, error: libos_common::Error) -> BootstrapSpawnFailureV1 {
        let slots = BOOTSTRAP_SPAWN_PENDING_V1.lock();
        match slots[self.key.pid as usize] {
            BootstrapSpawnPendingSlotV1::Reserved { key, frontier } if key == self.key => {
                match frontier {
                    BootstrapSpawnPendingFrontierV1::Precommit => {
                        BootstrapSpawnFailureV1::Precommit(error)
                    }
                    BootstrapSpawnPendingFrontierV1::ConfirmedAbort => {
                        BootstrapSpawnFailureV1::ConfirmedAbort(error)
                    }
                    BootstrapSpawnPendingFrontierV1::PublicationAttempted => {
                        BootstrapSpawnFailureV1::PublicationUnknown(error)
                    }
                }
            }
            _ => bootstrap_pending_custody_fail_stop(self),
        }
    }

    fn complete_after_active(mut self) -> BootstrapSpawnPendingOwnersV1 {
        let mut slots = BOOTSTRAP_SPAWN_PENDING_V1.lock();
        if !matches!(slots[self.key.pid as usize], BootstrapSpawnPendingSlotV1::Reserved {
            key, frontier: BootstrapSpawnPendingFrontierV1::PublicationAttempted,
        } if key == self.key)
        {
            bootstrap_pending_custody_fail_stop(&self);
        }
        slots[self.key.pid as usize] = BootstrapSpawnPendingSlotV1::Vacant;
        self.owners
            .take()
            .unwrap_or_else(|| bootstrap_pending_custody_fail_stop(&self))
    }
}

impl Drop for BootstrapSpawnPendingGuardV1 {
    fn drop(&mut self) {
        if self.owners.is_none() {
            return;
        }
        let mut slots = BOOTSTRAP_SPAWN_PENDING_V1.lock();
        let frontier = match slots[self.key.pid as usize] {
            BootstrapSpawnPendingSlotV1::Reserved { key, frontier } if key == self.key => frontier,
            _ => bootstrap_pending_custody_fail_stop(self),
        };
        let owners = self
            .owners
            .take()
            .unwrap_or_else(|| bootstrap_pending_custody_fail_stop(self));
        if frontier == BootstrapSpawnPendingFrontierV1::PublicationAttempted {
            slots[self.key.pid as usize] = BootstrapSpawnPendingSlotV1::Retained {
                key: self.key,
                _owners: owners,
            };
        } else {
            // No publication attempt crossed the policy hook. ConfirmedAbort
            // additionally carries the IOOS-validated absence transition.
            slots[self.key.pid as usize] = BootstrapSpawnPendingSlotV1::Vacant;
            drop(slots);
            drop(owners);
        }
    }
}

fn bootstrap_pending_custody_fail_stop<T>(owner: &T) -> ! {
    loop {
        core::hint::black_box(owner);
        core::hint::spin_loop();
    }
}

fn reserve_bootstrap_spawn_pending_with_v1(
    key: BootstrapSpawnPendingKeyV1,
    stage: sched::StagedTask,
    plan: SpawnPlan,
    exact_consumer: Option<ExactEphemeralPrivateFileConsumerBindingV1>,
    apply_qos: impl FnOnce(u32) -> libos_common::Result<SpawnInitialImageQosReceiptV1>,
    prepare: impl FnOnce(
        sched::StagedTaskIdentityV1,
        &SpawnInitialImageQosReceiptV1,
    ) -> libos_common::Result<()>,
) -> Result<BootstrapSpawnPendingGuardV1, BootstrapSpawnFailureV1> {
    let qos = apply_qos(key.pid).map_err(BootstrapSpawnFailureV1::Precommit)?;
    prepare(stage.identity(), &qos).map_err(BootstrapSpawnFailureV1::Precommit)?;
    BootstrapSpawnPendingGuardV1::reserve(
        key,
        BootstrapSpawnPendingOwnersV1 {
            stage: Some(stage),
            plan,
            qos: Some(qos),
            exact_consumer,
        },
    )
    .map_err(BootstrapSpawnFailureV1::Precommit)
}

fn publish_bootstrap_stage_retained_with_v1(
    pending: &mut BootstrapSpawnPendingGuardV1,
    publish: impl FnOnce(
        &mut sched::StagedTask,
    )
        -> Result<sched::StagedTaskPublishedReceiptV1, sched::StagedTaskPublishErrorV1>,
) -> Result<sched::StagedTaskPublishedReceiptV1, BootstrapSpawnFailureV1> {
    let stage = pending
        .owners
        .as_mut()
        .expect("reserved owners")
        .stage
        .as_mut()
        .expect("exact stage owner");
    publish(stage).map_err(|_| {
        BootstrapSpawnFailureV1::PublicationUnknown(libos_common::Error::PermissionDenied)
    })
}

/// Bootstrap's Kernel commit already publishes its run queue. Everything that
/// could otherwise roll back on error is retained before crossing that call.
fn commit_and_publish_bootstrap_spawn_exact_v1(
    mut prepared: SpawnInitialImagePreparedCustodyV1,
    stage: sched::StagedTask,
    plan: SpawnPlan,
    flavor: SpawnFlavor,
    exact_consumer: Option<ExactEphemeralPrivateFileConsumerBindingV1>,
) -> Result<(uproc::ProcCap, SpawnPlan), BootstrapSpawnFailureV1> {
    let pid = prepared.proc().pid();
    let delivery_epoch =
        prepared
            .bootstrap_delivery_epoch()
            .ok_or(BootstrapSpawnFailureV1::Precommit(
                libos_common::Error::PermissionDenied,
            ))?;
    let scheduler_stage = stage.identity();
    let key = BootstrapSpawnPendingKeyV1 {
        pid,
        delivery_epoch,
        cleanup_epoch: prepared
            .policy
            .as_ref()
            .expect("policy custody")
            .cleanup
            .custody_epoch(),
        scheduler_stage,
        plan_digest: libos_common::initial_image_registration::initial_image_plan_digest_v1(
            &plan.plan,
        ),
    };
    let mut pending = reserve_bootstrap_spawn_pending_with_v1(
        key,
        stage,
        plan,
        exact_consumer,
        |pid| maybe_apply_qos_for_pid(flavor, pid),
        |identity, qos| {
            prepared.prepare_bootstrap_publication_exact(identity, qos, key.plan_digest)
        },
    )?;
    let committed = prepared
        .commit_exact(
            &pending.owners.as_ref().expect("reserved owners").plan.plan,
            scheduler_stage,
            None,
        )
        .map_err(|error| pending.failure(error))?;
    let scheduler_receipt = publish_bootstrap_stage_retained_with_v1(
        &mut pending,
        sched::StagedTask::publish_exact_retained,
    )?;
    let owners = pending.owners.as_mut().expect("reserved owners");
    let qos = owners.qos.take().expect("exact QoS receipt");
    let proc_cap = committed
        .publish_scheduler_active(scheduler_receipt, qos)
        .map_err(BootstrapSpawnFailureV1::PublicationUnknown)?;
    if pending
        .owners
        .as_mut()
        .expect("reserved owners")
        .plan
        .terminalize_fresh_claim_owners_on_success()
        != FreshClaimCustodyTransitionV1::Consumed
    {
        bootstrap_pending_custody_fail_stop(&pending);
    }
    let mut owners = pending.complete_after_active();
    if let Some(binding) = owners.exact_consumer.take() {
        binding.disarm_after_active_publication();
    }
    if flavor == SpawnFlavor::Diagnostics {
        // The service is already published. Retain its actual authority for
        // endpoint qualification. Creation keeps its committed result.
        if let Err(error) = crate::iommu_bootstrap::retain_input_receiver(&proc_cap) {
            serial_println!(
                "[ORCH][IOMMU] receiver handoff stopped pid={} error={:?} role=diagnostic_fallback acceptance_eligible=false release_proof=false",
                proc_cap.pid(),
                error
            );
        }
    }
    Ok((proc_cap, owners.plan))
}

impl uproc::InitialImagePreparedPolicyCustodyV1 for SpawnInitialImagePolicyCustodyV1 {
    fn validate_precommit_exact(
        &self,
        proc_cap: &uproc::ProcCap,
        plan: &NamespaceProvisioningPlan,
        exact_plan_digest: Digest256,
        acl_lease_generation: u64,
    ) -> libos_common::Result<()> {
        if proc_cap.pid() != self.expected_pid
            || exact_plan_digest != self.plan_digest
            || acl_lease_generation != self.acl_scope.lease_generation()
        {
            return Err(libos_common::Error::PermissionDenied);
        }
        if self.bootstrap_precommit.is_some_and(|identity| {
            identity.scheduler_stage.pid != self.expected_pid
                || identity.scheduler_stage.stage_epoch == 0
                || identity.qos_pid != self.expected_pid
                || identity.delivery_epoch == 0
                || identity.delivery_epoch
                    > abi::proc::BOOTSTRAP_INITIAL_IMAGE_DELIVERY_EPOCH_MAX_V1
        }) {
            return Err(libos_common::Error::PermissionDenied);
        }
        self.cleanup
            .validate_prepared_acl_exact(self.acl_scope)
            .map_err(map_policy_custody_error_v1)?;
        match self.policy_key {
            Some(key) => {
                let identity = NamespaceLeaseIdentityV1 {
                    namespace_id: key.namespace_id,
                    generation: key.generation,
                };
                self.cleanup
                    .validate_prepared_namespace_exact(identity)
                    .map_err(map_policy_custody_error_v1)?;
                let namespace = plan.namespace_config();
                let domain_matches = plan
                    .libos_domain()
                    .is_some_and(|domain| u32::from(domain) == identity.namespace_id);
                if identity.namespace_id != key.namespace_id
                    || identity.generation != key.generation
                    || namespace.fs.raw() != identity.namespace_id
                    || namespace.pid.raw() != identity.namespace_id
                    || !domain_matches
                    || key.pid != self.expected_pid
                    || key.plan_digest != *exact_plan_digest.as_bytes()
                {
                    return Err(libos_common::Error::PermissionDenied);
                }
            }
            None => {
                if !matches!(
                    self.acl_scope,
                    libos_common::fs::NamespaceAclScopeV1::Root { .. }
                ) || plan.namespace_config().fs
                    != NamespaceId::new(abi::namespace::NAMESPACE_ROOT)
                {
                    return Err(libos_common::Error::PermissionDenied);
                }
            }
        }
        Ok(())
    }

    fn bind_and_publish_infallible(
        &mut self,
        proc_cap: &uproc::ProcCap,
        exact_plan_digest: Digest256,
        bootstrap_delivery_epoch: Option<u64>,
    ) {
        let bootstrap_pending_key = self.bootstrap_pending_key();
        if self
            .bootstrap_precommit
            .map(|identity| identity.delivery_epoch)
            != bootstrap_delivery_epoch
        {
            panic!("Bootstrap publication epoch did not match precommit custody");
        }
        if let Some(key) = self.policy_key {
            self.cleanup.publish_namespace_exact_or_fail_stop(
                NamespaceLeaseIdentityV1 {
                    namespace_id: key.namespace_id,
                    generation: key.generation,
                },
                proc_cap.pid(),
                *exact_plan_digest.as_bytes(),
            );
        }
        self.cleanup.publish_acl_exact_or_fail_stop(self.acl_scope);
        if let Some(delivery_epoch) = bootstrap_delivery_epoch {
            self.cleanup
                .begin_bootstrap_scheduler_publication_attempt(delivery_epoch)
                .unwrap_or_else(|error| {
                    panic!("Bootstrap publication custody could not be retained: {error:?}")
                });
            advance_bootstrap_pending_frontier_infallible(
                bootstrap_pending_key.unwrap_or_else(|| bootstrap_pending_custody_fail_stop(self)),
                BootstrapSpawnPendingFrontierV1::PublicationAttempted,
            );
        }
    }

    fn finish_after_confirmed_abort(self, receipt: uproc::InitialImageExactAbortReceiptV1) {
        let Some(key) = self.bootstrap_pending_key() else {
            drop(receipt);
            return;
        };
        if receipt.pid() != key.pid {
            bootstrap_pending_custody_fail_stop(&(self, receipt));
        }
        // Target absence comes only from the validated IOOS receipt. Any
        // residual ACL cleanup stays in its existing exact cleanup ledger.
        if let Err(error) = complete_initial_image_policy_after_exact_target_abort_v1(self, receipt)
        {
            serial_println!(
                "[ORCH][SPAWN] confirmed abort pid={} residual policy cleanup retained error={:?}",
                key.pid,
                error
            );
        }
        advance_bootstrap_pending_frontier_infallible(
            key,
            BootstrapSpawnPendingFrontierV1::ConfirmedAbort,
        );
    }

    fn retain_abort_receipt_replay_pending_infallible(
        &mut self,
        pending: uproc::InitialImageAbortReceiptReplayPendingV1,
    ) {
        self.cleanup
            .retain_abort_receipt_replay_pending_infallible(pending);
    }
}

fn map_policy_custody_error_v1<T>(_error: T) -> libos_common::Error {
    libos_common::Error::PermissionDenied
}

fn retire_initial_image_plan_create_error_v1(
    error: uproc::InitialImageCreateWithPlanErrorV1,
) -> libos_common::Error {
    match error {
        uproc::InitialImageCreateWithPlanErrorV1::Registration(_) => {
            libos_common::Error::InvalidArgument
        }
        uproc::InitialImageCreateWithPlanErrorV1::Create(error) => error,
    }
}

fn reserve_initial_image_cleanup_capacity_v1()
-> Result<InitialImageCleanupCapacityReservationV1<'static>, InitialImageCleanupErrorV1> {
    INITIAL_IMAGE_CLEANUP_LEDGER_V1.reserve_capacity()
}

fn initial_image_cleanup_factory_v1(
    capacity: InitialImageCleanupCapacityReservationV1<'static>,
    admission_intent: InitialImageCreateIntentV1,
) -> SpawnInitialImageCleanupFactoryV1 {
    SpawnInitialImageCleanupFactoryV1 {
        capacity,
        admission_intent,
        binding_owner: None,
        endpoint_projection_owner: None,
        input_lifecycle_owner: None,
    }
}

impl uproc::InitialImageCreateCustodyFactoryV1 for SpawnInitialImageCleanupFactoryV1 {
    type Tracked = InitialImageAdmissionBoundTargetV1;

    fn prepare_binding_cleanup(
        mut self,
        plan: &NamespaceProvisioningPlan,
    ) -> libos_common::Result<Self> {
        use libos_common::input_create_diagnostic::Frontier;
        if !plan.iommu_bindings().is_empty() {
            use crate::iommu_bootstrap::{self, EndpointActivationReadiness};
            let display = match plan.bootstrap_reserved_target_pid() {
                Some(libos_common::spawn_policy::DISPLAYOS_PID)
                    if iommu_bootstrap::display_input_bindings(plan).is_ok()
                        && iommu_bootstrap::display_input_readiness()
                            == EndpointActivationReadiness::Ready =>
                {
                    true
                }
                Some(libos_common::spawn_policy::STORAGEOS_PID)
                    if iommu_bootstrap::storage_projection_readiness()
                        == EndpointActivationReadiness::Ready =>
                {
                    false
                }
                Some(libos_common::spawn_policy::NETWORKOS_PID)
                    if iommu_bootstrap::network_projection_readiness()
                        == EndpointActivationReadiness::Ready =>
                {
                    false
                }
                _ => return Err(libos_common::Error::PermissionDenied),
            };
            let owner = create_diagnostic::step(
                plan.bootstrap_reserved_target_pid(),
                Frontier::BindingCleanup,
                || {
                    libos_common::iommu_binding_custody::IommuBindingCleanupCustodyV2::prepare(plan)
                        .map_err(|_| libos_common::Error::PermissionDenied)
                },
            )?;
            self.binding_owner = Some(alloc::sync::Arc::new(owner));
            let projection = create_diagnostic::step(
                plan.bootstrap_reserved_target_pid(),
                Frontier::ProjectionPrepare,
                || {
                    let projection = if display {
                        iommu_bootstrap::prepare_input_projection(plan)
                    } else {
                        iommu_bootstrap::prepare_storage_projection(plan).map(Some)
                    };
                    projection
                        .map_err(|_| libos_common::Error::PermissionDenied)?
                        .ok_or(libos_common::Error::PermissionDenied)
                },
            )?;
            self.endpoint_projection_owner = Some(alloc::sync::Arc::new(projection));
            if !display {
                return Ok(self);
            }
            create_diagnostic::step(
                plan.bootstrap_reserved_target_pid(),
                Frontier::LifecycleSeal,
                || {
                    crate::iommu_bootstrap::seal_input_lifecycle_creation_plan(plan)
                        .map_err(|_| libos_common::Error::PermissionDenied)
                },
            )?;
            self.input_lifecycle_owner =
                crate::iommu_bootstrap::input_lifecycle_owner_for_plan(plan)
                    .map_err(|_| libos_common::Error::PermissionDenied)?;
            create_diagnostic::step(
                plan.bootstrap_reserved_target_pid(),
                Frontier::TargetWindowPrepare,
                || {
                    self.input_lifecycle_owner
                        .as_ref()
                        .ok_or(libos_common::Error::PermissionDenied)?
                        .prepare_native_target_window()
                },
            )?;
        }
        Ok(self)
    }

    fn validate_prepared_bootstrap_binding_cleanup(
        &self,
        plan: &NamespaceProvisioningPlan,
    ) -> libos_common::Result<()> {
        create_diagnostic::step(
            plan.bootstrap_reserved_target_pid(),
            libos_common::input_create_diagnostic::Frontier::PreparedValidation,
            || Ok(()),
        )?;
        if plan.iommu_bindings().is_empty() {
            return Ok(());
        }
        let digest = libos_common::initial_image_registration::initial_image_plan_digest_v1(plan);
        let binding = self
            .binding_owner
            .as_ref()
            .ok_or(libos_common::Error::PermissionDenied)?;
        let projection = self
            .endpoint_projection_owner
            .as_ref()
            .ok_or(libos_common::Error::PermissionDenied)?;
        if binding.target_pid() != projection.target_pid()
            || binding.plan_digest() != digest
            || !all_plan_binding_slots_prepared_v1(plan, |slot| binding.state(slot))
            || !projection.prepared_for_creation_plan(plan)
        {
            return Err(libos_common::Error::PermissionDenied);
        }
        match (projection.target_pid(), self.input_lifecycle_owner.as_ref()) {
            (libos_common::spawn_policy::DISPLAYOS_PID, Some(lifecycle))
                if lifecycle.prepared_for_creation_plan(plan)
                    && lifecycle.native_target_window_prepared() =>
            {
                Ok(())
            }
            (
                libos_common::spawn_policy::STORAGEOS_PID
                | libos_common::spawn_policy::NETWORKOS_PID,
                None,
            ) if plan.input_lifecycle().is_none() => Ok(()),
            _ => Err(libos_common::Error::PermissionDenied),
        }
    }

    fn bind_created_exact(
        self,
        target: uproc::InitialImageCreatingOwnerV1,
        plan: &NamespaceProvisioningPlan,
    ) -> Self::Tracked {
        let _ = create_diagnostic::step(
            plan.bootstrap_reserved_target_pid(),
            libos_common::input_create_diagnostic::Frontier::CreatedTarget,
            || Ok(()),
        );
        let mut cleanup = self
            .capacity
            .bind_target_exact(target.proc().pid(), authority_now_ms())
            .unwrap_or_else(|error| {
                panic!("pre-reserved exact initial-image cleanup bind failed: {error:?}")
            });
        if let Some(owner) = self.binding_owner {
            if !target.matches_creation_plan(plan) {
                panic!("binding cleanup plan differs from the actual create transaction");
            }
            let actual_root = *target.proc().root_authority();
            owner
                .bind_created_root(actual_root, plan)
                .unwrap_or_else(|error| {
                    panic!("binding cleanup did not match the actual returned Root: {error:?}")
                });
            cleanup.retain_binding_owner(owner, actual_root, plan);
        }
        if let Some(owner) = self.endpoint_projection_owner {
            if !target.matches_creation_plan(plan) {
                panic!("endpoint projection plan differs from the actual create transaction");
            }
            let actual_root = *target.proc().root_authority();
            owner
                .bind_created_root(actual_root, plan)
                .unwrap_or_else(|error| {
                    panic!("endpoint projection did not bind the actual returned Root: {error:?}")
                });
            cleanup.retain_endpoint_projection_owner(owner, actual_root, plan);
        }
        if let Some(owner) = self.input_lifecycle_owner {
            if !target.matches_creation_plan(plan) {
                panic!("input lifecycle plan differs from actual create");
            }
            let root = *target.proc().root_authority();
            owner
                .bind_created_root(root, plan)
                .unwrap_or_else(|error| panic!("input lifecycle Root bind failed: {error:?}"));
            owner
                .bind_native_target(target.proc(), plan)
                .unwrap_or_else(|error| panic!("input target Proc retention failed: {error:?}"));
            cleanup.retain_input_lifecycle_owner(owner, root, plan);
        }
        let target = SpawnInitialImageTargetCustodyV1 {
            target: Some(target),
            cleanup: Some(cleanup),
        };
        self.admission_intent
            .bind_created_exact(target)
            .unwrap_or_else(|error| {
                panic!(
                    "admission-bound initial-image owner drifted after validated create: {error:?}"
                )
            })
    }
}

impl uproc::TrackedInitialImageCreatingCustodyV1 for InitialImageAdmissionBoundTargetV1 {
    fn proc(&self) -> &uproc::ProcCap {
        self.target()
            .target
            .as_ref()
            .expect("active creating target")
            .proc()
    }

    fn publish_iommu_binding_delegations(&self) -> libos_common::Result<()> {
        self.target()
            .cleanup
            .as_ref()
            .expect("target cleanup custody")
            .publish_binding_delegations_exact()
    }

    fn observe_capability_delivery_error(
        &self,
        grant: &libos_common::namespace_plan::CapabilityGrant,
        error: libos_common::Error,
    ) {
        use libos_common::input_create_diagnostic::{Detail, Frontier, ReturnKind};
        let pid = self.proc().pid();
        let _ = create_diagnostic::step(Some(pid), Frontier::CapabilityDelivery, || {
            create_diagnostic::note(
                pid,
                Detail {
                    kind: ReturnKind::LibosError,
                    operation: if grant.readonly_target.is_some() {
                        abi::syscall::SYS_EXO_INITIAL_IMAGE_READONLY_CAP_V1 as u32
                    } else {
                        abi::syscall::SYS_EXO_GRANT as u32
                    },
                    resource: grant.capability.res_id,
                    rights: grant.capability.rights,
                    status: i64::from(error as u32 + 1),
                    selector: u64::from(grant.domain.as_raw()),
                    descriptor: None,
                },
            );
            Err::<(), _>(error)
        });
    }

    fn abort_exact(self) -> libos_common::Result<abi::proc::EnvAbortReceiptV1> {
        let (target, _) = self.into_parts();
        target.abort()
    }
}

impl SpawnInitialImageTargetCustodyV1 {
    fn proc(&self) -> &uproc::ProcCap {
        self.target.as_ref().expect("active creating target").proc()
    }

    fn abort(mut self) -> libos_common::Result<abi::proc::EnvAbortReceiptV1> {
        self.cleanup
            .as_ref()
            .expect("target cleanup custody")
            .retire_endpoint_projection_precommit_exact()?;
        self.cleanup
            .as_ref()
            .expect("target cleanup custody")
            .withdraw_binding_delegations_exact()?;
        let abort = self
            .target
            .take()
            .expect("active creating target")
            .abort_exact();
        let mut cleanup = self.cleanup.take().expect("target cleanup custody");
        let receipt = match abort {
            Ok(receipt) => receipt,
            Err(uproc::InitialImageExactAbortErrorV1::ReceiptReplayPending(pending)) => {
                cleanup.retain_abort_receipt_replay_pending_infallible(pending);
                return Err(libos_common::Error::WouldBlock);
            }
            Err(uproc::InitialImageExactAbortErrorV1::Failed(error)) => return Err(error),
        };
        let (known_absent, diagnostic_receipt) = cleanup
            .confirm_target_absent_after_exact_abort(receipt)
            .map_err(map_policy_custody_error_v1)?;
        drop(known_absent);
        Ok(diagnostic_receipt)
    }
}

fn bind_initial_image_cleanup_custody_v1(
    seq: u64,
    flavor: SpawnFlavor,
    target: InitialImageAdmissionBoundTargetV1,
    plan: &mut SpawnPlan,
) -> Result<SpawnInitialImageCreatingCustodyV1, SpawnInitialImageCustodySetupErrorV1> {
    let (mut target, admission) = target.into_parts();
    let pid = target.proc().pid();
    let plan_digest =
        libos_common::initial_image_registration::initial_image_plan_digest_v1(&plan.plan);
    let dynamic_identity = match plan.validate_dynamic_namespace_precommit_exact(plan_digest) {
        Ok(identity) => identity,
        Err(error) => {
            record_initial_image_abort_result(
                seq,
                pid,
                "cleanup_custody_lease_validation",
                flavor,
                abort_with_fresh_kernel_answer_v1(|| target.abort()),
            );
            return Err(SpawnInitialImageCustodySetupErrorV1::NamespaceLease(error));
        }
    };
    let acl_lease_generation = dynamic_identity
        .map(|identity| identity.generation)
        // Root/reserved-service ACL preparation is a typed no-op owner. It has
        // no dynamic policy key or namespace lease, but still uses a nonzero
        // exact target-derived generation for the lease-aware commit API.
        .unwrap_or_else(|| u64::from(pid).saturating_add(1));
    let acl_scope = match dynamic_identity {
        Some(identity) => libos_common::fs::NamespaceAclScopeV1::dynamic(
            NamespaceId::new(identity.namespace_id),
            identity.generation,
            plan_digest,
        ),
        None => libos_common::fs::NamespaceAclScopeV1::root(acl_lease_generation, plan_digest),
    };
    let prepared_acl =
        match libos_common::fs::prepare_namespace_acl_publication_v1(acl_scope, plan.plan.fs_acl())
        {
            Ok(owner) => owner,
            Err(error) => {
                record_initial_image_abort_result(
                    seq,
                    pid,
                    "cleanup_custody_acl_prepare",
                    flavor,
                    abort_with_fresh_kernel_answer_v1(|| target.abort()),
                );
                return Err(SpawnInitialImageCustodySetupErrorV1::NamespaceAcl(error));
            }
        };
    let policy_key = dynamic_identity.map(|identity| InitialImagePolicyCleanupKeyV1 {
        namespace_id: identity.namespace_id,
        generation: identity.generation,
        pid,
        plan_digest: *plan_digest.as_bytes(),
    });
    let namespace_lease = dynamic_identity.map(|identity| {
        plan.take_dynamic_namespace_lease().unwrap_or_else(|| {
            panic!(
                "validated dynamic namespace lease disappeared namespace={} generation={}",
                identity.namespace_id, identity.generation
            )
        })
    });

    let mut cleanup = target.cleanup.take().expect("target cleanup custody");
    match (policy_key, namespace_lease) {
        (Some(key), Some(namespace_lease)) => cleanup
            .attach_prepared_policy_exact(key, prepared_acl, namespace_lease)
            .map_err(SpawnInitialImageCustodySetupErrorV1::CleanupLedger)?,
        (None, None) => cleanup
            .attach_root_acl_exact(prepared_acl)
            .map_err(SpawnInitialImageCustodySetupErrorV1::CleanupLedger)?,
        _ => panic!("dynamic namespace policy custody was not transferred atomically"),
    }
    Ok(SpawnInitialImageCreatingCustodyV1 {
        target: target.target.take(),
        policy: Some(SpawnInitialImagePolicyCustodyV1 {
            cleanup,
            policy_key,
            plan_digest,
            acl_scope,
            expected_pid: pid,
            bootstrap_precommit: None,
        }),
        admission,
    })
}

impl SpawnInitialImageCreatingCustodyV1 {
    fn proc(&self) -> &uproc::ProcCap {
        self.target.as_ref().expect("active creating target").proc()
    }

    fn abort(mut self) -> libos_common::Result<abi::proc::EnvAbortReceiptV1> {
        self.policy
            .as_ref()
            .expect("policy cleanup custody")
            .cleanup
            .retire_endpoint_projection_precommit_exact()?;
        self.policy
            .as_ref()
            .expect("policy cleanup custody")
            .cleanup
            .withdraw_binding_delegations_exact()?;
        let abort = self
            .target
            .take()
            .expect("active creating target")
            .abort_exact();
        let receipt = match abort {
            Ok(receipt) => receipt,
            Err(uproc::InitialImageExactAbortErrorV1::Failed(error)) => return Err(error),
            Err(uproc::InitialImageExactAbortErrorV1::ReceiptReplayPending(pending)) => {
                self.policy
                    .as_mut()
                    .expect("policy cleanup custody")
                    .cleanup
                    .retain_abort_receipt_replay_pending_infallible(pending);
                return Err(libos_common::Error::WouldBlock);
            }
        };
        complete_initial_image_policy_after_exact_target_abort_v1(
            self.policy.take().expect("policy cleanup custody"),
            receipt,
        )
    }

    /// Arm cleanup immediately before entering the potentially unknown Kernel
    /// `mark_prepared` transition. An error or unwind after this point leaves
    /// the exact target and policy key in the fixed ledger.
    fn mark_prepared(
        mut self,
        now_ms: u64,
    ) -> libos_common::Result<SpawnInitialImagePreparedCustodyV1> {
        let mut policy = self.policy.take().expect("policy cleanup custody");
        policy.cleanup.set_transition_started_exact(now_ms);
        let proc = self.target.as_ref().expect("active creating target").proc();
        let pid = proc.pid();
        let root = *proc.root_authority();
        let prepared_target = self
            .target
            .take()
            .expect("active creating target")
            .mark_prepared(|status| create_diagnostic::note_prepared(pid, &root, status))?;
        Ok(SpawnInitialImagePreparedCustodyV1 {
            target: Some(prepared_target),
            policy: Some(policy),
            admission: self.admission,
        })
    }
}

impl SpawnInitialImagePreparedCustodyV1 {
    fn proc(&self) -> &uproc::ProcCap {
        self.target.as_ref().expect("active prepared target").proc()
    }

    fn bootstrap_delivery_epoch(&self) -> Option<u64> {
        match self.admission {
            InitialImageAdmissionSelectionV1::Bootstrap(_) => self
                .target
                .as_ref()
                .expect("active prepared target")
                .bootstrap_delivery_epoch(),
            _ => None,
        }
    }

    fn prepare_bootstrap_publication_exact(
        &mut self,
        scheduler_stage: sched::StagedTaskIdentityV1,
        qos: &SpawnInitialImageQosReceiptV1,
        pending_plan_digest: Digest256,
    ) -> libos_common::Result<()> {
        let pid = self.proc().pid();
        let delivery_epoch = self
            .bootstrap_delivery_epoch()
            .ok_or(libos_common::Error::PermissionDenied)?;
        if scheduler_stage.pid != pid || scheduler_stage.stage_epoch == 0 || qos.pid != pid {
            return Err(libos_common::Error::PermissionDenied);
        }
        let policy = self.policy.as_mut().expect("policy cleanup custody");
        if policy.bootstrap_precommit.is_some() {
            return Err(libos_common::Error::PermissionDenied);
        }
        policy.bootstrap_precommit = Some(BootstrapSpawnPrecommitIdentityV1 {
            scheduler_stage,
            qos_pid: qos.pid,
            delivery_epoch,
            pending_plan_digest,
        });
        Ok(())
    }

    fn target_binding(&self) -> Option<abi::execution_creation::ExecutionCreationBindingV1> {
        self.target
            .as_ref()
            .expect("active prepared target")
            .binding()
    }

    fn target_address_space_incarnation(&self) -> Option<u64> {
        self.target
            .as_ref()
            .expect("active prepared target")
            .address_space_incarnation()
    }

    fn endpoint_bound_binding(
        &self,
    ) -> Option<abi::execution_creation::ExecutionCreationBindingV1> {
        match self.admission {
            InitialImageAdmissionSelectionV1::EndpointBound(binding) => Some(binding),
            InitialImageAdmissionSelectionV1::LocalDirect(_)
            | InitialImageAdmissionSelectionV1::Bootstrap(_) => None,
        }
    }

    fn abort(mut self) -> libos_common::Result<abi::proc::EnvAbortReceiptV1> {
        self.policy
            .as_ref()
            .expect("policy cleanup custody")
            .cleanup
            .retire_endpoint_projection_precommit_exact()?;
        self.policy
            .as_ref()
            .expect("policy cleanup custody")
            .cleanup
            .withdraw_binding_delegations_exact()?;
        let abort = self
            .target
            .take()
            .expect("active prepared target")
            .abort_exact();
        let receipt = match abort {
            Ok(receipt) => receipt,
            Err(uproc::InitialImageExactAbortErrorV1::Failed(error)) => return Err(error),
            Err(uproc::InitialImageExactAbortErrorV1::ReceiptReplayPending(pending)) => {
                self.policy
                    .as_mut()
                    .expect("policy cleanup custody")
                    .cleanup
                    .retain_abort_receipt_replay_pending_infallible(pending);
                return Err(libos_common::Error::WouldBlock);
            }
        };
        complete_initial_image_policy_after_exact_target_abort_v1(
            self.policy.take().expect("policy cleanup custody"),
            receipt,
        )
    }

    fn commit_exact(
        mut self,
        plan: &NamespaceProvisioningPlan,
        scheduler_stage: sched::StagedTaskIdentityV1,
        endpoint_permit: Option<abi::execution_lifecycle::ExecutionLifecyclePermitSelectorV1>,
    ) -> libos_common::Result<SpawnInitialImageCommittedCustodyV1> {
        let expected_pid = self.proc().pid();
        if scheduler_stage.pid != expected_pid || scheduler_stage.stage_epoch == 0 {
            return Err(libos_common::Error::PermissionDenied);
        }
        let is_bootstrap = matches!(
            self.admission,
            InitialImageAdmissionSelectionV1::Bootstrap(_)
        );
        let target = self.target.take().expect("active prepared target");
        let policy = self.policy.take().expect("policy cleanup custody");
        let bootstrap_precommit = policy.bootstrap_precommit;
        if is_bootstrap
            && bootstrap_precommit.is_none_or(|identity| {
                identity.scheduler_stage != scheduler_stage || identity.qos_pid != expected_pid
            })
        {
            return Err(libos_common::Error::PermissionDenied);
        }
        let acl_lease_generation = policy.acl_scope.lease_generation();
        let run_admission = match self.admission {
            InitialImageAdmissionSelectionV1::EndpointBound(creation_binding) => {
                uproc::InitialImageRunAdmissionV1::EndpointBound {
                    creation_binding,
                    permit: endpoint_permit.ok_or(libos_common::Error::PermissionDenied)?,
                }
            }
            InitialImageAdmissionSelectionV1::LocalDirect(creation_binding) => {
                if endpoint_permit.is_some() {
                    return Err(libos_common::Error::PermissionDenied);
                }
                uproc::InitialImageRunAdmissionV1::LocalDirect { creation_binding }
            }
            InitialImageAdmissionSelectionV1::Bootstrap(admission) => {
                if endpoint_permit.is_some() {
                    return Err(libos_common::Error::PermissionDenied);
                }
                uproc::InitialImageRunAdmissionV1::Bootstrap { admission }
            }
        };
        let commit_receipt = target.commit_with_prepared_namespace_acl_exact_v1(
            plan,
            acl_lease_generation,
            policy,
            run_admission,
        )?;
        let (proc_cap, policy_custody, bootstrap_publication) = commit_receipt.into_parts();
        let mut cleanup_custody = policy_custody.cleanup;
        match (&bootstrap_publication, bootstrap_precommit) {
            (Some(publication), Some(identity))
                if publication.matches_exact(proc_cap.pid(), identity.delivery_epoch) => {}
            (None, None) => cleanup_custody
                .mark_kernel_committed_scheduler_pending()
                .map_err(map_policy_custody_error_v1)?,
            _ => return Err(libos_common::Error::PermissionDenied),
        }
        Ok(SpawnInitialImageCommittedCustodyV1 {
            proc_cap,
            cleanup: cleanup_custody,
            scheduler_stage,
            bootstrap_publication,
            bootstrap_precommit,
        })
    }
}

fn complete_initial_image_policy_after_exact_target_abort_v1(
    policy: SpawnInitialImagePolicyCustodyV1,
    receipt: uproc::InitialImageExactAbortReceiptV1,
) -> libos_common::Result<abi::proc::EnvAbortReceiptV1> {
    let SpawnInitialImagePolicyCustodyV1 { cleanup, .. } = policy;
    let (known_absent, diagnostic_receipt): (
        Option<InitialImageCleanupKnownAbsentReservationV1<'static>>,
        abi::proc::EnvAbortReceiptV1,
    ) = cleanup
        .confirm_target_absent_after_exact_abort(receipt)
        .map_err(map_policy_custody_error_v1)?;
    drop(known_absent);
    Ok(diagnostic_receipt)
}

impl SpawnInitialImageCommittedCustodyV1 {
    fn proc(&self) -> &uproc::ProcCap {
        &self.proc_cap
    }

    fn publication_inputs_match(
        &self,
        scheduler_receipt: &sched::StagedTaskPublishedReceiptV1,
        qos_receipt: &SpawnInitialImageQosReceiptV1,
    ) -> bool {
        scheduler_receipt.identity() == self.scheduler_stage
            && self.scheduler_stage.pid == self.proc_cap.pid()
            && qos_receipt.pid == self.proc_cap.pid()
    }

    /// EndpointBound queue may already be visible. Preserve this owner and all
    /// caller claims if the active-ledger suffix fails; Bootstrap is separate.
    fn publish_endpoint_active_retained(
        &mut self,
        scheduler_receipt: &sched::StagedTaskPublishedReceiptV1,
        qos_receipt: &SpawnInitialImageQosReceiptV1,
    ) -> libos_common::Result<()> {
        if !self.publication_inputs_match(scheduler_receipt, qos_receipt)
            || self.bootstrap_publication.is_some()
            || self.bootstrap_precommit.is_some()
        {
            return Err(libos_common::Error::PermissionDenied);
        }
        self.cleanup
            .publish_active_retained()
            .map_err(map_policy_custody_error_v1)?;
        Ok(())
    }

    fn publish_scheduler_active(
        self,
        scheduler_receipt: sched::StagedTaskPublishedReceiptV1,
        qos_receipt: SpawnInitialImageQosReceiptV1,
    ) -> libos_common::Result<uproc::ProcCap> {
        if !self.publication_inputs_match(&scheduler_receipt, &qos_receipt) {
            return Err(libos_common::Error::PermissionDenied);
        }
        let Self {
            proc_cap,
            cleanup,
            scheduler_stage,
            bootstrap_publication,
            bootstrap_precommit,
        } = self;
        match (bootstrap_publication, bootstrap_precommit) {
            (Some(publication), Some(identity))
                if identity.scheduler_stage == scheduler_stage
                    && identity.qos_pid == qos_receipt.pid =>
            {
                cleanup
                    .publish_bootstrap_active(publication, identity.delivery_epoch)
                    .map_err(map_policy_custody_error_v1)?;
            }
            (None, None) => {
                cleanup
                    .publish_active()
                    .map_err(map_policy_custody_error_v1)?;
            }
            _ => return Err(libos_common::Error::PermissionDenied),
        }
        Ok(proc_cap)
    }
}

impl Drop for SpawnPlan {
    fn drop(&mut self) {
        if let Some(owners) = self.take_fresh_claim_owners() {
            rollback_abandoned_fresh_claim_owners_v1(owners);
        }
        self.abort_dynamic_namespace_precommit();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
struct ManifestAudit {
    requested: u32,
    granted: u32,
    denied_required: u32,
    denied_optional: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ResolvedManifestCap {
    res_id: u32,
    rights: u32,
    domain: CapabilityDomain,
    required: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SpawnFailure {
    status: u32,
    reason: u32,
}

impl SpawnFailure {
    const fn denied(reason: u32) -> Self {
        Self {
            status: SPAWN_RESP_STATUS_DENIED,
            reason,
        }
    }

    const fn internal(reason: u32) -> Self {
        Self {
            status: SPAWN_RESP_STATUS_ERROR,
            reason,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum SpawnResponseDiagnostic {
    #[cfg(any(
        test,
        all(
            target_arch = "aarch64",
            target_os = "none",
            feature = "resident-images"
        )
    ))]
    Supervisor(abi::supervisor_turn::Receipt),
    InitialActivationFailure(abi::initial_image_activation::FailureObservationV1),
    GioIdentity(libos_common::gio_probe::SpawnIdentityV1),
    LinuxCompatReady(abi::spawn::LinuxCompatReadyV1),
}

struct SpawnResponsePacket {
    payload: [u8; size_of::<SpawnResponseV2>()],
    owner_flags: u32,
    deferred_endpoint_bound: Option<execution_lifecycle_production::PendingEndpointBoundHandleV1>,
    /// One exclusive diagnostic draft, allocated only when present. Keeping
    /// it out of every queue slot preserves the compact packet bound.
    diagnostic: Option<Box<SpawnResponseDiagnostic>>,
}

struct PendingSpawnResponse {
    packet: SpawnResponsePacket,
    trace_id: u64,
    /// Present only after the exact private cold admission. Deferred packet
    /// replacement preserves this pair and the original transport trace.
    #[cfg(feature = "gtk-cold-search119")]
    cold_trace: Option<libos_common::gtk_cold_capture::TracePair>,
    /// Original consumer-bound GTK request seq; zero is not a candidate.
    /// Deferred packet replacement must not change this or `trace_id`.
    /// It grants no process/transport authority and cannot affect its result.
    #[cfg_attr(not(feature = "mac-graphics-interaction12"), allow(dead_code))]
    gtk_startup_request_seq: u64,
}

struct SpawnServerState {
    req_ring: Option<SpawnRing>,
    resp_ring: Option<SpawnRing>,
    response_drain: [Option<ResponseDrain>; 2],
    pending_responses: SpawnRingConsumeSinkV2<PendingSpawnResponse, MAX_PENDING_RESPONSES_TOTAL>,
    req_doorbell: Option<Capability>,
    resp_governor: DoorbellGovernor,
    resp_doorbell: Option<Capability>,
    mapping: SpawnRingCpuMappingV1,
    initialized: bool,
    diag_state: DiagGrantState,
}

impl SpawnServerState {
    const fn new() -> Self {
        Self {
            req_ring: None,
            resp_ring: None,
            response_drain: [None; 2],
            pending_responses: SpawnRingConsumeSinkV2::new(),
            req_doorbell: None,
            resp_governor: DoorbellGovernor::new(DoorbellGovernorConfig::conservative()),
            resp_doorbell: None,
            mapping: SpawnRingCpuMappingV1::new(),
            initialized: false,
            diag_state: DiagGrantState::new(),
        }
    }
}

#[derive(Clone)]
struct DiagGrantState {
    telemetry_caps: Option<[Capability; telemetry_ring::TELEMETRY_RING_PAGE_COUNT]>,
    log_caps: Option<[Capability; log_ring::LOG_RING_PAGE_COUNT]>,
    telemetry_doorbell: Option<Capability>,
    telemetry_mapped: bool,
}

impl DiagGrantState {
    const fn new() -> Self {
        Self {
            telemetry_caps: None,
            log_caps: None,
            telemetry_doorbell: None,
            telemetry_mapped: false,
        }
    }
}

const INITIAL_IMAGE_CLEANUP_RETRY_THRESHOLD_V1: u32 = 8;
const INITIAL_IMAGE_CLEANUP_PROC_STATS_CAPACITY_V1: usize = 64;
static INITIAL_IMAGE_CLEANUP_LEDGER_V1: InitialImageCleanupLedgerV1 =
    InitialImageCleanupLedgerV1::new(INITIAL_IMAGE_CLEANUP_RETRY_THRESHOLD_V1);

struct OrchestratorInitialImageCleanupHooksV1;

fn retire_endpoint_resources_after_completion_candidate(pid: u32) -> Result<(), u32> {
    endpoint_mmio_probe::try_release_after_completion_candidate(pid).map_err(|_| 0x6380_0001u32)?;
    gpu_endpoint::try_retire_after_completion_candidate(pid).map_err(|_| 0x4752_0001u32)
}

fn classify_initial_image_target_observation_v1(
    pid: u32,
    snapshot: &abi::proc::ProcStatsSnapshotV1,
    entries: &[ProcStatEntryV1],
) -> InitialImageTargetObservationV1 {
    if let Some(entry) = entries.iter().find(|entry| entry.pid == pid) {
        return match entry.state {
            ProcStateV1::Running | ProcStateV1::Runnable | ProcStateV1::Dormant => {
                InitialImageTargetObservationV1::Live
            }
            ProcStateV1::Unknown => InitialImageTargetObservationV1::Pending,
        };
    }
    if snapshot.truncated_count != 0 {
        return InitialImageTargetObservationV1::Pending;
    }

    // Absence from a complete proc_stats snapshot is only a terminal
    // candidate. The ledger must still obtain an exact nonblocking
    // `wait(pid, true)` receipt before this can become teardown evidence.
    InitialImageTargetObservationV1::Terminal
}

fn libos_cleanup_retry_code_v1(error: libos_common::Error) -> u32 {
    match error {
        libos_common::Error::InvalidArgument => 1,
        libos_common::Error::PermissionDenied => 2,
        libos_common::Error::NotFound => 3,
        libos_common::Error::WouldBlock => 4,
        libos_common::Error::IOError => 5,
    }
}

fn classify_initial_image_abort_receipt_replay_v1(
    expected_pid: u32,
    result: Result<u32, libos_common::Error>,
) -> InitialImageAbortReceiptReplayV1 {
    match result {
        Ok(actual_pid) if actual_pid == expected_pid => InitialImageAbortReceiptReplayV1::Complete,
        Ok(_) => {
            InitialImageAbortReceiptReplayV1::FatalIdentityOrReceiptFailure { code: 0x6240_0001 }
        }
        Err(libos_common::Error::WouldBlock) => InitialImageAbortReceiptReplayV1::Pending,
        Err(error) => InitialImageAbortReceiptReplayV1::FatalIdentityOrReceiptFailure {
            code: libos_cleanup_retry_code_v1(error),
        },
    }
}

impl InitialImageCleanupHooksV1 for OrchestratorInitialImageCleanupHooksV1 {
    fn withdraw_binding_nonblocking(
        &mut self,
        request: &abi::iommu_control::BindingDelegationRequestV2,
    ) -> libos_common::iommu_binding_custody::BindingEffectResultV2 {
        libos_common::iommu_binding_custody::invoke_kernel_binding_effect_v2(request)
    }

    fn replay_abort_receipt_nonblocking(
        &mut self,
        selector: abi::proc::EnvAbortCapabilityV1,
    ) -> InitialImageAbortReceiptReplayV1 {
        let result = uproc::reconcile_initial_image_abort_receipt_exact(&selector)
            .map(|receipt| receipt.pid());
        classify_initial_image_abort_receipt_replay_v1(selector.target_pid, result)
    }

    fn observe_target_nonblocking(&mut self, pid: u32) -> InitialImageTargetObservationV1 {
        let mut entries =
            [ProcStatEntryV1::default(); INITIAL_IMAGE_CLEANUP_PROC_STATS_CAPACITY_V1];
        let Some((snapshot, count)) = sched::proc_stats(&mut entries) else {
            return InitialImageTargetObservationV1::Pending;
        };
        classify_initial_image_target_observation_v1(pid, &snapshot, &entries[..count])
    }

    fn request_kill_nonblocking(&mut self, pid: u32) -> InitialImageTargetOperationV1 {
        match uproc::kill(pid) {
            Ok(()) => InitialImageTargetOperationV1::Complete,
            Err(libos_common::Error::NotFound) => InitialImageTargetOperationV1::NotFound,
            Err(libos_common::Error::WouldBlock) => InitialImageTargetOperationV1::Pending,
            Err(error) => InitialImageTargetOperationV1::RetryableFailure {
                code: libos_cleanup_retry_code_v1(error),
            },
        }
    }

    fn read_target_completion_nonblocking(
        &mut self,
        pid: u32,
        mode: crate::spawn_server::initial_image_cleanup::InitialImageCompletionReadV1,
    ) -> InitialImageTargetReapV1 {
        use crate::spawn_server::initial_image_cleanup::InitialImageCompletionReadV1;
        let completion = match mode {
            InitialImageCompletionReadV1::ConsumeOwned => uproc::wait(pid, true),
            InitialImageCompletionReadV1::ObservePublished => lc::observe_exit_status(pid),
        };
        match completion {
            Ok(Some(_)) => match retire_endpoint_resources_after_completion_candidate(pid) {
                Ok(()) => InitialImageTargetReapV1::Terminal,
                Err(code) => InitialImageTargetReapV1::RetryableFailure { code },
            },
            Ok(None) => InitialImageTargetReapV1::Pending,
            Err(libos_common::Error::NotFound) => {
                // A peer may already have consumed the wait status. Absence is
                // only a readiness candidate: the Kernel independently refuses
                // RELEASE until the exact projection's descriptor/TLBI ledger
                // is known terminal. No Drop/PID absence creates that terminal.
                match retire_endpoint_resources_after_completion_candidate(pid) {
                    Ok(()) => InitialImageTargetReapV1::NotFound,
                    Err(code) => InitialImageTargetReapV1::RetryableFailure { code },
                }
            }
            Err(libos_common::Error::WouldBlock) => InitialImageTargetReapV1::Pending,
            Err(error) => InitialImageTargetReapV1::RetryableFailure {
                code: libos_cleanup_retry_code_v1(error),
            },
        }
    }

    fn acl_reclaim_readiness_nonblocking(
        &mut self,
        _key: InitialImagePolicyCleanupKeyV1,
    ) -> InitialImagePolicyReclaimV1 {
        InitialImagePolicyReclaimV1::Complete
    }

    fn namespace_reclaim_readiness_nonblocking(
        &mut self,
        _key: InitialImagePolicyCleanupKeyV1,
        _frontier: crate::spawn_server::initial_image_cleanup::InitialImagePolicyFrontierV1,
    ) -> InitialImagePolicyReclaimV1 {
        InitialImagePolicyReclaimV1::Complete
    }
}

/// One cleanup pass. `None` is the existing fail-closed stop (the spawn tick
/// is skipped); `Some` carries the ledger's next real deadline, the only time
/// cleanup needs the loop when no producer bit arrives.
fn drive_one_initial_image_cleanup_due_v1(now_ms: u64) -> Option<loop_wake::LoopWakeNeedV1> {
    let mut hooks = OrchestratorInitialImageCleanupHooksV1;
    let next_due = INITIAL_IMAGE_CLEANUP_LEDGER_V1
        .drive_one_due(now_ms, &mut hooks)
        .map(|_| execution_lifecycle_production::release_one_known_closed_publication_v1())
        .and_then(|()| INITIAL_IMAGE_CLEANUP_LEDGER_V1.next_due_ms());
    match next_due {
        Ok(due_ms) => Some(loop_wake::LoopWakeNeedV1::deadline(due_ms)),
        Err(error) => {
            loop_observation().stop(
                libos_common::orchestrator_loop_observation::StopKind::CleanupFailClosed,
                &error,
            );
            serial_println!(
                "[ORCH][SPAWN] initial-image cleanup ledger fail-closed err={:?} action=skip_spawn_tick role=cleanup_ledger acceptance_eligible=0 release_proof=0",
                error
            );
            None
        }
    }
}

static SPAWN_STATE: Mutex<SpawnServerState> = Mutex::new(SpawnServerState::new());
static SPAWN_RESP_PUSH_LOG: AtomicU32 = AtomicU32::new(0);
static SPAWN_CAPS_LOGGED: AtomicBool = AtomicBool::new(false);
static SPAWN_TRANSPORT_POISONED: AtomicBool = AtomicBool::new(false);

/// Bounded heartbeat of the native D4 loop for host failure observation. Only
/// this loop writes it; it never feeds a service decision, wait or retry.
#[used]
#[unsafe(no_mangle)]
static KAGIROI_ORCHESTRATOR_LOOP_OBSERVATION_V1:
    libos_common::orchestrator_loop_observation::Memory =
    libos_common::orchestrator_loop_observation::Memory::new();

fn loop_observation() -> &'static libos_common::orchestrator_loop_observation::Memory {
    &KAGIROI_ORCHESTRATOR_LOOP_OBSERVATION_V1
}

/// The loop's one registered wait per pass, bracketed for the heartbeat. Its
/// result is recorded and discarded: progress comes only from the state the
/// next pass reads, never from the completion bits or a timeout rule.
fn observed_registered_wait(wait: loop_wake::LoopWaitV1) {
    loop_observation().wait_entered();
    let errno = match kagiroi_rt::wait::try_wait_completion_timeout(wait.mask, wait.timeout_ms) {
        Ok(_) => 0,
        Err(status) => status.errno,
    };
    loop_observation().wait_returned(errno);
}

/// What can create work for the next pass. Producers ring the bits in
/// `loop_wake::loop_event_mask_v1`; TIMER0 is only a real deadline or the
/// next tick for unfinished work whose producer rings no bit.
fn loop_wake_need_v1(
    bootstrap: &native_bootstrap::NativeBootstrapDriverV1,
    cleanup: Option<loop_wake::LoopWakeNeedV1>,
) -> loop_wake::LoopWakeNeedV1 {
    use loop_wake::LoopWakeNeedV1 as Need;
    // Qualification may need a tick while waiting on the receiver's shared
    // memory. This only observes the stage machines.
    let endpoints = Need::unfinished(
        crate::iommu_bootstrap::display_input_readiness()
            == crate::iommu_bootstrap::EndpointActivationReadiness::Pending
            || crate::iommu_bootstrap::storage_projection_readiness()
                == crate::iommu_bootstrap::EndpointActivationReadiness::Pending,
    );
    let need = execution_lifecycle_production::lifecycle_wake_need_v1()
        .earliest(endpoints)
        .earliest(proc_ipc_parent::wake_need());
    // A fail-closed cleanup ledger skips the native drive/service below, so
    // neither can progress until the next lifecycle or input pass.
    match cleanup {
        Some(cleanup) => need
            .earliest(cleanup)
            .earliest(Need::unfinished(bootstrap.drive_pass_pending()))
            .earliest(spawn_transport_wake_need_v1()),
        None => need,
    }
}

/// Request lanes are edge-signalled (empty -> non-empty) and consumed one
/// request per lane per pass, so a non-empty lane needs another pass without
/// a new bit. A response waiting for ring space and GPU diagnostics waiting
/// for publication have no producer bit either. Deferred endpoint-bound
/// responses are covered by `lifecycle_wake_need_v1`.
fn spawn_transport_wake_need_v1() -> loop_wake::LoopWakeNeedV1 {
    let diagnostics_pending =
        gpu_progress::publication_pending() || gpu_armed::publication_pending();
    let state = SPAWN_STATE.lock();
    let request_lane_nonempty = state.req_ring.as_ref().is_some_and(|ring| {
        [SpawnRingLaneV2::DisplayOs, SpawnRingLaneV2::IoOs]
            .into_iter()
            .any(|lane| ring.lane_fill_len(lane).map_or(true, |fill| fill != 0))
    });
    let direct_response_pending = state
        .pending_responses
        .iter()
        .any(|pending| pending.packet.deferred_endpoint_bound.is_none());
    spawn_transport_wake_need_from_v1(
        state.initialized,
        request_lane_nonempty,
        direct_response_pending,
        diagnostics_pending,
    )
}

fn spawn_transport_wake_need_from_v1(
    initialized: bool,
    request_lane_nonempty: bool,
    direct_response_pending: bool,
    diagnostics_pending: bool,
) -> loop_wake::LoopWakeNeedV1 {
    loop_wake::LoopWakeNeedV1::unfinished(
        initialized && (request_lane_nonempty || direct_response_pending || diagnostics_pending),
    )
}

fn halt_initial_lifecycle_replacement_generation_v1(
    error: execution_lifecycle_production::ExecutionLifecycleProductionErrorV1,
) -> ! {
    loop_observation().stop(
        libos_common::orchestrator_loop_observation::StopKind::LifecycleHalt,
        &error,
    );
    serial_println!(
        "[ORCH][BOOT][HALT] initial lifecycle replacement generation invalid err={:?} action=fail_closed acceptance_eligible=0 release_proof=0",
        error
    );
    loop {
        wait(WaitSet::TIMER0);
    }
}

fn run_initial_lifecycle_replacement_generation_v1(boot_info: &BootInfo) -> ! {
    let mut bootstrap = native_bootstrap::NativeBootstrapDriverV1::new();
    let mut launch_images = LaunchImageWarmup::new();
    #[cfg(all(
        target_arch = "aarch64",
        target_os = "none",
        feature = "resident-images"
    ))]
    let mut controller = resident::Driver::new();
    loop {
        #[cfg(all(
            target_arch = "aarch64",
            target_os = "none",
            feature = "resident-images"
        ))]
        controller.step(boot_info, &mut bootstrap, &mut launch_images);
        #[cfg(not(all(
            target_arch = "aarch64",
            target_os = "none",
            feature = "resident-images"
        )))]
        initial_lifecycle_pass(boot_info, &mut bootstrap, &mut launch_images);
    }
}

/// A complete pass owns one lifecycle drive, cleanup decision and registered
/// wait. The same bootstrap and warmup state stay with the sole outer runner.
fn initial_lifecycle_pass(
    boot_info: &BootInfo,
    bootstrap: &mut native_bootstrap::NativeBootstrapDriverV1,
    launch_images: &mut LaunchImageWarmup,
) {
    use libos_common::orchestrator_loop_observation::{Stage, StopKind};
    loop_observation().pass();
    #[cfg(all(target_arch = "aarch64", feature = "mac-graphics-interaction12"))]
    startup_wait_observation::service_entry();
    let ready = match execution_lifecycle_production::drive_execution_lifecycle_production_v1() {
        Ok(ready) => ready,
        Err(error) => halt_initial_lifecycle_replacement_generation_v1(error),
    };
    loop_observation().stage(Stage::Lifecycle);
    #[cfg(all(
        target_arch = "aarch64",
        target_os = "none",
        feature = "resident-images"
    ))]
    resident::record(resident::Stage::Pass);
    #[cfg(all(target_arch = "aarch64", feature = "mac-graphics-interaction12"))]
    startup_wait_observation::service_stage_end(
        libos_common::mac_graphics_orchestrator_span::ServiceStage::ExecutionLifecycle,
    );
    // The lifecycle-client mutex is released before any resource or
    // creation callback. Retained unknown creations continue cleanup even
    // after the native bootstrap driver has stopped issuing requests.
    let _ = crate::iommu_bootstrap::service_input_lifecycle();
    loop_observation().stage(Stage::Input);
    #[cfg(all(target_arch = "aarch64", feature = "mac-graphics-interaction12"))]
    startup_wait_observation::service_stage_end(
        libos_common::mac_graphics_orchestrator_span::ServiceStage::InputLifecycle,
    );
    // A child's notification wakes this loop through the same bit as every
    // EventTx here: the parent looks at its IPC page again on each pass.
    proc_ipc_parent::poll();
    let cleanup = drive_one_initial_image_cleanup_due_v1(authority_now_ms());
    let cleanup_ready = cleanup.is_some();
    // The value that call just produced; the record reads no clock itself.
    loop_observation().cleanup(
        cleanup_ready,
        SPAWN_AUTHORITY_LAST_MS.load(Ordering::Acquire),
    );
    #[cfg(all(target_arch = "aarch64", feature = "mac-graphics-interaction12"))]
    startup_wait_observation::service_stage_end(
        libos_common::mac_graphics_orchestrator_span::ServiceStage::Cleanup,
    );
    if cleanup_ready {
        let drive_stop = bootstrap.drive(boot_info, ready);
        loop_observation().stage(Stage::BootstrapDrive);
        if let Some(stop) = drive_stop {
            loop_observation().stop(StopKind::BootstrapDriveStopped, &stop);
            serial_println!(
                "[ORCH][BOOT] native bootstrap stopped reason={:?} role=diagnostic_fallback acceptance_eligible=0 release_proof=0",
                stop
            );
        }
        if let Some(rejection) = bootstrap.take_precreate_rejection_notice() {
            loop_observation().stop(StopKind::PrecreateRejected, &rejection.reason);
            serial_println!(
                "[ORCH][BOOT] native target rejected before create target_pid={} reason={:?} projection_digest={:02x?} create_attempted=0 delivery_started=0 role=diagnostic_fallback acceptance_eligible=0 release_proof=0",
                rejection.target_pid,
                rejection.reason,
                rejection.projection_digest
            );
        }
        let service_stop = bootstrap.service(boot_info);
        #[cfg(all(
            target_arch = "aarch64",
            target_os = "none",
            feature = "resident-images"
        ))]
        resident::record(resident::Stage::Service);
        loop_observation().stage(Stage::BootstrapService);
        if let Some(stop) = service_stop {
            loop_observation().stop(StopKind::BootstrapServiceStopped, &stop);
            serial_println!(
                "[ORCH][BOOT] native bootstrap stopped reason={:?} role=diagnostic_fallback acceptance_eligible=0 release_proof=0",
                stop
            );
        }
    }
    // A blocking Kernel boundary lets the separately published peer run.
    // It returns on the spawn request doorbell (IPC_STOR), the Kernel's
    // creator-event readiness (EXECUTION_LIFECYCLE), or a real deadline.
    // Progress still comes only from EventTx/SPSC/lifecycle state, never
    // from a scheduler hint, timeout-success rule, or text marker.
    let now_ms = authority_now_ms();
    let need = loop_wake_need_v1(bootstrap, cleanup).earliest(launch_images.tick(now_ms));
    let wait = loop_wake::loop_wait_v1(need, now_ms);
    #[cfg(all(target_arch = "aarch64", feature = "mac-graphics-interaction12"))]
    post_drain_idle::observe_registered_wait(
        || observed_registered_wait(wait),
        startup_wait_observation::wait_enter,
        startup_wait_observation::wait_return,
    );
    #[cfg(not(all(target_arch = "aarch64", feature = "mac-graphics-interaction12")))]
    observed_registered_wait(wait);
}

pub fn run() -> ! {
    serial_write_line(b"[ORCH][BOOT][CHK] run-enter");
    if STARTED
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok()
    {
        serial_println!("[ORCH] orchestratoros spawn server start");
    }
    // Defensive: explicitly reset bootstrap state in case BSS wasn't cleared.
    BOOTSTRAP_DONE.store(false, Ordering::Relaxed);
    BOOTSTRAP_DISPLAY.store(false, Ordering::Relaxed);
    BOOTSTRAP_STORAGE.store(false, Ordering::Relaxed);
    BOOTSTRAP_NETWORK.store(false, Ordering::Relaxed);
    BOOTSTRAP_DIAG.store(false, Ordering::Relaxed);
    BOOT_LOG_COUNT.store(0, Ordering::Relaxed);

    let boot_info_ptr = BOOTINFO_UVA as *const BootInfo;
    let boot_info = unsafe { BootInfo::from_ptr(boot_info_ptr.cast::<u8>()) };
    if boot_info.is_none() {
        serial_write_line(b"[ORCH][BOOT][CHK] bootinfo-none");
        serial_println!("[ORCH] BootInfo unavailable; halt");
        loop {
            wait(WaitSet::TIMER0);
        }
    }
    if boot_info.is_some_and(|boot_info| {
        boot_info.has_abi_feature(abi::version::EXO_ABI_FEATURE_PROTECTED_ENDPOINT_V1)
    }) {
        // The feature-bearing replacement generation is a single canonical
        // route. Its first driver call must verify the complete immutable
        // lifecycle grant through syscall 631; failure never falls through to
        // the legacy Spawn V2 bootstrap. Native resource preparation follows
        // only after the exact lifecycle handoff reaches EntryLive.
        run_initial_lifecycle_replacement_generation_v1(boot_info.unwrap());
    }
    serial_write_line(b"[ORCH][BOOT][CHK] storage-shm-begin");
    if let Err(err) = storage_ipc_shm_init(boot_info_ptr) {
        serial_println!("[ORCH][FS] storage shm init err={:?}", err);
    }
    serial_write_line(b"[ORCH][BOOT][CHK] storage-shm-done");
    serial_write_line(b"[ORCH][BOOT][CHK] mounts-begin");
    if let Err(err) = libos_common::fs::apply_bootinfo_mounts(boot_info.unwrap()) {
        serial_println!("[ORCH][FS] bootinfo mounts err={:?}", err);
    }
    serial_write_line(b"[ORCH][BOOT][CHK] mounts-done");
    serial_write_line(b"[ORCH][BOOT][CHK] bootinfo-lite-begin");
    serial_println!("[ORCH][BOOT] bootinfo_lite init begin");
    if let Err(err) = bootinfo_lite::init_from_bootinfo(boot_info.unwrap()) {
        serial_write_line(b"[ORCH][BOOT][CHK] bootinfo-lite-fail");
        serial_println!("[ORCH][BOOT][HALT] bootinfo_lite init failed err={:?}", err);
        loop {
            wait(WaitSet::TIMER0);
        }
    }
    serial_write_line(b"[ORCH][BOOT][CHK] bootinfo-lite-ok");
    serial_println!("[ORCH][BOOT] bootinfo_lite init ok");
    init_shared_net_xchan_v1(boot_info_ptr);
    let self_pid = match kagiroi_rt::process::getpid() {
        Ok(pid) if pid == spawn_policy::ORCHESTRATOROS_PID => pid,
        Ok(pid) => {
            serial_println!(
                "[ORCH][BOOT][HALT] self identity mismatch expected={} actual={} action=fail_closed acceptance_eligible=0 release_proof=0",
                spawn_policy::ORCHESTRATOROS_PID,
                pid
            );
            loop {
                wait(WaitSet::TIMER0);
            }
        }
        Err(error) => {
            serial_println!(
                "[ORCH][BOOT][HALT] self identity unavailable error={:?} action=fail_closed acceptance_eligible=0 release_proof=0",
                error
            );
            loop {
                wait(WaitSet::TIMER0);
            }
        }
    };
    let boot_affinity = capture_boot_affinity_mask();
    serial_println!("[ORCH][QOS] boot affinity mask=0x{:x}", boot_affinity);
    maybe_apply_qos_self(self_pid);
    maybe_attach_reservation_self(self_pid);
    #[cfg(target_arch = "aarch64")]
    let mut idle = post_drain_idle::PostDrainIdleV1::new();
    let mut launch_images = LaunchImageWarmup::new();
    loop {
        spawn_server_tick(boot_info_ptr);
        spawn_authority_tick(authority_now_ms());
        if BOOTSTRAP_NETWORK.load(Ordering::Acquire) {
            nudge_network_service();
        }
        let _ = launch_images.tick(authority_now_ms());
        #[cfg(target_arch = "aarch64")]
        orchestrator_idle_wait(&mut idle);
        #[cfg(not(target_arch = "aarch64"))]
        orchestrator_idle_wait();
    }
}

/// The kernel hashes a file of the boot archive the first time its digest is
/// asked for, then keeps the result for the life of the kernel. The browser and
/// the CLI are hundreds of megabytes, so that first hash used to be paid inside
/// the user's first launch. Ask once, after the boot services are up, instead.
struct LaunchImageWarmup {
    /// Authority time (ms).
    not_before_ms: Option<u64>,
    next: usize,
    refusals: u8,
}

impl LaunchImageWarmup {
    /// The first moments after the services start belong to the desktop. A
    /// file that is not readable yet is asked for again after the same time.
    const SETTLE_MS: u64 = 1000;
    /// The archive is published while the desktop comes up. Stop asking for
    /// a file that stays unreadable: its launch hashes it as before.
    const REFUSALS: u8 = 20;
    const IMAGES: [(bool, &'static str); 2] = [
        (
            cfg!(feature = "codex-guest-image"),
            spawn_policy::OFFICIAL_CODEX_AARCH64_PATH,
        ),
        (
            cfg!(feature = "dawn-browser-image"),
            spawn_policy::DAWN_BROWSER_ELF_PATH,
        ),
    ];

    const fn new() -> Self {
        Self {
            not_before_ms: None,
            next: 0,
            refusals: 0,
        }
    }

    /// Returns what this work needs of the caller's next wait: a deadline
    /// while an image is still to be asked for, nothing once all are done.
    fn tick(&mut self, now_ms: u64) -> loop_wake::LoopWakeNeedV1 {
        self.step(
            now_ms,
            BOOTSTRAP_DONE.load(Ordering::Acquire),
            &Self::IMAGES,
            ioos::process_image_replacement::warm_boot_file_digest,
        )
    }

    /// Every image is asked for in the turn that reaches the deadline, since
    /// the turn after it may already be the user's launch.
    fn step(
        &mut self,
        now_ms: u64,
        services_up: bool,
        images: &[(bool, &str)],
        mut ask: impl FnMut(&str) -> bool,
    ) -> loop_wake::LoopWakeNeedV1 {
        use loop_wake::LoopWakeNeedV1::{At, EventOnly};
        if self.next >= images.len() || !services_up {
            return EventOnly;
        }
        let not_before = *self
            .not_before_ms
            .get_or_insert(now_ms.saturating_add(Self::SETTLE_MS));
        if now_ms < not_before {
            return At(not_before);
        }
        while let Some(&(installed, path)) = images.get(self.next) {
            if !installed || self.refusals >= Self::REFUSALS || ask(path) {
                self.next += 1;
                self.refusals = 0;
            } else {
                self.refusals += 1;
                let again = now_ms.saturating_add(Self::SETTLE_MS);
                self.not_before_ms = Some(again);
                return At(again);
            }
        }
        EventOnly
    }
}

#[cfg(test)]
mod launch_image_warmup_tests {
    use super::LaunchImageWarmup;
    use super::loop_wake::LoopWakeNeedV1::{At, EventOnly};
    use alloc::vec::Vec;

    const BOTH: [(bool, &str); 2] = [(true, "/a"), (true, "/b")];

    #[test]
    fn nothing_is_asked_before_the_services_are_up_and_settled() {
        let mut warmup = LaunchImageWarmup::new();
        let asked = core::cell::RefCell::new(Vec::new());
        let ask = |path: &str| {
            asked.borrow_mut().push(alloc::string::String::from(path));
            true
        };
        assert_eq!(warmup.step(5, false, &BOTH, ask), EventOnly);
        assert_eq!(warmup.step(10, true, &BOTH, ask), At(1010));
        assert_eq!(warmup.step(1009, true, &BOTH, ask), At(1010));
        assert!(asked.borrow().is_empty());
        // Both in the turn that reaches the deadline, then never again.
        assert_eq!(warmup.step(1010, true, &BOTH, ask), EventOnly);
        assert_eq!(warmup.step(9000, true, &BOTH, ask), EventOnly);
        assert_eq!(*asked.borrow(), ["/a", "/b"]);
    }

    #[test]
    fn a_file_not_installed_in_this_image_is_never_asked_for() {
        let mut warmup = LaunchImageWarmup::new();
        let mut asked = 0;
        let images = [(false, "/a"), (true, "/b")];
        assert_eq!(warmup.step(0, true, &images, |_| unreachable!()), At(1000));
        assert_eq!(
            warmup.step(1000, true, &images, |path| {
                assert_eq!(path, "/b");
                asked += 1;
                true
            }),
            EventOnly
        );
        assert_eq!(asked, 1);
    }

    #[test]
    fn an_unreadable_file_is_asked_again_after_the_interval_then_given_up() {
        let mut warmup = LaunchImageWarmup::new();
        let mut asked = Vec::new();
        assert_eq!(warmup.step(0, true, &BOTH, |_| unreachable!()), At(1000));
        let mut now = 1000;
        for _ in 0..LaunchImageWarmup::REFUSALS {
            let need = warmup.step(now, true, &BOTH, |path| {
                asked.push(alloc::string::String::from(path));
                false
            });
            assert_eq!(need, At(now + LaunchImageWarmup::SETTLE_MS));
            // A turn before the next deadline asks for nothing.
            assert_eq!(warmup.step(now + 1, true, &BOTH, |_| unreachable!()), need);
            now += LaunchImageWarmup::SETTLE_MS;
        }
        assert!(asked.iter().all(|path| path == "/a"));
        assert_eq!(asked.len(), usize::from(LaunchImageWarmup::REFUSALS));
        // The first file is left to its launch; the second is still asked for.
        let need = warmup.step(now, true, &BOTH, |path| {
            asked.push(alloc::string::String::from(path));
            true
        });
        assert_eq!(need, EventOnly);
        assert_eq!(asked.last().map(|path| path.as_str()), Some("/b"));
    }
}

#[cfg(target_arch = "aarch64")]
fn orchestrator_idle_wait(idle: &mut post_drain_idle::PostDrainIdleV1) {
    // All bounded work drains above precede this registration, with no spawn
    // state/authority lock held. IPC ready returns immediately; TIMER0 uses the
    // existing one-tick deadline for deferred owners/health/cleanup rechecks.
    let outcome = idle.wait_once(kagiroi_rt::wait::try_wait);
    if let Err(failure) = outcome {
        serial_println!(
            "[ORCH][IDLE] {{\"schema\":\"kagiroi.orchestrator.idle_wait_failure.v1\",\"role\":\"diagnostic_fallback\",\"errno\":{},\"flags\":{},\"trace_id\":{},\"retained\":true,\"fallback\":false,\"acceptance_eligible\":false,\"release_proof\":false}}",
            failure.errno,
            failure.flags,
            failure.trace_id
        );
        // The same retained owner posture as unknown bootstrap publication.
        // Static spawn/cleanup owners stay intact; rejection is never retried.
        bootstrap_pending_custody_fail_stop(idle);
    }
}

#[cfg(not(target_arch = "aarch64"))]
fn orchestrator_idle_wait() {
    // x86 TIMER0/reservation deadline precedence differs; preserve that lane.
    wait_nohang(WaitSet::IPC_STOR | WaitSet::TIMER0);
}

fn nudge_network_service() {
    let pid = spawn_policy::NETWORKOS_PID;
    let _ = kagiroi_rt::process::sched_set_next(0, pid);
    let _ = kagiroi_rt::process::sched_set_next(1, pid);
}

fn init_shared_net_xchan_v1(boot_info_ptr: *const BootInfo) {
    use libos_common::Error;

    let mut slots = 0usize;
    for slot_index in 0..abi::net::NET_XCHAN_V1_SLOT_COUNT {
        match NetSockServerIpcV1Slot::new(boot_info_ptr, slot_index) {
            Ok(_) => {
                slots = slots.saturating_add(1);
            }
            Err(Error::NotFound) => continue,
            Err(err) => {
                serial_println!(
                    "[ORCH][BOOT] net xchan v1 init failed slot={} err={:?}",
                    slot_index,
                    err
                );
                break;
            }
        }
    }
    if slots > 0 {
        serial_println!("[ORCH][BOOT] net xchan v1 headers init slots={}", slots);
    }
}

fn spawn_server_tick(boot_info_ptr: *const BootInfo) {
    let _ = crate::iommu_bootstrap::service_input_lifecycle();
    if drive_one_initial_image_cleanup_due_v1(authority_now_ms()).is_none() {
        return;
    }
    if SPAWN_TRANSPORT_POISONED.load(Ordering::Acquire)
        || EXACT_EPHEMERAL_PRIVATE_FILE_ROLLBACK_POISONED.load(Ordering::Acquire)
    {
        return;
    }
    let mut state = SPAWN_STATE.lock();
    if !state.initialized {
        if let Err(err) = spawn_transport_init(&mut state, boot_info_ptr) {
            let count = BOOT_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
            if count < ORCH_BOOT_LOG_LIMIT || count.is_power_of_two() {
                serial_println!("[ORCH][SPAWN] transport init err={:?}", err);
            }
            return;
        }
        serial_println!("[ORCH][SPAWN] transport init ok");
    }
    if !BOOTSTRAP_DONE.load(Ordering::Acquire) {
        bootstrap_services(&mut state, boot_info_ptr);
    }
    let _ = execution_lifecycle_production::drive_execution_lifecycle_production_v1();
    let _ = service_spawn_transport_v1(&mut state, boot_info_ptr);
}

// Both bootstrap owners use this same request/response consumer. The native
// D4 caller must never enter bootstrap_services and duplicate native creates.
fn service_spawn_transport_v1(
    state: &mut SpawnServerState,
    boot_info_ptr: *const BootInfo,
) -> Result<(), SpawnRingError> {
    drive_pending_endpoint_bound_responses_v1(state);
    let transport_result = refresh_req_doorbell(state)
        .and_then(|()| refresh_resp_doorbell(state))
        .and_then(|()| flush_pending_responses(state))
        .and_then(|()| poll_requests(state, boot_info_ptr))
        .and_then(|()| flush_pending_responses(state));
    #[cfg(feature = "mac-graphics-interaction12")]
    let transport_result = transport_result.and_then(|()| retirement_observation::flush(state));
    let transport_result = transport_result.and_then(|()| proc_ipc_parent::flush(state));
    if let Err(error) = transport_result {
        SPAWN_TRANSPORT_POISONED.store(true, Ordering::Release);
        state.initialized = false;
        state.req_doorbell = None;
        state.resp_doorbell = None;
        serial_println!(
            "[ORCH][SPAWN] transport poisoned err={:?} action=fail_stop role=orchestrator_spawn_transport acceptance_eligible=0 direct_merge=0 release_proof=0",
            error
        );
    }
    transport_result
}

#[cfg(test)]
fn spawn_authority_state() -> Option<crate::OrchestratorState> {
    with_spawn_authority_system(|sys| sys.state()).ok()
}

#[cfg(test)]
fn spawn_authority_failure_stage() -> Option<crate::FailureStage> {
    with_spawn_authority_system(|sys| sys.failure_stage())
        .ok()
        .flatten()
}

#[cfg(test)]
fn spawn_authority_storage_phase() -> Option<crate::StoragePhase> {
    with_spawn_authority_system(|sys| sys.storage_phase()).ok()
}

#[cfg(test)]
fn spawn_authority_identify_status() -> Option<u16> {
    with_spawn_authority_system(|sys| sys.identify_status())
        .ok()
        .flatten()
}

fn bootstrap_services(state: &mut SpawnServerState, boot_info_ptr: *const BootInfo) {
    if BOOTSTRAP_DONE.load(Ordering::Acquire) {
        return;
    }
    let targets = bootstrap_targets();
    advance_bootstrap_targets(&targets, |target| {
        bootstrap_spawn(
            state,
            boot_info_ptr,
            target.kind.expect("spawnable bootstrap target"),
            target.label,
        )
    });

    if targets
        .iter()
        .copied()
        .all(|target| bootstrap_target_done(&targets, target))
    {
        BOOTSTRAP_DONE.store(true, Ordering::Release);
    }
}

fn bootstrap_target_done(targets: &[BootstrapTarget], target: BootstrapTarget) -> bool {
    match target.kind {
        Some(_) => target.completed(),
        None => {
            let canonical_present = targets.iter().copied().any(|candidate| {
                candidate.kind.is_some()
                    && core::ptr::eq(candidate.service_flag, target.service_flag)
            });
            !canonical_present || target.completed()
        }
    }
}

fn advance_bootstrap_targets<F>(targets: &[BootstrapTarget], mut spawn: F)
where
    F: FnMut(BootstrapTarget) -> bool,
{
    for target in targets.iter().copied() {
        if target.completed() {
            continue;
        }
        match target.kind {
            Some(SandboxServiceKind::DISPLAY) if target.image.is_empty() => {
                serial_println!(
                    "[ORCH][BOOT] bootstrap skip node={} service={} reason=missing-kex",
                    target.node,
                    target.label
                );
                target.mark_completed();
            }
            Some(SandboxServiceKind::DIAGNOSTICS) if !bootstrap_diag_enabled() => {
                serial_println!(
                    "[ORCH][BOOT] diagnostics bootstrap deferred node={} service={} (disable override: KAGIROI_BOOTSTRAP_DIAGNOSTICS=0)",
                    target.node,
                    target.label
                );
                target.mark_completed();
            }
            Some(SandboxServiceKind::NETWORK) if !bootstrap_network_enabled() => {
                serial_println!(
                    "[ORCH][BOOT] network bootstrap deferred node={} service={} (disable override: KAGIROI_BOOTSTRAP_NETWORK=0)",
                    target.node,
                    target.label
                );
                target.mark_completed();
            }
            Some(_) => {
                if spawn(target) {
                    target.mark_completed();
                    continue;
                }
                break;
            }
            None => {
                // Split-topology aliases reuse the canonical bootstrap of the backing service.
                // They must not block later spawnable nodes when they appear earlier in order.
                continue;
            }
        }
    }
}

#[cfg(test)]
mod bootstrap_tests {
    #[test]
    fn prepared_factory_guard_rejects_only_third_binding_unprepared_before_child() {
        use libos_common::iommu_binding_custody::BindingSlotStateV2 as S;
        let (plan, _, _) = crate::iommu_bootstrap::modeled_graphics_transport_for_test();
        assert_eq!(plan.iommu_bindings().len(), 3);
        for gpu in [
            None,
            Some(S::PublicationAttempted),
            Some(S::Published),
            Some(S::WithdrawalAttempted),
            Some(S::Withdrawn),
        ] {
            let states = [Some(S::Prepared), Some(S::Prepared), gpu];
            let mut child_effects = 0;
            if super::all_plan_binding_slots_prepared_v1(&plan, |slot| {
                states.get(slot).copied().flatten()
            }) {
                child_effects += 1;
            }
            assert_eq!(child_effects, 0);
        }
        let owner =
            libos_common::iommu_binding_custody::IommuBindingCleanupCustodyV2::prepare(&plan)
                .unwrap();
        assert!(super::all_plan_binding_slots_prepared_v1(&plan, |slot| {
            owner.state(slot)
        }));
    }
    static PENDING_CUSTODY_TEST_LOCK: spin::Mutex<()> = spin::Mutex::new(());

    fn pending_fixture(
        epoch: u64,
    ) -> (
        super::BootstrapSpawnPendingKeyV1,
        super::BootstrapSpawnPendingOwnersV1,
    ) {
        use super::*;
        let pid = 5;
        let stage = sched::reserve_task_slot()
            .expect("test slot")
            .stage_exact(pid, 1)
            .expect("test stage");
        let plan = SpawnPlan {
            plan: NamespaceProvisioningPlan::root(),
            cap_count: 0,
            budget: EffectiveBudget {
                cpu_weight: 1,
                mem_bytes: 0,
                io_bytes_per_sec: 0,
            },
            dynamic_namespace_lease: None,
            fresh_claim_owners: Some(FreshClaimOwnerInventoryV1::new()),
        };
        let key = BootstrapSpawnPendingKeyV1 {
            pid,
            delivery_epoch: epoch,
            cleanup_epoch: 1,
            scheduler_stage: stage.identity(),
            plan_digest: libos_common::initial_image_registration::initial_image_plan_digest_v1(
                &plan.plan,
            ),
        };
        (
            key,
            BootstrapSpawnPendingOwnersV1 {
                stage: Some(stage),
                plan,
                qos: Some(SpawnInitialImageQosReceiptV1 { pid }),
                exact_consumer: None,
            },
        )
    }

    #[test]
    fn bootstrap_pending_call_unwind_retains_all_exact_owners_without_rollback() {
        use super::*;
        let _test = PENDING_CUSTODY_TEST_LOCK.lock();
        let (key, owners) = pending_fixture(17);
        let guard = BootstrapSpawnPendingGuardV1::reserve(key, owners).unwrap();
        advance_bootstrap_pending_frontier_infallible(
            key,
            BootstrapSpawnPendingFrontierV1::PublicationAttempted,
        );
        let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _guard = guard;
            panic!("test-only lost Kernel return");
        }));
        assert!(unwind.is_err());
        let retained = {
            let mut slots = BOOTSTRAP_SPAWN_PENDING_V1.lock();
            match &slots[key.pid as usize] {
                BootstrapSpawnPendingSlotV1::Retained {
                    key: actual,
                    _owners: owners,
                } => {
                    assert_eq!(*actual, key);
                    assert_eq!(
                        owners.stage.as_ref().unwrap().identity(),
                        key.scheduler_stage
                    );
                    assert_eq!(owners.qos.as_ref().unwrap().pid, key.pid);
                    assert!(owners.plan.fresh_claim_owners.is_some());
                }
                _ => panic!("unknown owners were not retained"),
            }
            // Test-only disposal: this fixture never called the Kernel.
            core::mem::replace(
                &mut slots[key.pid as usize],
                BootstrapSpawnPendingSlotV1::Vacant,
            )
        };
        drop(retained);
    }

    #[test]
    fn bootstrap_pending_success_recovers_once_and_cannot_match_a_replayed_stage() {
        use super::*;
        let _test = PENDING_CUSTODY_TEST_LOCK.lock();
        let (first, owners) = pending_fixture(18);
        let guard = BootstrapSpawnPendingGuardV1::reserve(first, owners).unwrap();
        advance_bootstrap_pending_frontier_infallible(
            first,
            BootstrapSpawnPendingFrontierV1::PublicationAttempted,
        );
        let recovered = guard.complete_after_active();
        assert_eq!(
            recovered.stage.as_ref().unwrap().identity(),
            first.scheduler_stage
        );
        assert!(matches!(
            BOOTSTRAP_SPAWN_PENDING_V1.lock()[first.pid as usize],
            BootstrapSpawnPendingSlotV1::Vacant
        ));
        drop(recovered);
        let (second, owners) = pending_fixture(19);
        assert_ne!(first.scheduler_stage, second.scheduler_stage);
        let guard = BootstrapSpawnPendingGuardV1::reserve(second, owners).unwrap();
        advance_bootstrap_pending_frontier_infallible(
            second,
            BootstrapSpawnPendingFrontierV1::PublicationAttempted,
        );
        assert!(
            !matches!(BOOTSTRAP_SPAWN_PENDING_V1.lock()[first.pid as usize],
            BootstrapSpawnPendingSlotV1::Reserved { key, .. } if key == first)
        );
        drop(guard.complete_after_active());
    }

    #[test]
    fn bootstrap_pending_reservation_failure_preserves_an_existing_slot() {
        use super::*;
        let _test = PENDING_CUSTODY_TEST_LOCK.lock();
        let (key, owners) = pending_fixture(20);
        let mut old = key;
        old.delivery_epoch = 19;
        BOOTSTRAP_SPAWN_PENDING_V1.lock()[key.pid as usize] =
            BootstrapSpawnPendingSlotV1::Reserved {
                key: old,
                frontier: BootstrapSpawnPendingFrontierV1::Precommit,
            };
        assert!(matches!(
            BootstrapSpawnPendingGuardV1::reserve(key, owners),
            Err(libos_common::Error::WouldBlock)
        ));
        assert!(
            matches!(BOOTSTRAP_SPAWN_PENDING_V1.lock()[key.pid as usize],
            BootstrapSpawnPendingSlotV1::Reserved { key: actual, .. } if actual == old)
        );
        BOOTSTRAP_SPAWN_PENDING_V1.lock()[key.pid as usize] = BootstrapSpawnPendingSlotV1::Vacant;
    }

    #[test]
    fn bootstrap_pending_precommit_unwind_releases_reservation_and_allows_same_pid() {
        use super::*;
        let _test = PENDING_CUSTODY_TEST_LOCK.lock();
        let (key, owners) = pending_fixture(21);
        let guard = BootstrapSpawnPendingGuardV1::reserve(key, owners).unwrap();
        assert_eq!(
            guard.failure(libos_common::Error::PermissionDenied),
            BootstrapSpawnFailureV1::Precommit(libos_common::Error::PermissionDenied)
        );
        let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _guard = guard;
            panic!("test-only precommit validation unwind");
        }));
        assert!(unwind.is_err());
        assert!(matches!(
            BOOTSTRAP_SPAWN_PENDING_V1.lock()[key.pid as usize],
            BootstrapSpawnPendingSlotV1::Vacant
        ));
        let (next, owners) = pending_fixture(22);
        drop(BootstrapSpawnPendingGuardV1::reserve(next, owners).unwrap());
        assert!(matches!(
            BOOTSTRAP_SPAWN_PENDING_V1.lock()[key.pid as usize],
            BootstrapSpawnPendingSlotV1::Vacant
        ));
    }

    #[test]
    fn bootstrap_pending_confirmed_abort_releases_slot_without_errno_inference() {
        use super::*;
        let _test = PENDING_CUSTODY_TEST_LOCK.lock();
        let (key, owners) = pending_fixture(23);
        let guard = BootstrapSpawnPendingGuardV1::reserve(key, owners).unwrap();
        advance_bootstrap_pending_frontier_infallible(
            key,
            BootstrapSpawnPendingFrontierV1::ConfirmedAbort,
        );
        assert_eq!(
            guard.failure(libos_common::Error::PermissionDenied),
            BootstrapSpawnFailureV1::ConfirmedAbort(libos_common::Error::PermissionDenied)
        );
        drop(guard);
        let (next, owners) = pending_fixture(24);
        let guard = BootstrapSpawnPendingGuardV1::reserve(next, owners).unwrap();
        advance_bootstrap_pending_frontier_infallible(
            next,
            BootstrapSpawnPendingFrontierV1::PublicationAttempted,
        );
        assert_eq!(
            guard.failure(libos_common::Error::PermissionDenied),
            BootstrapSpawnFailureV1::PublicationUnknown(libos_common::Error::PermissionDenied)
        );
        drop(guard);
        let retained = core::mem::replace(
            &mut BOOTSTRAP_SPAWN_PENDING_V1.lock()[next.pid as usize],
            BootstrapSpawnPendingSlotV1::Vacant,
        );
        drop(retained);
    }

    #[test]
    fn bootstrap_plan_mismatch_keeps_reserved_key_for_confirmed_abort_callback() {
        use super::*;
        let _test = PENDING_CUSTODY_TEST_LOCK.lock();
        static LEDGER: initial_image_cleanup::InitialImageCleanupLedgerV1 =
            initial_image_cleanup::InitialImageCleanupLedgerV1::new(3);
        let (mut key, owners) = pending_fixture(26);
        let cleanup = LEDGER
            .reserve_capacity()
            .unwrap()
            .bind_target_exact(key.pid, 0)
            .unwrap();
        key.cleanup_epoch = cleanup.custody_epoch();
        let original_plan_digest = Digest256::from_bytes([0x5a; 32]);
        assert_ne!(key.plan_digest, original_plan_digest);
        let policy = SpawnInitialImagePolicyCustodyV1 {
            cleanup,
            policy_key: None,
            plan_digest: original_plan_digest,
            acl_scope: libos_common::fs::NamespaceAclScopeV1::root(1, original_plan_digest),
            expected_pid: key.pid,
            bootstrap_precommit: Some(BootstrapSpawnPrecommitIdentityV1 {
                scheduler_stage: key.scheduler_stage,
                qos_pid: key.pid,
                delivery_epoch: key.delivery_epoch,
                pending_plan_digest: key.plan_digest,
            }),
        };
        let pending = BootstrapSpawnPendingGuardV1::reserve(key, owners).unwrap();
        // The exact callback uses this same saved key even when IOOS rejects
        // the caller plan against the original prepared-policy digest.
        let callback_key = policy.bootstrap_pending_key().unwrap();
        assert_eq!(callback_key, key);
        advance_bootstrap_pending_frontier_infallible(
            callback_key,
            BootstrapSpawnPendingFrontierV1::ConfirmedAbort,
        );
        assert_eq!(
            pending.failure(libos_common::Error::PermissionDenied),
            BootstrapSpawnFailureV1::ConfirmedAbort(libos_common::Error::PermissionDenied)
        );
        drop(pending);
        assert!(matches!(
            BOOTSTRAP_SPAWN_PENDING_V1.lock()[key.pid as usize],
            BootstrapSpawnPendingSlotV1::Vacant
        ));
        drop(policy);
    }

    #[test]
    fn bootstrap_registry_rollback_uses_typed_frontier_for_both_request_versions() {
        use super::*;
        for error in [
            libos_common::Error::PermissionDenied,
            libos_common::Error::WouldBlock,
            libos_common::Error::IOError,
        ] {
            for (failure, expected) in [
                (BootstrapSpawnFailureV1::Precommit(error), true),
                (BootstrapSpawnFailureV1::ConfirmedAbort(error), true),
                (BootstrapSpawnFailureV1::PublicationUnknown(error), false),
            ] {
                let calls = core::cell::Cell::new(0);
                assert_eq!(
                    rollback_bootstrap_precommit_registry_with_v1(failure, || {
                        calls.set(calls.get() + 1);
                        true
                    }),
                    expected
                );
                assert_eq!(calls.get(), usize::from(expected));
            }
        }
    }

    #[test]
    fn bootstrap_real_precommit_helper_classifies_qos_validation_and_reservation_failure() {
        use super::*;
        let _test = PENDING_CUSTODY_TEST_LOCK.lock();
        for failing_step in 0..3 {
            let (key, mut owners) = pending_fixture(30 + failing_step);
            if failing_step == 2 {
                BOOTSTRAP_SPAWN_PENDING_V1.lock()[key.pid as usize] =
                    BootstrapSpawnPendingSlotV1::Reserved {
                        key,
                        frontier: BootstrapSpawnPendingFrontierV1::Precommit,
                    };
            }
            let qos_calls = core::cell::Cell::new(0);
            let validation_calls = core::cell::Cell::new(0);
            let outcome = reserve_bootstrap_spawn_pending_with_v1(
                key,
                owners.stage.take().unwrap(),
                owners.plan,
                owners.exact_consumer.take(),
                |pid| {
                    qos_calls.set(qos_calls.get() + 1);
                    if failing_step == 0 {
                        Err(libos_common::Error::PermissionDenied)
                    } else {
                        Ok(SpawnInitialImageQosReceiptV1 { pid })
                    }
                },
                |identity, qos| {
                    validation_calls.set(validation_calls.get() + 1);
                    assert_eq!(identity, key.scheduler_stage);
                    assert_eq!(qos.pid, key.pid);
                    if failing_step == 1 {
                        Err(libos_common::Error::PermissionDenied)
                    } else {
                        Ok(())
                    }
                },
            );
            assert!(matches!(
                outcome,
                Err(BootstrapSpawnFailureV1::Precommit(_))
            ));
            assert_eq!(qos_calls.get(), 1);
            assert_eq!(validation_calls.get(), u32::from(failing_step != 0));
            let mut slots = BOOTSTRAP_SPAWN_PENDING_V1.lock();
            if failing_step == 2 {
                assert!(
                    matches!(slots[key.pid as usize], BootstrapSpawnPendingSlotV1::Reserved { key: actual, frontier: BootstrapSpawnPendingFrontierV1::Precommit } if actual == key)
                );
                slots[key.pid as usize] = BootstrapSpawnPendingSlotV1::Vacant;
            } else {
                assert!(matches!(
                    slots[key.pid as usize],
                    BootstrapSpawnPendingSlotV1::Vacant
                ));
            }
        }
        let (key, owners) = pending_fixture(33);
        drop(BootstrapSpawnPendingGuardV1::reserve(key, owners).unwrap());
    }

    #[test]
    fn bootstrap_stage_missing_and_unwind_retain_stage_plan_claims_and_consumer() {
        use super::*;
        let _test = PENDING_CUSTODY_TEST_LOCK.lock();
        for unwind in [false, true] {
            let (key, mut owners) = pending_fixture(if unwind { 35 } else { 34 });
            owners
                .plan
                .fresh_claim_owners
                .as_mut()
                .unwrap()
                .try_retain(FreshClaimRollbackOwnerV1::new(Capability {
                    res_id: 17,
                    rights: 1,
                    mac: 1,
                }))
                .unwrap();
            owners.exact_consumer = Some(ExactEphemeralPrivateFileConsumerBindingV1 {
                permit: abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1::new(1, 2, [3; 32], [4; 32]).unwrap(),
                consumer_pid: key.pid,
                rollback_armed: true,
            });
            let mut pending = BootstrapSpawnPendingGuardV1::reserve(key, owners).unwrap();
            advance_bootstrap_pending_frontier_infallible(
                key,
                BootstrapSpawnPendingFrontierV1::PublicationAttempted,
            );
            if unwind {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    publish_bootstrap_stage_retained_with_v1(&mut pending, |stage| {
                        assert_eq!(stage.identity(), key.scheduler_stage);
                        panic!("test-only scheduler publication unwind");
                    })
                }));
                assert!(result.is_err());
            } else {
                sched::remove_task(key.pid);
                assert!(matches!(
                    publish_bootstrap_stage_retained_with_v1(
                        &mut pending,
                        sched::StagedTask::publish_exact_retained
                    ),
                    Err(BootstrapSpawnFailureV1::PublicationUnknown(_))
                ));
            }
            assert_eq!(
                pending
                    .owners
                    .as_ref()
                    .unwrap()
                    .stage
                    .as_ref()
                    .unwrap()
                    .identity(),
                key.scheduler_stage
            );
            drop(pending);
            let retained = core::mem::replace(
                &mut BOOTSTRAP_SPAWN_PENDING_V1.lock()[key.pid as usize],
                BootstrapSpawnPendingSlotV1::Vacant,
            );
            let BootstrapSpawnPendingSlotV1::Retained {
                key: actual,
                _owners: mut owners,
            } = retained
            else {
                panic!("unknown custody missing");
            };
            assert_eq!(actual, key);
            assert_eq!(
                owners.stage.as_ref().unwrap().identity(),
                key.scheduler_stage
            );
            assert_eq!(owners.plan.fresh_claim_owners.as_ref().unwrap().len(), 1);
            assert!(owners.exact_consumer.as_ref().unwrap().rollback_armed);
            // The test never submitted these synthetic capabilities to the
            // Kernel. Dispose locally after checking retained actual owners.
            owners.plan.terminalize_fresh_claim_owners_on_success();
            owners
                .exact_consumer
                .take()
                .unwrap()
                .disarm_after_active_publication();
            drop(owners);
        }
    }
    use super::*;
    use abi::namespace::{NamespaceConfig, NamespaceId};
    use alloc::vec;

    #[test]
    fn abort_receipt_replay_retries_only_would_block() {
        let pid =
            abi::proc::PID_RESERVED_SERVICE_BOUND_V1 as u32 | (1 << abi::proc::PID_INDEX_BITS_V1);
        assert_eq!(
            classify_initial_image_abort_receipt_replay_v1(
                pid,
                Err(libos_common::Error::WouldBlock),
            ),
            InitialImageAbortReceiptReplayV1::Pending
        );
        assert_eq!(
            classify_initial_image_abort_receipt_replay_v1(pid, Ok(pid)),
            InitialImageAbortReceiptReplayV1::Complete
        );
        assert_eq!(
            classify_initial_image_abort_receipt_replay_v1(pid, Ok(pid + 1)),
            InitialImageAbortReceiptReplayV1::FatalIdentityOrReceiptFailure { code: 0x6240_0001 }
        );
        for (error, code) in [
            (libos_common::Error::InvalidArgument, 1),
            (libos_common::Error::PermissionDenied, 2),
            (libos_common::Error::NotFound, 3),
            // Raw EBUSY and transport failures are both surfaced by the
            // linux-compat errno boundary as IOError; neither is retryable.
            (libos_common::Error::IOError, 5),
        ] {
            assert_eq!(
                classify_initial_image_abort_receipt_replay_v1(pid, Err(error)),
                InitialImageAbortReceiptReplayV1::FatalIdentityOrReceiptFailure { code }
            );
        }
    }

    fn reset_bootstrap_flags() -> spin::MutexGuard<'static, ()> {
        let guard = lock_spawn_authority_for_tests();
        BOOTSTRAP_DONE.store(false, Ordering::Relaxed);
        BOOTSTRAP_DISPLAY.store(false, Ordering::Relaxed);
        BOOTSTRAP_STORAGE.store(false, Ordering::Relaxed);
        BOOTSTRAP_NETWORK.store(false, Ordering::Relaxed);
        BOOTSTRAP_DIAG.store(false, Ordering::Relaxed);
        guard
    }

    #[test]
    fn generated_bootstrap_targets_follow_split_topology() {
        let names: Vec<&str> = bootstrap_targets()
            .iter()
            .map(|target| target.node)
            .collect();
        assert_eq!(
            names,
            vec![
                ORCH_NODE_STORAGE,
                ORCH_NODE_DISPLAY_CORE,
                ORCH_NODE_DISPLAY_INTERACTIVE,
                ORCH_NODE_WAYLAND_SESSION,
                ORCH_NODE_DIAGNOSTICS,
                ORCH_NODE_NETWORK,
            ]
        );
    }

    #[test]
    fn alias_nodes_do_not_block_later_spawnable_bootstrap_targets() {
        let _guard = reset_bootstrap_flags();
        let targets = vec![
            bootstrap_target_for_node(ORCH_NODE_DISPLAY_INTERACTIVE).unwrap(),
            bootstrap_target_for_node(ORCH_NODE_WAYLAND_SESSION).unwrap(),
            bootstrap_target_for_node(ORCH_NODE_DISPLAY_CORE).unwrap(),
            bootstrap_target_for_node(ORCH_NODE_STORAGE).unwrap(),
        ];
        let mut spawned = Vec::new();

        advance_bootstrap_targets(&targets, |target| {
            spawned.push(target.node);
            true
        });

        assert!(
            spawned.contains(&ORCH_NODE_STORAGE),
            "alias nodes must not block later spawnable storage target"
        );
        assert!(BOOTSTRAP_STORAGE.load(Ordering::Acquire));
    }

    #[test]
    fn alias_only_nodes_do_not_block_bootstrap_done() {
        let _guard = reset_bootstrap_flags();
        let targets = vec![
            bootstrap_target_for_node(ORCH_NODE_DISPLAY_INTERACTIVE).unwrap(),
            bootstrap_target_for_node(ORCH_NODE_WAYLAND_SESSION).unwrap(),
            bootstrap_target_for_node(ORCH_NODE_STORAGE).unwrap(),
        ];

        advance_bootstrap_targets(&targets, |_target| true);

        assert!(bootstrap_target_done(&targets, targets[0]));
        assert!(bootstrap_target_done(&targets, targets[1]));
        assert!(bootstrap_target_done(&targets, targets[2]));
    }

    #[test]
    fn record_spawn_success_authority_updates_service_registry() {
        let _guard = reset_bootstrap_flags();
        let namespace = NamespaceConfig::new(
            NamespaceId::new(11),
            NamespaceId::new(12),
            NamespaceId::new(101),
        );

        record_spawn_success_authority(SpawnFlavor::Storage, 42, namespace)
            .expect("record storage spawn authority");

        let record =
            spawn_authority_service_record(ORCH_NODE_STORAGE).expect("storage authority record");
        assert_eq!(record.pid, Some(42));
        assert_eq!(record.namespace, Some(namespace.into()));
        assert!(matches!(
            record.status,
            crate::ServiceStatus::Spawned | crate::ServiceStatus::Healthy
        ));
    }

    #[test]
    fn record_spawn_success_authority_ignores_user_flavor() {
        let _guard = reset_bootstrap_flags();
        let namespace = NamespaceConfig::new(
            NamespaceId::new(33),
            NamespaceId::new(35),
            NamespaceId::new(34),
        );
        let before =
            spawn_authority_service_record(ORCH_NODE_STORAGE).expect("storage record before");

        record_spawn_success_authority(SpawnFlavor::UserPosix, 77, namespace)
            .expect("user flavor is not authority-tracked");

        let after =
            spawn_authority_service_record(ORCH_NODE_STORAGE).expect("storage record after");
        assert_eq!(after.pid, before.pid);
        assert_eq!(after.namespace, before.namespace);
        assert_eq!(after.status, before.status);
    }

    #[test]
    fn single_core_user_reservation_matches_multi_core_share() {
        let single = reservation_spec_for_flavor(SpawnFlavor::UserPosix, 0x1, true)
            .expect("single-core user reservation");
        let multi = reservation_spec_for_flavor(SpawnFlavor::UserPosix, 0x3, false)
            .expect("multi-core user reservation");

        assert_eq!(single.period_ns, 20_000_000);
        assert_eq!(single.budget_ns, 8_000_000);
        assert_eq!(multi.period_ns, 10_000_000);
        assert_eq!(multi.budget_ns, 4_000_000);
        assert_eq!(single.budget_ns * 10, single.period_ns * 4);
        assert_eq!(multi.budget_ns * 10, multi.period_ns * 4);
        // On one core the share is asked for, not enforced as a ceiling.
        assert_eq!(single.flags, SCHED_RES_FLAG_BEST_EFFORT);
        assert_eq!(multi.flags, 0);
    }

    #[test]
    fn storage_budget_is_larger_only_for_the_cold_image_profile() {
        assert_eq!(storage_multicore_budget_ns(None), 2_000_000);
        assert_eq!(
            storage_multicore_budget_ns(Some("self-host-workspace-mount")),
            2_000_000
        );
        assert_eq!(
            storage_multicore_budget_ns(Some("self-host-image-volume")),
            8_000_000
        );
        let single = reservation_spec_for_flavor(SpawnFlavor::Storage, 1, true).unwrap();
        assert_eq!(
            (single.period_ns, single.budget_ns),
            (20_000_000, 1_000_000)
        );
    }

    #[test]
    fn multi_core_network_reservation_supports_interactive_app_slot_polling() {
        let network = reservation_spec_for_flavor(SpawnFlavor::Network, 0x7, false)
            .expect("multi-core network reservation");

        assert_eq!(network.period_ns, 10_000_000);
        assert_eq!(network.budget_ns, 4_000_000);
        assert_eq!(network.flags, 0);
        assert_eq!(network.budget_ns * 10, network.period_ns * 4);

        let profile = qos_profile_for_flavor(SpawnFlavor::Network, 0x7, false);
        let hint = profile
            .reservation_hint
            .expect("network qos reservation hint");
        assert_eq!(hint.period_ns, network.period_ns);
        assert_eq!(hint.budget_ns, network.budget_ns);
        assert_eq!(hint.flags, network.flags);
    }

    #[test]
    fn multi_core_network_affinity_covers_user_cores_for_socket_handoff() {
        let available = 0xf;
        let network = core_mask_for_flavor(SpawnFlavor::Network, available);
        let user = core_mask_for_flavor(SpawnFlavor::UserPosix, available);

        assert_eq!(network, available);
        assert_eq!(
            network & user,
            user,
            "NetworkOS must be runnable on every user core that can issue socket RPC"
        );
    }
}

fn bootstrap_spawn(
    state: &mut SpawnServerState,
    boot_info_ptr: *const BootInfo,
    kind: SandboxServiceKind,
    label: &'static str,
) -> bool {
    let payload = match build_bootstrap_request(kind, label) {
        Ok(payload) => payload,
        Err(err) => {
            serial_println!(
                "[ORCH][BOOT] build request failed service={} err={:?}",
                label,
                err
            );
            return false;
        }
    };
    let seq = BOOTSTRAP_SEQ.fetch_add(1, Ordering::Relaxed);
    let Some(expected_reserved_pid) =
        reserved_pid_for_flavor(spawn_flavor_for_request(kind, RuntimeId::NATIVE))
    else {
        serial_println!(
            "[ORCH][BOOT] bootstrap target is not reserved service={}",
            label
        );
        return false;
    };
    let admission = match snapshot_bootstrap_initial_image_admission(expected_reserved_pid) {
        Ok(admission) => admission,
        Err(error) => {
            serial_println!(
                "[ORCH][BOOT] bootstrap admission unavailable service={} pid={} err={:?} action=fail_closed role=bootstrap_initial_image_admission acceptance_eligible=0 direct_merge=0 release_proof=0",
                label,
                expected_reserved_pid,
                error
            );
            return false;
        }
    };
    let request =
        ReservedBootstrapSpawnRequest::new(SPAWN_MSG_KIND_REQUEST, 0, seq, 0, &payload, admission);
    let packet = handle_reserved_bootstrap_request_v1(
        request,
        boot_info_ptr,
        &mut state.diag_state,
        state.req_doorbell,
    );
    let resp: SpawnResponseV2 = unsafe { read_unaligned(&packet.payload, 0) };
    if resp.status == SPAWN_RESP_STATUS_OK && resp.pid != 0 {
        serial_println!("[ORCH][BOOT] spawn ok service={} pid={}", label, resp.pid);
        warmup_bootstrap_spawn_target(spawn_flavor_for_request(kind, RuntimeId::NATIVE), resp.pid);
        true
    } else {
        serial_println!(
            "[ORCH][BOOT] spawn failed service={} status={} reason=0x{:x}",
            label,
            resp.status,
            resp.reason
        );
        false
    }
}
