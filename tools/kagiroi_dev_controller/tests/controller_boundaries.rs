use kagiroi_dev_controller::executable::BoundExecutable;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;

fn workspace(path: &Path) -> PathBuf {
    fs::create_dir_all(path.join("xtask")).unwrap();
    fs::create_dir(path.join(".git")).unwrap();
    fs::write(
        path.join("Cargo.toml"),
        "[workspace]\nmembers = [\"xtask\"]\n",
    )
    .unwrap();
    fs::write(
        path.join("xtask/Cargo.toml"),
        "[package]\nname = \"xtask\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    path.canonicalize().unwrap()
}

fn copy_program(source: &Path, target: &Path) -> String {
    fs::copy(source, target).unwrap();
    fs::set_permissions(target, fs::Permissions::from_mode(0o700)).unwrap();
    format!("sha256:{:x}", Sha256::digest(fs::read(target).unwrap()))
}

fn controller() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_kagiroi-dev-controller"))
}

#[test]
fn executable_rejects_wrong_bytes_links_and_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("native");
    let digest = copy_program(Path::new("/usr/bin/true"), &path);
    assert!(BoundExecutable::open(&path, &format!("sha256:{}", "0".repeat(64))).is_err());
    let link = dir.path().join("symlink");
    symlink(&path, &link).unwrap();
    assert!(BoundExecutable::open(&link, &digest).is_err());
    let hardlink = dir.path().join("hardlink");
    fs::hard_link(&path, &hardlink).unwrap();
    assert!(BoundExecutable::open(&path, &digest).is_err());
    fs::remove_file(&hardlink).unwrap();
    let bound = BoundExecutable::open(&path, &digest).unwrap();
    let replacement = dir.path().join("replacement");
    copy_program(Path::new("/usr/bin/true"), &replacement);
    fs::rename(replacement, &path).unwrap();
    assert!(bound.validate().is_err());
    let bound = BoundExecutable::open(&path, &digest).unwrap();
    let mut bytes = fs::read(&path).unwrap();
    bytes[0] ^= 1;
    fs::write(&path, bytes).unwrap();
    assert!(bound.validate().is_err());
}

#[test]
fn controller_uses_each_destination_and_rejects_foreign_entry_lock() {
    let dir = tempfile::tempdir().unwrap();
    let a = workspace(&dir.path().join("a"));
    let b = workspace(&dir.path().join("b"));
    let c = workspace(&dir.path().join("c"));
    for destination in [&b, &c] {
        let executable = destination.join("controller");
        copy_program(controller(), &executable);
        let output = Command::new(&executable)
            .arg("context")
            .current_dir(destination)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            value["workspace_root"],
            destination.to_string_lossy().as_ref()
        );
        assert_eq!(value["tool_kind"], "dev_controller");
        assert_eq!(value["acceptance_eligible"], false);
        assert!(!destination.join("out").exists());
    }
    fs::create_dir_all(b.join("out/broker")).unwrap();
    fs::write(
        b.join("out/broker/entry-lock.v1.json"),
        serde_json::to_vec(&serde_json::json!({"checkout_root":a})).unwrap(),
    )
    .unwrap();
    assert!(
        !Command::new(b.join("controller"))
            .arg("context")
            .current_dir(&b)
            .status()
            .unwrap()
            .success()
    );
}

#[cfg(target_os = "macos")]
#[test]
fn relocated_controller_does_not_read_the_build_checkout() {
    let dir = tempfile::tempdir().unwrap();
    let destination = workspace(&dir.path().join("destination"));
    let executable = destination.join("controller");
    copy_program(controller(), &executable);
    let origin = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .canonicalize()
        .unwrap();
    let profile = format!(
        "(version 1) (allow default) (deny file-read* (subpath {}))",
        serde_json::to_string(&origin).unwrap()
    );
    let output = Command::new("/usr/bin/sandbox-exec")
        .args(["-p", &profile])
        .arg(&executable)
        .arg("context")
        .current_dir(&destination)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        value["workspace_root"],
        destination.to_string_lossy().as_ref()
    );
}

#[test]
fn invalid_workspace_and_unverified_worker_stop_before_artifact_writes() {
    let dir = tempfile::tempdir().unwrap();
    assert!(
        !Command::new(controller())
            .arg("context")
            .current_dir(dir.path())
            .status()
            .unwrap()
            .success()
    );
    let destination = workspace(&dir.path().join("destination"));
    let result = Command::new(controller())
        .args([
            "autogenesis",
            "host-gate",
            "--gate-id",
            "boundary-policy",
            "--artifact-dir",
            "out/review/worker-negative",
            "--strict",
        ])
        .current_dir(&destination)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(!destination.join("out").exists());
}

#[test]
fn retired_artifact_root_and_unknown_gates_are_rejected_before_writes() {
    let dir = tempfile::tempdir().unwrap();
    let destination = workspace(&dir.path().join("destination"));
    let artifact = format!(
        "out/reactor/development-feedback-v1/generations/{}/{}/gate-plan-feedback-v1/raw-source/host-gates",
        "a".repeat(64),
        "b".repeat(64)
    );
    for gate in ["doc-lint", "unknown-controller-gate"] {
        let output = Command::new(controller())
            .args([
                "autogenesis",
                "host-gate",
                "--gate-id",
                gate,
                "--artifact-dir",
                &artifact,
            ])
            .env_remove("KAGIROI_FEEDBACK_ARTIFACT_CAPABILITY_ROOT")
            .env_remove("KAGIROI_FEEDBACK_ARTIFACT_CAPABILITY_FD")
            .current_dir(&destination)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(!destination.join("out").exists());
    }
}

#[test]
fn worker_rejects_retired_descriptor_even_without_environment_claims() {
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;
    let dir = tempfile::tempdir().unwrap();
    let destination = workspace(&dir.path().join("destination"));
    let capability = fs::File::open(&destination).unwrap();
    let fd = capability.as_raw_fd();
    let mut command = Command::new(controller());
    command
        .args([
            "autogenesis",
            "host-gate",
            "--gate-id",
            "boundary-policy",
            "--artifact-dir",
            "out/review/worker-feedback",
        ])
        .env_remove("KAGIROI_FEEDBACK_ARTIFACT_CAPABILITY_ROOT")
        .env_remove("KAGIROI_FEEDBACK_ARTIFACT_CAPABILITY_FD")
        .current_dir(&destination);
    // SAFETY: the parent retains the directory until wait; only async-signal-safe
    // descriptor operations run between fork and exec.
    unsafe {
        command.pre_exec(move || {
            if libc::dup2(fd, 198) < 0 || libc::fcntl(198, libc::F_SETFD, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let output = command.output().unwrap();
    assert!(!output.status.success());
    assert!(!destination.join("out").exists());
    // This assertion verifies a diagnostic refusal API, not release evidence.
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("CONTROLLER_WORKER_FEEDBACK_SUPERVISION_BINDING_UNAVAILABLE")
    );
}
