//! Taking the boot hand-over from the kernel and asking it for the units.
//!
//! OrchestratorOS is the first execution unit. At boot it takes the root
//! capability the kernel issued to it, and from then on it is the only one
//! that can ask the kernel for a unit: for each service of the boot
//! topology, for the launcher, and for each app. The host creates the worker
//! it is asked for and reports whether it started; it chooses neither the
//! order nor the rights.
use abi::capability::CapToken;
use orchestratoros::app_launch::app_launch_grants;
use orchestratoros::boot_handover::{
    BootRecordV1, BootStageV1, BootStepV1, FirstUnitV1, accept_first_unit, every_service_started,
    next_service, restart_order,
};
use orchestratoros::client::ClientNode;
use orchestratoros::{OrchestratorState, OrchestratorSystem};
use std::cell::RefCell;

// The kernel's exports, linked to this module's imports when it is
// instantiated: calls go from one Wasm instance to the other.
#[link(wasm_import_module = "kagiroi_kernel")]
unsafe extern "C" {
    fn first_unit() -> u32;
    fn first_unit_root() -> u64;
    fn handover_take() -> u64;
    fn unit_create(creator: u32, resource: u32, root_rights: u32, mac: u64, rights: u32) -> u32;
    fn domain_grant(pid: u32) -> u64;
    fn units_live() -> u32;
    fn notify_bind(
        creator: u32,
        resource: u32,
        root_rights: u32,
        mac: u64,
        receiver: u32,
        sender: u32,
    ) -> u64;
}

/// The unit may run as an app.
const RUN: u32 = 1;
/// The unit may answer the requests of its service.
const REPLY: u32 = 2;
/// The unit may use the network device.
const NETWORK: u32 = 8;
/// `boot_failed` for the session's first window: no service id is this.
const SESSION_FIRST_WINDOW_FAILED: u32 = 0x100;
const MAX_RECORD_BYTES: usize = 8 * 1024;

struct Boot {
    first: FirstUnitV1,
    record: BootRecordV1,
    /// The service asked for and not answered yet, and its unit.
    asked: Option<(ClientNode, u32)>,
    recovery: Option<Recovery>,
    launcher: u32,
    /// The app spawned last: its unit, its rights and its notification MAC.
    app: Option<(u32, u32, u64)>,
}

pub(super) fn live(pid: u32) -> bool {
    // A retired generation cannot receive a kernel grant, even after slot reuse.
    unsafe { domain_grant(pid) != 0 }
}

fn service_pid(system: &OrchestratorSystem, node: ClientNode) -> Option<u32> {
    system.service_record(node.as_str())?.pid
}

thread_local! {
    static BOOT: RefCell<Option<Boot>> = const { RefCell::new(None) };
    static RECORD: RefCell<[u8; MAX_RECORD_BYTES]> = const { RefCell::new([0; MAX_RECORD_BYTES]) };
}

impl Boot {
    fn create(&self, rights: u32) -> u32 {
        let root = self.first.root;
        unsafe { unit_create(self.first.pid, root.res_id, root.rights, root.mac, rights) }
    }
}

/// Takes the hand-over. Called once, by `boot`, after the topology was
/// accepted; a boot without it does not start.
pub(super) fn take() -> bool {
    let packed = unsafe { first_unit_root() };
    let accepted = accept_first_unit(
        unsafe { first_unit() },
        CapToken {
            res_id: (packed >> 32) as u32,
            rights: packed as u32,
            mac: unsafe { handover_take() },
        },
    );
    let Ok(first) = accepted else {
        return false;
    };
    let mut record = BootRecordV1::new();
    record.push(BootStepV1::Handover {
        first_unit: first.pid,
        root_resource: first.root.res_id,
        root_rights: first.root.rights,
    });
    BOOT.with_borrow_mut(|boot| {
        *boot = Some(Boot {
            first,
            record,
            asked: None,
            recovery: None,
            launcher: 0,
            app: None,
        });
    });
    true
}

pub(super) fn milestone(name: &'static str) {
    BOOT.with_borrow_mut(|boot| {
        if let Some(boot) = boot.as_mut() {
            boot.record.push(BootStepV1::Milestone { name });
        }
    });
}

fn with<T>(f: impl FnOnce(&mut OrchestratorSystem, &mut Boot) -> T) -> Option<T> {
    super::SYSTEM.with_borrow_mut(|system| {
        BOOT.with_borrow_mut(|boot| Some(f(system.as_mut()?, boot.as_mut()?)))
    })
}

/// Asks for the next service: picks it, has the kernel issue its unit, and
/// returns its id. Zero when nothing can start now (the boot is complete,
/// has failed, a request is still unanswered, or the session's first window
/// is not complete yet: what follows the session waits for it).
#[unsafe(no_mangle)]
pub extern "C" fn start_next() -> u32 {
    with(|system, boot| {
        if boot.recovery.is_some()
            || boot.asked.is_some()
            || boot.record.failed_stage().is_some()
            || session_window_outstanding(system, boot)
        {
            return 0;
        }
        let Some(service) = next_service(system) else {
            return 0;
        };
        let unit = boot.create(REPLY);
        if unit == 0 {
            // No unit: the stage fails here, before any worker exists.
            boot.record.push(BootStepV1::Failed { service, unit });
            return 0;
        }
        boot.asked = Some((service, unit));
        boot.record.push(BootStepV1::Requested {
            service,
            unit,
            rights: REPLY,
        });
        super::id(service)
    })
    .unwrap_or(0)
}

/// The unit issued for the outstanding request `id`; zero when `id` is not it.
#[unsafe(no_mangle)]
pub extern "C" fn start_unit(id: u32) -> u32 {
    BOOT.with_borrow(|boot| {
        boot.as_ref()
            .and_then(|boot| boot.asked)
            .filter(|(service, _)| super::id(*service) == id)
            .map_or(0, |(_, unit)| unit)
    })
}

/// Writes the topology name of the outstanding request to the name buffer
/// (`app_name_input`) and returns its length.
#[unsafe(no_mangle)]
pub extern "C" fn start_name() -> usize {
    let Some((service, _)) = BOOT.with_borrow(|boot| boot.as_ref().and_then(|boot| boot.asked))
    else {
        return 0;
    };
    super::apps::write_name(service.as_str())
}

/// The host's answer for the outstanding request `id`: the service started,
/// or it did not. Returns whether the answer was taken. A start that cannot
/// be entered (the planner refuses it) is recorded as a failure.
#[unsafe(no_mangle)]
pub extern "C" fn start_report(id: u32, started: bool) -> bool {
    with(|system, boot| {
        let Some((service, unit)) = boot.asked.filter(|(service, _)| super::id(*service) == id)
        else {
            return false;
        };
        boot.asked = None;
        if started && super::enter_started(system, service, unit) {
            boot.record.push(BootStepV1::Started { service, unit });
            // The session's first client may have ended before this answer.
            boot.record
                .settle_session_window(system.client_is_spawned(ClientNode::WaylandSession));
            true
        } else {
            boot.record.push(BootStepV1::Failed { service, unit });
            !started
        }
    })
    .unwrap_or(false)
}

/// Nonzero when a stage has failed: the id of the service that did not
/// start, or `SESSION_FIRST_WINDOW_FAILED` when the session started and its
/// first window did not complete. Zero when no stage has failed.
#[unsafe(no_mangle)]
pub extern "C" fn boot_failed() -> u32 {
    BOOT.with_borrow(|boot| {
        boot.as_ref()
            .and_then(|boot| boot.record.failed_stage())
            .map_or(0, |stage| match stage {
                BootStageV1::Service(service) => super::id(service),
                BootStageV1::SessionFirstWindow => SESSION_FIRST_WINDOW_FAILED,
            })
    })
}

/// The session has answered its start and its first window is not complete.
fn session_window_outstanding(system: &OrchestratorSystem, boot: &Boot) -> bool {
    system.client_is_spawned(ClientNode::WaylandSession) && !boot.record.session_window_done()
}

fn boot_complete(system: &OrchestratorSystem, boot: &Boot) -> bool {
    boot.recovery.is_none()
        && boot.asked.is_none()
        && boot.record.failed_stage().is_none()
        && every_service_started(system)
        && boot.record.session_window_done()
        && system.state() == OrchestratorState::Runtime
}

fn operable(system: &OrchestratorSystem, boot: &Boot) -> bool {
    boot_complete(system, boot)
        && members(system).is_some_and(|nodes| nodes.iter().all(|&(_, pid)| live(pid)))
}

fn bit(node: ClientNode) -> u32 {
    1 << (super::id(node) - 1)
}

fn members(system: &OrchestratorSystem) -> Option<Vec<(ClientNode, u32)>> {
    let topology = system.topology_clone();
    topology
        .spawn_order()
        .ok()?
        .iter()
        .map(|spec| {
            let n = ClientNode::from_name(&spec.name)?;
            (n.as_str() == spec.name).then_some((n, service_pid(system, n)?))
        })
        .collect()
}

fn plan(nodes: &[(ClientNode, u32)], requested: u32) -> Option<u32> {
    use ClientNode::{DisplayCore as Core, DisplayInteractive as Editor};
    let all = nodes.iter().fold(0, |mask, &(n, _)| mask | bit(n));
    if requested == 0 || requested & !all != 0 {
        return None;
    }
    let startup: Vec<_> = nodes.iter().map(|&(n, _)| n).collect();
    let failed: Vec<_> = nodes
        .iter()
        .filter_map(|&(n, _)| (requested & bit(n) != 0).then_some(n))
        .collect();
    // Both endpoints execute in one DisplayOS worker. Other bindings have
    // a reconnect protocol. See web/dawn-wasm/tests/recovery-proof.smt2.
    let set = restart_order(&startup, &failed, &[(&[Core], Editor), (&[Editor], Core)])?;
    let mask = set.into_iter().fold(0, |mask, n| mask | bit(n));
    (mask & !all == 0).then_some(mask)
}

struct Recovery {
    order: Vec<(ClientNode, u32)>,
    index: usize,
    first: u32,
    pending: Option<(ClientNode, u32)>,
    // Only previously active leases can be recreated.
    leases: Vec<(String, String, String)>,
    probe: Option<(u32, Option<u32>)>,
    failed: bool,
}

impl Recovery {
    fn issue_grants(&mut self, system: &mut OrchestratorSystem) -> bool {
        // As in cold boot, prerequisites are granted before the consumer
        // starts, but only after the provider has a live registration.
        while let Some(i) = self
            .leases
            .iter()
            .position(|(p, _, _)| system.is_spawned(p))
        {
            let (p, c, cap) = self.leases.remove(i);
            if !system
                .service_record(&p)
                .and_then(|s| s.pid)
                .is_some_and(live)
                || system.grant_capability(&p, &c, &cap).is_err()
            {
                self.failed = true;
                return false;
            }
        }
        true
    }
    fn can_probe(&self, name: &str) -> bool {
        !self.failed
            && self.probe.is_none()
            && matches!(self.pending, Some((ClientNode::WaylandSession, _)))
            && name == "wayland_probe_xdg_toplevel"
    }
}

/// Public masks use bit (boot id - 1). Unknown nodes and empty requests
/// are rejected. The host must preflight all adapters before termination.
#[unsafe(no_mangle)]
pub extern "C" fn recovery_plan(requested: u32) -> u32 {
    with(|system, boot| {
        if !operable(system, boot) {
            return 0;
        }
        members(system)
            .and_then(|nodes| plan(&nodes, requested))
            .unwrap_or(0)
    })
    .unwrap_or(0)
}

/// Validate the complete cut before mutating any registry entry. The
/// caller supplies the exact retired generation of the first selected
/// node by boot id. All other identities are checked against the kernel.
#[unsafe(no_mangle)]
pub extern "C" fn recovery_begin(mask: u32, anchor: u32) -> bool {
    with(|system, boot| {
        let Some(nodes) = members(system) else {
            return false;
        };
        // The host has just retired exactly these units, so the original
        // boot is complete but the current registry cannot be operable.
        if !boot_complete(system, boot) || plan(&nodes, mask) != Some(mask) {
            return false;
        }
        let mut order = Vec::new();
        for (n, pid) in nodes {
            if bit(n) & mask == 0 {
                if !live(pid) {
                    return false;
                }
            } else {
                if live(pid) || super::replies::waiting_for(pid) {
                    return false;
                }
                order.push((n, pid));
            }
        }
        if order
            .iter()
            .min_by_key(|&&(n, _)| super::id(n))
            .map(|&(_, pid)| pid)
            != Some(anchor)
        {
            return false;
        }
        let affected = |name: &str| order.iter().any(|(n, _)| n.as_str() == name);
        let leases = system
            .leases()
            .iter()
            .filter(|l| l.active && (affected(&l.provider) || affected(&l.consumer)))
            .map(|l| (l.provider.clone(), l.consumer.clone(), l.cap.clone()))
            .collect();
        let txn = boot.recovery.insert(Recovery {
            order,
            index: 0,
            first: 0,
            pending: None,
            leases,
            probe: None,
            failed: true,
        });
        for (provider, consumer, cap) in &txn.leases {
            if system.revoke_capability(provider, consumer, cap).is_err() {
                return false;
            }
        }
        for &(node, pid) in txn.order.iter().rev() {
            if !system.rollback_spawned_with_pid(node.as_str(), pid) {
                return false;
            }
        }
        txn.failed = false;
        txn.issue_grants(system)
    })
    .unwrap_or(false)
}

/// One outstanding start. Return (boot id << 32) | new pid.
#[unsafe(no_mangle)]
pub extern "C" fn recovery_next() -> u64 {
    with(|system, boot| {
        let Some(txn) = &boot.recovery else {
            return 0;
        };
        if txn.failed || txn.pending.is_some() {
            return 0;
        }
        let Some(&(node, _)) = txn.order.get(txn.index) else {
            return 0;
        };
        let unit = if super::ready(system, node) {
            boot.create(REPLY)
        } else {
            0
        };
        let Some(txn) = &mut boot.recovery else {
            return 0;
        };
        if unit == 0 {
            txn.failed = true;
            return 0;
        }
        if txn.index == 0 {
            txn.first = unit;
        }
        txn.pending = Some((node, unit));
        (u64::from(super::id(node)) << 32) | u64::from(unit)
    })
    .unwrap_or(0)
}

/// The adapter acknowledges a specific unit, never a slot or a name alone.
/// Re-enter the registry without replaying the initial boot milestones.
#[unsafe(no_mangle)]
pub extern "C" fn recovery_accept(id: u32, pid: u32) -> bool {
    with(|system, boot| {
        let Some(txn) = &mut boot.recovery else {
            return false;
        };
        let Some((node, unit)) = txn.pending else {
            return false;
        };
        if txn.failed
            || id != super::id(node)
            || pid != unit
            || !live(pid)
            || (node == ClientNode::WaylandSession && !matches!(txn.probe, Some((_, Some(0)))))
        {
            return false;
        }
        if !super::ready(system, node)
            || system.client_mark_spawned_with_pid(node, pid).is_err()
            || service_pid(system, node) != Some(pid)
            || !txn.issue_grants(system)
        {
            txn.failed = true;
            return false;
        }
        txn.pending = None;
        txn.index += 1;
        true
    })
    .unwrap_or(false)
}

/// Only publish after the host has matched the latest editor snapshot.
/// A delayed commit from any prior transaction must fail.
#[unsafe(no_mangle)]
pub extern "C" fn recovery_commit(first: u32) -> bool {
    with(|system, boot| {
        let Some(txn) = &boot.recovery else {
            return false;
        };
        if first == 0
            || txn.first != first
            || txn.failed
            || !txn.leases.is_empty()
            || txn.pending.is_some()
            || txn.index != txn.order.len()
            || !members(system).is_some_and(|ns| ns.iter().all(|&(_, pid)| live(pid)))
            || !every_service_started(system)
            || system.state() != OrchestratorState::Runtime
        {
            return false;
        }
        boot.recovery = None;
        true
    })
    .unwrap_or(false)
}

/// Whether Dawn may be reported operable: every service of the topology
/// answered its start, none failed, the session's first window was mapped
/// and its client ended cleanly, and the runtime is unlocked.
#[unsafe(no_mangle)]
pub extern "C" fn boot_operable() -> bool {
    with(|system, boot| operable(system, boot)).unwrap_or(false)
}

/// The unit of the launcher that starts apps and receives their
/// notifications. Issued once, after the session it belongs to was asked for.
#[unsafe(no_mangle)]
pub extern "C" fn launcher_unit() -> u32 {
    with(|system, boot| {
        if boot.launcher == 0
            && boot.record.failed_stage().is_none()
            && (system.client_is_spawned(ClientNode::WaylandSession)
                || boot
                    .asked
                    .is_some_and(|(service, _)| service == ClientNode::WaylandSession))
        {
            boot.launcher = boot.create(REPLY);
        }
        boot.launcher
    })
    .unwrap_or(0)
}

/// Spawns the app named in the name buffer: resolves its launch contract,
/// has the kernel issue its unit with the rights the contract grants, and
/// binds its notification of the launcher when the contract grants one.
/// Returns the unit; zero when it is refused.
#[unsafe(no_mangle)]
pub extern "C" fn app_spawn(length: usize) -> u32 {
    let Some(name) = super::apps::read_name(length) else {
        return 0;
    };
    with(|system, boot| {
        if boot.launcher == 0
            || boot
                .recovery
                .as_ref()
                .is_some_and(|txn| !txn.can_probe(&name))
            || boot.record.failed_stage().is_some()
        {
            return 0;
        }
        // An app without a contract here runs and is granted nothing else.
        let grants = app_launch_grants(&name).unwrap_or_default();
        if grants.network && !system.client_is_spawned(ClientNode::Network) {
            return 0;
        }
        let rights = RUN | if grants.network { NETWORK } else { 0 };
        let unit = boot.create(rights);
        if unit == 0 {
            return 0;
        }
        let root = boot.first.root;
        let mac = if grants.notify_parent {
            unsafe {
                notify_bind(
                    boot.first.pid,
                    root.res_id,
                    root.rights,
                    root.mac,
                    boot.launcher,
                    unit,
                )
            }
        } else {
            0
        };
        boot.app = Some((unit, rights, mac));
        if let Some(txn) = &mut boot.recovery {
            txn.probe = Some((unit, None));
            return unit;
        }
        if operable(system, boot) {
            if boot.record.first_app().is_none() {
                boot.record
                    .push(BootStepV1::FirstApp { name, unit, rights });
            }
        } else if boot.record.session_client().is_none() {
            // The first app of a boot still going is the session's first
            // client: the launcher exists only once the session was asked for.
            boot.record
                .push(BootStepV1::SessionClient { name, unit, rights });
        }
        unit
    })
    .unwrap_or(0)
}

/// The rights of the app spawned last, when `unit` is it.
#[unsafe(no_mangle)]
pub extern "C" fn app_rights(unit: u32) -> u32 {
    BOOT.with_borrow(|boot| {
        boot.as_ref()
            .and_then(|boot| boot.app)
            .filter(|app| app.0 == unit)
            .map_or(0, |app| app.1)
    })
}

/// The MAC of the notification capability of the app spawned last, for its
/// start-up information. Given once; zero when the contract granted none.
#[unsafe(no_mangle)]
pub extern "C" fn app_notify_take(unit: u32) -> u64 {
    BOOT.with_borrow_mut(|boot| {
        let Some(app) = boot.as_mut().and_then(|boot| boot.app.as_mut()) else {
            return 0;
        };
        if app.0 != unit {
            return 0;
        }
        core::mem::take(&mut app.2)
    })
}

/// The host saw the app's worker end with `outcome`. When the app is the
/// session's first client, this is where its window is judged: a session
/// that started and whose first window did not complete is the failed stage.
#[unsafe(no_mangle)]
pub extern "C" fn app_ended(unit: u32, outcome: u32) {
    with(|system, boot| {
        if let Some(txn) = &mut boot.recovery {
            if txn.probe == Some((unit, None)) && !live(unit) {
                txn.probe = Some((unit, Some(outcome)));
                return;
            }
        }
        if boot.record.session_client() == Some(unit)
            && boot.record.session_client_outcome().is_none()
        {
            boot.record
                .push(BootStepV1::SessionClientEnded { unit, outcome });
            boot.record
                .settle_session_window(system.client_is_spawned(ClientNode::WaylandSession));
        } else if boot.record.first_app() == Some(unit) && !boot.record.first_app_ended() {
            boot.record
                .push(BootStepV1::FirstAppEnded { unit, outcome });
        }
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn boot_record_input() -> *const u8 {
    RECORD.with_borrow(|bytes| bytes.as_ptr())
}

/// Writes the boot record as JSON to `boot_record_input` and returns its
/// length; zero when there is no boot or it does not fit.
#[unsafe(no_mangle)]
pub extern "C" fn boot_record() -> usize {
    let Some(json) = with(|system, boot| {
        boot.record.to_json(
            operable(system, boot),
            unsafe { units_live() },
            super::replies::pending(),
        )
    }) else {
        return 0;
    };
    RECORD.with_borrow_mut(|bytes| {
        let Some(target) = bytes.get_mut(..json.len()) else {
            return 0;
        };
        target.copy_from_slice(json.as_bytes());
        json.len()
    })
}
