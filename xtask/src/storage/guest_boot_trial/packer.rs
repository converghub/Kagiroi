//! Bind the generated serializer to the private Cargo build, every signed
//! product and the actual launcher offered to the next generation.
use super::*;
use serde_json::json;

pub(super) const SITES: usize = 3;
const SEED: &str = "KGS3UP1:seed";
const DRIVER: &str = include_str!("../../../../apps/hello_world/src/self_host_driver.rs");
const DRIVER_PATH: &str = "apps/hello_world/src/self_host_driver.rs";
const ENCODER_PATH: &str = "xtask/src/cmd/kex/encoding.rs";

fn measured(index: usize) -> bool {
    matches!(index, 7..=21 | 23 | 25 | 27)
}

pub(super) fn check_selection(
    source: SourceCase,
    context: &Value,
    witness: &Value,
    steps: &[Value],
) -> Result<()> {
    let selected = source.packer();
    for (index, step) in steps.iter().enumerate() {
        ensure!(
            step.get("packer_update").is_some() == (selected && index == 4)
                && step.get("packer_measure").is_some() == (selected && measured(index)),
            "GUEST_PACKER_UNBOUND"
        );
    }
    if selected {
        let replay = source == SourceCase::ReplayPacker;
        let record = &witness["packer_update"];
        ensure!(
            steps.len() == 31
                && steps.get(4) == Some(witness)
                && record["schema"] == "kagiroi.self_host.packer.v1"
                && record["objective"] == "descriptor_storage"
                && record["replay"] == replay
                && (context.get("parent_guest_build").is_none() == (record["parent"] == SEED))
                && (!replay || context["parent_guest_build"].is_object())
                && steps[5]["program"] == "kagiroi_guest_image_pack"
                && steps[5]["fresh"] == false,
            "GUEST_PACKER_MODE"
        );
    }
    Ok(())
}

fn check_launcher(record: &Value, hello: &Value) -> Result<()> {
    let digests = &record["files"][DRIVER_PATH];
    ensure!(
        DRIVER.matches(SEED).count() == 1
            && digests[0] == hex::encode(Sha256::digest(DRIVER.as_bytes())),
        "GUEST_PACKER_SEED"
    );
    for (index, key) in [(1, "parent"), (2, "ticket")] {
        let value = record[key].as_str().context("GUEST_PACKER_TICKET")?;
        ensure!(
            (value == SEED && index == 1 || value.starts_with("KGS3PK1:"))
                && value.len() <= 1024
                && digests[index]
                    == hex::encode(Sha256::digest(DRIVER.replace(SEED, value).as_bytes())),
            "GUEST_PACKER_DRIVER"
        );
    }
    let ticket = record["ticket"].as_str().context("GUEST_PACKER_TICKET")?;
    // hello_identity already authenticated and independently re-encoded these
    // bytes using the unmodified host packer and the very same input ELF.
    let elf = hex::decode(
        hello["probe_elf_hex"]
            .as_str()
            .context("GUEST_PACKER_ELF")?,
    )?;
    let bytes = hex::decode(hello["kex_hex"].as_str().context("GUEST_PACKER_KEX")?)?;
    updater::check_launcher(&elf, ticket)?;
    updater::check_launcher(&bytes, ticket)?;
    let position = std::mem::offset_of!(abi::spawn::KexHeaderV1, seg_count);
    let segments = u16::from_le_bytes(
        bytes
            .get(position..position + 2)
            .context("GUEST_PACKER_KEX_HEADER")?
            .try_into()?,
    );
    ensure!(
        segments > 0 && hello["packer_measure"]["segments"] == segments,
        "GUEST_PACKER_SEGMENTS"
    );
    Ok(())
}

pub(super) fn verify(
    steps: &[Value],
    hello: &Value,
    challenge: &str,
    capture: &Value,
    source: SourceCase,
) -> Result<Value> {
    let step = &steps[4];
    let record = &step["packer_update"];
    let run = &capture["capture"]["milestones"]["self_host_s3_result"];
    let pid = run["decoded"]["driver"]
        .as_u64()
        .filter(|pid| *pid > 0)
        .context("GUEST_PACKER_PID")?;
    ensure!(
        record["challenge"] == challenge
            && record["pid"] == pid
            && run["spawned_pid"]
                .as_u64()
                .is_some_and(|root| root > 0 && root != pid)
            && capture["workspace_disk_readback"]["root_pid"] == run["spawned_pid"]
            && run["exit_status"] == 0,
        "GUEST_PACKER_EXEC"
    );
    let executable = &steps[5]["sha256"];
    let mut packed = Vec::new();
    for (index, child) in steps.iter().enumerate().filter(|(i, _)| measured(*i)) {
        let observed = &child["packer_measure"];
        ensure!(
            child["program"] == "kagiroi_guest_image_pack"
                && observed["packer"] == *executable
                && observed["elf"] == child["input_elf_sha256"]
                && observed["signed"] == child["sha256"]
                && observed["encoder"] == record["files"][ENCODER_PATH][2],
            "GUEST_PACKER_INVOCATION_{index}"
        );
        packed.push(json!({"program":child["program"], "output":child["output"],
            "input_elf_sha256":child["input_elf_sha256"],"sha256":child["sha256"],
            "packer_measure":observed}));
    }
    let input = serde_json::to_vec(&json!({
        "record":record, "challenge":challenge, "tree":step["source_tree_sha256"],
        "pid":pid, "replay":source == SourceCase::ReplayPacker, "packed":packed, "packer":executable
    }))?;
    let report: Value = updater::replay(&input, source)?;
    ensure!(
        report["acceptance_eligible"] == false
            && report["release_proof"] == false
            && report["packs"] == packed.len()
            && report["current_tree"] == step["source_tree_sha256"]
            && report["packer"] == *executable
            && record
                .as_object()
                .is_some_and(|obj| obj.iter().all(|(k, v)| report.get(k) == Some(v))),
        "GUEST_PACKER_REPLAY"
    );
    check_launcher(&report, hello)?;
    Ok(report)
}

pub(super) fn transition(previous: Option<&Value>, report: &Value, replay: bool) -> Result<()> {
    let edits = report["edits"].as_array().context("GUEST_PACKER_EDITS")?;
    ensure!(
        !edits.is_empty() && edits.len() <= SITES && report["replay"] == replay,
        "GUEST_PACKER_EDITS"
    );
    if let Some(parent) = previous {
        let prior = parent["edits"]
            .as_array()
            .context("GUEST_PACKER_PRIOR_EDITS")?;
        ensure!(
            parent["replay"] == false
                && report["parent"] == parent["ticket"]
                && report["original_tree"] == parent["original_tree"]
                && report["previous_tree"] == parent["current_tree"]
                && (report["current_tree"] == parent["current_tree"]) == replay
                && (report["packer"] == parent["packer"]) == replay
                && edits.starts_with(prior)
                && edits.len() == prior.len() + usize::from(!replay)
                && (!replay || report["totals"] == parent["totals"]),
            "GUEST_PACKER_PARENT"
        );
    } else {
        ensure!(
            !replay
                && report["parent"] == SEED
                && edits.len() == 1
                && report["previous_tree"] == report["original_tree"],
            "GUEST_PACKER_FOUNDER"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use SourceCase::*;
    use clap::ValueEnum;

    #[test]
    fn selectors_and_records_cannot_cross_objectives() {
        for (name, source, tag) in [
            ("evolve-packer", EvolvePacker, 80),
            ("replay-packer", ReplayPacker, 81),
        ] {
            assert_eq!(SourceCase::from_str(name, false).unwrap(), source);
            assert_eq!(source.wire() as u8, tag);
            source.require_rebuild_parent(EvolvePacker).unwrap();
            assert!(source.require_rebuild_parent(ReplayPacker).is_err());
            for other in [
                Original,
                EvolveFeatures,
                ReplayFeatures,
                ExtendRecovery,
                EvolveUpdater,
                SwapSupervisor,
            ] {
                assert!(source.require_rebuild_parent(other).is_err());
                assert!(other.require_rebuild_parent(source).is_err());
            }
        }
        assert!(EvolvePacker.initial_uses_updater_seed().unwrap());
        assert!(ReplayPacker.initial_uses_updater_seed().is_err());
        let mut steps = vec![json!({}); 31];
        steps[4] = json!({"packer_update":{"parent":SEED, "replay":false,
            "schema":"kagiroi.self_host.packer.v1", "objective":"descriptor_storage"}});
        steps[5] = json!({"program":"kagiroi_guest_image_pack","fresh":false});
        for (i, step) in steps.iter_mut().enumerate() {
            if measured(i) {
                step["packer_measure"] = json!({});
            }
        }
        let check = |source, context: Value, steps: &[Value]| {
            check_selection(source, &context, &steps[4], steps)
        };
        check(EvolvePacker, json!({}), &steps).unwrap();
        assert!(check(ReplayPacker, json!({}), &steps).is_err());
        assert!(check(Original, json!({}), &steps).is_err());
        assert!(check(EvolveFeatures, json!({}), &steps).is_err());
        let mut stale = steps.clone();
        stale[7] = json!({});
        assert!(check(EvolvePacker, json!({}), &stale).is_err());
        steps[4]["packer_update"]["replay"] = json!(true);
        steps[4]["packer_update"]["parent"] = json!("KGS3PK1:prior");
        assert!(check(ReplayPacker, json!({}), &steps).is_err());
        check(ReplayPacker, json!({"parent_guest_build":{}}), &steps).unwrap();
        steps[3]["packer_update"] = json!({});
        assert!(check(ReplayPacker, json!({"parent_guest_build":{}}), &steps).is_err());
    }

    #[test]
    fn packer_path_requires_cumulative_edits_and_stable_final_rebuild() {
        let parent = json!({"edits":["one"], "replay":false, "parent":SEED, "ticket":"a",
            "previous_tree":"base", "original_tree":"base", "current_tree":"current", "packer":"elf"});
        transition(None, &parent, false).unwrap();
        let child = json!({"edits":["one","two"],"replay":false,"parent":"a","ticket":"b",
            "previous_tree":"current", "original_tree":"base", "current_tree":"child","packer":"next"});
        transition(Some(&parent), &child, false).unwrap();
        for key in ["parent", "edits", "previous_tree", "current_tree", "packer"] {
            let mut invalid = child.clone();
            invalid[key] = parent[key].clone();
            assert!(transition(Some(&parent), &invalid, false).is_err());
        }
        let mut replay = child.clone();
        replay["replay"] = json!(true);
        replay["parent"] = child["ticket"].clone();
        replay["previous_tree"] = child["current_tree"].clone();
        transition(Some(&child), &replay, true).unwrap();
        replay["packer"] = json!("changed");
        assert!(transition(Some(&child), &replay, true).is_err());
    }
}
