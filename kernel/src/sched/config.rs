use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use abi::sched::{
    AFFINITY_VERSION_V1, CONFIG_VERSION_V1, ProcSchedAffinityV1, ProcSchedConfigV1,
    ProcSchedPolicyV1, SCHED_FLAG_ENFORCE_AFFINITY,
};

use crate::proc::{MAX_ENVS, pid_index};
use crate::sched::arch;

const DEFAULT_POLICY: u16 = ProcSchedPolicyV1::RoundRobin as u16;
const DEFAULT_FLAGS: u16 = SCHED_FLAG_ENFORCE_AFFINITY;

// One publication per generation: the low word is the allocation from
// native configuration, the high word an optional self-selection inside
// it. A native assignment replaces both. A self-selection can be changed
// without permanently giving up any CPU in the underlying allocation.
const _: () = assert!(arch::MAX_CORE <= u32::BITS as usize);
static AFFINITY_WRITER: crate::sync::Mutex<()> = crate::sync::Mutex::new(());
static PID_AFFINITY: [AtomicU64; MAX_ENVS] = [const { AtomicU64::new(0) }; MAX_ENVS];
static PID_POLICY_FLAGS: [AtomicU32; MAX_ENVS] = [const { AtomicU32::new(0) }; MAX_ENVS];
static PID_SLICE: [AtomicU32; MAX_ENVS] = [const { AtomicU32::new(0) }; MAX_ENVS];
static PID_NICE_PRIO: [AtomicU32; MAX_ENVS] = [const { AtomicU32::new(0) }; MAX_ENVS];

const CONFIG_SLOT_FREE: u32 = 0;
const CONFIG_SLOT_ACTIVE: u32 = 1;
const CONFIG_SLOT_RESERVED: u32 = 2;
const CONFIG_SLOT_COMMITTING: u32 = 3;
// A temporary initial-run freeze must not authorize cross-domain teardown.
#[cfg(any(test, target_arch = "aarch64"))]
const CONFIG_SLOT_FROZEN: u32 = 4;

static CONFIG_SLOT_PHASE: [AtomicU32; MAX_ENVS] =
    [const { AtomicU32::new(CONFIG_SLOT_FREE) }; MAX_ENVS];
static CONFIG_ACTIVE_OPERATIONS: [AtomicU32; MAX_ENVS] = [const { AtomicU32::new(0) }; MAX_ENVS];
/// A non-zero value binds this local slot to the architecture-neutral cohort
/// selector.  The local ACTIVE phase is then only hidden-resident state; it
/// cannot authorize an operation until the exact `(full PID, root)` appears
/// in the current selector record.
static CONFIG_COHORT_ROOT: [AtomicU64; MAX_ENVS] = [const { AtomicU64::new(0) }; MAX_ENVS];
static CONFIG_COHORT_ROOT_GENERATION: [AtomicU64; MAX_ENVS] =
    [const { AtomicU64::new(0) }; MAX_ENVS];
#[cfg(any(test, not(target_arch = "aarch64")))]
static CONFIG_GENERATION_OWNER: [AtomicU32; MAX_ENVS] = [const { AtomicU32::new(0) }; MAX_ENVS];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    InvalidPid,
    InvalidMask,
    InvalidPolicy,
    InvalidVersion,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    target_arch = "x86_64",
    allow(
        dead_code,
        reason = "x86 exact release is owned by the composite config terminal seal"
    )
)]
pub(crate) enum GenerationReleaseOutcomeV1 {
    Released,
    Pending { active_operations: u32 },
    Rejected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) enum ConfigTerminalSealErrorV1 {
    InvalidPid { pid: u32 },
    WrongOwner { pid: u32 },
    PhaseUnavailable { pid: u32, phase: u32 },
    ActiveOperationsPending { pid: u32, count: u32 },
}

/// Exact-generation operation admission shared by runtime resource domains.
///
/// The scheduler/config terminal seal closes this gate and waits for every
/// owner to drain before any PID-indexed resource can be detached. Resource
/// domains must keep this opaque guard alive across every dereference or
/// publication derived from the PID generation.
pub(crate) struct RuntimeGenerationOperationGuardV1 {
    index: usize,
}

impl Drop for RuntimeGenerationOperationGuardV1 {
    fn drop(&mut self) {
        CONFIG_ACTIVE_OPERATIONS[self.index].fetch_sub(1, Ordering::SeqCst);
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ProcSchedConfig {
    pub policy: u16,
    pub flags: u16,
    pub base_timeslice_ticks: u32,
    pub nice: i16,
    pub priority: i16,
}

#[inline]
fn generation_owner_is_exact(pid: u32) -> bool {
    // Unit tests use the same bounded owner word on every host architecture.
    // The production AArch64 build continues to bind exactness to PID_STATE;
    // this local owner is never compiled into that path.
    #[cfg(test)]
    {
        let index = pid_index(pid);
        pid != 0
            && index < MAX_ENVS
            && CONFIG_GENERATION_OWNER[index].load(Ordering::Acquire) == pid
    }
    #[cfg(all(not(test), target_arch = "aarch64"))]
    {
        crate::sched::arch::pid_state_generation_is_exact(pid)
    }
    #[cfg(all(not(test), not(target_arch = "aarch64")))]
    {
        let index = pid_index(pid);
        pid != 0
            && index < MAX_ENVS
            && CONFIG_GENERATION_OWNER[index].load(Ordering::Acquire) == pid
    }
}

#[inline]
fn legacy_shared_generation_is_published(pid: u32) -> bool {
    #[cfg(test)]
    {
        let _ = pid;
        true
    }
    #[cfg(all(not(test), target_arch = "aarch64"))]
    {
        crate::sched::arch::pid_state_generation_is_published_exact(pid)
    }
    #[cfg(all(not(test), not(target_arch = "aarch64")))]
    {
        let _ = pid;
        true
    }
}

#[inline]
fn publication_frontier_is_current_exact_with(
    pid: u32,
    cohort_root: u64,
    cohort_root_generation: u64,
    cohort_is_current_exact: impl FnOnce(u32, u64, u64) -> bool,
    legacy_is_published: impl FnOnce(u32) -> bool,
) -> bool {
    if cohort_root == 0 {
        cohort_root_generation == 0 && legacy_is_published(pid)
    } else {
        cohort_root_generation != 0
            && cohort_is_current_exact(pid, cohort_root, cohort_root_generation)
    }
}

#[inline]
fn shared_generation_is_published(pid: u32) -> bool {
    let index = pid_index(pid);
    if pid == 0 || index >= MAX_ENVS {
        return false;
    }
    publication_frontier_is_current_exact_with(
        pid,
        CONFIG_COHORT_ROOT[index].load(Ordering::Acquire),
        CONFIG_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire),
        |full_pid, root, root_generation| {
            crate::proc::unpublished_generation::
                published_execution_generation_admission_for_pid_exact(full_pid)
                .is_some_and(|admission| {
                    let identity = admission.identity();
                    identity.full_pid() == full_pid
                        && identity.root() == root
                        && identity.root_generation() == root_generation
                        && identity.cap_table_owner_generation() == u64::from(full_pid)
                })
        },
        legacy_shared_generation_is_published,
    )
}

#[cfg(any(test, not(target_arch = "aarch64")))]
#[inline]
fn claim_generation_owner_exact(owner: &AtomicU32, pid: u32) -> bool {
    pid != 0
        && owner
            .compare_exchange(0, pid, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
}

#[cfg(any(test, not(target_arch = "aarch64")))]
#[inline]
fn release_generation_owner_exact(owner: &AtomicU32, pid: u32) -> bool {
    owner
        .compare_exchange(pid, 0, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
}

#[inline]
fn config_operation_allowed(
    owner_is_exact: bool,
    phase: u32,
    shared_generation_is_published: bool,
) -> bool {
    owner_is_exact && phase == CONFIG_SLOT_ACTIVE && shared_generation_is_published
}

#[inline]
fn config_index_is_valid(index: usize) -> bool {
    #[cfg(all(not(test), target_arch = "aarch64"))]
    {
        index < MAX_ENVS
    }
    #[cfg(any(test, not(target_arch = "aarch64")))]
    {
        (crate::proc::FIRST_USER_PID_INDEX..MAX_ENVS).contains(&index)
    }
}

#[inline]
fn fixed_service_legacy_affinity_bypass_is_allowed(
    pid: u32,
    cohort_root: u64,
    cohort_root_generation: u64,
) -> bool {
    matches!(
        pid,
        crate::storage::DISPLAYOS_PID
            | crate::storage::STORAGEOS_PID
            | crate::storage::ORCHESTRATOROS_PID
            | crate::storage::NETWORKOS_PID
            | crate::storage::DIAGNOSTICSOS_PID
    ) && cohort_root == 0
        && cohort_root_generation == 0
}

pub(crate) fn begin_runtime_generation_operation(
    pid: u32,
) -> Option<RuntimeGenerationOperationGuardV1> {
    begin_runtime_generation_operation_with_rejected_probe(pid, || {})
}

fn begin_runtime_generation_operation_with_rejected_probe(
    pid: u32,
    rejected_probe: impl FnOnce(),
) -> Option<RuntimeGenerationOperationGuardV1> {
    if pid == 0 {
        return None;
    }
    let index = pid_index(pid);
    if !config_index_is_valid(index) {
        return None;
    }
    let operations = &CONFIG_ACTIVE_OPERATIONS[index];
    // Count before observing the phase in the same global SC order as the
    // closer's phase CAS followed by its count observation. Acquire/Release
    // alone on these two atomic words permits both sides to miss the other.
    let mut active = operations.load(Ordering::SeqCst);
    loop {
        if active == u32::MAX {
            return None;
        }
        match operations.compare_exchange_weak(
            active,
            active + 1,
            Ordering::SeqCst,
            Ordering::SeqCst,
        ) {
            Ok(_) => break,
            Err(observed) => active = observed,
        }
    }
    if !config_operation_allowed(
        generation_owner_is_exact(pid),
        CONFIG_SLOT_PHASE[index].load(Ordering::SeqCst),
        shared_generation_is_published(pid),
    ) {
        rejected_probe();
        operations.fetch_sub(1, Ordering::SeqCst);
        return None;
    }
    Some(RuntimeGenerationOperationGuardV1 { index })
}

/// True only while the exact PID generation has entered its one-way terminal
/// admission phase and every operation admitted through this module has
/// drained. Resource-domain teardown seals use this to enforce the global
/// `generation seal -> domain drain -> detach` order instead of relying on a
/// caller comment or a best-effort scan.
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) fn runtime_generation_terminal_is_drained(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let index = pid_index(pid);
    index < MAX_ENVS
        && generation_owner_is_exact(pid)
        && CONFIG_SLOT_PHASE[index].load(Ordering::SeqCst) == CONFIG_SLOT_COMMITTING
        && CONFIG_ACTIVE_OPERATIONS[index].load(Ordering::SeqCst) == 0
}

fn begin_config_operation(pid: u32) -> Option<RuntimeGenerationOperationGuardV1> {
    begin_runtime_generation_operation(pid)
}

/// Reserve the config mechanism for an exact full PID generation. The local
/// fields are initialized here, but operation admission remains closed until
/// the architecture publication marker becomes ACTIVE.
pub(crate) fn claim_generation(pid: u32) -> bool {
    let index = pid_index(pid);
    if pid == 0 || index >= MAX_ENVS {
        return false;
    }
    #[cfg(any(test, not(target_arch = "aarch64")))]
    if !claim_generation_owner_exact(&CONFIG_GENERATION_OWNER[index], pid) {
        return false;
    }
    if !generation_owner_is_exact(pid) {
        #[cfg(any(test, not(target_arch = "aarch64")))]
        CONFIG_GENERATION_OWNER[index].store(0, Ordering::Release);
        return false;
    }
    if CONFIG_SLOT_PHASE[index]
        .compare_exchange(
            CONFIG_SLOT_FREE,
            CONFIG_SLOT_COMMITTING,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_err()
    {
        #[cfg(any(test, not(target_arch = "aarch64")))]
        CONFIG_GENERATION_OWNER[index].store(0, Ordering::Release);
        return false;
    }
    PID_AFFINITY[index].store(0, Ordering::Release);
    PID_POLICY_FLAGS[index].store(0, Ordering::Release);
    PID_SLICE[index].store(0, Ordering::Release);
    PID_NICE_PRIO[index].store(0, Ordering::Release);
    CONFIG_SLOT_PHASE[index].store(CONFIG_SLOT_RESERVED, Ordering::Release);
    true
}

pub(crate) fn generation_claim_is_exact(pid: u32) -> bool {
    let index = pid_index(pid);
    if pid == 0 || index >= MAX_ENVS || !generation_owner_is_exact(pid) {
        return false;
    }
    matches!(
        CONFIG_SLOT_PHASE[index].load(Ordering::Acquire),
        CONFIG_SLOT_RESERVED | CONFIG_SLOT_ACTIVE
    )
}

/// Local preparation only. Registration checks this before publishing the
/// shared generation; runtime callers must also require shared publication.
pub(crate) fn generation_is_locally_published_exact(pid: u32) -> bool {
    let index = pid_index(pid);
    pid != 0
        && index < MAX_ENVS
        && generation_owner_is_exact(pid)
        && CONFIG_SLOT_PHASE[index].load(Ordering::Acquire) == CONFIG_SLOT_ACTIVE
}

pub(crate) fn generation_is_published_exact(pid: u32) -> bool {
    generation_is_locally_published_exact(pid) && shared_generation_is_published(pid)
}

/// Publish initialized config state. On AArch64 this is only a local publish:
/// operations remain rejected until PID_STATE_ACTIVE is stored last.
pub(crate) fn publish_generation(pid: u32) -> bool {
    let index = pid_index(pid);
    if pid == 0 || index >= MAX_ENVS || !generation_owner_is_exact(pid) {
        return false;
    }
    // RESERVED admits no runtime field access. Count-before-phase can still
    // include an already rejected probe waiting to decrement; that count is
    // not an admitted operation and must not poison initial publication.
    // Exact owner + this one-way CAS remain mandatory, and common publication
    // still gates every access. ACTIVE freeze/terminal teardown retain their
    // SC operation-drain checks.
    CONFIG_SLOT_PHASE[index]
        .compare_exchange(
            CONFIG_SLOT_RESERVED,
            CONFIG_SLOT_ACTIVE,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_ok()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConfigCohortCustodyPhaseV1 {
    Claimed,
    HiddenResident,
    VisibleRetained,
    /// This temporary owner may roll back without changing the live shared PID.
    SharedMember,
}

/// Move-only owner that binds one already-claimed config slot to the common
/// execution-generation selector.
///
/// `finish_hidden_staging_infallible` performs the final local phase write
/// before the selector CAS.  The subsequent visibility transition changes
/// only this Rust-owned phase; it never writes a slot or atomic.
#[must_use = "cohort config custody must be retained, rolled back, or retired"]
pub(crate) struct ConfigCohortGenerationCustodyV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    phase: ConfigCohortCustodyPhaseV1,
    armed: bool,
    _not_sync: core::marker::PhantomData<core::cell::Cell<()>>,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Reversible transfer of this PID's payload and exact cohort tags. The writer
/// remains held after the owner-local post-CAS move until this wrapper drops.
#[cfg(any(test, target_arch = "aarch64"))]
#[must_use = "resolve the old owner and retain the writer through new resident install"]
pub(crate) struct PreparedConfigImageReplacementV1 {
    tags: crate::proc::unpublished_generation::ImageDomainTagsV1,
    old: Option<ConfigCohortGenerationCustodyV1>,
    successor: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    writer: Option<ConfigGroupClosedPhaseV1<1>>,
    materialized: bool,
    committed: bool,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl PreparedConfigImageReplacementV1 {
    /// Borrow comparison identity only while this actual writer still freezes
    /// the predecessor. Namespace reads must not reacquire ACTIVE admission
    /// after we have closed it, nor continue after hidden materialization.
    pub(crate) fn frozen_predecessor_identity_exact(
        &self,
    ) -> Option<crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1> {
        let old = self.old.as_ref()?.identity;
        (!self.committed && !self.materialized && self.writer_retains_exact(old)).then_some(old)
    }

    pub(crate) const fn new_identity_exact(
        &self,
    ) -> crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1 {
        self.successor
    }

    fn writer_retains_exact(
        &self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> bool {
        let (root_tag, generation_tag) = self.tags.at(identity);
        let index = pid_index(identity.full_pid());
        self.writer.as_ref().is_some_and(|writer| {
            writer.armed
                && writer.phase == CONFIG_SLOT_FROZEN
                && writer.members.as_slice() == [identity.full_pid()]
        }) && generation_owner_is_exact(identity.full_pid())
            && CONFIG_SLOT_PHASE[index].load(Ordering::Acquire) == CONFIG_SLOT_FROZEN
            && CONFIG_COHORT_ROOT[index].load(Ordering::Acquire) == root_tag
            && CONFIG_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire) == generation_tag
    }

    fn set_root_tuple_infallible(
        &mut self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) {
        let (root_tag, generation_tag) = self.tags.at(identity);
        let index = pid_index(identity.full_pid());
        CONFIG_COHORT_ROOT_GENERATION[index].store(generation_tag, Ordering::Release);
        CONFIG_COHORT_ROOT[index].store(root_tag, Ordering::Release);
    }

    pub(crate) fn materialize_hidden_infallible(&mut self) {
        let old = self
            .old
            .as_ref()
            .unwrap_or_else(|| {
                config_terminal_fail_stop(
                    abi::sched_config_failure::Site::BindCohort,
                    self.successor.full_pid(),
                    None,
                    None,
                )
            })
            .identity;
        if self.committed || self.materialized || !self.writer_retains_exact(old) {
            config_terminal_fail_stop(
                abi::sched_config_failure::Site::BindCohort,
                self.successor.full_pid(),
                None,
                None,
            );
        }
        self.set_root_tuple_infallible(self.successor);
        self.materialized = true;
    }

    /// Only local ownership moves here: no atomics, allocation, admission or
    /// global revalidation follows the common selector CAS.
    pub(crate) fn commit_owner_after_selector_infallible(
        &mut self,
    ) -> ConfigCohortGenerationCustodyV1 {
        if self.committed || !self.materialized {
            config_terminal_fail_stop(
                abi::sched_config_failure::Site::BindCohort,
                self.successor.full_pid(),
                None,
                None,
            );
        }
        let mut owner = self.old.take().unwrap_or_else(|| {
            config_terminal_fail_stop(
                abi::sched_config_failure::Site::BindCohort,
                self.successor.full_pid(),
                None,
                None,
            )
        });
        owner.identity = self.successor;
        owner.phase = ConfigCohortCustodyPhaseV1::VisibleRetained;
        self.committed = true;
        owner
    }

    pub(crate) fn rollback_before_selector(mut self) -> ConfigCohortGenerationCustodyV1 {
        self.rollback_owner_before_selector()
    }

    /// Return old custody while retaining this exact writer until the old
    /// resident and all rollback resources are installed. Drop releases it.
    pub(crate) fn rollback_owner_before_selector(&mut self) -> ConfigCohortGenerationCustodyV1 {
        if self.committed {
            config_terminal_fail_stop(
                abi::sched_config_failure::Site::BindCohort,
                self.successor.full_pid(),
                None,
                None,
            );
        }
        let old = self
            .old
            .as_ref()
            .unwrap_or_else(|| {
                config_terminal_fail_stop(
                    abi::sched_config_failure::Site::BindCohort,
                    self.successor.full_pid(),
                    None,
                    None,
                )
            })
            .identity;
        let observed = if self.materialized {
            self.successor
        } else {
            old
        };
        if !self.writer_retains_exact(observed) {
            config_terminal_fail_stop(
                abi::sched_config_failure::Site::BindCohort,
                self.successor.full_pid(),
                None,
                None,
            );
        }
        if self.materialized {
            self.set_root_tuple_infallible(old);
        }
        let owner = self.old.take().unwrap_or_else(|| {
            config_terminal_fail_stop(
                abi::sched_config_failure::Site::BindCohort,
                self.successor.full_pid(),
                None,
                None,
            )
        });
        self.committed = true;
        self.successor = old;
        self.materialized = false;
        owner
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl Drop for PreparedConfigImageReplacementV1 {
    fn drop(&mut self) {
        if !self.committed {
            // Never discard a live old owner or reopen a partially moved PID.
            core::mem::forget(self.old.take());
            core::mem::forget(self.writer.take());
            config_terminal_fail_stop(
                abi::sched_config_failure::Site::BindCohort,
                self.successor.full_pid(),
                None,
                None,
            );
        }
        if self.writer.is_some() && !self.writer_retains_exact(self.successor) {
            config_terminal_fail_stop(
                abi::sched_config_failure::Site::BindCohort,
                self.successor.full_pid(),
                None,
                None,
            );
        }
        drop(self.writer.take());
    }
}

impl ConfigCohortGenerationCustodyV1 {
    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(crate) fn from_shared_member(
        binding: &crate::proc::unpublished_generation::SharedMemberImageBindingV1<'_>,
    ) -> Self {
        Self {
            identity: binding.previous(),
            phase: ConfigCohortCustodyPhaseV1::SharedMember,
            armed: true,
            _not_sync: core::marker::PhantomData,
        }
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    /// The binding is comparison evidence; this actual old owner and its
    /// domain writer supply mutation custody. No scalar tuple grants it.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn prepare_image_replacement(
        self,
        binding: &crate::proc::unpublished_generation::ImageRuntimeBindingV1<'_>,
    ) -> Result<PreparedConfigImageReplacementV1, Self> {
        let identities = (binding.is_shared()
            == (self.phase == ConfigCohortCustodyPhaseV1::SharedMember))
            .then(|| binding.identities_exact())
            .flatten();
        let Some((old, successor)) = identities else {
            return Err(self);
        };
        let prepared = self.prepare_image_replacement_bound(old, successor)?;
        if binding.identities_exact() != Some((old, successor)) {
            return Err(prepared.rollback_before_selector());
        }
        Ok(prepared)
    }

    // The same production backend is tested without minting a selector binding.
    #[cfg(any(test, kagiroi_linux_personality_active))]
    fn prepare_image_replacement_bound(
        self,
        old: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        successor: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> Result<PreparedConfigImageReplacementV1, Self> {
        let tags = crate::proc::unpublished_generation::ImageDomainTagsV1::before(
            old,
            self.phase == ConfigCohortCustodyPhaseV1::SharedMember,
        );

        if !self.armed
            || !matches!(
                self.phase,
                ConfigCohortCustodyPhaseV1::VisibleRetained
                    | ConfigCohortCustodyPhaseV1::SharedMember
            )
            || self.identity != old
            || old.full_pid() != successor.full_pid()
            || old.root() == successor.root()
            || old.cap_table_owner_generation() != successor.cap_table_owner_generation()
        {
            return Err(self);
        }
        let index = pid_index(old.full_pid());
        if index >= MAX_ENVS
            || !generation_owner_is_exact(old.full_pid())
            || CONFIG_SLOT_PHASE[index].load(Ordering::Acquire) != CONFIG_SLOT_ACTIVE
            || CONFIG_COHORT_ROOT[index].load(Ordering::Acquire) != tags.at(old).0
            || CONFIG_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire) != tags.at(old).1
        {
            return Err(self);
        }
        let members =
            match crate::sched::execution_retirement_core::ExactPidSetV1::<1>::from_sorted(&[
                old.full_pid()
            ]) {
                Ok(members) => members,
                Err(_) => return Err(self),
            };
        let writer = match arm_group_closed_phase(members, CONFIG_SLOT_FROZEN, 0, || {}) {
            Ok(writer) => writer,
            Err(_) => return Err(self),
        };
        let prepared = PreparedConfigImageReplacementV1 {
            tags,
            old: Some(self),
            successor,
            writer: Some(writer),
            materialized: false,
            committed: false,
        };
        if !prepared.writer_retains_exact(old) {
            let mut prepared = prepared;
            prepared.committed = true;
            let old = prepared.old.take().unwrap();
            drop(prepared.writer.take());
            return Err(old);
        }
        Ok(prepared)
    }

    #[cfg_attr(
        all(not(test), target_arch = "aarch64"),
        allow(
            dead_code,
            reason = "x86_64 Phase 5 validates this config identity directly; the AArch64 Phase 6 lifecycle origin is not connected"
        )
    )]
    pub(crate) const fn identity(
        &self,
    ) -> crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1 {
        self.identity
    }

    #[cfg(target_arch = "x86_64")]
    pub(crate) fn revalidate_claimed_exact(&self) -> bool {
        self.phase == ConfigCohortCustodyPhaseV1::Claimed
            && self.slot_generation_matches(CONFIG_SLOT_RESERVED)
    }

    pub(crate) fn revalidate_hidden_or_visible_exact(&self) -> bool {
        self.slot_generation_matches(CONFIG_SLOT_ACTIVE)
    }

    fn slot_generation_matches(&self, slot_phase: u32) -> bool {
        let index = pid_index(self.identity.full_pid());
        self.armed
            && index < MAX_ENVS
            && generation_owner_is_exact(self.identity.full_pid())
            && CONFIG_COHORT_ROOT[index].load(Ordering::Acquire) == self.identity.root()
            && CONFIG_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire)
                == self.identity.root_generation()
            && CONFIG_SLOT_PHASE[index].load(Ordering::Acquire) == slot_phase
    }

    /// Finish every observable config write while the common selector still
    /// hides this generation.
    pub(crate) fn finish_hidden_staging_infallible(mut self) -> Self {
        if self.phase != ConfigCohortCustodyPhaseV1::Claimed
            || !self.armed
            || CONFIG_COHORT_ROOT[pid_index(self.identity.full_pid())].load(Ordering::Acquire)
                != self.identity.root()
            || CONFIG_COHORT_ROOT_GENERATION[pid_index(self.identity.full_pid())]
                .load(Ordering::Acquire)
                != self.identity.root_generation()
            || !publish_generation(self.identity.full_pid())
        {
            let identity = self.identity;
            core::mem::forget(self);
            config_terminal_fail_stop(
                abi::sched_config_failure::Site::HiddenPublish,
                identity.full_pid(),
                Some(CONFIG_SLOT_RESERVED),
                Some((identity.root(), identity.root_generation())),
            );
        }
        self.phase = ConfigCohortCustodyPhaseV1::HiddenResident;
        self
    }

    /// Post-selector-CAS ownership transition.  This method performs no
    /// globally observable state write.
    pub(crate) fn enter_visible_retained_ownership_infallible(&mut self) {
        if self.phase != ConfigCohortCustodyPhaseV1::HiddenResident
            || !self.revalidate_hidden_or_visible_exact()
            || !shared_generation_is_published(self.identity.full_pid())
        {
            config_terminal_fail_stop(
                abi::sched_config_failure::Site::VisibleOwnership,
                self.identity.full_pid(),
                Some(CONFIG_SLOT_ACTIVE),
                Some((self.identity.root(), self.identity.root_generation())),
            );
        }
        self.phase = ConfigCohortCustodyPhaseV1::VisibleRetained;
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn finish_after_terminal_infallible(mut self) {
        let index = pid_index(self.identity.full_pid());
        if self.phase != ConfigCohortCustodyPhaseV1::VisibleRetained
            || !self.armed
            || index >= MAX_ENVS
            || generation_owner_is_exact(self.identity.full_pid())
            || CONFIG_SLOT_PHASE[index].load(Ordering::Acquire) != CONFIG_SLOT_FREE
            || CONFIG_COHORT_ROOT[index].load(Ordering::Acquire) != 0
            || CONFIG_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire) != 0
        {
            let pid = self.identity.full_pid();
            core::mem::forget(self);
            config_terminal_fail_stop(
                abi::sched_config_failure::Site::TerminalFinish,
                pid,
                Some(CONFIG_SLOT_FREE),
                Some((0, 0)),
            );
        }
        self.armed = false;
    }

    fn rollback_hidden_in_place(&mut self) {
        if !self.armed || self.phase == ConfigCohortCustodyPhaseV1::SharedMember {
            return;
        }
        let pid = self.identity.full_pid();
        let index = pid_index(pid);
        if self.phase == ConfigCohortCustodyPhaseV1::VisibleRetained
            || index >= MAX_ENVS
            || shared_generation_is_published(pid)
            || crate::proc::unpublished_generation::
                published_execution_generation_admission_for_pid_root(
                    pid,
                    self.identity.root(),
                )
                .is_some()
            || CONFIG_COHORT_ROOT[index].load(Ordering::Acquire) != self.identity.root()
            || CONFIG_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire)
                != self.identity.root_generation()
        {
            self.armed = false;
            config_terminal_fail_stop(abi::sched_config_failure::Site::HiddenRollbackIdentity, pid, None, Some((self.identity.root(), self.identity.root_generation())));
        }
        let expected_phase = match self.phase {
            ConfigCohortCustodyPhaseV1::Claimed => CONFIG_SLOT_RESERVED,
            ConfigCohortCustodyPhaseV1::HiddenResident => CONFIG_SLOT_ACTIVE,
            ConfigCohortCustodyPhaseV1::VisibleRetained
            | ConfigCohortCustodyPhaseV1::SharedMember => unreachable!(),
        };
        if CONFIG_SLOT_PHASE[index]
            .compare_exchange(
                expected_phase,
                CONFIG_SLOT_COMMITTING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
            || CONFIG_ACTIVE_OPERATIONS[index].load(Ordering::Acquire) != 0
        {
            self.armed = false;
            config_terminal_fail_stop(
                abi::sched_config_failure::Site::HiddenRollbackPhase,
                pid,
                Some(expected_phase),
                Some((self.identity.root(), self.identity.root_generation())),
            );
        }
        clear_fields(index);
        if CONFIG_COHORT_ROOT[index]
            .compare_exchange(self.identity.root(), 0, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            self.armed = false;
            config_terminal_fail_stop(
                abi::sched_config_failure::Site::HiddenRollbackRoot,
                pid,
                Some(CONFIG_SLOT_COMMITTING),
                Some((self.identity.root(), self.identity.root_generation())),
            );
        }
        if CONFIG_COHORT_ROOT_GENERATION[index]
            .compare_exchange(
                self.identity.root_generation(),
                0,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            self.armed = false;
            config_terminal_fail_stop(
                abi::sched_config_failure::Site::HiddenRollbackGeneration,
                pid,
                Some(CONFIG_SLOT_COMMITTING),
                Some((0, self.identity.root_generation())),
            );
        }
        #[cfg(any(test, not(target_arch = "aarch64")))]
        if !release_generation_owner_exact(&CONFIG_GENERATION_OWNER[index], pid) {
            self.armed = false;
            config_terminal_fail_stop(
                abi::sched_config_failure::Site::HiddenRollbackOwner,
                pid,
                Some(CONFIG_SLOT_COMMITTING),
                Some((0, 0)),
            );
        }
        CONFIG_SLOT_PHASE[index].store(CONFIG_SLOT_FREE, Ordering::Release);
        self.armed = false;
    }
}

impl Drop for ConfigCohortGenerationCustodyV1 {
    fn drop(&mut self) {
        self.rollback_hidden_in_place();
    }
}

/// Bind an exact claimed slot to one typed unpublished-generation identity.
/// The identity is correlation data; the live claimed slot remains the
/// authority and this function returns its sole move-only cohort owner.
pub(crate) fn bind_cohort_generation_claim_exact(
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
) -> Option<ConfigCohortGenerationCustodyV1> {
    let pid = identity.full_pid();
    let index = pid_index(pid);
    if index >= MAX_ENVS
        || identity.root() == 0
        || !generation_owner_is_exact(pid)
        || CONFIG_SLOT_PHASE[index].load(Ordering::Acquire) != CONFIG_SLOT_RESERVED
    {
        return None;
    }
    if CONFIG_COHORT_ROOT_GENERATION[index]
        .compare_exchange(
            0,
            identity.root_generation(),
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_err()
    {
        return None;
    }
    if CONFIG_COHORT_ROOT[index]
        .compare_exchange(0, identity.root(), Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        if CONFIG_COHORT_ROOT_GENERATION[index]
            .compare_exchange(
                identity.root_generation(),
                0,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            config_terminal_fail_stop(
                abi::sched_config_failure::Site::BindCohort,
                identity.full_pid(),
                None,
                None,
            );
        }
        return None;
    }
    Some(ConfigCohortGenerationCustodyV1 {
        identity,
        phase: ConfigCohortCustodyPhaseV1::Claimed,
        armed: true,
        _not_sync: core::marker::PhantomData,
    })
}

/// Roll back a registration claim before the shared publication marker is
/// visible. AArch64 may already have locally published config because the
/// scheduler PID_STATE marker still keeps operations closed.
pub(crate) fn rollback_generation_claim(pid: u32) -> bool {
    let index = pid_index(pid);
    if pid == 0
        || index >= MAX_ENVS
        || !generation_owner_is_exact(pid)
        || CONFIG_COHORT_ROOT[index].load(Ordering::Acquire) != 0
        || CONFIG_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire) != 0
    {
        return false;
    }
    let phase = CONFIG_SLOT_PHASE[index].load(Ordering::Acquire);
    let rollback_phase_allowed = if phase == CONFIG_SLOT_RESERVED {
        true
    } else {
        #[cfg(all(not(test), target_arch = "aarch64"))]
        {
            phase == CONFIG_SLOT_ACTIVE && !shared_generation_is_published(pid)
        }
        #[cfg(any(test, not(target_arch = "aarch64")))]
        {
            false
        }
    };
    if !rollback_phase_allowed
        || CONFIG_ACTIVE_OPERATIONS[index].load(Ordering::Acquire) != 0
        || CONFIG_SLOT_PHASE[index]
            .compare_exchange(
                phase,
                CONFIG_SLOT_COMMITTING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
    {
        return false;
    }
    clear_fields(index);
    CONFIG_SLOT_PHASE[index].store(CONFIG_SLOT_FREE, Ordering::Release);
    CONFIG_COHORT_ROOT[index].store(0, Ordering::Release);
    CONFIG_COHORT_ROOT_GENERATION[index].store(0, Ordering::Release);
    #[cfg(any(test, not(target_arch = "aarch64")))]
    if !release_generation_owner_exact(&CONFIG_GENERATION_OWNER[index], pid) {
        config_terminal_fail_stop(
            abi::sched_config_failure::Site::GenerationRollback,
            pid,
            Some(CONFIG_SLOT_FREE),
            None,
        );
    }
    true
}

fn default_mask() -> u64 {
    let online = arch::online_cpu_bitmap();
    let max_bits = arch::max_core().min(64) as u32;
    let valid_mask = if max_bits >= 64 {
        u64::MAX
    } else {
        (1u64 << max_bits) - 1
    };
    let masked = online & valid_mask;
    if masked == 0 { 1 } else { masked }
}

fn sanitize_mask(mask: u64) -> Result<u64, Error> {
    if mask == 0 {
        return Err(Error::InvalidMask);
    }
    let max_bits = arch::max_core().min(64) as u32;
    let valid_mask = if max_bits >= 64 {
        u64::MAX
    } else {
        (1u64 << max_bits) - 1
    };
    if mask & !valid_mask != 0 {
        return Err(Error::InvalidMask);
    }
    let online = arch::online_cpu_bitmap() & valid_mask;
    if online != 0 && (mask & online) == 0 {
        return Err(Error::InvalidMask);
    }
    #[cfg(target_arch = "aarch64")]
    {
        Ok(if online == 0 { mask } else { mask & online })
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        Ok(mask)
    }
}

fn store_policy(idx: usize, policy: u16, flags: u16) {
    let combined = ((flags as u32) << 16) | policy as u32;
    PID_POLICY_FLAGS[idx].store(combined, Ordering::Release);
}

fn load_policy(idx: usize) -> (u16, u16) {
    let combined = PID_POLICY_FLAGS[idx].load(Ordering::Acquire);
    let policy = (combined & 0xFFFF) as u16;
    let flags = (combined >> 16) as u16;
    if policy == 0 {
        (DEFAULT_POLICY, DEFAULT_FLAGS)
    } else {
        (policy, if flags == 0 { DEFAULT_FLAGS } else { flags })
    }
}

fn store_slice(idx: usize, slice: u32) {
    let value = if slice == 0 {
        super::DEFAULT_TIME_SLICE_TICKS
    } else {
        slice
    };
    PID_SLICE[idx].store(value, Ordering::Release);
}

fn load_slice(idx: usize) -> u32 {
    let value = PID_SLICE[idx].load(Ordering::Acquire);
    if value == 0 {
        super::DEFAULT_TIME_SLICE_TICKS
    } else {
        value
    }
}

fn store_nice_prio(idx: usize, nice: i16, priority: i16) {
    let nice_bits = (nice as i32 as u32) & 0xFFFF;
    let prio_bits = (priority as i32 as u32) & 0xFFFF;
    PID_NICE_PRIO[idx].store((prio_bits << 16) | nice_bits, Ordering::Release);
}

fn load_nice_prio(idx: usize) -> (i16, i16) {
    let combined = PID_NICE_PRIO[idx].load(Ordering::Acquire);
    let nice = (combined & 0xFFFF) as u16 as i16;
    let prio = ((combined >> 16) & 0xFFFF) as u16 as i16;
    (nice, prio)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Affinity {
    allocated: u32,
    selected: u32,
}

impl Affinity {
    fn load(idx: usize) -> Self {
        let word = PID_AFFINITY[idx].load(Ordering::Acquire);
        let allocated = if word == 0 { default_mask() } else { word };
        Self {
            allocated: allocated as u32,
            selected: (word >> 32) as u32,
        }
    }

    fn mask(self) -> u32 {
        if self.selected == 0 {
            self.allocated
        } else {
            self.allocated & self.selected
        }
    }
}

/// Serialize reservation binding and core-mask updates with CPU choices.
/// Neither the native assignment nor a local choice may become disjoint
/// from a new reservation. Unbound slots have no current assignment.
pub(super) fn guard_reservation(
    read: impl FnOnce() -> (u32, u64),
) -> Option<crate::sync::MutexGuard<'static, ()>> {
    let writer = AFFINITY_WRITER.lock();
    let (pid, requested) = read();
    if let Some(operation) = begin_config_operation(pid) {
        let current = Affinity::load(operation.index);
        if requested & u64::from(current.mask()) & arch::online_cpu_bitmap() == 0 {
            return None;
        }
    }
    Some(writer)
}

fn load_mask(idx: usize) -> u64 {
    u64::from(Affinity::load(idx).mask())
}

#[cfg(any(test, all(target_arch = "aarch64", kagiroi_linux_personality_active)))]
impl Affinity {
    fn store(self, index: usize) {
        let word = (u64::from(self.selected) << 32) | u64::from(self.allocated);
        PID_AFFINITY[index].store(word, Ordering::Release);
    }

    fn bounded_by(self, reservation: u64) -> Self {
        Self {
            allocated: self.allocated & reservation as u32,
            ..self
        }
    }

    fn select(self, requested: u64, online: u64) -> Option<Self> {
        let selected =
            abi::proc_self::cpu_selection_v1(requested, u64::from(self.allocated), online)?;
        Some(Self {
            selected: selected as u32,
            ..self
        })
    }

    // Keep the source's exact effective mask, or decline the transfer.
    // In particular a narrower source cannot gain CPUs by becoming a
    // less constrained identity, even after a later self-selection.
    fn inherited_by(self, target: Self, target_reservation: u64) -> Option<Self> {
        let allocated = self.allocated & target.allocated;
        let mask = self.mask();
        let selected = if allocated != target.allocated {
            mask
        } else {
            self.selected
        };
        // A temporary restriction at the destination can prevent a move,
        // but must never be stored as its permanent allocation.
        let available = allocated & target_reservation as u32;
        (mask != 0 && mask & !available == 0).then_some(Self {
            allocated,
            selected,
        })
    }
}

#[cfg(any(test, all(target_arch = "aarch64", kagiroi_linux_personality_active)))]
pub(crate) fn select_cpus(pid: u32, requested: u64) -> Result<(), Error> {
    let operation = begin_config_operation(pid).ok_or(Error::InvalidPid)?;
    let _writer = AFFINITY_WRITER.lock();
    let next = Affinity::load(operation.index)
        .select(
            requested,
            arch::online_cpu_bitmap() & super::reservation::cpu_mask(pid),
        )
        .ok_or(Error::InvalidMask)?;
    next.store(operation.index);
    Ok(())
}

#[cfg(any(test, all(target_arch = "aarch64", kagiroi_linux_personality_active)))]
pub(crate) fn selection_excludes_core(pid: u32, core: usize) -> bool {
    let Some(operation) = begin_config_operation(pid) else {
        return false;
    };
    let affinity = Affinity::load(operation.index);
    affinity.selected != 0
        && (core >= arch::MAX_CORE
            || u64::from(affinity.mask()) & super::reservation::cpu_mask(pid) & (1u64 << core) == 0)
}

#[cfg(any(test, all(target_arch = "aarch64", kagiroi_linux_personality_active)))]
#[must_use = "commit only after accepting the successor"]
pub(crate) struct AffinityTransfer {
    next: Affinity,
    _writer: crate::sync::MutexGuard<'static, ()>,
    _source: RuntimeGenerationOperationGuardV1,
    target: RuntimeGenerationOperationGuardV1,
}

#[cfg(any(test, all(target_arch = "aarch64", kagiroi_linux_personality_active)))]
impl AffinityTransfer {
    pub(crate) fn commit(self) {
        self.next.store(self.target.index);
    }
}

#[cfg(any(test, all(target_arch = "aarch64", kagiroi_linux_personality_active)))]
pub(crate) fn prepare_affinity_transfer(source: u32, target: u32) -> Option<AffinityTransfer> {
    // Protect both generations and exclude assignments until the caller
    // accepts or drops the transfer. Dispatch readers remain lock-free.
    let from = begin_config_operation(source)?;
    let to = begin_config_operation(target)?;
    let writer = AFFINITY_WRITER.lock();
    let original = Affinity::load(from.index);
    let next = if source == target {
        original
    } else {
        original
            .bounded_by(super::reservation::cpu_mask(source))
            .inherited_by(
                Affinity::load(to.index),
                super::reservation::cpu_mask(target),
            )?
    };
    Some(AffinityTransfer {
        next,
        _writer: writer,
        _source: from,
        target: to,
    })
}

pub fn init_pid(pid: u32) {
    let Some(operation) = begin_config_operation(pid) else {
        return;
    };
    let idx = operation.index;
    {
        let _writer = AFFINITY_WRITER.lock();
        PID_AFFINITY[idx].store(default_mask(), Ordering::Release);
    }
    store_policy(idx, DEFAULT_POLICY, DEFAULT_FLAGS);
    store_slice(idx, super::DEFAULT_TIME_SLICE_TICKS);
    store_nice_prio(idx, 0, 0);
}

#[cfg_attr(
    target_arch = "x86_64",
    allow(
        dead_code,
        reason = "x86 exact release is owned by the composite config terminal seal"
    )
)]
pub(crate) fn release_generation(pid: u32) -> GenerationReleaseOutcomeV1 {
    let index = pid_index(pid);
    if pid == 0
        || index >= MAX_ENVS
        || !generation_owner_is_exact(pid)
        || CONFIG_COHORT_ROOT[index].load(Ordering::Acquire) != 0
        || CONFIG_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire) != 0
    {
        return GenerationReleaseOutcomeV1::Rejected;
    }
    if CONFIG_SLOT_PHASE[index]
        .compare_exchange(
            CONFIG_SLOT_ACTIVE,
            CONFIG_SLOT_COMMITTING,
            Ordering::SeqCst,
            Ordering::SeqCst,
        )
        .is_err()
    {
        return GenerationReleaseOutcomeV1::Rejected;
    }
    let active_operations = CONFIG_ACTIVE_OPERATIONS[index].load(Ordering::SeqCst);
    if active_operations != 0 {
        if CONFIG_SLOT_PHASE[index]
            .compare_exchange(
                CONFIG_SLOT_COMMITTING,
                CONFIG_SLOT_ACTIVE,
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .is_err()
        {
            config_terminal_fail_stop(
                abi::sched_config_failure::Site::GenerationRelease,
                pid,
                Some(CONFIG_SLOT_COMMITTING),
                None,
            );
        }
        return GenerationReleaseOutcomeV1::Pending { active_operations };
    }
    clear_fields(index);
    CONFIG_SLOT_PHASE[index].store(CONFIG_SLOT_FREE, Ordering::Release);
    CONFIG_COHORT_ROOT[index].store(0, Ordering::Release);
    CONFIG_COHORT_ROOT_GENERATION[index].store(0, Ordering::Release);
    #[cfg(any(test, not(target_arch = "aarch64")))]
    if !release_generation_owner_exact(&CONFIG_GENERATION_OWNER[index], pid) {
        return GenerationReleaseOutcomeV1::Rejected;
    }
    GenerationReleaseOutcomeV1::Released
}

pub fn pid_allowed_on_core(pid: u32, core_id: usize) -> bool {
    if core_id >= arch::max_core() {
        return false;
    }
    let index = pid_index(pid);
    if index < MAX_ENVS
        && fixed_service_legacy_affinity_bypass_is_allowed(
            pid,
            CONFIG_COHORT_ROOT[index].load(Ordering::Acquire),
            CONFIG_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire),
        )
    {
        // 固定PIDは affinity テーブル外だが、デフォルトで全コアへヒント可能にする
        return true;
    }
    let Some(operation) = begin_config_operation(pid) else {
        return false;
    };
    let mask = load_mask(operation.index);
    (mask & (1u64 << core_id)) != 0
}

pub fn base_timeslice_ticks(pid: u32) -> u32 {
    let Some(operation) = begin_config_operation(pid) else {
        return super::DEFAULT_TIME_SLICE_TICKS;
    };
    load_slice(operation.index)
}

pub fn current_affinity(pid: u32) -> Option<u64> {
    let operation = begin_config_operation(pid)?;
    Some(load_mask(operation.index) & super::reservation::cpu_mask(pid))
}

pub fn set_affinity(pid: u32, req: &ProcSchedAffinityV1) -> Result<(), Error> {
    if req.version != AFFINITY_VERSION_V1 {
        return Err(Error::InvalidVersion);
    }
    let Some(operation) = begin_config_operation(pid) else {
        return Err(Error::InvalidPid);
    };
    let sanitized = sanitize_mask(req.mask)?;
    let _writer = AFFINITY_WRITER.lock();
    if sanitized & super::reservation::cpu_mask(pid) == 0 {
        return Err(Error::InvalidMask);
    }
    PID_AFFINITY[operation.index].store(sanitized, Ordering::Release);
    Ok(())
}

pub fn get_affinity(pid: u32, out: &mut ProcSchedAffinityV1) -> Result<(), Error> {
    if out.version != 0 && out.version != AFFINITY_VERSION_V1 {
        return Err(Error::InvalidVersion);
    }
    let Some(operation) = begin_config_operation(pid) else {
        return Err(Error::InvalidPid);
    };
    out.version = AFFINITY_VERSION_V1;
    out.mask = load_mask(operation.index);
    out.reserved = 0;
    Ok(())
}

pub fn set_config(pid: u32, req: &ProcSchedConfigV1) -> Result<(), Error> {
    if req.version != CONFIG_VERSION_V1 {
        return Err(Error::InvalidVersion);
    }
    let Some(operation) = begin_config_operation(pid) else {
        return Err(Error::InvalidPid);
    };
    if ProcSchedPolicyV1::from_raw(req.policy).is_none() {
        return Err(Error::InvalidPolicy);
    }
    store_policy(
        operation.index,
        req.policy,
        if req.flags == 0 {
            DEFAULT_FLAGS
        } else {
            req.flags
        },
    );
    store_slice(operation.index, req.base_timeslice_ticks.max(1));
    store_nice_prio(operation.index, req.nice, req.priority);
    Ok(())
}

pub fn get_config(pid: u32, out: &mut ProcSchedConfigV1) -> Result<(), Error> {
    if out.version != 0 && out.version != CONFIG_VERSION_V1 {
        return Err(Error::InvalidVersion);
    }
    let Some(operation) = begin_config_operation(pid) else {
        return Err(Error::InvalidPid);
    };
    let (policy, flags) = load_policy(operation.index);
    let (nice, priority) = load_nice_prio(operation.index);
    out.version = CONFIG_VERSION_V1;
    out.policy = policy;
    out.flags = flags;
    out.base_timeslice_ticks = load_slice(operation.index);
    out.nice = nice;
    out.priority = priority;
    out.reserved0 = 0;
    out.reserved1 = 0;
    Ok(())
}

pub fn current_config(pid: u32) -> Option<ProcSchedConfig> {
    let operation = begin_config_operation(pid)?;
    let (policy, flags) = load_policy(operation.index);
    let (nice, priority) = load_nice_prio(operation.index);
    Some(ProcSchedConfig {
        policy,
        flags,
        base_timeslice_ticks: load_slice(operation.index),
        nice,
        priority,
    })
}

#[inline]
fn clear_fields(index: usize) {
    PID_AFFINITY[index].store(0, Ordering::Release);
    PID_POLICY_FLAGS[index].store(0, Ordering::Release);
    PID_SLICE[index].store(0, Ordering::Release);
    PID_NICE_PRIO[index].store(0, Ordering::Release);
}

#[cfg(any(test, target_arch = "aarch64"))]
struct ConfigGroupClosedPhaseV1<const CAPACITY: usize> {
    members: crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY>,
    phase: u32,
    armed: bool,
}

#[cfg(any(test, target_arch = "aarch64"))]
impl<const CAPACITY: usize> ConfigGroupClosedPhaseV1<CAPACITY> {
    #[cfg(any(test, target_arch = "aarch64"))]
    fn abort_inner(&mut self) {
        if !self.armed {
            return;
        }
        let members = self.members.as_slice();
        let mut cursor = members.len();
        while cursor != 0 {
            cursor -= 1;
            let index = pid_index(members[cursor]);
            if CONFIG_SLOT_PHASE[index]
                .compare_exchange(
                    self.phase,
                    CONFIG_SLOT_ACTIVE,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                )
                .is_err()
            {
                config_terminal_fail_stop(
                    abi::sched_config_failure::Site::GroupRestore,
                    members[cursor],
                    Some(self.phase),
                    None,
                );
            }
        }
        self.armed = false;
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
impl<const CAPACITY: usize> Drop for ConfigGroupClosedPhaseV1<CAPACITY> {
    fn drop(&mut self) {
        self.abort_inner();
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) struct ConfigGroupTerminalSealV1<const CAPACITY: usize> {
    closed: ConfigGroupClosedPhaseV1<CAPACITY>,
}

#[cfg(any(test, target_arch = "aarch64"))]
impl<const CAPACITY: usize> ConfigGroupTerminalSealV1<CAPACITY> {
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn abort_in_place(&mut self) {
        self.closed.abort_inner();
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn commit_infallible(&mut self) {
        for pid in self.closed.members.as_slice() {
            let index = pid_index(*pid);
            clear_fields(index);
            CONFIG_SLOT_PHASE[index].store(CONFIG_SLOT_FREE, Ordering::Release);
            CONFIG_COHORT_ROOT[index].store(0, Ordering::Release);
            CONFIG_COHORT_ROOT_GENERATION[index].store(0, Ordering::Release);
            #[cfg(any(test, not(target_arch = "aarch64")))]
            CONFIG_GENERATION_OWNER[index].store(0, Ordering::Release);
        }
        self.closed.armed = false;
    }
}

/// Temporary exact-generation configuration custody. Unlike a terminal seal,
/// it has no destructive commit and never satisfies the teardown predicate.
/// The publisher must restore configuration before releasing queue/selection
/// custody, so a runnable target cannot observe a frozen configuration.
#[cfg(any(test, target_arch = "aarch64"))]
#[must_use = "initial-run configuration must remain frozen through queue publication"]
pub(crate) struct InitialRunConfigurationFreezeV1 {
    closed: ConfigGroupClosedPhaseV1<1>,
}

#[cfg(any(test, target_arch = "aarch64"))]
impl InitialRunConfigurationFreezeV1 {
    pub(crate) fn retained_exact(&self, pid: u32) -> bool {
        self.closed.armed
            && self.closed.phase == CONFIG_SLOT_FROZEN
            && self.closed.members.as_slice() == [pid]
            && generation_owner_is_exact(pid)
            && CONFIG_SLOT_PHASE[pid_index(pid)].load(Ordering::SeqCst) == CONFIG_SLOT_FROZEN
    }

    pub(crate) fn release_infallible(mut self, pid: u32) {
        if !self.retained_exact(pid) {
            config_terminal_fail_stop(
                abi::sched_config_failure::Site::InitialRunRelease,
                pid,
                Some(CONFIG_SLOT_FROZEN),
                None,
            );
        }
        self.closed.abort_inner();
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) fn freeze_initial_run_configuration_exact(
    pid: u32,
) -> Result<InitialRunConfigurationFreezeV1, ConfigTerminalSealErrorV1> {
    freeze_initial_run_with_drain(pid, core::hint::spin_loop)
}

// An operation counted just before the close, including a probe that will
// reject itself, can be finishing on another core. Keep admission closed
// throughout this short grace period. Never reissue an image commit.
#[cfg(any(test, target_arch = "aarch64"))]
const INITIAL_RUN_DRAIN_POLLS: usize = 128;

#[cfg(any(test, target_arch = "aarch64"))]
fn freeze_initial_run_with_drain(
    pid: u32,
    pause: impl FnMut(),
) -> Result<InitialRunConfigurationFreezeV1, ConfigTerminalSealErrorV1> {
    let members = crate::sched::execution_retirement_core::ExactPidSetV1::<1>::from_sorted(&[pid])
        .map_err(|_| ConfigTerminalSealErrorV1::InvalidPid { pid })?;
    arm_group_closed_phase(members, CONFIG_SLOT_FROZEN, INITIAL_RUN_DRAIN_POLLS, pause)
        .map(|closed| InitialRunConfigurationFreezeV1 { closed })
}

#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) fn arm_group_terminal_seal<const CAPACITY: usize>(
    members: crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY>,
) -> Result<ConfigGroupTerminalSealV1<CAPACITY>, ConfigTerminalSealErrorV1> {
    arm_group_closed_phase(members, CONFIG_SLOT_COMMITTING, 0, || {})
        .map(|closed| ConfigGroupTerminalSealV1 { closed })
}

#[cfg(any(test, target_arch = "aarch64"))]
fn arm_group_closed_phase<const CAPACITY: usize>(
    members: crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY>,
    closed_phase: u32,
    mut drain_polls: usize,
    mut pause: impl FnMut(),
) -> Result<ConfigGroupClosedPhaseV1<CAPACITY>, ConfigTerminalSealErrorV1> {
    let exact_members = members.as_slice();
    let mut armed = 0;
    while armed < exact_members.len() {
        let pid = exact_members[armed];
        let index = pid_index(pid);
        if pid == 0 || index >= MAX_ENVS {
            rollback_closed_prefix(exact_members, armed, closed_phase);
            return Err(ConfigTerminalSealErrorV1::InvalidPid { pid });
        }
        if !generation_owner_is_exact(pid) {
            rollback_closed_prefix(exact_members, armed, closed_phase);
            return Err(ConfigTerminalSealErrorV1::WrongOwner { pid });
        }
        if let Err(phase) = CONFIG_SLOT_PHASE[index].compare_exchange(
            CONFIG_SLOT_ACTIVE,
            closed_phase,
            Ordering::SeqCst,
            Ordering::SeqCst,
        ) {
            rollback_closed_prefix(exact_members, armed, closed_phase);
            return Err(ConfigTerminalSealErrorV1::PhaseUnavailable { pid, phase });
        }
        armed += 1;
    }
    for pid in exact_members {
        let index = pid_index(*pid);
        if !generation_owner_is_exact(*pid)
            || CONFIG_SLOT_PHASE[index].load(Ordering::SeqCst) != closed_phase
        {
            config_terminal_fail_stop(
                abi::sched_config_failure::Site::GroupArmIdentity,
                *pid,
                Some(closed_phase),
                None,
            );
        }
        loop {
            let count = CONFIG_ACTIVE_OPERATIONS[index].load(Ordering::SeqCst);
            if count != 0 && drain_polls != 0 {
                drain_polls -= 1;
                pause();
                continue;
            }
            if count != 0 {
                rollback_closed_prefix(exact_members, armed, closed_phase);
                return Err(ConfigTerminalSealErrorV1::ActiveOperationsPending {
                    pid: *pid,
                    count,
                });
            }
            break;
        }
    }
    Ok(ConfigGroupClosedPhaseV1 {
        members,
        phase: closed_phase,
        armed: true,
    })
}

#[cfg(any(test, target_arch = "aarch64"))]
fn rollback_closed_prefix(members: &[u32], armed: usize, closed_phase: u32) {
    let mut cursor = armed;
    while cursor != 0 {
        cursor -= 1;
        let index = pid_index(members[cursor]);
        if CONFIG_SLOT_PHASE[index]
            .compare_exchange(
                closed_phase,
                CONFIG_SLOT_ACTIVE,
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .is_err()
        {
            config_terminal_fail_stop(
                abi::sched_config_failure::Site::ClosedPrefixRestore,
                members[cursor],
                Some(closed_phase),
                None,
            );
        }
    }
}

#[track_caller]
fn config_terminal_fail_stop(
    site: abi::sched_config_failure::Site,
    pid: u32,
    expected_phase: Option<u32>,
    expected_root: Option<(u64, u64)>,
) -> ! {
    let index = pid_index(pid);
    // Observation after the failed guard, never a second predicate/CAS attempt.
    let actual = (index < MAX_ENVS).then(|| {
        (
            CONFIG_SLOT_PHASE[index].load(Ordering::Acquire),
            CONFIG_ACTIVE_OPERATIONS[index].load(Ordering::Acquire),
            CONFIG_COHORT_ROOT[index].load(Ordering::Acquire),
            CONFIG_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire),
        )
    });
    super::config_failure_observation::retain(abi::sched_config_failure::Record {
        site,
        pid,
        index: index as u32,
        expected_phase,
        actual,
        expected_root,
    });
    #[cfg(test)]
    panic!("scheduler config terminal invariant lost");
    #[cfg(not(test))]
    {
        use crate::stop::held_key as k;
        let mut evidence =
            crate::stop::StopEvidenceV1::new(crate::stop::SchedStopReason::ConfigTerminal)
                .with(k::SITE, site as u64)
                .with(k::PID, u64::from(pid))
                .with(k::INDEX, index as u64);
        if let Some(phase) = expected_phase {
            evidence = evidence.with(k::EXPECTED, u64::from(phase));
        }
        if let Some((root, generation)) = expected_root {
            evidence = evidence.with(k::ROOT, root).with(k::GENERATION, generation);
        }
        if let Some((phase, _, _, _)) = actual {
            evidence = evidence.with(k::ACTUAL, u64::from(phase));
        }
        evidence.stop(abi::stop_record::StopClass::Invariant)
    }
}

#[cfg(test)]
pub fn clear(pid: u32) {
    let Some(operation) = begin_config_operation(pid) else {
        return;
    };
    let _writer = AFFINITY_WRITER.lock();
    clear_fields(operation.index);
}

#[cfg(test)]
mod tests {
    #[test]
    fn shared_image_config_rollback_restores_absent_tags_and_reopens_same_pid() {
        use super::*;
        use crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1 as Identity;
        let _serial = COHORT_CONFIG_TEST_LOCK.lock();
        let pid = 0x1be2;
        let index = pid_index(pid);
        assert_eq!(
            CONFIG_SLOT_PHASE[index].load(Ordering::Acquire),
            CONFIG_SLOT_FREE
        );
        assert_eq!(CONFIG_COHORT_ROOT[index].load(Ordering::Acquire), 0);
        CONFIG_GENERATION_OWNER[index].store(pid, Ordering::Release);
        CONFIG_SLOT_PHASE[index].store(CONFIG_SLOT_ACTIVE, Ordering::Release);
        let old = Identity::try_new(pid, 0x7c00_0000, 42, u64::from(pid)).unwrap();
        let next = Identity::try_new(pid, 0x7d00_0000, 43, u64::from(pid)).unwrap();
        let owner = ConfigCohortGenerationCustodyV1 {
            identity: old,
            phase: ConfigCohortCustodyPhaseV1::SharedMember,
            armed: true,
            _not_sync: core::marker::PhantomData,
        };
        let mut prepared = owner
            .prepare_image_replacement_bound(old, next)
            .unwrap_or_else(|_| panic!("actual uncohorted writer"));
        assert_eq!(prepared.frozen_predecessor_identity_exact(), Some(old));
        prepared.materialize_hidden_infallible();
        assert_eq!(
            CONFIG_COHORT_ROOT[index].load(Ordering::Acquire),
            next.root()
        );
        drop(prepared.rollback_owner_before_selector());
        assert_eq!(CONFIG_COHORT_ROOT[index].load(Ordering::Acquire), 0);
        assert_eq!(
            CONFIG_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire),
            0
        );
        drop(prepared);
        assert_eq!(
            CONFIG_SLOT_PHASE[index].load(Ordering::Acquire),
            CONFIG_SLOT_ACTIVE
        );
        assert_eq!(CONFIG_GENERATION_OWNER[index].load(Ordering::Acquire), pid);
        CONFIG_SLOT_PHASE[index].store(CONFIG_SLOT_FREE, Ordering::Release);
        CONFIG_GENERATION_OWNER[index].store(0, Ordering::Release);
    }

    #[test]
    fn image_replacement_config_backend_preserves_payload_on_reject_and_hidden_abort() {
        // The production backend owns the actual domain writer. This fixture
        // does not mint the borrowed selector binding or prove a hardware CAS.
        use super::*;
        let pid = 0x1be1;
        let old_id = crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
            pid,
            0x7a00_0000,
            31,
            u64::from(pid),
        )
        .unwrap();
        let new_id = crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
            pid,
            0x7b00_0000,
            32,
            u64::from(pid),
        )
        .unwrap();
        let _serial = COHORT_CONFIG_TEST_LOCK.lock();
        let index = pid_index(pid);
        assert_eq!(
            CONFIG_SLOT_PHASE[index].load(Ordering::Acquire),
            CONFIG_SLOT_FREE
        );
        CONFIG_GENERATION_OWNER[index].store(pid, Ordering::Release);
        CONFIG_SLOT_PHASE[index].store(CONFIG_SLOT_ACTIVE, Ordering::Release);
        // Before assigning the cohort tuple, the legacy fixture has real
        // ACTIVE operation admission. The replacement query must later work
        // with that admission closed by the actual config writer.
        let namespaces = abi::namespace::NamespaceConfig::new(
            abi::namespace::NamespaceId::new(7),
            abi::namespace::NamespaceId::new(8),
            abi::namespace::NamespaceId::new(9),
        );
        crate::namespace::assign(pid, namespaces).unwrap();
        CONFIG_COHORT_ROOT[index].store(old_id.root(), Ordering::Release);
        CONFIG_COHORT_ROOT_GENERATION[index].store(old_id.root_generation(), Ordering::Release);
        PID_AFFINITY[index].store(5, Ordering::Release);
        PID_POLICY_FLAGS[index].store(0x1234, Ordering::Release);
        PID_SLICE[index].store(17, Ordering::Release);
        PID_NICE_PRIO[index].store(0x0102, Ordering::Release);
        let payload = || {
            (
                PID_AFFINITY[index].load(Ordering::Acquire),
                PID_POLICY_FLAGS[index].load(Ordering::Acquire),
                PID_SLICE[index].load(Ordering::Acquire),
                PID_NICE_PRIO[index].load(Ordering::Acquire),
            )
        };
        let expected = payload();
        let mut owner = ConfigCohortGenerationCustodyV1 {
            identity: old_id,
            phase: ConfigCohortCustodyPhaseV1::VisibleRetained,
            armed: true,
            _not_sync: core::marker::PhantomData,
        };
        owner = match owner.prepare_image_replacement_bound(new_id, old_id) {
            Err(owner) => owner,
            Ok(_) => panic!("foreign predecessor owner accepted"),
        };
        for wrong in [
            old_id,
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                pid + 0x1000,
                new_id.root(),
                32,
                u64::from(pid + 0x1000),
            )
            .unwrap(),
        ] {
            owner = match owner.prepare_image_replacement_bound(old_id, wrong) {
                Err(owner) => owner,
                Ok(_) => panic!("foreign/same-root transfer accepted"),
            };
        }
        CONFIG_ACTIVE_OPERATIONS[index].store(1, Ordering::SeqCst);
        owner = match owner.prepare_image_replacement_bound(old_id, new_id) {
            Err(owner) => owner,
            Ok(_) => panic!("live config operation ignored"),
        };
        assert_eq!(
            CONFIG_SLOT_PHASE[index].load(Ordering::Acquire),
            CONFIG_SLOT_ACTIVE
        );
        CONFIG_ACTIVE_OPERATIONS[index].store(0, Ordering::SeqCst);
        let mut prepared = match owner.prepare_image_replacement_bound(old_id, new_id) {
            Ok(prepared) => prepared,
            Err(_) => panic!("exact config writer"),
        };
        assert_eq!(prepared.new_identity_exact(), new_id);
        assert_eq!(prepared.frozen_predecessor_identity_exact(), Some(old_id));
        assert!(crate::namespace::binding(pid).is_none());
        assert_eq!(
            crate::namespace::binding_for_image_replacement(&prepared, 7),
            Some(crate::namespace::NamespaceBinding::from_config(namespaces))
        );
        assert!(crate::namespace::assign(pid, abi::namespace::NamespaceConfig::root()).is_err());
        assert_eq!(
            crate::namespace::binding_for_image_replacement(&prepared, 7)
                .unwrap()
                .fs
                .raw(),
            7
        );
        for (observed_owner, filesystem) in [
            (Some(pid), 7),
            (Some(pid), 8),
            (Some(pid), abi::namespace::NAMESPACE_UNBOUND),
            (None, 7),
            (Some(pid + 0x1000), 7),
        ] {
            crate::namespace::with_image_replacement_test_binding(
                pid,
                observed_owner,
                filesystem,
                || {
                    assert_eq!(
                        crate::namespace::binding_for_image_replacement(&prepared, 7).is_some(),
                        observed_owner == Some(pid) && filesystem == 7,
                    );
                },
            );
        }
        prepared.materialize_hidden_infallible();
        assert!(prepared.frozen_predecessor_identity_exact().is_none());
        assert!(crate::namespace::binding_for_image_replacement(&prepared, 7).is_none());
        assert_eq!(
            CONFIG_COHORT_ROOT[index].load(Ordering::Acquire),
            new_id.root()
        );
        assert_eq!(
            CONFIG_SLOT_PHASE[index].load(Ordering::Acquire),
            CONFIG_SLOT_FROZEN
        );
        assert_ne!(CONFIG_SLOT_FROZEN, CONFIG_SLOT_COMMITTING);
        assert_eq!(payload(), expected);
        let owner = prepared.rollback_before_selector();
        assert_eq!(owner.identity(), old_id);
        assert_eq!(
            CONFIG_COHORT_ROOT[index].load(Ordering::Acquire),
            old_id.root()
        );
        assert_eq!(
            CONFIG_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire),
            old_id.root_generation()
        );
        assert_eq!(
            CONFIG_SLOT_PHASE[index].load(Ordering::Acquire),
            CONFIG_SLOT_ACTIVE
        );
        assert_eq!(payload(), expected);
        // Restore ordinary admission in the fixture for exact namespace
        // cleanup; no production terminal or query guard is relaxed.
        CONFIG_COHORT_ROOT[index].store(0, Ordering::Release);
        CONFIG_COHORT_ROOT_GENERATION[index].store(0, Ordering::Release);
        crate::namespace::clear_pid(pid);
        clear_fields(index);
        CONFIG_COHORT_ROOT[index].store(0, Ordering::Release);
        CONFIG_COHORT_ROOT_GENERATION[index].store(0, Ordering::Release);
        CONFIG_SLOT_PHASE[index].store(CONFIG_SLOT_FREE, Ordering::Release);
        CONFIG_GENERATION_OWNER[index].store(0, Ordering::Release);
        owner.finish_after_terminal_infallible();
    }

    use super::{
        CONFIG_COHORT_ROOT, CONFIG_COHORT_ROOT_GENERATION, CONFIG_GENERATION_OWNER,
        CONFIG_SLOT_ACTIVE, CONFIG_SLOT_FREE, CONFIG_SLOT_PHASE, CONFIG_SLOT_RESERVED,
        begin_runtime_generation_operation, bind_cohort_generation_claim_exact, claim_generation,
        clear_fields, fixed_service_legacy_affinity_bypass_is_allowed,
        generation_is_locally_published_exact, generation_is_published_exact,
    };
    use super::{claim_generation_owner_exact, release_generation_owner_exact};
    use core::sync::atomic::{AtomicU32, Ordering};

    static COHORT_CONFIG_TEST_LOCK: crate::sync::Mutex<()> = crate::sync::Mutex::new(());

    #[test]
    fn different_generation_cannot_access_config_slot() {
        assert!(!super::config_operation_allowed(
            false,
            CONFIG_SLOT_ACTIVE,
            true
        ));
    }

    #[test]
    fn same_slot_different_generation_cannot_clear_config_owner() {
        let stale_pid = 0x0000_1001;
        let current_pid = 0x0000_2001;
        let owner = AtomicU32::new(0);

        assert!(claim_generation_owner_exact(&owner, current_pid));
        assert!(!release_generation_owner_exact(&owner, stale_pid));
        assert_eq!(owner.load(Ordering::Acquire), current_pid);
        assert!(release_generation_owner_exact(&owner, current_pid));
    }

    #[test]
    fn fixed_service_affinity_bypass_is_legacy_only() {
        assert!(fixed_service_legacy_affinity_bypass_is_allowed(
            crate::storage::DISPLAYOS_PID,
            0,
            0,
        ));
        assert!(!fixed_service_legacy_affinity_bypass_is_allowed(
            crate::storage::DISPLAYOS_PID,
            0x71_0000,
            9,
        ));
        assert!(!fixed_service_legacy_affinity_bypass_is_allowed(
            0x0001_0fe1,
            0,
            0,
        ));
    }

    #[test]
    fn runtime_pair_operation_guards_block_terminal_until_both_drop() {
        let _serial = COHORT_CONFIG_TEST_LOCK.lock();
        let pids = [
            (0x03f7 << abi::proc::PID_INDEX_BITS_V1) | 0x0fd4,
            (0x03f7 << abi::proc::PID_INDEX_BITS_V1) | 0x0fd5,
        ];
        for pid in pids {
            let index = crate::proc::pid_index(pid);
            assert_eq!(CONFIG_GENERATION_OWNER[index].load(Ordering::Acquire), 0);
            assert!(super::claim_generation(pid));
            assert!(super::publish_generation(pid));
        }
        let members =
            crate::sched::execution_retirement_core::ExactPidSetV1::<2>::from_sorted(&pids)
                .unwrap();
        let first = super::begin_runtime_generation_operation(pids[0]).unwrap();
        let second = super::begin_runtime_generation_operation(pids[1]).unwrap();
        assert!(matches!(super::arm_group_terminal_seal(members),
            Err(super::ConfigTerminalSealErrorV1::ActiveOperationsPending { pid, count: 1 }) if pid == pids[0]));
        drop(first);
        assert!(matches!(super::arm_group_terminal_seal(members),
            Err(super::ConfigTerminalSealErrorV1::ActiveOperationsPending { pid, count: 1 }) if pid == pids[1]));
        drop(second);
        let mut terminal = super::arm_group_terminal_seal(members).unwrap();
        for pid in pids {
            assert!(super::runtime_generation_terminal_is_drained(pid));
            assert!(super::begin_runtime_generation_operation(pid).is_none());
        }
        terminal.commit_infallible();
        for pid in pids {
            assert!(super::begin_runtime_generation_operation(pid).is_none());
        }
    }

    fn raw_configuration_fields(pid: u32) -> [u64; 4] {
        let index = crate::proc::pid_index(pid);
        [
            super::PID_AFFINITY[index].load(Ordering::Acquire),
            u64::from(super::PID_POLICY_FLAGS[index].load(Ordering::Acquire)),
            u64::from(super::PID_SLICE[index].load(Ordering::Acquire)),
            u64::from(super::PID_NICE_PRIO[index].load(Ordering::Acquire)),
        ]
    }

    #[test]
    fn a_choice_can_move_within_the_allocation_but_cannot_widen_it() {
        use super::Affinity;
        let grant = Affinity {
            allocated: 0b0111,
            selected: 0,
        };
        let first = grant.select(0b1010, 0b1111).unwrap();
        assert_eq!(first.mask(), 0b0010);
        assert_eq!(first.select(0b0010, 0b1101), None);
        assert_eq!(first.select(0b1000, 0b1111), None);
        assert_eq!(first.select(1 << 32, u64::MAX), None);
        let second = first.select(0b0001, 0b1111).unwrap();
        assert_eq!(second.mask(), 1);
        assert_eq!(second.select(u64::MAX, 0b1011).unwrap().mask(), 0b0011);

        let heir = first.inherited_by(second, u64::MAX).unwrap();
        assert_eq!(heir, first);
        let narrow = Affinity {
            allocated: 1,
            selected: 0,
        };
        assert_eq!(first.inherited_by(narrow, u64::MAX), None);
        let moved = narrow.inherited_by(first, u64::MAX).unwrap();
        assert_eq!(moved.mask(), narrow.mask());
        assert_eq!(moved.select(2, u64::MAX), None);
        let limited = grant.bounded_by(0b0011);
        assert_eq!(limited.mask(), 3);
        assert_eq!(second.inherited_by(grant, 1), Some(second));
        assert_eq!(second.inherited_by(grant, 2), None);
        let transferred = narrow.inherited_by(grant, 1).unwrap();
        assert_eq!(transferred.allocated, 1);
        assert_eq!(transferred.selected, 1);
        assert_eq!(grant.inherited_by(grant, 1), None);
        assert_eq!(first.inherited_by(grant, 1), None);
        assert_eq!(
            limited
                .inherited_by(grant, u64::MAX)
                .unwrap()
                .select(4, u64::MAX),
            None
        );
        let same_cpu = second.inherited_by(narrow, u64::MAX).unwrap();
        assert_eq!(same_cpu.select(2, u64::MAX), None);
    }

    #[test]
    fn cpu_choices_and_failed_transfers_follow_exact_generations() {
        use super::*;
        let _serial = COHORT_CONFIG_TEST_LOCK.lock();
        let leader = (0x03f0 << abi::proc::PID_INDEX_BITS_V1) | 0x0fd0;
        let heir = leader + 1;
        for pid in [leader, heir] {
            assert!(claim_generation(pid) && publish_generation(pid));
            init_pid(pid);
        }
        assert_eq!(arch::online_cpu_bitmap(), 1);
        assert_eq!(select_cpus(heir, 2), Err(Error::InvalidMask));
        let topology = arch::two_online_cores();
        assert_eq!(arch::online_cpu_bitmap(), 3);
        let both = ProcSchedAffinityV1 {
            version: AFFINITY_VERSION_V1,
            reserved: 0,
            mask: 3,
        };
        set_affinity(leader, &both).unwrap();
        set_affinity(heir, &both).unwrap();
        assert!(pid_allowed_on_core(leader, 1));
        select_cpus(heir, 1).unwrap();
        assert!(pid_allowed_on_core(heir, 0));
        assert!(!pid_allowed_on_core(heir, 1));
        assert!(!selection_excludes_core(heir, 0));
        assert!(selection_excludes_core(heir, 1));
        assert!(guard_reservation(|| (heir, 2)).is_none());
        assert!(guard_reservation(|| (heir, 3)).is_some());
        assert!(guard_reservation(|| (0, 2)).is_some());
        let before = raw_configuration_fields(heir);
        assert_eq!(select_cpus(heir, 0), Err(Error::InvalidMask));
        assert_eq!(select_cpus(heir, 4), Err(Error::InvalidMask));
        assert_eq!(raw_configuration_fields(heir), before);
        let abandoned = prepare_affinity_transfer(heir, leader).unwrap();
        for pid in [leader, heir] {
            assert!(matches!(
                release_generation(pid),
                GenerationReleaseOutcomeV1::Pending { .. }
            ));
        }
        drop(abandoned);
        assert_eq!(current_affinity(leader), Some(3));
        prepare_affinity_transfer(heir, leader).unwrap().commit();
        assert_eq!(current_affinity(leader), Some(1));
        assert!(!pid_allowed_on_core(leader, 1));
        let mut observed = both;
        get_affinity(leader, &mut observed).unwrap();
        assert_eq!(observed.mask, 1);
        set_affinity(leader, &both).unwrap();
        assert_eq!(current_affinity(leader), Some(3));
        assert!(!selection_excludes_core(leader, 1));
        assert_eq!(current_affinity(heir), Some(1));
        select_cpus(heir, 2).unwrap();
        assert_eq!(current_affinity(heir), Some(2));
        assert!(!pid_allowed_on_core(heir, 0));
        assert!(pid_allowed_on_core(heir, 1));
        drop(topology);
        assert_eq!(arch::online_cpu_bitmap(), 1);
        for pid in [leader, heir] {
            assert_eq!(
                release_generation(pid),
                GenerationReleaseOutcomeV1::Released
            );
        }
        let reused = heir + (1 << abi::proc::PID_INDEX_BITS_V1);
        assert!(claim_generation(reused) && publish_generation(reused));
        assert_eq!(select_cpus(heir, 1), Err(Error::InvalidPid));
        assert!(prepare_affinity_transfer(heir, reused).is_none());
        assert_eq!(raw_configuration_fields(reused)[0], 0);
        assert_eq!(
            release_generation(reused),
            GenerationReleaseOutcomeV1::Released
        );
    }

    #[test]
    fn initial_run_freeze_blocks_every_config_writer_without_granting_teardown() {
        let _serial = COHORT_CONFIG_TEST_LOCK.lock();
        let pid = (0x03e1 << abi::proc::PID_INDEX_BITS_V1) | 0x0fc1;
        assert!(super::claim_generation(pid));
        assert!(super::publish_generation(pid));
        let affinity = abi::sched::ProcSchedAffinityV1 {
            version: abi::sched::AFFINITY_VERSION_V1,
            mask: 1,
            reserved: 0,
        };
        let config = abi::sched::ProcSchedConfigV1 {
            version: abi::sched::CONFIG_VERSION_V1,
            policy: super::DEFAULT_POLICY,
            flags: super::DEFAULT_FLAGS,
            base_timeslice_ticks: 11,
            nice: -4,
            priority: 8,
            reserved0: 0,
            reserved1: 0,
        };
        super::set_config(pid, &config).unwrap();
        let before = raw_configuration_fields(pid);
        assert_eq!(before[0], 0);
        let changed_config = abi::sched::ProcSchedConfigV1 {
            base_timeslice_ticks: 12,
            nice: -3,
            priority: 9,
            ..config
        };
        let frozen = super::freeze_initial_run_configuration_exact(pid).unwrap();
        assert!(frozen.retained_exact(pid));
        assert!(!super::runtime_generation_terminal_is_drained(pid));
        assert_eq!(super::select_cpus(pid, 1), Err(super::Error::InvalidPid));
        assert!(super::prepare_affinity_transfer(pid, pid).is_none());
        assert_eq!(
            super::set_affinity(pid, &affinity),
            Err(super::Error::InvalidPid)
        );
        assert_eq!(
            super::set_config(pid, &changed_config),
            Err(super::Error::InvalidPid)
        );
        super::init_pid(pid);
        super::clear(pid);
        assert_eq!(raw_configuration_fields(pid), before);
        assert!(super::current_config(pid).is_none());
        assert!(matches!(
            super::release_generation(pid),
            super::GenerationReleaseOutcomeV1::Rejected
        ));
        frozen.release_infallible(pid);
        assert_eq!(raw_configuration_fields(pid), before);
        assert_eq!(super::current_affinity(pid), Some(1));
        assert_eq!(super::current_config(pid).unwrap().base_timeslice_ticks, 11);
        super::set_affinity(pid, &affinity).unwrap();
        super::set_config(pid, &config).unwrap();
        assert_eq!(raw_configuration_fields(pid)[0], 1);
        assert!(matches!(
            super::release_generation(pid),
            super::GenerationReleaseOutcomeV1::Released
        ));
    }

    #[test]
    fn initial_run_waits_for_a_real_guard_without_reopening_the_generation() {
        let _serial = COHORT_CONFIG_TEST_LOCK.lock();
        let pid = (0x03e8 << abi::proc::PID_INDEX_BITS_V1) | 0x0fc8;
        assert!(super::claim_generation(pid));
        assert!(super::publish_generation(pid));
        super::init_pid(pid);
        let before = raw_configuration_fields(pid);
        let index = crate::proc::pid_index(pid);
        let mut idle = 0;
        let fast = super::freeze_initial_run_with_drain(pid, || idle += 1).unwrap();
        assert_eq!(idle, 0);
        fast.release_infallible(pid);

        for release_at in [1, super::INITIAL_RUN_DRAIN_POLLS] {
            let mut guard = Some(begin_runtime_generation_operation(pid).unwrap());
            let mut polls = 0;
            let frozen = super::freeze_initial_run_with_drain(pid, || {
                polls += 1;
                assert_eq!(
                    CONFIG_SLOT_PHASE[index].load(Ordering::SeqCst),
                    super::CONFIG_SLOT_FROZEN
                );
                assert!(begin_runtime_generation_operation(pid).is_none());
                if polls == release_at {
                    drop(guard.take());
                }
            })
            .unwrap();
            assert_eq!(polls, release_at);
            assert!(frozen.retained_exact(pid));
            assert_eq!(raw_configuration_fields(pid), before);
            frozen.release_infallible(pid);
        }

        let held = begin_runtime_generation_operation(pid).unwrap();
        let mut polls = 0;
        assert!(matches!(
            super::freeze_initial_run_with_drain(pid, || polls += 1),
            Err(super::ConfigTerminalSealErrorV1::ActiveOperationsPending { pid: found, count: 1 })
                if found == pid
        ));
        assert_eq!(polls, super::INITIAL_RUN_DRAIN_POLLS);
        assert_eq!(
            CONFIG_SLOT_PHASE[index].load(Ordering::SeqCst),
            CONFIG_SLOT_ACTIVE
        );
        drop(held);
        assert!(matches!(
            super::release_generation(pid),
            super::GenerationReleaseOutcomeV1::Released
        ));
    }

    #[test]
    fn initial_run_freeze_busy_stale_and_unwind_preserve_exact_configuration() {
        let _serial = COHORT_CONFIG_TEST_LOCK.lock();
        let pid = (0x03e2 << abi::proc::PID_INDEX_BITS_V1) | 0x0fc2;
        let stale = pid - (1 << abi::proc::PID_INDEX_BITS_V1);
        assert!(super::claim_generation(pid));
        assert!(super::publish_generation(pid));
        super::init_pid(pid);
        let before = raw_configuration_fields(pid);
        let writer = begin_runtime_generation_operation(pid).unwrap();
        assert!(matches!(
            super::freeze_initial_run_configuration_exact(pid),
            Err(super::ConfigTerminalSealErrorV1::ActiveOperationsPending { pid: found, count: 1 })
                if found == pid
        ));
        assert_eq!(
            CONFIG_SLOT_PHASE[writer.index].load(Ordering::SeqCst),
            CONFIG_SLOT_ACTIVE
        );
        assert_eq!(raw_configuration_fields(pid), before);
        drop(writer);
        assert!(matches!(
            super::freeze_initial_run_configuration_exact(stale),
            Err(super::ConfigTerminalSealErrorV1::WrongOwner { pid: found }) if found == stale
        ));
        let frozen = super::freeze_initial_run_configuration_exact(pid).unwrap();
        assert!(!frozen.retained_exact(stale));
        let unwind = std::panic::catch_unwind(move || {
            let _frozen = frozen;
            panic!("test-only initial queue preparation failure");
        });
        assert!(unwind.is_err());
        assert_eq!(raw_configuration_fields(pid), before);
        assert!(begin_runtime_generation_operation(pid).is_some());
        assert!(matches!(
            super::release_generation(pid),
            super::GenerationReleaseOutcomeV1::Released
        ));
    }

    #[test]
    fn rejected_qos_inputs_leave_no_operation_that_blocks_initial_run_freeze() {
        let _serial = COHORT_CONFIG_TEST_LOCK.lock();
        let pid = (0x03e3 << abi::proc::PID_INDEX_BITS_V1) | 0x0fc3;
        assert!(super::claim_generation(pid));
        assert!(super::publish_generation(pid));
        super::init_pid(pid);
        let before = raw_configuration_fields(pid);
        let mut affinity = abi::sched::ProcSchedAffinityV1 {
            version: 0,
            mask: 1,
            reserved: 0,
        };
        assert_eq!(
            super::set_affinity(pid, &affinity),
            Err(super::Error::InvalidVersion)
        );
        affinity.version = abi::sched::AFFINITY_VERSION_V1;
        affinity.mask = 0;
        assert_eq!(
            super::set_affinity(pid, &affinity),
            Err(super::Error::InvalidMask)
        );
        let config = abi::sched::ProcSchedConfigV1 {
            version: abi::sched::CONFIG_VERSION_V1,
            policy: 3,
            flags: 0,
            base_timeslice_ticks: 1,
            nice: 0,
            priority: 0,
            reserved0: 0,
            reserved1: 0,
        };
        assert_eq!(
            super::set_config(pid, &config),
            Err(super::Error::InvalidPolicy)
        );
        assert_eq!(raw_configuration_fields(pid), before);
        // The ABI reserves the whole high-half family for UserDefined; those
        // values are normal inputs, not invalid-policy fixtures.
        for policy in [0x8000, u16::MAX] {
            let custom = abi::sched::ProcSchedConfigV1 { policy, ..config };
            super::set_config(pid, &custom).unwrap();
            assert_eq!(super::current_config(pid).unwrap().policy, policy);
        }
        let frozen = super::freeze_initial_run_configuration_exact(pid).unwrap();
        assert!(frozen.retained_exact(pid));
        drop(frozen);
        assert!(matches!(
            super::release_generation(pid),
            super::GenerationReleaseOutcomeV1::Released
        ));
    }

    #[test]
    fn local_config_publication_is_ready_before_shared_publication() {
        let _serial = COHORT_CONFIG_TEST_LOCK.lock();
        let pid = (0x03f6 << abi::proc::PID_INDEX_BITS_V1) | 0x0fd6;
        let index = crate::proc::pid_index(pid);
        assert_eq!(CONFIG_GENERATION_OWNER[index].load(Ordering::Acquire), 0);
        assert!(claim_generation(pid));
        assert!(!generation_is_locally_published_exact(pid));
        assert!(!generation_is_published_exact(pid));
        let identity =
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                pid,
                0x76_0000,
                31,
                u64::from(pid),
            )
            .expect("valid unpublished config identity");
        let custody = bind_cohort_generation_claim_exact(identity)
            .expect("bind exact config owner")
            .finish_hidden_staging_infallible();
        assert!(!super::shared_generation_is_published(pid));
        assert!(begin_runtime_generation_operation(pid).is_none());
        assert!(
            generation_is_locally_published_exact(pid),
            "local registration readiness must not depend on the later shared publication"
        );
        assert!(!generation_is_published_exact(pid));
        assert!(!generation_is_locally_published_exact(
            pid + (1 << abi::proc::PID_INDEX_BITS_V1)
        ));
        drop(custody);
        assert_eq!(CONFIG_GENERATION_OWNER[index].load(Ordering::Acquire), 0);
        assert!(!generation_is_locally_published_exact(pid));
        assert!(!generation_is_published_exact(pid));
        assert!(begin_runtime_generation_operation(pid).is_none());
    }

    #[test]
    fn unpublished_config_publication_is_not_blocked_by_a_rejected_operation_probe() {
        let _serial = COHORT_CONFIG_TEST_LOCK.lock();
        let pid = (0x03e5 << abi::proc::PID_INDEX_BITS_V1) | 0x0fc5;
        let index = crate::proc::pid_index(pid);
        assert!(claim_generation(pid));
        let identity =
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                pid,
                0x77_0000,
                32,
                u64::from(pid),
            )
            .unwrap();
        let mut custody = Some(bind_cohort_generation_claim_exact(identity).unwrap());
        let before = raw_configuration_fields(pid);
        // The real admission already rejected RESERVED. Pause before its
        // decrement, and publish through the real move-only cohort custody.
        // This probe can never become an admitted access after the hook.
        assert!(
            super::begin_runtime_generation_operation_with_rejected_probe(pid, || {
                assert_eq!(
                    super::CONFIG_ACTIVE_OPERATIONS[index].load(Ordering::SeqCst),
                    1
                );
                custody = Some(custody.take().unwrap().finish_hidden_staging_infallible());
                assert!(!super::shared_generation_is_published(pid));
                assert!(begin_runtime_generation_operation(pid).is_none());
                assert_eq!(
                    super::CONFIG_ACTIVE_OPERATIONS[index].load(Ordering::SeqCst),
                    1
                );
            })
            .is_none()
        );
        assert_eq!(raw_configuration_fields(pid), before);
        assert!(!super::shared_generation_is_published(pid));
        assert_eq!(
            super::CONFIG_ACTIVE_OPERATIONS[index].load(Ordering::SeqCst),
            0
        );
        // The same publication path still rejects stale owners and a second
        // local publication; a pending probe grants no teardown authority.
        assert!(!super::publish_generation(
            pid + (1 << abi::proc::PID_INDEX_BITS_V1)
        ));
        assert!(!super::publish_generation(pid));
        drop(custody);
        assert_eq!(
            CONFIG_SLOT_PHASE[index].load(Ordering::Acquire),
            CONFIG_SLOT_FREE
        );
    }

    #[test]
    fn rejected_binding_rolls_back_real_config_before_scheduler_dependency_drop() {
        let _serial = COHORT_CONFIG_TEST_LOCK.lock();
        use crate::proc::unpublished_generation::rollback_claims_before_dependency_drop_v1;
        struct SchedulerDependency<'a> {
            index: usize,
            drops: &'a core::cell::Cell<u32>,
        }
        impl Drop for SchedulerDependency<'_> {
            fn drop(&mut self) {
                // Sole architecture fixture: production AArch64 dependency
                // Drop removes PID_STATE_OWNER; native config uses this word.
                CONFIG_GENERATION_OWNER[self.index].store(0, Ordering::Release);
                self.drops.set(self.drops.get() + 1);
            }
        }
        let pid = (0x03e6 << abi::proc::PID_INDEX_BITS_V1) | 0x0fc6;
        let index = crate::proc::pid_index(pid);
        let drops = core::cell::Cell::new(0);
        assert!(claim_generation(pid));
        let foreign =
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                pid + (1 << abi::proc::PID_INDEX_BITS_V1),
                0x78_0000,
                33,
                u64::from(pid + (1 << abi::proc::PID_INDEX_BITS_V1)),
            )
            .unwrap();
        assert!(bind_cohort_generation_claim_exact(foreign).is_none());
        // Old orchestration deterministically destroys the dependency first.
        drop(SchedulerDependency {
            index,
            drops: &drops,
        });
        assert!(!super::rollback_generation_claim(pid));
        assert_eq!(
            CONFIG_SLOT_PHASE[index].load(Ordering::Acquire),
            CONFIG_SLOT_RESERVED
        );
        // Restore only the native architecture fixture, then execute the same
        // helper used by both production rejected-binding paths.
        CONFIG_GENERATION_OWNER[index].store(pid, Ordering::Release);
        let calls = core::cell::Cell::new(0);
        let result = rollback_claims_before_dependency_drop_v1(
            SchedulerDependency {
                index,
                drops: &drops,
            },
            || {
                calls.set(calls.get() + 1);
                assert_eq!(drops.get(), 1);
                assert!(super::generation_owner_is_exact(pid));
                super::rollback_generation_claim(pid)
            },
        );
        assert!(result.is_ok());
        assert_eq!(calls.get(), 1);
        assert_eq!(drops.get(), 2);
        assert_eq!(
            CONFIG_SLOT_PHASE[index].load(Ordering::Acquire),
            CONFIG_SLOT_FREE
        );
    }

    #[test]
    fn rejected_rollback_retains_dependencies_for_the_original_fail_stop() {
        let _serial = COHORT_CONFIG_TEST_LOCK.lock();
        use crate::proc::unpublished_generation::rollback_claims_before_dependency_drop_v1;
        struct Dependency<'a>(&'a core::cell::Cell<bool>);
        impl Drop for Dependency<'_> {
            fn drop(&mut self) {
                self.0.set(true);
            }
        }
        let pid = (0x03e7 << abi::proc::PID_INDEX_BITS_V1) | 0x0fc7;
        let index = crate::proc::pid_index(pid);
        assert!(claim_generation(pid));
        // An unknown bound root is not an unbound claim. It must never be
        // cleared or have its dependency released by the cleanup helper.
        CONFIG_COHORT_ROOT[index].store(0x79_0000, Ordering::Release);
        let dropped = core::cell::Cell::new(false);
        let dependency =
            match rollback_claims_before_dependency_drop_v1(Dependency(&dropped), || {
                super::rollback_generation_claim(pid)
            }) {
                Err(dependency) => dependency,
                Ok(()) => panic!("unknown root accepted as an unbound rollback"),
            };
        assert!(!dropped.get());
        assert!(super::generation_owner_is_exact(pid));
        assert_eq!(CONFIG_COHORT_ROOT[index].load(Ordering::Acquire), 0x79_0000);
        assert_eq!(
            CONFIG_SLOT_PHASE[index].load(Ordering::Acquire),
            CONFIG_SLOT_RESERVED
        );
        // Test-fixture recovery only; the production caller forgets the held
        // owners and enters its original fail-stop on this error.
        CONFIG_COHORT_ROOT[index].store(0, Ordering::Release);
        assert!(
            rollback_claims_before_dependency_drop_v1(dependency, || {
                super::rollback_generation_claim(pid)
            })
            .is_ok()
        );
        assert!(dropped.get());
    }

    #[test]
    fn hidden_cohort_config_drop_restores_exact_free_slot() {
        let _serial = COHORT_CONFIG_TEST_LOCK.lock();
        let pid = (0x03f6 << abi::proc::PID_INDEX_BITS_V1) | 0x0fd6;
        let index = crate::proc::pid_index(pid);
        CONFIG_GENERATION_OWNER[index].store(0, Ordering::Release);
        CONFIG_SLOT_PHASE[index].store(CONFIG_SLOT_FREE, Ordering::Release);
        CONFIG_COHORT_ROOT[index].store(0, Ordering::Release);
        CONFIG_COHORT_ROOT_GENERATION[index].store(0, Ordering::Release);
        clear_fields(index);
        let identity =
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                pid,
                0x76_0000,
                31,
                u64::from(pid),
            )
            .expect("valid cohort config identity");
        assert!(claim_generation(pid));
        let custody = bind_cohort_generation_claim_exact(identity)
            .expect("bind exact cohort config claim")
            .finish_hidden_staging_infallible();
        assert!(generation_is_locally_published_exact(pid));
        assert!(!generation_is_published_exact(pid));
        assert_eq!(
            super::release_generation(pid),
            super::GenerationReleaseOutcomeV1::Rejected,
        );
        drop(custody);
        assert_eq!(CONFIG_GENERATION_OWNER[index].load(Ordering::Acquire), 0);
        assert_eq!(
            CONFIG_SLOT_PHASE[index].load(Ordering::Acquire),
            CONFIG_SLOT_FREE
        );
        assert_eq!(CONFIG_COHORT_ROOT[index].load(Ordering::Acquire), 0);
        assert_eq!(
            CONFIG_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire),
            0
        );
    }
}
