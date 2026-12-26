use anyhow::{Context, Result, ensure};
use kagiroi_strict_boundary_worker::{
    ARCHIVE_LIMIT, SourceStage, digest, file_digest, fixed_request_digest,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

#[path = "../../../xtask/src/cmd/boundary_policy.rs"]
pub mod boundary_policy;

static STAGED_ROOT: std::sync::OnceLock<kagiroi_strict_boundary_worker::StagedRoot> =
    std::sync::OnceLock::new();

fn declared_boundary_root() -> Result<PathBuf, String> {
    STAGED_ROOT
        .get()
        .ok_or_else(|| "boundary source not staged".to_owned())?
        .checked_path()
        .map(Path::to_owned)
        .map_err(|e| e.to_string())
}

const INPUT: &str = "/kagiroi-input";
const OUTPUT: &str = "/kagiroi-output/boundary_policy-worker-result.json";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    schema: String,
    source_root: PathBuf,
    source_generation: String,
    git_commit: String,
    source_archive_sha256: String,
    build_inputs_sha256: String,
    checker_source_sha256: String,
    nonce: String,
    acceptance_eligible: bool,
    release_proof: bool,
    direct_merge: bool,
}

fn git(root: &Path, args: &[&str]) -> Result<String> {
    let output = std::process::Command::new("/usr/bin/git")
        .current_dir(root)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args(args)
        .output()
        .context("execute fixed guest Git for source identity")?;
    ensure!(output.status.success(), "guest source git query failed");
    Ok(String::from_utf8(output.stdout)?.trim().into())
}

fn prepare_fixed_git() -> Result<()> {
    // The pinned builder contains a signed offline package mirror, not an
    // installed Git. Install only its fixed package into the owned VM's
    // disposable rootfs, with network and ambient repository selection disabled.
    ensure!(
        file_digest(Path::new("/mirror/aarch64/git-2.47.2-r0.apk"), 8 << 20)?
            == "sha256:8af60d53442ddb35d9e6825f73e56a893d1b9a7003e603c7b14cabb1bcf525a1",
        "fixed Git package digest mismatch"
    );
    let status = std::process::Command::new("/sbin/apk")
        .args([
            "add",
            "--no-chown",
            "--no-network",
            "--no-cache",
            "--repositories-file",
            "/dev/null",
            "--repository",
            "/mirror",
            "git=2.47.2-r0",
        ])
        .status()
        .context("install fixed Git from the pinned offline mirror")?;
    ensure!(
        status.success(),
        "fixed offline Git preparation failed: {status}"
    );
    ensure!(
        file_digest(Path::new("/usr/bin/git"), 8 << 20)?
            == "sha256:f9dfa824786839a7bf2d68ee266b87e972763dadaa7665d634f2672f4fc47dfc",
        "installed Git executable digest mismatch"
    );
    Ok(())
}

fn run_fixed(expected: &str) -> Result<Value> {
    ensure!(
        cfg!(target_os = "linux"),
        "boundary worker requires Linux execution domain"
    );
    let bytes = fs::read(Path::new(INPUT).join("request.json"))?;
    ensure!(
        bytes.len() <= 65536 && digest(&bytes) == expected,
        "boundary request digest mismatch"
    );
    let request: Request =
        serde_json::from_value(kagiroi_broker::protected_data::unique_json(&bytes)?)?;
    ensure!(
        request.schema == "kagiroi.boundary_policy.vm_request.v1"
            && !request.acceptance_eligible
            && !request.release_proof
            && !request.direct_merge
            && request.nonce.len() == 64
            && request
                .nonce
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
        "boundary request identity/posture invalid"
    );
    let archive = Path::new(INPUT).join("source.tar");
    ensure!(
        file_digest(&archive, ARCHIVE_LIMIT)? == request.source_archive_sha256,
        "source archive digest mismatch"
    );
    let input_path = Path::new(INPUT).join("build-inputs.json");
    ensure!(
        file_digest(&input_path, 32 << 20)? == request.build_inputs_sha256,
        "build observation digest mismatch"
    );
    let inputs = boundary_policy::BoundaryPolicyBuildInputsV1::from_bound_bytes(
        &fs::read(&input_path)?,
        &request.build_inputs_sha256,
        &request.source_root,
        request
            .source_generation
            .strip_prefix("sha256:")
            .context("source digest prefix missing")?,
    )?;
    prepare_fixed_git().context("prepare contained checker Git prerequisite")?;
    let stage = SourceStage::extract(&request.source_root, &archive)
        .context("extract sealed source archive into private stage")?;
    ensure!(
        git(stage.root(), &["rev-parse", "HEAD"])? == request.git_commit
            && git(
                stage.root(),
                &["status", "--porcelain=v1", "--untracked-files=normal"]
            )?
            .is_empty(),
        "unpacked source is not the expected clean commit"
    );
    let checker_sha = boundary_policy::compiled_checker_source_digest()?;
    ensure!(
        kagiroi_broker::boundary_checker_sources::from_root(stage.root())? == checker_sha
            && request.checker_source_sha256 == checker_sha,
        "compiled checker differs from sealed source"
    );
    let source_digest = stage.verify()?;
    STAGED_ROOT
        .set(stage.binding())
        .map_err(|_| anyhow::anyhow!("boundary source already declared"))?;
    std::env::set_current_dir(stage.root())?;
    let checked = boundary_policy::check_boundary_wiring_development()
        .and_then(|_| boundary_policy::evaluate_boundary_policy_v1(&inputs));
    std::env::set_current_dir("/")?;
    ensure!(stage.verify()? == source_digest, "source inventory changed");
    let file_count = stage.file_count();
    stage.remove()?;
    let (report, error, succeeded) = match checked {
        Ok(report) => {
            let pass = report.passed();
            (Some(report), None, pass)
        }
        Err(error) => (None, Some(format!("{error:#}")), false),
    };
    Ok(json!({
        "schema":"kagiroi.boundary_policy.vm_worker_result.v1", "role":"diagnostic_contained_checker",
        "request_sha256":expected.strip_prefix("sha256:").unwrap_or(""),
        "run_id":format!("boundary_policy-vm-{expected}"), "source_generation":request.source_generation,
        "git_commit":request.git_commit, "checker_source_sha256":checker_sha,
        "source_archive_sha256":request.source_archive_sha256, "build_inputs_sha256":request.build_inputs_sha256,
        "source_tree_digest":source_digest,"source_file_count":file_count,
        "source_unchanged":true,"source_stage_removed":true,
        "logical_command":["cargo","run","--package","xtask","--","check","boundary-policy"],
        "checker_report":report,"execution_error":error,"succeeded":succeeded,
        "acceptance_eligible":false,"release_proof":false,"direct_merge":false,
    }))
}

fn main() {
    // The producer's fixed 300-second budget also applies inside the VM.
    // SIGALRM terminates a stuck checker without publishing a success report;
    // the owning controller still reaps the process and stops the VM.
    #[cfg(target_os = "linux")]
    unsafe {
        libc::alarm(300);
    }
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let expected = match fixed_request_digest(&args) {
        Ok(value) => value,
        Err(error) => {
            eprintln!("{error:#}");
            std::process::exit(64);
        }
    };
    let value = match run_fixed(expected) {
        Ok(value) => value,
        Err(error) => json!({"schema":"kagiroi.boundary_policy.vm_worker_result.v1",
            "succeeded":false,"execution_error":format!("{error:#}"),
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false}),
    };
    let passed = value["succeeded"] == true;
    let write = (|| -> Result<()> {
        let bytes = serde_json::to_vec(&value)?;
        ensure!(
            bytes.len() <= 4 << 20,
            "boundary worker report exceeds limit"
        );
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(OUTPUT)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(ref error) = write {
        eprintln!("boundary report publication failed: {error:#}");
    }
    std::process::exit(if passed && write.is_ok() { 0 } else { 1 });
}
