pub const DIAGNOSTICS_KLOG3_XCHAN_SCHEMA: &str = "kagiroi.diagnostics.klog3_xchan.v1";
pub const DIAGNOSTICS_KLOG3_XCHAN_LANE: &str = "artifact_stream";
pub const DIAGNOSTICS_KLOG3_XCHAN_RELEASE_PROOF: bool = false;
pub const DIAGNOSTICS_KLOG3_XCHAN_ACCEPTANCE_ELIGIBLE: bool = false;
pub const DIAGNOSTICS_KLOG3_XCHAN_DIRECT_MERGE: bool = false;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiagnosticsKlog3XChanSurface {
    pub schema: &'static str,
    pub lane: &'static str,
    pub digest_bound_host_ack_required: bool,
    pub guest_cursor_after_host_ack_required: bool,
    pub release_proof: bool,
    pub acceptance_eligible: bool,
    pub direct_merge: bool,
}

pub const DIAGNOSTICS_KLOG3_XCHAN_SURFACE: DiagnosticsKlog3XChanSurface =
    DiagnosticsKlog3XChanSurface {
        schema: DIAGNOSTICS_KLOG3_XCHAN_SCHEMA,
        lane: DIAGNOSTICS_KLOG3_XCHAN_LANE,
        digest_bound_host_ack_required: true,
        guest_cursor_after_host_ack_required: true,
        release_proof: DIAGNOSTICS_KLOG3_XCHAN_RELEASE_PROOF,
        acceptance_eligible: DIAGNOSTICS_KLOG3_XCHAN_ACCEPTANCE_ELIGIBLE,
        direct_merge: DIAGNOSTICS_KLOG3_XCHAN_DIRECT_MERGE,
    };
