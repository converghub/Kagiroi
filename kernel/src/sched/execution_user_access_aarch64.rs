// AArch64 production adapter for the architecture-neutral execution user-access gate.
//
// The generic mechanism is included privately so its implementation surface is not
// widened merely to connect architecture-owned topology, mapping, and fail-stop hooks.
include!("execution_user_access_core.rs");
include!("../memory/endpoint_mmio_admission.rs");

// Boot may register roots with IRQs enabled. Never let an interrupt wait
// for its own interrupted registry holder or half-initialized CPU claim.
// This local mask can nest inside the scheduler's existing exclusion.
#[cfg(not(test))]
struct AccessIrqGuard {
    saved: u64,
    _local: PhantomData<*mut ()>,
}

#[cfg(not(test))]
impl AccessIrqGuard {
    #[inline]
    fn mask() -> Self {
        let saved;
        unsafe {
            core::arch::asm!("mrs {saved}, daif", "msr daifset, #2",
                saved = out(reg) saved, options(nostack, preserves_flags));
        }
        Self {
            saved,
            _local: PhantomData,
        }
    }
}

#[cfg(not(test))]
impl Drop for AccessIrqGuard {
    #[inline]
    fn drop(&mut self) {
        if self.saved & (1 << 7) == 0 {
            unsafe {
                core::arch::asm!("msr daifclr, #2", options(nostack, preserves_flags));
            }
        }
    }
}

#[cfg(target_arch = "aarch64")]
type ProductionExecutionUserAccessCoreV1 = ExecutionUserAccessCoreV1<
    { crate::memory::mapping_lease::MAPPING_LEASE_MAX_ADDRESS_SPACES },
    { crate::arch::aarch64::cpu::MAX_CORE },
>;

#[cfg(target_arch = "aarch64")]
static PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1: ProductionExecutionUserAccessCoreV1 =
    ProductionExecutionUserAccessCoreV1::new();

/// The topology read guard is part of ActiveEL0 ownership, not merely dispatch
/// preflight. Existing CPU topology writers already fail with ReadersActive;
/// retaining this guard until exact exception entry prevents offline/online
/// ABA while a per-core user claim is executable.
#[cfg(target_arch = "aarch64")]
static PRODUCTION_EXECUTION_USER_ACTIVE_TOPOLOGY_V1: ExecutionUserActiveTopologySlotsV1<
    crate::arch::aarch64::cpu::OnlineTopologyReadGuardV1,
    { crate::arch::aarch64::cpu::MAX_CORE },
> = ExecutionUserActiveTopologySlotsV1::new();

/// Reversible gate registration paired with the MappingLease registry's
/// allocation-complete identity registration. An existing exact root is an
/// idempotent observation; a newly created slot is removed if the outer
/// MappingLease transaction is dropped before its infallible commit.
#[cfg(target_arch = "aarch64")]
#[must_use = "root registration must commit with MappingLease or roll back exactly"]
pub(crate) struct PreparedExecutionUserAccessRootRegistrationV1 {
    identity: ExecutionUserAccessRootIdentityV1,
    generation_identity:
        Option<crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1>,
    created: bool,
    armed: bool,
    _not_sync: PhantomData<core::cell::Cell<()>>,
}

#[cfg(target_arch = "aarch64")]
impl PreparedExecutionUserAccessRootRegistrationV1 {
    pub(crate) const fn generation_identity(
        &self,
    ) -> Option<crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1> {
        self.generation_identity
    }

    pub(crate) const fn root(&self) -> u64 {
        self.identity.root
    }

    pub(crate) const fn address_space_incarnation(&self) -> u64 {
        self.identity.address_space_incarnation
    }

    pub(crate) fn commit_infallible(mut self) {
        if self.generation_identity.is_some() {
            core::mem::forget(self);
            production_execution_user_access_fail_stop();
        }
        self.armed = false;
    }

    pub(crate) fn finish_runtime_handoff_infallible(
        mut self,
    ) -> PublishedExecutionUserAccessRootRegistrationV1 {
        let generation_identity = self
            .generation_identity
            .unwrap_or_else(|| production_execution_user_access_fail_stop());
        if !self.armed
            || !self.created
            || self.identity.root != generation_identity.root()
            || !execution_user_access_root_admission_is_current(
                self.identity,
                generation_identity.full_pid(),
            )
        {
            core::mem::forget(self);
            production_execution_user_access_fail_stop();
        }
        let registration = PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1
            .retain_cohort_registration_exact(
                self.identity,
                generation_identity.full_pid(),
                generation_identity.root_generation(),
            )
            .unwrap_or_else(|_| production_execution_user_access_fail_stop());
        self.armed = false;
        PublishedExecutionUserAccessRootRegistrationV1 {
            registration,
            generation_identity,
            armed: true,
            _not_sync: PhantomData,
        }
    }
}

#[cfg(target_arch = "aarch64")]
impl Drop for PreparedExecutionUserAccessRootRegistrationV1 {
    fn drop(&mut self) {
        if !self.armed || !self.created {
            return;
        }
        if PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1
            .unregister_abandoned_root(self.identity, core::hint::spin_loop)
            .is_err()
        {
            production_execution_user_access_fail_stop();
        }
        self.armed = false;
    }
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn prepare_execution_user_access_root_registration(
    root: u64,
    address_space_incarnation: u64,
) -> Result<PreparedExecutionUserAccessRootRegistrationV1, ()> {
    let (identity, created) = PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1
        .register_root_with_created(root, address_space_incarnation)
        .map_err(|_| ())?;
    Ok(PreparedExecutionUserAccessRootRegistrationV1 {
        identity,
        generation_identity: None,
        created,
        armed: true,
        _not_sync: PhantomData,
    })
}

static ADMITTED_SHARED_CLONES: [AdmittedCloneMember; crate::proc::MAX_ENVS] =
    [const { AdmittedCloneMember::new() }; crate::proc::MAX_ENVS];

pub(crate) fn retire_shared_clone_member(pid: u32) {
    ADMITTED_SHARED_CLONES[crate::proc::pid_index(pid)].retire(pid);
}

/// Preflight for the closed child of a kernel-captured clone. Preparing or
/// attaching its mapping does not allow it to run. Only commit_admitted can
/// publish the execution membership, using the non-forgeable lifecycle token.
pub(crate) struct SharedCloneRoot {
    capture: super::execution_clone_origin_core::ExecutionCloneCaptureV1,
    binding: Option<(u32, u64)>,
}

impl SharedCloneRoot {
    pub(crate) fn prepare(
        capture: super::execution_clone_origin_core::ExecutionCloneCaptureV1,
    ) -> Option<Self> {
        let gate = PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1
            .observe_root(
                capture.parent_root,
                capture.parent_address_space_incarnation,
            )
            .ok()?;
        let (_, binding) = PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1
            .observe_root_admission(gate)
            .ok()?;
        let owner = Self { capture, binding };
        owner
            .permits_attach(
                capture.child_pid,
                capture.parent_root,
                capture.parent_address_space_incarnation,
            )
            .then_some(owner)
    }

    pub(crate) fn permits_attach(&self, child: u32, root: u64, incarnation: u64) -> bool {
        let c = &self.capture;
        if child == 0
            || child == c.parent_pid
            || child != c.child_pid
            || root != c.parent_root
            || incarnation != c.parent_address_space_incarnation
        {
            return false;
        }
        if crate::memory::mapping_lease::execution_address_identity_for_pid(c.parent_pid)
            != Some((root, incarnation))
            || !crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(
                c.parent_pid,
            )
            .is_some_and(|id| id.root == root && id.address_revision == c.parent_address_revision)
        {
            return false;
        }
        PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1
            .observe_root(root, incarnation)
            .and_then(|gate| PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1.observe_root_admission(gate))
            .is_ok_and(|(gate, binding)| {
                binding == self.binding
                    && execution_user_access_cohort_admission_is_current(
                        gate,
                        c.parent_pid,
                        binding,
                    )
            })
    }

    /// A child that is still CREATING cannot present a committed membership.
    /// Only the same attachment, parent admission and retained child pin can
    /// authorize its final writer. Ordinary dispatch and copy stay closed.
    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(crate) fn prepare_closed_child_abort(
        &self,
        pin: &crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1,
        incarnation: u64,
    ) -> Result<PreparedExecutionUserAccessExclusiveV1, PrepareExecutionUserAccessExclusiveErrorV1>
    {
        let (child, root, revision) = (pin.pid(), pin.root(), pin.address_revision());
        prepare_quiescent_writer(child, root, incarnation, revision, |gate| {
            ADMITTED_SHARED_CLONES[crate::proc::pid_index(child)].permits_closed_abort(
                child,
                revision,
                self.capture.child_pid,
                self.binding,
                || {
                    gate.root == root
                        && gate.address_space_incarnation == incarnation
                        && pin.revalidate()
                        && self.permits_attach(child, root, incarnation)
                        && crate::memory::mapping_lease::execution_address_identity_for_pid(child)
                            == Some((root, incarnation))
                },
            )
        })
    }

    pub(crate) fn commit_admitted(
        self,
        admission: &super::execution_lifecycle::ExecutionLifecycleCloneAdmissionV1,
    ) {
        let child = admission.child_pid();
        let address = admission.child_address();
        if admission.parent_pid() != self.capture.parent_pid
            || child != self.capture.child_pid
            || address.root != self.capture.parent_root
            || address.address_space_incarnation != self.capture.parent_address_space_incarnation
            || address.address_revision == 0
        {
            production_execution_user_access_fail_stop();
        }
        if let Some(binding) = self.binding {
            ADMITTED_SHARED_CLONES[crate::proc::pid_index(child)].publish(
                child,
                address.address_revision,
                address.root,
                address.address_space_incarnation,
                binding,
            );
        }
    }
}

/// Runtime custody for one cohort-bound execution root.
///
/// The root slot is present before the selector CAS, but every reader,
/// exclusive owner, and EL0 return claim rejects it unless the same exact
/// generation is current in the common selector. After selector closure this
/// owner is the sole authority that may remove the binding.
#[cfg(target_arch = "aarch64")]
#[must_use = "published execution root custody must survive until selector-closed teardown"]
pub(crate) struct PublishedExecutionUserAccessRootRegistrationV1 {
    registration: ExecutionUserAccessCohortRegistrationV1,
    generation_identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    armed: bool,
    _not_sync: PhantomData<core::cell::Cell<()>>,
}

#[cfg(target_arch = "aarch64")]
impl PublishedExecutionUserAccessRootRegistrationV1 {
    pub(crate) const fn identity(
        &self,
    ) -> crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1 {
        self.generation_identity
    }

    /// Replacement retires this exact old registration while the same PID's
    /// new admission is live. The move-only permit comes from the actual
    /// predecessor selector CAS; it cannot target that successor's gate.
    pub(crate) fn begin_replaced_image_teardown_exact(
        mut self,
        permit: &crate::proc::unpublished_generation::RetiredExecutionImageV1,
    ) -> Result<(), ((), Self)> {
        if !self.armed
            || !permit.validates_old_tuple(self.generation_identity)
            || permit.successor().identity().root() == self.registration.registered.root
            || PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1
                .observe_cohort_registration_exact(self.registration)
                .is_err()
        {
            return Err(((), self));
        }
        if PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1
            .unregister_cohort_registration_exact(self.registration, core::hint::spin_loop)
            .is_err()
        {
            return Err(((), self));
        }
        self.armed = false;
        Ok(())
    }

    /// A refusal returns the branch that refused (held CODE: 1 disarmed,
    /// 2 foreign permit, 3 admission still published, 4 observe, 5
    /// unregister; DETAIL: the core error) for the caller's stop record,
    /// with the root's control word (STATUS), writer nonce (OWNER) and
    /// blocking claim slots (MASK) read once after the refusal.
    pub(crate) fn begin_selector_closed_teardown_exact(
        mut self,
        permit: &crate::proc::unpublished_generation::ExecutionGenerationRetirementPermitV1,
        exclusive: Option<&mut PreparedExecutionUserAccessExclusiveV1>,
    ) -> Result<(), (crate::stop::StopEvidenceV1, Self)> {
        let refusal = if !self.armed {
            Some((1, 0))
        } else if permit.identity() != self.generation_identity {
            Some((2, 0))
        } else if crate::proc::unpublished_generation::
            published_execution_generation_admission_for_pid_exact(
                self.generation_identity.full_pid(),
            )
            .is_some()
        {
            Some((3, 0))
        } else if let Err(error) = PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1
            .observe_cohort_registration_exact(self.registration)
        {
            Some((4, error.diagnostic_code()))
        } else {
            // Initial pair retirement has separate selector custody and no
            // scalar writer. A normal PID retirement consumes its writer.
            let result = match exclusive {
                Some(writer) => writer.retire_inner(Some(self.registration)),
                None => PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1
                    .unregister_cohort_registration_exact(self.registration, core::hint::spin_loop),
            };
            result.err().map(|error| (5, error.diagnostic_code()))
        };
        if let Some((branch, error)) = refusal {
            use crate::stop::held_key as k;
            let (control, writer_nonce, blocking) = PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1
                .unregister_refusal_observation(self.registration.registered);
            let evidence = crate::stop::StopEvidenceV1::new(
                crate::stop::ExecutionUserAccessStopReason::SelectorClosedTeardown,
            )
            .with(k::CODE, branch)
            .with(k::DETAIL, error)
            .with(k::PID, u64::from(self.generation_identity.full_pid()))
            .with(k::ROOT, self.registration.registered.root)
            .with(k::GENERATION, self.generation_identity.root_generation())
            .with(k::STATUS, control)
            .with(k::OWNER, writer_nonce)
            .with(k::MASK, blocking);
            return Err((evidence, self));
        }
        self.armed = false;
        Ok(())
    }
}

#[cfg(target_arch = "aarch64")]
impl Drop for PublishedExecutionUserAccessRootRegistrationV1 {
    fn drop(&mut self) {
        if self.armed {
            production_execution_user_access_fail_stop();
        }
    }
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn prepare_unpublished_execution_user_access_root_registration_exact(
    generation_identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    address_space_incarnation: u64,
) -> Result<PreparedExecutionUserAccessRootRegistrationV1, ()> {
    let (identity, created) = PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1
        .register_root_with_created_cohort(
            generation_identity.root(),
            address_space_incarnation,
            generation_identity.full_pid(),
            generation_identity.root_generation(),
        )
        .map_err(|_| ())?;
    if !created
        || PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1
            .root_cohort_binding(identity)
            .ok()
            .flatten()
            != Some((
                generation_identity.full_pid(),
                generation_identity.root_generation(),
            ))
    {
        if created {
            if PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1
                .unregister_abandoned_root(identity, core::hint::spin_loop)
                .is_err()
            {
                production_execution_user_access_fail_stop();
            }
        }
        return Err(());
    }
    Ok(PreparedExecutionUserAccessRootRegistrationV1 {
        identity,
        generation_identity: Some(generation_identity),
        created,
        armed: true,
        _not_sync: PhantomData,
    })
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn unregister_execution_user_access_root(
    root: u64,
    address_space_incarnation: u64,
) -> Result<(), ()> {
    let identity = PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1
        .observe_root(root, address_space_incarnation)
        .map_err(|_| ())?;
    if PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1
        .root_cohort_binding(identity)
        .map_err(|_| ())?
        .is_some()
    {
        return Err(());
    }
    PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1
        .unregister_root(identity)
        .map_err(|_| ())
}

#[cfg(target_arch = "aarch64")]
fn execution_user_access_root_admission_is_current(
    root_identity: ExecutionUserAccessRootIdentityV1,
    full_pid: u32,
) -> bool {
    PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1
        .observe_root_admission(root_identity)
        .is_ok_and(|(current, binding)| {
            execution_user_access_cohort_admission_is_current(current, full_pid, binding)
        })
}

#[cfg(target_arch = "aarch64")]
fn execution_user_access_cohort_admission_is_current(
    root_identity: ExecutionUserAccessRootIdentityV1,
    full_pid: u32,
    binding: Option<(u32, u64)>,
) -> bool {
    match binding {
        None => true,
        Some((cohort_full_pid, cohort_root_generation)) => {
            let subject_matches = cohort_full_pid == full_pid
                || admitted_clone_matches(
                    full_pid,
                    root_identity,
                    (cohort_full_pid, cohort_root_generation),
                );
            subject_matches
                && crate::proc::unpublished_generation::published_execution_generation_admission_for_pid_exact(cohort_full_pid)
                    .is_some_and(|admission| {
                        let identity = admission.identity();
                        identity.full_pid() == cohort_full_pid
                            && identity.root() == root_identity.root
                            && identity.root_generation() == cohort_root_generation
                    })
        }
    }
}

fn admitted_clone_matches(
    pid: u32,
    gate: ExecutionUserAccessRootIdentityV1,
    binding: (u32, u64),
) -> bool {
    let Some(subject) =
        crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(pid)
    else {
        return false;
    };
    subject.root == gate.root
        && crate::memory::mapping_lease::execution_address_identity_for_pid(pid)
            == Some((gate.root, gate.address_space_incarnation))
        && ADMITTED_SHARED_CLONES[crate::proc::pid_index(pid)].matches(
            pid,
            subject.address_revision,
            gate.root,
            gate.address_space_incarnation,
            binding,
        )
}

/// Read-side execution custody for a bounded kernel user-memory access.
///
/// The topology guard remains live until the exact per-core reader has been
/// returned. This is deliberately separate from `ActiveEL0`: exception entry
/// releases the executable claim before ordinary kernel usercopy begins.
#[cfg(target_arch = "aarch64")]
#[must_use = "kernel user-memory access must retain exact reader custody"]
pub(crate) struct PreparedExecutionUserAccessReaderV1 {
    inner: Option<
        ExecutionUserAccessReaderOwnerV1<
            'static,
            { crate::memory::mapping_lease::MAPPING_LEASE_MAX_ADDRESS_SPACES },
            { crate::arch::aarch64::cpu::MAX_CORE },
        >,
    >,
    // Declaration order and the explicit Drop agree: release the per-core
    // reader before allowing a topology writer to advance the incarnation.
    topology: Option<crate::arch::aarch64::cpu::OnlineTopologyReadGuardV1>,
}

#[cfg(target_arch = "aarch64")]
impl PreparedExecutionUserAccessReaderV1 {
    pub(crate) fn matches_exact(
        &self,
        full_pid: u32,
        root: u64,
        address_space_incarnation: u64,
        address_revision: u64,
    ) -> bool {
        self.inner.as_ref().is_some_and(|owner| {
            let identity = owner.identity();
            identity.full_pid == full_pid
                && identity.root == root
                && identity.address_space_incarnation == address_space_incarnation
                && identity.address_revision == address_revision
                && self.topology.as_ref().is_some_and(|topology| {
                    let (online_core_mask, topology_generation) = topology.snapshot();
                    identity.topology_generation == topology_generation
                        && identity.core < 64
                        && online_core_mask & (1u64 << identity.core) != 0
                })
        })
    }

    fn release_inner_infallible(&mut self) {
        let owner = self
            .inner
            .take()
            .unwrap_or_else(|| production_execution_user_access_fail_stop());
        let identity = owner.identity();
        let current_core = crate::arch::aarch64::cpu::current_core_id();
        let topology_matches = self.topology.as_ref().is_some_and(|topology| {
            let (online_core_mask, topology_generation) = topology.snapshot();
            identity.core == current_core
                && identity.core < 64
                && online_core_mask & (1u64 << identity.core) != 0
                && identity.topology_generation == topology_generation
        });
        if !topology_matches {
            core::mem::forget(owner);
            production_execution_user_access_fail_stop();
        }
        if let Err((_error, owner)) = owner.release_on_core(current_core) {
            core::mem::forget(owner);
            production_execution_user_access_fail_stop();
        }
        drop(
            self.topology
                .take()
                .unwrap_or_else(|| production_execution_user_access_fail_stop()),
        );
    }
}

#[cfg(target_arch = "aarch64")]
impl Drop for PreparedExecutionUserAccessReaderV1 {
    fn drop(&mut self) {
        if self.inner.is_none() && self.topology.is_none() {
            return;
        }
        self.release_inner_infallible();
    }
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn prepare_execution_user_access_reader(
    full_pid: u32,
    root: u64,
    address_space_incarnation: u64,
    address_revision: u64,
) -> Result<PreparedExecutionUserAccessReaderV1, ()> {
    prepare_execution_user_access_reader_detailed(
        full_pid,
        root,
        address_space_incarnation,
        address_revision,
    )
    .map_err(|_| ())
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn prepare_execution_user_access_reader_detailed(
    full_pid: u32,
    root: u64,
    address_space_incarnation: u64,
    address_revision: u64,
) -> Result<PreparedExecutionUserAccessReaderV1, ExecutionUserAccessReaderFailureV1> {
    let root_identity = PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1
        .observe_root(root, address_space_incarnation)
        .map_err(ExecutionUserAccessReaderFailureV1)?;
    let topology = crate::arch::aarch64::cpu::acquire_online_topology_read_guard();
    let (online_core_mask, topology_generation) = topology.snapshot();
    let core = crate::arch::aarch64::cpu::current_core_id();
    let owner = PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1
        .try_acquire_reader_with_admission(
            root_identity,
            full_pid,
            address_revision,
            core,
            online_core_mask,
            topology_generation,
            |current, binding| {
                execution_user_access_cohort_admission_is_current(current, full_pid, binding)
            },
        )
        .map_err(ExecutionUserAccessReaderFailureV1)?;
    let prepared = PreparedExecutionUserAccessReaderV1 {
        inner: Some(owner),
        topology: Some(topology),
    };
    Ok(prepared)
}

/// Lock-free caller prefix only. Do not use while retaining a MappingLease,
/// Proc pin, waitset writer, capability table or resource-local lock. The
/// shared core waits for an observed exact writer, never for arbitrary Busy.
/// Clone's outputs are the sole fresh-pin exception: the caller borrows
/// a still-CREATING publication owner whose identity cannot be revoked, and
/// whose pin is not needed by a shared root's mapping writer to complete.
#[cfg(target_arch = "aarch64")]
pub(crate) fn prepare_execution_user_access_quiescent_reader(
    full_pid: u32,
    root: u64,
    address_space_incarnation: u64,
    address_revision: u64,
) -> Result<PreparedExecutionUserAccessReaderV1, ExecutionUserAccessReaderFailureV1> {
    let root_identity = PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1
        .observe_root(root, address_space_incarnation)
        .map_err(ExecutionUserAccessReaderFailureV1)?;
    let topology = crate::arch::aarch64::cpu::acquire_online_topology_read_guard();
    let (online_core_mask, topology_generation) = topology.snapshot();
    let core = crate::arch::aarch64::cpu::current_core_id();
    let owner = PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1
        .acquire_reader_after_exact_writer(
            root_identity,
            full_pid,
            address_revision,
            core,
            online_core_mask,
            topology_generation,
            |current, binding| {
                execution_user_access_cohort_admission_is_current(current, full_pid, binding)
            },
            core::hint::spin_loop,
        )
        .map_err(ExecutionUserAccessReaderFailureV1)?;
    Ok(PreparedExecutionUserAccessReaderV1 {
        inner: Some(owner),
        topology: Some(topology),
    })
}

/// Reversible root-wide writer exclusion. The topology reader and exact
/// writer nonce are one move-only owner; ordinary Drop rolls the writer back,
/// while irreversible MappingLease loss explicitly quarantines it.
#[cfg(target_arch = "aarch64")]
#[must_use = "exclusive user-access custody must release or quarantine exactly"]
pub(crate) struct PreparedExecutionUserAccessExclusiveV1 {
    inner: Option<ProductionWriter>,
    topology: Option<crate::arch::aarch64::cpu::OnlineTopologyReadGuardV1>,
}

#[cfg(target_arch = "aarch64")]
type ProductionWriter = ExecutionUserAccessWriterOwnerV1<
    'static,
    { crate::memory::mapping_lease::MAPPING_LEASE_MAX_ADDRESS_SPACES },
    { crate::arch::aarch64::cpu::MAX_CORE },
>;

#[cfg(target_arch = "aarch64")]
impl PreparedExecutionUserAccessExclusiveV1 {
    pub(crate) fn matches_exact(
        &self,
        full_pid: u32,
        root: u64,
        address_space_incarnation: u64,
        address_revision: u64,
    ) -> bool {
        self.inner.as_ref().is_some_and(|owner| {
            let identity = owner.root_identity();
            owner.full_pid() == full_pid
                && identity.root == root
                && identity.address_space_incarnation == address_space_incarnation
                && owner.address_revision() == address_revision
                && self.topology.as_ref().is_some_and(|topology| {
                    let (online_core_mask, topology_generation) = topology.snapshot();
                    owner.owner_core < 64
                        && online_core_mask & (1u64 << owner.owner_core) != 0
                        && owner.topology_generation == topology_generation
                })
        })
    }

    pub(crate) fn matches_pid_root(&self, full_pid: u32, root: u64) -> bool {
        self.inner
            .as_ref()
            .is_some_and(|owner| owner.full_pid() == full_pid && owner.root_identity().root == root)
    }

    pub(crate) fn matches_incarnation(&self, incarnation: u64) -> bool {
        self.inner
            .as_ref()
            .is_some_and(|owner| owner.root_identity().address_space_incarnation == incarnation)
    }

    fn take_current_writer(&mut self) -> (ProductionWriter, usize) {
        let owner = self
            .inner
            .take()
            .unwrap_or_else(|| production_execution_user_access_fail_stop());
        let current_core = crate::arch::aarch64::cpu::current_core_id();
        let topology_matches = self.topology.as_ref().is_some_and(|topology| {
            let (online_core_mask, topology_generation) = topology.snapshot();
            owner.owner_core == current_core
                && owner.owner_core < 64
                && online_core_mask & (1u64 << owner.owner_core) != 0
                && owner.topology_generation == topology_generation
        });
        if !topology_matches {
            core::mem::forget(owner);
            production_execution_user_access_fail_stop();
        }
        (owner, current_core)
    }

    fn retire_inner(
        &mut self,
        registration: Option<ExecutionUserAccessCohortRegistrationV1>,
    ) -> Result<(), ExecutionUserAccessErrorV1> {
        let (owner, current) = self.take_current_writer();
        if let Err((error, owner)) =
            owner.retire_on_core(current, registration, core::hint::spin_loop, || {})
        {
            // The caller records the invariant loss and stops. Ordinary Drop
            // must never reopen this root after memory reclamation.
            self.inner = Some(owner);
            return Err(error);
        }
        drop(self.topology.take());
        Ok(())
    }

    pub(crate) fn retire_unbound_infallible(mut self) {
        if let Err(error) = self.retire_inner(None) {
            use crate::stop::held_key as k;
            let writer = self
                .inner
                .as_ref()
                .unwrap_or_else(|| production_execution_user_access_fail_stop());
            let identity = writer.root_identity();
            let (control, nonce, blocking) = writer.core.unregister_refusal_observation(identity);
            crate::stop::StopEvidenceV1::new(
                crate::stop::ExecutionUserAccessStopReason::UnboundRootTeardown,
            )
            .with(k::DETAIL, error.diagnostic_code())
            .with(k::PID, u64::from(writer.full_pid()))
            .with(k::ROOT, identity.root)
            .with(k::GENERATION, identity.address_space_incarnation)
            .with(k::GATE_GENERATION, identity.gate_generation)
            .with(k::STATUS, control)
            .with(k::OWNER, nonce)
            .with(k::MASK, blocking)
            .stop(abi::stop_record::StopClass::Invariant);
        }
    }

    fn release_inner_infallible(&mut self) {
        let (owner, current_core) = self.take_current_writer();
        if let Err((_error, owner)) = owner.release_on_core(current_core) {
            core::mem::forget(owner);
            production_execution_user_access_fail_stop();
        }
        drop(
            self.topology
                .take()
                .unwrap_or_else(|| production_execution_user_access_fail_stop()),
        );
    }

    pub(crate) fn release_infallible(mut self) {
        self.release_inner_infallible();
    }

    pub(crate) fn quarantine_and_fail_stop(mut self) -> ! {
        let owner = self
            .inner
            .take()
            .unwrap_or_else(|| production_execution_user_access_fail_stop());
        owner.quarantine_infallible();
        drop(
            self.topology
                .take()
                .unwrap_or_else(|| production_execution_user_access_fail_stop()),
        );
        production_execution_user_access_fail_stop()
    }
}

#[cfg(target_arch = "aarch64")]
impl Drop for PreparedExecutionUserAccessExclusiveV1 {
    fn drop(&mut self) {
        if self.inner.is_none() && self.topology.is_none() {
            return;
        }
        self.release_inner_infallible();
    }
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn prepare_execution_user_access_exclusive(
    full_pid: u32,
    root: u64,
    address_space_incarnation: u64,
    address_revision: u64,
) -> Result<PreparedExecutionUserAccessExclusiveV1, PrepareExecutionUserAccessExclusiveErrorV1> {
    let root_identity = PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1
        .observe_root(root, address_space_incarnation)
        .map_err(|_| PrepareExecutionUserAccessExclusiveErrorV1::Busy)?;
    if !execution_user_access_root_admission_is_current(root_identity, full_pid) {
        return Err(PrepareExecutionUserAccessExclusiveErrorV1::AdmissionUnavailable);
    }
    let topology = crate::arch::aarch64::cpu::acquire_online_topology_read_guard();
    let (online_core_mask, topology_generation) = topology.snapshot();
    let core = crate::arch::aarch64::cpu::current_core_id();
    let owner = PrepareExecutionUserAccessExclusiveErrorV1::from_writer_attempt(
        PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1.try_acquire_writer(
            root_identity,
            full_pid,
            address_revision,
            core,
            online_core_mask,
            topology_generation,
        ),
    )?;
    let prepared = PreparedExecutionUserAccessExclusiveV1 {
        inner: Some(owner),
        topology: Some(topology),
    };
    if !execution_user_access_root_admission_is_current(root_identity, full_pid) {
        drop(prepared);
        return Err(PrepareExecutionUserAccessExclusiveErrorV1::AdmissionUnavailable);
    }
    Ok(prepared)
}

/// Explicit synchronous mutation entry, before Mapping/Cap/ProcMem/RunQueue
/// custody. It drains counted readers through actual peer exception entries
/// and finite kernel copies. This is not a general Busy retry or usercopy API;
/// its only usercopy entry is the calling thread's own `ExactWriter` prefault.
/// Progress requires those real safe points; no wall-time bound is asserted.
#[cfg(target_arch = "aarch64")]
pub(crate) fn prepare_execution_user_access_quiescent_exclusive(
    full_pid: u32,
    root: u64,
    address_space_incarnation: u64,
    address_revision: u64,
) -> Result<PreparedExecutionUserAccessExclusiveV1, PrepareExecutionUserAccessExclusiveErrorV1> {
    prepare_quiescent_writer(
        full_pid,
        root,
        address_space_incarnation,
        address_revision,
        |gate| execution_user_access_root_admission_is_current(gate, full_pid),
    )
}

#[cfg(target_arch = "aarch64")]
fn prepare_quiescent_writer(
    full_pid: u32,
    root: u64,
    address_space_incarnation: u64,
    address_revision: u64,
    admitted: impl Fn(ExecutionUserAccessRootIdentityV1) -> bool,
) -> Result<PreparedExecutionUserAccessExclusiveV1, PrepareExecutionUserAccessExclusiveErrorV1> {
    let mut observation = crate::proc::image_replacement_observer::timing::mutation_attempt();
    let mut root_identity = PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1
        .observe_root(root, address_space_incarnation)
        .map_err(|_| PrepareExecutionUserAccessExclusiveErrorV1::Busy)?;
    let topology = crate::arch::aarch64::cpu::acquire_online_topology_read_guard();
    let (online, topology_generation) = topology.snapshot();
    let core = crate::arch::aarch64::cpu::current_core_id();
    loop {
        if !admitted(root_identity) {
            return Err(PrepareExecutionUserAccessExclusiveErrorV1::Busy);
        }
        match PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1.try_begin_pending_writer(
            root_identity,
            full_pid,
            address_revision,
            core,
            online,
            topology_generation,
        ) {
            Ok(mut pending) => {
                let identity = pending.identity();
                let readers = pending.core.roots[pending.root_slot]
                    .control
                    .load(Ordering::Acquire)
                    & READER_MASK;
                observation.pending_started(
                    abi::image_replacement_timing::MutationWriterIdentity {
                        core: identity.core as u64,
                        full_pid: identity.full_pid,
                        root: identity.root,
                        incarnation: identity.address_space_incarnation,
                        address_revision: identity.address_revision,
                        gate_generation: identity.gate_generation,
                        nonce: identity.claim_nonce,
                        topology_generation: identity.topology_generation,
                    },
                    readers,
                );
                if !admitted(root_identity) {
                    match pending.cancel_on_core(core) {
                        Ok(_) => observation.cancelled(),
                        Err((_error, owner)) => {
                            owner.quarantine_infallible();
                            observation.quarantined();
                            drop(observation);
                            production_execution_user_access_fail_stop();
                        }
                    }
                    return Err(PrepareExecutionUserAccessExclusiveErrorV1::Busy);
                }
                // Short kernel copies usually finish without an interrupt.
                // For a sustained wait, request one exception entry from
                // each matching EL0 peer instead of waiting for its timer.
                let mut polls_before_kick = 32u8;
                loop {
                    match pending.try_promote_on_core(core) {
                        Ok(ExecutionUserAccessPendingPollV1::Pending { readers }) => {
                            observation.poll(readers);
                            if polls_before_kick != 0 {
                                polls_before_kick -= 1;
                                if polls_before_kick == 0 {
                                    crate::arch::aarch64::raise_execution_kick(
                                        pending.active_el0_peer_mask(online),
                                    );
                                }
                            }
                            core::hint::spin_loop();
                        }
                        Ok(ExecutionUserAccessPendingPollV1::Acquired(owner)) => {
                            observation.promoted();
                            let prepared = PreparedExecutionUserAccessExclusiveV1 {
                                inner: Some(owner),
                                topology: Some(topology),
                            };
                            if !admitted(root_identity) {
                                drop(prepared);
                                return Err(PrepareExecutionUserAccessExclusiveErrorV1::Busy);
                            }
                            return Ok(prepared);
                        }
                        Err(_) => {
                            pending.quarantine_infallible();
                            observation.quarantined();
                            drop(observation);
                            production_execution_user_access_fail_stop();
                        }
                    }
                }
            }
            Err(
                ExecutionUserAccessErrorV1::GateClosed
                | ExecutionUserAccessErrorV1::StaleRootGeneration,
            ) => {
                match PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1
                    .observe_return_admission_gate(root_identity)
                    .map_err(|_| PrepareExecutionUserAccessExclusiveErrorV1::Busy)?
                {
                    ExecutionUserReturnAdmissionGateObservationV1::ExactOpen(refreshed) => {
                        root_identity = refreshed;
                    }
                    ExecutionUserReturnAdmissionGateObservationV1::WriterActive(writer) => {
                        observation.other_writer_deferred();
                        loop {
                            match writer
                                .poll_exact_open()
                                .map_err(|_| PrepareExecutionUserAccessExclusiveErrorV1::Busy)?
                            {
                                ExecutionUserReturnAdmissionDeferredPollV1::WriterActive => {
                                    core::hint::spin_loop()
                                }
                                ExecutionUserReturnAdmissionDeferredPollV1::ExactOpen {
                                    refreshed_root,
                                } => {
                                    root_identity = refreshed_root;
                                    break;
                                }
                            }
                        }
                    }
                }
            }
            Err(
                ExecutionUserAccessErrorV1::ExactOwnerLost
                | ExecutionUserAccessErrorV1::Quarantined,
            ) => {
                // No retry or normal return after an unaccounted core claim or
                // foreign nonce. In particular, stale-prefix cleanup must not
                // clear a successor's custody to make a Busy result disappear.
                drop(observation);
                production_execution_user_access_fail_stop();
            }
            Err(_) => return Err(PrepareExecutionUserAccessExclusiveErrorV1::Busy),
        }
    }
}

/// One topology owner and one real-core claim for two exact root writers.
#[cfg(target_arch = "aarch64")]
#[must_use = "the complete pair must retain execution exclusion through mutation"]
pub(crate) struct PreparedExecutionUserAccessExclusivePairV1 {
    inner: Option<
        ExecutionUserAccessWriterPairOwnerV1<
            'static,
            { crate::memory::mapping_lease::MAPPING_LEASE_MAX_ADDRESS_SPACES },
            { crate::arch::aarch64::cpu::MAX_CORE },
        >,
    >,
    topology: Option<crate::arch::aarch64::cpu::OnlineTopologyReadGuardV1>,
}

#[cfg(target_arch = "aarch64")]
impl PreparedExecutionUserAccessExclusivePairV1 {
    pub(crate) fn matches_exact(
        &self,
        pid: u32,
        root: u64,
        incarnation: u64,
        revision: u64,
    ) -> bool {
        self.inner.as_ref().is_some_and(|owner| {
            owner.matches_exact(pid, root, incarnation, revision)
                && self.topology.as_ref().is_some_and(|topology| {
                    let (online, generation) = topology.snapshot();
                    owner.owner_core < 64
                        && online & (1 << owner.owner_core) != 0
                        && generation == owner.topology_generation
                })
        })
    }

    fn release_inner_infallible(&mut self) {
        let owner = self
            .inner
            .take()
            .unwrap_or_else(|| production_execution_user_access_fail_stop());
        let core = crate::arch::aarch64::cpu::current_core_id();
        if !self.topology.as_ref().is_some_and(|guard| {
            let (online, generation) = guard.snapshot();
            owner.owner_core == core
                && core < 64
                && online & (1 << core) != 0
                && owner.topology_generation == generation
        }) {
            core::mem::forget(owner);
            production_execution_user_access_fail_stop();
        }
        if let Err((_error, owner)) = owner.release_on_core(core) {
            core::mem::forget(owner);
            production_execution_user_access_fail_stop();
        }
        drop(
            self.topology
                .take()
                .unwrap_or_else(|| production_execution_user_access_fail_stop()),
        );
    }
}

#[cfg(target_arch = "aarch64")]
impl Drop for PreparedExecutionUserAccessExclusivePairV1 {
    fn drop(&mut self) {
        if self.inner.is_some() || self.topology.is_some() {
            self.release_inner_infallible();
        }
    }
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn prepare_execution_user_access_quiescent_exclusive_pair(
    requests: [(u32, u64, u64, u64); 2],
) -> Result<PreparedExecutionUserAccessExclusivePairV1, PrepareExecutionUserAccessExclusiveErrorV1>
{
    let topology = crate::arch::aarch64::cpu::acquire_online_topology_read_guard();
    let (online, generation) = topology.snapshot();
    let core = crate::arch::aarch64::cpu::current_core_id();
    loop {
        let observed = requests.map(|(pid, root, incarnation, revision)| {
            PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1
                .observe_root(root, incarnation)
                .map(|identity| (identity, pid, revision))
                .map_err(|_| PrepareExecutionUserAccessExclusiveErrorV1::Busy)
        });
        let [first, second] = observed;
        let roots = [first?, second?];
        if roots
            .iter()
            .any(|(root, pid, _)| !execution_user_access_root_admission_is_current(*root, *pid))
        {
            return Err(PrepareExecutionUserAccessExclusiveErrorV1::Busy);
        }
        match PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1.try_acquire_quiescent_writer_pair(
            roots,
            core,
            online,
            generation,
            |_| core::hint::spin_loop(),
        ) {
            Ok(owner) => {
                let prepared = PreparedExecutionUserAccessExclusivePairV1 {
                    inner: Some(owner),
                    topology: Some(topology),
                };
                if roots.iter().any(|(root, pid, _)| {
                    !execution_user_access_root_admission_is_current(*root, *pid)
                }) {
                    drop(prepared);
                    return Err(PrepareExecutionUserAccessExclusiveErrorV1::Busy);
                }
                return Ok(prepared);
            }
            Err((
                ExecutionUserAccessErrorV1::GateClosed
                | ExecutionUserAccessErrorV1::StaleRootGeneration,
                Some(root),
            )) => {
                // The core has released every batch member and the real CPU
                // claim. Only a coherent exact writer may explain this wait.
                match PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1
                    .observe_return_admission_gate(root)
                    .map_err(|_| PrepareExecutionUserAccessExclusiveErrorV1::Busy)?
                {
                    ExecutionUserReturnAdmissionGateObservationV1::ExactOpen(_) => {}
                    ExecutionUserReturnAdmissionGateObservationV1::WriterActive(writer) => loop {
                        match writer
                            .poll_exact_open()
                            .map_err(|_| PrepareExecutionUserAccessExclusiveErrorV1::Busy)?
                        {
                            ExecutionUserReturnAdmissionDeferredPollV1::WriterActive => {
                                core::hint::spin_loop()
                            }
                            ExecutionUserReturnAdmissionDeferredPollV1::ExactOpen { .. } => break,
                        }
                    },
                }
            }
            // No claim was created. An intervening exact generation advance
            // requires a fresh observe/admission check, not a guessed owner.
            Err((ExecutionUserAccessErrorV1::StaleRootGeneration, None)) => {}
            Err((
                ExecutionUserAccessErrorV1::ExactOwnerLost
                | ExecutionUserAccessErrorV1::Quarantined,
                _,
            )) => production_execution_user_access_fail_stop(),
            Err(_) => return Err(PrepareExecutionUserAccessExclusiveErrorV1::Busy),
        }
    }
}

/// Architecture-owned reservation that spans selected-dispatch validation and
/// its TTBR/current-PID frontier. Drop is an exact pre-frontier rollback.
#[cfg(target_arch = "aarch64")]
pub(crate) type ProductionExecutionUserReturnAdmissionDeferredV1 =
    ExecutionUserReturnAdmissionDeferredV1<
        'static,
        { crate::memory::mapping_lease::MAPPING_LEASE_MAX_ADDRESS_SPACES },
        { crate::arch::aarch64::cpu::MAX_CORE },
    >;

#[cfg(target_arch = "aarch64")]
pub(crate) enum PrepareExecutionUserReturnClaimErrorV1 {
    ReturnAdmissionDeferred {
        reason: ExecutionUserReturnAdmissionDeferredReasonV1,
        writer: ProductionExecutionUserReturnAdmissionDeferredV1,
    },
    Rejected(crate::stop::StopEvidenceV1),
}

#[cfg(target_arch = "aarch64")]
impl PrepareExecutionUserReturnClaimErrorV1 {
    /// Waits only on the typed exact-writer state. There is deliberately no
    /// timeout, success fallback, scheduler nudge, or policy decision here.
    pub(crate) fn wait_until_exact_writer_open(self) -> Result<(), crate::stop::StopEvidenceV1> {
        let writer = match self {
            Self::Rejected(record) => return Err(record),
            Self::ReturnAdmissionDeferred {
                reason: ExecutionUserReturnAdmissionDeferredReasonV1::WriterActive,
                writer,
            } => writer,
        };
        loop {
            match writer.poll_exact_open().map_err(|error| {
                use crate::stop::held_key as k;
                let i = writer.writer;
                crate::stop::StopEvidenceV1::new(
                    crate::stop::ExecutionUserAccessStopReason::ReturnDeferred,
                )
                .with(k::CODE, error.diagnostic_code())
                .with(k::PID, u64::from(i.full_pid))
                .with(k::ROOT, i.root)
                .with(k::INCARNATION, i.address_space_incarnation)
                .with(k::REVISION, i.address_revision)
                .with(k::GATE_GENERATION, i.gate_generation)
                .with(k::NONCE, i.claim_nonce)
                .with(k::WRITER_CORE, i.core as u64)
            })? {
                ExecutionUserReturnAdmissionDeferredPollV1::WriterActive => core::hint::spin_loop(),
                ExecutionUserReturnAdmissionDeferredPollV1::ExactOpen { .. } => return Ok(()),
            }
        }
    }
}

#[cfg(target_arch = "aarch64")]
#[must_use = "return claim must publish ActiveEL0 or roll back before the frontier"]
pub(crate) struct PreparedExecutionUserReturnClaimV1 {
    inner: Option<
        ExecutionUserAccessReturnReservationOwnerV1<
            'static,
            { crate::memory::mapping_lease::MAPPING_LEASE_MAX_ADDRESS_SPACES },
            { crate::arch::aarch64::cpu::MAX_CORE },
        >,
    >,
    // Declaration order is intentional: a dropped reservation rolls its
    // reader back before releasing topology-writer exclusion.
    topology: Option<crate::arch::aarch64::cpu::OnlineTopologyReadGuardV1>,
}

#[cfg(target_arch = "aarch64")]
impl PreparedExecutionUserReturnClaimV1 {
    pub(crate) fn publish_active_infallible(mut self) {
        let topology = self
            .topology
            .take()
            .unwrap_or_else(|| production_execution_user_access_fail_stop());
        let (online_core_mask, topology_generation) = topology.snapshot();
        let owner = self
            .inner
            .take()
            .unwrap_or_else(|| production_execution_user_access_fail_stop());
        let admission = owner.admission_is_current_with(|current, binding| {
            execution_user_access_cohort_admission_is_current(
                current,
                owner.identity.full_pid,
                binding,
            )
        });
        if admission != Ok(true) {
            use crate::stop::{held, held_key as k};
            let i = owner.identity;
            core::mem::forget(owner);
            crate::stop::kernel_stop(
                abi::stop_record::StopClass::Invariant,
                crate::stop::ExecutionUserAccessStopReason::ReturnPublishAdmission,
                &[
                    held(
                        k::CODE,
                        admission
                            .err()
                            .map_or(1, ExecutionUserAccessErrorV1::diagnostic_code),
                    ),
                    held(k::PID, u64::from(i.full_pid)),
                    held(k::ROOT, i.root),
                    held(k::INCARNATION, i.address_space_incarnation),
                    held(k::REVISION, i.address_revision),
                    held(k::GATE_GENERATION, i.gate_generation),
                    held(k::NONCE, i.claim_nonce),
                    held(k::TOPOLOGY, i.topology_generation),
                ],
            );
        }
        let current_core = crate::arch::aarch64::cpu::current_core_id();
        let claim_nonce = owner.identity.claim_nonce;
        if PRODUCTION_EXECUTION_USER_ACTIVE_TOPOLOGY_V1
            .install_active(current_core, claim_nonce, topology)
            .is_err()
        {
            use crate::stop::{held, held_key as k};
            let i = owner.identity;
            crate::stop::kernel_stop(
                abi::stop_record::StopClass::Invariant,
                crate::stop::ExecutionUserAccessStopReason::ReturnTopology,
                &[
                    held(k::PID, u64::from(i.full_pid)),
                    held(k::ROOT, i.root),
                    held(k::INCARNATION, i.address_space_incarnation),
                    held(k::REVISION, i.address_revision),
                    held(k::GATE_GENERATION, i.gate_generation),
                    held(k::NONCE, i.claim_nonce),
                    held(k::TOPOLOGY, i.topology_generation),
                    held(k::CORE, current_core as u64),
                ],
            );
        }
        owner.publish_active_on_core_infallible(
            current_core,
            online_core_mask,
            topology_generation,
        );
    }
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn prepare_execution_user_return_claim(
    full_pid: u32,
    root: u64,
    address_space_incarnation: u64,
    address_revision: u64,
) -> Result<PreparedExecutionUserReturnClaimV1, PrepareExecutionUserReturnClaimErrorV1> {
    let refusal = |reason, error: ExecutionUserAccessErrorV1| {
        use crate::stop::held_key as k;
        PrepareExecutionUserReturnClaimErrorV1::Rejected(
            crate::stop::StopEvidenceV1::new(reason)
                .with(k::CODE, error.diagnostic_code())
                .with(k::PID, u64::from(full_pid))
                .with(k::ROOT, root)
                .with(k::INCARNATION, address_space_incarnation)
                .with(k::REVISION, address_revision),
        )
    };
    let root_identity = PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1
        .observe_root(root, address_space_incarnation)
        .map_err(|error| {
            refusal(
                crate::stop::ExecutionUserAccessStopReason::ReturnRoot,
                error,
            )
        })?;
    let topology = crate::arch::aarch64::cpu::acquire_online_topology_read_guard();
    let (online_core_mask, topology_generation) = topology.snapshot();
    let core = crate::arch::aarch64::cpu::current_core_id();
    match PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1
        .try_reserve_return_with_admission(
            root_identity,
            full_pid,
            address_revision,
            core,
            online_core_mask,
            topology_generation,
            |current, binding| {
                execution_user_access_cohort_admission_is_current(current, full_pid, binding)
            },
        )
        .map_err(|error| {
            refusal(
                crate::stop::ExecutionUserAccessStopReason::ReturnReserve,
                error,
            )
        })? {
        ExecutionUserReturnAdmissionAttemptV1::Ready(owner) => {
            let prepared = PreparedExecutionUserReturnClaimV1 {
                inner: Some(owner),
                topology: Some(topology),
            };
            Ok(prepared)
        }
        ExecutionUserReturnAdmissionAttemptV1::ReturnAdmissionDeferred { reason, writer } => {
            drop(topology);
            Err(PrepareExecutionUserReturnClaimErrorV1::ReturnAdmissionDeferred { reason, writer })
        }
    }
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn execution_user_return_claim_is_active_exact(
    full_pid: u32,
    root: u64,
    address_space_incarnation: u64,
    address_revision: u64,
) -> bool {
    let core = crate::arch::aarch64::cpu::current_core_id();
    PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1
        .active_return_nonce_with_admission(
            full_pid,
            root,
            address_space_incarnation,
            address_revision,
            core,
            |current, binding| {
                execution_user_access_cohort_admission_is_current(current, full_pid, binding)
            },
        )
        .ok()
        .flatten()
        .is_some_and(|nonce| {
            PRODUCTION_EXECUTION_USER_ACTIVE_TOPOLOGY_V1.is_active_exact(core, nonce)
        })
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn release_execution_user_return_claim_on_entry(
    full_pid: u32,
    root: u64,
    address_space_incarnation: u64,
    address_revision: u64,
) -> Result<Option<()>, u64> {
    let core = crate::arch::aarch64::cpu::current_core_id();
    // A dispatch cancelled before ERET need not have reached publication.
    // Only a completely empty local slot may report absence. A real EL0
    // entry requires a positive release receipt even in this case.
    if PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1.core_slot_is_empty(core)
        && PRODUCTION_EXECUTION_USER_ACTIVE_TOPOLOGY_V1.is_empty_on_core(core)
    {
        return Ok(None);
    }
    let nonce = PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1
        .active_return_nonce_with_admission(
            full_pid,
            root,
            address_space_incarnation,
            address_revision,
            core,
            |current, binding| {
                execution_user_access_cohort_admission_is_current(current, full_pid, binding)
            },
        )
        .map_err(ExecutionUserAccessErrorV1::diagnostic_code)?
        .ok_or(13u64)?;
    if !PRODUCTION_EXECUTION_USER_ACTIVE_TOPOLOGY_V1.is_active_exact(core, nonce) {
        return Err(13);
    }
    PRODUCTION_EXECUTION_USER_ACCESS_CORE_V1
        .release_active_return_on_entry(
            full_pid,
            root,
            address_space_incarnation,
            address_revision,
            core,
            nonce,
        )
        .map_err(ExecutionUserAccessErrorV1::diagnostic_code)?;
    let topology = PRODUCTION_EXECUTION_USER_ACTIVE_TOPOLOGY_V1
        .release_exact(core, nonce)
        .map_err(|_| 16u64)?;
    drop(topology);
    Ok(Some(()))
}

#[cfg(target_arch = "aarch64")]
#[track_caller]
fn production_execution_user_access_fail_stop() -> ! {
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::ExecutionUserAccessStopReason::Production,
        &[],
    )
}
