use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use abi::namespace::NamespaceConfig;

use crate::{HeartbeatStatus, Topology};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceStatus {
    Planned,
    Spawned,
    Healthy,
    Degraded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NamespaceSnapshot {
    pub fs: u32,
    pub net: u32,
    pub pid: u32,
}

impl From<NamespaceConfig> for NamespaceSnapshot {
    fn from(value: NamespaceConfig) -> Self {
        Self {
            fs: value.fs.raw(),
            net: value.net.raw(),
            pid: value.pid.raw(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceRecord {
    pub name: String,
    pub pid: Option<u32>,
    pub endpoint_cap: Option<u32>,
    pub namespace: Option<NamespaceSnapshot>,
    pub epoch: u64,
    pub trace_epoch: u64,
    pub status: ServiceStatus,
    pub last_heartbeat_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceRegistryError {
    UnknownNode { name: String },
    PidMismatch { expected: u32, actual: Option<u32> },
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ServiceRegistryReconfigureStats {
    pub kept: usize,
    pub added: usize,
    pub dropped: usize,
    pub dropped_nodes: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ServiceRegistry {
    records: BTreeMap<String, ServiceRecord>,
    epoch: u64,
}

impl ServiceRegistry {
    pub fn from_topology(topology: &Topology) -> Self {
        let mut records = BTreeMap::new();
        for node in topology.nodes() {
            records.insert(
                node.name.clone(),
                ServiceRecord {
                    name: node.name.clone(),
                    pid: None,
                    endpoint_cap: None,
                    namespace: None,
                    epoch: 0,
                    trace_epoch: 0,
                    status: ServiceStatus::Planned,
                    last_heartbeat_ms: None,
                },
            );
        }
        Self { records, epoch: 0 }
    }

    pub fn snapshot(&self) -> Vec<ServiceRecord> {
        self.records.values().cloned().collect()
    }

    pub fn get(&self, name: &str) -> Option<&ServiceRecord> {
        self.records.get(name)
    }

    pub fn mark_spawned(
        &mut self,
        name: &str,
        pid: Option<u32>,
        trace_epoch: u64,
    ) -> Result<(), ServiceRegistryError> {
        let epoch = self.bump_epoch();
        let entry = self.record_mut(name)?;
        if let Some(pid) = pid.filter(|pid| *pid != 0) {
            entry.pid = Some(pid);
        }
        entry.status = ServiceStatus::Spawned;
        entry.trace_epoch = trace_epoch;
        entry.epoch = epoch;
        Ok(())
    }

    pub fn rollback_spawned_exact(
        &mut self,
        name: &str,
        pid: u32,
    ) -> Result<(), ServiceRegistryError> {
        let actual = self
            .get(name)
            .ok_or_else(|| ServiceRegistryError::UnknownNode {
                name: name.to_string(),
            })?
            .pid;
        if actual != Some(pid) {
            return Err(ServiceRegistryError::PidMismatch {
                expected: pid,
                actual,
            });
        }
        let epoch = self.bump_epoch();
        let entry = self.record_mut(name)?;
        entry.pid = None;
        entry.namespace = None;
        entry.status = ServiceStatus::Planned;
        entry.epoch = epoch;
        Ok(())
    }

    pub fn record_namespace(
        &mut self,
        name: &str,
        namespace: NamespaceConfig,
        trace_epoch: u64,
    ) -> Result<(), ServiceRegistryError> {
        let epoch = self.bump_epoch();
        let entry = self.record_mut(name)?;
        entry.namespace = Some(namespace.into());
        entry.trace_epoch = trace_epoch;
        entry.epoch = epoch;
        Ok(())
    }

    pub fn record_heartbeat(
        &mut self,
        name: &str,
        now_ms: u64,
        health: HeartbeatStatus,
        trace_epoch: u64,
    ) -> Result<(), ServiceRegistryError> {
        let epoch = self.bump_epoch();
        let entry = self.record_mut(name)?;
        entry.last_heartbeat_ms = Some(now_ms);
        entry.status = match health {
            HeartbeatStatus::Healthy => ServiceStatus::Healthy,
            HeartbeatStatus::Degraded => ServiceStatus::Degraded,
        };
        entry.trace_epoch = trace_epoch;
        entry.epoch = epoch;
        Ok(())
    }

    pub fn mark_degraded_where(
        &mut self,
        trace_epoch: u64,
        mut is_active: impl FnMut(&str) -> bool,
    ) {
        let epoch = self.bump_epoch();
        for entry in self.records.values_mut() {
            if is_active(entry.name.as_str()) {
                entry.status = ServiceStatus::Degraded;
                entry.trace_epoch = trace_epoch;
                entry.epoch = epoch;
            }
        }
    }

    pub fn reset_runtime_state(&mut self, trace_epoch: u64) {
        let epoch = self.bump_epoch();
        for entry in self.records.values_mut() {
            entry.pid = None;
            entry.endpoint_cap = None;
            entry.last_heartbeat_ms = None;
            entry.status = ServiceStatus::Planned;
            entry.trace_epoch = trace_epoch;
            entry.epoch = epoch;
        }
    }

    pub fn reconfigure(&mut self, topology: &Topology) -> ServiceRegistryReconfigureStats {
        let mut next = BTreeMap::new();
        let mut kept = 0usize;
        let mut added = 0usize;
        for node in topology.nodes() {
            if let Some(mut prev) = self.records.remove(node.name.as_str()) {
                prev.name = node.name.clone();
                next.insert(node.name.clone(), prev);
                kept = kept.saturating_add(1);
            } else {
                next.insert(
                    node.name.clone(),
                    ServiceRecord {
                        name: node.name.clone(),
                        pid: None,
                        endpoint_cap: None,
                        namespace: None,
                        epoch: self.epoch,
                        trace_epoch: 0,
                        status: ServiceStatus::Planned,
                        last_heartbeat_ms: None,
                    },
                );
                added = added.saturating_add(1);
            }
        }
        let dropped_nodes: Vec<String> = self.records.keys().cloned().collect();
        let dropped = dropped_nodes.len();
        self.records = next;
        ServiceRegistryReconfigureStats {
            kept,
            added,
            dropped,
            dropped_nodes,
        }
    }

    fn record_mut(&mut self, name: &str) -> Result<&mut ServiceRecord, ServiceRegistryError> {
        self.records
            .get_mut(name)
            .ok_or_else(|| ServiceRegistryError::UnknownNode {
                name: name.to_string(),
            })
    }

    fn bump_epoch(&mut self) -> u64 {
        self.epoch = self.epoch.saturating_add(1);
        self.epoch
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::topology::sample_topology;

    #[test]
    fn registry_tracks_spawn_namespace_and_heartbeat() {
        let topo = sample_topology();
        let mut registry = ServiceRegistry::from_topology(&topo);
        registry
            .mark_spawned("storage", Some(42), 7)
            .expect("spawned");
        registry
            .record_namespace("storage", NamespaceConfig::root(), 7)
            .expect("namespace");
        registry
            .record_heartbeat("storage", 123, HeartbeatStatus::Healthy, 7)
            .expect("heartbeat");
        let record = registry.get("storage").expect("storage record");
        assert_eq!(record.pid, Some(42));
        assert_eq!(
            record.namespace,
            Some(NamespaceSnapshot::from(NamespaceConfig::root()))
        );
        assert_eq!(record.last_heartbeat_ms, Some(123));
        assert_eq!(record.status, ServiceStatus::Healthy);
        assert_eq!(record.trace_epoch, 7);
    }

    #[test]
    fn exact_spawn_rollback_rejects_pid_drift_without_mutation() {
        let topo = sample_topology();
        let mut registry = ServiceRegistry::from_topology(&topo);
        registry
            .mark_spawned("storage", Some(42), 7)
            .expect("spawned");
        assert!(matches!(
            registry.rollback_spawned_exact("storage", 43),
            Err(ServiceRegistryError::PidMismatch {
                expected: 43,
                actual: Some(42)
            })
        ));
        let record = registry.get("storage").expect("storage record");
        assert_eq!(record.pid, Some(42));
        assert_eq!(record.status, ServiceStatus::Spawned);
    }
}
