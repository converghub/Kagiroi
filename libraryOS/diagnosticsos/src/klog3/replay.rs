pub const DIAGNOSTICS_KLOG3_REPLAY_CONTRACT: &str = "klog3.replay.v1";
pub const DIAGNOSTICS_KLOG3_REPLAY_STREAM_LEDGER: &str = "klog3-stream-ledger.json";
pub const DIAGNOSTICS_KLOG3_REPLAY_CURSOR_REPORT: &str = "klog3-cursor-report.json";
pub const DIAGNOSTICS_KLOG3_REPLAY_RELEASE_PROOF: bool = false;
pub const DIAGNOSTICS_KLOG3_REPLAY_ACCEPTANCE_ELIGIBLE: bool = false;
pub const DIAGNOSTICS_KLOG3_REPLAY_DIRECT_MERGE: bool = false;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiagnosticsKlog3ReplaySurface {
    pub contract: &'static str,
    pub stream_ledger_artifact: &'static str,
    pub cursor_report_artifact: &'static str,
    pub trace_id_required: bool,
    pub seq_gap_requires_drop_record: bool,
    pub release_proof: bool,
    pub acceptance_eligible: bool,
    pub direct_merge: bool,
}

pub const DIAGNOSTICS_KLOG3_REPLAY_SURFACE: DiagnosticsKlog3ReplaySurface =
    DiagnosticsKlog3ReplaySurface {
        contract: DIAGNOSTICS_KLOG3_REPLAY_CONTRACT,
        stream_ledger_artifact: DIAGNOSTICS_KLOG3_REPLAY_STREAM_LEDGER,
        cursor_report_artifact: DIAGNOSTICS_KLOG3_REPLAY_CURSOR_REPORT,
        trace_id_required: true,
        seq_gap_requires_drop_record: true,
        release_proof: DIAGNOSTICS_KLOG3_REPLAY_RELEASE_PROOF,
        acceptance_eligible: DIAGNOSTICS_KLOG3_REPLAY_ACCEPTANCE_ELIGIBLE,
        direct_merge: DIAGNOSTICS_KLOG3_REPLAY_DIRECT_MERGE,
    };
