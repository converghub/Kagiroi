//! DevelopmentCycleV1 timing SLOs: the split of a cycle's time into
//! preparation (broker request acceptance to the gate executor's first gate
//! start), first feedback after gate start (to the first impacted semantic
//! gate's terminal; it may include gate compiles and earlier gates) and the
//! total to SLO evaluation, and the bound history of earlier cycles.

use super::*;

// Pure values and verdicts live in the dependency-light core.
pub(super) use autogenesis_core::cycle_json_contract::*;

#[cfg(test)]
thread_local! {
    /// Fixed clocks for tests on this thread; the host clocks otherwise.
    pub(super) static TEST_CLOCKS: std::cell::Cell<Option<TimingClocks>> =
        const { std::cell::Cell::new(None) };
}

pub(super) fn observe_timing_clocks(cycle_entry_ms: Option<u64>) -> TimingClocks {
    #[cfg(test)]
    if let Some(clocks) = TEST_CLOCKS.with(std::cell::Cell::get) {
        return clocks;
    }
    TimingClocks {
        request_accepted_ms: env::var("KAGIROI_BUILD_BROKER_REQUEST_STARTED_MONOTONIC_MS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok()),
        cycle_entry_ms,
        completion_ms: cycle_host_monotonic_ms(),
    }
}

/// The first feedback after gate start that a bound history sample's own
/// published snapshot recorded, read through the snapshot manifest the sample
/// is bound to. A snapshot that recorded only the request clock yields `None`;
/// it is never converted.
pub(super) fn bound_history_first_feedback_record(sample: &Value) -> Option<Value> {
    let workspace_root = crate::env::env_utils::workspace_root()
        .canonicalize()
        .ok()?;
    bound_history_first_feedback_record_in(&workspace_root, sample)
}

pub(super) fn bound_history_first_feedback_record_in(
    workspace_root: &Path,
    sample: &Value,
) -> Option<Value> {
    let manifest = sample
        .get("snapshot_manifest")
        .and_then(|reference| bound_history_artifact(workspace_root, reference, false))?;
    let snapshot_dir = manifest.absolute_path.parent()?;
    let expected = manifest
        .value
        .get("files")
        .and_then(Value::as_array)?
        .iter()
        .find(|file| {
            file.get("path").and_then(Value::as_str) == Some("development-cycle-slo.json")
        })?
        .get("sha256")
        .and_then(Value::as_str)?
        .to_string();
    let bytes = stable_history_file(
        &snapshot_dir.join("development-cycle-slo.json"),
        workspace_root,
        false,
    )?;
    if hex::encode(Sha256::digest(&bytes)) != expected {
        return None;
    }
    let slo = serde_json::from_slice::<Value>(&bytes).ok()?;
    if slo.get("cycle_id") != sample.get("cycle_id")
        || slo.get("source_generation") != sample.get("source_generation")
        || slo
            .pointer("/impacted_test_feedback/measured_clock")
            .and_then(Value::as_str)
            != Some(FIRST_FEEDBACK_CLOCK)
    {
        return None;
    }
    let first_feedback = slo
        .pointer("/impacted_test_feedback/current_cycle_ms")
        .and_then(Value::as_u64)?;
    Some(json!({
        "cycle_id": sample.get("cycle_id"),
        "impacted_feedback_applicable": sample.get("impacted_feedback_applicable"),
        "impacted_feedback_route_digest": sample.get("impacted_feedback_route_digest"),
        "first_feedback_after_gate_start_ms": first_feedback,
    }))
}

/// The bound history of the canonical root: every valid terminal-bound
/// sample, and the first feedback records their snapshots carry.
pub(super) struct BoundHistory {
    pub(super) samples: Vec<Value>,
    pub(super) first_feedback: Vec<Value>,
    pub(super) observation: Value,
}

pub(super) fn load_bound_history(history_dir: &Path) -> Result<BoundHistory> {
    let history_started = Instant::now();
    let mut samples = Vec::new();
    let mut first_feedback = Vec::new();
    let mut candidate_count = 0u64;
    let mut candidate_size_bytes = 0u64;
    let mut parse_success_count = 0u64;
    let mut validation_wall_us = 0u64;
    let mut first_feedback_unavailable_count = 0u64;
    if history_dir.is_dir() {
        for entry in
            fs::read_dir(history_dir).with_context(|| format!("read {}", history_dir.display()))?
        {
            let Ok(entry) = entry else { continue };
            candidate_count = candidate_count.saturating_add(1);
            let path = entry.path();
            candidate_size_bytes = candidate_size_bytes
                .saturating_add(fs::metadata(&path).map(|m| m.len()).unwrap_or(0));
            let Ok(value) = read_json(&path) else {
                continue;
            };
            parse_success_count = parse_success_count.saturating_add(1);
            let validation_started = Instant::now();
            let valid = bound_history_sample_valid(&value);
            let first_feedback_record = valid
                .then(|| bound_history_first_feedback_record(&value))
                .flatten();
            validation_wall_us = validation_wall_us.saturating_add(elapsed_us(validation_started));
            if valid {
                match first_feedback_record {
                    Some(record) => first_feedback.push(record),
                    None => {
                        first_feedback_unavailable_count =
                            first_feedback_unavailable_count.saturating_add(1)
                    }
                }
                samples.push(value);
            }
        }
    }
    let observation = json!({
        "scope": "history_directory_candidates_and_bound_validation",
        "candidate_count": candidate_count,
        "candidate_path_size_observed_bytes": candidate_size_bytes,
        "byte_count_source": "post_enumeration_path_metadata",
        "exact_bytes_claim": false,
        "parse_success_count": parse_success_count,
        "valid_count": samples.len(),
        "first_feedback_record_count": first_feedback.len(),
        "first_feedback_unavailable_count": first_feedback_unavailable_count,
        "first_feedback_source": "bound snapshot development-cycle-slo.json measured from the first gate start",
        "validation_wall_us": validation_wall_us,
        "total_wall_us": elapsed_us(history_started),
        "transitive_artifact_bytes_in_candidate_size": false,
        "acceptance_eligible": false,
        "release_proof": false,
    });
    Ok(BoundHistory {
        samples,
        first_feedback,
        observation,
    })
}

#[cfg(test)]
#[path = "development_cycle_slo_tests.rs"]
mod tests;
