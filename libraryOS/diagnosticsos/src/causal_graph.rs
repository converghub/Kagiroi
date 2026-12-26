pub const DIAGNOSTICS_CAUSAL_GRAPH_SCHEMA: &str = "kagiroi.diagnostics.causal_graph.v1";
pub const DIAGNOSTICS_CAUSAL_GRAPH_RELEASE_PROOF: bool = false;
pub const DIAGNOSTICS_CAUSAL_GRAPH_ACCEPTANCE_ELIGIBLE: bool = false;
pub const DIAGNOSTICS_CAUSAL_GRAPH_DIRECT_MERGE: bool = false;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiagnosticsCausalGraphSurface {
    pub schema: &'static str,
    pub same_run_edge_required: bool,
    pub klog3_hash_chain_required: bool,
    pub screenshot_only_acceptance_allowed: bool,
    pub serial_only_acceptance_allowed: bool,
    pub host_stdout_acceptance_allowed: bool,
    pub release_proof: bool,
    pub acceptance_eligible: bool,
    pub direct_merge: bool,
}

pub const DIAGNOSTICS_CAUSAL_GRAPH_SURFACE: DiagnosticsCausalGraphSurface =
    DiagnosticsCausalGraphSurface {
        schema: DIAGNOSTICS_CAUSAL_GRAPH_SCHEMA,
        same_run_edge_required: true,
        klog3_hash_chain_required: true,
        screenshot_only_acceptance_allowed: false,
        serial_only_acceptance_allowed: false,
        host_stdout_acceptance_allowed: false,
        release_proof: DIAGNOSTICS_CAUSAL_GRAPH_RELEASE_PROOF,
        acceptance_eligible: DIAGNOSTICS_CAUSAL_GRAPH_ACCEPTANCE_ELIGIBLE,
        direct_merge: DIAGNOSTICS_CAUSAL_GRAPH_DIRECT_MERGE,
    };
