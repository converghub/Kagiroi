//! libOS-owned exact binding effect ledger. This stores policy operands and
//! outcomes; only the dedicated Kernel operation can grant actual authority.
extern crate alloc;
use crate::namespace_plan::NamespaceProvisioningPlan;
use abi::capability::CapToken;
use abi::iommu_control::{
    BindingDelegationRequestV2, DELEGATE_BINDING_V2, REVOKE_BINDING_DELEGATION_V2,
};
use abi::proof::Digest256;
use alloc::vec::Vec;
use spin::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindingSlotStateV2 {
    Prepared,
    PublicationAttempted,
    Published,
    WithdrawalAttempted,
    Withdrawn,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindingEffectResultV2 {
    Complete,
    Rejected(i64),
    Unknown(i64),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindingCustodyErrorV2 {
    InvalidPlan,
    InvalidTarget,
    Capacity,
    InFlight,
    UnknownOutcome,
    Rejected(i64),
    Replay,
    Mismatch,
}

fn classify_kernel_result_v2(result: isize) -> BindingEffectResultV2 {
    use abi::errno::{EBUSY, EINVAL, ENOSYS, EPERM};
    if result == 0 {
        BindingEffectResultV2::Complete
    } else if [EBUSY, EINVAL, ENOSYS, EPERM]
        .iter()
        .any(|errno| result == -*errno)
    {
        // These are the dedicated handler's known pre-publication rejection
        // results. EIO and unexpected values cannot establish absence.
        BindingEffectResultV2::Rejected(result as i64)
    } else {
        BindingEffectResultV2::Unknown(result as i64)
    }
}

/// Canonical dedicated Kernel port. Host builds return ENOSYS without invoking
/// the host kernel. Authentication and mutation-zero guards live in syscall 642.
pub fn invoke_kernel_binding_effect_v2(
    request: &BindingDelegationRequestV2,
) -> BindingEffectResultV2 {
    if !request.canonical() {
        return BindingEffectResultV2::Rejected(-abi::errno::EINVAL as i64);
    }
    let result = kagiroi_rt::ask_again::while_closed(|| unsafe {
        crate::raw_syscall3(
            abi::syscall::SYS_EXO_IOMMU_BINDING_DELEGATION_V2,
            request as *const _ as usize,
            0,
            0,
        )
    });
    classify_kernel_result_v2(result)
}

struct Entry {
    request: BindingDelegationRequestV2,
    state: BindingSlotStateV2,
}
struct Inner {
    entries: Vec<Entry>,
    target: Option<CapToken>,
    in_flight: bool,
}

/// Prepare and retain this owner in the target's existing cleanup slot before
/// effects. An unresolved final Drop is invariant loss, never implicit revoke.
#[must_use = "binding effects need exact retained cleanup custody"]
pub struct IommuBindingCleanupCustodyV2 {
    plan_digest: Digest256,
    target_pid: u32,
    namespace: u32,
    inner: Mutex<Inner>,
}

impl IommuBindingCleanupCustodyV2 {
    pub fn prepare(plan: &NamespaceProvisioningPlan) -> Result<Self, BindingCustodyErrorV2> {
        let target_pid = plan
            .bootstrap_reserved_target_pid()
            .ok_or(BindingCustodyErrorV2::InvalidPlan)?;
        if plan.iommu_bindings().is_empty()
            || plan.iommu_bindings().len() > abi::iommu_bootinfo::MAX_BINDINGS
        {
            return Err(BindingCustodyErrorV2::InvalidPlan);
        }
        let mut entries = Vec::new();
        entries
            .try_reserve_exact(plan.iommu_bindings().len())
            .map_err(|_| BindingCustodyErrorV2::Capacity)?;
        for grant in plan.iommu_bindings() {
            if !grant.canonical() {
                return Err(BindingCustodyErrorV2::InvalidPlan);
            }
            entries.push(Entry {
                request: BindingDelegationRequestV2::new(
                    DELEGATE_BINDING_V2,
                    grant.controller_root,
                    grant.binding,
                    CapToken::default(),
                ),
                state: BindingSlotStateV2::Prepared,
            });
        }
        Ok(Self {
            plan_digest: crate::initial_image_registration::initial_image_plan_digest_v1(plan),
            target_pid,
            namespace: plan.namespace_config().pid.raw(),
            inner: Mutex::new(Inner {
                entries,
                target: None,
                in_flight: false,
            }),
        })
    }

    pub fn bind_created_root(
        &self,
        actual_root: CapToken,
        plan: &NamespaceProvisioningPlan,
    ) -> Result<(), BindingCustodyErrorV2> {
        let mut inner = self.inner.lock();
        if inner.target.is_some() || inner.in_flight {
            return Err(BindingCustodyErrorV2::Replay);
        }
        if crate::initial_image_registration::initial_image_plan_digest_v1(plan) != self.plan_digest
            || plan.bootstrap_reserved_target_pid() != Some(self.target_pid)
            || plan.namespace_config().pid.raw() != self.namespace
        {
            return Err(BindingCustodyErrorV2::Mismatch);
        }
        if actual_root.res_id >> 28 != u32::from(abi::proc::ENV_ROOT_RESOURCE_TYPE)
            || actual_root.res_id & 0x0fff_ffff != self.target_pid
            || actual_root.rights & abi::capability::Rights::M.bits() == 0
            || actual_root.mac == 0
        {
            return Err(BindingCustodyErrorV2::InvalidTarget);
        }
        for entry in &mut inner.entries {
            entry.request.target_root = actual_root;
            if !entry.request.canonical() {
                return Err(BindingCustodyErrorV2::InvalidTarget);
            }
        }
        inner.target = Some(actual_root);
        Ok(())
    }

    pub fn target_pid(&self) -> u32 {
        self.target_pid
    }
    pub fn plan_digest(&self) -> Digest256 {
        self.plan_digest
    }

    /// Match the immutable proposal and the exact Root returned by create.
    /// This is a custody guard, not Kernel authentication of the token.
    pub fn matches_created_root(
        &self,
        actual_root: CapToken,
        plan: &NamespaceProvisioningPlan,
    ) -> bool {
        crate::initial_image_registration::initial_image_plan_digest_v1(plan) == self.plan_digest
            && plan.bootstrap_reserved_target_pid() == Some(self.target_pid)
            && plan.namespace_config().pid.raw() == self.namespace
            && self.inner.lock().target == Some(actual_root)
    }

    pub fn state(&self, index: usize) -> Option<BindingSlotStateV2> {
        self.inner.lock().entries.get(index).map(|e| e.state)
    }
    pub fn is_withdrawn(&self) -> bool {
        let inner = self.inner.lock();
        !inner.in_flight
            && inner.entries.iter().all(|e| {
                matches!(
                    e.state,
                    BindingSlotStateV2::Prepared | BindingSlotStateV2::Withdrawn
                )
            })
    }

    /// External invocation is outside the ledger lock. Attempted is durable
    /// before entering it, so panic/unwind retains Unknown and forbids replay.
    fn effect(
        &self,
        index: usize,
        withdrawal: bool,
        invoke: impl FnOnce(&BindingDelegationRequestV2) -> BindingEffectResultV2,
    ) -> Result<(), BindingCustodyErrorV2> {
        let (request, previous) = {
            let mut inner = self.inner.lock();
            if inner.in_flight {
                return Err(BindingCustodyErrorV2::InFlight);
            }
            if inner.target.is_none() {
                return Err(BindingCustodyErrorV2::InvalidTarget);
            }
            let entry = inner
                .entries
                .get_mut(index)
                .ok_or(BindingCustodyErrorV2::InvalidPlan)?;
            let previous = entry.state;
            match (withdrawal, previous) {
                (false, BindingSlotStateV2::Prepared) | (true, BindingSlotStateV2::Published) => {}
                (
                    _,
                    BindingSlotStateV2::PublicationAttempted
                    | BindingSlotStateV2::WithdrawalAttempted,
                ) => return Err(BindingCustodyErrorV2::UnknownOutcome),
                _ => return Err(BindingCustodyErrorV2::Replay),
            }
            let mut request = entry.request;
            request.operation = if withdrawal {
                REVOKE_BINDING_DELEGATION_V2
            } else {
                DELEGATE_BINDING_V2
            };
            entry.state = if withdrawal {
                BindingSlotStateV2::WithdrawalAttempted
            } else {
                BindingSlotStateV2::PublicationAttempted
            };
            inner.in_flight = true;
            (request, previous)
        };
        let result = invoke(&request);
        let mut inner = self.inner.lock();
        let entry = &mut inner.entries[index];
        match result {
            BindingEffectResultV2::Complete => {
                entry.state = if withdrawal {
                    BindingSlotStateV2::Withdrawn
                } else {
                    BindingSlotStateV2::Published
                }
            }
            BindingEffectResultV2::Rejected(_) => entry.state = previous,
            BindingEffectResultV2::Unknown(_) => {}
        }
        inner.in_flight = false;
        match result {
            BindingEffectResultV2::Complete => Ok(()),
            BindingEffectResultV2::Rejected(code) => Err(BindingCustodyErrorV2::Rejected(code)),
            BindingEffectResultV2::Unknown(_) => Err(BindingCustodyErrorV2::UnknownOutcome),
        }
    }

    pub fn publish_all_with(
        &self,
        mut invoke: impl FnMut(&BindingDelegationRequestV2) -> BindingEffectResultV2,
    ) -> Result<(), BindingCustodyErrorV2> {
        let count = self.inner.lock().entries.len();
        for index in 0..count {
            self.effect(index, false, |request| invoke(request))?;
        }
        Ok(())
    }
    pub fn withdraw_all_with(
        &self,
        mut invoke: impl FnMut(&BindingDelegationRequestV2) -> BindingEffectResultV2,
    ) -> Result<(), BindingCustodyErrorV2> {
        let count = self.inner.lock().entries.len();
        for index in (0..count).rev() {
            match self
                .state(index)
                .ok_or(BindingCustodyErrorV2::InvalidPlan)?
            {
                BindingSlotStateV2::Prepared | BindingSlotStateV2::Withdrawn => {}
                BindingSlotStateV2::Published => {
                    self.effect(index, true, |request| invoke(request))?
                }
                _ => return Err(BindingCustodyErrorV2::UnknownOutcome),
            }
        }
        Ok(())
    }
}

impl Drop for IommuBindingCleanupCustodyV2 {
    fn drop(&mut self) {
        if !self.is_withdrawn() {
            panic!("unresolved binding cleanup custody dropped");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedicated_kernel_port_distinguishes_known_rejection_from_unknown_effect() {
        assert_eq!(
            classify_kernel_result_v2(0),
            BindingEffectResultV2::Complete
        );
        for errno in [
            abi::errno::EINVAL,
            abi::errno::EPERM,
            abi::errno::EBUSY,
            abi::errno::ENOSYS,
        ] {
            assert_eq!(
                classify_kernel_result_v2(-errno),
                BindingEffectResultV2::Rejected(-errno as i64)
            );
        }
        for result in [-abi::errno::EIO, -abi::errno::EAGAIN, 1, isize::MIN] {
            assert_eq!(
                classify_kernel_result_v2(result),
                BindingEffectResultV2::Unknown(result as i64)
            );
        }
        let plan = make_plan();
        let owner = IommuBindingCleanupCustodyV2::prepare(&plan).unwrap();
        owner.bind_created_root(root(), &plan).unwrap();
        assert_eq!(
            owner.publish_all_with(invoke_kernel_binding_effect_v2),
            Err(BindingCustodyErrorV2::Rejected(-abi::errno::ENOSYS as i64))
        );
        assert_eq!(owner.state(0), Some(BindingSlotStateV2::Prepared));
        assert!(owner.is_withdrawn());
    }
    fn make_plan() -> NamespaceProvisioningPlan {
        let mut plan = NamespaceProvisioningPlan::root();
        plan.select_bootstrap_reserved_target(2).unwrap();
        for n in 1..=2 {
            plan.add_iommu_binding(crate::namespace_plan::IommuBindingGrantV2 {
                controller_root: CapToken {
                    res_id: 0xf000_0010,
                    rights: 3,
                    mac: 10,
                },
                binding: CapToken {
                    res_id: 0xf000_0020 + n,
                    rights: 3,
                    mac: n as u64,
                },
                endpoint: n,
                hardware_domain: n,
                binding_generation: 1,
                purpose: abi::iommu_bootinfo::PURPOSE_INPUT,
            })
            .unwrap();
        }
        plan
    }
    fn root() -> CapToken {
        CapToken {
            res_id: 0xe000_0002,
            rights: abi::capability::Rights::M.bits(),
            mac: 77,
        }
    }
    #[test]
    fn partial_publication_and_busy_withdrawal_keep_exact_target_and_successful_prefix() {
        let plan = make_plan();
        let owner = IommuBindingCleanupCustodyV2::prepare(&plan).unwrap();
        owner.bind_created_root(root(), &plan).unwrap();
        let mut calls = 0;
        assert_eq!(
            owner.publish_all_with(|request| {
                assert_eq!(request.target_root, root());
                assert!(owner.inner.try_lock().is_some());
                calls += 1;
                if calls == 1 {
                    BindingEffectResultV2::Complete
                } else {
                    BindingEffectResultV2::Rejected(-1)
                }
            }),
            Err(BindingCustodyErrorV2::Rejected(-1))
        );
        assert_eq!(owner.state(0), Some(BindingSlotStateV2::Published));
        assert_eq!(owner.state(1), Some(BindingSlotStateV2::Prepared));
        assert_eq!(
            owner.withdraw_all_with(|_| BindingEffectResultV2::Rejected(-16)),
            Err(BindingCustodyErrorV2::Rejected(-16))
        );
        assert!(!owner.is_withdrawn());
        owner
            .withdraw_all_with(|request| {
                assert_eq!(request.operation, REVOKE_BINDING_DELEGATION_V2);
                BindingEffectResultV2::Complete
            })
            .unwrap();
        assert!(owner.is_withdrawn());
    }
    #[test]
    fn wrong_root_or_changed_plan_cannot_start_effects() {
        let plan = make_plan();
        let owner = IommuBindingCleanupCustodyV2::prepare(&plan).unwrap();
        assert_eq!(
            owner.publish_all_with(|_| panic!("unbound must not invoke")),
            Err(BindingCustodyErrorV2::InvalidTarget)
        );
        let mut wrong = root();
        wrong.res_id += 1;
        assert_eq!(
            owner.bind_created_root(wrong, &plan),
            Err(BindingCustodyErrorV2::InvalidTarget)
        );
        let mut changed = make_plan();
        changed.allow_fs_path("/different").unwrap();
        assert_eq!(
            owner.bind_created_root(root(), &changed),
            Err(BindingCustodyErrorV2::Mismatch)
        );
        owner.bind_created_root(root(), &plan).unwrap();
        assert_eq!(
            owner.bind_created_root(root(), &plan),
            Err(BindingCustodyErrorV2::Replay)
        );
    }
    #[test]
    fn unknown_and_unwind_are_sticky_without_automatic_replay() {
        let plan = make_plan();
        let owner = IommuBindingCleanupCustodyV2::prepare(&plan).unwrap();
        owner.bind_created_root(root(), &plan).unwrap();
        assert_eq!(
            owner.publish_all_with(|_| BindingEffectResultV2::Unknown(-5)),
            Err(BindingCustodyErrorV2::UnknownOutcome)
        );
        assert_eq!(
            owner.publish_all_with(|_| panic!("unknown cannot replay")),
            Err(BindingCustodyErrorV2::UnknownOutcome)
        );
        assert_eq!(
            owner.withdraw_all_with(|_| panic!("unknown cannot guess absence")),
            Err(BindingCustodyErrorV2::UnknownOutcome)
        );
        core::mem::forget(owner); // Modeled retained quarantine; no safe terminal was issued.
        let owner = IommuBindingCleanupCustodyV2::prepare(&plan).unwrap();
        owner.bind_created_root(root(), &plan).unwrap();
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _ = owner.publish_all_with(|_| panic!("effect unwind"));
            }))
            .is_err()
        );
        assert_eq!(
            owner.state(0),
            Some(BindingSlotStateV2::PublicationAttempted)
        );
        assert_eq!(
            owner.publish_all_with(|_| panic!("inflight cannot replay")),
            Err(BindingCustodyErrorV2::InFlight)
        );
        core::mem::forget(owner);
    }
}
