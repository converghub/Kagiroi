//! Fixed source/worker producer. Its broker seals producer.json only after a
//! successful child exit, unchanged source and independent input validation.
use anyhow::{Context, Result, ensure};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;
use std::process::Command;

fn bound_digest(name: &str) -> Result<String> {
    let value = std::env::var(name).with_context(|| format!("missing broker input {name}"))?;
    ensure!(
        value.strip_prefix("sha256:").is_some_and(|v| v.len() == 64
            && v.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))),
        "invalid broker digest {name}"
    );
    Ok(value)
}

fn git(root: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let output = Command::new("git").current_dir(root).args(args).output()?;
    ensure!(
        output.status.success(),
        "boundary input git operation failed: {args:?}"
    );
    Ok(output.stdout)
}

/// Only the checkout's singleflight producer calls this. Keep incomplete
/// output from an earlier owner, including its inode and original bytes.
#[cfg(unix)]
fn publish_workload(staged: &Path, destination: &Path) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let parent = destination.parent().context("missing workload parent")?;
    match fs::symlink_metadata(destination) {
        Ok(meta) => {
            ensure!(
                meta.is_dir()
                    && meta.uid() == unsafe { libc::geteuid() }
                    && meta.mode() & 0o077 == 0,
                "existing workload directory is not private"
            );
            match fs::symlink_metadata(destination.join("producer.json")) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Ok(_) => anyhow::bail!("boundary workload receipt already exists"),
                Err(error) => return Err(error.into()),
            }
            let archive = tempfile::Builder::new()
                .prefix("boundary-workload-interrupted-")
                .tempdir_in(parent)?;
            let saved = archive.keep();
            fs::rename(destination, saved.join("inputs"))?;
            File::open(&saved)?.sync_all()?;
            File::open(parent)?.sync_all()?;
            eprintln!("未完了の境界検査入力を保存しました {}", saved.display());
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    fs::rename(staged, destination)?;
    File::open(parent)?.sync_all()?;
    Ok(())
}

pub(crate) fn run() -> Result<()> {
    ensure!(
        cfg!(all(target_os = "macos", target_arch = "aarch64")),
        "boundary policy producer requires macOS arm64"
    );
    #[cfg(not(unix))]
    anyhow::bail!("boundary policy producer requires Unix");
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        ensure!(
            std::env::var("KAGIROI_BUILD_BROKER_EXECUTION_CLASS")
                .ok()
                .as_deref()
                == Some("authority-free-local-diagnostic"),
            "boundary policy producer class mismatch"
        );
        let source = bound_digest("KAGIROI_BUILD_BROKER_SOURCE_GENERATION")?;
        let action = bound_digest("KAGIROI_BUILD_BROKER_ACTION_ID")?;
        let repo = fs::canonicalize(crate::env::env_utils::workspace_root())?;
        ensure!(
            git(
                &repo,
                &["status", "--porcelain=v1", "--untracked-files=normal"]
            )?
            .is_empty(),
            "boundary policy producer requires committed clean source"
        );
        let head = String::from_utf8(git(&repo, &["rev-parse", "HEAD"])?)?
            .trim()
            .to_owned();
        let checker = super::boundary_policy::compiled_checker_source_digest()?;
        ensure!(
            checker == kagiroi_broker::boundary_checker_sources::from_root(&repo)?,
            "host checker differs from committed source"
        );
        let observations =
            super::boundary_policy::BoundaryPolicyBuildInputsV1::capture_native(&repo)?;
        let status = Command::new("cargo")
            .current_dir(&repo)
            .args([
                "build",
                "--manifest-path",
                "tools/strict_boundary_worker/Cargo.toml",
                "--locked",
                "--offline",
                "--target",
                "aarch64-unknown-linux-musl",
                "--release",
            ])
            .status()?;
        ensure!(status.success(), "boundary worker build failed");

        let destination = repo.join(format!(
            "out/run/boundary_policy-workload-input-v1-{}",
            &source[7..]
        ));
        let staging = tempfile::Builder::new()
            .prefix("boundary-workload-preparation-")
            .tempdir_in(repo.join("out/run"))?;
        let root = staging.path().join("inputs");
        fs::create_dir(&root)?;
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
        let worker = crate::util::bulk_input::copy(
            &repo.join(
                "out/cargo/aarch64-unknown-linux-musl/release/kagiroi_strict_boundary_worker",
            ),
            &root.join("worker"),
            &crate::util::bulk_input::cache_root(&repo)?,
            true,
        )?;
        let inputs = serde_json::to_vec(&observations)?;
        ensure!(
            inputs.len() <= 32 << 20,
            "boundary build inputs exceed limit"
        );
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o400)
            .open(root.join("build-inputs.json"))?;
        file.write_all(&inputs)?;
        file.sync_all()?;
        drop(file);

        let snapshot = staging.path().join("source");
        let status = Command::new("git")
            .args(["clone", "--no-local", "--no-hardlinks", "--depth=1"])
            .arg(format!("file://{}", repo.display()))
            .arg(&snapshot)
            .status()?;
        ensure!(status.success(), "boundary source clone failed");
        ensure!(
            String::from_utf8(git(&snapshot, &["rev-parse", "HEAD"])?)?.trim() == head,
            "boundary source clone is a different commit"
        );
        let archive_path = root.join("source.tar");
        let archive = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o400)
            .open(&archive_path)?;
        let mut tar = tar::Builder::new(archive);
        tar.follow_symlinks(false);
        tar.append_dir_all(".", &snapshot)?;
        let archive = tar.into_inner()?;
        archive.sync_all()?;
        drop(archive);
        let archive_len = fs::metadata(&archive_path)?.len();
        ensure!(
            archive_len <= 1 << 30,
            "boundary source archive exceeds limit"
        );
        let mut hash = Sha256::new();
        let mut input = File::open(&archive_path)?;
        let mut buffer = [0u8; 65536];
        loop {
            let count = input.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            hash.update(&buffer[..count]);
        }
        let archive_digest = format!("sha256:{:x}", hash.finalize());
        // This is a fresh private clone created above; no foreign checkout,
        // lease, cache, or source is reclaimed here.
        fs::remove_dir_all(&snapshot)?;
        ensure!(
            String::from_utf8(git(&repo, &["rev-parse", "HEAD"])?)?.trim() == head,
            "boundary source head changed"
        );

        let manifest = json!({
            "schema":"kagiroi.boundary_policy.workload_input.v1", "role":"diagnostic_build_provenance",
            "source_generation":source, "producer_action_id":action, "git_commit":head,
            "source_root":repo, "worker":worker,
            "build_inputs":{"path":"build-inputs.json","bytes":inputs.len(),"sha256":format!("sha256:{:x}",Sha256::digest(&inputs))},
            "source_archive":{"path":"source.tar","bytes":archive_len,"sha256":archive_digest},
            "checker_source_sha256":checker,
            "operation":"check boundary-policy", "timeout_secs":300,
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false,
        });
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o400)
            .open(root.join("manifest.json"))?;
        serde_json::to_writer(&mut output, &manifest)?;
        output.sync_all()?;
        File::open(&root)?.sync_all()?;
        publish_workload(&root, &destination)?;
        println!("boundary policy inputs sealed: {}", destination.display());
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    #[test]
    fn retry_keeps_the_interrupted_input_and_never_replaces_a_receipt() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("generation");
        fs::create_dir(&target).unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(target.join("source.tar"), b"partial").unwrap();
        let old = fs::metadata(&target).unwrap().ino();
        let staging = tmp.path().join("staging");
        fs::create_dir(&staging).unwrap();
        fs::set_permissions(&staging, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(staging.join("manifest.json"), b"ready").unwrap();
        publish_workload(&staging, &target).unwrap();
        let archived = fs::read_dir(tmp.path())
            .unwrap()
            .flatten()
            .map(|e| e.path().join("inputs"))
            .find(|path| path.is_dir())
            .unwrap();
        assert_eq!(fs::metadata(&archived).unwrap().ino(), old);
        assert_eq!(fs::read(archived.join("source.tar")).unwrap(), b"partial");
        assert_eq!(fs::read(target.join("manifest.json")).unwrap(), b"ready");
        fs::write(target.join("producer.json"), b"original seal").unwrap();
        fs::create_dir(&staging).unwrap();
        assert!(publish_workload(&staging, &target).is_err());
        assert_eq!(
            fs::read(target.join("producer.json")).unwrap(),
            b"original seal"
        );
    }
}
