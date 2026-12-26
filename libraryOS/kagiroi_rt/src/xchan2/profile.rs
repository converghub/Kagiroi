use abi::xchan2::{XCHAN2_REQUIRED_FIELDS, XCHAN2_REQUIRED_NEGATIVE_CASES};

pub const XCHAN2_RUNTIME_PROFILE_SCHEMA: &str = "kagiroi.xchan2.runtime_profile.v1";
pub const XCHAN2_RUNTIME_REQUIRED_ARTIFACTS: [&str; 5] = [
    "xchan2-descriptor-registry.json",
    "xchan2-ring-corruption-report.json",
    "xchan2-backpressure-report.json",
    "xchan2-idempotency-report.json",
    "xchan2-artifact-transport-report.json",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct XChan2RuntimeProfile {
    pub schema: &'static str,
    pub required_fields: [&'static str; 6],
    pub negative_cases: [&'static str; 8],
    pub required_artifacts: [&'static str; 5],
    pub release_proof: bool,
    pub acceptance_eligible: bool,
    pub direct_merge: bool,
}

pub const XCHAN2_RUNTIME_PROFILE: XChan2RuntimeProfile = XChan2RuntimeProfile {
    schema: XCHAN2_RUNTIME_PROFILE_SCHEMA,
    required_fields: XCHAN2_REQUIRED_FIELDS,
    negative_cases: XCHAN2_REQUIRED_NEGATIVE_CASES,
    required_artifacts: XCHAN2_RUNTIME_REQUIRED_ARTIFACTS,
    release_proof: false,
    acceptance_eligible: false,
    direct_merge: false,
};
