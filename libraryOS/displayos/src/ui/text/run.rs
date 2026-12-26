use super::atlas::TextSize;
use super::metrics::measure_ascii_run;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextRunInputV1<'a> {
    pub text: &'a str,
    pub size: TextSize,
    pub tabular_digits: bool,
    pub proof_icon_bound: bool,
    pub screenshot_only_claim: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextRunReceiptV1 {
    pub chars: u16,
    pub width_px: u16,
    pub line_height_px: u8,
    pub tabular_digits: bool,
    pub proof_icon_bound: bool,
    pub screenshot_is_proof: bool,
    pub acceptance_eligible: bool,
    pub blocking_reason: &'static str,
}

pub fn text_run_receipt(input: TextRunInputV1<'_>) -> TextRunReceiptV1 {
    let metrics = measure_ascii_run(input.text, input.size);
    let accepted = metrics.chars > 0 && !input.screenshot_only_claim;
    let blocking_reason = if accepted {
        "not_applicable"
    } else if metrics.chars == 0 {
        "TEXT_RUN_EMPTY_OR_NON_ASCII"
    } else {
        "TEXT_RUN_SCREENSHOT_ONLY"
    };
    TextRunReceiptV1 {
        chars: metrics.chars,
        width_px: metrics.width_px,
        line_height_px: metrics.line_height_px,
        tabular_digits: input.tabular_digits,
        proof_icon_bound: input.proof_icon_bound,
        screenshot_is_proof: false,
        acceptance_eligible: accepted,
        blocking_reason,
    }
}
