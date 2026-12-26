pub const DIAGNOSTICS_PROVENANCE_CONTRACT_ID: &str = "diagnosticsos.provenance.v1";
pub const DIAGNOSTICS_PROVENANCE_STRUCTURED_TRANSITION: &str = "structured_transition";
pub const DIAGNOSTICS_PROVENANCE_SERIAL_ONLY_LOG: &str = "serial_only_log";
pub const DIAGNOSTICS_PROVENANCE_SCREENSHOT_ONLY_OBSERVATION: &str = "screenshot_only_observation";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiagnosticsProvenanceBoundary {
    pub structured_transition_required: bool,
    pub serial_only_acceptance_forbidden: bool,
    pub screenshot_only_acceptance_forbidden: bool,
    pub actor_binding_required: bool,
    pub release_proof: bool,
    pub acceptance_eligible: bool,
    pub direct_merge: bool,
}

pub const DIAGNOSTICS_PROVENANCE_BOUNDARY: DiagnosticsProvenanceBoundary =
    DiagnosticsProvenanceBoundary {
        structured_transition_required: true,
        serial_only_acceptance_forbidden: true,
        screenshot_only_acceptance_forbidden: true,
        actor_binding_required: true,
        release_proof: false,
        acceptance_eligible: false,
        direct_merge: false,
    };
