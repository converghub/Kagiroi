//! Extract the two byte streams assembled by the guest. The ELF shares its
//! loadable bytes with the raw stream. Its prefix and symbol tables follow it.
use crate::util::host_sha256::HostSha256;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs::{File, Permissions},
    io::{Read, Seek, SeekFrom, Write},
    os::unix::fs::PermissionsExt,
    path::Path,
};

pub(super) const FOOTER: usize = 136;
const MAX_AUX: u64 = 17 * 1024 * 1024;

fn copy_hashed(
    mut input: impl Read,
    size: u64,
    output: &mut impl Write,
    hash: &mut HostSha256,
) -> Result<()> {
    let mut limited = (&mut input).take(size);
    let mut buffer = [0u8; 64 * 1024];
    let mut count = 0;
    loop {
        let n = limited.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        output.write_all(&buffer[..n])?;
        hash.update(&buffer[..n])?;
        count += n as u64;
    }
    ensure!(count == size, "GUEST_BOOT_TRUNCATED");
    Ok(())
}

/// The capsule stores the shared raw bytes first, then the ELF prefix
/// and suffix. Read each extent once. Finish the raw file last, as the
/// boot loader also checks the publication order of the two projections.
fn project_images(
    capsule: &mut (impl Read + Seek),
    raw: u64,
    prefix: u64,
    suffix: u64,
    raw_file: &mut impl Write,
    elf_file: &mut impl Write,
) -> Result<([u8; 32], [u8; 32])> {
    let mut raw_digest = HostSha256::new("GUEST_BOOT_RAW")?;
    let mut elf_digest = HostSha256::new("GUEST_BOOT_ELF")?;
    capsule.seek(SeekFrom::Start(raw))?;
    copy_hashed(&mut *capsule, prefix, elf_file, &mut elf_digest)?;
    capsule.seek(SeekFrom::Start(0))?;
    let mut shared = capsule.take(raw);
    let mut buffer = [0; 64 * 1024];
    let last = loop {
        let count = shared.read(&mut buffer)?;
        ensure!(count != 0, "GUEST_BOOT_TRUNCATED");
        let bytes = &buffer[..count];
        elf_file.write_all(bytes)?;
        elf_digest.update(bytes)?;
        raw_digest.update(bytes)?;
        if shared.limit() == 0 {
            break bytes;
        }
        raw_file.write_all(bytes)?;
    };
    capsule.seek(SeekFrom::Start(raw + prefix))?;
    copy_hashed(capsule, suffix, elf_file, &mut elf_digest)?;
    raw_file.write_all(last)?;
    Ok((raw_digest.finalize()?, elf_digest.finalize()?))
}

pub(super) fn extract(
    capsule: &mut File,
    bytes: u64,
    directory: &Path,
    observation: &Value,
) -> Result<Value> {
    // Bind the extents to the admitted size even if the file changes after
    // the digest check. A longer file must not enlarge the output budget.
    ensure!(
        capsule.metadata()?.len() == bytes,
        "GUEST_BOOT_SIZE_CHANGED"
    );
    ensure!(
        bytes > FOOTER as u64 && bytes <= abi::storage::workspace_image::ARTIFACT_MAX,
        "GUEST_BOOT_SIZE"
    );
    capsule.seek(SeekFrom::Start(bytes - FOOTER as u64))?;
    let mut footer = [0; FOOTER];
    capsule.read_exact(&mut footer)?;
    ensure!(&footer[..8] == b"K237BOOT", "GUEST_BOOT_FORMAT");
    let n = |pos: usize| u64::from_le_bytes(footer[pos..pos + 8].try_into().unwrap());
    let (raw, prefix, suffix, journal) = (n(8), n(16), n(24), n(32));
    ensure!(
        raw > 0
            && raw == observation["image_bytes"].as_u64().unwrap_or(0)
            && prefix == 65536
            && (1..=MAX_AUX).contains(&suffix)
            && (1..=1024 * 1024).contains(&journal)
            && raw.checked_add(prefix + suffix + journal + FOOTER as u64) == Some(bytes),
        "GUEST_BOOT_EXTENTS"
    );
    let (raw_hash, elf_hash, journal_hash) = (
        hex::encode(&footer[40..72]),
        hex::encode(&footer[72..104]),
        hex::encode(&footer[104..136]),
    );
    ensure!(
        observation["image_sha256"] == raw_hash
            && observation["boot_elf_sha256"] == elf_hash
            && observation["journal_sha256"] == journal_hash,
        "GUEST_BOOT_OBSERVATION_MISMATCH"
    );
    let pending = tempfile::Builder::new()
        .prefix(".guest-boot-")
        .tempdir_in(directory)?;
    let root = pending.path();
    let file = |name: &str| {
        File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(root.join(name))
    };
    let mut raw_file = file("uefi-aarch64.bin")?;
    let mut elf_file = file("kagiroi_kernel.elf")?;
    let mut record = file("build-steps.json")?;
    let (raw_digest, elf_digest) =
        project_images(capsule, raw, prefix, suffix, &mut raw_file, &mut elf_file)?;
    let mut record_digest = HostSha256::new("GUEST_BOOT_STEPS")?;
    copy_hashed(&mut *capsule, journal, &mut record, &mut record_digest)?;
    ensure!(
        hex::encode(raw_digest) == raw_hash
            && hex::encode(elf_digest) == elf_hash
            && hex::encode(record_digest.finalize()?) == journal_hash,
        "GUEST_BOOT_DIGEST_MISMATCH"
    );
    record.seek(SeekFrom::Start(0))?;
    let steps: Vec<Value> = serde_json::from_reader(&record)?;
    validate_steps(&steps, observation)?;
    for output in [&raw_file, &elf_file, &record] {
        output.set_permissions(Permissions::from_mode(0o400))?;
        output.sync_all()?;
    }
    File::open(root)?.sync_all()?;
    crate::qemu::run::verify_strict_no_build_aarch64_raw_projection(
        &root.join("kagiroi_kernel.elf"),
        &root.join("uefi-aarch64.bin"),
    )?;
    let final_dir = directory.join("boot");
    kagiroi_task_runtime::guest_build::publish_boot_artifacts(root, &final_dir)?;
    Ok(
        json!({"raw":"boot/uefi-aarch64.bin","elf":"boot/kagiroi_kernel.elf","journal":"boot/build-steps.json",
        "sha256":raw_hash,"elf_sha256":elf_hash,"journal_sha256":journal_hash,"bytes":raw,"build_steps":steps.len()}),
    )
}

fn valid_sha(value: &Value) -> bool {
    value.as_str().is_some_and(|s| {
        s.len() == 64
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

// The journal has one PID per actual child. Validate each grouped build and
// its independently executed packers before checking the logical target list.
#[derive(Clone, Copy)]
enum GroupedManifests {
    Original,
    SharedOrchestrator,
    LegacyStandaloneKexWire,
    LegacyBasePrograms,
    StandaloneKexWire,
    BasePrograms,
    EditedBasePrograms,
}

// Older single-job journals have neither resource field.
fn valid_parallel_resources(step: &Value, jobs: u64) -> bool {
    (step.get("jobs").is_none() && step.get("closed_fds").is_none())
        || (step["jobs"].as_u64() == Some(jobs) && step["closed_fds"] == 4)
}

fn validate_linux_libos_dependency(step: &Value, version: &str) -> Result<()> {
    let dep = &step["linux_libos_dependency"];
    let package =
        |name: &str| format!("path+file:///tmp/k237-s3/checkout/libraryOS/{name}#{version}");
    let ioos = package("ioos");
    let mut consumers = step["service_dependency_units"]
        .as_array()
        .context("GUEST_BOOT_IOOS_UNITS")?
        .iter()
        .filter(|unit| unit["package"] == ioos);
    let unit = consumers.next().context("GUEST_BOOT_IOOS_MISSING")?;
    ensure!(
        consumers.next().is_none()
            && unit["fresh"] == false
            && unit["features"] == json!(["default", "linux-libos"])
            && dep["fresh"] == false
            && dep["package"] == package("linux_libos")
            && dep["consumer"] == ioos
            && dep["target"] == "aarch64-unknown-none"
            && dep["unit"]
                .as_str()
                .and_then(|s| s.strip_prefix("linux_libos-"))
                .is_some_and(|id| id.len() == 16
                    && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
            && valid_sha(&dep["sha256"])
            && dep["sha256"] == dep["ioos_copy_sha256"],
        "GUEST_BOOT_LINUX_LIBOS_UNBOUND"
    );
    Ok(())
}

fn grouped_products(steps: &[Value], manifests: GroupedManifests) -> Result<Vec<&Value>> {
    use sha2::{Digest, Sha256};
    #[derive(serde::Deserialize)]
    struct BaseGroup {
        jobs: u64,
        programs: Vec<String>,
        service_packages: Vec<String>,
        features: std::collections::BTreeMap<String, Vec<String>>,
    }
    #[derive(serde::Deserialize)]
    struct Plan {
        base_group: BaseGroup,
        groups: Vec<Vec<String>>,
        features: std::collections::BTreeMap<String, Vec<String>>,
        package_version: String,
        manifests_sha256: String,
        native_build_abi_manifests_sha256: String,
        previous_linux_libos_manifests_sha256: Vec<String>,
        previous_base_manifests_sha256: Vec<String>,
        previous_manifests_sha256: Vec<String>,
        legacy_manifests_sha256: String,
        shared_orchestrator_manifests_sha256: String,
    }
    let mut plan: Plan =
        serde_json::from_str(include_str!("../../support/self_host/s3_cargo_groups.json"))?;
    // Select a reviewed manifest *within* the inventory carried by the
    // protocol. A past manifest alone does not imply the retired broker.
    let first = steps
        .iter()
        .find(|s| s["program"] == "cargo")
        .and_then(|s| s["manifests_sha256"].as_str())
        .context("GUEST_BOOT_CARGO_GROUP_MISSING")?;
    let expected_manifests = match manifests {
        GroupedManifests::Original => &plan.legacy_manifests_sha256,
        GroupedManifests::SharedOrchestrator => &plan.shared_orchestrator_manifests_sha256,
        GroupedManifests::LegacyStandaloneKexWire | GroupedManifests::LegacyBasePrograms => {
            std::iter::once(&plan.native_build_abi_manifests_sha256)
                .chain(&plan.previous_manifests_sha256)
                .find(|digest| digest.as_str() == first)
                .context("GUEST_BOOT_LEGACY_MANIFEST")?
        }
        GroupedManifests::EditedBasePrograms => &plan.manifests_sha256,
        GroupedManifests::StandaloneKexWire | GroupedManifests::BasePrograms => {
            std::iter::once(&plan.manifests_sha256)
                .chain(&plan.previous_linux_libos_manifests_sha256)
                .chain(&plan.previous_base_manifests_sha256)
                .find(|digest| digest.as_str() == first)
                .context("GUEST_BOOT_BASE_MANIFEST")?
        }
    };
    let combined = matches!(
        manifests,
        GroupedManifests::BasePrograms
            | GroupedManifests::LegacyBasePrograms
            | GroupedManifests::EditedBasePrograms
    );
    let groups = if combined {
        ensure!(
            plan.base_group.jobs == 4
                && plan
                    .base_group
                    .programs
                    .iter()
                    .map(String::as_str)
                    .eq(crate::cmd::build::GUEST_BASE_PROGRAMS),
            "GUEST_BOOT_BASE_GROUP_PLAN"
        );
        // Saved journals predate retirement of the exec broker. Their
        // manifest requires all sixteen products, in the original order.
        if matches!(manifests, GroupedManifests::LegacyBasePrograms) {
            let old = "agentworkspaceos_broker";
            plan.base_group.programs.insert(7, old.into());
            plan.base_group.service_packages.push(old.into());
            plan.base_group
                .features
                .insert(old.into(), vec!["default".into()]);
        }
        std::slice::from_ref(&plan.base_group.programs)
    } else {
        plan.groups.as_slice()
    };
    let mut groups = groups.iter();
    let mut products = Vec::new();
    let mut children = steps.iter();
    while let Some(step) = children.next() {
        if step["program"] != "cargo" {
            products.push(step);
            continue;
        }
        let names = groups.next().context("GUEST_BOOT_UNEXPECTED_CARGO_GROUP")?;
        ensure!(
            if combined {
                step["jobs"] == 4 && step["closed_fds"] == 4
            } else {
                valid_parallel_resources(step, 2)
            },
            "GUEST_BOOT_CARGO_GROUP_RESOURCES"
        );
        // Updating the manifest pin must not retire the IOOS dependency
        // check for saved combined graphs. Split jobs and earlier graphs
        // did not produce this record. Edited jobs still require today's pin.
        if matches!(
            manifests,
            GroupedManifests::BasePrograms | GroupedManifests::EditedBasePrograms
        ) && (expected_manifests == &plan.manifests_sha256
            || plan
                .previous_linux_libos_manifests_sha256
                .contains(expected_manifests))
        {
            validate_linux_libos_dependency(step, &plan.package_version)?;
        } else {
            ensure!(
                step.get("linux_libos_dependency").is_none(),
                "GUEST_BOOT_UNEXPECTED_LIBOS"
            );
        }
        let artifacts = step["artifacts"]
            .as_array()
            .context("GUEST_BOOT_GROUP_ARTIFACTS")?;
        ensure!(
            names.len() == artifacts.len()
                && step["manifests_sha256"].as_str() == Some(expected_manifests.as_str()),
            "GUEST_BOOT_CARGO_GROUP_INPUTS"
        );
        let mut digest = Sha256::new();
        for (name, artifact) in names.iter().zip(artifacts) {
            let directory = if combined && plan.base_group.service_packages.contains(name) {
                "libraryOS"
            } else {
                "apps"
            };
            let package = format!(
                "path+file:///tmp/k237-s3/checkout/{directory}/{name}#{}",
                plan.package_version
            );
            let features = if combined {
                &plan.base_group.features
            } else {
                &plan.features
            };
            let features = features.get(name).map(Vec::as_slice).unwrap_or_default();
            ensure!(
                artifact["program"].as_str() == Some(name.as_str())
                    && artifact["package_id"] == package
                    && artifact["features"] == json!(features)
                    && artifact["target"] == "aarch64-unknown-none"
                    && artifact["fresh"] == false
                    && valid_sha(&artifact["sha256"]),
                "GUEST_BOOT_GROUP_CARGO_UNIT"
            );
            digest.update(hex::decode(artifact["sha256"].as_str().unwrap())?);
            let packed = children.next().context("GUEST_BOOT_GROUP_PACK_MISSING")?;
            let replacing = matches!(manifests, GroupedManifests::EditedBasePrograms)
                && name == "diagnosticsos";
            let output = if replacing {
                "diagnosticsos.before.kex".to_owned()
            } else {
                format!("{name}.kex")
            };
            ensure!(
                packed["program"] == "kagiroi_guest_image_pack"
                    && packed["output"] == output
                    && packed["input_elf_sha256"] == artifact["sha256"],
                "GUEST_BOOT_GROUP_PACK_INPUT"
            );
            if replacing {
                // The logical product is the second compile and its packer.
                // Keep both original child records in the physical journal.
                let changed = children.next().context("GUEST_BOOT_EDIT_MISSING")?;
                let final_pack = children.next().context("GUEST_BOOT_EDIT_PACK_MISSING")?;
                validate_service_edit(artifact, packed, changed, final_pack, &products)?;
                products.extend([changed, final_pack]);
            } else {
                products.extend([artifact, packed]);
            }
        }
        ensure!(
            step["sha256"] == hex::encode(digest.finalize()),
            "GUEST_BOOT_GROUP_DIGEST"
        );
    }
    ensure!(groups.next().is_none(), "GUEST_BOOT_CARGO_GROUP_MISSING");
    Ok(products)
}

fn validate_service_edit(
    original: &Value,
    baseline: &Value,
    changed: &Value,
    pack: &Value,
    products: &[&Value],
) -> Result<()> {
    ensure!(
        ["program", "target", "package_id", "features"]
            .iter()
            .all(|key| changed[*key] == original[*key])
            && changed["fresh"] == false
            && changed["jobs"] == 4
            && changed["closed_fds"] == 4
            && changed["requested_bins"] == json!(["diagnosticsos"])
            && changed["edit_build_id"] == changed["diagnostics_source"]["source_sha256"]
            && changed["edited_library"] == changed["package_id"]
            && changed["sha256"] != original["sha256"]
            && pack["program"] == "kagiroi_guest_image_pack"
            && pack["output"] == "diagnosticsos.kex"
            && pack["input_elf_sha256"] == changed["sha256"]
            && pack["sha256"] != baseline["sha256"]
            && pack["edit_elapsed_ms"].is_u64(),
        "GUEST_BOOT_EDIT_UNIT"
    );
    let retained = changed["retained_products"]
        .as_array()
        .context("GUEST_BOOT_EDIT_REUSE")?;
    // The first logical product is the packer executable.
    ensure!(
        products.len() == 1 + 2 * 14
            && retained.len() == 14
            && products[1..]
                .chunks_exact(2)
                .zip(retained)
                .all(|(pair, actual)| {
                    *actual == json!([pair[0]["program"], pair[0]["sha256"], pair[1]["sha256"]])
                }),
        "GUEST_BOOT_EDIT_REUSE"
    );
    Ok(())
}

fn validate_orchestrator_pair(steps: &[&Value]) -> Result<()> {
    ensure!(steps.len() == 4, "GUEST_BOOT_ORCHESTRATOR_PAIR_MISSING");
    ensure!(
        steps[0]["sha256"] != steps[2]["sha256"],
        "GUEST_BOOT_ORCHESTRATOR_ROLES_IDENTICAL"
    );
    let first = &steps[0]["service_library"];
    let file = first["file"]
        .as_str()
        .and_then(|n| n.strip_prefix("liborchestratoros-"))
        .and_then(|n| n.strip_suffix(".rlib"))
        .context("GUEST_BOOT_ORCHESTRATOR_LIBRARY")?;
    ensure!(
        file.len() == 16
            && file
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            && valid_sha(&first["sha256"]),
        "GUEST_BOOT_ORCHESTRATOR_LIBRARY"
    );
    for (index, name) in ["orchestratoros_recovery", "orchestratoros"]
        .into_iter()
        .enumerate()
    {
        let built = steps[index * 2];
        let packed = steps[index * 2 + 1];
        ensure!(
            built["program"] == name
                && built["fresh"] == false
                && built["target"] == "aarch64-unknown-none"
                && built["features"]
                    == serde_json::json!(["default", "embed-display-kex", "standalone"])
                && built["package_id"].as_str().is_some_and(|id| id
                    .starts_with("path+file:///tmp/k237-s3/checkout/libraryOS/orchestratoros#"))
                && built["package_id"] == steps[0]["package_id"]
                && valid_sha(&built["sha256"])
                && built["service_library"]["file"] == first["file"]
                && built["service_library"]["sha256"] == first["sha256"]
                && built["service_library"]["fresh"].as_bool() == Some(index == 1)
                && packed["program"] == "kagiroi_guest_image_pack"
                && packed["output"] == format!("{name}.kex")
                && packed["input_elf_sha256"] == built["sha256"],
            "GUEST_BOOT_ORCHESTRATOR_PAIR_UNBOUND"
        );
    }
    Ok(())
}

pub(super) fn validate_steps(steps: &[Value], observation: &Value) -> Result<()> {
    ensure!(
        observation.get("service_only").is_none(),
        "GUEST_SERVICE_NOT_BOOTABLE"
    );
    validate_journal(steps, observation, JournalEnd::Boot)
}

pub(super) fn validate_edit_steps(steps: &[Value], observation: &Value) -> Result<()> {
    ensure!(
        observation["service_only"] == true
            && observation["image_built"] == false
            && observation.get("guest_update_proposal").is_none()
            && steps.len() == 24,
        "GUEST_EDIT_NOT_SERVICE_ONLY"
    );
    validate_journal(steps, observation, JournalEnd::Service)
}

enum JournalEnd {
    Boot,
    Service,
}

fn validate_journal(steps: &[Value], observation: &Value, end: JournalEnd) -> Result<()> {
    use std::collections::BTreeSet;
    let service = matches!(end, JournalEnd::Service);
    let mut pids = BTreeSet::new();
    let combined = service || observation.get("base_programs_together") == Some(&Value::Bool(true));
    // Captures predating revision B have no count and include the exec
    // broker. Never infer the inventory from an incomplete journal.
    let legacy = !service && observation.get("base_program_count").is_none();
    let mut programs = crate::cmd::build::GUEST_BASE_PROGRAMS.to_vec();
    if legacy {
        programs.insert(7, "agentworkspaceos_broker");
    } else if !service {
        ensure!(
            observation["base_program_count"] == programs.len(),
            "GUEST_BOOT_BASE_INVENTORY"
        );
    }
    // Six setup and nine final steps. A single Cargo group replaces all
    // base compilers. The two smaller groups replace eleven by two.
    let edit = service || observation["service_edit"] == true;
    let delta = observation["native_updater"] == true;
    let signed_scan = steps.get(4).and_then(|s| s["updater"].get("native"));
    ensure!(
        signed_scan.is_some() == delta
            && steps
                .iter()
                .filter(|s| s["output"] == "libkagiroi_spans.so")
                .count()
                == usize::from(delta),
        "GUEST_NATIVE_UPDATER_SCOPE"
    );
    if let Some(scan) = signed_scan {
        let compiled = steps.get(5).context("GUEST_NATIVE_UPDATER_COMPILE")?;
        ensure!(
            !legacy
                && !edit
                && combined
                && steps.len() == 32
                && observation["orchestrator_build_revision"] == 2
                && observation["standalone_kex_wire"] == true
                && compiled["program"] == "rustc"
                && compiled["target"] == "aarch64-unknown-linux-gnu"
                && compiled["output"] == "libkagiroi_spans.so"
                && compiled["sha256"] == scan["sha256"]
                && compiled["source_sha256"]
                    == hex::encode(Sha256::digest(include_bytes!(
                        "../../support/self_host/s3_delta.rs"
                    ))),
            "GUEST_NATIVE_UPDATER_COMPILE"
        );
    }
    if edit {
        ensure!(
            !legacy
                && combined
                && (service
                    || (steps.len() == 33
                        && observation["orchestrator_build_revision"] == 2
                        && observation["standalone_kex_wire"] == true)),
            "GUEST_BOOT_EDIT_GRAPH"
        );
        let before = &steps[4];
        let after = &steps[22];
        use super::guest_boot_trial::SourceCase;
        SourceCase::Original.verify_selection(&before["diagnostics_source"])?;
        let source = if service {
            SourceCase::EditService
        } else {
            SourceCase::EditOneProcess
        };
        source.verify_selection(&after["diagnostics_source"])?;
        ensure!(
            before["source_tree_sha256"] != after["source_tree_sha256"]
                && valid_sha(&after["source_tree_sha256"]),
            "GUEST_BOOT_EDIT_SOURCE"
        );
    }
    let combined_steps = if service { 6 } else { 15 }
        + 1
        + programs.len()
        + if edit { 2 } else { 0 }
        + usize::from(delta);
    let split_steps = 15 + 2 * programs.len() - (11 - 2);
    ensure!(
        combined == (steps.len() == combined_steps),
        "GUEST_BOOT_BASE_GROUP_REVISION"
    );
    let grouped = steps.len() == split_steps || combined;
    ensure!(
        steps.len() as u64 == observation["build_steps"].as_u64().unwrap_or(0)
            && steps.iter().enumerate().all(|(i, s)| s["stage"] == i + 1
                && valid_sha(&s["sha256"])
                && s["pid"].as_u64().is_some_and(|p| p > 0 && pids.insert(p))),
        "GUEST_BOOT_STEP_IDENTITY"
    );
    use sha2::{Digest, Sha256};
    let adapter = steps.first().context("GUEST_COMPILER_ADAPTER_MISSING")?;
    ensure!(
        adapter["program"] == "rustc"
            && adapter["output"] == "kagiroi_guest_rustc"
            && adapter["source_sha256"]
                == hex::encode(Sha256::digest(include_bytes!(
                    "../../support/self_host/s3_rustc_adapter.rs"
                ))),
        "GUEST_COMPILER_ADAPTER_UNBOUND"
    );
    let mut steps = &steps[1..];
    // Older S3 journals begin directly with the code generator.
    let has_probe = steps
        .first()
        .is_some_and(|s| s["output"] == "generation-probe");
    ensure!(legacy || has_probe, "GUEST_PROBE_EXECUTION_MISSING");
    if has_probe {
        let compiled = &steps[0];
        let executed = steps.get(1).context("GUEST_PROBE_EXECUTION_MISSING")?;
        let binding = if service {
            observation
        } else {
            &observation["guest_update_proposal"]
        };
        let challenge = binding["build_name"]
            .as_str()
            .filter(|s| s.len() == 32 && s.bytes().all(|c| c.is_ascii_hexdigit()))
            .context("GUEST_PROBE_CHALLENGE")?;
        let expected = format!(
            "guest-build:{}\n",
            challenge.chars().rev().collect::<String>()
        );
        ensure!(
            compiled["program"] == "rustc"
                && compiled["target"] == "aarch64-unknown-linux-gnu"
                && compiled["source_sha256"]
                    == hex::encode(Sha256::digest(include_bytes!(
                        "../../support/self_host/s5_probe.rs"
                    )))
                && executed["program"] == "generation-probe"
                && executed["input_elf_sha256"] == compiled["sha256"]
                && executed["output"] == "generation-probe.stdout"
                && executed["stdout"] == expected
                && executed["sha256"] == hex::encode(Sha256::digest(expected.as_bytes())),
            "GUEST_PROBE_COMPILE_EXECUTION_UNBOUND"
        );
        steps = &steps[2..];
    }
    ensure!(
        steps
            .first()
            .is_some_and(|s| s["program"] == "kagiroi_guest_codegen"
                && s["target"] == "aarch64-unknown-linux-gnu"
                && s["package_id"]
                    .as_str()
                    .is_some_and(|s| s
                        .starts_with("path+file:///tmp/k237-s3/checkout/tools/guest_image_pack#")))
            && steps
                .get(1)
                .is_some_and(|s| s["program"] == "kagiroi_guest_codegen"
                    && s["output"] == "spec_hash.hex"
                    && valid_sha(&s["source_tree_sha256"])),
        "GUEST_BOOT_CODE_GENERATION_MISSING"
    );
    let steps = &steps[2 + usize::from(delta)..];
    let products: Vec<&Value> = if service {
        grouped_products(steps, GroupedManifests::EditedBasePrograms)?
    } else if grouped {
        let manifests = match (
            observation.get("orchestrator_build_revision"),
            observation.get("standalone_kex_wire"),
        ) {
            (None, None) if legacy && !combined => GroupedManifests::Original,
            (Some(v), None) if v == 2 && legacy && !combined => {
                GroupedManifests::SharedOrchestrator
            }
            (None, Some(Value::Bool(true))) if !legacy && !combined => {
                GroupedManifests::StandaloneKexWire
            }
            (Some(v), Some(Value::Bool(true))) if v == 2 => match (legacy, combined) {
                (true, true) => GroupedManifests::LegacyBasePrograms,
                (true, false) => GroupedManifests::LegacyStandaloneKexWire,
                (false, true) if edit => GroupedManifests::EditedBasePrograms,
                (false, true) => GroupedManifests::BasePrograms,
                (false, false) => GroupedManifests::StandaloneKexWire,
            },
            _ => anyhow::bail!("GUEST_BOOT_UNKNOWN_GROUPED_MANIFEST_GENERATION"),
        };
        grouped_products(steps, manifests)?
    } else {
        steps.iter().collect()
    };
    let mut expected = vec![("kagiroi_guest_image_pack", false)];
    for program in programs {
        expected.extend([(program, false), (program, true)]);
    }
    if service {
        ensure!(products.len() == expected.len(), "GUEST_EDIT_STEP_COUNT");
        validate_products(&products, &expected)?;
        let cargo = products[products.len() - 2];
        let packed = products[products.len() - 1];
        ensure!(
            cargo["pid"] == observation["cargo_pid"]
                && packed["pid"] == observation["packer_pid"]
                && cargo["sha256"] == observation["elf_sha256"]
                && packed["sha256"] == observation["kex_sha256"],
            "GUEST_EDIT_FINAL_CHILD"
        );
        return Ok(());
    }
    match observation.get("orchestrator_build_revision") {
        None => expected.extend([
            ("orchestratoros", false),
            ("orchestratoros_recovery", true),
            ("displayos", false),
            ("displayos", true),
        ]),
        Some(revision) if revision.as_u64() == Some(2) => {
            expected.extend([("displayos", false), ("displayos", true)]);
            let first = expected.len();
            validate_orchestrator_pair(
                products
                    .get(first..first + 4)
                    .context("GUEST_BOOT_ORCHESTRATOR_PAIR_MISSING")?,
            )?;
            expected.extend([
                ("orchestratoros_recovery", false),
                ("orchestratoros_recovery", true),
            ]);
        }
        Some(_) => anyhow::bail!("GUEST_BOOT_ORCHESTRATOR_UNKNOWN_REVISION"),
    }
    expected.extend([
        ("orchestratoros", false),
        ("orchestratoros", true),
        ("linux_compat_guest", false),
        ("kagiroi_kernel", false),
    ]);
    ensure!(
        products.len() == expected.len() + 1,
        "GUEST_BOOT_STEP_COUNT"
    );
    validate_products(&products, &expected)?;
    let raw = steps.last().context("GUEST_BOOT_OBJCOPY_MISSING")?;
    let kernel = &steps[steps.len() - 2];
    ensure!(
        raw["program"] == "llvm-objcopy"
            && raw["pid"] == observation["objcopy_pid"]
            && raw["output"] == "uefi-aarch64.bin"
            && kernel["pid"] == observation["cargo_pid"]
            && kernel["sha256"] == observation["kernel_elf_sha256"],
        "GUEST_BOOT_FINAL_CHILD"
    );
    Ok(())
}

fn validate_products(products: &[&Value], expected: &[(&str, bool)]) -> Result<()> {
    for (i, ((name, packed), step)) in expected.iter().copied().zip(products).enumerate() {
        if packed {
            ensure!(
                step["program"] == "kagiroi_guest_image_pack"
                    && step["output"] == format!("{name}.kex"),
                "GUEST_BOOT_KEX_MISSING"
            );
            // Older standalone packers did not report their input. Never
            // accept a reported input that differs from the Cargo product.
            if let Some(input) = step.get("input_elf_sha256") {
                ensure!(
                    valid_sha(input) && input == &products[i - 1]["sha256"],
                    "GUEST_BOOT_KEX_INPUT_CHANGED"
                );
            }
        } else {
            if matches!(
                name,
                "hello_world" | "networkos" | "diagnosticsos" | "linux_compat_guest"
            ) {
                ensure!(
                    valid_parallel_resources(step, 4),
                    "GUEST_BOOT_APP_CARGO_RESOURCES"
                );
            }
            let triple = if name == "kagiroi_guest_image_pack" {
                "aarch64-unknown-linux-gnu"
            } else {
                "aarch64-unknown-none"
            };
            ensure!(
                step["program"] == name
                    && step["target"] == triple
                    && step["package_id"]
                        .as_str()
                        .is_some_and(|s| s.starts_with("path+file:///tmp/k237-s3/checkout/")),
                "GUEST_BOOT_COMPILE_MISSING"
            );
        }
    }
    Ok(())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn raw_and_elf_share_one_read_and_stop_before_the_journal() -> Result<()> {
        use std::io::Cursor;
        struct Counted(Cursor<Vec<u8>>, usize);
        impl Read for Counted {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let n = self.0.read(buf)?;
                self.1 += n;
                Ok(n)
            }
        }
        impl Seek for Counted {
            fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
                self.0.seek(pos)
            }
        }
        for len in [1, 65536, 131075] {
            let payload: Vec<_> = (0..len).map(|i| i as u8).collect();
            let bytes = [payload.as_slice(), b"head", b"end", b"journal"].concat();
            let mut src = Counted(Cursor::new(bytes), 0);
            let (mut raw, mut elf) = (Vec::new(), Vec::new());
            let (a, b) = project_images(&mut src, len as u64, 4, 3, &mut raw, &mut elf)?;
            assert_eq!(raw, payload);
            assert_eq!(elf, [b"head".as_slice(), &payload, b"end"].concat());
            assert_eq!(a, <[u8; 32]>::from(Sha256::digest(&raw)));
            assert_eq!(b, <[u8; 32]>::from(Sha256::digest(&elf)));
            assert_eq!(src.1, len + 7);
            assert_eq!(src.0.position(), (len + 7) as u64);
        }
        let mut short = Cursor::new(b"rawheaden");
        let mut raw = Vec::new();
        let result = project_images(&mut short, 3, 4, 3, &mut raw, &mut Vec::new());
        assert_eq!(result.unwrap_err().to_string(), "GUEST_BOOT_TRUNCATED");
        assert!(raw.is_empty());
        Ok(())
    }

    fn orchestrator_pair() -> Vec<Value> {
        let mut rows = Vec::new();
        for (i, name) in ["orchestratoros_recovery", "orchestratoros"]
            .into_iter()
            .enumerate()
        {
            let elf = if i == 0 {
                "12".repeat(32)
            } else {
                "43".repeat(32)
            };
            rows.push(serde_json::json!({"program":name,"target":"aarch64-unknown-none","fresh":false,
                "features":["default","embed-display-kex","standalone"],"sha256":elf,
                "package_id":"path+file:///tmp/k237-s3/checkout/libraryOS/orchestratoros#0.0.4",
                "service_library":{"fresh":i==1,"file":"liborchestratoros-abcdef0123456789.rlib","sha256":"61".repeat(32)}}));
            rows.push(serde_json::json!({"program":"kagiroi_guest_image_pack","output":format!("{name}.kex"),"input_elf_sha256":elf}));
        }
        rows
    }

    #[test]
    fn orchestrator_journal_binds_distinct_binaries_to_one_library_and_each_packer() {
        let mut rows = orchestrator_pair();
        let ok = |v: &[Value]| validate_orchestrator_pair(&v.iter().collect::<Vec<_>>()).is_ok();
        assert!(ok(&rows));
        for (index, pointer, value) in [
            (0, "/service_library/fresh", serde_json::json!(true)),
            (2, "/service_library/fresh", serde_json::json!(false)),
            (
                2,
                "/service_library/sha256",
                serde_json::json!("57".repeat(32)),
            ),
            (
                2,
                "/service_library/file",
                serde_json::json!("liborchestratoros-fedcba9876543210.rlib"),
            ),
            (0, "/fresh", serde_json::json!(true)),
            (2, "/program", serde_json::json!("orchestratoros_recovery")),
            (3, "/input_elf_sha256", rows[0]["sha256"].clone()),
        ] {
            let mut bad = rows.clone();
            *bad[index].pointer_mut(pointer).unwrap() = value;
            assert!(!ok(&bad), "{index} {pointer}");
        }
        let mut identical = rows.clone();
        identical[2]["sha256"] = rows[0]["sha256"].clone();
        identical[3]["input_elf_sha256"] = rows[0]["sha256"].clone();
        assert!(!ok(&identical));
        rows.swap(0, 2);
        assert!(!ok(&rows));
    }

    #[test]
    fn standalone_application_jobs_require_all_four_returned_descriptors() {
        for step in [json!({}), json!({"jobs":4,"closed_fds":4})] {
            assert!(valid_parallel_resources(&step, 4));
        }
        for step in [
            json!({"jobs":4}),
            json!({"closed_fds":4}),
            json!({"jobs":2,"closed_fds":4}),
            json!({"jobs":4,"closed_fds":3}),
        ] {
            assert!(!valid_parallel_resources(&step, 4));
        }
    }

    fn group_journal(combined: bool) -> Vec<Value> {
        base_groups(combined, false)
    }

    fn base_groups(combined: bool, legacy: bool) -> Vec<Value> {
        let mut plan: Value =
            serde_json::from_str(include_str!("../../support/self_host/s3_cargo_groups.json"))
                .unwrap();
        if legacy {
            let old = "agentworkspaceos_broker";
            plan["manifests_sha256"] = plan["native_build_abi_manifests_sha256"].clone();
            let group = &mut plan["base_group"];
            group["programs"]
                .as_array_mut()
                .unwrap()
                .insert(7, json!(old));
            group["service_packages"]
                .as_array_mut()
                .unwrap()
                .push(json!(old));
            group["features"][old] = json!(["default"]);
        }
        let mut steps = Vec::new();
        let mut pid = 100;
        let groups = if combined {
            json!([plan["base_group"]["programs"]])
        } else {
            plan["groups"].clone()
        };
        for group in groups.as_array().unwrap() {
            let mut artifacts = Vec::new();
            let mut packed = Vec::new();
            let mut digest = Sha256::new();
            pid += 1;
            let cargo_pid = pid;
            for name in group.as_array().unwrap() {
                let name = name.as_str().unwrap();
                let hash = Sha256::digest(name.as_bytes());
                digest.update(hash);
                let elf = hex::encode(hash);
                let owners = if combined { &plan["base_group"] } else { &plan };
                let features = owners["features"].get(name).cloned().unwrap_or(json!([]));
                let directory = if combined
                    && owners["service_packages"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|n| n == name)
                {
                    "libraryOS"
                } else {
                    "apps"
                };
                artifacts.push(json!({"program":name, "package_id":format!("path+file:///tmp/k237-s3/checkout/{directory}/{name}#0.0.4"),
                    "features":features, "target":"aarch64-unknown-none", "fresh":false, "sha256":elf}));
                pid += 1;
                packed.push(json!({"program":"kagiroi_guest_image_pack","pid":pid,
                    "output":format!("{name}.kex"),"input_elf_sha256":elf}));
            }
            steps.push(json!({"program":"cargo","pid":cargo_pid, "artifacts":artifacts, "sha256":hex::encode(digest.finalize()),
                "manifests_sha256":plan["manifests_sha256"]}));
            if combined {
                let cargo = steps.last_mut().unwrap();
                cargo["jobs"] = json!(4);
                cargo["closed_fds"] = json!(4);
                if !legacy {
                    let ioos = "path+file:///tmp/k237-s3/checkout/libraryOS/ioos#0.0.4";
                    cargo["service_dependency_units"] = json!([{"package":ioos,
                        "features":["default","linux-libos"],"fresh":false}]);
                    cargo["linux_libos_dependency"] = json!({
                        "unit":"linux_libos-1a3b54d2c8eaeeb2", "target":"aarch64-unknown-none",
                        "package":"path+file:///tmp/k237-s3/checkout/libraryOS/linux_libos#0.0.4",
                        "consumer":ioos, "fresh":false, "sha256":"13".repeat(32),
                        "ioos_copy_sha256":"13".repeat(32)});
                }
            }
            steps.extend(packed);
        }
        steps
    }

    // Exercise the full verifier, not only the Cargo subset. In particular
    // the logical product list must agree with the physical child count.
    pub(in crate::storage) fn image_journal(groups: usize, legacy: bool) -> (Vec<Value>, Value) {
        let sha = |bytes: &[u8]| hex::encode(Sha256::digest(bytes));
        let name = "a".repeat(32);
        let stdout = format!("guest-build:{name}\n");
        let host = "aarch64-unknown-linux-gnu";
        let mut steps = vec![
            json!({"program":"rustc","output":"kagiroi_guest_rustc",
                "source_sha256":sha(include_bytes!("../../support/self_host/s3_rustc_adapter.rs"))}),
            json!({"program":"rustc","target":host,"output":"generation-probe",
                "source_sha256":sha(include_bytes!("../../support/self_host/s5_probe.rs")), "sha256":sha(b"probe")}),
            json!({"program":"generation-probe","input_elf_sha256":sha(b"probe"),
                "output":"generation-probe.stdout","sha256":sha(stdout.as_bytes()),"stdout":stdout}),
            json!({"program":"kagiroi_guest_codegen","target":host,
                "package_id":"path+file:///tmp/k237-s3/checkout/tools/guest_image_pack#0.0.4"}),
            json!({"program":"kagiroi_guest_codegen","output":"spec_hash.hex","source_tree_sha256":sha(b"tree")}),
            json!({"program":"kagiroi_guest_image_pack","target":host,
                "package_id":"path+file:///tmp/k237-s3/checkout/tools/guest_image_pack#0.0.4"}),
        ];
        let compiled = |program: &str| {
            json!({"program":program,"target":"aarch64-unknown-none",
            "package_id":format!("path+file:///tmp/k237-s3/checkout/apps/{program}#0.0.4")})
        };
        let pair = |program: &str| {
            [
                compiled(program),
                json!({"program":"kagiroi_guest_image_pack","output":format!("{program}.kex")}),
            ]
        };
        match groups {
            1 => steps.extend(base_groups(true, legacy)),
            2 => {
                steps.extend(pair("hello_world"));
                let mut split = base_groups(false, legacy);
                if legacy {
                    split.splice(7..7, pair("agentworkspaceos_broker"));
                }
                steps.extend(split);
                for program in ["storageos", "networkos", "diagnosticsos"] {
                    steps.extend(pair(program));
                }
            }
            _ => {
                for program in crate::cmd::build::GUEST_BASE_PROGRAMS {
                    steps.extend(pair(program));
                    if legacy && program == "codex_app_server" {
                        steps.extend(pair("agentworkspaceos_broker"));
                    }
                }
            }
        }
        steps.extend(pair("displayos"));
        steps.extend(orchestrator_pair());
        steps.push(compiled("linux_compat_guest"));
        steps.push(compiled("kagiroi_kernel"));
        steps.push(json!({"program":"llvm-objcopy","output":"uefi-aarch64.bin"}));
        for (n, step) in steps.iter_mut().enumerate() {
            step["stage"] = json!(n + 1);
            step["pid"] = json!(100 + n);
            if step.get("sha256").is_none() {
                step["sha256"] = json!(sha(&n.to_le_bytes()));
            }
        }
        let count = steps.len();
        let mut observed = json!({"guest_update_proposal":{"build_name":name},
            "orchestrator_build_revision":2,"build_steps":count,"cargo_pid":steps[count-2]["pid"],
            "kernel_elf_sha256":steps[count-2]["sha256"],"objcopy_pid":steps[count-1]["pid"]});
        if !legacy {
            observed["base_program_count"] = json!(15);
        }
        if groups == 1 {
            observed["base_programs_together"] = json!(true);
        }
        if groups > 0 {
            observed["standalone_kex_wire"] = json!(true);
        }
        (steps, observed)
    }

    pub(in crate::storage) fn edit_journal() -> (Vec<Value>, Value) {
        let (mut steps, mut observation) = image_journal(1, false);
        let source = include_str!("../../../libraryOS/diagnosticsos/src/telemetry.rs");
        let sha = |bytes: &[u8]| hex::encode(Sha256::digest(bytes));
        let selection = |name: &str, limit: u32| {
            let changed = source.replace(
                "TELEMETRY_PROC_ENTRIES: usize = 32;",
                &format!("TELEMETRY_PROC_ENTRIES: usize = {limit};"),
            );
            json!({"selection":name, "path":"libraryOS/diagnosticsos/src/telemetry.rs",
                "telemetry_process_limit":limit, "base_sha256":sha(source.as_bytes()),"source_sha256":sha(changed.as_bytes())})
        };
        steps[4]["diagnostics_source"] = selection("original", 32);
        let retained: Vec<_> = (0..14)
            .map(|i| {
                let unit = &steps[6]["artifacts"][i];
                json!([unit["program"], unit["sha256"], steps[i + 7]["sha256"]])
            })
            .collect();
        steps[21]["output"] = json!("diagnosticsos.before.kex");
        let mut unit = steps[6]["artifacts"][14].clone();
        let hash = sha(b"new executable");
        unit.as_object_mut().unwrap().extend(json!({
            "sha256":hash, "jobs":4, "closed_fds":4, "pid":901,
            "requested_bins":["diagnosticsos"], "retained_products":retained,
            "source_tree_sha256":sha(b"updated tree"), "diagnostics_source":selection("edit_one_process",1)
        }).as_object().unwrap().clone());
        unit["edit_build_id"] = unit["diagnostics_source"]["source_sha256"].clone();
        unit["edited_library"] = unit["package_id"].clone();
        let pack = json!({"pid":902,"program":"kagiroi_guest_image_pack","output":"diagnosticsos.kex",
            "input_elf_sha256":hash,"sha256":sha(b"new kex"),"edit_elapsed_ms":135});
        steps.splice(22..22, [unit, pack]);
        for (index, item) in steps.iter_mut().enumerate() {
            item["stage"] = json!(index + 1);
        }
        observation["build_steps"] = json!(33);
        (steps, observation)
    }

    #[test]
    fn a_local_edit_needs_the_original_graph_and_fourteen_retained_products() {
        let (steps, mut observation) = edit_journal();
        assert!(validate_steps(&steps, &observation).is_err());
        observation["service_edit"] = json!(true);
        validate_steps(&steps, &observation).unwrap();
        for (path, value) in [
            ("/22/fresh", json!(true)),
            ("/22/edit_build_id", json!("c".repeat(64))),
            ("/22/edited_library", Value::Null),
            ("/22/requested_bins", json!(["diagnosticsos", "networkos"])),
            ("/22/retained_products/0/1", json!("a".repeat(64))),
            ("/22/retained_products/13/2", json!("a".repeat(64))),
            (
                "/22/diagnostics_source/source_sha256",
                json!("b".repeat(64)),
            ),
            (
                "/23/input_elf_sha256",
                steps[21]["input_elf_sha256"].clone(),
            ),
            ("/23/sha256", steps[21]["sha256"].clone()),
            ("/23/pid", steps[6]["pid"].clone()),
        ] {
            let mut changed = json!(steps);
            *changed.pointer_mut(path).unwrap() = value;
            assert!(
                validate_steps(changed.as_array().unwrap(), &observation).is_err(),
                "{path}"
            );
        }
    }

    #[test]
    fn standalone_kex_input_is_bound_when_present() {
        let (mut steps, observed) = image_journal(1, false);
        let i = steps
            .iter()
            .position(|s| s["output"] == "displayos.kex")
            .unwrap();
        validate_steps(&steps, &observed).unwrap();
        steps[i]["input_elf_sha256"] = steps[i - 1]["sha256"].clone();
        validate_steps(&steps, &observed).unwrap();
        steps[i]["input_elf_sha256"] = steps[i - 2]["sha256"].clone();
        assert_eq!(
            validate_steps(&steps, &observed).unwrap_err().to_string(),
            "GUEST_BOOT_KEX_INPUT_CHANGED"
        );
    }

    #[test]
    fn native_updater_requires_the_extra_bound_guest_compilation() {
        let (mut steps, mut observed) = image_journal(1, false);
        observed["native_updater"] = json!(true);
        observed["build_steps"] = json!(32);
        let digest = "22".repeat(32);
        steps[4]["updater"] = json!({"native":{"sha256":digest}});
        steps.insert(5,json!({"program":"rustc","target":"aarch64-unknown-linux-gnu",
            "output":"libkagiroi_spans.so","pid":123456,"sha256":digest,
            "source_sha256":hex::encode(sha2::Sha256::digest(include_bytes!("../../support/self_host/s3_delta.rs")))}));
        for (i, step) in steps.iter_mut().enumerate() {
            step["stage"] = json!(i + 1);
        }
        validate_steps(&steps, &observed).unwrap();
        for (pointer, value) in [
            ("/5/sha256", json!("23".repeat(32))),
            ("/5/source_sha256", json!("24".repeat(32))),
            ("/5/output", json!("other.so")),
            ("/5/program", json!("cc")),
            ("/5/pid", steps[4]["pid"].clone()),
            ("/5/target", json!("other")),
            ("/4/updater/native", Value::Null),
        ] {
            let mut bad = Value::Array(steps.clone());
            *bad.pointer_mut(pointer).unwrap() = value;
            assert!(
                validate_steps(bad.as_array().unwrap(), &observed).is_err(),
                "{pointer}"
            );
        }
        observed["native_updater"] = json!(false);
        assert!(validate_steps(&steps, &observed).is_err());
    }

    #[test]
    fn image_journal_matches_the_active_inventory_through_objcopy() {
        for (groups, count, prior) in [(1, 31, 32), (2, 36, 38), (0, 45, 47)] {
            let (mut steps, observed) = image_journal(groups, false);
            let (old, legacy) = image_journal(groups, true);
            assert_eq!((steps.len(), old.len()), (count, prior));
            validate_steps(&steps, &observed).unwrap();
            validate_steps(&old, &legacy).unwrap();
            let mut wrong = legacy.clone();
            wrong["build_steps"] = json!(count);
            assert!(validate_steps(&steps, &wrong).is_err());
            wrong = observed.clone();
            wrong["build_steps"] = json!(prior);
            assert!(validate_steps(&old, &wrong).is_err());
            steps[7]["output"] = json!("agentworkspaceos_broker.kex");
            assert!(validate_steps(&steps, &observed).is_err());
        }
    }

    #[test]
    fn combined_graph_requires_the_exact_linux_libos_input_to_ioos() {
        let rows = group_journal(true);
        for (pointer, value) in [
            ("/linux_libos_dependency", Value::Null),
            ("/linux_libos_dependency/unit", json!("linux_libos-abc")),
            ("/linux_libos_dependency/fresh", json!(true)),
            (
                "/linux_libos_dependency/ioos_copy_sha256",
                json!("21".repeat(32)),
            ),
            ("/linux_libos_dependency/consumer", json!("foreign")),
            ("/service_dependency_units/0/features", json!(["default"])),
            ("/service_dependency_units", json!([])),
        ] {
            let mut changed = rows.clone();
            *changed[0].pointer_mut(pointer).unwrap() = value;
            assert!(
                grouped_products(&changed, GroupedManifests::BasePrograms).is_err(),
                "{pointer}"
            );
        }
    }

    #[test]
    fn saved_combined_graphs_retain_their_ioos_dependency_contract() {
        let plan: Value =
            serde_json::from_str(include_str!("../../support/self_host/s3_cargo_groups.json"))
                .unwrap();
        let history = plan["previous_linux_libos_manifests_sha256"]
            .as_array()
            .unwrap();
        // Saved combined builds must keep their original IOOS evidence, including
        // the cpp-notes branch and the first ML-DSA guest packer.
        for required in [
            "d06fd60e7e9c001238ec68c1a84e03964abd51b6508add25b3e3047ab27ef514",
            "fd2e0d85f24960f2b91f40fa8160c665bfadadbed3626d711cf8045215d1708a",
            "32d63b298d43c0a551fada9db94b2e2c57a3ab899d8e7eee5f439b88523347fd",
            "9c4db6a5facbae99e0453c4acb810604245e872bec7e375bad7deb544fa92ec9",
        ] {
            assert!(history.contains(&json!(required)));
        }
        for digest in history {
            assert!(
                !plan["previous_base_manifests_sha256"]
                    .as_array()
                    .unwrap()
                    .contains(digest)
            );
            let mut saved = group_journal(true);
            saved[0]["manifests_sha256"] = digest.clone();
            grouped_products(&saved, GroupedManifests::BasePrograms).unwrap();
            assert!(grouped_products(&saved, GroupedManifests::LegacyBasePrograms).is_err());
            let mut wrong = saved.clone();
            wrong[0]["linux_libos_dependency"]["consumer"] = json!("foreign");
            assert!(grouped_products(&wrong, GroupedManifests::BasePrograms).is_err());
            saved[0]
                .as_object_mut()
                .unwrap()
                .remove("linux_libos_dependency");
            assert!(grouped_products(&saved, GroupedManifests::BasePrograms).is_err());

            let (mut image, observation) = image_journal(1, false);
            image[6]["manifests_sha256"] = digest.clone();
            validate_steps(&image, &observation).unwrap();
            image[6]
                .as_object_mut()
                .unwrap()
                .remove("linux_libos_dependency");
            assert!(validate_steps(&image, &observation).is_err());

            let (mut edited, mut observation) = edit_journal();
            observation["service_edit"] = json!(true);
            edited[6]["manifests_sha256"] = digest.clone();
            assert!(validate_steps(&edited, &observation).is_err());

            let mut split = group_journal(false);
            for job in split.iter_mut().filter(|s| s["program"] == "cargo") {
                job["manifests_sha256"] = digest.clone();
            }
            grouped_products(&split, GroupedManifests::StandaloneKexWire).unwrap();
            split[0]["manifests_sha256"] = plan["manifests_sha256"].clone();
            assert!(grouped_products(&split, GroupedManifests::StandaloneKexWire).is_err());
        }
    }

    #[test]
    fn grouped_cargo_binds_every_fresh_target_to_its_own_packer() {
        let mut all = group_journal(true);
        assert_eq!(
            grouped_products(&all, GroupedManifests::BasePrograms)
                .unwrap()
                .len(),
            2 * crate::cmd::build::GUEST_BASE_PROGRAMS.len()
        );
        assert!(grouped_products(&all, GroupedManifests::StandaloneKexWire).is_err());
        all[0]["jobs"] = Value::Null;
        assert!(grouped_products(&all, GroupedManifests::BasePrograms).is_err());

        let valid = group_journal(false);
        assert_eq!(valid.len(), 13);
        let plan: Value =
            serde_json::from_str(include_str!("../../support/self_host/s3_cargo_groups.json"))
                .unwrap();
        // Every historical manifest from both input branches is in the same
        // current registry. Mixing a current generation into any old one fails.
        let previous = plan["previous_manifests_sha256"].as_array().unwrap();
        assert!(!previous.is_empty());
        let mut wrong_generation = group_journal(true);
        wrong_generation[0]["manifests_sha256"] = previous[0].clone();
        assert!(grouped_products(&wrong_generation, GroupedManifests::BasePrograms).is_err());
        for digest in previous {
            let mut saved = valid.clone();
            for step in saved.iter_mut().filter(|s| s["program"] == "cargo") {
                step["manifests_sha256"] = digest.clone();
            }
            assert!(grouped_products(&saved, GroupedManifests::LegacyStandaloneKexWire).is_ok());
            assert!(grouped_products(&saved, GroupedManifests::StandaloneKexWire).is_err());
            saved.iter_mut().find(|s| s["program"] == "cargo").unwrap()["manifests_sha256"] =
                plan["manifests_sha256"].clone();
            assert!(grouped_products(&saved, GroupedManifests::LegacyStandaloneKexWire).is_err());
        }
        for digest in plan["previous_base_manifests_sha256"].as_array().unwrap() {
            let mut saved = group_journal(true);
            saved[0]["manifests_sha256"] = digest.clone();
            assert!(grouped_products(&saved, GroupedManifests::BasePrograms).is_err());
            saved[0]
                .as_object_mut()
                .unwrap()
                .remove("linux_libos_dependency");
            assert!(grouped_products(&saved, GroupedManifests::BasePrograms).is_ok());
            assert!(grouped_products(&saved, GroupedManifests::LegacyBasePrograms).is_err());
        }
        let mut legacy = valid.clone();
        for step in legacy.iter_mut().filter(|s| s["program"] == "cargo") {
            step["manifests_sha256"] = plan["legacy_manifests_sha256"].clone();
        }
        assert!(grouped_products(&legacy, GroupedManifests::Original).is_ok());
        assert!(grouped_products(&legacy, GroupedManifests::StandaloneKexWire).is_err());
        assert!(grouped_products(&valid, GroupedManifests::Original).is_err());
        let mut shared = valid.clone();
        for step in shared.iter_mut().filter(|s| s["program"] == "cargo") {
            step["manifests_sha256"] = plan["shared_orchestrator_manifests_sha256"].clone();
        }
        assert!(grouped_products(&shared, GroupedManifests::SharedOrchestrator).is_ok());
        assert!(grouped_products(&shared, GroupedManifests::StandaloneKexWire).is_err());
        assert!(grouped_products(&valid, GroupedManifests::SharedOrchestrator).is_err());
        shared[0]["manifests_sha256"] = plan["manifests_sha256"].clone();
        assert!(grouped_products(&shared, GroupedManifests::SharedOrchestrator).is_err());
        assert!(grouped_products(&shared, GroupedManifests::StandaloneKexWire).is_err());
        let mut parallel = valid.clone();
        for step in parallel.iter_mut().filter(|s| s["program"] == "cargo") {
            step["jobs"] = json!(2);
            step["closed_fds"] = json!(4);
        }
        assert!(grouped_products(&parallel, GroupedManifests::StandaloneKexWire).is_ok());
        for (key, value) in [("jobs", json!(0)), ("closed_fds", json!(3))] {
            let mut rows = parallel.clone();
            rows[0][key] = value;
            assert!(grouped_products(&rows, GroupedManifests::StandaloneKexWire).is_err());
            rows[0].as_object_mut().unwrap().remove(key);
            assert!(grouped_products(&rows, GroupedManifests::StandaloneKexWire).is_err());
        }
        let logical = grouped_products(&valid, GroupedManifests::StandaloneKexWire).unwrap();
        assert_eq!(logical.len(), 22);
        assert_eq!(logical[0]["program"], "busy_loop");
        assert_eq!(logical[21]["output"], "wayland_probe_xdg_toplevel.kex");
        for (pointer, value) in [
            ("/artifacts/0/fresh", json!(true)),
            ("/artifacts/0/features", json!(["extra"])),
            ("/artifacts/0/program", json!("yield_ping")),
            (
                "/artifacts/0/package_id",
                json!("path+file:///other/busy_loop#0.0.4"),
            ),
            ("/artifacts/0/sha256", json!("0".repeat(64))),
            ("/sha256", json!("0".repeat(64))),
            ("/manifests_sha256", json!("0".repeat(64))),
        ] {
            let mut rows = valid.clone();
            *rows[0].pointer_mut(pointer).unwrap() = value;
            assert!(
                grouped_products(&rows, GroupedManifests::StandaloneKexWire).is_err(),
                "{pointer}"
            );
        }
        let mut wrong_pack = valid.clone();
        wrong_pack[1]["input_elf_sha256"] = valid[2]["input_elf_sha256"].clone();
        assert!(grouped_products(&wrong_pack, GroupedManifests::StandaloneKexWire).is_err());
        assert!(grouped_products(&valid[1..], GroupedManifests::StandaloneKexWire).is_err());
        assert!(grouped_products(&valid[..12], GroupedManifests::StandaloneKexWire).is_err());
    }
}
