//! Browser service endpoints for the native OrchestratorSystem and boot graph.
use orchestratoros::client::ClientNode;
use orchestratoros::{OrchestratorEvent, OrchestratorSystem, topology_from_toml_str_strict};
use std::cell::RefCell;

const STORAGE: u32 = 1;
const DISPLAY: u32 = 2;
const INTERACTIVE: u32 = 3;
const MAX_TOPOLOGY_BYTES: usize = 64 * 1024;
thread_local! {
    static INPUT: RefCell<[u8; MAX_TOPOLOGY_BYTES]> = const { RefCell::new([0; MAX_TOPOLOGY_BYTES]) };
    static SYSTEM: RefCell<Option<OrchestratorSystem>> = const { RefCell::new(None) };
}

/// The id under which a service of the topology is named to the host.
fn id(node: ClientNode) -> u32 {
    match node {
        ClientNode::Storage => STORAGE,
        ClientNode::DisplayCore => DISPLAY,
        ClientNode::DisplayInteractive => INTERACTIVE,
        ClientNode::WaylandSession => 4,
        ClientNode::Diagnostics => 5,
        ClientNode::Network => 6,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn topology_input(length: usize) -> *mut u8 {
    if length == 0 || length > MAX_TOPOLOGY_BYTES || SYSTEM.with_borrow(Option::is_some) {
        return std::ptr::null_mut();
    }
    INPUT.with_borrow_mut(|bytes| bytes.as_mut_ptr())
}

/// Accepts the boot topology and takes the kernel's hand-over. Without both
/// there is no boot: nothing can be asked for.
#[unsafe(no_mangle)]
pub extern "C" fn boot(length: usize) -> bool {
    let accepted = SYSTEM.with_borrow_mut(|slot| {
        if slot.is_some() {
            return false;
        }
        *slot = INPUT.with_borrow(|bytes| {
            let text = std::str::from_utf8(bytes.get(..length)?).ok()?;
            let topology = topology_from_toml_str_strict(text).ok()?;
            OrchestratorSystem::new(topology).ok()
        });
        slot.is_some()
    });
    if accepted && !handover::take() {
        SYSTEM.with_borrow_mut(|slot| *slot = None);
        return false;
    }
    accepted
}

fn ready(sys: &OrchestratorSystem, node: ClientNode) -> bool {
    sys.client_ready_to_spawn().0.contains(&node)
}

/// Enters the start the service answered: it is ready, it is marked spawned
/// with its unit in the service registry, and what its start provides is
/// granted. False when the planner refuses it.
fn enter_started(sys: &mut OrchestratorSystem, n: ClientNode, unit: u32) -> bool {
    if !ready(sys, n) || sys.client_mark_spawned_with_pid(n, unit).is_err() {
        return false;
    }
    match n {
        ClientNode::Storage => {
            sys.apply_event("storage_ready", OrchestratorEvent::StorageReady);
        }
        ClientNode::DisplayCore => {
            if sys
                .grant_capability(
                    n.as_str(),
                    ClientNode::DisplayInteractive.as_str(),
                    "display.frame",
                )
                .is_err()
            {
                return false;
            }
        }
        ClientNode::DisplayInteractive => {
            if sys
                .grant_capability(
                    n.as_str(),
                    ClientNode::WaylandSession.as_str(),
                    "display.shell",
                )
                .is_err()
            {
                return false;
            }
        }
        _ => {}
    }
    true
}

// A browser transaction opened the expected database and read the workspace.
// The native planner consumes the same storage milestones as native boot.
#[unsafe(no_mangle)]
pub extern "C" fn storage_mounted() -> bool {
    SYSTEM.with_borrow_mut(|s| {
        let Some(sys) = s.as_mut() else {
            return false;
        };
        let storage = ClientNode::Storage.as_str();
        if !sys.is_spawned(storage) {
            return false;
        }
        sys.apply_event(
            "identify_complete",
            OrchestratorEvent::IdentifyComplete { seq: 1, status: 0 },
        );
        sys.apply_event("mount_complete", OrchestratorEvent::MountComplete);
        let granted = sys
            .grant_capability(
                storage,
                ClientNode::WaylandSession.as_str(),
                "storage.namespace",
            )
            .is_ok()
            && sys
                .grant_capability(storage, ClientNode::Network.as_str(), "storage.queue")
                .is_ok();
        if granted {
            handover::milestone("storage_mounted");
        }
        granted
    })
}

// The caller has delivered a buffer accepted by DisplaySession to the browser
// display device. This is a local boot dependency, with no release verdict.
#[unsafe(no_mangle)]
pub extern "C" fn wayland_window_mapped() -> bool {
    SYSTEM.with_borrow_mut(|s| {
        let Some(sys) = s.as_mut() else {
            return false;
        };
        if !sys.is_spawned(ClientNode::WaylandSession.as_str()) {
            return false;
        }
        sys.apply_event("runtime_unlock", OrchestratorEvent::RuntimeUnlocked);
        handover::milestone("wayland_window_mapped");
        ready(sys, ClientNode::Network)
    })
}

// Observation only. Reading the boot phase must never advance a milestone.
#[unsafe(no_mangle)]
pub extern "C" fn desktop_phase() -> u32 {
    use orchestratoros::OrchestratorState::*;
    SYSTEM.with_borrow(|slot| {
        slot.as_ref().map_or(0, |sys| match sys.state() {
            ColdBoot => 1,
            Identify => 2,
            Mount => 3,
            Runtime => 4,
            Degraded => 5,
            Recovery => 6,
        })
    })
}

mod apps;
mod handover;
mod replies;
