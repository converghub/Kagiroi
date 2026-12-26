pub const STORAGEOS_XCHAN2_DATAPLANE_SCHEMA: &str = "kagiroi.storageos.xchan2.dataplane.v1";
pub const STORAGEOS_XCHAN2_LANE: &str = "storageos";
pub const STORAGEOS_XCHAN2_RELEASE_PROOF: bool = false;
pub const STORAGEOS_XCHAN2_ACCEPTANCE_ELIGIBLE: bool = false;
pub const STORAGEOS_XCHAN2_DIRECT_MERGE: bool = false;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StorageOsXChan2DataplaneSurface {
    pub schema: &'static str,
    pub lane: &'static str,
    pub ownership_ring_required: bool,
    pub completion_ring_required: bool,
    pub release_proof: bool,
    pub acceptance_eligible: bool,
    pub direct_merge: bool,
}

pub const STORAGEOS_XCHAN2_DATAPLANE_SURFACE: StorageOsXChan2DataplaneSurface =
    StorageOsXChan2DataplaneSurface {
        schema: STORAGEOS_XCHAN2_DATAPLANE_SCHEMA,
        lane: STORAGEOS_XCHAN2_LANE,
        ownership_ring_required: true,
        completion_ring_required: true,
        release_proof: STORAGEOS_XCHAN2_RELEASE_PROOF,
        acceptance_eligible: STORAGEOS_XCHAN2_ACCEPTANCE_ELIGIBLE,
        direct_merge: STORAGEOS_XCHAN2_DIRECT_MERGE,
    };
