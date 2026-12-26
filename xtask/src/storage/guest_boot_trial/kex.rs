//! Read a verified guest's linked bootstrap services without selecting a boot
//! image or claiming a new compile. A packer digest alone is not a placement.
use super::*;
use crate::cmd::build::{
    storage_placements::orchestrator_image, storage_units::ORCHESTRATOR_CHILDREN,
};
use kagiroi_task_runtime::{guest_build::publish_boot_artifacts, storage};
use serde_json::json;
use std::collections::BTreeSet;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

#[derive(clap::Args, Debug)]
pub(crate) struct Args {
    #[arg(long)]
    task: PathBuf,
    #[arg(long)]
    build_dir: PathBuf,
    /// Named OrchestratorOS bootstrap slot. Repeat for a batch.
    #[arg(long, required = true)]
    program: Vec<String>,
    /// New private directory for the selected images and their manifest.
    #[arg(long)]
    artifact_dir: PathBuf,
    /// Logical byte limit, including the manifest.
    #[arg(long)]
    max_output_bytes: u64,
}

fn selection(programs: &[String]) -> Result<BTreeSet<&str>> {
    let names: BTreeSet<_> = programs.iter().map(String::as_str).collect();
    ensure!(
        !names.is_empty()
            && names.len() == programs.len()
            && names
                .iter()
                .all(|name| ORCHESTRATOR_CHILDREN.contains(name)),
        "GUEST_KEX_SELECTION"
    );
    Ok(names)
}

// The complete journal was verified before this lookup. Require the exact
// input edge even for older journals that were valid for a cold boot.
fn producer<'a>(steps: &'a [Value], program: &str) -> Result<(&'a Value, &'a Value)> {
    let filename = format!("{program}.kex");
    let mut packed = steps
        .iter()
        .filter(|s| s["program"] == "kagiroi_guest_image_pack" && s["output"] == filename);
    let pack = packed.next().context("GUEST_KEX_PACKER_MISSING")?;
    ensure!(packed.next().is_none(), "GUEST_KEX_PACKER_AMBIGUOUS");
    let mut units = steps
        .iter()
        .flat_map(|step| {
            std::iter::once(step).chain(step["artifacts"].as_array().into_iter().flatten())
        })
        .filter(|u| u["program"] == program && u["sha256"] == pack["input_elf_sha256"]);
    let unit = units.next().context("GUEST_KEX_INPUT_UNBOUND")?;
    ensure!(
        units.next().is_none()
            && unit["target"] == "aarch64-unknown-none"
            && unit["fresh"] == false
            && unit["sha256"].is_string()
            && pack["input_elf_sha256"] == unit["sha256"],
        "GUEST_KEX_INPUT_UNBOUND"
    );
    Ok((unit, pack))
}

fn identity(bytes: &[u8], pack: &Value) -> Result<String> {
    let file = crate::cmd::kex::KexFile::hash(bytes)?;
    ensure!(
        hex::encode(file.file_sha256()?) == pack["sha256"],
        "GUEST_KEX_SLOT_MISMATCH"
    );
    let (signed, _) = file.verify(TargetArch::Aarch64)?;
    Ok(hex::encode(signed.0))
}

fn publish(
    destination: &Path,
    files: &[(String, &[u8])],
    manifest: &Value,
    limit: u64,
) -> Result<u64> {
    let record = serde_json::to_vec(manifest)?;
    let size = files
        .iter()
        .try_fold(record.len() as u64, |total, (_, bytes)| {
            total
                .checked_add(bytes.len() as u64)
                .context("GUEST_KEX_SIZE")
        })?;
    ensure!(size <= limit, "GUEST_KEX_OUTPUT_LIMIT");
    let parent = destination.parent().context("GUEST_KEX_DESTINATION")?;
    let available = storage::volume(parent)?.available_bytes;
    ensure!(
        available.saturating_sub(storage::StorageBudget::default().min_free_bytes) >= size,
        "GUEST_KEX_SPACE"
    );
    let pending = tempfile::Builder::new()
        .prefix(".guest-kex-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(parent)?;
    let write = |name: &str, bytes: &[u8]| -> Result<()> {
        let mut file = fs::File::options()
            .write(true)
            .create_new(true)
            .mode(0o400)
            .open(pending.path().join(name))?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    };
    for (name, bytes) in files {
        write(name, bytes)?;
    }
    write("manifest.json", &record)?;
    fs::File::open(pending.path())?.sync_all()?;
    publish_boot_artifacts(pending.path(), destination)?;
    Ok(size)
}

impl Args {
    pub(crate) fn run(&self, arch: TargetArch) -> Result<Value> {
        let started = std::time::Instant::now();
        ensure!(arch == TargetArch::Aarch64, "GUEST_BOOT_ARCH");
        let names = selection(&self.program)?;
        let task = self.task.canonicalize()?;
        let build = self.build_dir.canonicalize()?;
        let parent = self
            .artifact_dir
            .parent()
            .context("GUEST_KEX_DESTINATION")?;
        let parent = std::env::current_dir()?.join(parent).canonicalize()?;
        let target = parent.join(
            self.artifact_dir
                .file_name()
                .context("GUEST_KEX_DESTINATION")?,
        );
        ensure!(
            !parent.starts_with(&task)
                && !parent.starts_with(&build)
                && matches!(target.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound),
            "GUEST_KEX_DESTINATION_OCCUPIED"
        );
        let guest = GuestKernel::load(&task, &build)?;
        service_placements::with_placements(&guest, &build, true, |steps, elf, placements| {
            let mut files = Vec::new();
            let mut services = Vec::new();
            for name in names {
                let (unit, pack) = producer(steps, name)?;
                let (slot, offset, bytes) = orchestrator_image(elf, elf, name)?;
                let signed = identity(bytes, pack)?;
                let file = format!("{name}.kex");
                services.push(json!({
                    "file":file, "bytes":bytes.len(), "file_sha256":pack["sha256"],
                    "signed_digest":signed, "slot_offset":slot, "orchestrator_elf_offset":offset,
                    "package_id":unit["package_id"], "features":unit["features"],
                    "input_elf_sha256":unit["sha256"], "packer_stage":pack["stage"]
                }));
                files.push((file, bytes));
            }
            let manifest = json!({
                "schema":"kagiroi.guest_image_kex.v1", "role":"diagnostic_fallback",
                "acceptance_eligible":false, "release_proof":false, "fresh_compile":false,
                "producer_task":guest.producer_task, "producer_generation":guest.producer_generation,
                "capture_sha256":guest.capture_sha256, "source_tree_sha256":guest.source_tree_sha256,
                "kernel_elf_sha256":guest.artifacts.kernel_sha256(), "placements":placements,
                "services":services
            });
            let size = publish(&target, &files, &manifest, self.max_output_bytes)?;
            Ok(
                json!({"producer_task":guest.producer_task, "output_bytes":size,
                "services":files.len(), "elapsed_us":started.elapsed().as_micros(),
                "fresh_compile":false, "acceptance_eligible":false, "release_proof":false}),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unique_linked_names_and_bound_packer_inputs_are_reusable() {
        assert!(selection(&[]).is_err());
        assert!(selection(&["../hello_world".into()]).is_err());
        assert!(selection(&["hello_world".into(), "hello_world".into()]).is_err());
        assert!(selection(&["hello_world".into(), "diagnosticsos".into()]).is_ok());
        let (mut steps, _) = crate::storage::guest_boot_image::tests::image_journal(1, false);
        assert!(producer(&steps, "diagnosticsos").is_ok());
        let i = steps
            .iter()
            .position(|s| s["output"] == "diagnosticsos.kex")
            .unwrap();
        let mut duplicate = steps.clone();
        duplicate.push(steps[i].clone());
        assert!(producer(&duplicate, "diagnosticsos").is_err());
        for missing in [Value::Null, json!("ff".repeat(32))] {
            steps[i]["input_elf_sha256"] = missing;
            assert!(producer(&steps, "diagnosticsos").is_err());
        }
    }

    #[test]
    fn file_digest_does_not_substitute_for_the_signed_image() -> Result<()> {
        let (elf, _) =
            crate::qemu::run::strict_no_build_raw_projection_tests::synthetic_aarch64_elf();
        let (mut bytes, _) = crate::cmd::kex::signed_kex_projection(
            Path::new("hello_world"),
            &elf,
            TargetArch::Aarch64,
            64,
        )?;
        let pack = |b: &[u8]| json!({"sha256":hex::encode(Sha256::digest(b))});
        let original = pack(&bytes);
        identity(&bytes, &original)?;
        *bytes.last_mut().unwrap() ^= 1;
        assert_eq!(
            identity(&bytes, &original).unwrap_err().to_string(),
            "GUEST_KEX_SLOT_MISMATCH"
        );
        assert_eq!(
            identity(&bytes, &pack(&bytes)).unwrap_err().to_string(),
            "INITIAL_EXPORT_HELLO_KEX_SIGNATURE_INVALID"
        );
        let sig = bytes.len() - abi::spawn::KEX_SIG_LEN_ML_DSA_87 as usize;
        bytes[sig - 1] ^= 1;
        assert_eq!(
            identity(&bytes, &pack(&bytes)).unwrap_err().to_string(),
            "INITIAL_EXPORT_HELLO_KEX_HASH_INVALID"
        );
        Ok(())
    }

    #[test]
    fn bounded_batch_never_exposes_partial_or_replaces_previous_output() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let target = root.join("images");
        let file = ("hello_world.kex".to_owned(), b"abc".as_slice());
        let record = json!({});
        assert!(publish(&target, &[file.clone()], &record, 4).is_err());
        assert!(!target.exists());
        assert!(publish(&target, &[file.clone(), file.clone()], &record, 8).is_err());
        assert!(!target.exists());
        assert_eq!(publish(&target, &[file], &record, 5)?, 5);
        assert!(publish(&target, &[], &record, 5).is_err());
        assert_eq!(fs::read(target.join("hello_world.kex"))?, b"abc");
        assert_eq!(fs::read(target.join("manifest.json"))?, b"{}");
        Ok(())
    }
}
