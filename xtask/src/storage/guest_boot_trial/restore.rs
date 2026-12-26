//! Recover a private build directory from the original producer's retained
//! capsule. This path never boots, registers, selects or replaces an image.
use super::*;
use crate::storage::{build_volume::range_digest, guest_boot_image};
use kagiroi_task_runtime::{guest_build::publish_boot_artifacts, storage};
use serde_json::json;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

pub(crate) mod service;

fn staging(protected: &Path, destination: &Path) -> Result<(tempfile::TempDir, PathBuf)> {
    let parent = destination.parent().context("GUEST_RESTORE_DESTINATION")?;
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    let parent = parent.canonicalize()?;
    let destination = parent.join(destination.file_name().context("GUEST_RESTORE_NAME")?);
    ensure!(
        !parent.starts_with(protected.canonicalize()?)
            && matches!(destination.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound),
        "GUEST_RESTORE_DESTINATION_OCCUPIED"
    );
    let pending = tempfile::Builder::new()
        .prefix(".guest-restore-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(&parent)?;
    Ok((pending, destination))
}

fn check_output(root: &Path, output_bytes: u64, max_output_bytes: u64) -> Result<()> {
    ensure!(
        output_bytes <= max_output_bytes,
        "GUEST_RESTORE_OUTPUT_LIMIT"
    );
    let free = storage::volume(root)?.available_bytes;
    ensure!(
        free.saturating_sub(storage::StorageBudget::default().min_free_bytes) >= output_bytes,
        "GUEST_RESTORE_SPACE"
    );
    Ok(())
}

pub(crate) fn run(
    task: &Path,
    capsule: &Path,
    destination: &Path,
    max_output_bytes: u64,
    arch: TargetArch,
) -> Result<Value> {
    let started = std::time::Instant::now();
    ensure!(arch == TargetArch::Aarch64, "GUEST_BOOT_ARCH");
    let (pending, destination) = staging(task, destination)?;
    let root = pending.path();
    let mut output_bytes = 0;
    let guest = GuestKernel::load_with(task, root, |capture, bytes| {
        let disk = &capture["workspace_disk_readback"];
        let observed = &capture["capture"]["milestones"]["self_host_s3_result"];
        let image = &observed["decoded"];
        let raw = image["image_bytes"]
            .as_u64()
            .context("GUEST_RESTORE_RAW_SIZE")?;
        ensure!(
            disk["file"] == "guest-build.capsule"
                && capture["workspace_disk_error"].is_null()
                && observed["exit_status"] == 0
                && observed["spawned_pid"].as_u64().is_some_and(|pid| pid > 0)
                && disk["root_pid"] == observed["spawned_pid"]
                && image["image_built"] == true
                && image["retained_scope_subjects"] == 1
                && disk["boot"]["bytes"] == raw
                && disk["boot"]["sha256"] == image["image_sha256"]
                && disk["sha256"] == image["capsule_sha256"],
            "GUEST_RESTORE_CAPTURE_MISMATCH"
        );
        let mut file = fs::File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(capsule)?;
        let meta = file.metadata()?;
        let size = meta.len();
        ensure!(
            meta.is_file()
                && size <= abi::storage::workspace_image::ARTIFACT_MAX
                && raw > 0
                && raw < size
                && disk["bytes"] == size,
            "GUEST_RESTORE_CAPSULE_SIZE"
        );
        // The ELF and journal partition the capsule minus its footer.
        // Only the raw projection and original capture are additional files.
        output_bytes = size
            .checked_sub(guest_boot_image::FOOTER as u64)
            .and_then(|v| v.checked_add(raw))
            .and_then(|v| v.checked_add(bytes.len() as u64))
            .context("GUEST_RESTORE_OUTPUT_SIZE")?;
        check_output(root, output_bytes, max_output_bytes)?;
        ensure!(
            disk["sha256"] == hex::encode(range_digest(&mut file, 0, size)?),
            "GUEST_RESTORE_CAPSULE_DIGEST"
        );
        let boot = guest_boot_image::extract(&mut file, size, root, image)?;
        ensure!(
            boot == disk["boot"] && file.metadata()?.len() == size,
            "GUEST_RESTORE_BOOT_MISMATCH"
        );
        let mut export = fs::File::options()
            .create_new(true)
            .write(true)
            .mode(0o400)
            .open(root.join("initial-export-capture.json"))?;
        export.write_all(bytes)?;
        export.sync_all()?;
        Ok(())
    })?;
    // Recheck the embedded build input before making this a usable parent.
    let (mut input, len, expected) = guest.input()?;
    ensure!(
        crate::storage::build_volume::digest_from_cursor(&mut input, len)? == expected,
        "GUEST_RESTORE_INPUT_DIGEST"
    );
    fs::File::open(root)?.sync_all()?;
    publish_boot_artifacts(root, &destination)?;
    Ok(
        json!({"producer_task":guest.producer_task, "capture_sha256":guest.capture_sha256,
        "raw_sha256":guest.raw_sha256,"output_bytes":output_bytes, "max_output_bytes":max_output_bytes,
        "elapsed_us":started.elapsed().as_micros(),"acceptance_eligible":false,"release_proof":false}),
    )
}

#[cfg(test)]
mod tests;
