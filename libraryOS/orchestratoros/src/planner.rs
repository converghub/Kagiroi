use alloc::collections::BTreeSet;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::{CapabilitySet, DependencySpec, NodeSpec, OrchestratorState, Topology, TopologyError};

#[derive(Debug)]
pub struct SpawnPlanner {
    topo: Topology,
    spawned: BTreeSet<String>,
    blocked_reseed: BTreeSet<String>,
    blocked_spawn: BTreeSet<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlannerReconfigureStats {
    pub kept_spawned: usize,
    pub dropped_spawned: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlannerError {
    UnknownNode { name: String },
}

impl From<TopologyError> for PlannerError {
    fn from(err: TopologyError) -> Self {
        match err {
            TopologyError::DuplicateNode { name } => PlannerError::UnknownNode { name },
            TopologyError::UnknownDependency { node, .. } => {
                PlannerError::UnknownNode { name: node }
            }
            TopologyError::Cycle { start } => PlannerError::UnknownNode { name: start },
            TopologyError::ReservedState { node, .. } => PlannerError::UnknownNode { name: node },
        }
    }
}

impl SpawnPlanner {
    pub fn new(topo: Topology) -> Result<Self, PlannerError> {
        topo.validate().map_err(PlannerError::from)?;
        Ok(Self {
            topo,
            spawned: BTreeSet::new(),
            blocked_reseed: BTreeSet::new(),
            blocked_spawn: BTreeSet::new(),
        })
    }

    pub fn reset(&mut self) {
        self.spawned.clear();
        self.blocked_reseed = self.topo.nodes().iter().map(|n| n.name.clone()).collect();
        self.blocked_spawn.clear();
    }

    pub fn reconfigure(
        &mut self,
        topo: Topology,
        global_state: OrchestratorState,
    ) -> Result<PlannerReconfigureStats, PlannerError> {
        topo.validate().map_err(PlannerError::from)?;
        let mut next_spawned = BTreeSet::new();
        for name in &self.spawned {
            let Some(next_spec) = topo.nodes().iter().find(|n| n.name == *name) else {
                continue;
            };
            let Some(prev_spec) = self.topo.nodes().iter().find(|n| n.name == *name) else {
                continue;
            };
            if spawn_equivalent(prev_spec, next_spec) {
                next_spawned.insert(name.clone());
            }
        }
        let _dropped_for_deps = Self::prune_by_dependencies(&topo, &mut next_spawned, global_state);
        let mut dropped_names = BTreeSet::new();
        for name in &self.spawned {
            if !next_spawned.contains(name) {
                dropped_names.insert(name.clone());
            }
        }
        let kept = next_spawned.len();
        let dropped = self.spawned.len().saturating_sub(kept);
        let mut next_blocked: BTreeSet<String> =
            topo.nodes().iter().map(|n| n.name.clone()).collect();
        next_blocked.retain(|name| self.blocked_reseed.contains(name));
        for name in dropped_names {
            if topo.nodes().iter().any(|n| n.name == name) {
                next_blocked.insert(name);
            }
        }
        self.blocked_reseed = next_blocked;
        self.topo = topo;
        self.blocked_spawn
            .retain(|name| self.topo.nodes().iter().any(|n| n.name == *name));
        self.spawned = next_spawned;
        Ok(PlannerReconfigureStats {
            kept_spawned: kept,
            dropped_spawned: dropped,
        })
    }

    pub fn is_spawned(&self, name: &str) -> bool {
        self.spawned.contains(name)
    }

    pub fn mark_spawned(&mut self, name: &str) -> Result<(), PlannerError> {
        if !self.topo.nodes().iter().any(|n| n.name == name) {
            return Err(PlannerError::UnknownNode {
                name: name.to_string(),
            });
        }
        self.spawned.insert(name.to_string());
        self.blocked_reseed.remove(name);
        self.blocked_spawn.remove(name);
        Ok(())
    }

    pub fn rollback_spawned(&mut self, name: &str) -> bool {
        self.spawned.remove(name)
    }

    pub fn all_spawned(&self) -> bool {
        self.spawned.len() == self.topo.nodes().len()
    }

    pub fn ready(&self, global_state: OrchestratorState) -> Vec<&NodeSpec> {
        self.topo
            .nodes()
            .iter()
            .filter(|node| !self.spawned.contains(&node.name))
            .filter(|node| !self.blocked_spawn.contains(&node.name))
            .filter(|node| self.dependencies_satisfied(node, global_state))
            .collect()
    }

    pub fn dependencies_satisfied_for(&self, name: &str, global_state: OrchestratorState) -> bool {
        let Some(node) = self.topo.nodes().iter().find(|n| n.name == name) else {
            return false;
        };
        Self::dependencies_satisfied_with(node, &self.spawned, global_state)
    }

    fn dependencies_satisfied(&self, node: &NodeSpec, global_state: OrchestratorState) -> bool {
        Self::dependencies_satisfied_with(node, &self.spawned, global_state)
    }

    fn dependencies_satisfied_with(
        node: &NodeSpec,
        spawned: &BTreeSet<String>,
        global_state: OrchestratorState,
    ) -> bool {
        node.depends_on
            .iter()
            .all(|dep| spawned.contains(&dep.node) && dep.state.is_satisfied_by(global_state))
    }

    fn prune_by_dependencies(
        topo: &Topology,
        spawned: &mut BTreeSet<String>,
        global_state: OrchestratorState,
    ) -> usize {
        let mut dropped = 0usize;
        loop {
            let before = spawned.len();
            let snapshot = spawned.clone();
            spawned.retain(|name| {
                topo.nodes()
                    .iter()
                    .find(|n| n.name == *name)
                    .map(|node| Self::dependencies_satisfied_with(node, &snapshot, global_state))
                    .unwrap_or(false)
            });
            let removed = before.saturating_sub(spawned.len());
            dropped = dropped.saturating_add(removed);
            if removed == 0 {
                break;
            }
        }
        dropped
    }
}

fn spawn_equivalent(prev: &NodeSpec, next: &NodeSpec) -> bool {
    if prev.kind != next.kind {
        return false;
    }
    if !same_caps(&prev.caps, &next.caps) {
        return false;
    }
    if !same_deps(&prev.depends_on, &next.depends_on) {
        return false;
    }
    true
}

fn same_caps(lhs: &CapabilitySet, rhs: &CapabilitySet) -> bool {
    let mut lhs_req = lhs.require.clone();
    let mut rhs_req = rhs.require.clone();
    lhs_req.sort();
    rhs_req.sort();
    if lhs_req != rhs_req {
        return false;
    }
    let mut lhs_prov = lhs.provide.clone();
    let mut rhs_prov = rhs.provide.clone();
    lhs_prov.sort();
    rhs_prov.sort();
    lhs_prov == rhs_prov
}

fn same_deps(lhs: &[DependencySpec], rhs: &[DependencySpec]) -> bool {
    if lhs.len() != rhs.len() {
        return false;
    }
    let mut left = deps_signature(lhs);
    let mut right = deps_signature(rhs);
    left.sort();
    right.sort();
    left == right
}

fn deps_signature(deps: &[DependencySpec]) -> Vec<(String, u8, Option<u64>, Option<u64>)> {
    deps.iter()
        .map(|dep| {
            (
                dep.node.clone(),
                dep.state as u8,
                dep.timeout_ms,
                dep.backoff_ms,
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{topology::sample_topology, topology_from_toml_str};
    use alloc::vec;

    #[test]
    fn generated_topology_allows_display_core_before_mount_and_delays_network_until_wayland() {
        let topo = topology_from_toml_str(include_str!("../../../gen/orch_topology.toml"))
            .expect("generated topology parses");
        let mut planner = SpawnPlanner::new(topo).unwrap();
        let cold_ready = planner.ready(OrchestratorState::ColdBoot);
        let cold_names: Vec<&str> = cold_ready.iter().map(|node| node.name.as_str()).collect();
        assert_eq!(cold_names, vec!["storage", "display.core"]);

        planner.mark_spawned("storage").unwrap();
        planner.mark_spawned("display.core").unwrap();
        let identify_ready = planner.ready(OrchestratorState::Identify);
        let identify_names: Vec<&str> = identify_ready
            .iter()
            .map(|node| node.name.as_str())
            .collect();
        assert_eq!(identify_names, vec!["display.interactive"]);

        planner.mark_spawned("display.interactive").unwrap();
        let mount_ready = planner.ready(OrchestratorState::Mount);
        let mount_names: Vec<&str> = mount_ready.iter().map(|node| node.name.as_str()).collect();
        assert_eq!(mount_names, vec!["wayland.session", "diagnostics"]);

        planner.mark_spawned("wayland.session").unwrap();
        planner.mark_spawned("diagnostics").unwrap();
        let runtime_ready = planner.ready(OrchestratorState::Runtime);
        assert_eq!(runtime_ready.len(), 1);
        assert_eq!(runtime_ready[0].name, "network");
    }

    #[test]
    fn unknown_spawn_is_rejected() {
        let topo = sample_topology();
        let mut planner = SpawnPlanner::new(topo).unwrap();
        let err = planner.mark_spawned("unknown").unwrap_err();
        assert!(matches!(err, PlannerError::UnknownNode { .. }));
    }
}
