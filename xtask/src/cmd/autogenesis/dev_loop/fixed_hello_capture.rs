//! Verify broker custody and re-read the acknowledged process window.
use super::*;
use abi::klog2::KlogHelloWorldProcessObservedV1;
use anyhow::{Context, Result, ensure};
use kagiroi_artifact_stream_host::rooted_io::RootedDir;

pub(super) struct FixedHelloCapture {
    root: RootedDir,
    attempt: PathBuf,
    run: PathBuf,
    terminal: PathBuf,
    loc: Value,
    generation_uri: String,
    pub(super) record: Value,
}

pub(super) fn hash(v: &Value) -> Result<&str> {
    v.as_str()
        .map(|s| s.strip_prefix("sha256:").unwrap_or(s))
        .filter(|s| super::super::target_artifact_stream_receipt::is_lower_hex_64(s))
        .context("invalid SHA-256")
}

fn bound(root: &RootedDir, path: &Path, digest: &Value) -> Result<Value> {
    let raw = root.read_limited(path, 8 << 20)?;
    ensure!(
        hex::encode(Sha256::digest(&raw)) == hash(digest)?,
        "changed artifact {}",
        path.display()
    );
    Ok(serde_json::from_slice(&raw)?)
}

impl FixedHelloCapture {
    pub(super) fn open(profile: &str, source: &str, base: &Value) -> Result<Self> {
        let checkout = std::env::current_dir()?.canonicalize()?;
        let root = RootedDir::open(&checkout)?;
        let area = checkout.join("out/review").join(profile);
        let generation = source.strip_prefix("sha256:").unwrap_or(source);
        ensure!(
            super::super::target_artifact_stream_receipt::is_lower_hex_64(generation),
            "invalid source generation"
        );
        let generation_uri = format!("sha256:{generation}");
        let loc: Value = serde_json::from_slice(
            &root.read_limited(&area.join(format!("{generation}.json")), 4096)?,
        )?;
        ensure!(
            base.is_string() && loc["base"] == *base && loc["source"] == generation_uri,
            "different source/base"
        );
        let name = loc["attempt"].as_str().context("missing attempt")?;
        ensure!(
            Path::new(name).file_name().and_then(|p| p.to_str()) == Some(name)
                && name.starts_with("attempt-"),
            "invalid attempt"
        );
        let attempt = area.join(name);
        let run = attempt.join("run");
        let terminal = checkout.join(loc["terminal"].as_str().context("missing terminal")?);
        let t = bound(&root, &terminal, &loc["terminal_sha256"])?;
        let action = hash(&t["action_id"])?;
        let nonce = hash(&t["owner_nonce"])?;
        let epoch = t["lease_epoch"].as_u64().context("missing epoch")?;
        let owner = checkout
            .join("out/run/build-broker/owner-artifacts-v2")
            .join(action)
            .join(format!("{epoch}.{nonce}"));
        ensure!(
            terminal == owner.join("terminal.json")
                && t["contract"] == "BuildFlightBrokerTerminalV2"
                && t["source_generation"] == generation
                && t["complete"] == true
                && t["role"] == "owner"
                && t["verdict"]["status"] == "done"
                && t["verdict"]["exit_code"] == 0
                && t["verdict"]["blocked"] == false,
            "invalid broker terminal"
        );
        let result = bound(
            &root,
            &owner.join("result.json"),
            &t["owner_artifacts"]["result_digest"],
        )?;
        ensure!(
            result["command"]
                == json!([
                    "out/cargo/debug/xtask",
                    "--arch",
                    "aarch64",
                    "run",
                    "--no-build",
                    "--headless",
                    "--timeout",
                    "120",
                    "--initial-export-capture-dir",
                    run,
                    "--initial-export-hello-probe"
                ])
                && result["source_generation"]["unchanged"] == true
                && result["source_generation"]["after"] == generation,
            "different guest invocation"
        );
        let record = bound(
            &root,
            &run.join("initial-export-capture.json"),
            &loc["capture_sha256"],
        )?;
        let exp = &record["expected_context"];
        let cap = &record["capture"];
        let episode = format!(
            "sha256:{:x}",
            Sha256::digest(format!("{action}\0{epoch}\0{nonce}\0").as_bytes())
        );
        ensure!(
            exp["source_generation"] == generation_uri
                && exp["owner_episode_digest"] == episode
                && exp["action_id"] == format!("sha256:{action}")
                && record["capture_mode"] == "fixed_hello_probe"
                && record["capture_error"].is_null()
                && record["qemu_error"].is_null()
                && exp["operation"] == cap["expected_operation"]
                && hash(&exp["kernel_sha256"])? == hash(&cap["binding"]["kernel_sha256"])?
                && cap["milestones"]["observation_received"] == true
                && cap["milestones"]["invalidated"].is_null(),
            "guest capture or identity mismatch"
        );
        orchestrator_storage::verify_capture_cleanup(&record)?;
        Ok(Self {
            root,
            attempt,
            run,
            terminal,
            loc,
            record,
            generation_uri,
        })
    }

    pub(super) fn observed(&self) -> Result<KlogHelloWorldProcessObservedV1> {
        let cap = &self.record["capture"];
        let milestones = &cap["milestones"];
        let exp = &self.record["expected_context"];
        let chunks = cap["chunks"].as_array().context("missing chunks")?;
        let hashes = cap["raw_chunk_sha256"]
            .as_array()
            .context("missing chunk hashes")?;
        ensure!(
            !chunks.is_empty()
                && chunks.len() == hashes.len()
                && chunks.len() <= 1024
                && cap["durable_chunk_count"] == chunks.len()
                && milestones["acknowledged_chunk_count"] == chunks.len(),
            "incomplete guest ACK"
        );
        let raw = self
            .run
            .join("klog2/initial-export")
            .join(hash(&cap["binding"]["export_identity_digest"])?);
        let mut observation = None;
        let mut event_seq = 0;
        let ack_limit = milestones["last_guest_ack_cursor"]
            .as_u64()
            .context("missing ACK cursor")?;
        let mut previous_cursor = 0;
        for (seq, (ack, digest)) in chunks.iter().zip(hashes).enumerate() {
            let sha = hash(digest)?;
            ensure!(
                ack["chunk_seq"] == seq
                    && ack["host_commit_seq"] == seq + 1
                    && ack["guest_ack_consumer_cursor"]
                        .as_u64()
                        .is_some_and(|cursor| { cursor > previous_cursor && cursor <= ack_limit }),
                "chunk ACK mismatch"
            );
            previous_cursor = ack["guest_ack_consumer_cursor"].as_u64().unwrap();
            let bytes = self.root.read_bound_parts(
                &raw.join(format!("chunk-{seq:020}-{sha}.klog")),
                ack["payload_len"]
                    .as_u64()
                    .context("missing chunk length")?,
                sha,
                abi::klog2::KLOG2_DEFAULT_CHUNK_SIZE as u64,
            )?;
            ensure!(
                hash(&ack["payload_digest"])?
                    == hex::encode(libos_common::trace::klog2::artifact_chunk_payload_digest(
                        &bytes
                    )),
                "chunk payload differs from guest ACK"
            );
            let events = crate::cmd::klog2::parse_single_runtime_chunk_events(&bytes)?;
            event_seq =
                crate::cmd::klog2::validate_runtime_chunk_event_sequence(&events, event_seq)?;
            for ev in events {
                ensure!(
                    ev.actor_id == abi::klog2::ActorId::DisplayOS as u32
                        && ev.producer_id == ev.actor_id
                        && ev.chunk_seq == seq as u64,
                    "different observation producer"
                );
                if ev.event_id == abi::klog2::KlogEventId::HelloWorldProcessObserved as u32 {
                    let value = crate::cmd::klog2::hello_world_observation_from_event(&ev)?;
                    ensure!(
                        observation.replace(value).is_none(),
                        "multiple completed observations"
                    );
                }
            }
        }
        ensure!(
            previous_cursor == ack_limit && milestones["last_producer_event_seq"] == event_seq,
            "incomplete process window"
        );
        let value = observation.context("missing completed observation")?;
        let output = &value.output[..value.output_len as usize];
        ensure!(
            value.exit_status == 0
                && cap["observation"]["pid"] == value.pid
                && hash(&exp["operation"]["image_digest"])? == hex::encode(value.image_digest.0)
                && hash(&cap["observation"]["observation_digest"])?
                    == hex::encode(value.output_digest.0)
                && cap["observation"]["output_hex"] == hex::encode(output),
            "different observed process"
        );
        Ok(value)
    }

    pub(super) fn evidence(&self) -> Value {
        let exp = &self.record["expected_context"];
        json!({
            "source_generation": self.generation_uri,
            "target_run_id": exp["run_id"],
            "kernel_sha256": exp["kernel_sha256"],
            "export_identity_digest": self.record["capture"]["binding"]["export_identity_digest"],
            "run": self.run, "capture_sha256": self.loc["capture_sha256"],
            "terminal": self.terminal, "terminal_sha256": self.loc["terminal_sha256"],
            "chunks": self.record["capture"]["durable_chunk_count"],
        })
    }

    pub(super) fn claim(&self) -> Result<Value> {
        self.claim_inner(None)
    }

    /// Two consumers may use one captured boot in the same development
    /// cycle. The episode stays single-cycle, and each claim is single-use.
    pub(super) fn claim_shared(&self, scope: &'static str) -> Result<Value> {
        ensure!(matches!(
            scope,
            "kernel-archive-exec" | "orchestrator-archive-exec"
        ));
        self.claim_inner(Some(scope))
    }

    fn claim_inner(&self, scope: Option<&str>) -> Result<Value> {
        self.claim_for_cycle(&std::env::var("KAGIROI_DEVELOPMENT_CYCLE_ID")?, scope)
    }

    fn claim_for_cycle(&self, cycle: &str, scope: Option<&str>) -> Result<Value> {
        use std::io::{ErrorKind, Write};

        ensure!(!cycle.is_empty(), "missing cycle");
        let owner = self.attempt.join("claimed-cycle");
        match fs::File::create_new(&owner) {
            Ok(mut claim) => claim.write_all(cycle.as_bytes())?,
            Err(error) if scope.is_some() && error.kind() == ErrorKind::AlreadyExists => {
                ensure!(
                    self.root.read_limited(&owner, 4096)? == cycle.as_bytes(),
                    "capture was claimed by another cycle"
                );
            }
            Err(error) => return Err(error.into()),
        }
        let mut evidence = self.evidence();
        if let Some(scope) = scope {
            fs::File::create_new(self.attempt.join(format!("claimed-{scope}")))?
                .write_all(cycle.as_bytes())?;
            evidence["scope"] = json!(scope);
        }
        evidence["cycle"] = json!(cycle);
        Ok(evidence)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_independent_capture_is_shared_only_once_per_requirement_in_its_cycle() {
        let temp = tempfile::tempdir().unwrap();
        let scratch = temp.path().canonicalize().unwrap();
        let witness = FixedHelloCapture {
            root: RootedDir::open(&scratch).unwrap(),
            attempt: scratch.clone(),
            run: scratch.join("guest"),
            terminal: scratch.join("terminal.json"),
            loc: Value::Null,
            generation_uri: "observed-generation".to_string(),
            record: Value::Null,
        };
        let kernel = Some("kernel-archive-exec");
        let orchestrator = Some("orchestrator-archive-exec");
        assert!(witness.claim_for_cycle("cycle-a", kernel).is_ok());
        assert!(witness.claim_for_cycle("cycle-b", orchestrator).is_err());
        assert!(witness.claim_for_cycle("cycle-a", orchestrator).is_ok());
        assert!(witness.claim_for_cycle("cycle-a", orchestrator).is_err());
        assert!(witness.claim_for_cycle("cycle-a", kernel).is_err());
        assert!(witness.claim_for_cycle("cycle-a", None).is_err());
    }
}
