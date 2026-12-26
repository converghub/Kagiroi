//! Routing observation only. This never authorizes a byte copy: the caller
//! must acquire and revalidate the existing full user-copy custody afterward.
pub(super) fn target_uses_installed_root(
    requested_pid: u32,
    observed_pid: u32,
    target_root: u64,
    address_revision: u64,
    installed_root: u64,
) -> bool {
    requested_pid != 0
        && observed_pid == requested_pid
        && address_revision != 0
        && target_root != 0
        && target_root & 0xfff == 0
        && installed_root == target_root
}

/// Offset zero begins a captured range. A gap or addition overflow permanently
/// invalidates the physical span for all subsequent bytes of that range.
pub(super) fn contiguous_physical_start(
    first: Option<u64>,
    offset: usize,
    observed: u64,
) -> Option<u64> {
    if offset == 0 {
        return Some(observed);
    }
    first.filter(|address| address.checked_add(offset as u64) == Some(observed))
}

/// Classify only the pre-effect refusal returned by this actual page fault.
pub(super) fn prefault_access_contended(
    quiescent: bool,
    site: abi::fatal_page_fault_failure::Site,
    authority: Option<abi::fatal_page_fault_failure::AuthoritySite>,
) -> bool {
    use abi::fatal_page_fault_failure::{AuthoritySite, Site};
    !quiescent
        && site == Site::Authority
        && matches!(
            authority,
            Some(
                AuthoritySite::UserAccessReadersActive
                    | AuthoritySite::UserAccessCoreSlotBusy
                    | AuthoritySite::UserAccessGateClosed
            )
        )
}

#[cfg(test)]
mod tests {
    use super::target_uses_installed_root;

    #[test]
    fn only_nonwaiting_prefault_with_an_observed_conflict_can_defer_the_original_reply() {
        use abi::fatal_page_fault_failure::{AuthoritySite, Site};
        let readers = Some(AuthoritySite::UserAccessReadersActive);
        for authority in [
            readers,
            Some(AuthoritySite::UserAccessCoreSlotBusy),
            Some(AuthoritySite::UserAccessGateClosed),
        ] {
            assert!(super::prefault_access_contended(
                false,
                Site::Authority,
                authority
            ));
            assert!(!super::prefault_access_contended(
                true,
                Site::Authority,
                authority
            ));
        }
        for (quiescent, site, authority) in [
            (true, Site::Authority, readers),
            (false, Site::Vma, readers),
            (false, Site::Authority, Some(AuthoritySite::UserAccessBusy)),
            (
                false,
                Site::Authority,
                Some(AuthoritySite::UserAccessStaleGateGeneration),
            ),
            (
                false,
                Site::Authority,
                Some(AuthoritySite::UserAccessAdmissionUnavailable),
            ),
            (
                false,
                Site::Authority,
                Some(AuthoritySite::IdentityMismatch),
            ),
            (false, Site::VmaProtection, None),
            (false, Site::UserPageAllocation, None),
        ] {
            assert!(!super::prefault_access_contended(
                quiescent, site, authority
            ));
        }
    }

    #[test]
    fn surviving_member_can_use_the_shared_installed_root_without_a_predecessor() {
        assert!(target_uses_installed_root(4104, 4104, 0x2000, 9, 0x2000));
    }

    #[test]
    fn unrelated_or_incomplete_observations_cannot_select_no_switch_copy() {
        for args in [
            (0, 0, 0x2000, 9, 0x2000),
            (4104, 8200, 0x2000, 9, 0x2000),
            (4104, 4104, 0, 9, 0),
            (4104, 4104, 0x2001, 9, 0x2001),
            (4104, 4104, 0x2000, 0, 0x2000),
            (4104, 4104, 0x2000, 9, 0x3000),
        ] {
            assert!(!target_uses_installed_root(
                args.0, args.1, args.2, args.3, args.4
            ));
        }
    }
}

#[cfg(test)]
#[test]
fn captured_physical_span_requires_every_page_even_across_unaligned_ends() {
    let first = contiguous_physical_start(None, 0, 0x3ff7);
    let second = contiguous_physical_start(first, 9, 0x4000);
    assert_eq!(second, first);
    assert_eq!(contiguous_physical_start(second, 4105, 0x5000), first);
    let gap = contiguous_physical_start(first, 9, 0x8000);
    assert_eq!(gap, None);
    assert_eq!(contiguous_physical_start(gap, 4105, 0x5000), None);
    assert_eq!(contiguous_physical_start(Some(u64::MAX - 1), 2, 0), None);
}
