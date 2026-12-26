//! Structured fixed-workload runtime binding. The original projection and
//! same-source xtask producer are checked by the flight separately. These
//! retained receipts remain diagnostic; they never grant release acceptance.
use super::qemu_profile::{self, Selection};
use crate::{
    fsio, hostproc,
    protected_assets::{Asset, Reader},
    protected_data as data,
};
use serde_json::{Value, json};
use std::{io, path::Path};

fn invalid() -> io::Error {
    data::invalid("native_qemu_runtime_or_cleanup_incomplete")
}
fn trues(value: &Value, keys: &[&str]) -> bool {
    keys.iter().all(|k| value[*k] == true)
}
fn falses(value: &Value, keys: &[&str]) -> bool {
    keys.iter().all(|k| value[*k] == false)
}
const PROOF: &[&str] = &["acceptance_eligible", "release_proof", "direct_merge"];

fn validate_receipt(
    selection: Selection,
    receipt: &Value,
    prejoin: &Value,
    action: &str,
) -> io::Result<()> {
    if receipt["schema"] != "kagiroi.mac_graphics.guest_terminal.v1"
        || receipt["contract"] != selection.contract()
        || receipt["source_generation"] != prejoin["source_generation"]
        || receipt["action_id"] != action
        || receipt["manifest_sha256"] != prejoin["manifest_sha256"]
        || !trues(
            receipt,
            &[
                "actual_guest_started",
                "qemu_executable_final_fence",
                "child_terminal_observed",
                "child_custody_finished",
                "serial_reader_joined",
            ],
        )
        || !receipt["capture_error"].is_null()
        || !receipt["termination_error"].is_null()
        || !receipt["ram_cleanup_error"].is_null()
        || !trues(
            &receipt["ram_cleanup"],
            &[
                "reader_worker_joined",
                "qemu_terminal_observed",
                "retained_ram_unlinked",
            ],
        )
        || !falses(receipt, PROOF)
    {
        return Err(invalid());
    }
    let capture = &receipt["capture"];
    let program = &capture["shared_program"];
    let binding = &capture["stream"]["binding"];
    if program["schema"] != "kagiroi.dawn_scanout_sequence.v1"
        || program["script_sha256"] != SHARED_PROGRAM_SHA256
        || program["binding"]["qemu_pid"] != capture["process_id"]
        || program["binding"]["qemu_pid"] != binding["qemu_process_id"]
        || !["kernel_sha256", "endpoint_binding_digest"]
            .iter()
            .all(|k| {
                program["binding"][*k] == binding[*k]
                    && data::hex64(binding[*k].as_str().unwrap_or(""))
            })
        || !data::hex64(
            program["binding"]["process_start_identity_digest"]
                .as_str()
                .unwrap_or(""),
        )
        || program["binding"]["process_start_identity_digest"]
            != binding["qemu_process_start_identity_digest"]
        || !falses(program, PROOF)
        || capture["presentable_surface_audit"]["verdict"] != "pass"
        || !shared_page_scanout(&capture["stream"], selection.display())
    {
        return Err(invalid());
    }
    let witness = &capture["stream"]["witness"];
    let Some(blit) = witness["blit_fence"].as_u64().filter(|n| *n > 0) else {
        return Err(invalid());
    };
    if capture["schema"] != "kagiroi.dawn.virgl_scanout.v2"
        || capture["source_generation"] != prejoin["source_generation"]
        || capture["action_id"] != action
        || capture["manifest_sha256"] != prejoin["manifest_sha256"]
        || receipt["process_id"].as_u64().is_none_or(|pid| pid <= 1)
        || capture["process_id"] != receipt["process_id"]
        || receipt["process_start_identity"]
            .as_str()
            .is_none_or(str::is_empty)
        || capture["process_start_identity"] != receipt["process_start_identity"]
        || capture["stream"]["schema"] != "kagiroi.dawn.composition_readback.v2"
        || witness["generation"].as_u64().is_none_or(|v| v == 0)
        || witness["readback_fence"].as_u64().is_none_or(|v| v <= blit)
        || witness["surface_width"] != selection.display().width
        || witness["surface_height"] != selection.display().height
        || capture["verified_scanout_pixels"] != selection.display().pixels()
        || !dawn_frames_match_scanout(capture)
        || !data::digest(&witness["texture_sha256"])
        || !data::digest(&capture["ppm_sha256"])
        || capture["stream"]["consumed_chunks"]
            .as_u64()
            .is_none_or(|v| v == 0 || v > 1024)
        || !falses(capture, PROOF)
        || !falses(&capture["stream"], PROOF)
    {
        return Err(invalid());
    }
    Ok(())
}

/// The one input program the capture runs in the guest, by content.
const SHARED_PROGRAM_SHA256: &str =
    "826488e0660f63d387339430459a5dd266babca4b4844392a6099be812a9f66d";

fn shared_page_scanout(stream: &Value, display: qemu_profile::Display) -> bool {
    let (Some(rows), Some(pixels), Some(surfaces)) = (
        stream["shared_pages"].as_array(),
        stream["window_comparisons"].as_array(),
        stream["surface_scanouts"].as_array(),
    ) else {
        return false;
    };
    let same = |a: &Value, b: &Value, keys: &[&str]| {
        keys.iter().all(|k| !a[*k].is_null() && a[*k] == b[*k])
    };
    let frame = ["generation", "ordinal", "readback_fence", "gpu_sha256"];
    rows.iter().all(|r| {
        let ordered = ["attach", "transfer", "detach", "readback_fence", "flush"];
        ordered
            .iter()
            .try_fold(0u64, |prior, k| r[*k].as_u64().filter(|n| *n > prior))
            .is_some()
            && [
                "generation",
                "session",
                "client",
                "surface",
                "buffer",
                "commit",
                "mapping_generation",
                "domain",
                "segments",
                "bytes",
                "width",
                "height",
            ]
            .iter()
            .all(|k| r[*k].as_u64().is_some_and(|v| v > 0))
            && matches!(r["kind"].as_u64(), Some(1 | 2))
            && r["width"]
                .as_u64()
                .and_then(|w| w.checked_mul(r["height"].as_u64()?))
                .and_then(|n| n.checked_mul(4))
                .is_some_and(|n| n <= r["bytes"].as_u64().unwrap())
            && r["gpu_sha256"].as_str().is_some_and(data::hex64)
            && pixels.iter().any(|p| {
                same(r, p, &frame)
                    && p["flat_max"] == 0
                    && p["edge_max"].as_u64().is_some_and(|n| n <= 1)
                    && p["touched"].as_u64().is_some_and(|n| n > 0)
                    && p["pixels"] == display.pixels()
            })
    }) && rows.iter().any(|w| {
        w["kind"] == 1
            && surfaces.iter().any(|s| {
                same(w, s, &frame)
                    && same(
                        w,
                        s,
                        &["session", "client", "surface", "buffer", "commit", "flush"],
                    )
            })
            && rows.iter().any(|c| {
                c["kind"] == 2
                    && same(w, c, &["generation", "domain", "session", "client"])
                    && w["surface"] != c["surface"]
                    && w["buffer"] != c["buffer"]
            })
    })
}

fn dawn_frames_match_scanout(capture: &Value) -> bool {
    let Some(frames) = capture["stream"]["frames"].as_array() else {
        return false;
    };
    let Some(mut previous) = capture["stream"]["witness"]["readback_fence"].as_u64() else {
        return false;
    };
    if !(3..=8).contains(&frames.len()) || !data::digest(&capture["rgb_sha256"]) {
        return false;
    }
    let mut matched = false;
    for (i, frame) in frames.iter().enumerate() {
        let [Some(bg), Some(ui), Some(read), Some(flush)] =
            ["background_draw", "ui_draw", "readback", "flush"].map(|k| frame[k].as_u64())
        else {
            return false;
        };
        if frame["ordinal"] != (i + 1) as u64
            || !(previous < bg && bg < ui && ui < read && read < flush)
            || !data::digest(&frame["output_rgb_sha256"])
        {
            return false;
        }
        if frame["ordinal"] == capture["matched_frame"]
            && frame["output_rgb_sha256"] == capture["rgb_sha256"]
        {
            matched = true;
        }
        previous = flush;
    }
    matched
}

pub struct Runtime {
    records: Vec<Asset>,
    joined: Value,
}
impl Runtime {
    pub fn open(
        selection: Selection,
        prejoin: &Value,
        source: &str,
        action: &str,
        reader: &mut Reader,
        deadline: u64,
    ) -> io::Result<Self> {
        qemu_profile::validate_prejoin(selection, prejoin, source)?;
        if !action.strip_prefix("sha256:").is_some_and(data::hex64) {
            return Err(invalid());
        }
        let root = Path::new(prejoin["evidence_root"].as_str().ok_or_else(invalid)?);
        let record = reader.read(&root.join("guest-terminal.json"), 16 << 20, true, deadline)?;
        let receipt = record.json()?;
        validate_receipt(selection, &receipt, prejoin, action)?;
        let mut joined = prejoin.clone();
        joined["runtime_receipt_joined"] = json!(true);
        joined["runtime_terminal_digest"] = json!(record.digest());
        let mut bytes = format!("{}.runtime\0", selection.contract()).into_bytes();
        bytes.extend_from_slice(fsio::canonical_json(&receipt).as_bytes());
        joined["runtime_terminal_shape_digest"] = json!(fsio::sha256_label(&bytes));
        joined["runtime_action_id"] = json!(action);
        joined["cleanup_complete"] = json!(true);
        joined["terminal_binding_digest"] = json!(selection.digest(&joined, true));
        qemu_profile::validate_terminal(selection, &joined, prejoin, source)?;
        let capture = &receipt["capture"];
        let sample = capture["sample"]
            .as_u64()
            .filter(|n| *n < 12)
            .ok_or_else(invalid)?;
        let report = reader.read(&root.join("dawn-scanout.json"), 1 << 20, true, deadline)?;
        let ppm = reader.read(
            &root.join(format!("dawn-scanout-{sample:02}.ppm")),
            selection.display().ppm_bytes_limit(),
            false,
            deadline,
        )?;
        if report.json()? != *capture || capture["ppm_sha256"].as_str() != Some(ppm.digest()) {
            return Err(invalid());
        }
        let records = vec![record, report, ppm];
        let runtime = Self { records, joined };
        runtime.unchanged(deadline)?;
        Ok(runtime)
    }
    pub fn value(&self) -> &Value {
        &self.joined
    }
    /// Native supervision freezes the original runtime file identities as
    /// well as their public digests.
    pub fn bindings(&self) -> Vec<Value> {
        self.records.iter().map(Asset::binding).collect()
    }
    pub fn unchanged(&self, deadline: u64) -> io::Result<()> {
        for record in &self.records {
            record.unchanged(deadline)?;
        }
        self.metadata_unchanged(deadline)
    }
    pub fn metadata_unchanged(&self, deadline: u64) -> io::Result<()> {
        if hostproc::monotonic_ms() >= deadline
            || self.records.iter().any(|v| !v.metadata_unchanged())
        {
            return Err(invalid());
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests;
