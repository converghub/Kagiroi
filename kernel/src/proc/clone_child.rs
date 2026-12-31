//! Prepare and publish a closed clone under exact address-space custody.
use super::{FreshProcAddressSpacePublishedOwnedV1, ProcCloneChildPidReservationV1, ProcEntry};
use crate::memory::proc_mem::{ForkSharedAllocatorBindingsV1, fork_rejection};
use crate::sched::{SharedCloneRoot, execution_clone_origin_core::ExecutionCloneCaptureV1};
use abi::errno::{EAGAIN, EBUSY, EFAULT, EPERM};
use abi::execution_lifecycle_clone::{
    EXECUTION_CLONE_PLAN_SET_TLS_V1, EXECUTION_CLONE_RESOURCE_INHERIT_DELEGABLE_CAPS_V1,
    EXECUTION_CLONE_RESOURCE_INHERIT_LOG_ROUTE_V1, EXECUTION_CLONE_RESOURCE_INHERIT_NAMESPACE_V1,
    EXECUTION_CLONE_RESOURCE_INHERIT_SCHED_CONFIG_V1, ExecutionCloneMechanismPlanPayloadV1,
    ExecutionCloneParentDispositionV1,
};

pub(crate) struct CloneSource {
    parent_layout: ProcEntry,
    owner_layout: ProcEntry,
    owner: u32,
}

impl CloneSource {
    pub(crate) fn snapshot(capture: ExecutionCloneCaptureV1) -> Result<Self, isize> {
        let pid = capture.parent_pid;
        let (parent_entry, shared_vm_owner_pid, shared_vm_entry) = {
            let proc_table = crate::proc::PROC_TABLE.lock();
            let parent_entry = proc_table.get_opt(pid).ok_or(-EPERM)?;
            let shared_owner_pid = crate::memory::proc_mem::shared_vm_owner_for_pid(pid);
            let shared_vm_entry = if shared_owner_pid == pid {
                parent_entry
            } else {
                proc_table.get_opt(shared_owner_pid).ok_or(-EPERM)?
            };
            (parent_entry, shared_owner_pid, shared_vm_entry)
        };
        if parent_entry.cr3_phys != capture.parent_root
            || parent_entry.l2_low_phys == 0
            || parent_entry.l2_userhi_phys == 0
            || parent_entry.l2_userhi13_phys == 0
            || parent_entry.l2_private_phys.contains(&0)
            || shared_vm_entry.cr3_phys == 0
            || shared_vm_entry.l2_low_phys == 0
            || shared_vm_entry.l2_userhi_phys == 0
            || shared_vm_entry.l2_userhi13_phys == 0
            || shared_vm_entry.l2_private_phys.contains(&0)
        {
            return Err(crate::sched::execution_clone_origin::clone_busy(
                pid,
                capture.child_pid,
                4,
                0,
            ));
        }
        Ok(Self {
            parent_layout: parent_entry,
            owner_layout: shared_vm_entry,
            owner: shared_vm_owner_pid,
        })
    }

    pub(crate) fn owner(&self) -> u32 {
        self.owner
    }

    pub(crate) fn owner_root(&self) -> u64 {
        self.owner_layout.cr3_phys
    }

    pub(crate) fn share(
        &self,
        pid: u32,
        child: ProcCloneChildPidReservationV1<'static>,
        gate: SharedCloneRoot,
        retire_projection: fn(u32),
    ) -> Result<FreshProcAddressSpacePublishedOwnedV1, isize> {
        let child_pid = child.pid();
        let busy =
            |detail| crate::sched::execution_clone_origin::clone_busy(pid, child_pid, 8, detail);
        let child_entry = crate::proc::ProcEntry {
            cr3_phys: self.owner_layout.cr3_phys,
            entry: self.parent_layout.entry,
            stack: self.parent_layout.stack,
            l2_low_phys: self.owner_layout.l2_low_phys,
            l2_userhi_phys: self.owner_layout.l2_userhi_phys,
            l2_userhi13_phys: self.owner_layout.l2_userhi13_phys,
            l2_private_phys: self.owner_layout.l2_private_phys,
            creation_phase: abi::proc::ENV_CREATION_PHASE_CREATING,
            ..crate::proc::ProcEntry::new()
        };
        let source_identity =
            crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(
                self.owner,
            )
            .filter(|identity| identity.root == self.owner_layout.cr3_phys)
            .ok_or_else(|| busy(1))?;
        let source_pin =
            crate::proc::execution_address_identity::pin_proc_execution_address_identity_exact(
                source_identity,
            )
            .ok_or_else(|| busy(2))?;
        let building = crate::proc::reserve_shared_proc_address_space_build_for_clone_child(
            child,
            child_entry,
            &source_pin,
        )
        .map_err(|_| -EAGAIN)?;
        drop(source_pin);
        let published = building.publish_shared_owned(gate).map_err(|_| busy(3))?;
        if crate::memory::proc_mem::share_with(pid, published.pid()).is_err() {
            abort(published, retire_projection);
            return Err(busy(4));
        }
        Ok(published)
    }

    pub(crate) fn fork(
        &self,
        child: ProcCloneChildPidReservationV1<'static>,
        attempt: &mut fork_rejection::Attempt<'_>,
        bindings: &ForkSharedAllocatorBindingsV1<'_>,
        timing: &crate::proc::image_replacement_observer::timing::CloneAttempt,
    ) -> Result<FreshProcAddressSpacePublishedOwnedV1, isize> {
        let mut fork_work = abi::image_replacement_timing::ForkWork::new();
        let copy_enter = crate::proc::image_replacement_observer::timing::counter();
        let copied = crate::memory::proc_mem::fork_copy_into_clone_child(
            self.owner,
            child,
            attempt,
            bindings,
            self.parent_layout.entry,
            self.parent_layout.stack,
            &mut fork_work,
        );
        let copy_return = crate::proc::image_replacement_observer::timing::counter();
        timing.fork_copy_returned(copy_enter, copy_return, fork_work);
        attempt.copy_returned();
        let published = match copied {
            Ok(published) => published,
            Err(error) => {
                let returned = -fork_copy_errno(error);
                attempt.returned(returned);
                return Err(returned);
            }
        };
        attempt.published();
        Ok(published)
    }
}

fn abort(child: FreshProcAddressSpacePublishedOwnedV1, retire_projection: fn(u32)) {
    let pid = child.pid();
    child.abort_infallible();
    retire_projection(pid);
}

fn fork_copy_errno(err: isize) -> isize {
    use abi::errno::{EBUSY, ENOMEM, EPERM};

    match err {
        x if x == ENOMEM => ENOMEM,
        x if x == EPERM => EPERM,
        x if x > 0 => x,
        _ => EBUSY,
    }
}

/// A closed A4.2 clone child built from its accepted plan, with both TID
/// stores already landed. Dropping it without `abort` or `publish_admitted`
/// still tears the closed child down.
pub(crate) struct ClonePlanChildV1 {
    published_child: Option<crate::proc::FreshProcAddressSpacePublishedOwnedV1>,
    closed_root: u64,
    retire_projection: fn(u32),
    child_tid: u32,
    park_parent: bool,
}

impl ClonePlanChildV1 {
    pub(crate) fn new(
        child: FreshProcAddressSpacePublishedOwnedV1,
        child_pid: u32,
        parent_tid: u32,
        plan: &ExecutionCloneMechanismPlanPayloadV1,
        retire_projection: fn(u32),
    ) -> Result<Self, isize> {
        if child.pid() != child_pid {
            crate::memory::proc_mem::page_table_mutation_invariant_fail_stop();
        }
        let mut built = Self {
            published_child: Some(child),
            closed_root: 0,
            child_tid: parent_tid,
            park_parent: ExecutionCloneParentDispositionV1::from_wire(plan.parent_disposition)
                == Some(ExecutionCloneParentDispositionV1::ParkUntilChildExecOrExit),
            retire_projection,
        };
        // From here even a late failure retires the closed child.
        built.closed_root =
            crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(
                child_pid,
            )
            .map(|identity| identity.root)
            .ok_or_else(|| {
                crate::sched::execution_clone_origin::clone_busy(plan.parent_pid, child_pid, 5, 1)
            })?;
        Ok(built)
    }

    pub(crate) fn prepare_context(
        &self,
        capture: ExecutionCloneCaptureV1,
        plan: &ExecutionCloneMechanismPlanPayloadV1,
        (parent_tid, child_tid): (u32, u32),
        forked: bool,
    ) -> Result<(), isize> {
        let pid = capture.parent_pid;
        let child_stack = (plan.child_stack != 0).then_some(plan.child_stack);
        let child_tls =
            (plan.plan_bits & EXECUTION_CLONE_PLAN_SET_TLS_V1 != 0).then_some(plan.child_tls);
        let published_child = self
            .published_child
            .as_ref()
            .unwrap_or_else(|| crate::memory::proc_mem::page_table_mutation_invariant_fail_stop());
        crate::arch::aarch64::usermode::context::clone_from_captured_parent_context(
            pid,
            capture.parent_context_revision,
            published_child,
            child_stack,
            child_tls,
        )?;
        // A fork child's TIDs land here, after the copy, still before the
        // permit: its own TID in its fresh root (no observer yet), the parent's in
        // the parent's root. A failure tears down only the fresh root.
        if forked
            && plan.child_tid_addr != 0
            && crate::arch::aarch64::usermode::copy::copy_bytes_to_fresh_process_quiescent_diagnostic(
                published_child,
                plan.child_tid_addr,
                &child_tid.to_le_bytes(),
            )
            .inspect_err(|failure| {
                failure.record_external_efault(abi::execution_rejection::Site::CloneChildTidCopyOut)
            })
            .is_err()
        {
            return Err(-EFAULT);
        }
        if forked && plan.parent_tid_addr != 0 {
            store_tid_in_parent_memory_v1(
                pid,
                plan.parent_tid_addr,
                parent_tid,
                abi::execution_rejection::Site::CloneParentTidCopyOut,
            )?;
        }
        Ok(())
    }

    pub(crate) fn timing_identity(
        &self,
    ) -> Option<abi::image_replacement_timing::CloneChildIdentity> {
        self.published_child.as_ref()?.clone_timing_identity()
    }

    /// The task identifier furnished by the caller's namespace.
    pub(crate) const fn child_tid(&self) -> u32 {
        self.child_tid
    }

    pub(crate) fn is_vfork_parent(&self) -> bool {
        self.park_parent
    }

    /// Actual address facts of the closed child for its admission record.
    pub(crate) fn closed_address_facts(
        &self,
    ) -> Option<crate::sched::execution_lifecycle::ExecutionLifecycleCloneChildAddressV1> {
        let child = self.published_child.as_ref()?;
        if !child.revalidate_building() {
            return None;
        }
        let identity =
            crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(
                child.pid(),
            )?;
        let (root, address_space_incarnation) =
            crate::memory::mapping_lease::execution_address_identity_for_pid(child.pid())?;
        (identity.pid == child.pid() && identity.root == root && address_space_incarnation != 0)
            .then_some(
                crate::sched::execution_lifecycle::ExecutionLifecycleCloneChildAddressV1 {
                    root,
                    address_space_incarnation,
                    address_revision: identity.address_revision,
                },
            )
    }

    /// After the lifecycle commit: the prepared parent TID store, then the
    /// runnable publication, consuming the commit's exact admission. Every
    /// fallible step ran before the commit.
    pub(crate) fn publish_admitted(
        mut self,
        admission: crate::sched::execution_lifecycle::ExecutionLifecycleCloneAdmissionV1,
    ) -> u32 {
        let child = self
            .published_child
            .take()
            .unwrap_or_else(|| crate::memory::proc_mem::page_table_mutation_invariant_fail_stop());
        if admission.child_pid() != child.pid()
            || admission.child_address().root != self.closed_root
        {
            crate::memory::proc_mem::page_table_mutation_invariant_fail_stop();
        }
        let child_pid = child.pid();
        if child.publish_runnable_infallible(&admission) != child_pid {
            crate::memory::proc_mem::page_table_mutation_invariant_fail_stop();
        }
        crate::sched::wake_pid(child_pid);
        child_pid
    }

    pub(crate) fn abort(mut self) {
        self.abort_inner();
    }

    fn abort_inner(&mut self) {
        if let Some(child) = self.published_child.take() {
            abort(child, self.retire_projection);
        }
    }
}

impl Drop for ClonePlanChildV1 {
    fn drop(&mut self) {
        self.abort_inner();
    }
}

pub(crate) fn inherit_resources(pid: u32, child_pid: u32, mask: u32) -> Result<(), isize> {
    if mask & EXECUTION_CLONE_RESOURCE_INHERIT_NAMESPACE_V1 != 0 {
        let ns = crate::namespace::binding_or_unbound(pid);
        let ns_cfg = abi::namespace::NamespaceConfig {
            version: abi::namespace::VERSION_V1,
            reserved0: 0,
            fs: ns.fs,
            net: ns.net,
            pid: ns.pid,
        };
        let _ = crate::namespace::assign(child_pid, ns_cfg);
    }
    if mask & EXECUTION_CLONE_RESOURCE_INHERIT_LOG_ROUTE_V1 != 0 {
        crate::log::inherit_route(pid, child_pid);
    }
    crate::sched::config::init_pid(child_pid);
    crate::proc::native_scope::NATIVE_SCOPES.inherit(pid, child_pid);
    crate::proc::svc_redirect::inherit(pid, child_pid);
    if mask & EXECUTION_CLONE_RESOURCE_INHERIT_SCHED_CONFIG_V1 != 0 {
        // Copy the choice as a choice: it must not become the child's
        // permanent allocation. Never start a child with a wider default.
        crate::sched::config::prepare_affinity_transfer(pid, child_pid)
            .ok_or(-EBUSY)?
            .commit();
        inherit_clone_sched(pid, child_pid);
    }
    if mask & EXECUTION_CLONE_RESOURCE_INHERIT_DELEGABLE_CAPS_V1 != 0 {
        let _ = crate::cap::table::inherit_delegable(pid, child_pid);
    }
    Ok(())
}

fn inherit_clone_sched(parent_pid: u32, child_pid: u32) {
    if let Some(cfg) = crate::sched::config::current_config(parent_pid) {
        let req = abi::sched::ProcSchedConfigV1 {
            version: abi::sched::CONFIG_VERSION_V1,
            policy: cfg.policy,
            flags: cfg.flags,
            base_timeslice_ticks: cfg.base_timeslice_ticks,
            nice: cfg.nice,
            priority: cfg.priority,
            reserved0: 0,
            reserved1: 0,
        };
        let _ = crate::sched::config::set_config(child_pid, &req);
    }
}

pub(crate) fn store_shared_tids(
    pid: u32,
    plan: &ExecutionCloneMechanismPlanPayloadV1,
    (parent_tid, child_tid): (u32, u32),
) -> Result<(), isize> {
    if plan.parent_tid_addr != 0 {
        store_tid_in_parent_memory_v1(
            pid,
            plan.parent_tid_addr,
            parent_tid,
            abi::execution_rejection::Site::CloneParentTidCopyOut,
        )?;
    }
    if plan.child_tid_addr != 0 {
        store_tid_in_parent_memory_v1(
            pid,
            plan.child_tid_addr,
            child_tid,
            abi::execution_rejection::Site::CloneChildTidCopyOut,
        )?;
    }
    Ok(())
}

/// One TID store into the parent's memory, under the parent's own installed
/// translation. The clone build runs in the endpoint's syscall holding no
/// MappingLease, Proc or waitset custody here, so the store waits for an
/// observed exact writer on the parent's root (a sibling's mapping change)
/// instead of failing; no prepared user write outlives this call. A later
/// commit refusal leaves the value written while the parent resumes with the
/// errno; nothing can rely on it before clone returns.
fn store_tid_in_parent_memory_v1(
    parent_pid: u32,
    addr: u64,
    tid: u32,
    site: abi::execution_rejection::Site,
) -> Result<(), isize> {
    crate::arch::aarch64::usermode::context::with_ttbr0_for_pid(parent_pid, || {
        crate::arch::aarch64::usermode::copy::copy_bytes_to_installed_process_quiescent_diagnostic(
            parent_pid,
            addr,
            &tid.to_le_bytes(),
        )
        .map_err(|failure| failure.record_external_efault(site))
    })
    .map_err(|_| -abi::errno::EFAULT)?
    .map_err(|()| -abi::errno::EFAULT)
}

/// The endpoint's ThreadClone decision (syscall 628 at the A4.2 cutover),
/// served by the Kernel-internal creator in the endpoint's call:
///
/// - Permit: the closed child is built under the validated plan first; only
///   then are the permit installation, its creator consumption, the
///   admission commit and the runnable publication done as one step. A build
///   failure resolves the capture with its errno, leaves the lifecycle offer
///   delivered and returns the errno, so the endpoint must Reject the offer.
///   On admission the endpoint receives the exact admitted receipt.
/// - Reject: the shared invalidation is published and the parent resumes
///   with the decision's errno.
/// - InvalidationAck: the endpoint ACK and the internal creator ACK.
pub(crate) fn acknowledge_thread_clone_decision_v1(
    current_pid: u32,
    decision: abi::execution_lifecycle::ExecutionLifecycleEndpointDecisionV1,
) -> Result<Option<abi::execution_lifecycle::ExecutionLifecycleAdmittedReceiptV1>, isize> {
    use crate::sched::execution_clone_origin as origin;
    use crate::sched::execution_lifecycle_syscall as lifecycle;
    use abi::errno::{EBUSY, EINVAL};
    use abi::execution_lifecycle_clone::ExecutionLifecycleThreadCloneDecisionV1 as Decision;

    let syscall_errno = |error: lifecycle::ExecutionLifecycleSyscallErrorV1| -error.errno();
    let parent_pid = decision.creator_pid;
    let child_pid = decision.target_pid;
    match abi::execution_lifecycle_clone::validate_execution_lifecycle_thread_clone_endpoint_decision_v1(
        &decision,
    )
    .map_err(|_| -EINVAL)?
    {
        Decision::Permit(_) => {
            let (validated, plan) =
                lifecycle::validate_thread_clone_permit_v1(current_pid, decision)
                    .map_err(syscall_errno)?;
            let (capture, child) = origin::begin_clone_execution_v1(
                parent_pid,
                child_pid,
                decision.slot_index as usize,
                decision.slot_generation,
            )?;
            let built = match build_clone_child_from_plan_v1(capture, &plan, child) {
                Ok(built) => built,
                Err(errno) => {
                    origin::observe_clone_refusal(parent_pid, child_pid, 5, 0, errno);
                    origin::resolve_failed_clone_execution_v1(parent_pid, child_pid, errno);
                    return Err(errno);
                }
            };
            let Some(address) = built.closed_address_facts() else {
                built.abort();
                origin::clone_busy(parent_pid, child_pid, 10, 0);
                origin::resolve_failed_clone_execution_v1(parent_pid, child_pid, -EBUSY);
                return Err(-EBUSY);
            };
            let child_tid = built.child_tid();
            let vfork_parent = built.is_vfork_parent();
            if vfork_parent {
                origin::announce_vfork_child_v1(parent_pid, child_pid);
            }
            // The closure owns the built child: a commit refused before it
            // runs drops it, and Drop tears the closed child down.
            match lifecycle::commit_thread_clone_permit_v1(validated, address, move |admission| {
                built.publish_admitted(admission)
            }) {
                Ok((admitted_pid, receipt)) => {
                    if admitted_pid != child_pid {
                        crate::memory::proc_mem::page_table_mutation_invariant_fail_stop();
                    }
                    origin::admit_clone_capture_v1(parent_pid, child_pid, child_tid, vfork_parent);
                    Ok(Some(receipt))
                }
                Err(error) => {
                    let errno = syscall_errno(error);
                    if errno == -EBUSY {
                        origin::clone_busy(parent_pid, child_pid, 9, 0);
                    } else {
                        origin::observe_clone_refusal(parent_pid, child_pid, 5, 0, errno);
                    }
                    origin::resolve_failed_clone_execution_v1(parent_pid, child_pid, errno);
                    Err(errno)
                }
            }
        }
        Decision::Reject { .. } => {
            let errno =
                lifecycle::reject_thread_clone_v1(current_pid, decision).map_err(syscall_errno)?;
            // A parent already resolved by a failed build has no capture left.
            origin::observe_clone_refusal(parent_pid, child_pid, 6, u64::from(decision.decision_reason), errno as isize);
            let _ = origin::fail_clone_capture_v1(parent_pid, child_pid, errno);
            Ok(None)
        }
        Decision::InvalidationAck => {
            lifecycle::acknowledge_thread_clone_invalidation_v1(current_pid, decision)
                .map_err(syscall_errno)?;
            Ok(None)
        }
    }
}

#[cfg(kagiroi_linux_personality_active)]
type ForkMemory = crate::memory::shared_mapping_fork::PreparedForkSharedMemory<
    super::resident_descriptors::ShmObject,
>;
#[cfg(kagiroi_linux_personality_active)]
use super::task_resources::{Registry, Task, TaskAdmission};

#[cfg(kagiroi_linux_personality_active)]
use abi::execution_lifecycle_clone::ExecutionCloneAddressSpaceModeV1 as Mode;

/// Bind the validated offer to the captured parent and the actual closed
/// child slot before allocating resources. Only members of one group can
/// share the same table through an image replacement.
#[cfg(kagiroi_linux_personality_active)]
fn verified_mode(
    capture: &ExecutionCloneCaptureV1,
    plan: &ExecutionCloneMechanismPlanPayloadV1,
    child: u32,
) -> Result<Mode, isize> {
    use abi::errno::EINVAL;
    use abi::execution_lifecycle_clone::EXECUTION_CLONE_RESOURCE_LINUX_SHARE_FILES_V1;

    let mode = Mode::from_wire(plan.address_space_mode).ok_or(-EINVAL)?;
    if plan.parent_pid != capture.parent_pid
        || plan.child_pid != capture.child_pid
        || plan.child_pid != child
        || (plan.parent_tid_value != 0 && plan.parent_tid_value != child)
        || (plan.child_tid_value != 0 && plan.child_tid_value != child)
        || (mode.creates_group()
            && plan.resource_operation_mask & EXECUTION_CLONE_RESOURCE_LINUX_SHARE_FILES_V1 != 0)
    {
        return Err(-EINVAL);
    }
    Ok(mode)
}

#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn build<R, G>(
    capture: ExecutionCloneCaptureV1,
    plan: &ExecutionCloneMechanismPlanPayloadV1,
    child: ProcCloneChildPidReservationV1<'static>,
    tasks: &Registry<R, G>,
    timing: &crate::proc::image_replacement_observer::timing::CloneAttempt,
    retire_projection: fn(u32),
) -> Result<ClonePlanChildV1, isize>
where
    Task<R, G>: TaskAdmission,
{
    use crate::memory::memory_change_gate;
    use abi::errno::EINVAL;
    use abi::execution_lifecycle_clone::{
        EXECUTION_CLONE_RESOURCE_NEW_ID_DOMAIN_V1, EXECUTION_CLONE_RESOURCE_NEW_PID_DOMAIN_V1,
    };

    let pid = capture.parent_pid;
    let child_pid = child.pid();
    let mode = verified_mode(&capture, plan, child_pid)?;
    let operations = plan.resource_operation_mask;
    let domains = tasks.prepare_domains(
        pid,
        &child,
        operations & EXECUTION_CLONE_RESOURCE_NEW_ID_DOMAIN_V1 != 0,
        operations & EXECUTION_CLONE_RESOURCE_NEW_PID_DOMAIN_V1 != 0,
        mode,
    )?;
    let tids = domains
        .as_ref()
        .map_or((child_pid, child_pid), |d| (d.parent_sees, d.child_sees));
    // Bind the plan to a real group before either a TID copy or address
    // publication. The same plan supplies every later resource operation.
    let group = if mode.creates_group() {
        child_pid
    } else {
        super::thread_membership::leader_or_enroll(pid)
    };
    if plan.linux_group_id != group
        || (mode.creates_group()
            && plan.linux_parent_group_id != super::task_resources::wait_owner_pid(pid))
    {
        return Err(-EINVAL);
    }
    use abi::image_replacement_timing::CloneMode;
    timing.mode(match mode {
        Mode::ShareRootSameGroup => CloneMode::ThreadGroup,
        Mode::CopyOnWriteNewGroup => CloneMode::ForkLike,
        Mode::ShareRootNewGroup => CloneMode::VforkLikeSharedVm,
    });
    let fork = mode == Mode::CopyOnWriteNewGroup;
    let _mmio_inheritance = if !fork {
        Some(
            crate::memory::arch::aarch64::prepare_endpoint_mmio_inheritance_v1(pid)
                .map_err(|error| -error)?,
        )
    } else {
        None
    }; // fork_copy_into_clone_child retains the same exclusion itself.
    let source = CloneSource::snapshot(capture)?;
    if !fork {
        store_shared_tids(pid, plan, tids)?;
    }

    let mut fork_attempt =
        (fork).then(|| crate::memory::proc_mem::fork_rejection::Attempt::new(pid, source.owner()));
    let fork_memory_change = if fork {
        let guard = memory_change_gate::begin(pid).ok_or(-EBUSY)?;
        if guard.identity().owner != source.owner() || guard.identity().root != source.owner_root()
        {
            return Err(-EBUSY);
        }
        Some(guard)
    } else {
        None
    };
    // Declared before the child owner so every error rolls descriptors back
    // before releasing these exact source objects and alias obligations.
    let mut fork_shared = if fork {
        Some(tasks.prepare_fork_memory(pid)?)
    } else {
        None
    };
    let shared_gate = if fork {
        None
    } else {
        Some(
            crate::sched::SharedCloneRoot::prepare(capture).ok_or_else(|| {
                crate::sched::execution_clone_origin::clone_busy(pid, child_pid, 7, 0)
            })?,
        )
    };
    let published_child = if fork {
        let attempt = fork_attempt
            .as_mut()
            .unwrap_or_else(|| crate::memory::proc_mem::page_table_mutation_invariant_fail_stop());
        let shared = fork_shared
            .as_ref()
            .unwrap_or_else(|| crate::memory::proc_mem::page_table_mutation_invariant_fail_stop());
        source.fork(child, attempt, &shared.bindings(), timing)?
    } else {
        source.share(pid, child, shared_gate.ok_or(-EBUSY)?, retire_projection)?
    };
    let built = ClonePlanChildV1::new(published_child, child_pid, tids.0, plan, retire_projection)?;
    inherit_resources(pid, child_pid, plan.resource_operation_mask)?;

    let observe = |stage, detail| {
        move |&errno: &isize| {
            if errno == -EBUSY {
                crate::sched::execution_clone_origin::clone_busy(pid, child_pid, stage, detail);
            }
        }
    };
    let publication = tasks.clone_child(
        plan,
        mode,
        domains,
        fork_shared.take().map(ForkMemory::into_maps),
    );
    publication.inspect_err(observe(5, 2))?;
    // No source address pin or transaction gate crosses context publication.
    drop(fork_memory_change);
    if mode.creates_group() {
        if plan.clear_child_tid_addr != 0 {
            super::thread_membership::set_retirement_word(child_pid, plan.clear_child_tid_addr);
        }
    } else if tasks.register_thread(pid, child_pid, plan.clear_child_tid_addr) != group {
        // A thread registration installs its retirement word in the same row.
        return Err(-EINVAL);
    }
    let context = built.prepare_context(capture, plan, tids, fork);
    context.inspect_err(observe(11, 0))?;
    Ok(built)
}

use super::resident_task::TASKS;

fn retire_clone_projection(child_pid: u32) {
    let _ = super::thread_exit::linux_unregister_thread(child_pid);
    let removed = TASKS.lock().remove(&child_pid);
    super::descriptor_retirement::RetainedFdOwnerV1::new(removed).finish_with(drop);
}

/// Bind the personality's registry and rollback operation to the admitted
/// plan. The endpoint creator validates the full parent and reserved child.
fn build_clone_child_from_plan_v1(
    capture: ExecutionCloneCaptureV1,
    plan: &ExecutionCloneMechanismPlanPayloadV1,
    child: ProcCloneChildPidReservationV1<'static>,
) -> Result<ClonePlanChildV1, isize> {
    // Structured clone timing; the mechanism never sees raw clone flags.
    let timing =
        crate::proc::image_replacement_observer::timing::CloneAttempt::new(capture.parent_pid, 0);
    let built = build(
        capture,
        plan,
        child,
        &TASKS,
        &timing,
        retire_clone_projection,
    );
    match &built {
        Ok(built) => timing.child(built.timing_identity()),
        Err(errno) => timing.rejected(*errno),
    }
    built
}
