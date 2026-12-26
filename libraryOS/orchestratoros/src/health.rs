use crate::HealthSpec;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

#[derive(Debug, Clone)]
pub struct HeartbeatState {
    spec: HealthSpec,
    last_ms: Option<u64>,
    missed: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeartbeatStatus {
    Healthy,
    Degraded,
}

impl HeartbeatState {
    pub fn new(spec: HealthSpec) -> Self {
        Self {
            spec,
            last_ms: None,
            missed: 0,
        }
    }

    /// Record a heartbeat arrival at `now_ms`. Resets the missed counter.
    pub fn beat(&mut self, now_ms: u64) -> HeartbeatStatus {
        self.last_ms = Some(now_ms);
        self.missed = 0;
        HeartbeatStatus::Healthy
    }

    /// Advance time to `now_ms` without a heartbeat. Returns current status.
    pub fn elapse(&mut self, now_ms: u64) -> HeartbeatStatus {
        if let Some(last) = self.last_ms {
            let interval = self.spec.interval_ms.max(1);
            if now_ms > last {
                let overdue = (now_ms - last) / interval;
                if overdue > 0 {
                    self.missed = self.missed.saturating_add(overdue);
                    self.last_ms = Some(last + overdue * interval);
                }
            }
        } else {
            // no heartbeat yet: treat as missed once interval passes
            self.last_ms = Some(now_ms);
        }
        if self.missed >= self.spec.miss_threshold {
            HeartbeatStatus::Degraded
        } else {
            HeartbeatStatus::Healthy
        }
    }
}

#[derive(Debug, Clone)]
struct NodeHeartbeat {
    state: HeartbeatState,
    degraded: bool,
    seen: bool,
    ever_seen: bool,
}

#[derive(Debug, Clone)]
pub struct HeartbeatRegistry {
    nodes: BTreeMap<String, NodeHeartbeat>,
}

impl HeartbeatRegistry {
    pub fn new(entries: impl IntoIterator<Item = (String, HealthSpec)>) -> Self {
        let mut nodes = BTreeMap::new();
        for (name, spec) in entries {
            nodes.insert(
                name,
                NodeHeartbeat {
                    state: HeartbeatState::new(spec),
                    degraded: false,
                    seen: false,
                    ever_seen: false,
                },
            );
        }
        Self { nodes }
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn beat(&mut self, node: &str, now_ms: u64) -> HeartbeatStatus {
        if let Some(entry) = self.nodes.get_mut(node) {
            entry.degraded = false;
            entry.seen = true;
            entry.ever_seen = true;
            entry.state.beat(now_ms)
        } else {
            HeartbeatStatus::Healthy
        }
    }

    /// すべてのノードの経過を進め、Degraded へ新規遷移したノード名を返す。
    #[cfg(test)]
    pub fn elapse_all(&mut self, now_ms: u64) -> Vec<String> {
        let mut newly_degraded = Vec::new();
        for (name, entry) in self.nodes.iter_mut() {
            let status = entry.state.elapse(now_ms);
            if matches!(status, HeartbeatStatus::Degraded) && !entry.degraded {
                entry.degraded = true;
                newly_degraded.push(name.clone());
            }
        }
        newly_degraded
    }

    /// Spawn 済みノードのみハートビートを進め、Degraded へ新規遷移したノード名を返す。
    pub fn elapse_spawned(
        &mut self,
        now_ms: u64,
        mut is_spawned: impl FnMut(&str) -> bool,
    ) -> Vec<String> {
        let mut newly_degraded = Vec::new();
        for (name, entry) in self.nodes.iter_mut() {
            if !is_spawned(name.as_str()) {
                entry.degraded = false;
                continue;
            }
            let status = entry.state.elapse(now_ms);
            if matches!(status, HeartbeatStatus::Degraded) && !entry.degraded {
                entry.degraded = true;
                newly_degraded.push(name.clone());
            }
        }
        newly_degraded
    }

    pub fn reset(&mut self) {
        for entry in self.nodes.values_mut() {
            entry.state = HeartbeatState::new(entry.state.spec.clone());
            entry.degraded = false;
            entry.seen = false;
        }
    }

    pub fn all_healthy_seen_if(&self, mut required: impl FnMut(&str) -> bool) -> bool {
        self.nodes
            .iter()
            .filter(|(name, _)| required(name.as_str()))
            .all(|(_, entry)| {
                if entry.ever_seen {
                    entry.seen && !entry.degraded
                } else {
                    !entry.degraded
                }
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use alloc::vec;

    fn spec(interval_ms: u64, miss_threshold: u64) -> HealthSpec {
        HealthSpec {
            interval_ms,
            miss_threshold,
        }
    }

    #[test]
    fn healthy_on_regular_beats() {
        let mut hb = HeartbeatState::new(spec(1000, 3));
        assert_eq!(hb.elapse(0), HeartbeatStatus::Healthy);
        assert_eq!(hb.beat(500), HeartbeatStatus::Healthy);
        assert_eq!(hb.elapse(1000), HeartbeatStatus::Healthy);
        assert_eq!(hb.beat(1500), HeartbeatStatus::Healthy);
    }

    #[test]
    fn degrades_after_threshold_misses() {
        let mut hb = HeartbeatState::new(spec(100, 2));
        hb.beat(0);
        // miss two intervals -> should degrade
        assert_eq!(hb.elapse(250), HeartbeatStatus::Degraded);
    }

    #[test]
    fn beat_resets_missed_counter() {
        let mut hb = HeartbeatState::new(spec(50, 2));
        hb.beat(0);
        assert_eq!(hb.elapse(60), HeartbeatStatus::Healthy); // missed 1
        hb.beat(70);
        assert_eq!(hb.elapse(140), HeartbeatStatus::Healthy); // reset after beat
    }

    #[test]
    fn registry_detects_degraded_once() {
        let mut reg = HeartbeatRegistry::new([("display".to_string(), spec(10, 2))]);
        // first elapse sets baseline but not degraded
        assert!(reg.elapse_all(0).is_empty());
        // miss two intervals -> degraded
        let first = reg.elapse_all(25);
        assert_eq!(first, vec!["display".to_string()]);
        // subsequent elapse without beat does not duplicate entries
        assert!(reg.elapse_all(50).is_empty());
        // beat clears degraded flag
        assert_eq!(reg.beat("display", 60), HeartbeatStatus::Healthy);
        // degrade again after misses
        let second = reg.elapse_all(90);
        assert_eq!(second, vec!["display".to_string()]);
    }

    #[test]
    fn registry_reset_clears_state() {
        let mut reg = HeartbeatRegistry::new([("display".to_string(), spec(5, 1))]);
        reg.elapse_all(10);
        let first = reg.elapse_all(16);
        assert_eq!(first.len(), 1);
        reg.reset();
        // after reset should require misses again
        assert!(reg.elapse_all(12).is_empty());
    }

    #[test]
    fn registry_requires_seen_for_ready() {
        let mut reg = HeartbeatRegistry::new([("display".to_string(), spec(5, 1))]);
        assert!(reg.all_healthy_seen_if(|_| true));
        reg.beat("display", 0);
        assert!(reg.all_healthy_seen_if(|_| true));
        reg.reset();
        assert!(!reg.all_healthy_seen_if(|_| true));
        reg.beat("display", 10);
        assert!(reg.all_healthy_seen_if(|_| true));
    }
}
