//! The native `--check-instructions` pure query (plan §12.31).
//!
//! It replaces the former `exec` of `scripts/kagiroi_build_singleflight.sh
//! --check-instructions` with the same sequence `run_instruction_check` of
//! that wrapper performed: reserve the runbook governance manifest path below
//! `out/run/build-singleflight/runbook-governance-v2/`, run the scanner
//! `scripts/kagiroi_runbook_command_scan.py --manifest-out <path>` with the
//! OS-owned python3 (`-I -S`, scrubbed helper environment), validate the
//! manifest (regular single-link 0600 file, stable bytes, schema, the
//! canonical snapshot digest), and publish one `kagiroi.build_singleflight.v1`
//! pre-lock record with the same fields, reasons and exit codes, then print
//! `evidence=<path>`.  The scanner and the manifest validator stay the same
//! Python; only the shell wrapper around them is gone.  Nothing here takes a
//! lease or the repository guard, starts a workload, or falls back to a shell
//! script.  Every record is `acceptance_eligible=false`, `release_proof=false`.

use crate::envscan::Env;
use crate::evidence;
use crate::fsio::{self, json_escape};
use crate::hostproc;
use crate::output::Outcome;
use crate::policy::Policy;
use std::ffi::OsString;
use std::io::Read;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const SCOPE: &str = "check-instructions";
pub const SCANNER: &str = "scripts/kagiroi_runbook_command_scan.py";
const BASE_DIR: &str = "out/run/build-singleflight";
const MANIFEST_DIR: &str = "runbook-governance-v2";
const SCANNER_DETAIL_CHARS: usize = 2000;

/// The manifest validator of the former wrapper, verbatim.
const VALIDATE_MANIFEST: &str = r#"import hashlib, json, os, stat, sys

path = os.path.abspath(sys.argv[1])
root = os.path.realpath(os.getcwd())
if os.path.commonpath((root, path)) != root:
    raise SystemExit(1)
before = os.lstat(path)
if (
    stat.S_ISLNK(before.st_mode)
    or not stat.S_ISREG(before.st_mode)
    or before.st_uid != os.getuid()
    or before.st_nlink != 1
    or stat.S_IMODE(before.st_mode) != 0o600
):
    raise SystemExit(1)
descriptor = os.open(
    path,
    os.O_RDONLY
    | getattr(os, "O_NOFOLLOW", 0)
    | getattr(os, "O_CLOEXEC", 0),
)
try:
    opened = os.fstat(descriptor)
    chunks = []
    while True:
        chunk = os.read(descriptor, 1024 * 1024)
        if not chunk:
            break
        chunks.append(chunk)
    closed = os.fstat(descriptor)
finally:
    os.close(descriptor)
current = os.lstat(path)
identity = lambda value: (
    value.st_dev,
    value.st_ino,
    value.st_mode,
    value.st_uid,
    value.st_nlink,
    value.st_size,
    value.st_mtime_ns,
    value.st_ctime_ns,
)
if not (
    identity(before)
    == identity(opened)
    == identity(closed)
    == identity(current)
):
    raise SystemExit(1)
payload = b"".join(chunks)
value = json.loads(payload)
if (
    value.get("schema")
    != "kagiroi.runbook_command_governance_snapshot.v2"
    or value.get("complete") is not True
    or value.get("revalidated") is not True
    or value.get("acceptance_eligible") is not False
    or value.get("release_proof") is not False
    or value.get("role") != "authority_free_local_diagnostic"
    or not isinstance(value.get("violations"), list)
):
    raise SystemExit(1)
snapshot_digest = value.get("snapshot_payload_sha256")
if (
    not isinstance(snapshot_digest, str)
    or len(snapshot_digest) != 64
    or any(character not in "0123456789abcdef" for character in snapshot_digest)
):
    raise SystemExit(1)
canonical_value = dict(value)
del canonical_value["snapshot_payload_sha256"]
canonical = json.dumps(
    canonical_value,
    ensure_ascii=False,
    sort_keys=True,
    separators=(",", ":"),
).encode("utf-8")
if hashlib.sha256(canonical).hexdigest() != snapshot_digest:
    raise SystemExit(1)
print(
    "\t".join(
        (
            "sha256:" + hashlib.sha256(payload).hexdigest(),
            "sha256:" + snapshot_digest,
            str(len(value["violations"])),
        )
    )
)
"#;

/// The governance snapshot binding of the record.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Governance {
    pub required: bool,
    pub manifest_path: String,
    pub manifest_digest: String,
    pub snapshot_digest: String,
    pub violation_count: u64,
    pub complete: bool,
}

impl Governance {
    pub fn json(&self) -> String {
        format!(
            "{{\"schema\":\"kagiroi.build_singleflight.runbook_governance.v2\",\"contract\":\"RunbookCommandGovernanceSnapshotV2\",\"required\":{},\"manifest_path\":\"{}\",\"manifest_digest\":\"{}\",\"snapshot_payload_digest\":\"{}\",\"violation_count\":{},\"complete\":{},\"acceptance_eligible\":false,\"release_proof\":false}}",
            self.required,
            json_escape(&self.manifest_path),
            self.manifest_digest,
            self.snapshot_digest,
            self.violation_count,
            self.complete
        )
    }
}

/// The pre-lock record of the former wrapper (`write_prelock_evidence`).
pub fn record(
    status: &str,
    blocked: bool,
    reason: &str,
    exit_code: i32,
    conflicts: &str,
    governance: &Governance,
    pid: u32,
) -> Vec<u8> {
    let mut out = String::new();
    let mut line = |text: String| {
        out.push_str(&text);
        out.push('\n');
    };
    line("{".into());
    line("  \"schema\": \"kagiroi.build_singleflight.v1\",".into());
    line(format!("  \"generatedAt\": \"{}\",", hostproc::now_utc()));
    line(format!("  \"status\": \"{}\",", json_escape(status)));
    line(format!("  \"blocked\": {blocked},"));
    line(format!(
        "  \"blocking_reason\": \"{}\",",
        json_escape(reason)
    ));
    line("  \"acceptance_eligible\": false,".into());
    line("  \"release_proof\": false,".into());
    line(format!("  \"scope\": \"{SCOPE}\","));
    line(format!("  \"pid\": {pid},"));
    line("  \"stale_lock_pid_removed\": null,".into());
    line("  \"timeout_secs\": null,".into());
    line("  \"timed_out\": false,".into());
    line("  \"duration_secs\": null,".into());
    line("  \"targets\": {".into());
    for (index, key) in [
        "artifact_dir",
        "remote_ops_port",
        "hostfwd_udp",
        "display",
        "web_port",
    ]
    .iter()
    .enumerate()
    {
        let comma = if index < 4 { "," } else { "" };
        line(format!("    \"{key}\": \"\"{comma}"));
    }
    line("  },".into());
    line("  \"command\": [],".into());
    line(
        "  \"command_redaction_v1\": {\"strategy\":\"sensitive-argv-v1\",\"applied\":false},"
            .into(),
    );
    line(format!(
        "  \"captured_stdout_v1\":{},",
        evidence::CAPTURED_STDOUT_NOT_REQUIRED
    ));
    line(format!(
        "  \"captured_stdout_producer_v1\":{},",
        evidence::CAPTURED_PRODUCER_NOT_REQUIRED
    ));
    line(format!(
        "  \"runbook_command_governance_v2\":{},",
        governance.json()
    ));
    line(format!("  \"conflicts\": {conflicts},"));
    line(format!("  \"exit_code\": {exit_code}"));
    line("}".into());
    out.into_bytes()
}

/// `IFS=$'\t' read -r file line text`: leading/trailing tabs are dropped and
/// runs of tabs separate the first two fields; the third keeps the rest.
pub fn violation_fields(line: &str) -> Option<(&str, &str, &str)> {
    let rest = line.trim_matches('\t');
    let (file, rest) = rest.split_once('\t').unwrap_or((rest, ""));
    let rest = rest.trim_start_matches('\t');
    let (number, text) = rest.split_once('\t').unwrap_or((rest, ""));
    let text = text.trim_start_matches('\t');
    (!file.is_empty()).then_some((file, number, text))
}

/// The conflict list of `raw_gate_instruction` lines, in scanner order.
pub fn violation_conflicts(violations: &str) -> String {
    let items: Vec<String> = violations
        .split('\n')
        .filter_map(violation_fields)
        .map(|(file, number, text)| {
            format!(
                "{{\"kind\":\"raw_gate_instruction\",\"file\":\"{}\",\"line\":{number},\"detail\":\"{}\"}}",
                json_escape(file),
                json_escape(text)
            )
        })
        .collect();
    format!("[{}]", items.join(","))
}

fn scanner_error(detail: &str) -> String {
    format!(
        "[{{\"kind\":\"instruction_scanner_error\",\"detail\":\"{}\"}}]",
        json_escape(detail)
    )
}

/// bash `$(...)`: every trailing newline is removed.
fn command_substitution(bytes: &[u8]) -> String {
    let mut text = String::from_utf8_lossy(bytes).into_owned();
    while text.ends_with('\n') {
        text.pop();
    }
    text
}

struct Run {
    python: PathBuf,
    repo_root: PathBuf,
    env: Vec<(OsString, OsString)>,
}

impl Run {
    fn python(&self, args: &[&std::ffi::OsStr], merge_stderr: bool) -> Option<(i32, Vec<u8>)> {
        let mut command = Command::new(&self.python);
        command
            .args(["-I", "-S"])
            .args(args)
            .current_dir(&self.repo_root)
            .env_clear()
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null());
        let (reader, writer) = std::io::pipe().ok()?;
        if merge_stderr {
            command.stdout(writer.try_clone().ok()?).stderr(writer);
        } else {
            command.stdout(writer).stderr(Stdio::null());
        }
        let mut child = command.spawn().ok()?;
        drop(command);
        let mut output = Vec::new();
        let mut reader = reader;
        let read = reader.read_to_end(&mut output);
        let status = child.wait().ok()?;
        read.ok()?;
        Some((status.code().unwrap_or(1), output))
    }
}

fn reserve_manifest(base: &Path, repo_root: &Path, pid: u32) -> Option<String> {
    let directory = base.join(MANIFEST_DIR);
    fsio::create_private_dirs(&directory).ok()?;
    if !fsio::protected_dir(&directory) {
        return None;
    }
    for _ in 0..128 {
        let token = hostproc::random_hex(16)?;
        let candidate = directory.join(format!("{token}-{SCOPE}-{pid}.json"));
        if !fsio::lexists(&candidate) {
            return candidate
                .strip_prefix(repo_root)
                .ok()
                .map(|path| path.to_string_lossy().into_owned());
        }
    }
    None
}

/// Runs the query in `repo_root` with the OS-owned `python`.  `env` is the
/// scrubbed caller environment; the helper scrub list of the policy is
/// removed and PATH is the broker process PATH, as the delegate received.
pub fn run(policy: &Policy, python: &Path, repo_root: &Path, env: &Env) -> Outcome {
    let scrub: Vec<&[u8]> = policy
        .environment
        .helper_python_scrub_unset
        .iter()
        .map(String::as_bytes)
        .collect();
    let mut helper_env: Vec<(OsString, OsString)> = env
        .iter()
        .filter(|(name, _)| {
            !matches!(name.as_slice(), b"PATH" | b"PWD" | b"OLDPWD")
                && !scrub.contains(&name.as_slice())
        })
        .map(|(name, value)| {
            (
                OsString::from_vec(name.clone()),
                OsString::from_vec(value.clone()),
            )
        })
        .collect();
    helper_env.push((
        "PATH".into(),
        policy.environment.broker_process_path.clone().into(),
    ));
    helper_env.push(("PWD".into(), repo_root.as_os_str().to_owned()));
    let runner = Run {
        python: python.to_path_buf(),
        repo_root: repo_root.to_path_buf(),
        env: helper_env,
    };
    let pid = std::process::id();
    let base = repo_root.join(BASE_DIR);
    let mut governance = Governance {
        required: true,
        ..Governance::default()
    };
    let finish =
        |status: &str, blocked: bool, reason: &str, code: i32, conflicts: &str, g: &Governance| {
            let published = (|| {
                fsio::create_private_dirs(&base).ok()?;
                let timestamp = hostproc::utc_compact(hostproc::epoch_secs());
                let path = fsio::reserve_singleflight_evidence(
                    &base,
                    &timestamp,
                    &crate::guard::safe_name(SCOPE),
                    pid,
                )
                .ok()?;
                fsio::publish_singleflight_evidence(
                    &path,
                    &record(status, blocked, reason, code, conflicts, g, pid),
                )
                .ok()?;
                path.strip_prefix(repo_root)
                    .ok()
                    .map(|relative| relative.to_path_buf())
            })();
            match published {
                Some(relative) => {
                    let mut stdout = b"evidence=".to_vec();
                    stdout.extend_from_slice(relative.as_os_str().as_bytes());
                    stdout.push(b'\n');
                    Outcome::Finished {
                        stdout,
                        stderr: if code == 0 {
                            Vec::new()
                        } else {
                            crate::explain::reason(reason, None)
                        },
                        exit_code: code,
                    }
                }
                None => Outcome::Finished {
                    stdout: Vec::new(),
                    stderr: crate::explain::flight(73, None, false, None),
                    exit_code: 73,
                },
            }
        };
    if fsio::create_private_dirs(&base).is_err() {
        return Outcome::Finished {
            stdout: Vec::new(),
            stderr: crate::explain::flight(73, None, false, None),
            exit_code: 73,
        };
    }
    let Some(manifest) = reserve_manifest(&base, repo_root, pid) else {
        return finish(
            "awaiting_review",
            true,
            "instruction_scanner_error",
            73,
            "[{\"kind\":\"instruction_scanner_error\",\"detail\":\"runbook governance manifest reservation failed\"}]",
            &governance,
        );
    };
    governance.manifest_path = manifest.clone();
    let scanned = runner.python(
        &[
            std::ffi::OsStr::new(SCANNER),
            std::ffi::OsStr::new("--manifest-out"),
            std::ffi::OsStr::new(&manifest),
        ],
        true,
    );
    let (scanner_exit, violations) = match scanned {
        Some((code, output)) => (code, command_substitution(&output)),
        None => (126, String::new()),
    };
    if scanner_exit != 0 {
        let detail: String = violations
            .replace('\n', "; ")
            .chars()
            .take(SCANNER_DETAIL_CHARS)
            .collect();
        return finish(
            "awaiting_review",
            true,
            "instruction_scanner_error",
            78,
            &scanner_error(&detail),
            &governance,
        );
    }
    let validation = runner.python(
        &[
            std::ffi::OsStr::new("-c"),
            std::ffi::OsStr::new(VALIDATE_MANIFEST),
            std::ffi::OsStr::new(&manifest),
        ],
        false,
    );
    let Some((0, validation)) = validation else {
        return finish(
            "awaiting_review",
            true,
            "instruction_scanner_error",
            78,
            "[{\"kind\":\"instruction_scanner_error\",\"detail\":\"runbook governance manifest validation failed\"}]",
            &governance,
        );
    };
    let validation = command_substitution(&validation);
    let fields: Vec<&str> = validation.split('\t').collect();
    let digest = |value: &str| {
        value
            .strip_prefix("sha256:")
            .is_some_and(crate::protected_data::hex64)
    };
    let count = fields.get(2).and_then(|value| {
        (!value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()))
            .then(|| value.parse::<u64>().ok())
            .flatten()
    });
    let (Some(count), true) = (
        count,
        fields.len() == 3 && digest(fields[0]) && digest(fields[1]),
    ) else {
        return finish(
            "awaiting_review",
            true,
            "instruction_scanner_error",
            78,
            "[{\"kind\":\"instruction_scanner_error\",\"detail\":\"runbook governance manifest binding invalid\"}]",
            &governance,
        );
    };
    governance.manifest_digest = fields[0].to_string();
    governance.snapshot_digest = fields[1].to_string();
    governance.violation_count = count;
    governance.complete = true;
    let mismatch = "[{\"kind\":\"instruction_scanner_error\",\"detail\":\"runbook governance stdout/manifest verdict mismatch\"}]";
    if violations.is_empty() {
        if count != 0 {
            return finish(
                "awaiting_review",
                true,
                "instruction_scanner_error",
                78,
                mismatch,
                &governance,
            );
        }
        return finish("done", false, "not_applicable", 0, "[]", &governance);
    }
    if count == 0 {
        return finish(
            "awaiting_review",
            true,
            "instruction_scanner_error",
            78,
            mismatch,
            &governance,
        );
    }
    let conflicts = violation_conflicts(&violations);
    finish(
        "awaiting_review",
        true,
        "raw_gate_instruction",
        78,
        &conflicts,
        &governance,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn violation_lines_follow_bash_read_splitting() {
        assert_eq!(
            violation_fields("AGENTS.md\t4\tcargo test"),
            Some(("AGENTS.md", "4", "cargo test"))
        );
        assert_eq!(
            violation_fields("\tdocs/a.md\t\t12\t\ttext\twith\ttabs\t"),
            Some(("docs/a.md", "12", "text\twith\ttabs"))
        );
        assert_eq!(violation_fields(""), None);
        assert_eq!(violation_fields("\t\t"), None);
        assert_eq!(
            violation_conflicts("a.md\t1\tx \"y\"\n\nb.md\t2\tz\\w"),
            "[{\"kind\":\"raw_gate_instruction\",\"file\":\"a.md\",\"line\":1,\"detail\":\"x \\\"y\\\"\"},{\"kind\":\"raw_gate_instruction\",\"file\":\"b.md\",\"line\":2,\"detail\":\"z\\\\w\"}]"
        );
    }

    #[test]
    fn record_is_the_wrapper_prelock_layout() {
        let governance = Governance {
            required: true,
            manifest_path: "out/run/build-singleflight/runbook-governance-v2/x.json".into(),
            manifest_digest: format!("sha256:{}", "a".repeat(64)),
            snapshot_digest: format!("sha256:{}", "b".repeat(64)),
            violation_count: 1,
            complete: true,
        };
        let text = record(
            "awaiting_review",
            true,
            "raw_gate_instruction",
            78,
            "[]",
            &governance,
            42,
        );
        let value: serde_json::Value = serde_json::from_slice(&text).unwrap();
        assert_eq!(value["schema"], "kagiroi.build_singleflight.v1");
        assert_eq!(value["scope"], SCOPE);
        assert_eq!(value["pid"], 42);
        assert_eq!(value["exit_code"], 78);
        assert_eq!(value["timeout_secs"], serde_json::Value::Null);
        assert_eq!(value["command"], serde_json::json!([]));
        assert_eq!(value["acceptance_eligible"], false);
        assert_eq!(value["release_proof"], false);
        assert_eq!(value["runbook_command_governance_v2"]["complete"], true);
        assert_eq!(value["runbook_command_governance_v2"]["violation_count"], 1);
        assert_eq!(value["captured_stdout_v1"]["required"], false);
        let keys: Vec<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys.len(), 21, "{keys:?}");
        assert_eq!(command_substitution(b"a\nb\n\n"), "a\nb");
    }
}
