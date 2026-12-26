//! Comparison data for an address scope which still owns both real Proc pins.
//! These values never authorize table access, pin release or a hardware receipt.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ScopeAddressSnapshotV1 {
    pub(crate) core: usize,
    pub(crate) pid: u32,
    pub(crate) root: u64,
    pub(crate) raw_ttbr0: u64,
    pub(crate) address_revision: u64,
    // None means the acquisition verified the existing zero/zero cohort tuple,
    // not that a missing or invalid observation may be ignored.
    pub(crate) root_generation: Option<u64>,
    pub(crate) mapping: Option<(u64, u64)>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AddressScopeModeV1 {
    RetainedCurrent(ScopeAddressSnapshotV1),
    Switched,
}

impl AddressScopeModeV1 {
    /// Only Switched can execute an architectural transition. None is absence
    /// of hardware work, not a synthetic shootdown completion.
    pub(crate) fn with_architectural_switch<T>(self, switch: impl FnOnce() -> T) -> Option<T> {
        match self {
            Self::RetainedCurrent(_) => None,
            Self::Switched => Some(switch()),
        }
    }

    pub(crate) const fn retained(self) -> Option<ScopeAddressSnapshotV1> {
        match self {
            Self::RetainedCurrent(binding) => Some(binding),
            Self::Switched => None,
        }
    }
}

/// Whether a Switched scope has any register to change. The scope is for the
/// PID this core is running, classification has matched its target and
/// predecessor pins, and the live TTBR0 holds the exact raw value the scope
/// would install. Writing that value again changes no translation, and a
/// flush then removes only entries of the tables that stay installed: any
/// entry it could repair was already in use by the thread that entered.
/// A different PID, or any other raw value, keeps the full installation.
pub(crate) const fn switched_scope_register_is_held_v1(
    target_is_current_pid: bool,
    live_raw_ttbr0: u64,
    target_raw_ttbr0: u64,
) -> bool {
    target_is_current_pid && target_raw_ttbr0 != 0 && live_raw_ttbr0 == target_raw_ttbr0
}

/// Called only for the same current PID after acquiring the real target and
/// predecessor pins. The base function is the architecture's existing TTBR
/// decoder. An inconsistent identity is Err, never a switched repair.
pub(crate) fn classify_current_address_scope_v1(
    target: ScopeAddressSnapshotV1,
    predecessor: ScopeAddressSnapshotV1,
    pins_current: bool,
    core_poisoned: bool,
    core_count: usize,
    ttbr_base: impl Fn(u64) -> u64,
) -> Result<AddressScopeModeV1, ()> {
    if !pins_current
        || core_poisoned
        || target.core >= core_count
        || target.pid == 0
        || target.root == 0
        || target.raw_ttbr0 != target.root
        || target.address_revision == 0
        || predecessor.core != target.core
        || predecessor.pid != target.pid
        || predecessor.root != target.root
        || predecessor.address_revision != target.address_revision
        || predecessor.root_generation != target.root_generation
        || predecessor.mapping != target.mapping
        || ttbr_base(predecessor.raw_ttbr0) != target.root
        || target.root_generation == Some(0)
        || target
            .mapping
            .is_some_and(|(root, incarnation)| root != target.root || incarnation == 0)
    {
        return Err(());
    }
    match target.root_generation {
        None => Ok(AddressScopeModeV1::Switched),
        Some(_) if target.mapping.is_none() => Err(()),
        Some(_) if predecessor.raw_ttbr0 != target.raw_ttbr0 => Ok(AddressScopeModeV1::Switched),
        Some(_) => Ok(AddressScopeModeV1::RetainedCurrent(target)),
    }
}

pub(crate) fn retained_address_scope_is_current_v1(
    expected: ScopeAddressSnapshotV1,
    observed: ScopeAddressSnapshotV1,
    pins_current: bool,
    core_poisoned: bool,
) -> bool {
    pins_current
        && !core_poisoned
        && expected
            .root_generation
            .is_some_and(|generation| generation != 0)
        && expected
            .mapping
            .is_some_and(|(root, incarnation)| root == expected.root && incarnation != 0)
        && expected == observed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_current_pid_on_its_exact_installed_value_holds_the_register() {
        let root = 0x1234_5000;
        assert!(switched_scope_register_is_held_v1(true, root, root));
        // Another PID's tables are installed even when the value is equal:
        // a released root page can be the root of the next address space.
        assert!(!switched_scope_register_is_held_v1(false, root, root));
        for live in [0, root + 4096, root | (1 << 48), root | 1] {
            assert!(!switched_scope_register_is_held_v1(true, live, root));
        }
        assert!(!switched_scope_register_is_held_v1(true, 0, 0));
    }

    fn binding() -> ScopeAddressSnapshotV1 {
        ScopeAddressSnapshotV1 {
            core: 0,
            pid: 0x1006,
            root: 0x1234_5000,
            raw_ttbr0: 0x1234_5000,
            address_revision: 7,
            root_generation: Some(19),
            mapping: Some((0x1234_5000, 23)),
        }
    }

    fn classify(
        a: ScopeAddressSnapshotV1,
        b: ScopeAddressSnapshotV1,
    ) -> Result<AddressScopeModeV1, ()> {
        classify_current_address_scope_v1(a, b, true, false, 4, |raw| raw & 0x0000_ffff_ffff_f000)
    }

    #[test]
    fn scoped_ttbr0_retained_skips_callback_and_real_switch_preserves_its_result() {
        let a = binding();
        let retained = classify(a, a).unwrap();
        assert_eq!(retained.retained(), Some(a));
        assert!(
            retained
                .with_architectural_switch(|| panic!("retained hardware callback"))
                .is_none()
        );
        let tagged = ScopeAddressSnapshotV1 {
            raw_ttbr0: a.raw_ttbr0 | (1 << 48),
            ..a
        };
        let switched = classify(a, tagged).unwrap();
        let mut calls = 0;
        assert_eq!(
            switched.with_architectural_switch(|| {
                calls += 1;
                Err::<(), _>(17)
            }),
            Some(Err(17))
        );
        assert_eq!(calls, 1);
    }

    #[test]
    fn scoped_ttbr0_same_current_inconsistency_is_not_a_switched_fallback() {
        let a = binding();
        for b in [
            ScopeAddressSnapshotV1 { core: 1, ..a },
            ScopeAddressSnapshotV1 {
                pid: a.pid + 0x1000,
                ..a
            },
            ScopeAddressSnapshotV1 {
                root: a.root + 4096,
                ..a
            },
            ScopeAddressSnapshotV1 {
                raw_ttbr0: a.raw_ttbr0 + 4096,
                ..a
            },
            ScopeAddressSnapshotV1 {
                address_revision: 8,
                ..a
            },
            ScopeAddressSnapshotV1 {
                root_generation: None,
                ..a
            },
            ScopeAddressSnapshotV1 {
                root_generation: Some(0),
                ..a
            },
            ScopeAddressSnapshotV1 {
                root_generation: Some(20),
                ..a
            },
            ScopeAddressSnapshotV1 { mapping: None, ..a },
            ScopeAddressSnapshotV1 {
                mapping: Some((a.root, 24)),
                ..a
            },
            ScopeAddressSnapshotV1 {
                mapping: Some((a.root + 4096, 23)),
                ..a
            },
        ] {
            assert_eq!(classify(a, b), Err(()));
        }
        assert_eq!(
            classify_current_address_scope_v1(a, a, false, false, 4, |x| x),
            Err(())
        );
        assert_eq!(
            classify_current_address_scope_v1(a, a, true, true, 4, |x| x),
            Err(())
        );
        assert_eq!(
            classify_current_address_scope_v1(a, a, true, false, 0, |x| x),
            Err(())
        );
        let missing = ScopeAddressSnapshotV1 { mapping: None, ..a };
        assert_eq!(classify(missing, missing), Err(()));
    }

    #[test]
    fn scoped_ttbr0_verified_uncohorted_stays_switched_but_half_bound_is_invalid() {
        let a = ScopeAddressSnapshotV1 {
            root_generation: None,
            mapping: None,
            ..binding()
        };
        assert_eq!(classify(a, a), Ok(AddressScopeModeV1::Switched));
        let invalid = ScopeAddressSnapshotV1 {
            root_generation: Some(0),
            ..a
        };
        assert_eq!(classify(invalid, invalid), Err(()));
        let foreign = ScopeAddressSnapshotV1 {
            mapping: Some((a.root + 4096, 1)),
            ..a
        };
        assert_eq!(classify(foreign, foreign), Err(()));
    }

    #[test]
    fn scoped_ttbr0_retained_exit_requires_full_identity_and_actual_owner_checks() {
        let a = binding();
        assert!(retained_address_scope_is_current_v1(a, a, true, false));
        for b in [
            ScopeAddressSnapshotV1 { core: 1, ..a },
            ScopeAddressSnapshotV1 {
                pid: a.pid + 0x1000,
                ..a
            },
            ScopeAddressSnapshotV1 {
                root: a.root + 4096,
                ..a
            },
            ScopeAddressSnapshotV1 {
                raw_ttbr0: a.raw_ttbr0 | (1 << 48),
                ..a
            },
            ScopeAddressSnapshotV1 {
                address_revision: 8,
                ..a
            },
            ScopeAddressSnapshotV1 {
                root_generation: Some(20),
                ..a
            },
            ScopeAddressSnapshotV1 {
                mapping: Some((a.root, 24)),
                ..a
            },
        ] {
            assert!(!retained_address_scope_is_current_v1(a, b, true, false));
        }
        assert!(!retained_address_scope_is_current_v1(a, a, false, false));
        assert!(!retained_address_scope_is_current_v1(a, a, true, true));
    }
}
