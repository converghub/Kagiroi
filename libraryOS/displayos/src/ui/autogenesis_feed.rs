#![allow(dead_code)]

use sha2::{Digest, Sha256};

pub const AUTOGENESIS_DISPLAYOS_FEED_SCHEMA_V1: &str =
    "kagiroi.displayos.autogenesis_feed_receipt.v1";
pub const AUTOGENESIS_DISPLAYOS_FEED_DIGEST_SCHEMA_V1: &str =
    "kagiroi.displayos.autogenesis_feed_digest.v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutogenesisDisplayFeedInputV1<'a> {
    pub current_goal_id: &'a str,
    pub progress_done: u16,
    pub progress_total: u16,
    pub autopilot_stage_label: &'a str,
    pub stage_receipt_digest: &'a str,
    pub primary_blocker: &'a str,
    pub target_health: &'a str,
    pub candidate_id: &'a str,
    pub receipt_count: u16,
    pub release_boundary_parked: bool,
    pub dashboard_digest: &'a str,
    pub screenshot_only_claim: bool,
    pub release_proof: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutogenesisDisplayFeedReceiptV1<'a> {
    pub schema: &'static str,
    pub current_goal_id: &'a str,
    pub progress_done: u16,
    pub progress_total: u16,
    pub autopilot_stage_label: &'a str,
    pub stage_receipt_digest: &'a str,
    pub primary_blocker: &'a str,
    pub target_health: &'a str,
    pub candidate_id: &'a str,
    pub receipt_count: u16,
    pub release_boundary_parked: bool,
    pub dashboard_digest: &'a str,
    pub feed_digest: [u8; 32],
    pub stage_receipt_digest_bound: bool,
    pub dashboard_digest_bound: bool,
    pub feed_digest_bound: bool,
    pub screenshot_is_proof: bool,
    pub acceptance_eligible: bool,
    pub release_proof: bool,
    pub blocking_reason: &'static str,
}

pub fn autogenesis_display_feed_receipt(
    input: AutogenesisDisplayFeedInputV1<'_>,
) -> AutogenesisDisplayFeedReceiptV1<'_> {
    let dashboard_digest_bound = digest_ref_valid(input.dashboard_digest);
    let stage_receipt_digest_bound = digest_ref_valid(input.stage_receipt_digest);
    let feed_digest = feed_digest(&input);
    let feed_digest_bound = feed_digest != [0; 32];
    let progress_valid = input.progress_total > 0 && input.progress_done <= input.progress_total;
    let accepted = !input.current_goal_id.is_empty()
        && progress_valid
        && autopilot_stage_label_valid(input.autopilot_stage_label)
        && stage_receipt_digest_bound
        && !input.primary_blocker.is_empty()
        && !input.target_health.is_empty()
        && !input.candidate_id.is_empty()
        && input.receipt_count > 0
        && input.release_boundary_parked
        && dashboard_digest_bound
        && feed_digest_bound
        && !input.screenshot_only_claim
        && !input.release_proof;
    let blocking_reason = if accepted {
        "not_applicable"
    } else if input.current_goal_id.is_empty() {
        "AUTOGENESIS_FEED_GOAL_MISSING"
    } else if !progress_valid {
        "AUTOGENESIS_FEED_PROGRESS_INVALID"
    } else if !autopilot_stage_label_valid(input.autopilot_stage_label) {
        "AUTOGENESIS_FEED_AUTOPILOT_STAGE_MISSING"
    } else if !stage_receipt_digest_bound {
        "AUTOGENESIS_FEED_STAGE_RECEIPT_DIGEST_MISSING"
    } else if input.primary_blocker.is_empty() {
        "AUTOGENESIS_FEED_BLOCKER_MISSING"
    } else if input.target_health.is_empty() {
        "AUTOGENESIS_FEED_TARGET_HEALTH_MISSING"
    } else if input.candidate_id.is_empty() {
        "AUTOGENESIS_FEED_CANDIDATE_MISSING"
    } else if input.receipt_count == 0 {
        "AUTOGENESIS_FEED_RECEIPTS_MISSING"
    } else if !input.release_boundary_parked {
        "AUTOGENESIS_FEED_RELEASE_BOUNDARY_MISSING"
    } else if !dashboard_digest_bound {
        "AUTOGENESIS_FEED_DASHBOARD_DIGEST_MISSING"
    } else if input.screenshot_only_claim {
        "AUTOGENESIS_FEED_SCREENSHOT_ONLY"
    } else if input.release_proof {
        "AUTOGENESIS_FEED_RELEASE_PROOF_OVERCLAIM"
    } else {
        "AUTOGENESIS_FEED_RECEIPT_INVALID"
    };
    AutogenesisDisplayFeedReceiptV1 {
        schema: AUTOGENESIS_DISPLAYOS_FEED_SCHEMA_V1,
        current_goal_id: input.current_goal_id,
        progress_done: input.progress_done,
        progress_total: input.progress_total,
        autopilot_stage_label: input.autopilot_stage_label,
        stage_receipt_digest: input.stage_receipt_digest,
        primary_blocker: input.primary_blocker,
        target_health: input.target_health,
        candidate_id: input.candidate_id,
        receipt_count: input.receipt_count,
        release_boundary_parked: input.release_boundary_parked,
        dashboard_digest: input.dashboard_digest,
        feed_digest,
        stage_receipt_digest_bound,
        dashboard_digest_bound,
        feed_digest_bound,
        screenshot_is_proof: false,
        acceptance_eligible: accepted,
        release_proof: false,
        blocking_reason,
    }
}

pub fn dawn_autogenesis_feed_receipt_snapshot() -> AutogenesisDisplayFeedReceiptV1<'static> {
    autogenesis_display_feed_receipt(AutogenesisDisplayFeedInputV1 {
        current_goal_id: "GOAL-KAGIROI-GOAL-TO-LIVE-AUTOPILOT-V1",
        progress_done: 11,
        progress_total: 13,
        autopilot_stage_label: "AUTO goal",
        stage_receipt_digest: "sha256:5ac461508105f978d63cd52361bb6172f98efe95ee8a26c08b0bd5e07d8f20fb",
        primary_blocker: "closeout_gates_remaining",
        target_health: "live",
        candidate_id: "dawn2-p3-rendergraph",
        receipt_count: 5,
        release_boundary_parked: true,
        dashboard_digest: "sha256:2f3bf7c5ed8e0bc83e606cd537f88ad4b6e10ba58612e6c8762d82a24af0d1d9",
        screenshot_only_claim: false,
        release_proof: false,
    })
}

pub fn digest_hex_prefix(digest: &[u8; 32]) -> u32 {
    u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]])
}

fn feed_digest(input: &AutogenesisDisplayFeedInputV1<'_>) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(AUTOGENESIS_DISPLAYOS_FEED_DIGEST_SCHEMA_V1.as_bytes());
    hasher.update([0]);
    hasher.update(input.current_goal_id.as_bytes());
    hasher.update(input.progress_done.to_le_bytes());
    hasher.update(input.progress_total.to_le_bytes());
    hasher.update(input.autopilot_stage_label.as_bytes());
    hasher.update([0]);
    hasher.update(input.stage_receipt_digest.as_bytes());
    hasher.update([0]);
    hasher.update(input.primary_blocker.as_bytes());
    hasher.update([0]);
    hasher.update(input.target_health.as_bytes());
    hasher.update([0]);
    hasher.update(input.candidate_id.as_bytes());
    hasher.update(input.receipt_count.to_le_bytes());
    hasher.update([input.release_boundary_parked as u8]);
    hasher.update(input.dashboard_digest.as_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 32];
    bytes.copy_from_slice(&digest[..]);
    bytes
}

fn digest_ref_valid(value: &str) -> bool {
    let digest = value.strip_prefix("sha256:").unwrap_or(value);
    digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn autopilot_stage_label_valid(value: &str) -> bool {
    matches!(
        value,
        "AUTO goal"
            | "AUTO pre"
            | "AUTO tgt"
            | "AUTO base"
            | "AUTO obs"
            | "AUTO hot"
            | "AUTO test"
            | "AUTO blk"
            | "AUTO keep"
    )
}
