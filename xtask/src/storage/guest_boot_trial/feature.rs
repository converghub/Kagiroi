//! Verify the previously missing capability against the actual launcher
//! carried into the next boot. Neither elapsed time nor a guest verdict
//! establishes that a new capability exists.
use super::*;
use serde_json::json;

const DRIVER: &str = include_str!("../../../../apps/hello_world/src/self_host_driver.rs");
const SEED: &str = "KGS3UP1:seed";

// The first eight instructions repair data fragments. Subsequent ones
// must also carry a proof for simultaneous data and repair loss. A replay
// preserves its parent's format even though both use the same selector.
fn feature_context(record: &Value, source: SourceCase) -> bool {
    let Some(program) = record["program"].as_str() else {
        return false;
    };
    if !(2..=65536).contains(&program.len()) || !program.len().is_multiple_of(2) {
        return false;
    }
    let joint = program.len() > 2 * 8;
    let format_matches = if joint {
        record["schema"] == "kagiroi.self_host.recovery.v2" && record["joint"].is_object()
    } else {
        record["schema"] == "kagiroi.self_host.recovery.v1" && record.get("joint").is_none()
    };
    format_matches
        && match source {
            SourceCase::EvolveFeatures => !joint,
            SourceCase::ExtendRecovery => joint,
            SourceCase::ReplayFeatures => true,
            _ => false,
        }
}

fn verify_program(report: &Value, replay: bool) -> Result<String> {
    let program = report["program"].as_str().context("FEATURE_PROGRAM")?;
    let bytes = hex::decode(program)?;
    ensure!(
        !bytes.is_empty()
            && hex::encode(&bytes) == program
            && !bytes.contains(&0)
            && (bytes.len() > 8) == report["joint"].is_object(),
        "FEATURE_INSTRUCTION"
    );
    let parent = if replay {
        program
    } else {
        &program[..program.len() - 2]
    };
    let active = if parent.is_empty() {
        SEED.to_owned()
    } else {
        format!("KGS3FX1:{parent}")
    };
    let ticket = format!("KGS3FX1:{program}");
    let digest = |tag: &str| hex::encode(Sha256::digest(DRIVER.replace(SEED, tag).as_bytes()));
    ensure!(
        DRIVER.matches(SEED).count() == 1
            && report["parent"] == parent
            && report["previous"] == digest(&active)
            && report["ticket"] == ticket
            && report["launcher"] == digest(&ticket),
        "FEATURE_LAUNCHER"
    );
    Ok(ticket)
}

pub(super) fn verify(
    steps: &[Value],
    hello: &Value,
    challenge: &str,
    capture: &Value,
    source: SourceCase,
) -> Result<Value> {
    let step = steps.get(4).context("FEATURE_STEP")?;
    let record = &step["feature_update"];
    let run = &capture["capture"]["milestones"]["self_host_s3_result"];
    // The export root is hello_world. The Python driver is its child.
    let pid = run["decoded"]["driver"]
        .as_u64()
        .filter(|pid| *pid > 0)
        .context("FEATURE_PID")?;
    let replay = source == SourceCase::ReplayFeatures;
    ensure!(
        feature_context(record, source)
            && step["output"] == "spec_hash.hex"
            && record["objective"] == "new_feature"
            && record["challenge"] == challenge
            && record["replay"] == replay
            && record["pid"] == pid
            && run["spawned_pid"]
                .as_u64()
                .is_some_and(|root| root > 0 && root != pid)
            && capture["workspace_disk_readback"]["root_pid"] == run["spawned_pid"]
            && run["exit_status"] == 0,
        "FEATURE_CONTEXT"
    );
    let input = serde_json::to_vec(&json!({
        "record":record,"challenge":challenge,"tree":step["source_tree_sha256"],
        "pid":pid,"replay":replay,"extend":source == SourceCase::ExtendRecovery
    }))?;
    let report: Value = updater::replay(&input, source)?;
    ensure!(
        report["acceptance_eligible"] == false
            && report["release_proof"] == false
            && record
                .as_object()
                .is_some_and(|fields| fields.iter().all(|(k, v)| report.get(k) == Some(v))),
        "FEATURE_REPLAY"
    );
    let ticket = verify_program(&report, replay)?;
    for key in ["probe_elf_hex", "kex_hex"] {
        let image = hex::decode(hello[key].as_str().context("FEATURE_IMAGE")?)?;
        updater::check_launcher(&image, &ticket)?;
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joint_recovery_and_replay_require_the_matching_proof_format() {
        use SourceCase::{EvolveFeatures, ExtendRecovery, Original, ReplayFeatures};
        let data = json!({"program":"ff1d2b4703050901","schema":"kagiroi.self_host.recovery.v1"});
        let joint = json!({"program":"ff1d2b4703050901ff",
            "schema":"kagiroi.self_host.recovery.v2","joint":{"lost":"ff"}});
        for (record, allowed, denied) in [
            (&data, EvolveFeatures, ExtendRecovery),
            (&joint, ExtendRecovery, EvolveFeatures),
        ] {
            assert!(feature_context(record, allowed));
            assert!(feature_context(record, ReplayFeatures));
            assert!(!feature_context(record, denied));
            assert!(!feature_context(record, Original));
            for field in ["schema", "program", "joint"] {
                let mut changed = record.clone();
                changed[field] = if record == &data {
                    joint[field].clone()
                } else {
                    data[field].clone()
                };
                assert!(!feature_context(&changed, allowed));
                assert!(!feature_context(&changed, ReplayFeatures));
            }
        }
    }

    #[test]
    fn feature_launchers_bind_the_prior_program_and_exact_replay() {
        let digest = |tag: &str| hex::encode(Sha256::digest(DRIVER.replace(SEED, tag).as_bytes()));
        let mut report = json!({"program":"ff1d","parent":"ff","ticket":"KGS3FX1:ff1d",
            "previous":digest("KGS3FX1:ff"),"launcher":digest("KGS3FX1:ff1d")});
        verify_program(&report, false).unwrap();
        assert!(verify_program(&report, true).is_err());
        report["parent"] = json!("ff1d");
        report["previous"] = report["launcher"].clone();
        verify_program(&report, true).unwrap();
        assert!(verify_program(&report, false).is_err());
        for invalid in ["", "FF", "00", "ff1e", "001122334455667788"] {
            report["program"] = json!(invalid);
            assert!(verify_program(&report, true).is_err());
        }
    }
}
