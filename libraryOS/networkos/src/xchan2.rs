pub const NETWORKOS_XCHAN2_DATAPLANE_SCHEMA: &str = "kagiroi.networkos.xchan2.dataplane.v1";
pub const NETWORKOS_XCHAN2_CONTROL_LANE: &str = "net_socket_v1";
pub const NETWORKOS_XCHAN2_ARTIFACT_LANE: &str = "artifact_stream";
pub const NETWORKOS_XCHAN2_RELEASE_PROOF: bool = false;
pub const NETWORKOS_XCHAN2_ACCEPTANCE_ELIGIBLE: bool = false;
pub const NETWORKOS_XCHAN2_DIRECT_MERGE: bool = false;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetworkOsXChan2DataplaneSurface {
    pub schema: &'static str,
    pub control_lane: &'static str,
    pub artifact_lane: &'static str,
    pub control_plane_bulk_separated: bool,
    pub release_proof: bool,
    pub acceptance_eligible: bool,
    pub direct_merge: bool,
}

pub const NETWORKOS_XCHAN2_DATAPLANE_SURFACE: NetworkOsXChan2DataplaneSurface =
    NetworkOsXChan2DataplaneSurface {
        schema: NETWORKOS_XCHAN2_DATAPLANE_SCHEMA,
        control_lane: NETWORKOS_XCHAN2_CONTROL_LANE,
        artifact_lane: NETWORKOS_XCHAN2_ARTIFACT_LANE,
        control_plane_bulk_separated: true,
        release_proof: NETWORKOS_XCHAN2_RELEASE_PROOF,
        acceptance_eligible: NETWORKOS_XCHAN2_ACCEPTANCE_ELIGIBLE,
        direct_merge: NETWORKOS_XCHAN2_DIRECT_MERGE,
    };
