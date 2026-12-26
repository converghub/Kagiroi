//! The repository-global build guard of `scripts/kagiroi_build_singleflight.sh`,
//! executed in process: the git-common `repository.lock` directory protocol
//! (same path, meta record and stale-owner rule, so bash and the binary
//! exclude each other), the unguarded-process scan and the
//! `kagiroi.build_singleflight.v1` evidence with bash's byte layout.

use crate::evidence;
use crate::fsio::{self, json_escape};
use crate::hostproc;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

const LOCK_ATTEMPTS: usize = 8;

/// The repository lock metadata: one `O_NOFOLLOW | O_NONBLOCK` open of a
/// regular file of this uid with one link, at most 64 KiB.
fn read_lock_meta(path: &Path) -> std::io::Result<Vec<u8>> {
    fsio::stable_read(path, 64 << 10, &[1], None)
}

/// `safe_name`: every byte outside `A-Za-z0-9_.-` becomes `_`.
pub fn safe_name(scope: &str) -> String {
    scope
        .bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-') {
                byte as char
            } else {
                '_'
            }
        })
        .collect()
}

/// Passthrough targets (`--artifact-dir` and the port options).
#[derive(Debug, Clone, Default)]
pub struct Targets {
    pub artifact_dir: String,
    pub remote_ops_port: String,
    pub hostfwd_udp: String,
    pub display: String,
    pub web_port: String,
}

/// One conflict object, already rendered.
pub type Conflict = String;

fn conflict(kind: &str, value: &str, pid: i64) -> Conflict {
    format!(
        "{{\"kind\":\"{}\",\"value\":\"{}\",\"pid\":{pid},\"command\":\"<redacted:process-argv>\",\"command_redacted\":true}}",
        json_escape(kind),
        json_escape(value)
    )
}

pub fn conflicts_json(conflicts: &[Conflict]) -> String {
    if conflicts.is_empty() {
        "[]".into()
    } else {
        format!("[{}]", conflicts.join(","))
    }
}

/// The process ids of rendered conflicts, each once.
pub fn conflict_pids(rendered: &str) -> Vec<i64> {
    let conflicts: Vec<serde_json::Value> = serde_json::from_str(rendered).unwrap_or_default();
    let mut pids: Vec<i64> = conflicts.iter().filter_map(|c| c["pid"].as_i64()).collect();
    pids.sort_unstable();
    pids.dedup();
    pids
}

/// The git-common lock and evidence paths of one singleflight invocation.
pub struct Guard {
    pub repo_root: PathBuf,
    pub scope: String,
    pub base_dir: PathBuf,
    pub lock_dir: PathBuf,
    pub lock_meta: PathBuf,
    /// Absolute reserved evidence path.
    pub evidence_path: PathBuf,
    /// `out/run/build-singleflight/<name>` as bash prints it.
    pub evidence_relative: String,
    token: String,
    pub acquired: bool,
    pub stale_removed: Option<i64>,
    pub failure_reason: String,
    pub failure_detail: String,
    pub failure_pid: i64,
}

impl Guard {
    /// `mkdir -p` of both roots and the evidence reservation.  `Err` is the
    /// singleflight exit code (73).
    pub fn prepare(repo_root: &Path, git_common_dir: &Path, scope: &str) -> Result<Guard, i32> {
        let base_dir = repo_root.join("out/run/build-singleflight");
        let lock_root = git_common_dir.join("kagiroi/build-singleflight");
        fsio::create_private_dirs(&base_dir).map_err(|_| 73)?;
        fsio::create_private_dirs(&lock_root).map_err(|_| 73)?;
        let timestamp = hostproc::utc_compact(hostproc::epoch_secs());
        let evidence_path = fsio::reserve_singleflight_evidence(
            &base_dir,
            &timestamp,
            &safe_name(scope),
            std::process::id(),
        )
        .map_err(|_| 73)?;
        let name = evidence_path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or(73)?
            .to_string();
        let token = hostproc::random_hex(32).ok_or(70)?;
        let lock_dir = lock_root.join("repository.lock");
        Ok(Guard {
            repo_root: repo_root.to_path_buf(),
            scope: scope.to_string(),
            lock_meta: lock_dir.join("meta.json"),
            lock_dir,
            base_dir,
            evidence_path,
            evidence_relative: format!("out/run/build-singleflight/{name}"),
            token,
            acquired: false,
            stale_removed: None,
            failure_reason: "not_applicable".into(),
            failure_detail: String::new(),
            failure_pid: 0,
        })
    }

    fn meta_field(&self, key: &str) -> Option<Value> {
        let value: Value = serde_json::from_slice(&read_lock_meta(&self.lock_meta).ok()?).ok()?;
        value.get(key).cloned()
    }

    /// `acquire_shared_repository_lock`.
    pub fn acquire(&mut self) -> bool {
        for _ in 0..LOCK_ATTEMPTS {
            if fs::create_dir(&self.lock_dir).is_ok() {
                let meta = evidence::singleflight_lock_meta(
                    std::process::id(),
                    &self.token,
                    &self.scope,
                    &self.evidence_relative,
                );
                if fsio::atomic_write(&self.lock_meta, &meta, ".singleflight-receipt-").is_err() {
                    let _ = fs::remove_dir(&self.lock_dir);
                    return false;
                }
                self.acquired = true;
                return true;
            }
            let pid = self.meta_field("pid");
            let token = self.meta_field("owner_token");
            let pid = pid.and_then(|value| value.as_i64());
            if let Some(pid) = pid
                && hostproc::pid_is_live(pid as i32)
            {
                self.failure_reason = "active_repository_guard_lock".into();
                self.failure_detail = "active git-common repository build/test/run guard".into();
                self.failure_pid = pid;
                return false;
            }
            let token_valid = token.as_ref().and_then(Value::as_str).is_some_and(|token| {
                token.len() == 64
                    && token
                        .bytes()
                        .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
            });
            if pid.is_some_and(|pid| pid >= 0) && token_valid {
                let _ = fs::remove_file(&self.lock_meta);
                if fs::remove_dir(&self.lock_dir).is_err() {
                    return false;
                }
                self.stale_removed = pid;
                continue;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        self.failure_reason = "repository_lock_metadata_invalid".into();
        self.failure_detail = "git-common repository lock metadata did not converge".into();
        false
    }

    /// `release_shared_repository_lock`.
    pub fn release(&mut self) {
        if !self.acquired {
            return;
        }
        let valid = (|| {
            let value: Value =
                serde_json::from_slice(&read_lock_meta(&self.lock_meta).ok()?).ok()?;
            Some(
                value.get("schema").and_then(Value::as_str)
                    == Some("kagiroi.build_singleflight.shared_repository_lock.v1")
                    && value.get("pid").and_then(Value::as_i64) == Some(std::process::id() as i64)
                    && value.get("owner_token").and_then(Value::as_str)
                        == Some(self.token.as_str()),
            )
        })()
        .unwrap_or(false);
        if valid {
            let _ = fs::remove_file(&self.lock_meta);
            let _ = fs::remove_dir(&self.lock_dir);
        }
        self.acquired = false;
    }

    pub fn lock_conflicts(&self) -> String {
        format!(
            "[{{\"kind\":\"git_common_repository_guard_lock\",\"pid\":{},\"detail\":\"{}\"}}]",
            self.failure_pid,
            json_escape(&self.failure_detail)
        )
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.release();
    }
}

// ---------------------------------------------------------------------------
// Unguarded process scan.

const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

#[derive(Debug, Clone)]
pub struct Row {
    pub pid: i64,
    pub ppid: i64,
    pub start: String,
    pub sort_key: (i64, u32, u32, u32, u32, u32),
    pub command: String,
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        _ => 28,
    }
}

/// One `pid ppid lstart(5 fields) command` row with the strict framing of
/// `derive_current_process_ancestor_identities`; `Err` is its exit code.
fn parse_row(line: &str) -> Result<Row, u8> {
    let mut rest = line.trim_start();
    let mut fields: Vec<&str> = Vec::with_capacity(7);
    for _ in 0..7 {
        let end = rest.find(char::is_whitespace).ok_or(102)?;
        fields.push(&rest[..end]);
        rest = rest[end..].trim_start();
    }
    let command = rest.trim_end();
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    if !digits(fields[0])
        || !digits(fields[1])
        || !WEEKDAYS.contains(&fields[2])
        || !MONTHS.contains(&fields[3])
        || !(1..=2).contains(&fields[4].len())
        || !digits(fields[4])
        || fields[5].len() != 8
        || fields[6].len() != 4
        || !digits(fields[6])
        || command.is_empty()
    {
        return Err(102);
    }
    let clock: Vec<&str> = fields[5].split(':').collect();
    if clock.len() != 3 || clock.iter().any(|part| part.len() != 2 || !digits(part)) {
        return Err(102);
    }
    let pid: i64 = fields[0].parse().map_err(|_| 103)?;
    let ppid: i64 = fields[1].parse().map_err(|_| 103)?;
    if pid <= 0 || ppid < 0 {
        return Err(103);
    }
    let year: i64 = fields[6].parse().map_err(|_| 105)?;
    let month = MONTHS
        .iter()
        .position(|name| *name == fields[3])
        .ok_or(105)? as u32
        + 1;
    let day: u32 = fields[4].parse().map_err(|_| 105)?;
    let hour: u32 = clock[0].parse().map_err(|_| 105)?;
    let minute: u32 = clock[1].parse().map_err(|_| 105)?;
    let second: u32 = clock[2].parse().map_err(|_| 105)?;
    if year < 1
        || day == 0
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 61
    {
        return Err(105);
    }
    Ok(Row {
        pid,
        ppid,
        start: fields[2..7].join(" "),
        sort_key: (year, month, day, hour, minute, second),
        command: command.to_string(),
    })
}

/// `(pid, ppid, lstart)` of one ancestor of the scanning process.
pub type Ancestor = (i64, i64, String);

/// Parsed snapshot plus the ancestor identities of `self_pid`; `Err` is the
/// fixed failure detail enum of bash.
pub fn parse_snapshot(
    snapshot: &str,
    self_pid: i64,
    self_ppid: i64,
) -> Result<(Vec<Row>, Vec<Ancestor>), &'static str> {
    if snapshot.is_empty() {
        return Err("empty_process_snapshot");
    }
    let detail = |code: u8| match code {
        101 => "invalid_process_snapshot_empty",
        102 => "invalid_process_snapshot_row_framing",
        103 => "invalid_process_snapshot_pid",
        104 => "invalid_process_snapshot_duplicate_pid",
        105 => "invalid_process_snapshot_calendar",
        106 => "invalid_process_snapshot_self_missing",
        107 => "invalid_process_snapshot_self_ppid",
        108 => "invalid_process_snapshot_ancestor_cycle",
        109 => "invalid_process_snapshot_ancestor_depth",
        110 => "invalid_process_snapshot_ancestor_missing",
        111 => "invalid_process_snapshot_ancestor_start_order",
        _ => "invalid_process_snapshot_unclassified",
    };
    let mut rows = Vec::new();
    let mut by_pid = std::collections::BTreeMap::new();
    let mut lines: Vec<&str> = snapshot.split('\n').collect();
    // `printf '%s\n' "$snapshot"`: command substitution removed trailing
    // newlines and printf adds exactly one, which `splitlines` drops.
    while lines.last() == Some(&"") {
        lines.pop();
    }
    if lines.is_empty() {
        return Err(detail(101));
    }
    for line in lines {
        let row = parse_row(line).map_err(detail)?;
        if by_pid.insert(row.pid, rows.len()).is_some() {
            return Err(detail(104));
        }
        rows.push(row);
    }
    let Some(&self_index) = by_pid.get(&self_pid) else {
        return Err(detail(106));
    };
    if rows[self_index].ppid != self_ppid {
        return Err(detail(107));
    }
    let mut ancestors = Vec::new();
    let mut seen = std::collections::BTreeSet::from([self_pid]);
    let mut cursor = &rows[self_index];
    while cursor.ppid > 1 {
        let parent_pid = cursor.ppid;
        if seen.contains(&parent_pid) {
            return Err(detail(108));
        }
        if ancestors.len() >= 64 {
            return Err(detail(109));
        }
        let Some(&parent_index) = by_pid.get(&parent_pid) else {
            return Err(detail(110));
        };
        let parent = &rows[parent_index];
        if parent.sort_key > cursor.sort_key {
            return Err(detail(111));
        }
        ancestors.push((parent_pid, parent.ppid, parent.start.clone()));
        seen.insert(parent_pid);
        cursor = parent;
    }
    Ok((rows, ancestors))
}

/// A queued requester of the broker (argv0 basename) is control-plane state,
/// not an unguarded build.
fn is_broker_requester(command: &str) -> bool {
    let first = command.split(' ').next().unwrap_or_default();
    first.rsplit('/').next() == Some("kagiroi-broker")
}

/// Unguarded-conflict scan of one snapshot.
pub struct Scanner<'a> {
    pub repo_root: &'a str,
    pub worktree_roots: &'a [String],
    pub targets: &'a Targets,
    pub cwd_of: &'a dyn Fn(i64) -> Option<String>,
}

impl Scanner<'_> {
    fn path_under_repo(&self, path: &str) -> bool {
        !path.is_empty()
            && (path == self.repo_root || path.starts_with(&format!("{}/", self.repo_root)))
    }

    fn repo_context(&self, pid: i64, command: &str) -> bool {
        if command.contains(self.repo_root) {
            return true;
        }
        let cwd = (self.cwd_of)(pid).unwrap_or_default();
        if self.path_under_repo(&cwd) {
            return true;
        }
        self.worktree_roots.iter().any(|root| {
            !root.is_empty()
                && (command.contains(root.as_str())
                    || cwd == *root
                    || cwd.starts_with(&format!("{root}/")))
        })
    }

    fn cargo_build_test_run(command: &str) -> bool {
        let tokens: Vec<&str> = command.split_whitespace().collect();
        tokens.windows(2).any(|pair| {
            (pair[0] == "cargo" || pair[0].ends_with("/cargo"))
                && matches!(pair[1], "check" | "test" | "run" | "fmt")
        })
    }

    fn rustc_for_repo(&self, pid: i64, command: &str) -> bool {
        if command.contains("/rustc ")
            || command.contains(" rustc ")
            || command.starts_with("rustc ")
        {
            if command.contains(self.repo_root) {
                return true;
            }
            return self.repo_context(pid, command);
        }
        false
    }

    fn xtask_live_run(command: &str) -> bool {
        command.contains("cargo run") && command.contains("--package xtask")
    }

    fn qemu(command: &str) -> bool {
        command.contains("qemu-system-")
            || command.contains(" qemu ")
            || command.starts_with("qemu ")
    }

    fn matches_target(kind: &str, value: &str, command: &str) -> bool {
        if value.is_empty() {
            return false;
        }
        let has = |needle: String| command.contains(needle.as_str());
        match kind {
            "artifact_dir" => command.contains(value),
            "remote_ops_port" => {
                has(format!("--remote-ops-port {value}"))
                    || has(format!("--remote-ops-port={value}"))
                    || has(format!("remote_ops_port={value}"))
                    || has(format!(":{value}"))
            }
            "hostfwd_udp" => {
                has(format!("--hostfwd-udp {value}"))
                    || has(format!("--hostfwd-udp={value}"))
                    || has(format!("udp:127.0.0.1:{value}"))
                    // Written by hand, without an address.
                    || has(format!("udp::{value}"))
            }
            "display" => {
                has(format!("--display {value}"))
                    || has(format!("--display={value}"))
                    || has(format!("DISPLAY=:{value}"))
            }
            "web_port" => {
                has(format!("--web-port {value}"))
                    || has(format!("--web-port={value}"))
                    || has(format!("--port {value}"))
                    || has(format!("--port={value}"))
                    || has(format!("localhost:{value}"))
                    || has(format!("127.0.0.1:{value}"))
                    || has(format!(":{value}"))
            }
            _ => false,
        }
    }

    fn any_target(&self, command: &str) -> bool {
        let targets = self.targets;
        [
            ("artifact_dir", &targets.artifact_dir),
            ("remote_ops_port", &targets.remote_ops_port),
            ("hostfwd_udp", &targets.hostfwd_udp),
            ("display", &targets.display),
            ("web_port", &targets.web_port),
        ]
        .iter()
        .any(|(kind, value)| Self::matches_target(kind, value, command))
    }

    fn unguarded_kind(&self, pid: i64, command: &str) -> Option<&'static str> {
        if Self::xtask_live_run(command) && self.repo_context(pid, command) {
            return Some("unguarded_xtask_live_run");
        }
        if Self::cargo_build_test_run(command) && self.repo_context(pid, command) {
            return Some("unguarded_cargo");
        }
        if self.rustc_for_repo(pid, command) {
            return Some("unguarded_rustc");
        }
        if Self::qemu(command) && self.any_target(command) {
            return Some("unguarded_qemu_target");
        }
        None
    }

    /// The conflict list of `rows` (bash's `while read` loop).
    pub fn conflicts(
        &self,
        rows: &[Row],
        ancestors: &[(i64, i64, String)],
        self_pid: i64,
    ) -> Vec<Conflict> {
        let mut found = Vec::new();
        for row in rows {
            if row.pid == self_pid || row.ppid == self_pid {
                continue;
            }
            if ancestors.iter().any(|(pid, ppid, start)| {
                *pid == row.pid && *ppid == row.ppid && *start == row.start
            }) {
                continue;
            }
            if is_broker_requester(&row.command) && self.repo_context(row.pid, &row.command) {
                continue;
            }
            if let Some(kind) = self.unguarded_kind(row.pid, &row.command) {
                found.push(conflict(kind, "repo_or_target", row.pid));
                continue;
            }
            let targets = self.targets;
            for (kind, value) in [
                ("artifact_dir", &targets.artifact_dir),
                ("remote_ops_port", &targets.remote_ops_port),
                ("hostfwd_udp", &targets.hostfwd_udp),
                ("display", &targets.display),
                ("web_port", &targets.web_port),
            ] {
                if !value.is_empty() && Self::matches_target(kind, value, &row.command) {
                    found.push(conflict(kind, value, row.pid));
                }
            }
        }
        found
    }
}

pub fn scan_failure_conflicts(detail: &str) -> String {
    format!(
        "[{{\"kind\":\"process_scan_unavailable\",\"value\":\"{}\",\"pid\":0,\"command\":\"<redacted:process-argv>\",\"command_redacted\":true}}]",
        json_escape(detail)
    )
}

// ---------------------------------------------------------------------------
// Evidence.

/// `timing_v1` of one invocation.
#[derive(Debug, Clone)]
pub struct TimingV1 {
    pub clock_source: String,
    pub wall_started_ms: Option<u64>,
    pub wall_finished_ms: Option<u64>,
    pub wall_duration_ms: Option<i64>,
    pub awake_duration_ms: Option<i64>,
    pub suspend_estimate_ms: Option<i64>,
    pub host_suspended: Option<bool>,
    pub clock_discontinuous: bool,
    pub deadline_exceeded: bool,
}

impl Default for TimingV1 {
    fn default() -> Self {
        TimingV1 {
            clock_source: "unavailable".into(),
            wall_started_ms: None,
            wall_finished_ms: None,
            wall_duration_ms: None,
            awake_duration_ms: None,
            suspend_estimate_ms: None,
            host_suspended: None,
            clock_discontinuous: false,
            deadline_exceeded: false,
        }
    }
}

fn opt<T: ToString>(value: &Option<T>) -> String {
    value
        .as_ref()
        .map_or_else(|| "null".to_string(), ToString::to_string)
}

/// Arguments of `write_evidence`.
pub struct EvidenceArgs<'a> {
    pub capture: &'a evidence::CaptureJson,
    pub status: &'a str,
    pub blocked: bool,
    pub reason: &'a str,
    pub exit_code: i32,
    pub conflicts: &'a str,
    pub stale_lock_pid: Option<i64>,
    pub timed_out: bool,
    pub duration_secs: Option<i64>,
    pub timeout_secs: Option<u64>,
    pub timing: &'a TimingV1,
    pub wrapped_exit: Option<i32>,
    pub targets: &'a Targets,
    pub command: &'a [Vec<u8>],
}

/// `write_evidence` with bash's exact layout.
pub fn evidence_text(guard: &Guard, args: &EvidenceArgs<'_>) -> Vec<u8> {
    let t = args.timing;
    let mut out = String::new();
    let mut line = |text: String| {
        out.push_str(&text);
        out.push('\n');
    };
    line("{".into());
    line("  \"schema\": \"kagiroi.build_singleflight.v1\",".into());
    line(format!("  \"generatedAt\": \"{}\",", hostproc::now_utc()));
    line(format!("  \"status\": \"{}\",", json_escape(args.status)));
    line(format!("  \"blocked\": {},", args.blocked));
    line(format!(
        "  \"blocking_reason\": \"{}\",",
        json_escape(args.reason)
    ));
    line("  \"acceptance_eligible\": false,".into());
    line("  \"release_proof\": false,".into());
    line(format!("  \"scope\": \"{}\",", json_escape(&guard.scope)));
    line(format!("  \"pid\": {},", std::process::id()));
    line(format!(
        "  \"shared_repository_lock_dir\": \"{}\",",
        json_escape(&guard.lock_dir.to_string_lossy())
    ));
    line(format!(
        "  \"shared_repository_lock_acquired\": {},",
        guard.acquired
    ));
    line(format!(
        "  \"stale_lock_pid_removed\": {},",
        opt(&args.stale_lock_pid)
    ));
    line(format!("  \"timeout_secs\": {},", opt(&args.timeout_secs)));
    line(format!("  \"timed_out\": {},", args.timed_out));
    line(format!(
        "  \"duration_secs\": {},",
        opt(&args.duration_secs)
    ));
    line("  \"timing_v1\": {".into());
    line(format!(
        "    \"clock_source\": \"{}\",",
        json_escape(&t.clock_source)
    ));
    line(format!(
        "    \"wall_started_unix_ms\": {},",
        opt(&t.wall_started_ms)
    ));
    line(format!(
        "    \"wall_finished_unix_ms\": {},",
        opt(&t.wall_finished_ms)
    ));
    line(format!(
        "    \"wall_duration_ms\": {},",
        opt(&t.wall_duration_ms)
    ));
    line(format!(
        "    \"awake_duration_ms\": {},",
        opt(&t.awake_duration_ms)
    ));
    line(format!(
        "    \"suspend_duration_estimate_ms\": {},",
        opt(&t.suspend_estimate_ms)
    ));
    line(format!(
        "    \"host_suspended\": {},",
        opt(&t.host_suspended)
    ));
    line(format!(
        "    \"clock_discontinuous\": {},",
        t.clock_discontinuous
    ));
    line("    \"suspend_detection_threshold_ms\": 1000,".into());
    line("    \"timeout_grace_secs\": 2,".into());
    line(format!(
        "    \"deadline_exceeded\": {}",
        t.deadline_exceeded
    ));
    line("  },".into());
    line(format!(
        "  \"execution_v1\": {{\"wrapped_command_exit_code\":{},\"wrapper_exit_code\":{}}},",
        opt(&args.wrapped_exit),
        args.exit_code
    ));
    line("  \"remote_ops_exact_consumer\":{\"active\":false,\"consumer\":\"not_applicable\",\"control_fd_closed_before_preflight\":true,\"singleflight_authority_fd\":false,\"cargo_authority_fd\":false,\"projection_stage\":\"not_applicable\"},".into());
    line("  \"codex_auth_exact_consumer\":{\"active\":false,\"consumer\":\"not_applicable\",\"initial_control_fd_closed_before_preflight\":true,\"singleflight_authority_fd\":false,\"cargo_authority_fd\":false,\"git_authority_fd\":false,\"qemu_authority_fd\":false,\"projection_stage\":\"not_applicable\",\"acceptance_eligible\":false,\"release_proof\":false},".into());
    line("  \"remote_ops_exact_consumer_launcher_result\":{\"valid\":false,\"path\":\"\",\"sha256\":\"\",\"status\":\"not_applicable\",\"origin\":\"not_applicable\",\"blocking_reason\":\"not_applicable\",\"phase\":\"not_applicable\",\"executable_digest\":\"\",\"request_pid\":0,\"exec_pid\":0,\"launcher_exit_code\":null,\"consumer_exit_code\":null,\"ack_sent\":false,\"abort_sent\":false,\"acceptance_eligible\":false,\"release_proof\":false},".into());
    line("  \"targets\": {".into());
    line(format!(
        "    \"artifact_dir\": \"{}\",",
        json_escape(&args.targets.artifact_dir)
    ));
    line(format!(
        "    \"remote_ops_port\": \"{}\",",
        json_escape(&args.targets.remote_ops_port)
    ));
    line(format!(
        "    \"hostfwd_udp\": \"{}\",",
        json_escape(&args.targets.hostfwd_udp)
    ));
    line(format!(
        "    \"display\": \"{}\",",
        json_escape(&args.targets.display)
    ));
    line(format!(
        "    \"web_port\": \"{}\"",
        json_escape(&args.targets.web_port)
    ));
    line("  },".into());
    let command = if args.command.is_empty() {
        "[]".to_string()
    } else {
        let items: Vec<String> = args
            .command
            .iter()
            .map(|item| format!("\"{}\"", evidence::text(item)))
            .collect();
        format!("[{}]", items.join(","))
    };
    line(format!("  \"command\": {command},"));
    line(
        "  \"command_redaction_v1\": {\"strategy\":\"sensitive-argv-v1\",\"applied\":false},"
            .into(),
    );
    line(format!("  \"captured_stdout_v1\":{},", args.capture.stdout));
    line(format!(
        "  \"captured_stdout_producer_v1\":{},",
        args.capture.producer
    ));
    line("  \"runbook_command_governance_v2\":{\"schema\":\"kagiroi.build_singleflight.runbook_governance.v2\",\"contract\":\"RunbookCommandGovernanceSnapshotV2\",\"required\":false,\"manifest_path\":\"\",\"manifest_digest\":\"\",\"snapshot_payload_digest\":\"\",\"violation_count\":0,\"complete\":false,\"acceptance_eligible\":false,\"release_proof\":false},".into());
    line(format!("  \"conflicts\": {},", args.conflicts));
    line(format!("  \"exit_code\": {}", args.exit_code));
    line("}".into());
    out.into_bytes()
}

/// Publishes the evidence; prints nothing (the caller emits `evidence=`).
pub fn write_evidence(guard: &Guard, args: &EvidenceArgs<'_>) -> Result<(), i32> {
    let payload = evidence_text(guard, args);
    fsio::publish_singleflight_evidence(&guard.evidence_path, &payload).map_err(|_| 73)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_parsing_follows_the_bash_framing() {
        let snapshot = "    1     0 Sun Oct 25 07:00:00 2026 /sbin/launchd\n  100     1 Sun Oct 25 07:01:00 2026 /bin/zsh -l\n  200   100 Sun Oct 25 07:02:00 2026 kagiroi-broker --scope x -- cargo test\n  300     1 Sun Oct 25 07:03:00 2026 cargo test --other\n";
        let (rows, ancestors) = parse_snapshot(snapshot, 200, 100).unwrap();
        assert_eq!(rows.len(), 4);
        assert_eq!(
            ancestors,
            vec![(100, 1, "Sun Oct 25 07:01:00 2026".to_string())]
        );
        assert_eq!(
            parse_snapshot(snapshot, 200, 99).err(),
            Some("invalid_process_snapshot_self_ppid")
        );
        assert_eq!(
            parse_snapshot("  1 0 Sun Feb 30 07:00:00 2026 x\n", 1, 0).err(),
            Some("invalid_process_snapshot_calendar")
        );
        assert_eq!(
            parse_snapshot("garbage\n", 1, 0).err(),
            Some("invalid_process_snapshot_row_framing")
        );
        assert_eq!(
            parse_snapshot("  9 1 Sun Oct 25 07:00:00 2026 x\n", 1, 0).err(),
            Some("invalid_process_snapshot_self_missing")
        );
    }

    #[test]
    fn unguarded_cargo_with_repo_cwd_is_a_conflict() {
        let snapshot = "    1     0 Sun Oct 25 07:00:00 2026 /sbin/launchd\n  200     1 Sun Oct 25 07:02:00 2026 kagiroi-broker\n  300     1 Sun Oct 25 07:03:00 2026 cargo test --conformance-unguarded-fixture 60\n  302     1 Sun Oct 25 07:03:00 2026 /tmp/bin/kagiroi-broker --scope y -- cargo test\n  303     1 Sun Oct 25 07:03:00 2026 rustc --crate-name x /r/src/lib.rs\n  304     1 Sun Oct 25 07:03:00 2026 qemu-system-aarch64 -display 3\n";
        let (rows, ancestors) = parse_snapshot(snapshot, 200, 1).unwrap();
        let cwd = |pid: i64| (pid == 300 || pid == 302).then(|| "/r/sub".to_string());
        let targets = Targets {
            display: "3".into(),
            ..Targets::default()
        };
        let scanner = Scanner {
            repo_root: "/r",
            worktree_roots: &[],
            targets: &targets,
            cwd_of: &cwd,
        };
        let conflicts = scanner.conflicts(&rows, &ancestors, 200);
        let joined = conflicts.join("\n");
        assert!(
            joined
                .contains("\"kind\":\"unguarded_cargo\",\"value\":\"repo_or_target\",\"pid\":300")
        );
        assert!(conflict_pids(&conflicts_json(&conflicts)).contains(&300));
        assert!(!joined.contains("\"pid\":302"));
        assert!(joined.contains("\"kind\":\"unguarded_rustc\""));
        assert!(!joined.contains("unguarded_qemu_target"));
        assert_eq!(conflicts.len(), 2);
    }

    /// Every way the singleflight wrapper's process snapshot could not be
    /// trusted is its own fixed detail and never an empty conflict list.
    #[test]
    fn an_untrusted_process_snapshot_is_never_an_empty_scan() {
        let row = |pid: i64, ppid: i64, clock: &str, command: &str| {
            format!("{pid:>5} {ppid:>5} Sun Oct 25 {clock} 2026 {command}\n")
        };
        let launchd = row(1, 0, "07:00:00", "/sbin/launchd");
        for (snapshot, self_pid, self_ppid, detail) in [
            (String::new(), 200, 1, "empty_process_snapshot"),
            ("\n\n".to_string(), 200, 1, "invalid_process_snapshot_empty"),
            (
                format!("{launchd}{}", row(0, 1, "07:01:00", "zero")),
                200,
                1,
                "invalid_process_snapshot_pid",
            ),
            (
                format!(
                    "{launchd}{}{}",
                    row(200, 1, "07:01:00", "a"),
                    row(200, 1, "07:01:00", "b")
                ),
                200,
                1,
                "invalid_process_snapshot_duplicate_pid",
            ),
            (
                format!("{launchd}{}", row(200, 1, "07:01:00", "")),
                200,
                1,
                "invalid_process_snapshot_row_framing",
            ),
            (
                format!(
                    "{launchd}{}{}",
                    row(100, 200, "07:01:00", "a"),
                    row(200, 100, "07:02:00", "b")
                ),
                200,
                100,
                "invalid_process_snapshot_ancestor_cycle",
            ),
            (
                format!("{launchd}{}", row(200, 100, "07:02:00", "b")),
                200,
                100,
                "invalid_process_snapshot_ancestor_missing",
            ),
            (
                format!(
                    "{launchd}{}{}",
                    row(100, 1, "07:03:00", "parent"),
                    row(200, 100, "07:02:00", "child")
                ),
                200,
                100,
                "invalid_process_snapshot_ancestor_start_order",
            ),
        ] {
            assert_eq!(
                parse_snapshot(&snapshot, self_pid, self_ppid).err(),
                Some(detail),
                "{snapshot:?}"
            );
        }
        let mut deep = launchd.clone();
        for pid in 2..=70 {
            deep.push_str(&row(pid, pid - 1, "07:00:00", "x"));
        }
        assert_eq!(
            parse_snapshot(&deep, 70, 69).err(),
            Some("invalid_process_snapshot_ancestor_depth")
        );
        // The scan failure is itself a conflict, with the argv redacted.
        let failure = scan_failure_conflicts("ps_enumeration_failed");
        let parsed: serde_json::Value = serde_json::from_str(&failure).unwrap();
        assert_eq!(parsed.as_array().unwrap().len(), 1);
        assert_eq!(parsed[0]["kind"], "process_scan_unavailable");
        assert_eq!(parsed[0]["value"], "ps_enumeration_failed");
        assert_eq!(parsed[0]["command"], "<redacted:process-argv>");
        assert_eq!(parsed[0]["command_redacted"], true);
    }

    /// The unguarded-process classifier: a qemu process naming any declared
    /// target is `unguarded_qemu_target`; any other process naming one is
    /// that target's conflict; the kinds keep their precedence (xtask live
    /// run, cargo, rustc, qemu); rustc, cargo and qemu outside the repo and
    /// without a target are not conflicts.
    #[test]
    fn unguarded_classifier_covers_every_target_kind_and_keeps_precedence() {
        let targets = Targets {
            artifact_dir: "/r/out/qemu-a".into(),
            remote_ops_port: "47001".into(),
            hostfwd_udp: "47002".into(),
            display: "7".into(),
            web_port: "47003".into(),
        };
        let cwd = |pid: i64| (pid == 400).then(|| "/r/sub".to_string());
        let scanner = Scanner {
            repo_root: "/r",
            worktree_roots: &[],
            targets: &targets,
            cwd_of: &cwd,
        };
        let commands = [
            (
                301,
                "qemu-system-aarch64 -drive file=/r/out/qemu-a/disk.img",
            ),
            (302, "qemu-system-aarch64 --remote-ops-port 47001"),
            (
                303,
                "qemu-system-aarch64 -netdev user,hostfwd=udp:127.0.0.1:47002-:47002",
            ),
            (304, "qemu-system-aarch64 --display=7"),
            (305, "qemu-system-aarch64 --web-port 47003"),
            (306, "/usr/bin/python3 server.py --web-port=47003"),
            (307, "/usr/bin/helper --hostfwd-udp=47002"),
            (400, "cargo run --package xtask -- run --headless"),
            (
                401,
                "cargo run --manifest-path /r/Cargo.toml --package xtask -- run --display 7",
            ),
            (402, "cargo test --manifest-path /r/Cargo.toml --display 7"),
            (
                403,
                "rustc --crate-name x /r/src/lib.rs --remote-ops-port 47001",
            ),
            (500, "rustc --crate-name y /elsewhere/src/lib.rs"),
            (501, "cargo test --manifest-path /elsewhere/Cargo.toml"),
            (502, "qemu-system-aarch64 -display 8"),
        ];
        let mut snapshot = String::from("    1     0 Sun Oct 25 07:00:00 2026 /sbin/launchd\n");
        snapshot.push_str("  200     1 Sun Oct 25 07:01:00 2026 kagiroi-broker\n");
        for (pid, command) in commands {
            snapshot.push_str(&format!(
                "{pid:>5}     1 Sun Oct 25 07:02:00 2026 {command}\n"
            ));
        }
        let (rows, ancestors) = parse_snapshot(&snapshot, 200, 1).unwrap();
        let found = scanner.conflicts(&rows, &ancestors, 200);
        let kinds = found
            .iter()
            .map(|conflict| {
                let value: serde_json::Value = serde_json::from_str(conflict).unwrap();
                assert_eq!(value["command"], "<redacted:process-argv>");
                (
                    value["pid"].as_i64().unwrap(),
                    value["kind"].as_str().unwrap().to_string(),
                    value["value"].as_str().unwrap().to_string(),
                )
            })
            .collect::<Vec<_>>();
        let qemu = |pid| (pid, "unguarded_qemu_target".into(), "repo_or_target".into());
        let repo = |pid, kind: &str| (pid, kind.to_string(), "repo_or_target".to_string());
        assert_eq!(
            kinds,
            vec![
                qemu(301),
                qemu(302),
                qemu(303),
                qemu(304),
                qemu(305),
                (306, "web_port".into(), "47003".into()),
                (307, "hostfwd_udp".into(), "47002".into()),
                repo(400, "unguarded_xtask_live_run"),
                repo(401, "unguarded_xtask_live_run"),
                repo(402, "unguarded_cargo"),
                repo(403, "unguarded_rustc"),
            ]
        );
    }

    #[test]
    fn safe_name_matches_tr() {
        assert_eq!(safe_name("broker-0123/x y"), "broker-0123_x_y");
    }
}
