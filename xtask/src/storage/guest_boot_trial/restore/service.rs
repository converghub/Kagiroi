//! Restore only the original contents of a verified S3 service edit.
//! A compact bundle omits workspace pages, so it can never attest to them.
use super::*;
use crate::storage::{guest_service_edit, workspace_image};
use abi::storage::{
    build_volume::{BuildVolume, EXTENT_BYTES},
    workspace_image::DISK_BYTES,
};
use std::io::Read;

mod retained;

#[derive(clap::Args, Debug)]
pub(crate) struct Args {
    /// Completed Task. Omit both source flags to use its retained service artifact.
    #[arg(long)]
    task: PathBuf,
    /// Original workspace.img from the same Task, opened read-only.
    #[arg(long, conflicts_with = "bundle")]
    workspace: Option<PathBuf>,
    /// The exact compact K501SVC1 bytes previously retained from this Task.
    #[arg(long)]
    bundle: Option<PathBuf>,
    /// Retain only diagnosticsos.bundle instead of expanding service/.
    #[arg(long, requires = "workspace")]
    bundle_only: bool,
    /// Previous service/ directory. Clone matching ELF/KEX files if possible.
    /// The current Task must still supply and verify the entire result.
    #[arg(long, conflicts_with = "bundle_only")]
    reuse_from: Option<PathBuf>,
    /// New directory outside the producer store. Never replaces an output.
    #[arg(
        long,
        required_unless_present = "retained_dir",
        conflicts_with = "retained_dir"
    )]
    artifact_dir: Option<PathBuf>,
    /// Existing private directory for bounded, repeatable exports under <task-id>/service.
    /// Revalidate matching files in place. Never evict or overwrite other generations.
    #[arg(long, requires = "max_retained_bytes", conflicts_with = "bundle_only")]
    retained_dir: Option<PathBuf>,
    /// Maximum logical file bytes across all exports in --retained-dir, including staging.
    #[arg(long, requires = "retained_dir")]
    max_retained_bytes: Option<u64>,
    /// Maximum logical file bytes for this output, even on a repeat visit.
    #[arg(long)]
    max_output_bytes: u64,
}

struct Edit<'a> {
    disk: &'a Value,
    observed: &'a Value,
    input: BuildVolume,
    root_pid: u32,
    digest: &'a str,
    bytes: u64,
}

impl<'a> Edit<'a> {
    fn bind(producer: &'a Producer) -> Result<Self> {
        let GuestBuildOutcomeV1::VerifiedServiceEdit {
            elf_sha256,
            kex_sha256,
        } = &producer.receipt.outcome
        else {
            anyhow::bail!("GUEST_RESTORE_SERVICE_NOT_VERIFIED")
        };
        let input = &producer.receipt.input;
        let record = &producer.capture;
        let context = &record["expected_context"];
        let cleanup = &record["cleanup"]["embedded_receipt"];
        let capture = &record["capture"];
        let result = &capture["milestones"]["self_host_s3_result"];
        let observed = &result["decoded"];
        let disk = &record["workspace_disk_readback"];
        let name = hex::encode(&Sha256::digest(input.owner_episode_digest.as_bytes())[..16]);
        ensure!(
            context["guest_build_source"] == "edit_service"
                && context["parent_guest_build"].is_null()
                && context["private_workspace_disk_bytes"] == DISK_BYTES
                && context["owner_episode_digest"] == input.owner_episode_digest
                && context["git_commit"] == producer.source.commit
                && context["artifact_snapshot_digest"] == input.boot_artifacts_digest
                && context["qemu_snapshot_sha256"] == input.qemu_sha256
                && context["operation"]["image_digest"] == input.workload_image_digest
                && context["kernel_sha256"] == input.kernel_sha256
                && capture["binding"]["kernel_sha256"] == input.kernel_sha256
                && observed["parent_kernel_sha256"] == input.kernel_sha256
                && observed["build_name"] == name,
            "GUEST_RESTORE_SERVICE_CONTEXT"
        );
        ensure!(
            cleanup["blocked"] == false
                && cleanup["qemu_child_spawned"] == true
                && cleanup["capture_worker_joined"] == true
                && cleanup["strict_backend_snapshot_released"] == true
                && cleanup["cleanup"]["payload_reclaimed"] == true
                && [
                    "workspace_disk_error",
                    "qemu_error",
                    "capture_error",
                    "cleanup_error"
                ]
                .iter()
                .all(|key| record.get(*key) == Some(&Value::Null))
                && capture["milestones"]["observation_received"] == true
                && result["exit_status"] == 0
                && observed["retained_scope_subjects"] == 1
                && disk.get("boot").is_none()
                && disk["root_pid"] == result["spawned_pid"]
                && disk["sha256"] == observed["bundle_sha256"]
                && disk["bytes"] == observed["bundle_bytes"]
                && observed["elf_sha256"].as_str() == Some(elf_sha256)
                && observed["kex_sha256"].as_str() == Some(kex_sha256),
            "GUEST_RESTORE_SERVICE_CAPTURE"
        );
        let input = BuildVolume {
            name: name.as_bytes().try_into()?,
            bytes: disk["input_bytes"]
                .as_u64()
                .filter(|n| (1..=EXTENT_BYTES).contains(n))
                .context("GUEST_RESTORE_SERVICE_INPUT")?,
            digest: hex::decode(
                disk["input_sha256"]
                    .as_str()
                    .context("GUEST_RESTORE_SERVICE_INPUT")?,
            )?
            .try_into()
            .map_err(|_| anyhow::anyhow!("GUEST_RESTORE_SERVICE_INPUT"))?,
        };
        Ok(Self {
            disk,
            observed,
            input,
            root_pid: disk["root_pid"]
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .filter(|n| *n > 0)
                .context("GUEST_RESTORE_SERVICE_PID")?,
            digest: disk["sha256"]
                .as_str()
                .context("GUEST_RESTORE_SERVICE_DIGEST")?,
            bytes: disk["bytes"]
                .as_u64()
                .filter(|n| {
                    (guest_service_edit::HEADER as u64 + 129..=guest_service_edit::MAX_BYTES)
                        .contains(n)
                })
                .context("GUEST_RESTORE_SERVICE_SIZE")?,
        })
    }

    fn read(&self, path: &Path, workspace: bool) -> Result<Vec<u8>> {
        let mut file = fs::File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        let meta = file.metadata()?;
        let size = if workspace { DISK_BYTES } else { self.bytes };
        ensure!(
            meta.is_file() && meta.len() == size,
            "GUEST_RESTORE_SERVICE_SIZE"
        );
        let bytes = if workspace {
            let (bundle, readback) = workspace_image::read_service_bundle(
                &file,
                self.input,
                self.root_pid,
                self.digest,
                self.observed,
            )?;
            // The report for the three files is checked separately, after
            // both source formats have passed the same content verifier.
            let mut original = self.disk.clone();
            original
                .as_object_mut()
                .context("GUEST_RESTORE_SERVICE_MAP")?
                .remove("service");
            ensure!(readback == original, "GUEST_RESTORE_SERVICE_MAP");
            bundle
        } else {
            let mut bundle = vec![0u8; self.bytes as usize];
            file.read_exact(&mut bundle)?;
            bundle
        };
        ensure!(
            file.metadata()?.len() == size,
            "GUEST_RESTORE_SERVICE_SIZE_CHANGED"
        );
        Ok(bytes)
    }
}

impl Args {
    pub(crate) fn run(&self, arch: TargetArch) -> Result<Value> {
        let started = std::time::Instant::now();
        ensure!(arch == TargetArch::Aarch64, "GUEST_BOOT_ARCH");
        ensure!(
            !self.bundle_only || self.reuse_from.is_none(),
            "GUEST_RESTORE_SERVICE_SOURCE"
        );
        let (source, workspace) = match (&self.workspace, &self.bundle) {
            (Some(path), None) => (Some(path), true),
            (None, path) if !self.bundle_only => (path.as_ref(), false),
            _ => anyhow::bail!("GUEST_RESTORE_SERVICE_SOURCE"),
        };
        let task = self.task.canonicalize()?;
        let producer = Producer::load(&task)?;
        let edit = Edit::bind(&producer)?;
        let store = task.parent().context("GUEST_BOOT_TASK_STORE")?;
        let output_bytes = if self.bundle_only {
            edit.bytes
        } else {
            edit.bytes - guest_service_edit::HEADER as u64
        };
        ensure!(
            output_bytes <= self.max_output_bytes,
            "GUEST_RESTORE_OUTPUT_LIMIT"
        );
        let (destination, retained) = match (
            &self.artifact_dir,
            &self.retained_dir,
            self.max_retained_bytes,
        ) {
            (Some(path), None, None) => (path.clone(), None),
            (None, Some(root), Some(limit)) if !self.bundle_only => {
                let exports =
                    retained::Exports::admit(root, store, &producer.id, limit, output_bytes)?;
                (exports.destination.clone(), Some(exports))
            }
            _ => anyhow::bail!("GUEST_RESTORE_SERVICE_DESTINATION"),
        };
        let external;
        let bundle = match source {
            Some(path) => {
                external = edit.read(path, workspace)?;
                external.as_slice()
            }
            None => producer.service_bundle.as_deref().context(
                "GUEST_RESTORE_SERVICE_NOT_RETAINED: use --workspace or --bundle for a legacy Task",
            )?,
        };
        let service = guest_service_edit::verify(bundle, edit.observed)?;
        ensure!(
            service.report == edit.disk["service"],
            "GUEST_RESTORE_SERVICE_CHANGED"
        );
        let hit = retained.as_ref().filter(|r| r.present);
        let (materialization, retention) = if let Some(exports) = hit {
            // A retained directory is never a producer. Check all three
            // files, including the journal, against this exact verified input.
            ensure!(
                guest_service_edit::retained_bundle(&destination, edit.disk)? == bundle,
                "GUEST_RESTORE_RETAINED_CONTENT"
            );
            (
                json!({"reuse_requested":true,"cloned_files":[],"written_bytes":0}),
                Some(exports.checked(None)?),
            )
        } else {
            let (pending, destination) = staging(store, &destination)?;
            let root = pending.path();
            check_output(root, output_bytes, self.max_output_bytes)?;
            let materialization = if self.bundle_only {
                let mut file = fs::File::options()
                    .create_new(true)
                    .write(true)
                    .mode(0o400)
                    .open(root.join("diagnosticsos.bundle"))?;
                file.write_all(bundle)?;
                file.sync_all()?;
                Value::Null
            } else {
                service.publish_reusing(root, self.reuse_from.as_deref())?
            };
            fs::File::open(root)?.sync_all()?;
            let retention = retained
                .as_ref()
                .map(|exports| exports.checked(Some(root)))
                .transpose()?;
            publish_boot_artifacts(root, &destination)?;
            (materialization, retention)
        };
        let mut report = json!({
            "schema":"kagiroi.guest_service_restore.v1", "role":"diagnostic_fallback",
            "producer_task":producer.id, "capture_sha256":producer.receipt.capture.sha256,
            "producer_generation":producer.receipt.input.source_generation,
            "workspace_verified":workspace, "bundle_only":self.bundle_only,
            "from_task_artifact":source.is_none(),
            "materialization":materialization,
            "bundle_sha256":edit.digest, "elf_sha256":service.report["elf_sha256"],
            "kex_sha256":service.report["kex_sha256"], "journal_sha256":service.report["journal_sha256"],
            "signed_digest":service.report["signed_digest"], "output_bytes":output_bytes,
            "max_output_bytes":self.max_output_bytes,"elapsed_us":started.elapsed().as_micros(),
            "fresh_compile":false,"image_built":false,"acceptance_eligible":false,"release_proof":false
        });
        if let Some(retention) = retention {
            report["retention"] = retention;
        }
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kagiroi_task_runtime::guest_build::GuestBuildAttempt;

    #[test]
    fn compact_service_needs_the_bound_terminal_task_and_exact_bytes() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().canonicalize()?;
        let state = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(&dir)?;
        let store = FileTaskStore::open(state.path())?;
        let (input, request) = super::super::tests::build_request();
        let name = hex::encode(&Sha256::digest(input.owner_episode_digest.as_bytes())[..16]);
        let sha = |bytes: &[u8]| hex::encode(Sha256::digest(bytes));
        let arch = TargetArch::Aarch64;
        let (elf, _) =
            crate::qemu::run::strict_no_build_raw_projection_tests::synthetic_aarch64_elf();
        let (kex, _) =
            crate::cmd::kex::signed_kex_projection(Path::new("diagnosticsos"), &elf, arch, 128)?;
        let (mut steps, _) = guest_boot_image::tests::edit_journal();
        steps.truncate(24);
        let stdout = format!("guest-build:{}\n", name.chars().rev().collect::<String>());
        steps[2]["stdout"] = json!(stdout);
        steps[2]["sha256"] = json!(sha(stdout.as_bytes()));
        steps[22]["diagnostics_source"]["selection"] = json!("edit_service");
        steps[22]["sha256"] = json!(sha(&elf));
        steps[23]["input_elf_sha256"] = json!(sha(&elf));
        steps[23]["sha256"] = json!(sha(&kex));
        let journal = serde_json::to_vec(&steps)?;
        let mut bytes = b"K501SVC1".to_vec();
        for len in [elf.len(), kex.len(), journal.len()] {
            bytes.extend((len as u32).to_le_bytes());
        }
        bytes.extend(&elf);
        bytes.extend(&kex);
        bytes.extend(&journal);
        let observed = json!({"service_only":true,"image_built":false,"build_steps":24,
            "parent_kernel_sha256":input.kernel_sha256,"build_name":name,"retained_scope_subjects":1,
            "bundle_bytes":bytes.len(),"bundle_sha256":sha(&bytes),
            "elf_sha256":sha(&elf),"kex_sha256":sha(&kex),"journal_sha256":sha(&journal),
            "cargo_pid":901,"packer_pid":902});
        let report = guest_service_edit::verify(&bytes, &observed)?.report;
        let record = json!({
            "expected_context":{"source_generation":input.source_generation,"guest_build_source":"edit_service",
                "git_commit":request.source.commit,"private_workspace_disk_bytes":DISK_BYTES,
                "owner_episode_digest":input.owner_episode_digest,"kernel_sha256":input.kernel_sha256,
                "qemu_snapshot_sha256":input.qemu_sha256,"artifact_snapshot_digest":input.boot_artifacts_digest,
                "operation":{"image_digest":input.workload_image_digest}},
            "capture":{"binding":{"kernel_sha256":input.kernel_sha256},"milestones":{
                "observation_received":true, "self_host_s3_result":{"exit_status":0,"spawned_pid":4103,"decoded":observed}}},
            "cleanup":{"embedded_receipt":{"qemu_child_terminal_observed":true,"complete":true,
                "blocked":false,"qemu_child_spawned":true,"capture_worker_joined":true,
                "strict_backend_snapshot_released":true,"cleanup":{"payload_reclaimed":true}}},
            "workspace_disk_readback":{"input_bytes":4,"input_sha256":sha(b"seed"),"bytes":bytes.len(),
                "sha256":sha(&bytes),"service":report,"root_pid":4103},
            "workspace_disk_error":null,"capture_error":null,"qemu_error":null,"cleanup_error":null
        });
        let evidence = dir.join("capture");
        fs::create_dir(&evidence)?;
        let attempt = GuestBuildAttempt::start(store.clone(), request, &evidence)?;
        // The owner retains only the exact exported bytes. Independently
        // published outputs may go away before the next invocation.
        let exported = guest_service_edit::verify(&bytes, &observed)?;
        exported.publish(&evidence)?;
        let retained = guest_service_edit::retained_bundle(
            attempt.evidence_root(),
            &record["workspace_disk_readback"],
        )?;
        assert_eq!(retained, bytes);
        let snapshot = attempt.finish_with_bundle(
            GuestBuildOutcomeV1::VerifiedServiceEdit {
                elf_sha256: sha(&elf),
                kex_sha256: sha(&kex),
            },
            &serde_json::to_vec(&record)?,
            Some(&retained),
        )?;
        let task = store.task_dir(&snapshot.task_id)?;
        let mut producer = Producer::load(&task)?;
        assert!(Edit::bind(&producer).is_ok());
        for path in [
            "/expected_context/owner_episode_digest",
            "/cleanup/embedded_receipt/cleanup/payload_reclaimed",
            "/workspace_disk_readback/root_pid",
        ] {
            let mut changed = record.clone();
            *changed.pointer_mut(path).unwrap() = Value::Null;
            producer.capture = changed;
            assert!(Edit::bind(&producer).is_err());
        }
        let bundle = dir.join("diagnosticsos.bundle");
        let output = dir.join("restored");
        let limit = (bytes.len() - guest_service_edit::HEADER) as u64;
        let mut args = Args {
            task,
            workspace: None,
            bundle: Some(bundle.clone()),
            bundle_only: false,
            reuse_from: None,
            artifact_dir: Some(output.clone()),
            retained_dir: None,
            max_retained_bytes: None,
            max_output_bytes: limit - 1,
        };
        fs::write(&bundle, &bytes)?;
        assert_eq!(
            args.run(arch).unwrap_err().to_string(),
            "GUEST_RESTORE_OUTPUT_LIMIT"
        );
        args.max_output_bytes = limit;
        bytes[64] ^= 1;
        fs::write(&bundle, &bytes)?;
        assert_eq!(args.run(arch).unwrap_err().to_string(), "GUEST_EDIT_BUNDLE");
        assert!(!output.exists());
        bytes[64] ^= 1;
        fs::write(&bundle, &bytes)?;
        let result = args.run(arch)?;
        assert_eq!(result["workspace_verified"], false);
        assert_eq!(result["output_bytes"], limit);
        assert_eq!(result["materialization"]["written_bytes"], limit);
        assert_eq!(result["fresh_compile"], false);
        assert_eq!(fs::read(output.join("service/diagnosticsos.kex"))?, kex);
        assert_eq!(fs::read(output.join("service/diagnosticsos.elf"))?, elf);
        assert_eq!(fs::read(output.join("service/build-steps.json"))?, journal);
        assert!(args.run(arch).is_err());
        assert!(GuestKernel::load(&args.task, &output).is_err());
        args.bundle = None;
        let from_task = dir.join("from-task");
        args.artifact_dir = Some(from_task.clone());
        args.reuse_from = Some(output.join("service"));
        args.max_output_bytes = limit - 1;
        assert_eq!(
            args.run(arch).unwrap_err().to_string(),
            "GUEST_RESTORE_OUTPUT_LIMIT"
        );
        assert!(!from_task.exists());
        args.max_output_bytes = limit;
        let committed = args.run(arch)?;
        assert_eq!(committed["from_task_artifact"], true);
        assert_eq!(committed["workspace_verified"], false);
        assert_eq!(committed["output_bytes"], limit);
        assert_eq!(committed["materialization"]["reuse_requested"], true);
        let shared = committed["materialization"]["cloned_files"]
            .as_array()
            .unwrap();
        let mut written = journal.len();
        for (name, size) in [
            ("diagnosticsos.elf", elf.len()),
            ("diagnosticsos.kex", kex.len()),
        ] {
            if !shared.contains(&json!(name)) {
                written += size;
            }
        }
        assert!(!shared.contains(&json!("build-steps.json")));
        assert_eq!(committed["materialization"]["written_bytes"], written);
        assert_eq!(committed["signed_digest"], result["signed_digest"]);
        let previous = output.join("service");
        let current = from_task.join("service");
        for name in ["diagnosticsos.elf", "diagnosticsos.kex", "build-steps.json"] {
            use std::os::unix::fs::MetadataExt;
            let original = previous.join(name);
            let restored = current.join(name);
            let meta = restored.symlink_metadata()?;
            assert_ne!(meta.ino(), original.metadata()?.ino());
            assert_eq!(meta.nlink(), 1);
            assert_eq!(meta.mode() & 0o7777, 0o400);
            assert_eq!(fs::read(&restored)?, fs::read(&original)?);
        }
        // A full directory still serves the exact Task, without staging or
        // rewriting even its journal. A damaged export is not a cache miss.
        let retained_dir = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(&dir)?;
        args.artifact_dir = None;
        args.retained_dir = Some(retained_dir.path().to_path_buf());
        args.max_retained_bytes = Some(limit);
        args.reuse_from = Some(current.clone());
        let first = args.run(arch)?;
        let folder = retained_dir.path().join(&snapshot.task_id).join("service");
        let steps = folder.join("build-steps.json");
        let modified = steps.metadata()?.modified()?;
        assert_eq!(first["retention"]["staged_file_bytes"], limit);
        assert_eq!(first["retention"]["total_file_bytes"], limit);
        for _ in 0..3 {
            let hit = args.run(arch)?;
            assert_eq!(hit["retention"]["reused"], true);
            assert_eq!(hit["retention"]["staged_file_bytes"], 0);
            assert_eq!(hit["retention"]["total_file_bytes"], limit);
            assert_eq!(hit["materialization"]["written_bytes"], 0);
            assert_eq!(steps.metadata()?.modified()?, modified);
        }
        args.max_retained_bytes = Some(limit - 1);
        assert!(args.run(arch).is_err());
        args.max_retained_bytes = Some(limit);
        args.max_output_bytes = limit - 1;
        assert!(args.run(arch).is_err());
        args.max_output_bytes = limit;
        fs::remove_file(&steps)?;
        let corrupt = vec![b'!'; journal.len()];
        fs::write(&steps, &corrupt)?;
        fs::set_permissions(&steps, fs::Permissions::from_mode(0o400))?;
        assert!(args.run(arch).is_err());
        assert_eq!(fs::read(&steps)?, corrupt);
        fs::remove_file(&steps)?;
        fs::write(&steps, &journal)?;
        fs::set_permissions(&steps, fs::Permissions::from_mode(0o400))?;
        // Even a perfect previous export cannot rescue a damaged producer.
        args.reuse_from = Some(current.clone());
        fs::remove_dir_all(&previous)?;
        assert_eq!(fs::read(current.join("diagnosticsos.kex"))?, kex);
        let retained = args.task.join("diagnosticsos.bundle");
        bytes[64] ^= 1;
        fs::write(retained, &bytes)?;
        assert!(args.run(arch).is_err());
        assert_eq!(fs::read(steps)?, journal);
        args.retained_dir = None;
        args.max_retained_bytes = None;
        let damaged = dir.join("damaged");
        args.artifact_dir = Some(damaged.clone());
        assert!(args.run(arch).is_err());
        assert!(!damaged.exists());
        assert_eq!(store.load(&snapshot.task_id)?.sequence, snapshot.sequence);
        Ok(())
    }
}
