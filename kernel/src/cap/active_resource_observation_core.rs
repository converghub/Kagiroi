//! Pure decision for one already-custodied resource observation.
//!
//! These values carry no authority. The caller retains the CapTable/resource
//! guards and supplies the result of real capability authentication. Keeping
//! only fixed-width values here permits translation of the actual production
//! decision without translating locks, allocators or architecture adapters.

pub(crate) const CAP_TABLE_ACTIVE: u8 = 2;

#[derive(Clone, Copy)]
pub(crate) struct ResourceTokenV1 {
    pub res_id: u32,
    pub rights: u32,
    pub mac: u64,
}

#[derive(Clone, Copy)]
pub(crate) struct ResourceObservationV1 {
    pub owner_pid: u32,
    pub phase: u8,
    pub valid: bool,
    pub publication_epoch: u64,
    pub cap: ResourceTokenV1,
    pub namespace: u32,
    pub domain: u16,
}

/// Preserve the observation predicate's existing boundary: zero PID and zero
/// required rights are allowed here, absent scope imposes no scope condition,
/// and a nonzero publication epoch alone does not establish freshness.
#[inline]
pub(crate) fn authorized(
    observed: ResourceObservationV1,
    pid: u32,
    cap: ResourceTokenV1,
    required_rights: u32,
    expected_scope: Option<(u32, u16)>,
    capability_valid: bool,
) -> bool {
    observed.owner_pid == pid
        && observed.phase == CAP_TABLE_ACTIVE
        && observed.valid
        && observed.publication_epoch != 0
        && observed.cap.res_id == cap.res_id
        && observed.cap.rights == cap.rights
        && observed.cap.mac == cap.mac
        && cap.rights & required_rights == required_rights
        && expected_scope.map_or(true, |(namespace, domain)| {
            observed.namespace == namespace && observed.domain == domain
        })
        && capability_valid
}
