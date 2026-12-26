use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::topology::TopologyError;
use crate::{
    AutoScriptEntry, DependencySpec, GateDropPolicy, GateSpec, HealthSpec, MilestoneState,
    NodeSpec, OrchestratorState, RecoveryPolicy, RecoverySpec, Topology, UnlockSpec,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TopologyLoadError {
    EmptyInput,
    MissingField(&'static str),
    InvalidValue(&'static str),
    InvalidTopology(TopologyError),
    UnknownField(String),
    UnknownSection(String),
}

#[derive(Default, Debug, Clone)]
struct LoaderDefaults {
    input_backlog_limit: Option<u32>,
    autoscript_queue_limit: Option<u32>,
    heartbeat_interval_ms: Option<u64>,
    heartbeat_miss_threshold: Option<u64>,
    recovery_policy: Option<RecoveryPolicy>,
    recovery_backoff_ms: Option<u64>,
    recovery_backoff_scale: Option<u32>,
    recovery_cooldown_ms: Option<u64>,
    recovery_max_retries: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Section {
    None,
    Defaults,
    Node,
    Caps,
    Depends(usize),
    Unlock(usize),
    Health,
    Recovery,
    InputGate,
    AutoGate,
    AutoScript(usize),
}

/// 簡易 TOML パーサ（サンプル topology 専用）。厳密な TOML 互換性は不要なため、
/// 限られた構文だけを扱う。
pub fn topology_from_toml_str(input: &str) -> Result<Topology, TopologyLoadError> {
    topology_from_toml_str_with_mode(input, false)
}

pub fn topology_from_toml_str_strict(input: &str) -> Result<Topology, TopologyLoadError> {
    topology_from_toml_str_with_mode(input, true)
}

fn topology_from_toml_str_with_mode(
    input: &str,
    strict: bool,
) -> Result<Topology, TopologyLoadError> {
    if input.trim().is_empty() {
        return Err(TopologyLoadError::EmptyInput);
    }

    let mut defaults = LoaderDefaults::default();
    let mut nodes: Vec<NodeSpec> = Vec::new();
    let mut current: Option<NodeSpec> = None;
    let mut section = Section::None;
    let mut pending_array: Option<(String, Vec<String>)> = None;
    let mut version: Option<String> = None;

    for raw_line in input.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if let Some((key, items)) = pending_array.as_mut() {
            if line.starts_with(']') {
                assign_pending_array(key.as_str(), core::mem::take(items), &mut current, section)?;
                pending_array = None;
                continue;
            }
            let item = line.trim().trim_end_matches(',').trim();
            if item.is_empty() {
                continue;
            }
            items.push(parse_string(item)?);
            continue;
        }
        match line {
            "[defaults]" => {
                section = Section::Defaults;
                continue;
            }
            "[[nodes]]" => {
                if let Some(mut node) = current.take() {
                    apply_defaults(&mut node, &defaults);
                    nodes.push(node);
                }
                current = Some(NodeSpec::basic("", "", 0));
                section = Section::Node;
                continue;
            }
            "[nodes.caps]" => {
                section = Section::Caps;
                continue;
            }
            "[nodes.health]" => {
                section = Section::Health;
                continue;
            }
            "[nodes.recovery]" => {
                section = Section::Recovery;
                continue;
            }
            "[nodes.input_gate]" => {
                section = Section::InputGate;
                continue;
            }
            "[nodes.autoscript_gate]" => {
                section = Section::AutoGate;
                continue;
            }
            _ => {}
        }
        if line.starts_with("[[nodes.depends_on]]") {
            let node = current
                .as_mut()
                .ok_or(TopologyLoadError::MissingField("nodes"))?;
            node.depends_on.push(DependencySpec {
                node: String::new(),
                state: MilestoneState::ColdBoot,
                timeout_ms: None,
                backoff_ms: None,
            });
            let idx = node.depends_on.len().saturating_sub(1);
            section = Section::Depends(idx);
            continue;
        }
        if line.starts_with("[[nodes.unlocked_by]]") {
            let node = current
                .as_mut()
                .ok_or(TopologyLoadError::MissingField("nodes"))?;
            node.unlocked_by.push(UnlockSpec {
                event: String::new(),
                state: OrchestratorState::ColdBoot,
                require_seq: None,
                allow_status: None,
            });
            let idx = node.unlocked_by.len().saturating_sub(1);
            section = Section::Unlock(idx);
            continue;
        }
        if line.starts_with("[[nodes.autoscript]]") {
            let node = current
                .as_mut()
                .ok_or(TopologyLoadError::MissingField("nodes"))?;
            node.autoscripts.push(AutoScriptEntry {
                name: String::new(),
                when: OrchestratorState::Mount,
                commands: Vec::new(),
                dedup_token: None,
            });
            let idx = node.autoscripts.len().saturating_sub(1);
            section = Section::AutoScript(idx);
            continue;
        }
        if strict && line.starts_with('[') {
            return Err(TopologyLoadError::UnknownSection(line.to_string()));
        }

        let (key_raw, value_raw) = line
            .split_once('=')
            .ok_or(TopologyLoadError::InvalidValue("expected key=value"))?;
        let key = key_raw.trim();
        let value = value_raw.trim();

        if key == "commands" && value.starts_with('[') && !value.contains(']') {
            pending_array = Some((key.to_string(), Vec::new()));
            continue;
        }

        match section {
            Section::Defaults => apply_default_field(&mut defaults, key, value, strict)?,
            Section::Node => {
                let node = current
                    .as_mut()
                    .ok_or(TopologyLoadError::MissingField("nodes"))?;
                match key {
                    "name" => node.name = parse_string(value)?,
                    "kind" => node.kind = parse_string(value)?,
                    "priority" => node.priority = parse_i32(value)?,
                    _ => {
                        if strict {
                            return Err(TopologyLoadError::UnknownField(key.to_string()));
                        }
                    }
                }
            }
            Section::Caps => {
                let node = current
                    .as_mut()
                    .ok_or(TopologyLoadError::MissingField("nodes"))?;
                match key {
                    "require" => node.caps.require = parse_string_array(value)?,
                    "provide" => node.caps.provide = parse_string_array(value)?,
                    _ => {
                        if strict {
                            return Err(TopologyLoadError::UnknownField(key.to_string()));
                        }
                    }
                }
            }
            Section::Depends(idx) => {
                let node = current
                    .as_mut()
                    .ok_or(TopologyLoadError::MissingField("nodes"))?;
                if let Some(dep) = node.depends_on.get_mut(idx) {
                    match key {
                        "node" => dep.node = parse_string(value)?,
                        "state" => dep.state = parse_milestone_state(value)?,
                        "timeout_ms" => dep.timeout_ms = Some(parse_u64(value)?),
                        "backoff_ms" => dep.backoff_ms = Some(parse_u64(value)?),
                        _ => {
                            if strict {
                                return Err(TopologyLoadError::UnknownField(key.to_string()));
                            }
                        }
                    }
                }
            }
            Section::Unlock(idx) => {
                let node = current
                    .as_mut()
                    .ok_or(TopologyLoadError::MissingField("nodes"))?;
                if let Some(unlock) = node.unlocked_by.get_mut(idx) {
                    match key {
                        "event" => unlock.event = parse_string(value)?,
                        "state" => unlock.state = parse_state(value)?,
                        "require_seq" => unlock.require_seq = Some(parse_u64(value)?),
                        "allow_status" => unlock.allow_status = Some(parse_u16_array(value)?),
                        _ => {
                            if strict {
                                return Err(TopologyLoadError::UnknownField(key.to_string()));
                            }
                        }
                    }
                }
            }
            Section::Health => {
                let node = current
                    .as_mut()
                    .ok_or(TopologyLoadError::MissingField("nodes"))?;
                if node.health.is_none() {
                    node.health = Some(HealthSpec {
                        interval_ms: 0,
                        miss_threshold: 0,
                    });
                }
                if let Some(health) = node.health.as_mut() {
                    match key {
                        "interval_ms" => health.interval_ms = parse_u64(value)?,
                        "miss_threshold" => health.miss_threshold = parse_u64(value)?,
                        _ => {
                            if strict {
                                return Err(TopologyLoadError::UnknownField(key.to_string()));
                            }
                        }
                    }
                }
            }
            Section::Recovery => {
                let node = current
                    .as_mut()
                    .ok_or(TopologyLoadError::MissingField("nodes"))?;
                if node.recovery.is_none() {
                    node.recovery = Some(RecoverySpec {
                        policy: RecoveryPolicy::Cold,
                        max_retries: 3,
                        backoff_ms: 2_000,
                        backoff_scale: None,
                        cooldown_ms: None,
                    });
                }
                if let Some(rec) = node.recovery.as_mut() {
                    match key {
                        "policy" => rec.policy = parse_recovery_policy(value)?,
                        "max_retries" => rec.max_retries = parse_u32(value)?,
                        "backoff_ms" => rec.backoff_ms = parse_u64(value)?,
                        "backoff_scale" => rec.backoff_scale = Some(parse_u32(value)?),
                        "cooldown_ms" => rec.cooldown_ms = Some(parse_u64(value)?),
                        _ => {
                            if strict {
                                return Err(TopologyLoadError::UnknownField(key.to_string()));
                            }
                        }
                    }
                }
            }
            Section::InputGate => {
                let node = current
                    .as_mut()
                    .ok_or(TopologyLoadError::MissingField("nodes"))?;
                if node.input_gate.is_none() {
                    node.input_gate = Some(GateSpec {
                        release_on: MilestoneState::Runtime,
                        backlog_limit: None,
                        drop_policy: GateDropPolicy::Defer,
                        dedup_token: None,
                    });
                }
                let gate = node.input_gate.as_mut().unwrap();
                match key {
                    "release_on" => gate.release_on = parse_milestone_state(value)?,
                    "backlog_limit" => gate.backlog_limit = Some(parse_u32(value)?),
                    "drop_policy" => gate.drop_policy = parse_drop_policy(value)?,
                    "dedup_token" => gate.dedup_token = Some(parse_string(value)?),
                    "dedup" => {
                        if parse_bool(value)? && gate.dedup_token.is_none() {
                            gate.dedup_token = Some("shell".to_string());
                        }
                    }
                    _ => {
                        if strict {
                            return Err(TopologyLoadError::UnknownField(key.to_string()));
                        }
                    }
                }
            }
            Section::AutoGate => {
                let node = current
                    .as_mut()
                    .ok_or(TopologyLoadError::MissingField("nodes"))?;
                if node.autoscript_gate.is_none() {
                    node.autoscript_gate = Some(GateSpec {
                        release_on: MilestoneState::Mount,
                        backlog_limit: None,
                        drop_policy: GateDropPolicy::Defer,
                        dedup_token: None,
                    });
                }
                let gate = node.autoscript_gate.as_mut().unwrap();
                match key {
                    "release_on" => gate.release_on = parse_milestone_state(value)?,
                    "backlog_limit" | "queue_limit" => gate.backlog_limit = Some(parse_u32(value)?),
                    "drop_policy" => gate.drop_policy = parse_drop_policy(value)?,
                    "dedup_token" => gate.dedup_token = Some(parse_string(value)?),
                    "dedup" => {
                        if parse_bool(value)? && gate.dedup_token.is_none() {
                            gate.dedup_token = Some("autoscript".to_string());
                        }
                    }
                    _ => {
                        if strict {
                            return Err(TopologyLoadError::UnknownField(key.to_string()));
                        }
                    }
                }
            }
            Section::AutoScript(idx) => {
                let node = current
                    .as_mut()
                    .ok_or(TopologyLoadError::MissingField("nodes"))?;
                if let Some(script) = node.autoscripts.get_mut(idx) {
                    match key {
                        "name" => script.name = parse_string(value)?,
                        "when" => script.when = parse_state(value)?,
                        "commands" => script.commands = parse_string_array(value)?,
                        "dedup_token" => script.dedup_token = Some(parse_string(value)?),
                        "dedup" => {
                            if parse_bool(value)? && script.dedup_token.is_none() {
                                script.dedup_token = Some(script.name.clone());
                            }
                        }
                        _ => {
                            if strict {
                                return Err(TopologyLoadError::UnknownField(key.to_string()));
                            }
                        }
                    }
                }
            }
            Section::None => match key {
                "version" => {
                    let parsed = parse_string(value)?;
                    version = Some(parsed);
                }
                _ => {
                    if strict {
                        return Err(TopologyLoadError::UnknownField(key.to_string()));
                    }
                }
            },
        }
    }

    if let Some(mut node) = current.take() {
        apply_defaults(&mut node, &defaults);
        nodes.push(node);
    }

    if nodes.is_empty() {
        return Err(TopologyLoadError::EmptyInput);
    }
    if let Some(version) = version.as_ref() {
        if version.as_str() != "0.1" {
            return Err(TopologyLoadError::InvalidValue("version"));
        }
    }
    // name / kind 最低限チェック
    if nodes.iter().any(|n| n.name.is_empty() || n.kind.is_empty()) {
        return Err(TopologyLoadError::MissingField("name/kind"));
    }

    Topology::new(nodes).map_err(TopologyLoadError::InvalidTopology)
}

fn apply_defaults(node: &mut NodeSpec, defaults: &LoaderDefaults) {
    if let Some(gate) = node.input_gate.as_mut() {
        if gate.backlog_limit.is_none() {
            gate.backlog_limit = defaults.input_backlog_limit;
        }
    }
    if let Some(gate) = node.autoscript_gate.as_mut() {
        if gate.backlog_limit.is_none() {
            gate.backlog_limit = defaults.autoscript_queue_limit;
        }
    }
    if node.health.is_none() {
        if let (Some(interval), Some(miss)) = (
            defaults.heartbeat_interval_ms,
            defaults.heartbeat_miss_threshold,
        ) {
            node.health = Some(HealthSpec {
                interval_ms: interval,
                miss_threshold: miss,
            });
        }
    }
    if node.recovery.is_none()
        && (defaults.recovery_backoff_ms.is_some()
            || defaults.recovery_backoff_scale.is_some()
            || defaults.recovery_cooldown_ms.is_some()
            || defaults.recovery_max_retries.is_some()
            || defaults.recovery_policy.is_some())
    {
        node.recovery = Some(RecoverySpec {
            policy: defaults.recovery_policy.unwrap_or(RecoveryPolicy::Cold),
            max_retries: defaults.recovery_max_retries.unwrap_or(3),
            backoff_ms: defaults.recovery_backoff_ms.unwrap_or(2_000),
            backoff_scale: defaults.recovery_backoff_scale,
            cooldown_ms: defaults.recovery_cooldown_ms,
        });
    }
}

fn parse_string(input: &str) -> Result<String, TopologyLoadError> {
    let trimmed = input.trim();
    if trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2 {
        return Ok(trimmed[1..trimmed.len() - 1].to_string());
    }
    Err(TopologyLoadError::InvalidValue("string"))
}

fn parse_string_array(input: &str) -> Result<Vec<String>, TopologyLoadError> {
    let inner = input
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim();
    if inner.is_empty() {
        return Ok(Vec::new());
    }
    let mut items = Vec::new();
    for part in inner.split(',') {
        items.push(parse_string(part.trim())?);
    }
    Ok(items)
}

fn parse_u64(input: &str) -> Result<u64, TopologyLoadError> {
    input
        .trim()
        .parse::<u64>()
        .map_err(|_| TopologyLoadError::InvalidValue("u64"))
}

fn parse_u32(input: &str) -> Result<u32, TopologyLoadError> {
    input
        .trim()
        .parse::<u32>()
        .map_err(|_| TopologyLoadError::InvalidValue("u32"))
}

fn parse_i32(input: &str) -> Result<i32, TopologyLoadError> {
    input
        .trim()
        .parse::<i32>()
        .map_err(|_| TopologyLoadError::InvalidValue("i32"))
}

fn parse_u16_array(input: &str) -> Result<Vec<u16>, TopologyLoadError> {
    let inner = input
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim();
    if inner.is_empty() {
        return Ok(Vec::new());
    }
    let mut items = Vec::new();
    for part in inner.split(',') {
        let val = part
            .trim()
            .parse::<u16>()
            .map_err(|_| TopologyLoadError::InvalidValue("u16"))?;
        items.push(val);
    }
    Ok(items)
}

fn parse_state(input: &str) -> Result<OrchestratorState, TopologyLoadError> {
    match input.trim().trim_matches('"').to_ascii_lowercase().as_str() {
        "cold_boot" | "cold" | "coldboot" => Ok(OrchestratorState::ColdBoot),
        "identify" => Ok(OrchestratorState::Identify),
        "mount" => Ok(OrchestratorState::Mount),
        "runtime" => Ok(OrchestratorState::Runtime),
        "degraded" => Ok(OrchestratorState::Degraded),
        "recovery" => Ok(OrchestratorState::Recovery),
        _ => Err(TopologyLoadError::InvalidValue("state")),
    }
}

fn parse_milestone_state(input: &str) -> Result<MilestoneState, TopologyLoadError> {
    match input.trim().trim_matches('"').to_ascii_lowercase().as_str() {
        "cold_boot" | "cold" | "coldboot" => Ok(MilestoneState::ColdBoot),
        "identify" => Ok(MilestoneState::Identify),
        "mount" => Ok(MilestoneState::Mount),
        "display.interactive" | "display_interactive" => Ok(MilestoneState::DisplayInteractive),
        "wayland.control_ready" | "wayland_control_ready" => {
            Ok(MilestoneState::WaylandControlReady)
        }
        "wayland.window_ready" | "wayland_window_ready" => Ok(MilestoneState::WaylandWindowReady),
        "runtime" => Ok(MilestoneState::Runtime),
        _ => Err(TopologyLoadError::InvalidValue("state")),
    }
}

fn parse_recovery_policy(input: &str) -> Result<RecoveryPolicy, TopologyLoadError> {
    match input.trim().trim_matches('"').to_ascii_lowercase().as_str() {
        "cold" => Ok(RecoveryPolicy::Cold),
        "warm" => Ok(RecoveryPolicy::Warm),
        "none" => Ok(RecoveryPolicy::None),
        _ => Err(TopologyLoadError::InvalidValue("recovery_policy")),
    }
}

fn parse_drop_policy(input: &str) -> Result<GateDropPolicy, TopologyLoadError> {
    match input.trim().trim_matches('"').to_ascii_lowercase().as_str() {
        "defer" => Ok(GateDropPolicy::Defer),
        "reject" => Ok(GateDropPolicy::Reject),
        _ => Err(TopologyLoadError::InvalidValue("drop_policy")),
    }
}

fn parse_bool(input: &str) -> Result<bool, TopologyLoadError> {
    match input.trim() {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(TopologyLoadError::InvalidValue("bool")),
    }
}

fn apply_default_field(
    defaults: &mut LoaderDefaults,
    key: &str,
    value: &str,
    strict: bool,
) -> Result<(), TopologyLoadError> {
    match key {
        "input_backlog_limit" => defaults.input_backlog_limit = Some(parse_u32(value)?),
        "autoscript_queue_limit" => defaults.autoscript_queue_limit = Some(parse_u32(value)?),
        "heartbeat_interval_ms" => defaults.heartbeat_interval_ms = Some(parse_u64(value)?),
        "heartbeat_miss_threshold" => defaults.heartbeat_miss_threshold = Some(parse_u64(value)?),
        "recovery_backoff_ms" => defaults.recovery_backoff_ms = Some(parse_u64(value)?),
        "recovery_backoff_scale" => defaults.recovery_backoff_scale = Some(parse_u32(value)?),
        "recovery_cooldown_ms" => defaults.recovery_cooldown_ms = Some(parse_u64(value)?),
        "recovery_max_retries" => defaults.recovery_max_retries = Some(parse_u32(value)?),
        "recovery_policy" => defaults.recovery_policy = Some(parse_recovery_policy(value)?),
        _ => {
            if strict {
                return Err(TopologyLoadError::UnknownField(key.to_string()));
            }
        }
    }
    Ok(())
}

fn assign_pending_array(
    key: &str,
    items: Vec<String>,
    current: &mut Option<NodeSpec>,
    section: Section,
) -> Result<(), TopologyLoadError> {
    if key != "commands" {
        return Err(TopologyLoadError::InvalidValue("pending_array"));
    }
    if let Section::AutoScript(idx) = section {
        let node = current
            .as_mut()
            .ok_or(TopologyLoadError::MissingField("nodes"))?;
        if let Some(script) = node.autoscripts.get_mut(idx) {
            script.commands = items;
        }
        return Ok(());
    }
    Err(TopologyLoadError::InvalidValue("commands_section"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_generated_topology_strict() {
        let text = include_str!("../../../gen/orch_topology.toml");
        let topo = topology_from_toml_str_strict(text).expect("parse ok");
        assert_eq!(topo.nodes().len(), 6);
        assert!(!topo.nodes().iter().any(|node| node.name == "display"));

        let display_core = topo
            .nodes()
            .iter()
            .find(|node| node.name == "display.core")
            .expect("display.core present");
        assert!(display_core.input_gate.is_none());

        let display_interactive = topo
            .nodes()
            .iter()
            .find(|node| node.name == "display.interactive")
            .expect("display.interactive present");
        assert!(
            display_interactive
                .depends_on
                .iter()
                .any(|d| d.node == "display.core" && d.state == MilestoneState::DisplayInteractive)
        );
        assert!(
            display_interactive
                .input_gate
                .as_ref()
                .is_some_and(|g| g.release_on == MilestoneState::DisplayInteractive)
        );

        let wayland = topo
            .nodes()
            .iter()
            .find(|node| node.name == "wayland.session")
            .expect("wayland.session present");
        assert!(
            wayland
                .depends_on
                .iter()
                .any(|d| d.node == "display.interactive"
                    && d.state == MilestoneState::DisplayInteractive)
        );
        assert!(
            wayland
                .depends_on
                .iter()
                .any(|d| d.node == "storage" && d.state == MilestoneState::Mount)
        );

        let network = topo
            .nodes()
            .iter()
            .find(|node| node.name == "network")
            .expect("network present");
        assert!(
            network
                .depends_on
                .iter()
                .any(|d| d.node == "wayland.session"
                    && d.state == MilestoneState::WaylandWindowReady)
        );
    }

    #[test]
    fn parse_wayland_control_ready_milestone_state() {
        let text = r#"
[[nodes]]
name = "consumer"
kind = "network"
priority = 1

[[nodes.depends_on]]
node = "wayland.session"
state = "wayland.control_ready"

[[nodes]]
name = "wayland.session"
kind = "wayland"
priority = 2
"#;
        let topo = topology_from_toml_str(text).expect("parse ok");
        assert_eq!(
            topo.nodes()[0].depends_on[0].state,
            MilestoneState::WaylandControlReady
        );
    }

    #[test]
    fn strict_rejects_unknown_key() {
        let text = r#"
[[nodes]]
name = "storage"
kind = "storage"
priority = 1
unknown_key = "x"
"#;
        let err = topology_from_toml_str_strict(text).unwrap_err();
        assert!(matches!(err, TopologyLoadError::UnknownField(_)));
    }
}
