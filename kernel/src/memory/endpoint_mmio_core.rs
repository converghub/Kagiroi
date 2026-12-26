//! Bounded endpoint leaf identity/accounting. Values here are observations,
//! never mapping or TLBI authority; the architecture owns the actual BAR,
//! RES pin, address transaction and exact completion that calls this core.
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

pub(crate) const ENDPOINT_MMIO_MAX_PAGES_V1: usize = 16;
pub(crate) const PAGE: u64 = 4096;

/// Selector only. Actual current target identity and complete BAR/leaf custody
/// remain architecture/runtime guards, never supplied by this scalar.
#[derive(Clone, Copy)]
pub(crate) enum SelfQuerySelectorV1 {
    Generation(u64),
    Window(u64),
}
impl SelfQuerySelectorV1 {
    pub(crate) fn matches(self, identity: EndpointMmioIdentityV1) -> bool {
        match self {
            Self::Generation(generation) => generation == 0 || identity.generation == generation,
            Self::Window(virtual_start) => {
                abi::endpoint_mmio::canonical_self_window_selector(virtual_start)
                    && identity.virtual_start == virtual_start
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EndpointMmioTargetV1 {
    pub(crate) pid: u32,
    pub(crate) root: u64,
    pub(crate) address_revision: u64,
    pub(crate) address_space_incarnation: u64,
}
impl EndpointMmioTargetV1 {
    /// Current-caller observation data only. Native supplies Kernel snapshots
    /// while the syscall retains its current user-copy/read-access custody.
    /// A descriptor still requires an exact complete retained projection.
    pub(crate) fn current_observation(
        current_pid: Option<u32>,
        pid: u32,
        proc_root: u64,
        address_revision: u64,
        mapping_root: u64,
        address_space_incarnation: u64,
    ) -> Option<Self> {
        (current_pid == Some(pid)
            && abi::proc::exact_pid_identity_is_valid_v1(pid)
            && proc_root != 0
            && proc_root % PAGE == 0
            && proc_root == mapping_root
            && address_revision != 0
            && address_space_incarnation != 0)
            .then_some(Self {
                pid,
                root: proc_root,
                address_revision,
                address_space_incarnation,
            })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EndpointMmioIdentityV1 {
    pub(crate) generation: u64,
    pub(crate) endpoint_resource: u32,
    pub(crate) endpoint_incarnation: u64,
    pub(crate) target: EndpointMmioTargetV1,
    pub(crate) virtual_start: u64,
    pub(crate) physical_start: u64,
    pub(crate) byte_len: u64,
    pub(crate) permissions: u32,
}

impl EndpointMmioIdentityV1 {
    pub(crate) fn canonical(self) -> bool {
        self.generation != 0
            && self.endpoint_resource >> 28 == u32::from(abi::capability::IOMMU_RESOURCE_TYPE_V2)
            && self.endpoint_incarnation != 0
            && self.target.pid != 0
            && self.target.root != 0
            && self.target.address_revision != 0
            && self.target.address_space_incarnation != 0
            && self.virtual_start != 0
            && self.physical_start != 0
            && self.virtual_start % PAGE == 0
            && self.physical_start % PAGE == 0
            && self.byte_len % PAGE == 0
            && (1..=ENDPOINT_MMIO_MAX_PAGES_V1 as u64).contains(&(self.byte_len / PAGE))
            && self.virtual_start.checked_add(self.byte_len).is_some()
            && abi::endpoint_mmio::canonical_virtual_range(self.virtual_start, self.byte_len)
            && self.physical_start.checked_add(self.byte_len).is_some()
            && matches!(self.permissions, 1 | 3) // R or RW; no X/UC/unknown bits.
    }

    pub(crate) fn leaf(self, ordinal: usize) -> Option<EndpointMmioLeafWitnessV1> {
        (self.canonical() && ordinal < self.byte_len as usize / PAGE as usize).then_some(
            EndpointMmioLeafWitnessV1 {
                identity: self,
                ordinal: ordinal as u8,
            },
        )
    }
}

/// Shape/ledger observations only. Native supplies these from its retained
/// registry, actual target writer, complete BAR/RES/leaf owners.
pub(crate) fn disjoint_complete_sibling_admits(
    existing: EndpointMmioIdentityV1,
    requested: EndpointMmioIdentityV1,
    existing_complete_live: bool,
) -> bool {
    existing.canonical()
        && requested.canonical()
        && existing.target == requested.target
        && existing_complete_live
        && existing.endpoint_resource != requested.endpoint_resource
        && (existing.virtual_start + existing.byte_len <= requested.virtual_start
            || requested.virtual_start + requested.byte_len <= existing.virtual_start)
}

/// Native supplies actual registry witnesses and Arc-identity comparisons.
/// Every ordinal must occur exactly once in the same projection owner.
pub(crate) fn complete_registry_census(
    identity: EndpointMmioIdentityV1,
    leaves: impl IntoIterator<Item = (EndpointMmioLeafWitnessV1, bool)>,
) -> bool {
    if !identity.canonical() {
        return false;
    }
    let mut seen = 0u32;
    for (leaf, same_owner) in leaves {
        if !same_owner || identity.leaf(usize::from(leaf.ordinal)) != Some(leaf) {
            return false;
        }
        let bit = 1u32 << leaf.ordinal;
        if seen & bit != 0 {
            return false;
        }
        seen |= bit;
    }
    seen == (1u32 << (identity.byte_len / PAGE)) - 1
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EndpointMmioLeafWitnessV1 {
    pub(crate) identity: EndpointMmioIdentityV1,
    pub(crate) ordinal: u8,
}

impl EndpointMmioLeafWitnessV1 {
    pub(crate) fn virtual_page(self) -> u64 {
        self.identity.virtual_start + u64::from(self.ordinal) * PAGE
    }
    pub(crate) fn physical_page(self) -> u64 {
        self.identity.physical_start + u64::from(self.ordinal) * PAGE
    }
}

pub(crate) struct EndpointMmioLeafLedgerV1 {
    identity: EndpointMmioIdentityV1,
    armed: AtomicBool,
    live: AtomicU32,
}

impl EndpointMmioLeafLedgerV1 {
    pub(crate) fn prepare(identity: EndpointMmioIdentityV1) -> Option<Self> {
        identity.canonical().then_some(Self {
            identity,
            armed: AtomicBool::new(false),
            live: AtomicU32::new(0),
        })
    }

    // The architecture arms before the first descriptor effect. An ordinary
    // failure may abort only after its transaction has known-rolled back.
    pub(crate) fn arm(&self) -> Result<(), ()> {
        self.armed
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| ())?;
        self.live.store(
            (1u32 << (self.identity.byte_len / PAGE)) - 1,
            Ordering::Release,
        );
        Ok(())
    }

    pub(crate) fn leaf_is_live(&self, leaf: EndpointMmioLeafWitnessV1) -> bool {
        self.identity == leaf.identity
            && self.identity.leaf(usize::from(leaf.ordinal)) == Some(leaf)
            && self.armed.load(Ordering::Acquire)
            && self.live.load(Ordering::Acquire) & (1u32 << leaf.ordinal) != 0
    }

    // These calls do not prove descriptor/TLBI completion. They consume the
    // architecture's independently retained exact completion, never user data.
    pub(crate) fn consume_known_leaf_removal(
        &self,
        leaf: EndpointMmioLeafWitnessV1,
    ) -> Result<(), ()> {
        if !self.leaf_is_live(leaf) {
            return Err(());
        }
        let bit = 1u32 << leaf.ordinal;
        self.live
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |live| {
                (live & bit != 0).then_some(live & !bit)
            })
            .map(|_| ())
            .map_err(|_| ())
    }

    pub(crate) fn abort_after_known_rollback(&self) -> Result<(), ()> {
        let full = (1u32 << (self.identity.byte_len / PAGE)) - 1;
        self.live
            .compare_exchange(full, 0, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| ())?;
        // A rolled-back generation is terminal and can never be re-armed.
        Ok(())
    }

    pub(crate) fn known_terminal(&self) -> bool {
        self.armed.load(Ordering::Acquire) && self.live.load(Ordering::Acquire) == 0
    }
    pub(crate) fn has_live_effect(&self) -> bool {
        self.live.load(Ordering::Acquire) != 0
    }
    pub(crate) fn complete_live(&self) -> bool {
        self.identity.canonical()
            && self.armed.load(Ordering::Acquire)
            && self.live.load(Ordering::Acquire) == (1u32 << (self.identity.byte_len / PAGE)) - 1
    }

    /// Descriptive data only. The architecture must independently retain
    /// address/capability/BAR custody and validate every actual leaf.
    pub(crate) fn complete_descriptor_for_target(
        &self,
        target: EndpointMmioTargetV1,
        endpoint_resource: u32,
        endpoint: u32,
        virtual_start: u64,
    ) -> Option<abi::endpoint_mmio::Descriptor> {
        let i = self.identity;
        if !i.canonical()
            || i.target != target
            || i.endpoint_resource != endpoint_resource
            || i.virtual_start != virtual_start
            || !self.complete_live()
        {
            return None;
        }
        Some(abi::endpoint_mmio::Descriptor {
            version: abi::endpoint_mmio::VERSION,
            size: core::mem::size_of::<abi::endpoint_mmio::Descriptor>() as u16,
            flags: abi::endpoint_mmio::DEVICE_NX_FLAGS,
            generation: i.generation,
            endpoint_resource: i.endpoint_resource,
            endpoint,
            virtual_start: i.virtual_start,
            byte_len: i.byte_len,
            permissions: i.permissions,
            page_count: (i.byte_len / PAGE) as u32,
            endpoint_incarnation: i.endpoint_incarnation,
            address_space_incarnation: i.target.address_space_incarnation,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn self_observation_requires_current_full_pid_and_exact_live_address_identity() {
        let pid = 0x1006;
        let expected = EndpointMmioTargetV1 {
            pid,
            root: 0x800000,
            address_revision: 9,
            address_space_incarnation: 11,
        };
        assert_eq!(
            EndpointMmioTargetV1::current_observation(Some(pid), pid, 0x800000, 9, 0x800000, 11),
            Some(expected)
        );
        for (current, target, root, revision, mapping, incarnation) in [
            (None, pid, 0x800000, 9, 0x800000, 11),
            (Some(1), pid, 0x800000, 9, 0x800000, 11),
            (Some(0x2006), pid, 0x800000, 9, 0x800000, 11),
            (Some(6), 6, 0x800000, 9, 0x800000, 11),
            (Some(pid), pid, 0, 9, 0x800000, 11),
            (Some(pid), pid, 0x800001, 9, 0x800001, 11),
            (Some(pid), pid, 0x800000, 0, 0x800000, 11),
            (Some(pid), pid, 0x800000, 9, 0x900000, 11),
            (Some(pid), pid, 0x800000, 9, 0x800000, 0),
        ] {
            assert!(
                EndpointMmioTargetV1::current_observation(
                    current,
                    target,
                    root,
                    revision,
                    mapping,
                    incarnation
                )
                .is_none()
            );
        }
    }
    fn identity() -> EndpointMmioIdentityV1 {
        EndpointMmioIdentityV1 {
            generation: 2,
            endpoint_resource: 0xf0000001,
            endpoint_incarnation: 3,
            target: EndpointMmioTargetV1 {
                pid: 0x3002,
                root: 0x400000,
                address_revision: 4,
                address_space_incarnation: 5,
            },
            virtual_start: 0x0000_0003_3400_0000,
            physical_start: 0x10008000,
            byte_len: PAGE * 4,
            permissions: 3,
        }
    }
    #[test]
    fn sibling_registry_census_rejects_missing_duplicate_out_of_range_and_foreign_owner() {
        let i = identity();
        let leaves: alloc::vec::Vec<_> = (0..4).map(|n| (i.leaf(n).unwrap(), true)).collect();
        assert!(complete_registry_census(i, leaves.iter().copied()));
        assert!(!complete_registry_census(i, leaves[..3].iter().copied()));
        let mut duplicate = leaves.clone();
        duplicate[1] = duplicate[0];
        assert!(!complete_registry_census(i, duplicate));
        let mut wrong = leaves.clone();
        wrong[1].1 = false;
        assert!(!complete_registry_census(i, wrong));
        let mut wrong = leaves.clone();
        wrong[1].0.ordinal = 4;
        assert!(!complete_registry_census(i, wrong));
        let mut wrong = leaves.clone();
        wrong[1].0.identity.generation += 1;
        assert!(!complete_registry_census(i, wrong));
    }

    #[test]
    fn sibling_admission_requires_complete_same_lifetime_disjoint_aliases() {
        let first = identity();
        let second = EndpointMmioIdentityV1 {
            generation: first.generation + 1,
            endpoint_resource: first.endpoint_resource + 1,
            virtual_start: first.virtual_start + 65536,
            physical_start: first.physical_start + 65536,
            ..first
        };
        let ledger = EndpointMmioLeafLedgerV1::prepare(first).unwrap();
        assert!(!disjoint_complete_sibling_admits(
            first,
            second,
            ledger.complete_live()
        ));
        ledger.arm().unwrap();
        assert!(disjoint_complete_sibling_admits(
            first,
            second,
            ledger.complete_live()
        ));
        for target in [
            EndpointMmioTargetV1 {
                pid: first.target.pid + 1,
                ..first.target
            },
            EndpointMmioTargetV1 {
                root: first.target.root + PAGE,
                ..first.target
            },
            EndpointMmioTargetV1 {
                address_revision: first.target.address_revision + 1,
                ..first.target
            },
            EndpointMmioTargetV1 {
                address_space_incarnation: first.target.address_space_incarnation + 1,
                ..first.target
            },
        ] {
            assert!(!disjoint_complete_sibling_admits(
                first,
                EndpointMmioIdentityV1 { target, ..second },
                true
            ));
        }
        for bad in [
            EndpointMmioIdentityV1 {
                virtual_start: first.virtual_start + PAGE,
                ..second
            },
            EndpointMmioIdentityV1 {
                endpoint_resource: first.endpoint_resource,
                ..second
            },
            EndpointMmioIdentityV1 {
                virtual_start: u64::MAX - 4095,
                ..second
            },
        ] {
            assert!(!disjoint_complete_sibling_admits(first, bad, true));
        }
        ledger
            .consume_known_leaf_removal(first.leaf(0).unwrap())
            .unwrap();
        assert!(!disjoint_complete_sibling_admits(
            first,
            second,
            ledger.complete_live()
        ));
    }

    #[test]
    fn exact_self_window_selector_never_aliases_a_peer_or_changes_generation_selection() {
        let first = identity();
        let second = EndpointMmioIdentityV1 {
            virtual_start: first.virtual_start + 65536,
            generation: first.generation + 1,
            endpoint_resource: first.endpoint_resource + 1,
            ..first
        };
        assert!(SelfQuerySelectorV1::Window(first.virtual_start).matches(first));
        assert!(!SelfQuerySelectorV1::Window(first.virtual_start).matches(second));
        assert!(SelfQuerySelectorV1::Window(second.virtual_start).matches(second));
        assert!(!SelfQuerySelectorV1::Window(second.virtual_start).matches(first));
        for selector in [
            0,
            first.virtual_start + 1,
            14 << 30,
            first.virtual_start | (1 << 63),
            u64::MAX - 4095,
        ] {
            assert!(!SelfQuerySelectorV1::Window(selector).matches(first));
        }
        assert!(SelfQuerySelectorV1::Generation(0).matches(first));
        assert!(SelfQuerySelectorV1::Generation(first.generation).matches(first));
        assert!(!SelfQuerySelectorV1::Generation(first.generation).matches(second));
    }
    #[test]
    fn descriptor_requires_complete_live_leaves_and_never_survives_removal() {
        let i = identity();
        let ledger = EndpointMmioLeafLedgerV1::prepare(i).unwrap();
        let describe = || {
            ledger.complete_descriptor_for_target(i.target, i.endpoint_resource, 7, i.virtual_start)
        };
        assert!(describe().is_none());
        ledger.arm().unwrap();
        let descriptor = describe().unwrap();
        assert!(descriptor.canonical());
        assert_eq!(descriptor.generation, i.generation);
        assert_eq!(descriptor.endpoint, 7);
        assert_eq!(descriptor.byte_len, PAGE * 4);
        ledger
            .consume_known_leaf_removal(i.leaf(1).unwrap())
            .unwrap();
        assert!(ledger.has_live_effect());
        assert!(!ledger.known_terminal());
        assert!(describe().is_none()); // partial removal cannot describe a full mapping.
        for ordinal in [0, 2, 3] {
            ledger
                .consume_known_leaf_removal(i.leaf(ordinal).unwrap())
                .unwrap();
        }
        assert!(ledger.known_terminal());
        assert!(describe().is_none());
    }
    #[test]
    fn descriptor_rejects_each_target_lifetime_endpoint_and_window_mismatch() {
        let i = identity();
        let ledger = EndpointMmioLeafLedgerV1::prepare(i).unwrap();
        ledger.arm().unwrap();
        for target in [
            EndpointMmioTargetV1 {
                pid: i.target.pid ^ 0x1000,
                ..i.target
            },
            EndpointMmioTargetV1 {
                root: i.target.root + PAGE,
                ..i.target
            },
            EndpointMmioTargetV1 {
                address_revision: i.target.address_revision + 1,
                ..i.target
            },
            EndpointMmioTargetV1 {
                address_space_incarnation: i.target.address_space_incarnation + 1,
                ..i.target
            },
        ] {
            assert!(
                ledger
                    .complete_descriptor_for_target(target, i.endpoint_resource, 7, i.virtual_start)
                    .is_none()
            );
        }
        assert!(
            ledger
                .complete_descriptor_for_target(
                    i.target,
                    i.endpoint_resource + 1,
                    7,
                    i.virtual_start
                )
                .is_none()
        );
        assert!(
            ledger
                .complete_descriptor_for_target(
                    i.target,
                    i.endpoint_resource,
                    7,
                    i.virtual_start + PAGE
                )
                .is_none()
        );
        assert!(
            ledger
                .complete_descriptor_for_target(i.target, i.endpoint_resource, 7, i.virtual_start)
                .is_some()
        );
        ledger.abort_after_known_rollback().unwrap();
        assert!(
            ledger
                .complete_descriptor_for_target(i.target, i.endpoint_resource, 7, i.virtual_start)
                .is_none()
        );
    }
    #[test]
    fn every_leaf_requires_its_exact_once_consumed_terminal() {
        let id = identity();
        let ledger = EndpointMmioLeafLedgerV1::prepare(id).unwrap();
        assert!(!ledger.known_terminal());
        ledger.arm().unwrap();
        for ordinal in 0..4 {
            assert!(!ledger.known_terminal());
            let leaf = id.leaf(ordinal).unwrap();
            assert_eq!(
                leaf.virtual_page(),
                id.virtual_start + ordinal as u64 * PAGE
            );
            assert_eq!(
                leaf.physical_page(),
                id.physical_start + ordinal as u64 * PAGE
            );
            let mut wrong = leaf;
            wrong.identity.target.address_space_incarnation += 1;
            assert_eq!(ledger.consume_known_leaf_removal(wrong), Err(()));
            assert!(ledger.leaf_is_live(leaf));
            ledger.consume_known_leaf_removal(leaf).unwrap();
            assert_eq!(ledger.consume_known_leaf_removal(leaf), Err(()));
        }
        assert!(ledger.known_terminal());
        assert_eq!(ledger.arm(), Err(()));
    }
    #[test]
    fn rollback_retires_generation_and_unknown_cannot_clear_a_leaf() {
        let id = identity();
        let ledger = EndpointMmioLeafLedgerV1::prepare(id).unwrap();
        ledger.arm().unwrap();
        assert!(ledger.has_live_effect()); // no completion call for unknown.
        assert!(!ledger.known_terminal());
        ledger.abort_after_known_rollback().unwrap();
        assert!(ledger.known_terminal());
        assert_eq!(ledger.arm(), Err(()));
        assert_eq!(ledger.abort_after_known_rollback(), Err(()));
    }
    #[test]
    fn noncanonical_ranges_and_permissions_never_arm() {
        let valid = identity();
        for bits in [0, 2, 4, 7, 9, u32::MAX] {
            assert!(
                EndpointMmioLeafLedgerV1::prepare(EndpointMmioIdentityV1 {
                    permissions: bits,
                    ..valid
                })
                .is_none()
            );
        }
        for len in [0, 1, PAGE - 1, PAGE * 17, u64::MAX] {
            assert!(
                EndpointMmioLeafLedgerV1::prepare(EndpointMmioIdentityV1 {
                    byte_len: len,
                    ..valid
                })
                .is_none()
            );
        }
        assert!(
            EndpointMmioLeafLedgerV1::prepare(EndpointMmioIdentityV1 {
                physical_start: u64::MAX - PAGE + 1,
                ..valid
            })
            .is_none()
        );
        assert_eq!(valid.leaf(4), None);
    }
}
