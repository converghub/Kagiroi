//! Trusted, finite bootstrap entry: only the canonical broker installer.
//! Prepared with an already trusted broker; links no broker or Task runtime.
use admission::managed::{
    self, Completion, ExecutionClass, FeedbackKind, Owner, Phase, RootRequest, Terminal, Work,
};
use kagiroi_host_admission::{
    self as admission, AdmissionError, HostRamConfig, Stored, TaskOwner, Verdict, Waiter,
    WaiterVerdict,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const SCHEMA: &str = "kagiroi.host_admission.bootstrap.v1";
const ENTRY: &str = "out/admission/bin/kagiroi-admission-bootstrap";
const LOCK: &str = "out/admission/entry-lock.v1.json";
const SUPERVISOR: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../kagiroi_task_runtime/src/supervisor_tree.py"
));
const MAX_JSON: u64 = 1024 * 1024;
static CANCELLED: AtomicBool = AtomicBool::new(false);

type Result<T> = std::result::Result<T, AdmissionError>;
fn blocked(reason: &str) -> AdmissionError {
    AdmissionError::Rejected(reason.into())
}
fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn stamp(meta: &fs::Metadata) -> (u64, u64, u64, i64, i64, i64, i64, u32, u64) {
    (
        meta.dev(),
        meta.ino(),
        meta.size(),
        meta.mtime(),
        meta.mtime_nsec(),
        meta.ctime(),
        meta.ctime_nsec(),
        meta.mode(),
        meta.nlink(),
    )
}
fn read_private(path: &Path) -> Result<Vec<u8>> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let before = file.metadata()?;
    if !before.is_file()
        || before.nlink() != 1
        || before.uid() != unsafe { libc::geteuid() }
        || before.mode() & 0o077 != 0
        || before.len() > MAX_JSON
    {
        return Err(blocked("bootstrap_artifact_identity_invalid"));
    }
    let mut bytes = Vec::new();
    (&mut file).take(MAX_JSON + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_JSON
        || stamp(&before) != stamp(&file.metadata()?)
        || stamp(&before) != stamp(&fs::symlink_metadata(path)?)
    {
        return Err(blocked("bootstrap_artifact_changed"));
    }
    Ok(bytes)
}
fn read_json(path: &Path) -> Result<Value> {
    serde_json::from_slice(&read_private(path)?)
        .map_err(|_| blocked("bootstrap_artifact_json_invalid"))
}
fn publish(path: &Path, value: &Value) -> Result<()> {
    let bytes =
        serde_json::to_vec_pretty(value).map_err(|_| blocked("bootstrap_json_encode_failed"))?;
    if bytes.len() as u64 > MAX_JSON {
        return Err(blocked("bootstrap_artifact_too_large"));
    }
    let temporary = path.with_extension(format!("{}.tmp", nonce()?));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&temporary)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    fs::rename(&temporary, path)?;
    File::open(
        path.parent()
            .ok_or_else(|| blocked("bootstrap_artifact_parent_missing"))?,
    )?
    .sync_all()?;
    Ok(())
}
fn nonce() -> Result<String> {
    let mut bytes = [0u8; 32];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(digest(&bytes))
}
fn file_digest(path: &Path) -> Result<String> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let before = file.metadata()?;
    if !before.is_file()
        || before.nlink() != 1
        || before.uid() != unsafe { libc::geteuid() }
        || before.mode() & 0o022 != 0
    {
        return Err(blocked("bootstrap_executable_identity_invalid"));
    }
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    if stamp(&before) != stamp(&file.metadata()?)
        || stamp(&before) != stamp(&fs::symlink_metadata(path)?)
    {
        return Err(blocked("bootstrap_executable_changed"));
    }
    Ok(format!("{:x}", hash.finalize()))
}
fn git(root: &Path, arguments: &[&str]) -> Result<Vec<u8>> {
    let output = Command::new("/usr/bin/git")
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(arguments)
        .current_dir(root)
        .stdin(Stdio::null())
        .output()?;
    if !output.status.success() || output.stdout.len() > 8 * 1024 * 1024 {
        return Err(blocked("bootstrap_source_query_failed"));
    }
    Ok(output.stdout)
}
fn source(root: &Path) -> Result<String> {
    // The initial entry can be installed only from committed source. The exact
    // installer also checks its narrower broker source closure before/after build.
    if !git(
        root,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignored=no",
        ],
    )?
    .is_empty()
    {
        return Err(blocked("bootstrap_source_dirty"));
    }
    Ok(digest(&git(
        root,
        &["rev-parse", "--verify", "HEAD^{tree}"],
    )?))
}
fn root_and_entry() -> Result<(PathBuf, String)> {
    let exe = std::env::current_exe()?;
    let mut root = exe.clone();
    for _ in 0..4 {
        root.pop();
    }
    if root.join(ENTRY) != exe
        || fs::canonicalize(&root)? != root
        || std::env::current_dir()? != root
    {
        return Err(blocked("bootstrap_checkout_mismatch"));
    }
    let lock = read_json(&root.join(LOCK))?;
    let actual = file_digest(&exe)?;
    if lock["schema"] != "kagiroi.host_admission.bootstrap_entry.v1"
        || lock["checkout_root"].as_str() != root.to_str()
        || lock["entry"] != ENTRY
        || lock["binary_sha256"] != actual
        || lock["supervisor_sha256"] != digest(SUPERVISOR.as_bytes())
    {
        return Err(blocked("bootstrap_entry_lock_invalid"));
    }
    let generation = source(&root)?;
    if lock["source_generation"] != generation {
        return Err(blocked("bootstrap_entry_source_stale"));
    }
    Ok((root, generation))
}
#[cfg(target_os = "macos")]
fn birth() -> Result<String> {
    let pid = std::process::id();
    // Exact own-process identity, not a PID liveness approximation.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>();
    let n = unsafe {
        libc::proc_pidinfo(
            pid as i32,
            libc::PROC_PIDTBSDINFO,
            0,
            (&mut info as *mut libc::proc_bsdinfo).cast(),
            size as i32,
        )
    };
    if n != size as i32
        || info.pbi_pid != pid
        || info.pbi_start_tvsec == 0
        || info.pbi_start_tvusec >= 1_000_000
    {
        return Err(blocked("bootstrap_process_birth_unknown"));
    }
    Ok(format!(
        "darwin:{}:{}:{}",
        pid, info.pbi_start_tvsec, info.pbi_start_tvusec
    ))
}
#[cfg(not(target_os = "macos"))]
fn birth() -> Result<String> {
    Err(blocked("bootstrap_supervisor_platform_unsupported"))
}

extern "C" fn stop(_: libc::c_int) {
    CANCELLED.store(true, Ordering::SeqCst);
}
fn signals() -> Result<()> {
    for sig in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        if unsafe { libc::signal(sig, stop as *const () as libc::sighandler_t) } == libc::SIG_ERR {
            return Err(blocked("bootstrap_signal_setup_failed"));
        }
    }
    Ok(())
}
struct BootstrapHost {
    owner: Owner,
    receipt: PathBuf,
    argv: Vec<String>,
}
impl admission::Host for BootstrapHost {
    fn memory_bytes(&self) -> Option<u64> {
        admission::host_memory_bytes()
    }
    fn boot_session(&self) -> Option<String> {
        admission::boot_session()
    }
    fn settle_task_owner(&self, _: &TaskOwner) -> Verdict {
        Verdict::Keep
    }
    fn probe_waiter_owner(&self, _: &Waiter) -> WaiterVerdict {
        WaiterVerdict::Live
    }
}
fn confirmed(value: &Value, argv: &[String]) -> bool {
    admission::termination::supervisor_termination_confirmed(
        value,
        admission::termination::TREE_SUPERVISOR_SCHEMA,
        &json!(argv),
    )
}

impl managed::Host for BootstrapHost {
    fn verify_owner(&self, owner: &Owner) -> Result<()> {
        if CANCELLED.load(Ordering::SeqCst) {
            return Err(blocked("bootstrap_cancelled"));
        }
        if owner != &self.owner
            || owner.pid != std::process::id()
            || owner.process_birth != birth()?
            || admission::boot_session().as_deref() != Some(owner.boot_session.as_str())
        {
            return Err(blocked("bootstrap_owner_changed"));
        }
        Ok(())
    }
    fn verify_parent(&self, _: &Owner, _: &Owner) -> Result<()> {
        Err(blocked("bootstrap_parent_borrow_unsupported"))
    }
    fn verify_feedback(&self, _: &Owner, _: FeedbackKind) -> Result<()> {
        Err(blocked("bootstrap_is_heavy"))
    }
    fn verify_terminal(&self, owner: &Owner, terminal: &Terminal) -> Result<()> {
        if owner != &self.owner
            || terminal.reference != admission::path_text(&self.receipt)?
            || terminal.observation_scope != "process_group_plus_sampled_descendants"
        {
            return Err(blocked("bootstrap_terminal_owner_mismatch"));
        }
        let raw = read_private(&self.receipt)?;
        let value: Value =
            serde_json::from_slice(&raw).map_err(|_| blocked("bootstrap_terminal_json_invalid"))?;
        if digest(&raw) != terminal.bytes_digest || !confirmed(&value, &self.argv) {
            return Err(blocked("bootstrap_termination_unconfirmed"));
        }
        Ok(())
    }
}

fn private_directory(path: &Path) -> Result<()> {
    if !path.exists() {
        fs::create_dir_all(path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    let m = fs::symlink_metadata(path)?;
    if !m.is_dir() || m.uid() != unsafe { libc::geteuid() } || m.mode() & 0o077 != 0 {
        return Err(blocked("bootstrap_private_directory_invalid"));
    }
    Ok(())
}
/// Short checkout-local ownership CAS. This is not a second admission queue:
/// a concurrent or unknown installer blocks; no lock is held while RAM waits.
fn claim(root: &Path, owner: &Owner, run_dir: &Path) -> Result<()> {
    let dir = root.join("out/admission");
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(dir.join("bootstrap-owner.lock"))?;
    let lock_meta = lock.metadata()?;
    if !lock_meta.is_file()
        || lock_meta.nlink() != 1
        || lock_meta.uid() != unsafe { libc::geteuid() }
        || lock_meta.mode() & 0o077 != 0
    {
        return Err(blocked("bootstrap_owner_lock_invalid"));
    }
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err(blocked("bootstrap_owner_lock_busy"));
    }
    let active = dir.join("bootstrap-owner.v1.json");
    if active.exists() && read_json(&active)?["status"] != "ended" {
        return Err(blocked("bootstrap_prior_owner_end_unknown"));
    }
    publish(
        &active,
        &json!({"schema":SCHEMA,"owner":owner,"run_dir":run_dir,"status":"reserved"}),
    )?;
    Ok(())
}
fn close_claim(root: &Path, owner: &Owner, run_dir: &Path, ended: bool) -> Result<()> {
    let active = root.join("out/admission/bootstrap-owner.v1.json");
    if read_json(&active)?["owner"] != json!(owner) {
        return Err(blocked("bootstrap_owner_changed"));
    }
    publish(
        &active,
        &json!({"schema":SCHEMA,"owner":owner,"run_dir":run_dir,"status":if ended{"ended"}else{"held"}}),
    )
}
fn config() -> Result<HostRamConfig> {
    let mut config = HostRamConfig::default();
    match admission::read_stored(&config.dir()?)? {
        Stored::Absent => {}
        Stored::OtherContract(_) => return Err(blocked("host_ram_contract_mismatch")),
        Stored::Ledger(ledger) => {
            config.budget_permille = ledger.policy.budget_permille;
            config.xtask_producer_build_bytes = ledger.policy.xtask_producer_build_bytes;
            config.development_cycle_bytes = ledger.policy.development_cycle_bytes;
            config.feedback = ledger.policy.feedback.clone();
            config.max_root_grants = ledger.policy.max_root_grants;
            if config.policy() != ledger.policy {
                return Err(blocked("host_ram_policy_mismatch"));
            }
        }
    }
    Ok(config)
}
fn child_env(jobs: u64) -> Vec<(String, String)> {
    let allowed = [
        "HOME",
        "PATH",
        "RUSTUP_HOME",
        "CARGO_HOME",
        "TMPDIR",
        "SDKROOT",
        "DEVELOPER_DIR",
    ];
    let mut env: Vec<_> = allowed
        .iter()
        .filter_map(|key| {
            std::env::var(key)
                .ok()
                .map(|value| (key.to_string(), value))
        })
        .collect();
    env.push(("CARGO_BUILD_JOBS".into(), jobs.to_string()));
    env.push(("LC_ALL".into(), "C".into()));
    env
}
fn execute(root: &Path, generation: String, timeout: u64) -> Result<i32> {
    signals()?;
    let config = config()?;
    let run_nonce = nonce()?;
    let run_dir = root.join("out/admission/bootstrap").join(&run_nonce);
    private_directory(&run_dir)?;
    let receipt = run_dir.join("supervision.json");
    let argv = vec![
        "/usr/bin/python3".into(),
        "-I".into(),
        "-S".into(),
        "scripts/kagiroi_broker_install.py".into(),
    ];
    let owner = Owner {
        checkout: admission::path_text(root)?,
        checkout_identity: admission::dir_identity(root)?,
        action_digest: digest(&serde_json::to_vec(&json!({"argv":argv,"timeout_secs":timeout,
            "stage_bytes":config.xtask_producer_build_bytes,"class":"authority-free-local-diagnostic"})).unwrap()),
        source_generation: generation,
        epoch: 1,
        nonce: run_nonce,
        pid: std::process::id(),
        process_birth: birth()?,
        boot_session: admission::boot_session()
            .ok_or_else(|| blocked("bootstrap_boot_session_unknown"))?,
        scope: "broker-install".into(),
        phase: Phase::BrokerBootstrap,
        execution_class: ExecutionClass::AuthorityFreeLocalDiagnostic,
    };
    let host = BootstrapHost {
        owner: owner.clone(),
        receipt: receipt.clone(),
        argv: argv.clone(),
    };
    claim(root, &owner, &run_dir)?;
    publish(
        &run_dir.join("owner.json"),
        &json!({"schema":SCHEMA,"owner":owner,"argv":argv,"receipt":receipt,"acceptance_eligible":false,"release_proof":false}),
    )?;
    let started = Instant::now();
    let (records, lease) = match managed::acquire_root(
        &config,
        &RootRequest {
            owner: owner.clone(),
            bytes: config.xtask_producer_build_bytes,
            resident_bytes: config.xtask_producer_build_bytes,
            work: Work::Heavy,
        },
        started + Duration::from_secs(timeout),
        &host,
    ) {
        Ok(found) => found,
        Err(failure) => {
            publish(
                &run_dir.join("admission.json"),
                &json!({"attempts":failure.records,"error":failure.error.to_string()}),
            )?;
            close_claim(root, &owner, &run_dir, true)?;
            return Err(failure.error);
        }
    };
    publish(
        &run_dir.join("admission.json"),
        &json!({"attempts":records,"grant":lease.reference()}),
    )?;
    let remaining = Duration::from_secs(timeout).saturating_sub(started.elapsed());
    if remaining.is_zero() {
        let ended = managed::finish(&lease, Completion::NotStarted, &host)?;
        publish(&run_dir.join("settlement.json"), &ended)?;
        close_claim(root, &owner, &run_dir, true)?;
        return Err(blocked("bootstrap_deadline_before_start"));
    }
    // Exact installer has no -j/--config CLI override. Cargo's jobs environment
    // overrides Cargo config files. It bounds compile jobs, not test threads.
    let jobs = lease
        .bytes
        .saturating_sub(admission::CONTROLLER_HEADROOM_BYTES)
        / admission::PER_JOB_MEMORY_BYTES;
    if jobs == 0 {
        let ended = managed::finish(&lease, Completion::NotStarted, &host)?;
        publish(&run_dir.join("settlement.json"), &ended)?;
        close_claim(root, &owner, &run_dir, true)?;
        return Err(blocked("bootstrap_grant_below_compile_job"));
    }
    let spec = json!({"argv":argv,"cwd":root,"env":child_env(jobs),"timeout_ms":remaining.as_millis() as u64,
        "limits":{"memory_stop_bytes":lease.bytes,"nofile":4096,"fsize_bytes":32_u64<<30},
        "scan_roots":[root],"marked_roots":[],"receipt":receipt});
    publish(&run_dir.join("supervision-spec.json"), &spec)?;
    // Source inspection may spawn Git, so keep it outside the ledger lock.
    // The grant remains bounded and is returned as NotStarted on drift.
    if source(root)? != host.owner.source_generation {
        let ended = managed::finish(&lease, Completion::NotStarted, &host)?;
        publish(&run_dir.join("settlement.json"), &ended)?;
        close_claim(root, &owner, &run_dir, true)?;
        return Err(blocked("bootstrap_source_changed_before_start"));
    }
    if let Err(error) = managed::begin(&lease, &host) {
        let ended = managed::finish(&lease, Completion::NotStarted, &host)?;
        publish(&run_dir.join("settlement.json"), &ended)?;
        close_claim(root, &owner, &run_dir, true)?;
        return Err(error);
    }
    let launch = Command::new("/usr/bin/python3")
        .args(["-I", "-S", "-c", SUPERVISOR, &spec.to_string()])
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn();
    let mut supervisor = match launch {
        Ok(child) => child,
        Err(error) => {
            let held = managed::finish(
                &lease,
                Completion::Unknown(format!("supervisor_launch_error:{error}")),
                &host,
            )?;
            publish(&run_dir.join("settlement.json"), &held)?;
            close_claim(root, &owner, &run_dir, false)?;
            return Err(error.into());
        }
    };
    let mut input = supervisor.stdin.take();
    let until = Instant::now() + remaining + Duration::from_secs(5);
    let supervise_status = loop {
        match supervisor.try_wait() {
            Ok(Some(status)) => break Some(status),
            Err(_) => break None,
            Ok(None) => {}
        }
        if CANCELLED.load(Ordering::SeqCst) || Instant::now() >= until {
            drop(input.take());
        }
        if Instant::now() >= until + Duration::from_secs(5) {
            let _ = supervisor.kill();
            let _ = supervisor.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    drop(input);
    let raw = read_private(&receipt);
    let value = raw
        .as_ref()
        .ok()
        .and_then(|raw| serde_json::from_slice::<Value>(raw).ok());
    let known = supervise_status.is_some_and(|status| status.success())
        && value.as_ref().is_some_and(|v| confirmed(v, &argv));
    let completion = if known {
        Completion::Ended(Terminal {
            reference: admission::path_text(&receipt)?,
            bytes_digest: digest(raw.as_ref().unwrap()),
            observation_scope: "process_group_plus_sampled_descendants".into(),
        })
    } else {
        Completion::Unknown("bootstrap_supervision_end_unknown".into())
    };
    let ended = managed::finish(&lease, completion, &host)?;
    publish(&run_dir.join("settlement.json"), &ended)?;
    close_claim(root, &owner, &run_dir, known)?;
    let exit = value
        .as_ref()
        .filter(|v| v["outcome"] == "exited" && v["descendants_alive_after_exit_count"] == 0)
        .and_then(|v| v["exit_code"].as_i64())
        .and_then(|n| i32::try_from(n).ok())
        .unwrap_or(78);
    println!(
        "{}",
        json!({"schema":SCHEMA,"owner":owner,"evidence":run_dir,"cleanup_confirmed":known,
        "exit_code":exit,"acceptance_eligible":false,"release_proof":false})
    );
    if !known {
        return Err(blocked("bootstrap_supervision_end_unknown"));
    }
    if source(root)? != host.owner.source_generation {
        return Err(blocked("bootstrap_source_changed"));
    }
    Ok(exit)
}
fn main() {
    let result = (|| -> Result<i32> {
        let args: Vec<_> = std::env::args().skip(1).collect();
        if args == ["--contract"] {
            println!(
                "{}",
                json!({"schema":SCHEMA,"ledger_schema":admission::SCHEMA,"entry":ENTRY,
                "supervisor_sha256":digest(SUPERVISOR.as_bytes()),"acceptance_eligible":false,"release_proof":false})
            );
            return Ok(0);
        }
        if args.len() != 3 || args[0] != "broker-install" || args[1] != "--timeout-secs" {
            return Err(blocked("bootstrap_exact_command_required"));
        }
        let timeout = args[2]
            .parse::<u64>()
            .map_err(|_| blocked("bootstrap_timeout_invalid"))?;
        if !(1..=1800).contains(&timeout) || timeout.to_string() != args[2] {
            return Err(blocked("bootstrap_timeout_invalid"));
        }
        let (root, generation) = root_and_entry()?;
        execute(&root, generation, timeout)
    })();
    match result {
        Ok(code) => std::process::exit(code),
        Err(error) => {
            eprintln!(
                "{}",
                json!({"schema":SCHEMA,"blocked":true,"blocking_reason":error.to_string(),"acceptance_eligible":false,"release_proof":false})
            );
            std::process::exit(78);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bootstrap_requires_original_supervision_cleanup() {
        let argv = vec![
            "/usr/bin/python3".into(),
            "-I".into(),
            "-S".into(),
            "scripts/kagiroi_broker_install.py".into(),
        ];
        let original: Value = serde_json::from_str(include_str!(
            "../../testdata/bootstrap-supervision-captured.json"
        ))
        .unwrap();
        assert!(confirmed(&original, &argv));
        for field in ["child_reaped", "observation_complete"] {
            let mut bad = original.clone();
            bad[field] = json!(false);
            assert!(!confirmed(&bad, &argv));
        }
        for field in ["survivors_after_stop_count", "unknown_after_stop_count"] {
            let mut bad = original.clone();
            bad[field] = json!(1);
            assert!(!confirmed(&bad, &argv));
        }
        let mut bad = original.clone();
        bad["argv"] = json!(["sh", "-c", "echo forbidden"]);
        assert!(!confirmed(&bad, &argv));
    }
}
