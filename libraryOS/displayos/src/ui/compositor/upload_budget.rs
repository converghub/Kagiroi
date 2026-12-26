#![allow(dead_code)]

use spin::Mutex;

pub const TILE_DAMAGE_BUDGET_RECEIPT_SCHEMA_V1: &str =
    "kagiroi.displayos.tile_damage_budget_receipt.v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileDamageBudgetInputV1 {
    pub dirty_tile_count: u32,
    pub rect_count: u32,
    pub merged_rect_count: u32,
    pub uploaded_bytes: u64,
    pub full_frame_bytes: u64,
    pub budget_bytes: u64,
    pub upload_class: &'static str,
    pub coalesced_damage: bool,
    pub invalidated: bool,
    pub dropped: bool,
    pub screenshot_only_claim: bool,
    pub release_proof: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileDamageBudgetReceiptV1 {
    pub schema: &'static str,
    pub dirty_tile_count: u32,
    pub rect_count: u32,
    pub merged_rect_count: u32,
    pub uploaded_bytes: u64,
    pub full_frame_bytes: u64,
    pub budget_bytes: u64,
    pub coverage_pct: u32,
    pub upload_class: &'static str,
    pub coalesced_damage: bool,
    pub invalidated: bool,
    pub dropped: bool,
    pub degraded_reason: &'static str,
    pub screenshot_is_proof: bool,
    pub release_proof: bool,
    pub acceptance_eligible: bool,
    pub blocking_reason: &'static str,
}

const EMPTY_RECEIPT: TileDamageBudgetReceiptV1 = TileDamageBudgetReceiptV1 {
    schema: TILE_DAMAGE_BUDGET_RECEIPT_SCHEMA_V1,
    dirty_tile_count: 0,
    rect_count: 0,
    merged_rect_count: 0,
    uploaded_bytes: 0,
    full_frame_bytes: 0,
    budget_bytes: 0,
    coverage_pct: 0,
    upload_class: "pending",
    coalesced_damage: false,
    invalidated: false,
    dropped: false,
    degraded_reason: "present_summary_pending",
    screenshot_is_proof: false,
    release_proof: false,
    acceptance_eligible: false,
    blocking_reason: "TILE_DAMAGE_PRESENT_SUMMARY_PENDING",
};

static LAST_RECEIPT: Mutex<TileDamageBudgetReceiptV1> = Mutex::new(EMPTY_RECEIPT);

fn coverage_pct(uploaded_bytes: u64, full_frame_bytes: u64) -> u32 {
    if full_frame_bytes == 0 {
        return 0;
    }
    uploaded_bytes
        .saturating_mul(100)
        .saturating_div(full_frame_bytes)
        .min(100) as u32
}

pub fn tile_damage_budget_receipt(input: TileDamageBudgetInputV1) -> TileDamageBudgetReceiptV1 {
    let full_ok = input.full_frame_bytes > 0;
    let budget_ok = input.budget_bytes > 0;
    let upload_ok = input.uploaded_bytes <= input.budget_bytes;
    let rects_ok = input.rect_count > 0 && input.merged_rect_count > 0;
    let class_ok = !input.upload_class.is_empty();
    let accepted = full_ok
        && budget_ok
        && upload_ok
        && rects_ok
        && class_ok
        && !input.invalidated
        && !input.dropped
        && !input.screenshot_only_claim
        && !input.release_proof;
    let degraded_reason = if !full_ok {
        "full_frame_bytes_pending"
    } else if !budget_ok {
        "upload_budget_pending"
    } else if !rects_ok {
        "damage_rects_pending"
    } else {
        "not_applicable"
    };
    let blocking_reason = if accepted {
        "not_applicable"
    } else if !full_ok {
        "TILE_DAMAGE_FULL_FRAME_BYTES_MISSING"
    } else if !budget_ok {
        "TILE_DAMAGE_BUDGET_MISSING"
    } else if !upload_ok {
        "TILE_DAMAGE_UPLOAD_BUDGET_EXCEEDED"
    } else if !rects_ok {
        "TILE_DAMAGE_RECTS_MISSING"
    } else if !class_ok {
        "TILE_DAMAGE_UPLOAD_CLASS_MISSING"
    } else if input.invalidated {
        "TILE_DAMAGE_INVALIDATED"
    } else if input.dropped {
        "TILE_DAMAGE_DROPPED"
    } else if input.screenshot_only_claim {
        "TILE_DAMAGE_SCREENSHOT_ONLY"
    } else {
        "TILE_DAMAGE_RELEASE_PROOF_OVERCLAIM"
    };
    TileDamageBudgetReceiptV1 {
        schema: TILE_DAMAGE_BUDGET_RECEIPT_SCHEMA_V1,
        dirty_tile_count: input.dirty_tile_count,
        rect_count: input.rect_count,
        merged_rect_count: input.merged_rect_count,
        uploaded_bytes: input.uploaded_bytes,
        full_frame_bytes: input.full_frame_bytes,
        budget_bytes: input.budget_bytes,
        coverage_pct: coverage_pct(input.uploaded_bytes, input.full_frame_bytes),
        upload_class: input.upload_class,
        coalesced_damage: input.coalesced_damage,
        invalidated: input.invalidated,
        dropped: input.dropped,
        degraded_reason,
        screenshot_is_proof: false,
        release_proof: input.release_proof,
        acceptance_eligible: accepted,
        blocking_reason,
    }
}

pub fn record_present_summary(
    avg_bytes: u64,
    avg_rects: u64,
    full_frame_bytes: u64,
) -> TileDamageBudgetReceiptV1 {
    let cursor_budget = full_frame_bytes.saturating_div(32).max(1);
    let focused_budget = full_frame_bytes.saturating_div(4).max(1);
    let dawn_large_partial_budget = full_frame_bytes.saturating_mul(3).saturating_div(5).max(1);
    let rects = avg_rects.min(u32::MAX as u64) as u32;
    let class = if avg_bytes <= cursor_budget {
        "cursor_or_telemetry"
    } else if avg_bytes <= focused_budget {
        "focused_or_dawn"
    } else if avg_bytes <= dawn_large_partial_budget {
        "dawn_large_partial"
    } else {
        "background_or_full"
    };
    let budget_bytes = match class {
        "cursor_or_telemetry" => cursor_budget,
        "focused_or_dawn" => focused_budget,
        "dawn_large_partial" => dawn_large_partial_budget,
        _ => focused_budget,
    };
    let receipt = tile_damage_budget_receipt(TileDamageBudgetInputV1 {
        dirty_tile_count: rects,
        rect_count: rects,
        merged_rect_count: rects,
        uploaded_bytes: avg_bytes,
        full_frame_bytes,
        budget_bytes,
        upload_class: class,
        coalesced_damage: avg_rects > 1,
        invalidated: false,
        dropped: false,
        screenshot_only_claim: false,
        release_proof: false,
    });
    *LAST_RECEIPT.lock() = receipt;
    receipt
}

pub fn last_tile_damage_budget_receipt() -> TileDamageBudgetReceiptV1 {
    *LAST_RECEIPT.lock()
}
