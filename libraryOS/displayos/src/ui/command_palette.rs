#![allow(dead_code)]

pub const DISPLAYOS_UI_INTENT_V1_SCHEMA: &str = "kagiroi.displayos.ui_intent.v1";
pub const DISPLAYOS_COMMAND_PALETTE_V1_SCHEMA: &str = "kagiroi.displayos.command_palette.v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiIntentKind {
    InspectGoal,
    QueryReceipts,
    OpenDawnCockpit,
    RunDiagnostic,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiIntentEnvelopeV1 {
    pub schema: &'static str,
    pub intent_id: &'static str,
    pub kind: UiIntentKind,
    pub label: &'static str,
    pub capability_requirement: &'static str,
    pub effect_class: &'static str,
    pub authorization_mode: &'static str,
    pub scope: &'static str,
    pub evidence_root: &'static str,
    pub rollback_posture: &'static str,
    pub diagnostic_only: bool,
    pub direct_proof_authority: bool,
    pub screenshot_is_proof: bool,
    pub release_proof: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommandPaletteEntryV1 {
    pub accelerator: &'static str,
    pub title: &'static str,
    pub intent: UiIntentEnvelopeV1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiIntentReceiptV1 {
    pub schema: &'static str,
    pub intent_id: &'static str,
    pub capability_bound: bool,
    pub evidence_root_present: bool,
    pub rollback_posture_present: bool,
    pub diagnostic_only: bool,
    pub direct_proof_authority: bool,
    pub screenshot_is_proof: bool,
    pub release_proof: bool,
    pub acceptance_eligible: bool,
    pub blocking_reason: &'static str,
}

pub const COMMAND_PALETTE_ENTRIES: [CommandPaletteEntryV1; 4] = [
    CommandPaletteEntryV1 {
        accelerator: "g",
        title: "Goal",
        intent: UiIntentEnvelopeV1 {
            schema: DISPLAYOS_UI_INTENT_V1_SCHEMA,
            intent_id: "displayos.intent.inspect_goal",
            kind: UiIntentKind::InspectGoal,
            label: "inspect goal",
            capability_requirement: "cap.displayos.read.goal",
            effect_class: "read",
            authorization_mode: "operator_visible",
            scope: "docs/goal.md",
            evidence_root: "out/review/displayos-dawn2-visual-cockpit",
            rollback_posture: "read_only_no_rollback",
            diagnostic_only: true,
            direct_proof_authority: false,
            screenshot_is_proof: false,
            release_proof: false,
        },
    },
    CommandPaletteEntryV1 {
        accelerator: "r",
        title: "Receipts",
        intent: UiIntentEnvelopeV1 {
            schema: DISPLAYOS_UI_INTENT_V1_SCHEMA,
            intent_id: "displayos.intent.query_receipts",
            kind: UiIntentKind::QueryReceipts,
            label: "query receipts",
            capability_requirement: "cap.displayos.read.receipts",
            effect_class: "read",
            authorization_mode: "operator_visible",
            scope: "structured_visual_receipts",
            evidence_root: "out/review/displayos-dawn2-visual-cockpit",
            rollback_posture: "read_only_no_rollback",
            diagnostic_only: true,
            direct_proof_authority: false,
            screenshot_is_proof: false,
            release_proof: false,
        },
    },
    CommandPaletteEntryV1 {
        accelerator: "d",
        title: "Dawn",
        intent: UiIntentEnvelopeV1 {
            schema: DISPLAYOS_UI_INTENT_V1_SCHEMA,
            intent_id: "displayos.intent.open_dawn",
            kind: UiIntentKind::OpenDawnCockpit,
            label: "open dawn cockpit",
            capability_requirement: "cap.displayos.display.focus",
            effect_class: "display",
            authorization_mode: "operator_visible",
            scope: "displayos.dawn",
            evidence_root: "out/review/displayos-dawn2-visual-cockpit",
            rollback_posture: "focus_restore_anchor",
            diagnostic_only: true,
            direct_proof_authority: false,
            screenshot_is_proof: false,
            release_proof: false,
        },
    },
    CommandPaletteEntryV1 {
        accelerator: "x",
        title: "Diag",
        intent: UiIntentEnvelopeV1 {
            schema: DISPLAYOS_UI_INTENT_V1_SCHEMA,
            intent_id: "displayos.intent.run_diagnostic",
            kind: UiIntentKind::RunDiagnostic,
            label: "run diagnostic",
            capability_requirement: "cap.displayos.diagnostic.read",
            effect_class: "read",
            authorization_mode: "operator_visible",
            scope: "diagnostic_fallback_only",
            evidence_root: "out/review/displayos-dawn2-visual-cockpit",
            rollback_posture: "read_only_no_rollback",
            diagnostic_only: true,
            direct_proof_authority: false,
            screenshot_is_proof: false,
            release_proof: false,
        },
    },
];

pub const fn command_palette_entries() -> &'static [CommandPaletteEntryV1; 4] {
    &COMMAND_PALETTE_ENTRIES
}

pub fn ui_intent_receipt(intent: &UiIntentEnvelopeV1) -> UiIntentReceiptV1 {
    let schema_ok = intent.schema == DISPLAYOS_UI_INTENT_V1_SCHEMA;
    let capability_bound = !intent.capability_requirement.is_empty();
    let evidence_root_present = !intent.evidence_root.is_empty();
    let rollback_posture_present = !intent.rollback_posture.is_empty();
    let authorization_visible = intent.authorization_mode != "implicit";
    let accepted = schema_ok
        && !intent.intent_id.is_empty()
        && capability_bound
        && evidence_root_present
        && rollback_posture_present
        && authorization_visible
        && intent.diagnostic_only
        && !intent.direct_proof_authority
        && !intent.screenshot_is_proof
        && !intent.release_proof;
    let blocking_reason = if accepted {
        "not_applicable"
    } else if !schema_ok {
        "UI_INTENT_SCHEMA_MISMATCH"
    } else if intent.intent_id.is_empty() {
        "UI_INTENT_ID_MISSING"
    } else if !capability_bound {
        "UI_INTENT_CAPABILITY_MISSING"
    } else if !evidence_root_present {
        "UI_INTENT_EVIDENCE_ROOT_MISSING"
    } else if !rollback_posture_present {
        "UI_INTENT_ROLLBACK_POSTURE_MISSING"
    } else if !authorization_visible {
        "UI_INTENT_AUTHORIZATION_IMPLICIT"
    } else if !intent.diagnostic_only {
        "UI_INTENT_NOT_DIAGNOSTIC_ONLY"
    } else if intent.direct_proof_authority {
        "UI_INTENT_DIRECT_PROOF_AUTHORITY_FORBIDDEN"
    } else if intent.screenshot_is_proof {
        "UI_INTENT_SCREENSHOT_PROOF_FORBIDDEN"
    } else {
        "UI_INTENT_RELEASE_PROOF_OVERCLAIM"
    };
    UiIntentReceiptV1 {
        schema: DISPLAYOS_UI_INTENT_V1_SCHEMA,
        intent_id: intent.intent_id,
        capability_bound,
        evidence_root_present,
        rollback_posture_present,
        diagnostic_only: intent.diagnostic_only,
        direct_proof_authority: intent.direct_proof_authority,
        screenshot_is_proof: false,
        release_proof: intent.release_proof,
        acceptance_eligible: accepted,
        blocking_reason,
    }
}

pub fn command_palette_receipts_all_valid(entries: &[CommandPaletteEntryV1]) -> bool {
    if entries.is_empty() {
        return false;
    }
    entries
        .iter()
        .all(|entry| ui_intent_receipt(&entry.intent).acceptance_eligible)
}
