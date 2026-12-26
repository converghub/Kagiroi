use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::OrchestratorState;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CapabilitySet {
    pub require: Vec<String>,
    pub provide: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateDropPolicy {
    Defer,
    Reject,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MilestoneState {
    ColdBoot,
    Identify,
    Mount,
    DisplayInteractive,
    WaylandControlReady,
    WaylandWindowReady,
    Runtime,
}

impl MilestoneState {
    pub const fn label(self) -> &'static str {
        match self {
            Self::ColdBoot => "cold_boot",
            Self::Identify => "identify",
            Self::Mount => "mount",
            Self::DisplayInteractive => "display.interactive",
            Self::WaylandControlReady => "wayland.control_ready",
            Self::WaylandWindowReady => "wayland.window_ready",
            Self::Runtime => "runtime",
        }
    }

    pub const fn legacy_envelope(self) -> OrchestratorState {
        match self {
            Self::ColdBoot => OrchestratorState::ColdBoot,
            Self::Identify | Self::DisplayInteractive => OrchestratorState::Identify,
            Self::Mount => OrchestratorState::Mount,
            Self::WaylandControlReady | Self::WaylandWindowReady | Self::Runtime => {
                OrchestratorState::Runtime
            }
        }
    }

    pub const fn is_satisfied_by(self, state: OrchestratorState) -> bool {
        match state {
            OrchestratorState::Degraded | OrchestratorState::Recovery => false,
            _ => (state as u8) >= (self.legacy_envelope() as u8),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencySpec {
    pub node: String,
    pub state: MilestoneState,
    pub timeout_ms: Option<u64>,
    pub backoff_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnlockSpec {
    pub event: String,
    pub state: OrchestratorState,
    pub require_seq: Option<u64>,
    pub allow_status: Option<Vec<u16>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthSpec {
    pub interval_ms: u64,
    pub miss_threshold: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryPolicy {
    Cold,
    Warm,
    None,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoverySpec {
    pub policy: RecoveryPolicy,
    pub max_retries: u32,
    pub backoff_ms: u64,
    pub backoff_scale: Option<u32>,
    pub cooldown_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateSpec {
    pub release_on: MilestoneState,
    pub backlog_limit: Option<u32>,
    pub drop_policy: GateDropPolicy,
    pub dedup_token: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoScriptEntry {
    pub name: String,
    pub when: OrchestratorState,
    pub commands: Vec<String>,
    pub dedup_token: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeSpec {
    pub name: String,
    pub kind: String,
    pub priority: i32,
    pub caps: CapabilitySet,
    pub depends_on: Vec<DependencySpec>,
    pub unlocked_by: Vec<UnlockSpec>,
    pub health: Option<HealthSpec>,
    pub recovery: Option<RecoverySpec>,
    pub input_gate: Option<GateSpec>,
    pub autoscript_gate: Option<GateSpec>,
    pub autoscripts: Vec<AutoScriptEntry>,
}

impl NodeSpec {
    pub fn basic(name: impl Into<String>, kind: impl Into<String>, priority: i32) -> Self {
        Self {
            name: name.into(),
            kind: kind.into(),
            priority,
            caps: CapabilitySet::default(),
            depends_on: Vec::new(),
            unlocked_by: Vec::new(),
            health: None,
            recovery: None,
            input_gate: None,
            autoscript_gate: None,
            autoscripts: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Topology {
    nodes: Vec<NodeSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TopologyError {
    DuplicateNode { name: String },
    UnknownDependency { node: String, depends_on: String },
    Cycle { start: String },
    ReservedState { node: String, state: MilestoneState },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Visit {
    New,
    Visiting,
    Done,
}

impl Topology {
    pub fn new(nodes: Vec<NodeSpec>) -> Result<Self, TopologyError> {
        let topo = Self { nodes };
        topo.validate()?;
        Ok(topo)
    }

    pub fn nodes(&self) -> &[NodeSpec] {
        &self.nodes
    }

    pub fn validate(&self) -> Result<(), TopologyError> {
        self.ensure_unique_names()?;
        self.ensure_states_allowed()?;
        self.ensure_dependencies_exist()?;
        self.ensure_acyclic()?;
        Ok(())
    }

    pub fn spawn_order(&self) -> Result<Vec<&NodeSpec>, TopologyError> {
        // reuse validation to ensure DAG
        self.ensure_acyclic()?;
        let len = self.nodes.len();
        let mut indegree = vec![0usize; len];
        let mut graph = vec![Vec::new(); len];
        for (idx, node) in self.nodes.iter().enumerate() {
            for dep in &node.depends_on {
                let dep_idx = self
                    .index_of(&dep.node)
                    .expect("dependency existence is validated earlier");
                indegree[idx] += 1;
                graph[dep_idx].push(idx);
            }
        }
        let mut available: Vec<usize> = indegree
            .iter()
            .enumerate()
            .filter_map(|(idx, &deg)| if deg == 0 { Some(idx) } else { None })
            .collect();
        let mut order: Vec<&NodeSpec> = Vec::with_capacity(len);
        while let Some((pos, &best_idx)) = available
            .iter()
            .enumerate()
            .min_by_key(|&(_, &idx)| self.nodes[idx].priority)
        {
            available.swap_remove(pos);
            order.push(&self.nodes[best_idx]);
            for &next in &graph[best_idx] {
                indegree[next] -= 1;
                if indegree[next] == 0 {
                    available.push(next);
                }
            }
        }
        if order.len() != len {
            return Err(TopologyError::Cycle {
                start: "spawn_order".to_string(),
            });
        }
        Ok(order)
    }

    fn ensure_unique_names(&self) -> Result<(), TopologyError> {
        let mut seen: Vec<&str> = Vec::new();
        for node in &self.nodes {
            if seen.contains(&node.name.as_str()) {
                return Err(TopologyError::DuplicateNode {
                    name: node.name.clone(),
                });
            }
            seen.push(node.name.as_str());
        }
        Ok(())
    }

    fn ensure_states_allowed(&self) -> Result<(), TopologyError> {
        for node in &self.nodes {
            for dep in &node.depends_on {
                Self::reject_reserved_state(&node.name, dep.state)?;
            }
            if let Some(gate) = &node.input_gate {
                Self::reject_reserved_state(&node.name, gate.release_on)?;
            }
            if let Some(gate) = &node.autoscript_gate {
                Self::reject_reserved_state(&node.name, gate.release_on)?;
            }
        }
        Ok(())
    }

    fn reject_reserved_state(_node: &str, _state: MilestoneState) -> Result<(), TopologyError> {
        Ok(())
    }

    fn ensure_dependencies_exist(&self) -> Result<(), TopologyError> {
        for node in &self.nodes {
            for dep in &node.depends_on {
                if !self.nodes.iter().any(|cand| cand.name == dep.node) {
                    return Err(TopologyError::UnknownDependency {
                        node: node.name.clone(),
                        depends_on: dep.node.clone(),
                    });
                }
            }
        }
        Ok(())
    }

    fn ensure_acyclic(&self) -> Result<(), TopologyError> {
        let mut marks = vec![Visit::New; self.nodes.len()];
        for idx in 0..self.nodes.len() {
            if marks[idx] == Visit::New {
                self.dfs(idx, &mut marks)?;
            }
        }
        Ok(())
    }

    fn dfs(&self, idx: usize, marks: &mut [Visit]) -> Result<(), TopologyError> {
        if matches!(marks[idx], Visit::Visiting) {
            return Err(TopologyError::Cycle {
                start: self.nodes[idx].name.clone(),
            });
        }
        if matches!(marks[idx], Visit::Done) {
            return Ok(());
        }
        marks[idx] = Visit::Visiting;
        for dep in &self.nodes[idx].depends_on {
            let dep_idx = self
                .index_of(&dep.node)
                .expect("dependency existence is validated earlier");
            self.dfs(dep_idx, marks)?;
        }
        marks[idx] = Visit::Done;
        Ok(())
    }

    fn index_of(&self, name: &str) -> Option<usize> {
        self.nodes.iter().position(|node| node.name == name)
    }
}

#[cfg(test)]
pub fn sample_topology() -> Topology {
    let mut storage = NodeSpec::basic("storage", "storage", 10);
    storage.unlocked_by.push(UnlockSpec {
        event: "storage_ready".to_string(),
        state: OrchestratorState::Identify,
        require_seq: None,
        allow_status: None,
    });
    storage.caps.provide = vec!["storage.queue".to_string(), "storage.namespace".to_string()];

    let mut display_core = NodeSpec::basic("display.core", "display", 20);
    display_core.caps.provide = vec!["display.frame".to_string()];

    let mut display_interactive = NodeSpec::basic("display.interactive", "display", 21);
    display_interactive.depends_on.push(DependencySpec {
        node: "display.core".to_string(),
        state: MilestoneState::Identify,
        timeout_ms: Some(20_000),
        backoff_ms: None,
    });
    display_interactive.input_gate = Some(GateSpec {
        release_on: MilestoneState::DisplayInteractive,
        backlog_limit: Some(16),
        drop_policy: GateDropPolicy::Defer,
        dedup_token: Some("shell".to_string()),
    });
    display_interactive.autoscript_gate = Some(GateSpec {
        release_on: MilestoneState::Mount,
        backlog_limit: Some(32),
        drop_policy: GateDropPolicy::Defer,
        dedup_token: Some("autoscript".to_string()),
    });
    display_interactive.caps.require = vec!["display.frame".to_string()];
    display_interactive.caps.provide = vec!["display.shell".to_string()];

    let mut wayland = NodeSpec::basic("wayland.session", "wayland", 22);
    wayland.depends_on.push(DependencySpec {
        node: "display.interactive".to_string(),
        state: MilestoneState::DisplayInteractive,
        timeout_ms: Some(20_000),
        backoff_ms: None,
    });
    wayland.depends_on.push(DependencySpec {
        node: "storage".to_string(),
        state: MilestoneState::Mount,
        timeout_ms: Some(45_000),
        backoff_ms: Some(3_000),
    });
    wayland.caps.require = vec!["display.shell".to_string(), "storage.namespace".to_string()];
    wayland.caps.provide = vec!["wayland.control".to_string()];

    let mut diagnostics = NodeSpec::basic("diagnostics", "diagnostics", 25);
    diagnostics.depends_on.push(DependencySpec {
        node: "storage".to_string(),
        state: MilestoneState::Mount,
        timeout_ms: Some(45_000),
        backoff_ms: Some(3_000),
    });

    let mut net = NodeSpec::basic("network", "network", 30);
    net.depends_on.push(DependencySpec {
        node: "storage".to_string(),
        state: MilestoneState::Mount,
        timeout_ms: Some(45_000),
        backoff_ms: None,
    });
    net.depends_on.push(DependencySpec {
        node: "wayland.session".to_string(),
        state: MilestoneState::WaylandWindowReady,
        timeout_ms: Some(20_000),
        backoff_ms: None,
    });
    net.recovery = Some(RecoverySpec {
        policy: RecoveryPolicy::Warm,
        max_retries: 2,
        backoff_ms: 5_000,
        backoff_scale: None,
        cooldown_ms: None,
    });
    net.caps.require = vec!["storage.queue".to_string()];

    Topology::new(vec![
        storage,
        display_core,
        display_interactive,
        wayland,
        diagnostics,
        net,
    ])
    .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_simple_dag() {
        let topo = sample_topology();
        let order = topo.spawn_order().unwrap();
        let names: Vec<&str> = order.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "storage",
                "display.core",
                "display.interactive",
                "wayland.session",
                "diagnostics",
                "network"
            ]
        );
    }

    #[test]
    fn duplicate_nodes_are_rejected() {
        let node_a = NodeSpec::basic("storage", "storage", 10);
        let node_b = NodeSpec::basic("storage", "display", 20);
        let err = Topology::new(vec![node_a, node_b]).unwrap_err();
        assert_eq!(
            err,
            TopologyError::DuplicateNode {
                name: "storage".to_string()
            }
        );
    }

    #[test]
    fn missing_dependency_is_rejected() {
        let mut display = NodeSpec::basic("display", "display", 20);
        display.depends_on.push(DependencySpec {
            node: "storage".to_string(),
            state: MilestoneState::Mount,
            timeout_ms: None,
            backoff_ms: None,
        });
        let err = Topology::new(vec![display]).unwrap_err();
        assert_eq!(
            err,
            TopologyError::UnknownDependency {
                node: "display".to_string(),
                depends_on: "storage".to_string()
            }
        );
    }

    #[test]
    fn cycles_are_detected() {
        let mut storage = NodeSpec::basic("storage", "storage", 10);
        storage.depends_on.push(DependencySpec {
            node: "display".to_string(),
            state: MilestoneState::Mount,
            timeout_ms: None,
            backoff_ms: None,
        });
        let mut display = NodeSpec::basic("display", "display", 20);
        display.depends_on.push(DependencySpec {
            node: "storage".to_string(),
            state: MilestoneState::Mount,
            timeout_ms: None,
            backoff_ms: None,
        });
        let err = Topology::new(vec![storage, display]).unwrap_err();
        match err {
            TopologyError::Cycle { start } => {
                assert!(
                    start == "display" || start == "storage",
                    "unexpected cycle start: {start}"
                );
            }
            other => panic!("expected cycle error, got {other:?}"),
        }
    }

    #[test]
    fn milestone_state_compatibility_mapping_matches_legacy_envelopes() {
        assert_eq!(
            MilestoneState::DisplayInteractive.legacy_envelope(),
            OrchestratorState::Identify
        );
        assert_eq!(
            MilestoneState::WaylandControlReady.legacy_envelope(),
            OrchestratorState::Runtime
        );
        assert_eq!(
            MilestoneState::WaylandWindowReady.legacy_envelope(),
            OrchestratorState::Runtime
        );
    }
}
