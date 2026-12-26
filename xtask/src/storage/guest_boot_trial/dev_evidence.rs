//! A locator selects a completed founder from this checkout. Verification
//! reopens the Task and its image and boots that image on a new private disk.
use super::{GuestKernel, SourceCase, run_health};
use crate::TargetArch;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Component, Path, PathBuf},
};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Locator {
    build: PathBuf,
    task: String,
    capture_sha256: String,
    raw_sha256: String,
}

fn out_root() -> Result<PathBuf> {
    let out = std::env::current_dir()?.canonicalize()?.join("out");
    ensure!(out.canonicalize()? == out, "SELF_HOST_DEV_OUTPUT_INDIRECT");
    Ok(out)
}

fn hex_digest(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn locator_path(out: &Path, generation: &str, kind: SourceCase) -> Result<PathBuf> {
    let digest = generation
        .strip_prefix("sha256:")
        .filter(|s| hex_digest(s))
        .context("SELF_HOST_DEV_SOURCE_GENERATION")?;
    let namespace = match kind {
        SourceCase::Original => "self-host-founders",
        SourceCase::SwapSupervisor => "self-host-swap-founders",
        _ => anyhow::bail!("SELF_HOST_DEV_FOUNDER_KIND"),
    };
    Ok(out.join(namespace).join(format!("{digest}.json")))
}

/// Preflight only. Any present record still has to pass the full trial in `verify`.
pub(crate) fn founder_unregistered(generation: &str, swap_supervisor: bool) -> Result<bool> {
    let kind = if swap_supervisor {
        SourceCase::SwapSupervisor
    } else {
        SourceCase::Original
    };
    locator_missing(&locator_path(&out_root()?, generation, kind)?)
}

fn locator_missing(path: &Path) -> Result<bool> {
    // Inspect each component below the canonical output root without following
    // links. A dangling link is an invalid registration, not a missing one.
    let parent = path.parent().context("SELF_HOST_DEV_LOCATOR_PARENT")?;
    match fs::symlink_metadata(parent) {
        Ok(meta) => ensure!(meta.is_dir(), "SELF_HOST_DEV_LOCATOR_PARENT"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(true),
        Err(error) => return Err(error.into()),
    }
    match fs::symlink_metadata(path) {
        Ok(meta) => ensure!(meta.is_file(), "SELF_HOST_DEV_LOCATOR_TYPE"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(true),
        Err(error) => return Err(error.into()),
    }
    Ok(false)
}

fn only_inside(out: &Path, relative: &Path) -> Result<PathBuf> {
    ensure!(
        relative.components().next().is_some()
            && relative
                .components()
                .all(|part| matches!(part, Component::Normal(_))),
        "SELF_HOST_DEV_ARTIFACT_PATH"
    );
    let joined = out.join(relative);
    ensure!(
        joined.canonicalize()? == joined,
        "SELF_HOST_DEV_ARTIFACT_INDIRECT"
    );
    Ok(joined)
}

impl Locator {
    fn paths(&self, out: &Path) -> Result<(PathBuf, PathBuf)> {
        ensure!(
            self.task.strip_prefix("task-").is_some_and(hex_digest)
                && hex_digest(&self.capture_sha256)
                && hex_digest(&self.raw_sha256),
            "SELF_HOST_DEV_LOCATOR_IDENTITY"
        );
        let build = only_inside(out, &self.build)?;
        let store = self
            .build
            .parent()
            .context("SELF_HOST_DEV_BUILD_PARENT")?
            .join("self-host-s3-image-tasks")
            .join(&self.task);
        Ok((only_inside(out, &store)?, build))
    }

    fn bind(
        &self,
        guest: &GuestKernel,
        out: &Path,
        source: &str,
        expected: SourceCase,
    ) -> Result<()> {
        ensure!(
            guest.founder
                && guest.source == expected
                && guest.supervisor_handoff.is_some() == (expected == SourceCase::SwapSupervisor)
                && guest.producer_repository == out.parent().context("SELF_HOST_DEV_REPO")?
                && guest.producer_generation == source
                && self.task == guest.producer_task
                && self.capture_sha256 == guest.capture_sha256
                && self.raw_sha256 == guest.raw_sha256,
            "SELF_HOST_DEV_PRODUCER_BINDING"
        );
        let produced = guest
            .source_tree_sha256
            .as_deref()
            .filter(|s| hex_digest(s))
            .context("SELF_HOST_DEV_GUEST_SOURCE_TREE")?;
        let expected = std::process::Command::new("python3")
            .args([
                "-I",
                "-S",
                "scripts/kagiroi_self_host_kernel_inputs.py",
                "--original-tree-sha256",
            ])
            .current_dir(&guest.producer_repository)
            .output()?;
        ensure!(
            expected.status.success(),
            "SELF_HOST_DEV_REBUILD_SOURCE_TREE: {}",
            String::from_utf8_lossy(&expected.stderr)
        );
        ensure!(
            std::str::from_utf8(&expected.stdout)?.trim() == produced,
            "SELF_HOST_DEV_PACKAGED_SOURCE_MISMATCH"
        );
        Ok(())
    }
}

pub(super) fn register(guest: &GuestKernel, task: &Path, build: &Path) -> Result<()> {
    let out = out_root()?;
    let source = crate::cmd::run::canonical_broker_source_generation()?;
    let build = build.canonicalize()?;
    let record = Locator {
        build: build
            .strip_prefix(&out)
            .context("SELF_HOST_DEV_BUILD_OUTSIDE_CHECKOUT")?
            .into(),
        task: guest.producer_task.clone(),
        capture_sha256: guest.capture_sha256.clone(),
        raw_sha256: guest.raw_sha256.clone(),
    };
    ensure!(
        record.paths(&out)? == (task.canonicalize()?, build),
        "SELF_HOST_DEV_STORE_LAYOUT"
    );
    let path = locator_path(&out, &source, guest.source)?;
    record.bind(guest, &out, &source, guest.source)?;
    let parent = path.parent().context("SELF_HOST_DEV_LOCATOR_PARENT")?;
    match fs::create_dir(parent) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    ensure!(
        parent.canonicalize()? == parent,
        "SELF_HOST_DEV_LOCATOR_INDIRECT"
    );
    let mut new = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(new.as_file_mut(), &record)?;
    new.flush()?;
    new.as_file().sync_all()?;
    new.persist(&path)?;
    fs::File::open(parent)?.sync_all()?;
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImageCheck {
    Boot,
    EmbeddedServices { shared: bool },
    CompilerRuntime { clone_observation: bool },
    SwapSupervisor,
}

// The full compiler Task and cold boots remain mandatory. For a change
// spanning the clone writer and its ABI, also decode the *same* build's
// raw diagnostic, including the observation row added by this contract.
// The table can have losses. No empty row is evidence of no failures.
fn clone_binding(capture: &Value, report: &Value, raw: &[u8]) -> Result<()> {
    let binding = &capture["capture"]["binding"];
    let timing = &report["timing"];
    for (name, field) in [
        ("kernel_sha256", "kernel_sha256"),
        ("endpoint_binding_digest", "endpoint_binding_digest"),
        (
            "qemu_process_start_identity_digest",
            "process_start_identity_digest",
        ),
    ] {
        ensure!(
            binding[name].as_str().is_some_and(hex_digest) && binding[name] == report[field],
            "COMPILER_CLONE_OBSERVATION_BINDING"
        );
    }
    ensure!(
        report["schema"] == "kagiroi.self_host.terminal_observation.v1"
            && report["role"] == "diagnostic_fallback"
            && report["acceptance_eligible"] == false
            && report["release_proof"] == false
            && report["direct_merge"] == false
            && report["capture_failed"] == false
            && report["process_id"].as_u64().is_some_and(|n| n > 0)
            && report["process_id"] == binding["qemu_process_id"]
            && capture["expected_context"]["kernel_sha256"] == binding["kernel_sha256"]
            && timing["snapshot_decoded"] == true
            && timing["raw_bytes"] == raw.len()
            && timing["raw_sha256"] == hex::encode(Sha256::digest(raw)),
        "COMPILER_CLONE_OBSERVATION_CHANGED"
    );
    Ok(())
}

fn observe_compiler_clones(build: &Path, digest: &str) -> Result<Value> {
    use abi::{
        execution_rejection::{Row, Site},
        image_replacement_timing as timing,
    };
    let read = |name: &str, limit: u64| -> Result<Vec<u8>> {
        let path = only_inside(build, Path::new(name))?;
        let metadata = fs::symlink_metadata(&path)?;
        ensure!(
            metadata.is_file() && metadata.len() <= limit,
            "COMPILER_CLONE_OBSERVATION_FILE"
        );
        let mut data = Vec::new();
        std::io::Read::read_to_end(
            &mut std::io::Read::take(fs::File::open(path)?, limit + 1),
            &mut data,
        )?;
        ensure!(
            data.len() as u64 == metadata.len(),
            "COMPILER_CLONE_OBSERVATION_SIZE"
        );
        Ok(data)
    };
    let bytes = read("initial-export-capture.json", 4 << 20)?;
    ensure!(
        hex::encode(Sha256::digest(&bytes)) == digest,
        "COMPILER_CLONE_CAPTURE_CHANGED"
    );
    let capture: Value = serde_json::from_slice(&bytes)?;
    let report: Value = serde_json::from_slice(&read("image-replacement-observer.json", 4 << 20)?)?;
    let raw = read("image-replacement-timing.bin", timing::BYTES as u64)?;
    clone_binding(&capture, &report, &raw)?;
    let snapshot =
        timing::decode(&raw).map_err(|_| anyhow::anyhow!("COMPILER_CLONE_OBSERVATION_WIRE"))?;
    let rows = snapshot
        .execution_rejections
        .context("COMPILER_CLONE_OBSERVATION_MISSING")?;
    let busy = rows[Site::CloneBusy.row()];
    ensure!(
        matches!(busy, Row::Empty | Row::Complete(_))
            && snapshot.thread_group_excluded > 0
            && snapshot.clone_claimed > 0
            && report["timing"]["thread_group_excluded_count"] == snapshot.thread_group_excluded
            && report["timing"]["clone_claimed"] == snapshot.clone_claimed,
        "COMPILER_CLONE_OBSERVATION_INCOMPLETE"
    );
    Ok(json!({
        "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,
        "whole_history_proven":false,"capture_sha256":digest,"raw_sha256":report["timing"]["raw_sha256"],
        "clone_claimed":snapshot.clone_claimed,"thread_group_excluded":snapshot.thread_group_excluded,
        "busy_observed":matches!(busy, Row::Complete(_))
    }))
}

pub(crate) async fn verify(source: &str, artifact_dir: &Path, check: ImageCheck) -> Result<Value> {
    let out = out_root()?;
    ensure!(
        source == crate::cmd::run::canonical_broker_source_generation()?,
        "SELF_HOST_DEV_SOURCE_DRIFT"
    );
    let expected = if check == ImageCheck::SwapSupervisor {
        SourceCase::SwapSupervisor
    } else {
        SourceCase::Original
    };
    let path = locator_path(&out, source, expected)?;
    ensure!(
        path.canonicalize()
            .context("SELF_HOST_DEV_FOUNDER_NOT_REGISTERED")?
            == path,
        "SELF_HOST_DEV_LOCATOR_INDIRECT"
    );
    ensure!(
        fs::symlink_metadata(&path)?.is_file(),
        "SELF_HOST_DEV_LOCATOR_TYPE"
    );
    let file = fs::File::open(&path)?;
    ensure!(
        file.metadata()?.len() <= 16 * 1024,
        "SELF_HOST_DEV_LOCATOR_SIZE"
    );
    let record: Locator = serde_json::from_reader(std::io::Read::take(file, 16 * 1024 + 1))?;
    let (task, build) = record.paths(&out)?;
    let guest = GuestKernel::load(&task, &build)?;
    record.bind(&guest, &out, source, expected)?;
    run_health(&guest, artifact_dir, TargetArch::Aarch64, None).await?;
    let mut evidence =
        json!({"generation": source, "source_tree_sha256": guest.source_tree_sha256});
    if matches!(
        check,
        ImageCheck::CompilerRuntime { .. } | ImageCheck::EmbeddedServices { .. }
    ) {
        evidence["service_placements"] = super::service_placements::verify(
            &guest,
            &build,
            matches!(check, ImageCheck::EmbeddedServices { shared: true }),
        )?;
    }
    if let ImageCheck::CompilerRuntime { clone_observation } = check {
        if clone_observation {
            evidence["clone_observation"] =
                observe_compiler_clones(&build, &record.capture_sha256)?;
        }
        evidence["fresh_compile"] =
            super::lineage::verify_fresh_compile(&task, &build, artifact_dir, source).await?;
    }
    ensure!(
        source == crate::cmd::run::canonical_broker_source_generation()?,
        "SELF_HOST_DEV_SOURCE_DRIFT"
    );
    let bytes = fs::read(artifact_dir.join("guest-image-trial.json"))?;
    let trial: Value = serde_json::from_slice(&bytes)?;
    if check == ImageCheck::SwapSupervisor {
        let handoff = guest
            .supervisor_handoff
            .context("SELF_HOST_DEV_HANDOFF_MISSING")?;
        ensure!(
            trial["supervisor_handoff"] == handoff,
            "SELF_HOST_DEV_HANDOFF_CHANGED"
        );
        evidence["supervisor_handoff"] = handoff;
    }
    let report = artifact_dir.join(super::super::persist_reboot::STORAGE_PERSIST_REPORT_FILE);
    ensure!(
        trial["producer_task"] == record.task
            && trial["capture_sha256"] == record.capture_sha256
            && trial["raw_sha256"] == record.raw_sha256
            && trial["kernel_elf_sha256"] == guest.artifacts.kernel_sha256()
            && trial["storage_report_sha256"] == hex::encode(Sha256::digest(fs::read(report)?)),
        "SELF_HOST_DEV_TRIAL_BINDING"
    );
    evidence["trial_sha256"] = json!(hex::encode(Sha256::digest(bytes)));
    evidence["trial"] = trial;
    Ok(evidence)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_absent_founder_registration_can_skip_a_local_trial() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let out = sandbox.path().canonicalize()?;
        let generation = format!("sha256:{}", "a".repeat(64));
        for kind in [SourceCase::Original, SourceCase::SwapSupervisor] {
            let path = locator_path(&out, &generation, kind)?;
            let parent = path.parent().unwrap();
            assert!(locator_missing(&path)?);
            fs::write(parent, b"not a directory")?;
            assert!(locator_missing(&path).is_err());
            fs::remove_file(parent)?;
            fs::create_dir(parent)?;
            assert!(locator_missing(&path)?);
            fs::write(&path, b"invalid record")?;
            assert!(!locator_missing(&path)?);
            fs::remove_file(&path)?;
            fs::create_dir(&path)?;
            assert!(locator_missing(&path).is_err());
            #[cfg(unix)]
            {
                use std::os::unix::fs::symlink;
                fs::remove_dir(&path)?;
                symlink("missing", &path)?;
                assert!(locator_missing(&path).is_err());
                fs::remove_file(&path)?;
                fs::remove_dir(parent)?;
                symlink("missing", parent)?;
                assert!(locator_missing(&path).is_err());
                fs::remove_file(parent)?;
                symlink(&out, parent)?;
                assert!(locator_missing(&path).is_err());
            }
        }
        Ok(())
    }

    #[test]
    fn compiler_clone_observation_requires_the_exact_boot_and_file() {
        let kernel = "4".repeat(64);
        let endpoint = "a".repeat(64);
        let identity = "f".repeat(64);
        let raw = b"sample";
        let capture = json!({"expected_context":{"kernel_sha256":kernel},"capture":{"binding":{
            "kernel_sha256":kernel,"endpoint_binding_digest":endpoint,"qemu_process_id":55,
            "qemu_process_start_identity_digest":identity
        }}});
        let report = json!({"schema":"kagiroi.self_host.terminal_observation.v1",
            "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,
            "capture_failed":false,"direct_merge":false,"kernel_sha256":kernel,"endpoint_binding_digest":endpoint,
            "process_id":55,"process_start_identity_digest":identity,
            "timing":{"snapshot_decoded":true,"raw_bytes":raw.len(),"raw_sha256":hex::encode(Sha256::digest(raw))}
        });
        clone_binding(&capture, &report, raw).unwrap();
        assert!(clone_binding(&capture, &report, b"sample!").is_err());
        for (field, value) in [
            ("process_start_identity_digest", json!(endpoint)),
            ("kernel_sha256", json!(identity)),
            ("endpoint_binding_digest", json!(kernel)),
            ("process_id", json!(56)),
            ("release_proof", json!(true)),
            ("direct_merge", json!(true)),
            ("capture_failed", json!(true)),
        ] {
            let mut bad = report.clone();
            bad[field] = value;
            assert!(clone_binding(&capture, &bad, raw).is_err());
        }
    }

    #[test]
    fn locator_is_scoped_to_one_generation_and_the_exact_sibling_task_store() {
        let sandbox = tempfile::tempdir().unwrap();
        let out = sandbox.path().canonicalize().unwrap();
        let digest = "abcd".repeat(16);
        let task = format!("task-{digest}");
        fs::create_dir_all(out.join("example/founder")).unwrap();
        fs::create_dir_all(out.join("example/self-host-s3-image-tasks").join(&task)).unwrap();
        let mut loc = Locator {
            build: "example/founder".into(),
            task: task.clone(),
            raw_sha256: digest.clone(),
            capture_sha256: digest.clone(),
        };
        assert_eq!(
            loc.paths(&out).unwrap(),
            (
                out.join("example/self-host-s3-image-tasks").join(&task),
                out.join("example/founder")
            )
        );
        for p in [
            "",
            "../founder",
            "/tmp/founder",
            "example/../example/founder",
        ] {
            loc.build = p.into();
            assert!(loc.paths(&out).is_err());
        }
        loc.build = "example/founder".into();
        loc.task = format!("../task-{digest}");
        assert!(loc.paths(&out).is_err());
        let generation = format!("sha256:{digest}");
        let normal = locator_path(&out, &generation, SourceCase::Original).unwrap();
        assert_eq!(
            normal,
            out.join(format!("self-host-founders/{digest}.json"))
        );
        let swap = locator_path(&out, &generation, SourceCase::SwapSupervisor).unwrap();
        assert_ne!(swap, normal);
        assert!(locator_path(&out, &generation, SourceCase::EvolveFeatures).is_err());
        assert!(locator_path(&out, &format!("sha256:../{digest}"), SourceCase::Original).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(out.join("example/founder"), out.join("example/alias"))
                .unwrap();
            assert!(only_inside(&out, Path::new("example/alias")).is_err());
        }
    }
}
