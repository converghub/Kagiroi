//! Tie independently captured builds to the OS that ran each compiler.
use super::*;
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeSet;
mod continuation;
use continuation::{Previous, Seen};

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Case {
    SameSource,
    ChangedSource,
    UpdaterEvolution,
    FeatureEvolution,
    PackerEvolution,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Generation {
    task: PathBuf,
    build_dir: PathBuf,
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Experiment {
    Series {
        case: Case,
        builds: Vec<Generation>,
        previous: Option<Previous>,
    },
    // Existing experiments name each input. Normalize them once, so they
    // undergo exactly the same checks as a newly recorded series.
    Named {
        case: Case,
        k0_build: Generation,
        k1_build: Generation,
        #[serde(alias = "k2_probe_build", alias = "k2_build")]
        k2_probe: Generation,
        #[serde(alias = "k3_build")]
        k3_probe: Option<Generation>,
        k4_probe: Option<Generation>,
    },
}

impl Experiment {
    fn previous(&self) -> Option<Previous> {
        match self {
            Self::Series { previous, .. } => previous.clone(),
            Self::Named { .. } => None,
        }
    }

    fn into_series(self) -> Result<(Case, Vec<Generation>)> {
        match self {
            Self::Series {
                case,
                builds,
                previous,
            } => {
                ensure!(
                    previous.is_none() || matches!(case, Case::FeatureEvolution),
                    "LINEAGE_RESUME_OBJECTIVE"
                );
                ensure!(
                    matches!(
                        case,
                        Case::UpdaterEvolution | Case::FeatureEvolution | Case::PackerEvolution
                    ) && (!matches!(case, Case::PackerEvolution)
                        || builds.len() <= packer::SITES + 1)
                        && builds.len() >= if previous.is_some() { 2 } else { 3 },
                    "LINEAGE_UPDATER_COUNT"
                );
                Ok((case, builds))
            }
            Self::Named {
                case,
                k0_build,
                k1_build,
                k2_probe,
                k3_probe,
                k4_probe,
            } => {
                ensure!(
                    !matches!(case, Case::FeatureEvolution | Case::PackerEvolution),
                    "LINEAGE_FEATURE_SERIES_REQUIRED"
                );
                ensure!(
                    matches!(case, Case::UpdaterEvolution) || k3_probe.is_none(),
                    "LINEAGE_UNEXPECTED_FOURTH_BUILD"
                );
                ensure!(
                    k4_probe.is_none() || k3_probe.is_some(),
                    "LINEAGE_MISSING_FOURTH_BUILD"
                );
                let mut inputs = vec![k0_build, k1_build, k2_probe];
                inputs.extend(k3_probe);
                inputs.extend(k4_probe);
                Ok((case, inputs))
            }
        }
    }
}

fn distinct_inputs(inputs: &[Generation]) -> Result<()> {
    // Reject a repeated Task or directory before re-reading large images.
    // The observed identities are independently checked after loading.
    let mut tasks = BTreeSet::new();
    let mut dirs = BTreeSet::new();
    for input in inputs {
        ensure!(
            tasks.insert(&input.task) && dirs.insert(&input.build_dir),
            "LINEAGE_REUSED_INPUT"
        );
    }
    Ok(())
}

fn check_journal_schema(ordered: bool, parent: Option<&str>, current: Option<&str>) -> Result<()> {
    ensure!(
        current == parent && (!ordered || current == Some(updater::NATIVE_SCHEMA)),
        "LINEAGE_UPDATER_JOURNAL_SCHEMA"
    );
    Ok(())
}

struct Observation {
    image: GuestKernel,
    context: Value,
    boot: String,
    source_tree: String,
    probe: Value,
}

impl Generation {
    fn observe(&self) -> Result<Observation> {
        let image = GuestKernel::load(&self.task, &self.build_dir)?;
        let record = fs::read(self.build_dir.join("initial-export-capture.json"))?;
        ensure!(
            hex::encode(Sha256::digest(&record)) == image.capture_sha256,
            "LINEAGE_CAPTURE_CHANGED"
        );
        let capture: Value = serde_json::from_slice(&record)?;
        let context = &capture["expected_context"];
        let binding = &capture["capture"]["binding"];
        let boot = binding["qemu_process_start_identity_digest"]
            .as_str()
            .filter(|id| id.len() == 64)
            .context("LINEAGE_PROCESS_IDENTITY")?;
        ensure!(
            context.get("guest_build_source").is_some()
                && context["kernel_sha256"] == binding["kernel_sha256"]
                && image.guest_proposal.is_some(),
            "LINEAGE_BUILDER_UNBOUND"
        );
        let steps = fs::read(self.build_dir.join("boot/build-steps.json"))?;
        ensure!(
            capture["workspace_disk_readback"]["boot"]["journal_sha256"]
                == hex::encode(Sha256::digest(&steps)),
            "LINEAGE_STEPS_CHANGED"
        );
        let steps: Vec<Value> = serde_json::from_slice(&steps)?;
        let tree = image
            .source_tree_sha256
            .clone()
            .context("LINEAGE_SOURCE_TREE")?;
        let challenge = image
            .guest_proposal
            .as_ref()
            .and_then(|v| v["build_name"].as_str())
            .context("LINEAGE_CHALLENGE")?;
        let expected = format!(
            "guest-build:{}\n",
            challenge.chars().rev().collect::<String>()
        );
        ensure!(
            steps[2]["stdout"] == expected
                && steps[2]["input_elf_sha256"] == steps[1]["sha256"]
                && steps[2]["sha256"] == hex::encode(Sha256::digest(expected.as_bytes())),
            "LINEAGE_FRESH_PROBE"
        );
        let probe = json!({"compiler_pid":steps[1]["pid"],"child_pid":steps[2]["pid"],
            "source_sha256":steps[1]["source_sha256"],"elf_sha256":steps[1]["sha256"],"stdout":expected});
        Ok(Observation {
            image,
            context: context.clone(),
            boot: boot.to_owned(),
            source_tree: tree,
            probe,
        })
    }
}

impl Observation {
    fn report(&self) -> Value {
        let mut report = json!({"boot_identity":self.boot,"source":self.image.source,"source_tree_sha256":self.source_tree,
            "task":self.image.producer_task,"capture_sha256":self.image.capture_sha256,
            "running_kernel_sha256":self.context["kernel_sha256"],"produced_raw_sha256":self.image.raw_sha256,
            "produced_elf_sha256":self.image.artifacts.kernel_sha256(),"fresh_compile":self.probe});
        if let Some(updater) = &self.image.updater {
            report["updater"] = json!(updater);
        }
        if let Some(feature) = &self.image.feature_update {
            report["feature_update"] = feature.clone();
        }
        if let Some(packer) = &self.image.packer_update {
            report["packer_update"] = packer.clone();
        }
        report
    }
}

fn parent_binding(parent: &Observation, context: &Value) -> bool {
    let previous = &context["parent_guest_build"];
    previous["task"] == parent.image.producer_task
        && previous["capture_sha256"] == parent.image.capture_sha256
        && previous["raw_sha256"] == parent.image.raw_sha256
        && previous["kernel_elf_sha256"] == parent.image.artifacts.kernel_sha256()
        && context["kernel_sha256"] == previous["kernel_elf_sha256"]
}

fn follows(parent: &Observation, child: &Observation) -> bool {
    parent_binding(parent, &child.context)
        && child.image.rootfs_digest == parent.image.rootfs_digest
        && child.image.rootfs_bytes == parent.image.rootfs_bytes
}

fn feature_series(
    anchor: Option<&Observation>,
    runs: &[Observation],
    seen: &mut Seen,
) -> Result<()> {
    let mut previous_run = anchor;
    for (index, run) in runs.iter().enumerate() {
        let current = run
            .image
            .feature_update
            .as_ref()
            .context("LINEAGE_FEATURE_MISSING")?;
        let last = index + 1 == runs.len();
        let next = current["program"]
            .as_str()
            .context("LINEAGE_FEATURE_PROGRAM")?;
        let program = previous_run
            .map(|p| {
                p.image
                    .feature_update
                    .as_ref()
                    .and_then(|r| r["program"].as_str())
                    .context("LINEAGE_FEATURE_PREDECESSOR")
            })
            .transpose()?
            .unwrap_or("");
        seen.register(run, current)?;
        ensure!(
            run.image.source
                == if last {
                    SourceCase::ReplayFeatures
                } else if current["joint"].is_object() {
                    SourceCase::ExtendRecovery
                } else {
                    SourceCase::EvolveFeatures
                }
                && run.image.producer_generation == runs[0].image.producer_generation
                && current["parent"] == program
                && current["replay"] == last
                && next.starts_with(program)
                && next.len() == program.len() + if last { 0 } else { 2 },
            "LINEAGE_FEATURE_STAGE"
        );
        if let Some(prior) = previous_run {
            let parent = prior
                .image
                .feature_update
                .as_ref()
                .context("LINEAGE_FEATURE_PARENT")?;
            ensure!(
                follows(prior, run)
                    && prior.image.producer_generation == run.image.producer_generation
                    && current["original_tree"] == parent["original_tree"]
                    && current["previous"] == parent["launcher"]
                    && current["before"] == parent["after"]
                    && (prior.source_tree == run.source_tree) == last,
                "LINEAGE_FEATURE_PARENT"
            );
            if !last {
                ensure!(
                    prior.image.raw_sha256 != run.image.raw_sha256
                        && prior.image.artifacts.kernel_sha256()
                            != run.image.artifacts.kernel_sha256(),
                    "LINEAGE_FEATURE_UNCHANGED"
                );
            }
        } else {
            ensure!(
                run.context.get("parent_guest_build").is_none(),
                "LINEAGE_FEATURE_FOUNDER"
            );
        }
        previous_run = Some(run);
    }
    Ok(())
}

fn packer_series(runs: &[Observation], seen: &mut Seen) -> Result<()> {
    let mut previous: Option<&Observation> = None;
    for (index, run) in runs.iter().enumerate() {
        let replay = index + 1 == runs.len();
        let current = run
            .image
            .packer_update
            .as_ref()
            .context("LINEAGE_PACKER_MISSING")?;
        seen.register(run, current)?;
        ensure!(
            run.image.source
                == if replay {
                    SourceCase::ReplayPacker
                } else {
                    SourceCase::EvolvePacker
                }
                && run.image.producer_generation == runs[0].image.producer_generation
                && current["current_tree"] == run.source_tree,
            "LINEAGE_PACKER_STAGE"
        );
        packer::transition(
            previous.and_then(|r| r.image.packer_update.as_ref()),
            current,
            replay,
        )?;
        if let Some(parent) = previous {
            ensure!(
                follows(parent, run)
                    && (parent.source_tree == run.source_tree) == replay
                    && (parent.image.raw_sha256 == run.image.raw_sha256) == replay
                    && (parent.image.artifacts.kernel_sha256()
                        == run.image.artifacts.kernel_sha256())
                        == replay,
                "LINEAGE_PACKER_PARENT"
            );
        } else {
            ensure!(
                run.context.get("parent_guest_build").is_none(),
                "LINEAGE_PACKER_FOUNDER"
            );
        }
        previous = Some(run);
    }
    Ok(())
}

/// Each edit needs a complete rebuild by its child, including the last one.
/// A fresh compiler probe alone cannot establish which updater ran.
fn evolution(runs: &[Observation], ordered: bool) -> Result<bool> {
    ensure!(runs.len() >= 3, "LINEAGE_UPDATER_COUNT");
    let mut challenges = BTreeSet::new();
    let mut faster = true;
    for (index, run) in runs.iter().enumerate() {
        let current = run
            .image
            .updater
            .as_ref()
            .context("LINEAGE_UPDATER_MISSING")?;
        ensure!(
            run.image.source == SourceCase::EvolveUpdater
                && run.image.producer_generation == runs[0].image.producer_generation
                && current.history.len() == index + 1
                && current.successor.len() == (index + 2).min(runs.len())
                && challenges.insert(&current.challenge),
            "LINEAGE_UPDATER_STAGE"
        );
        if index > 0 {
            let prior = &runs[index - 1];
            let parent = prior
                .image
                .updater
                .as_ref()
                .context("LINEAGE_UPDATER_MISSING")?;
            check_journal_schema(
                ordered,
                parent.journal_schema.as_deref(),
                current.journal_schema.as_deref(),
            )?;
            ensure!(
                follows(prior, run)
                    && current.original_tree == parent.original_tree
                    && current.native.is_some() == parent.native.is_some()
                    && current.history == parent.successor
                    && current.previous == parent.launcher
                    && current.active == parent.candidate,
                "LINEAGE_UPDATER_PARENT"
            );
            if index + 1 == runs.len() {
                ensure!(
                    prior.source_tree == run.source_tree,
                    "LINEAGE_UPDATER_REPLAY"
                );
            } else {
                ensure!(
                    prior.source_tree != run.source_tree
                        && prior.image.raw_sha256 != run.image.raw_sha256
                        && prior.image.artifacts.kernel_sha256()
                            != run.image.artifacts.kernel_sha256(),
                    "LINEAGE_UPDATER_UNCHANGED"
                );
            }
        }
        faster &= current.faster.iter().all(|won| *won);
    }
    Ok(faster)
}

impl Generation {
    fn probe_after(&self, parent: &Observation) -> Result<Value> {
        use std::io::Read;
        let task = self.task.canonicalize()?;
        let id = task
            .file_name()
            .and_then(|n| n.to_str())
            .context("LINEAGE_PROBE_ID")?;
        let store = FileTaskStore::open(task.parent().context("LINEAGE_PROBE_STORE")?)?;
        let snapshot = store.load(id)?;
        ensure!(
            snapshot.state == TaskState::Completed
                && snapshot.guest_actual
                && snapshot.verification_passed,
            "LINEAGE_PROBE_NOT_COMPLETE"
        );
        let Some(TaskEventV1::GuestBuildFinished { receipt }) =
            snapshot.events.last().map(|e| &e.payload)
        else {
            anyhow::bail!("LINEAGE_PROBE_RECEIPT");
        };
        if receipt.input.workload == GuestBuildWorkload::KernelImage {
            let full = self.observe()?;
            ensure!(
                follows(parent, &full) && parent.source_tree == full.source_tree,
                "LINEAGE_PARENT_LINK"
            );
            return Ok(full.report());
        }
        let GuestBuildOutcomeV1::Verified { elf_sha256 } = &receipt.outcome else {
            anyhow::bail!("LINEAGE_PROBE_OUTCOME");
        };
        ensure!(
            receipt.input.workload == GuestBuildWorkload::GenerationProbe,
            "LINEAGE_PROBE_WORKLOAD"
        );
        let raw = read_artifact_for_snapshot(&store, &snapshot, "guest-build-capture.json")?;
        let root = self.build_dir.canonicalize()?;
        ensure!(
            fs::read(root.join("initial-export-capture.json"))? == raw,
            "LINEAGE_PROBE_CAPTURE"
        );
        let capture: Value = serde_json::from_slice(&raw)?;
        let ctx = &capture["expected_context"];
        let disk = &capture["workspace_disk_readback"];
        let observed = &capture["capture"]["milestones"]["self_host_s3_result"];
        let probe = &observed["decoded"];
        let binding = &capture["capture"]["binding"];
        let boot = binding["qemu_process_start_identity_digest"]
            .as_str()
            .filter(|id| id.len() == 64)
            .context("LINEAGE_PROBE_VM")?;
        let name =
            hex::encode(&Sha256::digest(receipt.input.owner_episode_digest.as_bytes())[..16]);
        let answer = format!("guest-build:{}\n", name.chars().rev().collect::<String>());
        ensure!(
            parent_binding(parent, ctx)
                && ctx["generation_probe"] == true
                && ctx["kernel_sha256"] == receipt.input.kernel_sha256
                && binding["kernel_sha256"] == ctx["kernel_sha256"]
                && ctx["source_generation"] == receipt.input.source_generation
                && ctx["owner_episode_digest"] == receipt.input.owner_episode_digest
                && disk["input_sha256"] == hex::encode(parent.image.rootfs_digest)
                && disk["input_bytes"] == parent.image.rootfs_bytes
                && probe["build_name"] == name
                && probe["parent_kernel_sha256"] == receipt.input.kernel_sha256
                && probe["stdout"] == answer
                && probe["retained_scope_subjects"] == 1
                && probe["minimal_compile"] == true
                && probe["source_sha256"]
                    == hex::encode(Sha256::digest(include_bytes!(
                        "../../../support/self_host/s5_probe.rs"
                    )))
                && probe["elf_sha256"].as_str() == Some(elf_sha256.as_str())
                && disk["sha256"] == probe["elf_sha256"]
                && disk["bytes"] == probe["elf_bytes"]
                && disk["root_pid"] == observed["spawned_pid"]
                && observed["exit_status"] == 0
                && capture["cleanup"]["embedded_receipt"]["complete"] == true
                && capture["cleanup"]["embedded_receipt"]["qemu_child_terminal_observed"] == true,
            "LINEAGE_PROBE_UNBOUND"
        );
        let size = disk["bytes"]
            .as_u64()
            .filter(|n| (64..=24 << 20).contains(n))
            .context("LINEAGE_PROBE_SIZE")?;
        let file = fs::File::open(root.join("guest-built.bin"))?;
        let mut bytes = Vec::new();
        file.take(size + 1).read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 == size
                && bytes.starts_with(b"\x7fELF\x02\x01\x01")
                && bytes[18..20] == 183u16.to_le_bytes()
                && hex::encode(Sha256::digest(&bytes)) == *elf_sha256,
            "LINEAGE_PROBE_ELF_CHANGED"
        );
        Ok(
            json!({"boot_identity":boot,"task":id,"capture_sha256":receipt.capture.sha256,
            "running_kernel_sha256":receipt.input.kernel_sha256,"fresh_compile":probe,"minimal_only":true}),
        )
    }
}

/// Preserve the large writable medium outside the bounded cycle snapshot,
/// while keeping the Task, KLog2 capture, disk readback and compiled ELF in it.
fn compiler_probe_media(
    run: &Path,
    evidence: &Path,
    parent_task: &str,
    source: &str,
) -> Result<PathBuf> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    ensure!(
        run.canonicalize()? == run,
        "SELF_HOST_PROBE_MEDIA_ROOT_INDIRECT"
    );
    let private = tempfile::Builder::new()
        .prefix("self-host-compiler-media-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(run)?;
    let path = private.path().join("workspace.img");
    let locator = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(evidence.join("fresh-compile-media.json"))?;
    serde_json::to_writer(
        &locator,
        &json!({
            "schema":"kagiroi.self_host.compiler_probe_media.v1",
            "path":path, "parent_task":parent_task, "source_generation":source,
            "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false
        }),
    )?;
    locator.sync_all()?;
    Ok(private.keep())
}

/// Compile and execute a new challenged ELF on the independently verified image.
/// Derive the child Task from this run's episode and check the same parent and
/// media bindings as the two-generation experiment.
pub(super) async fn verify_fresh_compile(
    task: &Path,
    build_dir: &Path,
    directory: &Path,
    source: &str,
) -> Result<Value> {
    let parent = Generation {
        task: task.into(),
        build_dir: build_dir.into(),
    }
    .observe()?;
    ensure!(
        parent.image.producer_generation == source,
        "SELF_HOST_COMPILE_PARENT_SOURCE"
    );
    let run = std::env::current_dir()?.canonicalize()?.join("out/run");
    let media_root = compiler_probe_media(&run, directory, &parent.image.producer_task, source)?;
    let probe_dir = directory.join("fresh-compile");
    crate::cmd::run::build_next_guest_image(
        &parent.image,
        SourceCase::Original,
        true,
        probe_dir.clone(),
        Some(&media_root),
        TargetArch::Aarch64,
        None,
    )
    .await?;
    let context: Value = serde_json::from_slice(&fs::read(
        probe_dir.join("initial-export-expected-context.json"),
    )?)?;
    let episode = context["owner_episode_digest"]
        .as_str()
        .context("SELF_HOST_COMPILE_EPISODE")?;
    let service = GuestBuildWorkload::GenerationProbe.service();
    let task_id = kagiroi_task_runtime::task_id_for_request(&format!("{service}-{episode}"));
    let mut result = Generation {
        task: directory.join(format!("{service}-tasks")).join(task_id),
        build_dir: probe_dir,
    }
    .probe_after(&parent)?;
    ensure!(
        context["source_generation"] == source
            && result["minimal_only"] == true
            && result["boot_identity"] != parent.boot
            && result["task"] != parent.image.producer_task,
        "SELF_HOST_COMPILE_BOOT_UNBOUND"
    );
    use std::os::unix::fs::OpenOptionsExt;
    let path = media_root.join("workspace.img");
    let mut media = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)?;
    let meta = media.metadata()?;
    ensure!(
        meta.is_file() && meta.len() == abi::storage::workspace_image::DISK_BYTES,
        "SELF_HOST_PROBE_MEDIA_SIZE"
    );
    let digest = super::super::build_volume::range_digest(&mut media, 0, meta.len())?;
    result["retained_workspace"] = json!({"path":path,"bytes":meta.len(),"sha256":hex::encode(digest),
        "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false});
    Ok(result)
}

pub(crate) async fn run(
    spec: &Path,
    root: &Path,
    arch: TargetArch,
    qemu: Option<String>,
) -> Result<()> {
    ensure!(
        arch == TargetArch::Aarch64 && fs::metadata(spec)?.len() <= 65536,
        "LINEAGE_EXPERIMENT"
    );
    let recipe: Experiment = serde_json::from_slice(&fs::read(spec)?)?;
    let ordered = matches!(recipe, Experiment::Series { .. });
    let previous = recipe.previous();
    let (case, inputs) = recipe.into_series()?;
    distinct_inputs(&inputs)?;
    let mut seen = Seen::default();
    let anchor = continuation::recheck(previous.clone(), &mut seen)?;
    let features = matches!(case, Case::FeatureEvolution);
    let packing = matches!(case, Case::PackerEvolution);
    let evolving = features || packing || matches!(case, Case::UpdaterEvolution);
    // Only a non-evolving series can end with a minimal compiler probe.
    let full_count = if evolving { inputs.len() } else { 2 };
    let runs = inputs[..full_count]
        .iter()
        .map(Generation::observe)
        .collect::<Result<Vec<_>>>()?;
    // Compare the actual parent with its successor even if the resumed
    // campaign covers just one new requirement and a final reproduction.
    let (k0, k1) = match &anchor {
        Some(parent) => (parent, &runs[0]),
        None => (&runs[0], &runs[1]),
    };
    ensure!(
        (anchor.is_some() || k0.context.get("parent_guest_build").is_none()) && follows(k0, k1),
        "LINEAGE_PARENT_LINK"
    );
    let mut builds: Vec<_> = runs.iter().map(Observation::report).collect();
    let updater_check = if evolving {
        let parent = &runs[full_count - 2].image;
        let child = &runs[full_count - 1].image;
        let mut check = json!({
            "final_raw_reproduced": parent.raw_sha256 == child.raw_sha256,
            "final_elf_reproduced": parent.artifacts.kernel_sha256() == child.artifacts.kernel_sha256(),
            "acceptance_eligible":false,"release_proof":false
        });
        if features {
            feature_series(anchor.as_ref(), &runs, &mut seen)?;
            check["scope"] = json!("launcher transfer recovery under fragment loss");
            check["new_capabilities_verified"] = json!(true);
        } else if packing {
            packer_series(&runs, &mut seen)?;
            check["scope"] =
                json!("temporary descriptor Vec count and capacity in the signed KEX packer");
            check["descriptor_storage_reduced"] = json!(true);
        } else {
            check["scope"] = json!(
                "updater generation, packet selection and recovery; excludes OS boot and build"
            );
            check["all_orders_and_rounds_faster"] = json!(evolution(&runs, ordered)?);
        }
        Some(check)
    } else {
        builds.push(inputs[2].probe_after(k1)?);
        None
    };
    for field in ["boot_identity", "task", "capture_sha256"] {
        ensure!(
            builds
                .iter()
                .filter_map(|b| b[field].as_str())
                .collect::<BTreeSet<_>>()
                .len()
                == builds.len(),
            "LINEAGE_REUSED_RUN"
        );
    }
    let changed = !matches!(case, Case::SameSource);
    let selections = match case {
        Case::ChangedSource => [SourceCase::OneProcess, SourceCase::TwoProcesses],
        Case::SameSource => [SourceCase::Original; 2],
        Case::UpdaterEvolution => [SourceCase::EvolveUpdater; 2],
        Case::PackerEvolution => [SourceCase::EvolvePacker; 2],
        Case::FeatureEvolution
            if anchor.is_some()
                && k0
                    .image
                    .feature_update
                    .as_ref()
                    .is_some_and(|report| report["coverage"] == 255) =>
        {
            [SourceCase::ReplayFeatures, SourceCase::ExtendRecovery]
        }
        Case::FeatureEvolution if anchor.is_some() => {
            [SourceCase::ReplayFeatures, SourceCase::EvolveFeatures]
        }
        Case::FeatureEvolution => [SourceCase::EvolveFeatures; 2],
    };
    ensure!(
        [k0.image.source, k1.image.source] == selections
            && (k0.source_tree != k1.source_tree) == changed,
        "LINEAGE_SOURCE_SERIES"
    );
    let mut directory = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        directory.mode(0o700);
    }
    directory.create(root)?;
    let mut trials = Vec::new();
    let mut resume_trial = None;
    if let Some(parent) = &anchor {
        let path = root.join("k0-trial");
        run_health(&parent.image, &path, arch, qemu.clone()).await?;
        resume_trial = Some(serde_json::from_slice::<Value>(&fs::read(
            path.join("guest-image-trial.json"),
        )?)?);
    }
    // The last build reproduces the previous output. Every distinct
    // generation still needs its own pair of independent cold boots.
    for (index, run) in runs.iter().take(builds.len() - 1).enumerate() {
        let path = root.join(format!("k{}-trial", index + 1));
        run_health(&run.image, &path, arch, qemu.clone()).await?;
        trials.push(serde_json::from_slice::<Value>(&fs::read(
            path.join("guest-image-trial.json"),
        )?)?);
    }
    let raw_equal = k0.image.raw_sha256 == k1.image.raw_sha256;
    let elf_equal = k0.image.artifacts.kernel_sha256() == k1.image.artifacts.kernel_sha256();
    let mut result = json!({"schema":"kagiroi.self_host.generations.v1", "changed_source":changed,
        "builders":builds,
        "cold_trials":trials,"raw_equal":raw_equal,"elf_equal":elf_equal,"approval_or_release_proof":false});
    if let Some(trial) = resume_trial {
        result["previous"] = json!(previous);
        result["resume_trial"] = trial;
    }
    if let Some(check) = &updater_check {
        result[if features {
            "feature_evolution"
        } else if packing {
            "packer_evolution"
        } else {
            "updater_evolution"
        }] = check.clone();
    }
    let mut file = tempfile::NamedTempFile::new_in(root)?;
    serde_json::to_writer_pretty(&mut file, &result)?;
    file.flush()?;
    file.as_file().sync_all()?;
    file.persist_noclobber(root.join("generations.json"))?;
    fs::File::open(root)?.sync_all()?;
    ensure!(
        if changed {
            !raw_equal && !elf_equal
        } else {
            raw_equal && elf_equal
        },
        "LINEAGE_BYTES_REQUIRE_INVESTIGATION"
    );
    if let Some(check) = updater_check {
        ensure!(
            check["final_elf_reproduced"] == true && check["final_raw_reproduced"] == true,
            "LINEAGE_UPDATER_FINAL_IMAGE_DRIFT"
        );
        if !features && !packing {
            ensure!(
                check["all_orders_and_rounds_faster"] == true,
                "LINEAGE_UPDATER_PERFORMANCE"
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod compiler_probe_media_tests {
    use super::*;

    #[test]
    fn fourth_build_is_only_admitted_for_a_complete_updater_experiment() {
        let build = json!({"task":"t","build_dir":"b"});
        let mut spec = json!({"case":"updater_evolution","k0_build":build,"k1_build":build,
                              "k2_build":build,"k3_probe":build});
        let parse = |data: &Value| serde_json::from_value::<Experiment>(data.clone());
        assert_eq!(parse(&spec).unwrap().into_series().unwrap().1.len(), 4);
        let mut fifth = spec.clone();
        fifth["k4_probe"] = build.clone();
        assert_eq!(parse(&fifth).unwrap().into_series().unwrap().1.len(), 5);
        fifth.as_object_mut().unwrap().remove("k3_probe");
        assert!(parse(&fifth).unwrap().into_series().is_err());
        for wrong in ["same_source", "changed_source"] {
            spec["case"] = json!(wrong);
            assert!(parse(&spec).unwrap().into_series().is_err());
        }
        spec["case"] = json!("updater_evolution");
        spec["k2_probe"] = build;
        assert!(parse(&spec).is_err());
        let fields = spec.as_object_mut().unwrap();
        fields.remove("k2_probe");
        fields.remove("k2_build");
        assert!(parse(&spec).is_err());
    }

    #[test]
    fn updater_journals_cannot_silently_drop_the_new_candidate() {
        let v2 = Some(updater::NATIVE_SCHEMA);
        check_journal_schema(false, None, None).unwrap();
        check_journal_schema(true, v2, v2).unwrap();
        assert!(check_journal_schema(true, None, None).is_err());
        for ordered in [true, false] {
            assert!(check_journal_schema(ordered, v2, None).is_err());
            assert!(check_journal_schema(ordered, None, v2).is_err());
        }
    }

    #[test]
    fn repeated_inputs_stop_before_loading_the_first_guest() {
        let mut data = vec![
            Generation {
                task: "t0".into(),
                build_dir: "b0".into(),
            },
            Generation {
                task: "t1".into(),
                build_dir: "b1".into(),
            },
        ];
        distinct_inputs(&data).unwrap();
        data[1].task = "t0".into();
        assert!(distinct_inputs(&data).is_err());
        data[1].task = "t1".into();
        data[1].build_dir = "b0".into();
        assert!(distinct_inputs(&data).is_err());
    }

    #[test]
    fn ordered_updater_builds_keep_their_order_and_cannot_mix_with_named_slots() {
        let rows: Vec<_> = (0..12)
            .map(|i| json!({"task":format!("t{i}"),"build_dir":format!("b{i}")}))
            .collect();
        let parse = |input: Value| serde_json::from_value::<Experiment>(input);
        for count in [3, 5, 6, 12] {
            let data = json!({"case":"updater_evolution","builds":rows[..count]});
            let (case, builds) = parse(data).unwrap().into_series().unwrap();
            assert!(matches!(case, Case::UpdaterEvolution));
            assert_eq!(builds.len(), count);
            for (i, build) in builds.iter().enumerate() {
                assert_eq!(build.task, PathBuf::from(format!("t{i}")));
                assert_eq!(build.build_dir, PathBuf::from(format!("b{i}")));
            }
        }
        for data in [
            json!({"case":"updater_evolution","builds":rows[..2]}),
            json!({"case":"changed_source","builds":rows}),
            json!({"case":"same_source","builds":rows}),
        ] {
            assert!(parse(data).unwrap().into_series().is_err());
        }
        let mut data = json!({"case":"updater_evolution","builds":rows});
        data["k0_build"] = rows[0].clone();
        assert!(parse(data).is_err());
        assert!(
            serde_json::from_str::<Experiment>(
                r#"{"case":"updater_evolution","builds":[],"builds":[]}"#
            )
            .is_err()
        );
    }

    #[test]
    fn fresh_probe_media_is_private_and_retained_outside_its_evidence() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let run = root.join("run");
        let evidence = root.join("cycle");
        fs::create_dir(&run).unwrap();
        fs::create_dir(&evidence).unwrap();
        let media = compiler_probe_media(&run, &evidence, "task-test", "source-test").unwrap();
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(media.parent(), Some(run.as_path()));
        assert_eq!(
            fs::metadata(&media).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let receipt: Value =
            serde_json::from_slice(&fs::read(evidence.join("fresh-compile-media.json")).unwrap())
                .unwrap();
        assert_eq!(
            receipt["path"].as_str(),
            media.join("workspace.img").to_str()
        );
        assert!(media.is_dir() && !evidence.join("workspace.img").exists());
        assert!(compiler_probe_media(&run, &evidence, "other", "other").is_err());
        assert_eq!(fs::read_dir(&run).unwrap().count(), 1);
    }
}
