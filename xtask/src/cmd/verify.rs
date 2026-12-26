use crate::qemu::run::sanitized_serial_read_path;
use anyhow::{Context, Result};
use serde::Serialize;
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

const SERIAL_TEXT_DIAGNOSTIC_SCHEMA_VERSION_V1: u16 = 1;
const SERIAL_DIAGNOSTIC_ROLE: &str = "diagnostic_fallback";
const SERIAL_DIAGNOSTIC_POSTURE: &str =
    "serial/text observation is compatibility diagnostic fallback only";
const SERIAL_ACCEPTANCE_BLOCKER: &str = "serial/text observation cannot satisfy a verify, acceptance, or release surface; use the canonical digest-bound structured contract for the requested subsystem";

#[derive(Debug, Clone, Serialize)]
struct PatternMatchV1 {
    pattern: String,
    match_count: usize,
    matched: bool,
}

#[derive(Debug, Clone, Serialize)]
struct SerialTextDiagnosticV1 {
    schema_name: &'static str,
    schema_version: u16,
    role: &'static str,
    diagnostic_posture: &'static str,
    diagnostic_status: &'static str,
    acceptance_eligible: bool,
    release_proof: bool,
    acceptance_blocker: &'static str,
    diagnostic_findings: Vec<String>,
    input: String,
    min_hits: usize,
    hits: usize,
    bootchk_observed: bool,
    missing_user_patterns: Vec<String>,
    required_patterns: Vec<PatternMatchV1>,
    forbidden_patterns: Vec<PatternMatchV1>,
}

const SPAWN_TRACE_SUMMARY_SCHEMA_VERSION_V2: u16 = 2;
const OBSERVABILITY_TRACE_SUMMARY_SCHEMA_VERSION_V2: u16 = 2;
const CAUSAL_CHAIN_SUMMARY_SCHEMA_VERSION_V1: u16 = 1;

#[derive(Debug, Clone, Serialize)]
struct SpawnTraceFlowJson {
    seq: u64,
    request_trace_id: u64,
    response_push_trace_id: Option<u64>,
    response_complete_trace_id: Option<u64>,
    outcome: Option<String>,
    service: Option<String>,
    source: Option<String>,
    bad_segment: Option<SpawnBadSegmentJson>,
    request_to_push_match: bool,
    request_to_complete_match: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
struct SpawnBadSegmentJson {
    detail: String,
    index: Option<u64>,
    vaddr: Option<String>,
    memsz: Option<String>,
    filesz: Option<String>,
    fileoff: Option<String>,
    perm: Option<String>,
    kind: Option<String>,
    align_log2: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct SpawnTraceSummaryJson {
    schema_name: &'static str,
    schema_version: u16,
    role: &'static str,
    diagnostic_status: &'static str,
    acceptance_eligible: bool,
    release_proof: bool,
    acceptance_blocker: &'static str,
    request_count: usize,
    response_push_count: usize,
    response_complete_count: usize,
    matched_push_count: usize,
    matched_complete_count: usize,
    missing_response_push_seqs: Vec<u64>,
    missing_response_complete_seqs: Vec<u64>,
    orphan_response_push_seqs: Vec<u64>,
    orphan_response_complete_seqs: Vec<u64>,
    trace_mismatch_push_seqs: Vec<u64>,
    trace_mismatch_complete_seqs: Vec<u64>,
    bad_segment_seqs: Vec<u64>,
    flows: Vec<SpawnTraceFlowJson>,
}

#[derive(Debug, Clone)]
struct SpawnTraceRequestRecord {
    trace_id: u64,
    service: Option<String>,
    source: Option<String>,
}

#[derive(Debug, Clone)]
struct SpawnTraceResponseRecord {
    trace_id: u64,
    outcome: Option<String>,
}

#[derive(Debug, Clone)]
struct SpawnBadSegmentRecord {
    detail: String,
    index: Option<u64>,
    vaddr: Option<String>,
    memsz: Option<String>,
    filesz: Option<String>,
    fileoff: Option<String>,
    perm: Option<String>,
    kind: Option<String>,
    align_log2: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct ObservabilityFieldSummaryJson {
    name: String,
    sample_values: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
struct ObservabilityComponentSummaryJson {
    component: String,
    observed_lines: usize,
    correlated_lines: usize,
    fields: Vec<ObservabilityFieldSummaryJson>,
}

#[derive(Debug, Clone, Serialize)]
struct ObservabilityArtifactSummaryJson {
    schema_name: &'static str,
    schema_version: u16,
    role: &'static str,
    diagnostic_status: &'static str,
    acceptance_eligible: bool,
    release_proof: bool,
    acceptance_blocker: &'static str,
    correlation_observed: bool,
    common_trace_ids: Vec<String>,
    components: Vec<ObservabilityComponentSummaryJson>,
}

#[derive(Debug, Clone, Serialize)]
struct CausalChainTraceSummaryJson {
    trace_id: String,
    components: Vec<String>,
    spawn_sequences: Vec<u64>,
    spawn_outcomes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
struct CausalChainArtifactSummaryJson {
    schema_name: &'static str,
    schema_version: u16,
    role: &'static str,
    diagnostic_status: &'static str,
    acceptance_eligible: bool,
    release_proof: bool,
    acceptance_blocker: &'static str,
    causal_chain_observed: bool,
    common_trace_ids: Vec<String>,
    observed_components: Vec<String>,
    spawn_sequences_missing_shared_trace: Vec<u64>,
    traces: Vec<CausalChainTraceSummaryJson>,
}

#[derive(Debug, Clone)]
struct ObservabilityLineSpec {
    component: &'static str,
    marker: &'static str,
    required_fields: &'static [&'static str],
}

#[derive(Debug, Clone)]
struct ObservabilityComponentAccumulator {
    component: &'static str,
    observed_lines: usize,
    correlated_lines: usize,
    fields: Vec<(&'static str, Vec<String>)>,
    normalized_trace_ids: std::collections::BTreeSet<String>,
}

fn write_serial_text_diagnostic_json(
    path: &Path,
    diagnostic: &SerialTextDiagnosticV1,
) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).with_context(|| {
                format!(
                    "serial diagnostic json 出力先ディレクトリを作成できません: {}",
                    parent.display()
                )
            })?;
        }
    }
    let body = serde_json::to_string_pretty(diagnostic)
        .context("serial diagnostic json のシリアライズに失敗")?;
    fs::write(path, body + "\n").with_context(|| {
        format!(
            "serial diagnostic json の書き込みに失敗: {}",
            path.display()
        )
    })?;
    println!("🧾 serial diagnostic json: {}", path.display());
    Ok(())
}

fn spawn_trace_summary_path(bundle_path: &Path) -> PathBuf {
    let parent = bundle_path.parent().unwrap_or_else(|| Path::new("."));
    let stem = bundle_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("verify");
    parent.join(format!("{stem}.spawn-trace.json"))
}

fn write_spawn_trace_summary_json(path: &Path, summary: &SpawnTraceSummaryJson) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).with_context(|| {
                format!(
                    "spawn trace json 出力先ディレクトリを作成できません: {}",
                    parent.display()
                )
            })?;
        }
    }
    let body = serde_json::to_string_pretty(summary)
        .context("spawn trace summary json のシリアライズに失敗")?;
    fs::write(path, body + "\n").with_context(|| {
        format!(
            "spawn trace summary json の書き込みに失敗: {}",
            path.display()
        )
    })?;
    println!("🧾 spawn trace summary json: {}", path.display());
    Ok(())
}

fn observability_trace_summary_path(bundle_path: &Path) -> PathBuf {
    let parent = bundle_path.parent().unwrap_or_else(|| Path::new("."));
    let stem = bundle_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("verify");
    parent.join(format!("{stem}.observability-trace.json"))
}

fn write_observability_trace_summary_json(
    path: &Path,
    summary: &ObservabilityArtifactSummaryJson,
) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).with_context(|| {
                format!(
                    "observability trace json 出力先ディレクトリを作成できません: {}",
                    parent.display()
                )
            })?;
        }
    }
    let body = serde_json::to_string_pretty(summary)
        .context("observability trace summary json のシリアライズに失敗")?;
    fs::write(path, body + "\n").with_context(|| {
        format!(
            "observability trace summary json の書き込みに失敗: {}",
            path.display()
        )
    })?;
    println!("🧾 observability trace summary json: {}", path.display());
    Ok(())
}

fn causal_chain_summary_path(bundle_path: &Path) -> PathBuf {
    let parent = bundle_path.parent().unwrap_or_else(|| Path::new("."));
    let stem = bundle_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("verify");
    parent.join(format!("{stem}.causal-chain.json"))
}

fn write_causal_chain_summary_json(
    path: &Path,
    summary: &CausalChainArtifactSummaryJson,
) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).with_context(|| {
                format!(
                    "causal chain json 出力先ディレクトリを作成できません: {}",
                    parent.display()
                )
            })?;
        }
    }
    let body = serde_json::to_string_pretty(summary)
        .context("causal chain summary json のシリアライズに失敗")?;
    fs::write(path, body + "\n").with_context(|| {
        format!(
            "causal chain summary json の書き込みに失敗: {}",
            path.display()
        )
    })?;
    println!("🧾 causal chain summary json: {}", path.display());
    Ok(())
}

fn is_benign_error_counter_line(upper: &str) -> bool {
    upper.contains("ERROR=0")
        && !upper.contains("[ERROR]")
        && !upper.contains("PANIC")
        && !upper.contains("PAGE FAULT")
}

fn is_benign_failed_line(line: &str) -> bool {
    let upper = line.to_ascii_uppercase();
    upper.contains("FAILED=0") || upper.contains("FAILURES=0") || upper.contains("FAIL=0")
}

fn contains_severe_error_token(line: &str) -> bool {
    let upper = line.to_ascii_uppercase();
    upper.contains("[ERROR]")
        || upper.starts_with("ERROR ")
        || upper.contains(" ERROR ")
        || upper.contains(" ERROR:")
        || upper.contains(" ERROR=")
        || upper.ends_with(" ERROR")
}

fn is_benign_error_line(line: &str) -> bool {
    let upper = line.to_ascii_uppercase();
    upper.contains("[STORAGEOS] SELECT_RUNTIME FAILED NS=0 RUNTIMES=0 CONTEXTS=0 DEVICES=0")
        || (upper.contains("[STORAGEOS] COMPLETION ERROR") && upper.contains("ERR=NOTFOUND"))
        || (upper.contains("[STORAGELOG][COMPONENT=DISPLAYOS]")
            && upper.contains("EVENT=WAIT_COMPLETION_ERR")
            && (upper.contains("ERROR=NOTFOUND") || upper.contains("ERROR=WOULDBLOCK")))
        || (upper.contains("[FS][ERR] BLOCKDEV")
            && (upper.contains("ERR=NOTFOUND") || upper.contains("ERR=WOULDBLOCK")))
}

fn is_benign_contextual_error_line(prev_line: Option<&str>, line: &str) -> bool {
    let upper = line.to_ascii_uppercase();
    if !(upper.contains("[STORAGEOS] COMPLETION ERROR") && upper.contains("ERR=IOERROR")) {
        return false;
    }
    let Some(prev_line) = prev_line else {
        return false;
    };
    let prev_upper = prev_line.to_ascii_uppercase();
    prev_upper.contains("[STORAGEOS][INFO] HANDLE_QUEUE_WORK TRANSIENT")
        && prev_upper.contains("ERR=IOERROR")
}

fn validate_generated_orch_topology_split_model(text: &str) -> Result<()> {
    let value: toml::Value =
        toml::from_str(text).context("generated topology TOML parse failed")?;
    let nodes = value
        .get("nodes")
        .and_then(toml::Value::as_array)
        .context("generated topology drift: missing `nodes` array")?;
    let find_node = |name: &str| {
        nodes
            .iter()
            .find(|node| node.get("name").and_then(toml::Value::as_str) == Some(name))
    };

    if find_node("display").is_some() {
        anyhow::bail!("generated topology drift: legacy `display` node is still present");
    }

    let display_core = find_node("display.core")
        .context("generated topology drift: missing `display.core` node")?;
    if display_core
        .get("input_gate")
        .and_then(toml::Value::as_table)
        .is_some()
    {
        anyhow::bail!("generated topology drift: `display.core` must not define input_gate");
    }

    let display_interactive = find_node("display.interactive")
        .context("generated topology drift: missing `display.interactive` node")?;
    let display_interactive_depends = display_interactive
        .get("depends_on")
        .and_then(toml::Value::as_array)
        .context("generated topology drift: `display.interactive` missing depends_on")?;
    if !display_interactive_depends.iter().any(|dep| {
        dep.get("node").and_then(toml::Value::as_str) == Some("display.core")
            && dep.get("state").and_then(toml::Value::as_str) == Some("display.interactive")
    }) {
        anyhow::bail!(
            "generated topology drift: missing `display.core@display.interactive` dependency"
        );
    }
    let display_interactive_gate = display_interactive
        .get("input_gate")
        .and_then(toml::Value::as_table)
        .context("generated topology drift: `display.interactive` missing input_gate")?;
    if display_interactive_gate
        .get("release_on")
        .and_then(toml::Value::as_str)
        != Some("display.interactive")
    {
        anyhow::bail!(
            "generated topology drift: `display.interactive` release_on must be display.interactive"
        );
    }

    let wayland = find_node("wayland.session")
        .context("generated topology drift: missing `wayland.session` node")?;
    let wayland_depends = wayland
        .get("depends_on")
        .and_then(toml::Value::as_array)
        .context("generated topology drift: `wayland.session` missing depends_on")?;
    if !wayland_depends.iter().any(|dep| {
        dep.get("node").and_then(toml::Value::as_str) == Some("display.interactive")
            && dep.get("state").and_then(toml::Value::as_str) == Some("display.interactive")
    }) {
        anyhow::bail!(
            "generated topology drift: missing `display.interactive@display.interactive` dependency"
        );
    }

    let network =
        find_node("network").context("generated topology drift: missing `network` node")?;
    let network_depends = network
        .get("depends_on")
        .and_then(toml::Value::as_array)
        .context("generated topology drift: `network` missing depends_on")?;
    if !network_depends.iter().any(|dep| {
        dep.get("node").and_then(toml::Value::as_str) == Some("wayland.session")
            && dep.get("state").and_then(toml::Value::as_str) == Some("wayland.window_ready")
    }) {
        anyhow::bail!(
            "generated topology drift: missing `wayland.session@wayland.window_ready` dependency"
        );
    }
    Ok(())
}

fn ensure_generated_orch_topology_split_model(path: &Path) -> Result<()> {
    let text = fs::read_to_string(path)
        .with_context(|| format!("generated orch topology を読めません: {}", path.display()))?;
    validate_generated_orch_topology_split_model(&text)
}

pub fn summarize_serial_log(path: &Path, timed_out: bool) -> Result<()> {
    println!("--- serial.log summary ---");
    if !path.exists() {
        println!(
            "[diagnostic] diagnostic_status=failed role={SERIAL_DIAGNOSTIC_ROLE} acceptance_eligible=false release_proof=false missing_input={}",
            path.display()
        );
        return Ok(());
    }

    let file = File::open(path)
        .with_context(|| format!("serial.log ({}) を開けません", path.display()))?;
    let reader = BufReader::new(file);
    let mut tail = VecDeque::with_capacity(20);
    let mut alerts = Vec::new();
    let mut prev_line: Option<String> = None;

    let mut invalid_lines = 0usize;
    for raw in reader.split(b'\n') {
        let raw = raw?;
        let mut line = match String::from_utf8(raw) {
            Ok(line) => line,
            Err(error) => {
                invalid_lines += 1;
                String::from_utf8_lossy(error.as_bytes()).into_owned()
            }
        };
        if line.ends_with('\r') {
            line.pop();
        }
        if tail.len() == 20 {
            tail.pop_front();
        }
        tail.push_back(line.clone());

        let upper = line.to_ascii_uppercase();
        // `error=0` を含む計測行（例: identify counters）は致命扱いしない。
        let severe = upper.contains("PANIC")
            || contains_severe_error_token(&upper)
            || upper.contains("PAGE FAULT");
        let failed = upper.contains("FAILED") && !is_benign_failed_line(&line);
        if !is_benign_error_counter_line(&upper)
            && !is_benign_error_line(&line)
            && !is_benign_contextual_error_line(prev_line.as_deref(), &line)
            && (severe || failed)
        {
            alerts.push(line.clone());
        }
        prev_line = Some(line);
    }

    if timed_out {
        println!("⏱️ QEMU はタイムアウトにより終了しました。ログの末尾を確認してください。");
    }

    if invalid_lines > 0 {
        println!("[diagnostic] serial_invalid_utf8_lines={invalid_lines}");
    }
    if alerts.is_empty() && invalid_lines == 0 {
        println!("[diagnostic] PANIC/ERROR/PAGE FAULT は観測されませんでした");
    } else if !alerts.is_empty() {
        println!("❌ 以下の重要ログが検出されました:");
        for line in &alerts {
            println!("   {line}");
        }
    }

    println!("--- serial.log tail (最新20行) ---");
    for line in tail {
        println!("{line}");
    }
    let diagnostic_status = if alerts.is_empty() && invalid_lines == 0 {
        "observed"
    } else {
        "failed"
    };
    println!(
        "[diagnostic] diagnostic_status={diagnostic_status} role={SERIAL_DIAGNOSTIC_ROLE} acceptance_eligible=false release_proof=false"
    );

    Ok(())
}

fn parse_u64_after(line: &str, marker: &str) -> Option<u64> {
    let idx = line.find(marker)?;
    let tail = &line[idx + marker.len()..];
    let mut v: u64 = 0;
    let mut found = false;
    for b in tail.as_bytes() {
        if b.is_ascii_digit() {
            found = true;
            v = v.saturating_mul(10).saturating_add((b - b'0') as u64);
        } else {
            break;
        }
    }
    if found { Some(v) } else { None }
}

fn parse_field_token(line: &str, marker: &str) -> Option<String> {
    let idx = line.find(marker)?;
    let tail = &line[idx + marker.len()..];
    let token = tail
        .split_whitespace()
        .next()
        .map(str::trim)
        .filter(|value| !value.is_empty())?;
    Some(token.to_string())
}

fn parse_trace_token_to_decimal(token: &str) -> Option<String> {
    let value = token.trim();
    if let Some(hex) = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        u64::from_str_radix(hex, 16)
            .ok()
            .map(|parsed| parsed.to_string())
    } else {
        value.parse::<u64>().ok().map(|parsed| parsed.to_string())
    }
}

fn extract_normalized_trace_id(
    component: &str,
    parsed_values: &[(&'static str, String)],
) -> Option<String> {
    let field_name = match component {
        "proc_ipc" => "trace=",
        "spawn" | "net" | "remote_ops" => "trace_id=",
        _ => return None,
    };
    let (_, value) = parsed_values
        .iter()
        .find(|(field, _)| *field == field_name)?;
    parse_trace_token_to_decimal(value)
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct RemoteOpsTupleKey {
    req_id: String,
    trace_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RemoteOpsResponseLane {
    Exec,
    Control,
}

fn parse_remote_ops_tuple_key(line: &str) -> Option<RemoteOpsTupleKey> {
    let req_id = parse_field_token(line, "req_id=")?;
    let trace_id = parse_field_token(line, "trace_id=")?;
    Some(RemoteOpsTupleKey {
        req_id,
        trace_id: parse_trace_token_to_decimal(&trace_id)?,
    })
}

fn parse_remote_ops_response_lane(line: &str) -> Option<RemoteOpsResponseLane> {
    match parse_field_token(line, "lane=")?.as_str() {
        "exec" => Some(RemoteOpsResponseLane::Exec),
        "control" => Some(RemoteOpsResponseLane::Control),
        _ => None,
    }
}

fn ensure_remote_ops_response_contract(serial_log: &str) -> Result<()> {
    use std::collections::BTreeSet;

    let mut request_tuples = BTreeSet::<RemoteOpsTupleKey>::new();
    let mut exec_traced_response_tuples = BTreeSet::<RemoteOpsTupleKey>::new();
    let mut traced_response_tuples = BTreeSet::<RemoteOpsTupleKey>::new();
    let mut legacy_send_result_tuples = BTreeSet::<RemoteOpsTupleKey>::new();

    for raw in serial_log.lines() {
        let line = raw.trim_end_matches('\r');
        if line.contains("[OPS] handle_exec enter") {
            let tuple = parse_remote_ops_tuple_key(line).context(
                "observability trace correlation invalid remote_ops request tuple fields",
            )?;
            request_tuples.insert(tuple);
            continue;
        }
        if line.contains("[OPS][TRACE] send_result_about_to_send") {
            let tuple = parse_remote_ops_tuple_key(line).context(
                "observability trace correlation invalid remote_ops response tuple fields",
            )?;
            let lane = parse_remote_ops_response_lane(line)
                .context("observability trace correlation invalid remote_ops response lane")?;
            traced_response_tuples.insert(tuple.clone());
            if lane == RemoteOpsResponseLane::Exec {
                if !request_tuples.contains(&tuple) {
                    anyhow::bail!(
                        "observability trace correlation missing remote_ops request tuple req_id={} trace_id={}",
                        tuple.req_id,
                        tuple.trace_id
                    );
                }
                exec_traced_response_tuples.insert(tuple);
            }
            continue;
        }
        if line.contains("[OPS][TRACE] send_error") {
            let tuple = parse_remote_ops_tuple_key(line).context(
                "observability trace correlation invalid remote_ops response tuple fields",
            )?;
            let lane = parse_remote_ops_response_lane(line)
                .context("observability trace correlation invalid remote_ops response lane")?;
            traced_response_tuples.insert(tuple.clone());
            if lane == RemoteOpsResponseLane::Exec {
                if !request_tuples.contains(&tuple) {
                    anyhow::bail!(
                        "observability trace correlation missing remote_ops request tuple req_id={} trace_id={}",
                        tuple.req_id,
                        tuple.trace_id
                    );
                }
                exec_traced_response_tuples.insert(tuple);
            }
            continue;
        }
        if line.contains("[OPS] send_result ") {
            let tuple = parse_remote_ops_tuple_key(line).context(
                "observability trace correlation invalid legacy remote_ops send_result tuple fields",
            )?;
            legacy_send_result_tuples.insert(tuple);
        }
    }

    for tuple in &legacy_send_result_tuples {
        if !traced_response_tuples.contains(tuple) {
            anyhow::bail!(
                "observability trace correlation missing traced remote_ops send_result tuple req_id={} trace_id={}",
                tuple.req_id,
                tuple.trace_id
            );
        }
    }

    for tuple in &request_tuples {
        if !exec_traced_response_tuples.contains(tuple) {
            anyhow::bail!(
                "observability trace correlation missing remote_ops traced response tuple req_id={} trace_id={}",
                tuple.req_id,
                tuple.trace_id
            );
        }
    }

    Ok(())
}

fn summarize_spawn_trace_flows(serial_log: &str) -> Option<SpawnTraceSummaryJson> {
    use std::collections::BTreeMap;

    let mut requests = BTreeMap::<u64, SpawnTraceRequestRecord>::new();
    let mut response_pushes = BTreeMap::<u64, SpawnTraceResponseRecord>::new();
    let mut response_completes = BTreeMap::<u64, SpawnTraceResponseRecord>::new();
    let mut bad_segments = BTreeMap::<u64, SpawnBadSegmentRecord>::new();

    for raw in serial_log.lines() {
        let line = raw.trim_end_matches('\r');
        if line.contains("[ORCH][SPAWN] req push seq=") {
            let (Some(seq), Some(trace_id)) = (
                parse_u64_after(line, "seq="),
                parse_u64_after(line, "trace_id="),
            ) else {
                continue;
            };
            requests.insert(
                seq,
                SpawnTraceRequestRecord {
                    trace_id,
                    service: parse_field_token(line, "service="),
                    source: parse_field_token(line, "source="),
                },
            );
            continue;
        }
        if line.contains("[ORCH][SPAWN] resp push seq=") {
            let (Some(seq), Some(trace_id)) = (
                parse_u64_after(line, "seq="),
                parse_u64_after(line, "trace_id="),
            ) else {
                continue;
            };
            response_pushes.insert(
                seq,
                SpawnTraceResponseRecord {
                    trace_id,
                    outcome: Some("push".to_string()),
                },
            );
            continue;
        }
        if line.contains("[ORCH][SPAWN] seq=") && line.contains("kex bad-segment") {
            let Some(seq) = parse_u64_after(line, "seq=") else {
                continue;
            };
            let detail =
                parse_field_token(line, "detail=").unwrap_or_else(|| "unknown".to_string());
            bad_segments.insert(
                seq,
                SpawnBadSegmentRecord {
                    detail,
                    index: parse_u64_after(line, "idx="),
                    vaddr: parse_field_token(line, "vaddr="),
                    memsz: parse_field_token(line, "memsz="),
                    filesz: parse_field_token(line, "filesz="),
                    fileoff: parse_field_token(line, "fileoff="),
                    perm: parse_field_token(line, "perm="),
                    kind: parse_field_token(line, "kind="),
                    align_log2: parse_field_token(line, "align_log2="),
                },
            );
            continue;
        }
        for outcome in ["ok", "timeout", "fail"] {
            let marker = format!("[ORCH][SPAWN] resp {} seq=", outcome);
            if !line.contains(&marker) {
                continue;
            }
            let (Some(seq), Some(trace_id)) = (
                parse_u64_after(line, "seq="),
                parse_u64_after(line, "trace_id="),
            ) else {
                continue;
            };
            response_completes.insert(
                seq,
                SpawnTraceResponseRecord {
                    trace_id,
                    outcome: Some(outcome.to_string()),
                },
            );
            break;
        }
    }

    if requests.is_empty()
        && response_pushes.is_empty()
        && response_completes.is_empty()
        && bad_segments.is_empty()
    {
        return None;
    }

    let mut all_seqs = requests
        .keys()
        .chain(response_pushes.keys())
        .chain(response_completes.keys())
        .chain(bad_segments.keys())
        .copied()
        .collect::<Vec<_>>();
    all_seqs.sort_unstable();
    all_seqs.dedup();

    let mut flows = Vec::new();
    let mut missing_response_push_seqs = Vec::new();
    let mut missing_response_complete_seqs = Vec::new();
    let mut orphan_response_push_seqs = Vec::new();
    let mut orphan_response_complete_seqs = Vec::new();
    let mut trace_mismatch_push_seqs = Vec::new();
    let mut trace_mismatch_complete_seqs = Vec::new();
    let mut bad_segment_seqs = Vec::new();
    let mut matched_push_count = 0usize;
    let mut matched_complete_count = 0usize;

    for seq in all_seqs {
        let request = requests.get(&seq);
        let response_push = response_pushes.get(&seq);
        let response_complete = response_completes.get(&seq);
        let bad_segment = bad_segments.get(&seq);

        let request_trace_id = request.map(|entry| entry.trace_id).unwrap_or(0);
        let request_to_push_match = match (request, response_push) {
            (Some(req), Some(resp)) => req.trace_id == resp.trace_id,
            _ => false,
        };
        let request_to_complete_match = match (request, response_complete) {
            (Some(req), Some(resp)) => req.trace_id == resp.trace_id,
            _ => false,
        };

        if request_to_push_match {
            matched_push_count = matched_push_count.saturating_add(1);
        }
        if request_to_complete_match {
            matched_complete_count = matched_complete_count.saturating_add(1);
        }
        if request.is_some() && response_push.is_none() {
            missing_response_push_seqs.push(seq);
        }
        if request.is_some() && response_complete.is_none() {
            missing_response_complete_seqs.push(seq);
        }
        if request.is_none() && response_push.is_some() {
            orphan_response_push_seqs.push(seq);
        }
        if request.is_none() && response_complete.is_some() {
            orphan_response_complete_seqs.push(seq);
        }
        if request.is_some() && response_push.is_some() && !request_to_push_match {
            trace_mismatch_push_seqs.push(seq);
        }
        if request.is_some() && response_complete.is_some() && !request_to_complete_match {
            trace_mismatch_complete_seqs.push(seq);
        }
        if bad_segment.is_some() {
            bad_segment_seqs.push(seq);
        }

        flows.push(SpawnTraceFlowJson {
            seq,
            request_trace_id,
            response_push_trace_id: response_push.map(|entry| entry.trace_id),
            response_complete_trace_id: response_complete.map(|entry| entry.trace_id),
            outcome: response_complete
                .and_then(|entry| entry.outcome.clone())
                .or_else(|| response_push.and_then(|entry| entry.outcome.clone())),
            service: request.and_then(|entry| entry.service.clone()),
            source: request.and_then(|entry| entry.source.clone()),
            bad_segment: bad_segment.map(|entry| SpawnBadSegmentJson {
                detail: entry.detail.clone(),
                index: entry.index,
                vaddr: entry.vaddr.clone(),
                memsz: entry.memsz.clone(),
                filesz: entry.filesz.clone(),
                fileoff: entry.fileoff.clone(),
                perm: entry.perm.clone(),
                kind: entry.kind.clone(),
                align_log2: entry.align_log2.clone(),
            }),
            request_to_push_match,
            request_to_complete_match,
        });
    }

    let diagnostic_status = if missing_response_push_seqs.is_empty()
        && missing_response_complete_seqs.is_empty()
        && orphan_response_push_seqs.is_empty()
        && orphan_response_complete_seqs.is_empty()
        && trace_mismatch_push_seqs.is_empty()
        && trace_mismatch_complete_seqs.is_empty()
        && bad_segment_seqs.is_empty()
    {
        "observed"
    } else {
        "failed"
    };

    Some(SpawnTraceSummaryJson {
        schema_name: "kagiroi.serial_spawn_trace_diagnostic.v2",
        schema_version: SPAWN_TRACE_SUMMARY_SCHEMA_VERSION_V2,
        role: SERIAL_DIAGNOSTIC_ROLE,
        diagnostic_status,
        acceptance_eligible: false,
        release_proof: false,
        acceptance_blocker: SERIAL_ACCEPTANCE_BLOCKER,
        request_count: requests.len(),
        response_push_count: response_pushes.len(),
        response_complete_count: response_completes.len(),
        matched_push_count,
        matched_complete_count,
        missing_response_push_seqs,
        missing_response_complete_seqs,
        orphan_response_push_seqs,
        orphan_response_complete_seqs,
        trace_mismatch_push_seqs,
        trace_mismatch_complete_seqs,
        bad_segment_seqs,
        flows,
    })
}

fn push_correlation_sample(samples: &mut Vec<String>, value: String) {
    if value.is_empty() || samples.iter().any(|existing| existing == &value) {
        return;
    }
    if samples.len() < 4 {
        samples.push(value);
    }
}

fn summarize_observability_trace_artifacts(
    serial_log: &str,
) -> Result<ObservabilityArtifactSummaryJson> {
    use std::collections::{BTreeMap, BTreeSet};

    const SPAWN_REQ_FIELDS: &[&str] = &["trace_id=", "seq="];
    const SPAWN_RESP_FIELDS: &[&str] = &["trace_id=", "seq=", "status="];
    const PROC_IPC_FIELDS: &[&str] = &["trace=", "req=", "status="];
    const NET_RECV_FIELDS: &[&str] = &["req_id=", "trace_id="];
    const NET_SEND_FIELDS: &[&str] = &["req_id=", "trace_id=", "status=", "errno="];
    const REMOTE_OPS_REQ_FIELDS: &[&str] = &["req_id=", "trace_id="];
    const REMOTE_OPS_RESP_FIELDS: &[&str] = &[
        "lane=",
        "req_id=",
        "trace_id=",
        "status=",
        "errno=",
        "flags=",
    ];
    const SPECS: &[ObservabilityLineSpec] = &[
        ObservabilityLineSpec {
            component: "spawn",
            marker: "[ORCH][SPAWN] req push seq=",
            required_fields: SPAWN_REQ_FIELDS,
        },
        ObservabilityLineSpec {
            component: "spawn",
            marker: "[ORCH][SPAWN] resp push seq=",
            required_fields: SPAWN_RESP_FIELDS,
        },
        ObservabilityLineSpec {
            component: "spawn",
            marker: "[ORCH][SPAWN] resp ok seq=",
            required_fields: SPAWN_RESP_FIELDS,
        },
        ObservabilityLineSpec {
            component: "spawn",
            marker: "[ORCH][SPAWN] resp timeout seq=",
            required_fields: SPAWN_RESP_FIELDS,
        },
        ObservabilityLineSpec {
            component: "spawn",
            marker: "[ORCH][SPAWN] resp fail seq=",
            required_fields: SPAWN_RESP_FIELDS,
        },
        ObservabilityLineSpec {
            component: "proc_ipc",
            marker: "[PROC][IPC] shared ready",
            required_fields: PROC_IPC_FIELDS,
        },
        ObservabilityLineSpec {
            component: "proc_ipc",
            marker: "[PROC][IPC] child status=",
            required_fields: PROC_IPC_FIELDS,
        },
        ObservabilityLineSpec {
            component: "net",
            marker: "[NET][sock] recv(v1)",
            required_fields: NET_RECV_FIELDS,
        },
        ObservabilityLineSpec {
            component: "net",
            marker: "[NET][sock] send(v1)",
            required_fields: NET_SEND_FIELDS,
        },
        ObservabilityLineSpec {
            component: "remote_ops",
            marker: "[OPS] handle_exec enter",
            required_fields: REMOTE_OPS_REQ_FIELDS,
        },
        ObservabilityLineSpec {
            component: "remote_ops",
            marker: "[OPS][TRACE] send_result_about_to_send",
            required_fields: REMOTE_OPS_RESP_FIELDS,
        },
        ObservabilityLineSpec {
            component: "remote_ops",
            marker: "[OPS][TRACE] send_error",
            required_fields: REMOTE_OPS_RESP_FIELDS,
        },
    ];

    let mut accumulators = BTreeMap::<&'static str, ObservabilityComponentAccumulator>::new();
    for component in ["spawn", "proc_ipc", "net", "remote_ops"] {
        accumulators.insert(
            component,
            ObservabilityComponentAccumulator {
                component,
                observed_lines: 0,
                correlated_lines: 0,
                fields: Vec::new(),
                normalized_trace_ids: BTreeSet::new(),
            },
        );
    }

    for raw in serial_log.lines() {
        let line = raw.trim_end_matches('\r');
        for spec in SPECS {
            if !line.contains(spec.marker) {
                continue;
            }
            let accumulator = accumulators
                .get_mut(spec.component)
                .expect("component accumulator must exist");
            accumulator.observed_lines = accumulator.observed_lines.saturating_add(1);

            let mut parsed_values = Vec::with_capacity(spec.required_fields.len());
            for field in spec.required_fields {
                let Some(value) = parse_field_token(line, field) else {
                    anyhow::bail!(
                        "observability trace correlation missing component={} marker={} field={}",
                        spec.component,
                        spec.marker,
                        field.trim_end_matches('=')
                    );
                };
                parsed_values.push((*field, value));
            }

            let Some(normalized_trace_id) =
                extract_normalized_trace_id(spec.component, &parsed_values)
            else {
                anyhow::bail!(
                    "observability trace correlation invalid component={} marker={} trace_field",
                    spec.component,
                    spec.marker
                );
            };

            accumulator.correlated_lines = accumulator.correlated_lines.saturating_add(1);
            accumulator.normalized_trace_ids.insert(normalized_trace_id);
            for (field, value) in parsed_values {
                let field_name = field.trim_end_matches('=');
                if let Some((_, samples)) = accumulator
                    .fields
                    .iter_mut()
                    .find(|(name, _)| *name == field_name)
                {
                    push_correlation_sample(samples, value);
                } else {
                    let mut samples = Vec::new();
                    push_correlation_sample(&mut samples, value);
                    accumulator.fields.push((field_name, samples));
                }
            }
            break;
        }
    }

    ensure_remote_ops_response_contract(serial_log)?;

    let mut observed_trace_sets = ["spawn", "proc_ipc", "net", "remote_ops"]
        .iter()
        .filter_map(|component| {
            let accumulator = accumulators
                .get(component)
                .expect("component accumulator must exist");
            if accumulator.observed_lines == 0 {
                return None;
            }
            Some((component, accumulator))
        })
        .map(|(component, accumulator)| {
            if accumulator.normalized_trace_ids.is_empty() {
                anyhow::bail!(
                    "observability trace correlation missing trace sample component={}",
                    component
                );
            }
            Ok(accumulator.normalized_trace_ids.clone())
        })
        .collect::<Result<Vec<BTreeSet<String>>>>()?;

    let observed_component_count = observed_trace_sets.len();
    let mut common_trace_ids = observed_trace_sets
        .drain(..)
        .reduce(|intersection, trace_ids| {
            intersection
                .intersection(&trace_ids)
                .cloned()
                .collect::<BTreeSet<_>>()
        })
        .unwrap_or_default()
        .into_iter()
        .collect::<Vec<_>>();

    if observed_component_count >= 2 && common_trace_ids.is_empty() {
        anyhow::bail!(
            "observability trace correlation missing shared trace across observed_components={}",
            observed_component_count
        );
    }

    let components = ["spawn", "proc_ipc", "net", "remote_ops"]
        .iter()
        .filter_map(|component| accumulators.remove(component))
        .map(|entry| ObservabilityComponentSummaryJson {
            component: entry.component.to_string(),
            observed_lines: entry.observed_lines,
            correlated_lines: entry.correlated_lines,
            fields: entry
                .fields
                .into_iter()
                .map(|(name, sample_values)| ObservabilityFieldSummaryJson {
                    name: name.to_string(),
                    sample_values,
                })
                .collect(),
        })
        .collect::<Vec<_>>();
    let correlation_observed = components.iter().all(|component| {
        component.observed_lines == 0 || component.observed_lines == component.correlated_lines
    });

    Ok(ObservabilityArtifactSummaryJson {
        schema_name: "kagiroi.serial_observability_diagnostic.v2",
        schema_version: OBSERVABILITY_TRACE_SUMMARY_SCHEMA_VERSION_V2,
        role: SERIAL_DIAGNOSTIC_ROLE,
        diagnostic_status: if correlation_observed {
            "observed"
        } else {
            "failed"
        },
        acceptance_eligible: false,
        release_proof: false,
        acceptance_blocker: SERIAL_ACCEPTANCE_BLOCKER,
        correlation_observed,
        common_trace_ids: std::mem::take(&mut common_trace_ids),
        components,
    })
}

fn summarize_causal_chain_artifacts(
    spawn_summary: Option<&SpawnTraceSummaryJson>,
    observability_summary: &ObservabilityArtifactSummaryJson,
) -> Result<CausalChainArtifactSummaryJson> {
    let observed_components = observability_summary
        .components
        .iter()
        .filter(|component| component.observed_lines > 0)
        .map(|component| component.component.clone())
        .collect::<Vec<_>>();
    let common_trace_ids = observability_summary.common_trace_ids.clone();
    let mut traces = Vec::new();

    for trace_id in &common_trace_ids {
        let mut spawn_sequences = Vec::new();
        let mut spawn_outcomes = std::collections::BTreeSet::new();
        if let Some(spawn_summary) = spawn_summary {
            for flow in &spawn_summary.flows {
                if flow.request_trace_id.to_string() == *trace_id {
                    spawn_sequences.push(flow.seq);
                    if let Some(outcome) = &flow.outcome {
                        spawn_outcomes.insert(outcome.clone());
                    }
                }
            }
        }
        traces.push(CausalChainTraceSummaryJson {
            trace_id: trace_id.clone(),
            components: observed_components.clone(),
            spawn_sequences,
            spawn_outcomes: spawn_outcomes.into_iter().collect(),
        });
    }

    let mut spawn_sequences_missing_shared_trace = Vec::new();
    if let Some(spawn_summary) = spawn_summary {
        let shared_traces = common_trace_ids
            .iter()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>();
        for flow in &spawn_summary.flows {
            if flow.request_trace_id == 0 || shared_traces.is_empty() {
                continue;
            }
            if !shared_traces.contains(&flow.request_trace_id.to_string()) {
                spawn_sequences_missing_shared_trace.push(flow.seq);
            }
        }
    }

    if observed_components.len() >= 2
        && spawn_summary.is_some()
        && !common_trace_ids.is_empty()
        && traces.iter().all(|trace| trace.spawn_sequences.is_empty())
    {
        anyhow::bail!(
            "causal chain correlation missing spawn linkage shared_traces={}",
            common_trace_ids.join(",")
        );
    }

    let causal_chain_observed = spawn_sequences_missing_shared_trace.is_empty();
    Ok(CausalChainArtifactSummaryJson {
        schema_name: "kagiroi.serial_causal_chain_diagnostic.v1",
        schema_version: CAUSAL_CHAIN_SUMMARY_SCHEMA_VERSION_V1,
        role: SERIAL_DIAGNOSTIC_ROLE,
        diagnostic_status: if causal_chain_observed {
            "observed"
        } else {
            "failed"
        },
        acceptance_eligible: false,
        release_proof: false,
        acceptance_blocker: SERIAL_ACCEPTANCE_BLOCKER,
        causal_chain_observed,
        common_trace_ids,
        observed_components,
        spawn_sequences_missing_shared_trace,
        traces,
    })
}

pub fn verify_serial(
    input: &str,
    require: &[String],
    forbid: &[String],
    min_hits: usize,
    json_out: Option<&Path>,
) -> Result<()> {
    verify_serial_with_topology(
        input,
        require,
        forbid,
        min_hits,
        json_out,
        Path::new("gen/orch_topology.toml"),
    )
}

fn verify_serial_with_topology(
    input: &str,
    require: &[String],
    forbid: &[String],
    min_hits: usize,
    json_out: Option<&Path>,
    topology: &Path,
) -> Result<()> {
    println!("🔎 serial/text diagnostic observation: {}", input);
    println!(
        "diagnostic_fallback: role={} acceptance_eligible=false release_proof=false",
        SERIAL_DIAGNOSTIC_ROLE
    );
    ensure_generated_orch_topology_split_model(topology)?;
    let sanitized_input = sanitized_serial_read_path(Path::new(input))?;
    let input_path = sanitized_input.as_path();

    let mut f = std::fs::File::open(input_path).with_context(|| {
        format!(
            "{} が開けません。入力に指定した記録のパスと読み取り権限を確認してください",
            input_path.display()
        )
    })?;
    let mut s = String::new();
    f.read_to_string(&mut s)?;
    if s.trim().is_empty() {
        anyhow::bail!("{} が空です", input);
    }
    let bootchk_observed = s
        .lines()
        .any(|line| line.contains("[BOOTCHK]") && line.contains("result=ok"));

    let mut forbid_patterns = vec![
        "PANIC".to_string(),
        "PAGE FAULT".to_string(),
        "[ERROR]".to_string(),
        "[BOOTCHK][ERROR]".to_string(),
        "[FS] write err".to_string(),
        "[SCHED][HUD] telemetry version mismatch".to_string(),
    ];
    forbid_patterns.extend(forbid.iter().cloned());

    let mut require_patterns = vec![
        "Welcome to Kagiroi OS!".to_string(),
        "[DISPLAYOS] Starting".to_string(),
        "[DISPLAYOS] Init complete".to_string(),
        "Graphics framebuffer is ready".to_string(),
        "[GUI] present".to_string(),
        "[SCHED] yield_to".to_string(),
        "[SCHED][core".to_string(),
        "[TMR][core".to_string(),
        "[MOUSE]".to_string(),
        "[NS] assigned pid=".to_string(),
        "[NSCAP] pid=".to_string(),
        "[BOOTCHK] phase=".to_string(),
    ];
    require_patterns.extend(require.iter().cloned());

    let mut errors: Vec<(String, usize)> = Vec::new();
    let mut forbidden_checks: Vec<PatternMatchV1> = Vec::with_capacity(forbid_patterns.len());
    for p in &forbid_patterns {
        let c = s.matches(p).count();
        let matched = c > 0;
        if matched {
            errors.push((p.clone(), c));
        }
        forbidden_checks.push(PatternMatchV1 {
            pattern: p.clone(),
            match_count: c,
            matched,
        });
    }

    let mut hits = 0usize;
    let mut hit_list: Vec<(String, usize)> = Vec::new();
    let mut required_checks: Vec<PatternMatchV1> = Vec::with_capacity(require_patterns.len());
    for p in &require_patterns {
        let c = s.matches(p).count();
        let matched = c > 0;
        if matched {
            hits += 1;
            hit_list.push((p.clone(), c));
        }
        required_checks.push(PatternMatchV1 {
            pattern: p.clone(),
            match_count: c,
            matched,
        });
    }
    let mut missing_user: Vec<String> = Vec::new();
    for pattern in require {
        if !hit_list.iter().any(|(p, _)| p == pattern) {
            missing_user.push(pattern.clone());
        }
    }

    println!("―― serial diagnostic observation ――");
    let err_total: usize = errors.iter().map(|(_, c)| *c).sum();
    println!("禁止パターン検出件数: {}", err_total);
    for (p, c) in &errors {
        println!("  ❌ '{}' x{}", p, c);
    }
    if !missing_user.is_empty() {
        let joined = missing_user.join(", ");
        println!("ユーザー指定パターン未検出: {}", joined);
    }
    if !bootchk_observed {
        println!("必須パターン未検出: [BOOTCHK] result=ok");
    }
    println!("必須パターン命中数: {} / 要求 {}", hits, min_hits);
    for (p, c) in &hit_list {
        println!("  [observed] '{}' x{}", p, c);
    }

    let mut diagnostic_findings: Vec<String> = Vec::new();
    if !errors.is_empty() {
        diagnostic_findings.push("禁止パターンが検出されました".to_string());
    }
    if !missing_user.is_empty() {
        diagnostic_findings.push("ユーザー指定の必須パターンが不足しています".to_string());
    }
    if !bootchk_observed {
        diagnostic_findings.push("serial.log に BOOTCHK observation がありません".to_string());
    }
    if hits < min_hits {
        diagnostic_findings.push(format!(
            "必須パターンの命中が不足しています ({} < {})",
            hits, min_hits
        ));
    }

    if let Some(out_path) = json_out {
        let spawn_trace_summary = summarize_spawn_trace_flows(&s);
        if spawn_trace_summary
            .as_ref()
            .is_some_and(|summary| summary.diagnostic_status == "failed")
        {
            diagnostic_findings.push(
                "spawn trace diagnostic is incomplete, orphaned, mismatched, or invalid"
                    .to_string(),
            );
        }
        let observability_trace_summary = match summarize_observability_trace_artifacts(&s) {
            Ok(summary) => Some(summary),
            Err(err) => {
                diagnostic_findings.push(err.to_string());
                None
            }
        };
        let causal_chain_summary = observability_trace_summary.as_ref().and_then(|summary| {
            match summarize_causal_chain_artifacts(spawn_trace_summary.as_ref(), summary) {
                Ok(summary) => Some(summary),
                Err(err) => {
                    diagnostic_findings.push(err.to_string());
                    None
                }
            }
        });
        let diagnostic_status = if diagnostic_findings.is_empty() {
            "observed"
        } else {
            "failed"
        };
        let diagnostic = SerialTextDiagnosticV1 {
            schema_name: "kagiroi.serial_text_diagnostic.v1",
            schema_version: SERIAL_TEXT_DIAGNOSTIC_SCHEMA_VERSION_V1,
            role: SERIAL_DIAGNOSTIC_ROLE,
            diagnostic_posture: SERIAL_DIAGNOSTIC_POSTURE,
            diagnostic_status,
            acceptance_eligible: false,
            release_proof: false,
            acceptance_blocker: SERIAL_ACCEPTANCE_BLOCKER,
            diagnostic_findings: diagnostic_findings.clone(),
            input: input.to_string(),
            min_hits,
            hits,
            bootchk_observed,
            missing_user_patterns: missing_user,
            required_patterns: required_checks,
            forbidden_patterns: forbidden_checks,
        };
        write_serial_text_diagnostic_json(out_path, &diagnostic)?;
        if let Some(spawn_trace_summary) = spawn_trace_summary.as_ref() {
            let spawn_trace_path = spawn_trace_summary_path(out_path);
            write_spawn_trace_summary_json(&spawn_trace_path, spawn_trace_summary)?;
        }
        if let Some(observability_trace_summary) = observability_trace_summary.as_ref() {
            let observability_trace_path = observability_trace_summary_path(out_path);
            write_observability_trace_summary_json(
                &observability_trace_path,
                observability_trace_summary,
            )?;
        }
        if let Some(causal_chain_summary) = causal_chain_summary.as_ref() {
            let causal_chain_path = causal_chain_summary_path(out_path);
            write_causal_chain_summary_json(&causal_chain_path, causal_chain_summary)?;
        }
    }

    let diagnostic_status = if diagnostic_findings.is_empty() {
        "observed"
    } else {
        "failed"
    };
    println!(
        "[diagnostic] diagnostic_status={diagnostic_status} role={SERIAL_DIAGNOSTIC_ROLE} acceptance_eligible=false release_proof=false"
    );
    if diagnostic_findings.is_empty() {
        anyhow::bail!(SERIAL_ACCEPTANCE_BLOCKER);
    }
    anyhow::bail!(
        "{} / {}",
        diagnostic_findings.join(" / "),
        SERIAL_ACCEPTANCE_BLOCKER
    );
}

#[cfg(test)]
mod tests {
    use super::{
        contains_severe_error_token, is_benign_contextual_error_line, is_benign_error_line,
        is_benign_failed_line, summarize_spawn_trace_flows,
        validate_generated_orch_topology_split_model, verify_serial_with_topology,
    };
    use std::fs;

    fn assert_serial_diagnostic_boundary(value: &serde_json::Value) {
        assert_eq!(value["role"], "diagnostic_fallback");
        assert_eq!(value["acceptance_eligible"], false);
        assert_eq!(value["release_proof"], false);
        assert!(matches!(
            value["diagnostic_status"].as_str(),
            Some("observed" | "failed")
        ));

        fn reject_pass_vocabulary(value: &serde_json::Value) {
            match value {
                serde_json::Value::Object(entries) => {
                    for (key, child) in entries {
                        if matches!(key.as_str(), "status" | "result" | "verdict") {
                            assert_ne!(child.as_str(), Some("pass"));
                        }
                        if key == "overall_pass" {
                            assert_ne!(child.as_bool(), Some(true));
                        }
                        reject_pass_vocabulary(child);
                    }
                }
                serde_json::Value::Array(entries) => {
                    for child in entries {
                        reject_pass_vocabulary(child);
                    }
                }
                _ => {}
            }
        }

        reject_pass_vocabulary(value);
    }

    fn verify_serial_test_fixture() -> tempfile::TempDir {
        let fixture = tempfile::tempdir().expect("private serial fixture");
        let topology_path = fixture.path().join("orch_topology.toml");
        fs::write(
            &topology_path,
            r#"
[[nodes]]
name = "display.core"
kind = "display"

[[nodes]]
name = "display.interactive"
kind = "display"

[[nodes.depends_on]]
node = "display.core"
state = "display.interactive"

[nodes.input_gate]
release_on = "display.interactive"

[[nodes]]
name = "wayland.session"
kind = "wayland"

[[nodes.depends_on]]
node = "display.interactive"
state = "display.interactive"

[[nodes]]
name = "network"
kind = "network"

[[nodes.depends_on]]
node = "wayland.session"
state = "wayland.window_ready"
"#,
        )
        .expect("write topology");
        fixture
    }

    #[test]
    fn verify_serial_fixtures_do_not_change_canonical_source_generation() {
        let repo = crate::env::workspace_context::test_source_root()
            .canonicalize()
            .expect("canonical repository");
        let generation = || {
            let output = std::process::Command::new(repo.join("out/broker/bin/kagiroi-broker"))
                .arg("--print-source-generation")
                .current_dir(&repo)
                .output()
                .expect("canonical source query");
            assert!(output.status.success(), "{:?}", output);
            let value: serde_json::Value =
                serde_json::from_slice(&output.stdout).expect("source query JSON");
            assert_eq!(value["schema"], "kagiroi.build_source_generation.v1");
            value["digest"].as_str().expect("source digest").to_owned()
        };
        let before = generation();
        let first = verify_serial_test_fixture();
        let second = verify_serial_test_fixture();
        for fixture in [&first, &second] {
            assert!(
                !fixture
                    .path()
                    .canonicalize()
                    .expect("canonical fixture")
                    .starts_with(&repo)
            );
        }
        assert_ne!(first.path(), second.path());
        let second_topology = second.path().join("orch_topology.toml");
        let preserved = fs::read(&second_topology).expect("second topology");
        assert_eq!(generation(), before, "live fixtures must not enter source");
        drop(first);
        assert_eq!(fs::read(&second_topology).unwrap(), preserved);
        assert_eq!(
            generation(),
            before,
            "one fixture drop must not alter source"
        );
        drop(second);
        assert_eq!(
            generation(),
            before,
            "fixture cleanup must not alter source"
        );
    }

    #[test]
    fn generated_orch_topology_split_model_accepts_split_nodes() {
        let ok = r#"
[[nodes]]
name = "display.core"
kind = "display"

[[nodes]]
name = "display.interactive"
kind = "display"

[[nodes.depends_on]]
node = "display.core"
state = "display.interactive"

[nodes.input_gate]
release_on = "display.interactive"

[[nodes]]
name = "wayland.session"
kind = "wayland"

[[nodes.depends_on]]
node = "display.interactive"
state = "display.interactive"

[[nodes]]
name = "network"
kind = "network"

[[nodes.depends_on]]
node = "wayland.session"
state = "wayland.window_ready"
"#;
        validate_generated_orch_topology_split_model(ok).unwrap();
    }

    #[test]
    fn generated_orch_topology_split_model_rejects_legacy_display_runtime() {
        let legacy = r#"
[[nodes]]
name = "display"
kind = "display"

[[nodes.depends_on]]
node = "display"
state = "runtime"
"#;
        assert!(validate_generated_orch_topology_split_model(legacy).is_err());
    }

    #[test]
    fn summarize_spawn_trace_flows_matches_request_push_and_complete() {
        let serial = "\
[ORCH][SPAWN] req push seq=7 trace_id=42 head=0 tail=1 fill=1 service=storage source=boot\n\
[ORCH][SPAWN] resp push seq=7 trace_id=42 status=0 pid=4102 caps=1\n\
[ORCH][SPAWN] resp ok seq=7 trace_id=42 status=0 pid=4102 service=storage source=boot\n";
        let summary = summarize_spawn_trace_flows(serial).expect("summary");
        assert_eq!(summary.request_count, 1);
        assert_eq!(summary.response_push_count, 1);
        assert_eq!(summary.response_complete_count, 1);
        assert_eq!(summary.matched_push_count, 1);
        assert_eq!(summary.matched_complete_count, 1);
        assert!(summary.trace_mismatch_push_seqs.is_empty());
        assert!(summary.trace_mismatch_complete_seqs.is_empty());
        assert_eq!(summary.flows[0].service.as_deref(), Some("storage"));
        assert_eq!(summary.flows[0].source.as_deref(), Some("boot"));
        assert_eq!(summary.flows[0].outcome.as_deref(), Some("ok"));
        assert!(summary.bad_segment_seqs.is_empty());
        assert!(summary.flows[0].bad_segment.is_none());
    }

    #[test]
    fn summarize_spawn_trace_flows_captures_bad_segment_diagnostic() {
        let serial = "\
[ORCH][SPAWN] req push seq=9 trace_id=77 head=0 tail=1 fill=1 service=display source=boot\n\
[ORCH][SPAWN] seq=9 kex bad-segment idx=1 detail=file-range-out-of-bounds vaddr=0xc81e60 memsz=0x2f5ac8 filesz=0x2f5ac8 fileoff=0xa90000 perm=0x5 kind=1 align_log2=16 flags=0x0 reserved=0x0\n\
[ORCH][SPAWN] seq=9 kex parse err=BadSegment\n\
[ORCH][SPAWN] resp fail seq=9 trace_id=77 status=3 pid=0 service=display source=boot\n";
        let summary = summarize_spawn_trace_flows(serial).expect("summary");
        assert_eq!(
            summary.schema_name,
            "kagiroi.serial_spawn_trace_diagnostic.v2"
        );
        assert_eq!(summary.schema_version, 2);
        assert_eq!(summary.role, "diagnostic_fallback");
        assert!(!summary.acceptance_eligible);
        assert!(!summary.release_proof);
        assert_eq!(summary.bad_segment_seqs, vec![9]);
        assert_eq!(summary.flows.len(), 1);
        let diag = summary.flows[0]
            .bad_segment
            .as_ref()
            .expect("bad segment diagnostic");
        assert_eq!(diag.detail, "file-range-out-of-bounds");
        assert_eq!(diag.index, Some(1));
        assert_eq!(diag.vaddr.as_deref(), Some("0xc81e60"));
        assert_eq!(diag.fileoff.as_deref(), Some("0xa90000"));
        assert_eq!(summary.flows[0].outcome.as_deref(), Some("fail"));
    }

    #[test]
    fn benign_failed_line_detection() {
        assert!(is_benign_failed_line("[DIAG] verify failed=0"));
        assert!(!is_benign_failed_line("[DEVICE] backend init failed"));
        assert!(!is_benign_failed_line("[NET] udp socket demo recv failed"));
    }

    #[test]
    fn benign_error_line_detection() {
        assert!(is_benign_error_line(
            "[STORAGEOS] select_runtime failed ns=0 runtimes=0 contexts=0 devices=0"
        ));
        assert!(is_benign_error_line(
            "[STORAGEOS] completion error seq=1 token=0x1 err=NotFound"
        ));
        assert!(!is_benign_error_line("[BOOTCHK][ERROR] ring"));
    }

    #[test]
    fn severe_error_token_ignores_ioerror_word_fragment() {
        assert!(contains_severe_error_token("[BOOTCHK][ERROR] ring"));
        assert!(contains_severe_error_token(
            "[STORAGEOS] completion error seq=1 token=0x1 err=IOError"
        ));
        assert!(!contains_severe_error_token(
            "[STORAGEOS][INFO] handle_queue_work transient seq=1 err=IOError"
        ));
    }

    #[test]
    fn benign_contextual_error_line_detection() {
        assert!(is_benign_contextual_error_line(
            Some("[STORAGEOS][INFO] handle_queue_work transient seq=1 err=IOError"),
            "[STORAGEOS] completion error seq=1 token=0x1 err=IOError"
        ));
        assert!(!is_benign_contextual_error_line(
            None,
            "[STORAGEOS] completion error seq=1 token=0x1 err=IOError"
        ));
        assert!(!is_benign_contextual_error_line(
            Some("[STORAGEOS][INFO] unrelated"),
            "[STORAGEOS] completion error seq=1 token=0x1 err=IOError"
        ));
    }

    #[test]
    fn desktop_serial_summary_keeps_the_raw_bytes_after_invalid_utf8() {
        let fixture = tempfile::tempdir().unwrap();
        let path = fixture.path().join("serial.log");
        let bytes = b"before\r\n\xff\xfe\n[PANIC] after damaged bytes\n";
        fs::write(&path, bytes).unwrap();
        super::summarize_serial_log(&path, false).unwrap();
        assert_eq!(fs::read(path).unwrap(), bytes);
    }

    #[test]
    fn verify_serial_uses_sanitized_sidecar_without_mutating_source_log() {
        let fixture = verify_serial_test_fixture();
        let input_path = fixture.path().join("serial-raw.log");
        let original = b"[BOOTCHK] result=ok\0\n[ORCH][SPAWN] transport init ok\n";
        fs::write(&input_path, original).expect("write raw serial");
        let err = verify_serial_with_topology(
            input_path.to_str().expect("utf8 path"),
            &[],
            &[],
            0,
            None,
            &fixture.path().join("orch_topology.toml"),
        )
        .expect_err("verify surface must reject serial-only closure");
        assert!(err.to_string().contains("cannot satisfy a verify"));

        assert_eq!(fs::read(&input_path).expect("read source"), original);
        let sidecar = crate::qemu::run::sanitized_serial_read_path(&input_path)
            .expect("sidecar path after verify");
        assert_ne!(sidecar, input_path);
        assert_eq!(
            fs::read(sidecar).expect("read sidecar"),
            b"[BOOTCHK] result=ok\n[ORCH][SPAWN] transport init ok\n"
        );
    }

    #[test]
    fn verify_serial_json_is_diagnostic_fallback_not_acceptance_or_release_proof() {
        let fixture = verify_serial_test_fixture();
        let input_path = fixture.path().join("serial-diagnostic.log");
        let json_path = fixture.path().join("serial-diagnostic.json");
        fs::write(
            &input_path,
            "\
[BOOTCHK] result=ok
[ORCH][SPAWN] req push seq=7 trace_id=42 head=0 tail=1 fill=1 service=storage source=boot
[ORCH][SPAWN] resp push seq=7 trace_id=42 status=0 pid=4102 caps=1
[ORCH][SPAWN] resp ok seq=7 trace_id=42 status=0 pid=4102 service=storage source=boot
[PROC][IPC] shared ready pid=4102 uva=0x1000 pfn=0x2000 trace=0x0000002a req=0x0000000000000007 status=0
[NET][sock] recv(v1) slot=2 opcode=1 req_id=77 trace_id=42 sock_id=3 local_port=8080 dst_port=80 payload_len=16
[OPS] handle_exec enter req_id=abc trace_id=42
[OPS][TRACE] send_result_about_to_send lane=exec req_id=abc trace_id=42 status=ok errno=0 flags=0 bytes=64
",
        )
        .expect("write serial");

        let err = verify_serial_with_topology(
            input_path.to_str().expect("utf8 input path"),
            &[],
            &[],
            0,
            Some(json_path.as_path()),
            &fixture.path().join("orch_topology.toml"),
        )
        .expect_err("matched serial text must not close a verify surface");
        assert!(err.to_string().contains("cannot satisfy a verify"));

        let report: serde_json::Value =
            serde_json::from_slice(&fs::read(&json_path).expect("read json")).expect("parse json");
        assert_serial_diagnostic_boundary(&report);
        assert_eq!(report["schema_name"], "kagiroi.serial_text_diagnostic.v1");
        assert_eq!(report["diagnostic_status"], "observed");
        assert_eq!(
            report["diagnostic_posture"],
            "serial/text observation is compatibility diagnostic fallback only"
        );
        assert!(report.get("status").is_none());

        for sidecar in [
            super::spawn_trace_summary_path(&json_path),
            super::observability_trace_summary_path(&json_path),
            super::causal_chain_summary_path(&json_path),
        ] {
            let sidecar_report: serde_json::Value =
                serde_json::from_slice(&fs::read(&sidecar).unwrap_or_else(|err| {
                    panic!("read diagnostic sidecar {}: {err}", sidecar.display())
                }))
                .unwrap_or_else(|err| {
                    panic!("parse diagnostic sidecar {}: {err}", sidecar.display())
                });
            assert_serial_diagnostic_boundary(&sidecar_report);
        }
    }
}
