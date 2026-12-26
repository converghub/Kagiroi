use crate::artifact::ArtifactRefV1;
use crate::obs::SemanticRefV1;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InvariantOutcomeV1 {
    pub invariant_id: u32,
    pub status: u16,
    pub severity: u16,
    pub observed_value: i64,
    pub expected_value: i64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VerifyBundleV1 {
    pub version: u16,
    pub flags: u16,
    pub outcome_count: u32,
    pub semantic: SemanticRefV1,
    pub artifact: ArtifactRefV1,
    pub summary: InvariantOutcomeV1,
}
