//! Proc-owned lock-free execution address identity.
//!
//! This mirror is deliberately independent of MappingLease. ProcTable owns
//! the universal `(full PID generation, root, address revision)` mechanism;
//! MappingLease remains an optional higher-level policy for leased roots.

use core::sync::atomic::{AtomicU64, Ordering};

use crate::memory::execution_address_identity_core::{
    ExactPinRefusal, ExecutionAddressIdentityMirrorV1, ExecutionAddressIdentityPinV1,
    ExecutionAddressIdentityWriteGuardV1,
};

const SLOTS: usize = super::MAX_ENVS;

#[cfg_attr(
    all(target_arch = "aarch64", not(test)),
    unsafe(export_name = "KAGIROI_EXECUTION_ADDRESS_IDENTITIES_V1")
)]
static IDENTITIES: ExecutionAddressIdentityMirrorV1<SLOTS> =
    ExecutionAddressIdentityMirrorV1::new();
// The retained, exact Kernel ELF describes its private layout to a bounded
// read-only failure observer. No runtime mirror or protection behavior changes.
#[used]
#[cfg_attr(
    all(target_arch = "aarch64", not(test)),
    unsafe(link_section = ".rodata.kagiroi_execution_identity_layout")
)]
#[cfg_attr(
    all(target_arch = "aarch64", not(test)),
    unsafe(export_name = "KAGIROI_EXECUTION_ADDRESS_IDENTITY_LAYOUT_V1")
)]
static IDENTITY_LAYOUT: [u8; 96] =
    ExecutionAddressIdentityMirrorV1::<SLOTS>::observation_layout_bytes_v1();
static NEXT_ADDRESS_REVISION: [AtomicU64; SLOTS] = [const { AtomicU64::new(1) }; SLOTS];
#[cfg_attr(
    all(target_arch = "aarch64", not(test)),
    unsafe(export_name = "KAGIROI_EXECUTION_COHORT_ROOTS_V1")
)]
static COHORT_IDENTITY_ROOT: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];
#[cfg_attr(
    all(target_arch = "aarch64", not(test)),
    unsafe(export_name = "KAGIROI_EXECUTION_COHORT_ROOT_GENERATIONS_V1")
)]
static COHORT_IDENTITY_ROOT_GENERATION: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ProcExecutionAddressIdentityV1 {
    pub pid: u32,
    pub root: u64,
    pub address_revision: u64,
}

#[must_use = "an execution-address pin must cover staging and exact current publication"]
pub(crate) struct ProcExecutionAddressIdentityPinV1 {
    inner: ExecutionAddressIdentityPinV1<'static, SLOTS>,
    // Captured only by the public, selector-validated acquisition below.
    // Hidden pins cannot be promoted by observing a later selector phase.
    scope_root_generation: Option<PinnedProcRootGenerationV1>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PinnedProcRootGenerationV1 {
    PublishedAtAcquisition(u64),
    VerifiedUncohorted,
}

fn scope_root_generation_from_tuple(
    root: u64,
    cohort_root: u64,
    generation: u64,
) -> Option<PinnedProcRootGenerationV1> {
    match (cohort_root, generation) {
        (0, 0) if root != 0 => Some(PinnedProcRootGenerationV1::VerifiedUncohorted),
        (observed, generation) if observed == root && root != 0 && generation != 0 => Some(
            PinnedProcRootGenerationV1::PublishedAtAcquisition(generation),
        ),
        _ => None,
    }
}

impl ProcExecutionAddressIdentityPinV1 {
    pub(crate) const fn pid(&self) -> u32 {
        self.inner.pid()
    }

    pub(crate) const fn root(&self) -> u64 {
        self.inner.root()
    }

    pub(crate) const fn address_revision(&self) -> u64 {
        self.inner.incarnation()
    }

    pub(crate) fn revalidate(&self) -> bool {
        self.inner.revalidate()
    }

    /// Project the generation already bound at public pin acquisition. The
    /// held exact mirror reader excludes the exclusive writer which changes
    /// these cells. A selector close alone does not invalidate that custody.
    /// This is comparison data, never a new mapping or publication authority.
    pub(crate) fn root_generation_for_scope_exact(&self) -> Result<PinnedProcRootGenerationV1, ()> {
        if !self.revalidate() {
            return Err(());
        }
        let expected = self.scope_root_generation.ok_or(())?;
        let index = super::pid_index(self.pid());
        let observed = scope_root_generation_from_tuple(
            self.root(),
            COHORT_IDENTITY_ROOT[index].load(Ordering::Acquire),
            COHORT_IDENTITY_ROOT_GENERATION[index].load(Ordering::Acquire),
        )
        .ok_or(())?;
        if observed != expected || !self.revalidate() {
            return Err(());
        }
        Ok(expected)
    }

    #[cfg(target_arch = "aarch64")]
    pub(crate) fn observation_cells_exact(
        &self,
    ) -> Option<(&core::sync::atomic::AtomicU32, &AtomicU64, &AtomicU64)> {
        self.inner.observation_cells_exact()
    }

    #[allow(
        dead_code,
        reason = "AArch64 terminal selected publication explicitly releases this pin"
    )]
    pub(crate) fn release_exact(self) -> Result<(), Self> {
        match self.inner.release_exact() {
            Ok(()) => Ok(()),
            Err(inner) => Err(Self {
                inner,
                scope_root_generation: self.scope_root_generation,
            }),
        }
    }

    /// Atomically convert the sole exact pin into the release writer for the
    /// same Proc generation. The mirror control word transitions directly
    /// from one reader to writer; failure returns the still-live pin.
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "Phase 5 retains exact pin-to-writer retirement; the Phase 6 lifecycle origin is not connected"
        )
    )]
    pub(super) fn try_upgrade_to_release_writer(
        self,
    ) -> Result<ProcExecutionAddressIdentityWriterV1, Self> {
        let pid = self.pid();
        let root = self.root();
        let address_revision = self.address_revision();
        match self.inner.try_upgrade_to_writer() {
            Ok(inner)
                if inner.is_bound_exact(pid, root, address_revision)
                    && pid != 0
                    && root != 0
                    && address_revision != 0 =>
            {
                Ok(ProcExecutionAddressIdentityWriterV1 {
                    inner: Some(inner),
                    pid,
                    expected: Some((root, address_revision)),
                    next_root: 0,
                    next_revision: 0,
                })
            }
            Ok(inner) => {
                core::mem::forget(inner);
                identity_fail_stop()
            }
            Err(inner) => Err(Self {
                inner,
                scope_root_generation: self.scope_root_generation,
            }),
        }
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
impl crate::proc::unpublished_generation::ExecutionGenerationRetirementIdentityPinV1
    for ProcExecutionAddressIdentityPinV1
{
    fn revalidate_execution_generation_identity(&self) -> bool {
        self.revalidate()
    }

    fn execution_generation_full_pid(&self) -> u32 {
        self.pid()
    }

    fn execution_generation_root(&self) -> u64 {
        self.root()
    }

    fn execution_generation_root_generation(&self) -> u64 {
        COHORT_IDENTITY_ROOT_GENERATION[super::pid_index(self.pid())].load(Ordering::Acquire)
    }
}

#[must_use = "a ProcTable address mutation must commit or preserve the old identity by Drop"]
pub(crate) struct ProcExecutionAddressIdentityWriterV1 {
    inner: Option<ExecutionAddressIdentityWriteGuardV1<'static, SLOTS>>,
    pid: u32,
    expected: Option<(u64, u64)>,
    next_root: u64,
    next_revision: u64,
}

impl ProcExecutionAddressIdentityWriterV1 {
    #[cfg(target_arch = "aarch64")]
    pub(crate) fn is_release_writer_bound_identity_exact(
        &self,
        identity: ProcExecutionAddressIdentityV1,
    ) -> bool {
        self.is_release_writer_bound_exact(identity.pid, identity.root)
            && self.expected == Some((identity.root, identity.address_revision))
    }

    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "Phase 5 retains exact release-writer binding; the Phase 6 lifecycle origin is not connected"
        )
    )]
    pub(crate) fn is_release_writer_bound_exact(&self, pid: u32, root: u64) -> bool {
        self.pid == pid
            && self.expected.is_some_and(|(expected_root, revision)| {
                expected_root == root
                    && revision != 0
                    && self
                        .inner
                        .as_ref()
                        .is_some_and(|writer| writer.is_bound_exact(pid, expected_root, revision))
            })
            && self.next_root == 0
            && self.next_revision == 0
    }

    /// Exact identity that this exclusive registration writer will publish.
    ///
    /// Initial-image registration uses this value while the Proc slot is
    /// still invisible, reserves its creation seal against the same identity,
    /// then publishes and pins it before Proc visibility.  The value is
    /// comparison data only; this writer remains the sole publication
    /// authority until `commit_infallible` consumes it.
    pub(super) const fn planned_identity(&self) -> ProcExecutionAddressIdentityV1 {
        ProcExecutionAddressIdentityV1 {
            pid: self.pid,
            root: self.next_root,
            address_revision: self.next_revision,
        }
    }

    /// Publish only after the corresponding ProcTable mutation has committed.
    /// Every failure here is an invariant loss: the exclusive writer was
    /// acquired against the exact old identity before the table changed.
    pub(super) fn commit_infallible(mut self) {
        let mut writer = match self.inner.take() {
            Some(writer) => writer,
            None => identity_fail_stop(),
        };
        if self.expected.is_some() && !IDENTITIES.clear_claimed(&mut writer, self.pid) {
            identity_fail_stop();
        }
        if self.next_root != 0
            && !IDENTITIES.publish_claimed(
                &mut writer,
                self.pid,
                self.next_root,
                self.next_revision,
            )
        {
            identity_fail_stop();
        }
        if self.expected.is_some() && self.next_root == 0 {
            let index = super::pid_index(self.pid);
            let cohort_root = COHORT_IDENTITY_ROOT[index].load(Ordering::Acquire);
            if cohort_root != 0 {
                if self.expected.map(|expected| expected.0) != Some(cohort_root)
                    || COHORT_IDENTITY_ROOT[index]
                        .compare_exchange(cohort_root, 0, Ordering::AcqRel, Ordering::Acquire)
                        .is_err()
                {
                    identity_fail_stop();
                }
                COHORT_IDENTITY_ROOT_GENERATION[index].store(0, Ordering::Release);
            } else if COHORT_IDENTITY_ROOT_GENERATION[index].load(Ordering::Acquire) != 0 {
                identity_fail_stop();
            }
        }
    }
}

fn cohort_identity_is_current_exact(
    identity: ProcExecutionAddressIdentityV1,
    root_generation: u64,
) -> bool {
    crate::proc::unpublished_generation::published_execution_generation_admission_for_pid_exact(
        identity.pid,
    )
    .is_some_and(|admission| {
        let current = admission.identity();
        current.full_pid() == identity.pid
            && current.root() == identity.root
            && current.root_generation() == root_generation
            && current.cap_table_owner_generation() == u64::from(identity.pid)
    })
}

fn identity_observation_is_visible_with(
    identity: ProcExecutionAddressIdentityV1,
    cohort_root: u64,
    root_generation: u64,
    cohort_is_current_exact: impl FnOnce(ProcExecutionAddressIdentityV1, u64) -> bool,
) -> bool {
    if cohort_root == 0 {
        return root_generation == 0;
    }
    cohort_root == identity.root
        && root_generation != 0
        && cohort_is_current_exact(identity, root_generation)
}

fn identity_observation_is_visible(identity: ProcExecutionAddressIdentityV1) -> bool {
    let index = super::pid_index(identity.pid);
    let cohort_root = COHORT_IDENTITY_ROOT[index].load(Ordering::Acquire);
    let root_generation = COHORT_IDENTITY_ROOT_GENERATION[index].load(Ordering::Acquire);
    identity_observation_is_visible_with(
        identity,
        cohort_root,
        root_generation,
        cohort_identity_is_current_exact,
    )
}

pub(crate) fn proc_execution_address_identity_for_pid(
    pid: u32,
) -> Option<ProcExecutionAddressIdentityV1> {
    let (root, address_revision) = IDENTITIES.observe_exact(super::pid_index(pid), pid)?;
    let identity = ProcExecutionAddressIdentityV1 {
        pid,
        root,
        address_revision,
    };
    identity_observation_is_visible(identity).then_some(identity)
}

pub(crate) fn pin_proc_execution_address_identity_exact(
    identity: ProcExecutionAddressIdentityV1,
) -> Option<ProcExecutionAddressIdentityPinV1> {
    try_pin_proc_execution_address_identity_exact(identity).ok()
}

pub(crate) fn try_pin_proc_execution_address_identity_exact(
    identity: ProcExecutionAddressIdentityV1,
) -> Result<ProcExecutionAddressIdentityPinV1, ExactPinRefusal> {
    if !identity_observation_is_visible(identity) {
        return Err(ExactPinRefusal::IdentityChanged);
    }
    let index = super::pid_index(identity.pid);
    let inner = IDENTITIES
        .try_pin_exact(
            index,
            identity.pid,
            identity.root,
            identity.address_revision,
        )
        .map_err(|reason| {
            if reason == ExactPinRefusal::WriterActive && !identity_observation_is_visible(identity)
            {
                ExactPinRefusal::IdentityChanged
            } else {
                reason
            }
        })?;
    let scope_root_generation = scope_root_generation_from_tuple(
        identity.root,
        COHORT_IDENTITY_ROOT[index].load(Ordering::Acquire),
        COHORT_IDENTITY_ROOT_GENERATION[index].load(Ordering::Acquire),
    )
    .ok_or(ExactPinRefusal::IdentityChanged)?;
    let pin = ProcExecutionAddressIdentityPinV1 {
        inner,
        scope_root_generation: Some(scope_root_generation),
    };
    if !identity_observation_is_visible(identity)
        || !pin.revalidate()
        || pin.root_generation_for_scope_exact().is_err()
    {
        drop(pin);
        return Err(ExactPinRefusal::IdentityChanged);
    }
    Ok(pin)
}

#[cfg(any(target_arch = "x86_64", test))]
pub(crate) fn proc_execution_address_identity_matches(pid: u32, root: u64) -> bool {
    if pid == 0 {
        return false;
    }
    let index = super::pid_index(pid);
    if index >= SLOTS {
        return false;
    }
    if root == 0 {
        return IDENTITIES.observe(index).is_none()
            && COHORT_IDENTITY_ROOT[index].load(Ordering::Acquire) == 0
            && COHORT_IDENTITY_ROOT_GENERATION[index].load(Ordering::Acquire) == 0;
    }
    proc_execution_address_identity_for_pid(pid).is_some_and(|identity| identity.root == root)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProcExecutionAddressIdentityCohortPhaseV1 {
    Claimed,
    HiddenResident,
    VisibleRetained,
    /// This temporary owner may roll back without changing the live shared PID.
    SharedMember,
}

#[must_use = "cohort address identity must be retained, rolled back, or retired"]
pub(crate) struct ProcExecutionAddressIdentityCohortCustodyV1 {
    generation_identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    planned_identity: ProcExecutionAddressIdentityV1,
    writer: Option<ProcExecutionAddressIdentityWriterV1>,
    phase: ProcExecutionAddressIdentityCohortPhaseV1,
    armed: bool,
    _not_sync: core::marker::PhantomData<core::cell::Cell<()>>,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// The real old address owner and exact mirror writer remain together while
/// the common selector still names the predecessor. Raw tuples alone cannot
/// construct this transfer. The writer is released after new resident install.
#[cfg(any(test, target_arch = "aarch64"))]
#[must_use = "resolve this transfer and retain its writer through resident install"]
pub(crate) struct PreparedProcImageAddressReplacementV1 {
    tags: crate::proc::unpublished_generation::ImageDomainTagsV1,
    old: Option<ProcExecutionAddressIdentityCohortCustodyV1>,
    successor: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    planned: ProcExecutionAddressIdentityV1,
    writer: Option<ProcExecutionAddressIdentityWriterV1>,
    materialized: bool,
    committed: bool,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl PreparedProcImageAddressReplacementV1 {
    pub(crate) const fn planned_identity(&self) -> ProcExecutionAddressIdentityV1 {
        self.planned
    }

    pub(crate) const fn new_identity_exact(
        &self,
    ) -> crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1 {
        self.successor
    }

    pub(crate) fn retains_prepared_old_writer_exact(&self, pid: u32, root: u64) -> bool {
        !self.committed
            && !self.materialized
            && self.old.as_ref().is_some_and(|old| {
                old.planned_identity.pid == pid
                    && old.planned_identity.root == root
                    && self.held_exact(old.generation_identity, old.planned_identity)
            })
    }

    fn held_exact(
        &self,
        generation: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        address: ProcExecutionAddressIdentityV1,
    ) -> bool {
        let (root_tag, generation_tag) = self.tags.at(generation);
        let index = super::pid_index(address.pid);
        self.writer
            .as_ref()
            .and_then(|writer| writer.inner.as_ref())
            .is_some_and(|writer| {
                writer.is_bound_exact(address.pid, address.root, address.address_revision)
            })
            && COHORT_IDENTITY_ROOT[index].load(Ordering::Acquire) == root_tag
            && COHORT_IDENTITY_ROOT_GENERATION[index].load(Ordering::Acquire) == generation_tag
    }

    fn replace_tuple_infallible(
        &mut self,
        generation: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        address: ProcExecutionAddressIdentityV1,
    ) {
        let (root_tag, generation_tag) = self.tags.at(generation);
        let writer = self
            .writer
            .as_mut()
            .and_then(|writer| writer.inner.as_mut())
            .unwrap_or_else(|| identity_fail_stop());
        // The same exclusive writer spans both operations; no pin can enter
        // the temporary empty state or observe a mixed root/revision tuple.
        if !IDENTITIES.clear_claimed(writer, address.pid)
            || !IDENTITIES.publish_claimed(
                writer,
                address.pid,
                address.root,
                address.address_revision,
            )
        {
            identity_fail_stop();
        }
        let index = super::pid_index(address.pid);
        COHORT_IDENTITY_ROOT_GENERATION[index].store(generation_tag, Ordering::Release);
        COHORT_IDENTITY_ROOT[index].store(root_tag, Ordering::Release);
    }

    pub(crate) fn materialize_hidden_infallible(&mut self) {
        let old = self.old.as_ref().unwrap_or_else(|| identity_fail_stop());
        if self.materialized
            || self.committed
            || !self.held_exact(old.generation_identity, old.planned_identity)
        {
            identity_fail_stop();
        }
        self.replace_tuple_infallible(self.successor, self.planned);
        self.materialized = true;
    }

    pub(crate) fn commit_owner_after_selector_infallible(
        &mut self,
    ) -> ProcExecutionAddressIdentityCohortCustodyV1 {
        if !self.materialized || self.committed {
            identity_fail_stop();
        }
        let mut owner = self.old.take().unwrap_or_else(|| identity_fail_stop());
        owner.generation_identity = self.successor;
        owner.planned_identity = self.planned;
        owner.phase = ProcExecutionAddressIdentityCohortPhaseV1::VisibleRetained;
        self.committed = true;
        owner
    }

    pub(crate) fn rollback_before_selector(
        mut self,
    ) -> ProcExecutionAddressIdentityCohortCustodyV1 {
        self.rollback_owner_before_selector()
    }

    pub(crate) fn rollback_owner_before_selector(
        &mut self,
    ) -> ProcExecutionAddressIdentityCohortCustodyV1 {
        if self.committed {
            identity_fail_stop();
        }
        let old = self.old.as_ref().unwrap_or_else(|| identity_fail_stop());
        let old_generation = old.generation_identity;
        let old_address = old.planned_identity;
        let (observed_generation, observed_address) = if self.materialized {
            (self.successor, self.planned)
        } else {
            (old_generation, old_address)
        };
        if !self.held_exact(observed_generation, observed_address) {
            identity_fail_stop();
        }
        if self.materialized {
            self.replace_tuple_infallible(old_generation, old_address);
        }
        let owner = self.old.take().unwrap_or_else(|| identity_fail_stop());
        self.committed = true;
        self.successor = old_generation;
        self.planned = old_address;
        self.materialized = false;
        owner
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl Drop for PreparedProcImageAddressReplacementV1 {
    fn drop(&mut self) {
        if !self.committed {
            core::mem::forget(self.old.take());
            core::mem::forget(self.writer.take());
            identity_fail_stop();
        }
        if self.writer.is_some() && !self.held_exact(self.successor, self.planned) {
            identity_fail_stop();
        }
        drop(self.writer.take());
    }
}

impl ProcExecutionAddressIdentityCohortCustodyV1 {
    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(crate) fn from_shared_member(
        binding: &crate::proc::unpublished_generation::SharedMemberImageBindingV1<'_>,
    ) -> Self {
        Self {
            generation_identity: binding.previous(),
            phase: ProcExecutionAddressIdentityCohortPhaseV1::SharedMember,
            planned_identity: binding.address(),
            writer: None,
            armed: true,
            _not_sync: core::marker::PhantomData,
        }
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(crate) fn prepare_image_replacement(
        self,
        binding: &crate::proc::unpublished_generation::ImageRuntimeBindingV1<'_>,
    ) -> Result<PreparedProcImageAddressReplacementV1, Self> {
        let identities = (binding.is_shared()
            == (self.phase == ProcExecutionAddressIdentityCohortPhaseV1::SharedMember))
            .then(|| binding.identities_exact())
            .flatten();
        let Some((old, successor)) = identities else {
            return Err(self);
        };
        let current = proc_execution_address_identity_for_pid(old.full_pid());
        let prepared = self.prepare_image_replacement_bound(old, successor, current)?;
        if binding.identities_exact() != Some((old, successor)) {
            return Err(prepared.rollback_before_selector());
        }
        Ok(prepared)
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    fn prepare_image_replacement_bound(
        self,
        old: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        successor: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        current: Option<ProcExecutionAddressIdentityV1>,
    ) -> Result<PreparedProcImageAddressReplacementV1, Self> {
        let tags = crate::proc::unpublished_generation::ImageDomainTagsV1::before(
            old,
            self.phase == ProcExecutionAddressIdentityCohortPhaseV1::SharedMember,
        );

        if !self.armed
            || !matches!(
                self.phase,
                ProcExecutionAddressIdentityCohortPhaseV1::VisibleRetained
                    | ProcExecutionAddressIdentityCohortPhaseV1::SharedMember
            )
            || self.generation_identity != old
            || old.full_pid() != successor.full_pid()
            || old.root() == successor.root()
            || old.cap_table_owner_generation() != successor.cap_table_owner_generation()
            || self.writer.is_some()
            || self.planned_identity.pid != old.full_pid()
            || self.planned_identity.root != old.root()
        {
            return Err(self);
        }
        // Published custody owns the stable root/generation; normal mmap or
        // mprotect may have advanced the operational address revision since
        // publication. Capture the current exact tuple before claiming it.
        let Some(previous) =
            current.filter(|address| address.pid == old.full_pid() && address.root == old.root())
        else {
            return Err(self);
        };
        let mut owner = self;
        owner.planned_identity = previous;
        let index = super::pid_index(old.full_pid());
        let Some(inner) = IDENTITIES.claim_write_exact(
            index,
            previous.pid,
            previous.root,
            previous.address_revision,
        ) else {
            return Err(owner);
        };
        let Some(next_revision) =
            allocate_address_revision(index).filter(|next| *next > previous.address_revision)
        else {
            drop(inner);
            return Err(owner);
        };
        let planned = ProcExecutionAddressIdentityV1 {
            pid: previous.pid,
            root: successor.root(),
            address_revision: next_revision,
        };
        let prepared = PreparedProcImageAddressReplacementV1 {
            tags,
            old: Some(owner),
            successor,
            planned,
            writer: Some(ProcExecutionAddressIdentityWriterV1 {
                inner: Some(inner),
                pid: previous.pid,
                expected: Some((previous.root, previous.address_revision)),
                next_root: planned.root,
                next_revision: planned.address_revision,
            }),
            materialized: false,
            committed: false,
        };
        if !prepared.held_exact(old, previous) {
            return Err(prepared.rollback_before_selector());
        }
        Ok(prepared)
    }

    pub(crate) const fn generation_identity(
        &self,
    ) -> crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1 {
        self.generation_identity
    }

    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "Phase 5 retains cohort address planning; the Phase 6 lifecycle origin is not connected"
        )
    )]
    pub(crate) const fn planned_identity(&self) -> ProcExecutionAddressIdentityV1 {
        self.planned_identity
    }

    /// Publishes the mirror entry while the common selector still hides it.
    pub(crate) fn finish_hidden_staging_infallible(mut self) -> Self {
        if !self.armed
            || self.phase != ProcExecutionAddressIdentityCohortPhaseV1::Claimed
            || self.writer.is_none()
        {
            core::mem::forget(self);
            identity_fail_stop();
        }
        self.writer
            .take()
            .unwrap_or_else(|| identity_fail_stop())
            .commit_infallible();
        let index = super::pid_index(self.generation_identity.full_pid());
        let exact = IDENTITIES.observe_exact(index, self.generation_identity.full_pid())
            == Some((
                self.planned_identity.root,
                self.planned_identity.address_revision,
            ))
            && COHORT_IDENTITY_ROOT[index].load(Ordering::Acquire)
                == self.generation_identity.root()
            && COHORT_IDENTITY_ROOT_GENERATION[index].load(Ordering::Acquire)
                == self.generation_identity.root_generation();
        if !exact {
            core::mem::forget(self);
            identity_fail_stop();
        }
        self.phase = ProcExecutionAddressIdentityCohortPhaseV1::HiddenResident;
        self
    }

    /// Acquire the exact non-Copy address pin while the common selector still
    /// hides the newly committed mirror. The pin itself revalidates only the
    /// mirror identity; ordinary public pin acquisition remains selector-gated.
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "Phase 5 retains hidden exact address pins; the Phase 6 lifecycle origin is not connected"
        )
    )]
    pub(crate) fn pin_hidden_exact(&self) -> Option<ProcExecutionAddressIdentityPinV1> {
        if !self.armed || self.phase != ProcExecutionAddressIdentityCohortPhaseV1::HiddenResident {
            return None;
        }
        let identity = self.planned_identity;
        let inner = IDENTITIES.pin_exact(
            super::pid_index(identity.pid),
            identity.pid,
            identity.root,
            identity.address_revision,
        )?;
        let pin = ProcExecutionAddressIdentityPinV1 {
            inner,
            scope_root_generation: None,
        };
        if !pin.revalidate()
            || pin.pid() != identity.pid
            || pin.root() != identity.root
            || pin.address_revision() != identity.address_revision
        {
            drop(pin);
            return None;
        }
        Some(pin)
    }

    /// Post-selector-CAS ownership transition only.
    pub(crate) fn enter_visible_retained_ownership_infallible(&mut self) {
        if self.phase != ProcExecutionAddressIdentityCohortPhaseV1::HiddenResident
            || !identity_observation_is_visible(self.planned_identity)
        {
            identity_fail_stop();
        }
        self.phase = ProcExecutionAddressIdentityCohortPhaseV1::VisibleRetained;
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn finish_after_terminal_infallible(mut self) {
        let index = super::pid_index(self.generation_identity.full_pid());
        if !self.armed
            || self.phase != ProcExecutionAddressIdentityCohortPhaseV1::VisibleRetained
            || IDENTITIES.observe(index).is_some()
            || COHORT_IDENTITY_ROOT[index].load(Ordering::Acquire) != 0
            || COHORT_IDENTITY_ROOT_GENERATION[index].load(Ordering::Acquire) != 0
        {
            core::mem::forget(self);
            identity_fail_stop();
        }
        self.armed = false;
    }

    fn rollback_hidden_in_place(&mut self) {
        if !self.armed || self.phase == ProcExecutionAddressIdentityCohortPhaseV1::SharedMember {
            return;
        }
        let generation = self.generation_identity;
        let index = super::pid_index(generation.full_pid());
        if self.phase == ProcExecutionAddressIdentityCohortPhaseV1::VisibleRetained
            || crate::proc::unpublished_generation::
                published_execution_generation_admission_for_pid_root(
                    generation.full_pid(),
                    generation.root(),
                )
                .is_some()
        {
            self.armed = false;
            identity_fail_stop();
        }
        match self.phase {
            ProcExecutionAddressIdentityCohortPhaseV1::Claimed => {
                drop(self.writer.take());
            }
            ProcExecutionAddressIdentityCohortPhaseV1::HiddenResident => {
                prepare_release(generation.full_pid(), generation.root())
                    .unwrap_or_else(|| identity_fail_stop())
                    .commit_infallible();
            }
            ProcExecutionAddressIdentityCohortPhaseV1::VisibleRetained
            | ProcExecutionAddressIdentityCohortPhaseV1::SharedMember => unreachable!(),
        }
        if COHORT_IDENTITY_ROOT[index].load(Ordering::Acquire) != 0
            || COHORT_IDENTITY_ROOT_GENERATION[index].load(Ordering::Acquire) != 0
        {
            if COHORT_IDENTITY_ROOT[index]
                .compare_exchange(generation.root(), 0, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                self.armed = false;
                identity_fail_stop();
            }
            COHORT_IDENTITY_ROOT_GENERATION[index].store(0, Ordering::Release);
        }
        self.armed = false;
    }
}

impl Drop for ProcExecutionAddressIdentityCohortCustodyV1 {
    fn drop(&mut self) {
        self.rollback_hidden_in_place();
    }
}

pub(crate) fn bind_cohort_registration_exact(
    writer: ProcExecutionAddressIdentityWriterV1,
    generation_identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
) -> Result<ProcExecutionAddressIdentityCohortCustodyV1, ProcExecutionAddressIdentityWriterV1> {
    let planned_identity = writer.planned_identity();
    let index = super::pid_index(generation_identity.full_pid());
    if planned_identity.pid != generation_identity.full_pid()
        || planned_identity.root != generation_identity.root()
        || planned_identity.address_revision == 0
        || index >= SLOTS
        || COHORT_IDENTITY_ROOT_GENERATION[index]
            .compare_exchange(
                0,
                generation_identity.root_generation(),
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
    {
        return Err(writer);
    }
    if COHORT_IDENTITY_ROOT[index]
        .compare_exchange(
            0,
            generation_identity.root(),
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_err()
    {
        if COHORT_IDENTITY_ROOT_GENERATION[index]
            .compare_exchange(
                generation_identity.root_generation(),
                0,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            identity_fail_stop();
        }
        return Err(writer);
    }
    Ok(ProcExecutionAddressIdentityCohortCustodyV1 {
        generation_identity,
        planned_identity,
        writer: Some(writer),
        phase: ProcExecutionAddressIdentityCohortPhaseV1::Claimed,
        armed: true,
        _not_sync: core::marker::PhantomData,
    })
}

pub(super) fn prepare_registration(
    pid: u32,
    next_root: u64,
) -> Option<ProcExecutionAddressIdentityWriterV1> {
    prepare_mutation(pid, 0, next_root)
}

pub(super) fn prepare_release(
    pid: u32,
    expected_root: u64,
) -> Option<ProcExecutionAddressIdentityWriterV1> {
    prepare_mutation(pid, expected_root, 0)
}

fn prepare_mutation(
    pid: u32,
    expected_root: u64,
    next_root: u64,
) -> Option<ProcExecutionAddressIdentityWriterV1> {
    if pid == 0 {
        return None;
    }
    let index = super::pid_index(pid);
    if index >= SLOTS {
        return None;
    }
    let (inner, expected) = if expected_root == 0 {
        if IDENTITIES.observe(index).is_some() {
            return None;
        }
        (IDENTITIES.claim_write_empty(index)?, None)
    } else {
        let (_, observed_root, revision) = IDENTITIES.observe(index)?;
        if observed_root != expected_root
            || IDENTITIES.observe_exact(index, pid) != Some((expected_root, revision))
        {
            return None;
        }
        (
            IDENTITIES.claim_write_exact(index, pid, expected_root, revision)?,
            Some((expected_root, revision)),
        )
    };
    let next_revision = if next_root == 0 {
        0
    } else {
        match allocate_address_revision(index) {
            Some(revision) => revision,
            None => identity_fail_stop(),
        }
    };
    Some(ProcExecutionAddressIdentityWriterV1 {
        inner: Some(inner),
        pid,
        expected,
        next_root,
        next_revision,
    })
}

fn allocate_address_revision(index: usize) -> Option<u64> {
    let slot = NEXT_ADDRESS_REVISION.get(index)?;
    let mut current = slot.load(Ordering::Acquire);
    loop {
        if current == 0 || current == u64::MAX {
            return None;
        }
        match slot.compare_exchange_weak(current, current + 1, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => return Some(current),
            Err(observed) => current = observed,
        }
    }
}

#[track_caller]
fn identity_fail_stop() -> ! {
    #[cfg(test)]
    crate::proc::proc_group_exit_preclaimed_fail_stop();
    #[cfg(not(test))]
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::ProcStopReason::ExecutionAddressIdentity,
        &[],
    );
}

#[cfg(test)]
pub(super) fn prepare_update(
    pid: u32,
    expected_root: u64,
    next_root: u64,
) -> Option<ProcExecutionAddressIdentityWriterV1> {
    prepare_mutation(pid, expected_root, next_root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_ttbr0_projection_preserves_provenance_on_upgrade_and_release_failure() {
        let index = SLOTS - 20;
        let pid = super::super::encode_pid(index, 0x03e0);
        let root = 0x7fe0_0000;
        prepare_registration(pid, root).unwrap().commit_infallible();
        let identity = proc_execution_address_identity_for_pid(pid).unwrap();
        let first = pin_proc_execution_address_identity_exact(identity).unwrap();
        let second = pin_proc_execution_address_identity_exact(identity).unwrap();
        assert_eq!(
            first.root_generation_for_scope_exact(),
            Ok(PinnedProcRootGenerationV1::VerifiedUncohorted)
        );
        let first = match first.try_upgrade_to_release_writer() {
            Ok(_) => panic!("competing actual pin must prevent upgrade"),
            Err(pin) => pin,
        };
        assert_eq!(
            first.scope_root_generation,
            Some(PinnedProcRootGenerationV1::VerifiedUncohorted)
        );
        assert!(prepare_release(pid, root).is_none());
        // Borrow a real cell through the other retained pin. Invariant-loss
        // injection cannot be a normal writer while either pin is held.
        let (_, _, revision) = second.inner.observation_cells_exact().unwrap();
        revision.store(0, Ordering::Release);
        let first = match first.release_exact() {
            Ok(()) => panic!("stale actual pin must retain its owner"),
            Err(pin) => pin,
        };
        assert_eq!(
            first.scope_root_generation,
            Some(PinnedProcRootGenerationV1::VerifiedUncohorted)
        );
        assert_eq!(first.root_generation_for_scope_exact(), Err(()));
        revision.store(identity.address_revision, Ordering::Release);
        assert_eq!(
            first.root_generation_for_scope_exact(),
            Ok(PinnedProcRootGenerationV1::VerifiedUncohorted)
        );
        drop(second);
        assert!(first.release_exact().is_ok());
        prepare_release(pid, root).unwrap().commit_infallible();
    }

    #[test]
    fn scoped_ttbr0_projection_keeps_acquired_generation_without_selector_phase_reread() {
        let index = SLOTS - 21;
        let pid = super::super::encode_pid(index, 0x03df);
        let root = 0x7fdf_0000;
        let generation =
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                pid,
                root,
                37,
                u64::from(pid),
            )
            .unwrap();
        let owner =
            bind_cohort_registration_exact(prepare_registration(pid, root).unwrap(), generation)
                .unwrap_or_else(|_| panic!("actual cohort registration"))
                .finish_hidden_staging_infallible();
        let hidden = owner.pin_hidden_exact().unwrap();
        assert_eq!(hidden.root_generation_for_scope_exact(), Err(()));
        let identity = owner.planned_identity;
        // The common-selector publication/close is outside this fixture. The
        // real pin/mirror begins at a previously validated acquisition tuple.
        let acquired = ProcExecutionAddressIdentityPinV1 {
            inner: IDENTITIES
                .pin_exact(index, pid, root, identity.address_revision)
                .unwrap(),
            scope_root_generation: Some(PinnedProcRootGenerationV1::PublishedAtAcquisition(37)),
        };
        assert!(proc_execution_address_identity_for_pid(pid).is_none());
        assert_eq!(
            acquired.root_generation_for_scope_exact(),
            Ok(PinnedProcRootGenerationV1::PublishedAtAcquisition(37))
        );
        assert!(prepare_release(pid, root).is_none());
        for (cohort_root, root_generation) in
            [(root, 38), (root + 4096, 37), (0, 37), (root, 0), (0, 0)]
        {
            COHORT_IDENTITY_ROOT[index].store(cohort_root, Ordering::Release);
            COHORT_IDENTITY_ROOT_GENERATION[index].store(root_generation, Ordering::Release);
            assert_eq!(acquired.root_generation_for_scope_exact(), Err(()));
        }
        COHORT_IDENTITY_ROOT[index].store(root, Ordering::Release);
        COHORT_IDENTITY_ROOT_GENERATION[index].store(37, Ordering::Release);
        assert_eq!(
            acquired.root_generation_for_scope_exact(),
            Ok(PinnedProcRootGenerationV1::PublishedAtAcquisition(37))
        );
        drop(acquired);
        drop(hidden);
        drop(owner);
        assert!(IDENTITIES.observe(index).is_none());
    }

    #[test]
    fn actual_image_writer_rejects_pins_and_restores_current_old_revision() {
        let index = SLOTS - 12;
        let pid = super::super::encode_pid(index, 0x03f2);
        let old = crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
            pid,
            0x7ff2_0000,
            811,
            u64::from(pid),
        )
        .unwrap();
        let new = crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
            pid,
            0x7ff3_0000,
            812,
            u64::from(pid),
        )
        .unwrap();
        let mut owner =
            bind_cohort_registration_exact(prepare_registration(pid, old.root()).unwrap(), old)
                .unwrap_or_else(|_| panic!("actual registration"))
                .finish_hidden_staging_infallible();
        // Test seam begins at an already-retained domain. It does not mint a
        // common-selector predecessor authority or prove a hardware CAS.
        owner.phase = ProcExecutionAddressIdentityCohortPhaseV1::VisibleRetained;
        let published_revision = owner.planned_identity.address_revision;
        prepare_update(pid, old.root(), old.root())
            .unwrap()
            .commit_infallible();
        let (_, current_root, current_revision) = IDENTITIES.observe(index).unwrap();
        assert!(current_revision > published_revision);
        let current = ProcExecutionAddressIdentityV1 {
            pid,
            root: current_root,
            address_revision: current_revision,
        };
        let pin = IDENTITIES
            .pin_exact(index, pid, current.root, current.address_revision)
            .unwrap();
        let owner = owner
            .prepare_image_replacement_bound(old, new, Some(current))
            .err()
            .expect("active reader rejects writer");
        assert!(pin.revalidate());
        drop(pin);
        let foreign =
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                pid + 1,
                new.root(),
                813,
                u64::from(pid + 1),
            )
            .unwrap();
        let owner = owner
            .prepare_image_replacement_bound(old, foreign, Some(current))
            .err()
            .expect("foreign full PID");
        let mut prepared = owner
            .prepare_image_replacement_bound(old, new, Some(current))
            .unwrap_or_else(|_| panic!("actual exact writer"));
        assert!(
            IDENTITIES
                .pin_exact(index, pid, current.root, current.address_revision)
                .is_none()
        );
        prepared.materialize_hidden_infallible();
        assert_eq!(
            COHORT_IDENTITY_ROOT[index].load(Ordering::Acquire),
            new.root()
        );
        let mut owner = prepared.rollback_owner_before_selector();
        assert!(
            IDENTITIES
                .pin_exact(index, pid, current.root, current.address_revision)
                .is_none()
        );
        drop(prepared);
        assert!(
            IDENTITIES
                .pin_exact(index, pid, current.root, current.address_revision)
                .is_some()
        );
        assert_eq!(
            IDENTITIES.observe_exact(index, pid),
            Some((current.root, current.address_revision))
        );
        assert_eq!(owner.planned_identity, current);
        assert_eq!(
            COHORT_IDENTITY_ROOT_GENERATION[index].load(Ordering::Acquire),
            old.root_generation()
        );
        owner.phase = ProcExecutionAddressIdentityCohortPhaseV1::HiddenResident;
        drop(owner);
        assert!(IDENTITIES.observe(index).is_none());
    }

    #[test]
    fn cohort_identity_frontier_rejects_pre_cas_stale_and_duplicate_records() {
        let identity = ProcExecutionAddressIdentityV1 {
            pid: 0x0001_0fe4,
            root: 0x74_0000,
            address_revision: 41,
        };
        assert!(identity_observation_is_visible_with(
            identity,
            0,
            0,
            |_, _| false,
        ));
        assert!(!identity_observation_is_visible_with(
            identity,
            identity.root,
            43,
            |_, _| false,
        ));
        assert!(identity_observation_is_visible_with(
            identity,
            identity.root,
            43,
            |observed, root_generation| observed == identity && root_generation == 43,
        ));
        assert!(!identity_observation_is_visible_with(
            identity,
            identity.root + 0x1000,
            43,
            |_, _| true,
        ));
        assert!(!identity_observation_is_visible_with(
            identity,
            identity.root,
            43,
            |_, _| false, // stale/replaced or duplicate current full PID
        ));
    }

    #[test]
    fn cohort_identity_is_hidden_before_selector_and_drop_restores_empty_slot() {
        let index = SLOTS - 4;
        let pid = super::super::encode_pid(index, 0x03fb);
        let root = 0x7ffb_f000;
        let generation =
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                pid,
                root,
                17,
                u64::from(pid),
            )
            .expect("valid cohort identity");

        let writer = prepare_registration(pid, root).expect("empty cohort identity writer");
        let custody = bind_cohort_registration_exact(writer, generation)
            .unwrap_or_else(|_| panic!("bind exact cohort identity"));
        let custody = custody.finish_hidden_staging_infallible();
        assert!(IDENTITIES.observe_exact(index, pid).is_some());
        assert!(proc_execution_address_identity_for_pid(pid).is_none());
        drop(custody);
        assert!(IDENTITIES.observe(index).is_none());
        assert_eq!(COHORT_IDENTITY_ROOT[index].load(Ordering::Acquire), 0);
        assert_eq!(
            COHORT_IDENTITY_ROOT_GENERATION[index].load(Ordering::Acquire),
            0
        );
    }

    #[test]
    fn dropping_claimed_cohort_identity_is_mutation_zero() {
        let index = SLOTS - 5;
        let pid = super::super::encode_pid(index, 0x03fa);
        let root = 0x7ffa_f000;
        let generation =
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                pid,
                root,
                19,
                u64::from(pid),
            )
            .expect("valid cohort identity");

        let writer = prepare_registration(pid, root).expect("empty cohort identity writer");
        drop(
            bind_cohort_registration_exact(writer, generation)
                .unwrap_or_else(|_| panic!("bind exact cohort identity")),
        );
        assert!(IDENTITIES.observe(index).is_none());
        assert_eq!(COHORT_IDENTITY_ROOT[index].load(Ordering::Acquire), 0);
        assert_eq!(
            COHORT_IDENTITY_ROOT_GENERATION[index].load(Ordering::Acquire),
            0
        );
    }

    #[test]
    fn unleased_proc_identity_pins_revision_updates_and_release() {
        let index = SLOTS - 1;
        let pid = super::super::encode_pid(index, 0x03ff);
        let replacement_pid = super::super::encode_pid(index, 0x03fe);
        let root = 0x7fff_f000;

        prepare_registration(pid, root)
            .expect("dedicated identity slot must start empty")
            .commit_infallible();
        let first = proc_execution_address_identity_for_pid(pid).expect("published identity");
        let pin = pin_proc_execution_address_identity_exact(first).expect("exact reader pin");
        assert!(prepare_update(pid, root, root).is_none());
        assert!(prepare_release(pid, root).is_none());
        drop(pin);

        prepare_update(pid, root, root)
            .expect("same-root table update writer")
            .commit_infallible();
        let second = proc_execution_address_identity_for_pid(pid).expect("updated identity");
        assert_ne!(second.address_revision, first.address_revision);

        let aborted = prepare_update(pid, root, 0x7ffe_f000).expect("fallible mutation owner");
        assert_eq!(
            try_pin_proc_execution_address_identity_exact(second).err(),
            Some(ExactPinRefusal::WriterActive)
        );
        assert_eq!(
            try_pin_proc_execution_address_identity_exact(first).err(),
            Some(ExactPinRefusal::IdentityChanged)
        );
        drop(aborted);
        assert!(
            try_pin_proc_execution_address_identity_exact(second)
                .unwrap()
                .revalidate()
        );
        assert_eq!(proc_execution_address_identity_for_pid(pid), Some(second));

        prepare_release(pid, root)
            .expect("release writer")
            .commit_infallible();
        assert!(proc_execution_address_identity_for_pid(pid).is_none());
        assert!(pin_proc_execution_address_identity_exact(second).is_none());
        assert!(proc_execution_address_identity_for_pid(replacement_pid).is_none());
    }

    #[test]
    fn release_writer_upgrade_rejects_a_competing_exact_pin_without_a_gap() {
        let index = SLOTS - 2;
        let pid = super::super::encode_pid(index, 0x03fd);
        let root = 0x7ffd_f000;

        prepare_registration(pid, root)
            .expect("dedicated identity slot must start empty")
            .commit_infallible();
        let identity = proc_execution_address_identity_for_pid(pid).expect("published identity");
        let first = pin_proc_execution_address_identity_exact(identity).expect("first exact pin");
        let second =
            pin_proc_execution_address_identity_exact(identity).expect("competing exact pin");
        let first = match first.try_upgrade_to_release_writer() {
            Ok(_) => panic!("a competing reader must block the release writer"),
            Err(pin) => pin,
        };
        assert!(
            first.revalidate(),
            "failed upgrade must retain the exact pin"
        );
        assert!(prepare_release(pid, root).is_none());

        drop(second);
        let writer = match first.try_upgrade_to_release_writer() {
            Ok(writer) => writer,
            Err(_) => panic!("the sole exact pin must transfer directly to writer"),
        };
        assert!(pin_proc_execution_address_identity_exact(identity).is_none());
        assert!(prepare_release(pid, root).is_none());
        drop(writer);
        assert_eq!(proc_execution_address_identity_for_pid(pid), Some(identity));
        prepare_release(pid, root)
            .expect("dropping the uncommitted writer must preserve the identity")
            .commit_infallible();
    }
}
