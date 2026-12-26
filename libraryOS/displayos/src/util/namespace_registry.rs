use crate::LibOsFlavor;
use crate::util::sync::Mutex;
use abi::namespace::{NamespaceConfig, NamespaceId};
use core::sync::atomic::{AtomicU32, Ordering};
use heapless::{LinearMap, String as HString, Vec as HVec};
use libos_common::namespace_plan::NamespaceProvisioningPlan;
use libos_common::spawn_policy;

const REGISTRY_CAPACITY: usize = 32;
static NEXT_NAMESPACE_ID: AtomicU32 = AtomicU32::new(1);
pub(crate) const STORAGEOS_RESERVED_PID: u32 = spawn_policy::STORAGEOS_PID;
pub(crate) const NETWORKOS_RESERVED_PID: u32 = spawn_policy::NETWORKOS_PID;
pub(crate) const DIAGNOSTICSOS_RESERVED_PID: u32 = spawn_policy::DIAGNOSTICSOS_PID;
pub(crate) const ORCHESTRATOROS_RESERVED_PID: u32 = spawn_policy::ORCHESTRATOROS_PID;

const COMMON_FS_RULES: &[&str] = &["logs/*", "user/*"];
const POSIX_FS_RULES: &[&str] = &["posix/*"];
const WINDOWS_FS_RULES: &[&str] = &["win/*"];

type FsRuleString = HString<{ NamespaceProvisioningPlan::MAX_FS_PATH_LEN }>;
type FsRuleList = HVec<FsRuleString, { NamespaceProvisioningPlan::MAX_FS_RULES }>;

#[derive(Clone)]
pub struct NamespaceRecord {
    pub pid: u32,
    pub flavor: LibOsFlavor,
    pub fs_ns: NamespaceId,
    pub net_ns: NamespaceId,
    pub pid_ns: NamespaceId,
    pub libos_domain: Option<u16>,
    pub fs_allow_all: bool,
    pub fs_rules: FsRuleList,
}

static REGISTRY: Mutex<LinearMap<u32, NamespaceRecord, REGISTRY_CAPACITY>> =
    Mutex::new(LinearMap::new());

fn is_pinned_flavor(flavor: LibOsFlavor) -> bool {
    matches!(
        flavor,
        LibOsFlavor::Storage
            | LibOsFlavor::Network
            | LibOsFlavor::Diagnostics
            | LibOsFlavor::Orchestrator
    )
}

pub fn register(
    pid: u32,
    cfg: NamespaceConfig,
    plan: &NamespaceProvisioningPlan,
    flavor: LibOsFlavor,
) {
    let record = NamespaceRecord {
        pid,
        flavor,
        fs_ns: normalize_namespace_id(cfg.fs),
        net_ns: normalize_namespace_id(cfg.net),
        pid_ns: normalize_namespace_id(cfg.pid),
        libos_domain: plan.libos_domain(),
        fs_allow_all: plan.fs_allow_all(),
        fs_rules: copy_fs_rules(plan),
    };

    let mut map = REGISTRY.lock();
    if let Some(entry) = map.get_mut(&pid) {
        *entry = record;
        return;
    }
    if map.len() == REGISTRY_CAPACITY {
        let mut victim = None;
        for (key, entry) in map.iter() {
            if !is_pinned_flavor(entry.flavor) {
                victim = Some(*key);
                break;
            }
        }
        if victim.is_none() {
            victim = map.iter().next().map(|(key, _)| *key);
        }
        if let Some(pid) = victim {
            let removed = map.remove(&pid);
            if let Some(removed) = removed {
                crate::serial_println!(
                    "[NS] registry evict pid={} flavor={}",
                    pid,
                    removed.flavor.log_tag()
                );
            }
        }
    }
    let _ = map.insert(pid, record);
}

fn copy_fs_rules(plan: &NamespaceProvisioningPlan) -> FsRuleList {
    let mut rules: FsRuleList = FsRuleList::new();
    if !plan.fs_allow_all() {
        for rule in plan.fs_rules() {
            if rules.is_full() {
                break;
            }
            let mut copy = FsRuleString::new();
            let _ = copy.push_str(rule.as_str());
            let _ = rules.push(copy);
        }
    }
    rules
}

fn normalize_namespace_id(id: NamespaceId) -> NamespaceId {
    if id.raw() == 0 {
        NamespaceId::root()
    } else {
        id
    }
}

pub fn get(pid: u32) -> Option<NamespaceRecord> {
    REGISTRY.lock().get(&pid).cloned()
}

pub fn allocate_new_id() -> u32 {
    NEXT_NAMESPACE_ID.fetch_add(1, Ordering::Relaxed)
}

pub fn snapshot() -> HVec<NamespaceRecord, REGISTRY_CAPACITY> {
    let map = REGISTRY.lock();
    let mut out: HVec<NamespaceRecord, REGISTRY_CAPACITY> = HVec::new();
    for (_, record) in map.iter() {
        if out.is_full() {
            break;
        }
        let _ = out.push(record.clone());
    }
    out
}

pub fn contains_flavor(flavor: LibOsFlavor) -> bool {
    REGISTRY
        .lock()
        .iter()
        .any(|(_, record)| record.flavor == flavor)
}

pub(crate) fn build_plan(flavor: LibOsFlavor) -> NamespaceProvisioningPlan {
    match flavor {
        LibOsFlavor::Posix => scoped_plan(allocate_new_id(), POSIX_FS_RULES),
        LibOsFlavor::Windows => scoped_plan(allocate_new_id(), WINDOWS_FS_RULES),
        LibOsFlavor::Storage => {
            let mut plan = NamespaceProvisioningPlan::root();
            plan.set_namespace_ids(
                NamespaceId::root(),
                NamespaceId::root(),
                NamespaceId::new(STORAGEOS_RESERVED_PID),
            );
            plan
        }
        LibOsFlavor::Network => {
            let mut plan = NamespaceProvisioningPlan::root();
            plan.set_namespace_ids(
                NamespaceId::root(),
                NamespaceId::root(),
                NamespaceId::new(NETWORKOS_RESERVED_PID),
            );
            plan
        }
        LibOsFlavor::Diagnostics => {
            let mut plan = NamespaceProvisioningPlan::root();
            plan.set_namespace_ids(
                NamespaceId::root(),
                NamespaceId::root(),
                NamespaceId::new(DIAGNOSTICSOS_RESERVED_PID),
            );
            plan
        }
        LibOsFlavor::Orchestrator => {
            let mut plan = NamespaceProvisioningPlan::root();
            plan.set_namespace_ids(
                NamespaceId::root(),
                NamespaceId::root(),
                NamespaceId::new(ORCHESTRATOROS_RESERVED_PID),
            );
            plan
        }
    }
}

fn scoped_plan(ns_id: u32, extra_rules: &[&str]) -> NamespaceProvisioningPlan {
    let mut plan = NamespaceProvisioningPlan::with_namespace_ids(
        NamespaceId::new(ns_id),
        NamespaceId::root(),
        NamespaceId::new(ns_id),
    );
    plan.assign_libos_domain(ns_id as u16);
    allow_rules(&mut plan, ns_id, COMMON_FS_RULES);
    allow_rules(&mut plan, ns_id, extra_rules);
    plan
}

fn allow_rules(plan: &mut NamespaceProvisioningPlan, ns_id: u32, rules: &[&str]) {
    for rule in rules {
        if let Err(_err) = plan.allow_fs_path(rule) {
            crate::serial_println!("[NS] allow_fs_path {} failed (ns={:08X})", rule, ns_id);
        }
    }
}
