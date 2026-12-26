//! Join the sealed evaluator journal to the actual launcher projection.
//! Only a fixed checkout-local verifier reads the numeric measurements. No
//! code, paths or executable arguments from a guest are passed to Python.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use std::process::{Command, Stdio};

const SEED: &str = "KGS3UP1:seed";
pub(super) const NATIVE_SCHEMA: &str = "kagiroi.self_host.updater.v2";
const LEGACY_SCHEMA: &str = "kagiroi.self_host.updater.v1";
const DRIVER: &str = include_str!("../../../../apps/hello_world/src/self_host_driver.rs");
const TEMPLATE: &[u8] = include_bytes!("../../../../apps/guest_service/codex_peer.py");

// The independent policy boundary is the exact content of each permitted
// generated function set, including the order of the rewrite operations.
const HELPERS: &[&str] = &[
    "c86fe8389f36a02c744d0dfd059cb7e9a8a850d6ac64c2f12c37e44d6368257e",
    "dc720646421c81838881fbd1e5b79f9c7eff4846141c7f3bb5a8caeb805059f7",
    "7c33cd1be17544b564e7b83f4a42514039d2e96d650ce099760d1bb345644c16",
    "7aa2bd8813d151b008a9699982f04310743ce1eb2deb196cd09bc9ea127c76b8",
    "d58a45d8bc2ec3bbb7f6d820b3714bc56a0d942bc5d1250577b716df9154e183",
    "9633f33964d9ce5891494cc4ed525ae6c1e8e63b86885885a33aa74ead25d7e9",
    "b0f779a19c716477e139d822faa69295642d8df3f120815190d8edd33b1126df",
    "3a3eeb4bbea6b14f1197fea45afa1b0d2af794f074ac7d81c9308e5a22d5ccf9",
    "1b93accfa740f6222c061593f538f6b52a2e7eafc9efef5db3e38b53888992a5",
    "01cb0df41b33bbd924f0a1e526abfd20a37bed511125c8a1e3c85d1156dfa9bb",
    "f39ccb7c1c3c6bbbbdf343d166dc61acfa762706ef9dbabb9a6faa5b2b7565fd",
    "141fac45a710735a298991c4dd7789d9bf6ce20a0c9481bea492f6052a86ed1a",
    "9200f4b8dd1230768035abd55542b62bbbda20ed0ff2a63db140f475ad1ca1d5",
    "e8a6c373c705e6cf45e3574c9387bebf925d6b06e70c860f72abac34b99af990",
    "befaf9ee8aa865b28337f36a66c76de6a79ff9483233bb7c006d993790462ee3",
    "3e6ec4a279187077b3bb372d919a1000e6ff756897c82ba03a957dd8395e3a11",
    "852ccbe92291df2c6b5b4d3657c6865362e9e9767d44fad6c8fa3b18ed70b61d",
    "817bb002c071b2d6eceacb0f6887b25821ba4759aad1caa78d8a2d165eba07d1",
    "e26ee4adb47fedf52e0bc18622cc9eb2135957d369b0f7797b4612d9d40949f5",
    "cd72f39ba044957b6de60595de8d9ec71e3bd736e4160c8cc7a1344ea714e199",
    "7a10101c0da7c44ff7ded3571b06c6e52775b2d8c63c418e74cc698c495ecd92",
    "81b86358db414e79df25f4b00e4e6a04a2541af2a7a3082f97bd5586132bb942",
];

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Report {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal_schema: Option<String>,
    pub challenge: String,
    pub history: Vec<u8>,
    pub successor: Vec<u8>,
    pub previous: String,
    pub launcher: String,
    pub active: String,
    pub candidate: String,
    pub original_tree: String,
    generations: Vec<Value>,
    pub faster: Vec<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native: Option<Value>,
    caches: Vec<Value>,
    inputs: Vec<Value>,
    #[serde(skip_serializing)]
    ticket: String,
    release_proof: bool,
    acceptance_eligible: bool,
}

fn check_payload(history: &[u8], ticket: &str) -> Result<()> {
    if history == [0] {
        ensure!(ticket == SEED, "GUEST_UPDATER_SEED");
        return Ok(());
    }
    ensure!(
        matches!(history, [0, 1 | 2] | [0, 1 | 2, 3..=7, ..])
            && history[2..]
                .windows(2)
                .all(|pair| pair[0].checked_add(5) == Some(pair[1]))
            && history
                .last()
                .is_some_and(|n| usize::from(*n) <= HELPERS.len())
            && ticket.len() <= 1536,
        "GUEST_UPDATER_HISTORY"
    );
    let path = history.iter().map(u8::to_string).collect::<String>();
    let encoded = ticket
        .strip_prefix(&format!("KGS3UP1:{path}:"))
        .context("GUEST_UPDATER_TAG")?;
    let bytes = STANDARD.decode(encoded)?;
    let helper = history[history.len() - 1] as usize - 1;
    ensure!(
        STANDARD.encode(&bytes) == encoded
            && hex::encode(Sha256::digest(&bytes)) == HELPERS[helper],
        "GUEST_UPDATER_GENERATED_CODE"
    );
    Ok(())
}

pub(super) fn check_launcher(image: &[u8], expected: &str) -> Result<()> {
    let mut matches = image.windows(8).enumerate().filter_map(|(i, s)| {
        (s == b"KGS3UP1:" || s == b"KGS3FX1:" || s == b"KGS3PK1:").then_some(i)
    });
    let start = matches.next().context("GUEST_UPDATER_LAUNCHER_MISSING")?;
    ensure!(
        matches.next().is_none()
            && image[start..].starts_with(expected.as_bytes())
            && image.get(start + expected.len()) == Some(&0),
        "GUEST_UPDATER_LAUNCHER_CHANGED"
    );
    Ok(())
}

pub(super) fn replay<T: serde::de::DeserializeOwned>(
    input: &[u8],
    source: SourceCase,
) -> Result<T> {
    ensure!(input.len() <= 65536, "GUEST_UPDATER_RECORD_LIMIT");
    let root = crate::env::env_utils::declared_git_checkout()?;
    let script = match source {
        SourceCase::EvolveUpdater => "scripts/kagiroi_guest_evolution.py",
        SourceCase::SwapSupervisor => "xtask/support/self_host/s3_swap_review.py",
        SourceCase::EvolvePacker | SourceCase::ReplayPacker => {
            "xtask/support/self_host/s3_packer_review.py"
        }
        SourceCase::EvolveFeatures | SourceCase::ReplayFeatures | SourceCase::ExtendRecovery => {
            "xtask/support/self_host/s3_feature_review.py"
        }
        _ => anyhow::bail!("GUEST_UPDATER_SOURCE"),
    };
    let mut replay = Command::new("python3")
        .args(["-I", "-S", script])
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let write = replay
        .stdin
        .take()
        .context("GUEST_UPDATER_CHANNEL")?
        .write_all(input);
    let output = replay.wait_with_output()?;
    ensure!(
        output.status.success() && output.stdout.len() <= 65536,
        "GUEST_UPDATER_REPLAY: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    write?;
    Ok(serde_json::from_slice(&output.stdout)?)
}

pub(super) fn verify(steps: &[Value], hello: &Value, challenge: &str) -> Result<Report> {
    let step = steps.get(4).context("GUEST_UPDATER_STEP")?;
    let record = &step["updater"];
    ensure!(
        step["output"] == "spec_hash.hex"
            && record["challenge"] == challenge
            && record["template"] == hex::encode(Sha256::digest(TEMPLATE)),
        "GUEST_UPDATER_SOURCE"
    );
    let input = serde_json::to_vec(&serde_json::json!({
        "challenge":challenge, "tree":step["source_tree_sha256"], "updater":record
    }))?;
    let report: Report = replay(&input, SourceCase::EvolveUpdater)?;
    check_payload(&report.successor, &report.ticket)?;
    let launcher = DRIVER.replace(SEED, &report.ticket);
    ensure!(
        DRIVER.matches(SEED).count() == 1
            && report
                .journal_schema
                .as_deref()
                .is_none_or(|s| s == NATIVE_SCHEMA)
            && record["schema"] == report.journal_schema.as_deref().unwrap_or(LEGACY_SCHEMA)
            && report.launcher == hex::encode(Sha256::digest(launcher.as_bytes()))
            && report.challenge == challenge
            && report.native.is_some() == record.get("native").is_some()
            && report.native.as_ref().is_none_or(|n| steps
                .get(5)
                .is_some_and(|s| n["sha256"] == s["sha256"])
                && n["preflight"] == record["native"]["preflight"]
                && n["standalone"] == record["native"]["standalone"]
                && n["standalone"]["floors"]
                    .as_array()
                    .is_some_and(|v| v.len() == 6)
                && n["timeline_ns"] == record["native"]["timeline_ns"]
                && n["controls"].as_array().is_some_and(|rows| rows.len() == 5))
            && report.history.len() <= report.successor.len()
            && report.successor.len() <= report.history.len() + 1
            && report.successor.starts_with(&report.history)
            && report.generations.len() == report.successor.len()
            && report.faster.len() + 1 == report.generations.len()
            && !report.release_proof
            && !report.acceptance_eligible,
        "GUEST_UPDATER_UNBOUND_REPORT"
    );
    // hello_identity has already verified the signed projection and bound the
    // digest to this journal. Require the argument in both loaded artifacts.
    for field in ["probe_elf_hex", "kex_hex"] {
        let bytes = hex::decode(hello[field].as_str().context("GUEST_UPDATER_IMAGE")?)?;
        check_launcher(&bytes, &report.ticket)?;
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updater_launcher_must_be_unambiguous_and_exactly_terminated() {
        check_launcher(b"ELF\0KGS3UP1:seed\0more", SEED).unwrap();
        for bad in [
            b"KGS3UP1:seed".as_slice(),
            b"KGS3UP1:seed+\0",
            b"KGS3UP1:seed\0KGS3UP1:seed\0",
            b"KGS3UP1:seed\0KGS3FX1:ff\0",
            b"KGS3UP1:01:AAAA\0",
            b"",
        ] {
            assert!(check_launcher(bad, SEED).is_err());
        }
    }

    #[test]
    fn updater_rejects_repeated_or_skipped_profiles_and_nonmember_code() {
        check_payload(&[0], SEED).unwrap();
        for path in [&[][..], &[1], &[0, 0], &[0, 3], &[0, 2, 1], &[0, 1, 3, 3]] {
            assert!(check_payload(path, SEED).is_err());
        }
        for path in [
            &[0, 1, 7, 11][..],
            &[0, 2, 3, 9],
            &[0, 1, 6, 13],
            &[0, 1, 8, 13],
            &[0, 1, 6, 11, 17],
            &[0, 2, 3, 9, 14],
            &[0, 1, 6, 11, 16, 20],
            &[0, 2, 7, 12, 17, 22, 27],
            &[0, 2, 3, 8, 13, 255],
        ] {
            assert_eq!(
                check_payload(path, SEED).unwrap_err().to_string(),
                "GUEST_UPDATER_HISTORY"
            );
        }
        assert!(check_payload(&[0, 1], "KGS3UP1:01:YWJj").is_err());
        assert!(check_payload(&[0, 2], "KGS3UP1:01:YWJj").is_err());
    }
}
