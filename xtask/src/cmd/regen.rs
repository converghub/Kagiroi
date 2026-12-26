use anyhow::{Context, Result, bail};
use kagiroi_kxps::{KxpsInfluence, KxpsSpec, parse_and_validate as parse_kxps_and_validate};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

const SOLUTION_SCHEMA_V1: u32 = 1;

#[derive(Debug, Clone)]
struct ValidatedKxps {
    spec: KxpsSpec,
}

#[derive(Debug, Clone, Serialize)]
struct KirX {
    principals: Vec<KirXPrincipal>,
    pools: Vec<KirXPool>,
    devices: Vec<KirXDevice>,
    channels: Vec<KirXChannel>,
    influence: Vec<InfluenceEdge>,
}

#[derive(Debug, Clone, Serialize)]
struct KirXPrincipal {
    id: u32,
    name: String,
    pid: u32,
}

#[derive(Debug, Clone, Serialize)]
struct KirXPool {
    id: u32,
    name: String,
    units_total: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
struct KirXDevice {
    id: u32,
    name: String,
    kind: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct KirXChannel {
    id: u32,
    name: String,
    from: u32,
    to: u32,
    shm_pages: u32,
    doorbell_rate: u32,
    doorbell_burst: u32,
    doorbell_governor: KirXDoorbellGovernorConfig,
}

#[derive(Debug, Clone, Copy, Serialize)]
struct KirXDoorbellGovernorConfig {
    min_writes_between_signals: u32,
    max_writes_no_signal: u32,
    signal_threshold_permille: u16,
}

#[derive(Debug, Clone, Serialize)]
struct InfluenceEdge {
    from: u32,
    to: u32,
    kind: String,
}

#[derive(Debug, Clone, Serialize)]
struct SolutionFile {
    schema_version: u32,
    spec_hash_hex: String,
    kirx: KirX,
    solution: Solution,
}

#[derive(Debug, Clone, Serialize)]
struct Solution {
    quotas: Vec<QuotaAssignment>,
    bindings: Vec<DeviceBinding>,
    channels: Vec<ChannelConfig>,
}

#[derive(Debug, Clone, Serialize)]
struct QuotaAssignment {
    principal_id: u32,
    pool_id: u32,
    units: u64,
}

#[derive(Debug, Clone, Serialize)]
struct DeviceBinding {
    principal_id: u32,
    device_id: u32,
    rights: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
struct ChannelConfig {
    channel_id: u32,
    shm_pages: u32,
    doorbell_rate: u32,
    doorbell_burst: u32,
}

#[derive(Debug, Clone, Serialize)]
struct ExplainSnapshot {
    ok: bool,
    invariants: Vec<InvariantResult>,
    counterexamples: Vec<Counterexample>,
    notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
struct InvariantResult {
    name: String,
    ok: bool,
    detail: String,
    source: String,
}

#[derive(Debug, Clone, Serialize)]
struct Counterexample {
    name: String,
    detail: String,
    source: String,
}

pub fn kxps_validate(spec_path: &Path) -> Result<()> {
    let text = fs::read_to_string(spec_path)
        .with_context(|| format!("failed to read spec: {}", spec_path.display()))?;
    let validated = parse_and_validate(&text)?;
    let kirx = normalize_kirx(&validated.spec)?;
    validate_orch_topology_principals(&kirx)?;
    validate_required_xchan_channels(&kirx)?;
    println!(
        "✅ kxps validate ok: version={} principals={} namespace_acl={} pools={} devices={} channels={} influence_edges={}",
        validated.spec.version,
        kirx.principals.len(),
        validated.spec.namespace_acl.len(),
        kirx.pools.len(),
        kirx.devices.len(),
        kirx.channels.len(),
        kirx.influence.len(),
    );
    Ok(())
}

pub fn regen(spec_path: &Path, out_dir: &Path) -> Result<()> {
    let spec_bytes = fs::read(spec_path)
        .with_context(|| format!("failed to read spec: {}", spec_path.display()))?;
    let spec_text = std::str::from_utf8(&spec_bytes).context("kxps.toml must be valid UTF-8")?;
    let validated = parse_and_validate(spec_text)?;
    let kirx = normalize_kirx(&validated.spec)?;
    validate_orch_topology_principals(&kirx)?;
    validate_required_xchan_channels(&kirx)?;

    let spec_hash = Sha256::digest(&spec_bytes);
    let spec_hash_hex = hex_lower(&spec_hash);

    fs::create_dir_all(out_dir)
        .with_context(|| format!("failed to create: {}", out_dir.display()))?;

    // Human-readable hash for tooling/QEMU fw_cfg.
    write_atomic(
        &out_dir.join("spec_hash.hex"),
        format!("{}\n", spec_hash_hex),
    )?;

    // Kernel-facing Rust outputs (minimal stubs for Phase 0.5).
    write_atomic(
        &out_dir.join("kernel_spec_hash.rs"),
        render_kernel_spec_hash_rs(&spec_hash, &spec_hash_hex),
    )?;

    // Solve (CEGIS skeleton) and generate snapshots.
    let (solution, explain, model_smt2) = solve_cegis_skeleton(&kirx)?;

    write_atomic(
        &out_dir.join("kernel_resource_quotas.rs"),
        render_kernel_resource_quotas_rs(&kirx, &solution),
    )?;
    write_atomic(
        &out_dir.join("kernel_bindings.rs"),
        render_kernel_bindings_rs(&kirx, &solution),
    )?;
    write_atomic(
        &out_dir.join("kernel_caps_init.rs"),
        render_kernel_caps_init_rs(&kirx, &solution),
    )?;
    write_atomic(
        &out_dir.join("kernel_namespace_acl.rs"),
        render_kernel_namespace_acl_rs(&validated.spec, &kirx),
    )?;

    // Orchestrator-facing outputs (v0.1): topology definition as an immutable artifact.
    write_atomic(
        &out_dir.join("orch_topology.toml"),
        render_orch_topology_toml(&spec_hash_hex),
    )?;

    // Userland-facing outputs (v0.1): xchan/doorbell governor config per channel.
    write_atomic(
        &out_dir.join("libos_xchan.rs"),
        render_libos_xchan_rs(&kirx, &spec_hash_hex),
    )?;

    let snapshot = SolutionFile {
        schema_version: SOLUTION_SCHEMA_V1,
        spec_hash_hex: spec_hash_hex.clone(),
        kirx: kirx.clone(),
        solution,
    };
    write_atomic(
        &out_dir.join("solution.json"),
        serde_json::to_string_pretty(&snapshot).context("serialize solution.json")? + "\n",
    )?;

    write_atomic(
        &out_dir.join("explain.json"),
        serde_json::to_string_pretty(&explain).context("serialize explain.json")? + "\n",
    )?;

    write_atomic(&out_dir.join("model.smt2"), model_smt2)?;

    println!(
        "✅ regen ok: spec_hash={} out_dir={}",
        spec_hash_hex,
        out_dir.display()
    );
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegenMode {
    CheckOnly,
    RegenIfNeeded,
}

pub fn ensure_codegen(spec_path: &Path, out_dir: &Path, mode: RegenMode) -> Result<()> {
    let spec_bytes = fs::read(spec_path)
        .with_context(|| format!("failed to read spec: {}", spec_path.display()))?;
    let spec_hash = Sha256::digest(&spec_bytes);
    let spec_hash_hex = hex_lower(&spec_hash);

    let mut issues: Vec<String> = Vec::new();

    let spec_hash_path = out_dir.join("spec_hash.hex");
    match read_spec_hash_hex(&spec_hash_path) {
        Some(existing) => {
            if existing != spec_hash_hex {
                issues.push(format!(
                    "spec_hash mismatch expected={} got={}",
                    spec_hash_hex, existing
                ));
            }
        }
        None => {
            issues.push("spec_hash missing or invalid".to_string());
        }
    }

    for name in required_gen_files() {
        let path = out_dir.join(name);
        if !path.exists() {
            issues.push(format!("missing gen/{}", name));
        }
    }

    if issues.is_empty() {
        return Ok(());
    }

    match mode {
        RegenMode::RegenIfNeeded => {
            println!("🔁 spec_codegen: regen required ({})", issues.join(", "));
            regen(spec_path, out_dir)
        }
        RegenMode::CheckOnly => bail!(
            "spec_codegen out of date: {}; run `cargo run --package xtask -- regen`",
            issues.join(", ")
        ),
    }
}

fn required_gen_files() -> [&'static str; 10] {
    [
        "kernel_spec_hash.rs",
        "kernel_resource_quotas.rs",
        "kernel_bindings.rs",
        "kernel_caps_init.rs",
        "kernel_namespace_acl.rs",
        "libos_xchan.rs",
        "orch_topology.toml",
        "solution.json",
        "explain.json",
        "model.smt2",
    ]
}

fn read_spec_hash_hex(path: &Path) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    let line = raw.lines().find(|l| !l.trim().is_empty())?;
    let trimmed = line.trim();
    if trimmed.len() != 64 {
        return None;
    }
    if !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}

fn validate_orch_topology_principals(kirx: &KirX) -> Result<()> {
    // v0.1: DisplayOS/StorageOS は必須。NetworkOS は任意。
    let names: BTreeSet<&str> = kirx.principals.iter().map(|p| p.name.as_str()).collect();
    for required in ["displayos", "storageos"] {
        if !names.contains(required) {
            bail!(
                "kxps is missing a required principal for orchestrator topology: {}",
                required
            );
        }
    }
    Ok(())
}

fn validate_required_xchan_channels(kirx: &KirX) -> Result<()> {
    // v0.1: 現行の Storage IPC は "display_to_storage" を前提とする。
    let names: BTreeSet<&str> = kirx.channels.iter().map(|c| c.name.as_str()).collect();
    for required in ["display_to_storage"] {
        if !names.contains(required) {
            bail!("kxps is missing a required channel for xchan: {}", required);
        }
    }
    Ok(())
}

fn default_doorbell_governor_config() -> KirXDoorbellGovernorConfig {
    // Mirror `DoorbellGovernorConfig::conservative()` but keep xtask independent from userland crates.
    KirXDoorbellGovernorConfig {
        min_writes_between_signals: 8,
        max_writes_no_signal: 64,
        signal_threshold_permille: 200,
    }
}

fn render_orch_topology_toml(spec_hash_hex: &str) -> String {
    let mut out = String::new();
    out.push_str("# @generated by `xtask regen` — DO NOT EDIT\n");
    out.push_str(&format!("# spec_hash={}\n", spec_hash_hex));
    out.push_str("version = \"0.1\"\n\n");

    // storage (StorageOS)
    out.push_str("[[nodes]]\n");
    out.push_str("name = \"storage\"\n");
    out.push_str("kind = \"storage\"\n");
    out.push_str("priority = 10\n\n");
    out.push_str("[nodes.caps]\n");
    out.push_str("provide = [\"storage.queue\", \"storage.namespace\", \"storage.dma\"]\n\n");
    out.push_str("[[nodes.unlocked_by]]\n");
    out.push_str("event = \"storage_ready\"\n");
    out.push_str("state = \"identify\"\n\n");
    out.push_str("[[nodes.unlocked_by]]\n");
    out.push_str("event = \"identify_complete\"\n");
    out.push_str("state = \"mount\"\n");
    out.push_str("require_seq = 1\n");
    out.push_str("allow_status = [0]\n\n");
    out.push_str("[[nodes.unlocked_by]]\n");
    out.push_str("event = \"mount_complete\"\n");
    out.push_str("state = \"mount\"\n\n");
    out.push_str("[[nodes.unlocked_by]]\n");
    out.push_str("event = \"runtime_unlock\"\n");
    out.push_str("state = \"runtime\"\n\n");
    out.push_str("[nodes.health]\n");
    out.push_str("interval_ms = 500\n");
    out.push_str("miss_threshold = 4\n\n");
    out.push_str("[nodes.recovery]\n");
    out.push_str("policy = \"cold\"\n");
    out.push_str("max_retries = 3\n");
    out.push_str("backoff_ms = 4000\n");
    out.push_str("backoff_scale = 2000\n");
    out.push_str("cooldown_ms = 10000\n\n");

    // display.core (DisplayOS first-frame path)
    out.push_str("[[nodes]]\n");
    out.push_str("name = \"display.core\"\n");
    out.push_str("kind = \"display\"\n");
    out.push_str("priority = 20\n\n");
    out.push_str("[nodes.caps]\n");
    out.push_str("provide = [\"display.frame\"]\n\n");

    // display.interactive (first-class interactive shell/input milestone label)
    out.push_str("[[nodes]]\n");
    out.push_str("name = \"display.interactive\"\n");
    out.push_str("kind = \"display\"\n");
    out.push_str("priority = 21\n\n");
    out.push_str("[nodes.caps]\n");
    out.push_str("require = [\"display.frame\"]\n");
    out.push_str("provide = [\"display.shell\"]\n\n");
    out.push_str("[[nodes.depends_on]]\n");
    out.push_str("node = \"display.core\"\n");
    out.push_str("state = \"display.interactive\"\n");
    out.push_str("timeout_ms = 20000\n\n");
    out.push_str("[nodes.input_gate]\n");
    out.push_str("release_on = \"display.interactive\"\n");
    out.push_str("backlog_limit = 16\n");
    out.push_str("drop_policy = \"defer\"\n");
    out.push_str("dedup_token = \"shell\"\n\n");
    out.push_str("[nodes.autoscript_gate]\n");
    out.push_str("release_on = \"mount\"\n");
    out.push_str("queue_limit = 32\n");
    out.push_str("dedup = true\n\n");

    // wayland.session (first-class control/window-ready milestone labels)
    out.push_str("[[nodes]]\n");
    out.push_str("name = \"wayland.session\"\n");
    out.push_str("kind = \"wayland\"\n");
    out.push_str("priority = 22\n\n");
    out.push_str("[nodes.caps]\n");
    out.push_str("require = [\"display.shell\", \"storage.namespace\"]\n");
    out.push_str("provide = [\"wayland.control\"]\n\n");
    out.push_str("[[nodes.depends_on]]\n");
    out.push_str("node = \"display.interactive\"\n");
    out.push_str("state = \"display.interactive\"\n");
    out.push_str("timeout_ms = 20000\n\n");
    out.push_str("[[nodes.depends_on]]\n");
    out.push_str("node = \"storage\"\n");
    out.push_str("state = \"mount\"\n");
    out.push_str("timeout_ms = 45000\n");
    out.push_str("backoff_ms = 3000\n\n");

    // network (NetworkOS)
    out.push_str("[[nodes]]\n");
    out.push_str("name = \"network\"\n");
    out.push_str("kind = \"network\"\n");
    out.push_str("priority = 30\n\n");
    out.push_str("[nodes.caps]\n");
    out.push_str("require = [\"storage.queue\"]\n");
    out.push_str("provide = [\"net.stack\"]\n\n");
    out.push_str("[[nodes.depends_on]]\n");
    out.push_str("node = \"storage\"\n");
    out.push_str("state = \"mount\"\n");
    out.push_str("timeout_ms = 45000\n");
    out.push_str("[[nodes.depends_on]]\n");
    out.push_str("node = \"wayland.session\"\n");
    out.push_str("state = \"wayland.window_ready\"\n");
    out.push_str("timeout_ms = 20000\n\n");
    out.push_str("[nodes.health]\n");
    out.push_str("interval_ms = 1000\n");
    out.push_str("miss_threshold = 3\n\n");
    out.push_str("[nodes.recovery]\n");
    out.push_str("policy = \"warm\"\n");
    out.push_str("max_retries = 2\n");
    out.push_str("backoff_ms = 5000\n\n");

    // diagnostics (DiagnosticsOS)
    out.push_str("[[nodes]]\n");
    out.push_str("name = \"diagnostics\"\n");
    out.push_str("kind = \"diagnostics\"\n");
    out.push_str("priority = 25\n\n");
    out.push_str("[[nodes.depends_on]]\n");
    out.push_str("node = \"storage\"\n");
    out.push_str("state = \"mount\"\n");
    out.push_str("timeout_ms = 45000\n");
    out.push_str("backoff_ms = 3000\n\n");
    out.push_str("[nodes.health]\n");
    out.push_str("interval_ms = 1000\n");
    out.push_str("miss_threshold = 3\n\n");
    out.push_str("[nodes.recovery]\n");
    out.push_str("policy = \"warm\"\n");
    out.push_str("max_retries = 2\n");
    out.push_str("backoff_ms = 5000\n");

    out
}

fn render_libos_xchan_rs(kirx: &KirX, spec_hash_hex: &str) -> String {
    let mut out = String::new();
    out.push_str("// @generated by `xtask regen` — DO NOT EDIT\n");
    out.push_str("// Userland xchan (shared-mem + doorbell) configuration snapshot.\n");
    out.push_str(&format!("// spec_hash={}\n\n", spec_hash_hex));

    out.push_str("use crate::xchan::DoorbellGovernorConfig;\n\n");
    out.push_str("pub const HAS_GENERATED: bool = true;\n");
    out.push_str(&format!(
        "pub const SPEC_HASH_HEX: &str = \"{}\";\n\n",
        spec_hash_hex
    ));

    out.push_str("#[derive(Clone, Copy, Debug, PartialEq, Eq)]\n");
    out.push_str("pub struct KxpsChannelXchanConfigV1 {\n");
    out.push_str("    pub name: &'static str,\n");
    out.push_str("    pub from_pid: u32,\n");
    out.push_str("    pub to_pid: u32,\n");
    out.push_str("    pub shm_pages: u32,\n");
    out.push_str("    pub doorbell_rate: u32,\n");
    out.push_str("    pub doorbell_burst: u32,\n");
    out.push_str("    pub doorbell_governor: DoorbellGovernorConfig,\n");
    out.push_str("}\n\n");

    let mut pid_by_id = BTreeMap::<u32, u32>::new();
    for p in &kirx.principals {
        pid_by_id.insert(p.id, p.pid);
    }

    for ch in &kirx.channels {
        let const_name = channel_const_name(&ch.name);
        let from_pid = pid_by_id.get(&ch.from).copied().unwrap_or(0);
        let to_pid = pid_by_id.get(&ch.to).copied().unwrap_or(0);
        let governor = ch.doorbell_governor;

        out.push_str(&format!(
            "pub const CH_{}: KxpsChannelXchanConfigV1 = KxpsChannelXchanConfigV1 {{\n",
            const_name
        ));
        out.push_str(&format!("    name: \"{}\",\n", ch.name));
        out.push_str(&format!("    from_pid: {},\n", from_pid));
        out.push_str(&format!("    to_pid: {},\n", to_pid));
        out.push_str(&format!("    shm_pages: {},\n", ch.shm_pages));
        out.push_str(&format!("    doorbell_rate: {},\n", ch.doorbell_rate));
        out.push_str(&format!("    doorbell_burst: {},\n", ch.doorbell_burst));
        out.push_str(&format!(
            "    doorbell_governor: DoorbellGovernorConfig {{ min_writes_between_signals: {}, max_writes_no_signal: {}, signal_threshold_permille: {} }},\n",
            governor.min_writes_between_signals,
            governor.max_writes_no_signal,
            governor.signal_threshold_permille
        ));
        out.push_str("};\n\n");
    }

    out.push_str("pub const CHANNELS: &[KxpsChannelXchanConfigV1] = &[\n");
    for ch in &kirx.channels {
        out.push_str(&format!("    CH_{},\n", channel_const_name(&ch.name)));
    }
    out.push_str("];\n\n");

    out.push_str(
        "pub fn channel_by_name(name: &str) -> Option<&'static KxpsChannelXchanConfigV1> {\n",
    );
    out.push_str("    CHANNELS.iter().find(|ch| ch.name == name)\n");
    out.push_str("}\n");

    out
}

fn parse_and_validate(text: &str) -> Result<ValidatedKxps> {
    let spec = parse_kxps_and_validate(text)?;
    Ok(ValidatedKxps { spec })
}

fn channel_const_name(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'a'..=b'z' => out.push((b - 32) as char),
            b'0'..=b'9' => out.push(b as char),
            b'_' | b'-' => out.push('_'),
            _ => out.push('_'),
        }
    }
    out
}

fn hex_lower(bytes: &[u8]) -> String {
    const LUT: &[u8; 16] = b"0123456789abcdef";
    let mut out = Vec::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(LUT[(b >> 4) as usize]);
        out.push(LUT[(b & 0x0f) as usize]);
    }
    // SAFETY: LUT is ASCII.
    unsafe { String::from_utf8_unchecked(out) }
}

fn render_kernel_spec_hash_rs(hash: &[u8], hex: &str) -> String {
    let mut body = String::new();
    body.push_str("// @generated by `xtask regen` — DO NOT EDIT\n");
    body.push_str(
        "// Phase 0.5 output: SPEC_HASH and minimal codegen stubs for quotas/bindings/caps_init.\n\n",
    );
    body.push_str("pub const HAS_GENERATED: bool = true;\n");
    body.push_str(&format!("pub const SPEC_HASH_HEX: &str = \"{}\";\n", hex));
    body.push_str("pub const SPEC_HASH: [u8; 32] = [");
    for (i, b) in hash.iter().enumerate() {
        if i != 0 {
            body.push_str(", ");
        }
        body.push_str(&format!("0x{:02x}", b));
    }
    body.push_str("];\n");
    body
}

fn normalize_kirx(spec: &KxpsSpec) -> Result<KirX> {
    // Principals: stable order by name.
    let mut principals_sorted = spec.principal.clone();
    principals_sorted.sort_by(|a, b| a.name.cmp(&b.name));
    let mut principal_id_by_name = BTreeMap::<String, u32>::new();
    let mut principals: Vec<KirXPrincipal> = Vec::with_capacity(principals_sorted.len());
    for (i, p) in principals_sorted.iter().enumerate() {
        let id = u32::try_from(i).unwrap_or(u32::MAX);
        principal_id_by_name.insert(p.name.clone(), id);
        principals.push(KirXPrincipal {
            id,
            name: p.name.clone(),
            pid: p.pid,
        });
    }

    let mut pools_sorted = spec.pool.clone();
    pools_sorted.sort_by(|a, b| a.name.cmp(&b.name));
    let mut pools: Vec<KirXPool> = Vec::with_capacity(pools_sorted.len());
    for (i, pool) in pools_sorted.iter().enumerate() {
        let id = u32::try_from(i).unwrap_or(u32::MAX);
        pools.push(KirXPool {
            id,
            name: pool.name.clone(),
            units_total: pool.units_total,
        });
    }

    let mut devices_sorted = spec.device.clone();
    devices_sorted.sort_by(|a, b| a.name.cmp(&b.name));
    let mut devices: Vec<KirXDevice> = Vec::with_capacity(devices_sorted.len());
    for (i, dev) in devices_sorted.iter().enumerate() {
        let id = u32::try_from(i).unwrap_or(u32::MAX);
        devices.push(KirXDevice {
            id,
            name: dev.name.clone(),
            kind: dev.kind.clone(),
        });
    }

    let mut channels_sorted = spec.channel.clone();
    channels_sorted.sort_by(|a, b| a.name.cmp(&b.name));
    let mut channels: Vec<KirXChannel> = Vec::with_capacity(channels_sorted.len());
    for (i, ch) in channels_sorted.iter().enumerate() {
        let id = u32::try_from(i).unwrap_or(u32::MAX);
        let from = *principal_id_by_name
            .get(&ch.from)
            .ok_or_else(|| anyhow::anyhow!("channel.from not found (validated): {}", ch.from))?;
        let to = *principal_id_by_name
            .get(&ch.to)
            .ok_or_else(|| anyhow::anyhow!("channel.to not found (validated): {}", ch.to))?;
        let default_governor = default_doorbell_governor_config();
        let governor = match &ch.flow_control {
            Some(flow) => KirXDoorbellGovernorConfig {
                min_writes_between_signals: flow
                    .min_writes_between_signals
                    .unwrap_or(default_governor.min_writes_between_signals),
                max_writes_no_signal: flow
                    .max_writes_no_signal
                    .unwrap_or(default_governor.max_writes_no_signal),
                signal_threshold_permille: flow
                    .signal_threshold_permille
                    .unwrap_or(default_governor.signal_threshold_permille),
            },
            None => default_governor,
        };
        channels.push(KirXChannel {
            id,
            name: ch.name.clone(),
            from,
            to,
            shm_pages: ch.shm_pages.unwrap_or(2),
            doorbell_rate: ch.doorbell_rate.unwrap_or(1),
            doorbell_burst: ch.doorbell_burst.unwrap_or(8),
            doorbell_governor: governor,
        });
    }

    // Influence closure (Phase 0.5): union(channel-derived signal edges, explicit edges) and
    // compute transitive closure per kind.
    let influence = compute_influence(
        &principals,
        &channels,
        &spec.influence,
        &principal_id_by_name,
    );

    Ok(KirX {
        principals,
        pools,
        devices,
        channels,
        influence,
    })
}

fn compute_influence(
    principals: &[KirXPrincipal],
    channels: &[KirXChannel],
    explicit: &[KxpsInfluence],
    principal_id_by_name: &BTreeMap<String, u32>,
) -> Vec<InfluenceEdge> {
    let n = principals.len();
    if n == 0 {
        return Vec::new();
    }

    let mut signal_edges: BTreeSet<(u32, u32)> = BTreeSet::new();
    for ch in channels {
        signal_edges.insert((ch.from, ch.to));
    }

    let mut dma_edges: BTreeSet<(u32, u32)> = BTreeSet::new();
    for inf in explicit {
        let from = *principal_id_by_name
            .get(&inf.from)
            .expect("validated influence.from not found");
        let to = *principal_id_by_name
            .get(&inf.to)
            .expect("validated influence.to not found");
        match inf.kind.as_str() {
            "signal" => {
                signal_edges.insert((from, to));
            }
            "dma" => {
                dma_edges.insert((from, to));
            }
            _ => unreachable!("validate_spec rejects unknown influence kinds"),
        }
    }

    let signal_closure = transitive_closure(n, &signal_edges);
    let dma_closure = transitive_closure(n, &dma_edges);

    let mut out: Vec<InfluenceEdge> = Vec::new();
    for (from, to) in signal_closure {
        out.push(InfluenceEdge {
            from,
            to,
            kind: "signal".to_string(),
        });
    }
    for (from, to) in dma_closure {
        out.push(InfluenceEdge {
            from,
            to,
            kind: "dma".to_string(),
        });
    }
    out.sort_by(|a, b| (a.kind.as_str(), a.from, a.to).cmp(&(b.kind.as_str(), b.from, b.to)));
    out
}

fn transitive_closure(n: usize, base: &BTreeSet<(u32, u32)>) -> BTreeSet<(u32, u32)> {
    if n == 0 || base.is_empty() {
        return base.clone();
    }

    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    for &(from, to) in base {
        let from = from as usize;
        let to = to as usize;
        if from < n && to < n {
            adj[from].push(to);
        }
    }

    let mut edges = base.clone();
    for src in 0..n {
        let mut stack = vec![src];
        let mut seen = vec![false; n];
        seen[src] = true;
        while let Some(cur) = stack.pop() {
            for &nx in &adj[cur] {
                if !seen[nx] {
                    seen[nx] = true;
                    stack.push(nx);
                }
                if src != nx {
                    edges.insert((src as u32, nx as u32));
                }
            }
        }
    }
    edges
}

#[derive(Debug, Clone)]
struct CounterexampleInternal {
    name: String,
    detail: String,
    source: String,
}

fn solve_cegis_skeleton(kirx: &KirX) -> Result<(Solution, ExplainSnapshot, String)> {
    const MAX_ITERS: usize = 8;
    let mut counterexamples: Vec<CounterexampleInternal> = Vec::new();

    for iter in 0..MAX_ITERS {
        let candidate = propose_candidate_solution(kirx);
        match check_candidate_solution(kirx, &candidate) {
            Ok(()) => {
                let explain = build_explain(kirx, &candidate, &counterexamples, iter);
                let model = render_model_smt2(kirx, &candidate, &counterexamples);
                return Ok((candidate, explain, model));
            }
            Err(cex) => {
                counterexamples.push(cex);
            }
        }
    }

    bail!("solver iteration limit reached (iters={})", MAX_ITERS);
}

fn propose_candidate_solution(kirx: &KirX) -> Solution {
    // v0: “spec-respecting” defaults. This becomes SAT/CEGIS variables later.
    let quotas = Vec::new();
    let bindings = Vec::new();
    let channels = kirx
        .channels
        .iter()
        .map(|ch| ChannelConfig {
            channel_id: ch.id,
            shm_pages: ch.shm_pages,
            doorbell_rate: ch.doorbell_rate,
            doorbell_burst: ch.doorbell_burst,
        })
        .collect();
    Solution {
        quotas,
        bindings,
        channels,
    }
}

fn check_candidate_solution(_kirx: &KirX, cand: &Solution) -> Result<(), CounterexampleInternal> {
    for ch in &cand.channels {
        if ch.shm_pages == 0 {
            return Err(CounterexampleInternal {
                name: "channel.shm_pages.nonzero".to_string(),
                detail: format!("channel_id={} shm_pages=0", ch.channel_id),
                source: "kxps.channel[].shm_pages".to_string(),
            });
        }
        if ch.doorbell_rate == 0 || ch.doorbell_burst == 0 {
            return Err(CounterexampleInternal {
                name: "channel.doorbell.nonzero".to_string(),
                detail: format!(
                    "channel_id={} rate={} burst={}",
                    ch.channel_id, ch.doorbell_rate, ch.doorbell_burst
                ),
                source: "kxps.channel[].doorbell_{rate,burst}".to_string(),
            });
        }
    }
    Ok(())
}

fn build_explain(
    kirx: &KirX,
    _cand: &Solution,
    counterexamples: &[CounterexampleInternal],
    iters: usize,
) -> ExplainSnapshot {
    let mut invariants = Vec::new();
    invariants.push(InvariantResult {
        name: "kirx.deterministic_id_order".to_string(),
        ok: true,
        detail: "stable order by name".to_string(),
        source: "docs/specs/spec_codegen.md §2".to_string(),
    });
    invariants.push(InvariantResult {
        name: "influence.transitive_closure".to_string(),
        ok: true,
        detail: format!("edges={}", kirx.influence.len()),
        source: "docs/specs/spec_codegen.md §2".to_string(),
    });
    invariants.push(InvariantResult {
        name: "solver.cegis_loop".to_string(),
        ok: true,
        detail: format!(
            "iters={} counterexamples={}",
            iters + 1,
            counterexamples.len()
        ),
        source: "docs/specs/spec_codegen.md §3".to_string(),
    });

    let cx = counterexamples
        .iter()
        .map(|c| Counterexample {
            name: c.name.clone(),
            detail: c.detail.clone(),
            source: c.source.clone(),
        })
        .collect();

    ExplainSnapshot {
        ok: counterexamples.is_empty(),
        invariants,
        counterexamples: cx,
        notes: vec![
            "Phase 0.5 skeleton solver: candidate→check→counterexample loop; no external SMT yet."
                .to_string(),
        ],
    }
}

fn render_model_smt2(
    kirx: &KirX,
    _cand: &Solution,
    _counterexamples: &[CounterexampleInternal],
) -> String {
    let mut out = String::new();
    out.push_str("; @generated by `xtask regen` — DO NOT EDIT\n");
    out.push_str("; Phase 0.5: model stub (for review/debug). Not a full SMT encoding yet.\n");
    out.push_str("(set-logic ALL)\n\n");
    out.push_str("; principals (KirX)\n");
    for p in &kirx.principals {
        out.push_str(&format!("; p{} = {} (pid={})\n", p.id, p.name, p.pid));
    }
    out.push_str("\n(check-sat)\n(get-model)\n");
    out
}

fn render_kernel_resource_quotas_rs(kirx: &KirX, sol: &Solution) -> String {
    let mut out = String::new();
    out.push_str("// @generated by `xtask regen` — DO NOT EDIT\n");
    out.push_str("// Phase 0.5: kernel-facing quotas snapshot (may be empty).\n\n");
    out.push_str("pub const PRINCIPALS: &[(&str, u32)] = &[\n");
    for p in &kirx.principals {
        out.push_str(&format!("    (\"{}\", {}),\n", p.name, p.pid));
    }
    out.push_str("];\n\n");
    out.push_str("#[repr(C)]\n");
    out.push_str("#[derive(Clone, Copy, Debug, PartialEq, Eq)]\n");
    out.push_str("pub struct PrincipalPoolQuota {\n");
    out.push_str("    pub principal_id: u32,\n");
    out.push_str("    pub pool_id: u32,\n");
    out.push_str("    pub units: u64,\n");
    out.push_str("}\n\n");
    out.push_str("pub const PRINCIPAL_POOL_QUOTAS: &[PrincipalPoolQuota] = &[\n");
    for q in &sol.quotas {
        out.push_str(&format!(
            "    PrincipalPoolQuota {{ principal_id: {}, pool_id: {}, units: {} }},\n",
            q.principal_id, q.pool_id, q.units
        ));
    }
    out.push_str("];\n");
    out
}

fn render_kernel_bindings_rs(kirx: &KirX, sol: &Solution) -> String {
    let mut out = String::new();
    out.push_str("// @generated by `xtask regen` — DO NOT EDIT\n");
    out.push_str("// Phase 0.5: kernel-facing device binding snapshot (may be empty).\n\n");
    out.push_str("pub const PRINCIPALS: &[(&str, u32)] = &[\n");
    for p in &kirx.principals {
        out.push_str(&format!("    (\"{}\", {}),\n", p.name, p.pid));
    }
    out.push_str("];\n\n");
    out.push_str("#[repr(C)]\n");
    out.push_str("#[derive(Clone, Copy, Debug, PartialEq, Eq)]\n");
    out.push_str("pub struct DeviceBinding {\n");
    out.push_str("    pub principal_id: u32,\n");
    out.push_str("    pub device_id: u32,\n");
    out.push_str("    pub rights_bits: u32,\n");
    out.push_str("}\n\n");
    out.push_str("pub const DEVICE_BINDINGS: &[DeviceBinding] = &[\n");
    for b in &sol.bindings {
        let rights_bits = rights_to_bits(&b.rights);
        out.push_str(&format!(
            "    DeviceBinding {{ principal_id: {}, device_id: {}, rights_bits: 0x{:08x} }},\n",
            b.principal_id, b.device_id, rights_bits
        ));
    }
    out.push_str("];\n");
    out
}

fn rights_to_bits(rights: &[String]) -> u32 {
    // v0 placeholder: keep it stable and conservative. Real mapping is decided with ABI integration.
    let mut bits = 0u32;
    for r in rights {
        match r.as_str() {
            "r" => bits |= 1 << 0,
            "w" => bits |= 1 << 1,
            "x" => bits |= 1 << 2,
            "dma" => bits |= 1 << 3,
            _ => {}
        }
    }
    bits
}

fn render_kernel_caps_init_rs(kirx: &KirX, sol: &Solution) -> String {
    let mut out = String::new();
    out.push_str("// @generated by `xtask regen` — DO NOT EDIT\n");
    out.push_str(
        "// Phase 0.5: kernel-facing initial capability distribution snapshot (may be empty).\n\n",
    );
    out.push_str("pub const PRINCIPALS: &[(&str, u32)] = &[\n");
    for p in &kirx.principals {
        out.push_str(&format!("    (\"{}\", {}),\n", p.name, p.pid));
    }
    out.push_str("];\n\n");
    out.push_str("#[repr(C)]\n");
    out.push_str("#[derive(Clone, Copy, Debug, PartialEq, Eq)]\n");
    out.push_str("pub struct InitialCapGrant {\n");
    out.push_str("    pub principal_id: u32,\n");
    out.push_str("    pub res_id: u32,\n");
    out.push_str("    pub rights_bits: u32,\n");
    out.push_str("}\n\n");
    out.push_str("pub const INITIAL_CAP_GRANTS: &[InitialCapGrant] = &[];\n");
    // Avoid unused warning in host-side generation; keep solver argument for future expansion.
    let _ = sol;
    out
}

fn render_kernel_namespace_acl_rs(spec: &KxpsSpec, kirx: &KirX) -> String {
    let mut pid_by_principal = BTreeMap::<&str, u32>::new();
    for p in &kirx.principals {
        pid_by_principal.insert(p.name.as_str(), p.pid);
    }

    let mut out = String::new();
    out.push_str("// @generated by `xtask regen` — DO NOT EDIT\n");
    out.push_str("// Phase 0.5: kernel-facing namespace ACL snapshot (fail-closed).\n\n");

    out.push_str("pub const NAMESPACE_ACL_VERSION_V1: u32 = 1;\n\n");
    out.push_str("pub const DOMAIN_FS: u8 = 1;\n");
    out.push_str("pub const DOMAIN_NET: u8 = 2;\n");
    out.push_str("pub const DOMAIN_PID: u8 = 3;\n\n");

    out.push_str("pub const OP_CROSS: u8 = 1;\n\n");

    out.push_str("#[repr(C)]\n");
    out.push_str("#[derive(Clone, Copy, Debug, PartialEq, Eq)]\n");
    out.push_str("pub struct NamespaceAclEntry {\n");
    out.push_str("    pub pid: u32,\n");
    out.push_str("    pub domain: u8,\n");
    out.push_str("    pub op: u8,\n");
    out.push_str("}\n\n");

    let mut entries: Vec<(u32, u8, u8)> = Vec::new();
    for entry in &spec.namespace_acl {
        let Some(&pid) = pid_by_principal.get(entry.principal.as_str()) else {
            // validated
            continue;
        };
        let domain = match entry.namespace.to_ascii_lowercase().as_str() {
            "fs" => 1,
            "net" => 2,
            "pid" => 3,
            _ => continue,
        };
        let op = match entry.op.to_ascii_lowercase().as_str() {
            "cross" => 1,
            _ => unreachable!("validated namespace ACL operation"),
        };
        entries.push((pid, domain, op));
    }

    entries.sort();

    out.push_str("pub const NAMESPACE_ACL_ENTRIES: &[NamespaceAclEntry] = &[\n");
    for (pid, domain, op) in entries {
        let domain_sym = match domain {
            1 => "DOMAIN_FS",
            2 => "DOMAIN_NET",
            3 => "DOMAIN_PID",
            _ => "0",
        };
        let op_sym = match op {
            1 => "OP_CROSS",
            _ => unreachable!("single namespace ACL operation"),
        };
        out.push_str(&format!(
            "    NamespaceAclEntry {{ pid: {}, domain: {}, op: {} }},\n",
            pid, domain_sym, op_sym
        ));
    }
    out.push_str("];\n");

    out
}

#[cfg(test)]
mod namespace_acl_tests {
    use super::*;

    #[test]
    fn namespace_acl_validates_and_renders() {
        let kxps = r#"
version = 1
name = "test"

[[principal]]
name = "displayos"
pid = 2

[[channel]]
name = "display_to_storage"
from = "displayos"
to = "displayos"
shm_pages = 2

[[namespace_acl]]
principal = "displayos"
namespace = "fs"
op = "cross"
"#;
        let validated = parse_and_validate(kxps).expect("validate");
        let kirx = normalize_kirx(&validated.spec).expect("normalize");
        let out = render_kernel_namespace_acl_rs(&validated.spec, &kirx);
        assert!(out.contains("NAMESPACE_ACL_ENTRIES"));
        assert!(out.contains("pid: 2"));
        assert!(out.contains("DOMAIN_FS"));
        assert!(out.contains("pub const OP_CROSS: u8 = 1;"));
        assert!(out.contains("op: OP_CROSS"));
        let removed_op = ["bind", "_any"].concat();
        let removed_const = ["OP_BIND", "_ANY"].concat();
        assert!(!out.contains(&removed_op));
        assert!(!out.contains(&removed_const));
    }

    #[test]
    fn namespace_acl_rejects_unknown_principal() {
        let kxps = r#"
version = 1

[[principal]]
name = "displayos"
pid = 2

[[channel]]
name = "display_to_storage"
from = "displayos"
to = "displayos"
shm_pages = 2

[[namespace_acl]]
principal = "missing"
namespace = "fs"
op = "cross"
"#;
        let err = parse_and_validate(kxps).unwrap_err();
        assert!(format!("{err:?}").contains("namespace_acl.principal"));
    }
}

#[cfg(test)]
mod influence_tests {
    use super::*;

    fn principal_id(kirx: &KirX, name: &str) -> u32 {
        kirx.principals
            .iter()
            .find(|p| p.name == name)
            .map(|p| p.id)
            .expect("principal id")
    }

    #[test]
    fn influence_includes_explicit_dma_edges() {
        let kxps = r#"
version = 1

[[principal]]
name = "displayos"
pid = 2

[[principal]]
name = "storageos"
pid = 3

[[influence]]
kind = "dma"
from = "displayos"
to = "displayos"
"#;
        let validated = parse_and_validate(kxps).expect("validate");
        let kirx = normalize_kirx(&validated.spec).expect("normalize");
        let display_id = principal_id(&kirx, "displayos");
        assert!(
            kirx.influence
                .iter()
                .any(|edge| edge.kind == "dma" && edge.from == display_id && edge.to == display_id)
        );
    }

    #[test]
    fn influence_includes_channel_signal_edges() {
        let kxps = r#"
version = 1

[[principal]]
name = "alpha"
pid = 2

[[principal]]
name = "beta"
pid = 3

[[channel]]
name = "alpha_to_beta"
from = "alpha"
to = "beta"
shm_pages = 2
doorbell_rate = 1
doorbell_burst = 8
"#;
        let validated = parse_and_validate(kxps).expect("validate");
        let kirx = normalize_kirx(&validated.spec).expect("normalize");
        let alpha_id = principal_id(&kirx, "alpha");
        let beta_id = principal_id(&kirx, "beta");
        assert!(
            kirx.influence
                .iter()
                .any(|edge| edge.kind == "signal" && edge.from == alpha_id && edge.to == beta_id)
        );
    }

    #[test]
    fn repo_kxps_includes_remote_ops_bidirectional_signal_edges() {
        let validated = parse_and_validate(include_str!("../../../kxps.toml")).expect("validate");
        let kirx = normalize_kirx(&validated.spec).expect("normalize");
        let diagnostics_id = principal_id(&kirx, "diagnosticsos");
        let network_id = principal_id(&kirx, "networkos");
        assert!(kirx.influence.iter().any(|edge| {
            edge.kind == "signal" && edge.from == diagnostics_id && edge.to == network_id
        }));
        assert!(kirx.influence.iter().any(|edge| {
            edge.kind == "signal" && edge.from == network_id && edge.to == diagnostics_id
        }));
    }
}

fn write_atomic(path: &Path, contents: String) -> Result<()> {
    let dir = path
        .parent()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    fs::create_dir_all(&dir)
        .with_context(|| format!("failed to create parent dir: {}", dir.display()))?;
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, contents.as_bytes())
        .with_context(|| format!("failed to write temp: {}", tmp.display()))?;
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path).with_context(|| format!("failed to rename: {}", path.display()))?;
    Ok(())
}
