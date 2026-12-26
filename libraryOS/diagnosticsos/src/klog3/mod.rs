pub mod replay;

pub const DIAGNOSTICS_KLOG3_SCHEMA: &str = "kagiroi.diagnostics.klog3.v1";
pub const DIAGNOSTICS_KLOG3_RELEASE_PROOF: bool = false;
pub const DIAGNOSTICS_KLOG3_ACCEPTANCE_ELIGIBLE: bool = false;
pub const DIAGNOSTICS_KLOG3_DIRECT_MERGE: bool = false;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiagnosticsKlog3Surface {
    pub schema: &'static str,
    pub replay_contract: &'static str,
    pub hash_chain_required: bool,
    pub cursor_expiry_rejected_for_forensic: bool,
    pub release_proof: bool,
    pub acceptance_eligible: bool,
    pub direct_merge: bool,
}

pub const DIAGNOSTICS_KLOG3_SURFACE: DiagnosticsKlog3Surface = DiagnosticsKlog3Surface {
    schema: DIAGNOSTICS_KLOG3_SCHEMA,
    replay_contract: replay::DIAGNOSTICS_KLOG3_REPLAY_CONTRACT,
    hash_chain_required: true,
    cursor_expiry_rejected_for_forensic: true,
    release_proof: DIAGNOSTICS_KLOG3_RELEASE_PROOF,
    acceptance_eligible: DIAGNOSTICS_KLOG3_ACCEPTANCE_ELIGIBLE,
    direct_merge: DIAGNOSTICS_KLOG3_DIRECT_MERGE,
};
