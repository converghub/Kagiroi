use alloc::string::String;
use alloc::vec::Vec;

use crate::PlannerError;
/// What the launching parent observed of a process IPC launch a client asked
/// for, as it arrives on the client's response lane.
pub use crate::proc_ipc_observation;
pub use crate::topology::{GateDropPolicy, RecoveryPolicy, Topology};
pub use crate::topology_loader::TopologyLoadError;
pub use crate::{
    CapabilityError, FailureStage, OrchestratorEvent, OrchestratorState, OrchestratorSystem,
    StoragePhase,
};

/// Planning, state transitions and redundancy used by DisplayOS. The
/// OrchestratorOS process manager executes recovery plans separately.
pub mod synthesis {
    pub use crate::synthesis::continuity::reachable::Reachable;
    pub use crate::synthesis::continuity::{Conflict, Error};
    pub use crate::synthesis::machine::{Edge, Guarded, Machine};
    pub use crate::synthesis::pipeline::{Pipeline, Problem, Stage};
    pub use crate::synthesis::repair::{Archive, Seal};
    pub use crate::synthesis::{Contract, Protected, Role, propose, verify};
}

pub const ORCH_NODE_STORAGE: &str = "storage";
pub const ORCH_NODE_DISPLAY_CORE: &str = "display.core";
pub const ORCH_NODE_DISPLAY_INTERACTIVE: &str = "display.interactive";
pub const ORCH_NODE_WAYLAND_SESSION: &str = "wayland.session";
pub const ORCH_NODE_DISPLAY: &str = "display";
pub const ORCH_NODE_NETWORK: &str = "network";
pub const ORCH_NODE_DIAGNOSTICS: &str = "diagnostics";

pub const ORCH_CAP_STORAGE_QUEUE: &str = "storage.queue";
pub const ORCH_CAP_STORAGE_NAMESPACE: &str = "storage.namespace";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientNode {
    Storage,
    DisplayCore,
    DisplayInteractive,
    WaylandSession,
    Network,
    Diagnostics,
}

impl ClientNode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Storage => ORCH_NODE_STORAGE,
            Self::DisplayCore => ORCH_NODE_DISPLAY_CORE,
            Self::DisplayInteractive => ORCH_NODE_DISPLAY_INTERACTIVE,
            Self::WaylandSession => ORCH_NODE_WAYLAND_SESSION,
            Self::Network => ORCH_NODE_NETWORK,
            Self::Diagnostics => ORCH_NODE_DIAGNOSTICS,
        }
    }

    const fn legacy_name(self) -> Option<&'static str> {
        match self {
            Self::DisplayCore | Self::DisplayInteractive => Some(ORCH_NODE_DISPLAY),
            _ => None,
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            ORCH_NODE_STORAGE => Some(Self::Storage),
            ORCH_NODE_DISPLAY_CORE => Some(Self::DisplayCore),
            ORCH_NODE_DISPLAY_INTERACTIVE | ORCH_NODE_DISPLAY => Some(Self::DisplayInteractive),
            ORCH_NODE_WAYLAND_SESSION => Some(Self::WaylandSession),
            ORCH_NODE_NETWORK => Some(Self::Network),
            ORCH_NODE_DIAGNOSTICS => Some(Self::Diagnostics),
            _ => None,
        }
    }
}

impl OrchestratorSystem {
    fn client_node_name(&self, node: ClientNode) -> &'static str {
        let canonical = node.as_str();
        if self
            .topology
            .nodes()
            .iter()
            .any(|spec| spec.name == canonical)
        {
            return canonical;
        }
        if let Some(legacy) = node.legacy_name() {
            if self.topology.nodes().iter().any(|spec| spec.name == legacy) {
                return legacy;
            }
        }
        canonical
    }

    pub fn client_ready_to_spawn(&self) -> (Vec<ClientNode>, Vec<String>) {
        let mut ready = Vec::new();
        let mut unknown = Vec::new();
        for node in self.ready_to_spawn() {
            if let Some(node) = ClientNode::from_name(node.name.as_str()) {
                ready.push(node);
            } else {
                unknown.push(node.name.clone());
            }
        }
        (ready, unknown)
    }

    pub fn client_is_spawned(&self, node: ClientNode) -> bool {
        self.is_spawned(self.client_node_name(node))
    }

    pub fn client_mark_spawned(&mut self, node: ClientNode) -> Result<(), PlannerError> {
        self.mark_spawned(self.client_node_name(node))
    }

    pub fn client_mark_spawned_with_pid(
        &mut self,
        node: ClientNode,
        pid: u32,
    ) -> Result<(), PlannerError> {
        self.mark_spawned_with_pid(self.client_node_name(node), pid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use alloc::vec;

    #[test]
    fn client_node_from_name_matches_known_nodes() {
        assert_eq!(
            ClientNode::from_name(ORCH_NODE_STORAGE),
            Some(ClientNode::Storage)
        );
        assert_eq!(
            ClientNode::from_name(ORCH_NODE_DISPLAY_CORE),
            Some(ClientNode::DisplayCore)
        );
        assert_eq!(
            ClientNode::from_name(ORCH_NODE_DISPLAY_INTERACTIVE),
            Some(ClientNode::DisplayInteractive)
        );
        assert_eq!(
            ClientNode::from_name(ORCH_NODE_DISPLAY),
            Some(ClientNode::DisplayInteractive)
        );
        assert_eq!(
            ClientNode::from_name(ORCH_NODE_WAYLAND_SESSION),
            Some(ClientNode::WaylandSession)
        );
        assert_eq!(
            ClientNode::from_name(ORCH_NODE_NETWORK),
            Some(ClientNode::Network)
        );
        assert_eq!(
            ClientNode::from_name(ORCH_NODE_DIAGNOSTICS),
            Some(ClientNode::Diagnostics)
        );
        assert_eq!(ClientNode::from_name("unknown"), None);
    }

    #[test]
    fn client_ready_to_spawn_reports_unknown_nodes() {
        let mut topo = crate::topology::sample_topology();
        let future = crate::NodeSpec::basic("future", "future", 40);
        let mut nodes = topo.nodes().to_vec();
        nodes.push(future);
        topo = crate::Topology::new(nodes).expect("topology with future node");
        let sys = OrchestratorSystem::new(topo).expect("system");

        let (ready, unknown) = sys.client_ready_to_spawn();
        assert!(ready.contains(&ClientNode::Storage));
        assert_eq!(unknown, vec!["future".to_string()]);
    }

    #[test]
    fn display_client_node_falls_back_to_legacy_topology() {
        let mut storage = crate::NodeSpec::basic("storage", "storage", 1);
        storage.unlocked_by.push(crate::UnlockSpec {
            event: "storage_ready".to_string(),
            state: crate::OrchestratorState::Identify,
            require_seq: None,
            allow_status: None,
        });
        let mut display = crate::NodeSpec::basic("display", "display", 2);
        display.depends_on.push(crate::DependencySpec {
            node: "storage".to_string(),
            state: crate::MilestoneState::Mount,
            timeout_ms: None,
            backoff_ms: None,
        });
        let topo = crate::Topology::new(vec![storage, display]).expect("legacy topology");
        let mut sys = OrchestratorSystem::new(topo).expect("system");
        sys.client_mark_spawned(ClientNode::Storage)
            .expect("storage spawned");
        sys.apply_event("storage_ready", crate::OrchestratorEvent::StorageReady);
        sys.apply_event("mount_complete", crate::OrchestratorEvent::MountComplete);
        sys.client_mark_spawned(ClientNode::DisplayCore)
            .expect("legacy display fallback");
        assert!(sys.client_is_spawned(ClientNode::DisplayInteractive));
    }

    #[test]
    fn generated_split_topology_maps_client_nodes_and_legacy_alias() {
        let topo =
            crate::topology_from_toml_str_strict(include_str!("../../../gen/orch_topology.toml"))
                .expect("generated topology");
        let mut sys = OrchestratorSystem::new(topo).expect("system");

        let (ready, unknown) = sys.client_ready_to_spawn();
        assert_eq!(ready, vec![ClientNode::Storage, ClientNode::DisplayCore]);
        assert!(unknown.is_empty());
        assert_eq!(
            ClientNode::from_name(ORCH_NODE_DISPLAY),
            Some(ClientNode::DisplayInteractive)
        );

        sys.client_mark_spawned(ClientNode::Storage)
            .expect("storage spawned");
        sys.client_mark_spawned(ClientNode::DisplayCore)
            .expect("display core spawned");
        assert!(sys.client_is_spawned(ClientNode::DisplayCore));
        assert!(!sys.client_is_spawned(ClientNode::DisplayInteractive));
    }

    // The boot hand-over picks its services from the same generated topology.
    /// Walks the shipped topology as the browser boot does and returns the
    /// order in which the services were asked for.
    fn walk(mut system: OrchestratorSystem) -> Vec<ClientNode> {
        let mut order = Vec::new();
        while let Some(service) = crate::boot_handover::next_service(&system) {
            assert!(!order.contains(&service), "{service:?} asked for twice");
            system
                .client_mark_spawned_with_pid(service, 0x7007)
                .unwrap();
            order.push(service);
            match service {
                ClientNode::Storage => {
                    system.apply_event("storage_ready", crate::OrchestratorEvent::StorageReady);
                }
                ClientNode::DisplayCore => {
                    system
                        .grant_capability("display.core", "display.interactive", "display.frame")
                        .unwrap();
                }
                ClientNode::DisplayInteractive => {
                    system
                        .grant_capability("display.interactive", "wayland.session", "display.shell")
                        .unwrap();
                    system.apply_event(
                        "identify_complete",
                        crate::OrchestratorEvent::IdentifyComplete { seq: 1, status: 0 },
                    );
                    system.apply_event("mount_complete", crate::OrchestratorEvent::MountComplete);
                    system
                        .grant_capability("storage", "wayland.session", "storage.namespace")
                        .unwrap();
                    system
                        .grant_capability("storage", "network", "storage.queue")
                        .unwrap();
                }
                ClientNode::WaylandSession => {
                    system.apply_event("runtime_unlock", crate::OrchestratorEvent::RuntimeUnlocked);
                }
                _ => {}
            }
        }
        assert!(crate::boot_handover::every_service_started(&system));
        order
    }

    #[test]
    fn services_are_asked_for_in_the_topology_start_order_as_they_become_ready() {
        let topology =
            crate::topology_from_toml_str_strict(include_str!("../../../gen/orch_topology.toml"))
                .unwrap();
        let start_order: Vec<_> = topology
            .spawn_order()
            .unwrap()
            .into_iter()
            .filter_map(|node| ClientNode::from_name(node.name.as_str()))
            .collect();
        let system = OrchestratorSystem::new(topology).unwrap();
        // Nothing but storage and the display core can start from a cold boot.
        assert_eq!(
            crate::boot_handover::next_service(&system),
            Some(ClientNode::Storage)
        );
        assert!(!crate::boot_handover::every_service_started(&system));
        let asked = walk(system);
        assert_eq!(asked.len(), 6);
        // Among the services ready at one time the start order decides; a
        // service that is not ready yet is passed over, never started early.
        assert_eq!(&asked[..3], &start_order[..3]);
        let at = |node| asked.iter().position(|asked| *asked == node).unwrap();
        assert!(at(ClientNode::WaylandSession) < at(ClientNode::Network));
        assert!(at(ClientNode::DisplayInteractive) < at(ClientNode::Diagnostics));
    }
}
