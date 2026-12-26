use super::*;
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) fn write_artifact_hashes(artifact_dir: &Path, artifacts: &[&str]) -> Result<()> {
    let entries = artifacts
        .iter()
        .map(|artifact| {
            let path = artifact_dir.join(artifact);
            let exists = path.is_file();
            let sha256 = if exists {
                Some(sha256_file(&path)?)
            } else {
                None
            };
            Ok(json!({
                "name": artifact,
                "path": path_str(&path),
                "exists": exists,
                "sha256": sha256,
            }))
        })
        .collect::<Result<Vec<_>>>()?;
    write_json(
        &artifact_dir.join("artifact-hashes.json"),
        &json!({
            "schema": "kagiroi.autogenesis.artifact_hashes.v1",
            "version": VERSION,
            "artifact_dir": path_str(artifact_dir),
            "artifacts": entries,
            "acceptance_eligible": entries.iter().all(|entry| {
                entry.get("exists").and_then(Value::as_bool) == Some(true)
            }),
        }),
    )
}

pub(super) fn command_output_value(output: std::io::Result<std::process::Output>) -> Value {
    match output {
        Ok(output) => json!({
            "status_code": output.status.code(),
            "status_success": output.status.success(),
            "stdout": String::from_utf8_lossy(&output.stdout),
            "stderr": String::from_utf8_lossy(&output.stderr),
        }),
        Err(err) => json!({
            "status_code": null,
            "status_success": false,
            "error": err.to_string(),
        }),
    }
}

pub(super) fn read_json(path: &Path) -> Result<Value> {
    serde_json::from_slice(&fs::read(path).with_context(|| format!("read {}", path.display()))?)
        .with_context(|| format!("parse {}", path.display()))
}

// Reserve old attempts against ordinary writers, even after retirement.
fn attempt_hex_component(component: &std::ffi::OsStr) -> bool {
    component.to_str().is_some_and(|value| {
        value.len() == 64
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

fn retired_attempt_root(path: &Path) -> Option<PathBuf> {
    let components = path.components().collect::<Vec<_>>();
    let index = components.windows(4).position(|window| {
        window[0].as_os_str() == std::ffi::OsStr::new("development-feedback-v1")
            && window[1].as_os_str() == std::ffi::OsStr::new("generations")
            && attempt_hex_component(window[2].as_os_str())
            && attempt_hex_component(window[3].as_os_str())
    })?;
    let mut root = PathBuf::new();
    for component in &components[..index + 4] {
        root.push(component.as_os_str());
    }
    Some(root)
}

fn is_retired_attempt(path: &Path) -> bool {
    retired_attempt_root(path).is_some()
}

pub(super) fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(value)?;
    if is_retired_attempt(path) {
        bail!(
            "retired development attempt is read-only: {}",
            path.display()
        );
    }
    write_regular_artifact_bytes(path, &bytes)
}

pub(super) fn write_binary_artifact(path: &Path, bytes: &[u8]) -> Result<()> {
    anyhow::ensure!(
        !is_retired_attempt(path),
        "retired development attempt is read-only"
    );
    write_regular_artifact_bytes(path, bytes)
}

fn write_regular_artifact_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("artifact.json");
    let mut last_collision = None;
    for attempt in 0..16u8 {
        let temp_path = parent.join(format!(
            ".{file_name}.{}.{}.{}.tmp",
            std::process::id(),
            now_ms(),
            attempt
        ));
        let mut temp = match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
        {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                last_collision = Some(err);
                continue;
            }
            Err(err) => {
                return Err(err)
                    .with_context(|| format!("create atomic temp {}", temp_path.display()));
            }
        };
        let write_result = (|| -> Result<()> {
            temp.write_all(&bytes)
                .with_context(|| format!("write atomic temp {}", temp_path.display()))?;
            temp.sync_all()
                .with_context(|| format!("sync atomic temp {}", temp_path.display()))?;
            drop(temp);
            fs::rename(&temp_path, path).with_context(|| {
                format!(
                    "publish atomic JSON {} -> {}",
                    temp_path.display(),
                    path.display()
                )
            })?;
            #[cfg(unix)]
            fs::File::open(parent)
                .and_then(|dir| dir.sync_all())
                .with_context(|| format!("sync artifact directory {}", parent.display()))?;
            Ok(())
        })();
        if write_result.is_err() {
            let _ = fs::remove_file(&temp_path);
        }
        return write_result;
    }
    Err(last_collision.unwrap_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "atomic JSON temp path collision budget exhausted",
        )
    }))
    .with_context(|| format!("allocate atomic temp for {}", path.display()))
}

pub(super) fn git_provenance_from_sources(sources: &[&Value]) -> Value {
    sources
        .iter()
        .find_map(|source| extract_git_provenance(source))
        .unwrap_or_else(|| git_provenance().unwrap_or_else(|err| json!({"error": err.to_string()})))
}

pub(super) fn extract_git_provenance(value: &Value) -> Option<Value> {
    if is_git_provenance_value(value) {
        return Some(value.clone());
    }
    [
        "/git",
        "/target/git",
        "/registry/git",
        "/registry/target/git",
        "/baseline/git",
        "/baseline/target/git",
        "/baseline_artifact/git",
        "/baseline_artifact/target/git",
        "/probe/git",
        "/probe/target/git",
        "/session/git",
        "/value/git",
        "/value/target/git",
        "/value/registry/git",
        "/value/registry/target/git",
        "/value/baseline/git",
        "/value/baseline/target/git",
        "/value/restore_receipt/git",
        "/initial_probe/git",
        "/initial_probe/baseline_artifact/git",
        "/final_probe/git",
        "/final_probe/baseline_artifact/git",
        "/dev_loop_closeout/git",
        "/dev_loop_closeout/session/git",
    ]
    .iter()
    .filter_map(|pointer| value.pointer(pointer))
    .find(|candidate| is_git_provenance_value(candidate))
    .cloned()
}

pub(super) fn is_git_provenance_value(value: &Value) -> bool {
    value
        .get("commit")
        .and_then(Value::as_str)
        .is_some_and(|commit| !commit.trim().is_empty())
}

fn parse_head_observation(text: &str) -> Result<(&str, &str, &str)> {
    let mut lines = text.lines();
    let commit = lines.next().context("missing HEAD")?;
    let tree = lines.next().context("missing HEAD tree")?;
    let reference = lines.next().context("missing symbolic HEAD")?;
    if lines.next().is_some()
        || !matches!(commit.len(), 40 | 64)
        || commit.len() != tree.len()
        || !commit
            .bytes()
            .chain(tree.bytes())
            .all(|b| b.is_ascii_hexdigit())
    {
        bail!("invalid HEAD or tree in Git observation");
    }
    let branch = match reference {
        "HEAD" => "", // Detached HEAD, just like git branch --show-current.
        other => other
            .strip_prefix("refs/heads/")
            .filter(|name| !name.is_empty())
            .context("HEAD does not point to a local branch")?
            .trim(),
    };
    Ok((commit, tree, branch))
}

#[test]
fn git_head_observation_preserves_branch_names_and_rejects_incomplete_output() {
    for width in [40, 64] {
        let ids = format!("{}\n{}\n", "a".repeat(width), "b".repeat(width));
        for (name, expected) in [("refs/heads/codex/検査", "codex/検査"), ("HEAD", "")] {
            let input = format!("{ids}{name}");
            let (commit, tree, branch) = parse_head_observation(&input).unwrap();
            assert_eq!(commit, "a".repeat(width));
            assert_eq!(tree, "b".repeat(width));
            assert_eq!(branch, expected);
        }
        for suffix in ["", "refs/heads/", "refs/tags/x", "HEAD\nextra"] {
            assert!(parse_head_observation(&format!("{ids}{suffix}")).is_err());
        }
    }
}

pub(super) fn git_provenance() -> Result<Value> {
    // Request the full symbolic ref only for the final argument. Keep the
    // worktree observation fresh on every call, including after a patch.
    let head = capture(
        "git",
        &[
            "rev-parse",
            "HEAD",
            "HEAD^{tree}",
            "--symbolic-full-name",
            "HEAD",
        ],
    )?;
    let (commit, tree, branch) = parse_head_observation(&head)?;
    let status = capture("git", &["status", "--short"])?;
    let status_porcelain = status
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(str::to_string)
        .collect::<Vec<_>>();
    let commit_digest = sha256_text(commit);
    let tree_digest = sha256_text(tree);
    let status_digest = sha256_text(&status);
    Ok(json!({
        "schema": "kagiroi.git_provenance.v1",
        "commit": commit,
        "commit_digest": format!("sha256:{commit_digest}"),
        "tree": tree,
        "tree_digest": format!("sha256:{tree_digest}"),
        "branch": branch,
        "dirty": !status_porcelain.is_empty(),
        "status_porcelain": status_porcelain,
        "status_digest": format!("sha256:{status_digest}"),
    }))
}

pub(super) fn capture(program: &str, args: &[&str]) -> Result<String> {
    let mut command = Command::new(program);
    if program == "git" {
        let checkout = crate::env::env_utils::try_workspace_root()
            .context("resolve the checkout for Git capture")?;
        command.current_dir(checkout);
    }
    let output = command
        .args(args)
        .output()
        .with_context(|| format!("run {program} {}", args.join(" ")))?;
    if !output.status.success() {
        bail!(
            "{program} {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Names one run. A run names its temporary worktree after this, and two runs
/// of one process can start in the same millisecond, so the number always grows.
pub(super) fn run_id(prefix: &str, git: &Value) -> String {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = now_ms() as u64;
    let last = LAST
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |last| {
            Some(now.max(last + 1))
        })
        .unwrap_or_default();
    let number = now.max(last + 1);
    let commit = git
        .get("commit")
        .and_then(Value::as_str)
        .unwrap_or("unknown-commit");
    format!("{prefix}-{number}-{commit}")
}

pub(super) fn sha256_file(path: &Path) -> Result<String> {
    let bytes = fs::read(path).with_context(|| format!("read {}", path.display()))?;
    let digest = Sha256::digest(bytes);
    Ok(format!("{digest:x}"))
}

pub(super) fn sha256_json(value: &Value) -> String {
    format!("sha256:{}", sha256_text(&value.to_string()))
}

pub(super) fn sha256_text(value: &str) -> String {
    let digest = Sha256::digest(value.as_bytes());
    format!("{digest:x}")
}

pub(super) fn result_value(result: &Result<Value>) -> Value {
    match result {
        Ok(value) => value.clone(),
        Err(err) => json!({"error": err.to_string()}),
    }
}

pub(super) fn path_str(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

pub(super) fn file_digest_evidence(path: &Path) -> Value {
    json!({
        "path": path_str(path),
        "exists": path.is_file(),
        "digest": sha256_file(path).ok().map(|digest| format!("sha256:{digest}")),
    })
}

pub(super) fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}
