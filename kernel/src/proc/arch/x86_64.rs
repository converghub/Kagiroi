use alloc::{sync::Arc, vec::Vec};
use core::{
    cell::UnsafeCell,
    mem::MaybeUninit,
    sync::atomic::{AtomicU64, Ordering},
};

use crate::sync::{Mutex, MutexGuard};

use crate::arch::x86_64::cpu;
#[cfg(target_arch = "x86_64")]
use crate::arch::x86_64::trapframe::TrapFrame;
use crate::cap::res_table::{
    ClaimDispositionV1, RES_TABLE_SIZE, ResAuthoritySnapshotV1, ResClaimPublicationCustodyV1,
};
use crate::cap::resid::ResId;
use x86_64::structures::paging::{PhysFrame, Size4KiB};

#[path = "x86_runtime_pair_core.rs"]
mod x86_runtime_pair_core_v1;
use x86_runtime_pair_core_v1::{
    X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1, X86ProcSlotPairPreflightEntryV1,
    X86RuntimeGenerationPairPreflightEntryV1,
    for_each_x86_proc_slot_pair_ordinal_after_preflight_v1,
    for_each_x86_runtime_generation_pair_ordinal_after_preflight_v1,
    x86_proc_slot_pair_preflight_is_exact_v1, x86_runtime_generation_pair_reverse_ordinals_v1,
};

#[cold]
#[track_caller]
fn shared_pid_generation_fail_stop() -> ! {
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::ProcStopReason::SharedPidGeneration,
        &[],
    );
}

fn x86_initial_generation_pair_identities_are_exact_v1(
    identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
        X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
) -> bool {
    identities[0].full_pid() != identities[1].full_pid()
        && identities[0].root() != identities[1].root()
        && crate::proc::pid_index(identities[0].full_pid())
            != crate::proc::pid_index(identities[1].full_pid())
        && identities.iter().all(|identity| {
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                identity.full_pid(),
                identity.root(),
                identity.root_generation(),
                identity.cap_table_owner_generation(),
            ) == Some(*identity)
        })
}

struct X86ConfigGenerationClaimV1 {
    full_pid: u32,
    armed: bool,
}

impl X86ConfigGenerationClaimV1 {
    fn try_new(full_pid: u32) -> Option<Self> {
        crate::sched::config::claim_generation(full_pid).then_some(Self {
            full_pid,
            armed: true,
        })
    }

    fn revalidate_exact(&self) -> bool {
        self.armed && crate::sched::config::generation_claim_is_exact(self.full_pid)
    }

    fn bind_cohort_exact(
        mut self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> Option<crate::sched::config::ConfigCohortGenerationCustodyV1> {
        if self.full_pid != identity.full_pid() || !self.revalidate_exact() {
            return None;
        }
        let custody = crate::sched::config::bind_cohort_generation_claim_exact(identity)?;
        self.armed = false;
        Some(custody)
    }
}

impl Drop for X86ConfigGenerationClaimV1 {
    fn drop(&mut self) {
        if self.armed && !crate::sched::config::rollback_generation_claim(self.full_pid) {
            shared_pid_generation_fail_stop();
        }
        self.armed = false;
    }
}

struct X86WaitsetGenerationClaimV1 {
    full_pid: u32,
    armed: bool,
}

impl X86WaitsetGenerationClaimV1 {
    fn try_new(full_pid: u32) -> Option<Self> {
        (crate::sched::waitset::claim_pid(full_pid)
            == crate::sched::waitset::WaitsetClaimOutcomeV1::Claimed)
            .then_some(Self {
                full_pid,
                armed: true,
            })
    }

    fn revalidate_exact(&self) -> bool {
        self.armed && crate::sched::waitset::generation_claim_is_exact(self.full_pid)
    }

    fn bind_cohort_exact(
        mut self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> Option<crate::sched::waitset::WaitsetCohortGenerationCustodyV1> {
        if self.full_pid != identity.full_pid() || !self.revalidate_exact() {
            return None;
        }
        let custody = crate::sched::waitset::bind_cohort_generation_claim_exact(identity)?;
        self.armed = false;
        Some(custody)
    }
}

impl Drop for X86WaitsetGenerationClaimV1 {
    fn drop(&mut self) {
        if self.armed && !crate::sched::waitset::rollback_pid_claim(self.full_pid) {
            shared_pid_generation_fail_stop();
        }
        self.armed = false;
    }
}

struct X86CapTableGenerationClaimV1 {
    full_pid: u32,
    armed: bool,
}

impl X86CapTableGenerationClaimV1 {
    fn try_new(full_pid: u32) -> Option<Self> {
        crate::cap::table::claim_generation(full_pid).then_some(Self {
            full_pid,
            armed: true,
        })
    }

    fn revalidate_exact(&self) -> bool {
        self.armed && crate::cap::table::generation_claim_is_exact(self.full_pid)
    }

    fn bind_cohort_exact(
        mut self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> Option<crate::cap::table::CapTableCohortGenerationCustodyV1> {
        if self.full_pid != identity.full_pid() || !self.revalidate_exact() {
            return None;
        }
        let custody = crate::cap::table::bind_cohort_generation_claim_exact(identity)?;
        self.armed = false;
        Some(custody)
    }
}

impl Drop for X86CapTableGenerationClaimV1 {
    fn drop(&mut self) {
        if self.armed && !crate::cap::table::rollback_generation_claim(self.full_pid) {
            shared_pid_generation_fail_stop();
        }
        self.armed = false;
    }
}

#[must_use = "all x86 runtime-generation claims must publish or roll back in exact reverse order"]
struct X86UnpublishedRuntimeGenerationClaimsV1 {
    // Field drop order is the required reverse rollback: cap -> waitset -> config.
    cap_table: crate::cap::table::CapTableCohortGenerationCustodyV1,
    waitset: crate::sched::waitset::WaitsetCohortGenerationCustodyV1,
    config: crate::sched::config::ConfigCohortGenerationCustodyV1,
    full_pid: u32,
}

impl X86UnpublishedRuntimeGenerationClaimsV1 {
    fn try_new(
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> Option<Self> {
        let full_pid = identity.full_pid();
        if !abi::proc::exact_pid_identity_is_valid_v1(full_pid) {
            return None;
        }
        let config_claim = X86ConfigGenerationClaimV1::try_new(full_pid)?;
        let waitset_claim = X86WaitsetGenerationClaimV1::try_new(full_pid)?;
        let cap_table_claim = X86CapTableGenerationClaimV1::try_new(full_pid)?;
        let config = config_claim.bind_cohort_exact(identity)?;
        let waitset = waitset_claim.bind_cohort_exact(identity)?;
        let cap_table = cap_table_claim.bind_cohort_exact(identity)?;
        Some(Self {
            cap_table,
            waitset,
            config,
            full_pid,
        })
    }

    fn revalidate_exact(&self) -> bool {
        self.config.identity().full_pid() == self.full_pid
            && self.waitset.identity().full_pid() == self.full_pid
            && self.cap_table.identity().full_pid() == self.full_pid
            && self.config.identity() == self.waitset.identity()
            && self.config.identity() == self.cap_table.identity()
    }

    fn materialize_hidden_before_selector_cas_infallible(
        self,
    ) -> X86HiddenRuntimeGenerationClaimsV1 {
        if !self.revalidate_exact() {
            shared_pid_generation_fail_stop();
        }
        let Self {
            cap_table,
            waitset,
            config,
            full_pid,
        } = self;
        let config = config.finish_hidden_staging_infallible();
        let waitset = waitset.finish_hidden_staging_infallible();
        let cap_table = cap_table.finish_hidden_staging_infallible();
        X86HiddenRuntimeGenerationClaimsV1 {
            full_pid,
            cap_table,
            waitset,
            config,
        }
    }
}

#[must_use = "hidden runtime claims must cross the common selector or roll back"]
struct X86HiddenRuntimeGenerationClaimsV1 {
    full_pid: u32,
    cap_table: crate::cap::table::CapTableCohortGenerationCustodyV1,
    waitset: crate::sched::waitset::WaitsetCohortGenerationCustodyV1,
    config: crate::sched::config::ConfigCohortGenerationCustodyV1,
}

impl X86HiddenRuntimeGenerationClaimsV1 {
    fn revalidate_exact(&self) -> bool {
        self.config.identity().full_pid() == self.full_pid
            && self.waitset.identity() == self.config.identity()
            && self.cap_table.identity() == self.config.identity()
            && self.config.revalidate_hidden_or_visible_exact()
            && self.waitset.revalidate_hidden_or_visible_exact()
            && self.cap_table.revalidate_hidden_or_visible_exact()
    }

    fn enter_visible_retained_ownership_infallible(
        mut self,
    ) -> X86PublishedRuntimeGenerationClaimsV1 {
        if !self.revalidate_exact() {
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        self.config.enter_visible_retained_ownership_infallible();
        self.waitset.enter_visible_retained_ownership_infallible();
        self.cap_table.enter_visible_retained_ownership_infallible();
        X86PublishedRuntimeGenerationClaimsV1 {
            full_pid: self.full_pid,
            cap_table: self.cap_table,
            waitset: self.waitset,
            config: self.config,
        }
    }
}

#[must_use = "published runtime claims must remain in exact generation custody"]
struct X86PublishedRuntimeGenerationClaimsV1 {
    full_pid: u32,
    cap_table: crate::cap::table::CapTableCohortGenerationCustodyV1,
    waitset: crate::sched::waitset::WaitsetCohortGenerationCustodyV1,
    config: crate::sched::config::ConfigCohortGenerationCustodyV1,
}

impl X86PublishedRuntimeGenerationClaimsV1 {
    fn is_published_exact(&self) -> bool {
        self.config.identity().full_pid() == self.full_pid
            && self.waitset.identity() == self.config.identity()
            && self.cap_table.identity() == self.config.identity()
            && self.config.revalidate_hidden_or_visible_exact()
            && self.waitset.revalidate_hidden_or_visible_exact()
            && self.cap_table.revalidate_hidden_or_visible_exact()
    }
}

#[must_use = "pair-member runtime claims must publish or roll back without scalar CapTable custody"]
struct X86UnpublishedRuntimeGenerationPairMemberClaimsV1 {
    // Field drop order is the required reverse rollback:
    // namespace -> waitset -> config.
    namespace: crate::namespace::UnpublishedNamespaceRootBindingCustodyV1,
    waitset: crate::sched::waitset::WaitsetCohortGenerationCustodyV1,
    config: crate::sched::config::ConfigCohortGenerationCustodyV1,
    full_pid: u32,
}

impl X86UnpublishedRuntimeGenerationPairMemberClaimsV1 {
    fn try_new_exact(
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> Option<Self> {
        let full_pid = identity.full_pid();
        if !abi::proc::exact_pid_identity_is_valid_v1(full_pid) {
            return None;
        }
        let config_claim = X86ConfigGenerationClaimV1::try_new(full_pid)?;
        let config = config_claim.bind_cohort_exact(identity)?;
        let waitset_claim = X86WaitsetGenerationClaimV1::try_new(full_pid)?;
        let waitset = waitset_claim.bind_cohort_exact(identity)?;
        let namespace =
            crate::namespace::stage_unpublished_root_namespace_binding_exact_v1(identity)?;
        Some(Self {
            namespace,
            waitset,
            config,
            full_pid,
        })
    }

    fn revalidate_exact(&self) -> bool {
        self.config.identity().full_pid() == self.full_pid
            && self.waitset.identity() == self.config.identity()
            && self.namespace.identity() == self.config.identity()
            && self.config.revalidate_claimed_exact()
            && self.waitset.revalidate_claimed_exact()
            && self.namespace.revalidate_hidden_or_visible_exact()
    }

    fn materialize_hidden_before_selector_cas_infallible(
        self,
    ) -> X86HiddenRuntimeGenerationPairMemberClaimsV1 {
        if !self.revalidate_exact() {
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        let Self {
            namespace,
            waitset,
            config,
            full_pid,
        } = self;
        let config = config.finish_hidden_staging_infallible();
        let waitset = waitset.finish_hidden_staging_infallible();
        X86HiddenRuntimeGenerationPairMemberClaimsV1 {
            full_pid,
            namespace,
            waitset,
            config,
        }
    }
}

#[must_use = "both pair-member runtime claim sets must remain non-decomposable"]
struct X86UnpublishedRuntimeGenerationPairClaimsV1 {
    identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
        X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    members: [Option<X86UnpublishedRuntimeGenerationPairMemberClaimsV1>;
        X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    armed: bool,
}

impl X86UnpublishedRuntimeGenerationPairClaimsV1 {
    fn try_new_exact(
        identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
            X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    ) -> Option<Self> {
        if !x86_initial_generation_pair_identities_are_exact_v1(identities) {
            return None;
        }
        let first =
            X86UnpublishedRuntimeGenerationPairMemberClaimsV1::try_new_exact(identities[0])?;
        let second =
            match X86UnpublishedRuntimeGenerationPairMemberClaimsV1::try_new_exact(identities[1]) {
                Some(second) => second,
                None => {
                    drop(first);
                    return None;
                }
            };
        let owner = Self {
            identities,
            members: [Some(first), Some(second)],
            armed: true,
        };
        if !owner.revalidate_exact() {
            core::mem::forget(owner);
            shared_pid_generation_fail_stop();
        }
        Some(owner)
    }

    fn revalidate_exact(&self) -> bool {
        self.armed
            && self
                .members
                .iter()
                .zip(self.identities)
                .all(|(member, identity)| {
                    member.as_ref().is_some_and(|member| {
                        member.revalidate_exact() && member.config.identity() == identity
                    })
                })
    }

    fn materialize_hidden_before_selector_cas_infallible(
        mut self,
    ) -> [X86HiddenRuntimeGenerationPairMemberClaimsV1; X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1]
    {
        if !self.revalidate_exact() {
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        let members = core::array::from_fn(|ordinal| {
            self.members[ordinal]
                .take()
                .unwrap_or_else(|| shared_pid_generation_fail_stop())
        });
        self.armed = false;
        members.map(|member| member.materialize_hidden_before_selector_cas_infallible())
    }
}

impl Drop for X86UnpublishedRuntimeGenerationPairClaimsV1 {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        for ordinal in x86_runtime_generation_pair_reverse_ordinals_v1() {
            drop(
                self.members[ordinal]
                    .take()
                    .unwrap_or_else(|| shared_pid_generation_fail_stop()),
            );
        }
        self.armed = false;
    }
}

#[must_use = "hidden pair-member runtime claims must cross the common selector or roll back"]
struct X86HiddenRuntimeGenerationPairMemberClaimsV1 {
    full_pid: u32,
    namespace: crate::namespace::UnpublishedNamespaceRootBindingCustodyV1,
    waitset: crate::sched::waitset::WaitsetCohortGenerationCustodyV1,
    config: crate::sched::config::ConfigCohortGenerationCustodyV1,
}

impl X86HiddenRuntimeGenerationPairMemberClaimsV1 {
    /// Valid both before and immediately after the common selector CAS. The
    /// namespace custody pins root while the selector is absent, then accepts
    /// an already-mutated policy binding for the same full-PID owner once the
    /// exact selector admission is present.
    fn revalidate_for_current_selector_phase_exact(&self) -> bool {
        self.config.identity().full_pid() == self.full_pid
            && self.waitset.identity() == self.config.identity()
            && self.namespace.identity() == self.config.identity()
            && self.config.revalidate_hidden_or_visible_exact()
            && self.waitset.revalidate_hidden_or_visible_exact()
            && self.namespace.revalidate_hidden_or_visible_exact()
    }

    fn enter_visible_retained_ownership_infallible(
        mut self,
    ) -> X86PublishedRuntimeGenerationPairMemberClaimsV1 {
        if !self.revalidate_for_current_selector_phase_exact() {
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        self.namespace.enter_visible_retained_ownership_infallible();
        self.config.enter_visible_retained_ownership_infallible();
        self.waitset.enter_visible_retained_ownership_infallible();
        X86PublishedRuntimeGenerationPairMemberClaimsV1 {
            full_pid: self.full_pid,
            namespace: self.namespace,
            waitset: self.waitset,
            config: self.config,
        }
    }
}

#[must_use = "published pair-member runtime claims must remain in exact generation custody"]
struct X86PublishedRuntimeGenerationPairMemberClaimsV1 {
    full_pid: u32,
    namespace: crate::namespace::UnpublishedNamespaceRootBindingCustodyV1,
    waitset: crate::sched::waitset::WaitsetCohortGenerationCustodyV1,
    config: crate::sched::config::ConfigCohortGenerationCustodyV1,
}

impl X86PublishedRuntimeGenerationPairMemberClaimsV1 {
    fn is_published_exact(&self) -> bool {
        self.config.identity().full_pid() == self.full_pid
            && self.waitset.identity() == self.config.identity()
            && self.namespace.identity() == self.config.identity()
            && self.config.revalidate_hidden_or_visible_exact()
            && self.waitset.revalidate_hidden_or_visible_exact()
            && self.namespace.revalidate_hidden_or_visible_exact()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum X86ResClaimBatchErrorV1 {
    WrongGeneration,
    CapacityExhausted,
    DuplicatePhysicalFrame,
    ResourceConflict,
    ExistingOwnerIsNotFreshAllocation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct X86ResClaimIdentityV1 {
    ordinal: u32,
    physical_frame: u64,
    resource: ResId,
    authority: ResAuthoritySnapshotV1,
}

#[must_use = "bootstrap RES claims must publish with their exact frame generation or roll back first"]
pub(crate) struct X86UnpublishedResClaimBatchV1 {
    full_pid: u32,
    root: u64,
    root_generation: u64,
    limit: usize,
    claims: Vec<ResClaimPublicationCustodyV1<'static, RES_TABLE_SIZE>>,
    identities: Vec<X86ResClaimIdentityV1>,
    terminal: bool,
}

impl X86UnpublishedResClaimBatchV1 {
    pub(crate) fn try_new(
        full_pid: u32,
        root: u64,
        root_generation: u64,
        max_claims: usize,
    ) -> Option<Self> {
        if !abi::proc::exact_pid_identity_is_valid_v1(full_pid)
            || root == 0
            || root & 0xfff != 0
            || root_generation == 0
            || max_claims == 0
            || max_claims > RES_TABLE_SIZE
        {
            return None;
        }
        let mut claims = Vec::new();
        claims.try_reserve_exact(max_claims).ok()?;
        let mut identities = Vec::new();
        identities.try_reserve_exact(max_claims).ok()?;
        Some(Self {
            full_pid,
            root,
            root_generation,
            limit: max_claims,
            claims,
            identities,
            terminal: false,
        })
    }

    pub(crate) fn checkpoint(&self) -> usize {
        if self.claims.len() != self.identities.len() {
            shared_pid_generation_fail_stop();
        }
        self.claims.len()
    }

    pub(crate) fn claim_fresh_frame_exact(
        &mut self,
        physical_frame: u64,
        expected_resource: ResId,
    ) -> Result<(), X86ResClaimBatchErrorV1> {
        if self.terminal
            || physical_frame == 0
            || physical_frame & 0xfff != 0
            || self.claims.len() != self.identities.len()
        {
            return Err(X86ResClaimBatchErrorV1::WrongGeneration);
        }
        if self.claims.len() >= self.limit {
            return Err(X86ResClaimBatchErrorV1::CapacityExhausted);
        }
        let Some(actual_resource) = crate::memory::arch::checked_pfn_res_v2(physical_frame >> 12)
        else {
            return Err(X86ResClaimBatchErrorV1::WrongGeneration);
        };
        if actual_resource != expected_resource {
            return Err(X86ResClaimBatchErrorV1::WrongGeneration);
        }
        if self.identities.iter().any(|identity| {
            identity.physical_frame == physical_frame || identity.resource == expected_resource
        }) {
            return Err(X86ResClaimBatchErrorV1::DuplicatePhysicalFrame);
        }
        let claim = crate::RES_TABLE
            .claim_with_publication_custody(expected_resource, self.full_pid)
            .map_err(|_| X86ResClaimBatchErrorV1::ResourceConflict)?;
        if claim.disposition() != ClaimDispositionV1::NewlyAcquired {
            claim.rollback_capability_publication();
            return Err(X86ResClaimBatchErrorV1::ExistingOwnerIsNotFreshAllocation);
        }
        let Some(authority) =
            claim.newly_acquired_authority_exact(expected_resource, self.full_pid)
        else {
            claim.rollback_capability_publication();
            return Err(X86ResClaimBatchErrorV1::WrongGeneration);
        };
        let ordinal = u32::try_from(self.identities.len())
            .unwrap_or_else(|_| shared_pid_generation_fail_stop());
        self.claims.push(claim);
        self.identities.push(X86ResClaimIdentityV1 {
            ordinal,
            physical_frame,
            resource: expected_resource,
            authority,
        });
        Ok(())
    }

    pub(crate) fn tail_matches_frames_exact(
        &self,
        checkpoint: usize,
        physical_frames: &[PhysFrame<Size4KiB>],
    ) -> bool {
        checkpoint <= self.identities.len()
            && self.identities.len() == checkpoint.saturating_add(physical_frames.len())
            && self.identities[checkpoint..]
                .iter()
                .zip(physical_frames)
                .enumerate()
                .all(|(offset, (identity, frame))| {
                    let physical_frame = frame.start_address().as_u64();
                    identity.ordinal
                        == u32::try_from(checkpoint.saturating_add(offset)).unwrap_or(u32::MAX)
                        && identity.physical_frame == physical_frame
                        && crate::memory::arch::checked_pfn_res_v2(physical_frame >> 12)
                            == Some(identity.resource)
                        && crate::RES_TABLE.authentication_snapshot_of(identity.resource)
                            == Some(identity.authority)
                })
    }

    pub(crate) fn rollback_to_infallible(&mut self, checkpoint: usize) {
        if self.terminal
            || checkpoint > self.claims.len()
            || self.claims.len() != self.identities.len()
        {
            shared_pid_generation_fail_stop();
        }
        while self.claims.len() > checkpoint {
            let claim = self
                .claims
                .pop()
                .unwrap_or_else(|| shared_pid_generation_fail_stop());
            let _identity = self
                .identities
                .pop()
                .unwrap_or_else(|| shared_pid_generation_fail_stop());
            claim.rollback_capability_publication();
        }
    }

    pub(crate) fn rollback_all_infallible(mut self) {
        self.rollback_to_infallible(0);
        self.terminal = true;
    }

    fn revalidate_exact(&self, full_pid: u32, root: u64, root_generation: u64) -> bool {
        !self.terminal
            && self.full_pid == full_pid
            && self.root == root
            && self.root_generation == root_generation
            && self.claims.len() == self.identities.len()
            && self
                .claims
                .iter()
                .zip(&self.identities)
                .all(|(claim, identity)| {
                    claim.disposition() == ClaimDispositionV1::NewlyAcquired
                        && claim.newly_acquired_authority_exact(identity.resource, full_pid)
                            == Some(identity.authority)
                        && crate::memory::arch::checked_pfn_res_v2(identity.physical_frame >> 12)
                            == Some(identity.resource)
                })
    }

    fn publish_hidden_closed_infallible(
        mut self,
        full_pid: u32,
        root: u64,
        root_generation: u64,
    ) -> X86HiddenPublishedResClaimBatchV1 {
        if !self.revalidate_exact(full_pid, root, root_generation) {
            shared_pid_generation_fail_stop();
        }
        let limit = self.limit;
        let claims = core::mem::take(&mut self.claims);
        let identities = core::mem::take(&mut self.identities);
        let mut hidden_claims = Vec::new();
        if hidden_claims.try_reserve_exact(claims.len()).is_err() {
            core::mem::forget(claims);
            core::mem::forget(identities);
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        for (claim_index, claim) in claims.into_iter().enumerate() {
            let identity = identities
                .get(claim_index)
                .copied()
                .unwrap_or_else(|| shared_pid_generation_fail_stop());
            let hidden = match claim.complete_hidden_publication_exact(
                identity.resource,
                full_pid,
                identity.authority,
            ) {
                Ok(hidden) => hidden,
                Err(claim) => {
                    core::mem::forget(claim);
                    core::mem::forget(hidden_claims);
                    core::mem::forget(identities);
                    core::mem::forget(self);
                    shared_pid_generation_fail_stop();
                }
            };
            hidden_claims.push(hidden);
        }
        self.terminal = true;
        X86HiddenPublishedResClaimBatchV1 {
            full_pid,
            root,
            root_generation,
            limit,
            claims: hidden_claims,
            identities,
            armed: true,
        }
    }
}

impl Drop for X86UnpublishedResClaimBatchV1 {
    fn drop(&mut self) {
        if self.terminal {
            return;
        }
        while let Some(claim) = self.claims.pop() {
            let _identity = self
                .identities
                .pop()
                .unwrap_or_else(|| shared_pid_generation_fail_stop());
            claim.rollback_capability_publication();
        }
        if !self.identities.is_empty() {
            shared_pid_generation_fail_stop();
        }
        self.terminal = true;
    }
}

#[must_use = "hidden-published bootstrap RES owners must cross the selector or roll back"]
struct X86HiddenPublishedResClaimBatchV1 {
    full_pid: u32,
    root: u64,
    root_generation: u64,
    limit: usize,
    claims: Vec<crate::cap::res_table::ResHiddenPublishedClaimCustodyV1<'static, RES_TABLE_SIZE>>,
    identities: Vec<X86ResClaimIdentityV1>,
    armed: bool,
}

impl X86HiddenPublishedResClaimBatchV1 {
    fn revalidate_exact(&self, full_pid: u32, root: u64, root_generation: u64) -> bool {
        self.armed
            && self.full_pid == full_pid
            && self.root == root
            && self.root_generation == root_generation
            && self.claims.len() == self.identities.len()
            && self
                .claims
                .iter()
                .zip(&self.identities)
                .all(|(claim, identity)| {
                    claim.resource() == identity.resource
                        && claim.owner() == full_pid
                        && claim.authority() == identity.authority
                        && claim.revalidate_hidden_or_visible_exact()
                })
    }

    fn rollback_to_unpublished_infallible(mut self) -> X86UnpublishedResClaimBatchV1 {
        if !self.revalidate_exact(self.full_pid, self.root, self.root_generation) {
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        while let Some(claim) = self.claims.pop() {
            claim.rollback_hidden_publication_infallible();
        }
        let identities = core::mem::take(&mut self.identities);
        let mut restored = match X86UnpublishedResClaimBatchV1::try_new(
            self.full_pid,
            self.root,
            self.root_generation,
            self.limit,
        ) {
            Some(restored) => restored,
            None => {
                core::mem::forget(identities);
                core::mem::forget(self);
                shared_pid_generation_fail_stop()
            }
        };
        for identity in identities {
            if restored
                .claim_fresh_frame_exact(identity.physical_frame, identity.resource)
                .is_err()
            {
                core::mem::forget(restored);
                core::mem::forget(self);
                shared_pid_generation_fail_stop();
            }
        }
        self.armed = false;
        restored
    }

    fn enter_visible_retained_ownership_infallible(mut self) -> X86PublishedResClaimBatchV1 {
        if !self.revalidate_exact(self.full_pid, self.root, self.root_generation) {
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        let admission = crate::proc::unpublished_generation::
            published_execution_generation_admission_for_pid_root(self.full_pid, self.root)
            .filter(|admission| {
                let identity = admission.identity();
                identity.full_pid() == self.full_pid
                    && identity.root_generation() == self.root_generation
            })
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        for claim in &mut self.claims {
            claim.enter_visible_retained_ownership_infallible(admission);
        }
        let claims = core::mem::take(&mut self.claims);
        let identities = core::mem::take(&mut self.identities);
        self.armed = false;
        X86PublishedResClaimBatchV1 {
            full_pid: self.full_pid,
            root: self.root,
            root_generation: self.root_generation,
            claims,
            identities,
            armed: true,
        }
    }
}

impl Drop for X86HiddenPublishedResClaimBatchV1 {
    fn drop(&mut self) {
        if self.armed {
            shared_pid_generation_fail_stop();
        }
    }
}

#[must_use = "published bootstrap RES owners must remain bound to runtime generation custody"]
struct X86PublishedResClaimBatchV1 {
    full_pid: u32,
    root: u64,
    root_generation: u64,
    claims: Vec<crate::cap::res_table::ResHiddenPublishedClaimCustodyV1<'static, RES_TABLE_SIZE>>,
    identities: Vec<X86ResClaimIdentityV1>,
    armed: bool,
}

impl X86PublishedResClaimBatchV1 {
    fn visible_claims_are_exact(&self) -> bool {
        self.claims.len() == self.identities.len()
            && self
                .claims
                .iter()
                .zip(&self.identities)
                .all(|(claim, identity)| {
                    claim.resource() == identity.resource
                        && claim.owner() == self.full_pid
                        && claim.authority() == identity.authority
                        && claim.revalidate_hidden_or_visible_exact()
                })
    }

    fn revalidate_exact(&self, full_pid: u32, root: u64, root_generation: u64) -> bool {
        self.armed
            && self.full_pid == full_pid
            && self.root == root
            && self.root_generation == root_generation
            && self.visible_claims_are_exact()
    }
}

impl Drop for X86PublishedResClaimBatchV1 {
    fn drop(&mut self) {
        if self.armed {
            shared_pid_generation_fail_stop();
        }
    }
}

#[must_use = "sealed x86 initial generation must publish or reclaim RES before frames"]
pub(crate) struct X86UnpublishedInitialGenerationV1 {
    full_pid: u32,
    root: u64,
    root_generation: u64,
    sealed_root: Option<crate::arch::x86_64::paging::BootInfoSealedUnpublishedPageTableRootV1>,
    res_claims: Option<X86UnpublishedResClaimBatchV1>,
    terminal: bool,
}

impl X86UnpublishedInitialGenerationV1 {
    pub(crate) fn try_new(
        full_pid: u32,
        sealed_root: crate::arch::x86_64::paging::BootInfoSealedUnpublishedPageTableRootV1,
        res_claims: X86UnpublishedResClaimBatchV1,
    ) -> Result<
        Self,
        (
            crate::arch::x86_64::paging::BootInfoSealedUnpublishedPageTableRootV1,
            X86UnpublishedResClaimBatchV1,
        ),
    > {
        let root = sealed_root.root();
        let root_generation = sealed_root.root_generation();
        if !abi::proc::exact_pid_identity_is_valid_v1(full_pid)
            || !res_claims.revalidate_exact(full_pid, root, root_generation)
        {
            return Err((sealed_root, res_claims));
        }
        Ok(Self {
            full_pid,
            root,
            root_generation,
            sealed_root: Some(sealed_root),
            res_claims: Some(res_claims),
            terminal: false,
        })
    }

    pub(crate) const fn full_pid(&self) -> u32 {
        self.full_pid
    }

    pub(crate) const fn root(&self) -> u64 {
        self.root
    }

    pub(crate) const fn root_generation(&self) -> u64 {
        self.root_generation
    }

    fn revalidate_exact(&self) -> bool {
        !self.terminal
            && self.sealed_root.as_ref().is_some_and(|root| {
                root.root() == self.root && root.root_generation() == self.root_generation
            })
            && self.res_claims.as_ref().is_some_and(|claims| {
                claims.revalidate_exact(self.full_pid, self.root, self.root_generation)
            })
    }

    fn into_exact_parts(
        mut self,
    ) -> (
        crate::arch::x86_64::paging::BootInfoSealedUnpublishedPageTableRootV1,
        X86UnpublishedResClaimBatchV1,
    ) {
        if !self.revalidate_exact() {
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        let sealed_root = self
            .sealed_root
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        let res_claims = self
            .res_claims
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        self.terminal = true;
        (sealed_root, res_claims)
    }

    fn from_exact_parts_infallible(
        full_pid: u32,
        sealed_root: crate::arch::x86_64::paging::BootInfoSealedUnpublishedPageTableRootV1,
        res_claims: X86UnpublishedResClaimBatchV1,
    ) -> Self {
        match Self::try_new(full_pid, sealed_root, res_claims) {
            Ok(owner) => owner,
            Err((sealed_root, res_claims)) => {
                core::mem::forget(sealed_root);
                core::mem::forget(res_claims);
                shared_pid_generation_fail_stop();
            }
        }
    }

    pub(crate) fn reclaim_infallible(
        mut self,
        frame_allocator: &mut crate::arch::x86_64::paging::SimpleFrameAllocator<'_>,
    ) {
        let claims = self
            .res_claims
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        claims.rollback_all_infallible();
        let root = self
            .sealed_root
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        if root.reclaim(frame_allocator).is_err() {
            shared_pid_generation_fail_stop();
        }
        self.terminal = true;
    }
}

impl Drop for X86UnpublishedInitialGenerationV1 {
    fn drop(&mut self) {
        if !self.terminal {
            shared_pid_generation_fail_stop();
        }
    }
}

enum X86RuntimeGenerationCustodySlotV1 {
    Reserved {
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    },
    Resident(X86RuntimeGenerationResidentV1),
}

struct X86RuntimeGenerationResidentV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    hidden_custody: Option<X86HiddenInitialRuntimeGenerationCustodyV1>,
    hidden_pair_custody: Option<X86HiddenInitialRuntimeGenerationPairMemberCustodyV1>,
    publication_receipt: Option<X86RuntimeGenerationPublicationReceiptV1>,
    pair_member: Option<X86RuntimeGenerationPairMemberV1>,
}

impl X86RuntimeGenerationResidentV1 {
    fn hidden_exact(&self) -> bool {
        self.publication_receipt.is_none()
            && self.pair_member.is_none()
            && self.hidden_pair_custody.is_none()
            && self.hidden_custody.as_ref().is_some_and(|custody| {
                custody.identity == self.identity && custody.revalidate_hidden_exact()
            })
    }
}

struct X86RuntimeGenerationPublicationReceiptV1 {
    commit_receipt: crate::proc::unpublished_generation::GenericCohortCommitReceiptV1<1>,
    custody: X86PublishedInitialRuntimeGenerationCustodyV1,
    retirement_authorities:
        crate::proc::unpublished_generation::ExecutionGenerationRuntimeRetirementAuthoritySetV1<1>,
}

impl X86RuntimeGenerationPublicationReceiptV1 {
    fn revalidate_exact(
        &self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> bool {
        self.commit_receipt.integrity_is_exact()
            && self.commit_receipt.admissions()[0].identity() == identity
            && self.retirement_authorities.identities() == [identity]
            && self.custody.identity == identity
            && self.custody.revalidate_exact()
            && crate::proc::unpublished_generation::recover_generic_cohort_commit_receipt_exact(
                self.commit_receipt.selector_identity(),
                self.commit_receipt.commit_identity(),
            ) == Some(self.commit_receipt)
    }
}

struct X86RuntimeGenerationPairPublicationReceiptV1 {
    identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
        X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    commit_receipt: crate::proc::unpublished_generation::GenericCohortCommitReceiptV1<
        X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1,
    >,
    custodies: [X86PublishedInitialRuntimeGenerationPairMemberCustodyV1;
        X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    retirement_authorities: Option<
        crate::proc::unpublished_generation::ExecutionGenerationRuntimeRetirementAuthoritySetV1<
            X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1,
        >,
    >,
}

impl X86RuntimeGenerationPairPublicationReceiptV1 {
    fn revalidate_exact(&self) -> bool {
        self.commit_receipt.integrity_is_exact()
            && self
                .commit_receipt
                .admissions()
                .iter()
                .zip(self.identities)
                .all(|(admission, identity)| admission.identity() == identity)
            && self
                .custodies
                .iter()
                .zip(self.identities)
                .all(|(custody, identity)| {
                    custody.identity == identity && custody.revalidate_exact()
                })
            && self
                .retirement_authorities
                .as_ref()
                .is_some_and(|authorities| authorities.identities() == self.identities)
            && crate::proc::unpublished_generation::recover_generic_cohort_commit_receipt_exact(
                self.commit_receipt.selector_identity(),
                self.commit_receipt.commit_identity(),
            ) == Some(self.commit_receipt)
    }
}

enum X86RuntimeGenerationPairSharedStateV1 {
    Prepared,
    Hidden,
    VisibleRetained(
        #[allow(
            dead_code,
            reason = "held while the pair runs; its owners must not be dropped"
        )]
        X86RuntimeGenerationPairPublicationReceiptV1,
    ),
    Terminal,
}

struct X86RuntimeGenerationPairSharedV1 {
    identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
        X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    state: Mutex<X86RuntimeGenerationPairSharedStateV1>,
}

struct X86RuntimeGenerationPairMemberV1 {
    ordinal: u8,
    participant_count: u8,
    peer_identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    shared: Arc<X86RuntimeGenerationPairSharedV1>,
}

impl X86RuntimeGenerationPairMemberV1 {
    fn revalidate_exact(
        &self,
        resident_identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        ordinal: usize,
        expected_shared: &Arc<X86RuntimeGenerationPairSharedV1>,
        expected_owner_count: usize,
    ) -> bool {
        ordinal < X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1
            && usize::from(self.ordinal) == ordinal
            && usize::from(self.participant_count) == X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1
            && resident_identity == expected_shared.identities[ordinal]
            && self.peer_identity == expected_shared.identities[1 - ordinal]
            && Arc::ptr_eq(&self.shared, expected_shared)
            && Arc::strong_count(&self.shared) == expected_owner_count
    }
}

const X86_RUNTIME_GENERATION_CUSTODY_CAPACITY_V1: usize = MAX_ENVS * 2;
static X86_RUNTIME_GENERATION_CUSTODY_V1: Mutex<Vec<X86RuntimeGenerationCustodySlotV1>> =
    Mutex::new(Vec::new());
static X86_EXECUTION_GENERATION_SELECTOR_OWNERS_V1: Mutex<
    Vec<crate::proc::unpublished_generation::ExecutionGenerationSelectorOwnerV1>,
> = Mutex::new(Vec::new());

pub(crate) fn prepare_x86_execution_generation_selector_v1(
    full_pid: u32,
) -> Result<
    crate::proc::unpublished_generation::PreparedExecutionGenerationSelectorV1,
    crate::proc::unpublished_generation::GenerationCohortValidationErrorV1,
> {
    let cell = u16::try_from(crate::proc::pid_index(full_pid)).map_err(|_| {
        crate::proc::unpublished_generation::GenerationCohortValidationErrorV1::
            SelectorIdentityInvalid
    })?;
    let mut owners = X86_EXECUTION_GENERATION_SELECTOR_OWNERS_V1.lock();
    let owner_index = if let Some(index) = owners
        .iter()
        .position(|owner| owner.identity().cell() == cell)
    {
        index
    } else {
        owners.try_reserve_exact(1).map_err(|_| {
            crate::proc::unpublished_generation::GenerationCohortValidationErrorV1::CommitRecordBusy
        })?;
        let owner =
            crate::proc::unpublished_generation::reserve_execution_generation_selector_owner_exact(
                cell,
            )?;
        owners.push(owner);
        owners.len() - 1
    };
    crate::proc::unpublished_generation::prepare_execution_generation_selector_exact(
        &owners[owner_index],
    )
}

#[must_use = "runtime custody reservation must commit after cohort CAS or roll back"]
struct X86RuntimeGenerationCustodyReservationV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    slots: Option<MutexGuard<'static, Vec<X86RuntimeGenerationCustodySlotV1>>>,
    slot_index: usize,
    armed: bool,
}

impl X86RuntimeGenerationCustodyReservationV1 {
    fn try_new(
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> Option<Self> {
        let mut slots = X86_RUNTIME_GENERATION_CUSTODY_V1.lock();
        if slots.len() >= X86_RUNTIME_GENERATION_CUSTODY_CAPACITY_V1
            || slots.iter().any(|slot| match slot {
                X86RuntimeGenerationCustodySlotV1::Reserved { identity: resident }
                | X86RuntimeGenerationCustodySlotV1::Resident(X86RuntimeGenerationResidentV1 {
                    identity: resident,
                    ..
                }) => resident.full_pid() == identity.full_pid(),
            })
        {
            return None;
        }
        slots.try_reserve_exact(1).ok()?;
        let slot_index = slots.len();
        slots.push(X86RuntimeGenerationCustodySlotV1::Reserved { identity });
        Some(Self {
            identity,
            slots: Some(slots),
            slot_index,
            armed: true,
        })
    }

    fn revalidate_exact(&self) -> bool {
        self.armed
            && self
                .slots
                .as_ref()
                .and_then(|slots| slots.get(self.slot_index))
                .is_some_and(|slot| {
                    matches!(
                        slot,
                        X86RuntimeGenerationCustodySlotV1::Reserved { identity }
                            if *identity == self.identity
                    )
                })
    }

    fn materialize_hidden_before_selector_cas_infallible(
        mut self,
        custody: X86HiddenInitialRuntimeGenerationCustodyV1,
    ) -> X86HiddenRuntimeGenerationCustodyHandoffV1 {
        if !self.revalidate_exact() || custody.identity != self.identity {
            core::mem::forget(self);
            core::mem::forget(custody);
            shared_pid_generation_fail_stop();
        }
        let mut slots = self
            .slots
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        let slot = slots
            .get_mut(self.slot_index)
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        if !matches!(
            slot,
            X86RuntimeGenerationCustodySlotV1::Reserved { identity }
                if *identity == self.identity
        ) {
            core::mem::forget(self);
            core::mem::forget(custody);
            shared_pid_generation_fail_stop();
        }
        *slot = X86RuntimeGenerationCustodySlotV1::Resident(X86RuntimeGenerationResidentV1 {
            identity: self.identity,
            hidden_custody: Some(custody),
            hidden_pair_custody: None,
            publication_receipt: None,
            pair_member: None,
        });
        self.armed = false;
        X86HiddenRuntimeGenerationCustodyHandoffV1 {
            identity: self.identity,
            slots: Some(slots),
            slot_index: self.slot_index,
            armed: true,
        }
    }
}

impl Drop for X86RuntimeGenerationCustodyReservationV1 {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut slots = self
            .slots
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        let removed = if slots.get(self.slot_index).is_some_and(|slot| {
            matches!(
                slot,
                X86RuntimeGenerationCustodySlotV1::Reserved { identity }
                    if *identity == self.identity
            )
        }) {
            slots.remove(self.slot_index)
        } else {
            shared_pid_generation_fail_stop()
        };
        if !matches!(
            removed,
            X86RuntimeGenerationCustodySlotV1::Reserved { identity }
                if identity == self.identity
        ) {
            core::mem::forget(removed);
            shared_pid_generation_fail_stop();
        }
        self.armed = false;
    }
}

/// Non-decomposable reservation for the two runtime registry cells of one
/// unpublished execution-generation pair.
///
/// A scalar reservation retains the registry guard through selector
/// publication. Calling that constructor twice would recursively acquire the
/// same guard. This owner instead preflights both identities, reserves both
/// tail cells under one guard, and keeps their indices stable until a later
/// exact-N compositor materializes or rolls back the complete pair.
#[must_use = "both runtime custody cells must materialize together or roll back in reverse"]
struct X86RuntimeGenerationCustodyPairReservationV1 {
    identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
        X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    slots: Option<MutexGuard<'static, Vec<X86RuntimeGenerationCustodySlotV1>>>,
    shared: Arc<X86RuntimeGenerationPairSharedV1>,
    slot_base: usize,
    armed: bool,
}

fn rollback_x86_runtime_generation_custody_pair_reservation_infallible_v1(
    identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
        X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    slots: &mut Vec<X86RuntimeGenerationCustodySlotV1>,
    slot_base: usize,
) {
    if slots.len()
        != slot_base
            .checked_add(X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1)
            .unwrap_or_else(|| shared_pid_generation_fail_stop())
    {
        shared_pid_generation_fail_stop();
    }
    for index in x86_runtime_generation_pair_reverse_ordinals_v1() {
        let slot = slots
            .pop()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        if !matches!(
            slot,
            X86RuntimeGenerationCustodySlotV1::Reserved { identity }
                if identity == identities[index]
        ) {
            core::mem::forget(slot);
            shared_pid_generation_fail_stop();
        }
    }
    if slots.len() != slot_base {
        shared_pid_generation_fail_stop();
    }
}

impl X86RuntimeGenerationCustodyPairReservationV1 {
    fn try_new_exact(
        identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
            X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    ) -> Option<Self> {
        if !x86_initial_generation_pair_identities_are_exact_v1(identities) {
            return None;
        }

        let mut slots = X86_RUNTIME_GENERATION_CUSTODY_V1.lock();
        if slots
            .len()
            .checked_add(X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1)?
            > X86_RUNTIME_GENERATION_CUSTODY_CAPACITY_V1
            || identities.iter().any(|identity| {
                slots.iter().any(|slot| match slot {
                    X86RuntimeGenerationCustodySlotV1::Reserved { identity: resident } => {
                        resident.full_pid() == identity.full_pid()
                    }
                    X86RuntimeGenerationCustodySlotV1::Resident(resident) => {
                        resident.identity.full_pid() == identity.full_pid()
                    }
                })
            })
        {
            return None;
        }
        slots
            .try_reserve_exact(X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1)
            .ok()?;
        let slot_base = slots.len();
        let shared = Arc::new(X86RuntimeGenerationPairSharedV1 {
            identities,
            state: Mutex::new(X86RuntimeGenerationPairSharedStateV1::Prepared),
        });
        for identity in identities {
            slots.push(X86RuntimeGenerationCustodySlotV1::Reserved { identity });
        }
        Some(Self {
            identities,
            slots: Some(slots),
            shared,
            slot_base,
            armed: true,
        })
    }

    fn retained_before_materialization_exact(&self) -> bool {
        self.armed
            && self.shared.identities == self.identities
            && Arc::strong_count(&self.shared) == 1
            && matches!(
                *self.shared.state.lock(),
                X86RuntimeGenerationPairSharedStateV1::Prepared
            )
            && self.slots.as_ref().is_some_and(|slots| {
                slots.len()
                    == self
                        .slot_base
                        .checked_add(X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1)
                        .unwrap_or(usize::MAX)
                    && self
                        .identities
                        .iter()
                        .enumerate()
                        .all(|(ordinal, identity)| {
                            slots.get(self.slot_base + ordinal).is_some_and(|slot| {
                                matches!(
                                    slot,
                                    X86RuntimeGenerationCustodySlotV1::Reserved {
                                        identity: resident
                                    } if resident == identity
                                )
                            })
                        })
            })
    }

    fn materialize_hidden_pair_before_selector_cas_infallible(
        mut self,
        custodies: [X86HiddenInitialRuntimeGenerationPairMemberCustodyV1;
            X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    ) -> X86HiddenRuntimeGenerationCustodyPairHandoffV1 {
        let mut slots = self
            .slots
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        let member_shared = [Arc::clone(&self.shared), Arc::clone(&self.shared)];
        let entries = core::array::from_fn(|ordinal| {
            let identity = self.identities[ordinal];
            X86RuntimeGenerationPairPreflightEntryV1 {
                ordinal,
                slot_index: self.slot_base + ordinal,
                full_pid: identity.full_pid(),
                root: identity.root(),
                pid_slot: crate::proc::pid_index(identity.full_pid()),
                identity_canonical:
                    crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                        identity.full_pid(),
                        identity.root(),
                        identity.root_generation(),
                        identity.cap_table_owner_generation(),
                    ) == Some(identity),
                identity_ordinal_exact: self.shared.identities[ordinal] == identity,
                slot_reserved_exact: slots.get(self.slot_base + ordinal).is_some_and(|slot| {
                    matches!(
                        slot,
                        X86RuntimeGenerationCustodySlotV1::Reserved { identity: resident }
                            if *resident == identity
                    )
                }),
                custody_identity_exact: custodies[ordinal].identity == identity,
                custody_hidden_exact: custodies[ordinal].revalidate_hidden_exact(),
                peer_identity_exact: self.shared.identities[1 - ordinal]
                    == self.identities[1 - ordinal],
                shared_pointer_exact: Arc::ptr_eq(&member_shared[ordinal], &self.shared),
                participant_count: self.shared.identities.len(),
            }
        });
        let mut state = self.shared.state.lock();
        if !self.armed
            || self.shared.identities != self.identities
            || !matches!(*state, X86RuntimeGenerationPairSharedStateV1::Prepared)
        {
            core::mem::forget(state);
            core::mem::forget(custodies);
            core::mem::forget(member_shared);
            core::mem::forget(slots);
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        let mut custodies = custodies.map(Some);
        let mut member_shared = member_shared.map(Some);
        let applied = for_each_x86_runtime_generation_pair_ordinal_after_preflight_v1(
            &entries,
            self.slot_base,
            slots.len(),
            X86_RUNTIME_GENERATION_CUSTODY_CAPACITY_V1,
            Arc::strong_count(&self.shared),
            |ordinal| {
                if ordinal == 0 {
                    *state = X86RuntimeGenerationPairSharedStateV1::Hidden;
                }
                let identity = self.identities[ordinal];
                slots[self.slot_base + ordinal] =
                    X86RuntimeGenerationCustodySlotV1::Resident(X86RuntimeGenerationResidentV1 {
                        identity,
                        hidden_custody: None,
                        hidden_pair_custody: Some(
                            custodies[ordinal]
                                .take()
                                .unwrap_or_else(|| shared_pid_generation_fail_stop()),
                        ),
                        publication_receipt: None,
                        pair_member: Some(X86RuntimeGenerationPairMemberV1 {
                            ordinal: u8::try_from(ordinal)
                                .unwrap_or_else(|_| shared_pid_generation_fail_stop()),
                            participant_count: u8::try_from(
                                X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1,
                            )
                            .unwrap_or_else(|_| shared_pid_generation_fail_stop()),
                            peer_identity: self.identities[1 - ordinal],
                            shared: member_shared[ordinal]
                                .take()
                                .unwrap_or_else(|| shared_pid_generation_fail_stop()),
                        }),
                    });
            },
        );
        if !applied
            || custodies.iter().any(Option::is_some)
            || member_shared.iter().any(Option::is_some)
            || !matches!(*state, X86RuntimeGenerationPairSharedStateV1::Hidden)
        {
            core::mem::forget(custodies);
            core::mem::forget(member_shared);
            core::mem::forget(state);
            core::mem::forget(slots);
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        drop(state);
        let shared = Arc::clone(&self.shared);
        self.armed = false;
        X86HiddenRuntimeGenerationCustodyPairHandoffV1 {
            identities: self.identities,
            slots: Some(slots),
            shared,
            slot_base: self.slot_base,
            armed: true,
        }
    }
}

impl Drop for X86RuntimeGenerationCustodyPairReservationV1 {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut slots = self
            .slots
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        rollback_x86_runtime_generation_custody_pair_reservation_infallible_v1(
            self.identities,
            &mut slots,
            self.slot_base,
        );
        if Arc::strong_count(&self.shared) != 1
            || self.shared.identities != self.identities
            || !matches!(
                *self.shared.state.lock(),
                X86RuntimeGenerationPairSharedStateV1::Prepared
            )
        {
            core::mem::forget(slots);
            shared_pid_generation_fail_stop();
        }
        self.armed = false;
    }
}

fn x86_runtime_generation_hidden_pair_residents_are_exact_v1(
    slots: &[X86RuntimeGenerationCustodySlotV1],
    identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
        X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    slot_base: usize,
    shared: &Arc<X86RuntimeGenerationPairSharedV1>,
    expected_owner_count: usize,
) -> bool {
    slot_base
        .checked_add(X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1)
        .is_some_and(|end| end == slots.len())
        && shared.identities == identities
        && identities.iter().enumerate().all(|(ordinal, identity)| {
            let Some(X86RuntimeGenerationCustodySlotV1::Resident(resident)) =
                slots.get(slot_base + ordinal)
            else {
                return false;
            };
            resident.identity == *identity
                && resident.publication_receipt.is_none()
                && resident.hidden_custody.is_none()
                && resident
                    .hidden_pair_custody
                    .as_ref()
                    .is_some_and(|custody| {
                        custody.identity == *identity && custody.revalidate_hidden_exact()
                    })
                && resident.pair_member.as_ref().is_some_and(|member| {
                    member.revalidate_exact(*identity, ordinal, shared, expected_owner_count)
                })
        })
}

#[must_use = "the hidden pair must cross one selector CAS or roll back both members in reverse"]
struct X86HiddenRuntimeGenerationCustodyPairHandoffV1 {
    identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
        X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    slots: Option<MutexGuard<'static, Vec<X86RuntimeGenerationCustodySlotV1>>>,
    shared: Arc<X86RuntimeGenerationPairSharedV1>,
    slot_base: usize,
    armed: bool,
}

impl X86HiddenRuntimeGenerationCustodyPairHandoffV1 {
    fn guarded_hidden_exact(&self) -> bool {
        self.armed
            && Arc::strong_count(&self.shared) == X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1 + 1
            && self.slots.as_ref().is_some_and(|slots| {
                x86_runtime_generation_hidden_pair_residents_are_exact_v1(
                    slots,
                    self.identities,
                    self.slot_base,
                    &self.shared,
                    X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1 + 1,
                )
            })
            && matches!(
                *self.shared.state.lock(),
                X86RuntimeGenerationPairSharedStateV1::Hidden
            )
    }

    fn rollback_hidden_infallible(
        mut self,
    ) -> [X86HiddenInitialRuntimeGenerationPairMemberCustodyV1;
        X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1] {
        if !self.guarded_hidden_exact()
            || self.identities.iter().any(|identity| {
                crate::proc::unpublished_generation::execution_generation_commit_is_published_exact(
                    identity.full_pid(),
                    identity.root(),
                )
            })
        {
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        let mut slots = self
            .slots
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        let mut state = self.shared.state.lock();
        if !matches!(*state, X86RuntimeGenerationPairSharedStateV1::Hidden) {
            core::mem::forget(state);
            core::mem::forget(slots);
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        *state = X86RuntimeGenerationPairSharedStateV1::Terminal;
        let mut custodies = [None, None];
        for ordinal in x86_runtime_generation_pair_reverse_ordinals_v1() {
            let slot = slots
                .pop()
                .unwrap_or_else(|| shared_pid_generation_fail_stop());
            let X86RuntimeGenerationCustodySlotV1::Resident(mut resident) = slot else {
                core::mem::forget(slot);
                core::mem::forget(state);
                core::mem::forget(slots);
                core::mem::forget(self);
                shared_pid_generation_fail_stop();
            };
            if resident.identity != self.identities[ordinal]
                || resident.publication_receipt.is_some()
            {
                core::mem::forget(resident);
                core::mem::forget(state);
                core::mem::forget(slots);
                core::mem::forget(self);
                shared_pid_generation_fail_stop();
            }
            custodies[ordinal] = Some(
                resident
                    .hidden_pair_custody
                    .take()
                    .unwrap_or_else(|| shared_pid_generation_fail_stop()),
            );
            drop(
                resident
                    .pair_member
                    .take()
                    .unwrap_or_else(|| shared_pid_generation_fail_stop()),
            );
        }
        if slots.len() != self.slot_base || Arc::strong_count(&self.shared) != 1 {
            core::mem::forget(custodies);
            core::mem::forget(state);
            core::mem::forget(slots);
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        drop(state);
        drop(slots);
        self.armed = false;
        custodies.map(|custody| custody.unwrap_or_else(|| shared_pid_generation_fail_stop()))
    }

    fn visible_transition_ready_exact(&self) -> bool {
        self.guarded_hidden_exact()
            && self.identities.iter().all(|identity| {
                crate::proc::unpublished_generation::
                    published_execution_generation_admission_for_pid_root(
                        identity.full_pid(),
                        identity.root(),
                    )
                    .is_some_and(|admission| admission.identity() == *identity)
            })
    }

    fn enter_visible_retained_ownership_infallible(
        mut self,
    ) -> X86VisibleRuntimeGenerationCustodyPairHandoffV1 {
        if !self.visible_transition_ready_exact() {
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        let slots = self
            .slots
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        let shared = Arc::clone(&self.shared);
        self.armed = false;
        X86VisibleRuntimeGenerationCustodyPairHandoffV1 {
            identities: self.identities,
            slots: Some(slots),
            shared,
            slot_base: self.slot_base,
            armed: true,
        }
    }
}

impl Drop for X86HiddenRuntimeGenerationCustodyPairHandoffV1 {
    fn drop(&mut self) {
        if self.armed {
            shared_pid_generation_fail_stop();
        }
    }
}

#[must_use = "the visible pair handoff must remain paired with its receipt and retirement authority"]
struct X86VisibleRuntimeGenerationCustodyPairHandoffV1 {
    identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
        X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    slots: Option<MutexGuard<'static, Vec<X86RuntimeGenerationCustodySlotV1>>>,
    shared: Arc<X86RuntimeGenerationPairSharedV1>,
    slot_base: usize,
    armed: bool,
}

impl Drop for X86VisibleRuntimeGenerationCustodyPairHandoffV1 {
    fn drop(&mut self) {
        if self.armed {
            shared_pid_generation_fail_stop();
        }
    }
}

impl X86VisibleRuntimeGenerationCustodyPairHandoffV1 {
    fn finish_visible_retained_infallible(
        mut self,
        commit_receipt: crate::proc::unpublished_generation::GenericCohortCommitReceiptV1<
            X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1,
        >,
        retirement_authorities:
            crate::proc::unpublished_generation::ExecutionGenerationRuntimeRetirementAuthoritySetV1<
                X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1,
            >,
    ) {
        let mut slots = self
            .slots
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        let mut state = self.shared.state.lock();
        if !self.armed
            || commit_receipt
                .admissions()
                .map(|admission| admission.identity())
                != self.identities
            || retirement_authorities.identities() != self.identities
            || !x86_runtime_generation_hidden_pair_residents_are_exact_v1(
                &slots,
                self.identities,
                self.slot_base,
                &self.shared,
                X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1 + 1,
            )
            || !matches!(*state, X86RuntimeGenerationPairSharedStateV1::Hidden)
        {
            core::mem::forget(retirement_authorities);
            core::mem::forget(state);
            core::mem::forget(slots);
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }

        let mut custodies = [None, None];
        for ordinal in 0..X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1 {
            let resident = match slots.get_mut(self.slot_base + ordinal) {
                Some(X86RuntimeGenerationCustodySlotV1::Resident(resident)) => resident,
                _ => {
                    core::mem::forget(retirement_authorities);
                    core::mem::forget(custodies);
                    core::mem::forget(state);
                    core::mem::forget(slots);
                    core::mem::forget(self);
                    shared_pid_generation_fail_stop()
                }
            };
            custodies[ordinal] = Some(
                resident
                    .hidden_pair_custody
                    .take()
                    .unwrap_or_else(|| shared_pid_generation_fail_stop())
                    .enter_visible_retained_ownership_infallible(),
            );
        }
        let receipt = X86RuntimeGenerationPairPublicationReceiptV1 {
            identities: self.identities,
            commit_receipt,
            custodies: custodies
                .map(|custody| custody.unwrap_or_else(|| shared_pid_generation_fail_stop())),
            retirement_authorities: Some(retirement_authorities),
        };
        if !receipt.revalidate_exact()
            || !x86_runtime_generation_visible_pair_residents_are_exact_v1(
                &slots,
                self.identities,
                self.slot_base,
                &self.shared,
                X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1 + 1,
            )
        {
            core::mem::forget(receipt);
            core::mem::forget(state);
            core::mem::forget(slots);
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        *state = X86RuntimeGenerationPairSharedStateV1::VisibleRetained(receipt);
        drop(state);
        drop(slots);
        self.armed = false;
    }
}

#[must_use = "hidden runtime registry custody must cross selector CAS or roll back exactly"]
struct X86HiddenRuntimeGenerationCustodyHandoffV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    slots: Option<MutexGuard<'static, Vec<X86RuntimeGenerationCustodySlotV1>>>,
    slot_index: usize,
    armed: bool,
}

impl X86HiddenRuntimeGenerationCustodyHandoffV1 {
    fn revalidate_hidden_exact(&self) -> bool {
        self.armed
            && self
                .slots
                .as_ref()
                .and_then(|slots| slots.get(self.slot_index))
                .is_some_and(|slot| {
                    matches!(
                        slot,
                        X86RuntimeGenerationCustodySlotV1::Resident(resident)
                            if resident.identity == self.identity && resident.hidden_exact()
                    )
                })
            && !crate::proc::unpublished_generation::execution_generation_commit_is_published_exact(
                self.identity.full_pid(),
                self.identity.root(),
            )
    }

    fn rollback_hidden_infallible(mut self) -> X86UnpublishedResClaimBatchV1 {
        if !self.revalidate_hidden_exact() {
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        let mut slots = self
            .slots
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        let slot = slots.remove(self.slot_index);
        let X86RuntimeGenerationCustodySlotV1::Resident(mut resident) = slot else {
            core::mem::forget(slot);
            core::mem::forget(slots);
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        };
        if resident.identity != self.identity
            || resident.publication_receipt.is_some()
            || !resident.hidden_exact()
        {
            core::mem::forget(resident);
            core::mem::forget(slots);
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        let custody = resident
            .hidden_custody
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        drop(slots);
        self.armed = false;
        custody.rollback_hidden_infallible()
    }

    fn enter_visible_retained_ownership_infallible(
        mut self,
    ) -> X86VisibleRuntimeGenerationCustodyHandoffV1 {
        let common = crate::proc::unpublished_generation::
            published_execution_generation_admission_for_pid_root(
                self.identity.full_pid(),
                self.identity.root(),
            )
            .map(|admission| admission.identity());
        if !self.armed || common != Some(self.identity) {
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        let slots = self
            .slots
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        let Some(X86RuntimeGenerationCustodySlotV1::Resident(resident)) =
            slots.get(self.slot_index)
        else {
            core::mem::forget(slots);
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        };
        if resident.identity != self.identity || !resident.hidden_exact() {
            core::mem::forget(slots);
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        self.armed = false;
        X86VisibleRuntimeGenerationCustodyHandoffV1 {
            identity: self.identity,
            slots: Some(slots),
            slot_index: self.slot_index,
            armed: true,
        }
    }
}

impl Drop for X86HiddenRuntimeGenerationCustodyHandoffV1 {
    fn drop(&mut self) {
        if self.armed {
            shared_pid_generation_fail_stop();
        }
    }
}

#[must_use = "visible runtime handoff must bind the non-decomposable retirement authority set"]
struct X86VisibleRuntimeGenerationCustodyHandoffV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    slots: Option<MutexGuard<'static, Vec<X86RuntimeGenerationCustodySlotV1>>>,
    slot_index: usize,
    armed: bool,
}

impl X86VisibleRuntimeGenerationCustodyHandoffV1 {
    fn finish_infallible(
        mut self,
        commit_receipt: crate::proc::unpublished_generation::GenericCohortCommitReceiptV1<1>,
        retirement_authorities:
            crate::proc::unpublished_generation::
                ExecutionGenerationRuntimeRetirementAuthoritySetV1<1>,
    ) {
        let recovered =
            crate::proc::unpublished_generation::recover_generic_cohort_commit_receipt_exact(
                commit_receipt.selector_identity(),
                commit_receipt.commit_identity(),
            );
        if !self.armed
            || !commit_receipt.integrity_is_exact()
            || commit_receipt.admissions()[0].identity() != self.identity
            || recovered != Some(commit_receipt)
            || retirement_authorities.identities() != [self.identity]
        {
            core::mem::forget(retirement_authorities);
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        let mut slots = self
            .slots
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        let Some(X86RuntimeGenerationCustodySlotV1::Resident(resident)) =
            slots.get_mut(self.slot_index)
        else {
            core::mem::forget(retirement_authorities);
            core::mem::forget(slots);
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        };
        if resident.identity != self.identity || !resident.hidden_exact() {
            core::mem::forget(retirement_authorities);
            core::mem::forget(slots);
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        let hidden_custody = resident
            .hidden_custody
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        let receipt = X86RuntimeGenerationPublicationReceiptV1 {
            commit_receipt,
            custody: hidden_custody.enter_visible_retained_ownership_infallible(),
            retirement_authorities,
        };
        if !receipt.revalidate_exact(self.identity) || resident.publication_receipt.is_some() {
            core::mem::forget(receipt);
            core::mem::forget(slots);
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        resident.publication_receipt = Some(receipt);
        drop(slots);
        self.armed = false;
    }
}

impl Drop for X86VisibleRuntimeGenerationCustodyHandoffV1 {
    fn drop(&mut self) {
        if self.armed {
            shared_pid_generation_fail_stop();
        }
    }
}

enum X86PreparedCreationAdmissionV1 {
    Production(
        crate::sched::execution_retirement::ProductionExecutionCreationAdmissionCohortCustodyV1,
    ),
    TestTableClosed,
}

impl X86PreparedCreationAdmissionV1 {
    fn try_new_production_exact(
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> Option<Self> {
        let reservation =
            crate::sched::execution_retirement::reserve_creation_admission(identity.full_pid())
                .ok()?;
        crate::sched::execution_retirement::bind_cohort_creation_admission_exact(
            reservation,
            identity,
        )
        .ok()
        .map(Self::Production)
    }

    fn try_new(
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        production_enabled: bool,
    ) -> Option<Self> {
        if production_enabled {
            let reservation =
                crate::sched::execution_retirement::reserve_creation_admission(identity.full_pid())
                    .ok()?;
            crate::sched::execution_retirement::bind_cohort_creation_admission_exact(
                reservation,
                identity,
            )
            .ok()
            .map(Self::Production)
        } else {
            Some(Self::TestTableClosed)
        }
    }

    fn materialize_hidden_before_selector_cas_infallible(
        self,
        creation_phase: u8,
    ) -> X86HiddenCreationAdmissionV1 {
        match self {
            Self::Production(admission) => X86HiddenCreationAdmissionV1::Production(
                admission.finish_hidden_staging_infallible(creation_phase),
            ),
            Self::TestTableClosed => X86HiddenCreationAdmissionV1::TestTableClosed,
        }
    }
}

enum X86HiddenCreationAdmissionV1 {
    Production(
        crate::sched::execution_retirement::ProductionExecutionCreationAdmissionCohortCustodyV1,
    ),
    TestTableClosed,
}

impl X86HiddenCreationAdmissionV1 {
    fn enter_visible_retained_ownership_infallible(self) -> X86PublishedCreationAdmissionV1 {
        match self {
            Self::Production(mut admission) => {
                admission.enter_visible_retained_ownership_infallible();
                X86PublishedCreationAdmissionV1::Production(admission)
            }
            Self::TestTableClosed => X86PublishedCreationAdmissionV1::TestTableClosed,
        }
    }
}

#[allow(
    dead_code,
    reason = "held while the process runs; dropping it would undo the admission"
)]
enum X86PublishedCreationAdmissionV1 {
    Production(
        crate::sched::execution_retirement::ProductionExecutionCreationAdmissionCohortCustodyV1,
    ),
    TestTableClosed,
}

#[must_use = "Proc publication owners must remain hidden until the common cohort CAS"]
struct X86PreparedProcPublicationV1 {
    full_pid: u32,
    root: u64,
    runtime_claims: X86UnpublishedRuntimeGenerationClaimsV1,
    address_identity:
        crate::proc::execution_address_identity::ProcExecutionAddressIdentityCohortCustodyV1,
    creation_admission: X86PreparedCreationAdmissionV1,
    runtime_custody: X86RuntimeGenerationCustodyReservationV1,
}

impl X86PreparedProcPublicationV1 {
    fn try_new(
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        production_enabled: bool,
    ) -> Option<Self> {
        let full_pid = identity.full_pid();
        let root = identity.root();
        let runtime_claims = X86UnpublishedRuntimeGenerationClaimsV1::try_new(identity)?;
        let address_writer =
            crate::proc::execution_address_identity::prepare_registration(full_pid, root)?;
        let address_identity =
            crate::proc::execution_address_identity::bind_cohort_registration_exact(
                address_writer,
                identity,
            )
            .ok()?;
        let creation_admission =
            X86PreparedCreationAdmissionV1::try_new(identity, production_enabled)?;
        let runtime_custody = X86RuntimeGenerationCustodyReservationV1::try_new(identity)?;
        Some(Self {
            full_pid,
            root,
            runtime_claims,
            address_identity,
            creation_admission,
            runtime_custody,
        })
    }

    fn revalidate_exact(
        &self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> bool {
        self.full_pid == identity.full_pid()
            && self.root == identity.root()
            && self.runtime_claims.revalidate_exact()
            && self.address_identity.generation_identity() == identity
            && self.runtime_custody.identity == identity
            && self.runtime_custody.revalidate_exact()
    }
}

type X86InitialGenerationResourcePartsV1 =
    crate::proc::unpublished_generation::UnpublishedGenerationResourceOwnersV1<
        crate::arch::x86_64::paging::PreparedUnpublishedPageTableRootPublicationV1,
        crate::memory::proc_mem::HiddenProcMemGenerationV1,
        X86UnpublishedResClaimBatchV1,
        X86PreparedProcPublicationV1,
        crate::arch::x86_64::paging::BootInfoSealedUnpublishedPageTableRootV1,
    >;

struct X86HiddenInitialGenerationMaterializationV1<'slot> {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    proc_slot: X86HiddenProcSlotPublicationV1<'slot>,
    page_table: crate::arch::x86_64::paging::HiddenPublishedPageTableRootCustodyV1,
    runtime: X86HiddenRuntimeGenerationCustodyHandoffV1,
}

impl X86HiddenInitialGenerationMaterializationV1<'_> {
    fn rollback_infallible(self) -> X86UnpublishedInitialGenerationV1 {
        let Self {
            identity,
            proc_slot,
            page_table,
            runtime,
        } = self;
        proc_slot.rollback_hidden_infallible();
        let res_claims = runtime.rollback_hidden_infallible();
        let sealed_root = page_table.rollback_to_unpublished_infallible();
        X86UnpublishedInitialGenerationV1::from_exact_parts_infallible(
            identity.full_pid(),
            sealed_root,
            res_claims,
        )
    }

    fn enter_visible_retained_ownership_infallible(
        self,
    ) -> X86VisibleRuntimeGenerationCustodyHandoffV1 {
        let Self {
            identity: _,
            proc_slot,
            page_table,
            runtime,
        } = self;
        page_table.enter_visible_retained_ownership_infallible();
        proc_slot.enter_visible_retained_ownership_infallible();
        runtime.enter_visible_retained_ownership_infallible()
    }
}

enum X86InitialGenerationResourceStateV1<'slot> {
    Prepared(X86InitialGenerationResourcePartsV1),
    HiddenMaterialized(X86HiddenInitialGenerationMaterializationV1<'slot>),
    VisibleRetained(X86VisibleRuntimeGenerationCustodyHandoffV1),
}

#[must_use = "x86 generation resources must roll back or cross the common selector frontier"]
pub(crate) struct X86InitialGenerationResourceOwnersV1<'slot> {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    state: Option<X86InitialGenerationResourceStateV1<'slot>>,
    armed: bool,
}

impl<'slot> X86InitialGenerationResourceOwnersV1<'slot> {
    fn prepared(parts: X86InitialGenerationResourcePartsV1) -> Self {
        Self {
            identity: parts.identity(),
            state: Some(X86InitialGenerationResourceStateV1::Prepared(parts)),
            armed: true,
        }
    }

    const fn identity(
        &self,
    ) -> crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1 {
        self.identity
    }

    fn prepared_parts(&self) -> Option<&X86InitialGenerationResourcePartsV1> {
        match self.state.as_ref()? {
            X86InitialGenerationResourceStateV1::Prepared(parts) => Some(parts),
            X86InitialGenerationResourceStateV1::HiddenMaterialized(_)
            | X86InitialGenerationResourceStateV1::VisibleRetained(_) => None,
        }
    }

    fn take_prepared_parts_infallible(&mut self) -> X86InitialGenerationResourcePartsV1 {
        if !self.armed {
            shared_pid_generation_fail_stop();
        }
        let state = self
            .state
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        match state {
            X86InitialGenerationResourceStateV1::Prepared(parts) => parts,
            X86InitialGenerationResourceStateV1::HiddenMaterialized(_)
            | X86InitialGenerationResourceStateV1::VisibleRetained(_) => {
                shared_pid_generation_fail_stop()
            }
        }
    }

    fn mark_hidden_materialized_infallible(
        &mut self,
        hidden: X86HiddenInitialGenerationMaterializationV1<'slot>,
    ) {
        if self.state.is_some() {
            shared_pid_generation_fail_stop();
        }
        self.state = Some(X86InitialGenerationResourceStateV1::HiddenMaterialized(
            hidden,
        ));
    }

    fn finish_runtime_handoff_infallible(
        mut self,
        commit_receipt: crate::proc::unpublished_generation::GenericCohortCommitReceiptV1<1>,
        retirement_authorities:
            crate::proc::unpublished_generation::
                ExecutionGenerationRuntimeRetirementAuthoritySetV1<1>,
    ) {
        if !self.armed {
            core::mem::forget(retirement_authorities);
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        let state = self
            .state
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        let X86InitialGenerationResourceStateV1::VisibleRetained(runtime) = state else {
            core::mem::forget(state);
            core::mem::forget(retirement_authorities);
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        };
        runtime.finish_infallible(commit_receipt, retirement_authorities);
        self.armed = false;
    }

    pub(crate) fn enter_visible_retained_ownership_from_common_infallible<const N: usize>(
        &mut self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        _commit_identity:
            crate::proc::unpublished_generation::ExecutionGenerationCohortCommitIdentityV1<N>,
    ) {
        if !self.armed || self.identity != identity {
            shared_pid_generation_fail_stop();
        }
        let state = self
            .state
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        let X86InitialGenerationResourceStateV1::HiddenMaterialized(hidden) = state else {
            core::mem::forget(state);
            shared_pid_generation_fail_stop();
        };
        let runtime = hidden.enter_visible_retained_ownership_infallible();
        self.state = Some(X86InitialGenerationResourceStateV1::VisibleRetained(
            runtime,
        ));
    }

    fn rollback_before_selector_infallible(mut self) -> X86UnpublishedInitialGenerationV1 {
        if !self.armed {
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        let state = self
            .state
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        self.armed = false;
        match state {
            X86InitialGenerationResourceStateV1::Prepared(parts) => {
                restore_x86_initial_generation_from_prepared_parts_infallible(parts, self.identity)
            }
            X86InitialGenerationResourceStateV1::HiddenMaterialized(hidden) => {
                hidden.rollback_infallible()
            }
            X86InitialGenerationResourceStateV1::VisibleRetained(_) => {
                shared_pid_generation_fail_stop()
            }
        }
    }
}

impl crate::proc::unpublished_generation::ExecutionGenerationBootInfoSealCustodyV1
    for X86InitialGenerationResourceOwnersV1<'_>
{
    fn bootinfo_seal_digest_exact(
        &self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> Option<[u8; 32]> {
        if self.identity != identity {
            return None;
        }
        self.prepared_parts()?.bootinfo_seal_digest_exact(identity)
    }
}

impl<const N: usize>
    crate::proc::unpublished_generation::ExecutionGenerationParticipantResourceCustodyV1<N>
    for X86InitialGenerationResourceOwnersV1<'_>
{
    fn enter_visible_retained_ownership_infallible(
        &mut self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        commit_identity:
            crate::proc::unpublished_generation::ExecutionGenerationCohortCommitIdentityV1<N>,
    ) {
        self.enter_visible_retained_ownership_from_common_infallible(identity, commit_identity);
    }
}

impl Drop for X86InitialGenerationResourceOwnersV1<'_> {
    fn drop(&mut self) {
        if self.armed {
            shared_pid_generation_fail_stop();
        }
    }
}

type X86StagedInitialGenerationV1<'slot> =
    crate::proc::unpublished_generation::UnpublishedProcessGenerationV1<
        X86InitialGenerationResourceOwnersV1<'slot>,
    >;

fn x86_initial_generation_resources_are_exact(
    resources: &X86InitialGenerationResourceOwnersV1<'_>,
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
) -> bool {
    let Some(resources) = resources.prepared_parts() else {
        return false;
    };
    let proc_mem_identity = resources.proc_mem().identity();
    resources.identity() == identity
        && resources.address_space().revalidate_exact(
            identity.full_pid(),
            identity.root(),
            identity.root_generation(),
        )
        && proc_mem_identity.full_pid() == identity.full_pid()
        && proc_mem_identity.registration_root() == identity.root()
        && resources.proc_mem().revalidate_hidden_exact()
        && resources.allocator_res().revalidate_exact(
            identity.full_pid(),
            identity.root(),
            identity.root_generation(),
        )
        && resources.cap_table().revalidate_exact(identity)
        && resources.bootinfo().root() == identity.root()
        && resources.bootinfo().root_generation() == identity.root_generation()
}

struct X86HiddenInitialRuntimeGenerationCustodyV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    proc_mem: crate::memory::proc_mem::HiddenProcMemGenerationV1,
    runtime_claims: X86HiddenRuntimeGenerationClaimsV1,
    res_claims: X86HiddenPublishedResClaimBatchV1,
    address_identity:
        crate::proc::execution_address_identity::ProcExecutionAddressIdentityCohortCustodyV1,
    creation_admission: X86HiddenCreationAdmissionV1,
}

impl X86HiddenInitialRuntimeGenerationCustodyV1 {
    fn revalidate_hidden_exact(&self) -> bool {
        let proc_mem_identity = self.proc_mem.identity();
        proc_mem_identity.full_pid() == self.identity.full_pid()
            && proc_mem_identity.registration_root() == self.identity.root()
            && self.proc_mem.revalidate_hidden_exact()
            && self.runtime_claims.revalidate_exact()
            && self.res_claims.revalidate_exact(
                self.identity.full_pid(),
                self.identity.root(),
                self.identity.root_generation(),
            )
            && self.address_identity.generation_identity() == self.identity
    }

    fn rollback_hidden_infallible(self) -> X86UnpublishedResClaimBatchV1 {
        if !self.revalidate_hidden_exact() {
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        let Self {
            identity: _,
            proc_mem,
            runtime_claims,
            res_claims,
            address_identity,
            creation_admission,
        } = self;
        drop(creation_admission);
        drop(address_identity);
        drop(runtime_claims);
        let res_claims = res_claims.rollback_to_unpublished_infallible();
        drop(proc_mem);
        res_claims
    }

    fn enter_visible_retained_ownership_infallible(
        self,
    ) -> X86PublishedInitialRuntimeGenerationCustodyV1 {
        if !self.revalidate_hidden_exact()
            || !crate::proc::unpublished_generation::execution_generation_commit_is_published_exact(
                self.identity.full_pid(),
                self.identity.root(),
            )
        {
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        let Self {
            identity,
            proc_mem,
            runtime_claims,
            res_claims,
            mut address_identity,
            creation_admission,
        } = self;
        let proc_mem = proc_mem.into_hidden_runtime_custody_infallible();
        let runtime_claims = runtime_claims.enter_visible_retained_ownership_infallible();
        let res_claims = res_claims.enter_visible_retained_ownership_infallible();
        address_identity.enter_visible_retained_ownership_infallible();
        let creation_admission = creation_admission.enter_visible_retained_ownership_infallible();
        X86PublishedInitialRuntimeGenerationCustodyV1 {
            identity,
            proc_mem,
            runtime_claims,
            res_claims,
            address_identity,
            _creation_admission: creation_admission,
        }
    }
}

struct X86PublishedInitialRuntimeGenerationCustodyV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    proc_mem: crate::memory::proc_mem::PublishedProcMemGenerationV1,
    runtime_claims: X86PublishedRuntimeGenerationClaimsV1,
    res_claims: X86PublishedResClaimBatchV1,
    address_identity:
        crate::proc::execution_address_identity::ProcExecutionAddressIdentityCohortCustodyV1,
    _creation_admission: X86PublishedCreationAdmissionV1,
}

impl X86PublishedInitialRuntimeGenerationCustodyV1 {
    fn revalidate_exact(&self) -> bool {
        self.proc_mem.revalidate_exact()
            && self.proc_mem.identity().full_pid() == self.identity.full_pid()
            && self.proc_mem.identity().registration_root() == self.identity.root()
            && self.runtime_claims.is_published_exact()
            && self.res_claims.revalidate_exact(
                self.identity.full_pid(),
                self.identity.root(),
                self.identity.root_generation(),
            )
            && crate::proc::unpublished_generation::execution_generation_commit_is_published_exact(
                self.identity.full_pid(),
                self.identity.root(),
            )
            && self.address_identity.generation_identity() == self.identity
    }
}

#[must_use = "hidden pair-member runtime custody must cross one exact selector or roll back"]
struct X86HiddenInitialRuntimeGenerationPairMemberCustodyV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    proc_mem: crate::memory::proc_mem::HiddenProcMemGenerationV1,
    runtime_claims: X86HiddenRuntimeGenerationPairMemberClaimsV1,
    res_claims: X86HiddenPublishedResClaimBatchV1,
    address_identity:
        crate::proc::execution_address_identity::ProcExecutionAddressIdentityCohortCustodyV1,
    creation_admission: X86HiddenCreationAdmissionV1,
}

impl X86HiddenInitialRuntimeGenerationPairMemberCustodyV1 {
    fn revalidate_hidden_exact(&self) -> bool {
        let proc_mem_identity = self.proc_mem.identity();
        proc_mem_identity.full_pid() == self.identity.full_pid()
            && proc_mem_identity.registration_root() == self.identity.root()
            && self.proc_mem.revalidate_hidden_exact()
            && self
                .runtime_claims
                .revalidate_for_current_selector_phase_exact()
            && self.runtime_claims.config.identity() == self.identity
            && self.res_claims.revalidate_exact(
                self.identity.full_pid(),
                self.identity.root(),
                self.identity.root_generation(),
            )
            && self.address_identity.generation_identity() == self.identity
    }

    fn rollback_hidden_infallible(self) -> X86UnpublishedResClaimBatchV1 {
        if !self.revalidate_hidden_exact() {
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        let Self {
            identity: _,
            proc_mem,
            runtime_claims,
            res_claims,
            address_identity,
            creation_admission,
        } = self;
        drop(creation_admission);
        drop(address_identity);
        drop(runtime_claims);
        let res_claims = res_claims.rollback_to_unpublished_infallible();
        drop(proc_mem);
        res_claims
    }

    fn enter_visible_retained_ownership_infallible(
        self,
    ) -> X86PublishedInitialRuntimeGenerationPairMemberCustodyV1 {
        if !self.revalidate_hidden_exact()
            || !crate::proc::unpublished_generation::execution_generation_commit_is_published_exact(
                self.identity.full_pid(),
                self.identity.root(),
            )
        {
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        let Self {
            identity,
            proc_mem,
            runtime_claims,
            res_claims,
            mut address_identity,
            creation_admission,
        } = self;
        let proc_mem = proc_mem.into_hidden_runtime_custody_infallible();
        let runtime_claims = runtime_claims.enter_visible_retained_ownership_infallible();
        let res_claims = res_claims.enter_visible_retained_ownership_infallible();
        address_identity.enter_visible_retained_ownership_infallible();
        let creation_admission = creation_admission.enter_visible_retained_ownership_infallible();
        X86PublishedInitialRuntimeGenerationPairMemberCustodyV1 {
            identity,
            proc_mem,
            runtime_claims,
            res_claims,
            address_identity,
            _creation_admission: creation_admission,
        }
    }
}

struct X86PublishedInitialRuntimeGenerationPairMemberCustodyV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    proc_mem: crate::memory::proc_mem::PublishedProcMemGenerationV1,
    runtime_claims: X86PublishedRuntimeGenerationPairMemberClaimsV1,
    res_claims: X86PublishedResClaimBatchV1,
    address_identity:
        crate::proc::execution_address_identity::ProcExecutionAddressIdentityCohortCustodyV1,
    _creation_admission: X86PublishedCreationAdmissionV1,
}

impl X86PublishedInitialRuntimeGenerationPairMemberCustodyV1 {
    fn revalidate_exact(&self) -> bool {
        self.proc_mem.revalidate_exact()
            && self.proc_mem.identity().full_pid() == self.identity.full_pid()
            && self.proc_mem.identity().registration_root() == self.identity.root()
            && self.runtime_claims.is_published_exact()
            && self.runtime_claims.config.identity() == self.identity
            && self.res_claims.revalidate_exact(
                self.identity.full_pid(),
                self.identity.root(),
                self.identity.root_generation(),
            )
            && crate::proc::unpublished_generation::execution_generation_commit_is_published_exact(
                self.identity.full_pid(),
                self.identity.root(),
            )
            && self.address_identity.generation_identity() == self.identity
    }
}

fn x86_runtime_generation_visible_pair_residents_are_exact_v1(
    slots: &[X86RuntimeGenerationCustodySlotV1],
    identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
        X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    slot_base: usize,
    shared: &Arc<X86RuntimeGenerationPairSharedV1>,
    expected_owner_count: usize,
) -> bool {
    shared.identities == identities
        && Arc::strong_count(shared) == expected_owner_count
        && identities.iter().enumerate().all(|(ordinal, identity)| {
            let Some(X86RuntimeGenerationCustodySlotV1::Resident(resident)) =
                slots.get(slot_base + ordinal)
            else {
                return false;
            };
            resident.identity == *identity
                && resident.hidden_custody.is_none()
                && resident.hidden_pair_custody.is_none()
                && resident.publication_receipt.is_none()
                && resident.pair_member.as_ref().is_some_and(|member| {
                    member.revalidate_exact(*identity, ordinal, shared, expected_owner_count)
                })
        })
}

fn restore_x86_initial_generation_from_prepared_parts_infallible(
    resources: X86InitialGenerationResourcePartsV1,
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
) -> X86UnpublishedInitialGenerationV1 {
    if resources.identity() != identity {
        core::mem::forget(resources);
        shared_pid_generation_fail_stop();
    }
    let (page_table, proc_mem, res_claims, proc_publication, sealed_root) = resources.into_parts();
    drop(proc_publication);
    drop(proc_mem);
    drop(page_table);
    X86UnpublishedInitialGenerationV1::from_exact_parts_infallible(
        identity.full_pid(),
        sealed_root,
        res_claims,
    )
}

fn rollback_x86_staged_initial_generation_infallible(
    staged: X86StagedInitialGenerationV1<'_>,
) -> X86UnpublishedInitialGenerationV1 {
    let identity = staged.identity();
    let prepared = staged
        .prepare_rollback_before_cas(identity)
        .unwrap_or_else(|(_, staged)| {
            core::mem::forget(staged);
            shared_pid_generation_fail_stop();
        });
    let mut restored = None;
    let _receipt = prepared.finish_fully_rolled_back(|resources, receipt_identity| {
        let resources = resources.unwrap_or_else(|| shared_pid_generation_fail_stop());
        if resources.identity() != receipt_identity {
            core::mem::forget(resources);
            shared_pid_generation_fail_stop();
        }
        restored = Some(resources.rollback_before_selector_infallible());
        crate::proc::unpublished_generation::GenerationRollbackReceiptV1::new(
            receipt_identity,
            5,
            true,
        )
    });
    restored.unwrap_or_else(|| shared_pid_generation_fail_stop())
}

fn rollback_x86_prepared_initial_generation_cohort_infallible(
    cohort: crate::proc::unpublished_generation::PreparedExecutionGenerationCohortV1<
        X86InitialGenerationResourceOwnersV1<'_>,
        crate::proc::unpublished_generation::NoEndpointSetCohortCustodyV1<1>,
        1,
    >,
) -> X86UnpublishedInitialGenerationV1 {
    let commit_identity = cohort.commit_identity();
    let mut restored = None;
    let _receipt = cohort
        .rollback_all_before_cas(commit_identity, |[resources], auxiliary, [identity]| {
            drop(auxiliary);
            if resources.identity() != identity {
                core::mem::forget(resources);
                shared_pid_generation_fail_stop();
            }
            restored = Some(resources.rollback_before_selector_infallible());
            [
                crate::proc::unpublished_generation::GenerationRollbackReceiptV1::new(
                    identity, 5, true,
                ),
            ]
        })
        .unwrap_or_else(|(_, cohort)| {
            core::mem::forget(cohort);
            shared_pid_generation_fail_stop();
        });
    restored.unwrap_or_else(|| shared_pid_generation_fail_stop())
}

fn prepare_x86_staged_initial_generation<'slot>(
    owner: X86UnpublishedInitialGenerationV1,
    production_enabled: bool,
) -> Result<X86StagedInitialGenerationV1<'slot>, (ProcError, X86UnpublishedInitialGenerationV1)> {
    if !owner.revalidate_exact() {
        return Err((ProcError::InvalidPid, owner));
    }
    let full_pid = owner.full_pid();
    let root = owner.root();
    let root_generation = owner.root_generation();
    let Some(identity) =
        crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
            full_pid,
            root,
            root_generation,
            u64::from(full_pid),
        )
    else {
        return Err((ProcError::InvalidPid, owner));
    };
    let (sealed_root, res_claims) = owner.into_exact_parts();
    let Some(page_table) =
        crate::arch::x86_64::paging::prepare_unpublished_page_table_root_publication_v1(
            full_pid,
            &sealed_root,
        )
    else {
        return Err((
            ProcError::Busy,
            X86UnpublishedInitialGenerationV1::from_exact_parts_infallible(
                full_pid,
                sealed_root,
                res_claims,
            ),
        ));
    };
    let Some(proc_mem) =
        crate::memory::proc_mem::reserve_unpublished_proc_mem_generation_v1(full_pid, root)
    else {
        drop(page_table);
        return Err((
            ProcError::Busy,
            X86UnpublishedInitialGenerationV1::from_exact_parts_infallible(
                full_pid,
                sealed_root,
                res_claims,
            ),
        ));
    };
    let proc_mem_identity = proc_mem.identity();
    let proc_mem = match proc_mem.stage_hidden_exact(proc_mem_identity) {
        Ok(proc_mem) => proc_mem,
        Err(proc_mem) => {
            drop(proc_mem);
            drop(page_table);
            return Err((
                ProcError::Busy,
                X86UnpublishedInitialGenerationV1::from_exact_parts_infallible(
                    full_pid,
                    sealed_root,
                    res_claims,
                ),
            ));
        }
    };
    let Some(proc_publication) =
        X86PreparedProcPublicationV1::try_new(identity, production_enabled)
    else {
        drop(proc_mem);
        drop(page_table);
        return Err((
            ProcError::Busy,
            X86UnpublishedInitialGenerationV1::from_exact_parts_infallible(
                full_pid,
                sealed_root,
                res_claims,
            ),
        ));
    };
    let reservation =
        crate::proc::unpublished_generation::UnpublishedProcessGenerationV1::reserve(identity);
    let resources = X86InitialGenerationResourceOwnersV1::prepared(
        crate::proc::unpublished_generation::UnpublishedGenerationResourceOwnersV1::new(
            identity,
            page_table,
            proc_mem,
            res_claims,
            proc_publication,
            sealed_root,
        ),
    );
    match reservation.stage_exact_resources::<1, _>(identity, resources) {
        Ok(staged) => Ok(staged),
        Err((_, reservation, resources)) => {
            let owner = resources.rollback_before_selector_infallible();
            let rollback = reservation
                .prepare_rollback_before_cas(identity)
                .unwrap_or_else(|(_, reservation)| {
                    core::mem::forget(reservation);
                    shared_pid_generation_fail_stop();
                });
            let _receipt = rollback.finish_fully_rolled_back(|resources, receipt_identity| {
                if resources.is_some() || receipt_identity != identity {
                    shared_pid_generation_fail_stop();
                }
                crate::proc::unpublished_generation::GenerationRollbackReceiptV1::new(
                    receipt_identity,
                    0,
                    true,
                )
            });
            Err((ProcError::Busy, owner))
        }
    }
}

// Reserved PID slots (index 0..RESERVED_PID_BOUND-1) are fixed to kernel/libOS
// service processes: 0=kernel, 1=OrchestratorOS, 2=DisplayOS, 3=StorageOS, 4=NetworkOS, 5=DiagnosticsOS.
pub const RESERVED_PID_BOUND: usize = abi::proc::PID_RESERVED_SERVICE_BOUND_V1;
pub const PID_INDEX_BITS: u32 = abi::proc::PID_INDEX_BITS_V1;
const PID_GENERATION_BITS: u32 = abi::proc::PID_GENERATION_BITS_V1;
const PID_INDEX_MASK: u32 = abi::proc::PID_SLOT_MASK_V1;
pub const MAX_ENVS: usize = abi::proc::PID_SLOT_COUNT_V1;

// Scheduler/namespace は DisplayOS/StorageOS/NetworkOS を通常タスクとして扱うため、
// ユーザ扱いの開始インデックスは 2 (DisplayOS) とする。
pub const FIRST_USER_PID_INDEX: usize = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProcEntry {
    pub cr3_phys: u64,
    pub entry: u64,
    pub stack: u64,
    pub creation_creator_pid: u32,
    pub creation_phase: u8,
    pub creation_reserved: [u8; 3],
    pub creation_abort_res_id: u32,
    pub creation_root: u64,
}

impl ProcEntry {
    pub const fn new() -> Self {
        Self {
            cr3_phys: 0,
            entry: 0,
            stack: 0,
            creation_creator_pid: 0,
            creation_phase: abi::proc::ENV_CREATION_PHASE_COMMITTED,
            creation_reserved: [0; 3],
            creation_abort_res_id: 0,
            creation_root: 0,
        }
    }
}

type X86InitialGenerationIdentityPairV1 =
    [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1;
        X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1];
type X86InitialGenerationProcEntryPairV1 =
    [ProcEntry; X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1];

#[derive(Clone, Copy)]
struct ProcSlot {
    entry: ProcEntry,
    cohort_identity: Option<crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1>,
    #[cfg(target_arch = "x86_64")]
    tf: TrapFrame,
    #[cfg(target_arch = "x86_64")]
    tf_valid: bool,
    generation: u16,
    reservation_active: bool,
}

impl ProcSlot {
    const fn vacant() -> Self {
        Self {
            entry: ProcEntry::new(),
            cohort_identity: None,
            #[cfg(target_arch = "x86_64")]
            tf: TrapFrame::zeroed(),
            #[cfg(target_arch = "x86_64")]
            tf_valid: false,
            generation: 0,
            reservation_active: false,
        }
    }
}

fn proc_slot_visible_pid_exact(index: usize, slot: &ProcSlot) -> Option<u32> {
    if !slot.reservation_active
        || slot.entry.cr3_phys == 0
        || !abi::proc::env_creation_phase_is_valid_v1(slot.entry.creation_phase)
    {
        return None;
    }
    let pid = encode_pid(index, slot.generation);
    let identity = slot.cohort_identity?;
    if identity.full_pid() != pid || identity.root() != slot.entry.cr3_phys {
        return None;
    }
    crate::proc::unpublished_generation::published_execution_generation_admission_for_pid_root(
        pid,
        slot.entry.cr3_phys,
    )
    .filter(|admission| admission.identity() == identity)
    .map(|_| pid)
}

#[must_use = "hidden Proc slot publication must cross the selector or roll back"]
struct X86HiddenProcSlotPublicationV1<'slot> {
    slot: &'slot mut ProcSlot,
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    armed: bool,
}

impl<'slot> X86HiddenProcSlotPublicationV1<'slot> {
    fn stage_infallible(
        slot: &'slot mut ProcSlot,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        mut entry: ProcEntry,
    ) -> Self {
        let (index, generation) = decode_pid(identity.full_pid());
        if slot.reservation_active
            || index >= RESERVED_PID_BOUND
            || generation != 0
            || entry.cr3_phys != 0
            || identity.root() == 0
        {
            shared_pid_generation_fail_stop();
        }
        entry.cr3_phys = identity.root();
        slot.entry = entry;
        slot.cohort_identity = Some(identity);
        slot.reservation_active = true;
        slot.generation = generation;
        #[cfg(target_arch = "x86_64")]
        {
            slot.tf = TrapFrame::zeroed();
            slot.tf_valid = false;
        }
        Self {
            slot,
            identity,
            armed: true,
        }
    }

    fn rollback_hidden_infallible(mut self) {
        if !self.armed
            || self.slot.cohort_identity != Some(self.identity)
            || self.slot.entry.cr3_phys != self.identity.root()
            || crate::proc::unpublished_generation::execution_generation_commit_is_published_exact(
                self.identity.full_pid(),
                self.identity.root(),
            )
        {
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        let generation = self.slot.generation;
        *self.slot = ProcSlot::vacant();
        self.slot.generation = generation;
        self.armed = false;
    }

    fn enter_visible_retained_ownership_infallible(mut self) {
        let index = crate::proc::pid_index(self.identity.full_pid());
        if !self.armed
            || self.slot.cohort_identity != Some(self.identity)
            || proc_slot_visible_pid_exact(index, self.slot) != Some(self.identity.full_pid())
        {
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        self.armed = false;
    }
}

impl Drop for X86HiddenProcSlotPublicationV1<'_> {
    fn drop(&mut self) {
        if self.armed {
            shared_pid_generation_fail_stop();
        }
    }
}

fn x86_proc_slot_pair_preflight_entries_v1(
    table: &ProcTable,
    identities: X86InitialGenerationIdentityPairV1,
    entries: X86InitialGenerationProcEntryPairV1,
) -> [X86ProcSlotPairPreflightEntryV1; X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1] {
    core::array::from_fn(|ordinal| {
        let identity = identities[ordinal];
        let entry = entries[ordinal];
        let (slot_index, generation) = decode_pid(identity.full_pid());
        let slot = table.slots.get(slot_index);
        X86ProcSlotPairPreflightEntryV1 {
            ordinal,
            slot_index,
            decoded_slot_index: crate::proc::pid_index(identity.full_pid()),
            decoded_generation: generation,
            full_pid: identity.full_pid(),
            root: identity.root(),
            identity_canonical:
                crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                    identity.full_pid(),
                    identity.root(),
                    identity.root_generation(),
                    identity.cap_table_owner_generation(),
                ) == Some(identity),
            reserved_slot_index: slot_index < RESERVED_PID_BOUND,
            slot_reservation_inactive: slot.is_some_and(|slot| !slot.reservation_active),
            slot_generation_zero: slot.is_some_and(|slot| slot.generation == 0),
            slot_entry_root_zero: slot.is_some_and(|slot| slot.entry.cr3_phys == 0),
            slot_identity_empty: slot.is_some_and(|slot| slot.cohort_identity.is_none()),
            entry_root_zero: entry.cr3_phys == 0,
            entry_creation_phase_exact: abi::proc::env_creation_phase_is_valid_v1(
                entry.creation_phase,
            ),
        }
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum X86HiddenProcSlotPairPublicationPhaseV1 {
    Hidden,
    VisibleRetained,
    Terminal,
}

/// Exact-two ProcSlot publication under one retained ProcTable writer.
///
/// Both reserved generation-zero slots are validated before ordinal 0 is
/// changed. Keeping the table borrow in one owner prevents two scalar
/// publications from being recombined or interleaved across the selector
/// frontier.
#[must_use = "both hidden Proc slots must become visible together or roll back 1 then 0"]
struct X86HiddenProcSlotPairPublicationV1 {
    table: Option<MutexGuard<'static, ProcTable>>,
    identities: X86InitialGenerationIdentityPairV1,
    slot_indices: [usize; X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    phase: X86HiddenProcSlotPairPublicationPhaseV1,
}

impl X86HiddenProcSlotPairPublicationV1 {
    fn stage_pair_with_retained_table_after_preflight_infallible(
        mut table: MutexGuard<'static, ProcTable>,
        identities: X86InitialGenerationIdentityPairV1,
        entries: X86InitialGenerationProcEntryPairV1,
        preflight: [X86ProcSlotPairPreflightEntryV1; X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    ) -> Self {
        if preflight != x86_proc_slot_pair_preflight_entries_v1(&table, identities, entries)
            || !x86_proc_slot_pair_preflight_is_exact_v1(&preflight)
        {
            core::mem::forget(table);
            shared_pid_generation_fail_stop();
        }
        let applied =
            for_each_x86_proc_slot_pair_ordinal_after_preflight_v1(&preflight, |ordinal| {
                let identity = identities[ordinal];
                let mut entry = entries[ordinal];
                let slot = table
                    .slots
                    .get_mut(preflight[ordinal].slot_index)
                    .unwrap_or_else(|| shared_pid_generation_fail_stop());
                entry.cr3_phys = identity.root();
                slot.entry = entry;
                slot.cohort_identity = Some(identity);
                slot.reservation_active = true;
                slot.generation = preflight[ordinal].decoded_generation;
                #[cfg(target_arch = "x86_64")]
                {
                    slot.tf = TrapFrame::zeroed();
                    slot.tf_valid = false;
                }
            });
        if !applied {
            drop(table);
            shared_pid_generation_fail_stop();
        }
        let owner = Self {
            table: Some(table),
            identities,
            slot_indices: preflight.map(|entry| entry.slot_index),
            phase: X86HiddenProcSlotPairPublicationPhaseV1::Hidden,
        };
        if !owner.hidden_exact() {
            core::mem::forget(owner);
            shared_pid_generation_fail_stop();
        }
        owner
    }

    fn staged_slots_exact(&self) -> bool {
        self.slot_indices[0] != self.slot_indices[1]
            && self.table.as_ref().is_some_and(|table| {
                self.slot_indices
                    .into_iter()
                    .zip(self.identities)
                    .all(|(slot_index, identity)| {
                        let (decoded_index, generation) = decode_pid(identity.full_pid());
                        slot_index == decoded_index
                            && slot_index < RESERVED_PID_BOUND
                            && generation == 0
                            && table.slots.get(slot_index).is_some_and(|slot| {
                                slot.reservation_active
                                    && slot.generation == generation
                                    && slot.cohort_identity == Some(identity)
                                    && slot.entry.cr3_phys == identity.root()
                                    && abi::proc::env_creation_phase_is_valid_v1(
                                        slot.entry.creation_phase,
                                    )
                            })
                    })
            })
    }

    fn hidden_exact(&self) -> bool {
        self.phase == X86HiddenProcSlotPairPublicationPhaseV1::Hidden
            && self.staged_slots_exact()
            && self.identities.iter().all(|identity| {
                crate::proc::unpublished_generation::
                    published_execution_generation_admission_for_pid_root(
                        identity.full_pid(),
                        identity.root(),
                    )
                    .is_none()
            })
    }

    fn visible_retained_exact(&self) -> bool {
        self.phase == X86HiddenProcSlotPairPublicationPhaseV1::VisibleRetained
            && self.staged_slots_exact()
            && self.table.as_ref().is_some_and(|table| {
                self.slot_indices
                    .into_iter()
                    .zip(self.identities)
                    .all(|(slot_index, identity)| {
                        proc_slot_visible_pid_exact(
                            slot_index,
                            table
                                .slots
                                .get(slot_index)
                                .unwrap_or_else(|| shared_pid_generation_fail_stop()),
                        ) == Some(identity.full_pid())
                    })
            })
    }

    fn visible_transition_ready_exact(&self) -> bool {
        self.phase == X86HiddenProcSlotPairPublicationPhaseV1::Hidden
            && self.staged_slots_exact()
            && self.table.as_ref().is_some_and(|table| {
                self.slot_indices
                    .into_iter()
                    .zip(self.identities)
                    .all(|(slot_index, identity)| {
                        proc_slot_visible_pid_exact(
                            slot_index,
                            table
                                .slots
                                .get(slot_index)
                                .unwrap_or_else(|| shared_pid_generation_fail_stop()),
                        ) == Some(identity.full_pid())
                    })
            })
    }

    fn rollback_hidden_infallible(mut self) {
        if !self.hidden_exact() {
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        let table = self
            .table
            .as_mut()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        for ordinal in x86_runtime_generation_pair_reverse_ordinals_v1() {
            let slot = table
                .slots
                .get_mut(self.slot_indices[ordinal])
                .unwrap_or_else(|| shared_pid_generation_fail_stop());
            let generation = slot.generation;
            *slot = ProcSlot::vacant();
            slot.generation = generation;
        }
        if self.slot_indices.into_iter().any(|slot_index| {
            table.slots.get(slot_index).is_none_or(|slot| {
                slot.reservation_active
                    || slot.generation != 0
                    || slot.entry.cr3_phys != 0
                    || slot.cohort_identity.is_some()
            })
        }) {
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        self.phase = X86HiddenProcSlotPairPublicationPhaseV1::Terminal;
        drop(self.table.take());
    }

    /// Post-selector-CAS owner-local transition. The slots become visible only
    /// through the already-published exact admissions.
    fn enter_visible_retained_ownership_infallible(&mut self) {
        if !self.visible_transition_ready_exact() {
            shared_pid_generation_fail_stop();
        }
        self.phase = X86HiddenProcSlotPairPublicationPhaseV1::VisibleRetained;
        if !self.visible_retained_exact() {
            shared_pid_generation_fail_stop();
        }
    }

    fn finish_runtime_handoff_infallible(mut self) {
        if !self.visible_retained_exact() || self.table.is_none() {
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        self.phase = X86HiddenProcSlotPairPublicationPhaseV1::Terminal;
        drop(self.table.take());
    }
}

impl Drop for X86HiddenProcSlotPairPublicationV1 {
    fn drop(&mut self) {
        if self.phase != X86HiddenProcSlotPairPublicationPhaseV1::Terminal || self.table.is_some() {
            shared_pid_generation_fail_stop();
        }
    }
}

/// Architecture-global reservations acquired before the generic cohort gate.
///
/// This move-only owner fixes the lock order at ProcTable -> runtime registry
/// -> generic cohort. The writer-gated materializer may only consume these
/// already-held owners; it cannot reacquire either architecture-global lock.
#[must_use = "the prepared pair reservation must materialize or release runtime then ProcTable"]
struct X86PreparedInitialGenerationPairCompositeReservationV1 {
    identities: X86InitialGenerationIdentityPairV1,
    entries: X86InitialGenerationProcEntryPairV1,
    table: Option<MutexGuard<'static, ProcTable>>,
    proc_preflight: [X86ProcSlotPairPreflightEntryV1; X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    runtime_reservation: Option<X86RuntimeGenerationCustodyPairReservationV1>,
    armed: bool,
}

impl X86PreparedInitialGenerationPairCompositeReservationV1 {
    fn try_new_exact(
        identities: X86InitialGenerationIdentityPairV1,
        entries: X86InitialGenerationProcEntryPairV1,
    ) -> Result<Self, X86InitialGenerationProcEntryPairV1> {
        if !x86_initial_generation_pair_identities_are_exact_v1(identities) {
            return Err(entries);
        }
        let table = PROC_TABLE.lock();
        let proc_preflight = x86_proc_slot_pair_preflight_entries_v1(&table, identities, entries);
        if !x86_proc_slot_pair_preflight_is_exact_v1(&proc_preflight) {
            drop(table);
            return Err(entries);
        }
        let runtime_reservation =
            match X86RuntimeGenerationCustodyPairReservationV1::try_new_exact(identities) {
                Some(reservation) => reservation,
                None => {
                    drop(table);
                    return Err(entries);
                }
            };
        let owner = Self {
            identities,
            entries,
            table: Some(table),
            proc_preflight,
            runtime_reservation: Some(runtime_reservation),
            armed: true,
        };
        if !owner.retained_before_materialization_exact() {
            core::mem::forget(owner);
            shared_pid_generation_fail_stop();
        }
        Ok(owner)
    }

    fn retained_before_materialization_exact(&self) -> bool {
        self.armed
            && x86_initial_generation_pair_identities_are_exact_v1(self.identities)
            && x86_proc_slot_pair_preflight_is_exact_v1(&self.proc_preflight)
            && self.table.as_ref().is_some_and(|table| {
                self.proc_preflight
                    == x86_proc_slot_pair_preflight_entries_v1(table, self.identities, self.entries)
            })
            && self
                .runtime_reservation
                .as_ref()
                .is_some_and(|reservation| {
                    reservation.identities == self.identities
                        && reservation.retained_before_materialization_exact()
                })
    }

    fn into_materializer_parts_infallible(
        mut self,
    ) -> (
        X86InitialGenerationIdentityPairV1,
        X86InitialGenerationProcEntryPairV1,
        MutexGuard<'static, ProcTable>,
        [X86ProcSlotPairPreflightEntryV1; X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
        X86RuntimeGenerationCustodyPairReservationV1,
    ) {
        if !self.retained_before_materialization_exact() {
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        let table = self
            .table
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        let runtime_reservation = self
            .runtime_reservation
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        self.armed = false;
        (
            self.identities,
            self.entries,
            table,
            self.proc_preflight,
            runtime_reservation,
        )
    }

    fn rollback_before_materialization_infallible(mut self) {
        if !self.retained_before_materialization_exact() {
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        let runtime_reservation = self
            .runtime_reservation
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        drop(runtime_reservation);
        drop(
            self.table
                .take()
                .unwrap_or_else(|| shared_pid_generation_fail_stop()),
        );
        self.armed = false;
    }
}

impl Drop for X86PreparedInitialGenerationPairCompositeReservationV1 {
    fn drop(&mut self) {
        if self.armed || self.table.is_some() || self.runtime_reservation.is_some() {
            shared_pid_generation_fail_stop();
        }
    }
}

/// One move-only pre-CAS owner for the exact-two x86 runtime and ProcSlot
/// publications.
///
/// The retained ProcTable writer establishes the existing global lock order.
/// Both ProcSlots and both pair-member custodies are fully preflighted before
/// the runtime registry changes 0 then 1, followed by the ProcSlots 0 then 1.
#[must_use = "the hidden x86 pair must cross one exact selector or roll back ProcSlots then runtime"]
struct X86HiddenInitialGenerationPairCompositeV1 {
    identities: X86InitialGenerationIdentityPairV1,
    proc_slots: Option<X86HiddenProcSlotPairPublicationV1>,
    runtime: Option<X86HiddenRuntimeGenerationCustodyPairHandoffV1>,
    armed: bool,
}

impl X86HiddenInitialGenerationPairCompositeV1 {
    fn materialize_prepared_before_selector_cas_infallible(
        reservation: X86PreparedInitialGenerationPairCompositeReservationV1,
        custodies: [X86HiddenInitialRuntimeGenerationPairMemberCustodyV1;
            X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    ) -> Self {
        if !reservation.retained_before_materialization_exact()
            || !x86_initial_generation_pair_identities_are_exact_v1(reservation.identities)
            || custodies
                .iter()
                .zip(reservation.identities)
                .any(|(custody, identity)| {
                    custody.identity != identity || !custody.revalidate_hidden_exact()
                })
        {
            core::mem::forget(reservation);
            core::mem::forget(custodies);
            shared_pid_generation_fail_stop();
        }
        let (identities, entries, table, proc_preflight, runtime_reservation) =
            reservation.into_materializer_parts_infallible();
        let runtime =
            runtime_reservation.materialize_hidden_pair_before_selector_cas_infallible(custodies);
        let proc_slots =
            X86HiddenProcSlotPairPublicationV1::
                stage_pair_with_retained_table_after_preflight_infallible(
                    table,
                    identities,
                    entries,
                    proc_preflight,
                );
        let owner = Self {
            identities,
            proc_slots: Some(proc_slots),
            runtime: Some(runtime),
            armed: true,
        };
        if !owner.hidden_exact() {
            core::mem::forget(owner);
            shared_pid_generation_fail_stop();
        }
        owner
    }

    fn hidden_exact(&self) -> bool {
        self.armed
            && self.proc_slots.as_ref().is_some_and(|proc_slots| {
                proc_slots.identities == self.identities && proc_slots.hidden_exact()
            })
            && self.runtime.as_ref().is_some_and(|runtime| {
                runtime.identities == self.identities && runtime.guarded_hidden_exact()
            })
    }

    fn visible_transition_ready_exact(&self) -> bool {
        self.armed
            && self.proc_slots.as_ref().is_some_and(|proc_slots| {
                proc_slots.identities == self.identities
                    && proc_slots.visible_transition_ready_exact()
            })
            && self.runtime.as_ref().is_some_and(|runtime| {
                runtime.identities == self.identities && runtime.visible_transition_ready_exact()
            })
    }

    fn rollback_hidden_infallible(
        mut self,
    ) -> [X86HiddenInitialRuntimeGenerationPairMemberCustodyV1;
        X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1] {
        if !self.hidden_exact() {
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        let proc_slots = self
            .proc_slots
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        let runtime = self
            .runtime
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        proc_slots.rollback_hidden_infallible();
        let custodies = runtime.rollback_hidden_infallible();
        self.armed = false;
        custodies
    }

    fn enter_visible_retained_ownership_infallible(
        mut self,
    ) -> X86VisibleRuntimeGenerationCustodyPairHandoffV1 {
        if !self.visible_transition_ready_exact() {
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        let mut proc_slots = self
            .proc_slots
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        let runtime = self
            .runtime
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        proc_slots.enter_visible_retained_ownership_infallible();
        let runtime = runtime.enter_visible_retained_ownership_infallible();
        proc_slots.finish_runtime_handoff_infallible();
        self.armed = false;
        runtime
    }
}

impl Drop for X86HiddenInitialGenerationPairCompositeV1 {
    fn drop(&mut self) {
        if self.armed || self.proc_slots.is_some() || self.runtime.is_some() {
            shared_pid_generation_fail_stop();
        }
    }
}

/// One participant's exact non-CapTable resource prefix.
///
/// The pair-wide CapTable owner remains in the common endpoint auxiliary.
/// Runtime config/waitset claims and page-root publication are also retained
/// once per pair by the ordinal-zero head, avoiding two scalar acquisitions of
/// the same global guards.
#[must_use = "the prepared pair member must enter the exact head/follower cohort or roll back"]
struct X86PreparedInitialGenerationPairMemberV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    proc_mem: crate::memory::proc_mem::HiddenProcMemGenerationV1,
    res_claims: X86UnpublishedResClaimBatchV1,
    address_identity:
        crate::proc::execution_address_identity::ProcExecutionAddressIdentityCohortCustodyV1,
    creation_admission: X86PreparedCreationAdmissionV1,
    creation_phase: u8,
}

impl X86PreparedInitialGenerationPairMemberV1 {
    fn revalidate_exact(&self) -> bool {
        let proc_mem_identity = self.proc_mem.identity();
        proc_mem_identity.full_pid() == self.identity.full_pid()
            && proc_mem_identity.registration_root() == self.identity.root()
            && self.proc_mem.revalidate_hidden_exact()
            && self.res_claims.revalidate_exact(
                self.identity.full_pid(),
                self.identity.root(),
                self.identity.root_generation(),
            )
            && self.address_identity.generation_identity() == self.identity
            && abi::proc::env_creation_phase_is_valid_v1(self.creation_phase)
    }

    fn into_hidden_runtime_member_infallible(
        self,
        runtime_claims: X86HiddenRuntimeGenerationPairMemberClaimsV1,
    ) -> X86HiddenInitialRuntimeGenerationPairMemberCustodyV1 {
        if !self.revalidate_exact()
            || runtime_claims.config.identity() != self.identity
            || !runtime_claims.revalidate_for_current_selector_phase_exact()
        {
            core::mem::forget(runtime_claims);
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        let Self {
            identity,
            proc_mem,
            res_claims,
            address_identity,
            creation_admission,
            creation_phase,
        } = self;
        X86HiddenInitialRuntimeGenerationPairMemberCustodyV1 {
            identity,
            proc_mem,
            runtime_claims,
            res_claims: res_claims.publish_hidden_closed_infallible(
                identity.full_pid(),
                identity.root(),
                identity.root_generation(),
            ),
            address_identity: address_identity.finish_hidden_staging_infallible(),
            creation_admission: creation_admission
                .materialize_hidden_before_selector_cas_infallible(creation_phase),
        }
    }
}

/// Ordinal-zero pair owner retained before the common selector CAS.
///
/// Every actual pair-wide owner lives here. Ordinal one is only a move-only
/// follower token, and the common `[Resources; 2]` array keeps both
/// non-decomposable until a known-loss or runtime-handoff terminal consumes
/// them together.
#[must_use = "the prepared pair head must materialize, roll back, or remain quarantined"]
struct X86PreparedInitialGenerationPairHeadV1 {
    page_table_publication:
        crate::arch::x86_64::paging::PreparedUnpublishedPageTableRootPublicationPairV1,
    sealed_roots: [crate::arch::x86_64::paging::BootInfoSealedUnpublishedPageTableRootV1;
        X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    runtime_claims: X86UnpublishedRuntimeGenerationPairClaimsV1,
    pre_common_rollback:
        crate::arch::x86_64::paging::X86ProtectedEndpointBootInfoPairPreCommonCasRollbackV1,
}

enum X86InitialGenerationPairResourceStateV1 {
    PreparedHead {
        member: X86PreparedInitialGenerationPairMemberV1,
        head: X86PreparedInitialGenerationPairHeadV1,
        composite_reservation: X86PreparedInitialGenerationPairCompositeReservationV1,
    },
    PreparedFollower {
        member: X86PreparedInitialGenerationPairMemberV1,
    },
    HiddenHead {
        page_tables: crate::arch::x86_64::paging::HiddenPublishedPageTableRootCustodyPairV1,
        composite: X86HiddenInitialGenerationPairCompositeV1,
        pre_common_rollback:
            crate::arch::x86_64::paging::X86ProtectedEndpointBootInfoPairPreCommonCasRollbackV1,
    },
    HiddenFollower,
    VisibleHead {
        runtime: X86VisibleRuntimeGenerationCustodyPairHandoffV1,
        commit_identity:
            crate::proc::unpublished_generation::ExecutionGenerationCohortCommitIdentityV1<2>,
    },
    VisibleFollower {
        commit_identity:
            crate::proc::unpublished_generation::ExecutionGenerationCohortCommitIdentityV1<2>,
    },
    Terminal,
}

/// Uniform participant owner used by the generic exact-N=2 cohort.
///
/// The head/follower ordinal is part of the move-only state, not inferred from
/// array position. Swapped, duplicate, or missing followers fail closed before
/// the first hidden materialization.
#[must_use = "the x86 pair resource must remain in its exact cohort"]
pub(crate) struct X86InitialGenerationPairResourceOwnersV1 {
    identities: X86InitialGenerationIdentityPairV1,
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ordinal: u8,
    bootinfo_seal_digest: [u8; 32],
    state: Option<X86InitialGenerationPairResourceStateV1>,
    armed: bool,
}

fn x86_initial_generation_pair_resource_shape_is_exact_v1(
    resources: &[X86InitialGenerationPairResourceOwnersV1;
         X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
) -> bool {
    resources[0].armed
        && resources[1].armed
        && resources[0].identities == resources[1].identities
        && resources[0].identity == resources[0].identities[0]
        && resources[1].identity == resources[0].identities[1]
        && resources[0].ordinal == 0
        && resources[1].ordinal == 1
        && resources[0].bootinfo_seal_digest != [0; 32]
        && resources[1].bootinfo_seal_digest != [0; 32]
        && x86_initial_generation_pair_identities_are_exact_v1(resources[0].identities)
}

impl X86InitialGenerationPairResourceOwnersV1 {
    fn prepared_pair_exact(
        identities: X86InitialGenerationIdentityPairV1,
        members: [X86PreparedInitialGenerationPairMemberV1;
            X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
        head: X86PreparedInitialGenerationPairHeadV1,
        entries: X86InitialGenerationProcEntryPairV1,
    ) -> Result<
        [Self; X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
        (
            [X86PreparedInitialGenerationPairMemberV1;
                X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
            X86PreparedInitialGenerationPairHeadV1,
            X86InitialGenerationProcEntryPairV1,
        ),
    > {
        if !x86_initial_generation_pair_identities_are_exact_v1(identities)
            || members
                .iter()
                .zip(identities)
                .any(|(member, identity)| member.identity != identity || !member.revalidate_exact())
            || head.runtime_claims.identities != identities
            || !head.runtime_claims.revalidate_exact()
            || head
                .sealed_roots
                .iter()
                .zip(identities)
                .any(|(root, identity)| {
                    root.root() != identity.root()
                        || root.root_generation() != identity.root_generation()
                })
        {
            return Err((members, head, entries));
        }
        let bootinfo_seal_digests: [[u8; 32]; X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1] =
            core::array::from_fn(|ordinal| {
                crate::proc::unpublished_generation::ExecutionGenerationBootInfoSealCustodyV1::
                bootinfo_seal_digest_exact(&head.sealed_roots[ordinal], identities[ordinal])
                .unwrap_or([0; 32])
            });
        if bootinfo_seal_digests
            .iter()
            .any(|digest| *digest == [0; 32])
        {
            return Err((members, head, entries));
        }
        let composite_reservation =
            match X86PreparedInitialGenerationPairCompositeReservationV1::try_new_exact(
                identities, entries,
            ) {
                Ok(reservation) => reservation,
                Err(entries) => return Err((members, head, entries)),
            };
        let [first, second] = members;
        let resources = [
            Self {
                identities,
                identity: identities[0],
                ordinal: 0,
                bootinfo_seal_digest: bootinfo_seal_digests[0],
                state: Some(X86InitialGenerationPairResourceStateV1::PreparedHead {
                    member: first,
                    head,
                    composite_reservation,
                }),
                armed: true,
            },
            Self {
                identities,
                identity: identities[1],
                ordinal: 1,
                bootinfo_seal_digest: bootinfo_seal_digests[1],
                state: Some(X86InitialGenerationPairResourceStateV1::PreparedFollower {
                    member: second,
                }),
                armed: true,
            },
        ];
        if !x86_initial_generation_pair_resource_shape_is_exact_v1(&resources) {
            core::mem::forget(resources);
            shared_pid_generation_fail_stop();
        }
        Ok(resources)
    }

    fn materialize_pair_before_selector_cas_infallible(
        resources: &mut [Self; X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
        commit_identity:
            crate::proc::unpublished_generation::ExecutionGenerationCohortCommitIdentityV1<2>,
    ) {
        if !x86_initial_generation_pair_resource_shape_is_exact_v1(resources)
            || commit_identity.participant_count()
                != u8::try_from(X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1).unwrap_or(u8::MAX)
        {
            shared_pid_generation_fail_stop();
        }
        let head_state = resources[0]
            .state
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        let follower_state = resources[1]
            .state
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        let X86InitialGenerationPairResourceStateV1::PreparedHead {
            member: first_member,
            head,
            composite_reservation,
        } = head_state
        else {
            core::mem::forget(head_state);
            core::mem::forget(follower_state);
            shared_pid_generation_fail_stop();
        };
        let X86InitialGenerationPairResourceStateV1::PreparedFollower {
            member: second_member,
        } = follower_state
        else {
            core::mem::forget(first_member);
            core::mem::forget(head);
            core::mem::forget(composite_reservation);
            core::mem::forget(follower_state);
            shared_pid_generation_fail_stop();
        };
        let X86PreparedInitialGenerationPairHeadV1 {
            page_table_publication,
            sealed_roots,
            runtime_claims,
            pre_common_rollback,
        } = head;
        let page_tables = crate::arch::x86_64::paging::
            materialize_unpublished_page_table_root_pair_hidden_before_selector_cas_infallible_v1(
                page_table_publication,
                sealed_roots,
            );
        let [first_runtime_claims, second_runtime_claims] =
            runtime_claims.materialize_hidden_before_selector_cas_infallible();
        let custodies = [
            first_member.into_hidden_runtime_member_infallible(first_runtime_claims),
            second_member.into_hidden_runtime_member_infallible(second_runtime_claims),
        ];
        let composite =
            X86HiddenInitialGenerationPairCompositeV1::
                materialize_prepared_before_selector_cas_infallible(
                    composite_reservation,
                    custodies,
                );
        resources[0].state = Some(X86InitialGenerationPairResourceStateV1::HiddenHead {
            page_tables,
            composite,
            pre_common_rollback,
        });
        resources[1].state = Some(X86InitialGenerationPairResourceStateV1::HiddenFollower);
    }

    fn rollback_pair_before_selector_infallible<
        ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
        ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
    >(
        mut resources: [Self; X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
        auxiliary: crate::protected_endpoint::ProtectedEndpointCommonPairAuxiliaryCustodyV1<
            ArchitectureOwner,
            ExtentOwner,
        >,
    ) -> (
        [crate::arch::x86_64::paging::UnpublishedPageTableRootV1;
            X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
        [X86UnpublishedResClaimBatchV1; X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    ) {
        if !x86_initial_generation_pair_resource_shape_is_exact_v1(&resources) {
            core::mem::forget(auxiliary);
            core::mem::forget(resources);
            shared_pid_generation_fail_stop();
        }
        let head_state = resources[0]
            .state
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        let follower_state = resources[1]
            .state
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        let (sealed_roots, res_claims, pre_common_rollback) = match (head_state, follower_state) {
            (
                X86InitialGenerationPairResourceStateV1::PreparedHead {
                    member: first_member,
                    head,
                    composite_reservation,
                },
                X86InitialGenerationPairResourceStateV1::PreparedFollower {
                    member: second_member,
                },
            ) => {
                let X86PreparedInitialGenerationPairHeadV1 {
                    page_table_publication,
                    sealed_roots,
                    runtime_claims,
                    pre_common_rollback,
                } = head;
                composite_reservation.rollback_before_materialization_infallible();
                drop(runtime_claims);
                drop(page_table_publication);
                let X86PreparedInitialGenerationPairMemberV1 {
                    proc_mem: first_proc_mem,
                    res_claims: first_res,
                    address_identity: first_address,
                    creation_admission: first_creation,
                    ..
                } = first_member;
                let X86PreparedInitialGenerationPairMemberV1 {
                    proc_mem: second_proc_mem,
                    res_claims: second_res,
                    address_identity: second_address,
                    creation_admission: second_creation,
                    ..
                } = second_member;
                drop(second_creation);
                drop(second_address);
                drop(second_proc_mem);
                drop(first_creation);
                drop(first_address);
                drop(first_proc_mem);
                (sealed_roots, [first_res, second_res], pre_common_rollback)
            }
            (
                X86InitialGenerationPairResourceStateV1::HiddenHead {
                    page_tables,
                    composite,
                    pre_common_rollback,
                },
                X86InitialGenerationPairResourceStateV1::HiddenFollower,
            ) => {
                let [first_member_custody, second_member_custody] =
                    composite.rollback_hidden_infallible();
                let second_res_claims = second_member_custody.rollback_hidden_infallible();
                let first_res_claims = first_member_custody.rollback_hidden_infallible();
                let res_claims = [first_res_claims, second_res_claims];
                let sealed_roots = page_tables.rollback_to_unpublished_infallible();
                (sealed_roots, res_claims, pre_common_rollback)
            }
            (head_state, follower_state) => {
                core::mem::forget(head_state);
                core::mem::forget(follower_state);
                core::mem::forget(auxiliary);
                core::mem::forget(resources);
                shared_pid_generation_fail_stop()
            }
        };
        let (roots, architecture_rollback_complete) =
            pre_common_rollback.rollback_after_common_cas_loss_infallible(sealed_roots);
        auxiliary.rollback_after_known_selector_cas_loss_infallible(architecture_rollback_complete);
        for resource in &mut resources {
            resource.state = Some(X86InitialGenerationPairResourceStateV1::Terminal);
            resource.armed = false;
        }
        (roots, res_claims)
    }

    fn retain_runtime_handoff_pair_infallible(
        mut resources: [Self; X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
        commit_receipt: &crate::proc::unpublished_generation::GenericCohortCommitReceiptV1<2>,
        retirement_authorities:
            &crate::proc::unpublished_generation::
                ExecutionGenerationRuntimeRetirementAuthoritySetV1<2>,
    ) -> X86VisibleRuntimeGenerationCustodyPairHandoffV1 {
        if !x86_initial_generation_pair_resource_shape_is_exact_v1(&resources)
            || !commit_receipt.integrity_is_exact()
            || retirement_authorities.identities() != resources[0].identities
            || commit_receipt
                .admissions()
                .iter()
                .zip(resources[0].identities)
                .any(|(admission, identity)| admission.identity() != identity)
        {
            core::mem::forget(resources);
            shared_pid_generation_fail_stop();
        }
        let head_state = resources[0]
            .state
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        let follower_state = resources[1]
            .state
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        let (runtime, head_commit, follower_commit) = match (head_state, follower_state) {
            (
                X86InitialGenerationPairResourceStateV1::VisibleHead {
                    runtime,
                    commit_identity: head_commit,
                },
                X86InitialGenerationPairResourceStateV1::VisibleFollower {
                    commit_identity: follower_commit,
                },
            ) => (runtime, head_commit, follower_commit),
            (head_state, follower_state) => {
                core::mem::forget(head_state);
                core::mem::forget(follower_state);
                core::mem::forget(resources);
                shared_pid_generation_fail_stop()
            }
        };
        if head_commit != follower_commit || head_commit != commit_receipt.commit_identity() {
            core::mem::forget(runtime);
            core::mem::forget(resources);
            shared_pid_generation_fail_stop();
        }
        for resource in &mut resources {
            resource.state = Some(X86InitialGenerationPairResourceStateV1::Terminal);
            resource.armed = false;
        }
        runtime
    }
}

impl crate::proc::unpublished_generation::ExecutionGenerationBootInfoSealCustodyV1
    for X86InitialGenerationPairResourceOwnersV1
{
    fn bootinfo_seal_digest_exact(
        &self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> Option<[u8; 32]> {
        (self.armed
            && self.identity == identity
            && usize::from(self.ordinal) < X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1
            && self.identities[usize::from(self.ordinal)] == identity
            && self.bootinfo_seal_digest != [0; 32])
            .then_some(self.bootinfo_seal_digest)
    }
}

impl crate::proc::unpublished_generation::ExecutionGenerationParticipantResourceCustodyV1<2>
    for X86InitialGenerationPairResourceOwnersV1
{
    fn enter_visible_retained_ownership_infallible(
        &mut self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        commit_identity:
            crate::proc::unpublished_generation::ExecutionGenerationCohortCommitIdentityV1<2>,
    ) {
        if !self.armed
            || self.identity != identity
            || self.identities[usize::from(self.ordinal)] != identity
        {
            shared_pid_generation_fail_stop();
        }
        let state = self
            .state
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        self.state = Some(match (self.ordinal, state) {
            (
                0,
                X86InitialGenerationPairResourceStateV1::HiddenHead {
                    page_tables,
                    composite,
                    pre_common_rollback,
                },
            ) => {
                page_tables.enter_visible_retained_ownership_infallible();
                let runtime = composite.enter_visible_retained_ownership_infallible();
                pre_common_rollback.discard_after_common_cas_infallible();
                X86InitialGenerationPairResourceStateV1::VisibleHead {
                    runtime,
                    commit_identity,
                }
            }
            (1, X86InitialGenerationPairResourceStateV1::HiddenFollower) => {
                X86InitialGenerationPairResourceStateV1::VisibleFollower { commit_identity }
            }
            (_, state) => {
                core::mem::forget(state);
                shared_pid_generation_fail_stop()
            }
        });
    }
}

impl Drop for X86InitialGenerationPairResourceOwnersV1 {
    fn drop(&mut self) {
        if self.armed {
            if let Some(state) = self.state.take() {
                core::mem::forget(state);
            }
            shared_pid_generation_fail_stop();
        }
    }
}

type X86PreparedInitialGenerationPairCohortV1<ArchitectureOwner, ExtentOwner> =
    crate::proc::unpublished_generation::PreparedExecutionGenerationCohortV1<
        X86InitialGenerationPairResourceOwnersV1,
        crate::protected_endpoint::ProtectedEndpointCommonPairAuxiliaryCustodyV1<
            ArchitectureOwner,
            ExtentOwner,
        >,
        X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1,
    >;

/// Single non-recombinable handoff from the x86 construction origin to the
/// C3.3 common-CAS suffix.
///
/// Proc entries are already retained inside the head composite reservation and
/// BootInfo metadata has already been consumed by the bridge. The suffix
/// therefore receives only this cohort owner, with no parallel scalar entry,
/// metadata, selector, digest, or capability input that could replace either
/// participant after preparation.
#[must_use = "the prepared x86 pair must enter the exact common-CAS suffix"]
pub(crate) struct PreparedX86InitialGenerationPairCommitV1<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> {
    identities: X86InitialGenerationIdentityPairV1,
    cohort: Option<X86PreparedInitialGenerationPairCohortV1<ArchitectureOwner, ExtentOwner>>,
    armed: bool,
}

impl<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> PreparedX86InitialGenerationPairCommitV1<ArchitectureOwner, ExtentOwner>
{
    fn new_exact(
        identities: X86InitialGenerationIdentityPairV1,
        cohort: X86PreparedInitialGenerationPairCohortV1<ArchitectureOwner, ExtentOwner>,
    ) -> Self {
        if !x86_initial_generation_pair_identities_are_exact_v1(identities) {
            core::mem::forget(cohort);
            shared_pid_generation_fail_stop();
        }
        Self {
            identities,
            cohort: Some(cohort),
            armed: true,
        }
    }

    pub(crate) const fn identities(&self) -> X86InitialGenerationIdentityPairV1 {
        self.identities
    }

    fn into_cohort_exact(
        mut self,
    ) -> X86PreparedInitialGenerationPairCohortV1<ArchitectureOwner, ExtentOwner> {
        if !self.armed || !x86_initial_generation_pair_identities_are_exact_v1(self.identities) {
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        let cohort = self
            .cohort
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        self.armed = false;
        cohort
    }
}

impl<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> Drop for PreparedX86InitialGenerationPairCommitV1<ArchitectureOwner, ExtentOwner>
{
    fn drop(&mut self) {
        if self.armed || self.cohort.is_some() {
            if let Some(cohort) = self.cohort.take() {
                core::mem::forget(cohort);
            }
            shared_pid_generation_fail_stop();
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum X86InitialGenerationPairPrepareErrorV1 {
    InvalidInput,
    CapTableClaim,
    EndpointPreparation,
    ArchitectureMapping,
    EndpointComposition,
    EndpointBootGrant,
    BootInfoBridge,
    RootPublication,
    RuntimeClaim,
    MemberPreparation,
    PairPreparation,
    ParticipantStaging,
    CohortPreparation,
}

/// Recoverable pre-CAS rejection. The caller-supplied selector is deliberately
/// absent and has already been dropped, so this owner cannot be retried by
/// reusing selector authority or by switching to a scalar fallback.
#[must_use = "rejected x86 roots and RES claims must be reclaimed by their original owner"]
#[allow(
    dead_code,
    reason = "the non-retry rejection aggregate retains both roots and RES batches until caller Drop"
)]
pub(crate) struct X86InitialGenerationPairPrepareRejectV1 {
    reason: X86InitialGenerationPairPrepareErrorV1,
    full_pids: [u32; X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    roots: [crate::arch::x86_64::paging::UnpublishedPageTableRootV1;
        X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    res_claims: [X86UnpublishedResClaimBatchV1; X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
}

impl X86InitialGenerationPairPrepareRejectV1 {
    pub(crate) const fn reason(&self) -> X86InitialGenerationPairPrepareErrorV1 {
        self.reason
    }
}

fn reject_x86_initial_generation_pair_prepare_v1(
    reason: X86InitialGenerationPairPrepareErrorV1,
    full_pids: [u32; X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    roots: [crate::arch::x86_64::paging::UnpublishedPageTableRootV1;
        X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    res_claims: [X86UnpublishedResClaimBatchV1; X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    selector: crate::proc::unpublished_generation::PreparedExecutionGenerationSelectorV1,
) -> X86InitialGenerationPairPrepareRejectV1 {
    drop(selector);
    X86InitialGenerationPairPrepareRejectV1 {
        reason,
        full_pids,
        roots,
        res_claims,
    }
}

fn x86_initial_generation_pair_origin_preflight_exact_v1(
    full_pids: [u32; X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    roots: &[crate::arch::x86_64::paging::UnpublishedPageTableRootV1;
         X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    res_claims: &[X86UnpublishedResClaimBatchV1; X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    entries: X86InitialGenerationProcEntryPairV1,
    metadata: &[crate::arch::x86_64::paging::X86ProtectedEndpointBootInfoMetadataV1;
         X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    physical_memory_offset: x86_64::VirtAddr,
) -> Option<X86InitialGenerationIdentityPairV1> {
    let identities = core::array::from_fn(|ordinal| {
        crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
            full_pids[ordinal],
            roots[ordinal].root(),
            roots[ordinal].root_generation(),
            u64::from(full_pids[ordinal]),
        )
    });
    let [Some(first), Some(second)] = identities else {
        return None;
    };
    let identities = [first, second];
    let pids_are_exact = full_pids[0] != full_pids[1]
        && full_pids.iter().all(|pid| {
            let (slot, generation) = decode_pid(*pid);
            abi::proc::exact_pid_identity_is_valid_v1(*pid)
                && slot < RESERVED_PID_BOUND
                && generation == 0
        });
    let roots_are_exact = roots[0].root() != roots[1].root()
        && roots.iter().enumerate().all(|(ordinal, root)| {
            root.root() != 0
                && root.root() & 0xfff == 0
                && root.root_generation() != 0
                && res_claims[ordinal].revalidate_exact(
                    full_pids[ordinal],
                    root.root(),
                    root.root_generation(),
                )
        });
    let entries_are_exact = entries.iter().enumerate().all(|(ordinal, entry)| {
        entry.cr3_phys == 0
            && abi::proc::env_creation_phase_is_valid_v1(entry.creation_phase)
            && (entry.creation_root == 0 || entry.creation_root == identities[ordinal].root())
    });
    let metadata_are_exact = metadata.iter().all(|candidate| {
        let content_len = candidate.content_len();
        candidate.matches_origin_exact(
            crate::arch::x86_64::usermode::BOOTINFO_UVA,
            content_len,
            physical_memory_offset,
        ) && content_len != 0
            && content_len <= abi::bootinfo::BOOTINFO_MAX_BYTES_V1
    });
    (pids_are_exact
        && roots_are_exact
        && entries_are_exact
        && metadata_are_exact
        && x86_initial_generation_pair_identities_are_exact_v1(identities))
    .then_some(identities)
}

fn rollback_empty_x86_generation_reservation_infallible(
    reservation: crate::proc::unpublished_generation::UnpublishedProcessGenerationV1<()>,
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
) {
    let prepared = reservation
        .prepare_rollback_before_cas(identity)
        .unwrap_or_else(|(_, reservation)| {
            core::mem::forget(reservation);
            shared_pid_generation_fail_stop()
        });
    let _receipt = prepared.finish_fully_rolled_back(|resources, receipt_identity| {
        if resources.is_some() || receipt_identity != identity {
            shared_pid_generation_fail_stop();
        }
        crate::proc::unpublished_generation::GenerationRollbackReceiptV1::new(
            receipt_identity,
            0,
            true,
        )
    });
}

fn try_prepare_x86_initial_generation_pair_member_production_exact_v1(
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    entry: ProcEntry,
    res_claims: X86UnpublishedResClaimBatchV1,
) -> Result<X86PreparedInitialGenerationPairMemberV1, X86UnpublishedResClaimBatchV1> {
    if entry.cr3_phys != 0
        || !abi::proc::env_creation_phase_is_valid_v1(entry.creation_phase)
        || !res_claims.revalidate_exact(
            identity.full_pid(),
            identity.root(),
            identity.root_generation(),
        )
    {
        return Err(res_claims);
    }
    let proc_mem = match crate::memory::proc_mem::reserve_unpublished_proc_mem_generation_v1(
        identity.full_pid(),
        identity.root(),
    ) {
        Some(proc_mem) => proc_mem,
        None => return Err(res_claims),
    };
    let proc_mem_identity = proc_mem.identity();
    let proc_mem = match proc_mem.stage_hidden_exact(proc_mem_identity) {
        Ok(proc_mem) => proc_mem,
        Err(proc_mem) => {
            drop(proc_mem);
            return Err(res_claims);
        }
    };
    let address_writer = match crate::proc::execution_address_identity::prepare_registration(
        identity.full_pid(),
        identity.root(),
    ) {
        Some(writer) => writer,
        None => {
            drop(proc_mem);
            return Err(res_claims);
        }
    };
    let address_identity =
        match crate::proc::execution_address_identity::bind_cohort_registration_exact(
            address_writer,
            identity,
        ) {
            Ok(address_identity) => address_identity,
            Err(address_writer) => {
                drop(address_writer);
                drop(proc_mem);
                return Err(res_claims);
            }
        };
    let creation_admission =
        match X86PreparedCreationAdmissionV1::try_new_production_exact(identity) {
            Some(admission) => admission,
            None => {
                drop(address_identity);
                drop(proc_mem);
                return Err(res_claims);
            }
        };
    let member = X86PreparedInitialGenerationPairMemberV1 {
        identity,
        proc_mem,
        res_claims,
        address_identity,
        creation_admission,
        creation_phase: entry.creation_phase,
    };
    if !member.revalidate_exact() {
        core::mem::forget(member);
        shared_pid_generation_fail_stop();
    }
    Ok(member)
}

fn rollback_prepared_x86_initial_generation_pair_member_infallible_v1(
    member: X86PreparedInitialGenerationPairMemberV1,
) -> X86UnpublishedResClaimBatchV1 {
    let X86PreparedInitialGenerationPairMemberV1 {
        proc_mem,
        res_claims,
        address_identity,
        creation_admission,
        ..
    } = member;
    drop(creation_admission);
    drop(address_identity);
    drop(proc_mem);
    res_claims
}

fn rollback_x86_initial_generation_pair_after_common_auxiliary_infallible_v1<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
>(
    pre_common_rollback:
        crate::arch::x86_64::paging::X86ProtectedEndpointBootInfoPairPreCommonCasRollbackV1,
    sealed_roots: [crate::arch::x86_64::paging::BootInfoSealedUnpublishedPageTableRootV1;
        X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    auxiliary: crate::protected_endpoint::ProtectedEndpointCommonPairAuxiliaryCustodyV1<
        ArchitectureOwner,
        ExtentOwner,
    >,
) -> [crate::arch::x86_64::paging::UnpublishedPageTableRootV1;
    X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1] {
    let (roots, architecture_rollback_complete) =
        pre_common_rollback.rollback_after_common_cas_loss_infallible(sealed_roots);
    auxiliary.rollback_after_known_selector_cas_loss_infallible(architecture_rollback_complete);
    roots
}

fn rollback_unstaged_x86_initial_generation_pair_resources_infallible_v1<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
>(
    members: [X86PreparedInitialGenerationPairMemberV1;
        X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    head: X86PreparedInitialGenerationPairHeadV1,
    auxiliary: crate::protected_endpoint::ProtectedEndpointCommonPairAuxiliaryCustodyV1<
        ArchitectureOwner,
        ExtentOwner,
    >,
) -> (
    [crate::arch::x86_64::paging::UnpublishedPageTableRootV1;
        X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    [X86UnpublishedResClaimBatchV1; X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
) {
    let X86PreparedInitialGenerationPairHeadV1 {
        page_table_publication,
        sealed_roots,
        runtime_claims,
        pre_common_rollback,
    } = head;
    drop(runtime_claims);
    drop(page_table_publication);
    let [first_member, second_member] = members;
    let second_res =
        rollback_prepared_x86_initial_generation_pair_member_infallible_v1(second_member);
    let first_res =
        rollback_prepared_x86_initial_generation_pair_member_infallible_v1(first_member);
    let roots = rollback_x86_initial_generation_pair_after_common_auxiliary_infallible_v1(
        pre_common_rollback,
        sealed_roots,
        auxiliary,
    );
    (roots, [first_res, second_res])
}

enum X86InitialEndpointMappingAttemptV1 {
    Prepared(
        [crate::arch::x86_64::paging::X86ProtectedEndpointUnpublishedMappingJournalV1;
            X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    ),
    FirstRejected,
    SecondRejected {
        first: crate::arch::x86_64::paging::X86ProtectedEndpointUnpublishedMappingJournalV1,
    },
}

unsafe fn prepare_x86_initial_endpoint_mapping_pair_exact_v1(
    roots: &mut [crate::arch::x86_64::paging::UnpublishedPageTableRootV1;
             X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    identities: X86InitialGenerationIdentityPairV1,
    mapping_specs: [crate::memory::mapping_lease::ProtectedEndpointMappingLeaseSpecV1;
        X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    physical_memory_offset: x86_64::VirtAddr,
) -> X86InitialEndpointMappingAttemptV1 {
    let mut allocator_guard = crate::FRAME_ALLOCATOR.lock();
    let frame_allocator = allocator_guard
        .as_mut()
        .unwrap_or_else(|| shared_pid_generation_fail_stop());
    let first = match unsafe {
        crate::arch::x86_64::paging::prepare_x86_protected_endpoint_unpublished_mapping_journal_v1(
            &mut roots[0],
            identities[0],
            mapping_specs[0],
            physical_memory_offset,
            frame_allocator,
        )
    } {
        Ok(journal) => journal,
        Err(_) => {
            drop(allocator_guard);
            return X86InitialEndpointMappingAttemptV1::FirstRejected;
        }
    };
    let second = unsafe {
        crate::arch::x86_64::paging::prepare_x86_protected_endpoint_unpublished_mapping_journal_v1(
            &mut roots[1],
            identities[1],
            mapping_specs[1],
            physical_memory_offset,
            frame_allocator,
        )
    };
    drop(allocator_guard);
    match second {
        Ok(second) => X86InitialEndpointMappingAttemptV1::Prepared([first, second]),
        Err(_) => X86InitialEndpointMappingAttemptV1::SecondRejected { first },
    }
}

/// Production-connected x86 exact-N=2 construction origin.
///
/// All caller-owned inputs are validated before the first CapTable claim. The
/// supplied selector is already typed and is consumed exactly once; this
/// function contains no raw selector preparation, digest input, scalar
/// capability slot, retry, or fallback route.
///
/// # Safety
///
/// `physical_memory_offset` must be the exact active direct-map base for both
/// root page tables and every metadata frame touched by this call.
/// Both root owners must be exclusive and non-aliased, and no concurrent
/// page-table walker or mutator may observe or change either unpublished root
/// until the returned typed custody is terminally resolved. The roots, direct
/// map, allocator storage, endpoint allocations, and metadata backing must
/// remain valid and must not overlap in a way that aliases mutable page-table
/// state. The exact global frame allocator is retained only while both mapping
/// journals are built and is released before any endpoint owner can roll back.
/// Exact metadata and identity guards below validate the supplied values but
/// cannot prove those ambient direct-map or root-exclusivity obligations.
pub(crate) unsafe fn prepare_x86_initial_generation_pair_commit_exact_v1<
    AllocationOwner: crate::protected_endpoint::ProtectedEndpointContiguousAllocationCustodyV1,
>(
    full_pids: [u32; X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    mut roots: [crate::arch::x86_64::paging::UnpublishedPageTableRootV1;
        X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    res_claims: [X86UnpublishedResClaimBatchV1; X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    entries: X86InitialGenerationProcEntryPairV1,
    endpoint_plan: crate::protected_endpoint::ProtectedEndpointPlanV1,
    endpoint_allocations: [AllocationOwner; 4],
    bootinfo_layout: crate::protected_endpoint::ProtectedEndpointBootInfoGrantLayoutShapeV1,
    metadata: [crate::arch::x86_64::paging::X86ProtectedEndpointBootInfoMetadataV1;
        X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    physical_memory_offset: x86_64::VirtAddr,
    selector: crate::proc::unpublished_generation::PreparedExecutionGenerationSelectorV1,
) -> Result<
    PreparedX86InitialGenerationPairCommitV1<
        crate::arch::x86_64::paging::X86ProtectedEndpointUnpublishedMappingJournalV1,
        crate::protected_endpoint::ProtectedEndpointExtentOwnerV1<AllocationOwner>,
    >,
    X86InitialGenerationPairPrepareRejectV1,
> {
    let Some(identities) = x86_initial_generation_pair_origin_preflight_exact_v1(
        full_pids,
        &roots,
        &res_claims,
        entries,
        &metadata,
        physical_memory_offset,
    ) else {
        drop(endpoint_allocations);
        return Err(reject_x86_initial_generation_pair_prepare_v1(
            X86InitialGenerationPairPrepareErrorV1::InvalidInput,
            full_pids,
            roots,
            res_claims,
            selector,
        ));
    };

    let cap_claims =
        match crate::cap::table::claim_unpublished_generation_owner_pair_exact(identities) {
            Some(claims) => claims,
            None => {
                drop(endpoint_allocations);
                return Err(reject_x86_initial_generation_pair_prepare_v1(
                    X86InitialGenerationPairPrepareErrorV1::CapTableClaim,
                    full_pids,
                    roots,
                    res_claims,
                    selector,
                ));
            }
        };
    let [producer_binding, consumer_binding] =
        match crate::cap::table::bind_unpublished_generation_claim_pair_exact(
            &cap_claims,
            identities,
        ) {
            Ok(bindings) => bindings,
            Err(_) => {
                drop(cap_claims);
                drop(endpoint_allocations);
                return Err(reject_x86_initial_generation_pair_prepare_v1(
                    X86InitialGenerationPairPrepareErrorV1::CapTableClaim,
                    full_pids,
                    roots,
                    res_claims,
                    selector,
                ));
            }
        };
    let architecture_preparation =
        match crate::protected_endpoint::
            prepare_protected_endpoint_architecture_input_from_bindings_exact(
                producer_binding,
                consumer_binding,
                endpoint_plan,
                endpoint_allocations,
            ) {
            Ok(preparation) => preparation,
            Err(_) => {
                drop(cap_claims);
                return Err(reject_x86_initial_generation_pair_prepare_v1(
                    X86InitialGenerationPairPrepareErrorV1::EndpointPreparation,
                    full_pids,
                    roots,
                    res_claims,
                    selector,
                ));
            }
    };
    let mapping_specs = architecture_preparation.mapping_specs();
    let [first_journal, second_journal] = match unsafe {
        prepare_x86_initial_endpoint_mapping_pair_exact_v1(
            &mut roots,
            identities,
            mapping_specs,
            physical_memory_offset,
        )
    } {
        X86InitialEndpointMappingAttemptV1::Prepared(journals) => journals,
        X86InitialEndpointMappingAttemptV1::FirstRejected => {
            drop(architecture_preparation);
            drop(cap_claims);
            return Err(reject_x86_initial_generation_pair_prepare_v1(
                X86InitialGenerationPairPrepareErrorV1::ArchitectureMapping,
                full_pids,
                roots,
                res_claims,
                selector,
            ));
        }
        X86InitialEndpointMappingAttemptV1::SecondRejected { first } => {
            drop(first);
            drop(architecture_preparation);
            drop(cap_claims);
            return Err(reject_x86_initial_generation_pair_prepare_v1(
                X86InitialGenerationPairPrepareErrorV1::ArchitectureMapping,
                full_pids,
                roots,
                res_claims,
                selector,
            ));
        }
    };
    let first_effect =
        match crate::memory::mapping_lease::bind_protected_endpoint_mapping_effect_owner(
            first_journal,
        ) {
            Ok(effect) => effect,
            Err((_error, journal)) => {
                drop(second_journal);
                drop(journal);
                drop(architecture_preparation);
                drop(cap_claims);
                return Err(reject_x86_initial_generation_pair_prepare_v1(
                    X86InitialGenerationPairPrepareErrorV1::ArchitectureMapping,
                    full_pids,
                    roots,
                    res_claims,
                    selector,
                ));
            }
        };
    let second_effect =
        match crate::memory::mapping_lease::bind_protected_endpoint_mapping_effect_owner(
            second_journal,
        ) {
            Ok(effect) => effect,
            Err((_error, journal)) => {
                drop(journal);
                drop(first_effect);
                drop(architecture_preparation);
                drop(cap_claims);
                return Err(reject_x86_initial_generation_pair_prepare_v1(
                    X86InitialGenerationPairPrepareErrorV1::ArchitectureMapping,
                    full_pids,
                    roots,
                    res_claims,
                    selector,
                ));
            }
        };
    let endpoint = match crate::protected_endpoint::compose_protected_endpoint_hidden(
        architecture_preparation,
        [first_effect, second_effect],
    ) {
        Ok(endpoint) => endpoint,
        Err(_) => {
            drop(cap_claims);
            return Err(reject_x86_initial_generation_pair_prepare_v1(
                X86InitialGenerationPairPrepareErrorV1::EndpointComposition,
                full_pids,
                roots,
                res_claims,
                selector,
            ));
        }
    };
    let cap_pair = match crate::cap::table::bind_cohort_generation_claim_owner_pair_exact(
        cap_claims, identities,
    ) {
        Ok(pair) => pair.finish_hidden_staging_infallible(),
        Err(cap_claims) => {
            drop(endpoint);
            drop(cap_claims);
            return Err(reject_x86_initial_generation_pair_prepare_v1(
                X86InitialGenerationPairPrepareErrorV1::CapTableClaim,
                full_pids,
                roots,
                res_claims,
                selector,
            ));
        }
    };
    let endpoint = match crate::protected_endpoint::prepare_protected_endpoint_bootinfo_pair_exact(
        endpoint,
        bootinfo_layout,
    ) {
        Ok(endpoint) => endpoint,
        Err(endpoint) => {
            drop(endpoint);
            cap_pair.rollback_before_selector_cas_infallible();
            return Err(reject_x86_initial_generation_pair_prepare_v1(
                X86InitialGenerationPairPrepareErrorV1::EndpointBootGrant,
                full_pids,
                roots,
                res_claims,
                selector,
            ));
        }
    };
    let (endpoint, sealed_roots, pre_common_rollback) =
        match crate::arch::x86_64::paging::
            prepare_unpublished_protected_endpoint_bootinfo_pair_pre_common_cas_handoff_exact_v1(
                endpoint, roots, metadata,
            ) {
            Ok(parts) => parts,
            Err((_error, roots)) => {
                cap_pair.rollback_before_selector_cas_infallible();
                return Err(reject_x86_initial_generation_pair_prepare_v1(
                    X86InitialGenerationPairPrepareErrorV1::BootInfoBridge,
                    full_pids,
                    roots,
                    res_claims,
                    selector,
                ));
            }
        };
    let auxiliary =
        match crate::protected_endpoint::bind_protected_endpoint_common_pair_auxiliary_exact(
            endpoint, cap_pair,
        ) {
            Ok(auxiliary) => auxiliary,
            Err((endpoint, cap_pair)) => {
                core::mem::forget(endpoint);
                core::mem::forget(cap_pair);
                core::mem::forget(sealed_roots);
                core::mem::forget(pre_common_rollback);
                core::mem::forget(res_claims);
                core::mem::forget(selector);
                shared_pid_generation_fail_stop()
            }
        };
    let page_table_publication =
        match crate::arch::x86_64::paging::
            prepare_unpublished_page_table_root_publication_pair_exact_v1(
                identities,
                [&sealed_roots[0], &sealed_roots[1]],
            ) {
            Some(publication) => publication,
            None => {
                let roots =
                    rollback_x86_initial_generation_pair_after_common_auxiliary_infallible_v1(
                        pre_common_rollback,
                        sealed_roots,
                        auxiliary,
                    );
                return Err(reject_x86_initial_generation_pair_prepare_v1(
                    X86InitialGenerationPairPrepareErrorV1::RootPublication,
                    full_pids,
                    roots,
                    res_claims,
                    selector,
                ));
            }
        };
    let runtime_claims =
        match X86UnpublishedRuntimeGenerationPairClaimsV1::try_new_exact(identities) {
            Some(claims) => claims,
            None => {
                drop(page_table_publication);
                let roots =
                    rollback_x86_initial_generation_pair_after_common_auxiliary_infallible_v1(
                        pre_common_rollback,
                        sealed_roots,
                        auxiliary,
                    );
                return Err(reject_x86_initial_generation_pair_prepare_v1(
                    X86InitialGenerationPairPrepareErrorV1::RuntimeClaim,
                    full_pids,
                    roots,
                    res_claims,
                    selector,
                ));
            }
        };
    let [first_res, second_res] = res_claims;
    let first_member = match try_prepare_x86_initial_generation_pair_member_production_exact_v1(
        identities[0],
        entries[0],
        first_res,
    ) {
        Ok(member) => member,
        Err(first_res) => {
            drop(runtime_claims);
            drop(page_table_publication);
            let roots = rollback_x86_initial_generation_pair_after_common_auxiliary_infallible_v1(
                pre_common_rollback,
                sealed_roots,
                auxiliary,
            );
            return Err(reject_x86_initial_generation_pair_prepare_v1(
                X86InitialGenerationPairPrepareErrorV1::MemberPreparation,
                full_pids,
                roots,
                [first_res, second_res],
                selector,
            ));
        }
    };
    let second_member = match try_prepare_x86_initial_generation_pair_member_production_exact_v1(
        identities[1],
        entries[1],
        second_res,
    ) {
        Ok(member) => member,
        Err(second_res) => {
            let first_res =
                rollback_prepared_x86_initial_generation_pair_member_infallible_v1(first_member);
            drop(runtime_claims);
            drop(page_table_publication);
            let roots = rollback_x86_initial_generation_pair_after_common_auxiliary_infallible_v1(
                pre_common_rollback,
                sealed_roots,
                auxiliary,
            );
            return Err(reject_x86_initial_generation_pair_prepare_v1(
                X86InitialGenerationPairPrepareErrorV1::MemberPreparation,
                full_pids,
                roots,
                [first_res, second_res],
                selector,
            ));
        }
    };
    let head = X86PreparedInitialGenerationPairHeadV1 {
        page_table_publication,
        sealed_roots,
        runtime_claims,
        pre_common_rollback,
    };
    let resources = match X86InitialGenerationPairResourceOwnersV1::prepared_pair_exact(
        identities,
        [first_member, second_member],
        head,
        entries,
    ) {
        Ok(resources) => resources,
        Err((members, head, _entries)) => {
            let (roots, res_claims) =
                rollback_unstaged_x86_initial_generation_pair_resources_infallible_v1(
                    members, head, auxiliary,
                );
            return Err(reject_x86_initial_generation_pair_prepare_v1(
                X86InitialGenerationPairPrepareErrorV1::PairPreparation,
                full_pids,
                roots,
                res_claims,
                selector,
            ));
        }
    };
    let reservations = identities
        .map(crate::proc::unpublished_generation::UnpublishedProcessGenerationV1::reserve);
    let [first_reservation, second_reservation] = reservations;
    let [first_resource, second_resource] = resources;
    let first_staged = match first_reservation
        .stage_exact_resources::<2, _>(identities[0], first_resource)
    {
        Ok(staged) => staged,
        Err((_error, first_reservation, first_resource)) => {
            let (roots, res_claims) =
                X86InitialGenerationPairResourceOwnersV1::rollback_pair_before_selector_infallible(
                    [first_resource, second_resource],
                    auxiliary,
                );
            rollback_empty_x86_generation_reservation_infallible(second_reservation, identities[1]);
            rollback_empty_x86_generation_reservation_infallible(first_reservation, identities[0]);
            return Err(reject_x86_initial_generation_pair_prepare_v1(
                X86InitialGenerationPairPrepareErrorV1::ParticipantStaging,
                full_pids,
                roots,
                res_claims,
                selector,
            ));
        }
    };
    let second_staged = match second_reservation
        .stage_exact_resources::<2, _>(identities[1], second_resource)
    {
        Ok(staged) => staged,
        Err((_error, second_reservation, second_resource)) => {
            let prepared = match first_staged.prepare_rollback_before_cas(identities[0]) {
                Ok(prepared) => prepared,
                Err((_, first_staged)) => {
                    core::mem::forget(first_staged);
                    core::mem::forget(second_reservation);
                    core::mem::forget(second_resource);
                    core::mem::forget(auxiliary);
                    shared_pid_generation_fail_stop()
                }
            };
            let mut restored = None;
            let _receipt = prepared.finish_fully_rolled_back(|first_resource, receipt_identity| {
                let first_resource =
                    first_resource.unwrap_or_else(|| shared_pid_generation_fail_stop());
                let (roots, res_claims) =
                        X86InitialGenerationPairResourceOwnersV1::
                            rollback_pair_before_selector_infallible(
                                [first_resource, second_resource],
                                auxiliary,
                            );
                restored = Some((roots, res_claims));
                crate::proc::unpublished_generation::GenerationRollbackReceiptV1::new(
                    receipt_identity,
                    5,
                    true,
                )
            });
            rollback_empty_x86_generation_reservation_infallible(second_reservation, identities[1]);
            let (roots, res_claims) = restored.unwrap_or_else(|| shared_pid_generation_fail_stop());
            return Err(reject_x86_initial_generation_pair_prepare_v1(
                X86InitialGenerationPairPrepareErrorV1::ParticipantStaging,
                full_pids,
                roots,
                res_claims,
                selector,
            ));
        }
    };
    let participants = [first_staged, second_staged];
    let cohort = match crate::proc::unpublished_generation::prepare_generation_cohort_commit_exact(
        participants,
        identities,
        auxiliary,
        selector,
    ) {
        Ok(cohort) => cohort,
        Err((_error, participants, auxiliary, selector)) => {
            let prepared = match crate::proc::unpublished_generation::
                prepare_execution_generation_participant_pair_rollback_exact(
                    participants,
                    identities,
                ) {
                Ok(prepared) => prepared,
                Err((_, participants)) => {
                    core::mem::forget(participants);
                    core::mem::forget(auxiliary);
                    core::mem::forget(selector);
                    shared_pid_generation_fail_stop()
                }
            };
            let (_receipts, (roots, res_claims)) =
                prepared.finish_pair_fully_rolled_back(|resources, rollback_identities| {
                    let (roots, res_claims) =
                                X86InitialGenerationPairResourceOwnersV1::
                                    rollback_pair_before_selector_infallible(resources, auxiliary);
                    (
                        rollback_identities.map(|identity| {
                            crate::proc::unpublished_generation::GenerationRollbackReceiptV1::new(
                                identity, 5, true,
                            )
                        }),
                        (roots, res_claims),
                    )
                });
            return Err(reject_x86_initial_generation_pair_prepare_v1(
                X86InitialGenerationPairPrepareErrorV1::CohortPreparation,
                full_pids,
                roots,
                res_claims,
                selector,
            ));
        }
    };
    Ok(PreparedX86InitialGenerationPairCommitV1::new_exact(
        identities, cohort,
    ))
}

/// Recovered unpublished pair after a known selector-CAS loss.
#[must_use = "both recovered roots and RES batches must remain together"]
#[allow(
    dead_code,
    reason = "a known selector-CAS loss retains both roots, RES batches, and the rollback receipt as one non-retry terminal"
)]
pub(crate) struct X86RolledBackInitialGenerationPairV1 {
    identities: X86InitialGenerationIdentityPairV1,
    roots: [crate::arch::x86_64::paging::UnpublishedPageTableRootV1;
        X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    res_claims: [X86UnpublishedResClaimBatchV1; X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    cohort_rollback:
        crate::proc::unpublished_generation::FullyRolledBackExecutionGenerationCohortV1<2>,
}

type X86InitialGenerationPairArchitectureOwnerV1 =
    crate::arch::x86_64::paging::X86ProtectedEndpointUnpublishedMappingJournalV1;
type X86InitialGenerationPairExtentOwnerV1 =
    crate::protected_endpoint::ProtectedEndpointExtentOwnerV1<
        crate::arch::x86_64::paging::ProtectedEndpointExtentAllocationOwnerV1,
    >;
type X86InitialGenerationPairAuxiliaryV1 =
    crate::protected_endpoint::ProtectedEndpointCommonPairAuxiliaryCustodyV1<
        X86InitialGenerationPairArchitectureOwnerV1,
        X86InitialGenerationPairExtentOwnerV1,
    >;

const X86_INITIAL_GENERATION_PAIR_RESIDENT_PHASE_SHIFT_V1: u32 = 56;
const X86_INITIAL_GENERATION_PAIR_RESIDENT_NONCE_MASK_V1: u64 =
    (1u64 << X86_INITIAL_GENERATION_PAIR_RESIDENT_PHASE_SHIFT_V1) - 1;
const X86_INITIAL_GENERATION_PAIR_RESIDENT_EMPTY_V1: u8 = 0;
const X86_INITIAL_GENERATION_PAIR_RESIDENT_RESERVED_V1: u8 = 1;
const X86_INITIAL_GENERATION_PAIR_RESIDENT_SELECTOR_PENDING_V1: u8 = 2;
const X86_INITIAL_GENERATION_PAIR_RESIDENT_INSTALLING_V1: u8 = 3;
const X86_INITIAL_GENERATION_PAIR_RESIDENT_ACTIVE_V1: u8 = 4;
const X86_INITIAL_GENERATION_PAIR_RESIDENT_QUARANTINED_V1: u8 = 7;

fn x86_initial_generation_pair_resident_word_v1(phase: u8, nonce: u64) -> u64 {
    if phase == X86_INITIAL_GENERATION_PAIR_RESIDENT_EMPTY_V1
        || phase > X86_INITIAL_GENERATION_PAIR_RESIDENT_QUARANTINED_V1
        || nonce == 0
        || nonce > X86_INITIAL_GENERATION_PAIR_RESIDENT_NONCE_MASK_V1
    {
        shared_pid_generation_fail_stop();
    }
    (u64::from(phase) << X86_INITIAL_GENERATION_PAIR_RESIDENT_PHASE_SHIFT_V1) | nonce
}

#[must_use = "resident common auxiliary must be claimed by the exact pair release"]
struct X86InitialGenerationPairResidentOwnerV1 {
    identities: X86InitialGenerationIdentityPairV1,
    auxiliary: Option<X86InitialGenerationPairAuxiliaryV1>,
    origin_core: usize,
    nonce: u64,
    armed: bool,
}

impl X86InitialGenerationPairResidentOwnerV1 {
    fn resident_exact(&self) -> bool {
        self.armed
            && self.origin_core < cpu::MAX_CORE
            && self.nonce != 0
            && x86_initial_generation_pair_identities_are_exact_v1(self.identities)
            && self
                .auxiliary
                .as_ref()
                .is_some_and(|auxiliary| auxiliary.visible_retained_pair_exact(self.identities))
    }
}

impl Drop for X86InitialGenerationPairResidentOwnerV1 {
    fn drop(&mut self) {
        if self.armed || self.auxiliary.is_some() {
            if let Some(auxiliary) = self.auxiliary.take() {
                core::mem::forget(auxiliary);
            }
            shared_pid_generation_fail_stop();
        }
    }
}

struct X86InitialGenerationPairResidentSlotV1 {
    state: AtomicU64,
    owner: UnsafeCell<MaybeUninit<X86InitialGenerationPairResidentOwnerV1>>,
}

impl X86InitialGenerationPairResidentSlotV1 {
    const fn new() -> Self {
        Self {
            state: AtomicU64::new(0),
            owner: UnsafeCell::new(MaybeUninit::uninit()),
        }
    }
}

// The atomic state grants exclusive access to the owner cell, and every
// transition which reads or writes it is additionally bound to this exact
// logical core and nonce. The non-Send owner is never moved between slots.
unsafe impl Sync for X86InitialGenerationPairResidentSlotV1 {}

static X86_INITIAL_GENERATION_PAIR_RESIDENT_SLOTS_V1: [X86InitialGenerationPairResidentSlotV1;
    cpu::MAX_CORE] = [const { X86InitialGenerationPairResidentSlotV1::new() }; cpu::MAX_CORE];
static X86_INITIAL_GENERATION_PAIR_RESIDENT_NEXT_NONCE_V1: AtomicU64 = AtomicU64::new(1);

fn next_x86_initial_generation_pair_resident_nonce_v1() -> u64 {
    loop {
        let current = X86_INITIAL_GENERATION_PAIR_RESIDENT_NEXT_NONCE_V1.load(Ordering::Relaxed);
        if current == 0 || current >= X86_INITIAL_GENERATION_PAIR_RESIDENT_NONCE_MASK_V1 {
            shared_pid_generation_fail_stop();
        }
        if X86_INITIAL_GENERATION_PAIR_RESIDENT_NEXT_NONCE_V1
            .compare_exchange_weak(current, current + 1, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            return current;
        }
    }
}

#[must_use = "the resident slot reservation must cross the selector once or clear exact known loss"]
pub(crate) struct X86InitialGenerationPairResidentReservationV1 {
    identities: X86InitialGenerationIdentityPairV1,
    origin_core: usize,
    nonce: u64,
    armed: bool,
    _not_send_sync: core::marker::PhantomData<*mut ()>,
}

pub(crate) fn reserve_x86_initial_generation_pair_resident_exact_v1(
    identities: X86InitialGenerationIdentityPairV1,
) -> Result<X86InitialGenerationPairResidentReservationV1, ProcError> {
    if !x86_initial_generation_pair_identities_are_exact_v1(identities) {
        return Err(ProcError::InvalidPid);
    }
    let origin_core = cpu::current_core_id();
    let slot = X86_INITIAL_GENERATION_PAIR_RESIDENT_SLOTS_V1
        .get(origin_core)
        .ok_or(ProcError::Busy)?;
    let nonce = next_x86_initial_generation_pair_resident_nonce_v1();
    let reserved = x86_initial_generation_pair_resident_word_v1(
        X86_INITIAL_GENERATION_PAIR_RESIDENT_RESERVED_V1,
        nonce,
    );
    slot.state
        .compare_exchange(0, reserved, Ordering::AcqRel, Ordering::Acquire)
        .map_err(|_| ProcError::Busy)?;
    Ok(X86InitialGenerationPairResidentReservationV1 {
        identities,
        origin_core,
        nonce,
        armed: true,
        _not_send_sync: core::marker::PhantomData,
    })
}

impl X86InitialGenerationPairResidentReservationV1 {
    fn transition_exact_infallible(&self, from_phase: u8, to_phase: u8) {
        if !self.armed || cpu::current_core_id() != self.origin_core {
            shared_pid_generation_fail_stop();
        }
        let slot = &X86_INITIAL_GENERATION_PAIR_RESIDENT_SLOTS_V1[self.origin_core];
        let from = x86_initial_generation_pair_resident_word_v1(from_phase, self.nonce);
        let to = x86_initial_generation_pair_resident_word_v1(to_phase, self.nonce);
        if slot
            .state
            .compare_exchange(from, to, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            slot.state.store(
                x86_initial_generation_pair_resident_word_v1(
                    X86_INITIAL_GENERATION_PAIR_RESIDENT_QUARANTINED_V1,
                    self.nonce,
                ),
                Ordering::Release,
            );
            shared_pid_generation_fail_stop();
        }
    }

    fn begin_selector_attempt_infallible(&self) {
        self.transition_exact_infallible(
            X86_INITIAL_GENERATION_PAIR_RESIDENT_RESERVED_V1,
            X86_INITIAL_GENERATION_PAIR_RESIDENT_SELECTOR_PENDING_V1,
        );
    }

    fn clear_after_known_selector_loss_infallible(mut self) {
        if !self.armed || cpu::current_core_id() != self.origin_core {
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        let slot = &X86_INITIAL_GENERATION_PAIR_RESIDENT_SLOTS_V1[self.origin_core];
        let pending = x86_initial_generation_pair_resident_word_v1(
            X86_INITIAL_GENERATION_PAIR_RESIDENT_SELECTOR_PENDING_V1,
            self.nonce,
        );
        if slot
            .state
            .compare_exchange(pending, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        self.armed = false;
    }

    fn install_published_infallible(
        mut self,
        published: X86PublishedInitialGenerationPairV1<
            X86InitialGenerationPairArchitectureOwnerV1,
            X86InitialGenerationPairExtentOwnerV1,
        >,
    ) -> X86InitialGenerationPairInstalledReceiptV1 {
        self.transition_exact_infallible(
            X86_INITIAL_GENERATION_PAIR_RESIDENT_SELECTOR_PENDING_V1,
            X86_INITIAL_GENERATION_PAIR_RESIDENT_INSTALLING_V1,
        );
        let owner = published.into_resident_owner_infallible(self.origin_core, self.nonce);
        if owner.identities != self.identities || !owner.resident_exact() {
            core::mem::forget(owner);
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        let slot = &X86_INITIAL_GENERATION_PAIR_RESIDENT_SLOTS_V1[self.origin_core];
        // INSTALLING is exclusive for this exact core+nonce, so no other
        // reader can observe the uninitialized or partially written cell.
        unsafe {
            (*slot.owner.get()).write(owner);
        }
        slot.state.store(
            x86_initial_generation_pair_resident_word_v1(
                X86_INITIAL_GENERATION_PAIR_RESIDENT_ACTIVE_V1,
                self.nonce,
            ),
            Ordering::Release,
        );
        self.armed = false;
        X86InitialGenerationPairInstalledReceiptV1 {
            identities: self.identities,
            origin_core: self.origin_core,
            nonce: self.nonce,
        }
    }
}

impl Drop for X86InitialGenerationPairResidentReservationV1 {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if cpu::current_core_id() != self.origin_core {
            shared_pid_generation_fail_stop();
        }
        let slot = &X86_INITIAL_GENERATION_PAIR_RESIDENT_SLOTS_V1[self.origin_core];
        let reserved = x86_initial_generation_pair_resident_word_v1(
            X86_INITIAL_GENERATION_PAIR_RESIDENT_RESERVED_V1,
            self.nonce,
        );
        if slot
            .state
            .compare_exchange(reserved, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            slot.state.store(
                x86_initial_generation_pair_resident_word_v1(
                    X86_INITIAL_GENERATION_PAIR_RESIDENT_QUARANTINED_V1,
                    self.nonce,
                ),
                Ordering::Release,
            );
            shared_pid_generation_fail_stop();
        }
        self.armed = false;
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct X86InitialGenerationPairInstalledReceiptV1 {
    identities: X86InitialGenerationIdentityPairV1,
    origin_core: usize,
    nonce: u64,
}

impl X86InitialGenerationPairInstalledReceiptV1 {
    pub(crate) const fn identities(&self) -> X86InitialGenerationIdentityPairV1 {
        self.identities
    }
}

/// Published common endpoint/CapTable pair custody before resident installation.
#[must_use = "published endpoint and CapTable pair custody must enter the lifecycle owner"]
pub(crate) struct X86PublishedInitialGenerationPairV1<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> {
    identities: X86InitialGenerationIdentityPairV1,
    commit_receipt: crate::proc::unpublished_generation::GenericCohortCommitReceiptV1<2>,
    runtime_handoff: Option<X86VisibleRuntimeGenerationCustodyPairHandoffV1>,
    retirement_authorities: Option<
        crate::proc::unpublished_generation::ExecutionGenerationRuntimeRetirementAuthoritySetV1<2>,
    >,
    auxiliary: Option<
        crate::protected_endpoint::ProtectedEndpointCommonPairAuxiliaryCustodyV1<
            ArchitectureOwner,
            ExtentOwner,
        >,
    >,
    armed: bool,
}

impl<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> Drop for X86PublishedInitialGenerationPairV1<ArchitectureOwner, ExtentOwner>
{
    fn drop(&mut self) {
        if self.armed {
            if let Some(runtime_handoff) = self.runtime_handoff.take() {
                core::mem::forget(runtime_handoff);
            }
            if let Some(retirement_authorities) = self.retirement_authorities.take() {
                core::mem::forget(retirement_authorities);
            }
            if let Some(auxiliary) = self.auxiliary.take() {
                core::mem::forget(auxiliary);
            }
            shared_pid_generation_fail_stop();
        }
    }
}

impl
    X86PublishedInitialGenerationPairV1<
        X86InitialGenerationPairArchitectureOwnerV1,
        X86InitialGenerationPairExtentOwnerV1,
    >
{
    fn into_resident_owner_infallible(
        mut self,
        origin_core: usize,
        nonce: u64,
    ) -> X86InitialGenerationPairResidentOwnerV1 {
        if !self.armed
            || origin_core >= cpu::MAX_CORE
            || nonce == 0
            || !self.commit_receipt.integrity_is_exact()
            || self
                .commit_receipt
                .admissions()
                .map(|admission| admission.identity())
                != self.identities
        {
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        let runtime_handoff = self
            .runtime_handoff
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        let retirement_authorities = self
            .retirement_authorities
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        runtime_handoff
            .finish_visible_retained_infallible(self.commit_receipt, retirement_authorities);
        let auxiliary = self
            .auxiliary
            .take()
            .unwrap_or_else(|| shared_pid_generation_fail_stop());
        if !auxiliary.visible_retained_pair_exact(self.identities) {
            core::mem::forget(auxiliary);
            core::mem::forget(self);
            shared_pid_generation_fail_stop();
        }
        let owner = X86InitialGenerationPairResidentOwnerV1 {
            identities: self.identities,
            auxiliary: Some(auxiliary),
            origin_core,
            nonce,
            armed: true,
        };
        self.armed = false;
        owner
    }
}

/// Terminal result of the x86 C3.3 common-CAS suffix.
#[must_use = "the exact common-CAS suffix outcome retains every concrete cohort owner"]
pub(crate) enum X86InitialGenerationPairCommitOutcomeV1<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
> {
    Published(X86PublishedInitialGenerationPairV1<ArchitectureOwner, ExtentOwner>),
    RolledBack(X86RolledBackInitialGenerationPairV1),
}

/// Exact x86 C3.3 common-CAS suffix.
///
/// The D4 boot origin supplies the already-prepared cohort. This suffix owns
/// the single CAS, exact head/follower rendezvous, known-loss reverse terminal,
/// and the published runtime/common-auxiliary handoff.
fn commit_x86_initial_generation_pair_exact_v1<
    ArchitectureOwner: crate::memory::mapping_lease::ProtectedEndpointArchitectureMappingCustodyV1,
    ExtentOwner: crate::protected_endpoint::ProtectedEndpointExtentCustodyV1,
>(
    prepared: PreparedX86InitialGenerationPairCommitV1<ArchitectureOwner, ExtentOwner>,
) -> X86InitialGenerationPairCommitOutcomeV1<ArchitectureOwner, ExtentOwner> {
    let cohort = prepared.into_cohort_exact();
    let commit_identity = cohort.commit_identity();
    let post_cas = match cohort.commit_with_materializer(
        commit_identity,
        |resources, auxiliary, materializer_commit| {
            let auxiliary_identities =
                crate::proc::unpublished_generation::ExecutionGenerationCohortAuxiliaryCustodyV1::<
                    X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1,
                >::participant_identities_exact(auxiliary)
                .unwrap_or_else(|| shared_pid_generation_fail_stop());
            if materializer_commit != commit_identity
                || resources[0].identities != auxiliary_identities
            {
                shared_pid_generation_fail_stop();
            }
            X86InitialGenerationPairResourceOwnersV1::
                materialize_pair_before_selector_cas_infallible(
                    resources,
                    materializer_commit,
                );
        },
    ) {
        Ok(post_cas) => post_cas,
        Err((_reason, cohort)) => {
            let mut restored_resources = None;
            let cohort_rollback = cohort
                .rollback_all_before_cas(
                    commit_identity,
                    |resources, auxiliary, expected_identities| {
                        let (roots, res_claims) =
                            X86InitialGenerationPairResourceOwnersV1::
                                rollback_pair_before_selector_infallible(resources, auxiliary);
                        restored_resources = Some((expected_identities, roots, res_claims));
                        expected_identities.map(|identity| {
                            crate::proc::unpublished_generation::GenerationRollbackReceiptV1::new(
                                identity, 5, true,
                            )
                        })
                    },
                )
                .unwrap_or_else(|(_, cohort)| {
                    core::mem::forget(cohort);
                    shared_pid_generation_fail_stop();
                });
            let (identities, roots, res_claims) =
                restored_resources.unwrap_or_else(|| shared_pid_generation_fail_stop());
            return X86InitialGenerationPairCommitOutcomeV1::RolledBack(
                X86RolledBackInitialGenerationPairV1 {
                    identities,
                    roots,
                    res_claims,
                    cohort_rollback,
                },
            );
        }
    };
    let published = post_cas;
    let commit_receipt = match published
        .owner_local_commit_receipt_projection_exact()
        .filter(|receipt| {
            receipt.integrity_is_exact() && receipt.commit_identity() == commit_identity
        }) {
        Some(receipt) => receipt,
        None => {
            core::mem::forget(published);
            shared_pid_generation_fail_stop()
        }
    };
    let (resources, auxiliary, retirement_authorities) = published
        .handoff_all_to_runtime_exact(commit_identity)
        .unwrap_or_else(|(_, published)| {
            core::mem::forget(published);
            shared_pid_generation_fail_stop()
        });
    let identities = commit_receipt
        .admissions()
        .map(|admission| admission.identity());
    let runtime_handoff =
        X86InitialGenerationPairResourceOwnersV1::retain_runtime_handoff_pair_infallible(
            resources,
            &commit_receipt,
            &retirement_authorities,
        );
    X86InitialGenerationPairCommitOutcomeV1::Published(X86PublishedInitialGenerationPairV1 {
        identities,
        commit_receipt,
        runtime_handoff: Some(runtime_handoff),
        retirement_authorities: Some(retirement_authorities),
        auxiliary: Some(auxiliary),
        armed: true,
    })
}

#[must_use = "the selector result must install, clear exact known loss, or remain quarantined"]
pub(crate) enum X86InitialGenerationPairResidentInstallOutcomeV1 {
    Published(X86InitialGenerationPairInstalledReceiptV1),
    RolledBack(X86RolledBackInitialGenerationPairV1),
}

/// One non-retry production suffix for the x86_64 D4 boot origin.
///
/// The caller reserves the exact same-core resident slot before the selector
/// attempt. A successful CAS moves every runtime member into the existing
/// VisibleRetained receipt, drops the registry guard, then installs only the
/// concrete common auxiliary before ACTIVE is published.
pub(crate) fn commit_and_activate_x86_initial_generation_pair_exact_v1(
    prepared: PreparedX86InitialGenerationPairCommitV1<
        X86InitialGenerationPairArchitectureOwnerV1,
        X86InitialGenerationPairExtentOwnerV1,
    >,
    resident: X86InitialGenerationPairResidentReservationV1,
) -> X86InitialGenerationPairResidentInstallOutcomeV1 {
    if prepared.identities() != resident.identities {
        core::mem::forget(prepared);
        core::mem::forget(resident);
        shared_pid_generation_fail_stop();
    }
    resident.begin_selector_attempt_infallible();
    match commit_x86_initial_generation_pair_exact_v1(prepared) {
        X86InitialGenerationPairCommitOutcomeV1::Published(published) => {
            X86InitialGenerationPairResidentInstallOutcomeV1::Published(
                resident.install_published_infallible(published),
            )
        }
        X86InitialGenerationPairCommitOutcomeV1::RolledBack(rolled_back) => {
            resident.clear_after_known_selector_loss_infallible();
            X86InitialGenerationPairResidentInstallOutcomeV1::RolledBack(rolled_back)
        }
    }
}

pub struct ProcTable {
    slots: [ProcSlot; MAX_ENVS],
    execution_creation_admission_enabled: bool,
}

impl ProcTable {
    pub const fn new() -> Self {
        const SLOT: ProcSlot = ProcSlot::vacant();
        Self {
            slots: [SLOT; MAX_ENVS],
            execution_creation_admission_enabled: false,
        }
    }

    const fn production() -> Self {
        let mut table = Self::new();
        table.execution_creation_admission_enabled = true;
        table
    }

    pub fn capacity(&self) -> usize {
        MAX_ENVS
    }

    pub fn for_each_active_including_reserved<F>(&self, mut f: F)
    where
        F: FnMut(u32, &ProcEntry, u16, usize),
    {
        for (idx, slot) in self.slots.iter().enumerate() {
            let Some(pid) = proc_slot_visible_pid_exact(idx, slot) else {
                continue;
            };
            f(pid, &slot.entry, slot.generation, idx);
        }
    }

    pub(crate) fn register_reserved_with_unpublished_generation(
        &mut self,
        pid: u32,
        entry: ProcEntry,
        owner: X86UnpublishedInitialGenerationV1,
    ) -> Result<(), (ProcError, X86UnpublishedInitialGenerationV1)> {
        let (idx, generation) = decode_pid(pid);
        if !abi::proc::exact_pid_identity_is_valid_v1(pid)
            || idx >= RESERVED_PID_BOUND
            || generation != 0
            || entry.cr3_phys != 0
            || !abi::proc::env_creation_phase_is_valid_v1(entry.creation_phase)
            || self.slots[idx].reservation_active
            || owner.full_pid() != pid
        {
            return Err((ProcError::InvalidPid, owner));
        }
        let production_enabled = self.execution_creation_admission_enabled;
        let staged = match prepare_x86_staged_initial_generation(owner, production_enabled) {
            Ok(staged) => staged,
            Err(error) => return Err(error),
        };
        let identity = staged.identity();
        if staged
            .inspect_resources_before_cas(identity, |resources| {
                if x86_initial_generation_resources_are_exact(resources, identity) {
                    Ok(())
                } else {
                    Err(())
                }
            })
            .is_err()
        {
            return Err((
                ProcError::Busy,
                rollback_x86_staged_initial_generation_infallible(staged),
            ));
        }
        let Some(auxiliary) =
            crate::proc::unpublished_generation::NoEndpointSetCohortCustodyV1::<1>::prepare_exact(
                [identity],
            )
        else {
            return Err((
                ProcError::Busy,
                rollback_x86_staged_initial_generation_infallible(staged),
            ));
        };
        let selector = match prepare_x86_execution_generation_selector_v1(pid) {
            Ok(selector) => selector,
            Err(_) => {
                drop(auxiliary);
                return Err((
                    ProcError::Busy,
                    rollback_x86_staged_initial_generation_infallible(staged),
                ));
            }
        };
        let cohort =
            match crate::proc::unpublished_generation::prepare_generation_cohort_commit_exact(
                [staged],
                [identity],
                auxiliary,
                selector,
            ) {
                Ok(cohort) => cohort,
                Err((_, [staged], auxiliary, selector)) => {
                    drop(auxiliary);
                    drop(selector);
                    return Err((
                        ProcError::Busy,
                        rollback_x86_staged_initial_generation_infallible(staged),
                    ));
                }
            };
        let commit_identity = cohort.commit_identity();
        let slot = &mut self.slots[idx];
        let post_cas = match cohort.commit_with_materializer(
            commit_identity,
            |[resources], _auxiliary, materializer_commit| {
                if materializer_commit != commit_identity
                    || resources.identity() != identity
                {
                    shared_pid_generation_fail_stop();
                }
                let parts = resources.take_prepared_parts_infallible();
                let (page_table, proc_mem, res_claims, proc_publication, sealed_root) =
                    parts.into_parts();
                let X86PreparedProcPublicationV1 {
                    full_pid,
                    root: prepared_root,
                    runtime_claims,
                    address_identity,
                    creation_admission,
                    runtime_custody,
                } = proc_publication;
                if full_pid != pid || prepared_root != identity.root() {
                    core::mem::forget(page_table);
                    core::mem::forget(proc_mem);
                    core::mem::forget(res_claims);
                    core::mem::forget(runtime_claims);
                    core::mem::forget(address_identity);
                    core::mem::forget(creation_admission);
                    core::mem::forget(runtime_custody);
                    core::mem::forget(sealed_root);
                    shared_pid_generation_fail_stop();
                }
                let page_table = crate::arch::x86_64::paging::
                    materialize_unpublished_page_table_root_hidden_before_selector_cas_infallible_v1(
                        page_table,
                        sealed_root,
                    );
                if page_table.root() != identity.root()
                    || page_table.root_generation() != identity.root_generation()
                {
                    core::mem::forget(page_table);
                    core::mem::forget(proc_mem);
                    core::mem::forget(res_claims);
                    core::mem::forget(runtime_claims);
                    core::mem::forget(address_identity);
                    core::mem::forget(creation_admission);
                    core::mem::forget(runtime_custody);
                    shared_pid_generation_fail_stop();
                }
                let res_claims = res_claims.publish_hidden_closed_infallible(
                    pid,
                    identity.root(),
                    identity.root_generation(),
                );
                let runtime_claims =
                    runtime_claims.materialize_hidden_before_selector_cas_infallible();
                let address_identity =
                    address_identity.finish_hidden_staging_infallible();
                let creation_admission = creation_admission
                    .materialize_hidden_before_selector_cas_infallible(
                        entry.creation_phase,
                    );
                let runtime = runtime_custody
                    .materialize_hidden_before_selector_cas_infallible(
                        X86HiddenInitialRuntimeGenerationCustodyV1 {
                            identity,
                            proc_mem,
                            runtime_claims,
                            res_claims,
                            address_identity,
                            creation_admission,
                        },
                    );
                let proc_slot =
                    X86HiddenProcSlotPublicationV1::stage_infallible(slot, identity, entry);
                resources.mark_hidden_materialized_infallible(
                    X86HiddenInitialGenerationMaterializationV1 {
                        identity,
                        proc_slot,
                        page_table,
                        runtime,
                    },
                );
            },
        ) {
            Ok(post_cas) => post_cas,
            Err((_, cohort)) => {
                return Err((
                    ProcError::Busy,
                    rollback_x86_prepared_initial_generation_cohort_infallible(cohort),
                ));
            }
        };
        let published = post_cas;
        let commit_receipt = match published.commit_receipt_exact().filter(|receipt| {
            receipt.integrity_is_exact()
                && receipt.commit_identity() == commit_identity
                && receipt.admissions()[0].identity() == identity
                && crate::proc::unpublished_generation::recover_generic_cohort_commit_receipt_exact(
                    receipt.selector_identity(),
                    receipt.commit_identity(),
                ) == Some(*receipt)
        }) {
            Some(receipt) => receipt,
            None => {
                core::mem::forget(published);
                shared_pid_generation_fail_stop();
            }
        };
        let ([resources], auxiliary, retirement_authorities) = published
            .handoff_all_to_runtime_exact(commit_identity)
            .unwrap_or_else(|(_, published)| {
                core::mem::forget(published);
                shared_pid_generation_fail_stop();
            });
        drop(auxiliary);
        resources.finish_runtime_handoff_infallible(commit_receipt, retirement_authorities);
        Ok(())
    }

    pub fn set_entry_stack(&mut self, pid: u32, entry: u64, stack: u64) -> Result<(), ProcError> {
        let slot = self.slot_mut(pid).ok_or(ProcError::InvalidPid)?;
        slot.entry.entry = entry;
        slot.entry.stack = stack;
        Ok(())
    }

    pub fn get_opt(&self, pid: u32) -> Option<ProcEntry> {
        self.slot(pid).map(|slot| slot.entry)
    }

    #[cfg(target_arch = "x86_64")]
    pub fn save_trapframe(&mut self, pid: u32, tf: TrapFrame) -> Result<(), ProcError> {
        let slot = self.slot_mut(pid).ok_or(ProcError::InvalidPid)?;
        slot.tf = tf;
        slot.tf_valid = true;
        Ok(())
    }

    #[cfg(target_arch = "x86_64")]
    pub fn load_trapframe(&self, pid: u32) -> Option<TrapFrame> {
        let slot = self.slot(pid)?;
        if !slot.tf_valid {
            return None;
        }
        Some(slot.tf)
    }

    pub fn first_active_pid(&self) -> Option<u32> {
        self.slots
            .iter()
            .enumerate()
            .skip(RESERVED_PID_BOUND)
            .filter_map(|(idx, slot)| {
                (slot.entry.cr3_phys != 0)
                    .then(|| proc_slot_visible_pid_exact(idx, slot))
                    .flatten()
            })
            .next()
    }

    pub fn pid_for_index(&self, index: usize) -> Option<u32> {
        if index >= self.slots.len() {
            return None;
        }
        let slot = &self.slots[index];
        proc_slot_visible_pid_exact(index, slot)
    }

    fn slot(&self, pid: u32) -> Option<&ProcSlot> {
        if !abi::proc::exact_pid_identity_is_valid_v1(pid) {
            return None;
        }
        let (idx, generation) = decode_pid(pid);
        if idx >= self.slots.len() {
            return None;
        }
        let slot = &self.slots[idx];
        if !slot.reservation_active
            || slot.generation != generation
            || !abi::proc::env_creation_phase_is_valid_v1(slot.entry.creation_phase)
            || proc_slot_visible_pid_exact(idx, slot) != Some(pid)
        {
            return None;
        }
        Some(slot)
    }

    fn slot_mut(&mut self, pid: u32) -> Option<&mut ProcSlot> {
        if !abi::proc::exact_pid_identity_is_valid_v1(pid) {
            return None;
        }
        let (idx, generation) = decode_pid(pid);
        if idx >= self.slots.len() {
            return None;
        }
        if proc_slot_visible_pid_exact(idx, &self.slots[idx]) != Some(pid) {
            return None;
        }
        let slot = &mut self.slots[idx];
        if slot.generation != generation {
            return None;
        }
        Some(slot)
    }
}

pub fn active_pid_for_index(index: usize) -> Option<u32> {
    PROC_TABLE.lock().pid_for_index(index)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcError {
    InvalidPid,
    ReservedPid,
    TableFull,
    Busy,
}

fn encode_pid(index: usize, generation: u16) -> u32 {
    ((generation as u32) << PID_INDEX_BITS) | ((index as u32) & PID_INDEX_MASK)
}

pub fn pid_index(pid: u32) -> usize {
    (pid & PID_INDEX_MASK) as usize
}

#[inline]
pub fn is_reserved_pid(pid: u32) -> bool {
    pid_index(pid) < RESERVED_PID_BOUND
}

fn decode_pid(pid: u32) -> (usize, u16) {
    (
        pid_index(pid),
        ((pid >> PID_INDEX_BITS) & ((1 << PID_GENERATION_BITS) - 1)) as u16,
    )
}

pub static PROC_TABLE: Mutex<ProcTable> = Mutex::new(ProcTable::production());

pub fn current_pid_for_core(core: usize) -> Option<u32> {
    crate::arch::x86_64::execution::current_pid_for_core_v1(core)
}

pub fn current_pid() -> Option<u32> {
    crate::arch::x86_64::execution::current_pid_v1()
}
