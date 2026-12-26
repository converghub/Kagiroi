//! DiagnosticsOS ownership boundary for the inactive RemoteOps transport.
//!
//! Pre-maturity builds do not carry a guest socket, request parser, recovery
//! state machine, mutation surface, or compatibility harness. The sole RemoteOps
//! result is the shared sealed security-floor report.

use remoteops_auth_protocol::RemoteOpsSecurityFloorReportV1;

pub(crate) const fn security_floor_report_v1() -> RemoteOpsSecurityFloorReportV1 {
    RemoteOpsSecurityFloorReportV1::canonical()
}

#[cfg(test)]
mod tests {
    use super::security_floor_report_v1;
    use remoteops_auth_protocol::{
        REMOTEOPS_AUTHENTICATED_TRANSPORT_NOT_ACTIVE, REMOTEOPS_SECURITY_FLOOR_SCHEMA_V1,
        RemoteOpsSecurityFloorReportV1,
    };

    const EXPECTED_CANONICAL_JSON: &[u8] = br#"{"schema":"kagiroi.remoteops.security_floor.v1","role":"security_floor","status":"blocked","blocking_reason":"remoteops_authenticated_transport_not_active","migration_disabled":true,"attempted":false,"network_write_attempted":false,"mutation_allowed":false,"source_identity_verified":false,"system_truth_eligible":false,"acceptance_eligible":false,"release_proof":false}"#;

    #[test]
    fn diagnostics_remoteops_returns_exact_shared_security_floor_report() {
        let report = security_floor_report_v1();

        assert_eq!(report, RemoteOpsSecurityFloorReportV1::canonical());
        assert_eq!(report.schema(), REMOTEOPS_SECURITY_FLOOR_SCHEMA_V1);
        assert_eq!(
            report.blocking_reason(),
            REMOTEOPS_AUTHENTICATED_TRANSPORT_NOT_ACTIVE
        );
        assert_eq!(report.canonical_json_bytes(), EXPECTED_CANONICAL_JSON);
    }

    #[test]
    fn diagnostics_remoteops_floor_cannot_attempt_io_mutation_or_acceptance() {
        let report = security_floor_report_v1();

        assert_eq!(core::mem::size_of::<RemoteOpsSecurityFloorReportV1>(), 0);
        assert_eq!(report.status(), "blocked");
        assert!(report.migration_disabled());
        assert!(!report.attempted());
        assert!(!report.network_write_attempted());
        assert!(!report.mutation_allowed());
        assert!(!report.source_identity_verified());
        assert!(!report.system_truth_eligible());
        assert!(!report.acceptance_eligible());
        assert!(!report.release_proof());
    }
}
