use abi::xchan2::{XCHAN2_REQUIRED_FIELDS, XCHAN2_REQUIRED_NEGATIVE_CASES};

pub const XCHAN2_COMMON_REGISTRY_SCHEMA: &str = "kagiroi.xchan2.common_registry.v1";
pub const XCHAN2_RING_NAMES: [&str; 4] = ["ownership", "message", "completion", "control"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct XChan2CommonRegistry {
    pub schema: &'static str,
    pub rings: [&'static str; 4],
    pub required_fields: [&'static str; 6],
    pub negative_cases: [&'static str; 8],
    pub release_proof: bool,
    pub acceptance_eligible: bool,
    pub direct_merge: bool,
}

pub const XCHAN2_COMMON_REGISTRY: XChan2CommonRegistry = XChan2CommonRegistry {
    schema: XCHAN2_COMMON_REGISTRY_SCHEMA,
    rings: XCHAN2_RING_NAMES,
    required_fields: XCHAN2_REQUIRED_FIELDS,
    negative_cases: XCHAN2_REQUIRED_NEGATIVE_CASES,
    release_proof: false,
    acceptance_eligible: false,
    direct_merge: false,
};
