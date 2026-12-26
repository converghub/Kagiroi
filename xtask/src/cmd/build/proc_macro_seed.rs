//! Import only the fresh serde_derive dependency of an observed, unfinished OS build.
use anyhow::{Context, Result, ensure};
use kagiroi_task_runtime::{
    FileTaskStore, TaskEventV1, TaskState,
    guest_build::{GuestBuildOutcomeV1, GuestBuildWorkload},
    runner::read_artifact_for_snapshot,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

fn profile_sha256() -> String {
    let mut profile = Sha256::new();
    profile.update(Sha256::digest(include_bytes!(
        "../../../support/self_host/s1b_guest.py"
    )));
    profile.update(Sha256::digest(include_bytes!(
        "../../../support/self_host/s3.Cargo.lock"
    )));
    hex::encode(profile.finalize())
}

fn store_path(root: &Path) -> PathBuf {
    root.join("dist/compat")
        .join(format!("self-host-s3-macros-{}", profile_sha256()))
}

const LIMIT: u64 = 24 << 20;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Origin {
    task: PathBuf,
    build: PathBuf,
}

struct Module {
    name: String,
    contents: Vec<u8>,
    evidence: Value,
}

/// Inspect through a held descriptor and refuse indirect files and growth.
fn bounded(path: &Path, limit: u64) -> Result<Vec<u8>> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let original = file.metadata()?;
    ensure!(
        original.is_file() && original.len() <= limit,
        "GUEST_PROC_MACRO_INPUT_SIZE"
    );
    let mut data = Vec::with_capacity(original.len() as usize);
    (&file).take(limit + 1).read_to_end(&mut data)?;
    let final_meta = fs::symlink_metadata(path)?;
    ensure!(
        original.dev() == final_meta.dev()
            && original.ino() == final_meta.ino()
            && original.len() == data.len() as u64
            && final_meta.len() == original.len()
            && final_meta.ctime() == original.ctime()
            && final_meta.ctime_nsec() == original.ctime_nsec(),
        "GUEST_PROC_MACRO_INPUT_CHANGED"
    );
    Ok(data)
}

fn resolve(origin: &Origin) -> Result<Module> {
    let id = origin
        .task
        .file_name()
        .and_then(|v| v.to_str())
        .context("GUEST_PROC_MACRO_TASK_ID")?;
    let store = FileTaskStore::open(
        origin
            .task
            .parent()
            .context("GUEST_PROC_MACRO_TASK_STORE")?,
    )?;
    let snapshot = store.load(id)?;
    ensure!(
        snapshot.state == TaskState::Failed
            && !snapshot.cancel_requested
            && snapshot.terminal_reason.as_deref()
                == Some("guest_build_needs_read_only_serde_derive"),
        "GUEST_PROC_MACRO_WRONG_OUTCOME"
    );
    let Some(TaskEventV1::GuestBuildFinished { receipt }) =
        snapshot.events.last().map(|e| &e.payload)
    else {
        anyhow::bail!("GUEST_PROC_MACRO_NO_RECEIPT")
    };
    let GuestBuildOutcomeV1::NeedsReadOnlySerdeDerive { sha256 } = &receipt.outcome else {
        anyhow::bail!("GUEST_PROC_MACRO_NO_PROVENANCE")
    };
    let bytes = read_artifact_for_snapshot(&store, &snapshot, "guest-build-capture.json")?;
    ensure!(
        receipt.input.workload == GuestBuildWorkload::KernelImage
            && bytes == bounded(&origin.build.join("initial-export-capture.json"), 8 << 20)?,
        "GUEST_PROC_MACRO_WRONG_BUILD"
    );
    let capture: Value = serde_json::from_slice(&bytes)?;
    let stage = &capture["capture"]["milestones"]["self_host_s3_result"];
    let info = &stage["decoded"];
    let cleanup = &capture["cleanup"]["embedded_receipt"];
    let disk = &capture["workspace_disk_readback"];
    ensure!(
        capture["expected_context"]["source_generation"] == receipt.input.source_generation
            && capture["workspace_disk_error"].is_null()
            && capture["capture_error"].is_null()
            && capture["qemu_error"].is_null()
            && cleanup["complete"] == true
            && cleanup["qemu_child_terminal_observed"] == true
            && cleanup["capture_worker_joined"] == true
            && cleanup["cleanup"]["payload_reclaimed"] == true
            && disk["root_pid"] == stage["spawned_pid"]
            && disk["sha256"].as_str() == Some(sha256.as_str())
            && info["needs_read_only_dependency"] == true
            && info["image_built"] == false
            && info["package"] == "serde_derive@1.0.228"
            && info["lock_sha256"]
                == hex::encode(Sha256::digest(include_bytes!(
                    "../../../support/self_host/s3.Cargo.lock"
                )))
            && info["dependency_sha256"] == disk["sha256"]
            && info["dependency_bytes"] == disk["bytes"]
            && info["cargo_pid"].as_u64().is_some_and(|n| n > 0)
            && stage["exit_status"] == 0
            && disk["file"] == "guest-built.bin",
        "GUEST_PROC_MACRO_CAPTURE_MISMATCH"
    );
    ensure!(
        info["profile_sha256"].as_str() == Some(profile_sha256().as_str()),
        "GUEST_PROC_MACRO_COMPILER_PROFILE_CHANGED"
    );
    let name = info["filename"].as_str().context("GUEST_PROC_MACRO_NAME")?;
    let tag = name
        .strip_prefix("libserde_derive-")
        .and_then(|n| n.strip_suffix(".so"))
        .context("GUEST_PROC_MACRO_NAME")?;
    ensure!(
        tag.len() == 16
            && tag
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "GUEST_PROC_MACRO_NAME"
    );
    let contents = bounded(&origin.build.join("guest-built.bin"), LIMIT)?;
    ensure!(
        contents.len() >= 64
            && disk["bytes"] == contents.len()
            && &contents[..7] == b"\x7fELF\x02\x01\x01"
            && contents[16..20] == [3, 0, 183, 0]
            && hex::encode(Sha256::digest(&contents)) == *sha256,
        "GUEST_PROC_MACRO_ELF_MISMATCH"
    );
    use object::{Object, ObjectSymbol};
    let elf = object::File::parse(contents.as_slice()).context("GUEST_PROC_MACRO_ELF")?;
    ensure!(
        elf.kind() == object::ObjectKind::Dynamic
            && elf.architecture() == object::Architecture::Aarch64
            && !elf.dynamic_symbols().any(|symbol| symbol.is_undefined()
                && matches!(symbol.name(), Ok("main" | "__libc_start_main"))),
        "GUEST_PROC_MACRO_EXECUTABLE_STARTUP"
    );
    let evidence = json!({"package":info["package"],"filename":name,"sha256":sha256,"bytes":contents.len(),
        "profile_sha256":info["profile_sha256"],"task":id,"capture_sha256":receipt.capture.sha256,"cargo_pid":info["cargo_pid"],"lock_sha256":info["lock_sha256"]});
    Ok(Module {
        name: name.to_owned(),
        contents,
        evidence,
    })
}

pub(crate) fn import(task: &Path, build: &Path) -> Result<()> {
    let origin = Origin {
        task: task.canonicalize()?,
        build: build.canonicalize()?,
    };
    let module = resolve(&origin)?;
    let root = store_path(Path::new("."));
    fs::create_dir_all(&root)?;
    ensure!(
        fs::symlink_metadata(&root)?.is_dir(),
        "GUEST_PROC_MACRO_STORE_INVALID"
    );
    let target = root.join(&module.name);
    if target.exists() {
        check(&target)?;
        ensure!(
            bounded(&target.join("module.so"), LIMIT)? == module.contents,
            "GUEST_PROC_MACRO_SLOT_CONFLICT"
        );
        return Ok(());
    }
    let stage = tempfile::Builder::new()
        .prefix(".pending-")
        .tempdir_in(&root)?;
    for (name, bytes) in [
        ("module.so", module.contents),
        ("origin.json", serde_json::to_vec(&origin)?),
        ("evidence.json", serde_json::to_vec(&module.evidence)?),
    ] {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(stage.path().join(name))?;
        file.write_all(&bytes)?;
        file.sync_all()?;
    }
    fs::File::open(stage.path())?.sync_all()?;
    kagiroi_task_runtime::guest_build::publish_boot_artifacts(stage.path(), &target)?;
    check(&target)
}

fn check(dir: &Path) -> Result<()> {
    ensure!(
        fs::symlink_metadata(dir)?.is_dir(),
        "GUEST_PROC_MACRO_SLOT_INVALID"
    );
    let origin: Origin = serde_json::from_slice(&bounded(&dir.join("origin.json"), 64 << 10)?)?;
    let module = resolve(&origin)?;
    let evidence: Value = serde_json::from_slice(&bounded(&dir.join("evidence.json"), 64 << 10)?)?;
    ensure!(
        dir.file_name().and_then(|v| v.to_str()) == Some(module.name.as_str())
            && evidence == module.evidence
            && bounded(&dir.join("module.so"), LIMIT)? == module.contents,
        "GUEST_PROC_MACRO_SLOT_CHANGED"
    );
    Ok(())
}

pub(super) fn verify(root: &Path) -> Result<()> {
    let dir = store_path(root);
    if !dir.try_exists()? {
        return Ok(());
    }
    ensure!(
        fs::symlink_metadata(&dir)?.is_dir(),
        "GUEST_PROC_MACRO_STORE_INVALID"
    );
    for entry in fs::read_dir(dir)? {
        check(&entry?.path())?;
    }
    Ok(())
}
