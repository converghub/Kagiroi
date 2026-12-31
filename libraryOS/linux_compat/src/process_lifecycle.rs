//! LibOS-owned Linux process and thread lifecycle authority.
//!
//! Kernel proc statistics remain a diagnostic compatibility view.  Only a
//! prepared registration owner cross-bound to an opaque, policy-free Kernel
//! mechanism receipt may publish `LiveOwned` state here.  The fixed tables use
//! complete generation-tagged PIDs and never truncate a thread-group snapshot.

pub(crate) mod descriptor_handoff;
mod vfork_siblings;

use abi::execution_creation::EXECUTION_CREATION_ROOT_ALIGNMENT_V1;
use abi::proc::{PID_SLOT_COUNT_V1, is_dynamic_pid_v1, pid_slot_v1};
use abi::proof::Digest256;
use spin::Mutex;

use crate::terminal_exit::{
    LinuxTgidDrainedPreparingTokenV1, LinuxTgidFenceErrorV1, LinuxTgidLiveIdentityV1,
    LinuxTgidOperationGuardV1, linux_tgid_generation_fence_v1,
};

/// Private witness minted only after a current Kernel non-consuming query
/// reports the exact full PID absent or exited and all dependent groups
/// and retained member records in a reused-slot tree are rechecked
/// under the registry lock. It grants only reclamation of libOS metadata of
/// a generation that no longer executes, never execution.
pub(super) struct RetiredPristineInitialRegistrationV1 {
    identity: LinuxTgidLiveIdentityV1,
}
impl RetiredPristineInitialRegistrationV1 {
    pub(super) fn identity(&self) -> LinuxTgidLiveIdentityV1 {
        self.identity
    }
}

const LINUX_PROCESS_LIFECYCLE_CAPACITY_V1: usize = PID_SLOT_COUNT_V1;

/// The sole production origin is the private lifecycle endpoint server facade.
const LINUX_PROCESS_LIFECYCLE_PRODUCTION_ORIGIN_COUNT_V1: usize = 1;

const INIT_REAPER_PLACEHOLDER_PID_V1: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum LinuxProcessLifecycleStateV1 {
    Vacant = 0,
    Installing = 1,
    LiveOwnedPendingAck = 2,
    LiveOwned = 3,
    Quarantined = 4,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LinuxProcessLifecycleErrorV1 {
    InvalidPid,
    InvalidParent,
    InvalidProcessGroup,
    InvalidExecutionDomain,
    AlreadyRegistered,
    RegistrationInFlight,
    StaleGeneration,
    NotLiveOwned,
    Quarantined,
    ReceiptMismatch,
    AuthoritySequenceExhausted,
    TopologySequenceExhausted,
    MutationSequenceExhausted,
    SnapshotCapacityExceeded,
    SnapshotDrift,
    SharedExecutionDomain,
    PlanAckMismatch,
    InvalidClearChildTid,
    Fence(LinuxTgidFenceErrorV1),
}

impl From<LinuxTgidFenceErrorV1> for LinuxProcessLifecycleErrorV1 {
    fn from(value: LinuxTgidFenceErrorV1) -> Self {
        Self::Fence(value)
    }
}

/// Policy-free identity of the exact execution/address-space incarnation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LinuxExecutionDomainIdentityV1 {
    root: u64,
    incarnation: u64,
}

impl LinuxExecutionDomainIdentityV1 {
    const fn new(root: u64, incarnation: u64) -> Option<Self> {
        if !Self::canonical_fields_are_valid(root, incarnation) {
            None
        } else {
            Some(Self { root, incarnation })
        }
    }

    const fn root(self) -> u64 {
        self.root
    }

    const fn incarnation(self) -> u64 {
        self.incarnation
    }

    const fn invalid() -> Self {
        Self {
            root: 0,
            incarnation: 0,
        }
    }

    const fn is_valid(self) -> bool {
        Self::canonical_fields_are_valid(self.root, self.incarnation)
    }

    const fn canonical_fields_are_valid(root: u64, incarnation: u64) -> bool {
        root != 0 && root % EXECUTION_CREATION_ROOT_ALIGNMENT_V1 == 0 && incarnation != 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LinuxProcessGroupRecordV1 {
    /// Nonempty from V2 shared-root reservation to exact exit or exec.
    sibling_issuer: Option<LinuxThreadLiveIdentityV1>,
    state: LinuxProcessLifecycleStateV1,
    leader_pid: u32,
    parent_pid: u32,
    process_group: u32,
    execution_domain: LinuxExecutionDomainIdentityV1,
    authority_generation: u64,
    fence_epoch: u32,
    // Nonzero only for a proven descendant reparented to the init placeholder.
    // Paired with process_group (a full PID), never a substitute for exit evidence.
    adopted_group_epoch: u32,
    mutation_sequence: u64,
    installation_topology_sequence: u64,
    mechanism_generation: u64,
    mechanism_plan_digest: Digest256,
}

impl LinuxProcessGroupRecordV1 {
    const fn vacant() -> Self {
        Self {
            sibling_issuer: None,
            state: LinuxProcessLifecycleStateV1::Vacant,
            leader_pid: 0,
            parent_pid: 0,
            process_group: 0,
            execution_domain: LinuxExecutionDomainIdentityV1::invalid(),
            authority_generation: 0,
            fence_epoch: 0,
            adopted_group_epoch: 0,
            mutation_sequence: 0,
            installation_topology_sequence: 0,
            mechanism_generation: 0,
            mechanism_plan_digest: Digest256::zero(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LinuxThreadRecordV1 {
    state: LinuxProcessLifecycleStateV1,
    pid: u32,
    tgid: u32,
    execution_domain: LinuxExecutionDomainIdentityV1,
    group_authority_generation: u64,
    fence_epoch: u32,
    registration_generation: u64,
    mutation_sequence: u64,
    installation_topology_sequence: u64,
    clear_child_tid: u64,
    mechanism_generation: u64,
    mechanism_plan_digest: Digest256,
}

#[derive(PartialEq, Eq)]
struct ReleasedProcessGroup {
    record: LinuxProcessGroupRecordV1,
    members: alloc::vec::Vec<LinuxThreadRecordV1>,
}

impl LinuxThreadRecordV1 {
    const fn vacant() -> Self {
        Self {
            state: LinuxProcessLifecycleStateV1::Vacant,
            pid: 0,
            tgid: 0,
            execution_domain: LinuxExecutionDomainIdentityV1::invalid(),
            group_authority_generation: 0,
            fence_epoch: 0,
            registration_generation: 0,
            mutation_sequence: 0,
            installation_topology_sequence: 0,
            clear_child_tid: 0,
            mechanism_generation: 0,
            mechanism_plan_digest: Digest256::zero(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LinuxProcessLiveIdentityV1 {
    tgid: u32,
    authority_generation: u64,
    fence_epoch: u32,
}

impl LinuxProcessLiveIdentityV1 {
    const fn tgid(self) -> u32 {
        self.tgid
    }

    const fn authority_generation(self) -> u64 {
        self.authority_generation
    }

    const fn fence_epoch(self) -> u32 {
        self.fence_epoch
    }

    const fn fence_identity(self) -> LinuxTgidLiveIdentityV1 {
        LinuxTgidLiveIdentityV1 {
            tgid: self.tgid,
            epoch: self.fence_epoch,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LinuxThreadLiveIdentityV1 {
    pid: u32,
    tgid: u32,
    group_authority_generation: u64,
    fence_epoch: u32,
    registration_generation: u64,
}

impl LinuxThreadLiveIdentityV1 {
    const fn pid(self) -> u32 {
        self.pid
    }

    const fn tgid(self) -> u32 {
        self.tgid
    }

    const fn group_authority_generation(self) -> u64 {
        self.group_authority_generation
    }

    const fn fence_epoch(self) -> u32 {
        self.fence_epoch
    }

    const fn registration_generation(self) -> u64 {
        self.registration_generation
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LinuxInitialProcessRegistrationPolicyV1 {
    leader_pid: u32,
    parent_pid: u32,
    process_group: u32,
    execution_domain: LinuxExecutionDomainIdentityV1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LinuxThreadRegistrationPolicyV1 {
    parent: LinuxThreadLiveIdentityV1,
    child_pid: u32,
    /// LinuxCompat-owned CLONE_CHILD_CLEARTID address of the child thread;
    /// zero means none. It is recorded at Installing and never taken from the
    /// Kernel.
    clear_child_tid: u64,
}

/// Address-space shape of a new Linux thread group created by clone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LinuxForkChildAddressSpaceV1 {
    /// Copy-on-write child. Its own root exists only after Kernel admission,
    /// so its execution identity stays pending (invalid) until then.
    CopyOnWrite,
    /// vfork / posix_spawn child on the parent's root. Only this exact
    /// parent/child TGID pair may share the root, under one composite fence
    /// held until the child's exec or exit.
    SharedRootVfork,
    /// One bounded shared-root child per distinct live issuing thread.
    SharedRootSiblingsV2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LinuxForkChildRegistrationPolicyV1 {
    parent: LinuxThreadLiveIdentityV1,
    child_pid: u32,
    clear_child_tid: u64,
    address_space: LinuxForkChildAddressSpaceV1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LinuxForkChildMechanismRequestV1 {
    registration_nonce: u64,
    parent_pid: u32,
    parent_tgid: u32,
    child_pid: u32,
    process_group: u32,
    execution_domain: LinuxExecutionDomainIdentityV1,
    topology_sequence: u64,
}

impl LinuxForkChildMechanismRequestV1 {
    const fn registration_nonce(self) -> u64 {
        self.registration_nonce
    }

    const fn child_pid(self) -> u32 {
        self.child_pid
    }
}

/// Exact Kernel outcome of one permitted clone, parsed by the endpoint
/// adapter from the admitted receipt the Kernel writes to the output of the
/// accepted ThreadClone Permit (628). Copied correlation only: the non-Copy
/// awaiting owner it is presented to is the authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LinuxCloneKernelOutcomeV1 {
    /// Runnable admission with the child's exact execution identity.
    Admitted {
        child_domain: LinuxExecutionDomainIdentityV1,
    },
    /// `ClosedPresent` or `TargetAbsent`: the child provably never runs.
    InvalidatedClosed,
    /// `OutcomeUnknown`: the child and its lifecycle group stay quarantined.
    InvalidatedOutcomeUnknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LinuxCloneKernelResultV1 {
    plan_ack: LinuxLifecyclePlanAckIdentityV1,
    outcome: LinuxCloneKernelOutcomeV1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LinuxThreadCloneCompletionV1 {
    Admitted(LinuxThreadLiveIdentityV1),
    Retired,
    Quarantined,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LinuxInitialProcessMechanismRequestV1 {
    registration_nonce: u64,
    target_pid: u32,
    execution_domain: LinuxExecutionDomainIdentityV1,
    topology_sequence: u64,
}

impl LinuxInitialProcessMechanismRequestV1 {
    const fn registration_nonce(self) -> u64 {
        self.registration_nonce
    }

    const fn target_pid(self) -> u32 {
        self.target_pid
    }

    const fn execution_domain(self) -> LinuxExecutionDomainIdentityV1 {
        self.execution_domain
    }
}

/// Opaque receipt minted only by the future verified Kernel transport adapter.
/// It is deliberately non-Copy and has no public scalar constructor.
#[derive(Debug, PartialEq, Eq)]
struct LinuxInitialProcessMechanismReceiptV1 {
    request: LinuxInitialProcessMechanismRequestV1,
    mechanism_generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LinuxLifecyclePlanAckIdentityV1 {
    target_pid: u32,
    registry_generation: u64,
    topology_sequence: u64,
    mechanism_generation: u64,
    mechanism_plan_digest: Digest256,
}

impl LinuxLifecyclePlanAckIdentityV1 {
    fn new(
        target_pid: u32,
        registry_generation: u64,
        topology_sequence: u64,
        mechanism_generation: u64,
        mechanism_plan_digest: Digest256,
    ) -> Option<Self> {
        (is_dynamic_pid_v1(target_pid)
            && registry_generation != 0
            && topology_sequence != 0
            && mechanism_generation != 0
            && !mechanism_plan_digest.is_zero())
        .then_some(Self {
            target_pid,
            registry_generation,
            topology_sequence,
            mechanism_generation,
            mechanism_plan_digest,
        })
    }
}

#[cfg(test)]
impl LinuxInitialProcessMechanismReceiptV1 {
    #[allow(dead_code)]
    fn from_verified_kernel_transport(
        request: LinuxInitialProcessMechanismRequestV1,
        mechanism_generation: u64,
    ) -> Option<Self> {
        (mechanism_generation != 0).then_some(Self {
            request,
            mechanism_generation,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LinuxThreadMechanismRequestV1 {
    registration_nonce: u64,
    parent_pid: u32,
    child_pid: u32,
    tgid: u32,
    execution_domain: LinuxExecutionDomainIdentityV1,
    group_mutation_sequence: u64,
    topology_sequence: u64,
}

impl LinuxThreadMechanismRequestV1 {
    const fn registration_nonce(self) -> u64 {
        self.registration_nonce
    }

    const fn parent_pid(self) -> u32 {
        self.parent_pid
    }

    const fn child_pid(self) -> u32 {
        self.child_pid
    }

    const fn tgid(self) -> u32 {
        self.tgid
    }

    const fn execution_domain(self) -> LinuxExecutionDomainIdentityV1 {
        self.execution_domain
    }
}

/// Opaque, one-shot child-creation receipt.  Numeric PIDs alone cannot create
/// this type outside the verified in-crate transport boundary.
#[derive(Debug, PartialEq, Eq)]
struct LinuxThreadMechanismReceiptV1 {
    request: LinuxThreadMechanismRequestV1,
    mechanism_generation: u64,
}

#[cfg(test)]
impl LinuxThreadMechanismReceiptV1 {
    #[allow(dead_code)]
    fn from_verified_kernel_transport(
        request: LinuxThreadMechanismRequestV1,
        mechanism_generation: u64,
    ) -> Option<Self> {
        (mechanism_generation != 0).then_some(Self {
            request,
            mechanism_generation,
        })
    }
}

/// Opaque, one-shot new-group child receipt. Numeric PIDs alone cannot create
/// this type outside the verified in-crate transport boundary.
#[derive(Debug, PartialEq, Eq)]
struct LinuxForkChildMechanismReceiptV1 {
    request: LinuxForkChildMechanismRequestV1,
    mechanism_generation: u64,
}

#[cfg(test)]
impl LinuxForkChildMechanismReceiptV1 {
    #[allow(dead_code)]
    fn from_verified_kernel_transport(
        request: LinuxForkChildMechanismRequestV1,
        mechanism_generation: u64,
    ) -> Option<Self> {
        (mechanism_generation != 0).then_some(Self {
            request,
            mechanism_generation,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LinuxInitialProcessRegistrationCommitV1 {
    process: LinuxProcessLiveIdentityV1,
    leader_thread: LinuxThreadLiveIdentityV1,
}

impl LinuxInitialProcessRegistrationCommitV1 {
    const fn process(self) -> LinuxProcessLiveIdentityV1 {
        self.process
    }

    const fn leader_thread(self) -> LinuxThreadLiveIdentityV1 {
        self.leader_thread
    }
}

struct LinuxProcessLifecycleRegistryInnerV1 {
    groups: [LinuxProcessGroupRecordV1; PID_SLOT_COUNT_V1],
    threads: [LinuxThreadRecordV1; PID_SLOT_COUNT_V1],
    authority_sequence: u64,
    topology_sequence: u64,
}

impl LinuxProcessLifecycleRegistryInnerV1 {
    const fn new() -> Self {
        Self {
            groups: [LinuxProcessGroupRecordV1::vacant(); PID_SLOT_COUNT_V1],
            threads: [LinuxThreadRecordV1::vacant(); PID_SLOT_COUNT_V1],
            authority_sequence: 0,
            topology_sequence: 0,
        }
    }
}

/// Fixed-capacity source of Linux lifecycle truth in the LinuxCompat libOS.
struct LinuxProcessLifecycleRegistryV1 {
    inner: Mutex<LinuxProcessLifecycleRegistryInnerV1>,
}

static LINUX_PROCESS_LIFECYCLE_REGISTRY_V1: LinuxProcessLifecycleRegistryV1 =
    LinuxProcessLifecycleRegistryV1::new();

fn linux_process_lifecycle_registry_v1() -> &'static LinuxProcessLifecycleRegistryV1 {
    &LINUX_PROCESS_LIFECYCLE_REGISTRY_V1
}

#[must_use = "dropping pre-submit custody rolls back exact Installing state"]
struct LinuxProcessRegistrationPreSubmitV1<'a> {
    registry: &'a LinuxProcessLifecycleRegistryV1,
    policy: Option<LinuxInitialProcessRegistrationPolicyV1>,
    request: Option<LinuxInitialProcessMechanismRequestV1>,
    resolved: bool,
}

impl<'a> LinuxProcessRegistrationPreSubmitV1<'a> {
    fn into_submission(mut self) -> LinuxProcessRegistrationSubmittedV1<'a> {
        let policy = self.policy.take().expect("pre-submit policy custody");
        let request = self.request.take().expect("pre-submit request custody");
        self.resolved = true;
        LinuxProcessRegistrationSubmittedV1 {
            registry: self.registry,
            policy,
            request,
            resolved: false,
        }
    }
}

impl Drop for LinuxProcessRegistrationPreSubmitV1<'_> {
    fn drop(&mut self) {
        if !self.resolved {
            if let (Some(policy), Some(request)) = (self.policy, self.request) {
                self.registry.rollback_initial(policy, request);
            }
        }
    }
}

#[must_use = "dropping unresolved submitted custody quarantines exact Installing state"]
struct LinuxProcessRegistrationSubmittedV1<'a> {
    registry: &'a LinuxProcessLifecycleRegistryV1,
    policy: LinuxInitialProcessRegistrationPolicyV1,
    request: LinuxInitialProcessMechanismRequestV1,
    resolved: bool,
}

impl<'a> LinuxProcessRegistrationSubmittedV1<'a> {
    fn request(&self) -> LinuxInitialProcessMechanismRequestV1 {
        self.request
    }

    fn commit_pending_ack(
        mut self,
        receipt: LinuxInitialProcessMechanismReceiptV1,
        plan_ack: LinuxLifecyclePlanAckIdentityV1,
    ) -> Result<LinuxInitialLiveOwnedPendingAckV1<'a>, LinuxProcessLifecycleErrorV1> {
        let registry = self.registry;
        let result = registry.commit_initial_pending(self.policy, self.request, receipt, plan_ack);
        if result.is_ok() {
            self.resolved = true;
        }
        result
    }
}

impl Drop for LinuxProcessRegistrationSubmittedV1<'_> {
    fn drop(&mut self) {
        if !self.resolved {
            self.registry.quarantine_initial(self.policy, self.request);
        }
    }
}

#[must_use = "only exact plan ACK success may publish initial LiveOwned custody"]
struct LinuxInitialLiveOwnedPendingAckV1<'a> {
    registry: &'a LinuxProcessLifecycleRegistryV1,
    policy: LinuxInitialProcessRegistrationPolicyV1,
    request: LinuxInitialProcessMechanismRequestV1,
    plan_ack: LinuxLifecyclePlanAckIdentityV1,
    process: LinuxProcessLiveIdentityV1,
    leader_thread: LinuxThreadLiveIdentityV1,
    retained_parent: Option<LinuxThreadRecordV1>,
    retained_process_group: Option<LinuxProcessGroupRecordV1>,
    resolved: bool,
}

impl LinuxInitialLiveOwnedPendingAckV1<'_> {
    fn acknowledge_exact_plan(
        mut self,
        ack: LinuxLifecyclePlanAckIdentityV1,
    ) -> Result<LinuxInitialProcessRegistrationCommitV1, LinuxProcessLifecycleErrorV1> {
        let registry = self.registry;
        let result = registry.commit_initial_plan_ack(
            self.policy,
            self.request,
            self.plan_ack,
            ack,
            self.process,
            self.leader_thread,
            self.retained_parent,
            self.retained_process_group,
        );
        if result.is_ok() {
            self.resolved = true;
        }
        result
    }
}

impl Drop for LinuxInitialLiveOwnedPendingAckV1<'_> {
    fn drop(&mut self) {
        if !self.resolved {
            self.registry
                .quarantine_initial_pending_ack(self.policy, self.request, self.plan_ack);
        }
    }
}

#[must_use = "dropping pre-submit thread custody rolls back and releases admission"]
struct LinuxThreadRegistrationPreSubmitV1<'a> {
    registry: &'a LinuxProcessLifecycleRegistryV1,
    policy: Option<LinuxThreadRegistrationPolicyV1>,
    request: Option<LinuxThreadMechanismRequestV1>,
    resolved: bool,
    operation_guard: Option<LinuxTgidOperationGuardV1<'static>>,
}

impl<'a> LinuxThreadRegistrationPreSubmitV1<'a> {
    fn into_submission(mut self) -> LinuxThreadRegistrationSubmittedV1<'a> {
        let policy = self.policy.take().expect("pre-submit policy custody");
        let request = self.request.take().expect("pre-submit request custody");
        let operation_guard = self
            .operation_guard
            .take()
            .expect("pre-submit operation guard custody");
        self.resolved = true;
        LinuxThreadRegistrationSubmittedV1 {
            registry: self.registry,
            policy,
            request,
            resolved: false,
            operation_guard: Some(operation_guard),
        }
    }
}

impl Drop for LinuxThreadRegistrationPreSubmitV1<'_> {
    fn drop(&mut self) {
        if !self.resolved {
            if let (Some(policy), Some(request)) = (self.policy, self.request) {
                self.registry.rollback_thread(policy, request);
            }
        }
    }
}

#[must_use = "dropping unresolved submitted thread custody quarantines the exact group"]
struct LinuxThreadRegistrationSubmittedV1<'a> {
    registry: &'a LinuxProcessLifecycleRegistryV1,
    policy: LinuxThreadRegistrationPolicyV1,
    request: LinuxThreadMechanismRequestV1,
    resolved: bool,
    operation_guard: Option<LinuxTgidOperationGuardV1<'static>>,
}

impl<'a> LinuxThreadRegistrationSubmittedV1<'a> {
    fn request(&self) -> LinuxThreadMechanismRequestV1 {
        self.request
    }

    fn commit_pending_ack(
        mut self,
        receipt: LinuxThreadMechanismReceiptV1,
        plan_ack: LinuxLifecyclePlanAckIdentityV1,
    ) -> Result<LinuxThreadLiveOwnedPendingAckV1<'a>, LinuxProcessLifecycleErrorV1> {
        let registry = self.registry;
        let (thread, retained_group, retained_parent) =
            registry.commit_thread_pending(self.policy, self.request, receipt, plan_ack)?;
        let operation_guard = self
            .operation_guard
            .take()
            .expect("submitted operation guard custody");
        self.resolved = true;
        Ok(LinuxThreadLiveOwnedPendingAckV1 {
            registry,
            policy: self.policy,
            request: self.request,
            plan_ack,
            thread,
            retained_group,
            retained_parent,
            operation_guard: Some(operation_guard),
            resolved: false,
        })
    }
}

impl Drop for LinuxThreadRegistrationSubmittedV1<'_> {
    fn drop(&mut self) {
        if !self.resolved {
            self.registry.quarantine_thread(self.policy, self.request);
        }
    }
}

#[must_use = "only exact plan ACK success may publish thread LiveOwned custody"]
struct LinuxThreadLiveOwnedPendingAckV1<'a> {
    registry: &'a LinuxProcessLifecycleRegistryV1,
    policy: LinuxThreadRegistrationPolicyV1,
    request: LinuxThreadMechanismRequestV1,
    plan_ack: LinuxLifecyclePlanAckIdentityV1,
    thread: LinuxThreadLiveIdentityV1,
    retained_group: LinuxProcessGroupRecordV1,
    retained_parent: LinuxThreadRecordV1,
    operation_guard: Option<LinuxTgidOperationGuardV1<'static>>,
    resolved: bool,
}

impl<'a> LinuxThreadLiveOwnedPendingAckV1<'a> {
    /// ACK success publishes LiveOwned but keeps the group operation guard:
    /// section 7.2 releases it only on the exact Kernel admitted receipt or
    /// invalidation.
    fn acknowledge_exact_plan(
        mut self,
        ack: LinuxLifecyclePlanAckIdentityV1,
    ) -> Result<LinuxThreadAwaitingKernelResultV1<'a>, LinuxProcessLifecycleErrorV1> {
        let registry = self.registry;
        let thread = registry.commit_thread_plan_ack(
            self.policy,
            self.request,
            self.plan_ack,
            ack,
            self.thread,
            self.retained_group,
            self.retained_parent,
        )?;
        let operation_guard = self
            .operation_guard
            .take()
            .expect("pending ACK operation guard custody");
        self.resolved = true;
        Ok(LinuxThreadAwaitingKernelResultV1 {
            registry,
            policy: self.policy,
            request: self.request,
            plan_ack: self.plan_ack,
            thread,
            operation_guard: Some(operation_guard),
            resolved: false,
        })
    }

    /// The Kernel refused the exact plan before installing its permit and
    /// then accepted the endpoint's Reject: the child never ran, so this
    /// pending registration retires exactly and the group guard is released
    /// (section 7: a failure before permit consumption restores every
    /// reversible effect). Any drift keeps the fail-closed Drop quarantine.
    fn retire_refused_plan(mut self) -> Result<(), LinuxProcessLifecycleErrorV1> {
        let registry = self.registry;
        registry.retire_refused_thread_plan(
            self.policy,
            self.request,
            self.plan_ack,
            self.thread,
            self.retained_group,
            self.retained_parent,
        )?;
        let operation_guard = self.operation_guard.take();
        self.resolved = true;
        drop(operation_guard);
        Ok(())
    }
}

impl Drop for LinuxThreadLiveOwnedPendingAckV1<'_> {
    fn drop(&mut self) {
        if !self.resolved {
            self.registry
                .quarantine_thread_pending_ack(self.policy, self.request, self.plan_ack);
        }
    }
}

#[must_use = "only the exact Kernel admitted receipt or invalidation may release the group guard"]
struct LinuxThreadAwaitingKernelResultV1<'a> {
    registry: &'a LinuxProcessLifecycleRegistryV1,
    policy: LinuxThreadRegistrationPolicyV1,
    request: LinuxThreadMechanismRequestV1,
    plan_ack: LinuxLifecyclePlanAckIdentityV1,
    thread: LinuxThreadLiveIdentityV1,
    operation_guard: Option<LinuxTgidOperationGuardV1<'static>>,
    resolved: bool,
}

impl LinuxThreadAwaitingKernelResultV1<'_> {
    fn thread(&self) -> LinuxThreadLiveIdentityV1 {
        self.thread
    }

    fn complete_kernel_result(
        mut self,
        result: LinuxCloneKernelResultV1,
    ) -> Result<LinuxThreadCloneCompletionV1, LinuxProcessLifecycleErrorV1> {
        let registry = self.registry;
        let completion = registry.complete_thread_kernel_result(
            self.policy,
            self.request,
            self.plan_ack,
            self.thread,
            result,
        )?;
        let operation_guard = self.operation_guard.take();
        self.resolved = true;
        drop(operation_guard);
        Ok(completion)
    }
}

impl Drop for LinuxThreadAwaitingKernelResultV1<'_> {
    fn drop(&mut self) {
        if !self.resolved {
            self.registry
                .quarantine_thread_awaiting_result(self.policy, self.request);
        }
    }
}

#[must_use = "dropping pre-submit fork custody rolls back and releases the parent guard"]
struct LinuxForkChildRegistrationPreSubmitV1<'a> {
    registry: &'a LinuxProcessLifecycleRegistryV1,
    policy: Option<LinuxForkChildRegistrationPolicyV1>,
    request: Option<LinuxForkChildMechanismRequestV1>,
    resolved: bool,
    operation_guard: Option<LinuxTgidOperationGuardV1<'static>>,
}

impl<'a> LinuxForkChildRegistrationPreSubmitV1<'a> {
    fn into_fork_child_submission(mut self) -> LinuxForkChildRegistrationSubmittedV1<'a> {
        let policy = self.policy.take().expect("pre-submit fork policy custody");
        let request = self
            .request
            .take()
            .expect("pre-submit fork request custody");
        let operation_guard = self
            .operation_guard
            .take()
            .expect("pre-submit fork operation guard custody");
        self.resolved = true;
        LinuxForkChildRegistrationSubmittedV1 {
            registry: self.registry,
            policy,
            request,
            resolved: false,
            operation_guard: Some(operation_guard),
        }
    }
}

impl Drop for LinuxForkChildRegistrationPreSubmitV1<'_> {
    fn drop(&mut self) {
        if !self.resolved {
            if let (Some(policy), Some(request)) = (self.policy, self.request) {
                self.registry.rollback_fork_child(policy, request);
            }
        }
    }
}

#[must_use = "dropping unresolved submitted fork custody quarantines the child group"]
struct LinuxForkChildRegistrationSubmittedV1<'a> {
    registry: &'a LinuxProcessLifecycleRegistryV1,
    policy: LinuxForkChildRegistrationPolicyV1,
    request: LinuxForkChildMechanismRequestV1,
    resolved: bool,
    operation_guard: Option<LinuxTgidOperationGuardV1<'static>>,
}

impl<'a> LinuxForkChildRegistrationSubmittedV1<'a> {
    fn request(&self) -> LinuxForkChildMechanismRequestV1 {
        self.request
    }

    fn commit_pending_ack(
        mut self,
        receipt: LinuxForkChildMechanismReceiptV1,
        plan_ack: LinuxLifecyclePlanAckIdentityV1,
    ) -> Result<LinuxForkChildLiveOwnedPendingAckV1<'a>, LinuxProcessLifecycleErrorV1> {
        let registry = self.registry;
        registry.commit_fork_child_pending(self.policy, self.request, receipt, plan_ack)?;
        let operation_guard = self
            .operation_guard
            .take()
            .expect("submitted fork operation guard custody");
        self.resolved = true;
        Ok(LinuxForkChildLiveOwnedPendingAckV1 {
            registry,
            policy: self.policy,
            request: self.request,
            plan_ack,
            operation_guard: Some(operation_guard),
            resolved: false,
        })
    }
}

impl Drop for LinuxForkChildRegistrationSubmittedV1<'_> {
    fn drop(&mut self) {
        if !self.resolved {
            self.registry.quarantine_fork_child(self.request);
        }
    }
}

#[must_use = "only exact plan ACK success may publish fork child LiveOwned custody"]
struct LinuxForkChildLiveOwnedPendingAckV1<'a> {
    registry: &'a LinuxProcessLifecycleRegistryV1,
    policy: LinuxForkChildRegistrationPolicyV1,
    request: LinuxForkChildMechanismRequestV1,
    plan_ack: LinuxLifecyclePlanAckIdentityV1,
    operation_guard: Option<LinuxTgidOperationGuardV1<'static>>,
    resolved: bool,
}

impl<'a> LinuxForkChildLiveOwnedPendingAckV1<'a> {
    fn acknowledge_exact_plan(
        mut self,
        ack: LinuxLifecyclePlanAckIdentityV1,
    ) -> Result<LinuxForkChildAwaitingKernelResultV1<'a>, LinuxProcessLifecycleErrorV1> {
        let registry = self.registry;
        registry.commit_fork_child_plan_ack(self.policy, self.request, self.plan_ack, ack)?;
        let operation_guard = self
            .operation_guard
            .take()
            .expect("pending ACK fork operation guard custody");
        self.resolved = true;
        Ok(LinuxForkChildAwaitingKernelResultV1 {
            registry,
            policy: self.policy,
            request: self.request,
            plan_ack: self.plan_ack,
            operation_guard: Some(operation_guard),
            resolved: false,
        })
    }

    /// The Kernel refused the exact plan before installing its permit and
    /// then accepted the endpoint's Reject: the child group never ran and no
    /// child fence exists before admission, so the pair retires exactly and
    /// the parent guard is released. Any drift keeps the Drop quarantine.
    fn retire_refused_plan(mut self) -> Result<(), LinuxProcessLifecycleErrorV1> {
        let registry = self.registry;
        registry.retire_refused_fork_child_plan(self.policy, self.request, self.plan_ack)?;
        let operation_guard = self.operation_guard.take();
        self.resolved = true;
        drop(operation_guard);
        Ok(())
    }
}

impl Drop for LinuxForkChildLiveOwnedPendingAckV1<'_> {
    fn drop(&mut self) {
        if !self.resolved {
            self.registry.quarantine_fork_child(self.request);
        }
    }
}

#[must_use = "only the exact Kernel admitted receipt or invalidation may release the parent guard"]
struct LinuxForkChildAwaitingKernelResultV1<'a> {
    registry: &'a LinuxProcessLifecycleRegistryV1,
    policy: LinuxForkChildRegistrationPolicyV1,
    request: LinuxForkChildMechanismRequestV1,
    plan_ack: LinuxLifecyclePlanAckIdentityV1,
    operation_guard: Option<LinuxTgidOperationGuardV1<'static>>,
    resolved: bool,
}

/// Registry half of one applied fork-child Kernel result.
enum LinuxForkChildResultAppliedV1 {
    CopyOnWriteAdmitted {
        process: LinuxProcessLiveIdentityV1,
        leader_thread: LinuxThreadLiveIdentityV1,
    },
    SharedRootAdmitted {
        process: LinuxProcessLiveIdentityV1,
        leader_thread: LinuxThreadLiveIdentityV1,
        child_guard: LinuxTgidOperationGuardV1<'static>,
    },
    Retired,
    Quarantined,
}

#[must_use = "a shared-root completion carries the vfork composite fence"]
enum LinuxForkChildCompletionV1<'a> {
    /// Copy-on-write child admitted on its own root; the parent guard is
    /// released.
    CopyOnWriteAdmitted {
        process: LinuxProcessLiveIdentityV1,
        leader_thread: LinuxThreadLiveIdentityV1,
    },
    /// vfork child admitted on the parent's root; the composite fence keeps
    /// both TGID guards until the child's exec or exit.
    SharedRootAdmitted(LinuxVforkCompositeFenceV1<'a>),
    /// The child never ran; its records are vacated.
    Retired,
    /// Outcome unknown; the child group stays quarantined.
    Quarantined,
}

impl<'a> LinuxForkChildAwaitingKernelResultV1<'a> {
    fn complete_kernel_result(
        mut self,
        result: LinuxCloneKernelResultV1,
    ) -> Result<LinuxForkChildCompletionV1<'a>, LinuxProcessLifecycleErrorV1> {
        let registry = self.registry;
        let policy = self.policy;
        let request = self.request;
        let parent = policy.parent;
        let shared_domain = request.execution_domain;
        let applied =
            registry.complete_fork_child_kernel_result(policy, request, self.plan_ack, result)?;
        let parent_guard = self.operation_guard.take();
        self.resolved = true;
        Ok(match applied {
            LinuxForkChildResultAppliedV1::SharedRootAdmitted {
                process,
                leader_thread,
                child_guard,
            } => LinuxForkChildCompletionV1::SharedRootAdmitted(LinuxVforkCompositeFenceV1 {
                registry,
                parent: LinuxProcessLiveIdentityV1 {
                    tgid: parent.tgid,
                    authority_generation: parent.group_authority_generation,
                    fence_epoch: parent.fence_epoch,
                },
                calling_tid: parent.pid,
                sibling_issuer: policy.sibling_issuer(),
                child: process,
                child_leader: leader_thread,
                execution_domain: shared_domain,
                parent_guard,
                child_guard: Some(child_guard),
                resolved: false,
            }),
            LinuxForkChildResultAppliedV1::CopyOnWriteAdmitted {
                process,
                leader_thread,
            } => {
                drop(parent_guard);
                LinuxForkChildCompletionV1::CopyOnWriteAdmitted {
                    process,
                    leader_thread,
                }
            }
            LinuxForkChildResultAppliedV1::Retired => {
                drop(parent_guard);
                LinuxForkChildCompletionV1::Retired
            }
            LinuxForkChildResultAppliedV1::Quarantined => {
                drop(parent_guard);
                LinuxForkChildCompletionV1::Quarantined
            }
        })
    }
}

impl Drop for LinuxForkChildAwaitingKernelResultV1<'_> {
    fn drop(&mut self) {
        if !self.resolved {
            self.registry.quarantine_fork_child(self.request);
        }
    }
}

/// One composite per parent/child pair. Each owns a separate operation
/// guard on the parent and one on the child until exact exec or exit.
/// Drop quarantines the pair and any remaining V2 siblings.
#[must_use = "the composite fence must be released by the child's exact exec or exit"]
struct LinuxVforkCompositeFenceV1<'a> {
    registry: &'a LinuxProcessLifecycleRegistryV1,
    parent: LinuxProcessLiveIdentityV1,
    calling_tid: u32,
    sibling_issuer: Option<LinuxThreadLiveIdentityV1>,
    child: LinuxProcessLiveIdentityV1,
    child_leader: LinuxThreadLiveIdentityV1,
    execution_domain: LinuxExecutionDomainIdentityV1,
    parent_guard: Option<LinuxTgidOperationGuardV1<'static>>,
    child_guard: Option<LinuxTgidOperationGuardV1<'static>>,
    resolved: bool,
}

impl LinuxVforkCompositeFenceV1<'_> {
    fn parent(&self) -> LinuxProcessLiveIdentityV1 {
        self.parent
    }

    fn child(&self) -> LinuxProcessLiveIdentityV1 {
        self.child
    }

    fn child_leader(&self) -> LinuxThreadLiveIdentityV1 {
        self.child_leader
    }

    /// The child's exec gave it a fresh execution identity: rebind the child
    /// group off the shared root, then release both guards.
    fn release_on_child_exec(
        mut self,
        exec_domain: LinuxExecutionDomainIdentityV1,
    ) -> Result<(), LinuxProcessLifecycleErrorV1> {
        let registry = self.registry;
        registry.rebind_vfork_child_after_exec(
            self.parent,
            self.child,
            self.child_leader,
            self.execution_domain,
            exec_domain,
            self.sibling_issuer,
        )?;
        self.release_guards();
        Ok(())
    }

    /// The child exited while still on the shared root: release both guards
    /// so its terminal preparation can drain.
    fn release_on_child_exit(mut self) -> Result<(), LinuxProcessLifecycleErrorV1> {
        if self.sibling_issuer.is_some() {
            return self.release_and_retire_exited_child();
        }
        let registry = self.registry;
        registry.validate_vfork_pair(
            self.parent,
            self.child,
            self.child_leader,
            self.execution_domain,
        )?;
        self.release_guards();
        Ok(())
    }

    /// For V2 keep the parent guard until retirement commits. Any failure
    /// leaves an unresolved fence, so Drop closes the still-shared set.
    /// Removal condition: owned exit and reap.
    fn release_and_retire_exited_child(mut self) -> Result<(), LinuxProcessLifecycleErrorV1> {
        let registry = self.registry;
        let (parent, child, child_leader, domain) = (
            self.parent,
            self.child,
            self.child_leader,
            self.execution_domain,
        );
        if self.sibling_issuer.is_some() {
            drop(self.child_guard.take());
            registry.retire_exited_vfork_child(
                parent,
                child,
                child_leader,
                domain,
                self.sibling_issuer,
            )?;
            self.release_guards();
            Ok(())
        } else {
            registry.validate_vfork_pair(parent, child, child_leader, domain)?;
            self.release_guards();
            registry.retire_exited_vfork_child(parent, child, child_leader, domain, None)
        }
    }

    fn release_guards(&mut self) {
        let child_guard = self.child_guard.take();
        let parent_guard = self.parent_guard.take();
        self.resolved = true;
        drop(child_guard);
        drop(parent_guard);
    }
}

impl Drop for LinuxVforkCompositeFenceV1<'_> {
    fn drop(&mut self) {
        if !self.resolved {
            self.registry.quarantine_vfork_pair(self.parent, self.child);
        }
    }
}

struct LinuxProcessLifecycleSnapshotV1<'a> {
    process: LinuxProcessLiveIdentityV1,
    parent_pid: u32,
    process_group: u32,
    execution_domain: LinuxExecutionDomainIdentityV1,
    mutation_sequence: u64,
    topology_sequence: u64,
    members_buffer: &'a mut [u32],
    member_count: usize,
    root_members_buffer: &'a mut [u32],
    root_member_count: usize,
}

impl<'a> LinuxProcessLifecycleSnapshotV1<'a> {
    const fn process(&self) -> LinuxProcessLiveIdentityV1 {
        self.process
    }

    const fn parent_pid(&self) -> u32 {
        self.parent_pid
    }

    const fn process_group(&self) -> u32 {
        self.process_group
    }

    const fn execution_domain(&self) -> LinuxExecutionDomainIdentityV1 {
        self.execution_domain
    }

    const fn mutation_sequence(&self) -> u64 {
        self.mutation_sequence
    }

    const fn topology_sequence(&self) -> u64 {
        self.topology_sequence
    }

    fn members(&self) -> &[u32] {
        &self.members_buffer[..self.member_count]
    }

    fn root_members(&self) -> &[u32] {
        &self.root_members_buffer[..self.root_member_count]
    }

    const fn acceptance_eligible(&self) -> bool {
        false
    }

    const fn release_proof(&self) -> bool {
        false
    }
}

/// Non-Copy composite returned only after PREPARING has closed admission and a
/// second lock-local exact-set copy has succeeded. Snapshot and drained fence
/// custody cannot be separated. Silent Drop deliberately leaves PREPARING
/// closed; callers must explicitly abort or advance terminal preparation.
#[must_use = "drained composite must be aborted or advanced; Drop stays fail-closed"]
struct LinuxProcessLifecycleDrainedCompositeV1<'snapshot> {
    snapshot: LinuxProcessLifecycleSnapshotV1<'snapshot>,
    token: LinuxTgidDrainedPreparingTokenV1,
}

impl<'snapshot> LinuxProcessLifecycleDrainedCompositeV1<'snapshot> {
    fn snapshot(&self) -> &LinuxProcessLifecycleSnapshotV1<'snapshot> {
        &self.snapshot
    }

    const fn acceptance_eligible(&self) -> bool {
        false
    }

    const fn release_proof(&self) -> bool {
        false
    }

    fn abort(
        self,
    ) -> Result<
        (),
        LinuxProcessLifecycleAbortFailureV1<LinuxProcessLifecycleDrainedCompositeV1<'snapshot>>,
    > {
        let Self { snapshot, token } = self;
        match token.abort() {
            Ok(()) => Ok(()),
            Err(failure) => {
                let error = failure.error;
                Err(LinuxProcessLifecycleAbortFailureV1 {
                    owner: Self {
                        snapshot,
                        token: failure.into_token(),
                    },
                    error,
                })
            }
        }
    }
}

#[must_use = "revalidation failure retains snapshot and drained fence custody"]
struct LinuxProcessLifecycleRevalidationFailureV1<'snapshot> {
    snapshot: LinuxProcessLifecycleSnapshotV1<'snapshot>,
    token: LinuxTgidDrainedPreparingTokenV1,
    error: LinuxProcessLifecycleErrorV1,
}

impl<'snapshot> LinuxProcessLifecycleRevalidationFailureV1<'snapshot> {
    const fn error(&self) -> LinuxProcessLifecycleErrorV1 {
        self.error
    }

    fn abort(
        self,
    ) -> Result<
        (),
        LinuxProcessLifecycleAbortFailureV1<LinuxProcessLifecycleRevalidationFailureV1<'snapshot>>,
    > {
        let Self {
            snapshot,
            token,
            error: revalidation_error,
        } = self;
        match token.abort() {
            Ok(()) => Ok(()),
            Err(failure) => {
                let error = failure.error;
                Err(LinuxProcessLifecycleAbortFailureV1 {
                    owner: Self {
                        snapshot,
                        token: failure.into_token(),
                        error: revalidation_error,
                    },
                    error,
                })
            }
        }
    }
}

#[must_use = "abort failure retains composite custody"]
struct LinuxProcessLifecycleAbortFailureV1<T> {
    owner: T,
    error: LinuxTgidFenceErrorV1,
}

impl<T> LinuxProcessLifecycleAbortFailureV1<T> {
    const fn error(&self) -> LinuxTgidFenceErrorV1 {
        self.error
    }

    fn into_owner(self) -> T {
        self.owner
    }
}

fn next_nonwrapping(value: u64) -> Option<u64> {
    value.checked_add(1).filter(|next| *next != 0)
}

fn valid_parent(parent_pid: u32, child_tgid: u32) -> bool {
    parent_pid == INIT_REAPER_PLACEHOLDER_PID_V1
        || (is_dynamic_pid_v1(parent_pid) && parent_pid != child_tgid)
}

fn state_conflict(
    state: LinuxProcessLifecycleStateV1,
    exact_identity: bool,
) -> LinuxProcessLifecycleErrorV1 {
    match state {
        LinuxProcessLifecycleStateV1::Vacant => LinuxProcessLifecycleErrorV1::StaleGeneration,
        LinuxProcessLifecycleStateV1::Installing if exact_identity => {
            LinuxProcessLifecycleErrorV1::RegistrationInFlight
        }
        LinuxProcessLifecycleStateV1::LiveOwnedPendingAck if exact_identity => {
            LinuxProcessLifecycleErrorV1::RegistrationInFlight
        }
        LinuxProcessLifecycleStateV1::LiveOwned if exact_identity => {
            LinuxProcessLifecycleErrorV1::AlreadyRegistered
        }
        LinuxProcessLifecycleStateV1::Quarantined if exact_identity => {
            LinuxProcessLifecycleErrorV1::Quarantined
        }
        _ => LinuxProcessLifecycleErrorV1::StaleGeneration,
    }
}

impl LinuxProcessLifecycleRegistryV1 {
    const fn new() -> Self {
        Self {
            inner: Mutex::new(LinuxProcessLifecycleRegistryInnerV1::new()),
        }
    }

    const fn production_origin_count(&self) -> usize {
        LINUX_PROCESS_LIFECYCLE_PRODUCTION_ORIGIN_COUNT_V1
    }

    const fn acceptance_eligible(&self) -> bool {
        false
    }

    const fn release_proof(&self) -> bool {
        false
    }

    fn initial_process_rejection_identity(&self, target_pid: u32) -> Option<(u64, u64)> {
        if !is_dynamic_pid_v1(target_pid) {
            return None;
        }
        let inner = self.inner.lock();
        let slot = pid_slot_v1(target_pid);
        let group = inner.groups[slot];
        let thread = inner.threads[slot];
        (group.state != LinuxProcessLifecycleStateV1::Vacant
            && thread.state != LinuxProcessLifecycleStateV1::Vacant
            && group.leader_pid == target_pid
            && thread.pid == target_pid
            && thread.tgid == target_pid
            && group.authority_generation != 0
            && group.installation_topology_sequence != 0
            && thread.group_authority_generation == group.authority_generation
            && thread.registration_generation == group.authority_generation
            && thread.installation_topology_sequence == group.installation_topology_sequence)
            .then_some((
                group.authority_generation,
                group.installation_topology_sequence,
            ))
    }

    fn reconcile_retired_pristine_initial_generation(
        &self,
        policy: LinuxInitialProcessRegistrationPolicyV1,
    ) -> Result<(), LinuxProcessLifecycleErrorV1> {
        self.reconcile_retired_pristine_initial_with(policy, crate::syscall::observe_exit_status)
    }

    fn reconcile_retired_pristine_initial_with(
        &self,
        policy: LinuxInitialProcessRegistrationPolicyV1,
        observe: impl FnOnce(u32) -> crate::Result<Option<i32>>,
    ) -> Result<(), LinuxProcessLifecycleErrorV1> {
        self.validate_initial_policy(policy)?;
        let index = pid_slot_v1(policy.leader_pid);
        let pristine = |inner: &LinuxProcessLifecycleRegistryInnerV1,
                        group: LinuxProcessGroupRecordV1,
                        leader: LinuxThreadRecordV1| {
            group.state == LinuxProcessLifecycleStateV1::LiveOwned
                && leader.state == LinuxProcessLifecycleStateV1::LiveOwned
                && group.leader_pid == leader.pid
                && leader.pid == leader.tgid
                && is_dynamic_pid_v1(group.leader_pid)
                && pid_slot_v1(group.leader_pid) == index
                && abi::proc::pid_generation_v1(policy.leader_pid)
                    > abi::proc::pid_generation_v1(group.leader_pid)
                && policy.execution_domain != group.execution_domain
                && group.parent_pid == INIT_REAPER_PLACEHOLDER_PID_V1
                && group.process_group == group.leader_pid
                && group.mutation_sequence == 1
                && leader.mutation_sequence == 1
                && leader.clear_child_tid == 0
                && group.execution_domain == leader.execution_domain
                && group.authority_generation != 0
                && group.authority_generation == leader.group_authority_generation
                && group.authority_generation == leader.registration_generation
                && group.installation_topology_sequence != 0
                && group.installation_topology_sequence == leader.installation_topology_sequence
                && group.mechanism_generation != 0
                && group.mechanism_generation == leader.mechanism_generation
                && !group.mechanism_plan_digest.is_zero()
                && group.mechanism_plan_digest == leader.mechanism_plan_digest
                && group.fence_epoch != 0
                && group.fence_epoch == leader.fence_epoch
                && !inner.threads.iter().enumerate().any(|(slot, thread)| {
                    slot != index
                        && thread.state != LinuxProcessLifecycleStateV1::Vacant
                        && (thread.tgid == group.leader_pid
                            || thread.execution_domain == group.execution_domain)
                })
                && !inner.groups.iter().enumerate().any(|(slot, other)| {
                    slot != index
                        && other.state != LinuxProcessLifecycleStateV1::Vacant
                        && (other.parent_pid == group.leader_pid
                            || other.process_group == group.leader_pid
                            || other.execution_domain == group.execution_domain)
                })
        };
        let (group, leader) = {
            let inner = self.inner.lock();
            let group = inner.groups[index];
            let leader = inner.threads[index];
            if !pristine(&inner, group, leader) {
                return Ok(());
            }
            (group, leader)
        };
        // No registry/fence lock crosses the Kernel query. Pending status,
        // unsupported features and errors cannot authorize metadata removal.
        if observe(group.leader_pid) != Err(crate::Error::NotFound) {
            return Ok(());
        }
        let mut inner = self.inner.lock();
        if inner.groups[index] != group
            || inner.threads[index] != leader
            || !pristine(&inner, group, leader)
        {
            return Err(LinuxProcessLifecycleErrorV1::SnapshotDrift);
        }
        let next = next_nonwrapping(inner.topology_sequence)
            .ok_or(LinuxProcessLifecycleErrorV1::TopologySequenceExhausted)?;
        let absent = RetiredPristineInitialRegistrationV1 {
            identity: LinuxTgidLiveIdentityV1 {
                tgid: group.leader_pid,
                epoch: group.fence_epoch,
            },
        };
        let fence = linux_tgid_generation_fence_v1().prepare_pristine_absent_reclaim(&absent)?;
        inner.groups[index] = LinuxProcessGroupRecordV1::vacant();
        inner.threads[index] = LinuxThreadRecordV1::vacant();
        inner.topology_sequence = next;
        fence.commit_infallible();
        Ok(())
    }

    /// A ThreadClone offer reserves its closed child PID in a ProcTable slot
    /// the Kernel has released, so an older-generation thread record left in
    /// that slot names a thread that already exited: until A5 a Linux exit
    /// runs in the Kernel personality and never reaches this registry. Only a
    /// live non-leader thread record of an older generation is retired, and
    /// only after the Kernel reports its exact full PID exited or absent (a
    /// non-leader thread leaves no zombie). Any other occupant is left for the
    /// registration to refuse.
    fn reclaim_released_thread_slot_v1(
        &self,
        reserved_pid: u32,
    ) -> Result<(), LinuxProcessLifecycleErrorV1> {
        self.reclaim_released_thread_slot_with(reserved_pid, crate::syscall::observe_exit_status)
    }

    fn reclaim_released_thread_slot_with(
        &self,
        reserved_pid: u32,
        observe: impl FnOnce(u32) -> crate::Result<Option<i32>>,
    ) -> Result<(), LinuxProcessLifecycleErrorV1> {
        if !is_dynamic_pid_v1(reserved_pid) {
            return Err(LinuxProcessLifecycleErrorV1::InvalidPid);
        }
        let index = pid_slot_v1(reserved_pid);
        let released = |inner: &LinuxProcessLifecycleRegistryInnerV1,
                        thread: LinuxThreadRecordV1| {
            thread.state == LinuxProcessLifecycleStateV1::LiveOwned
                && inner.groups[index].state == LinuxProcessLifecycleStateV1::Vacant
                && thread.pid != thread.tgid
                && !inner.groups.iter().any(|g| g.is_suspended_caller(thread))
                && is_dynamic_pid_v1(thread.pid)
                && pid_slot_v1(thread.pid) == index
                && abi::proc::pid_generation_v1(thread.pid)
                    < abi::proc::pid_generation_v1(reserved_pid)
        };
        let stale = {
            let inner = self.inner.lock();
            let thread = inner.threads[index];
            if !released(&inner, thread) {
                return Ok(());
            }
            thread
        };
        // No registry lock crosses the Kernel query; a live or unknown
        // answer authorizes nothing.
        match observe(stale.pid) {
            Ok(Some(_)) | Err(crate::Error::NotFound) => {}
            _ => return Ok(()),
        }
        let mut inner = self.inner.lock();
        if inner.threads[index] != stale || !released(&inner, stale) {
            return Err(LinuxProcessLifecycleErrorV1::SnapshotDrift);
        }
        let next = next_nonwrapping(inner.topology_sequence)
            .ok_or(LinuxProcessLifecycleErrorV1::TopologySequenceExhausted)?;
        let group_slot = pid_slot_v1(stale.tgid);
        let group_present = inner.groups[group_slot].state != LinuxProcessLifecycleStateV1::Vacant
            && inner.groups[group_slot].leader_pid == stale.tgid;
        if group_present {
            self.next_group_mutation_or_quarantine(&mut inner, stale.tgid)?;
        }
        inner.threads[index] = LinuxThreadRecordV1::vacant();
        inner.topology_sequence = next;
        Ok(())
    }

    /// A newer full PID is already reserved by the Kernel. Retire stale
    /// LinuxCompat records in that slot only after exact terminal observation
    /// of the old group, any dependent children, and their retained threads.
    fn reclaim_released_slot_v1(
        &self,
        reserved_pid: u32,
    ) -> Result<(), LinuxProcessLifecycleErrorV1> {
        self.reclaim_released_thread_slot_v1(reserved_pid)?;
        self.reclaim_released_process_slot_with(reserved_pid, crate::syscall::observe_exit_status)?;
        self.retire_exited_parent_with(reserved_pid, crate::syscall::observe_exit_status)
    }

    /// The slot is still held by an exited process whose children, or the
    /// members of the process group it led, live on: a program that was
    /// stopped before what it had started. Only that process is retired, once
    /// each of its threads is observed exited. Its children pass to init. A
    /// member keeps its PGID, a full PID that no later process is given.
    fn retire_exited_parent_with(
        &self,
        reserved_pid: u32,
        mut observe: impl FnMut(u32) -> crate::Result<Option<i32>>,
    ) -> Result<(), LinuxProcessLifecycleErrorV1> {
        if !is_dynamic_pid_v1(reserved_pid) {
            return Err(LinuxProcessLifecycleErrorV1::InvalidPid);
        }
        let (sequence, former) = {
            let inner = self.inner.lock();
            let Some(former) = Self::separable_former_process(&inner, reserved_pid)? else {
                return Ok(());
            };
            (inner.topology_sequence, former)
        };
        // As in every other retirement, no registry lock crosses the Kernel
        // query, and a live or unknown answer authorizes nothing.
        for thread in &former.members {
            match observe(thread.pid) {
                Ok(Some(_)) | Err(crate::Error::NotFound) => {}
                _ => return Ok(()),
            }
        }
        let children = {
            let inner = self.inner.lock();
            let mut children = alloc::vec::Vec::new();
            for child in &inner.groups {
                if child.state == LinuxProcessLifecycleStateV1::Vacant
                    || child.parent_pid != former.record.leader_pid
                {
                    continue;
                }
                let next = next_nonwrapping(child.mutation_sequence)
                    .ok_or(LinuxProcessLifecycleErrorV1::MutationSequenceExhausted)?;
                children
                    .try_reserve(1)
                    .map_err(|_| LinuxProcessLifecycleErrorV1::SnapshotCapacityExceeded)?;
                children.push((*child, next));
            }
            children
        };
        let mut guards = alloc::vec::Vec::new();
        guards
            .try_reserve_exact(children.len())
            .map_err(|_| LinuxProcessLifecycleErrorV1::SnapshotCapacityExceeded)?;
        for (child, _) in &children {
            guards.push(
                linux_tgid_generation_fence_v1()
                    .admit_operation(child.leader_pid, child.fence_epoch)?,
            );
        }
        let mut inner = self.inner.lock();
        if inner.topology_sequence != sequence
            || Self::separable_former_process(&inner, reserved_pid)?.as_ref() != Some(&former)
            || children
                .iter()
                .any(|(child, _)| inner.groups[pid_slot_v1(child.leader_pid)] != *child)
        {
            return Err(LinuxProcessLifecycleErrorV1::SnapshotDrift);
        }
        let next = next_nonwrapping(sequence)
            .ok_or(LinuxProcessLifecycleErrorV1::TopologySequenceExhausted)?;
        let absent = RetiredPristineInitialRegistrationV1 {
            identity: LinuxTgidLiveIdentityV1 {
                tgid: former.record.leader_pid,
                epoch: former.record.fence_epoch,
            },
        };
        let fence = linux_tgid_generation_fence_v1().prepare_pristine_absent_reclaim(&absent)?;
        let led = former.record.process_group == former.record.leader_pid;
        let epoch = if led {
            0
        } else {
            Self::inherited_group_epoch(&inner, former.record)
        };
        for (child, mutation) in children {
            let record = &mut inner.groups[pid_slot_v1(child.leader_pid)];
            record.parent_pid = INIT_REAPER_PLACEHOLDER_PID_V1;
            record.adopted_group_epoch = if child.process_group == former.record.process_group {
                epoch
            } else {
                0
            };
            record.mutation_sequence = mutation;
        }
        for thread in &former.members {
            inner.threads[pid_slot_v1(thread.pid)] = LinuxThreadRecordV1::vacant();
        }
        inner.groups[pid_slot_v1(former.record.leader_pid)] = LinuxProcessGroupRecordV1::vacant();
        inner.topology_sequence = next;
        fence.commit_infallible();
        Ok(())
    }

    /// The older process in the slot of `reserved_pid` when it can be retired
    /// apart from what refers to it: every child and every member of its
    /// process group is settled, and none shares its execution domain (a
    /// vfork child has its own custody).
    fn separable_former_process(
        inner: &LinuxProcessLifecycleRegistryInnerV1,
        reserved_pid: u32,
    ) -> Result<Option<ReleasedProcessGroup>, LinuxProcessLifecycleErrorV1> {
        let slot = pid_slot_v1(reserved_pid);
        let record = inner.groups[slot];
        if !Self::is_older_occupant(record, reserved_pid) {
            return Ok(None);
        }
        let Some(members) = Self::exact_group_members(inner, record)? else {
            return Ok(None);
        };
        let unsettled = inner.groups.iter().enumerate().any(|(index, other)| {
            index != slot
                && other.state != LinuxProcessLifecycleStateV1::Vacant
                && (other.execution_domain == record.execution_domain
                    || ((other.parent_pid == record.leader_pid
                        || other.process_group == record.leader_pid)
                        && (other.state != LinuxProcessLifecycleStateV1::LiveOwned
                            || other.fence_epoch == 0
                            || !is_dynamic_pid_v1(other.leader_pid)
                            || pid_slot_v1(other.leader_pid) != index)))
        });
        Ok((!unsettled).then_some(ReleasedProcessGroup { record, members }))
    }

    /// A live record of an earlier generation than `reserved_pid`, in the slot
    /// the Kernel gave to `reserved_pid`.
    fn is_older_occupant(record: LinuxProcessGroupRecordV1, reserved_pid: u32) -> bool {
        record.state == LinuxProcessLifecycleStateV1::LiveOwned
            && is_dynamic_pid_v1(record.leader_pid)
            && pid_slot_v1(record.leader_pid) == pid_slot_v1(reserved_pid)
            && abi::proc::pid_generation_v1(record.leader_pid)
                < abi::proc::pid_generation_v1(reserved_pid)
    }

    /// The leader and then the other threads of `group`, or none when one of
    /// their records does not agree with it exactly.
    fn exact_group_members(
        inner: &LinuxProcessLifecycleRegistryInnerV1,
        group: LinuxProcessGroupRecordV1,
    ) -> Result<Option<alloc::vec::Vec<LinuxThreadRecordV1>>, LinuxProcessLifecycleErrorV1> {
        let slot = pid_slot_v1(group.leader_pid);
        let leader = inner.threads[slot];
        if group.state != LinuxProcessLifecycleStateV1::LiveOwned
            || group.fence_epoch == 0
            || group.authority_generation == 0
            || !group.execution_domain.is_valid()
            || leader.pid != group.leader_pid
            || leader.tgid != leader.pid
        {
            return Ok(None);
        }
        let mut members = alloc::vec::Vec::new();
        let others = inner.threads.iter().enumerate().filter(|(index, thread)| {
            *index != slot
                && thread.state != LinuxProcessLifecycleStateV1::Vacant
                && thread.tgid == group.leader_pid
        });
        for (index, thread) in core::iter::once((slot, &leader)).chain(others) {
            if thread.state != LinuxProcessLifecycleStateV1::LiveOwned
                || !is_dynamic_pid_v1(thread.pid)
                || pid_slot_v1(thread.pid) != index
                || thread.fence_epoch != group.fence_epoch
                || thread.group_authority_generation != group.authority_generation
                || thread.execution_domain != group.execution_domain
                || (index != slot
                    && inner.groups[index].state != LinuxProcessLifecycleStateV1::Vacant)
            {
                return Ok(None);
            }
            members
                .try_reserve(1)
                .map_err(|_| LinuxProcessLifecycleErrorV1::SnapshotCapacityExceeded)?;
            members.push(*thread);
        }
        Ok(Some(members))
    }

    /// Follow exact parent identities to the process group leader while the old
    /// tree is still intact. An earlier adoption can bridge a missing parent,
    /// but shared PGID or init parentage by itself proves no such relationship.
    fn inherited_group_epoch(
        inner: &LinuxProcessLifecycleRegistryInnerV1,
        mut current: LinuxProcessGroupRecordV1,
    ) -> u32 {
        let pgid = current.process_group;
        if !is_dynamic_pid_v1(pgid) {
            return 0;
        }
        let leader = &inner.groups[pid_slot_v1(pgid)];
        if leader.leader_pid != pgid
            || leader.process_group != pgid
            || leader.state != LinuxProcessLifecycleStateV1::LiveOwned
            || leader.fence_epoch == 0
        {
            return 0;
        }
        for _ in 0..inner.groups.len() {
            if current.state != LinuxProcessLifecycleStateV1::LiveOwned
                || current.process_group != pgid
                || current.fence_epoch == 0
            {
                break;
            }
            if current.leader_pid == pgid
                || (current.parent_pid == INIT_REAPER_PLACEHOLDER_PID_V1
                    && current.adopted_group_epoch == leader.fence_epoch)
            {
                return leader.fence_epoch;
            }
            let parent = current.parent_pid;
            if !is_dynamic_pid_v1(parent) {
                break;
            }
            current = inner.groups[pid_slot_v1(parent)];
            if current.leader_pid != parent {
                break;
            }
        }
        0
    }

    /// When the kernel offers a recycled PID, adopt live children of the
    /// former process after all its threads have verifiably exited. Retain
    /// each child's process group, execution domain, and generation fence.
    fn adopt_orphans_in_recycled_slot_with(
        &self,
        reserved_pid: u32,
        mut observe: impl FnMut(u32) -> crate::Result<Option<i32>>,
    ) -> Result<(), LinuxProcessLifecycleErrorV1> {
        if !is_dynamic_pid_v1(reserved_pid) {
            return Err(LinuxProcessLifecycleErrorV1::InvalidPid);
        }
        let (sequence, tree) = {
            let inner = self.inner.lock();
            let Some(tree) = Self::released_process_tree(&inner, reserved_pid)? else {
                return Ok(());
            };
            if tree.len() < 2 {
                return Ok(());
            }
            (inner.topology_sequence, tree)
        };
        let former = tree[0].record;
        for thread in &tree[0].members {
            match observe(thread.pid) {
                Ok(Some(_)) | Err(crate::Error::NotFound) => {}
                _ => return Ok(()),
            }
        }
        let mut children = alloc::vec::Vec::new();
        for group in tree
            .iter()
            .skip(1)
            .filter(|g| g.record.parent_pid == former.leader_pid)
        {
            // A shared-root vfork has its own custody and completion protocol.
            if group.record.execution_domain == former.execution_domain {
                return Ok(());
            }
            let mut live = false;
            for thread in &group.members {
                match observe(thread.pid) {
                    Ok(None) => live = true,
                    Ok(Some(_)) | Err(crate::Error::NotFound) => {}
                    _ => return Ok(()),
                }
            }
            if live {
                let next = next_nonwrapping(group.record.mutation_sequence)
                    .ok_or(LinuxProcessLifecycleErrorV1::MutationSequenceExhausted)?;
                children
                    .try_reserve(1)
                    .map_err(|_| LinuxProcessLifecycleErrorV1::SnapshotCapacityExceeded)?;
                children.push((group.record, next));
            }
        }
        if children.is_empty() {
            return Ok(());
        }
        let mut guards = alloc::vec::Vec::new();
        guards
            .try_reserve_exact(children.len())
            .map_err(|_| LinuxProcessLifecycleErrorV1::SnapshotCapacityExceeded)?;
        for (child, _) in &children {
            guards.push(
                linux_tgid_generation_fence_v1()
                    .admit_operation(child.leader_pid, child.fence_epoch)?,
            );
        }
        let mut inner = self.inner.lock();
        if inner.topology_sequence != sequence
            || Self::released_process_tree(&inner, reserved_pid)?.as_ref() != Some(&tree)
        {
            return Err(LinuxProcessLifecycleErrorV1::SnapshotDrift);
        }
        let next = next_nonwrapping(sequence)
            .ok_or(LinuxProcessLifecycleErrorV1::TopologySequenceExhausted)?;
        let epoch = Self::inherited_group_epoch(&inner, former);
        for (child, mutation) in children {
            let record = &mut inner.groups[pid_slot_v1(child.leader_pid)];
            record.parent_pid = INIT_REAPER_PLACEHOLDER_PID_V1;
            record.adopted_group_epoch = if child.process_group == former.process_group {
                epoch
            } else {
                0
            };
            record.mutation_sequence = mutation;
        }
        inner.topology_sequence = next;
        Ok(())
    }

    fn reclaim_released_process_slot_with(
        &self,
        reserved_pid: u32,
        mut observe: impl FnMut(u32) -> crate::Result<Option<i32>>,
    ) -> Result<(), LinuxProcessLifecycleErrorV1> {
        if !is_dynamic_pid_v1(reserved_pid) {
            return Err(LinuxProcessLifecycleErrorV1::InvalidPid);
        }
        let (sequence, groups) = {
            let inner = self.inner.lock();
            let Some(groups) = Self::released_process_tree(&inner, reserved_pid)? else {
                return Ok(());
            };
            (inner.topology_sequence, groups)
        };
        // A full PID which has exited or disappeared cannot become live again.
        // A live or unknown answer leaves every group and fence untouched.
        for group in &groups {
            for thread in &group.members {
                match observe(thread.pid) {
                    Ok(Some(_)) | Err(crate::Error::NotFound) => {}
                    _ => return Ok(()),
                }
            }
        }
        let mut inner = self.inner.lock();
        if inner.topology_sequence != sequence
            || Self::released_process_tree(&inner, reserved_pid)?.as_ref() != Some(&groups)
        {
            return Err(LinuxProcessLifecycleErrorV1::SnapshotDrift);
        }
        let next = next_nonwrapping(sequence)
            .ok_or(LinuxProcessLifecycleErrorV1::TopologySequenceExhausted)?;
        // Take every exact fence before the first removal. A failed acquisition
        // drops the preceding owners, reopening those fences without any writes.
        let mut fences = alloc::vec::Vec::new();
        fences
            .try_reserve_exact(groups.len())
            .map_err(|_| LinuxProcessLifecycleErrorV1::SnapshotCapacityExceeded)?;
        for group in groups.iter().rev() {
            let absent = RetiredPristineInitialRegistrationV1 {
                identity: LinuxTgidLiveIdentityV1 {
                    tgid: group.record.leader_pid,
                    epoch: group.record.fence_epoch,
                },
            };
            fences.push(linux_tgid_generation_fence_v1().prepare_pristine_absent_reclaim(&absent)?);
        }
        for group in groups.iter().rev() {
            for thread in &group.members {
                inner.threads[pid_slot_v1(thread.pid)] = LinuxThreadRecordV1::vacant();
            }
            inner.groups[pid_slot_v1(group.record.leader_pid)] =
                LinuxProcessGroupRecordV1::vacant();
        }
        inner.topology_sequence = next;
        for fence in fences {
            fence.commit_infallible();
        }
        Ok(())
    }

    /// Snapshot the parent-child tree, including its previously adopted branches
    /// when recycling their original leader. Outside PGID references still veto
    /// retirement, even if the referring process would appear to have exited.
    fn released_process_tree(
        inner: &LinuxProcessLifecycleRegistryInnerV1,
        reserved_pid: u32,
    ) -> Result<Option<alloc::vec::Vec<ReleasedProcessGroup>>, LinuxProcessLifecycleErrorV1> {
        let root_slot = pid_slot_v1(reserved_pid);
        let root = inner.groups[root_slot];
        if !Self::is_older_occupant(root, reserved_pid) || root.sharing(inner) {
            return Ok(None);
        }
        let capacity = |_| LinuxProcessLifecycleErrorV1::SnapshotCapacityExceeded;
        let mut groups = alloc::vec::Vec::new();
        groups.try_reserve(1).map_err(capacity)?;
        groups.push(ReleasedProcessGroup {
            record: root,
            members: alloc::vec::Vec::new(),
        });
        let mut included = [0u64; PID_SLOT_COUNT_V1.div_ceil(64)];
        included[root_slot / 64] |= 1 << (root_slot % 64);
        let mut next = 0;
        while next < groups.len() {
            let group = groups[next].record;
            let Some(members) = Self::exact_group_members(inner, group)? else {
                return Ok(None);
            };
            groups[next].members = members;
            for (child_slot, child) in inner.groups.iter().enumerate() {
                if child.state == LinuxProcessLifecycleStateV1::Vacant {
                    continue;
                }
                let adopted = next == 0
                    && root.process_group == root.leader_pid
                    && child.parent_pid == INIT_REAPER_PLACEHOLDER_PID_V1
                    && child.process_group == root.leader_pid
                    && child.adopted_group_epoch == root.fence_epoch;
                if child.parent_pid != group.leader_pid && !adopted {
                    continue;
                }
                let bit = 1u64 << (child_slot % 64);
                if !is_dynamic_pid_v1(child.leader_pid)
                    || pid_slot_v1(child.leader_pid) != child_slot
                    || included[child_slot / 64] & bit != 0
                {
                    return Ok(None);
                }
                included[child_slot / 64] |= bit;
                groups.try_reserve(1).map_err(capacity)?;
                groups.push(ReleasedProcessGroup {
                    record: *child,
                    members: alloc::vec::Vec::new(),
                });
            }
            next += 1;
        }
        for (slot, other) in inner.groups.iter().enumerate() {
            if other.state == LinuxProcessLifecycleStateV1::Vacant
                || included[slot / 64] & (1 << (slot % 64)) != 0
            {
                continue;
            }
            let referenced = pid_slot_v1(other.process_group);
            if included[referenced / 64] & (1 << (referenced % 64)) != 0
                && inner.groups[referenced].leader_pid == other.process_group
            {
                return Ok(None);
            }
        }
        Ok(Some(groups))
    }

    fn prepare_initial_process_registration(
        &self,
        policy: LinuxInitialProcessRegistrationPolicyV1,
    ) -> Result<LinuxProcessRegistrationPreSubmitV1<'_>, LinuxProcessLifecycleErrorV1> {
        self.validate_initial_policy(policy)?;
        let slot = pid_slot_v1(policy.leader_pid);
        let mut inner = self.inner.lock();

        for pid in [policy.parent_pid, policy.process_group] {
            let target = inner.groups[pid_slot_v1(pid)];
            if target.leader_pid == pid && target.sibling_issuer.is_some() {
                return Err(LinuxProcessLifecycleErrorV1::SharedExecutionDomain);
            }
        }
        let group = inner.groups[slot];
        if group.state != LinuxProcessLifecycleStateV1::Vacant {
            return Err(state_conflict(
                group.state,
                group.leader_pid == policy.leader_pid,
            ));
        }
        let thread = inner.threads[slot];
        if thread.state != LinuxProcessLifecycleStateV1::Vacant {
            return Err(state_conflict(
                thread.state,
                thread.pid == policy.leader_pid,
            ));
        }
        self.validate_parent_and_process_group_locked(&inner, policy)?;

        let authority_generation = next_nonwrapping(inner.authority_sequence)
            .ok_or(LinuxProcessLifecycleErrorV1::AuthoritySequenceExhausted)?;
        let topology_sequence = next_nonwrapping(inner.topology_sequence)
            .ok_or(LinuxProcessLifecycleErrorV1::TopologySequenceExhausted)?;
        inner.authority_sequence = authority_generation;
        inner.topology_sequence = topology_sequence;

        inner.groups[slot] = LinuxProcessGroupRecordV1 {
            state: LinuxProcessLifecycleStateV1::Installing,
            sibling_issuer: None,
            leader_pid: policy.leader_pid,
            parent_pid: policy.parent_pid,
            process_group: policy.process_group,
            execution_domain: policy.execution_domain,
            authority_generation,
            fence_epoch: 0,
            adopted_group_epoch: 0,
            mutation_sequence: 1,
            installation_topology_sequence: topology_sequence,
            mechanism_generation: 0,
            mechanism_plan_digest: Digest256::zero(),
        };
        inner.threads[slot] = LinuxThreadRecordV1 {
            state: LinuxProcessLifecycleStateV1::Installing,
            pid: policy.leader_pid,
            tgid: policy.leader_pid,
            execution_domain: policy.execution_domain,
            group_authority_generation: authority_generation,
            fence_epoch: 0,
            registration_generation: authority_generation,
            mutation_sequence: 1,
            installation_topology_sequence: topology_sequence,
            clear_child_tid: 0,
            mechanism_generation: 0,
            mechanism_plan_digest: Digest256::zero(),
        };

        Ok(LinuxProcessRegistrationPreSubmitV1 {
            registry: self,
            policy: Some(policy),
            request: Some(LinuxInitialProcessMechanismRequestV1 {
                registration_nonce: authority_generation,
                target_pid: policy.leader_pid,
                execution_domain: policy.execution_domain,
                topology_sequence,
            }),
            resolved: false,
        })
    }

    fn begin_thread_registration(
        &self,
        parent: LinuxThreadLiveIdentityV1,
        child_pid: u32,
        clear_child_tid: u64,
    ) -> Result<LinuxThreadRegistrationPreSubmitV1<'_>, LinuxProcessLifecycleErrorV1> {
        if !is_dynamic_pid_v1(child_pid) {
            return Err(LinuxProcessLifecycleErrorV1::InvalidPid);
        }
        if clear_child_tid % 4 != 0 {
            return Err(LinuxProcessLifecycleErrorV1::InvalidClearChildTid);
        }
        let operation_guard =
            linux_tgid_generation_fence_v1().admit_operation(parent.tgid, parent.fence_epoch)?;
        let mut inner = self.inner.lock();
        let group_slot = pid_slot_v1(parent.tgid);
        let group = self.validate_group_locked(
            &inner,
            LinuxProcessLiveIdentityV1 {
                tgid: parent.tgid,
                authority_generation: parent.group_authority_generation,
                fence_epoch: parent.fence_epoch,
            },
        )?;
        self.validate_thread_locked(&inner, parent)?;
        if group.sibling_issuer.is_some() {
            return Err(LinuxProcessLifecycleErrorV1::SharedExecutionDomain);
        }
        self.ensure_no_installing_thread_locked(&inner, parent.tgid)?;

        let child_slot = pid_slot_v1(child_pid);
        let child = inner.threads[child_slot];
        if child.state != LinuxProcessLifecycleStateV1::Vacant {
            return Err(state_conflict(child.state, child.pid == child_pid));
        }

        let Some(registration_generation) = next_nonwrapping(inner.authority_sequence) else {
            self.quarantine_group_locked(&mut inner, parent.tgid);
            return Err(LinuxProcessLifecycleErrorV1::AuthoritySequenceExhausted);
        };
        let Some(topology_sequence) = next_nonwrapping(inner.topology_sequence) else {
            self.quarantine_group_locked(&mut inner, parent.tgid);
            return Err(LinuxProcessLifecycleErrorV1::TopologySequenceExhausted);
        };
        let Some(mutation_sequence) = next_nonwrapping(group.mutation_sequence) else {
            self.quarantine_group_locked(&mut inner, parent.tgid);
            return Err(LinuxProcessLifecycleErrorV1::MutationSequenceExhausted);
        };
        inner.authority_sequence = registration_generation;
        inner.topology_sequence = topology_sequence;
        inner.groups[group_slot].mutation_sequence = mutation_sequence;
        inner.threads[child_slot] = LinuxThreadRecordV1 {
            state: LinuxProcessLifecycleStateV1::Installing,
            pid: child_pid,
            tgid: parent.tgid,
            execution_domain: group.execution_domain,
            group_authority_generation: group.authority_generation,
            fence_epoch: group.fence_epoch,
            registration_generation,
            mutation_sequence: 1,
            installation_topology_sequence: topology_sequence,
            clear_child_tid,
            mechanism_generation: 0,
            mechanism_plan_digest: Digest256::zero(),
        };

        Ok(LinuxThreadRegistrationPreSubmitV1 {
            registry: self,
            policy: Some(LinuxThreadRegistrationPolicyV1 {
                parent,
                child_pid,
                clear_child_tid,
            }),
            request: Some(LinuxThreadMechanismRequestV1 {
                registration_nonce: registration_generation,
                parent_pid: parent.pid,
                child_pid,
                tgid: parent.tgid,
                execution_domain: group.execution_domain,
                group_mutation_sequence: mutation_sequence,
                topology_sequence,
            }),
            resolved: false,
            operation_guard: Some(operation_guard),
        })
    }

    /// Prepares the new Linux thread group of a clone without CLONE_THREAD.
    /// The parent group's operation guard is retained from here until the
    /// exact Kernel result (or, for vfork, inside the composite fence).
    fn begin_fork_child_registration(
        &self,
        policy: LinuxForkChildRegistrationPolicyV1,
    ) -> Result<LinuxForkChildRegistrationPreSubmitV1<'_>, LinuxProcessLifecycleErrorV1> {
        let parent = policy.parent;
        if !is_dynamic_pid_v1(policy.child_pid)
            || policy.child_pid == parent.pid
            || policy.child_pid == parent.tgid
        {
            return Err(LinuxProcessLifecycleErrorV1::InvalidPid);
        }
        if policy.clear_child_tid % 4 != 0 {
            return Err(LinuxProcessLifecycleErrorV1::InvalidClearChildTid);
        }
        let operation_guard =
            linux_tgid_generation_fence_v1().admit_operation(parent.tgid, parent.fence_epoch)?;
        let mut inner = self.inner.lock();
        let group = self.validate_group_locked(
            &inner,
            LinuxProcessLiveIdentityV1 {
                tgid: parent.tgid,
                authority_generation: parent.group_authority_generation,
                fence_epoch: parent.fence_epoch,
            },
        )?;
        self.validate_thread_locked(&inner, parent)?;
        if group.sibling_issuer.is_some() {
            return Err(LinuxProcessLifecycleErrorV1::SharedExecutionDomain);
        }
        self.ensure_no_installing_thread_locked(&inner, parent.tgid)?;

        let child_slot = pid_slot_v1(policy.child_pid);
        let child_group = inner.groups[child_slot];
        if child_group.state != LinuxProcessLifecycleStateV1::Vacant {
            return Err(state_conflict(
                child_group.state,
                child_group.leader_pid == policy.child_pid,
            ));
        }
        let child_thread = inner.threads[child_slot];
        if child_thread.state != LinuxProcessLifecycleStateV1::Vacant {
            return Err(state_conflict(
                child_thread.state,
                child_thread.pid == policy.child_pid,
            ));
        }
        let execution_domain = match policy.address_space {
            LinuxForkChildAddressSpaceV1::CopyOnWrite => LinuxExecutionDomainIdentityV1::invalid(),
            LinuxForkChildAddressSpaceV1::SharedRootVfork => {
                // The parent's root must not already be shared: this pair and
                // nothing wider.
                if !Self::vfork_pair_domain_is_exclusive_locked(
                    &inner,
                    group.execution_domain,
                    parent.tgid,
                    None,
                ) {
                    return Err(LinuxProcessLifecycleErrorV1::SharedExecutionDomain);
                }
                group.execution_domain
            }
            LinuxForkChildAddressSpaceV1::SharedRootSiblingsV2 => {
                if !self.vfork_siblings_valid(&inner, group.execution_domain, parent, None) {
                    return Err(LinuxProcessLifecycleErrorV1::SharedExecutionDomain);
                }
                group.execution_domain
            }
        };

        let authority_generation = next_nonwrapping(inner.authority_sequence)
            .ok_or(LinuxProcessLifecycleErrorV1::AuthoritySequenceExhausted)?;
        let topology_sequence = next_nonwrapping(inner.topology_sequence)
            .ok_or(LinuxProcessLifecycleErrorV1::TopologySequenceExhausted)?;
        inner.authority_sequence = authority_generation;
        inner.topology_sequence = topology_sequence;

        inner.groups[child_slot] = LinuxProcessGroupRecordV1 {
            state: LinuxProcessLifecycleStateV1::Installing,
            sibling_issuer: policy.sibling_issuer(),
            leader_pid: policy.child_pid,
            parent_pid: parent.tgid,
            process_group: group.process_group,
            execution_domain,
            authority_generation,
            fence_epoch: 0,
            adopted_group_epoch: 0,
            mutation_sequence: 1,
            installation_topology_sequence: topology_sequence,
            mechanism_generation: 0,
            mechanism_plan_digest: Digest256::zero(),
        };
        inner.threads[child_slot] = LinuxThreadRecordV1 {
            state: LinuxProcessLifecycleStateV1::Installing,
            pid: policy.child_pid,
            tgid: policy.child_pid,
            execution_domain,
            group_authority_generation: authority_generation,
            fence_epoch: 0,
            registration_generation: authority_generation,
            mutation_sequence: 1,
            installation_topology_sequence: topology_sequence,
            clear_child_tid: policy.clear_child_tid,
            mechanism_generation: 0,
            mechanism_plan_digest: Digest256::zero(),
        };

        Ok(LinuxForkChildRegistrationPreSubmitV1 {
            registry: self,
            policy: Some(policy),
            request: Some(LinuxForkChildMechanismRequestV1 {
                registration_nonce: authority_generation,
                parent_pid: parent.pid,
                parent_tgid: parent.tgid,
                child_pid: policy.child_pid,
                process_group: group.process_group,
                execution_domain,
                topology_sequence,
            }),
            resolved: false,
            operation_guard: Some(operation_guard),
        })
    }

    fn resolve_live_thread(
        &self,
        pid: u32,
    ) -> Result<LinuxThreadLiveIdentityV1, LinuxProcessLifecycleErrorV1> {
        if !is_dynamic_pid_v1(pid) {
            return Err(LinuxProcessLifecycleErrorV1::InvalidPid);
        }
        let inner = self.inner.lock();
        let record = inner.threads[pid_slot_v1(pid)];
        if record.pid != pid {
            return Err(LinuxProcessLifecycleErrorV1::StaleGeneration);
        }
        match record.state {
            LinuxProcessLifecycleStateV1::LiveOwned => Ok(Self::thread_identity(record)),
            LinuxProcessLifecycleStateV1::Installing
            | LinuxProcessLifecycleStateV1::LiveOwnedPendingAck => {
                Err(LinuxProcessLifecycleErrorV1::RegistrationInFlight)
            }
            LinuxProcessLifecycleStateV1::Quarantined => {
                Err(LinuxProcessLifecycleErrorV1::Quarantined)
            }
            LinuxProcessLifecycleStateV1::Vacant => Err(LinuxProcessLifecycleErrorV1::NotLiveOwned),
        }
    }

    fn resolve_live_process_for_thread(
        &self,
        pid: u32,
    ) -> Result<LinuxProcessLiveIdentityV1, LinuxProcessLifecycleErrorV1> {
        let thread = self.resolve_live_thread(pid)?;
        let process = LinuxProcessLiveIdentityV1 {
            tgid: thread.tgid,
            authority_generation: thread.group_authority_generation,
            fence_epoch: thread.fence_epoch,
        };
        let inner = self.inner.lock();
        self.validate_group_locked(&inner, process)?;
        Ok(process)
    }

    /// Clone parent facts read under one lock: the exact live parent thread,
    /// its group's Linux parent and its group's execution identity. Copied
    /// facts only; every clone registration revalidates the parent identity
    /// under its own lock, and the endpoint rereads these facts while it holds
    /// the registration before publishing a plan built from them.
    fn clone_parent_facts(
        &self,
        parent_pid: u32,
    ) -> Result<
        (
            LinuxThreadLiveIdentityV1,
            u32,
            LinuxExecutionDomainIdentityV1,
        ),
        LinuxProcessLifecycleErrorV1,
    > {
        let inner = self.inner.lock();
        let parent = Self::thread_identity(self.validate_live_pid_locked(&inner, parent_pid)?);
        let group = self.validate_group_locked(
            &inner,
            LinuxProcessLiveIdentityV1 {
                tgid: parent.tgid,
                authority_generation: parent.group_authority_generation,
                fence_epoch: parent.fence_epoch,
            },
        )?;
        Ok((parent, group.parent_pid, group.execution_domain))
    }

    /// Diagnostic read only.  A copied record is never registration authority.
    fn group_record(&self, tgid: u32) -> Option<LinuxProcessGroupRecordV1> {
        is_dynamic_pid_v1(tgid).then(|| self.inner.lock().groups[pid_slot_v1(tgid)])
    }

    /// Diagnostic read only.  A copied record cannot mint `LiveOwned` state.
    fn thread_record(&self, pid: u32) -> Option<LinuxThreadRecordV1> {
        is_dynamic_pid_v1(pid).then(|| self.inner.lock().threads[pid_slot_v1(pid)])
    }

    fn update_parent(
        &self,
        process: LinuxProcessLiveIdentityV1,
        parent_pid: u32,
    ) -> Result<u64, LinuxProcessLifecycleErrorV1> {
        if !valid_parent(parent_pid, process.tgid) {
            return Err(LinuxProcessLifecycleErrorV1::InvalidParent);
        }
        let _guard =
            linux_tgid_generation_fence_v1().admit_operation(process.tgid, process.fence_epoch)?;
        let mut inner = self.inner.lock();
        let group = self.validate_group_locked(&inner, process)?;
        if parent_pid != INIT_REAPER_PLACEHOLDER_PID_V1 {
            self.validate_live_pid_locked(&inner, parent_pid)?;
        }
        self.ensure_no_installing_thread_locked(&inner, process.tgid)?;
        if group.parent_pid == parent_pid {
            return Ok(group.mutation_sequence);
        }
        if group.sharing(&inner)
            || inner.groups[pid_slot_v1(parent_pid)]
                .sibling_issuer
                .is_some()
        {
            return Err(LinuxProcessLifecycleErrorV1::SharedExecutionDomain);
        }
        let next = self.next_group_mutation_or_quarantine(&mut inner, process.tgid)?;
        inner.groups[pid_slot_v1(process.tgid)].parent_pid = parent_pid;
        inner.groups[pid_slot_v1(process.tgid)].adopted_group_epoch = 0;
        Ok(next)
    }

    fn update_process_group(
        &self,
        process: LinuxProcessLiveIdentityV1,
        process_group: u32,
    ) -> Result<u64, LinuxProcessLifecycleErrorV1> {
        if !is_dynamic_pid_v1(process_group) {
            return Err(LinuxProcessLifecycleErrorV1::InvalidProcessGroup);
        }
        let _guard =
            linux_tgid_generation_fence_v1().admit_operation(process.tgid, process.fence_epoch)?;
        let mut inner = self.inner.lock();
        let group = self.validate_group_locked(&inner, process)?;
        if process_group != process.tgid {
            let pgrp_record = inner.groups[pid_slot_v1(process_group)];
            if pgrp_record.leader_pid != process_group
                || pgrp_record.state != LinuxProcessLifecycleStateV1::LiveOwned
            {
                return Err(LinuxProcessLifecycleErrorV1::InvalidProcessGroup);
            }
        }
        self.ensure_no_installing_thread_locked(&inner, process.tgid)?;
        if group.process_group == process_group {
            return Ok(group.mutation_sequence);
        }
        if group.sharing(&inner)
            || inner.groups[pid_slot_v1(process_group)]
                .sibling_issuer
                .is_some()
        {
            return Err(LinuxProcessLifecycleErrorV1::SharedExecutionDomain);
        }
        let next = self.next_group_mutation_or_quarantine(&mut inner, process.tgid)?;
        inner.groups[pid_slot_v1(process.tgid)].process_group = process_group;
        inner.groups[pid_slot_v1(process.tgid)].adopted_group_epoch = 0;
        Ok(next)
    }

    fn set_clear_child_tid(
        &self,
        thread: LinuxThreadLiveIdentityV1,
        clear_child_tid: u64,
    ) -> Result<u64, LinuxProcessLifecycleErrorV1> {
        let _guard =
            linux_tgid_generation_fence_v1().admit_operation(thread.tgid, thread.fence_epoch)?;
        let mut inner = self.inner.lock();
        let record = self.validate_thread_locked(&inner, thread)?;
        self.ensure_no_installing_thread_locked(&inner, thread.tgid)?;
        if record.clear_child_tid == clear_child_tid {
            return Ok(record.mutation_sequence);
        }
        let Some(thread_mutation) = next_nonwrapping(record.mutation_sequence) else {
            self.quarantine_group_locked(&mut inner, thread.tgid);
            return Err(LinuxProcessLifecycleErrorV1::MutationSequenceExhausted);
        };
        self.next_group_mutation_or_quarantine(&mut inner, thread.tgid)?;
        let slot = pid_slot_v1(thread.pid);
        inner.threads[slot].clear_child_tid = clear_child_tid;
        inner.threads[slot].mutation_sequence = thread_mutation;
        Ok(thread_mutation)
    }

    fn capture_exact_snapshot<'a>(
        &self,
        process: LinuxProcessLiveIdentityV1,
        members_buffer: &'a mut [u32],
        root_members_buffer: &'a mut [u32],
    ) -> Result<LinuxProcessLifecycleSnapshotV1<'a>, LinuxProcessLifecycleErrorV1> {
        let _guard =
            linux_tgid_generation_fence_v1().admit_operation(process.tgid, process.fence_epoch)?;
        let inner = self.inner.lock();
        let group = self.validate_group_locked(&inner, process)?;
        let (member_count, root_member_count) =
            self.copy_exact_sets_locked(&inner, group, members_buffer, root_members_buffer)?;
        Ok(LinuxProcessLifecycleSnapshotV1 {
            process,
            parent_pid: group.parent_pid,
            process_group: group.process_group,
            execution_domain: group.execution_domain,
            mutation_sequence: group.mutation_sequence,
            topology_sequence: inner.topology_sequence,
            members_buffer,
            member_count,
            root_members_buffer,
            root_member_count,
        })
    }

    /// Revalidates and recopies exact sets while the registry lock is local.
    /// The returned owner contains no lock; PREPARING is the continuing group
    /// admission barrier after this synchronous operation.
    fn revalidate_after_drain<'a>(
        &self,
        mut snapshot: LinuxProcessLifecycleSnapshotV1<'a>,
        token: LinuxTgidDrainedPreparingTokenV1,
    ) -> Result<
        LinuxProcessLifecycleDrainedCompositeV1<'a>,
        LinuxProcessLifecycleRevalidationFailureV1<'a>,
    > {
        let validation = (|| -> Result<(), LinuxProcessLifecycleErrorV1> {
            if token.live_identity() != snapshot.process.fence_identity() {
                return Err(LinuxProcessLifecycleErrorV1::SnapshotDrift);
            }
            let inner = self.inner.lock();
            let group = self.validate_group_locked(&inner, snapshot.process)?;
            if group.parent_pid != snapshot.parent_pid
                || group.process_group != snapshot.process_group
                || group.execution_domain != snapshot.execution_domain
                || group.mutation_sequence != snapshot.mutation_sequence
                || inner.topology_sequence != snapshot.topology_sequence
            {
                return Err(LinuxProcessLifecycleErrorV1::SnapshotDrift);
            }

            if !self.exact_sets_match_locked(
                &inner,
                group,
                &snapshot.members_buffer[..snapshot.member_count],
                &snapshot.root_members_buffer[..snapshot.root_member_count],
            )? {
                return Err(LinuxProcessLifecycleErrorV1::SnapshotDrift);
            }

            let (member_count, root_member_count) = self.copy_exact_sets_locked(
                &inner,
                group,
                snapshot.members_buffer,
                snapshot.root_members_buffer,
            )?;
            if member_count != snapshot.member_count
                || root_member_count != snapshot.root_member_count
            {
                return Err(LinuxProcessLifecycleErrorV1::SnapshotDrift);
            }
            snapshot.member_count = member_count;
            snapshot.root_member_count = root_member_count;
            Ok(())
        })();

        match validation {
            Ok(()) => Ok(LinuxProcessLifecycleDrainedCompositeV1 { snapshot, token }),
            Err(error) => Err(LinuxProcessLifecycleRevalidationFailureV1 {
                snapshot,
                token,
                error,
            }),
        }
    }

    fn validate_initial_policy(
        &self,
        policy: LinuxInitialProcessRegistrationPolicyV1,
    ) -> Result<(), LinuxProcessLifecycleErrorV1> {
        if !is_dynamic_pid_v1(policy.leader_pid) {
            return Err(LinuxProcessLifecycleErrorV1::InvalidPid);
        }
        if !valid_parent(policy.parent_pid, policy.leader_pid) {
            return Err(LinuxProcessLifecycleErrorV1::InvalidParent);
        }
        if !is_dynamic_pid_v1(policy.process_group) {
            return Err(LinuxProcessLifecycleErrorV1::InvalidProcessGroup);
        }
        if !policy.execution_domain.is_valid() {
            return Err(LinuxProcessLifecycleErrorV1::InvalidExecutionDomain);
        }
        Ok(())
    }

    fn validate_parent_and_process_group_locked(
        &self,
        inner: &LinuxProcessLifecycleRegistryInnerV1,
        policy: LinuxInitialProcessRegistrationPolicyV1,
    ) -> Result<(), LinuxProcessLifecycleErrorV1> {
        // A1 owns only one TGID fence during terminal preparation. Reject a
        // shared execution domain until a later version can hold every root
        // TGID's fence custody. This keeps the exiting member set a stable
        // subset of the exact root member set after PREPARING.
        if inner.groups.iter().any(|group| {
            group.state != LinuxProcessLifecycleStateV1::Vacant
                && group.execution_domain == policy.execution_domain
        }) {
            return Err(LinuxProcessLifecycleErrorV1::SharedExecutionDomain);
        }
        self.validate_initial_referents_locked(inner, policy)
    }

    fn validate_initial_referents_locked(
        &self,
        inner: &LinuxProcessLifecycleRegistryInnerV1,
        policy: LinuxInitialProcessRegistrationPolicyV1,
    ) -> Result<(), LinuxProcessLifecycleErrorV1> {
        if policy.parent_pid != INIT_REAPER_PLACEHOLDER_PID_V1 {
            self.validate_live_pid_locked(inner, policy.parent_pid)?;
        }
        if policy.process_group != policy.leader_pid {
            let group = inner.groups[pid_slot_v1(policy.process_group)];
            if group.leader_pid != policy.process_group {
                return Err(LinuxProcessLifecycleErrorV1::StaleGeneration);
            }
            match group.state {
                LinuxProcessLifecycleStateV1::LiveOwned => {}
                LinuxProcessLifecycleStateV1::Installing
                | LinuxProcessLifecycleStateV1::LiveOwnedPendingAck => {
                    return Err(LinuxProcessLifecycleErrorV1::RegistrationInFlight);
                }
                LinuxProcessLifecycleStateV1::Quarantined => {
                    return Err(LinuxProcessLifecycleErrorV1::Quarantined);
                }
                LinuxProcessLifecycleStateV1::Vacant => {
                    return Err(LinuxProcessLifecycleErrorV1::NotLiveOwned);
                }
            }
        }
        Ok(())
    }

    fn validate_live_pid_locked(
        &self,
        inner: &LinuxProcessLifecycleRegistryInnerV1,
        pid: u32,
    ) -> Result<LinuxThreadRecordV1, LinuxProcessLifecycleErrorV1> {
        if !is_dynamic_pid_v1(pid) {
            return Err(LinuxProcessLifecycleErrorV1::InvalidPid);
        }
        let record = inner.threads[pid_slot_v1(pid)];
        if record.pid != pid {
            return Err(LinuxProcessLifecycleErrorV1::StaleGeneration);
        }
        match record.state {
            LinuxProcessLifecycleStateV1::LiveOwned => Ok(record),
            LinuxProcessLifecycleStateV1::Installing
            | LinuxProcessLifecycleStateV1::LiveOwnedPendingAck => {
                Err(LinuxProcessLifecycleErrorV1::RegistrationInFlight)
            }
            LinuxProcessLifecycleStateV1::Quarantined => {
                Err(LinuxProcessLifecycleErrorV1::Quarantined)
            }
            LinuxProcessLifecycleStateV1::Vacant => Err(LinuxProcessLifecycleErrorV1::NotLiveOwned),
        }
    }

    fn ensure_no_installing_thread_locked(
        &self,
        inner: &LinuxProcessLifecycleRegistryInnerV1,
        tgid: u32,
    ) -> Result<(), LinuxProcessLifecycleErrorV1> {
        if inner.threads.iter().any(|thread| {
            (thread.state == LinuxProcessLifecycleStateV1::Installing
                || thread.state == LinuxProcessLifecycleStateV1::LiveOwnedPendingAck)
                && thread.tgid == tgid
        }) {
            Err(LinuxProcessLifecycleErrorV1::RegistrationInFlight)
        } else {
            Ok(())
        }
    }

    fn validate_group_locked(
        &self,
        inner: &LinuxProcessLifecycleRegistryInnerV1,
        identity: LinuxProcessLiveIdentityV1,
    ) -> Result<LinuxProcessGroupRecordV1, LinuxProcessLifecycleErrorV1> {
        let group = inner.groups[pid_slot_v1(identity.tgid)];
        if group.leader_pid != identity.tgid
            || group.authority_generation != identity.authority_generation
            || group.fence_epoch != identity.fence_epoch
        {
            return Err(LinuxProcessLifecycleErrorV1::StaleGeneration);
        }
        match group.state {
            LinuxProcessLifecycleStateV1::LiveOwned => Ok(group),
            LinuxProcessLifecycleStateV1::Installing
            | LinuxProcessLifecycleStateV1::LiveOwnedPendingAck => {
                Err(LinuxProcessLifecycleErrorV1::RegistrationInFlight)
            }
            LinuxProcessLifecycleStateV1::Quarantined => {
                Err(LinuxProcessLifecycleErrorV1::Quarantined)
            }
            LinuxProcessLifecycleStateV1::Vacant => Err(LinuxProcessLifecycleErrorV1::NotLiveOwned),
        }
    }

    fn validate_thread_locked(
        &self,
        inner: &LinuxProcessLifecycleRegistryInnerV1,
        identity: LinuxThreadLiveIdentityV1,
    ) -> Result<LinuxThreadRecordV1, LinuxProcessLifecycleErrorV1> {
        let thread = inner.threads[pid_slot_v1(identity.pid)];
        if thread.pid != identity.pid
            || thread.tgid != identity.tgid
            || thread.group_authority_generation != identity.group_authority_generation
            || thread.fence_epoch != identity.fence_epoch
            || thread.registration_generation != identity.registration_generation
        {
            return Err(LinuxProcessLifecycleErrorV1::StaleGeneration);
        }
        match thread.state {
            LinuxProcessLifecycleStateV1::LiveOwned => Ok(thread),
            LinuxProcessLifecycleStateV1::Installing
            | LinuxProcessLifecycleStateV1::LiveOwnedPendingAck => {
                Err(LinuxProcessLifecycleErrorV1::RegistrationInFlight)
            }
            LinuxProcessLifecycleStateV1::Quarantined => {
                Err(LinuxProcessLifecycleErrorV1::Quarantined)
            }
            LinuxProcessLifecycleStateV1::Vacant => Err(LinuxProcessLifecycleErrorV1::NotLiveOwned),
        }
    }

    fn commit_initial_pending(
        &self,
        policy: LinuxInitialProcessRegistrationPolicyV1,
        request: LinuxInitialProcessMechanismRequestV1,
        receipt: LinuxInitialProcessMechanismReceiptV1,
        plan_ack: LinuxLifecyclePlanAckIdentityV1,
    ) -> Result<LinuxInitialLiveOwnedPendingAckV1<'_>, LinuxProcessLifecycleErrorV1> {
        let slot = pid_slot_v1(request.target_pid);
        let mut inner = self.inner.lock();
        let group = inner.groups[slot];
        let leader = inner.threads[slot];
        let (expected_group, expected_leader) = Self::expected_initial_installing(policy, request);
        let request_matches_policy = request.registration_nonce != 0
            && request.topology_sequence != 0
            && request.target_pid == policy.leader_pid
            && request.execution_domain == policy.execution_domain;
        let exact_installing =
            request_matches_policy && group == expected_group && leader == expected_leader;
        let receipt_matches = receipt.mechanism_generation != 0 && receipt.request == request;
        let plan_matches = plan_ack.target_pid == request.target_pid
            && plan_ack.registry_generation == request.registration_nonce
            && plan_ack.topology_sequence == request.topology_sequence
            && plan_ack.mechanism_generation == receipt.mechanism_generation
            && !plan_ack.mechanism_plan_digest.is_zero();
        if !exact_installing || !receipt_matches || !plan_matches {
            return Err(if receipt_matches {
                if plan_matches {
                    LinuxProcessLifecycleErrorV1::StaleGeneration
                } else {
                    LinuxProcessLifecycleErrorV1::PlanAckMismatch
                }
            } else {
                LinuxProcessLifecycleErrorV1::ReceiptMismatch
            });
        }

        // Parent and process-group custody may change after prepare while the
        // child's own Installing records remain exact. Revalidate only those
        // external referents before the irreversible fence installation.
        self.validate_initial_referents_locked(&inner, policy)?;
        let retained_parent = if policy.parent_pid == INIT_REAPER_PLACEHOLDER_PID_V1 {
            None
        } else {
            Some(inner.threads[pid_slot_v1(policy.parent_pid)])
        };
        let retained_process_group = if policy.process_group == policy.leader_pid {
            None
        } else {
            Some(inner.groups[pid_slot_v1(policy.process_group)])
        };

        let fence = linux_tgid_generation_fence_v1().install_live(request.target_pid)?;

        // Everything fallible precedes fence installation. Publication remains
        // pending until the exact plan ACK succeeds.
        inner.groups[slot].state = LinuxProcessLifecycleStateV1::LiveOwnedPendingAck;
        inner.groups[slot].fence_epoch = fence.epoch;
        inner.groups[slot].mechanism_generation = receipt.mechanism_generation;
        inner.groups[slot].mechanism_plan_digest = plan_ack.mechanism_plan_digest;
        inner.threads[slot].state = LinuxProcessLifecycleStateV1::LiveOwnedPendingAck;
        inner.threads[slot].fence_epoch = fence.epoch;
        inner.threads[slot].mechanism_generation = receipt.mechanism_generation;
        inner.threads[slot].mechanism_plan_digest = plan_ack.mechanism_plan_digest;

        let process = LinuxProcessLiveIdentityV1 {
            tgid: request.target_pid,
            authority_generation: request.registration_nonce,
            fence_epoch: fence.epoch,
        };
        let leader_thread = LinuxThreadLiveIdentityV1 {
            pid: request.target_pid,
            tgid: request.target_pid,
            group_authority_generation: request.registration_nonce,
            fence_epoch: fence.epoch,
            registration_generation: request.registration_nonce,
        };
        Ok(LinuxInitialLiveOwnedPendingAckV1 {
            registry: self,
            policy,
            request,
            plan_ack,
            process,
            leader_thread,
            retained_parent,
            retained_process_group,
            resolved: false,
        })
    }

    fn commit_initial_plan_ack(
        &self,
        policy: LinuxInitialProcessRegistrationPolicyV1,
        request: LinuxInitialProcessMechanismRequestV1,
        expected_ack: LinuxLifecyclePlanAckIdentityV1,
        ack: LinuxLifecyclePlanAckIdentityV1,
        process: LinuxProcessLiveIdentityV1,
        leader_thread: LinuxThreadLiveIdentityV1,
        retained_parent: Option<LinuxThreadRecordV1>,
        retained_process_group: Option<LinuxProcessGroupRecordV1>,
    ) -> Result<LinuxInitialProcessRegistrationCommitV1, LinuxProcessLifecycleErrorV1> {
        let mut inner = self.inner.lock();
        let slot = pid_slot_v1(request.target_pid);
        let group = inner.groups[slot];
        let leader = inner.threads[slot];
        let expected_group = LinuxProcessGroupRecordV1 {
            state: LinuxProcessLifecycleStateV1::LiveOwnedPendingAck,
            sibling_issuer: None,
            leader_pid: request.target_pid,
            parent_pid: policy.parent_pid,
            process_group: policy.process_group,
            execution_domain: policy.execution_domain,
            authority_generation: request.registration_nonce,
            fence_epoch: process.fence_epoch,
            adopted_group_epoch: 0,
            mutation_sequence: 1,
            installation_topology_sequence: request.topology_sequence,
            mechanism_generation: expected_ack.mechanism_generation,
            mechanism_plan_digest: expected_ack.mechanism_plan_digest,
        };
        let expected_leader = LinuxThreadRecordV1 {
            state: LinuxProcessLifecycleStateV1::LiveOwnedPendingAck,
            pid: request.target_pid,
            tgid: request.target_pid,
            execution_domain: policy.execution_domain,
            group_authority_generation: request.registration_nonce,
            fence_epoch: leader_thread.fence_epoch,
            registration_generation: request.registration_nonce,
            mutation_sequence: 1,
            installation_topology_sequence: request.topology_sequence,
            clear_child_tid: 0,
            mechanism_generation: expected_ack.mechanism_generation,
            mechanism_plan_digest: expected_ack.mechanism_plan_digest,
        };
        let expected_process = LinuxProcessLiveIdentityV1 {
            tgid: request.target_pid,
            authority_generation: request.registration_nonce,
            fence_epoch: process.fence_epoch,
        };
        let expected_leader_thread = LinuxThreadLiveIdentityV1 {
            pid: request.target_pid,
            tgid: request.target_pid,
            group_authority_generation: request.registration_nonce,
            fence_epoch: leader_thread.fence_epoch,
            registration_generation: request.registration_nonce,
        };
        let exact_parent = if policy.parent_pid == INIT_REAPER_PLACEHOLDER_PID_V1 {
            retained_parent.is_none()
        } else {
            retained_parent
                .is_some_and(|retained| inner.threads[pid_slot_v1(policy.parent_pid)] == retained)
        };
        let exact_process_group = if policy.process_group == policy.leader_pid {
            retained_process_group.is_none()
        } else {
            retained_process_group
                .is_some_and(|retained| inner.groups[pid_slot_v1(policy.process_group)] == retained)
        };
        let exact_pending = group == expected_group
            && leader == expected_leader
            && process == expected_process
            && leader_thread == expected_leader_thread
            && exact_parent
            && exact_process_group;
        if ack != expected_ack || !exact_pending {
            return Err(if ack != expected_ack {
                LinuxProcessLifecycleErrorV1::PlanAckMismatch
            } else {
                LinuxProcessLifecycleErrorV1::StaleGeneration
            });
        }
        inner.groups[slot].state = LinuxProcessLifecycleStateV1::LiveOwned;
        inner.threads[slot].state = LinuxProcessLifecycleStateV1::LiveOwned;
        Ok(LinuxInitialProcessRegistrationCommitV1 {
            process,
            leader_thread,
        })
    }

    fn commit_thread_pending(
        &self,
        policy: LinuxThreadRegistrationPolicyV1,
        request: LinuxThreadMechanismRequestV1,
        receipt: LinuxThreadMechanismReceiptV1,
        plan_ack: LinuxLifecyclePlanAckIdentityV1,
    ) -> Result<
        (
            LinuxThreadLiveIdentityV1,
            LinuxProcessGroupRecordV1,
            LinuxThreadRecordV1,
        ),
        LinuxProcessLifecycleErrorV1,
    > {
        let mut inner = self.inner.lock();
        let child_slot = pid_slot_v1(request.child_pid);
        let child = inner.threads[child_slot];
        let group = inner.groups[pid_slot_v1(request.tgid)];
        let parent = inner.threads[pid_slot_v1(request.parent_pid)];
        let expected_child = LinuxThreadRecordV1 {
            state: LinuxProcessLifecycleStateV1::Installing,
            pid: policy.child_pid,
            tgid: policy.parent.tgid,
            execution_domain: request.execution_domain,
            group_authority_generation: policy.parent.group_authority_generation,
            fence_epoch: policy.parent.fence_epoch,
            registration_generation: request.registration_nonce,
            mutation_sequence: 1,
            installation_topology_sequence: request.topology_sequence,
            clear_child_tid: policy.clear_child_tid,
            mechanism_generation: 0,
            mechanism_plan_digest: Digest256::zero(),
        };
        let receipt_matches = receipt.mechanism_generation != 0 && receipt.request == request;
        let plan_matches = plan_ack.target_pid == request.child_pid
            && plan_ack.registry_generation == request.registration_nonce
            && plan_ack.topology_sequence == request.topology_sequence
            && plan_ack.mechanism_generation == receipt.mechanism_generation
            && !plan_ack.mechanism_plan_digest.is_zero();
        let exact_installing = request.registration_nonce != 0
            && request.topology_sequence != 0
            && request.group_mutation_sequence != 0
            && request.parent_pid == policy.parent.pid
            && request.child_pid == policy.child_pid
            && request.tgid == policy.parent.tgid
            && child == expected_child
            && group.state == LinuxProcessLifecycleStateV1::LiveOwned
            && group.leader_pid == policy.parent.tgid
            && group.authority_generation == policy.parent.group_authority_generation
            && group.fence_epoch == policy.parent.fence_epoch
            && group.execution_domain == request.execution_domain
            && group.mutation_sequence == request.group_mutation_sequence
            && self
                .validate_thread_locked(&inner, policy.parent)
                .is_ok_and(|validated_parent| validated_parent == parent);
        if !exact_installing || !receipt_matches || !plan_matches {
            return Err(if receipt_matches {
                if plan_matches {
                    LinuxProcessLifecycleErrorV1::StaleGeneration
                } else {
                    LinuxProcessLifecycleErrorV1::PlanAckMismatch
                }
            } else {
                LinuxProcessLifecycleErrorV1::ReceiptMismatch
            });
        }

        inner.threads[child_slot].state = LinuxProcessLifecycleStateV1::LiveOwnedPendingAck;
        inner.threads[child_slot].mechanism_generation = receipt.mechanism_generation;
        inner.threads[child_slot].mechanism_plan_digest = plan_ack.mechanism_plan_digest;
        Ok((
            Self::thread_identity(inner.threads[child_slot]),
            group,
            parent,
        ))
    }

    fn commit_thread_plan_ack(
        &self,
        policy: LinuxThreadRegistrationPolicyV1,
        request: LinuxThreadMechanismRequestV1,
        expected_ack: LinuxLifecyclePlanAckIdentityV1,
        ack: LinuxLifecyclePlanAckIdentityV1,
        thread: LinuxThreadLiveIdentityV1,
        retained_group: LinuxProcessGroupRecordV1,
        retained_parent: LinuxThreadRecordV1,
    ) -> Result<LinuxThreadLiveIdentityV1, LinuxProcessLifecycleErrorV1> {
        let mut inner = self.inner.lock();
        let child_slot = pid_slot_v1(request.child_pid);
        let child = inner.threads[child_slot];
        let group = inner.groups[pid_slot_v1(request.tgid)];
        let parent = inner.threads[pid_slot_v1(request.parent_pid)];
        let expected_child = LinuxThreadRecordV1 {
            state: LinuxProcessLifecycleStateV1::LiveOwnedPendingAck,
            pid: request.child_pid,
            tgid: request.tgid,
            execution_domain: request.execution_domain,
            group_authority_generation: policy.parent.group_authority_generation,
            fence_epoch: policy.parent.fence_epoch,
            registration_generation: request.registration_nonce,
            mutation_sequence: 1,
            installation_topology_sequence: request.topology_sequence,
            clear_child_tid: policy.clear_child_tid,
            mechanism_generation: expected_ack.mechanism_generation,
            mechanism_plan_digest: expected_ack.mechanism_plan_digest,
        };
        let exact_pending = child == expected_child
            && Self::thread_identity(child) == thread
            && group == retained_group
            && parent == retained_parent
            && Self::thread_identity(parent) == policy.parent;
        if ack != expected_ack || !exact_pending {
            return Err(if ack != expected_ack {
                LinuxProcessLifecycleErrorV1::PlanAckMismatch
            } else {
                LinuxProcessLifecycleErrorV1::StaleGeneration
            });
        }
        inner.threads[child_slot].state = LinuxProcessLifecycleStateV1::LiveOwned;
        Ok(thread)
    }

    /// Applies the exact Kernel result of one permitted thread clone. The
    /// caller releases the group operation guard only after this succeeds.
    fn complete_thread_kernel_result(
        &self,
        policy: LinuxThreadRegistrationPolicyV1,
        request: LinuxThreadMechanismRequestV1,
        expected_ack: LinuxLifecyclePlanAckIdentityV1,
        thread: LinuxThreadLiveIdentityV1,
        result: LinuxCloneKernelResultV1,
    ) -> Result<LinuxThreadCloneCompletionV1, LinuxProcessLifecycleErrorV1> {
        let mut inner = self.inner.lock();
        let child_slot = pid_slot_v1(request.child_pid);
        let child = inner.threads[child_slot];
        let exact_live = child.state == LinuxProcessLifecycleStateV1::LiveOwned
            && Self::thread_identity(child) == thread
            && child.pid == policy.child_pid
            && child.tgid == policy.parent.tgid
            && child.execution_domain == request.execution_domain
            && child.mutation_sequence == 1
            && child.installation_topology_sequence == request.topology_sequence
            && child.clear_child_tid == policy.clear_child_tid
            && child.mechanism_generation == expected_ack.mechanism_generation
            && child.mechanism_plan_digest == expected_ack.mechanism_plan_digest;
        if result.plan_ack != expected_ack || !exact_live {
            return Err(if result.plan_ack != expected_ack {
                LinuxProcessLifecycleErrorV1::PlanAckMismatch
            } else {
                LinuxProcessLifecycleErrorV1::StaleGeneration
            });
        }
        self.validate_group_locked(
            &inner,
            LinuxProcessLiveIdentityV1 {
                tgid: request.tgid,
                authority_generation: policy.parent.group_authority_generation,
                fence_epoch: policy.parent.fence_epoch,
            },
        )?;
        match result.outcome {
            LinuxCloneKernelOutcomeV1::Admitted { child_domain } => {
                if child_domain != child.execution_domain {
                    return Err(LinuxProcessLifecycleErrorV1::InvalidExecutionDomain);
                }
                Ok(LinuxThreadCloneCompletionV1::Admitted(thread))
            }
            LinuxCloneKernelOutcomeV1::InvalidatedClosed => {
                self.next_group_mutation_or_quarantine(&mut inner, request.tgid)?;
                inner.threads[child_slot] = LinuxThreadRecordV1::vacant();
                Ok(LinuxThreadCloneCompletionV1::Retired)
            }
            LinuxCloneKernelOutcomeV1::InvalidatedOutcomeUnknown => {
                self.quarantine_group_locked(&mut inner, request.tgid);
                Ok(LinuxThreadCloneCompletionV1::Quarantined)
            }
        }
    }

    fn commit_fork_child_pending(
        &self,
        policy: LinuxForkChildRegistrationPolicyV1,
        request: LinuxForkChildMechanismRequestV1,
        receipt: LinuxForkChildMechanismReceiptV1,
        plan_ack: LinuxLifecyclePlanAckIdentityV1,
    ) -> Result<(), LinuxProcessLifecycleErrorV1> {
        let mut inner = self.inner.lock();
        let child_slot = pid_slot_v1(request.child_pid);
        let group = inner.groups[child_slot];
        let thread = inner.threads[child_slot];
        let (expected_group, expected_thread) =
            Self::expected_fork_child_installing(policy, request);
        let request_matches_policy = request.registration_nonce != 0
            && request.topology_sequence != 0
            && request.child_pid == policy.child_pid
            && request.parent_pid == policy.parent.pid
            && request.parent_tgid == policy.parent.tgid;
        let exact_installing =
            request_matches_policy && group == expected_group && thread == expected_thread;
        let receipt_matches = receipt.mechanism_generation != 0 && receipt.request == request;
        let plan_matches = plan_ack.target_pid == request.child_pid
            && plan_ack.registry_generation == request.registration_nonce
            && plan_ack.topology_sequence == request.topology_sequence
            && plan_ack.mechanism_generation == receipt.mechanism_generation
            && !plan_ack.mechanism_plan_digest.is_zero();
        if !exact_installing || !receipt_matches || !plan_matches {
            return Err(if receipt_matches {
                if plan_matches {
                    LinuxProcessLifecycleErrorV1::StaleGeneration
                } else {
                    LinuxProcessLifecycleErrorV1::PlanAckMismatch
                }
            } else {
                LinuxProcessLifecycleErrorV1::ReceiptMismatch
            });
        }
        self.validate_fork_parent_locked(&inner, policy, request)?;
        inner.groups[child_slot].state = LinuxProcessLifecycleStateV1::LiveOwnedPendingAck;
        inner.groups[child_slot].mechanism_generation = receipt.mechanism_generation;
        inner.groups[child_slot].mechanism_plan_digest = plan_ack.mechanism_plan_digest;
        inner.threads[child_slot].state = LinuxProcessLifecycleStateV1::LiveOwnedPendingAck;
        inner.threads[child_slot].mechanism_generation = receipt.mechanism_generation;
        inner.threads[child_slot].mechanism_plan_digest = plan_ack.mechanism_plan_digest;
        Ok(())
    }

    fn commit_fork_child_plan_ack(
        &self,
        policy: LinuxForkChildRegistrationPolicyV1,
        request: LinuxForkChildMechanismRequestV1,
        expected_ack: LinuxLifecyclePlanAckIdentityV1,
        ack: LinuxLifecyclePlanAckIdentityV1,
    ) -> Result<(), LinuxProcessLifecycleErrorV1> {
        let mut inner = self.inner.lock();
        let child_slot = pid_slot_v1(request.child_pid);
        let group = inner.groups[child_slot];
        let thread = inner.threads[child_slot];
        let exact_pending = group.state == LinuxProcessLifecycleStateV1::LiveOwnedPendingAck
            && thread.state == LinuxProcessLifecycleStateV1::LiveOwnedPendingAck
            && Self::fork_child_pair_matches(group, thread, policy, request, expected_ack);
        if ack != expected_ack || !exact_pending {
            return Err(if ack != expected_ack {
                LinuxProcessLifecycleErrorV1::PlanAckMismatch
            } else {
                LinuxProcessLifecycleErrorV1::StaleGeneration
            });
        }
        self.validate_fork_parent_locked(&inner, policy, request)?;
        inner.groups[child_slot].state = LinuxProcessLifecycleStateV1::LiveOwned;
        inner.threads[child_slot].state = LinuxProcessLifecycleStateV1::LiveOwned;
        Ok(())
    }

    /// Applies the exact Kernel result of one permitted new-group clone. A
    /// copy-on-write child binds its admitted root here; every child installs
    /// its TGID fence only after admission, so an invalidated child leaves no
    /// fence to retire.
    fn complete_fork_child_kernel_result(
        &self,
        policy: LinuxForkChildRegistrationPolicyV1,
        request: LinuxForkChildMechanismRequestV1,
        expected_ack: LinuxLifecyclePlanAckIdentityV1,
        result: LinuxCloneKernelResultV1,
    ) -> Result<LinuxForkChildResultAppliedV1, LinuxProcessLifecycleErrorV1> {
        let mut inner = self.inner.lock();
        let child_slot = pid_slot_v1(request.child_pid);
        let group = inner.groups[child_slot];
        let thread = inner.threads[child_slot];
        let exact_live = group.state == LinuxProcessLifecycleStateV1::LiveOwned
            && thread.state == LinuxProcessLifecycleStateV1::LiveOwned
            && Self::fork_child_pair_matches(group, thread, policy, request, expected_ack);
        if result.plan_ack != expected_ack || !exact_live {
            return Err(if result.plan_ack != expected_ack {
                LinuxProcessLifecycleErrorV1::PlanAckMismatch
            } else {
                LinuxProcessLifecycleErrorV1::StaleGeneration
            });
        }
        self.validate_fork_parent_locked(&inner, policy, request)?;
        let child_domain = match result.outcome {
            LinuxCloneKernelOutcomeV1::InvalidatedClosed => {
                inner.groups[child_slot] = LinuxProcessGroupRecordV1::vacant();
                inner.threads[child_slot] = LinuxThreadRecordV1::vacant();
                return Ok(LinuxForkChildResultAppliedV1::Retired);
            }
            LinuxCloneKernelOutcomeV1::InvalidatedOutcomeUnknown => {
                self.quarantine_group_locked(&mut inner, request.child_pid);
                return Ok(LinuxForkChildResultAppliedV1::Quarantined);
            }
            LinuxCloneKernelOutcomeV1::Admitted { child_domain } => child_domain,
        };
        let shared_root = match policy.address_space {
            LinuxForkChildAddressSpaceV1::CopyOnWrite => {
                if !child_domain.is_valid() {
                    return Err(LinuxProcessLifecycleErrorV1::InvalidExecutionDomain);
                }
                if Self::execution_domain_in_use_locked(&inner, child_domain) {
                    return Err(LinuxProcessLifecycleErrorV1::SharedExecutionDomain);
                }
                false
            }
            LinuxForkChildAddressSpaceV1::SharedRootVfork
            | LinuxForkChildAddressSpaceV1::SharedRootSiblingsV2 => {
                if child_domain != request.execution_domain {
                    return Err(LinuxProcessLifecycleErrorV1::InvalidExecutionDomain);
                }
                true
            }
        };
        let fence = linux_tgid_generation_fence_v1().install_live(request.child_pid)?;
        let child_guard = if shared_root {
            Some(linux_tgid_generation_fence_v1().admit_operation(request.child_pid, fence.epoch)?)
        } else {
            None
        };
        inner.groups[child_slot].execution_domain = child_domain;
        inner.groups[child_slot].fence_epoch = fence.epoch;
        inner.threads[child_slot].execution_domain = child_domain;
        inner.threads[child_slot].fence_epoch = fence.epoch;
        let process = LinuxProcessLiveIdentityV1 {
            tgid: request.child_pid,
            authority_generation: request.registration_nonce,
            fence_epoch: fence.epoch,
        };
        let leader_thread = LinuxThreadLiveIdentityV1 {
            pid: request.child_pid,
            tgid: request.child_pid,
            group_authority_generation: request.registration_nonce,
            fence_epoch: fence.epoch,
            registration_generation: request.registration_nonce,
        };
        Ok(match child_guard {
            Some(child_guard) => LinuxForkChildResultAppliedV1::SharedRootAdmitted {
                process,
                leader_thread,
                child_guard,
            },
            None => LinuxForkChildResultAppliedV1::CopyOnWriteAdmitted {
                process,
                leader_thread,
            },
        })
    }

    /// Retires one exact thread-clone child still pending the plan ACK after
    /// the Kernel refused its permit and accepted the endpoint's Reject. The
    /// child never ran; the group, parent and child must be the exact retained
    /// records, exactly as the plan ACK would require.
    fn retire_refused_thread_plan(
        &self,
        policy: LinuxThreadRegistrationPolicyV1,
        request: LinuxThreadMechanismRequestV1,
        expected_ack: LinuxLifecyclePlanAckIdentityV1,
        thread: LinuxThreadLiveIdentityV1,
        retained_group: LinuxProcessGroupRecordV1,
        retained_parent: LinuxThreadRecordV1,
    ) -> Result<(), LinuxProcessLifecycleErrorV1> {
        let mut inner = self.inner.lock();
        let child_slot = pid_slot_v1(request.child_pid);
        let child = inner.threads[child_slot];
        let group = inner.groups[pid_slot_v1(request.tgid)];
        let parent = inner.threads[pid_slot_v1(request.parent_pid)];
        let expected_child = LinuxThreadRecordV1 {
            state: LinuxProcessLifecycleStateV1::LiveOwnedPendingAck,
            pid: request.child_pid,
            tgid: request.tgid,
            execution_domain: request.execution_domain,
            group_authority_generation: policy.parent.group_authority_generation,
            fence_epoch: policy.parent.fence_epoch,
            registration_generation: request.registration_nonce,
            mutation_sequence: 1,
            installation_topology_sequence: request.topology_sequence,
            clear_child_tid: policy.clear_child_tid,
            mechanism_generation: expected_ack.mechanism_generation,
            mechanism_plan_digest: expected_ack.mechanism_plan_digest,
        };
        if child != expected_child
            || Self::thread_identity(child) != thread
            || group != retained_group
            || parent != retained_parent
            || Self::thread_identity(parent) != policy.parent
        {
            return Err(LinuxProcessLifecycleErrorV1::StaleGeneration);
        }
        self.next_group_mutation_or_quarantine(&mut inner, request.tgid)?;
        inner.threads[child_slot] = LinuxThreadRecordV1::vacant();
        Ok(())
    }

    /// Retires one exact new-group clone child pair still pending the plan
    /// ACK after the Kernel refused its permit and accepted the endpoint's
    /// Reject. The child TGID fence is installed only on admission, so there
    /// is no fence to retire.
    fn retire_refused_fork_child_plan(
        &self,
        policy: LinuxForkChildRegistrationPolicyV1,
        request: LinuxForkChildMechanismRequestV1,
        expected_ack: LinuxLifecyclePlanAckIdentityV1,
    ) -> Result<(), LinuxProcessLifecycleErrorV1> {
        let mut inner = self.inner.lock();
        let child_slot = pid_slot_v1(request.child_pid);
        let group = inner.groups[child_slot];
        let thread = inner.threads[child_slot];
        let exact_pending = group.state == LinuxProcessLifecycleStateV1::LiveOwnedPendingAck
            && thread.state == LinuxProcessLifecycleStateV1::LiveOwnedPendingAck
            && Self::fork_child_pair_matches(group, thread, policy, request, expected_ack);
        if !exact_pending {
            return Err(LinuxProcessLifecycleErrorV1::StaleGeneration);
        }
        self.validate_fork_parent_locked(&inner, policy, request)?;
        inner.groups[child_slot] = LinuxProcessGroupRecordV1::vacant();
        inner.threads[child_slot] = LinuxThreadRecordV1::vacant();
        Ok(())
    }

    /// A successful same-PID exec replaced the address space but did not
    /// create a new process. Update only the existing, quiescent leader.
    ///
    /// The Kernel swaps a root only once no other execution uses it, so the
    /// swap itself reports that every other thread of the process in `old`
    /// has ended; none of those exits reached this registry. Their records go
    /// with the old domain. Any other thread record of the process is one the
    /// swap does not explain, and refuses the rebind.
    fn rebind_single_leader_after_exec(
        &self,
        pid: u32,
        old: LinuxExecutionDomainIdentityV1,
        new: LinuxExecutionDomainIdentityV1,
    ) -> Result<(), LinuxProcessLifecycleErrorV1> {
        let process = self.resolve_live_process_for_thread(pid)?;
        if pid != process.tgid || !new.is_valid() || old == new {
            return Err(LinuxProcessLifecycleErrorV1::InvalidExecutionDomain);
        }
        let _guard = linux_tgid_generation_fence_v1().admit_operation(pid, process.fence_epoch)?;
        let other_thread = |t: &LinuxThreadRecordV1| {
            t.state != LinuxProcessLifecycleStateV1::Vacant && t.tgid == pid && t.pid != pid
        };
        let mut inner = self.inner.lock();
        let group = self.validate_group_locked(&inner, process)?;
        let leader = self.validate_live_pid_locked(&inner, pid)?;
        if group.sharing(&inner)
            || leader.tgid != pid
            || leader.group_authority_generation != group.authority_generation
            || group.execution_domain != old
            || leader.execution_domain != old
            || Self::execution_domain_in_use_locked(&inner, new)
            || inner.threads.iter().any(|t| {
                other_thread(t)
                    && (t.state != LinuxProcessLifecycleStateV1::LiveOwned
                        || t.execution_domain != old)
            })
        {
            return Err(LinuxProcessLifecycleErrorV1::SnapshotDrift);
        }
        let next = next_nonwrapping(inner.topology_sequence)
            .ok_or(LinuxProcessLifecycleErrorV1::TopologySequenceExhausted)?;
        self.next_group_mutation_or_quarantine(&mut inner, pid)?;
        if inner.threads.iter().any(other_thread) {
            for thread in inner.threads.iter_mut().filter(|t| other_thread(t)) {
                *thread = LinuxThreadRecordV1::vacant();
            }
            inner.topology_sequence = next;
        }
        let slot = pid_slot_v1(pid);
        inner.groups[slot].execution_domain = new;
        inner.threads[slot].execution_domain = new;
        Ok(())
    }

    fn rebind_vfork_child_after_exec(
        &self,
        parent: LinuxProcessLiveIdentityV1,
        child: LinuxProcessLiveIdentityV1,
        child_leader: LinuxThreadLiveIdentityV1,
        shared_domain: LinuxExecutionDomainIdentityV1,
        exec_domain: LinuxExecutionDomainIdentityV1,
        issuer: Option<LinuxThreadLiveIdentityV1>,
    ) -> Result<(), LinuxProcessLifecycleErrorV1> {
        if !exec_domain.is_valid() || exec_domain == shared_domain {
            return Err(LinuxProcessLifecycleErrorV1::InvalidExecutionDomain);
        }
        let mut inner = self.inner.lock();
        self.validate_vfork_pair_locked(
            &inner,
            parent,
            child,
            child_leader,
            shared_domain,
            issuer,
        )?;
        if Self::execution_domain_in_use_locked(&inner, exec_domain)
            || inner.threads.iter().any(|thread| {
                thread.state != LinuxProcessLifecycleStateV1::Vacant
                    && thread.tgid == child.tgid
                    && thread.pid != child_leader.pid
            })
        {
            return Err(LinuxProcessLifecycleErrorV1::SnapshotDrift);
        }
        self.next_group_mutation_or_quarantine(&mut inner, child.tgid)?;
        let slot = pid_slot_v1(child.tgid);
        inner.groups[slot].sibling_issuer = None;
        inner.groups[slot].execution_domain = exec_domain;
        inner.threads[slot].execution_domain = exec_domain;
        Ok(())
    }

    /// Retires an exited vfork child after releasing its child guard
    /// (see `release_and_retire_exited_child`).
    fn retire_exited_vfork_child(
        &self,
        parent: LinuxProcessLiveIdentityV1,
        child: LinuxProcessLiveIdentityV1,
        child_leader: LinuxThreadLiveIdentityV1,
        shared_domain: LinuxExecutionDomainIdentityV1,
        issuer: Option<LinuxThreadLiveIdentityV1>,
    ) -> Result<(), LinuxProcessLifecycleErrorV1> {
        let child_slot = pid_slot_v1(child.tgid);
        let mut inner = self.inner.lock();
        self.validate_vfork_pair_locked(
            &inner,
            parent,
            child,
            child_leader,
            shared_domain,
            issuer,
        )?;
        let referenced = inner.threads.iter().enumerate().any(|(slot, thread)| {
            slot != child_slot
                && thread.state != LinuxProcessLifecycleStateV1::Vacant
                && thread.tgid == child.tgid
        }) || inner.groups.iter().enumerate().any(|(slot, group)| {
            slot != child_slot
                && group.state != LinuxProcessLifecycleStateV1::Vacant
                && (group.parent_pid == child.tgid || group.process_group == child.tgid)
        });
        if referenced {
            return Err(LinuxProcessLifecycleErrorV1::SnapshotDrift);
        }
        let next = next_nonwrapping(inner.topology_sequence)
            .ok_or(LinuxProcessLifecycleErrorV1::TopologySequenceExhausted)?;
        let absent = RetiredPristineInitialRegistrationV1 {
            identity: LinuxTgidLiveIdentityV1 {
                tgid: child.tgid,
                epoch: child.fence_epoch,
            },
        };
        let fence = linux_tgid_generation_fence_v1().prepare_pristine_absent_reclaim(&absent)?;
        inner.groups[child_slot] = LinuxProcessGroupRecordV1::vacant();
        inner.threads[child_slot] = LinuxThreadRecordV1::vacant();
        inner.topology_sequence = next;
        fence.commit_infallible();
        Ok(())
    }

    fn validate_vfork_pair(
        &self,
        parent: LinuxProcessLiveIdentityV1,
        child: LinuxProcessLiveIdentityV1,
        child_leader: LinuxThreadLiveIdentityV1,
        shared_domain: LinuxExecutionDomainIdentityV1,
    ) -> Result<(), LinuxProcessLifecycleErrorV1> {
        let inner = self.inner.lock();
        self.validate_vfork_pair_locked(&inner, parent, child, child_leader, shared_domain, None)
    }

    fn validate_vfork_pair_locked(
        &self,
        inner: &LinuxProcessLifecycleRegistryInnerV1,
        parent: LinuxProcessLiveIdentityV1,
        child: LinuxProcessLiveIdentityV1,
        child_leader: LinuxThreadLiveIdentityV1,
        shared_domain: LinuxExecutionDomainIdentityV1,
        issuer: Option<LinuxThreadLiveIdentityV1>,
    ) -> Result<(), LinuxProcessLifecycleErrorV1> {
        let parent_group = self.validate_group_locked(inner, parent)?;
        let child_group = self.validate_group_locked(inner, child)?;
        let leader = self.validate_thread_locked(inner, child_leader)?;
        if child_leader.pid != child.tgid
            || parent_group.execution_domain != shared_domain
            || child_group.execution_domain != shared_domain
            || leader.execution_domain != shared_domain
            || child_group.parent_pid != parent.tgid
            || child_group.sibling_issuer != issuer
            || !match issuer {
                Some(caller) => {
                    caller.tgid == parent.tgid
                        && self.vfork_siblings_valid(inner, shared_domain, caller, Some(child.tgid))
                }
                None => Self::vfork_pair_domain_is_exclusive_locked(
                    inner,
                    shared_domain,
                    parent.tgid,
                    Some(child.tgid),
                ),
            }
        {
            return Err(LinuxProcessLifecycleErrorV1::SnapshotDrift);
        }
        Ok(())
    }

    fn rollback_initial(
        &self,
        policy: LinuxInitialProcessRegistrationPolicyV1,
        request: LinuxInitialProcessMechanismRequestV1,
    ) {
        let mut inner = self.inner.lock();
        let slot = pid_slot_v1(request.target_pid);
        let group = inner.groups[slot];
        let thread = inner.threads[slot];
        let (expected_group, expected_thread) = Self::expected_initial_installing(policy, request);
        if group == expected_group && thread == expected_thread {
            inner.groups[slot] = LinuxProcessGroupRecordV1::vacant();
            inner.threads[slot] = LinuxThreadRecordV1::vacant();
        } else if Self::initial_installing_identity_matches(group, thread, request) {
            inner.groups[slot].state = LinuxProcessLifecycleStateV1::Quarantined;
            inner.threads[slot].state = LinuxProcessLifecycleStateV1::Quarantined;
        }
    }

    fn rollback_thread(
        &self,
        policy: LinuxThreadRegistrationPolicyV1,
        request: LinuxThreadMechanismRequestV1,
    ) {
        let mut inner = self.inner.lock();
        let slot = pid_slot_v1(request.child_pid);
        let child = inner.threads[slot];
        let expected = LinuxThreadRecordV1 {
            state: LinuxProcessLifecycleStateV1::Installing,
            pid: policy.child_pid,
            tgid: policy.parent.tgid,
            execution_domain: request.execution_domain,
            group_authority_generation: policy.parent.group_authority_generation,
            fence_epoch: policy.parent.fence_epoch,
            registration_generation: request.registration_nonce,
            mutation_sequence: 1,
            installation_topology_sequence: request.topology_sequence,
            clear_child_tid: policy.clear_child_tid,
            mechanism_generation: 0,
            mechanism_plan_digest: Digest256::zero(),
        };
        if child == expected {
            inner.threads[slot] = LinuxThreadRecordV1::vacant();
        } else if Self::thread_installing_identity_matches(child, request) {
            self.quarantine_group_locked(&mut inner, request.tgid);
        }
    }

    fn quarantine_initial(
        &self,
        _policy: LinuxInitialProcessRegistrationPolicyV1,
        request: LinuxInitialProcessMechanismRequestV1,
    ) {
        let mut inner = self.inner.lock();
        let slot = pid_slot_v1(request.target_pid);
        let group = inner.groups[slot];
        let thread = inner.threads[slot];
        if Self::initial_installing_identity_matches(group, thread, request) {
            inner.groups[slot].state = LinuxProcessLifecycleStateV1::Quarantined;
            inner.threads[slot].state = LinuxProcessLifecycleStateV1::Quarantined;
        }
    }

    fn quarantine_thread(
        &self,
        _policy: LinuxThreadRegistrationPolicyV1,
        request: LinuxThreadMechanismRequestV1,
    ) {
        let mut inner = self.inner.lock();
        let child = inner.threads[pid_slot_v1(request.child_pid)];
        if Self::thread_installing_identity_matches(child, request) {
            self.quarantine_group_locked(&mut inner, request.tgid);
        }
    }

    fn quarantine_initial_pending_ack(
        &self,
        policy: LinuxInitialProcessRegistrationPolicyV1,
        request: LinuxInitialProcessMechanismRequestV1,
        _plan_ack: LinuxLifecyclePlanAckIdentityV1,
    ) {
        let mut inner = self.inner.lock();
        let slot = pid_slot_v1(request.target_pid);
        let group = inner.groups[slot];
        let leader = inner.threads[slot];
        if group.state == LinuxProcessLifecycleStateV1::LiveOwnedPendingAck
            && leader.state == LinuxProcessLifecycleStateV1::LiveOwnedPendingAck
            && group.leader_pid == policy.leader_pid
            && leader.pid == policy.leader_pid
            && group.authority_generation == request.registration_nonce
            && leader.registration_generation == request.registration_nonce
        {
            inner.groups[slot].state = LinuxProcessLifecycleStateV1::Quarantined;
            inner.threads[slot].state = LinuxProcessLifecycleStateV1::Quarantined;
        }
    }

    fn quarantine_thread_pending_ack(
        &self,
        policy: LinuxThreadRegistrationPolicyV1,
        request: LinuxThreadMechanismRequestV1,
        _plan_ack: LinuxLifecyclePlanAckIdentityV1,
    ) {
        let mut inner = self.inner.lock();
        let child = inner.threads[pid_slot_v1(request.child_pid)];
        if child.state == LinuxProcessLifecycleStateV1::LiveOwnedPendingAck
            && child.pid == request.child_pid
            && child.tgid == policy.parent.tgid
            && child.group_authority_generation == policy.parent.group_authority_generation
            && child.registration_generation == request.registration_nonce
        {
            self.quarantine_group_locked(&mut inner, request.tgid);
        }
    }

    fn quarantine_thread_awaiting_result(
        &self,
        policy: LinuxThreadRegistrationPolicyV1,
        request: LinuxThreadMechanismRequestV1,
    ) {
        let mut inner = self.inner.lock();
        let child = inner.threads[pid_slot_v1(request.child_pid)];
        let exact_child = child.state != LinuxProcessLifecycleStateV1::Vacant
            && child.pid == request.child_pid
            && child.tgid == policy.parent.tgid
            && child.registration_generation == request.registration_nonce;
        if exact_child {
            self.quarantine_group_locked(&mut inner, request.tgid);
        }
    }

    fn rollback_fork_child(
        &self,
        policy: LinuxForkChildRegistrationPolicyV1,
        request: LinuxForkChildMechanismRequestV1,
    ) {
        let mut inner = self.inner.lock();
        let child_slot = pid_slot_v1(request.child_pid);
        let group = inner.groups[child_slot];
        let thread = inner.threads[child_slot];
        let (expected_group, expected_thread) =
            Self::expected_fork_child_installing(policy, request);
        if group == expected_group && thread == expected_thread {
            inner.groups[child_slot] = LinuxProcessGroupRecordV1::vacant();
            inner.threads[child_slot] = LinuxThreadRecordV1::vacant();
        } else if Self::fork_child_identity_matches(group, thread, request) {
            self.quarantine_group_locked(&mut inner, request.child_pid);
        }
    }

    /// Quarantine the exact generation and any still-sharing V2 family.
    fn quarantine_fork_child(&self, request: LinuxForkChildMechanismRequestV1) {
        let mut inner = self.inner.lock();
        let child_slot = pid_slot_v1(request.child_pid);
        let group = inner.groups[child_slot];
        let thread = inner.threads[child_slot];
        if Self::fork_child_identity_matches(group, thread, request) {
            self.quarantine_group_locked(&mut inner, request.child_pid);
        }
    }

    fn quarantine_vfork_pair(
        &self,
        parent: LinuxProcessLiveIdentityV1,
        child: LinuxProcessLiveIdentityV1,
    ) {
        let mut inner = self.inner.lock();
        for identity in [child, parent] {
            let group = inner.groups[pid_slot_v1(identity.tgid)];
            let exact_group = group.state != LinuxProcessLifecycleStateV1::Vacant
                && group.leader_pid == identity.tgid
                && group.authority_generation == identity.authority_generation;
            if exact_group {
                self.quarantine_group_locked(&mut inner, identity.tgid);
            }
        }
    }

    fn expected_fork_child_installing(
        policy: LinuxForkChildRegistrationPolicyV1,
        request: LinuxForkChildMechanismRequestV1,
    ) -> (LinuxProcessGroupRecordV1, LinuxThreadRecordV1) {
        (
            LinuxProcessGroupRecordV1 {
                state: LinuxProcessLifecycleStateV1::Installing,
                sibling_issuer: policy.sibling_issuer(),
                leader_pid: request.child_pid,
                parent_pid: request.parent_tgid,
                process_group: request.process_group,
                execution_domain: request.execution_domain,
                authority_generation: request.registration_nonce,
                fence_epoch: 0,
                adopted_group_epoch: 0,
                mutation_sequence: 1,
                installation_topology_sequence: request.topology_sequence,
                mechanism_generation: 0,
                mechanism_plan_digest: Digest256::zero(),
            },
            LinuxThreadRecordV1 {
                state: LinuxProcessLifecycleStateV1::Installing,
                pid: request.child_pid,
                tgid: request.child_pid,
                execution_domain: request.execution_domain,
                group_authority_generation: request.registration_nonce,
                fence_epoch: 0,
                registration_generation: request.registration_nonce,
                mutation_sequence: 1,
                installation_topology_sequence: request.topology_sequence,
                clear_child_tid: policy.clear_child_tid,
                mechanism_generation: 0,
                mechanism_plan_digest: Digest256::zero(),
            },
        )
    }

    /// Every immutable field of the fork-child pair plus the exact mechanism
    /// identity, independent of the lifecycle state.
    fn fork_child_pair_matches(
        group: LinuxProcessGroupRecordV1,
        thread: LinuxThreadRecordV1,
        policy: LinuxForkChildRegistrationPolicyV1,
        request: LinuxForkChildMechanismRequestV1,
        ack: LinuxLifecyclePlanAckIdentityV1,
    ) -> bool {
        let (template_group, template_thread) =
            Self::expected_fork_child_installing(policy, request);
        group.leader_pid == template_group.leader_pid
            && group.parent_pid == template_group.parent_pid
            && group.sibling_issuer == template_group.sibling_issuer
            && group.process_group == template_group.process_group
            && group.adopted_group_epoch == template_group.adopted_group_epoch
            && group.execution_domain == template_group.execution_domain
            && group.authority_generation == template_group.authority_generation
            && group.fence_epoch == template_group.fence_epoch
            && group.mutation_sequence == template_group.mutation_sequence
            && group.installation_topology_sequence == template_group.installation_topology_sequence
            && group.mechanism_generation == ack.mechanism_generation
            && group.mechanism_plan_digest == ack.mechanism_plan_digest
            && thread.pid == template_thread.pid
            && thread.tgid == template_thread.tgid
            && thread.execution_domain == template_thread.execution_domain
            && thread.group_authority_generation == template_thread.group_authority_generation
            && thread.fence_epoch == template_thread.fence_epoch
            && thread.registration_generation == template_thread.registration_generation
            && thread.mutation_sequence == template_thread.mutation_sequence
            && thread.installation_topology_sequence
                == template_thread.installation_topology_sequence
            && thread.clear_child_tid == template_thread.clear_child_tid
            && thread.mechanism_generation == ack.mechanism_generation
            && thread.mechanism_plan_digest == ack.mechanism_plan_digest
    }

    fn fork_child_identity_matches(
        group: LinuxProcessGroupRecordV1,
        thread: LinuxThreadRecordV1,
        request: LinuxForkChildMechanismRequestV1,
    ) -> bool {
        group.state != LinuxProcessLifecycleStateV1::Vacant
            && thread.state != LinuxProcessLifecycleStateV1::Vacant
            && group.leader_pid == request.child_pid
            && thread.pid == request.child_pid
            && thread.tgid == request.child_pid
            && group.authority_generation == request.registration_nonce
            && thread.registration_generation == request.registration_nonce
    }

    /// The parent group and thread stay the exact live generation, and a
    /// vfork root remains shared by the admitted pair or bounded set.
    fn validate_fork_parent_locked(
        &self,
        inner: &LinuxProcessLifecycleRegistryInnerV1,
        policy: LinuxForkChildRegistrationPolicyV1,
        request: LinuxForkChildMechanismRequestV1,
    ) -> Result<(), LinuxProcessLifecycleErrorV1> {
        let parent = policy.parent;
        let group = self.validate_group_locked(
            inner,
            LinuxProcessLiveIdentityV1 {
                tgid: parent.tgid,
                authority_generation: parent.group_authority_generation,
                fence_epoch: parent.fence_epoch,
            },
        )?;
        self.validate_thread_locked(inner, parent)?;
        match policy.address_space {
            LinuxForkChildAddressSpaceV1::CopyOnWrite => Ok(()),
            LinuxForkChildAddressSpaceV1::SharedRootSiblingsV2 => {
                if !self.vfork_siblings_valid(
                    inner,
                    request.execution_domain,
                    parent,
                    Some(request.child_pid),
                ) {
                    return Err(LinuxProcessLifecycleErrorV1::SharedExecutionDomain);
                }
                Ok(())
            }
            LinuxForkChildAddressSpaceV1::SharedRootVfork => {
                if group.execution_domain != request.execution_domain {
                    return Err(LinuxProcessLifecycleErrorV1::StaleGeneration);
                }
                if !Self::vfork_pair_domain_is_exclusive_locked(
                    inner,
                    request.execution_domain,
                    parent.tgid,
                    Some(request.child_pid),
                ) {
                    return Err(LinuxProcessLifecycleErrorV1::SharedExecutionDomain);
                }
                Ok(())
            }
        }
    }

    /// True only when every non-Vacant group or thread on `domain` belongs to
    /// the parent TGID or, once registered, the one vfork child TGID.
    fn vfork_pair_domain_is_exclusive_locked(
        inner: &LinuxProcessLifecycleRegistryInnerV1,
        domain: LinuxExecutionDomainIdentityV1,
        parent_tgid: u32,
        child_tgid: Option<u32>,
    ) -> bool {
        let in_pair = |tgid: u32| tgid == parent_tgid || Some(tgid) == child_tgid;
        domain.is_valid()
            && !inner.groups.iter().any(|group| {
                group.state != LinuxProcessLifecycleStateV1::Vacant
                    && group.execution_domain == domain
                    && !in_pair(group.leader_pid)
            })
            && !inner.threads.iter().any(|thread| {
                thread.state != LinuxProcessLifecycleStateV1::Vacant
                    && thread.execution_domain == domain
                    && !in_pair(thread.tgid)
            })
    }

    fn execution_domain_in_use_locked(
        inner: &LinuxProcessLifecycleRegistryInnerV1,
        domain: LinuxExecutionDomainIdentityV1,
    ) -> bool {
        inner.groups.iter().any(|group| {
            group.state != LinuxProcessLifecycleStateV1::Vacant && group.execution_domain == domain
        }) || inner.threads.iter().any(|thread| {
            thread.state != LinuxProcessLifecycleStateV1::Vacant
                && thread.execution_domain == domain
        })
    }

    fn expected_initial_installing(
        policy: LinuxInitialProcessRegistrationPolicyV1,
        request: LinuxInitialProcessMechanismRequestV1,
    ) -> (LinuxProcessGroupRecordV1, LinuxThreadRecordV1) {
        (
            LinuxProcessGroupRecordV1 {
                state: LinuxProcessLifecycleStateV1::Installing,
                sibling_issuer: None,
                leader_pid: policy.leader_pid,
                parent_pid: policy.parent_pid,
                process_group: policy.process_group,
                execution_domain: policy.execution_domain,
                authority_generation: request.registration_nonce,
                fence_epoch: 0,
                adopted_group_epoch: 0,
                mutation_sequence: 1,
                installation_topology_sequence: request.topology_sequence,
                mechanism_generation: 0,
                mechanism_plan_digest: Digest256::zero(),
            },
            LinuxThreadRecordV1 {
                state: LinuxProcessLifecycleStateV1::Installing,
                pid: policy.leader_pid,
                tgid: policy.leader_pid,
                execution_domain: policy.execution_domain,
                group_authority_generation: request.registration_nonce,
                fence_epoch: 0,
                registration_generation: request.registration_nonce,
                mutation_sequence: 1,
                installation_topology_sequence: request.topology_sequence,
                clear_child_tid: 0,
                mechanism_generation: 0,
                mechanism_plan_digest: Digest256::zero(),
            },
        )
    }

    fn initial_installing_identity_matches(
        group: LinuxProcessGroupRecordV1,
        thread: LinuxThreadRecordV1,
        request: LinuxInitialProcessMechanismRequestV1,
    ) -> bool {
        group.state == LinuxProcessLifecycleStateV1::Installing
            && thread.state == LinuxProcessLifecycleStateV1::Installing
            && group.leader_pid == request.target_pid
            && thread.pid == request.target_pid
            && group.authority_generation == request.registration_nonce
            && thread.registration_generation == request.registration_nonce
    }

    fn thread_installing_identity_matches(
        child: LinuxThreadRecordV1,
        request: LinuxThreadMechanismRequestV1,
    ) -> bool {
        child.state == LinuxProcessLifecycleStateV1::Installing
            && child.pid == request.child_pid
            && child.tgid == request.tgid
            && child.registration_generation == request.registration_nonce
    }

    fn quarantine_group_locked(&self, inner: &mut LinuxProcessLifecycleRegistryInnerV1, tgid: u32) {
        self.quarantine_sharing_family(inner, tgid);
        self.quarantine_single_group_locked(inner, tgid);
    }

    fn quarantine_single_group_locked(
        &self,
        inner: &mut LinuxProcessLifecycleRegistryInnerV1,
        tgid: u32,
    ) {
        let slot = pid_slot_v1(tgid);
        if inner.groups[slot].leader_pid == tgid {
            inner.groups[slot].state = LinuxProcessLifecycleStateV1::Quarantined;
        }
        for thread in &mut inner.threads {
            if thread.tgid == tgid && thread.state != LinuxProcessLifecycleStateV1::Vacant {
                thread.state = LinuxProcessLifecycleStateV1::Quarantined;
            }
        }
    }

    fn next_group_mutation_or_quarantine(
        &self,
        inner: &mut LinuxProcessLifecycleRegistryInnerV1,
        tgid: u32,
    ) -> Result<u64, LinuxProcessLifecycleErrorV1> {
        let slot = pid_slot_v1(tgid);
        let Some(next) = next_nonwrapping(inner.groups[slot].mutation_sequence) else {
            self.quarantine_group_locked(inner, tgid);
            return Err(LinuxProcessLifecycleErrorV1::MutationSequenceExhausted);
        };
        inner.groups[slot].mutation_sequence = next;
        Ok(next)
    }

    fn exact_sets_match_locked(
        &self,
        inner: &LinuxProcessLifecycleRegistryInnerV1,
        group: LinuxProcessGroupRecordV1,
        expected_members: &[u32],
        expected_root_members: &[u32],
    ) -> Result<bool, LinuxProcessLifecycleErrorV1> {
        if expected_members.is_empty()
            || expected_root_members.is_empty()
            || expected_members.iter().any(|pid| !is_dynamic_pid_v1(*pid))
            || expected_root_members
                .iter()
                .any(|pid| !is_dynamic_pid_v1(*pid))
            || expected_members.windows(2).any(|pair| pair[0] >= pair[1])
            || expected_root_members
                .windows(2)
                .any(|pair| pair[0] >= pair[1])
            || expected_members
                .iter()
                .any(|pid| expected_root_members.binary_search(pid).is_err())
        {
            return Ok(false);
        }

        let mut member_count = 0;
        let mut root_member_count = 0;
        for thread in &inner.threads {
            let in_group = thread.tgid == group.leader_pid;
            let in_root = thread.execution_domain == group.execution_domain;
            match thread.state {
                LinuxProcessLifecycleStateV1::Installing
                | LinuxProcessLifecycleStateV1::LiveOwnedPendingAck
                    if in_group || in_root =>
                {
                    return Err(LinuxProcessLifecycleErrorV1::RegistrationInFlight);
                }
                LinuxProcessLifecycleStateV1::Quarantined if in_group || in_root => {
                    return Err(LinuxProcessLifecycleErrorV1::Quarantined);
                }
                LinuxProcessLifecycleStateV1::LiveOwned => {
                    if in_group {
                        member_count += 1;
                        if expected_members.binary_search(&thread.pid).is_err() {
                            return Ok(false);
                        }
                    }
                    if in_root {
                        root_member_count += 1;
                        if expected_root_members.binary_search(&thread.pid).is_err() {
                            return Ok(false);
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(member_count == expected_members.len()
            && root_member_count == expected_root_members.len())
    }

    fn copy_exact_sets_locked(
        &self,
        inner: &LinuxProcessLifecycleRegistryInnerV1,
        group: LinuxProcessGroupRecordV1,
        members_buffer: &mut [u32],
        root_members_buffer: &mut [u32],
    ) -> Result<(usize, usize), LinuxProcessLifecycleErrorV1> {
        let mut member_count = 0;
        let mut root_member_count = 0;
        for thread in &inner.threads {
            let in_group = thread.tgid == group.leader_pid;
            let in_root = thread.execution_domain == group.execution_domain;
            match thread.state {
                LinuxProcessLifecycleStateV1::Installing
                | LinuxProcessLifecycleStateV1::LiveOwnedPendingAck
                    if in_group || in_root =>
                {
                    return Err(LinuxProcessLifecycleErrorV1::RegistrationInFlight);
                }
                LinuxProcessLifecycleStateV1::Quarantined if in_group || in_root => {
                    return Err(LinuxProcessLifecycleErrorV1::Quarantined);
                }
                LinuxProcessLifecycleStateV1::LiveOwned => {
                    if in_group {
                        member_count += 1;
                    }
                    if in_root {
                        root_member_count += 1;
                    }
                }
                _ => {}
            }
        }
        if member_count == 0
            || root_member_count == 0
            || members_buffer.len() < member_count
            || root_members_buffer.len() < root_member_count
        {
            return Err(LinuxProcessLifecycleErrorV1::SnapshotCapacityExceeded);
        }

        let mut member_index = 0;
        let mut root_index = 0;
        for thread in &inner.threads {
            if thread.state != LinuxProcessLifecycleStateV1::LiveOwned {
                continue;
            }
            if thread.tgid == group.leader_pid {
                members_buffer[member_index] = thread.pid;
                member_index += 1;
            }
            if thread.execution_domain == group.execution_domain {
                root_members_buffer[root_index] = thread.pid;
                root_index += 1;
            }
        }
        members_buffer[..member_index].sort_unstable();
        root_members_buffer[..root_index].sort_unstable();
        if members_buffer[..member_index]
            .binary_search(&group.leader_pid)
            .is_err()
            || members_buffer[..member_index].iter().any(|pid| {
                root_members_buffer[..root_index]
                    .binary_search(pid)
                    .is_err()
            })
        {
            return Err(LinuxProcessLifecycleErrorV1::SnapshotDrift);
        }
        Ok((member_index, root_index))
    }

    const fn thread_identity(record: LinuxThreadRecordV1) -> LinuxThreadLiveIdentityV1 {
        LinuxThreadLiveIdentityV1 {
            pid: record.pid,
            tgid: record.tgid,
            group_authority_generation: record.group_authority_generation,
            fence_epoch: record.fence_epoch,
            registration_generation: record.registration_generation,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::proc::{PID_GENERATION_MASK_V1, PID_INDEX_BITS_V1};
    use core::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Mutex as TestMutex;

    use crate::terminal_exit::{
        ExecutionRetiringSetViewV1, LinuxTerminalFrontierIdentityV1, LinuxTgidDrainAttemptV1,
        LinuxTgidDrainedPreparingTokenV1, LinuxTgidPreparingTokenV1,
        LinuxThreadGroupExitAdmissionV1, LinuxThreadGroupExitIntentInputV1,
        LinuxThreadGroupExitIntentV1, LinuxThreadGroupExitOriginV1,
    };

    pub(super) static TEST_LOCK: TestMutex<()> = TestMutex::new(());
    // The registry and TGID fence are process-global. Other test modules pin
    // slots 100..=930 (effect journal 600..=659, descriptor handoff 700..=929),
    // so lifecycle fixtures allocate above that range.
    static NEXT_PID_SLOT: AtomicU32 = AtomicU32::new(1024);

    fn fresh_pid() -> u32 {
        let slot = NEXT_PID_SLOT.fetch_add(1, Ordering::Relaxed);
        assert!(
            (slot as usize) < PID_SLOT_COUNT_V1,
            "test PID slots exhausted"
        );
        (1 << PID_INDEX_BITS_V1) | slot
    }

    fn same_slot_next_generation(pid: u32) -> u32 {
        let generation = ((pid >> PID_INDEX_BITS_V1) + 1) & PID_GENERATION_MASK_V1;
        (generation << PID_INDEX_BITS_V1) | pid_slot_v1(pid) as u32
    }

    fn domain(seed: u32) -> LinuxExecutionDomainIdentityV1 {
        LinuxExecutionDomainIdentityV1::new(
            u64::from(seed) * EXECUTION_CREATION_ROOT_ALIGNMENT_V1,
            u64::from(seed) + 1,
        )
        .expect("valid execution domain")
    }

    fn initial_policy(leader_pid: u32) -> LinuxInitialProcessRegistrationPolicyV1 {
        LinuxInitialProcessRegistrationPolicyV1 {
            leader_pid,
            parent_pid: INIT_REAPER_PLACEHOLDER_PID_V1,
            process_group: leader_pid,
            execution_domain: domain(leader_pid),
        }
    }

    fn plan_ack(
        target_pid: u32,
        registry_generation: u64,
        topology_sequence: u64,
        mechanism_generation: u64,
        digest_byte: u8,
    ) -> LinuxLifecyclePlanAckIdentityV1 {
        LinuxLifecyclePlanAckIdentityV1::new(
            target_pid,
            registry_generation,
            topology_sequence,
            mechanism_generation,
            Digest256::from_bytes([digest_byte; 32]),
        )
        .expect("valid exact plan ACK")
    }

    fn commit_group(
        registry: &'static LinuxProcessLifecycleRegistryV1,
    ) -> LinuxInitialProcessRegistrationCommitV1 {
        commit_group_for(registry, initial_policy(fresh_pid()))
    }

    fn commit_group_for(
        registry: &'static LinuxProcessLifecycleRegistryV1,
        policy: LinuxInitialProcessRegistrationPolicyV1,
    ) -> LinuxInitialProcessRegistrationCommitV1 {
        let pre_submit = registry
            .prepare_initial_process_registration(policy)
            .expect("prepare initial process");
        let submitted = pre_submit.into_submission();
        let request = submitted.request();
        let receipt = LinuxInitialProcessMechanismReceiptV1::from_verified_kernel_transport(
            request,
            request.registration_nonce() + 100,
        )
        .expect("receipt");
        let ack = plan_ack(
            request.target_pid(),
            request.registration_nonce(),
            request.topology_sequence,
            receipt.mechanism_generation,
            0xa1,
        );
        submitted
            .commit_pending_ack(receipt, ack)
            .expect("commit initial pending ACK")
            .acknowledge_exact_plan(ack)
            .expect("commit initial exact plan ACK")
    }

    #[test]
    fn absent_pristine_registration_reclaims_exact_old_generation_and_fence() {
        let _lock = TEST_LOCK.lock().unwrap();
        let registry = linux_process_lifecycle_registry_v1();
        let old = commit_group(registry);
        let next_pid = same_slot_next_generation(old.process.tgid);
        let next = initial_policy(next_pid);
        registry
            .reconcile_retired_pristine_initial_with(next, |pid| {
                assert_eq!(pid, old.process.tgid);
                Err(crate::Error::NotFound)
            })
            .unwrap();
        let new = commit_group_for(registry, next);
        assert_eq!(new.process.tgid, next_pid);
        assert!(new.process.fence_epoch > old.process.fence_epoch);
        assert!(
            linux_tgid_generation_fence_v1()
                .admit_operation(old.process.tgid, old.process.fence_epoch)
                .is_err()
        );
        registry
            .reconcile_retired_pristine_initial_with(next, |_| {
                panic!("same generation is not retirement")
            })
            .unwrap();
        assert_eq!(
            registry.inner.lock().groups[pid_slot_v1(next_pid)].leader_pid,
            next_pid
        );
    }

    #[test]
    fn absence_reconciliation_preserves_live_changed_or_busy_registrations() {
        let _lock = TEST_LOCK.lock().unwrap();
        let registry = linux_process_lifecycle_registry_v1();
        let old = commit_group(registry);
        let slot = pid_slot_v1(old.process.tgid);
        let next = initial_policy(same_slot_next_generation(old.process.tgid));
        let before = registry.inner.lock().groups[slot];
        for observed in [
            Ok(None),
            Ok(Some(0)),
            Err(crate::Error::PermissionDenied),
            Err(crate::Error::IOError),
        ] {
            registry
                .reconcile_retired_pristine_initial_with(next, |_| observed)
                .unwrap();
            assert_eq!(registry.inner.lock().groups[slot], before);
        }
        let operation = linux_tgid_generation_fence_v1()
            .admit_operation(old.process.tgid, old.process.fence_epoch)
            .unwrap();
        assert_eq!(
            registry.reconcile_retired_pristine_initial_with(next, |_| Err(crate::Error::NotFound)),
            Err(LinuxProcessLifecycleErrorV1::Fence(
                LinuxTgidFenceErrorV1::AdmissionClosed
            ))
        );
        assert_eq!(registry.inner.lock().groups[slot], before);
        drop(operation);
        let drift = registry.reconcile_retired_pristine_initial_with(next, |_| {
            // Also proves no registry lock crosses the Kernel query.
            registry.inner.lock().groups[slot].mutation_sequence += 1;
            Err(crate::Error::NotFound)
        });
        assert_eq!(drift, Err(LinuxProcessLifecycleErrorV1::SnapshotDrift));
        registry
            .reconcile_retired_pristine_initial_with(next, |_| {
                panic!("mutated group must remain owned")
            })
            .unwrap();
        assert_eq!(
            registry.inner.lock().groups[slot].leader_pid,
            old.process.tgid
        );
        assert!(
            linux_tgid_generation_fence_v1()
                .admit_operation(old.process.tgid, old.process.fence_epoch)
                .is_ok()
        );
    }

    #[test]
    fn absence_reconciliation_rejects_other_threads_and_generation_or_domain_aliases() {
        let _lock = TEST_LOCK.lock().unwrap();
        let registry = linux_process_lifecycle_registry_v1();
        let old = commit_group(registry);
        let mut next = initial_policy(same_slot_next_generation(old.process.tgid));
        next.execution_domain = initial_policy(old.process.tgid).execution_domain;
        registry
            .reconcile_retired_pristine_initial_with(next, |_| {
                panic!("same domain is not a fresh incarnation")
            })
            .unwrap();
        registry
            .reconcile_retired_pristine_initial_with(initial_policy(old.process.tgid), |_| {
                panic!("replay")
            })
            .unwrap();
        let _thread = commit_thread(registry, old.leader_thread);
        registry
            .reconcile_retired_pristine_initial_with(initial_policy(next.leader_pid), |_| {
                panic!("thread group must remain owned")
            })
            .unwrap();
        assert_eq!(
            registry.inner.lock().groups[pid_slot_v1(old.process.tgid)].leader_pid,
            old.process.tgid
        );
    }

    fn commit_thread(
        registry: &'static LinuxProcessLifecycleRegistryV1,
        parent: LinuxThreadLiveIdentityV1,
    ) -> LinuxThreadLiveIdentityV1 {
        commit_thread_at(registry, parent, fresh_pid())
    }

    fn commit_thread_at(
        registry: &'static LinuxProcessLifecycleRegistryV1,
        parent: LinuxThreadLiveIdentityV1,
        child_pid: u32,
    ) -> LinuxThreadLiveIdentityV1 {
        let pre_submit = registry
            .begin_thread_registration(parent, child_pid, 0)
            .expect("prepare thread");
        let submitted = pre_submit.into_submission();
        let request = submitted.request();
        let receipt = LinuxThreadMechanismReceiptV1::from_verified_kernel_transport(
            request,
            request.registration_nonce() + 200,
        )
        .expect("receipt");
        let ack = plan_ack(
            request.child_pid(),
            request.registration_nonce(),
            request.topology_sequence,
            receipt.mechanism_generation,
            0xa2,
        );
        let awaiting = submitted
            .commit_pending_ack(receipt, ack)
            .expect("commit thread pending ACK")
            .acknowledge_exact_plan(ack)
            .expect("commit thread exact plan ACK");
        admit_thread(registry, awaiting, ack)
    }

    fn admitted(
        ack: LinuxLifecyclePlanAckIdentityV1,
        child_domain: LinuxExecutionDomainIdentityV1,
    ) -> LinuxCloneKernelResultV1 {
        LinuxCloneKernelResultV1 {
            plan_ack: ack,
            outcome: LinuxCloneKernelOutcomeV1::Admitted { child_domain },
        }
    }

    fn admit_thread(
        registry: &'static LinuxProcessLifecycleRegistryV1,
        awaiting: LinuxThreadAwaitingKernelResultV1<'static>,
        ack: LinuxLifecyclePlanAckIdentityV1,
    ) -> LinuxThreadLiveIdentityV1 {
        let thread = awaiting.thread();
        let domain = registry
            .thread_record(thread.pid())
            .expect("child record")
            .execution_domain;
        assert_eq!(
            awaiting.complete_kernel_result(admitted(ack, domain)),
            Ok(LinuxThreadCloneCompletionV1::Admitted(thread))
        );
        thread
    }

    fn begin_drain(
        snapshot: &LinuxProcessLifecycleSnapshotV1<'_>,
        caller_pid: u32,
        transition_nonce: u64,
    ) -> LinuxTgidPreparingTokenV1 {
        let process = snapshot.process();
        let admission = LinuxThreadGroupExitIntentV1::stage(LinuxThreadGroupExitIntentInputV1 {
            origin: LinuxThreadGroupExitOriginV1::ExitGroup,
            caller_pid,
            target_pid: caller_pid,
            tgid: process.tgid(),
            parent_pid: snapshot.parent_pid(),
            process_group: snapshot.process_group(),
            status: 7,
            members: snapshot.members(),
            root_members: snapshot.root_members(),
        })
        .expect("stage exact lifecycle snapshot");
        let intent = match admission {
            LinuxThreadGroupExitAdmissionV1::Ready(intent) => intent,
            LinuxThreadGroupExitAdmissionV1::DeferredForeignTarget(_) => {
                panic!("local exit_group must not defer")
            }
        };
        let retiring = ExecutionRetiringSetViewV1 {
            epoch: 91,
            members: snapshot.members(),
        };
        let terminal = LinuxTerminalFrontierIdentityV1 {
            epoch: 91,
            caller_core: 0,
            caller_pid,
            transition_nonce,
        };
        intent
            .bind_terminal(retiring, terminal)
            .expect("bind terminal identity")
            .begin_group_state_drain(process.fence_identity())
            .expect("begin PREPARING")
    }

    fn seal_drained(token: LinuxTgidPreparingTokenV1) -> LinuxTgidDrainedPreparingTokenV1 {
        match token.try_seal_drained().expect("drain attempt") {
            LinuxTgidDrainAttemptV1::Drained(drained) => drained,
            LinuxTgidDrainAttemptV1::Pending { active_ops, .. } => {
                panic!("expected drained fence, active_ops={active_ops}")
            }
        }
    }

    fn abort_revalidation_failure(
        result: Result<
            LinuxProcessLifecycleDrainedCompositeV1<'_>,
            LinuxProcessLifecycleRevalidationFailureV1<'_>,
        >,
        expected: LinuxProcessLifecycleErrorV1,
    ) {
        match result {
            Ok(composite) => {
                assert_abort_ok(composite.abort());
                panic!("expected revalidation failure")
            }
            Err(failure) => {
                assert_eq!(failure.error(), expected);
                assert_abort_ok(failure.abort());
            }
        }
    }

    fn assert_abort_ok<T>(result: Result<(), LinuxProcessLifecycleAbortFailureV1<T>>) {
        if let Err(failure) = result {
            let error = failure.error();
            let _retained_owner = failure.into_owner();
            panic!("lifecycle abort failed: {error:?}");
        }
    }

    #[test]
    fn invalid_full_generation_inputs_fail_before_installing() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();
        let mut policy = initial_policy(fresh_pid());
        policy.leader_pid = pid_slot_v1(policy.leader_pid) as u32;
        assert!(matches!(
            registry.prepare_initial_process_registration(policy),
            Err(LinuxProcessLifecycleErrorV1::InvalidPid)
        ));

        let mut policy = initial_policy(fresh_pid());
        policy.execution_domain = LinuxExecutionDomainIdentityV1::invalid();
        assert!(matches!(
            registry.prepare_initial_process_registration(policy),
            Err(LinuxProcessLifecycleErrorV1::InvalidExecutionDomain)
        ));

        let leader = fresh_pid();
        let mut policy = initial_policy(leader);
        policy.execution_domain = LinuxExecutionDomainIdentityV1 {
            root: EXECUTION_CREATION_ROOT_ALIGNMENT_V1 + 1,
            incarnation: 1,
        };
        assert!(matches!(
            registry.prepare_initial_process_registration(policy),
            Err(LinuxProcessLifecycleErrorV1::InvalidExecutionDomain)
        ));
        assert_eq!(
            registry.group_record(leader).expect("group").state,
            LinuxProcessLifecycleStateV1::Vacant
        );
        assert!(
            LinuxExecutionDomainIdentityV1::new(EXECUTION_CREATION_ROOT_ALIGNMENT_V1 + 1, 1)
                .is_none()
        );
    }

    #[test]
    fn prepared_initial_owner_drop_rolls_back_both_slots() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();
        let leader = fresh_pid();
        let owner = registry
            .prepare_initial_process_registration(initial_policy(leader))
            .expect("prepare");
        assert_eq!(
            registry.group_record(leader).expect("group").state,
            LinuxProcessLifecycleStateV1::Installing
        );
        assert!(matches!(
            registry.prepare_initial_process_registration(initial_policy(leader)),
            Err(LinuxProcessLifecycleErrorV1::RegistrationInFlight)
        ));
        drop(owner);
        assert_eq!(
            registry.group_record(leader).expect("group").state,
            LinuxProcessLifecycleStateV1::Vacant
        );
        assert_eq!(
            registry.thread_record(leader).expect("thread").state,
            LinuxProcessLifecycleStateV1::Vacant
        );
    }

    #[test]
    fn exact_receipt_commit_rejects_replay_and_same_slot_generation_alias() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();
        let leader = fresh_pid();
        let pre_submit = registry
            .prepare_initial_process_registration(initial_policy(leader))
            .expect("prepare");
        let submitted = pre_submit.into_submission();
        let request = submitted.request();
        let receipt =
            LinuxInitialProcessMechanismReceiptV1::from_verified_kernel_transport(request, 10)
                .expect("receipt");
        let ack = plan_ack(
            request.target_pid(),
            request.registration_nonce(),
            request.topology_sequence,
            receipt.mechanism_generation,
            0xb1,
        );
        let committed = submitted
            .commit_pending_ack(receipt, ack)
            .expect("pending ACK")
            .acknowledge_exact_plan(ack)
            .expect("exact plan ACK");
        assert_eq!(committed.process().tgid(), leader);
        assert_eq!(
            registry.resolve_live_thread(leader).expect("leader thread"),
            committed.leader_thread()
        );
        assert!(matches!(
            registry.prepare_initial_process_registration(initial_policy(leader)),
            Err(LinuxProcessLifecycleErrorV1::AlreadyRegistered)
        ));
        assert!(matches!(
            registry.prepare_initial_process_registration(initial_policy(
                same_slot_next_generation(leader)
            )),
            Err(LinuxProcessLifecycleErrorV1::StaleGeneration)
        ));
    }

    #[test]
    fn initial_registration_stays_pending_until_exact_plan_ack() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();
        let leader = fresh_pid();
        let submitted = registry
            .prepare_initial_process_registration(initial_policy(leader))
            .expect("prepare")
            .into_submission();
        let request = submitted.request();
        let receipt = LinuxInitialProcessMechanismReceiptV1::from_verified_kernel_transport(
            request,
            request.registration_nonce() + 10,
        )
        .expect("receipt");
        let ack = plan_ack(
            leader,
            request.registration_nonce(),
            request.topology_sequence,
            receipt.mechanism_generation,
            0xc1,
        );
        let pending = submitted
            .commit_pending_ack(receipt, ack)
            .expect("pending ACK");
        assert_eq!(
            registry.group_record(leader).expect("group").state,
            LinuxProcessLifecycleStateV1::LiveOwnedPendingAck
        );
        assert_eq!(
            registry.resolve_live_thread(leader),
            Err(LinuxProcessLifecycleErrorV1::RegistrationInFlight)
        );
        let committed = pending.acknowledge_exact_plan(ack).expect("exact plan ACK");
        assert_eq!(
            registry.resolve_live_thread(leader),
            Ok(committed.leader_thread())
        );
    }

    #[test]
    fn wrong_initial_plan_ack_quarantines_exact_pending_owner() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();
        let leader = fresh_pid();
        let submitted = registry
            .prepare_initial_process_registration(initial_policy(leader))
            .expect("prepare")
            .into_submission();
        let request = submitted.request();
        let receipt = LinuxInitialProcessMechanismReceiptV1::from_verified_kernel_transport(
            request,
            request.registration_nonce() + 11,
        )
        .expect("receipt");
        let expected_ack = plan_ack(
            leader,
            request.registration_nonce(),
            request.topology_sequence,
            receipt.mechanism_generation,
            0xc2,
        );
        let wrong_ack = LinuxLifecyclePlanAckIdentityV1 {
            mechanism_plan_digest: Digest256::from_bytes([0xc3; 32]),
            ..expected_ack
        };
        let pending = submitted
            .commit_pending_ack(receipt, expected_ack)
            .expect("pending ACK");
        assert_eq!(
            pending.acknowledge_exact_plan(wrong_ack),
            Err(LinuxProcessLifecycleErrorV1::PlanAckMismatch)
        );
        assert_eq!(
            registry.group_record(leader).expect("group").state,
            LinuxProcessLifecycleStateV1::Quarantined
        );
        assert_eq!(
            registry.thread_record(leader).expect("thread").state,
            LinuxProcessLifecycleStateV1::Quarantined
        );
    }

    #[test]
    fn initial_pending_ack_rejects_full_group_and_leader_record_drift() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();
        let leader = fresh_pid();
        let submitted = registry
            .prepare_initial_process_registration(initial_policy(leader))
            .expect("prepare")
            .into_submission();
        let request = submitted.request();
        let receipt = LinuxInitialProcessMechanismReceiptV1::from_verified_kernel_transport(
            request,
            request.registration_nonce() + 16,
        )
        .expect("receipt");
        let ack = plan_ack(
            leader,
            request.registration_nonce(),
            request.topology_sequence,
            receipt.mechanism_generation,
            0xc9,
        );
        let pending = submitted
            .commit_pending_ack(receipt, ack)
            .expect("pending ACK");
        {
            let mut inner = registry.inner.lock();
            let slot = pid_slot_v1(leader);
            inner.groups[slot].parent_pid = fresh_pid();
            inner.groups[slot].process_group = fresh_pid();
            inner.groups[slot].mutation_sequence += 1;
            inner.threads[slot].clear_child_tid = 0x4100;
        }
        assert_eq!(
            pending.acknowledge_exact_plan(ack),
            Err(LinuxProcessLifecycleErrorV1::StaleGeneration)
        );
        assert_eq!(
            registry.group_record(leader).expect("group").state,
            LinuxProcessLifecycleStateV1::Quarantined
        );
        assert_eq!(
            registry.thread_record(leader).expect("thread").state,
            LinuxProcessLifecycleStateV1::Quarantined
        );
    }

    #[test]
    fn thread_pending_ack_rejects_child_parent_and_group_record_drift() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();
        let committed = commit_group(registry);
        let parent = committed.leader_thread();
        let child_pid = fresh_pid();
        let submitted = registry
            .begin_thread_registration(parent, child_pid, 0)
            .expect("prepare child")
            .into_submission();
        let request = submitted.request();
        let receipt = LinuxThreadMechanismReceiptV1::from_verified_kernel_transport(
            request,
            request.registration_nonce() + 17,
        )
        .expect("receipt");
        let ack = plan_ack(
            child_pid,
            request.registration_nonce(),
            request.topology_sequence,
            receipt.mechanism_generation,
            0xca,
        );
        let pending = submitted
            .commit_pending_ack(receipt, ack)
            .expect("pending ACK");
        {
            let mut inner = registry.inner.lock();
            inner.threads[pid_slot_v1(child_pid)].clear_child_tid = 0x4200;
            inner.threads[pid_slot_v1(parent.pid())].clear_child_tid = 0x4300;
            inner.groups[pid_slot_v1(parent.tgid())].parent_pid = fresh_pid();
        }
        assert_eq!(
            pending.acknowledge_exact_plan(ack).err(),
            Some(LinuxProcessLifecycleErrorV1::StaleGeneration)
        );
        assert_eq!(
            registry
                .group_record(committed.process().tgid())
                .expect("group")
                .state,
            LinuxProcessLifecycleStateV1::Quarantined
        );
        assert_eq!(
            registry.thread_record(child_pid).expect("child").state,
            LinuxProcessLifecycleStateV1::Quarantined
        );
    }

    #[test]
    fn dropped_thread_pending_ack_quarantines_exact_group() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();
        let committed = commit_group(registry);
        let child_pid = fresh_pid();
        let submitted = registry
            .begin_thread_registration(committed.leader_thread(), child_pid, 0)
            .expect("prepare child")
            .into_submission();
        let request = submitted.request();
        let receipt = LinuxThreadMechanismReceiptV1::from_verified_kernel_transport(
            request,
            request.registration_nonce() + 12,
        )
        .expect("receipt");
        let ack = plan_ack(
            child_pid,
            request.registration_nonce(),
            request.topology_sequence,
            receipt.mechanism_generation,
            0xc4,
        );
        let pending = submitted
            .commit_pending_ack(receipt, ack)
            .expect("pending ACK");
        assert_eq!(
            registry.thread_record(child_pid).expect("child").state,
            LinuxProcessLifecycleStateV1::LiveOwnedPendingAck
        );
        drop(pending);
        assert_eq!(
            registry
                .group_record(committed.process().tgid())
                .expect("group")
                .state,
            LinuxProcessLifecycleStateV1::Quarantined
        );
        assert_eq!(
            registry.thread_record(child_pid).expect("child").state,
            LinuxProcessLifecycleStateV1::Quarantined
        );
    }

    #[test]
    fn receipt_cross_bind_mismatch_quarantines_partial_registration() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();
        let leader = fresh_pid();
        let pre_submit = registry
            .prepare_initial_process_registration(initial_policy(leader))
            .expect("prepare");
        let submitted = pre_submit.into_submission();
        let request = submitted.request();
        let mut wrong_request = request;
        wrong_request.registration_nonce += 1;
        let wrong = LinuxInitialProcessMechanismReceiptV1::from_verified_kernel_transport(
            wrong_request,
            11,
        )
        .expect("wrong receipt");
        let ack = plan_ack(
            request.target_pid(),
            request.registration_nonce(),
            request.topology_sequence,
            wrong.mechanism_generation,
            0xb2,
        );
        assert!(matches!(
            submitted.commit_pending_ack(wrong, ack),
            Err(LinuxProcessLifecycleErrorV1::ReceiptMismatch)
        ));
        assert_eq!(
            registry.group_record(leader).expect("group").state,
            LinuxProcessLifecycleStateV1::Quarantined
        );
        assert_eq!(
            registry.thread_record(leader).expect("thread").state,
            LinuxProcessLifecycleStateV1::Quarantined
        );
    }

    #[test]
    fn unresolved_submitted_drop_quarantines_and_rejects_reuse() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();
        let leader = fresh_pid();
        let policy = initial_policy(leader);
        let execution_domain = policy.execution_domain;
        let submitted = registry
            .prepare_initial_process_registration(policy)
            .expect("prepare")
            .into_submission();
        drop(submitted);
        assert_eq!(
            registry.group_record(leader).expect("group").state,
            LinuxProcessLifecycleStateV1::Quarantined
        );
        assert!(matches!(
            registry.prepare_initial_process_registration(policy),
            Err(LinuxProcessLifecycleErrorV1::Quarantined)
        ));

        let mut shared = initial_policy(fresh_pid());
        shared.execution_domain = execution_domain;
        assert!(matches!(
            registry.prepare_initial_process_registration(shared),
            Err(LinuxProcessLifecycleErrorV1::SharedExecutionDomain)
        ));
    }

    #[test]
    fn initial_commit_revalidates_dynamic_parent_before_fence_install() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();
        let parent = commit_group(registry);
        let leader = fresh_pid();
        let mut policy = initial_policy(leader);
        policy.parent_pid = parent.leader_thread().pid();
        let submitted = registry
            .prepare_initial_process_registration(policy)
            .expect("prepare child group")
            .into_submission();
        let request = submitted.request();
        let receipt = LinuxInitialProcessMechanismReceiptV1::from_verified_kernel_transport(
            request,
            request.registration_nonce() + 1,
        )
        .expect("receipt");

        registry.inner.lock().threads[pid_slot_v1(parent.leader_thread().pid())].state =
            LinuxProcessLifecycleStateV1::Quarantined;

        let ack = plan_ack(
            request.target_pid(),
            request.registration_nonce(),
            request.topology_sequence,
            receipt.mechanism_generation,
            0xb4,
        );
        assert!(matches!(
            submitted.commit_pending_ack(receipt, ack),
            Err(LinuxProcessLifecycleErrorV1::Quarantined)
        ));
        assert_eq!(
            registry.group_record(leader).expect("child group").state,
            LinuxProcessLifecycleStateV1::Quarantined
        );
        assert_eq!(
            registry.thread_record(leader).expect("child leader").state,
            LinuxProcessLifecycleStateV1::Quarantined
        );
    }

    #[test]
    fn committed_exec_updates_clone_parent_domain_once_without_registering_a_new_process() {
        let _locked = TEST_LOCK.lock().unwrap();
        let registry = linux_process_lifecycle_registry_v1();
        let process = commit_group(registry).process;
        let pid = process.tgid;
        let (leader, parent, old) = registry.clone_parent_facts(pid).unwrap();
        let new = domain(fresh_pid());
        assert!(
            registry
                .rebind_single_leader_after_exec(pid, new, old)
                .is_err()
        );
        assert!(
            registry
                .rebind_single_leader_after_exec(same_slot_next_generation(pid), old, new)
                .is_err()
        );
        registry
            .rebind_single_leader_after_exec(pid, old, new)
            .unwrap();
        assert_eq!(registry.clone_parent_facts(pid), Ok((leader, parent, new)));
        assert!(
            registry
                .rebind_single_leader_after_exec(pid, old, new)
                .is_err()
        );
        assert_eq!(registry.resolve_live_process_for_thread(pid), Ok(process));
    }

    #[test]
    fn an_exec_retires_the_threads_that_ended_before_it() {
        let _locked = TEST_LOCK.lock().unwrap();
        let registry = linux_process_lifecycle_registry_v1();
        let former = commit_group(registry);
        let threads = [(); 2].map(|()| commit_thread(registry, former.leader_thread()).pid());
        let other = commit_group(registry);
        let others = commit_thread(registry, other.leader_thread()).pid();
        let process = former.process();
        let pid = process.tgid();
        let (leader, parent, old) = registry.clone_parent_facts(pid).unwrap();
        let new = domain(fresh_pid());
        let slot = pid_slot_v1(threads[1]);
        let held = |pid| {
            registry.thread_record(pid).unwrap().state != LinuxProcessLifecycleStateV1::Vacant
        };

        // One whose registration is not finished, or that is in another
        // domain, is not one the swap ended: nothing changes.
        type Spoil = fn(&mut LinuxThreadRecordV1);
        let spoils: [Spoil; 2] = [
            |t| t.state = LinuxProcessLifecycleStateV1::Installing,
            |t| t.execution_domain = domain(fresh_pid()),
        ];
        for spoil in spoils {
            let exact = registry.inner.lock().threads[slot];
            spoil(&mut registry.inner.lock().threads[slot]);
            assert_eq!(
                registry.rebind_single_leader_after_exec(pid, old, new),
                Err(LinuxProcessLifecycleErrorV1::SnapshotDrift)
            );
            registry.inner.lock().threads[slot] = exact;
            assert!(threads.iter().all(|&t| held(t)));
            assert_eq!(registry.clone_parent_facts(pid), Ok((leader, parent, old)));
        }

        registry
            .rebind_single_leader_after_exec(pid, old, new)
            .unwrap();
        assert!(!threads.iter().any(|&t| held(t)));
        assert_eq!(registry.clone_parent_facts(pid), Ok((leader, parent, new)));
        assert!(held(others));
        assert_drains(registry, process, 0x9106);
    }

    #[test]
    fn shared_execution_domain_is_rejected_for_live_and_installing_groups() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();
        let committed = commit_group(registry);
        let shared_domain = registry
            .group_record(committed.process().tgid())
            .expect("live group")
            .execution_domain;

        let mut live_conflict = initial_policy(fresh_pid());
        live_conflict.execution_domain = shared_domain;
        assert!(matches!(
            registry.prepare_initial_process_registration(live_conflict),
            Err(LinuxProcessLifecycleErrorV1::SharedExecutionDomain)
        ));

        let installing_leader = fresh_pid();
        let installing_policy = initial_policy(installing_leader);
        let installing_domain = installing_policy.execution_domain;
        let installing = registry
            .prepare_initial_process_registration(installing_policy)
            .expect("installing group");
        let mut installing_conflict = initial_policy(fresh_pid());
        installing_conflict.execution_domain = installing_domain;
        assert!(matches!(
            registry.prepare_initial_process_registration(installing_conflict),
            Err(LinuxProcessLifecycleErrorV1::SharedExecutionDomain)
        ));
        drop(installing);
    }

    #[test]
    fn thread_owner_holds_admission_and_drop_rolls_back_child_slot() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();
        let committed = commit_group(registry);
        let child = fresh_pid();
        let owner = registry
            .begin_thread_registration(committed.leader_thread(), child, 0)
            .expect("prepare child");
        assert_eq!(
            registry.thread_record(child).expect("child").state,
            LinuxProcessLifecycleStateV1::Installing
        );
        assert!(matches!(
            registry.begin_thread_registration(committed.leader_thread(), child, 0),
            Err(LinuxProcessLifecycleErrorV1::RegistrationInFlight)
        ));
        drop(owner);
        assert_eq!(
            registry.thread_record(child).expect("child").state,
            LinuxProcessLifecycleStateV1::Vacant
        );
        let committed_child = commit_thread(registry, committed.leader_thread());
        assert_eq!(
            registry.resolve_live_thread(committed_child.pid()),
            Ok(committed_child)
        );
    }

    #[test]
    fn submitted_child_excludes_group_mutations_until_exact_commit() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();
        let committed = commit_group(registry);
        let child_pid = fresh_pid();
        let submitted = registry
            .begin_thread_registration(committed.leader_thread(), child_pid, 0)
            .expect("prepare child")
            .into_submission();
        let request = submitted.request();

        assert!(matches!(
            registry.begin_thread_registration(committed.leader_thread(), fresh_pid(), 0),
            Err(LinuxProcessLifecycleErrorV1::RegistrationInFlight)
        ));
        assert_eq!(
            registry.update_parent(committed.process(), INIT_REAPER_PLACEHOLDER_PID_V1),
            Err(LinuxProcessLifecycleErrorV1::RegistrationInFlight)
        );
        assert_eq!(
            registry.update_process_group(committed.process(), committed.process().tgid()),
            Err(LinuxProcessLifecycleErrorV1::RegistrationInFlight)
        );
        assert_eq!(
            registry.set_clear_child_tid(committed.leader_thread(), 0),
            Err(LinuxProcessLifecycleErrorV1::RegistrationInFlight)
        );

        let receipt = LinuxThreadMechanismReceiptV1::from_verified_kernel_transport(
            request,
            request.registration_nonce() + 1,
        )
        .expect("receipt");
        let ack = plan_ack(
            request.child_pid(),
            request.registration_nonce(),
            request.topology_sequence,
            receipt.mechanism_generation,
            0xb6,
        );
        let awaiting = submitted
            .commit_pending_ack(receipt, ack)
            .expect("exact child pending ACK")
            .acknowledge_exact_plan(ack)
            .expect("exact child plan ACK");
        let child = awaiting.thread();
        assert_eq!(child.pid(), child_pid);
        assert_eq!(registry.resolve_live_thread(child_pid), Ok(child));
        assert_eq!(admit_thread(registry, awaiting, ack), child);
    }

    #[test]
    fn stale_thread_identity_and_receipt_mismatch_fail_closed() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();
        let committed = commit_group(registry);
        let child = commit_thread(registry, committed.leader_thread());
        let stale = LinuxThreadLiveIdentityV1 {
            registration_generation: child.registration_generation + 1,
            ..child
        };
        assert_eq!(
            registry.set_clear_child_tid(stale, 0x1000),
            Err(LinuxProcessLifecycleErrorV1::StaleGeneration)
        );

        let pre_submit = registry
            .begin_thread_registration(committed.leader_thread(), fresh_pid(), 0)
            .expect("prepare child");
        let submitted = pre_submit.into_submission();
        let request = submitted.request();
        let mut wrong_request = request;
        wrong_request.parent_pid = child.pid();
        let wrong =
            LinuxThreadMechanismReceiptV1::from_verified_kernel_transport(wrong_request, 12)
                .expect("wrong receipt");
        let ack = plan_ack(
            request.child_pid(),
            request.registration_nonce(),
            request.topology_sequence,
            wrong.mechanism_generation,
            0xb7,
        );
        assert!(matches!(
            submitted.commit_pending_ack(wrong, ack),
            Err(LinuxProcessLifecycleErrorV1::ReceiptMismatch)
        ));
        assert_eq!(
            registry
                .group_record(committed.process().tgid())
                .expect("group")
                .state,
            LinuxProcessLifecycleStateV1::Quarantined
        );
    }

    #[test]
    fn thread_pending_failure_quarantines_while_submitted_guard_is_retained() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();
        let committed = commit_group(registry);
        let child_pid = fresh_pid();
        let submitted = registry
            .begin_thread_registration(committed.leader_thread(), child_pid, 0)
            .expect("prepare child")
            .into_submission();
        let request = submitted.request();
        let mut wrong_request = request;
        wrong_request.group_mutation_sequence += 1;
        let wrong_receipt =
            LinuxThreadMechanismReceiptV1::from_verified_kernel_transport(wrong_request, 31)
                .expect("wrong receipt");
        let ack = plan_ack(
            child_pid,
            request.registration_nonce(),
            request.topology_sequence,
            wrong_receipt.mechanism_generation,
            0xc9,
        );
        assert!(matches!(
            submitted.commit_pending_ack(wrong_receipt, ack),
            Err(LinuxProcessLifecycleErrorV1::ReceiptMismatch)
        ));
        assert_eq!(
            registry
                .group_record(committed.process().tgid())
                .expect("group")
                .state,
            LinuxProcessLifecycleStateV1::Quarantined
        );
        assert_eq!(
            registry.thread_record(child_pid).expect("child").state,
            LinuxProcessLifecycleStateV1::Quarantined
        );
    }

    #[test]
    fn authority_and_topology_exhaustion_never_publish_partial_records() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();

        let leader = fresh_pid();
        let saved_authority = {
            let mut inner = registry.inner.lock();
            let saved = inner.authority_sequence;
            inner.authority_sequence = u64::MAX;
            saved
        };
        assert!(matches!(
            registry.prepare_initial_process_registration(initial_policy(leader)),
            Err(LinuxProcessLifecycleErrorV1::AuthoritySequenceExhausted)
        ));
        assert_eq!(
            registry.group_record(leader).expect("group").state,
            LinuxProcessLifecycleStateV1::Vacant
        );
        registry.inner.lock().authority_sequence = saved_authority;

        let leader = fresh_pid();
        let saved_topology = {
            let mut inner = registry.inner.lock();
            let saved = inner.topology_sequence;
            inner.topology_sequence = u64::MAX;
            saved
        };
        assert!(matches!(
            registry.prepare_initial_process_registration(initial_policy(leader)),
            Err(LinuxProcessLifecycleErrorV1::TopologySequenceExhausted)
        ));
        assert_eq!(
            registry.group_record(leader).expect("group").state,
            LinuxProcessLifecycleStateV1::Vacant
        );
        registry.inner.lock().topology_sequence = saved_topology;
    }

    #[test]
    fn mutation_sequence_exhaustion_quarantines_exact_group() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();
        let committed = commit_group(registry);
        registry.inner.lock().groups[pid_slot_v1(committed.process().tgid())].mutation_sequence =
            u64::MAX;
        assert_eq!(
            registry.set_clear_child_tid(committed.leader_thread(), 0x2000),
            Err(LinuxProcessLifecycleErrorV1::MutationSequenceExhausted)
        );
        assert_eq!(
            registry
                .group_record(committed.process().tgid())
                .expect("group")
                .state,
            LinuxProcessLifecycleStateV1::Quarantined
        );
        assert_eq!(
            registry
                .thread_record(committed.leader_thread().pid())
                .expect("thread")
                .state,
            LinuxProcessLifecycleStateV1::Quarantined
        );
    }

    // ---- A4.2 clone registration (section 7.2) ----

    const CLEAR_CHILD_TID: u64 = 0x3687_4ac50;

    fn admitted_domain(pid: u32) -> LinuxExecutionDomainIdentityV1 {
        domain(pid + 0x0010_0000)
    }

    fn kernel_result(
        ack: LinuxLifecyclePlanAckIdentityV1,
        outcome: LinuxCloneKernelOutcomeV1,
    ) -> LinuxCloneKernelResultV1 {
        LinuxCloneKernelResultV1 {
            plan_ack: ack,
            outcome,
        }
    }

    /// PREPARING on `process` must stay pending on exactly `active_ops`
    /// retained guards; the attempt is aborted back to LIVE.
    pub(super) fn assert_drain_pending(
        registry: &'static LinuxProcessLifecycleRegistryV1,
        process: LinuxProcessLiveIdentityV1,
        transition_nonce: u64,
        active_ops: u32,
    ) {
        let mut members = [0u32; 8];
        let mut root = [0u32; 8];
        let snapshot = registry
            .capture_exact_snapshot(process, &mut members, &mut root)
            .expect("snapshot");
        let preparing = begin_drain(&snapshot, process.tgid(), transition_nonce);
        match preparing.try_seal_drained().expect("drain attempt") {
            LinuxTgidDrainAttemptV1::Pending {
                token,
                active_ops: actual,
            } => {
                assert_eq!(actual, active_ops);
                token.abort().expect("return pending fence to LIVE");
            }
            LinuxTgidDrainAttemptV1::Drained(drained) => {
                drained.abort().expect("return drained fence to LIVE");
                panic!("retained clone guard was released early");
            }
        }
    }

    pub(super) fn assert_drains(
        registry: &'static LinuxProcessLifecycleRegistryV1,
        process: LinuxProcessLiveIdentityV1,
        transition_nonce: u64,
    ) {
        let mut members = [0u32; 8];
        let mut root = [0u32; 8];
        let snapshot = registry
            .capture_exact_snapshot(process, &mut members, &mut root)
            .expect("snapshot");
        let preparing = begin_drain(&snapshot, process.tgid(), transition_nonce);
        seal_drained(preparing)
            .abort()
            .expect("return drained fence to LIVE");
    }

    fn thread_to_awaiting(
        registry: &'static LinuxProcessLifecycleRegistryV1,
        parent: LinuxThreadLiveIdentityV1,
        clear_child_tid: u64,
        digest_byte: u8,
    ) -> (
        LinuxThreadAwaitingKernelResultV1<'static>,
        LinuxLifecyclePlanAckIdentityV1,
    ) {
        let submitted = registry
            .begin_thread_registration(parent, fresh_pid(), clear_child_tid)
            .expect("prepare thread")
            .into_submission();
        let request = submitted.request();
        let receipt = LinuxThreadMechanismReceiptV1::from_verified_kernel_transport(
            request,
            request.registration_nonce() + 400,
        )
        .expect("receipt");
        let ack = plan_ack(
            request.child_pid(),
            request.registration_nonce(),
            request.topology_sequence,
            receipt.mechanism_generation,
            digest_byte,
        );
        let awaiting = submitted
            .commit_pending_ack(receipt, ack)
            .expect("thread pending ACK")
            .acknowledge_exact_plan(ack)
            .expect("thread plan ACK");
        (awaiting, ack)
    }

    fn fork_policy(
        parent: LinuxThreadLiveIdentityV1,
        address_space: LinuxForkChildAddressSpaceV1,
    ) -> LinuxForkChildRegistrationPolicyV1 {
        LinuxForkChildRegistrationPolicyV1 {
            parent,
            child_pid: fresh_pid(),
            clear_child_tid: CLEAR_CHILD_TID,
            address_space,
        }
    }

    fn fork_to_awaiting(
        registry: &'static LinuxProcessLifecycleRegistryV1,
        policy: LinuxForkChildRegistrationPolicyV1,
        digest_byte: u8,
    ) -> (
        LinuxForkChildAwaitingKernelResultV1<'static>,
        LinuxLifecyclePlanAckIdentityV1,
    ) {
        let submitted = registry
            .begin_fork_child_registration(policy)
            .expect("prepare fork child")
            .into_fork_child_submission();
        let request = submitted.request();
        let receipt = LinuxForkChildMechanismReceiptV1::from_verified_kernel_transport(
            request,
            request.registration_nonce() + 500,
        )
        .expect("receipt");
        let ack = plan_ack(
            request.child_pid(),
            request.registration_nonce(),
            request.topology_sequence,
            receipt.mechanism_generation,
            digest_byte,
        );
        let awaiting = submitted
            .commit_pending_ack(receipt, ack)
            .expect("fork pending ACK")
            .acknowledge_exact_plan(ack)
            .expect("fork plan ACK");
        (awaiting, ack)
    }

    #[test]
    fn thread_policy_records_clear_child_tid_and_rejects_misalignment_mutation_zero() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();
        let committed = commit_group(registry);
        let misaligned_child = fresh_pid();
        assert!(matches!(
            registry.begin_thread_registration(committed.leader_thread(), misaligned_child, 0x1002),
            Err(LinuxProcessLifecycleErrorV1::InvalidClearChildTid)
        ));
        assert_eq!(
            registry
                .thread_record(misaligned_child)
                .expect("slot")
                .state,
            LinuxProcessLifecycleStateV1::Vacant
        );
        let (awaiting, ack) =
            thread_to_awaiting(registry, committed.leader_thread(), CLEAR_CHILD_TID, 0xd1);
        let child = awaiting.thread();
        assert_eq!(
            registry
                .thread_record(child.pid())
                .expect("child")
                .clear_child_tid,
            CLEAR_CHILD_TID
        );
        assert_eq!(admit_thread(registry, awaiting, ack), child);
        assert_eq!(registry.resolve_live_thread(child.pid()), Ok(child));
    }

    #[test]
    fn thread_ack_retains_the_group_guard_until_the_exact_kernel_result() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();
        let committed = commit_group(registry);
        let (awaiting, ack) =
            thread_to_awaiting(registry, committed.leader_thread(), CLEAR_CHILD_TID, 0xd2);
        // LiveOwned after ACK, but terminal preparation cannot drain while
        // the clone's Kernel outcome is unknown.
        assert_eq!(
            registry
                .thread_record(awaiting.thread().pid())
                .expect("child")
                .state,
            LinuxProcessLifecycleStateV1::LiveOwned
        );
        assert_drain_pending(registry, committed.process(), 2001, 1);
        admit_thread(registry, awaiting, ack);
        assert_drains(registry, committed.process(), 2002);
    }

    #[test]
    fn thread_invalidation_retires_the_child_or_quarantines_on_unknown_outcome() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();
        let committed = commit_group(registry);
        let group_mutation = registry
            .group_record(committed.process().tgid())
            .expect("group")
            .mutation_sequence;
        let (awaiting, ack) =
            thread_to_awaiting(registry, committed.leader_thread(), CLEAR_CHILD_TID, 0xd3);
        let child = awaiting.thread();
        assert_eq!(
            awaiting.complete_kernel_result(kernel_result(
                ack,
                LinuxCloneKernelOutcomeV1::InvalidatedClosed
            )),
            Ok(LinuxThreadCloneCompletionV1::Retired)
        );
        assert_eq!(
            registry.thread_record(child.pid()).expect("slot").state,
            LinuxProcessLifecycleStateV1::Vacant
        );
        let group = registry
            .group_record(committed.process().tgid())
            .expect("group");
        assert_eq!(group.state, LinuxProcessLifecycleStateV1::LiveOwned);
        // Registration and retirement each advance the group membership.
        assert_eq!(group.mutation_sequence, group_mutation + 2);
        assert_drains(registry, committed.process(), 2003);

        let unknown = commit_group(registry);
        let (awaiting, ack) = thread_to_awaiting(registry, unknown.leader_thread(), 0, 0xd4);
        assert_eq!(
            awaiting.complete_kernel_result(kernel_result(
                ack,
                LinuxCloneKernelOutcomeV1::InvalidatedOutcomeUnknown
            )),
            Ok(LinuxThreadCloneCompletionV1::Quarantined)
        );
        assert_eq!(
            registry
                .group_record(unknown.process().tgid())
                .expect("group")
                .state,
            LinuxProcessLifecycleStateV1::Quarantined
        );
    }

    #[test]
    fn thread_awaiting_drop_or_mismatched_result_quarantines_the_group() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();

        let dropped = commit_group(registry);
        let (awaiting, _) = thread_to_awaiting(registry, dropped.leader_thread(), 0, 0xd5);
        let child = awaiting.thread();
        drop(awaiting);
        assert_eq!(
            registry
                .group_record(dropped.process().tgid())
                .expect("group")
                .state,
            LinuxProcessLifecycleStateV1::Quarantined
        );
        assert_eq!(
            registry.thread_record(child.pid()).expect("child").state,
            LinuxProcessLifecycleStateV1::Quarantined
        );

        let wrong_ack = commit_group(registry);
        let (awaiting, ack) = thread_to_awaiting(registry, wrong_ack.leader_thread(), 0, 0xd6);
        let copied = LinuxLifecyclePlanAckIdentityV1 {
            mechanism_plan_digest: Digest256::from_bytes([0xd7; 32]),
            ..ack
        };
        assert_eq!(
            awaiting.complete_kernel_result(admitted(copied, domain(wrong_ack.process().tgid()))),
            Err(LinuxProcessLifecycleErrorV1::PlanAckMismatch)
        );
        assert_eq!(
            registry
                .group_record(wrong_ack.process().tgid())
                .expect("group")
                .state,
            LinuxProcessLifecycleStateV1::Quarantined
        );

        let wrong_root = commit_group(registry);
        let (awaiting, ack) = thread_to_awaiting(registry, wrong_root.leader_thread(), 0, 0xd8);
        assert_eq!(
            awaiting.complete_kernel_result(admitted(
                ack,
                admitted_domain(wrong_root.process().tgid())
            )),
            Err(LinuxProcessLifecycleErrorV1::InvalidExecutionDomain)
        );
        assert_eq!(
            registry
                .group_record(wrong_root.process().tgid())
                .expect("group")
                .state,
            LinuxProcessLifecycleStateV1::Quarantined
        );
    }

    #[test]
    fn copy_on_write_child_registers_a_new_tgid_and_binds_its_root_on_admission() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();
        let parent = commit_group(registry);
        let policy = fork_policy(
            parent.leader_thread(),
            LinuxForkChildAddressSpaceV1::CopyOnWrite,
        );
        let child_pid = policy.child_pid;
        let pre_submit = registry
            .begin_fork_child_registration(policy)
            .expect("prepare fork child");
        let group = registry.group_record(child_pid).expect("child group");
        let leader = registry.thread_record(child_pid).expect("child leader");
        assert_eq!(group.state, LinuxProcessLifecycleStateV1::Installing);
        assert_eq!(group.leader_pid, child_pid);
        assert_eq!(group.parent_pid, parent.process().tgid());
        assert_eq!(
            group.process_group,
            registry
                .group_record(parent.process().tgid())
                .expect("parent")
                .process_group
        );
        // The copy-on-write root does not exist before Kernel admission.
        assert!(!group.execution_domain.is_valid());
        assert_eq!(leader.tgid, child_pid);
        assert_eq!(leader.clear_child_tid, CLEAR_CHILD_TID);
        drop(pre_submit);
        assert_eq!(
            registry.group_record(child_pid).expect("slot").state,
            LinuxProcessLifecycleStateV1::Vacant
        );
        assert_eq!(
            registry.thread_record(child_pid).expect("slot").state,
            LinuxProcessLifecycleStateV1::Vacant
        );

        let policy = fork_policy(
            parent.leader_thread(),
            LinuxForkChildAddressSpaceV1::CopyOnWrite,
        );
        let child_pid = policy.child_pid;
        let (awaiting, ack) = fork_to_awaiting(registry, policy, 0xe1);
        assert_eq!(
            registry.group_record(child_pid).expect("child").state,
            LinuxProcessLifecycleStateV1::LiveOwned
        );
        // LiveOwned yet unadmitted: no TGID fence exists, so no Linux group
        // operation can be admitted on the child.
        let pending_process = registry
            .resolve_live_process_for_thread(child_pid)
            .expect("live child");
        assert_eq!(pending_process.fence_epoch(), 0);
        assert_eq!(
            registry.update_parent(pending_process, INIT_REAPER_PLACEHOLDER_PID_V1),
            Err(LinuxProcessLifecycleErrorV1::Fence(
                LinuxTgidFenceErrorV1::InvalidEpoch
            ))
        );
        assert_drain_pending(registry, parent.process(), 2004, 1);
        let child_root = admitted_domain(child_pid);
        let LinuxForkChildCompletionV1::CopyOnWriteAdmitted {
            process,
            leader_thread,
        } = awaiting
            .complete_kernel_result(admitted(ack, child_root))
            .expect("admitted child")
        else {
            panic!("copy-on-write child must not mint a composite fence");
        };
        assert_eq!(process.tgid(), child_pid);
        assert_ne!(process.fence_epoch(), 0);
        assert_eq!(leader_thread.pid(), child_pid);
        assert_eq!(
            registry
                .group_record(child_pid)
                .expect("child")
                .execution_domain,
            child_root
        );
        assert_eq!(registry.resolve_live_thread(child_pid), Ok(leader_thread));
        assert!(
            registry
                .update_parent(process, INIT_REAPER_PLACEHOLDER_PID_V1)
                .is_ok()
        );
        assert_drains(registry, parent.process(), 2005);
        assert_drains(registry, process, 2006);
    }

    #[test]
    fn fork_child_custody_drop_quarantines_and_invalidation_vacates_without_a_fence() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();
        let parent = commit_group(registry);

        let submitted_policy = fork_policy(
            parent.leader_thread(),
            LinuxForkChildAddressSpaceV1::CopyOnWrite,
        );
        drop(
            registry
                .begin_fork_child_registration(submitted_policy)
                .expect("prepare")
                .into_fork_child_submission(),
        );
        let pending_policy = fork_policy(
            parent.leader_thread(),
            LinuxForkChildAddressSpaceV1::CopyOnWrite,
        );
        let submitted = registry
            .begin_fork_child_registration(pending_policy)
            .expect("prepare")
            .into_fork_child_submission();
        let request = submitted.request();
        let receipt = LinuxForkChildMechanismReceiptV1::from_verified_kernel_transport(request, 77)
            .expect("receipt");
        let ack = plan_ack(
            request.child_pid(),
            request.registration_nonce(),
            request.topology_sequence,
            77,
            0xe2,
        );
        drop(submitted.commit_pending_ack(receipt, ack).expect("pending"));
        let awaiting_policy = fork_policy(
            parent.leader_thread(),
            LinuxForkChildAddressSpaceV1::CopyOnWrite,
        );
        let (awaiting, _) = fork_to_awaiting(registry, awaiting_policy, 0xe3);
        drop(awaiting);
        for child_pid in [
            submitted_policy.child_pid,
            pending_policy.child_pid,
            awaiting_policy.child_pid,
        ] {
            assert_eq!(
                registry.group_record(child_pid).expect("child").state,
                LinuxProcessLifecycleStateV1::Quarantined
            );
            assert_eq!(
                registry.thread_record(child_pid).expect("child").state,
                LinuxProcessLifecycleStateV1::Quarantined
            );
        }
        // Parent custody is unaffected and its guard was released by Drop.
        assert_drains(registry, parent.process(), 2007);

        let closed_policy = fork_policy(
            parent.leader_thread(),
            LinuxForkChildAddressSpaceV1::CopyOnWrite,
        );
        let (awaiting, ack) = fork_to_awaiting(registry, closed_policy, 0xe4);
        assert!(matches!(
            awaiting.complete_kernel_result(kernel_result(
                ack,
                LinuxCloneKernelOutcomeV1::InvalidatedClosed
            )),
            Ok(LinuxForkChildCompletionV1::Retired)
        ));
        assert_eq!(
            registry
                .group_record(closed_policy.child_pid)
                .expect("slot")
                .state,
            LinuxProcessLifecycleStateV1::Vacant
        );
        // No fence was installed before admission, so the same exact child
        // PID can be offered again.
        let (retry, retry_ack) = fork_to_awaiting(registry, closed_policy, 0xe5);
        assert!(matches!(
            retry.complete_kernel_result(admitted(
                retry_ack,
                admitted_domain(closed_policy.child_pid)
            )),
            Ok(LinuxForkChildCompletionV1::CopyOnWriteAdmitted { .. })
        ));

        let unknown_policy = fork_policy(
            parent.leader_thread(),
            LinuxForkChildAddressSpaceV1::CopyOnWrite,
        );
        let (awaiting, ack) = fork_to_awaiting(registry, unknown_policy, 0xe6);
        assert!(matches!(
            awaiting.complete_kernel_result(kernel_result(
                ack,
                LinuxCloneKernelOutcomeV1::InvalidatedOutcomeUnknown
            )),
            Ok(LinuxForkChildCompletionV1::Quarantined)
        ));
        assert_eq!(
            registry
                .group_record(unknown_policy.child_pid)
                .expect("child")
                .state,
            LinuxProcessLifecycleStateV1::Quarantined
        );

        let mismatch_policy = fork_policy(
            parent.leader_thread(),
            LinuxForkChildAddressSpaceV1::CopyOnWrite,
        );
        let submitted = registry
            .begin_fork_child_registration(mismatch_policy)
            .expect("prepare")
            .into_fork_child_submission();
        let mut wrong_request = submitted.request();
        wrong_request.process_group = parent.process().tgid() + 1;
        let wrong =
            LinuxForkChildMechanismReceiptV1::from_verified_kernel_transport(wrong_request, 78)
                .expect("wrong receipt");
        let ack = plan_ack(
            mismatch_policy.child_pid,
            wrong_request.registration_nonce(),
            wrong_request.topology_sequence,
            78,
            0xe7,
        );
        assert!(matches!(
            submitted.commit_pending_ack(wrong, ack),
            Err(LinuxProcessLifecycleErrorV1::ReceiptMismatch)
        ));
        assert_eq!(
            registry
                .group_record(mismatch_policy.child_pid)
                .expect("child")
                .state,
            LinuxProcessLifecycleStateV1::Quarantined
        );
    }

    #[test]
    fn copy_on_write_admission_rejects_a_root_already_owned_by_another_group() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();
        let parent = commit_group(registry);
        let other = commit_group(registry);
        let policy = fork_policy(
            parent.leader_thread(),
            LinuxForkChildAddressSpaceV1::CopyOnWrite,
        );
        let (awaiting, ack) = fork_to_awaiting(registry, policy, 0xe8);
        let aliased = registry
            .group_record(other.process().tgid())
            .expect("other")
            .execution_domain;
        assert!(matches!(
            awaiting.complete_kernel_result(admitted(ack, aliased)),
            Err(LinuxProcessLifecycleErrorV1::SharedExecutionDomain)
        ));
        assert_eq!(
            registry
                .group_record(policy.child_pid)
                .expect("child")
                .state,
            LinuxProcessLifecycleStateV1::Quarantined
        );
        assert_eq!(
            registry
                .group_record(other.process().tgid())
                .expect("other")
                .state,
            LinuxProcessLifecycleStateV1::LiveOwned
        );
    }

    fn admit_sibling(
        registry: &'static LinuxProcessLifecycleRegistryV1,
        issuer: LinuxThreadLiveIdentityV1,
        digest: u8,
    ) -> LinuxVforkCompositeFenceV1<'static> {
        let shared = registry
            .group_record(issuer.tgid())
            .unwrap()
            .execution_domain;
        let policy = fork_policy(issuer, LinuxForkChildAddressSpaceV1::SharedRootSiblingsV2);
        let (pending, ack) = fork_to_awaiting(registry, policy, digest);
        let LinuxForkChildCompletionV1::SharedRootAdmitted(composite) = pending
            .complete_kernel_result(admitted(ack, shared))
            .unwrap()
        else {
            panic!("shared-root admission required")
        };
        composite
    }

    #[test]
    fn shared_v2_keeps_one_guard_per_issuer_until_exit_or_exec() {
        let _lock = TEST_LOCK.lock().unwrap();
        let registry = linux_process_lifecycle_registry_v1();
        let owner = commit_group(registry);
        let leader = owner.leader_thread();
        let callers = [
            leader,
            commit_thread(registry, leader),
            commit_thread(registry, leader),
            commit_thread(registry, leader),
        ];
        let [a, b, c, d] = callers.map(|caller| admit_sibling(registry, caller, 0xa2));
        let process = owner.process();
        assert_drain_pending(registry, process, 3011, 4);
        for f in [&a, &b, &c, &d] {
            assert_drain_pending(registry, f.child(), 3012, 1);
        }
        assert!(matches!(
            registry.begin_thread_registration(a.child_leader(), fresh_pid(), 0),
            Err(LinuxProcessLifecycleErrorV1::SharedExecutionDomain)
        ));
        assert!(
            registry
                .begin_fork_child_registration(fork_policy(
                    a.child_leader(),
                    LinuxForkChildAddressSpaceV1::SharedRootSiblingsV2
                ))
                .is_err()
        );
        assert!(
            registry
                .update_parent(a.child(), INIT_REAPER_PLACEHOLDER_PID_V1)
                .is_err()
        );
        assert!(
            registry
                .rebind_single_leader_after_exec(
                    a.child().tgid(),
                    a.execution_domain,
                    admitted_domain(a.child().tgid())
                )
                .is_err()
        );
        let reserved = same_slot_next_generation(callers[1].pid());
        registry
            .reclaim_released_thread_slot_with(reserved, |_| panic!("caller is pinned"))
            .unwrap();
        assert_eq!(
            registry.resolve_live_thread(callers[1].pid()),
            Ok(callers[1])
        );
        d.release_and_retire_exited_child().unwrap();
        assert_drain_pending(registry, process, 3013, 3);
        let b_id = b.child();
        b.release_on_child_exec(admitted_domain(b_id.tgid()))
            .unwrap();
        assert_drains(registry, b_id, 3014);
        assert_drain_pending(registry, process, 3015, 2);
        let c_id = c.child();
        c.release_on_child_exec(admitted_domain(c_id.tgid()))
            .unwrap();
        assert_drains(registry, c_id, 3016);
        assert_drain_pending(registry, process, 3017, 1);
        a.release_and_retire_exited_child().unwrap();
        assert_drains(registry, process, 3018);
    }

    #[test]
    fn shared_v2_counts_reservations_and_cancels_only_the_exact_child() {
        let _lock = TEST_LOCK.lock().unwrap();
        let registry = linux_process_lifecycle_registry_v1();
        let owner = commit_group(registry);
        let leader = owner.leader_thread();
        let [b, c, d, e] = core::array::from_fn(|_| commit_thread(registry, leader));
        let reserve = |issuer| {
            registry.begin_fork_child_registration(fork_policy(
                issuer,
                LinuxForkChildAddressSpaceV1::SharedRootSiblingsV2,
            ))
        };
        let first = reserve(leader).unwrap();
        assert!(matches!(
            reserve(leader),
            Err(LinuxProcessLifecycleErrorV1::SharedExecutionDomain)
        ));
        assert!(matches!(
            registry.begin_fork_child_registration(fork_policy(
                b,
                LinuxForkChildAddressSpaceV1::SharedRootVfork
            )),
            Err(LinuxProcessLifecycleErrorV1::SharedExecutionDomain)
        ));
        let (awaiting, ack) = fork_to_awaiting(
            registry,
            fork_policy(b, LinuxForkChildAddressSpaceV1::SharedRootSiblingsV2),
            0xa3,
        );
        let third = admit_sibling(registry, c, 0xa4);
        let fourth = reserve(d).unwrap();
        assert!(matches!(
            reserve(e),
            Err(LinuxProcessLifecycleErrorV1::SharedExecutionDomain)
        ));
        drop(first);
        let fifth = reserve(e).unwrap();
        assert!(matches!(
            awaiting.complete_kernel_result(kernel_result(
                ack,
                LinuxCloneKernelOutcomeV1::InvalidatedClosed
            )),
            Ok(LinuxForkChildCompletionV1::Retired)
        ));
        drop(fourth);
        drop(fifth);
        assert_drain_pending(registry, owner.process(), 3020, 1);
        third.release_and_retire_exited_child().unwrap();
        assert_drains(registry, owner.process(), 3021);
    }

    #[test]
    fn shared_v2_quarantine_spares_exec_and_blocks_the_remaining_family() {
        let _lock = TEST_LOCK.lock().unwrap();
        let registry = linux_process_lifecycle_registry_v1();
        for blocked_retire in [true, false] {
            let owner = commit_group(registry);
            let leader = owner.leader_thread();
            let b = commit_thread(registry, leader);
            let c = commit_thread(registry, leader);
            let first = admit_sibling(registry, leader, 0xa5);
            let second = admit_sibling(registry, b, 0xa6);
            let exec_child = second.child();
            second
                .release_on_child_exec(admitted_domain(exec_child.tgid()))
                .unwrap();
            let third_pid = if blocked_retire {
                let third = admit_sibling(registry, c, 0xa7);
                let child = third.child();
                let extra_guard = linux_tgid_generation_fence_v1()
                    .admit_operation(child.tgid, child.fence_epoch)
                    .unwrap();
                assert!(third.release_and_retire_exited_child().is_err());
                drop(extra_guard);
                child.tgid
            } else {
                let policy = fork_policy(c, LinuxForkChildAddressSpaceV1::SharedRootSiblingsV2);
                let (pending, ack) = fork_to_awaiting(registry, policy, 0xa8);
                assert!(matches!(
                    pending.complete_kernel_result(kernel_result(
                        ack,
                        LinuxCloneKernelOutcomeV1::InvalidatedOutcomeUnknown
                    )),
                    Ok(LinuxForkChildCompletionV1::Quarantined)
                ));
                policy.child_pid
            };
            for pid in [leader.pid(), first.child().tgid(), third_pid] {
                assert_eq!(
                    registry.group_record(pid).unwrap().state,
                    LinuxProcessLifecycleStateV1::Quarantined
                );
            }
            drop(first);
            assert_drains(registry, exec_child, 3030);
        }
    }

    #[test]
    fn vfork_composite_fence_accepts_only_the_exact_pair_until_child_exec() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();
        let parent = commit_group(registry);
        let shared_root = registry
            .group_record(parent.process().tgid())
            .expect("parent")
            .execution_domain;
        let policy = fork_policy(
            parent.leader_thread(),
            LinuxForkChildAddressSpaceV1::SharedRootVfork,
        );
        let child_pid = policy.child_pid;
        let (awaiting, ack) = fork_to_awaiting(registry, policy, 0xf1);
        assert_eq!(
            registry
                .group_record(child_pid)
                .expect("child")
                .execution_domain,
            shared_root
        );
        // Nothing wider than the pair: a second vfork child or an unrelated
        // initial process cannot join the shared root.
        assert!(matches!(
            registry.begin_fork_child_registration(fork_policy(
                parent.leader_thread(),
                LinuxForkChildAddressSpaceV1::SharedRootVfork,
            )),
            Err(LinuxProcessLifecycleErrorV1::SharedExecutionDomain)
        ));
        let mut intruder = initial_policy(fresh_pid());
        intruder.execution_domain = shared_root;
        assert!(matches!(
            registry.prepare_initial_process_registration(intruder),
            Err(LinuxProcessLifecycleErrorV1::SharedExecutionDomain)
        ));
        let LinuxForkChildCompletionV1::SharedRootAdmitted(composite) = awaiting
            .complete_kernel_result(admitted(ack, shared_root))
            .expect("admitted vfork child")
        else {
            panic!("vfork child must carry the composite fence");
        };
        assert_eq!(composite.parent(), parent.process());
        assert_eq!(composite.child().tgid(), child_pid);
        assert_eq!(composite.child_leader().pid(), child_pid);
        // Both TGID guards are held by the one composite.
        assert_drain_pending(registry, parent.process(), 2008, 1);
        assert_drain_pending(registry, composite.child(), 2009, 1);
        // The vfork child cannot widen the root with another vfork.
        assert!(matches!(
            registry.begin_fork_child_registration(fork_policy(
                composite.child_leader(),
                LinuxForkChildAddressSpaceV1::SharedRootVfork,
            )),
            Err(LinuxProcessLifecycleErrorV1::SharedExecutionDomain)
        ));
        // A stale or already-used exec root is rejected without releasing.
        let child = composite.child();
        let exec_root = admitted_domain(child_pid);
        assert_eq!(
            registry.rebind_vfork_child_after_exec(
                composite.parent(),
                child,
                composite.child_leader(),
                shared_root,
                shared_root,
                None,
            ),
            Err(LinuxProcessLifecycleErrorV1::InvalidExecutionDomain)
        );
        composite
            .release_on_child_exec(exec_root)
            .expect("exact child exec");
        assert_eq!(
            registry
                .group_record(child_pid)
                .expect("child")
                .execution_domain,
            exec_root
        );
        assert_eq!(
            registry
                .thread_record(child_pid)
                .expect("child")
                .execution_domain,
            exec_root
        );
        assert_drains(registry, parent.process(), 2010);
        // The parent's root is exclusive again, so a new vfork is accepted.
        let (again, again_ack) = fork_to_awaiting(
            registry,
            fork_policy(
                parent.leader_thread(),
                LinuxForkChildAddressSpaceV1::SharedRootVfork,
            ),
            0xf2,
        );
        let LinuxForkChildCompletionV1::SharedRootAdmitted(second) = again
            .complete_kernel_result(admitted(again_ack, shared_root))
            .expect("second vfork")
        else {
            panic!("vfork child must carry the composite fence");
        };
        second.release_on_child_exit().expect("exact child exit");
        assert_drains(registry, parent.process(), 2011);
        // After exit the pair stays registered until terminal retirement, so
        // the root is still not available to a third execution.
        assert!(matches!(
            registry.begin_fork_child_registration(fork_policy(
                parent.leader_thread(),
                LinuxForkChildAddressSpaceV1::SharedRootVfork,
            )),
            Err(LinuxProcessLifecycleErrorV1::SharedExecutionDomain)
        ));
    }

    #[test]
    fn vfork_composite_drop_or_wrong_admitted_root_fails_closed() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();

        let parent = commit_group(registry);
        let shared_root = registry
            .group_record(parent.process().tgid())
            .expect("parent")
            .execution_domain;
        let (awaiting, ack) = fork_to_awaiting(
            registry,
            fork_policy(
                parent.leader_thread(),
                LinuxForkChildAddressSpaceV1::SharedRootVfork,
            ),
            0xf3,
        );
        let LinuxForkChildCompletionV1::SharedRootAdmitted(composite) = awaiting
            .complete_kernel_result(admitted(ack, shared_root))
            .expect("admitted vfork child")
        else {
            panic!("vfork child must carry the composite fence");
        };
        let child = composite.child();
        drop(composite);
        for tgid in [parent.process().tgid(), child.tgid()] {
            assert_eq!(
                registry.group_record(tgid).expect("group").state,
                LinuxProcessLifecycleStateV1::Quarantined
            );
        }

        let other_parent = commit_group(registry);
        let policy = fork_policy(
            other_parent.leader_thread(),
            LinuxForkChildAddressSpaceV1::SharedRootVfork,
        );
        let (awaiting, ack) = fork_to_awaiting(registry, policy, 0xf4);
        assert!(matches!(
            awaiting.complete_kernel_result(admitted(ack, admitted_domain(policy.child_pid))),
            Err(LinuxProcessLifecycleErrorV1::InvalidExecutionDomain)
        ));
        assert_eq!(
            registry
                .group_record(policy.child_pid)
                .expect("child")
                .state,
            LinuxProcessLifecycleStateV1::Quarantined
        );
        assert_eq!(
            registry
                .group_record(other_parent.process().tgid())
                .expect("parent")
                .state,
            LinuxProcessLifecycleStateV1::LiveOwned
        );
    }

    #[test]
    fn released_thread_slot_is_reclaimed_only_for_an_exited_older_thread() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();
        let parent = commit_group(registry);
        let thread = commit_thread(registry, parent.leader_thread());
        let newer = thread.pid() + (1 << PID_INDEX_BITS_V1);
        let group_mutation = |registry: &LinuxProcessLifecycleRegistryV1| {
            registry
                .group_record(parent.process().tgid())
                .expect("group")
                .mutation_sequence
        };
        let live = |registry: &LinuxProcessLifecycleRegistryV1| {
            registry.thread_record(thread.pid()).expect("slot").state
                == LinuxProcessLifecycleStateV1::LiveOwned
        };

        // A live or unknown Kernel answer authorizes nothing.
        let before = group_mutation(registry);
        for answer in [Ok(None), Err(crate::Error::PermissionDenied)] {
            assert_eq!(
                registry.reclaim_released_thread_slot_with(newer, |_| answer),
                Ok(())
            );
            assert!(live(registry));
        }
        // The same generation, and the group leader's own slot, are never
        // reclaimed and never queried.
        assert_eq!(
            registry.reclaim_released_thread_slot_with(thread.pid(), |_| panic!("no query")),
            Ok(())
        );
        let leader_newer = parent.process().tgid() + (1 << PID_INDEX_BITS_V1);
        assert_eq!(
            registry.reclaim_released_thread_slot_with(leader_newer, |_| panic!("no query")),
            Ok(())
        );
        assert!(live(registry));
        assert_eq!(group_mutation(registry), before);

        // An exited older thread is retired and its group's membership moves.
        let queried = core::cell::Cell::new(0);
        assert_eq!(
            registry.reclaim_released_thread_slot_with(newer, |pid| {
                queried.set(pid);
                Err(crate::Error::NotFound)
            }),
            Ok(())
        );
        assert_eq!(queried.get(), thread.pid());
        assert_eq!(
            registry.thread_record(thread.pid()).expect("slot").state,
            LinuxProcessLifecycleStateV1::Vacant
        );
        assert_eq!(group_mutation(registry), before + 1);
        assert_drains(registry, parent.process(), 0x9105);
    }

    #[test]
    fn released_process_slot_is_reclaimed_only_for_an_exited_unreferenced_older_process() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();
        let parent = commit_group(registry);
        let parent_tgid = parent.process().tgid();
        // A non-pristine child process (as an exec'd fork child is) under a
        // live parent and its process group.
        let child_pid = fresh_pid();
        let child = commit_group_for(
            registry,
            LinuxInitialProcessRegistrationPolicyV1 {
                leader_pid: child_pid,
                parent_pid: parent_tgid,
                process_group: parent_tgid,
                execution_domain: domain(child_pid),
            },
        );
        let newer = same_slot_next_generation(child_pid);
        let live = |registry: &LinuxProcessLifecycleRegistryV1| {
            registry.group_record(child_pid).expect("group").state
                == LinuxProcessLifecycleStateV1::LiveOwned
                && registry.thread_record(child_pid).expect("leader").state
                    == LinuxProcessLifecycleStateV1::LiveOwned
        };

        // A live or unknown Kernel answer authorizes nothing.
        for answer in [Ok(None), Err(crate::Error::PermissionDenied)] {
            assert_eq!(
                registry.reclaim_released_process_slot_with(newer, |_| answer),
                Ok(())
            );
            assert!(live(registry));
        }
        // The same generation is never reclaimed or queried.
        assert_eq!(
            registry.reclaim_released_process_slot_with(child_pid, |_| panic!("no query")),
            Ok(())
        );
        assert!(live(registry));
        // A live sibling keeps the whole group, even after the leader exited.
        let sibling = commit_thread(registry, child.leader_thread());
        for peer_status in [Ok(None), Err(crate::Error::PermissionDenied)] {
            let mut queried = alloc::vec::Vec::new();
            registry
                .reclaim_released_process_slot_with(newer, |pid| {
                    queried.push(pid);
                    if pid == child_pid {
                        Ok(Some(0))
                    } else {
                        peer_status
                    }
                })
                .unwrap();
            assert_eq!(queried, [child_pid, sibling.pid()]);
            assert!(live(registry));
            assert_eq!(
                registry.thread_record(sibling.pid()).unwrap().state,
                LinuxProcessLifecycleStateV1::LiveOwned
            );
        }
        assert!(live(registry));
        assert_eq!(
            registry.reclaim_released_thread_slot_with(
                same_slot_next_generation(sibling.pid()),
                |_| Err(crate::Error::NotFound)
            ),
            Ok(())
        );
        // A child whose termination is unknown keeps the complete tree live.
        let grandchild_pid = fresh_pid();
        commit_group_for(
            registry,
            LinuxInitialProcessRegistrationPolicyV1 {
                leader_pid: grandchild_pid,
                parent_pid: child_pid,
                process_group: parent_tgid,
                execution_domain: domain(grandchild_pid),
            },
        );
        assert_eq!(
            registry.reclaim_released_process_slot_with(newer, |pid| {
                if pid == child_pid {
                    Ok(Some(0))
                } else {
                    Ok(None)
                }
            }),
            Ok(())
        );
        assert!(live(registry));
        // A clone child reserved in the exited grandchild's slot is refused
        // until that process is retired, then registers there.
        let clone_child = same_slot_next_generation(grandchild_pid);
        assert!(
            registry
                .begin_thread_registration(parent.leader_thread(), clone_child, 0)
                .is_err()
        );
        assert_eq!(
            registry.reclaim_released_process_slot_with(clone_child, |_| {
                Err(crate::Error::NotFound)
            }),
            Ok(())
        );
        assert_eq!(
            commit_thread_at(registry, parent.leader_thread(), clone_child).pid(),
            clone_child
        );

        // An actual closed group may still have sibling records in different PID slots.
        let peer = commit_thread(registry, child.leader_thread());
        let mut queried = alloc::vec::Vec::new();
        registry
            .reclaim_released_process_slot_with(newer, |pid| {
                queried.push(pid);
                if pid == child_pid {
                    Ok(Some(0))
                } else {
                    Err(crate::Error::NotFound)
                }
            })
            .unwrap();
        assert_eq!(queried, [child_pid, peer.pid()]);
        assert_eq!(
            registry.thread_record(peer.pid()).unwrap().state,
            LinuxProcessLifecycleStateV1::Vacant
        );
        assert_eq!(
            registry.group_record(child_pid).expect("slot").state,
            LinuxProcessLifecycleStateV1::Vacant
        );
        assert_eq!(
            registry.thread_record(child_pid).expect("slot").state,
            LinuxProcessLifecycleStateV1::Vacant
        );
        assert!(
            linux_tgid_generation_fence_v1()
                .admit_operation(child_pid, child.process().fence_epoch)
                .is_err()
        );
        let next = commit_group_for(registry, initial_policy(newer));
        assert_eq!(next.process.tgid, newer);
        assert!(registry.group_record(parent_tgid).is_some());
    }

    #[test]
    fn double_fork_child_can_clone_after_its_parents_whole_group_exits() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();
        let supervisor = commit_group(registry).process();
        let fork = |parent_pid| {
            let pid = fresh_pid();
            commit_group_for(
                registry,
                LinuxInitialProcessRegistrationPolicyV1 {
                    leader_pid: pid,
                    parent_pid,
                    process_group: supervisor.tgid(),
                    execution_domain: domain(pid),
                },
            )
        };
        let former = fork(supervisor.tgid());
        let child = fork(former.process().tgid());
        let other = fork(former.process().tgid()).process().tgid();
        let peer = commit_thread(registry, former.leader_thread());
        let old = former.process().tgid();
        let live = child.process().tgid();
        let next = same_slot_next_generation(old);
        let before = registry.group_record(live).unwrap();
        for status in [Ok(None), Err(crate::Error::PermissionDenied)] {
            registry
                .adopt_orphans_in_recycled_slot_with(next, |pid| {
                    if pid == peer.pid() {
                        status
                    } else {
                        Ok(Some(0))
                    }
                })
                .unwrap();
            assert_eq!(registry.group_record(live), Some(before));
        }
        let other_before = registry.group_record(other).unwrap();
        registry
            .adopt_orphans_in_recycled_slot_with(next, |pid| {
                if pid == live {
                    return Ok(None);
                }
                if pid == other {
                    return Err(crate::Error::PermissionDenied);
                }
                Ok(Some(0))
            })
            .unwrap();
        assert_eq!(registry.group_record(live), Some(before));
        assert_eq!(registry.group_record(other), Some(other_before));
        registry
            .adopt_orphans_in_recycled_slot_with(next, |pid| {
                if pid == live || pid == other {
                    return Ok(None);
                }
                assert!(pid == old || pid == peer.pid());
                Ok(Some(0))
            })
            .unwrap();
        assert_eq!(
            registry.group_record(other).unwrap().parent_pid,
            INIT_REAPER_PLACEHOLDER_PID_V1
        );
        let after = registry.group_record(live).unwrap();
        assert_eq!(after.parent_pid, INIT_REAPER_PLACEHOLDER_PID_V1);
        assert_eq!(after.process_group, before.process_group);
        assert_eq!(after.execution_domain, before.execution_domain);
        assert_eq!(after.fence_epoch, before.fence_epoch);
        registry
            .reclaim_released_process_slot_with(next, |pid| {
                assert!(pid == old || pid == peer.pid());
                Err(crate::Error::NotFound)
            })
            .unwrap();
        let parent = registry.resolve_live_thread(live).unwrap();
        assert!(registry.begin_thread_registration(parent, next, 0).is_ok());
    }

    #[test]
    fn an_exited_leader_is_retired_apart_from_the_members_that_live_on() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();
        let former = commit_group(registry);
        let peer = commit_thread(registry, former.leader_thread());
        let old = former.process().tgid();
        let member_of = |parent_pid| {
            let pid = fresh_pid();
            commit_group_for(
                registry,
                LinuxInitialProcessRegistrationPolicyV1 {
                    leader_pid: pid,
                    parent_pid,
                    process_group: old,
                    execution_domain: domain(pid),
                },
            )
        };
        let child = member_of(old);
        let grandchild = member_of(child.process().tgid());
        let next = same_slot_next_generation(old);
        let held = || registry.group_record(old).unwrap().leader_pid == old;
        // Only the former process is asked about, and each of its threads.
        for unresolved in [Ok(None), Err(crate::Error::PermissionDenied)] {
            registry
                .retire_exited_parent_with(next, |pid| {
                    if pid == peer.pid() {
                        unresolved
                    } else {
                        assert_eq!(pid, old);
                        Ok(Some(143))
                    }
                })
                .unwrap();
            assert!(held());
        }
        // A child whose registration is not finished keeps it.
        let slot = pid_slot_v1(child.process().tgid());
        registry.inner.lock().groups[slot].state = LinuxProcessLifecycleStateV1::Installing;
        registry
            .retire_exited_parent_with(next, |_| panic!("nothing to ask"))
            .unwrap();
        assert!(held());
        registry.inner.lock().groups[slot].state = LinuxProcessLifecycleStateV1::LiveOwned;
        // The same generation is never asked about.
        registry
            .retire_exited_parent_with(old, |_| panic!("nothing to ask"))
            .unwrap();

        registry
            .retire_exited_parent_with(next, |pid| {
                assert!(pid == old || pid == peer.pid());
                Ok(Some(143))
            })
            .unwrap();
        assert!(!held());
        assert_eq!(
            registry.thread_record(peer.pid()).unwrap().state,
            LinuxProcessLifecycleStateV1::Vacant
        );
        for (pid, parent) in [
            (child.process().tgid(), INIT_REAPER_PLACEHOLDER_PID_V1),
            (grandchild.process().tgid(), child.process().tgid()),
        ] {
            let record = registry.group_record(pid).unwrap();
            assert_eq!(record.state, LinuxProcessLifecycleStateV1::LiveOwned);
            assert_eq!((record.parent_pid, record.process_group), (parent, old));
        }
        // The slot is the next program's, and the members still make threads
        // and end like any other process.
        let program = commit_group_for(registry, initial_policy(next));
        assert_eq!(program.process().tgid(), next);
        commit_thread(registry, child.leader_thread());
        registry
            .reclaim_released_process_slot_with(
                same_slot_next_generation(child.process().tgid()),
                |_| Ok(Some(0)),
            )
            .unwrap();
        assert_eq!(
            registry.group_record(child.process().tgid()).unwrap().state,
            LinuxProcessLifecycleStateV1::Vacant
        );
        assert_eq!(registry.group_record(next).unwrap().leader_pid, next);
    }

    #[test]
    fn double_fork_survivor_blocks_leader_reuse_until_its_last_thread_exits() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();
        let root = commit_group(registry).process();
        let fork = |parent_pid| {
            let pid = fresh_pid();
            commit_group_for(
                registry,
                LinuxInitialProcessRegistrationPolicyV1 {
                    leader_pid: pid,
                    parent_pid,
                    process_group: root.tgid(),
                    execution_domain: domain(pid),
                },
            )
        };
        let former = fork(root.tgid()).process().tgid();
        let child = fork(former).process();
        let leaf = fork(child.tgid());
        let member = commit_thread(registry, leaf.leader_thread());
        let recycled = same_slot_next_generation(former);
        registry
            .adopt_orphans_in_recycled_slot_with(recycled, |pid| {
                if pid == child.tgid() {
                    Ok(None)
                } else {
                    Ok(Some(0))
                }
            })
            .unwrap();
        registry
            .reclaim_released_process_slot_with(recycled, |pid| {
                assert_eq!(pid, former);
                Err(crate::Error::NotFound)
            })
            .unwrap();
        let replacement = commit_group_for(registry, initial_policy(recycled)).process();
        let next = same_slot_next_generation(root.tgid());
        let tree = [
            root.tgid(),
            child.tgid(),
            leaf.process().tgid(),
            member.pid(),
        ];
        for unresolved in [Ok(None), Err(crate::Error::PermissionDenied)] {
            let mut seen = alloc::vec::Vec::new();
            registry
                .reclaim_released_process_slot_with(next, |pid| {
                    seen.push(pid);
                    if pid == member.pid() {
                        unresolved
                    } else {
                        Ok(Some(0))
                    }
                })
                .unwrap();
            assert_eq!(seen, tree);
            for pid in tree {
                assert_eq!(
                    registry.thread_record(pid).unwrap().state,
                    LinuxProcessLifecycleStateV1::LiveOwned
                );
            }
        }
        let active = linux_tgid_generation_fence_v1()
            .admit_operation(child.tgid(), child.fence_epoch)
            .unwrap();
        assert!(
            registry
                .reclaim_released_process_slot_with(next, |_| Ok(Some(0)))
                .is_err()
        );
        drop(active);
        let mut seen = alloc::vec::Vec::new();
        registry
            .reclaim_released_process_slot_with(next, |pid| {
                seen.push(pid);
                Err(crate::Error::NotFound)
            })
            .unwrap();
        assert_eq!(seen, tree);
        for pid in tree {
            assert_eq!(
                registry.thread_record(pid).unwrap().state,
                LinuxProcessLifecycleStateV1::Vacant
            );
        }
        assert_eq!(
            registry.group_record(recycled).unwrap().leader_pid,
            replacement.tgid()
        );
        assert_eq!(
            commit_group_for(registry, initial_policy(next))
                .process()
                .tgid(),
            next
        );
    }

    #[test]
    fn adopted_branch_requires_exact_ancestry_even_after_another_reparent() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();
        let root = commit_group(registry).process();
        let next = same_slot_next_generation(root.tgid());
        let fork = |parent_pid| {
            let pid = fresh_pid();
            commit_group_for(
                registry,
                LinuxInitialProcessRegistrationPolicyV1 {
                    leader_pid: pid,
                    parent_pid,
                    process_group: root.tgid(),
                    execution_domain: domain(pid),
                },
            )
            .process()
        };
        let adopt = |parent: LinuxProcessLiveIdentityV1| {
            let recycled = same_slot_next_generation(parent.tgid());
            registry
                .adopt_orphans_in_recycled_slot_with(recycled, |pid| {
                    if pid == parent.tgid() {
                        Ok(Some(0))
                    } else {
                        Ok(None)
                    }
                })
                .unwrap();
            registry
                .reclaim_released_process_slot_with(recycled, |pid| {
                    assert_eq!(pid, parent.tgid());
                    Ok(Some(0))
                })
                .unwrap();
        };
        let former = fork(root.tgid());
        let child = fork(former.tgid());
        let leaf = fork(child.tgid());
        adopt(former);
        adopt(child);
        let slot = pid_slot_v1(leaf.tgid());
        let saved = registry.group_record(leaf.tgid()).unwrap();
        assert_eq!(saved.adopted_group_epoch, root.fence_epoch);
        assert_eq!(
            registry.reclaim_released_process_slot_with(next, |pid| {
                if pid == leaf.tgid() {
                    registry.inner.lock().groups[slot].adopted_group_epoch =
                        root.fence_epoch.wrapping_add(1);
                }
                Ok(Some(0))
            }),
            Err(LinuxProcessLifecycleErrorV1::SnapshotDrift)
        );
        let blocked = || {
            registry
                .reclaim_released_process_slot_with(next, |_| panic!("unproven PGID reference"))
                .unwrap();
            assert_eq!(
                registry.group_record(root.tgid()).unwrap().state,
                LinuxProcessLifecycleStateV1::LiveOwned
            );
        };
        blocked();
        registry.inner.lock().groups[slot] = saved;
        registry.update_process_group(leaf, leaf.tgid()).unwrap();
        registry.update_process_group(leaf, root.tgid()).unwrap();
        assert_eq!(
            registry
                .group_record(leaf.tgid())
                .unwrap()
                .adopted_group_epoch,
            0
        );
        blocked();
        // Adopting an unrelated group's child cannot turn it into a descendant.
        let unrelated = fork(leaf.tgid());
        adopt(leaf);
        assert_eq!(
            registry
                .group_record(unrelated.tgid())
                .unwrap()
                .adopted_group_epoch,
            0
        );
        blocked();
        registry
            .update_process_group(unrelated, unrelated.tgid())
            .unwrap();
        let direct = fork(INIT_REAPER_PLACEHOLDER_PID_V1);
        blocked();
        registry
            .update_process_group(direct, direct.tgid())
            .unwrap();
        registry
            .reclaim_released_process_slot_with(next, |pid| {
                assert_eq!(pid, root.tgid());
                Ok(Some(0))
            })
            .unwrap();
        assert_eq!(
            registry.group_record(root.tgid()).unwrap().state,
            LinuxProcessLifecycleStateV1::Vacant
        );
    }

    #[test]
    fn reused_process_slot_reclaims_only_a_fully_observed_unreferenced_tree() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();
        let supervisor = commit_group(registry).process();
        let child_of = |parent: u32| {
            let pid = fresh_pid();
            commit_group_for(
                registry,
                LinuxInitialProcessRegistrationPolicyV1 {
                    leader_pid: pid,
                    parent_pid: parent,
                    process_group: supervisor.tgid(),
                    execution_domain: domain(pid),
                },
            )
        };
        let root = child_of(supervisor.tgid());
        let child = child_of(root.process().tgid());
        let leaf = child_of(child.process().tgid());
        let member = commit_thread(registry, leaf.leader_thread());
        let bystander = child_of(supervisor.tgid());
        let root_id = root.process().tgid();
        let child_id = child.process().tgid();
        let leaf_id = leaf.process().tgid();
        let new_pid = same_slot_next_generation(root_id);
        let tree = [root_id, child_id, leaf_id, member.pid()];
        let unchanged = || {
            for pid in tree {
                assert_eq!(
                    registry.thread_record(pid).unwrap().state,
                    LinuxProcessLifecycleStateV1::LiveOwned
                );
            }
            for pid in [root_id, child_id, leaf_id] {
                assert_eq!(
                    registry.group_record(pid).unwrap().state,
                    LinuxProcessLifecycleStateV1::LiveOwned
                );
            }
        };
        for unresolved in [Ok(None), Err(crate::Error::PermissionDenied)] {
            let mut seen = alloc::vec::Vec::new();
            registry
                .reclaim_released_process_slot_with(new_pid, |pid| {
                    seen.push(pid);
                    if pid == member.pid() {
                        unresolved
                    } else {
                        Ok(Some(0))
                    }
                })
                .unwrap();
            assert_eq!(seen, tree);
            unchanged();
        }
        // An unrelated group referring to this PGID is retained, even if it
        // would also look exited. It is outside the parent/child proof.
        let external = pid_slot_v1(bystander.process().tgid());
        registry.inner.lock().groups[external].process_group = child_id;
        registry
            .reclaim_released_process_slot_with(new_pid, |_| panic!("external reference"))
            .unwrap();
        unchanged();
        registry.inner.lock().groups[external].process_group = supervisor.tgid();
        // A late reference between the final observation and the write lock
        // is caught even without a sequence increment in this negative fixture.
        assert_eq!(
            registry.reclaim_released_process_slot_with(new_pid, |pid| {
                if pid == member.pid() {
                    registry.inner.lock().groups[external].process_group = child_id;
                }
                Ok(Some(0))
            }),
            Err(LinuxProcessLifecycleErrorV1::SnapshotDrift)
        );
        unchanged();
        registry.inner.lock().groups[external].process_group = supervisor.tgid();
        // A busy parent causes the earlier leaf fence to be reopened.
        let fences = linux_tgid_generation_fence_v1();
        let active = fences
            .admit_operation(root_id, root.process().fence_epoch)
            .unwrap();
        assert!(
            registry
                .reclaim_released_process_slot_with(new_pid, |_| Ok(Some(0)))
                .is_err()
        );
        unchanged();
        assert!(
            fences
                .admit_operation(leaf_id, leaf.process().fence_epoch)
                .is_ok()
        );
        drop(active);
        registry
            .reclaim_released_process_slot_with(new_pid, |pid| {
                if pid == root_id {
                    Ok(Some(23))
                } else {
                    Err(crate::Error::NotFound)
                }
            })
            .unwrap();
        for pid in tree {
            assert_eq!(
                registry.thread_record(pid).unwrap().state,
                LinuxProcessLifecycleStateV1::Vacant
            );
        }
        for process in [root.process(), child.process(), leaf.process()] {
            assert_eq!(
                registry.group_record(process.tgid()).unwrap().state,
                LinuxProcessLifecycleStateV1::Vacant
            );
            assert!(
                fences
                    .admit_operation(process.tgid(), process.fence_epoch)
                    .is_err()
            );
        }
        assert_eq!(
            registry.group_record(supervisor.tgid()).unwrap().state,
            LinuxProcessLifecycleStateV1::LiveOwned
        );
        assert_eq!(
            registry
                .group_record(bystander.process().tgid())
                .unwrap()
                .state,
            LinuxProcessLifecycleStateV1::LiveOwned
        );
        assert_eq!(
            commit_group_for(registry, initial_policy(new_pid))
                .process()
                .tgid(),
            new_pid
        );
    }

    #[test]
    fn refused_clone_plan_retires_only_the_exact_pending_registration() {
        let _lock = TEST_LOCK.lock().expect("test lock");
        let registry = linux_process_lifecycle_registry_v1();
        let parent = commit_group(registry);

        // Thread: the pending child retires and the group guard is released.
        let submitted = registry
            .begin_thread_registration(parent.leader_thread(), fresh_pid(), CLEAR_CHILD_TID)
            .expect("prepare thread")
            .into_submission();
        let request = submitted.request();
        let receipt = LinuxThreadMechanismReceiptV1::from_verified_kernel_transport(request, 91)
            .expect("receipt");
        let ack = plan_ack(
            request.child_pid(),
            request.registration_nonce(),
            request.topology_sequence,
            91,
            0xf1,
        );
        let pending = submitted
            .commit_pending_ack(receipt, ack)
            .expect("thread pending ACK");
        let group_mutation = registry
            .group_record(parent.process().tgid())
            .expect("group")
            .mutation_sequence;
        pending
            .retire_refused_plan()
            .expect("retire refused thread plan");
        assert_eq!(
            registry
                .thread_record(request.child_pid())
                .expect("slot")
                .state,
            LinuxProcessLifecycleStateV1::Vacant
        );
        assert_eq!(
            registry
                .group_record(parent.process().tgid())
                .expect("group")
                .mutation_sequence,
            group_mutation + 1
        );
        assert_drains(registry, parent.process(), 0x9102);

        // Fork child: the pending pair retires without any child fence.
        let policy = fork_policy(
            parent.leader_thread(),
            LinuxForkChildAddressSpaceV1::CopyOnWrite,
        );
        let submitted = registry
            .begin_fork_child_registration(policy)
            .expect("prepare fork child")
            .into_fork_child_submission();
        let request = submitted.request();
        let receipt = LinuxForkChildMechanismReceiptV1::from_verified_kernel_transport(request, 92)
            .expect("receipt");
        let ack = plan_ack(
            request.child_pid(),
            request.registration_nonce(),
            request.topology_sequence,
            92,
            0xf2,
        );
        submitted
            .commit_pending_ack(receipt, ack)
            .expect("fork pending ACK")
            .retire_refused_plan()
            .expect("retire refused fork plan");
        assert_eq!(
            registry.group_record(policy.child_pid).expect("slot").state,
            LinuxProcessLifecycleStateV1::Vacant
        );
        assert_eq!(
            registry
                .thread_record(policy.child_pid)
                .expect("slot")
                .state,
            LinuxProcessLifecycleStateV1::Vacant
        );
        assert_drains(registry, parent.process(), 0x9103);

        // Drift between the pending commit and the retirement fails closed:
        // the owner keeps its Drop quarantine of the exact child pair.
        let policy = fork_policy(
            parent.leader_thread(),
            LinuxForkChildAddressSpaceV1::CopyOnWrite,
        );
        let submitted = registry
            .begin_fork_child_registration(policy)
            .expect("prepare fork child")
            .into_fork_child_submission();
        let request = submitted.request();
        let receipt = LinuxForkChildMechanismReceiptV1::from_verified_kernel_transport(request, 93)
            .expect("receipt");
        let ack = plan_ack(
            request.child_pid(),
            request.registration_nonce(),
            request.topology_sequence,
            93,
            0xf3,
        );
        let pending = submitted
            .commit_pending_ack(receipt, ack)
            .expect("fork pending ACK");
        registry.inner.lock().threads[pid_slot_v1(policy.child_pid)].clear_child_tid ^= 4;
        assert_eq!(
            pending.retire_refused_plan(),
            Err(LinuxProcessLifecycleErrorV1::StaleGeneration)
        );
        assert_eq!(
            registry.group_record(policy.child_pid).expect("slot").state,
            LinuxProcessLifecycleStateV1::Quarantined
        );
        assert_drains(registry, parent.process(), 0x9104);
    }
}
