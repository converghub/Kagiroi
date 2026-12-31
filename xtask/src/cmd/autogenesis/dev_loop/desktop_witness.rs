//! Bind a desktop trial to the plan, checkout and broker-owned VM records.
use super::fixed_hello_capture::hash;
use super::*;
use anyhow::{Context, Result, ensure};
use kagiroi_artifact_stream_host::rooted_io::RootedDir;

/// One boot's terminal and result, read from the broker's own directory. The
/// copies the witness hashed have to be those exact files.
pub(super) fn broker_record(
    root: &RootedDir,
    checkout: &Path,
    copies: &Path,
    receipts: &Value,
    generation: &str,
) -> Result<(Value, Value)> {
    let read = |path: &Path, digest: &Value| -> Result<Value> {
        let raw = root.read_limited(path, 8 << 20)?;
        ensure!(
            hex::encode(Sha256::digest(&raw)) == hash(digest)?,
            "changed artifact {}",
            path.display()
        );
        Ok(serde_json::from_slice(&raw)?)
    };
    let copy = read(&copies.join("terminal.json"), &receipts["terminal.json"])?;
    let action = hash(&copy["action_id"])?;
    let nonce = hash(&copy["owner_nonce"])?;
    let epoch = copy["lease_epoch"].as_u64().context("missing epoch")?;
    let owner = checkout
        .join("out/run/build-broker/owner-artifacts-v2")
        .join(action)
        .join(format!("{epoch}.{nonce}"));
    let terminal = read(&owner.join("terminal.json"), &receipts["terminal.json"])?;
    let result = read(&owner.join("result.json"), &receipts["result.json"])?;
    ensure!(
        terminal["contract"] == "BuildFlightBrokerTerminalV2"
            && terminal["source_generation"] == generation
            && terminal["complete"] == true
            && terminal["role"] == "owner"
            && terminal["verdict"]["status"] == "done"
            && terminal["verdict"]["exit_code"] == 0
            && terminal["verdict"]["blocked"] == false
            && hash(&terminal["owner_artifacts"]["result_digest"])?
                == hash(&receipts["result.json"])?
            && result["source_generation"]["unchanged"] == true
            && result["source_generation"]["after"] == generation,
        "invalid broker terminal"
    );
    Ok((terminal, result))
}

/// The desktop command of a boot: only the build may compile, and each boot
/// has the disk the witness prepared for it.
pub(super) fn desktop_command(command: &Value, disk: &Path, build: bool) -> bool {
    let Some(args) = command
        .as_array()
        .and_then(|args| args.iter().map(Value::as_str).collect::<Option<Vec<_>>>())
    else {
        return false;
    };
    let head = [
        "cargo",
        "run",
        "--package",
        "xtask",
        "--",
        "--arch",
        "aarch64",
        "run",
        "--desktop",
        "--desktop-renderer",
        "cpu",
    ];
    args.starts_with(&head)
        && args.contains(&"--no-build") != build
        && args.contains(&"--headless")
        && disk
            .to_str()
            .is_some_and(|disk| args.ends_with(&["--desktop-disk", disk]))
}

fn text<'a>(value: &'a Value, pointer: &str) -> Result<&'a str> {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .with_context(|| format!("missing {pointer}"))
}

pub(super) struct Capture {
    pub(super) checkout: PathBuf,
    pub(super) root: RootedDir,
    pub(super) attempt: PathBuf,
    pub(super) locator: Value,
    pub(super) raw: Vec<u8>,
    pub(super) value: Value,
}

pub(super) fn load(source: &str, base: &Value, area: &str) -> Result<Capture> {
    let checkout = std::env::current_dir()?.canonicalize()?;
    let root = RootedDir::open(&checkout)?;
    let generation = source.strip_prefix("sha256:").unwrap_or(source);
    ensure!(
        super::super::target_artifact_stream_receipt::is_lower_hex_64(generation),
        "invalid source generation"
    );
    let area = checkout.join(area);
    let locator: Value = serde_json::from_slice(
        &root.read_limited(&area.join(format!("{generation}.json")), 4096)?,
    )?;
    ensure!(
        base.is_string()
            && locator["base"] == *base
            && locator["source"] == format!("sha256:{generation}"),
        "different source/base"
    );
    let name = text(&locator, "/attempt")?;
    ensure!(
        Path::new(name).file_name().and_then(|p| p.to_str()) == Some(name)
            && name.starts_with("attempt-"),
        "invalid attempt"
    );
    let attempt = area.join(name);
    let raw = root.read_limited(&attempt.join("witness.json"), 1 << 20)?;
    ensure!(
        hex::encode(Sha256::digest(&raw)) == hash(&locator["witness_sha256"])?,
        "changed witness"
    );
    let value: Value = serde_json::from_slice(&raw)?;
    Ok(Capture {
        checkout,
        root,
        attempt,
        locator,
        raw,
        value,
    })
}

/// Recompute the saved result without booting. One capture serves one cycle.
pub(super) fn replay(program: &str, attempt: &Path, generation: &str, raw: &[u8]) -> Result<()> {
    let output = std::process::Command::new("python3")
        .args(["-I", "-S", "-B", program, "verify"])
        .arg(attempt)
        .args(["--generation", generation])
        .stdin(std::process::Stdio::null())
        .output()
        .context("run the saved desktop comparison")?;
    ensure!(
        output.status.success(),
        "saved desktop comparison: {}",
        String::from_utf8_lossy(&output.stderr)
            .lines()
            .last()
            .unwrap_or("no reason given")
    );
    ensure!(
        output.stdout.trim_ascii_end() == raw,
        "the saved comparison reads differently now"
    );
    claim(attempt, &std::env::var("KAGIROI_DEVELOPMENT_CYCLE_ID")?)?;
    Ok(())
}

/// One capture closes one requirement of one cycle.
pub(super) fn claim(attempt: &Path, cycle: &str) -> Result<()> {
    use std::io::Write;
    ensure!(!cycle.is_empty(), "missing cycle");
    fs::File::create_new(attempt.join("claimed-cycle"))
        .context("the desktop witness was claimed before")?
        .write_all(cycle.as_bytes())?;
    Ok(())
}
