use crate::qemu::qmp::{QmpConnection, TimedAction, TimedActionKind};
use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;

const DEFAULT_SERIAL_PIPE_COMMAND_MAX_BYTES: usize = 96;
const DEFAULT_SERIAL_PIPE_PACED_BYTE_DELAY_MS: u64 = 20;

fn serial_pipe_command_max_bytes() -> usize {
    std::env::var("KAGIROI_SERIAL_PIPE_COMMAND_MAX_BYTES")
        .ok()
        .and_then(|raw| raw.trim().parse::<usize>().ok())
        .unwrap_or(DEFAULT_SERIAL_PIPE_COMMAND_MAX_BYTES)
}

fn serial_pipe_payload_within_command_limit(command: &str, limit: usize) -> bool {
    command.as_bytes().len().saturating_add(2) <= limit
}

fn serial_pipe_payload_requires_pacing(command: &str, limit: usize) -> bool {
    !serial_pipe_payload_within_command_limit(command, limit)
}

fn serial_pipe_paced_byte_delay() -> Duration {
    Duration::from_millis(
        std::env::var("KAGIROI_SERIAL_PIPE_PACED_BYTE_DELAY_MS")
            .ok()
            .and_then(|raw| raw.trim().parse::<u64>().ok())
            .unwrap_or(DEFAULT_SERIAL_PIPE_PACED_BYTE_DELAY_MS),
    )
}

fn command_ack_settle_delay(command: &str) -> Duration {
    if let Some(ms) = std::env::var("KAGIROI_AUTOSCRIPT_ACK_SETTLE_MS")
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
    {
        return Duration::from_millis(ms);
    }
    let tok0 = command.split_whitespace().next().unwrap_or_default();
    if tok0 == "spawn" || tok0 == "spawn-elf-path" {
        Duration::from_millis(3_000)
    } else {
        Duration::from_millis(500)
    }
}

fn write_serial_pipe_payload_paced(
    stream: &mut File,
    payload: &[u8],
    byte_delay: Duration,
) -> std::io::Result<()> {
    for byte in payload {
        stream.write_all(core::slice::from_ref(byte))?;
        stream.flush()?;
        if !byte_delay.is_zero() {
            std::thread::sleep(byte_delay);
        }
    }
    Ok(())
}

fn serial_watch_targets(fifo_log: &Arc<Mutex<Option<PathBuf>>>) -> Vec<PathBuf> {
    let mut targets = vec![PathBuf::from("serial.log")];
    if let Ok(guard) = fifo_log.lock() {
        if let Some(path) = guard.as_ref() {
            targets.push(path.clone());
        }
    }
    targets
}

// Diagnostic serial observation only; this is never an acceptance verifier.
// Each cursor owns a bounded suffix from its own file, after its initial fence.
struct SerialWatchFile {
    path: PathBuf,
    offset: u64,
    suffix: Vec<u8>,
    #[cfg(unix)]
    identity: Option<(u64, u64)>,
}

impl SerialWatchFile {
    fn new(path: PathBuf, seed_existing_at_end: bool) -> Self {
        let metadata = fs::metadata(&path).ok();
        Self {
            path,
            offset: if seed_existing_at_end {
                metadata.as_ref().map_or(0, fs::Metadata::len)
            } else {
                0
            },
            suffix: Vec::new(),
            #[cfg(unix)]
            identity: metadata.as_ref().map(serial_file_identity),
        }
    }
}

#[cfg(unix)]
fn serial_file_identity(metadata: &fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (metadata.dev(), metadata.ino())
}

fn refresh_serial_watch_files(
    files: &mut Vec<SerialWatchFile>,
    fifo_log: &Arc<Mutex<Option<PathBuf>>>,
    seed_existing_at_end: bool,
    log_label: Option<&str>,
) {
    for path in serial_watch_targets(fifo_log) {
        if files.iter().any(|existing| existing.path == path) {
            continue;
        }
        let watch = SerialWatchFile::new(path, seed_existing_at_end);
        if let Some(label) = log_label {
            println!(
                "📡 {}: serial監視対象追加 -> {} (offset={})",
                label,
                watch.path.display(),
                watch.offset
            );
        }
        files.push(watch);
    }
}

fn parse_fb_base_from_line(line: &str) -> Option<u64> {
    if !line.contains("[DISPLAYOS][FB] fb_info") {
        return None;
    }
    let pos = line.find("base_pfn=")?;
    let rest = &line[pos + "base_pfn=".len()..];
    let token = rest.split_whitespace().next()?.trim();
    let token = token
        .strip_prefix("0x")
        .or_else(|| token.strip_prefix("0X"))
        .unwrap_or(token);
    let pfn = u64::from_str_radix(token, 16).ok()?;
    Some(pfn << 12)
}

fn detect_fb_base_from_logs(fifo_log: &Arc<Mutex<Option<PathBuf>>>) -> Option<u64> {
    for path in serial_watch_targets(fifo_log) {
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        for line in content.lines().rev() {
            if let Some(base) = parse_fb_base_from_line(line) {
                return Some(base);
            }
        }
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ArtifactStreamHostCapturePage {
    index: usize,
    pa: u64,
    bytes: usize,
}

fn artifact_stream_host_capture_plan_from_control_json(
    text: &str,
) -> Result<(usize, Vec<ArtifactStreamHostCapturePage>)> {
    artifact_stream_host_capture_plan_from_control_json_with_prefix(text, "shared_record_ring")
}

fn artifact_stream_host_capture_plan_from_control_json_with_prefix(
    text: &str,
    prefix: &str,
) -> Result<(usize, Vec<ArtifactStreamHostCapturePage>)> {
    const PAGE_SIZE: usize = 4096;
    let value: Value = serde_json::from_str(text).context("ArtifactStream control JSON parse")?;
    let payload = find_artifact_stream_control_payload(&value)
        .ok_or_else(|| anyhow!("ArtifactStream control payload not found"))?;
    let host_visible_key = format!("{prefix}_host_visible");
    if payload
        .get(host_visible_key.as_str())
        .and_then(Value::as_bool)
        != Some(true)
    {
        bail!("ArtifactStream {prefix} is not host visible");
    }
    let len_key = format!("{prefix}_len");
    let len = payload
        .get(len_key.as_str())
        .and_then(Value::as_u64)
        .ok_or_else(|| anyhow!("{len_key} missing"))? as usize;
    if len == 0 {
        bail!("{len_key} is zero");
    }
    let pages_key = format!("{prefix}_physical_pages");
    let pages = payload
        .get(pages_key.as_str())
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("{pages_key} missing"))?;
    let mut plan = Vec::new();
    for page in pages {
        let index = page
            .get("index")
            .and_then(Value::as_u64)
            .ok_or_else(|| anyhow!("physical page index missing"))? as usize;
        let pa_text = page
            .get("pa")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("physical page pa missing"))?;
        let pa = parse_hex_or_dec_u64(pa_text)?;
        if pa == 0 {
            bail!("physical page pa is zero at index={index}");
        }
        let offset = index
            .checked_mul(PAGE_SIZE)
            .ok_or_else(|| anyhow!("physical page index overflow"))?;
        if offset >= len {
            continue;
        }
        let bytes = page
            .get("bytes")
            .and_then(Value::as_u64)
            .map(|bytes| bytes as usize)
            .unwrap_or(PAGE_SIZE)
            .min(len - offset);
        if bytes == 0 {
            continue;
        }
        plan.push(ArtifactStreamHostCapturePage { index, pa, bytes });
    }
    if plan.is_empty() {
        bail!("ArtifactStream host capture plan is empty");
    }
    plan.sort_by_key(|page| page.index);
    Ok((len, plan))
}

fn find_artifact_stream_control_payload(value: &Value) -> Option<&serde_json::Map<String, Value>> {
    match value {
        Value::Object(map) => {
            if map.get("schema").and_then(Value::as_str)
                == Some("kagiroi.xchan2.artifact_stream.control.v1")
            {
                return Some(map);
            }
            map.values().find_map(find_artifact_stream_control_payload)
        }
        Value::Array(values) => values.iter().find_map(find_artifact_stream_control_payload),
        _ => None,
    }
}

fn parse_hex_or_dec_u64(raw: &str) -> Result<u64> {
    let trimmed = raw.trim();
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        return u64::from_str_radix(hex, 16)
            .with_context(|| format!("hex u64 parse failed: {raw}"));
    }
    trimmed
        .parse::<u64>()
        .with_context(|| format!("u64 parse failed: {raw}"))
}

fn artifact_stream_pmemsave_temp_path(out: &Path, index: usize) -> PathBuf {
    let name = out
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("artifact-stream-records.bin");
    out.with_file_name(format!("{name}.page-{index:03}.raw"))
}

fn artifact_stream_pmemsave_from_control(conn: &mut QmpConnection, rest: &str) -> Result<()> {
    let mut parts = rest.split_whitespace();
    let control = parts
        .next()
        .ok_or_else(|| anyhow!("artifact-stream-pmemsave control JSON path missing"))?;
    let out = parts
        .next()
        .ok_or_else(|| anyhow!("artifact-stream-pmemsave output path missing"))?;
    let ring_prefix = parts.next().unwrap_or("shared_record_ring");
    if parts.next().is_some() {
        bail!("artifact-stream-pmemsave accepts 2 args plus optional ring prefix");
    }
    let control_path = PathBuf::from(control.trim_matches('"'));
    let out_path = PathBuf::from(out.trim_matches('"'));
    let text = fs::read_to_string(&control_path).with_context(|| {
        format!(
            "ArtifactStream control JSON read failed: {}",
            control_path.display()
        )
    })?;
    let (len, plan) = if ring_prefix == "shared_record_ring" {
        artifact_stream_host_capture_plan_from_control_json(&text)?
    } else {
        artifact_stream_host_capture_plan_from_control_json_with_prefix(&text, ring_prefix)?
    };
    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent).with_context(|| {
            format!(
                "ArtifactStream capture dir create failed: {}",
                parent.display()
            )
        })?;
    }
    let mut snapshot = vec![0u8; len];
    for page in plan {
        let tmp = artifact_stream_pmemsave_temp_path(&out_path, page.index);
        let hmp = format!(
            "pmemsave 0x{:016X} {} \"{}\"",
            page.pa,
            page.bytes,
            tmp.display()
        );
        println!("💾 artifact-stream-pmemsave: {}", hmp);
        let response = conn.hmp_command(&hmp)?;
        if let Some(err) = response.get("error") {
            bail!(
                "ArtifactStream pmemsave page {} failed: {}",
                page.index,
                err
            );
        }
        let bytes = fs::read(&tmp).with_context(|| {
            format!(
                "ArtifactStream pmemsave page read failed: {}",
                tmp.display()
            )
        })?;
        if bytes.len() < page.bytes {
            bail!(
                "ArtifactStream pmemsave page too short index={} got={} expected={}",
                page.index,
                bytes.len(),
                page.bytes
            );
        }
        let offset = page.index * 4096;
        snapshot[offset..offset + page.bytes].copy_from_slice(&bytes[..page.bytes]);
        let _ = fs::remove_file(&tmp);
    }
    fs::write(&out_path, snapshot).with_context(|| {
        format!(
            "ArtifactStream host capture write failed: {}",
            out_path.display()
        )
    })?;
    println!(
        "💾 artifact-stream-pmemsave: wrote {} bytes -> {}",
        len,
        out_path.display()
    );
    Ok(())
}

fn artifact_stream_ram_backend_capture_from_control(rest: &str) -> Result<()> {
    let mut parts = rest.split_whitespace();
    let control = parts
        .next()
        .ok_or_else(|| anyhow!("artifact-stream-ram-backend-capture control JSON path missing"))?;
    let backend = parts
        .next()
        .ok_or_else(|| anyhow!("artifact-stream-ram-backend-capture backend path missing"))?;
    let out = parts
        .next()
        .ok_or_else(|| anyhow!("artifact-stream-ram-backend-capture output path missing"))?;
    let guest_ram_base = parts
        .next()
        .ok_or_else(|| anyhow!("artifact-stream-ram-backend-capture guest RAM base missing"))
        .and_then(parse_hex_or_dec_u64)?;
    let ring_prefix = parts.next().unwrap_or("shared_record_ring");
    if parts.next().is_some() {
        bail!("artifact-stream-ram-backend-capture accepts 4 args plus optional ring prefix");
    }
    let control_path = PathBuf::from(control.trim_matches('"'));
    let backend_path = PathBuf::from(backend.trim_matches('"'));
    let out_path = PathBuf::from(out.trim_matches('"'));
    let text = fs::read_to_string(&control_path).with_context(|| {
        format!(
            "ArtifactStream control JSON read failed: {}",
            control_path.display()
        )
    })?;
    let (len, plan) = if ring_prefix == "shared_record_ring" {
        artifact_stream_host_capture_plan_from_control_json(&text)?
    } else {
        artifact_stream_host_capture_plan_from_control_json_with_prefix(&text, ring_prefix)?
    };
    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent).with_context(|| {
            format!(
                "ArtifactStream RAM backend capture dir create failed: {}",
                parent.display()
            )
        })?;
    }
    let mut backend_file = File::open(&backend_path).with_context(|| {
        format!(
            "ArtifactStream RAM backend open failed: {}",
            backend_path.display()
        )
    })?;
    let backend_len = backend_file
        .metadata()
        .with_context(|| {
            format!(
                "ArtifactStream RAM backend metadata failed: {}",
                backend_path.display()
            )
        })?
        .len();
    let mut snapshot = vec![0u8; len];
    for page in plan {
        let file_offset = page.pa.checked_sub(guest_ram_base).ok_or_else(|| {
            anyhow!(
                "ArtifactStream physical page below guest RAM base: pa=0x{:x} base=0x{:x}",
                page.pa,
                guest_ram_base
            )
        })?;
        let end = file_offset
            .checked_add(page.bytes as u64)
            .ok_or_else(|| anyhow!("ArtifactStream RAM backend offset overflow"))?;
        if end > backend_len {
            bail!(
                "ArtifactStream RAM backend too short for page index={} offset=0x{:x} bytes={} len={}",
                page.index,
                file_offset,
                page.bytes,
                backend_len
            );
        }
        let offset = page.index * 4096;
        backend_file.seek(SeekFrom::Start(file_offset))?;
        backend_file.read_exact(&mut snapshot[offset..offset + page.bytes])?;
    }
    fs::write(&out_path, snapshot).with_context(|| {
        format!(
            "ArtifactStream RAM backend snapshot write failed: {}",
            out_path.display()
        )
    })?;
    println!(
        "💾 artifact-stream-ram-backend-capture: wrote {} bytes -> {}",
        len,
        out_path.display()
    );
    Ok(())
}

fn scan_serial_watch_files<'a>(
    files: &mut [SerialWatchFile],
    patterns: &[&'a str],
) -> Result<Option<&'a str>> {
    let suffix_limit = patterns.iter().map(|p| p.len()).max().unwrap_or(0);
    if suffix_limit == 0 {
        return Ok(None);
    }
    for watch in files.iter_mut() {
        let mut file = match File::open(&watch.path) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err).context("serial watch open"),
        };
        let metadata = file.metadata().context("serial watch metadata")?;
        #[cfg(unix)]
        {
            let identity = serial_file_identity(&metadata);
            if watch.identity.is_some_and(|previous| previous != identity) {
                bail!("serial watch source replaced: {}", watch.path.display());
            }
            watch.identity = Some(identity);
        }
        let len = metadata.len();
        if len < watch.offset {
            bail!("serial watch source truncated: {}", watch.path.display());
        }
        file.seek(SeekFrom::Start(watch.offset))
            .context("serial watch seek")?;
        let mut buf = [0u8; 16 * 1024];
        while watch.offset < len {
            let remaining = (len - watch.offset).min(buf.len() as u64) as usize;
            let count = file
                .read(&mut buf[..remaining])
                .context("serial watch read")?;
            if count == 0 {
                bail!(
                    "serial watch source shortened during read: {}",
                    watch.path.display()
                );
            }
            watch.offset += count as u64;
            let previous_bytes = watch.suffix.len();
            watch.suffix.extend_from_slice(&buf[..count]);
            let matched = patterns.iter().copied().find(|pattern| {
                !pattern.is_empty()
                    && watch
                        .suffix
                        .windows(pattern.len())
                        .enumerate()
                        .any(|(start, w)| {
                            start + pattern.len() > previous_bytes && w == pattern.as_bytes()
                        })
            });
            // Retain bytes, not lossy UTF-8: even a multibyte pattern can split.
            let keep = suffix_limit.saturating_sub(1).min(watch.suffix.len());
            watch.suffix.drain(..watch.suffix.len() - keep);
            if matched.is_some() {
                return Ok(matched);
            }
        }
    }
    Ok(None)
}

const CMD_ACK_TAIL_BYTES: u64 = 96 * 1024;
const CMD_ACK_TAIL_LIMIT: usize = 64;
const CMD_ACK_FILTER_PATTERNS: [&str; 5] = [
    "[KBTRACE]",
    "[FSDBG] key_enter",
    "[FSDBG] shell enter",
    "[FSDBG] shell command raw",
    "[PF][uart] rx received",
];

fn read_serial_tail(path: &PathBuf, bytes: u64) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let start = len.saturating_sub(bytes);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = String::new();
    file.read_to_string(&mut buf).ok()?;
    Some(buf)
}

fn filter_serial_lines(content: &str, patterns: &[&str], limit: usize) -> Vec<String> {
    let mut hits = Vec::new();
    for line in content.lines() {
        if patterns.iter().any(|p| line.contains(p)) {
            hits.push(line.trim_end().to_string());
        }
    }
    let keep = hits.len().saturating_sub(limit);
    hits.into_iter().skip(keep).collect()
}

fn serial_diag_targets(fifo_log: &Arc<Mutex<Option<PathBuf>>>) -> Vec<PathBuf> {
    serial_watch_targets(fifo_log)
}

fn append_cmd_ack_diag_line(
    fifo_log: &Arc<Mutex<Option<PathBuf>>>,
    command: &str,
    attempt: u32,
    attempts: u32,
    patterns: &str,
    snapshot_label: &str,
) {
    let command = command;
    let patterns = patterns;
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_else(|_| Duration::from_secs(0));
    let line = format!(
        "[DIAG] cmd-ack timeout command=\"{}\" attempt={}/{} patterns={} snapshot={} ts={}ms\n",
        command,
        attempt,
        attempts,
        patterns,
        snapshot_label,
        ts.as_millis()
    );
    for target in serial_diag_targets(fifo_log) {
        match OpenOptions::new().create(true).append(true).open(&target) {
            Ok(mut file) => {
                if let Err(err) = file.write_all(line.as_bytes()) {
                    println!(
                        "⚠️ cmd-ack diag: {} への書き込みに失敗 ({:#})",
                        target.display(),
                        err
                    );
                    continue;
                }
                if let Err(err) = file.flush() {
                    println!(
                        "⚠️ cmd-ack diag: {} flush 失敗 ({:#})",
                        target.display(),
                        err
                    );
                }
            }
            Err(err) => println!(
                "⚠️ cmd-ack diag: {} を開けません ({:#})",
                target.display(),
                err
            ),
        }
    }
}

fn dump_cmd_ack_failure_context(
    fifo_log: &Arc<Mutex<Option<PathBuf>>>,
    command: &str,
    ack_patterns: &[String],
) {
    println!("⚠️ cmd-ack: ack パターン未検出 -> {}", command);
    let targets = serial_diag_targets(fifo_log);
    for target in targets {
        let tail = read_serial_tail(&target, CMD_ACK_TAIL_BYTES);
        match tail {
            Some(content) => {
                println!("  ─ cmd-ack serial tail ({}) ─", target.display());
                let lines: Vec<_> = content.lines().collect();
                for line in lines
                    .iter()
                    .rev()
                    .take(10)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                {
                    println!("    {}", line);
                }
                let filtered =
                    filter_serial_lines(&content, &CMD_ACK_FILTER_PATTERNS, CMD_ACK_TAIL_LIMIT);
                if filtered.is_empty() {
                    println!("  (ログ末尾に一致行なし: {})", target.display());
                } else {
                    println!("  ─ recent serial lines ({}) ─", target.display());
                    for line in filtered {
                        println!("    {}", &line);
                    }
                }
            }
            None => println!(
                "  ⚠️ cmd-ack diag: {} を読み取れませんでした",
                target.display()
            ),
        }
    }
    println!(
        "   ack patterns: {}",
        ack_patterns
            .iter()
            .map(|s| format!("\"{}\"", s))
            .collect::<Vec<_>>()
            .join(" || ")
    );
}

fn sanitize_snapshot_label(command: &str, attempt: u32) -> String {
    let mut label = String::from("cmdfail-");
    let mut last_sep = true;
    for ch in command.chars() {
        if ch.is_ascii_alphanumeric() {
            label.push(ch.to_ascii_lowercase());
            last_sep = false;
        } else if !last_sep {
            label.push('_');
            last_sep = true;
        }
        if label.len() >= 40 {
            break;
        }
    }
    if label.ends_with('_') {
        label.pop();
    }
    if label.ends_with('-') {
        label.push('x');
    }
    label.push_str("-a");
    label.push_str(&attempt.to_string());
    label
}

fn send_backlog_diag_snapshot(
    label: &str,
    _ready_flag: &Arc<AtomicBool>,
    _pipe_prefix: &Option<PathBuf>,
    _pipe_state: &Arc<Mutex<Option<File>>>,
    conn: &mut QmpConnection,
) -> Result<()> {
    println!("📝 cmd-ack: backlog snapshot hotkey -> {}", label);
    conn.send_key_click("f9")?;
    match conn.hmp_command("sendkey f9") {
        Ok(resp) => println!("ℹ️ cmd-ack: HMP sendkey f9 resp={}", resp),
        Err(err) => println!("⚠️ cmd-ack: HMP sendkey f9 err={err}"),
    }
    Ok(())
}

fn shell_ready_wait_enabled() -> bool {
    std::env::var("KAGIROI_SHELL_READY_WAIT")
        .ok()
        .map(|v| {
            let v = v.trim().to_ascii_lowercase();
            !(v == "0" || v == "off" || v == "false" || v == "no")
        })
        .unwrap_or(true)
}

fn shell_ready_timeout() -> Duration {
    let secs = std::env::var("KAGIROI_SHELL_READY_TIMEOUT_SECS")
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(180);
    Duration::from_secs(secs)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellReadyFailureKind {
    MarkerNotObserved,
}

#[derive(Debug)]
pub struct ShellReadyFailure {
    kind: ShellReadyFailureKind,
    label: String,
    command_for_log: String,
}

impl ShellReadyFailure {
    pub(crate) fn new(kind: ShellReadyFailureKind, label: &str, command_for_log: &str) -> Self {
        Self {
            kind,
            label: label.to_string(),
            command_for_log: command_for_log.to_string(),
        }
    }

    #[cfg(test)]
    pub const fn reason(&self) -> &'static str {
        "shell_ready_failed"
    }
}

impl std::fmt::Display for ShellReadyFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let detail = match self.kind {
            ShellReadyFailureKind::MarkerNotObserved => {
                "shell ready marker未検出のため送信を中止します"
            }
        };
        write!(
            formatter,
            "{}: {} -> {}",
            self.label, detail, self.command_for_log
        )
    }
}

impl std::error::Error for ShellReadyFailure {}

// This prerequisite is diagnostic shell readiness only. It must never block
// the QEMU owner's event loop or grant guest/live acceptance.
fn poll_shell_ready_flag(
    ready_flag: &Arc<AtomicBool>,
    ready_failed: &Arc<AtomicBool>,
    label: &str,
    command: &str,
) -> Result<bool> {
    if ready_failed.load(Ordering::SeqCst) {
        return Err(anyhow::Error::new(ShellReadyFailure::new(
            ShellReadyFailureKind::MarkerNotObserved,
            label,
            command,
        )));
    }
    Ok(!shell_ready_wait_enabled() || ready_flag.load(Ordering::SeqCst))
}

fn require_shell_ready_flag(
    ready_flag: &Arc<AtomicBool>,
    ready_failed: &Arc<AtomicBool>,
    label: &str,
    command: &str,
) -> Result<()> {
    if poll_shell_ready_flag(ready_flag, ready_failed, label, command)? {
        return Ok(());
    }
    // A direct caller which skipped the scheduler's pre-effect gate must fail
    // before sending, rather than starting another synchronous readiness wait.
    Err(anyhow::Error::new(ShellReadyFailure::new(
        ShellReadyFailureKind::MarkerNotObserved,
        label,
        command,
    )))
}

fn send_serial_command(
    label: &str,
    trimmed: &str,
    ready_flag: &Arc<AtomicBool>,
    ready_failed: &Arc<AtomicBool>,
    pipe_prefix: &Option<PathBuf>,
    pipe_state: &Arc<Mutex<Option<File>>>,
    conn: &mut QmpConnection,
) -> Result<bool> {
    require_shell_ready_flag(ready_flag, ready_failed, label, trimmed)?;
    let command_for_log = trimmed;
    let force_qmp = std::env::var("KAGIROI_TIMED_SHELL_FORCE_QMP")
        .ok()
        .map(|v| {
            let v = v.trim().to_ascii_lowercase();
            v == "1" || v == "true" || v == "on" || v == "yes"
        })
        .unwrap_or(false);
    let mut payload = trimmed.to_string();
    payload.push('\r');
    payload.push('\n');
    println!("📝 {}: send -> {}", label, command_for_log);
    let mut pipe_delivered = false;
    let pipe_limit = serial_pipe_command_max_bytes();
    let paced_serial_pipe = serial_pipe_payload_requires_pacing(trimmed, pipe_limit);
    if paced_serial_pipe && pipe_prefix.is_some() && !force_qmp {
        println!(
            "ℹ️ {}: command bytes={} exceeds serial pipe command limit={} -> paced serial pipe delivery",
            label,
            payload.len(),
            pipe_limit
        );
    }
    if !force_qmp {
        if let Some(prefix) = pipe_prefix.as_ref() {
            let mut guard = pipe_state.lock().expect("serial pipe mutex poisoned");
            if guard.is_none() {
                let mut in_path = prefix.clone();
                in_path.set_extension("in");
                #[cfg(unix)]
                let open_result = OpenOptions::new()
                    .write(true)
                    .custom_flags(libc::O_NONBLOCK)
                    .open(&in_path);
                #[cfg(not(unix))]
                let open_result = OpenOptions::new().write(true).open(&in_path);

                match open_result {
                    Ok(file) => {
                        println!("📝 {}: pipe 接続開始 ({})", label, in_path.display());
                        *guard = Some(file);
                    }
                    Err(err) => {
                        #[cfg(unix)]
                        {
                            if err.raw_os_error() == Some(libc::ENXIO) {
                                println!(
                                    "ℹ️ {}: pipe reader 未接続のため QMP へフォールバックします ({})",
                                    label,
                                    in_path.display()
                                );
                            } else {
                                println!(
                                    "⚠️ {}: pipe オープン失敗 ({}): {}",
                                    label,
                                    in_path.display(),
                                    err
                                );
                            }
                        }
                        #[cfg(not(unix))]
                        {
                            println!(
                                "⚠️ {}: pipe オープン失敗 ({}): {}",
                                label,
                                in_path.display(),
                                err
                            );
                        }
                    }
                }
            }
            if let Some(stream) = guard.as_mut() {
                let write_result = if paced_serial_pipe {
                    write_serial_pipe_payload_paced(
                        stream,
                        payload.as_bytes(),
                        serial_pipe_paced_byte_delay(),
                    )
                } else {
                    stream
                        .write_all(payload.as_bytes())
                        .and_then(|_| stream.flush())
                };
                match write_result {
                    Ok(()) => {
                        println!(
                            "✅ {}: pipe 書き込み成功 bytes={} paced={} ({})",
                            label,
                            payload.len(),
                            paced_serial_pipe as u8,
                            command_for_log
                        );
                        pipe_delivered = true;
                    }
                    Err(err) => {
                        println!(
                            "⚠️ {}: pipe 書き込み失敗 ({}) -> {}",
                            label, err, command_for_log
                        );
                        *guard = None;
                    }
                }
            }
        }
    } else {
        println!(
            "📝 {}: KAGIROI_TIMED_SHELL_FORCE_QMP=1 により QMP 送信を強制",
            label
        );
    }
    let mut qmp_success = false;
    if force_qmp || !pipe_delivered {
        qmp_success = match conn.send_line_qcode(trimmed) {
            Ok(()) => {
                println!(
                    "✅ {}: QMP キーストローク送信成功 ({})",
                    label, command_for_log
                );
                true
            }
            Err(err) => {
                println!(
                    "⚠️ {}: QMP キーストローク送信失敗 ({}) -> {err}",
                    label, command_for_log
                );
                false
            }
        };
    }
    if !pipe_delivered && !qmp_success {
        println!(
            "⚠️ {}: 最終的に送信できませんでした ({})",
            label, command_for_log
        );
    }
    Ok(pipe_delivered || qmp_success)
}

fn send_shell_command(
    label: &str,
    command: &str,
    ready_flag: &Arc<AtomicBool>,
    ready_failed: &Arc<AtomicBool>,
    pipe_prefix: &Option<PathBuf>,
    pipe_state: &Arc<Mutex<Option<File>>>,
    conn: &mut QmpConnection,
) -> Result<()> {
    require_shell_ready_flag(ready_flag, ready_failed, label, command)?;
    let normalized = command.replace("\\r", "\r").replace("\\n", "\n");
    let mut lines: Vec<&str> = normalized
        .lines()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .collect();
    if lines.is_empty() {
        lines.push(normalized.trim());
    }

    let line_delay_ms = std::env::var("KAGIROI_QMP_LINE_DELAY_MS")
        .ok()
        .and_then(|raw| raw.parse::<u64>().ok())
        .unwrap_or(120);
    let line_delay = Duration::from_millis(line_delay_ms);

    for (idx, line) in lines.iter().enumerate() {
        println!(
            "📝 {}: send line {}/{} -> {}",
            label,
            idx + 1,
            lines.len(),
            line
        );
        if pipe_prefix.is_some() {
            if send_serial_command(
                label,
                line,
                ready_flag,
                ready_failed,
                pipe_prefix,
                pipe_state,
                conn,
            )? {
                if idx + 1 < lines.len() {
                    std::thread::sleep(line_delay);
                }
                continue;
            }
            println!(
                "⚠️ {}: serial 送信失敗のため QMP/HMP へフォールバックします ({})",
                label, line
            );
        }
        let mut sent = false;
        match conn.send_text_qcode(line) {
            Ok(()) => {
                if let Err(err) = conn.send_enter_qcode() {
                    println!("⚠️ {}: send_enter_qcode 失敗 ({err})", label);
                } else {
                    sent = true;
                    println!("✅ {}: send_text_qcode ok ({})", label, line);
                }
            }
            Err(err) => println!("⚠️ {}: send_text_qcode 失敗 ({err})", label),
        }
        if !sent {
            match conn.send_line_qcode(line) {
                Ok(()) => {
                    sent = true;
                    println!("✅ {}: send_line_qcode ok ({})", label, line);
                }
                Err(err) => {
                    println!("⚠️ {}: send_line_qcode 失敗 ({err})", label);
                }
            }
        }
        if !sent {
            match conn.send_text_hmp(line) {
                Ok(()) => println!("✅ {}: send_text_hmp ok ({})", label, line),
                Err(err) => {
                    println!("⚠️ {}: send_text_hmp 失敗 ({err})", label);
                    continue;
                }
            }
            match conn.hmp_command("sendkey ret") {
                Ok(resp) => {
                    println!("✅ {}: sendkey ret ok ({}) resp={}", label, line, resp)
                }
                Err(err) => println!("⚠️ {}: sendkey ret 失敗 ({err})", label),
            }
        }
        if idx + 1 < lines.len() {
            std::thread::sleep(line_delay);
        }
    }
    Ok(())
}

/// Build timed QMP/autoscript actions. Non-behavioral extraction from main.rs.
pub(crate) fn build_qmp_timed_actions(
    mut actions: Vec<(Duration, TimedActionKind)>,
    serial_pipe: Option<PathBuf>,
    serial_fifo_log: Arc<Mutex<Option<PathBuf>>>,
) -> Vec<TimedAction> {
    let need_shell_ready = actions.iter().any(|(_, action)| {
        matches!(
            action,
            TimedActionKind::Shell(_)
                | TimedActionKind::Serial(_)
                | TimedActionKind::CommandWithAck { .. }
        )
    });
    let has_shell_ready = actions
        .iter()
        .any(|(_, action)| matches!(action, TimedActionKind::WaitShellReady));
    if need_shell_ready && !has_shell_ready {
        actions.push((Duration::from_secs(0), TimedActionKind::WaitShellReady));
    }

    // The readiness observer must precede a shell action at the same trigger,
    // including an automatically inserted observer for a zero-delay command.
    actions.sort_by_key(|(delay, action)| {
        (*delay, !matches!(action, TimedActionKind::WaitShellReady))
    });
    let pipe_stream = Arc::new(Mutex::new(None::<File>));
    let shell_ready_flag = Arc::new(AtomicBool::new(false));
    let shell_ready_failed = Arc::new(AtomicBool::new(false));
    let shell_ready_started = Arc::new(AtomicBool::new(false));

    let mut timed = Vec::with_capacity(actions.len());
    for (delay, action) in actions {
        let requires_shell = matches!(
            &action,
            TimedActionKind::Shell(_)
                | TimedActionKind::Serial(_)
                | TimedActionKind::CommandWithAck { .. }
        );
        match action {
            TimedActionKind::WaitShellReady => {
                let markers = std::env::var("KAGIROI_SHELL_READY_MARKER")
                    .ok()
                    .and_then(|raw| {
                        let list: Vec<String> = raw
                            .split([';', '|'])
                            .map(|s| s.trim())
                            .filter(|s| !s.is_empty())
                            .map(|s| s.to_string())
                            .collect();
                        if list.is_empty() { None } else { Some(list) }
                    })
                    .unwrap_or_else(|| {
                        vec![
                            "[SHELL] shell ready".to_string(),
                            "[SHELL] input ready".to_string(),
                            "[SHELL] ready label=".to_string(),
                        ]
                    });
                let started = shell_ready_started.clone();
                let ready_flag = shell_ready_flag.clone();
                let ready_failed = shell_ready_failed.clone();
                let fifo_log = serial_fifo_log.clone();
                timed.push(TimedAction::new(
                    delay,
                    "wait shell ready".to_string(),
                    Box::new(move |_conn: &mut QmpConnection| -> Result<()> {
                        if started
                            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                            .is_ok()
                        {
                            let markers_clone = markers.clone();
                            let ready_flag = ready_flag.clone();
                            let ready_failed = ready_failed.clone();
                            let fifo_log = fifo_log.clone();
                            std::thread::spawn(move || {
                                let timeout = shell_ready_timeout();
                                let start = Instant::now();
                                let refresh_interval = Duration::from_millis(250);
                                let mut last_refresh = Instant::now() - refresh_interval;
                                let mut watch_files: Vec<SerialWatchFile> = Vec::new();
                                let marker_refs: Vec<&str> =
                                    markers_clone.iter().map(|s| s.as_str()).collect();
                                while start.elapsed() < timeout {
                                    if watch_files.is_empty()
                                        || last_refresh.elapsed() >= refresh_interval
                                    {
                                        last_refresh = Instant::now();
                                        refresh_serial_watch_files(
                                            &mut watch_files,
                                            &fifo_log,
                                            false,
                                            None,
                                        );
                                    }
                                    match scan_serial_watch_files(&mut watch_files, &marker_refs) {
                                        Ok(Some(found)) => {
                                            ready_flag.store(true, Ordering::SeqCst);
                                            println!(
                                                "🟢 timed-action: shell ready marker検出 ({})",
                                                found
                                            );
                                            return;
                                        }
                                        Ok(None) => {}
                                        Err(err) => println!(
                                            "⚠️ timed-action: shell ready marker scan失敗: {err:#}"
                                        ),
                                    }
                                    std::thread::sleep(Duration::from_millis(100));
                                }
                                let targets = watch_files
                                    .iter()
                                    .map(|watch| {
                                        format!("{}@{}", watch.path.display(), watch.offset)
                                    })
                                    .collect::<Vec<_>>()
                                    .join(", ");
                                println!(
                                    "⚠️ timed-action: shell ready marker未検出 timeout={}s (markers={} targets={})",
                                    timeout.as_secs(),
                                    markers_clone.join(" | "),
                                    targets
                                );
                                ready_failed.store(true, Ordering::SeqCst);
                            });
                        }
                        Ok(())
                    }),
                ));
            }
            TimedActionKind::Shell(cmd) => {
                let ready_flag = shell_ready_flag.clone();
                let ready_failed = shell_ready_failed.clone();
                let pipe_prefix = serial_pipe.clone();
                let pipe_state = pipe_stream.clone();
                let command = cmd.clone();
                let description = format!("shell {}", &command);
                timed.push(TimedAction::new(
                    delay,
                    description,
                    Box::new(move |conn: &mut QmpConnection| -> Result<()> {
                        send_shell_command(
                            "timed-shell",
                            &command,
                            &ready_flag,
                            &ready_failed,
                            &pipe_prefix,
                            &pipe_state,
                            conn,
                        )
                    }),
                ));
            }
            TimedActionKind::QmpExec { label, payload } => {
                let label_for_log = label.clone();
                let exec_name = payload
                    .get("execute")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let payload_arguments = payload.get("arguments").cloned();
                timed.push(TimedAction::new(
                    delay,
                    format!("qmp-exec {}", label_for_log),
                    Box::new(move |conn: &mut QmpConnection| -> Result<()> {
                        let Some(command_name) = exec_name.as_deref() else {
                            bail!(
                                "qmp-exec: execute フィールドが見つかりません (label={})",
                                label_for_log
                            );
                        };
                        println!(
                            "🛎️ qmp-exec: send -> {} (label={})",
                            command_name, label_for_log
                        );
                        let allow_missing = matches!(
                            command_name,
                            "query-kbd" | "query-input-devices" | "query-mice"
                        );
                        let response = if allow_missing {
                            conn.send_execute_with_response_allow_error(
                                command_name,
                                payload_arguments.clone(),
                                command_name,
                                Duration::from_secs(5),
                            )?
                        } else {
                            conn.send_execute_with_response(
                                command_name,
                                payload_arguments.clone(),
                                command_name,
                                Duration::from_secs(5),
                            )?
                        };
                        if let Some(err) = response.get("error") {
                            let class = err
                                .get("class")
                                .and_then(|v| v.as_str())
                                .unwrap_or("Unknown");
                            if allow_missing && class == "CommandNotFound" {
                                println!(
                                    "ℹ️ qmp-exec: {} unsupported (CommandNotFound)",
                                    command_name
                                );
                                return Ok(());
                            }
                            bail!("qmp-exec error ({}): {}", command_name, response);
                        }
                        println!("ℹ️ qmp-exec response ({}): {}", command_name, response);
                        Ok(())
                    }),
                ));
            }
            TimedActionKind::QmpScreendump {
                path,
                device,
                head,
                fallback_hmp,
            } => {
                let path = path.clone();
                let device = device.clone();
                timed.push(TimedAction::new(
                    delay,
                    format!("qmp-screendump {}", path.display()),
                    Box::new(move |conn: &mut QmpConnection| -> Result<()> {
                        let mut args = serde_json::Map::new();
                        let path_str = path.display().to_string();
                        args.insert("filename".to_string(), Value::String(path_str.clone()));
                        if let Some(dev) = device.as_ref() {
                            args.insert("device".to_string(), Value::String(dev.clone()));
                        }
                        if let Some(head_val) = head {
                            args.insert(
                                "head".to_string(),
                                Value::Number(serde_json::Number::from(head_val)),
                            );
                        }
                        let payload = Value::Object(args);
                        let response = conn.send_execute_with_response(
                            "screendump",
                            Some(payload),
                            "screendump",
                            Duration::from_secs(5),
                        );
                        match response {
                            Ok(resp) => {
                                println!("ℹ️ qmp-screendump response: {}", resp);
                                Ok(())
                            }
                            Err(err) => {
                                println!("⚠️ qmp-screendump 失敗: {err:#}");
                                if !fallback_hmp {
                                    return Err(err);
                                }
                                println!("↪️ HMP screendump にフォールバックします");
                                let hmp = format!("screendump {}", path_str);
                                let resp = conn.hmp_command(&hmp)?;
                                if let Some(err) = resp.get("error") {
                                    println!("⚠️ HMP error: {}", err);
                                }
                                Ok(())
                            }
                        }
                    }),
                ));
            }
            TimedActionKind::Serial(text) => {
                let pipe_prefix = serial_pipe.clone();
                let pipe_state = pipe_stream.clone();
                let ready_flag = shell_ready_flag.clone();
                let ready_failed = shell_ready_failed.clone();
                let trimmed = text.trim_end_matches(&['\r', '\n'][..]).to_string();
                let description = format!("serial {}", &trimmed);
                timed.push(TimedAction::new(
                    delay,
                    description,
                    Box::new(move |conn: &mut QmpConnection| -> Result<()> {
                        let _ = send_serial_command(
                            "timed-serial",
                            &trimmed,
                            &ready_flag,
                            &ready_failed,
                            &pipe_prefix,
                            &pipe_state,
                            conn,
                        )?;
                        Ok(())
                    }),
                ));
            }
            TimedActionKind::CommandWithAck {
                command,
                ack_patterns,
                ack_timeout,
                max_attempts,
                continue_on_failure,
            } => {
                let ready_flag = shell_ready_flag.clone();
                let ready_failed = shell_ready_failed.clone();
                let pipe_prefix = serial_pipe.clone();
                let pipe_state = pipe_stream.clone();
                let fifo_log = serial_fifo_log.clone();
                let trimmed = command.trim_end_matches(&['\r', '\n'][..]).to_string();
                let ack_patterns_list = if ack_patterns.is_empty() {
                    vec![format!("text=\"{}\"", trimmed)]
                } else {
                    ack_patterns
                };
                let ack_patterns_label = ack_patterns_list.join(" || ");
                let description = format!("cmd-ack {}", &trimmed);
                timed.push(TimedAction::new(
                    delay,
                    description,
                    Box::new(move |conn: &mut QmpConnection| -> Result<()> {
                        let command_for_log = &trimmed;
                        let attempts = max_attempts.max(1);
                        let wait_each = if ack_timeout.is_zero() {
                            Duration::from_secs(5)
                        } else {
                            ack_timeout
                        };
                        let refresh_interval = Duration::from_secs(1);
                        let mut watch_files: Vec<SerialWatchFile> = Vec::new();
                        let ack_refs: Vec<&str> = ack_patterns_list
                            .iter()
                            .map(|s| s.as_str())
                            .collect();
                        for attempt in 1..=attempts {
                            refresh_serial_watch_files(
                                &mut watch_files,
                                &fifo_log,
                                true,
                                Some("cmd-ack"),
                            );
                            let mut last_refresh = Instant::now();
                            println!(
                                "📝 cmd-ack: attempt {}/{} -> {}",
                                attempt, attempts, command_for_log
                            );
                            let delivered = send_serial_command(
                                "cmd-ack(serial)",
                                &trimmed,
                                &ready_flag,
                                &ready_failed,
                                &pipe_prefix,
                                &pipe_state,
                                conn,
                            )?;
                            if !delivered {
                                println!(
                                    "⚠️ cmd-ack: 送信経路不達の可能性があります ({})",
                                    command_for_log
                                );
                            }
                            let deadline = Instant::now()
                                .checked_add(wait_each)
                                .unwrap_or_else(|| Instant::now() + Duration::from_secs(1));
                            loop {
                                if watch_files.is_empty()
                                    || last_refresh.elapsed() >= refresh_interval
                                {
                                    last_refresh = Instant::now();
                                    refresh_serial_watch_files(
                                        &mut watch_files,
                                        &fifo_log,
                                        false,
                                        Some("cmd-ack"),
                                    );
                                }
                                if let Some(hit) =
                                    scan_serial_watch_files(&mut watch_files, &ack_refs)?
                                {
                                    println!(
                                        "🟢 cmd-ack: ack pattern検出 ({}) attempt={}/{}",
                                        hit,
                                        attempt,
                                        attempts
                                    );
                                    let settle = command_ack_settle_delay(&trimmed);
                                    if !settle.is_zero() {
                                        println!(
                                            "⏳ cmd-ack: post-ack settle {:?} command={}",
                                            settle, command_for_log
                                        );
                                        std::thread::sleep(settle);
                                    }
                                    return Ok(());
                                }
                                if Instant::now() >= deadline {
                                    println!(
                                "⌛ cmd-ack: ack pattern未検出 timeout={}s patterns={} attempt={}/{}",
                                wait_each.as_secs(),
                                ack_patterns_label,
                                attempt,
                                attempts
                            );
                            let diag_label = sanitize_snapshot_label(&trimmed, attempt);
                            append_cmd_ack_diag_line(
                                &fifo_log,
                                &trimmed,
                                attempt,
                                attempts,
                                &ack_patterns_label,
                                &diag_label,
                            );
                                if let Err(err) = send_backlog_diag_snapshot(
                                    &diag_label,
                                    &ready_flag,
                                    &pipe_prefix,
                                    &pipe_state,
                                    conn,
                                ) {
                                    println!(
                                        "⚠️ cmd-ack: backlog snapshot diag失敗 ({err:#})"
                                    );
                                }
                                    break;
                                }
                                std::thread::sleep(Duration::from_millis(200));
                            }
                        }
                        dump_cmd_ack_failure_context(
                            &fifo_log,
                            &trimmed,
                            &ack_patterns_list,
                        );
                        if continue_on_failure {
                            println!(
                                "⚠️ cmd-ack: pattern未検出のまま継続 command={} patterns={} attempts={}",
                                command_for_log, ack_patterns_label, attempts
                            );
                            return Ok(());
                        }
                        anyhow::bail!(
                            "command ack not detected after {} attempts (patterns={})",
                            attempts,
                            ack_patterns_label
                        );
                    }),
                ));
            }
            TimedActionKind::Hmp(cmd) => {
                let command = cmd.clone();
                let fifo_log = serial_fifo_log.clone();
                timed.push(TimedAction::new(
                    delay,
                    format!("hmp {}", command),
                    Box::new(move |conn: &mut QmpConnection| -> Result<()> {
                        if let Some(rest) =
                            command.strip_prefix("artifact-stream-ram-backend-capture ")
                        {
                            return artifact_stream_ram_backend_capture_from_control(rest);
                        }
                        if let Some(rest) = command.strip_prefix("artifact-stream-pmemsave ") {
                            return artifact_stream_pmemsave_from_control(conn, rest);
                        }
                        let effective = if let Some(rest) = command.strip_prefix("pmemsave-auto ") {
                            let mut parts = rest.splitn(2, ' ');
                            let bytes = parts.next().and_then(|v| v.trim().parse::<u64>().ok());
                            let raw_path = parts.next().map(|v| v.trim()).unwrap_or_default();
                            let path = raw_path.trim_matches('"');
                            if let Some(bytes) = bytes {
                                let base =
                                    detect_fb_base_from_logs(&fifo_log).unwrap_or(0x8000_0000);
                                println!(
                                    "💾 timed-action: pmemsave-auto resolved base=0x{base:016X}"
                                );
                                format!("pmemsave 0x{base:016X} {} \"{}\"", bytes, path)
                            } else {
                                println!(
                                    "⚠️ timed-action: pmemsave-auto の書式が不正です: {}",
                                    command
                                );
                                command.clone()
                            }
                        } else {
                            command.clone()
                        };
                        println!("🛎️ storage-cycle: HMP -> {}", effective);
                        let response = conn.hmp_command(&effective)?;
                        if let Some(err) = response.get("error") {
                            println!("⚠️ HMP error: {}", err);
                        }
                        Ok(())
                    }),
                ));
            }
        }
        if requires_shell {
            let ready = shell_ready_flag.clone();
            let failed = shell_ready_failed.clone();
            let timed_action = timed.last_mut().expect("one action built per input");
            let description = timed_action.description.clone();
            timed_action.require_readiness(Box::new(move || {
                poll_shell_ready_flag(&ready, &failed, "timed-action prerequisite", &description)
            }));
        }
    }

    println!(
        "📝 autoscript: build_qmp_timed_actions -> {} entries",
        timed.len()
    );
    timed
}

#[cfg(test)]
mod tests {
    use super::{
        SerialWatchFile, ShellReadyFailure, TimedActionKind,
        artifact_stream_host_capture_plan_from_control_json,
        artifact_stream_host_capture_plan_from_control_json_with_prefix,
        artifact_stream_ram_backend_capture_from_control, build_qmp_timed_actions,
        command_ack_settle_delay, refresh_serial_watch_files, require_shell_ready_flag,
        scan_serial_watch_files, serial_diag_targets, serial_pipe_payload_requires_pacing,
        serial_pipe_payload_within_command_limit,
    };
    use std::fs;
    use std::io::{Seek, SeekFrom, Write};
    use std::path::PathBuf;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|dur| dur.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "kagiroi-xtask-autoscript-{}-{}-{}",
            label,
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&dir).expect("temp dir create");
        dir
    }

    #[test]
    fn long_shell_command_uses_paced_serial_pipe_payload() {
        let short = "spawn agentworkspaceos_broker";
        let long = "spawn-elf-path /opt/kagiroi/codex/aarch64-unknown-linux-musl/bin/codex app_id=tech.kagiroi.codex codex_net=on exec --skip-git-repo-check --ignore-user-config --json ping";

        assert!(serial_pipe_payload_within_command_limit(short, 96));
        assert!(!serial_pipe_payload_within_command_limit(long, 96));
        assert!(!serial_pipe_payload_requires_pacing(short, 96));
        assert!(serial_pipe_payload_requires_pacing(long, 96));
    }

    #[test]
    fn spawn_command_ack_uses_longer_post_ack_settle() {
        assert!(
            command_ack_settle_delay("spawn agentworkspaceos_broker")
                > command_ack_settle_delay("route 0")
        );
        assert!(
            command_ack_settle_delay("spawn-elf-path /bin/tool")
                >= command_ack_settle_delay("spawn agentworkspaceos_broker")
        );
    }

    #[test]
    fn build_qmp_timed_actions_inserts_wait_shell_ready() {
        let actions = vec![(
            Duration::from_secs(2),
            TimedActionKind::Shell("echo".into()),
        )];
        let timed = build_qmp_timed_actions(actions, None, Arc::new(Mutex::new(None)));
        assert!(
            timed
                .iter()
                .any(|a| a.description.contains("wait shell ready"))
        );
    }

    #[test]
    fn build_qmp_timed_actions_adds_route0_when_serial_used() {
        let actions = vec![(
            Duration::from_secs(1),
            TimedActionKind::Serial("storage bootstrap".into()),
        )];
        let timed = build_qmp_timed_actions(actions, None, Arc::new(Mutex::new(None)));
        assert!(
            timed
                .iter()
                .any(|t| t.description.contains("serial storage bootstrap")),
            "serial action should be preserved"
        );
    }

    #[test]
    fn serial_diag_targets_uses_only_serial_log_without_fifo() {
        let fifo_log = Arc::new(Mutex::new(None));
        assert_eq!(
            serial_diag_targets(&fifo_log),
            vec![PathBuf::from("serial.log")]
        );
    }

    #[test]
    fn serial_diag_targets_includes_explicit_fifo_log() {
        let fifo_path = PathBuf::from("out/logs/serial.fifo-current.log");
        let fifo_log = Arc::new(Mutex::new(Some(fifo_path.clone())));
        assert_eq!(
            serial_diag_targets(&fifo_log),
            vec![PathBuf::from("serial.log"), fifo_path]
        );
    }

    #[test]
    fn serial_watch_scan_can_match_existing_backlog() -> anyhow::Result<()> {
        let dir = unique_temp_dir("ready-backlog");
        let serial = dir.join("serial.fifo-ready.log");
        fs::write(&serial, "[SHELL] ready label=prelude now_ms=10\n")?;

        let mut watch_files = vec![SerialWatchFile::new(serial, false)];
        let patterns = ["[SHELL] ready label="];

        assert_eq!(
            scan_serial_watch_files(&mut watch_files, &patterns)?,
            Some("[SHELL] ready label=")
        );
        Ok(())
    }

    #[test]
    fn serial_watch_scan_retains_ack_across_every_byte_boundary() -> anyhow::Result<()> {
        let dir = unique_temp_dir("ack-fragments");
        let serial = dir.join("serial.log");
        fs::write(&serial, b"")?;
        let mut watch_files = vec![SerialWatchFile::new(serial.clone(), false)];
        let pattern = "[SHELL] exec wayland args=";
        let mut writer = fs::OpenOptions::new().append(true).open(&serial)?;
        for (i, byte) in pattern.bytes().enumerate() {
            writer.write_all(&[byte])?;
            let hit = scan_serial_watch_files(&mut watch_files, &[pattern])?;
            assert_eq!(hit, (i + 1 == pattern.len()).then_some(pattern));
        }
        assert_eq!(scan_serial_watch_files(&mut watch_files, &[pattern])?, None);
        Ok(())
    }

    #[test]
    fn command_ack_watch_seed_captures_lines_appended_after_seed() -> anyhow::Result<()> {
        let dir = unique_temp_dir("ack-seed");
        let fifo = dir.join("serial.fifo-ack.log");
        fs::write(&fifo, "[SHELL] cmd tok0=route old\n")?;
        let fifo_log = Arc::new(Mutex::new(Some(fifo.clone())));
        let mut watch_files = Vec::new();

        refresh_serial_watch_files(&mut watch_files, &fifo_log, true, None);
        let old_len = fs::metadata(&fifo)?.len();
        let seeded = watch_files
            .iter()
            .find(|watch| watch.path == fifo)
            .map(|watch| watch.offset);
        assert_eq!(seeded, Some(old_len));

        fs::OpenOptions::new()
            .append(true)
            .open(&fifo)?
            .write_all(b"[SHELL] cmd tok0=route new\n")?;

        let patterns = ["[SHELL] cmd tok0=route new"];
        assert_eq!(
            scan_serial_watch_files(&mut watch_files, &patterns)?,
            Some("[SHELL] cmd tok0=route new")
        );
        Ok(())
    }

    #[test]
    fn serial_watch_never_joins_pre_seed_bytes_or_different_files() -> anyhow::Result<()> {
        let dir = unique_temp_dir("ack-isolation");
        let first = dir.join("first.log");
        let second = dir.join("second.log");
        fs::write(&first, b"ACK:")?;
        fs::write(&second, b"ready")?;
        let mut seeded = vec![SerialWatchFile::new(first.clone(), true)];
        fs::OpenOptions::new()
            .append(true)
            .open(&first)?
            .write_all(b"ready")?;
        assert_eq!(scan_serial_watch_files(&mut seeded, &["ACK:ready"])?, None);
        fs::write(&first, b"ACK:")?;
        let mut separate = vec![
            SerialWatchFile::new(first, false),
            SerialWatchFile::new(second, false),
        ];
        assert_eq!(
            scan_serial_watch_files(&mut separate, &["ACK:ready"])?,
            None
        );
        Ok(())
    }

    #[test]
    fn serial_watch_truncation_invalidates_partial_match() -> anyhow::Result<()> {
        let dir = unique_temp_dir("ack-truncate");
        let path = dir.join("serial.log");
        fs::write(&path, b"ACK:")?;
        let mut files = vec![SerialWatchFile::new(path.clone(), false)];
        assert_eq!(scan_serial_watch_files(&mut files, &["ACK:ready"])?, None);
        fs::write(path, b"ok")?;
        assert!(scan_serial_watch_files(&mut files, &["ACK:ready"]).is_err());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn serial_watch_replacement_invalidates_even_larger_file() -> anyhow::Result<()> {
        let dir = unique_temp_dir("ack-replace");
        let path = dir.join("serial.log");
        fs::write(&path, b"ACK:")?;
        let mut files = vec![SerialWatchFile::new(path.clone(), false)];
        assert_eq!(scan_serial_watch_files(&mut files, &["ACK:ready"])?, None);
        fs::rename(&path, dir.join("old.log"))?;
        fs::write(path, b"ACK:ready")?;
        assert!(scan_serial_watch_files(&mut files, &["ACK:ready"]).is_err());
        Ok(())
    }

    #[test]
    fn serial_watch_large_backlog_retains_only_bounded_suffix() -> anyhow::Result<()> {
        let dir = unique_temp_dir("ack-bounded");
        let path = dir.join("serial.log");
        fs::write(&path, vec![b'x'; 100_000])?;
        let mut files = vec![SerialWatchFile::new(path.clone(), false)];
        assert_eq!(scan_serial_watch_files(&mut files, &["ACK:ready"])?, None);
        assert_eq!(files[0].offset, 100_000);
        assert_eq!(files[0].suffix.len(), "ACK:ready".len() - 1);
        fs::OpenOptions::new()
            .append(true)
            .open(&path)?
            .write_all(b"ACK:ready")?;
        assert_eq!(
            scan_serial_watch_files(&mut files, &["ACK:ready"])?,
            Some("ACK:ready")
        );
        assert_eq!(scan_serial_watch_files(&mut files, &["ACK:ready"])?, None);
        Ok(())
    }

    #[test]
    fn serial_watch_does_not_replay_short_match_retained_for_long_pattern() -> anyhow::Result<()> {
        let dir = unique_temp_dir("ack-no-replay");
        let path = dir.join("serial.log");
        fs::write(&path, b"ok")?;
        let mut files = vec![SerialWatchFile::new(path.clone(), false)];
        let patterns = ["ok", "a much longer marker"];
        assert_eq!(scan_serial_watch_files(&mut files, &patterns)?, Some("ok"));
        fs::OpenOptions::new()
            .append(true)
            .open(&path)?
            .write_all(b"!")?;
        assert_eq!(scan_serial_watch_files(&mut files, &patterns)?, None);
        Ok(())
    }

    #[test]
    fn artifact_stream_host_capture_plan_reads_nested_control_payload() -> anyhow::Result<()> {
        let json = r#"{
          "outer": {
            "schema": "kagiroi.xchan2.artifact_stream.control.v1",
            "shared_record_ring_len": 6144,
            "shared_record_ring_host_visible": true,
            "shared_record_ring_physical_pages": [
              {"index": 1, "pa": "0x2000"},
              {"index": 0, "pa": "0x1000"}
            ]
          }
        }"#;

        let (len, pages) = artifact_stream_host_capture_plan_from_control_json(json)?;

        assert_eq!(len, 6144);
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].index, 0);
        assert_eq!(pages[0].pa, 0x1000);
        assert_eq!(pages[0].bytes, 4096);
        assert_eq!(pages[1].index, 1);
        assert_eq!(pages[1].pa, 0x2000);
        assert_eq!(pages[1].bytes, 2048);
        Ok(())
    }

    #[test]
    fn artifact_stream_host_capture_plan_rejects_non_visible_ring() {
        let json = r#"{
          "schema": "kagiroi.xchan2.artifact_stream.control.v1",
          "shared_record_ring_len": 4096,
          "shared_record_ring_host_visible": false,
          "shared_record_ring_physical_pages": [{"index": 0, "pa": "0x1000"}]
        }"#;

        let err = artifact_stream_host_capture_plan_from_control_json(json)
            .expect_err("non-visible ring must fail closed");

        assert!(err.to_string().contains("not host visible"));
    }

    #[test]
    fn artifact_stream_host_capture_plan_reads_ack_record_ring_prefix() -> anyhow::Result<()> {
        let json = r#"{
          "schema": "kagiroi.xchan2.artifact_stream.control.v1",
          "ack_record_ring_len": 4096,
          "ack_record_ring_host_visible": true,
          "ack_record_ring_physical_pages": [
            {"index": 0, "pa": "0x3000"}
          ]
        }"#;

        let (len, pages) = artifact_stream_host_capture_plan_from_control_json_with_prefix(
            json,
            "ack_record_ring",
        )?;

        assert_eq!(len, 4096);
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].index, 0);
        assert_eq!(pages[0].pa, 0x3000);
        assert_eq!(pages[0].bytes, 4096);
        Ok(())
    }

    #[test]
    fn artifact_stream_ram_backend_capture_reads_physical_pages() -> anyhow::Result<()> {
        let dir = unique_temp_dir("artifact-ram-capture");
        let control = dir.join("artifact-status.json");
        let backend = dir.join("artifact-stream-primary-ram.mem");
        let out = dir.join("artifact-stream-records.primary-ram.bin");
        let guest_base = 0x4000_0000u64;
        fs::write(
            &control,
            r#"{
              "schema": "kagiroi.xchan2.artifact_stream.control.v1",
              "shared_record_ring_len": 6144,
              "shared_record_ring_host_visible": true,
              "shared_record_ring_physical_pages": [
                {"index": 0, "pa": "0x40001000"},
                {"index": 1, "pa": "0x40002000"}
              ]
            }"#,
        )?;
        let mut backend_file = fs::File::create(&backend)?;
        backend_file.set_len(0x4000)?;
        backend_file.seek(SeekFrom::Start(0x1000))?;
        backend_file.write_all(&vec![0x11; 4096])?;
        backend_file.seek(SeekFrom::Start(0x2000))?;
        backend_file.write_all(&vec![0x22; 4096])?;

        artifact_stream_ram_backend_capture_from_control(&format!(
            "{} {} {} 0x{:x}",
            control.display(),
            backend.display(),
            out.display(),
            guest_base
        ))?;

        let snapshot = fs::read(&out)?;
        assert_eq!(snapshot.len(), 6144);
        assert!(snapshot[..4096].iter().all(|byte| *byte == 0x11));
        assert!(snapshot[4096..].iter().all(|byte| *byte == 0x22));
        Ok(())
    }

    #[test]
    fn zero_delay_shell_observer_precedes_its_dependent_action() {
        let timed = build_qmp_timed_actions(
            vec![(Duration::ZERO, TimedActionKind::Shell("route 0".into()))],
            None,
            Arc::new(Mutex::new(None)),
        );
        assert_eq!(timed.len(), 2);
        assert_eq!(timed[0].description, "wait shell ready");
        assert_eq!(timed[1].description, "shell route 0");
    }

    #[test]
    fn direct_unadmitted_shell_call_fails_without_waiting() {
        let _guard = crate::env::mutation::TestEnvLock::new()
            .lock()
            .expect("process environment lock");
        let previous = std::env::var_os("KAGIROI_SHELL_READY_WAIT");
        crate::env::mutation::set_var("KAGIROI_SHELL_READY_WAIT", "1");
        let ready = Arc::new(AtomicBool::new(false));
        let failed = Arc::new(AtomicBool::new(false));
        let started = Instant::now();
        let result = require_shell_ready_flag(&ready, &failed, "direct", "route 0");
        match previous {
            Some(value) => crate::env::mutation::set_var("KAGIROI_SHELL_READY_WAIT", value),
            None => crate::env::mutation::remove_var("KAGIROI_SHELL_READY_WAIT"),
        }
        assert!(result.is_err());
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn invalidated_readiness_cannot_be_revived_by_a_late_ready_flag() {
        let ready = Arc::new(AtomicBool::new(true));
        let failed = Arc::new(AtomicBool::new(true));
        assert!(super::poll_shell_ready_flag(&ready, &failed, "late", "route 0").is_err());
    }

    #[test]
    fn shell_ready_failure_refuses_command_without_extra_wait() {
        let ready = Arc::new(AtomicBool::new(false));
        let failed = Arc::new(AtomicBool::new(true));
        let start = Instant::now();

        let err = require_shell_ready_flag(&ready, &failed, "cmd-ack(serial)", "route 0")
            .expect_err("ready failure should stop command delivery");

        assert!(start.elapsed() < Duration::from_secs(1));
        let failure = err
            .downcast_ref::<ShellReadyFailure>()
            .expect("typed shell-ready failure");
        assert_eq!(failure.reason(), "shell_ready_failed");
        assert!(err.to_string().contains("送信を中止"));
    }
}
