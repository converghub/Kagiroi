use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProvisionedImage {
    image: Image,
    elf_file: std::path::PathBuf,
    raw_file: std::path::PathBuf,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Bootstrap {
    scope: String,
    active: ProvisionedImage,
    rescue: ProvisionedImage,
    policy: Policy,
}

fn pin(root: &Path, source: &ProvisionedImage) -> Result<()> {
    use crate::qemu::run::capture_guest_boot_artifacts;
    ensure!(source.image.valid(), "BOOT_PIN_IMAGE");
    let pins = root.join("images");
    fs::create_dir_all(&pins)?;
    let dest = pins.join(&source.image.raw);
    if dest.try_exists()? {
        capture_guest_boot_artifacts(&dest, &source.image.elf, &source.image.raw)?;
        return Ok(());
    }
    let prep = tempfile::Builder::new()
        .prefix(".pending-image-")
        .tempdir_in(&pins)?;
    for (from, name) in [
        (&source.elf_file, "kagiroi_kernel.elf"),
        (&source.raw_file, "uefi-aarch64.bin"),
    ] {
        ensure!(
            fs::symlink_metadata(from)?.is_file(),
            "BOOT_PIN_INDIRECT_INPUT"
        );
        let to = prep.path().join(name);
        fs::copy(from, &to)?;
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&to, fs::Permissions::from_mode(0o400))?;
        fs::File::open(to)?.sync_all()?;
    }
    capture_guest_boot_artifacts(prep.path(), &source.image.elf, &source.image.raw)?;
    fs::File::open(prep.path())?.sync_all()?;
    kagiroi_task_runtime::guest_build::publish_boot_artifacts(prep.path(), &dest)?;
    Ok(())
}

fn json_input<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= 64 * 1024,
        "BOOT_SELECTOR_INPUT_SIZE"
    );
    let mut bytes = Vec::new();
    file.take(64 * 1024 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 64 * 1024, "BOOT_SELECTOR_INPUT_GREW");
    Ok(serde_json::from_slice(&bytes)?)
}

#[derive(clap::Subcommand)]
pub(crate) enum Action {
    /// Initialize a fresh private experiment from operator-provisioned image digests and role keys.
    Init {
        #[arg(long)]
        configuration: std::path::PathBuf,
    },
    /// Preserve one acknowledged file from a fresh boot of the currently selected slot.
    EnrollData {
        #[arg(long)]
        artifact_dir: std::path::PathBuf,
    },
    /// Stage only the bounded proposal recovered from a completed guest Kernel build.
    Stage {
        #[arg(long)]
        task: std::path::PathBuf,
        #[arg(long)]
        build_dir: std::path::PathBuf,
        #[arg(long)]
        security_epoch: u64,
        #[arg(long)]
        data_schema: u64,
        #[arg(long,value_enum,default_value_t=TrialCase::Readback)]
        trial_case: TrialCase,
    },
    /// Boot the slot selected by the policy on a fresh private data disk.
    Boot {
        #[arg(long)]
        artifact_dir: std::path::PathBuf,
    },
    /// Export the exact bytes an independent authority must review and sign.
    ApprovalRequest {
        #[arg(value_enum)]
        effect: Effect,
    },
    /// Spend the trial permit, run two cold boots on a private disk and retain the health receipt.
    Trial {
        #[arg(long)]
        permit: std::path::PathBuf,
    },
    /// Verify the separate promotion permit and durably select the candidate slot.
    #[command(visible_alias = "apply")]
    Promote {
        #[arg(long)]
        permit: std::path::PathBuf,
    },
    /// Discard the pending proposal at the exact ledger head shown by status.
    Cancel {
        #[arg(long)]
        expected_head: String,
    },
    /// Export a one-use return to the previous permitted slot for the promotion authority.
    RollbackRequest,
    /// Restore the previous slot without lowering the security floor.
    Rollback {
        #[arg(long)]
        permit: std::path::PathBuf,
    },
    /// Verify selected, pending, fallback and rescue images and enrolled data on disk.
    Check,
    /// Reconcile a stopped trial using the supervisor's two durable, same-episode fence receipts.
    Recover,
    /// Apply a monotonic, separately signed security-floor and revocation decision.
    Security {
        #[arg(long)]
        decision: std::path::PathBuf,
    },
    /// Approve new ML-DSA-87 role keys with the current and incoming security authorities.
    RotateKeys {
        #[arg(long)]
        decision: std::path::PathBuf,
        /// Emit the exact bytes to approve before either signature is supplied.
        #[arg(long)]
        print_message: bool,
    },
    /// Read and verify the ledger, including the external security policy.
    Status,
}

fn verify_image(root: &Path, image: &Image) -> Result<()> {
    crate::qemu::run::capture_guest_boot_artifacts(
        &root.join("images").join(&image.raw),
        &image.elf,
        &image.raw,
    )
    .with_context(|| format!("BOOT_SELECTOR_PIN_MISMATCH {}", image.raw))?;
    Ok(())
}

fn verify_state(root: &Path, state: &State) -> Result<()> {
    if let Some(data) = &state.data {
        protected_data::verify_pin(&root.join("data"), data)?;
    }
    let selected = state
        .normal_boot()
        .context("BOOT_SELECTOR_NO_PERMITTED_BOOT")?;
    verify_image(root, selected)?;
    if selected != &state.rescue && state.policy.allows(&state.rescue) {
        verify_image(root, &state.rescue)?;
    }
    if selected != &state.last_good && state.policy.allows(&state.last_good) {
        verify_image(root, &state.last_good)?;
    }
    if let Some(binding) = state.pending() {
        verify_image(root, &binding.candidate)?;
    }
    Ok(())
}

// Replay checks the decision independently of today's files. At publication
// also require every byte needed by the next boot and its fallback. Checking
// the *resulting* state keeps rollback possible even if the new slot is lost.
pub(super) fn switch(root: &Path, log: &mut Journal, event: Transition) -> Result<()> {
    let next = event.apply(Some(log.state()?), &log.head)?;
    let data = next.data.as_ref().context("BOOT_DATA_NOT_ENROLLED")?;
    protected_data::verify_pin(&root.join("data"), data)?;
    verify_image(root, &next.active)?;
    if next.active != next.last_good {
        verify_image(root, &next.last_good)?;
    }
    log.change(event)
}

fn status(log: &Journal, checked: bool) -> Result<serde_json::Value> {
    let state = log.state()?;
    let current_keys = state.policy.uses_ml_dsa();
    let next = match state.phase {
        Phase::Running { .. } | Phase::Quarantined { .. } => "recover",
        _ if !current_keys => "rotate-keys",
        Phase::Stable if state.data.is_none() => "enroll-data",
        Phase::Stable => "stage",
        Phase::Staged { .. } => "approval-request trial",
        Phase::Verified { .. } => "approval-request promote",
        Phase::Rescue if state.normal_boot().is_some() => "boot",
        Phase::Rescue => "blocked",
    };
    Ok(serde_json::json!({
        "schema": "kagiroi.local.system_update.v1",
        "state": state, "selected": state.normal_boot(), "ledger_head": log.head,
        "next": next, "pins_checked": checked,
        "signature_algorithm": current_keys.then_some(kagiroi_pqc::ALGORITHM),
        "key_rotation_required": !current_keys,
        "rollback_available": current_keys && state.rollback_request(&log.head).is_ok(),
        "role":"diagnostic_fallback", "acceptance_eligible":false, "release_proof":false
    }))
}

// A unique output path makes the requested observation part of the broker
// action. Reserve it before any effect. A failed operation may leave an empty
// file, never a previous operation's successful JSON.
fn reserve_output(root: &Path, path: &Path) -> Result<fs::File> {
    let absolute = std::path::absolute(path)?;
    let parent = absolute
        .parent()
        .context("BOOT_OUTPUT_PARENT")?
        .canonicalize()?;
    let directory = if root.try_exists()? {
        root.canonicalize()?
    } else {
        let root = std::path::absolute(root)?;
        root.parent()
            .context("BOOT_SELECTOR_PARENT")?
            .canonicalize()?
            .join(root.file_name().context("BOOT_SELECTOR_NAME")?)
    };
    let destination = parent.join(path.file_name().context("BOOT_OUTPUT_NAME")?);
    ensure!(
        !destination.starts_with(directory),
        "BOOT_OUTPUT_INSIDE_SELECTOR"
    );
    Ok(fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(destination)?)
}

fn emit(output: Option<fs::File>, value: serde_json::Value) -> Result<()> {
    let text = serde_json::to_string_pretty(&value)?;
    if let Some(mut file) = output {
        writeln!(file, "{text}")?;
        file.sync_all()?;
    }
    println!("{text}");
    Ok(())
}

pub(crate) async fn run(
    root: &Path,
    out: Option<&Path>,
    action: &Action,
    arch: crate::TargetArch,
    qemu: Option<String>,
) -> Result<()> {
    use crate::qemu::run::capture_guest_boot_artifacts;
    use crate::storage::persist_reboot::{
        STORAGE_PERSIST_REPORT_FILE, StoragePersistArgs, StoragePersistScenario,
    };
    ensure!(
        arch == crate::TargetArch::Aarch64 && qemu.is_none(),
        "BOOT_SELECTOR_FIXED_PLATFORM"
    );
    let output = out.map(|path| reserve_output(root, path)).transpose()?;
    if let Action::Init { configuration } = action {
        let config: Bootstrap = json_input(configuration)?;
        ensure!(config.policy.uses_ml_dsa(), "BOOT_ML_DSA_KEYS_REQUIRED");
        let state = State::new(
            config.scope,
            config.active.image.clone(),
            config.rescue.image.clone(),
            config.policy,
        )?;
        ensure!(!root.try_exists()?, "BOOT_SELECTOR_DESTINATION_EXISTS");
        let parent = root.parent().context("BOOT_SELECTOR_PARENT")?;
        let staging = tempfile::Builder::new()
            .prefix(".pending-selector-")
            .tempdir_in(parent)?;
        let mut log = Journal::open(&staging.path().join("ledger"), true)?;
        pin(staging.path(), &config.active)?;
        pin(staging.path(), &config.rescue)?;
        log.initialize(state)?;
        let initial = status(&log, true)?;
        drop(log);
        fs::File::open(staging.path())?.sync_all()?;
        kagiroi_task_runtime::guest_build::publish_boot_artifacts(staging.path(), root)?;
        return emit(output, initial);
    }
    let mut log = Journal::open(&root.join("ledger"), false)?;
    // Stop before pinning a proposal, exporting an approval or launching a
    // guest. Recovery and previously authorized boot remain available.
    if matches!(
        action,
        Action::Stage { .. }
            | Action::Trial { .. }
            | Action::ApprovalRequest { .. }
            | Action::Promote { .. }
            | Action::RollbackRequest
            | Action::Rollback { .. }
            | Action::Security { .. }
    ) {
        ensure!(
            log.state()?.policy.uses_ml_dsa(),
            "BOOT_KEY_ROTATION_REQUIRED"
        );
    }
    match action {
        Action::EnrollData { artifact_dir } => {
            let state = log.state()?;
            ensure!(
                state.data.is_none() && matches!(state.phase, Phase::Stable),
                "BOOT_DATA_ALREADY_ENROLLED"
            );
            let image = state
                .normal_boot()
                .context("BOOT_SELECTOR_NO_PERMITTED_BOOT")?;
            let snapshot = capture_guest_boot_artifacts(
                &root.join("images").join(&image.raw),
                &image.elf,
                &image.raw,
            )?;
            let args = StoragePersistArgs {
                arch,
                qemu_binary: None,
                release: false,
                no_build: true,
                scenario: StoragePersistScenario::Readback,
                artifact_dir: artifact_dir.clone(),
                timeout_secs: 180,
            };
            let report = crate::storage::persist_reboot::run_selected_boot(args, &snapshot).await?;
            let data = ProtectedData::from_live(&report)?;
            protected_data::preserve(
                &artifact_dir.join(crate::storage::persist_reboot::STORAGE_PERSIST_DISK_FILE),
                &root.join("data"),
                &data,
            )?;
            log.change(Transition::Enroll(data))?;
        }
        Action::Stage {
            task,
            build_dir,
            security_epoch,
            data_schema,
            trial_case,
        } => {
            let candidate = crate::storage::guest_boot_trial::GuestKernel::load(task, build_dir)?;
            let proposal = candidate
                .guest_proposal
                .as_ref()
                .context("BOOT_SELECTOR_GUEST_PROPOSAL_REQUIRED")?;
            let state = log.state()?;
            ensure!(
                proposal["parent_kernel_sha256"] == state.active.elf
                    && proposal["candidate_raw_sha256"] == candidate.raw_sha256,
                "BOOT_SELECTOR_PARENT_MISMATCH"
            );
            let image = Image {
                raw: candidate.raw_sha256,
                elf: candidate.artifacts.kernel_sha256(),
                epoch: *security_epoch,
                data_schema: *data_schema,
            };
            ensure!(
                image.raw != state.active.raw && image.raw != state.rescue.raw,
                "BOOT_SELECTOR_DUPLICATE_IMAGE"
            );
            let directory = build_dir.canonicalize()?.join("boot");
            let mut nonce = [0; 32];
            fs::File::open("/dev/urandom")?.read_exact(&mut nonce)?;
            let binding = Binding {
                scope: state.scope().to_owned(),
                deployment: state.deployment,
                security_revision: state.security_revision,
                trial_case: *trial_case,
                data_sha256: state.data.as_ref().map(|d| d.disk_sha256.clone()),
                parent_raw: state.active.raw.clone(),
                candidate: image.clone(),
                task: candidate.producer_task,
                capture: candidate.capture_sha256,
                nonce: hex::encode(nonce),
            };
            let mut preview = state.clone();
            preview.stage(binding.clone())?;
            pin(
                root,
                &ProvisionedImage {
                    image,
                    elf_file: directory.join("kagiroi_kernel.elf"),
                    raw_file: directory.join("uefi-aarch64.bin"),
                },
            )?;
            log.change(Transition::Stage(binding))?;
        }
        Action::Boot { artifact_dir } => {
            let image = log
                .state()?
                .normal_boot()
                .context("BOOT_SELECTOR_NO_PERMITTED_BOOT")?;
            let snapshot = capture_guest_boot_artifacts(
                &root.join("images").join(&image.raw),
                &image.elf,
                &image.raw,
            )?;
            let args = StoragePersistArgs {
                arch,
                qemu_binary: None,
                release: false,
                no_build: true,
                scenario: StoragePersistScenario::Readback,
                artifact_dir: artifact_dir.clone(),
                timeout_secs: 180,
            };
            let report = crate::storage::persist_reboot::run_selected_boot(args, &snapshot).await?;
            if let Some(data) = &log.state()?.data {
                let episode = report["run_id"].as_str().context("BOOT_SELECTOR_RUN_ID")?;
                protected_data::read_shadow(
                    &artifact_dir.join("protected"),
                    &root.join("data"),
                    data,
                    episode,
                    &snapshot,
                )
                .await?;
            }
        }
        Action::Trial { permit } => {
            let permit: Permit = json_input(permit)?;
            let binding = log
                .state()?
                .pending()
                .context("BOOT_SELECTOR_NOT_STAGED")?
                .clone();
            let artifacts = capture_guest_boot_artifacts(
                &root.join("images").join(&binding.candidate.raw),
                &binding.candidate.elf,
                &binding.candidate.raw,
            )?;
            log.change(Transition::Trial(permit))?;
            let evidence = root.join(format!("trial-{}", binding.nonce));
            let args = StoragePersistArgs {
                arch,
                qemu_binary: None,
                release: false,
                no_build: true,
                scenario: match binding.trial_case {
                    TrialCase::Readback => StoragePersistScenario::Readback,
                    TrialCase::BeforeFlush => StoragePersistScenario::StopBeforeFlush,
                },
                artifact_dir: evidence.clone(),
                timeout_secs: 180,
            };
            match crate::storage::persist_reboot::run_storage_persist_trial(
                args,
                &artifacts,
                &binding.nonce,
            )
            .await
            {
                Ok(report) => {
                    ensure!(
                        report["guest_built_kernel_sha256"] == binding.candidate.elf
                            && report["verdict"]["status"] == "pass",
                        "BOOT_SELECTOR_HEALTH_BINDING"
                    );
                    let data = log
                        .state()?
                        .data
                        .as_ref()
                        .context("BOOT_DATA_NOT_ENROLLED")?;
                    let episode = format!("storage-persist-trial-{}", binding.nonce);
                    let protected_result = protected_data::read_shadow(
                        &evidence.join("protected"),
                        &root.join("data"),
                        data,
                        &episode,
                        &artifacts,
                    )
                    .await;
                    let protected = match protected_result {
                        Ok(proof) => proof,
                        Err(error) => {
                            log.change(Transition::Finish {
                                fenced: false,
                                health: None,
                            })?;
                            return Err(error);
                        }
                    };
                    let bytes = fs::read(evidence.join(STORAGE_PERSIST_REPORT_FILE))?;
                    ensure!(
                        serde_json::from_slice::<serde_json::Value>(&bytes)? == report,
                        "BOOT_SELECTOR_STORAGE_REPORT_DRIFT"
                    );
                    let health = hex::encode(Sha256::digest(serde_json::to_vec(&(
                        hex::encode(Sha256::digest(bytes)),
                        protected,
                    ))?));
                    if binding.trial_case == TrialCase::Readback {
                        log.change(Transition::Finish {
                            fenced: true,
                            health: Some(health),
                        })?;
                    } else {
                        // The interruption scenario's pass verifies the actual stopped writer
                        // and its failed save. It cannot establish candidate health.
                        let fenced =
                            both_writers_fenced(&evidence, &binding.candidate.elf, &binding.nonce);
                        log.change(Transition::Finish {
                            fenced,
                            health: None,
                        })?;
                    }
                }
                Err(error) => {
                    // The durable intent precedes any VMM. Missing terminal
                    // evidence never authorizes handing the backing to another writer.
                    let fenced =
                        both_writers_fenced(&evidence, &binding.candidate.elf, &binding.nonce);
                    log.change(Transition::Finish {
                        fenced,
                        health: None,
                    })?;
                    return Err(error);
                }
            }
        }
        Action::Promote { permit } => {
            let permit: Permit = json_input(permit)?;
            switch(root, &mut log, Transition::Promote(permit))?;
        }
        Action::RollbackRequest => {
            let request = log.state()?.rollback_request(&log.head)?;
            return emit(
                output,
                serde_json::json!({
                    "schema": "kagiroi.local.boot_rollback_request.v1",
                    "ledger_head": log.head,
                    "effect": "rollback",
                    "signature_algorithm": kagiroi_pqc::ALGORITHM,
                    "message_hex": hex::encode(request.message()?),
                    "unsigned_permit": request,
                }),
            );
        }
        Action::Rollback { permit } => {
            switch(root, &mut log, Transition::Rollback(json_input(permit)?))?;
        }
        Action::Cancel { expected_head } => {
            log.change(Transition::Cancel {
                expected_head: expected_head.clone(),
            })?;
        }
        Action::Check => {
            verify_state(root, log.state()?)?;
        }
        Action::Recover => {
            let binding = log
                .state()?
                .pending()
                .context("BOOT_SELECTOR_NO_TRIAL")?
                .clone();
            let evidence = root.join(format!("trial-{}", binding.nonce));
            let fenced = both_writers_fenced(&evidence, &binding.candidate.elf, &binding.nonce);
            log.change(Transition::Finish {
                fenced,
                health: None,
            })?;
        }
        Action::RotateKeys {
            decision,
            print_message,
        } => {
            let change: KeyRotation = json_input(decision)?;
            if *print_message {
                change.validated_policy(log.state()?, &log.head)?;
                let message = hex::encode(change.message()?);
                if let Some(mut file) = output {
                    writeln!(file, "{message}")?;
                    file.sync_all()?;
                }
                println!("{message}");
                return Ok(());
            }
            log.change(Transition::RotateKeys(change))?;
        }
        Action::Security { decision } => {
            let update: SecurityChange = json_input(decision)?;
            log.change(Transition::Security(update))?;
        }
        Action::ApprovalRequest { effect } => {
            let request = log.state()?.unsigned_request(*effect)?;
            let bytes = request.message()?;
            return emit(
                output,
                serde_json::json!({
                    "schema": "kagiroi.local.boot_approval_request.v1",
                    "ledger_head": log.head,
                    "effect": effect,
                    "message_hex": hex::encode(bytes),
                    "signature_algorithm": kagiroi_pqc::ALGORITHM,
                    "unsigned_permit": request,
                }),
            );
        }
        Action::Status => {}
        Action::Init { .. } => unreachable!(),
    }
    let checked = matches!(
        action,
        Action::Check | Action::Promote { .. } | Action::Rollback { .. }
    );
    emit(output, status(&log, checked)?)
}

fn both_writers_fenced(root: &Path, elf: &str, nonce: &str) -> bool {
    let episode = format!("storage-persist-trial-{nonce}");
    let mut ids = BTreeSet::new();
    let mut writers = vec!["boot1", "boot2"];
    if root.join("protected").exists() {
        writers.push("protected/boot");
    }
    writers.iter().all(|boot| {
        let Ok(bytes) = fs::read(root.join(boot).join("initial-export-capture.json")) else {
            return false;
        };
        let Ok(capture) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            return false;
        };
        let cleanup = &capture["cleanup"]["embedded_receipt"];
        let id = capture["capture"]["binding"]["qemu_process_start_identity_digest"].as_str();
        capture["expected_context"]["operation"]["storage_run_id"] == episode
            && capture["expected_context"]["kernel_sha256"] == elf
            && cleanup["complete"] == true
            && cleanup["qemu_child_terminal_observed"] == true
            && cleanup["capture_worker_joined"] == true
            && cleanup["cleanup"]["payload_reclaimed"] == true
            && id.is_some_and(|s| !s.is_empty() && ids.insert(s.to_owned()))
    })
}

#[cfg(test)]
mod output_tests {
    use super::*;

    #[test]
    fn boot_selector_results_are_private_and_cannot_overwrite_a_record() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("selector");
        let path = tmp.path().join("read.json");
        assert!(reserve_output(&root, &root).is_err());
        fs::create_dir(&root).unwrap();
        assert!(reserve_output(&root, &root.join("bad")).is_err());
        let alias = tmp.path().join("alias");
        std::os::unix::fs::symlink(&root, &alias).unwrap();
        assert!(reserve_output(&root, &alias.join("bad")).is_err());
        let file = reserve_output(&root, &path).unwrap();
        assert_eq!(file.metadata().unwrap().mode() & 0o077, 0);
        emit(Some(file), serde_json::json!({"step": 1})).unwrap();
        assert!(reserve_output(&root, &path).is_err());
        assert_eq!(json_input::<serde_json::Value>(&path).unwrap()["step"], 1);
    }
}
