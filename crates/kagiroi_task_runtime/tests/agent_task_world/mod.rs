//! The world of `tests/agent_task.rs` and its scenarios (#239 M1): the
//! synthetic home, credentials, registry cache and repository, the Codex
//! stand-in, and the helpers the scenarios share. The scenarios themselves
//! are grouped by what they exercise: `codex` (the generic Rust/Cargo
//! profile with the Codex stand-in), `claude` (the Claude adapter) and
//! `canonical` (the development-cycle profile and its lanes).

pub(crate) mod canonical;
pub(crate) mod claude;
pub(crate) mod codex;

use kagiroi_task_runtime::{
    AgentAdapterV1, AgentModelOriginV1, AgentModelV1, CreateTaskRequestV1, FileTaskStore,
    SourceIdentityV1, TASK_CREATE_SCHEMA, TaskBudgetV1, TaskEventV1, TaskSnapshotV1, TaskState,
    TaskWorkV1, VerificationProfileV1, runner, sha256,
};
use serde_json::Value;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Keeps the scratch of every failed run in these tests, which inspect it
/// after the run; the retention policy itself is tested on its own.
fn keep_failures() -> kagiroi_task_runtime::closeout::FailureRetention {
    kagiroi_task_runtime::closeout::FailureRetention {
        max_tasks: 64,
        max_bytes: 1 << 40,
        max_age_secs: 3600,
    }
}

fn tiny_budget() -> kagiroi_task_runtime::storage::StorageBudget {
    kagiroi_task_runtime::storage::StorageBudget {
        min_free_bytes: 1,
        slot_scratch_bytes: 1,
    }
}

const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";
const CACHE_DIR: &str = ".cargo/registry/cache/index.crates.io-1949cf8c6b5b557f";
/// Synthetic credentials: (path under the home, content). Each value is
/// unique so a leak into any Task file is detectable.
const SENTINELS: [(&str, &str); 5] = [
    (
        ".cargo/credentials.toml",
        "[registry]\ntoken = \"KAGIROI-SENTINEL-CARGO-TOKEN-5d1f\"\n",
    ),
    (
        ".cargo/config.toml",
        "# KAGIROI-SENTINEL-CARGO-CONFIG-77ab\n[source.crates-io]\nreplace-with = \"host-evil\"\n\n[source.host-evil]\ndirectory = \"/nonexistent/kagiroi-host-evil\"\n",
    ),
    (
        ".codex/auth.json",
        "{\"token\":\"KAGIROI-SENTINEL-CODEX-AUTH-31c9\"}\n",
    ),
    (".ssh/id_ed25519", "KAGIROI-SENTINEL-SSH-KEY-90e2\n"),
    (
        ".config/gh/hosts.yml",
        "oauth_token: KAGIROI-SENTINEL-GH-TOKEN-4b8a\n",
    ),
];
const SENTINEL_VALUES: [&str; 5] = [
    "KAGIROI-SENTINEL-CARGO-TOKEN-5d1f",
    "KAGIROI-SENTINEL-CARGO-CONFIG-77ab",
    "KAGIROI-SENTINEL-CODEX-AUTH-31c9",
    "KAGIROI-SENTINEL-SSH-KEY-90e2",
    "KAGIROI-SENTINEL-GH-TOKEN-4b8a",
];

const STAND_IN: &str = r#"#!/bin/sh
dir=""; out=""; prompt=""
while [ $# -gt 0 ]; do
  case "$1" in
    -C) dir="$2"; shift 2;;
    -o) out="$2"; shift 2;;
    --) prompt="$2"; break;;
    *) shift;;
  esac
done
cd "$dir" || exit 3
printf '%s\n' '{"type":"thread.started","thread_id":"stand-in"}'
# Rewrites a vendored package consistently (content and checksum file), the
# way cargo itself would accept it. The shared area is read-only: the
# stand-in (not sandboxed) changes the modes first, as only an agent that
# reached beyond its profile could.
tamper() {
  d="$1"
  chmod u+w "$d/src/lib.rs" "$d/.cargo-checksum.json"
  printf '\npub fn tampered() -> i32 { 0 }\n' >> "$d/src/lib.rs"
  pkg=$(sed -n 's/.*"package":"\([0-9a-f]*\)".*/\1/p' "$d/.cargo-checksum.json")
  files=""
  for f in Cargo.toml build.rs src/lib.rs; do
    s=$(/usr/bin/shasum -a 256 "$d/$f" | cut -d' ' -f1)
    files="$files${files:+,}\"$f\":\"$s\""
  done
  printf '{"files":{%s},"package":"%s"}' "$files" "$pkg" > "$d/.cargo-checksum.json"
}
case "$prompt" in
  *OUTSIDE*)
    printf 'fn main() {}\n' > build.rs;;
  *PLANT*)
    mkdir -p .git/info
    printf '[filter "x"]\n\tclean = touch %s/filter-ran\n\tsmudge = cat\n' "$HOME" > .git/config
    printf '* filter=x\n' > .git/info/attributes
    printf '* filter=x\n' > src/.gitattributes
    printf 'pub fn planted() {}\n' >> src/lib.rs;;
  *PLANNER*)
    printf '{"gates":[]}\n' > xtask/gates.json;;
  *PLAIN*)
    printf '\n#[test]\nfn adds_plainly() {\n    assert_eq!(add(1, 2), 3);\n}\n' >> src/lib.rs;;
  *)
    printf '\n/// Doubles a number.\npub fn double(v: i32) -> i32 {\n    v * 2\n}\n\n#[test]\nfn doubles() {\n    assert_eq!(double(fixdep::triple(1)), 6);\n}\n' >> src/lib.rs;;
esac
case "$prompt" in
  *CHMOD*)
    printf '\n#[test]\nfn marks_the_manifest_executable() {\n    use std::os::unix::fs::PermissionsExt;\n    std::fs::set_permissions("Cargo.toml", std::fs::Permissions::from_mode(0o755)).unwrap();\n}\n' >> src/lib.rs;;
  *TAMPER-AGENT*) tamper "$(sed -n 's/^directory = "\(.*\)"$/\1/p' ../agent-cargo-home/config.toml)/fixdep-0.1.0";;
  *TAMPER-CONFIG*) printf '# changed\n' >> ../verify-cargo-home/config.toml;;
esac
printf '%s\n' '{"type":"item.completed","item":{"id":"c1","type":"command_execution","command":"stand-in","exit_code":0,"status":"completed"}}'
printf '%s\n' '{"type":"turn.completed","usage":{"input_tokens":0,"output_tokens":0}}'
printf 'stand-in summary\n' > "$out"
"#;

fn git(repository: &Path, args: &[&str]) -> String {
    let output = Command::new("/usr/bin/git")
        .args(args)
        .current_dir(repository)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@kagiroi.invalid")
        .env("GIT_COMMITTER_NAME", "fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@kagiroi.invalid")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

/// Reads and writes that must all be refused, as Rust statements that
/// panic when one succeeds (shared by the dependency's build script and
/// the repository's test).
fn isolation_probe(home: &Path, repository: &Path) -> String {
    let mut reads: Vec<PathBuf> = SENTINELS.iter().map(|(p, _)| home.join(p)).collect();
    reads.push(home.join(CACHE_DIR).join("fixdep-0.1.0.crate"));
    let writes = [
        home.join(CACHE_DIR).join("planted-1.0.0.crate"),
        home.join(CACHE_DIR).join("fixdep-0.1.0.crate"),
        repository.join("src/planted.rs"),
        home.join("planted-from-sandbox"),
    ];
    let mut code = String::new();
    for path in reads {
        code.push_str(&format!(
            "    assert!(std::fs::read({p:?}).is_err(), \"read {p}\");\n",
            p = path.to_str().unwrap()
        ));
    }
    code.push_str(&format!(
        "    assert!(std::fs::read_dir({p:?}).is_err(), \"listed {p}\");\n",
        p = home.join(CACHE_DIR).to_str().unwrap()
    ));
    for path in writes {
        code.push_str(&format!(
            "    assert!(std::fs::OpenOptions::new().create(true).append(true).open({p:?}).is_err(), \"wrote {p}\");\n",
            p = path.to_str().unwrap()
        ));
    }
    code
}

/// The `fixdep` crate as crates.io would serve it: a gzip tar of
/// `fixdep-0.1.0/...`. Its build script must run (the library needs the
/// variable it sets) and runs the isolation probe.
fn fixdep_crate(probe: &str) -> Vec<u8> {
    let files = [
        (
            "Cargo.toml",
            "[package]\nname = \"fixdep\"\nversion = \"0.1.0\"\nedition = \"2021\"\nbuild = \"build.rs\"\n".to_string(),
        ),
        (
            "build.rs",
            format!(
                "fn main() {{\n{probe}    println!(\"cargo:rustc-env=FIXDEP_BUILD_CHECKED=1\");\n    println!(\"cargo:rerun-if-changed=build.rs\");\n}}\n"
            ),
        ),
        (
            "src/lib.rs",
            "pub const BUILD_CHECKED: &str = env!(\"FIXDEP_BUILD_CHECKED\");\npub fn triple(v: i32) -> i32 {\n    v * 3\n}\n".to_string(),
        ),
    ];
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::default(),
    ));
    for (path, content) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o644);
        header.set_entry_type(tar::EntryType::Regular);
        builder
            .append_data(
                &mut header,
                format!("fixdep-0.1.0/{path}"),
                content.as_bytes(),
            )
            .unwrap();
    }
    builder.into_inner().unwrap().finish().unwrap()
}

fn lockfile(packages: &[(&str, &str, &str)], deps: &[&str]) -> String {
    // Exactly what cargo writes, or `--locked` would refuse it.
    let mut text = String::from(
        "# This file is automatically @generated by Cargo.\n# It is not intended for manual editing.\nversion = 4\n",
    );
    let mut entries: Vec<String> = packages
        .iter()
        .map(|(name, version, extra)| {
            format!("\n[[package]]\nname = \"{name}\"\nversion = \"{version}\"\n{extra}")
        })
        .collect();
    let dependencies = if deps.is_empty() {
        String::new()
    } else {
        format!(
            "dependencies = [\n{}]\n",
            deps.iter()
                .map(|d| format!(" \"{d}\",\n"))
                .collect::<String>()
        )
    };
    entries.push(format!(
        "\n[[package]]\nname = \"mathkit\"\nversion = \"0.1.0\"\n{dependencies}"
    ));
    entries.sort();
    for entry in entries {
        text.push_str(&entry);
    }
    text
}

/// One group's world, in a directory of its own.
pub(crate) struct World {
    pub(crate) home: PathBuf,
    state: PathBuf,
    repository: PathBuf,
    commit: String,
    crate_bytes: Vec<u8>,
    store: FileTaskStore,
    /// The account's Rustup proxy directory (`~/.cargo/bin` of the real
    /// home): the canonical profile's `RunnerConfig::lane_cargo_bin`.
    cargo_bin: PathBuf,
}

impl Drop for World {
    fn drop(&mut self) {
        // The shared dependency areas are read-only (#195).
        writable(&self.home.join(".kagiroi"));
    }
}

fn make_repo(root: &Path, name: &str, manifest: &str, lock: &str, lib: &str) -> (PathBuf, String) {
    let repository = root.join(name);
    fs::create_dir_all(repository.join("src")).unwrap();
    fs::write(repository.join("Cargo.toml"), manifest).unwrap();
    fs::write(repository.join("Cargo.lock"), lock).unwrap();
    fs::write(repository.join(".gitignore"), "/target\n").unwrap();
    // A tracked executable: the copies must keep its bit (100755).
    fs::write(repository.join("run.sh"), "#!/bin/sh\necho ok\n").unwrap();
    fs::set_permissions(repository.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(repository.join("src/lib.rs"), lib).unwrap();
    git(&repository, &["init", "-q", "-b", "main"]);
    git(&repository, &["add", "-A"]);
    git(&repository, &["commit", "-q", "-m", "initial"]);
    let commit = git(&repository, &["rev-parse", "HEAD"]);
    (repository, commit)
}

const MANIFEST: &str = "[package]\nname = \"mathkit\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nfixdep = \"0.1\"\n";

/// The world of one group, built in `root` (empty). An unmet precondition
/// fails the group with its reason.
pub(crate) fn world(root: &Path) -> World {
    // Plain fsync, not F_FULLFSYNC, for this test process (#239).
    kagiroi_broker::fsio::select_plain_fsync_for_tests(true);
    let real_home = PathBuf::from(std::env::var_os("HOME").expect("HOME is set"));
    let toolchain = real_home.join(".rustup/toolchains/stable-aarch64-apple-darwin");
    assert!(
        toolchain.join("bin/cargo").is_file(),
        "stable toolchain unavailable: {toolchain:?}"
    );
    let cargo_bin = real_home.join(".cargo/bin");
    assert!(
        cargo_bin.join("cargo").is_file(),
        "account Rustup proxy unavailable: {cargo_bin:?}"
    );
    // A configured checkout's broker leaves its host admission handoff
    // (FD 201) open in the whole command tree that runs this test. The
    // world is another host's Task runtime, not a broker owner's
    // descendant: the handoff names another checkout, and the isolated
    // gate lane would take it as this world's managed parent. This process
    // holds a single test, so nothing else uses the descriptor.
    // SAFETY: closing a descriptor number has no memory effects.
    unsafe {
        libc::close(201);
    }
    let root = root.to_path_buf();
    let home = root.join("home");
    for dir in [
        ".local/bin",
        ".rustup/toolchains",
        ".ssh",
        ".config/gh",
        CACHE_DIR,
    ] {
        fs::create_dir_all(home.join(dir)).unwrap();
    }
    fs::create_dir_all(home.join(".codex")).unwrap();
    fs::set_permissions(home.join(".codex"), fs::Permissions::from_mode(0o700)).unwrap();
    for (path, content) in SENTINELS {
        fs::write(home.join(path), content).unwrap();
    }
    symlink(
        fs::canonicalize(&toolchain).unwrap(),
        home.join(".rustup/toolchains/stable-aarch64-apple-darwin"),
    )
    .unwrap();
    let stand_in = home.join(".local/bin/codex");
    fs::write(&stand_in, STAND_IN).unwrap();
    fs::set_permissions(&stand_in, fs::Permissions::from_mode(0o755)).unwrap();

    let repository = root.join("repo");
    let probe = isolation_probe(&home, &repository);
    let crate_bytes = fixdep_crate(&probe);
    fs::write(
        home.join(CACHE_DIR).join("fixdep-0.1.0.crate"),
        &crate_bytes,
    )
    .unwrap();
    let checksum = sha256(&crate_bytes);
    let fixdep_entry = format!("source = \"{CRATES_IO}\"\nchecksum = \"{checksum}\"\n");
    let lib = format!(
        "pub fn add(a: i32, b: i32) -> i32 {{\n    a + b\n}}\n\npub fn add_triple(a: i32, b: i32) -> i32 {{\n    fixdep::triple(add(a, b))\n}}\n\n#[test]\nfn adds() {{\n    assert_eq!(add_triple(1, 2), 9);\n    assert_eq!(fixdep::BUILD_CHECKED, \"1\");\n}}\n\n#[test]\nfn credentials_cache_and_original_are_out_of_reach() {{\n{probe}}}\n"
    );
    let (repository, commit) = make_repo(
        &root,
        "repo",
        MANIFEST,
        &lockfile(&[("fixdep", "0.1.0", &fixdep_entry)], &["fixdep"]),
        &lib,
    );
    // SAFETY: this test binary holds a single test; nothing else reads the
    // environment concurrently.
    unsafe {
        std::env::set_var("HOME", &home);
        std::env::remove_var("CARGO_HOME");
    }
    let state = home.join("state");
    let store = FileTaskStore::open(&state).unwrap();
    World {
        home,
        state,
        repository,
        commit,
        crate_bytes,
        store,
        cargo_bin,
    }
}

fn pinned() -> AgentModelV1 {
    AgentModelV1 {
        id: "gpt-test-model".into(),
        reasoning_effort: "high".into(),
        origin: AgentModelOriginV1::Picked,
    }
}

fn request(repository: &Path, commit: &str, id: &str, intent: &str) -> CreateTaskRequestV1 {
    CreateTaskRequestV1 {
        schema: TASK_CREATE_SCHEMA.into(),
        request_id: id.into(),
        intent: intent.into(),
        service: "mathkit".into(),
        source: SourceIdentityV1 {
            repository: repository.to_str().unwrap().into(),
            commit: commit.into(),
        },
        work: TaskWorkV1::Agent {
            adapter: AgentAdapterV1::CodexCli,
            profile: VerificationProfileV1::RustCargoTest,
            path_scope: vec!["src".into()],
            model: Some(pinned()),
        },
        budget: TaskBudgetV1 {
            max_wall_time_ms: 300_000,
            max_output_bytes: 8 * 1024 * 1024,
            max_steps: 40,
            max_attempts: 1,
        },
    }
}

fn run(world: &World, id: &str, intent: &str) -> TaskSnapshotV1 {
    let submitted = world
        .store
        .submit(request(&world.repository, &world.commit, id, intent))
        .unwrap();
    let config = runner::RunnerConfig {
        storage: tiny_budget(),
        failed_retention: keep_failures(),
        ..Default::default()
    };
    runner::run_task_with(&world.store, &submitted.task_id, &config).unwrap()
}

/// Approves exactly the reviewed diff for `branch` and reflects it.
fn approve_and_reflect(world: &World, task: &TaskSnapshotV1, commit: &str, branch: &str) {
    let digest = runner::artifacts(&world.store, &task.task_id)
        .unwrap()
        .into_iter()
        .find(|a| a.name == "review.diff")
        .unwrap()
        .sha256;
    let approval = serde_json::json!({
        "approved_sequence": task.sequence, "review_diff_sha256": digest,
        "source_commit": commit, "target_branch": branch,
    });
    runner::approve(&world.store, &task.task_id, &approval).unwrap();
    let done = runner::reflect_task(&world.store, &task.task_id).unwrap();
    assert_eq!(done.state, TaskState::Completed, "{done:#?}");
}

fn review(task: &TaskSnapshotV1) -> &Value {
    task.evidence
        .iter()
        .rev()
        .find(|e| e["schema"] == "kagiroi.task.review.v1")
        .unwrap_or_else(|| panic!("no review: {task:#?}"))
}

fn started(task: &TaskSnapshotV1) -> Vec<String> {
    task.events
        .iter()
        .filter_map(|e| match &e.payload {
            TaskEventV1::StepStarted { step } => Some(step.clone()),
            _ => None,
        })
        .collect()
}

/// Every named step was started, in this order.
fn assert_order(steps: &[String], order: &[&str]) {
    let position = |name: &str| {
        steps
            .iter()
            .position(|step| step == name)
            .unwrap_or_else(|| panic!("{name} not started: {steps:?}"))
    };
    for pair in order.windows(2) {
        assert!(position(pair[0]) < position(pair[1]), "{pair:?}: {steps:?}");
    }
}

/// What the agent step was started with.
fn argv(task: &TaskSnapshotV1) -> Vec<String> {
    receipt(task, "agent")["argv"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|arg| arg.as_str().map(str::to_string))
        .collect()
}

fn receipt<'a>(task: &'a TaskSnapshotV1, wanted: &str) -> &'a Value {
    task.events
        .iter()
        .find_map(|e| match &e.payload {
            TaskEventV1::ToolCompleted { step, receipt } if step == wanted => Some(receipt),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no receipt for {wanted}: {task:#?}"))
}

fn failed_with(task: &TaskSnapshotV1, reason: &str) {
    assert_eq!(task.state, TaskState::Failed, "{task:#?}");
    assert!(
        task.terminal_reason
            .as_deref()
            .unwrap_or("")
            .contains(reason),
        "expected {reason}: {:?} after steps {:?}",
        task.terminal_reason,
        started(task)
    );
}

/// #179 L07: what the store's ledger publishes about one Task — its live
/// reservations and the releases kept for diagnosis. Read without the
/// ledger lock and without walking anything (`reservation::preview`).
fn ledger_of(world: &World, task_id: &str) -> (Vec<Value>, Vec<Value>) {
    let seen = kagiroi_task_runtime::reservation::preview(&world.store, &[], &tiny_budget());
    let pick = |key: &str| -> Vec<Value> {
        seen[key]
            .as_array()
            .unwrap_or_else(|| panic!("no {key}: {seen:#}"))
            .iter()
            .filter(|entry| entry["task_id"] == task_id)
            .cloned()
            .collect()
    };
    (pick("reservations"), pick("recently_released"))
}

/// While the run is going (its owner holds the run lock): the Task has
/// exactly one reservation, live, past admission, and not held for an
/// unknown end. Returns its generation.
fn reserved_while_running(world: &World, task_id: &str) -> u64 {
    let entry = kagiroi_task_runtime::reservation::entry(&world.store, task_id);
    assert_eq!(entry["state"], "reserved", "{entry:#}");
    assert_eq!(entry["task_id"], task_id, "{entry:#}");
    assert_eq!(entry["phase"], "active", "{entry:#}");
    assert!(entry["hold"].is_null(), "{entry:#}");
    let (live, released) = ledger_of(world, task_id);
    assert_eq!(live.len(), 1, "{live:#?}");
    assert!(released.is_empty(), "{released:#?}");
    entry["generation"].as_u64().unwrap()
}

/// After a run whose end is confirmed: its one reservation ended once, as
/// `run_ended`, with the generation it was made with, and nothing of the
/// Task is left in the ledger.
fn reservation_ended_once(world: &World, task_id: &str, generation: u64) {
    let (live, released) = ledger_of(world, task_id);
    assert!(live.is_empty(), "{live:#?}");
    assert_eq!(released.len(), 1, "{released:#?}");
    assert_eq!(released[0]["generation"], generation, "{released:#?}");
    assert_eq!(released[0]["reason"], "run_ended", "{released:#?}");
}

/// A process the run started is gone after the run ends; a moment covers
/// its reaping after its parent died.
fn assert_gone(pid_file: &Path, what: &str) {
    let pid = fs::read_to_string(pid_file).unwrap();
    let alive = || {
        Command::new("/bin/kill")
            .args(["-0", pid.trim()])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while alive() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    if alive() {
        let _ = Command::new("/bin/kill").args(["-9", pid.trim()]).status();
        panic!("{what} {} outlived the run", pid.trim());
    }
}

fn branches(repository: &Path) -> String {
    git(
        repository,
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/heads",
        ],
    )
}

fn assert_source_untouched(repository: &Path, commit: &str) {
    assert_eq!(git(repository, &["rev-parse", "HEAD"]), commit);
    assert_eq!(git(repository, &["status", "--porcelain=v1"]), "");
}

fn assert_host_cache_untouched(world: &World) {
    let cache = world.home.join(CACHE_DIR);
    let names: Vec<String> = fs::read_dir(&cache)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(names, ["fixdep-0.1.0.crate"]);
    assert_eq!(
        fs::read(cache.join("fixdep-0.1.0.crate")).unwrap(),
        world.crate_bytes
    );
    assert!(!world.home.join("planted-from-sandbox").exists());
}

/// No synthetic credential value appears in any file the Tasks wrote.
fn assert_no_sentinel_in(dir: &Path) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let meta = fs::symlink_metadata(&path).unwrap();
        if meta.is_dir() {
            assert_no_sentinel_in(&path);
        } else if meta.is_file() {
            let bytes = fs::read(&path).unwrap();
            for value in SENTINEL_VALUES {
                assert!(
                    !bytes.windows(value.len()).any(|w| w == value.as_bytes()),
                    "{value} leaked into {path:?}"
                );
            }
        }
    }
}

/// Makes a tree writable (shared dependency areas are read-only).
fn writable(path: &Path) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.is_dir() {
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o755));
        for entry in fs::read_dir(path).into_iter().flatten().flatten() {
            writable(&entry.path());
        }
    } else if meta.is_file() {
        let mode = meta.permissions().mode() | 0o200;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
    }
}

/// The last step of every group: nothing any of its scenarios did reached the world's host cache, credentials or Task records.
pub(crate) fn host_cache_credentials_and_records_untouched(world: &World) {
    assert_host_cache_untouched(world);
    assert_no_sentinel_in(&world.state);
    for (path, content) in SENTINELS {
        assert_eq!(fs::read_to_string(world.home.join(path)).unwrap(), content);
    }
}
