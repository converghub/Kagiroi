//! Bounded cleanup custody for initial-image transitions with unknown outcome.
//!
//! Process lifetime remains a Kernel mechanism. This module owns only the
//! OrchestratorOS policy for observing and requesting teardown, then reclaiming
//! the exact libOS namespace/ACL publication after teardown is established.
//! External hooks are always invoked without holding the ledger lock.

use crate::iommu_bootstrap::{
    EndpointProjectionOperation, EndpointProjectionOutcome, EndpointProjectionOwner,
    InputLifecycleOwner, invoke_endpoint_projection_kernel,
};
use alloc::sync::Arc;
use libos_common::iommu_binding_custody::{
    BindingCustodyErrorV2, BindingEffectResultV2, IommuBindingCleanupCustodyV2,
    invoke_kernel_binding_effect_v2,
};
use spin::Mutex;

use libos_common::fs::{
    NamespaceAclCleanupAttemptV1, NamespaceAclCleanupOwnerV1, NamespaceAclScopeV1,
    PreparedNamespaceAclOwner, PreparedNamespaceAclTransitionAttemptV1,
};

use super::namespace_lease::{
    DynamicNamespaceAbortAttemptV1, DynamicNamespaceCleanupAttemptV1,
    DynamicNamespaceCleanupOwnerV1, DynamicNamespaceLeaseV1, DynamicNamespacePublishAttemptV1,
    NamespaceLeaseIdentityV1,
};

enum InitialImageAclCustodyV1 {
    Prepared(PreparedNamespaceAclOwner),
    Cleanup(NamespaceAclCleanupOwnerV1),
}

enum InitialImageNamespaceCustodyV1 {
    Prepared(DynamicNamespaceLeaseV1),
    Cleanup(DynamicNamespaceCleanupOwnerV1),
}

enum InitialImageOwnerLocationV1<T> {
    NotApplicable,
    Armed(T),
    Ledger,
}

const RETRY_BASE_MS_V1: u64 = 25;
const RETRY_BACKOFF_SHIFT_CAP_V1: u32 = 6;
const PUBLISHED_ACTIVE_OBSERVE_BASE_MS_V1: u64 = 1_000;
const ZERO_PLAN_DIGEST_V1: [u8; 32] = [0; 32];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct InitialImagePolicyCleanupKeyV1 {
    pub namespace_id: u32,
    pub generation: u64,
    pub pid: u32,
    pub plan_digest: [u8; 32],
}

impl InitialImagePolicyCleanupKeyV1 {
    fn is_structurally_exact_for(self, pid: u32) -> bool {
        self.pid == pid
            && abi::proc::is_dynamic_pid_v1(pid)
            && self.namespace_id != abi::namespace::NAMESPACE_ROOT
            && self.namespace_id != abi::namespace::NAMESPACE_UNBOUND
            && self.generation != 0
            && self.plan_digest != ZERO_PLAN_DIGEST_V1
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InitialImageCleanupLifecycleV1 {
    ReservedPrecommit,
    /// At least one exact libOS policy resource is already bound while the
    /// Kernel target remains PREPARED.  The linear armed owner is the only
    /// authority that may advance this entry to `PublishedActive`; its Drop
    /// instead preserves the exact policy frontiers and quarantines the
    /// target outcome.
    PolicyBoundCommitPending,
    /// Kernel commit completed, but the exact staged scheduler publication
    /// receipt has not yet been consumed. Drop remains kill-on-drop.
    KernelCommittedSchedulerPending,
    /// A Bootstrap commit/publication is about to be submitted, but complete
    /// local activation has not been acknowledged. The target may run. This state
    /// retains policy custody and never enters automatic kill/reap or retry.
    SchedulerPublicationUnknown {
        delivery_epoch: u64,
    },
    PublishedActive,
    /// Kernel teardown is complete, but the digest-bound 624 receipt remains
    /// behind a retained exact selector. No target kill/quarantine is legal in
    /// this state; only replay ACK may advance policy cleanup.
    AbortReceiptReplayPending,
    /// 624 ACK completed for a policy-free target; only bounded root-ACL no-op
    /// cleanup and archival remain. This preserves a valid rejoin state if the
    /// post-ACK cleanup suffix unwinds.
    AbortReceiptAckedPolicyFree,
    TargetQuarantined,
    TargetTeardownPending,
    PolicyReclaimPending,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InitialImageTargetObservationV1 {
    Terminal,
    #[cfg(test)]
    NotFound,
    Live,
    Pending,
    #[cfg(test)]
    RetryableFailure {
        code: u32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InitialImageTargetOperationV1 {
    Complete,
    NotFound,
    Pending,
    RetryableFailure { code: u32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InitialImageCompletionReadV1 {
    ConsumeOwned,
    ObservePublished,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InitialImageTargetReapV1 {
    Terminal,
    NotFound,
    Pending,
    RetryableFailure { code: u32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InitialImagePolicyReclaimV1 {
    Complete,
    #[cfg(test)]
    Pending,
    #[allow(
        dead_code,
        reason = "the production cleanup hook contract retains typed retryable policy readiness failures"
    )]
    RetryableFailure {
        code: u32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InitialImageAbortReceiptReplayV1 {
    Complete,
    Pending,
    FatalIdentityOrReceiptFailure { code: u32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InitialImagePolicyFrontierV1 {
    NotApplicable,
    PreparedDropQuarantine,
    PublishedBound,
    Reclaimed,
}

impl InitialImagePolicyFrontierV1 {
    fn cleanup_complete(self) -> bool {
        matches!(self, Self::NotApplicable | Self::Reclaimed)
    }
}

/// All methods must be nonblocking. `drive_one_due` holds linear Processing
/// custody but releases the ledger lock before invoking any method here.
pub(crate) trait InitialImageCleanupHooksV1 {
    fn withdraw_binding_nonblocking(
        &mut self,
        request: &abi::iommu_control::BindingDelegationRequestV2,
    ) -> BindingEffectResultV2 {
        let _ = request;
        BindingEffectResultV2::Rejected(-abi::errno::ENOSYS as i64)
    }

    fn replay_abort_receipt_nonblocking(
        &mut self,
        selector: abi::proc::EnvAbortCapabilityV1,
    ) -> InitialImageAbortReceiptReplayV1;

    fn observe_target_nonblocking(&mut self, pid: u32) -> InitialImageTargetObservationV1;

    fn request_kill_nonblocking(&mut self, pid: u32) -> InitialImageTargetOperationV1;

    fn read_target_completion_nonblocking(
        &mut self,
        pid: u32,
        mode: InitialImageCompletionReadV1,
    ) -> InitialImageTargetReapV1;

    /// Non-owning readiness hook invoked before the ledger consumes ACL
    /// cleanup custody. The hook receives no authority, so an unwind cannot
    /// strand or drop the non-Copy owner held by Processing custody.
    fn acl_reclaim_readiness_nonblocking(
        &mut self,
        key: InitialImagePolicyCleanupKeyV1,
    ) -> InitialImagePolicyReclaimV1;

    /// Non-owning readiness hook invoked before the ledger consumes namespace
    /// cleanup custody. Raw identity remains a guard and can never recreate
    /// release authority.
    fn namespace_reclaim_readiness_nonblocking(
        &mut self,
        key: InitialImagePolicyCleanupKeyV1,
        frontier: InitialImagePolicyFrontierV1,
    ) -> InitialImagePolicyReclaimV1;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InitialImageCleanupRetryReasonV1 {
    BindingWithdrawalBusy,
    AbortReceiptReplayPending,
    PublishedTargetStillLive,
    PublishedTargetObservationPending,
    TargetObservationPending,
    #[cfg(test)]
    TargetObservationFailed {
        code: u32,
    },
    TargetKillPending,
    TargetKillFailed {
        code: u32,
    },
    TargetReapPending,
    TargetReapFailed {
        code: u32,
    },
    #[cfg(test)]
    AclReclaimPending,
    AclReclaimFailed {
        code: u32,
    },
    NamespaceReclaimPending,
    NamespaceReclaimFailed {
        code: u32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InitialImageTargetTeardownEvidenceV1 {
    PrecommitTargetAbsentKnown,
    #[cfg(test)]
    ObserveNotFound,
    CompletionTerminal,
    CompletionNotFound,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct InitialImageCleanupRetryMetadataV1 {
    pub attempts: u32,
    pub next_retry_ms: u64,
    pub retry_threshold_reached: bool,
    pub last_reason: Option<InitialImageCleanupRetryReasonV1>,
}

impl InitialImageCleanupRetryMetadataV1 {
    const INITIAL: Self = Self {
        attempts: 0,
        next_retry_ms: 0,
        retry_threshold_reached: false,
        last_reason: None,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct InitialImageCleanupRecordV1 {
    pid: u32,
    policy_key: Option<InitialImagePolicyCleanupKeyV1>,
    abort_replay_selector: Option<abi::proc::EnvAbortCapabilityV1>,
    lifecycle: InitialImageCleanupLifecycleV1,
    target_teardown_evidence: Option<InitialImageTargetTeardownEvidenceV1>,
    acl_frontier: InitialImagePolicyFrontierV1,
    namespace_frontier: InitialImagePolicyFrontierV1,
    retry: InitialImageCleanupRetryMetadataV1,
}

impl InitialImageCleanupRecordV1 {
    fn reserved(pid: u32, policy_key: Option<InitialImagePolicyCleanupKeyV1>) -> Self {
        let (acl_frontier, namespace_frontier) = policy_frontiers_v1(policy_key);
        Self {
            pid,
            policy_key,
            abort_replay_selector: None,
            lifecycle: InitialImageCleanupLifecycleV1::ReservedPrecommit,
            target_teardown_evidence: None,
            acl_frontier,
            namespace_frontier,
            retry: InitialImageCleanupRetryMetadataV1::INITIAL,
        }
    }

    /// Preserve the exact policy registry frontier while moving an uncertain
    /// target into teardown custody.  Reconstructing the frontier from only
    /// `policy_key` would incorrectly turn an already Published resource back
    /// into a prepared-owner Drop quarantine.
    fn quarantine_target_preserving_policy(&mut self, now_ms: u64) {
        if matches!(
            self.lifecycle,
            InitialImageCleanupLifecycleV1::SchedulerPublicationUnknown { .. }
        ) {
            return;
        }
        self.abort_replay_selector = None;
        self.lifecycle = InitialImageCleanupLifecycleV1::TargetQuarantined;
        self.target_teardown_evidence = None;
        self.retry = InitialImageCleanupRetryMetadataV1::INITIAL;
        self.retry.next_retry_ms = now_ms;
    }

    fn structurally_valid(self) -> bool {
        if !abi::proc::exact_pid_identity_is_valid_v1(self.pid) {
            return false;
        }
        if self
            .policy_key
            .is_some_and(|key| !key.is_structurally_exact_for(self.pid))
        {
            return false;
        }
        let replay_selector_exact = self.abort_replay_selector.is_some_and(|selector| {
            selector.version == abi::proc::ENV_ABORT_CAPABILITY_VERSION_V1
                && selector.target_pid == self.pid
                && abi::proc::exact_pid_identity_is_valid_v1(selector.creator_pid)
                && selector.creator_pid != selector.target_pid
                && selector.reserved0 == 0
                && selector.root != 0
                && selector.token.res_id
                    == abi::capability::ResId::make(abi::proc::ENV_ABORT_RESOURCE_TYPE, self.pid).0
                && selector.token.rights == abi::capability::Rights::A.bits()
                && selector.token.mac != 0
        });
        let no_policy_frontiers = self.acl_frontier == InitialImagePolicyFrontierV1::NotApplicable
            && self.namespace_frontier == InitialImagePolicyFrontierV1::NotApplicable;
        let prepared_policy_frontiers = self.acl_frontier
            == InitialImagePolicyFrontierV1::PreparedDropQuarantine
            && self.namespace_frontier == InitialImagePolicyFrontierV1::PreparedDropQuarantine;
        let live_policy_frontiers = matches!(
            self.acl_frontier,
            InitialImagePolicyFrontierV1::PreparedDropQuarantine
                | InitialImagePolicyFrontierV1::PublishedBound
        ) && matches!(
            self.namespace_frontier,
            InitialImagePolicyFrontierV1::PreparedDropQuarantine
                | InitialImagePolicyFrontierV1::PublishedBound
        );
        match self.lifecycle {
            InitialImageCleanupLifecycleV1::ReservedPrecommit => {
                self.abort_replay_selector.is_none()
                    && self.target_teardown_evidence.is_none()
                    && match self.policy_key {
                        None => no_policy_frontiers,
                        Some(_) => prepared_policy_frontiers,
                    }
            }
            InitialImageCleanupLifecycleV1::PolicyBoundCommitPending => {
                self.abort_replay_selector.is_none()
                    && self.target_teardown_evidence.is_none()
                    && self.policy_key.is_some()
                    && live_policy_frontiers
                    && (self.acl_frontier == InitialImagePolicyFrontierV1::PublishedBound
                        || self.namespace_frontier == InitialImagePolicyFrontierV1::PublishedBound)
            }
            InitialImageCleanupLifecycleV1::PublishedActive => {
                self.abort_replay_selector.is_none()
                    && self.target_teardown_evidence.is_none()
                    && match self.policy_key {
                        None => no_policy_frontiers,
                        Some(_) => {
                            self.acl_frontier == InitialImagePolicyFrontierV1::PublishedBound
                                && self.namespace_frontier
                                    == InitialImagePolicyFrontierV1::PublishedBound
                        }
                    }
            }
            InitialImageCleanupLifecycleV1::KernelCommittedSchedulerPending => {
                self.abort_replay_selector.is_none()
                    && self.target_teardown_evidence.is_none()
                    && match self.policy_key {
                        None => no_policy_frontiers,
                        Some(_) => {
                            self.acl_frontier == InitialImagePolicyFrontierV1::PublishedBound
                                && self.namespace_frontier
                                    == InitialImagePolicyFrontierV1::PublishedBound
                        }
                    }
            }
            InitialImageCleanupLifecycleV1::SchedulerPublicationUnknown { delivery_epoch } => {
                self.pid != 0
                    && (self.pid as usize) < abi::proc::PID_RESERVED_SERVICE_BOUND_V1
                    && delivery_epoch != 0
                    && delivery_epoch <= abi::proc::BOOTSTRAP_INITIAL_IMAGE_DELIVERY_EPOCH_MAX_V1
                    && self.abort_replay_selector.is_none()
                    && self.target_teardown_evidence.is_none()
                    && self.policy_key.is_none()
                    && no_policy_frontiers
            }
            InitialImageCleanupLifecycleV1::TargetQuarantined
            | InitialImageCleanupLifecycleV1::TargetTeardownPending => {
                self.abort_replay_selector.is_none()
                    && self.target_teardown_evidence.is_none()
                    && match self.policy_key {
                        None => no_policy_frontiers,
                        Some(_) => live_policy_frontiers,
                    }
            }
            InitialImageCleanupLifecycleV1::PolicyReclaimPending => {
                self.abort_replay_selector.is_none()
                    && self.target_teardown_evidence.is_some()
                    && self.policy_key.is_some()
                    && (!self.acl_frontier.cleanup_complete()
                        || !self.namespace_frontier.cleanup_complete())
                    && (!self.namespace_frontier.cleanup_complete()
                        || self.acl_frontier.cleanup_complete())
            }
            InitialImageCleanupLifecycleV1::AbortReceiptReplayPending => {
                replay_selector_exact
                    && self.target_teardown_evidence.is_none()
                    && match self.policy_key {
                        None => no_policy_frontiers,
                        Some(_) => live_policy_frontiers,
                    }
            }
            InitialImageCleanupLifecycleV1::AbortReceiptAckedPolicyFree => {
                self.abort_replay_selector.is_none()
                    && self.target_teardown_evidence.is_some()
                    && self.policy_key.is_none()
                    && no_policy_frontiers
            }
        }
    }
}

fn policy_frontiers_v1(
    policy_key: Option<InitialImagePolicyCleanupKeyV1>,
) -> (InitialImagePolicyFrontierV1, InitialImagePolicyFrontierV1) {
    if policy_key.is_some() {
        (
            InitialImagePolicyFrontierV1::PreparedDropQuarantine,
            InitialImagePolicyFrontierV1::PreparedDropQuarantine,
        )
    } else {
        (
            InitialImagePolicyFrontierV1::NotApplicable,
            InitialImagePolicyFrontierV1::NotApplicable,
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct InitialImageProcessingMarkerV1 {
    custody_epoch: u64,
    record: InitialImageCleanupRecordV1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InitialImageCleanupSlotStateV1 {
    Vacant,
    /// Capacity is reserved before the Kernel create mechanism runs.  The
    /// exact PID is bound into this same slot immediately after create, before
    /// any grant, stdout restoration, policy preparation, or other fallible
    /// libOS work can observe the target.
    CapacityReserved,
    Entry(InitialImageCleanupRecordV1),
    Processing(InitialImageProcessingMarkerV1),
}

struct InitialImageCleanupSlotV1 {
    owner_epoch: u64,
    last_completed: Option<(u32, u64)>,
    processing_epoch: u64,
    state: InitialImageCleanupSlotStateV1,
    acl_owner: Option<InitialImageAclCustodyV1>,
    namespace_owner: Option<InitialImageNamespaceCustodyV1>,
    binding_owner:
        Option<alloc::sync::Arc<libos_common::iommu_binding_custody::IommuBindingCleanupCustodyV2>>,
    endpoint_projection_owner: Option<Arc<EndpointProjectionOwner>>,
    input_lifecycle_owner: Option<Arc<InputLifecycleOwner>>,
}

impl InitialImageCleanupSlotV1 {
    const EMPTY: Self = Self {
        owner_epoch: 0,
        last_completed: None,
        processing_epoch: 0,
        state: InitialImageCleanupSlotStateV1::Vacant,
        acl_owner: None,
        namespace_owner: None,
        binding_owner: None,
        endpoint_projection_owner: None,
        input_lifecycle_owner: None,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InitialImageCleanupInvariantV1 {
    InputReceiverCustodyUnresolved {
        slot: usize,
        pid: u32,
    },
    EndpointProjectionCustodyUnresolved {
        slot: usize,
        pid: u32,
    },
    InputLifecycleCustodyUnresolved {
        slot: usize,
        pid: u32,
    },
    CustodyEpochExhausted {
        slot: usize,
        pid: u32,
    },
    InvalidPendingRecord {
        slot: usize,
        pid: u32,
    },
    StaleProcessingRejoin {
        slot: usize,
        expected_pid: u32,
        expected_custody_epoch: u64,
        resident_pid: Option<u32>,
        resident_custody_epoch: Option<u64>,
    },
    StaleReservationOwner {
        slot: usize,
        pid: u32,
        owner_epoch: u64,
        resident_pid: Option<u32>,
        resident_epoch: u64,
    },
    PublishedOwnerDropped {
        slot: usize,
        pid: u32,
        owner_epoch: u64,
    },
    BindingCustodyUnresolved {
        slot: usize,
        pid: u32,
    },
    /// 624 returned something other than its sole retry transition (`EAGAIN`).
    /// The retained selector and all policy custody remain resident so no
    /// identity/receipt mismatch can be retried into a different outcome.
    AbortReceiptReplayFatal {
        slot: usize,
        pid: u32,
        code: u32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InitialImageCleanupErrorV1 {
    InvalidSchedulerPublication {
        pid: u32,
        delivery_epoch: u64,
    },
    InvalidPid {
        pid: u32,
    },
    InvalidPolicyKey {
        pid: u32,
    },
    AbortReceiptIdentityMismatch {
        expected_pid: u32,
        actual_pid: u32,
    },
    CapacityExhausted,
    SlotOccupied {
        resident_pid: u32,
    },
    #[cfg(test)]
    StalePublishedReceipt {
        pid: u32,
        publication_epoch: u64,
    },
    LedgerFailStopped(InitialImageCleanupInvariantV1),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(test)]
pub(crate) enum InitialImageCleanupInsertV1 {
    Transitioned,
    Duplicate,
}

/// Cloneable exact lookup key only. Lifecycle authority remains in the fixed
/// ledger entry and cannot be transferred by copying this receipt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct InitialImagePublishedCustodyReceiptV1 {
    pub pid: u32,
    pub policy_key: Option<InitialImagePolicyCleanupKeyV1>,
    pub publication_epoch: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct InitialImageCleanupSnapshotV1 {
    pub pid: u32,
    pub policy_key: Option<InitialImagePolicyCleanupKeyV1>,
    pub lifecycle: InitialImageCleanupLifecycleV1,
    pub abort_receipt_replay_retained: bool,
    pub processing: bool,
    pub target_teardown_evidence: Option<InitialImageTargetTeardownEvidenceV1>,
    pub acl_frontier: InitialImagePolicyFrontierV1,
    pub namespace_frontier: InitialImagePolicyFrontierV1,
    pub acl_reclaimed: bool,
    pub namespace_reclaimed: bool,
    pub retry: InitialImageCleanupRetryMetadataV1,
}

impl InitialImageCleanupSnapshotV1 {
    fn from_record(record: InitialImageCleanupRecordV1, processing: bool) -> Self {
        Self {
            pid: record.pid,
            policy_key: record.policy_key,
            lifecycle: record.lifecycle,
            abort_receipt_replay_retained: record.abort_replay_selector.is_some(),
            processing,
            target_teardown_evidence: record.target_teardown_evidence,
            acl_frontier: record.acl_frontier,
            namespace_frontier: record.namespace_frontier,
            acl_reclaimed: record.acl_frontier.cleanup_complete(),
            namespace_reclaimed: record.namespace_frontier.cleanup_complete(),
            retry: record.retry,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct InitialImageCleanupArchivedV1 {
    pub pid: u32,
    pub policy_key: Option<InitialImagePolicyCleanupKeyV1>,
    pub target_teardown_evidence: InitialImageTargetTeardownEvidenceV1,
    pub acl_reclaimed: bool,
    pub namespace_reclaimed: bool,
    pub attempts_total: u32,
    pub retry_threshold_reached: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InitialImageCleanupDriveV1 {
    Idle,
    RetryScheduled(InitialImageCleanupSnapshotV1),
    Archived(InitialImageCleanupArchivedV1),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InitialImageProcessingOutcomeV1 {
    Retry {
        record: InitialImageCleanupRecordV1,
        reason: InitialImageCleanupRetryReasonV1,
    },
    Archive(InitialImageCleanupArchivedV1),
    FailStop(InitialImageCleanupInvariantV1),
}

struct InitialImageCleanupInnerV1 {
    slots: [InitialImageCleanupSlotV1; abi::proc::PID_SLOT_COUNT_V1],
    next_scan_slot: usize,
    len: usize,
    fail_stop: Option<InitialImageCleanupInvariantV1>,
}

impl InitialImageCleanupInnerV1 {
    const fn empty() -> Self {
        Self {
            slots: [const { InitialImageCleanupSlotV1::EMPTY }; abi::proc::PID_SLOT_COUNT_V1],
            next_scan_slot: 0,
            len: 0,
            fail_stop: None,
        }
    }

    fn fail_stop(&mut self, invariant: InitialImageCleanupInvariantV1) {
        if self.fail_stop.is_none() {
            self.fail_stop = Some(invariant);
        }
    }
}

/// States that only their spawn owner advances; the ledger neither processes
/// nor schedules them.
fn record_is_driven_by_ledger_v1(lifecycle: InitialImageCleanupLifecycleV1) -> bool {
    !matches!(
        lifecycle,
        InitialImageCleanupLifecycleV1::ReservedPrecommit
            | InitialImageCleanupLifecycleV1::PolicyBoundCommitPending
            | InitialImageCleanupLifecycleV1::KernelCommittedSchedulerPending
            | InitialImageCleanupLifecycleV1::SchedulerPublicationUnknown { .. }
    )
}

fn resident_exact_pid_v1(inner: &InitialImageCleanupInnerV1, pid: u32) -> Option<u32> {
    inner.slots.iter().find_map(|slot| match slot.state {
        InitialImageCleanupSlotStateV1::Entry(record) if record.pid == pid => Some(record.pid),
        InitialImageCleanupSlotStateV1::Processing(marker) if marker.record.pid == pid => {
            Some(marker.record.pid)
        }
        InitialImageCleanupSlotStateV1::Vacant
        | InitialImageCleanupSlotStateV1::CapacityReserved
        | InitialImageCleanupSlotStateV1::Entry(_)
        | InitialImageCleanupSlotStateV1::Processing(_) => None,
    })
}

/// One fixed-capacity ledger. Entries are keyed by the complete PID identity,
/// not by its reusable ABI slot. Capacity is reserved before target creation;
/// an older generation may therefore finish policy cleanup while a newer
/// generation using the same Kernel PID slot is tracked independently.
pub(crate) struct InitialImageCleanupLedgerV1 {
    inner: Mutex<InitialImageCleanupInnerV1>,
    retry_threshold: u32,
}

impl InitialImageCleanupLedgerV1 {
    pub(crate) const fn new(retry_threshold: u32) -> Self {
        assert!(retry_threshold > 0);
        Self {
            inner: Mutex::new(InitialImageCleanupInnerV1::empty()),
            retry_threshold,
        }
    }

    /// Reserve bounded cleanup capacity before entering the Kernel create
    /// mechanism. Dropping this owner before an exact PID is returned simply
    /// releases the unused capacity; after `bind_target_exact` the returned
    /// armed owner quarantines and tears down that exact target on Drop.
    pub(crate) fn reserve_capacity(
        &self,
    ) -> Result<InitialImageCleanupCapacityReservationV1<'_>, InitialImageCleanupErrorV1> {
        let mut inner = self.inner.lock();
        if let Some(invariant) = inner.fail_stop {
            return Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant));
        }
        let Some(slot_index) = inner
            .slots
            .iter()
            .position(|slot| slot.state == InitialImageCleanupSlotStateV1::Vacant)
        else {
            return Err(InitialImageCleanupErrorV1::CapacityExhausted);
        };
        let slot = &mut inner.slots[slot_index];
        let Some(owner_epoch) = slot.owner_epoch.checked_add(1) else {
            let invariant = InitialImageCleanupInvariantV1::CustodyEpochExhausted {
                slot: slot_index,
                pid: 0,
            };
            inner.fail_stop(invariant);
            return Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant));
        };
        slot.owner_epoch = owner_epoch;
        slot.state = InitialImageCleanupSlotStateV1::CapacityReserved;
        debug_assert!(slot.acl_owner.is_none());
        debug_assert!(slot.namespace_owner.is_none());
        debug_assert!(slot.binding_owner.is_none());
        inner.len += 1;
        Ok(InitialImageCleanupCapacityReservationV1 {
            ledger: self,
            slot: slot_index,
            owner_epoch,
            active: true,
        })
    }

    /// Move the one exact published entry into unknown-outcome cleanup.
    /// Duplicate reports preserve the existing later lifecycle state.
    #[cfg(test)]
    pub(crate) fn quarantine_published_unknown_outcome_exact(
        &self,
        receipt: InitialImagePublishedCustodyReceiptV1,
        now_ms: u64,
    ) -> Result<InitialImageCleanupInsertV1, InitialImageCleanupErrorV1> {
        self.validate_published_receipt(receipt)?;
        let mut inner = self.inner.lock();
        if let Some(invariant) = inner.fail_stop {
            return Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant));
        }
        let Some(slot_index) = inner.slots.iter().position(|slot| {
            slot.owner_epoch == receipt.publication_epoch
                && matches!(
                    slot.state,
                    InitialImageCleanupSlotStateV1::Entry(record)
                        if record.pid == receipt.pid && record.policy_key == receipt.policy_key
                )
        }) else {
            return Err(InitialImageCleanupErrorV1::StalePublishedReceipt {
                pid: receipt.pid,
                publication_epoch: receipt.publication_epoch,
            });
        };
        let slot = &mut inner.slots[slot_index];
        if slot.owner_epoch != receipt.publication_epoch {
            return Err(InitialImageCleanupErrorV1::StalePublishedReceipt {
                pid: receipt.pid,
                publication_epoch: receipt.publication_epoch,
            });
        }
        match slot.state {
            InitialImageCleanupSlotStateV1::Entry(mut record)
                if record.pid == receipt.pid
                    && record.policy_key == receipt.policy_key
                    && record.lifecycle == InitialImageCleanupLifecycleV1::PublishedActive =>
            {
                record.quarantine_target_preserving_policy(now_ms);
                slot.state = InitialImageCleanupSlotStateV1::Entry(record);
                Ok(InitialImageCleanupInsertV1::Transitioned)
            }
            InitialImageCleanupSlotStateV1::Entry(record)
                if record.pid == receipt.pid
                    && record.policy_key == receipt.policy_key
                    && matches!(
                        record.lifecycle,
                        InitialImageCleanupLifecycleV1::TargetQuarantined
                            | InitialImageCleanupLifecycleV1::TargetTeardownPending
                            | InitialImageCleanupLifecycleV1::PolicyReclaimPending
                    ) =>
            {
                Ok(InitialImageCleanupInsertV1::Duplicate)
            }
            _ => Err(InitialImageCleanupErrorV1::StalePublishedReceipt {
                pid: receipt.pid,
                publication_epoch: receipt.publication_epoch,
            }),
        }
    }

    #[cfg(test)]
    fn validate_published_receipt(
        &self,
        receipt: InitialImagePublishedCustodyReceiptV1,
    ) -> Result<(), InitialImageCleanupErrorV1> {
        if !abi::proc::exact_pid_identity_is_valid_v1(receipt.pid) {
            return Err(InitialImageCleanupErrorV1::InvalidPid { pid: receipt.pid });
        }
        if receipt
            .policy_key
            .is_some_and(|key| !key.is_structurally_exact_for(receipt.pid))
        {
            return Err(InitialImageCleanupErrorV1::InvalidPolicyKey { pid: receipt.pid });
        }
        Ok(())
    }

    /// The ledger's next real deadline: the earliest retry time of an entry
    /// that `drive_one_due` would process on time alone. `None` means no entry
    /// is ledger-driven; spawn-owned states advance from their own owners.
    pub(crate) fn next_due_ms(&self) -> Result<Option<u64>, InitialImageCleanupErrorV1> {
        let inner = self.inner.lock();
        if let Some(invariant) = inner.fail_stop {
            return Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant));
        }
        Ok(inner
            .slots
            .iter()
            .filter_map(|slot| match slot.state {
                InitialImageCleanupSlotStateV1::Entry(record)
                    if record_is_driven_by_ledger_v1(record.lifecycle) =>
                {
                    Some(record.retry.next_retry_ms)
                }
                _ => None,
            })
            .min())
    }

    pub(crate) fn drive_one_due(
        &self,
        now_ms: u64,
        hooks: &mut impl InitialImageCleanupHooksV1,
    ) -> Result<InitialImageCleanupDriveV1, InitialImageCleanupErrorV1> {
        let Some(mut processing) = self.take_due(now_ms)? else {
            return Ok(InitialImageCleanupDriveV1::Idle);
        };
        let outcome = execute_processing_v1(
            &mut processing,
            hooks,
            crate::iommu_bootstrap::input_receiver_retirement_resolved,
        );
        self.finish_processing(processing, outcome, now_ms)
    }

    #[cfg(test)]
    pub(crate) fn snapshot(
        &self,
        pid: u32,
    ) -> Result<Option<InitialImageCleanupSnapshotV1>, InitialImageCleanupErrorV1> {
        if !abi::proc::exact_pid_identity_is_valid_v1(pid) {
            return Err(InitialImageCleanupErrorV1::InvalidPid { pid });
        }
        let inner = self.inner.lock();
        if let Some(invariant) = inner.fail_stop {
            return Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant));
        }
        Ok(inner.slots.iter().find_map(|slot| match slot.state {
            InitialImageCleanupSlotStateV1::Entry(record) if record.pid == pid => {
                Some(InitialImageCleanupSnapshotV1::from_record(record, false))
            }
            InitialImageCleanupSlotStateV1::Processing(marker) if marker.record.pid == pid => Some(
                InitialImageCleanupSnapshotV1::from_record(marker.record, true),
            ),
            InitialImageCleanupSlotStateV1::Vacant
            | InitialImageCleanupSlotStateV1::CapacityReserved
            | InitialImageCleanupSlotStateV1::Entry(_)
            | InitialImageCleanupSlotStateV1::Processing(_) => None,
        }))
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> Result<usize, InitialImageCleanupErrorV1> {
        let inner = self.inner.lock();
        if let Some(invariant) = inner.fail_stop {
            return Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant));
        }
        Ok(inner.len)
    }

    #[cfg(test)]
    pub(crate) fn invariant(&self) -> Option<InitialImageCleanupInvariantV1> {
        self.inner.lock().fail_stop
    }

    fn take_due(
        &self,
        now_ms: u64,
    ) -> Result<Option<InitialImageCleanupProcessingV1<'_>>, InitialImageCleanupErrorV1> {
        let mut inner = self.inner.lock();
        if let Some(invariant) = inner.fail_stop {
            return Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant));
        }
        let start = inner.next_scan_slot;
        for offset in 0..abi::proc::PID_SLOT_COUNT_V1 {
            let slot_index = (start + offset) % abi::proc::PID_SLOT_COUNT_V1;
            let InitialImageCleanupSlotStateV1::Entry(mut record) = inner.slots[slot_index].state
            else {
                continue;
            };
            if matches!(
                record.lifecycle,
                InitialImageCleanupLifecycleV1::SchedulerPublicationUnknown { .. }
            ) && !record.structurally_valid()
            {
                let invariant = InitialImageCleanupInvariantV1::InvalidPendingRecord {
                    slot: slot_index,
                    pid: record.pid,
                };
                inner.fail_stop(invariant);
                return Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant));
            }
            if !record_is_driven_by_ledger_v1(record.lifecycle) {
                continue;
            }
            if now_ms < record.retry.next_retry_ms {
                continue;
            }
            if !record.structurally_valid() {
                let invariant = InitialImageCleanupInvariantV1::InvalidPendingRecord {
                    slot: slot_index,
                    pid: record.pid,
                };
                inner.fail_stop(invariant);
                return Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant));
            }
            if record.lifecycle == InitialImageCleanupLifecycleV1::TargetQuarantined {
                record.lifecycle = InitialImageCleanupLifecycleV1::TargetTeardownPending;
            }
            let Some(custody_epoch) = inner.slots[slot_index].processing_epoch.checked_add(1)
            else {
                let invariant = InitialImageCleanupInvariantV1::CustodyEpochExhausted {
                    slot: slot_index,
                    pid: record.pid,
                };
                inner.fail_stop(invariant);
                return Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant));
            };
            let acl_owner = inner.slots[slot_index].acl_owner.take();
            let namespace_owner = inner.slots[slot_index].namespace_owner.take();
            let binding_owner = inner.slots[slot_index].binding_owner.clone();
            let endpoint_projection_owner =
                inner.slots[slot_index].endpoint_projection_owner.clone();
            let input_lifecycle_owner = inner.slots[slot_index].input_lifecycle_owner.clone();
            if record.policy_key.is_some()
                && (acl_owner.is_some() == record.acl_frontier.cleanup_complete()
                    || namespace_owner.is_some() == record.namespace_frontier.cleanup_complete())
            {
                let invariant = InitialImageCleanupInvariantV1::InvalidPendingRecord {
                    slot: slot_index,
                    pid: record.pid,
                };
                inner.fail_stop(invariant);
                return Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant));
            }
            inner.slots[slot_index].processing_epoch = custody_epoch;
            inner.slots[slot_index].state =
                InitialImageCleanupSlotStateV1::Processing(InitialImageProcessingMarkerV1 {
                    custody_epoch,
                    record,
                });
            inner.next_scan_slot = (slot_index + 1) % abi::proc::PID_SLOT_COUNT_V1;
            return Ok(Some(InitialImageCleanupProcessingV1 {
                ledger: self,
                slot: slot_index,
                custody_epoch,
                record,
                acl_owner,
                namespace_owner,
                binding_owner,
                endpoint_projection_owner,
                input_lifecycle_owner,
                active: true,
            }));
        }
        Ok(None)
    }

    fn finish_processing(
        &self,
        mut processing: InitialImageCleanupProcessingV1<'_>,
        outcome: InitialImageProcessingOutcomeV1,
        now_ms: u64,
    ) -> Result<InitialImageCleanupDriveV1, InitialImageCleanupErrorV1> {
        let mut inner = self.inner.lock();
        let expected = InitialImageProcessingMarkerV1 {
            custody_epoch: processing.custody_epoch,
            record: processing.record,
        };
        if let Some(invariant) = inner.fail_stop {
            if inner.slots[processing.slot].state
                == InitialImageCleanupSlotStateV1::Processing(expected)
            {
                inner.slots[processing.slot].state =
                    InitialImageCleanupSlotStateV1::Entry(processing.record);
            }
            restore_processing_owners_locked_v1(&mut processing, &mut inner);
            processing.active = false;
            return Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant));
        }
        let resident = inner.slots[processing.slot].state;
        if resident != InitialImageCleanupSlotStateV1::Processing(expected) {
            let (resident_pid, resident_custody_epoch) = match resident {
                InitialImageCleanupSlotStateV1::Vacant
                | InitialImageCleanupSlotStateV1::CapacityReserved => (None, None),
                InitialImageCleanupSlotStateV1::Entry(record) => (Some(record.pid), None),
                InitialImageCleanupSlotStateV1::Processing(marker) => {
                    (Some(marker.record.pid), Some(marker.custody_epoch))
                }
            };
            let invariant = InitialImageCleanupInvariantV1::StaleProcessingRejoin {
                slot: processing.slot,
                expected_pid: expected.record.pid,
                expected_custody_epoch: expected.custody_epoch,
                resident_pid,
                resident_custody_epoch,
            };
            inner.fail_stop(invariant);
            restore_processing_owners_locked_v1(&mut processing, &mut inner);
            processing.active = false;
            return Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant));
        }

        let result = match outcome {
            InitialImageProcessingOutcomeV1::Retry { mut record, reason } => {
                record.retry.attempts = record.retry.attempts.saturating_add(1);
                record.retry.retry_threshold_reached =
                    record.retry.attempts >= self.retry_threshold;
                record.retry.last_reason = Some(reason);
                let shift = record
                    .retry
                    .attempts
                    .saturating_sub(1)
                    .min(RETRY_BACKOFF_SHIFT_CAP_V1);
                let base_ms = if record.lifecycle == InitialImageCleanupLifecycleV1::PublishedActive
                {
                    PUBLISHED_ACTIVE_OBSERVE_BASE_MS_V1
                } else {
                    RETRY_BASE_MS_V1
                };
                let backoff = base_ms.saturating_mul(1u64 << shift);
                record.retry.next_retry_ms = now_ms.saturating_add(backoff);
                if !record.structurally_valid() {
                    let invariant = InitialImageCleanupInvariantV1::InvalidPendingRecord {
                        slot: processing.slot,
                        pid: record.pid,
                    };
                    inner.fail_stop(invariant);
                    inner.slots[processing.slot].state =
                        InitialImageCleanupSlotStateV1::Entry(processing.record);
                    restore_processing_owners_locked_v1(&mut processing, &mut inner);
                    processing.active = false;
                    return Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant));
                }
                inner.slots[processing.slot].state = InitialImageCleanupSlotStateV1::Entry(record);
                inner.slots[processing.slot].acl_owner = processing.acl_owner.take();
                inner.slots[processing.slot].namespace_owner = processing.namespace_owner.take();
                InitialImageCleanupDriveV1::RetryScheduled(
                    InitialImageCleanupSnapshotV1::from_record(record, false),
                )
            }
            InitialImageProcessingOutcomeV1::Archive(receipt) => {
                if inner.slots[processing.slot]
                    .input_lifecycle_owner
                    .as_ref()
                    .is_some_and(|owner| {
                        !owner.target_retirement_resolved() || !owner.sources_closed()
                    })
                {
                    let invariant =
                        InitialImageCleanupInvariantV1::InputLifecycleCustodyUnresolved {
                            slot: processing.slot,
                            pid: processing.record.pid,
                        };
                    inner.fail_stop(invariant);
                    inner.slots[processing.slot].state =
                        InitialImageCleanupSlotStateV1::Entry(processing.record);
                    restore_processing_owners_locked_v1(&mut processing, &mut inner);
                    processing.active = false;
                    return Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant));
                }
                if inner.slots[processing.slot]
                    .endpoint_projection_owner
                    .as_ref()
                    .is_some_and(|owner| !owner.is_retired())
                {
                    let invariant =
                        InitialImageCleanupInvariantV1::EndpointProjectionCustodyUnresolved {
                            slot: processing.slot,
                            pid: processing.record.pid,
                        };
                    inner.fail_stop(invariant);
                    inner.slots[processing.slot].state =
                        InitialImageCleanupSlotStateV1::Entry(processing.record);
                    restore_processing_owners_locked_v1(&mut processing, &mut inner);
                    processing.active = false;
                    return Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant));
                }
                if inner.slots[processing.slot]
                    .binding_owner
                    .as_ref()
                    .is_some_and(|owner| !owner.is_withdrawn())
                {
                    let invariant = InitialImageCleanupInvariantV1::BindingCustodyUnresolved {
                        slot: processing.slot,
                        pid: processing.record.pid,
                    };
                    inner.fail_stop(invariant);
                    inner.slots[processing.slot].state =
                        InitialImageCleanupSlotStateV1::Entry(processing.record);
                    restore_processing_owners_locked_v1(&mut processing, &mut inner);
                    processing.active = false;
                    return Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant));
                }
                if processing.acl_owner.is_some() || processing.namespace_owner.is_some() {
                    let invariant = InitialImageCleanupInvariantV1::InvalidPendingRecord {
                        slot: processing.slot,
                        pid: processing.record.pid,
                    };
                    inner.fail_stop(invariant);
                    inner.slots[processing.slot].state =
                        InitialImageCleanupSlotStateV1::Entry(processing.record);
                    restore_processing_owners_locked_v1(&mut processing, &mut inner);
                    processing.active = false;
                    return Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant));
                }
                inner.slots[processing.slot].last_completed =
                    Some((receipt.pid, inner.slots[processing.slot].owner_epoch));
                inner.slots[processing.slot].state = InitialImageCleanupSlotStateV1::Vacant;
                drop(inner.slots[processing.slot].binding_owner.take());
                drop(
                    inner.slots[processing.slot]
                        .endpoint_projection_owner
                        .take(),
                );
                drop(inner.slots[processing.slot].input_lifecycle_owner.take());
                debug_assert!(inner.slots[processing.slot].acl_owner.is_none());
                debug_assert!(inner.slots[processing.slot].namespace_owner.is_none());
                inner.len -= 1;
                InitialImageCleanupDriveV1::Archived(receipt)
            }
            InitialImageProcessingOutcomeV1::FailStop(invariant) => {
                inner.fail_stop(invariant);
                inner.slots[processing.slot].state =
                    InitialImageCleanupSlotStateV1::Entry(processing.record);
                restore_processing_owners_locked_v1(&mut processing, &mut inner);
                processing.active = false;
                return Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant));
            }
        };
        processing.active = false;
        Ok(result)
    }
}

/// Linear capacity reservation acquired before the Kernel allocates a target.
/// It contains no PID authority. Binding consumes it and installs the complete
/// exact PID identity before any other libOS operation can fail.
pub(crate) struct InitialImageCleanupCapacityReservationV1<'a> {
    ledger: &'a InitialImageCleanupLedgerV1,
    slot: usize,
    owner_epoch: u64,
    active: bool,
}

impl<'a> InitialImageCleanupCapacityReservationV1<'a> {
    pub(crate) fn bind_target_exact(
        mut self,
        pid: u32,
        now_ms: u64,
    ) -> Result<InitialImageCleanupArmedReservationV1<'a>, InitialImageCleanupErrorV1> {
        if !abi::proc::exact_pid_identity_is_valid_v1(pid) {
            return Err(InitialImageCleanupErrorV1::InvalidPid { pid });
        }
        let mut inner = self.ledger.inner.lock();
        if let Some(invariant) = inner.fail_stop {
            return Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant));
        }
        if let Some(resident_pid) = resident_exact_pid_v1(&inner, pid) {
            return Err(InitialImageCleanupErrorV1::SlotOccupied { resident_pid });
        }
        let resident_epoch = inner.slots[self.slot].owner_epoch;
        let resident = inner.slots[self.slot].state;
        if resident_epoch != self.owner_epoch
            || resident != InitialImageCleanupSlotStateV1::CapacityReserved
        {
            let invariant = stale_reservation_owner_v1(
                self.slot,
                pid,
                self.owner_epoch,
                resident_epoch,
                resident,
            );
            inner.fail_stop(invariant);
            return Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant));
        }
        inner.slots[self.slot].state =
            InitialImageCleanupSlotStateV1::Entry(InitialImageCleanupRecordV1::reserved(pid, None));
        debug_assert!(inner.slots[self.slot].acl_owner.is_none());
        debug_assert!(inner.slots[self.slot].namespace_owner.is_none());
        self.active = false;
        Ok(InitialImageCleanupArmedReservationV1 {
            ledger: self.ledger,
            slot: self.slot,
            pid,
            policy_key: None,
            owner_epoch: self.owner_epoch,
            transition_started_ms: now_ms,
            acl_owner: InitialImageOwnerLocationV1::NotApplicable,
            namespace_owner: InitialImageOwnerLocationV1::NotApplicable,
            active: true,
        })
    }

    fn release_unused_exact(&mut self) {
        let mut inner = self.ledger.inner.lock();
        if inner.slots[self.slot].owner_epoch == self.owner_epoch
            && inner.slots[self.slot].state == InitialImageCleanupSlotStateV1::CapacityReserved
        {
            inner.slots[self.slot].state = InitialImageCleanupSlotStateV1::Vacant;
            debug_assert!(inner.slots[self.slot].acl_owner.is_none());
            debug_assert!(inner.slots[self.slot].namespace_owner.is_none());
            inner.len -= 1;
            return;
        }
        let resident = inner.slots[self.slot].state;
        let resident_epoch = inner.slots[self.slot].owner_epoch;
        let invariant =
            stale_reservation_owner_v1(self.slot, 0, self.owner_epoch, resident_epoch, resident);
        inner.fail_stop(invariant);
    }
}

impl Drop for InitialImageCleanupCapacityReservationV1<'_> {
    fn drop(&mut self) {
        if self.active {
            self.release_unused_exact();
            self.active = false;
        }
    }
}

/// Post-transition typestate. There is intentionally no safe abort API: an
/// implicit Drop retains exact custody. A potentially published Bootstrap
/// stays in SchedulerPublicationUnknown; it cannot enter precommit teardown.
pub(crate) struct InitialImageCleanupArmedReservationV1<'a> {
    ledger: &'a InitialImageCleanupLedgerV1,
    slot: usize,
    pid: u32,
    policy_key: Option<InitialImagePolicyCleanupKeyV1>,
    owner_epoch: u64,
    transition_started_ms: u64,
    acl_owner: InitialImageOwnerLocationV1<InitialImageAclCustodyV1>,
    namespace_owner: InitialImageOwnerLocationV1<InitialImageNamespaceCustodyV1>,
    active: bool,
}

impl<'a> InitialImageCleanupArmedReservationV1<'a> {
    /// Request existing quarantine without releasing caller-owned plan claims.
    pub(crate) fn request_quarantine_retained(&mut self) -> Result<(), InitialImageCleanupErrorV1> {
        self.quarantine_reserved_exact()
    }
    /// Consumes only the exact successful kill/reap/policy completion, never
    /// vacancy or a process observation. Missing/overwritten completion retains.
    pub(crate) fn disarm_after_exact_cleanup(&mut self) -> bool {
        let mut inner = self.ledger.inner.lock();
        let slot = &mut inner.slots[self.slot];
        if !self.active || slot.last_completed != Some((self.pid, self.owner_epoch)) {
            return false;
        }
        slot.last_completed = None;
        self.active = false;
        true
    }
    pub(crate) fn custody_epoch(&self) -> u64 {
        self.owner_epoch
    }

    pub(crate) fn set_transition_started_exact(&mut self, now_ms: u64) {
        self.transition_started_ms = now_ms;
    }

    pub(crate) fn retain_binding_owner(
        &mut self,
        owner: alloc::sync::Arc<libos_common::iommu_binding_custody::IommuBindingCleanupCustodyV2>,
        actual_root: abi::capability::CapToken,
        plan: &libos_common::namespace_plan::NamespaceProvisioningPlan,
    ) {
        if owner.target_pid() != self.pid || !owner.matches_created_root(actual_root, plan) {
            panic!("binding custody did not match the exact Root and immutable plan");
        }
        let mut inner = self.ledger.inner.lock();
        if inner.fail_stop.is_some() {
            panic!("binding custody cannot enter a fail-stopped cleanup ledger");
        }
        let slot = &mut inner.slots[self.slot];
        let record = match slot.state {
            InitialImageCleanupSlotStateV1::Entry(record) => record,
            _ => panic!("binding custody has no target entry"),
        };
        if slot.owner_epoch != self.owner_epoch
            || record.pid != self.pid
            || owner.target_pid() != self.pid
            || record.lifecycle != InitialImageCleanupLifecycleV1::ReservedPrecommit
            || slot.binding_owner.is_some()
        {
            panic!("binding custody did not match exact target slot");
        }
        slot.binding_owner = Some(owner);
    }

    pub(crate) fn retain_endpoint_projection_owner(
        &mut self,
        owner: Arc<EndpointProjectionOwner>,
        actual_root: abi::capability::CapToken,
        plan: &libos_common::namespace_plan::NamespaceProvisioningPlan,
    ) {
        if owner.target_pid() != self.pid || !owner.matches_created_root(actual_root, plan) {
            panic!("input projection did not match the actual Root and immutable plan");
        }
        let mut inner = self.ledger.inner.lock();
        if inner.fail_stop.is_some() {
            panic!("input projection cannot enter a fail-stopped cleanup ledger");
        }
        let slot = &mut inner.slots[self.slot];
        if !self.active
            || slot.owner_epoch != self.owner_epoch
            || !matches!(slot.state, InitialImageCleanupSlotStateV1::Entry(record) if record.pid == self.pid && record.lifecycle == InitialImageCleanupLifecycleV1::ReservedPrecommit)
            || !slot.binding_owner.as_ref().is_some_and(|binding| {
                binding.matches_created_root(actual_root, plan)
                    && binding.plan_digest() == owner.plan_digest()
            })
            || slot.endpoint_projection_owner.is_some()
        {
            panic!("input projection has no exact paired cleanup slot");
        }
        slot.endpoint_projection_owner = Some(owner);
    }

    fn endpoint_projection_owner_exact(
        &self,
        require_precommit: bool,
    ) -> Result<Option<Arc<EndpointProjectionOwner>>, InitialImageCleanupErrorV1> {
        let inner = self.ledger.inner.lock();
        if let Some(invariant) = inner.fail_stop {
            return Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant));
        }
        let slot = &inner.slots[self.slot];
        if !self.active
            || slot.owner_epoch != self.owner_epoch
            || !matches!(slot.state, InitialImageCleanupSlotStateV1::Entry(record) if record.pid == self.pid && record.policy_key == self.policy_key && (!require_precommit || matches!(record.lifecycle, InitialImageCleanupLifecycleV1::ReservedPrecommit | InitialImageCleanupLifecycleV1::PolicyBoundCommitPending)))
        {
            return Err(InitialImageCleanupErrorV1::LedgerFailStopped(
                stale_reservation_owner_v1(
                    self.slot,
                    self.pid,
                    self.owner_epoch,
                    slot.owner_epoch,
                    slot.state,
                ),
            ));
        }
        Ok(slot.endpoint_projection_owner.clone())
    }

    pub(crate) fn retain_input_lifecycle_owner(
        &mut self,
        owner: Arc<InputLifecycleOwner>,
        actual_root: abi::capability::CapToken,
        plan: &libos_common::namespace_plan::NamespaceProvisioningPlan,
    ) {
        if owner.target_pid() != self.pid || !owner.matches_root(actual_root, plan) {
            panic!("input lifecycle did not match actual Root/plan");
        }
        let mut inner = self.ledger.inner.lock();
        let slot = &mut inner.slots[self.slot];
        if !self.active
            || slot.owner_epoch != self.owner_epoch
            || slot.input_lifecycle_owner.is_some()
            || !matches!(slot.state,InitialImageCleanupSlotStateV1::Entry(record) if record.pid==self.pid && record.lifecycle==InitialImageCleanupLifecycleV1::ReservedPrecommit)
            || !slot
                .binding_owner
                .as_ref()
                .is_some_and(|o| o.matches_created_root(actual_root, plan))
            || !slot
                .endpoint_projection_owner
                .as_ref()
                .is_some_and(|o| o.matches_created_root(actual_root, plan))
        {
            panic!("input lifecycle requires exact paired cleanup owners");
        }
        owner
            .attach_retirement_owners(
                actual_root,
                plan,
                slot.binding_owner.as_ref().unwrap().clone(),
                slot.endpoint_projection_owner.as_ref().unwrap().clone(),
            )
            .unwrap_or_else(|error| panic!("input retirement owners did not match: {error:?}"));
        slot.input_lifecycle_owner = Some(owner);
    }

    fn input_lifecycle_owner_exact(
        &self,
        require_precommit: bool,
    ) -> libos_common::Result<Option<Arc<InputLifecycleOwner>>> {
        let inner = self.ledger.inner.lock();
        let slot = &inner.slots[self.slot];
        if inner.fail_stop.is_some()
            || !self.active
            || slot.owner_epoch != self.owner_epoch
            || !matches!(slot.state,InitialImageCleanupSlotStateV1::Entry(record) if record.pid==self.pid && record.policy_key==self.policy_key && (!require_precommit || matches!(record.lifecycle,InitialImageCleanupLifecycleV1::ReservedPrecommit|InitialImageCleanupLifecycleV1::PolicyBoundCommitPending)))
        {
            return Err(libos_common::Error::PermissionDenied);
        }
        Ok(slot.input_lifecycle_owner.clone())
    }

    pub(crate) fn retire_endpoint_projection_precommit_exact(&self) -> libos_common::Result<()> {
        if let Some(owner) = self.input_lifecycle_owner_exact(true)? {
            owner.withdraw_precommit()?;
        }
        self.retire_endpoint_projection_precommit_with(invoke_endpoint_projection_kernel)
    }

    fn retire_endpoint_projection_precommit_with(
        &self,
        call: impl FnMut(&EndpointProjectionOperation) -> EndpointProjectionOutcome,
    ) -> libos_common::Result<()> {
        if let Some(owner) = self
            .endpoint_projection_owner_exact(true)
            .map_err(|_| libos_common::Error::PermissionDenied)?
        {
            let progress = owner
                .retire_exact_with(call)
                .map_err(|_| libos_common::Error::IOError)?;
            if progress == libos_common::input_lifecycle::RetirementProgressV1::Pending {
                return Err(libos_common::Error::WouldBlock);
            }
        }
        Ok(())
    }

    fn binding_owner_exact(
        &self,
        require_reserved_precommit: bool,
    ) -> Result<Option<Arc<IommuBindingCleanupCustodyV2>>, InitialImageCleanupErrorV1> {
        let inner = self.ledger.inner.lock();
        if let Some(invariant) = inner.fail_stop {
            return Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant));
        }
        let slot = &inner.slots[self.slot];
        if !self.active
            || slot.owner_epoch != self.owner_epoch
            || !matches!(slot.state, InitialImageCleanupSlotStateV1::Entry(record) if record.pid == self.pid && record.policy_key == self.policy_key && (!require_reserved_precommit || record.lifecycle == InitialImageCleanupLifecycleV1::ReservedPrecommit))
        {
            return Err(InitialImageCleanupErrorV1::LedgerFailStopped(
                stale_reservation_owner_v1(
                    self.slot,
                    self.pid,
                    self.owner_epoch,
                    slot.owner_epoch,
                    slot.state,
                ),
            ));
        }
        Ok(slot.binding_owner.clone())
    }

    pub(crate) fn publish_binding_delegations_exact(&self) -> libos_common::Result<()> {
        self.publish_binding_delegations_with(
            invoke_endpoint_projection_kernel,
            invoke_kernel_binding_effect_v2,
        )
    }

    fn publish_binding_delegations_with(
        &self,
        mut projection_call: impl FnMut(&EndpointProjectionOperation) -> EndpointProjectionOutcome,
        mut binding_call: impl FnMut(
            &abi::iommu_control::BindingDelegationRequestV2,
        ) -> BindingEffectResultV2,
    ) -> libos_common::Result<()> {
        let owner = self
            .binding_owner_exact(true)
            .map_err(|_| libos_common::Error::PermissionDenied)?
            .ok_or(libos_common::Error::PermissionDenied)?;
        if let Some(projection) = self
            .endpoint_projection_owner_exact(true)
            .map_err(|_| libos_common::Error::PermissionDenied)?
        {
            super::create_diagnostic::step(
                Some(self.pid),
                libos_common::input_create_diagnostic::Frontier::MmioPublication,
                || {
                    projection
                        .project_all_with(|operation| {
                            let result = projection_call(operation);
                            super::create_diagnostic::note_mmio(self.pid, operation, &result);
                            result
                        })
                        .map_err(|_| libos_common::Error::IOError)
                },
            )?;
        }
        super::create_diagnostic::step(
            Some(self.pid),
            libos_common::input_create_diagnostic::Frontier::BindingPublication,
            || {
                owner
                    .publish_all_with(|request| {
                        use libos_common::input_create_diagnostic::{Detail, ReturnKind};
                        let result = binding_call(request);
                        let (kind, status) = match result {
                            BindingEffectResultV2::Complete => (ReturnKind::KernelStatus, 0),
                            BindingEffectResultV2::Rejected(status) => {
                                (ReturnKind::KernelStatus, status)
                            }
                            BindingEffectResultV2::Unknown(status) => {
                                (ReturnKind::KernelUnknown, status)
                            }
                        };
                        super::create_diagnostic::note(
                            self.pid,
                            Detail {
                                kind,
                                status,
                                operation: request.operation,
                                resource: request.binding.res_id,
                                rights: request.binding.rights,
                                selector: u64::from(request.target_root.res_id),
                                descriptor: None,
                            },
                        );
                        result
                    })
                    .map_err(map_binding_custody_error_v2)
            },
        )?;
        if let Some(owner) = self.input_lifecycle_owner_exact(true)? {
            super::create_diagnostic::step(
                Some(self.pid),
                libos_common::input_create_diagnostic::Frontier::LifecyclePublication,
                || owner.publish(),
            )?;
        }
        Ok(())
    }

    /// Explicit pre-abort port. No effect is attempted by Drop. A rejected or
    /// unknown withdrawal retains the slot and prevents Kernel target abort.
    pub(crate) fn withdraw_binding_delegations_exact(&self) -> libos_common::Result<()> {
        if self
            .input_lifecycle_owner_exact(false)?
            .as_ref()
            .is_some_and(|owner| !owner.precommit_closed())
        {
            return Err(libos_common::Error::IOError);
        }
        if self
            .endpoint_projection_owner_exact(false)
            .map_err(|_| libos_common::Error::PermissionDenied)?
            .as_ref()
            .is_some_and(|owner| !owner.is_retired())
        {
            return Err(libos_common::Error::IOError);
        }
        let owner = self
            .binding_owner_exact(false)
            .map_err(|_| libos_common::Error::PermissionDenied)?;
        if let Some(owner) = owner {
            owner
                .withdraw_all_with(invoke_kernel_binding_effect_v2)
                .map_err(map_binding_custody_error_v2)?;
        }
        Ok(())
    }

    /// Transfer typed 624 replay custody after Kernel teardown already
    /// succeeded. This deliberately bypasses the kill-on-Drop quarantine path:
    /// the Kernel tombstone remains the PID-slot reuse fence until later ACK
    /// (or exact creator exit), while this bounded ledger owns every retry.
    pub(crate) fn retain_abort_receipt_replay_pending_infallible(
        &mut self,
        pending: ioos::proc::InitialImageAbortReceiptReplayPendingV1,
    ) {
        self.retain_abort_receipt_replay_selector_infallible(pending.into_selector());
    }

    fn retain_abort_receipt_replay_selector_infallible(
        &mut self,
        selector: abi::proc::EnvAbortCapabilityV1,
    ) {
        if selector.target_pid != self.pid {
            panic!("abort replay custody target did not match cleanup reservation");
        }
        self.quarantine_acl_owner_retained_or_fail_stop();
        let mut inner = self.ledger.inner.lock();
        let resident_epoch = inner.slots[self.slot].owner_epoch;
        let resident = inner.slots[self.slot].state;
        match resident {
            InitialImageCleanupSlotStateV1::Entry(mut record)
                if inner.fail_stop.is_none()
                    && resident_epoch == self.owner_epoch
                    && record.pid == self.pid
                    && record.policy_key == self.policy_key
                    && record.abort_replay_selector.is_none()
                    && matches!(
                        record.lifecycle,
                        InitialImageCleanupLifecycleV1::ReservedPrecommit
                            | InitialImageCleanupLifecycleV1::PolicyBoundCommitPending
                    ) =>
            {
                record.abort_replay_selector = Some(selector);
                record.lifecycle = InitialImageCleanupLifecycleV1::AbortReceiptReplayPending;
                record.target_teardown_evidence = None;
                record.retry = InitialImageCleanupRetryMetadataV1::INITIAL;
                record.retry.next_retry_ms = self.transition_started_ms;
                if !record.structurally_valid() {
                    panic!("abort replay cleanup record was not structurally exact");
                }
                inner.slots[self.slot].state = InitialImageCleanupSlotStateV1::Entry(record);
                self.move_acl_owner_to_slot_locked(&mut inner);
                self.move_namespace_owner_to_slot_locked(&mut inner);
                self.active = false;
            }
            _ => {
                let invariant = inner.fail_stop.unwrap_or_else(|| {
                    stale_reservation_owner_v1(
                        self.slot,
                        self.pid,
                        self.owner_epoch,
                        resident_epoch,
                        resident,
                    )
                });
                inner.fail_stop(invariant);
                panic!("abort replay custody could not enter cleanup ledger: {invariant:?}");
            }
        }
    }

    fn quarantine_acl_owner_retained_or_fail_stop(&mut self) {
        let location = core::mem::replace(
            &mut self.acl_owner,
            InitialImageOwnerLocationV1::NotApplicable,
        );
        self.acl_owner = match location {
            InitialImageOwnerLocationV1::Armed(InitialImageAclCustodyV1::Prepared(owner)) => {
                match owner.quarantine() {
                    PreparedNamespaceAclTransitionAttemptV1::Quarantined(owner) => {
                        InitialImageOwnerLocationV1::Armed(InitialImageAclCustodyV1::Cleanup(owner))
                    }
                    PreparedNamespaceAclTransitionAttemptV1::Retained { owner, .. } => {
                        InitialImageOwnerLocationV1::Armed(InitialImageAclCustodyV1::Prepared(
                            owner,
                        ))
                    }
                    PreparedNamespaceAclTransitionAttemptV1::Aborted
                    | PreparedNamespaceAclTransitionAttemptV1::Published(_) => {
                        panic!("ACL quarantine returned the wrong terminal transition")
                    }
                }
            }
            InitialImageOwnerLocationV1::Armed(cleanup @ InitialImageAclCustodyV1::Cleanup(_)) => {
                InitialImageOwnerLocationV1::Armed(cleanup)
            }
            InitialImageOwnerLocationV1::Ledger => InitialImageOwnerLocationV1::Ledger,
            InitialImageOwnerLocationV1::NotApplicable => {
                if self.policy_key.is_some() {
                    panic!("dynamic initial-image policy lost ACL custody");
                }
                InitialImageOwnerLocationV1::NotApplicable
            }
        };
    }

    fn move_acl_owner_to_slot_locked(&mut self, inner: &mut InitialImageCleanupInnerV1) {
        let location = core::mem::replace(
            &mut self.acl_owner,
            InitialImageOwnerLocationV1::NotApplicable,
        );
        match location {
            InitialImageOwnerLocationV1::Armed(owner) => {
                let resident = &mut inner.slots[self.slot].acl_owner;
                if resident.is_some() {
                    self.acl_owner = InitialImageOwnerLocationV1::Armed(owner);
                    panic!("cleanup ledger slot already owns ACL custody");
                }
                *resident = Some(owner);
                self.acl_owner = InitialImageOwnerLocationV1::Ledger;
            }
            InitialImageOwnerLocationV1::Ledger => {
                if inner.slots[self.slot].acl_owner.is_none() {
                    panic!("ACL owner-location says ledger but slot is empty");
                }
                self.acl_owner = InitialImageOwnerLocationV1::Ledger;
            }
            InitialImageOwnerLocationV1::NotApplicable => {
                if self.policy_key.is_some() {
                    panic!("dynamic cleanup entry received no ACL custody");
                }
                self.acl_owner = InitialImageOwnerLocationV1::NotApplicable;
            }
        }
    }

    fn move_namespace_owner_to_slot_locked(&mut self, inner: &mut InitialImageCleanupInnerV1) {
        let location = core::mem::replace(
            &mut self.namespace_owner,
            InitialImageOwnerLocationV1::NotApplicable,
        );
        match location {
            InitialImageOwnerLocationV1::Armed(owner) => {
                let resident = &mut inner.slots[self.slot].namespace_owner;
                if resident.is_some() {
                    self.namespace_owner = InitialImageOwnerLocationV1::Armed(owner);
                    panic!("cleanup ledger slot already owns namespace custody");
                }
                *resident = Some(owner);
                self.namespace_owner = InitialImageOwnerLocationV1::Ledger;
            }
            InitialImageOwnerLocationV1::Ledger => {
                if inner.slots[self.slot].namespace_owner.is_none() {
                    panic!("namespace owner-location says ledger but slot is empty");
                }
                self.namespace_owner = InitialImageOwnerLocationV1::Ledger;
            }
            InitialImageOwnerLocationV1::NotApplicable => {
                if self.policy_key.is_some() {
                    panic!("dynamic cleanup entry received no namespace custody");
                }
                self.namespace_owner = InitialImageOwnerLocationV1::NotApplicable;
            }
        }
    }

    /// Attach the exact prepared namespace/ACL policy to an already tracked
    /// target. The external prepared owners must exist before this call. The
    /// registry frontier is recorded even when a prior ledger fail-stop is
    /// present so their later Drop can never become untracked policy state.
    pub(crate) fn attach_prepared_policy_exact(
        &mut self,
        policy_key: InitialImagePolicyCleanupKeyV1,
        prepared_acl: PreparedNamespaceAclOwner,
        namespace_lease: DynamicNamespaceLeaseV1,
    ) -> Result<(), InitialImageCleanupErrorV1> {
        let expected_scope = NamespaceAclScopeV1::dynamic(
            abi::namespace::NamespaceId::new(policy_key.namespace_id),
            policy_key.generation,
            abi::proof::Digest256::from_bytes(policy_key.plan_digest),
        );
        if !policy_key.is_structurally_exact_for(self.pid)
            || prepared_acl.scope() != expected_scope
            || namespace_lease.identity()
                != (NamespaceLeaseIdentityV1 {
                    namespace_id: policy_key.namespace_id,
                    generation: policy_key.generation,
                })
            || !matches!(self.acl_owner, InitialImageOwnerLocationV1::NotApplicable)
            || !matches!(
                self.namespace_owner,
                InitialImageOwnerLocationV1::NotApplicable
            )
        {
            return Err(InitialImageCleanupErrorV1::InvalidPolicyKey { pid: self.pid });
        }
        let mut inner = self.ledger.inner.lock();
        let prior_fail_stop = inner.fail_stop;
        let resident_epoch = inner.slots[self.slot].owner_epoch;
        let resident = inner.slots[self.slot].state;
        match resident {
            InitialImageCleanupSlotStateV1::Entry(mut record)
                if resident_epoch == self.owner_epoch
                    && record.pid == self.pid
                    && record.policy_key.is_none()
                    && self.policy_key.is_none()
                    && record.lifecycle == InitialImageCleanupLifecycleV1::ReservedPrecommit
                    && record.acl_frontier == InitialImagePolicyFrontierV1::NotApplicable
                    && record.namespace_frontier == InitialImagePolicyFrontierV1::NotApplicable =>
            {
                record.policy_key = Some(policy_key);
                record.acl_frontier = InitialImagePolicyFrontierV1::PreparedDropQuarantine;
                record.namespace_frontier = InitialImagePolicyFrontierV1::PreparedDropQuarantine;
                inner.slots[self.slot].state = InitialImageCleanupSlotStateV1::Entry(record);
                self.policy_key = Some(policy_key);
                self.acl_owner = InitialImageOwnerLocationV1::Armed(
                    InitialImageAclCustodyV1::Prepared(prepared_acl),
                );
                self.namespace_owner = InitialImageOwnerLocationV1::Armed(
                    InitialImageNamespaceCustodyV1::Prepared(namespace_lease),
                );
                match prior_fail_stop {
                    Some(invariant) => {
                        Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant))
                    }
                    None => Ok(()),
                }
            }
            _ => {
                let invariant = prior_fail_stop.unwrap_or_else(|| {
                    stale_reservation_owner_v1(
                        self.slot,
                        self.pid,
                        self.owner_epoch,
                        resident_epoch,
                        resident,
                    )
                });
                inner.fail_stop(invariant);
                Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant))
            }
        }
    }

    pub(crate) fn attach_root_acl_exact(
        &mut self,
        prepared_acl: PreparedNamespaceAclOwner,
    ) -> Result<(), InitialImageCleanupErrorV1> {
        if !matches!(prepared_acl.scope(), NamespaceAclScopeV1::Root { .. })
            || self.policy_key.is_some()
            || !matches!(self.acl_owner, InitialImageOwnerLocationV1::NotApplicable)
            || !matches!(
                self.namespace_owner,
                InitialImageOwnerLocationV1::NotApplicable
            )
        {
            return Err(InitialImageCleanupErrorV1::InvalidPolicyKey { pid: self.pid });
        }
        let inner = self.ledger.inner.lock();
        let resident_epoch = inner.slots[self.slot].owner_epoch;
        let resident = inner.slots[self.slot].state;
        if inner.slots[self.slot]
            .binding_owner
            .as_ref()
            .is_some_and(|owner| owner.plan_digest() != prepared_acl.scope().plan_digest())
        {
            drop(inner);
            // Root scope was checked above. Its unpublished ACL has no
            // registry effect; close this linear no-op owner explicitly.
            assert!(matches!(
                prepared_acl.abort(),
                PreparedNamespaceAclTransitionAttemptV1::Aborted
            ));
            return Err(InitialImageCleanupErrorV1::InvalidPolicyKey { pid: self.pid });
        }
        if inner.fail_stop.is_some()
            || resident_epoch != self.owner_epoch
            || !matches!(
                resident,
                InitialImageCleanupSlotStateV1::Entry(record)
                    if record.pid == self.pid
                        && record.policy_key.is_none()
                        && record.lifecycle == InitialImageCleanupLifecycleV1::ReservedPrecommit
            )
        {
            return Err(InitialImageCleanupErrorV1::InvalidPolicyKey { pid: self.pid });
        }
        drop(inner);
        self.acl_owner =
            InitialImageOwnerLocationV1::Armed(InitialImageAclCustodyV1::Prepared(prepared_acl));
        Ok(())
    }

    pub(crate) fn validate_prepared_acl_exact(
        &self,
        expected_scope: NamespaceAclScopeV1,
    ) -> Result<(), libos_common::fs::NamespaceAclPublicationErrorV1> {
        match &self.acl_owner {
            InitialImageOwnerLocationV1::Armed(InitialImageAclCustodyV1::Prepared(owner)) => {
                owner.validate_prepared_exact(expected_scope)
            }
            InitialImageOwnerLocationV1::Armed(InitialImageAclCustodyV1::Cleanup(_))
            | InitialImageOwnerLocationV1::Ledger => {
                Err(libos_common::fs::NamespaceAclPublicationErrorV1::PublicationStateMismatch)
            }
            InitialImageOwnerLocationV1::NotApplicable => {
                Err(libos_common::fs::NamespaceAclPublicationErrorV1::MissingPublication)
            }
        }
    }

    pub(crate) fn validate_prepared_namespace_exact(
        &self,
        expected: NamespaceLeaseIdentityV1,
    ) -> Result<(), super::namespace_lease::NamespaceLeaseErrorV1> {
        match &self.namespace_owner {
            InitialImageOwnerLocationV1::Armed(InitialImageNamespaceCustodyV1::Prepared(owner)) => {
                owner.validate_reserved_exact(expected)
            }
            InitialImageOwnerLocationV1::Armed(InitialImageNamespaceCustodyV1::Cleanup(_))
            | InitialImageOwnerLocationV1::Ledger => {
                Err(super::namespace_lease::NamespaceLeaseErrorV1::WrongState)
            }
            InitialImageOwnerLocationV1::NotApplicable => {
                Err(super::namespace_lease::NamespaceLeaseErrorV1::WrongState)
            }
        }
    }

    pub(crate) fn publish_acl_exact_or_fail_stop(&mut self, expected_scope: NamespaceAclScopeV1) {
        let location = core::mem::replace(
            &mut self.acl_owner,
            InitialImageOwnerLocationV1::NotApplicable,
        );
        let prepared = match location {
            InitialImageOwnerLocationV1::Armed(InitialImageAclCustodyV1::Prepared(owner)) => owner,
            InitialImageOwnerLocationV1::Armed(InitialImageAclCustodyV1::Cleanup(owner)) => {
                self.acl_owner =
                    InitialImageOwnerLocationV1::Armed(InitialImageAclCustodyV1::Cleanup(owner));
                panic!("ACL cleanup custody was already published")
            }
            other => {
                self.acl_owner = other;
                panic!("prepared ACL custody missing at publish frontier")
            }
        };
        if prepared.scope() != expected_scope {
            self.acl_owner =
                InitialImageOwnerLocationV1::Armed(InitialImageAclCustodyV1::Prepared(prepared));
            panic!("prepared ACL scope diverged after prevalidation");
        }
        let cleanup = match prepared.publish() {
            PreparedNamespaceAclTransitionAttemptV1::Published(owner) => owner,
            PreparedNamespaceAclTransitionAttemptV1::Retained { owner, error } => {
                self.acl_owner =
                    InitialImageOwnerLocationV1::Armed(InitialImageAclCustodyV1::Prepared(owner));
                panic!("exact ACL publication failed after prevalidation: {error:?}")
            }
            PreparedNamespaceAclTransitionAttemptV1::Aborted
            | PreparedNamespaceAclTransitionAttemptV1::Quarantined(_) => {
                panic!("ACL publish returned the wrong terminal transition")
            }
        };
        self.acl_owner =
            InitialImageOwnerLocationV1::Armed(InitialImageAclCustodyV1::Cleanup(cleanup));
        if self.policy_key.is_some() {
            self.mark_acl_published_exact_or_fail_stop();
        }
    }

    pub(crate) fn publish_namespace_exact_or_fail_stop(
        &mut self,
        expected: NamespaceLeaseIdentityV1,
        pid: u32,
        plan_digest: [u8; 32],
    ) {
        let location = core::mem::replace(
            &mut self.namespace_owner,
            InitialImageOwnerLocationV1::NotApplicable,
        );
        let prepared = match location {
            InitialImageOwnerLocationV1::Armed(InitialImageNamespaceCustodyV1::Prepared(owner)) => {
                owner
            }
            other => {
                self.namespace_owner = other;
                panic!("prepared namespace custody missing at publish frontier")
            }
        };
        if prepared.identity() != expected {
            self.namespace_owner = InitialImageOwnerLocationV1::Armed(
                InitialImageNamespaceCustodyV1::Prepared(prepared),
            );
            panic!("prepared namespace identity diverged after prevalidation");
        }
        let cleanup = match prepared.publish(pid, plan_digest) {
            DynamicNamespacePublishAttemptV1::Published(owner) => owner,
            DynamicNamespacePublishAttemptV1::Retained { owner, error } => {
                self.namespace_owner = InitialImageOwnerLocationV1::Armed(
                    InitialImageNamespaceCustodyV1::Prepared(owner),
                );
                panic!("exact namespace publication failed after prevalidation: {error:?}")
            }
        };
        if cleanup.identity() != expected
            || cleanup.pid() != pid
            || cleanup.plan_digest() != plan_digest
        {
            self.namespace_owner = InitialImageOwnerLocationV1::Armed(
                InitialImageNamespaceCustodyV1::Cleanup(cleanup),
            );
            panic!("namespace cleanup owner diverged from exact publication")
        }
        self.namespace_owner =
            InitialImageOwnerLocationV1::Armed(InitialImageNamespaceCustodyV1::Cleanup(cleanup));
        self.mark_namespace_published_exact_or_fail_stop();
    }

    /// Consume an exact Kernel abort receipt. This is the only transition that
    /// may assert precommit target absence without observe/kill/reap. Policy
    /// owners remain independently accounted until their exact aborts succeed
    /// or the cleanup driver reclaims their actual registry states.
    pub(crate) fn confirm_target_absent_after_exact_abort(
        self,
        receipt: ioos::proc::InitialImageExactAbortReceiptV1,
    ) -> Result<
        (
            Option<InitialImageCleanupKnownAbsentReservationV1<'a>>,
            abi::proc::EnvAbortReceiptV1,
        ),
        InitialImageCleanupErrorV1,
    > {
        let actual_pid = receipt.pid();
        let diagnostic_receipt = *receipt.as_abi();
        self.confirm_target_absent_after_exact_abort_parts(actual_pid, diagnostic_receipt)
    }

    #[cfg(test)]
    fn confirm_target_absent_after_exact_abort_fixture(
        self,
        actual_pid: u32,
        diagnostic_receipt: abi::proc::EnvAbortReceiptV1,
    ) -> Result<
        (
            Option<InitialImageCleanupKnownAbsentReservationV1<'a>>,
            abi::proc::EnvAbortReceiptV1,
        ),
        InitialImageCleanupErrorV1,
    > {
        self.confirm_target_absent_after_exact_abort_parts(actual_pid, diagnostic_receipt)
    }

    fn confirm_target_absent_after_exact_abort_parts(
        mut self,
        actual_pid: u32,
        diagnostic_receipt: abi::proc::EnvAbortReceiptV1,
    ) -> Result<
        (
            Option<InitialImageCleanupKnownAbsentReservationV1<'a>>,
            abi::proc::EnvAbortReceiptV1,
        ),
        InitialImageCleanupErrorV1,
    > {
        if actual_pid != self.pid {
            return Err(InitialImageCleanupErrorV1::AbortReceiptIdentityMismatch {
                expected_pid: self.pid,
                actual_pid,
            });
        }
        if let Some(owner) = self.input_lifecycle_owner_exact(true).map_err(|_| {
            InitialImageCleanupErrorV1::LedgerFailStopped(
                InitialImageCleanupInvariantV1::InputLifecycleCustodyUnresolved {
                    slot: self.slot,
                    pid: self.pid,
                },
            )
        })? {
            if !owner.precommit_closed()
                || owner
                    .close_sources_with(crate::iommu_bootstrap::revoke_input_source)
                    .is_err()
            {
                let invariant = InitialImageCleanupInvariantV1::InputLifecycleCustodyUnresolved {
                    slot: self.slot,
                    pid: self.pid,
                };
                self.ledger.inner.lock().fail_stop(invariant);
                return Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant));
            }
        }
        self.quarantine_acl_owner_retained_or_fail_stop();
        let mut inner = self.ledger.inner.lock();
        let prior_fail_stop = inner.fail_stop;
        let resident_epoch = inner.slots[self.slot].owner_epoch;
        let resident = inner.slots[self.slot].state;
        match resident {
            InitialImageCleanupSlotStateV1::Entry(mut record)
                if resident_epoch == self.owner_epoch
                    && record.pid == self.pid
                    && record.policy_key == self.policy_key
                    && matches!(
                        record.lifecycle,
                        InitialImageCleanupLifecycleV1::ReservedPrecommit
                            | InitialImageCleanupLifecycleV1::PolicyBoundCommitPending
                    ) =>
            {
                if inner.slots[self.slot]
                    .input_lifecycle_owner
                    .as_ref()
                    .is_some_and(|owner| !owner.precommit_closed())
                {
                    let invariant =
                        InitialImageCleanupInvariantV1::InputLifecycleCustodyUnresolved {
                            slot: self.slot,
                            pid: self.pid,
                        };
                    inner.fail_stop(invariant);
                    return Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant));
                }
                if inner.slots[self.slot]
                    .endpoint_projection_owner
                    .as_ref()
                    .is_some_and(|owner| !owner.is_retired())
                {
                    let invariant =
                        InitialImageCleanupInvariantV1::EndpointProjectionCustodyUnresolved {
                            slot: self.slot,
                            pid: self.pid,
                        };
                    inner.fail_stop(invariant);
                    return Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant));
                }
                if inner.slots[self.slot]
                    .binding_owner
                    .as_ref()
                    .is_some_and(|owner| !owner.is_withdrawn())
                {
                    let invariant = InitialImageCleanupInvariantV1::BindingCustodyUnresolved {
                        slot: self.slot,
                        pid: self.pid,
                    };
                    inner.fail_stop(invariant);
                    return Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant));
                }
                record.target_teardown_evidence =
                    Some(InitialImageTargetTeardownEvidenceV1::PrecommitTargetAbsentKnown);
                self.active = false;
                if record.policy_key.is_none() {
                    let location = core::mem::replace(
                        &mut self.acl_owner,
                        InitialImageOwnerLocationV1::NotApplicable,
                    );
                    match location {
                        InitialImageOwnerLocationV1::Armed(custody) => {
                            let owner = match custody {
                                InitialImageAclCustodyV1::Cleanup(owner) => owner,
                                InitialImageAclCustodyV1::Prepared(_) => panic!(
                                    "root ACL remained Prepared after quarantine normalization"
                                ),
                            };
                            let scope = owner.scope();
                            if !matches!(
                                owner.reclaim_after_target_teardown_exact(scope),
                                NamespaceAclCleanupAttemptV1::Reclaimed(
                                    libos_common::fs::NamespaceAclPostTeardownReclaimDispositionV1::RootNoop
                                )
                            ) {
                                panic!("root ACL no-op cleanup custody diverged after exact abort");
                            }
                        }
                        InitialImageOwnerLocationV1::NotApplicable => {}
                        InitialImageOwnerLocationV1::Ledger => {
                            panic!("root ACL custody was not armed at exact abort")
                        }
                    }
                    inner.slots[self.slot].state = InitialImageCleanupSlotStateV1::Vacant;
                    drop(inner.slots[self.slot].binding_owner.take());
                    drop(inner.slots[self.slot].endpoint_projection_owner.take());
                    drop(inner.slots[self.slot].input_lifecycle_owner.take());
                    inner.len -= 1;
                    return match prior_fail_stop {
                        Some(invariant) => {
                            Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant))
                        }
                        None => Ok((None, diagnostic_receipt)),
                    };
                }
                record.lifecycle = InitialImageCleanupLifecycleV1::PolicyReclaimPending;
                record.retry.next_retry_ms = 0;
                inner.slots[self.slot].state = InitialImageCleanupSlotStateV1::Entry(record);
                self.move_acl_owner_to_slot_locked(&mut inner);
                self.move_namespace_owner_to_slot_locked(&mut inner);
                let known_absent = InitialImageCleanupKnownAbsentReservationV1 {
                    _ledger: self.ledger,
                };
                match prior_fail_stop {
                    Some(invariant) => {
                        drop(known_absent);
                        Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant))
                    }
                    None => Ok((Some(known_absent), diagnostic_receipt)),
                }
            }
            _ => {
                let invariant = prior_fail_stop.unwrap_or_else(|| {
                    stale_reservation_owner_v1(
                        self.slot,
                        self.pid,
                        self.owner_epoch,
                        resident_epoch,
                        resident,
                    )
                });
                inner.fail_stop(invariant);
                Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant))
            }
        }
    }

    fn mark_acl_published_exact(&mut self) -> Result<(), InitialImageCleanupErrorV1> {
        self.mark_policy_resource_published_exact(true)
    }

    /// Use after the already-prevalidated ACL registry transition inside an
    /// otherwise infallible binding callback.  Any internal ledger mismatch
    /// has already preserved the Published frontier and moved target custody
    /// to `TargetQuarantined` before this wrapper fail-stops the caller.
    fn mark_acl_published_exact_or_fail_stop(&mut self) {
        self.mark_acl_published_exact().unwrap_or_else(|error| {
            panic!("exact ACL publication ledger transition failed: {error:?}")
        });
    }

    pub(crate) fn mark_namespace_published_exact(
        &mut self,
    ) -> Result<(), InitialImageCleanupErrorV1> {
        self.mark_policy_resource_published_exact(false)
    }

    /// Infallible-callback counterpart to
    /// `mark_namespace_published_exact`. See the ACL wrapper above.
    pub(crate) fn mark_namespace_published_exact_or_fail_stop(&mut self) {
        self.mark_namespace_published_exact()
            .unwrap_or_else(|error| {
                panic!("exact namespace publication ledger transition failed: {error:?}")
            });
    }

    fn mark_policy_resource_published_exact(
        &mut self,
        acl: bool,
    ) -> Result<(), InitialImageCleanupErrorV1> {
        let mut inner = self.ledger.inner.lock();
        let prior_fail_stop = inner.fail_stop;
        let resident_epoch = inner.slots[self.slot].owner_epoch;
        let resident = inner.slots[self.slot].state;
        match resident {
            InitialImageCleanupSlotStateV1::Entry(mut record)
                if resident_epoch == self.owner_epoch
                    && record.pid == self.pid
                    && record.policy_key == self.policy_key
                    && record.policy_key.is_some() =>
            {
                let frontier = if acl {
                    &mut record.acl_frontier
                } else {
                    &mut record.namespace_frontier
                };
                let frontier_was_recordable = matches!(
                    *frontier,
                    InitialImagePolicyFrontierV1::PreparedDropQuarantine
                        | InitialImagePolicyFrontierV1::PublishedBound
                );

                // The caller invokes this only after the exact external
                // registry transition. Even when another ledger invariant is
                // already fail-stopped, record that irreversible fact before
                // returning so cleanup can never take the prepared-owner path
                // for an actually Published resource.
                *frontier = InitialImagePolicyFrontierV1::PublishedBound;

                let lifecycle_was_recordable = matches!(
                    record.lifecycle,
                    InitialImageCleanupLifecycleV1::ReservedPrecommit
                        | InitialImageCleanupLifecycleV1::PolicyBoundCommitPending
                );
                if prior_fail_stop.is_none() && frontier_was_recordable && lifecycle_was_recordable
                {
                    record.lifecycle = InitialImageCleanupLifecycleV1::PolicyBoundCommitPending;
                    inner.slots[self.slot].state = InitialImageCleanupSlotStateV1::Entry(record);
                    return Ok(());
                }

                // A post-bind error is no longer a recoverable precommit
                // abort. Preserve the exact mixed Prepared/Published frontier
                // and take unknown-target cleanup custody atomically before
                // publishing the fail-stop invariant.
                record.quarantine_target_preserving_policy(self.transition_started_ms);
                inner.slots[self.slot].state = InitialImageCleanupSlotStateV1::Entry(record);
                let invariant = prior_fail_stop.unwrap_or_else(|| {
                    stale_reservation_owner_v1(
                        self.slot,
                        self.pid,
                        self.owner_epoch,
                        resident_epoch,
                        resident,
                    )
                });
                inner.fail_stop(invariant);
                Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant))
            }
            _ => {
                let invariant = prior_fail_stop.unwrap_or_else(|| {
                    stale_reservation_owner_v1(
                        self.slot,
                        self.pid,
                        self.owner_epoch,
                        resident_epoch,
                        resident,
                    )
                });
                inner.fail_stop(invariant);
                Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant))
            }
        }
    }

    /// Record the Kernel commit while retaining kill-on-drop custody until an
    /// exact scheduler publication receipt is consumed by the caller.
    pub(crate) fn mark_kernel_committed_scheduler_pending(
        &mut self,
    ) -> Result<(), InitialImageCleanupErrorV1> {
        let mut inner = self.ledger.inner.lock();
        let prior_fail_stop = inner.fail_stop;
        let resident_epoch = inner.slots[self.slot].owner_epoch;
        let resident = inner.slots[self.slot].state;
        match resident {
            InitialImageCleanupSlotStateV1::Entry(mut record)
                if resident_epoch == self.owner_epoch
                    && record.pid == self.pid
                    && record.policy_key == self.policy_key =>
            {
                let exact_commit_frontier = match record.policy_key {
                    None => {
                        record.lifecycle == InitialImageCleanupLifecycleV1::ReservedPrecommit
                            && record.acl_frontier == InitialImagePolicyFrontierV1::NotApplicable
                            && record.namespace_frontier
                                == InitialImagePolicyFrontierV1::NotApplicable
                    }
                    Some(_) => {
                        record.lifecycle == InitialImageCleanupLifecycleV1::PolicyBoundCommitPending
                            && record.acl_frontier == InitialImagePolicyFrontierV1::PublishedBound
                            && record.namespace_frontier
                                == InitialImagePolicyFrontierV1::PublishedBound
                    }
                };
                if prior_fail_stop.is_none() && exact_commit_frontier {
                    record.lifecycle =
                        InitialImageCleanupLifecycleV1::KernelCommittedSchedulerPending;
                    inner.slots[self.slot].state = InitialImageCleanupSlotStateV1::Entry(record);
                    self.move_acl_owner_to_slot_locked(&mut inner);
                    self.move_namespace_owner_to_slot_locked(&mut inner);
                    return Ok(());
                }
                record.quarantine_target_preserving_policy(self.transition_started_ms);
                inner.slots[self.slot].state = InitialImageCleanupSlotStateV1::Entry(record);
                let invariant = prior_fail_stop.unwrap_or_else(|| {
                    stale_reservation_owner_v1(
                        self.slot,
                        self.pid,
                        self.owner_epoch,
                        resident_epoch,
                        resident,
                    )
                });
                inner.fail_stop(invariant);
                Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant))
            }
            _ => {
                let invariant = prior_fail_stop.unwrap_or_else(|| {
                    stale_reservation_owner_v1(
                        self.slot,
                        self.pid,
                        self.owner_epoch,
                        resident_epoch,
                        resident,
                    )
                });
                inner.fail_stop(invariant);
                Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant))
            }
        }
    }

    /// Called only after Bootstrap root policy validation/publication and
    /// immediately before its atomic Kernel commit. No dynamic policy lease
    /// or postcommit cleanup state can be converted into this one-shot state.
    pub(crate) fn begin_bootstrap_scheduler_publication_attempt(
        &mut self,
        delivery_epoch: u64,
    ) -> Result<(), InitialImageCleanupErrorV1> {
        if !self.active
            || self.pid == 0
            || (self.pid as usize) >= abi::proc::PID_RESERVED_SERVICE_BOUND_V1
            || delivery_epoch == 0
            || delivery_epoch > abi::proc::BOOTSTRAP_INITIAL_IMAGE_DELIVERY_EPOCH_MAX_V1
            || !matches!(
                &self.acl_owner,
                InitialImageOwnerLocationV1::Armed(InitialImageAclCustodyV1::Cleanup(_))
            )
            || !matches!(
                self.namespace_owner,
                InitialImageOwnerLocationV1::NotApplicable
            )
        {
            return Err(InitialImageCleanupErrorV1::InvalidSchedulerPublication {
                pid: self.pid,
                delivery_epoch,
            });
        }
        let mut inner = self.ledger.inner.lock();
        if let Some(invariant) = inner.fail_stop {
            return Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant));
        }
        let resident_epoch = inner.slots[self.slot].owner_epoch;
        let resident = inner.slots[self.slot].state;
        if let InitialImageCleanupSlotStateV1::Entry(mut record) = resident {
            if resident_epoch == self.owner_epoch
                && record.pid == self.pid
                && record.policy_key == self.policy_key
                && record.policy_key.is_none()
                && record.lifecycle == InitialImageCleanupLifecycleV1::ReservedPrecommit
                && record.structurally_valid()
                && inner.slots[self.slot].acl_owner.is_none()
                && inner.slots[self.slot].namespace_owner.is_none()
            {
                // Owner-transfer checks precede the sticky state. After the
                // state write, this method has no fallible or panicking work;
                // IOOS can disarm its precommit Drop immediately on return.
                self.move_acl_owner_to_slot_locked(&mut inner);
                record.lifecycle =
                    InitialImageCleanupLifecycleV1::SchedulerPublicationUnknown { delivery_epoch };
                inner.slots[self.slot].state = InitialImageCleanupSlotStateV1::Entry(record);
                return Ok(());
            }
        }
        Err(InitialImageCleanupErrorV1::InvalidSchedulerPublication {
            pid: self.pid,
            delivery_epoch,
        })
    }

    /// Resolve only the sticky Bootstrap attempt whose strict-zero Kernel
    /// publication witness was returned to its linear caller.
    pub(crate) fn publish_bootstrap_active(
        self,
        publication: ioos::proc::BootstrapInitialImageKernelPublicationV1,
        delivery_epoch: u64,
    ) -> Result<InitialImagePublishedCustodyReceiptV1, InitialImageCleanupErrorV1> {
        if !publication.matches_exact(self.pid, delivery_epoch) {
            return Err(InitialImageCleanupErrorV1::InvalidSchedulerPublication {
                pid: self.pid,
                delivery_epoch,
            });
        }
        self.publish_bootstrap_active_after_verified_return(delivery_epoch)
    }

    fn publish_bootstrap_active_after_verified_return(
        mut self,
        delivery_epoch: u64,
    ) -> Result<InitialImagePublishedCustodyReceiptV1, InitialImageCleanupErrorV1> {
        let mut inner = self.ledger.inner.lock();
        if let Some(invariant) = inner.fail_stop {
            return Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant));
        }
        let slot = &mut inner.slots[self.slot];
        if let InitialImageCleanupSlotStateV1::Entry(mut record) = slot.state {
            if self.active
                && slot.owner_epoch == self.owner_epoch
                && record.pid == self.pid
                && record.policy_key.is_none()
                && self.policy_key.is_none()
                && record.lifecycle
                    == (InitialImageCleanupLifecycleV1::SchedulerPublicationUnknown {
                        delivery_epoch,
                    })
                && record.structurally_valid()
                && matches!(slot.acl_owner, Some(InitialImageAclCustodyV1::Cleanup(_)))
                && slot.namespace_owner.is_none()
            {
                record.lifecycle = InitialImageCleanupLifecycleV1::PublishedActive;
                record.retry.next_retry_ms = self
                    .transition_started_ms
                    .saturating_add(PUBLISHED_ACTIVE_OBSERVE_BASE_MS_V1);
                slot.state = InitialImageCleanupSlotStateV1::Entry(record);
                self.active = false;
                return Ok(InitialImagePublishedCustodyReceiptV1 {
                    pid: self.pid,
                    policy_key: None,
                    publication_epoch: self.owner_epoch,
                });
            }
        }
        Err(InitialImageCleanupErrorV1::InvalidSchedulerPublication {
            pid: self.pid,
            delivery_epoch,
        })
    }

    /// Allocation-free publication after the namespace and ACL receipts have
    /// already been published and the exact scheduler receipt was validated.
    pub(crate) fn publish_active(
        mut self,
    ) -> Result<InitialImagePublishedCustodyReceiptV1, InitialImageCleanupErrorV1> {
        self.publish_active_retained()
    }

    pub(crate) fn publish_active_retained(
        &mut self,
    ) -> Result<InitialImagePublishedCustodyReceiptV1, InitialImageCleanupErrorV1> {
        let mut inner = self.ledger.inner.lock();
        let prior_fail_stop = inner.fail_stop;
        let resident_epoch = inner.slots[self.slot].owner_epoch;
        let resident = inner.slots[self.slot].state;
        match resident {
            InitialImageCleanupSlotStateV1::Entry(mut record)
                if resident_epoch == self.owner_epoch
                    && record.pid == self.pid
                    && record.policy_key == self.policy_key =>
            {
                let exact_commit_frontier = record.lifecycle
                    == InitialImageCleanupLifecycleV1::KernelCommittedSchedulerPending
                    && match record.policy_key {
                        None => {
                            record.acl_frontier == InitialImagePolicyFrontierV1::NotApplicable
                                && record.namespace_frontier
                                    == InitialImagePolicyFrontierV1::NotApplicable
                        }
                        Some(_) => {
                            record.acl_frontier == InitialImagePolicyFrontierV1::PublishedBound
                                && record.namespace_frontier
                                    == InitialImagePolicyFrontierV1::PublishedBound
                        }
                    };
                if prior_fail_stop.is_none() && exact_commit_frontier {
                    record.lifecycle = InitialImageCleanupLifecycleV1::PublishedActive;
                    record.retry.next_retry_ms = self
                        .transition_started_ms
                        .saturating_add(PUBLISHED_ACTIVE_OBSERVE_BASE_MS_V1);
                    inner.slots[self.slot].state = InitialImageCleanupSlotStateV1::Entry(record);
                    let receipt = InitialImagePublishedCustodyReceiptV1 {
                        pid: self.pid,
                        policy_key: self.policy_key,
                        publication_epoch: self.owner_epoch,
                    };
                    self.active = false;
                    return Ok(receipt);
                }

                // Kernel success may only be published from the exact policy
                // commit frontier. Any mismatch remains an unknown target,
                // with every already-bound resource preserved for the correct
                // teardown-only reclaim path.
                record.quarantine_target_preserving_policy(self.transition_started_ms);
                inner.slots[self.slot].state = InitialImageCleanupSlotStateV1::Entry(record);
                let invariant = prior_fail_stop.unwrap_or_else(|| {
                    stale_reservation_owner_v1(
                        self.slot,
                        self.pid,
                        self.owner_epoch,
                        resident_epoch,
                        resident,
                    )
                });
                inner.fail_stop(invariant);
                Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant))
            }
            _ => {
                let invariant = prior_fail_stop.unwrap_or_else(|| {
                    stale_reservation_owner_v1(
                        self.slot,
                        self.pid,
                        self.owner_epoch,
                        resident_epoch,
                        resident,
                    )
                });
                inner.fail_stop(invariant);
                Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant))
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn quarantine_unknown_outcome(
        mut self,
    ) -> Result<InitialImageCleanupInsertV1, InitialImageCleanupErrorV1> {
        let result = self.quarantine_reserved_exact();
        if result.is_ok() {
            self.active = false;
        }
        result.map(|()| InitialImageCleanupInsertV1::Transitioned)
    }

    fn quarantine_reserved_exact(&mut self) -> Result<(), InitialImageCleanupErrorV1> {
        self.quarantine_acl_owner_retained_or_fail_stop();
        let mut inner = self.ledger.inner.lock();
        let prior_fail_stop = inner.fail_stop;
        let resident_epoch = inner.slots[self.slot].owner_epoch;
        let resident = inner.slots[self.slot].state;
        match resident {
            InitialImageCleanupSlotStateV1::Entry(mut record)
                if resident_epoch == self.owner_epoch
                    && record.pid == self.pid
                    && record.policy_key == self.policy_key
                    && matches!(
                        record.lifecycle,
                        InitialImageCleanupLifecycleV1::ReservedPrecommit
                            | InitialImageCleanupLifecycleV1::PolicyBoundCommitPending
                            | InitialImageCleanupLifecycleV1::KernelCommittedSchedulerPending
                    ) =>
            {
                record.quarantine_target_preserving_policy(self.transition_started_ms);
                inner.slots[self.slot].state = InitialImageCleanupSlotStateV1::Entry(record);
                self.move_acl_owner_to_slot_locked(&mut inner);
                self.move_namespace_owner_to_slot_locked(&mut inner);
                match prior_fail_stop {
                    Some(invariant) => {
                        Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant))
                    }
                    None => Ok(()),
                }
            }
            InitialImageCleanupSlotStateV1::Entry(mut record)
                if resident_epoch == self.owner_epoch
                    && record.pid == self.pid
                    && record.policy_key == self.policy_key
                    && record.lifecycle == InitialImageCleanupLifecycleV1::PublishedActive =>
            {
                record.quarantine_target_preserving_policy(self.transition_started_ms);
                inner.slots[self.slot].state = InitialImageCleanupSlotStateV1::Entry(record);
                self.move_acl_owner_to_slot_locked(&mut inner);
                self.move_namespace_owner_to_slot_locked(&mut inner);
                let invariant = InitialImageCleanupInvariantV1::PublishedOwnerDropped {
                    slot: self.slot,
                    pid: self.pid,
                    owner_epoch: self.owner_epoch,
                };
                inner.fail_stop(invariant);
                Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant))
            }
            InitialImageCleanupSlotStateV1::Entry(record)
                if resident_epoch == self.owner_epoch
                    && record.pid == self.pid
                    && record.policy_key == self.policy_key
                    && matches!(
                        record.lifecycle,
                        InitialImageCleanupLifecycleV1::SchedulerPublicationUnknown { .. }
                    ) =>
            {
                self.move_acl_owner_to_slot_locked(&mut inner);
                self.move_namespace_owner_to_slot_locked(&mut inner);
                match prior_fail_stop {
                    Some(invariant) => {
                        Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant))
                    }
                    None => Ok(()),
                }
            }
            InitialImageCleanupSlotStateV1::Entry(record)
                if resident_epoch == self.owner_epoch
                    && record.pid == self.pid
                    && record.policy_key == self.policy_key
                    && record.lifecycle == InitialImageCleanupLifecycleV1::TargetQuarantined =>
            {
                self.move_acl_owner_to_slot_locked(&mut inner);
                self.move_namespace_owner_to_slot_locked(&mut inner);
                match prior_fail_stop {
                    Some(invariant) => {
                        Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant))
                    }
                    None => Ok(()),
                }
            }
            _ => {
                let invariant = prior_fail_stop.unwrap_or_else(|| {
                    stale_reservation_owner_v1(
                        self.slot,
                        self.pid,
                        self.owner_epoch,
                        resident_epoch,
                        resident,
                    )
                });
                inner.fail_stop(invariant);
                Err(InitialImageCleanupErrorV1::LedgerFailStopped(invariant))
            }
        }
    }
}

impl Drop for InitialImageCleanupArmedReservationV1<'_> {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let _ = self.quarantine_reserved_exact();
        self.active = false;
    }
}

/// Exact target-absence custody retained while libOS policy owners are
/// independently aborted or reclaimed. Drop deliberately leaves the ledger
/// entry pending; it never fabricates successful ACL/namespace cleanup.
pub(crate) struct InitialImageCleanupKnownAbsentReservationV1<'a> {
    _ledger: &'a InitialImageCleanupLedgerV1,
}

fn stale_reservation_owner_v1(
    slot: usize,
    pid: u32,
    owner_epoch: u64,
    resident_epoch: u64,
    resident: InitialImageCleanupSlotStateV1,
) -> InitialImageCleanupInvariantV1 {
    let resident_pid = match resident {
        InitialImageCleanupSlotStateV1::Vacant
        | InitialImageCleanupSlotStateV1::CapacityReserved => None,
        InitialImageCleanupSlotStateV1::Entry(record) => Some(record.pid),
        InitialImageCleanupSlotStateV1::Processing(marker) => Some(marker.record.pid),
    };
    InitialImageCleanupInvariantV1::StaleReservationOwner {
        slot,
        pid,
        owner_epoch,
        resident_pid,
        resident_epoch,
    }
}

struct InitialImageCleanupProcessingV1<'a> {
    ledger: &'a InitialImageCleanupLedgerV1,
    slot: usize,
    custody_epoch: u64,
    record: InitialImageCleanupRecordV1,
    acl_owner: Option<InitialImageAclCustodyV1>,
    namespace_owner: Option<InitialImageNamespaceCustodyV1>,
    // The slot retains the primary owner even if this processing turn unwinds.
    binding_owner: Option<Arc<IommuBindingCleanupCustodyV2>>,
    endpoint_projection_owner: Option<Arc<EndpointProjectionOwner>>,
    input_lifecycle_owner: Option<Arc<InputLifecycleOwner>>,
    active: bool,
}

fn restore_processing_owners_locked_v1(
    processing: &mut InitialImageCleanupProcessingV1<'_>,
    inner: &mut InitialImageCleanupInnerV1,
) {
    if let Some(owner) = processing.acl_owner.take() {
        let resident = &mut inner.slots[processing.slot].acl_owner;
        if resident.is_some() {
            processing.acl_owner = Some(owner);
            panic!("processing ACL custody collided with an occupied ledger owner slot");
        }
        *resident = Some(owner);
    }
    if let Some(owner) = processing.namespace_owner.take() {
        let resident = &mut inner.slots[processing.slot].namespace_owner;
        if resident.is_some() {
            processing.namespace_owner = Some(owner);
            panic!("processing namespace custody collided with an occupied ledger owner slot");
        }
        *resident = Some(owner);
    }
}

impl InitialImageCleanupProcessingV1<'_> {
    fn persist_record(
        &mut self,
        record: InitialImageCleanupRecordV1,
    ) -> Result<(), InitialImageCleanupInvariantV1> {
        let mut inner = self.ledger.inner.lock();
        let resident = inner.slots[self.slot].state;
        match resident {
            InitialImageCleanupSlotStateV1::Processing(marker)
                if marker.custody_epoch == self.custody_epoch
                    && marker.record.pid == self.record.pid =>
            {
                inner.slots[self.slot].state =
                    InitialImageCleanupSlotStateV1::Processing(InitialImageProcessingMarkerV1 {
                        custody_epoch: self.custody_epoch,
                        record,
                    });
                self.record = record;
                Ok(())
            }
            _ => {
                let (resident_pid, resident_custody_epoch) = match resident {
                    InitialImageCleanupSlotStateV1::Vacant
                    | InitialImageCleanupSlotStateV1::CapacityReserved => (None, None),
                    InitialImageCleanupSlotStateV1::Entry(record) => (Some(record.pid), None),
                    InitialImageCleanupSlotStateV1::Processing(marker) => {
                        (Some(marker.record.pid), Some(marker.custody_epoch))
                    }
                };
                Err(InitialImageCleanupInvariantV1::StaleProcessingRejoin {
                    slot: self.slot,
                    expected_pid: self.record.pid,
                    expected_custody_epoch: self.custody_epoch,
                    resident_pid,
                    resident_custody_epoch,
                })
            }
        }
    }
}

impl Drop for InitialImageCleanupProcessingV1<'_> {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let mut inner = self.ledger.inner.lock();
        if matches!(
            inner.slots[self.slot].state,
            InitialImageCleanupSlotStateV1::Processing(marker)
                if marker.custody_epoch == self.custody_epoch
                    && marker.record.pid == self.record.pid
        ) {
            inner.slots[self.slot].state = InitialImageCleanupSlotStateV1::Entry(self.record);
            restore_processing_owners_locked_v1(self, &mut inner);
            return;
        }
        let resident = inner.slots[self.slot].state;
        let (resident_pid, resident_custody_epoch) = match resident {
            InitialImageCleanupSlotStateV1::Vacant
            | InitialImageCleanupSlotStateV1::CapacityReserved => (None, None),
            InitialImageCleanupSlotStateV1::Entry(record) => (Some(record.pid), None),
            InitialImageCleanupSlotStateV1::Processing(marker) => {
                (Some(marker.record.pid), Some(marker.custody_epoch))
            }
        };
        let invariant = InitialImageCleanupInvariantV1::StaleProcessingRejoin {
            slot: self.slot,
            expected_pid: self.record.pid,
            expected_custody_epoch: self.custody_epoch,
            resident_pid,
            resident_custody_epoch,
        };
        inner.fail_stop(invariant);
    }
}

fn execute_processing_v1(
    processing: &mut InitialImageCleanupProcessingV1<'_>,
    hooks: &mut impl InitialImageCleanupHooksV1,
    receiver_resolved: impl FnOnce(u32) -> bool,
) -> InitialImageProcessingOutcomeV1 {
    let mut record = processing.record;
    let receiver_unresolved = !receiver_resolved(record.pid);
    if record.lifecycle != InitialImageCleanupLifecycleV1::PublishedActive && receiver_unresolved {
        return InitialImageProcessingOutcomeV1::FailStop(
            InitialImageCleanupInvariantV1::InputReceiverCustodyUnresolved {
                slot: processing.slot,
                pid: record.pid,
            },
        );
    }
    if record.lifecycle != InitialImageCleanupLifecycleV1::PublishedActive
        && processing
            .input_lifecycle_owner
            .as_ref()
            .is_some_and(|owner| !owner.target_retirement_resolved())
    {
        return InitialImageProcessingOutcomeV1::FailStop(
            InitialImageCleanupInvariantV1::InputLifecycleCustodyUnresolved {
                slot: processing.slot,
                pid: record.pid,
            },
        );
    }
    if record.lifecycle != InitialImageCleanupLifecycleV1::PublishedActive
        && processing
            .endpoint_projection_owner
            .as_ref()
            .is_some_and(|owner| !owner.is_retired())
    {
        return InitialImageProcessingOutcomeV1::FailStop(
            InitialImageCleanupInvariantV1::EndpointProjectionCustodyUnresolved {
                slot: processing.slot,
                pid: record.pid,
            },
        );
    }
    if !record.structurally_valid() {
        return InitialImageProcessingOutcomeV1::FailStop(
            InitialImageCleanupInvariantV1::InvalidPendingRecord {
                slot: processing.slot,
                pid: record.pid,
            },
        );
    }

    if record.lifecycle != InitialImageCleanupLifecycleV1::PublishedActive {
        if let Some(outcome) = withdraw_processing_bindings_v2(processing, hooks) {
            return outcome;
        }
    }

    if record.lifecycle == InitialImageCleanupLifecycleV1::AbortReceiptAckedPolicyFree {
        if let Err(invariant) = reclaim_root_acl_noop_after_target_teardown_v1(processing) {
            return InitialImageProcessingOutcomeV1::FailStop(invariant);
        }
        return archive_record_with_input_sources_v1(record, processing);
    }

    if record.lifecycle == InitialImageCleanupLifecycleV1::AbortReceiptReplayPending {
        let selector = record
            .abort_replay_selector
            .expect("structurally valid replay selector");
        match hooks.replay_abort_receipt_nonblocking(selector) {
            InitialImageAbortReceiptReplayV1::Pending => {
                return InitialImageProcessingOutcomeV1::Retry {
                    record,
                    reason: InitialImageCleanupRetryReasonV1::AbortReceiptReplayPending,
                };
            }
            InitialImageAbortReceiptReplayV1::FatalIdentityOrReceiptFailure { code } => {
                return InitialImageProcessingOutcomeV1::FailStop(
                    InitialImageCleanupInvariantV1::AbortReceiptReplayFatal {
                        slot: processing.slot,
                        pid: record.pid,
                        code,
                    },
                );
            }
            InitialImageAbortReceiptReplayV1::Complete => {
                // 624 has copied and ACKed the exact retained receipt. Only
                // now may the selector and Kernel PID-slot fence disappear.
                record.abort_replay_selector = None;
                record.target_teardown_evidence =
                    Some(InitialImageTargetTeardownEvidenceV1::PrecommitTargetAbsentKnown);
                if record.policy_key.is_some() {
                    record.lifecycle = InitialImageCleanupLifecycleV1::PolicyReclaimPending;
                    if let Err(invariant) = processing.persist_record(record) {
                        return InitialImageProcessingOutcomeV1::FailStop(invariant);
                    }
                } else {
                    record.lifecycle = InitialImageCleanupLifecycleV1::AbortReceiptAckedPolicyFree;
                    if let Err(invariant) = processing.persist_record(record) {
                        return InitialImageProcessingOutcomeV1::FailStop(invariant);
                    }
                    if let Err(invariant) =
                        reclaim_root_acl_noop_after_target_teardown_v1(processing)
                    {
                        return InitialImageProcessingOutcomeV1::FailStop(invariant);
                    }
                    return archive_record_with_input_sources_v1(record, processing);
                }
            }
        }
    }

    if record.lifecycle == InitialImageCleanupLifecycleV1::PublishedActive {
        let input_unresolved = receiver_unresolved
            || processing
                .input_lifecycle_owner
                .as_ref()
                .is_some_and(|owner| !owner.target_retirement_resolved())
            || processing
                .endpoint_projection_owner
                .as_ref()
                .is_some_and(|owner| !owner.is_retired());
        if input_unresolved {
            match hooks.observe_target_nonblocking(record.pid) {
                InitialImageTargetObservationV1::Live => {
                    return InitialImageProcessingOutcomeV1::Retry {
                        record,
                        reason: InitialImageCleanupRetryReasonV1::PublishedTargetStillLive,
                    };
                }
                InitialImageTargetObservationV1::Pending => {
                    return InitialImageProcessingOutcomeV1::Retry {
                        record,
                        reason: InitialImageCleanupRetryReasonV1::PublishedTargetObservationPending,
                    };
                }
                _ => {
                    return InitialImageProcessingOutcomeV1::FailStop(if receiver_unresolved {
                        InitialImageCleanupInvariantV1::InputReceiverCustodyUnresolved {
                            slot: processing.slot,
                            pid: record.pid,
                        }
                    } else {
                        InitialImageCleanupInvariantV1::InputLifecycleCustodyUnresolved {
                            slot: processing.slot,
                            pid: record.pid,
                        }
                    });
                }
            }
        }
        let evidence = match hooks.observe_target_nonblocking(record.pid) {
            InitialImageTargetObservationV1::Terminal => {
                if let Some(outcome) = withdraw_processing_bindings_v2(processing, hooks) {
                    return outcome;
                }
                match reap_observed_terminal_v1(
                    record.pid,
                    hooks,
                    InitialImageCompletionReadV1::ObservePublished,
                ) {
                    Ok(evidence) => evidence,
                    Err(reason) => {
                        return InitialImageProcessingOutcomeV1::Retry { record, reason };
                    }
                }
            }
            #[cfg(test)]
            InitialImageTargetObservationV1::NotFound => {
                InitialImageTargetTeardownEvidenceV1::ObserveNotFound
            }
            InitialImageTargetObservationV1::Live => {
                return InitialImageProcessingOutcomeV1::Retry {
                    record,
                    reason: InitialImageCleanupRetryReasonV1::PublishedTargetStillLive,
                };
            }
            InitialImageTargetObservationV1::Pending => {
                return InitialImageProcessingOutcomeV1::Retry {
                    record,
                    reason: InitialImageCleanupRetryReasonV1::PublishedTargetObservationPending,
                };
            }
            #[cfg(test)]
            InitialImageTargetObservationV1::RetryableFailure { code } => {
                return InitialImageProcessingOutcomeV1::Retry {
                    record,
                    reason: InitialImageCleanupRetryReasonV1::TargetObservationFailed { code },
                };
            }
        };
        record.target_teardown_evidence = Some(evidence);
        if record.policy_key.is_some() {
            record.lifecycle = InitialImageCleanupLifecycleV1::PolicyReclaimPending;
        } else {
            if let Err(invariant) = processing.persist_record(record) {
                return InitialImageProcessingOutcomeV1::FailStop(invariant);
            }
            if let Err(invariant) = reclaim_root_acl_noop_after_target_teardown_v1(processing) {
                return InitialImageProcessingOutcomeV1::FailStop(invariant);
            }
            return archive_record_with_input_sources_v1(record, processing);
        }
        if let Err(invariant) = processing.persist_record(record) {
            return InitialImageProcessingOutcomeV1::FailStop(invariant);
        }
    }

    if record.lifecycle == InitialImageCleanupLifecycleV1::TargetTeardownPending {
        match establish_target_teardown_v1(record.pid, hooks) {
            Ok(evidence) => {
                record.target_teardown_evidence = Some(evidence);
                if record.policy_key.is_some() {
                    record.lifecycle = InitialImageCleanupLifecycleV1::PolicyReclaimPending;
                } else {
                    if let Err(invariant) = processing.persist_record(record) {
                        return InitialImageProcessingOutcomeV1::FailStop(invariant);
                    }
                    if let Err(invariant) =
                        reclaim_root_acl_noop_after_target_teardown_v1(processing)
                    {
                        return InitialImageProcessingOutcomeV1::FailStop(invariant);
                    }
                    return archive_record_with_input_sources_v1(record, processing);
                }
                if let Err(invariant) = processing.persist_record(record) {
                    return InitialImageProcessingOutcomeV1::FailStop(invariant);
                }
            }
            Err(reason) => {
                return InitialImageProcessingOutcomeV1::Retry { record, reason };
            }
        }
    }

    if record.lifecycle != InitialImageCleanupLifecycleV1::PolicyReclaimPending
        || record.target_teardown_evidence.is_none()
        || record.policy_key.is_none()
    {
        return InitialImageProcessingOutcomeV1::FailStop(
            InitialImageCleanupInvariantV1::InvalidPendingRecord {
                slot: processing.slot,
                pid: record.pid,
            },
        );
    }

    let key = record.policy_key.expect("checked exact policy key");
    let mut retry_reason = None;
    if !record.acl_frontier.cleanup_complete() {
        if !matches!(
            record.acl_frontier,
            InitialImagePolicyFrontierV1::PreparedDropQuarantine
                | InitialImagePolicyFrontierV1::PublishedBound
        ) {
            return InitialImageProcessingOutcomeV1::FailStop(
                InitialImageCleanupInvariantV1::InvalidPendingRecord {
                    slot: processing.slot,
                    pid: record.pid,
                },
            );
        }
        match hooks.acl_reclaim_readiness_nonblocking(key) {
            #[cfg(test)]
            InitialImagePolicyReclaimV1::Pending => {
                retry_reason = Some(InitialImageCleanupRetryReasonV1::AclReclaimPending);
            }
            InitialImagePolicyReclaimV1::RetryableFailure { code } => {
                retry_reason = Some(InitialImageCleanupRetryReasonV1::AclReclaimFailed { code });
            }
            InitialImagePolicyReclaimV1::Complete => {
                let Some(custody) = processing.acl_owner.take() else {
                    return invalid_processing_record_v1(processing.slot, record.pid);
                };
                let reclaim_result =
                    reclaim_acl_custody_exact_v1(custody, key, record.acl_frontier);
                match reclaim_result {
                    InitialImageAclCustodyReclaimAttemptV1::Complete => {
                        record.acl_frontier = InitialImagePolicyFrontierV1::Reclaimed;
                        if let Err(invariant) = processing.persist_record(record) {
                            return InitialImageProcessingOutcomeV1::FailStop(invariant);
                        }
                    }
                    InitialImageAclCustodyReclaimAttemptV1::Retained { owner, code } => {
                        processing.acl_owner = Some(owner);
                        retry_reason =
                            Some(InitialImageCleanupRetryReasonV1::AclReclaimFailed { code });
                    }
                    InitialImageAclCustodyReclaimAttemptV1::InvalidOwner(owner) => {
                        processing.acl_owner = Some(owner);
                        return invalid_processing_record_v1(processing.slot, record.pid);
                    }
                }
            }
        }
    }
    // The namespace identity is the allocation key for its ACL entry. Keep
    // the namespace owner resident until ACL removal is durably complete so a
    // concurrent reservation can never reuse the key while stale policy
    // remains installed.
    if record.acl_frontier.cleanup_complete() && !record.namespace_frontier.cleanup_complete() {
        if !matches!(
            record.namespace_frontier,
            InitialImagePolicyFrontierV1::PreparedDropQuarantine
                | InitialImagePolicyFrontierV1::PublishedBound
        ) {
            return invalid_processing_record_v1(processing.slot, record.pid);
        }
        match hooks.namespace_reclaim_readiness_nonblocking(key, record.namespace_frontier) {
            #[cfg(test)]
            InitialImagePolicyReclaimV1::Pending => {
                retry_reason = Some(InitialImageCleanupRetryReasonV1::NamespaceReclaimPending);
            }
            InitialImagePolicyReclaimV1::RetryableFailure { code } => {
                retry_reason =
                    Some(InitialImageCleanupRetryReasonV1::NamespaceReclaimFailed { code });
            }
            InitialImagePolicyReclaimV1::Complete => {
                let Some(custody) = processing.namespace_owner.take() else {
                    return invalid_processing_record_v1(processing.slot, record.pid);
                };
                match reclaim_namespace_custody_exact_v1(custody, key, record.namespace_frontier) {
                    InitialImageNamespaceCustodyReclaimAttemptV1::Complete => {
                        record.namespace_frontier = InitialImagePolicyFrontierV1::Reclaimed;
                        if let Err(invariant) = processing.persist_record(record) {
                            return InitialImageProcessingOutcomeV1::FailStop(invariant);
                        }
                    }
                    InitialImageNamespaceCustodyReclaimAttemptV1::Retained { owner, code } => {
                        processing.namespace_owner = Some(owner);
                        retry_reason =
                            Some(InitialImageCleanupRetryReasonV1::NamespaceReclaimFailed { code });
                    }
                    InitialImageNamespaceCustodyReclaimAttemptV1::InvalidOwner(owner) => {
                        processing.namespace_owner = Some(owner);
                        return invalid_processing_record_v1(processing.slot, record.pid);
                    }
                }
            }
        }
    }
    if record.acl_frontier.cleanup_complete() && record.namespace_frontier.cleanup_complete() {
        archive_record_with_input_sources_v1(record, processing)
    } else {
        InitialImageProcessingOutcomeV1::Retry {
            record,
            reason: retry_reason
                .unwrap_or(InitialImageCleanupRetryReasonV1::NamespaceReclaimPending),
        }
    }
}

fn withdraw_processing_bindings_v2(
    processing: &InitialImageCleanupProcessingV1<'_>,
    hooks: &mut impl InitialImageCleanupHooksV1,
) -> Option<InitialImageProcessingOutcomeV1> {
    let owner = processing.binding_owner.as_ref()?;
    match owner.withdraw_all_with(|request| hooks.withdraw_binding_nonblocking(request)) {
        Ok(()) => None,
        Err(BindingCustodyErrorV2::Rejected(code)) if code == -abi::errno::EBUSY as i64 => {
            Some(InitialImageProcessingOutcomeV1::Retry {
                record: processing.record,
                reason: InitialImageCleanupRetryReasonV1::BindingWithdrawalBusy,
            })
        }
        Err(_) => Some(InitialImageProcessingOutcomeV1::FailStop(
            InitialImageCleanupInvariantV1::BindingCustodyUnresolved {
                slot: processing.slot,
                pid: processing.record.pid,
            },
        )),
    }
}

fn map_binding_custody_error_v2(error: BindingCustodyErrorV2) -> libos_common::Error {
    match error {
        BindingCustodyErrorV2::Rejected(code) if code == -abi::errno::EBUSY as i64 => {
            libos_common::Error::WouldBlock
        }
        BindingCustodyErrorV2::UnknownOutcome | BindingCustodyErrorV2::InFlight => {
            libos_common::Error::IOError
        }
        _ => libos_common::Error::PermissionDenied,
    }
}

enum InitialImageAclCustodyReclaimAttemptV1 {
    Complete,
    Retained {
        owner: InitialImageAclCustodyV1,
        code: u32,
    },
    InvalidOwner(InitialImageAclCustodyV1),
}

fn reclaim_acl_custody_exact_v1(
    custody: InitialImageAclCustodyV1,
    key: InitialImagePolicyCleanupKeyV1,
    frontier: InitialImagePolicyFrontierV1,
) -> InitialImageAclCustodyReclaimAttemptV1 {
    let scope = NamespaceAclScopeV1::dynamic(
        abi::namespace::NamespaceId::new(key.namespace_id),
        key.generation,
        abi::proof::Digest256::from_bytes(key.plan_digest),
    );
    match custody {
        InitialImageAclCustodyV1::Prepared(owner) => {
            if frontier != InitialImagePolicyFrontierV1::PreparedDropQuarantine
                || owner.scope() != scope
            {
                return InitialImageAclCustodyReclaimAttemptV1::InvalidOwner(
                    InitialImageAclCustodyV1::Prepared(owner),
                );
            }
            match owner.abort() {
                PreparedNamespaceAclTransitionAttemptV1::Aborted => {
                    InitialImageAclCustodyReclaimAttemptV1::Complete
                }
                PreparedNamespaceAclTransitionAttemptV1::Retained { owner, error } => {
                    InitialImageAclCustodyReclaimAttemptV1::Retained {
                        owner: InitialImageAclCustodyV1::Prepared(owner),
                        code: 0x100u32.saturating_add(error as u32),
                    }
                }
                PreparedNamespaceAclTransitionAttemptV1::Published(owner)
                | PreparedNamespaceAclTransitionAttemptV1::Quarantined(owner) => {
                    InitialImageAclCustodyReclaimAttemptV1::InvalidOwner(
                        InitialImageAclCustodyV1::Cleanup(owner),
                    )
                }
            }
        }
        InitialImageAclCustodyV1::Cleanup(owner) => {
            if !matches!(
                frontier,
                InitialImagePolicyFrontierV1::PreparedDropQuarantine
                    | InitialImagePolicyFrontierV1::PublishedBound
            ) || owner.scope() != scope
            {
                return InitialImageAclCustodyReclaimAttemptV1::InvalidOwner(
                    InitialImageAclCustodyV1::Cleanup(owner),
                );
            }
            match owner.reclaim_after_target_teardown_exact(scope) {
                NamespaceAclCleanupAttemptV1::Reclaimed(_) => {
                    InitialImageAclCustodyReclaimAttemptV1::Complete
                }
                NamespaceAclCleanupAttemptV1::Retained { owner, error } => {
                    InitialImageAclCustodyReclaimAttemptV1::Retained {
                        owner: InitialImageAclCustodyV1::Cleanup(owner),
                        code: 0x100u32.saturating_add(error as u32),
                    }
                }
            }
        }
    }
}

enum InitialImageNamespaceCustodyReclaimAttemptV1 {
    Complete,
    Retained {
        owner: InitialImageNamespaceCustodyV1,
        code: u32,
    },
    InvalidOwner(InitialImageNamespaceCustodyV1),
}

fn reclaim_namespace_custody_exact_v1(
    custody: InitialImageNamespaceCustodyV1,
    key: InitialImagePolicyCleanupKeyV1,
    frontier: InitialImagePolicyFrontierV1,
) -> InitialImageNamespaceCustodyReclaimAttemptV1 {
    let expected = NamespaceLeaseIdentityV1 {
        namespace_id: key.namespace_id,
        generation: key.generation,
    };
    match custody {
        InitialImageNamespaceCustodyV1::Prepared(owner) => {
            if frontier != InitialImagePolicyFrontierV1::PreparedDropQuarantine
                || owner.identity() != expected
            {
                return InitialImageNamespaceCustodyReclaimAttemptV1::InvalidOwner(
                    InitialImageNamespaceCustodyV1::Prepared(owner),
                );
            }
            match owner.abort_precommit() {
                DynamicNamespaceAbortAttemptV1::Aborted => {
                    InitialImageNamespaceCustodyReclaimAttemptV1::Complete
                }
                DynamicNamespaceAbortAttemptV1::Retained { owner, error } => {
                    InitialImageNamespaceCustodyReclaimAttemptV1::Retained {
                        owner: InitialImageNamespaceCustodyV1::Prepared(owner),
                        code: 0x200u32.saturating_add(error as u32),
                    }
                }
            }
        }
        InitialImageNamespaceCustodyV1::Cleanup(owner) => {
            if frontier != InitialImagePolicyFrontierV1::PublishedBound
                || owner.identity() != expected
                || owner.pid() != key.pid
                || owner.plan_digest() != key.plan_digest
            {
                return InitialImageNamespaceCustodyReclaimAttemptV1::InvalidOwner(
                    InitialImageNamespaceCustodyV1::Cleanup(owner),
                );
            }
            match owner.reclaim_after_target_teardown_exact(expected, key.pid, key.plan_digest) {
                DynamicNamespaceCleanupAttemptV1::Reclaimed(_) => {
                    InitialImageNamespaceCustodyReclaimAttemptV1::Complete
                }
                DynamicNamespaceCleanupAttemptV1::Retained { owner, error } => {
                    InitialImageNamespaceCustodyReclaimAttemptV1::Retained {
                        owner: InitialImageNamespaceCustodyV1::Cleanup(owner),
                        code: 0x200u32.saturating_add(error as u32),
                    }
                }
            }
        }
    }
}

fn invalid_processing_record_v1(slot: usize, pid: u32) -> InitialImageProcessingOutcomeV1 {
    InitialImageProcessingOutcomeV1::FailStop(
        InitialImageCleanupInvariantV1::InvalidPendingRecord { slot, pid },
    )
}

fn reclaim_root_acl_noop_after_target_teardown_v1(
    processing: &mut InitialImageCleanupProcessingV1<'_>,
) -> Result<(), InitialImageCleanupInvariantV1> {
    let Some(custody) = processing.acl_owner.take() else {
        return Ok(());
    };
    match custody {
        InitialImageAclCustodyV1::Prepared(owner) => {
            if !matches!(owner.scope(), NamespaceAclScopeV1::Root { .. }) {
                processing.acl_owner = Some(InitialImageAclCustodyV1::Prepared(owner));
                return Err(InitialImageCleanupInvariantV1::InvalidPendingRecord {
                    slot: processing.slot,
                    pid: processing.record.pid,
                });
            }
            match owner.abort() {
                PreparedNamespaceAclTransitionAttemptV1::Aborted => Ok(()),
                PreparedNamespaceAclTransitionAttemptV1::Retained { owner, .. } => {
                    processing.acl_owner = Some(InitialImageAclCustodyV1::Prepared(owner));
                    Err(InitialImageCleanupInvariantV1::InvalidPendingRecord {
                        slot: processing.slot,
                        pid: processing.record.pid,
                    })
                }
                PreparedNamespaceAclTransitionAttemptV1::Published(owner)
                | PreparedNamespaceAclTransitionAttemptV1::Quarantined(owner) => {
                    processing.acl_owner = Some(InitialImageAclCustodyV1::Cleanup(owner));
                    Err(InitialImageCleanupInvariantV1::InvalidPendingRecord {
                        slot: processing.slot,
                        pid: processing.record.pid,
                    })
                }
            }
        }
        InitialImageAclCustodyV1::Cleanup(owner) => {
            let scope = owner.scope();
            if !matches!(scope, NamespaceAclScopeV1::Root { .. }) {
                processing.acl_owner = Some(InitialImageAclCustodyV1::Cleanup(owner));
                return Err(InitialImageCleanupInvariantV1::InvalidPendingRecord {
                    slot: processing.slot,
                    pid: processing.record.pid,
                });
            }
            match owner.reclaim_after_target_teardown_exact(scope) {
                NamespaceAclCleanupAttemptV1::Reclaimed(
                    libos_common::fs::NamespaceAclPostTeardownReclaimDispositionV1::RootNoop,
                ) => Ok(()),
                NamespaceAclCleanupAttemptV1::Reclaimed(_) => {
                    Err(InitialImageCleanupInvariantV1::InvalidPendingRecord {
                        slot: processing.slot,
                        pid: processing.record.pid,
                    })
                }
                NamespaceAclCleanupAttemptV1::Retained { owner, .. } => {
                    processing.acl_owner = Some(InitialImageAclCustodyV1::Cleanup(owner));
                    Err(InitialImageCleanupInvariantV1::InvalidPendingRecord {
                        slot: processing.slot,
                        pid: processing.record.pid,
                    })
                }
            }
        }
    }
}

fn establish_target_teardown_v1(
    pid: u32,
    hooks: &mut impl InitialImageCleanupHooksV1,
) -> Result<InitialImageTargetTeardownEvidenceV1, InitialImageCleanupRetryReasonV1> {
    match hooks.observe_target_nonblocking(pid) {
        InitialImageTargetObservationV1::Terminal => {
            reap_observed_terminal_v1(pid, hooks, InitialImageCompletionReadV1::ConsumeOwned)
        }
        #[cfg(test)]
        InitialImageTargetObservationV1::NotFound => {
            Ok(InitialImageTargetTeardownEvidenceV1::ObserveNotFound)
        }
        InitialImageTargetObservationV1::Pending => {
            Err(InitialImageCleanupRetryReasonV1::TargetObservationPending)
        }
        #[cfg(test)]
        InitialImageTargetObservationV1::RetryableFailure { code } => {
            Err(InitialImageCleanupRetryReasonV1::TargetObservationFailed { code })
        }
        InitialImageTargetObservationV1::Live => match hooks.request_kill_nonblocking(pid) {
            InitialImageTargetOperationV1::NotFound => {
                reap_observed_terminal_v1(pid, hooks, InitialImageCompletionReadV1::ConsumeOwned)
            }
            InitialImageTargetOperationV1::Pending => {
                Err(InitialImageCleanupRetryReasonV1::TargetKillPending)
            }
            InitialImageTargetOperationV1::RetryableFailure { code } => {
                Err(InitialImageCleanupRetryReasonV1::TargetKillFailed { code })
            }
            InitialImageTargetOperationV1::Complete => match hooks
                .read_target_completion_nonblocking(pid, InitialImageCompletionReadV1::ConsumeOwned)
            {
                InitialImageTargetReapV1::Terminal => {
                    Ok(InitialImageTargetTeardownEvidenceV1::CompletionTerminal)
                }
                InitialImageTargetReapV1::NotFound => {
                    Ok(InitialImageTargetTeardownEvidenceV1::CompletionNotFound)
                }
                InitialImageTargetReapV1::Pending => {
                    Err(InitialImageCleanupRetryReasonV1::TargetReapPending)
                }
                InitialImageTargetReapV1::RetryableFailure { code } => {
                    Err(InitialImageCleanupRetryReasonV1::TargetReapFailed { code })
                }
            },
        },
    }
}

fn reap_observed_terminal_v1(
    pid: u32,
    hooks: &mut impl InitialImageCleanupHooksV1,
    mode: InitialImageCompletionReadV1,
) -> Result<InitialImageTargetTeardownEvidenceV1, InitialImageCleanupRetryReasonV1> {
    match hooks.read_target_completion_nonblocking(pid, mode) {
        InitialImageTargetReapV1::Terminal => {
            Ok(InitialImageTargetTeardownEvidenceV1::CompletionTerminal)
        }
        InitialImageTargetReapV1::NotFound => {
            Ok(InitialImageTargetTeardownEvidenceV1::CompletionNotFound)
        }
        InitialImageTargetReapV1::Pending => {
            Err(InitialImageCleanupRetryReasonV1::TargetReapPending)
        }
        InitialImageTargetReapV1::RetryableFailure { code } => {
            Err(InitialImageCleanupRetryReasonV1::TargetReapFailed { code })
        }
    }
}

fn archive_record_with_input_sources_v1(
    record: InitialImageCleanupRecordV1,
    processing: &mut InitialImageCleanupProcessingV1<'_>,
) -> InitialImageProcessingOutcomeV1 {
    if record.target_teardown_evidence.is_none() {
        return InitialImageProcessingOutcomeV1::FailStop(
            InitialImageCleanupInvariantV1::InvalidPendingRecord {
                slot: processing.slot,
                pid: record.pid,
            },
        );
    }
    if let Some(owner) = processing.input_lifecycle_owner.as_ref() {
        if owner
            .close_sources_with(crate::iommu_bootstrap::revoke_input_source)
            .is_err()
        {
            return InitialImageProcessingOutcomeV1::FailStop(
                InitialImageCleanupInvariantV1::InputLifecycleCustodyUnresolved {
                    slot: processing.slot,
                    pid: record.pid,
                },
            );
        }
    }
    archive_record_v1(record, processing.slot)
}

fn archive_record_v1(
    record: InitialImageCleanupRecordV1,
    slot: usize,
) -> InitialImageProcessingOutcomeV1 {
    let Some(target_teardown_evidence) = record.target_teardown_evidence else {
        return InitialImageProcessingOutcomeV1::FailStop(
            InitialImageCleanupInvariantV1::InvalidPendingRecord {
                slot,
                pid: record.pid,
            },
        );
    };
    InitialImageProcessingOutcomeV1::Archive(InitialImageCleanupArchivedV1 {
        pid: record.pid,
        policy_key: record.policy_key,
        target_teardown_evidence,
        acl_reclaimed: record.acl_frontier.cleanup_complete(),
        namespace_reclaimed: record.namespace_frontier.cleanup_complete(),
        attempts_total: record.retry.attempts.saturating_add(1),
        retry_threshold_reached: record.retry.retry_threshold_reached,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    const PLAN_A: [u8; 32] = [0xA1; 32];

    fn exact_pid(slot: u32, generation: u32) -> u32 {
        if slot < abi::proc::PID_RESERVED_SERVICE_BOUND_V1 as u32 {
            assert_eq!(generation, 0);
            slot
        } else {
            (generation << abi::proc::PID_INDEX_BITS_V1) | slot
        }
    }

    fn acl_scope_for_key(key: InitialImagePolicyCleanupKeyV1) -> NamespaceAclScopeV1 {
        NamespaceAclScopeV1::dynamic(
            abi::namespace::NamespaceId::new(key.namespace_id),
            key.generation,
            abi::proof::Digest256::from_bytes(key.plan_digest),
        )
    }

    fn prepared_acl_for_key(key: InitialImagePolicyCleanupKeyV1) -> PreparedNamespaceAclOwner {
        let mut plan = libos_common::namespace_plan::NamespaceProvisioningPlan::with_namespace_ids(
            abi::namespace::NamespaceId::new(key.namespace_id),
            abi::namespace::NamespaceId::new(abi::namespace::NAMESPACE_ROOT),
            abi::namespace::NamespaceId::new(abi::namespace::NAMESPACE_ROOT),
        );
        plan.allow_fs_path("apps/test/*").expect("bounded test ACL");
        libos_common::fs::prepare_namespace_acl_publication_v1(
            acl_scope_for_key(key),
            plan.fs_acl(),
        )
        .expect("prepare typed dynamic ACL custody")
    }

    fn prepared_root_acl() -> (PreparedNamespaceAclOwner, NamespaceAclScopeV1) {
        let plan = libos_common::namespace_plan::NamespaceProvisioningPlan::root();
        let digest = libos_common::initial_image_registration::initial_image_plan_digest_v1(&plan);
        let scope = NamespaceAclScopeV1::root(1, digest);
        let owner = libos_common::fs::prepare_namespace_acl_publication_v1(scope, plan.fs_acl())
            .expect("prepare typed root ACL custody");
        (owner, scope)
    }

    fn armed_without_policy(
        ledger: &InitialImageCleanupLedgerV1,
        pid: u32,
        now_ms: u64,
    ) -> InitialImageCleanupArmedReservationV1<'_> {
        ledger
            .reserve_capacity()
            .expect("reserve fixed cleanup capacity")
            .bind_target_exact(pid, now_ms)
            .expect("bind exact target cleanup custody")
    }

    #[test]
    fn retained_completion_disarms_only_exact_success_and_never_vacancy_or_stale_epoch() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let ledger = &LEDGER;
        let mut armed = armed_without_policy(ledger, 2, 0);
        let index = armed.slot;
        let epoch = armed.owner_epoch;
        assert!(!armed.disarm_after_exact_cleanup());
        for completed in [(3, epoch), (2, epoch + 1)] {
            ledger.inner.lock().slots[index].last_completed = Some(completed);
            assert!(!armed.disarm_after_exact_cleanup());
            assert!(armed.active);
        }
        // Use the real processing/Archive path, not vacancy as completion.
        ledger.inner.lock().slots[index].last_completed = None;
        armed.request_quarantine_retained().unwrap();
        let mut hooks = Hooks::terminal();
        assert!(matches!(
            ledger.drive_one_due(0, &mut hooks).unwrap(),
            InitialImageCleanupDriveV1::Archived(_)
        ));
        assert!(armed.disarm_after_exact_cleanup());
        assert!(!armed.disarm_after_exact_cleanup());
        drop(armed);
        assert!(ledger.inner.lock().fail_stop.is_none());
    }

    #[test]
    fn input_projection_slot_closes_known_precommit_leaves_before_binding_and_abort() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let (plan, root, projection) =
            crate::iommu_bootstrap::modeled_input_projection_fixture_for_test();
        let projection = Arc::new(projection);
        let binding = Arc::new(IommuBindingCleanupCustodyV2::prepare(&plan).unwrap());
        binding.bind_created_root(root, &plan).unwrap();
        projection.bind_created_root(root, &plan).unwrap();
        let mut armed = armed_without_policy(&LEDGER, 2, 0);
        let slot = armed.slot;
        armed.retain_binding_owner(binding.clone(), root, &plan);
        armed.retain_endpoint_projection_owner(projection.clone(), root, &plan);
        let projection_calls = core::cell::Cell::new(0);
        armed
            .publish_binding_delegations_with(
                |operation| {
                    assert!(LEDGER.inner.try_lock().is_some());
                    projection_calls.set(projection_calls.get() + 1);
                    crate::iommu_bootstrap::modeled_input_projection_outcome_for_test(operation)
                },
                |_| {
                    assert!(LEDGER.inner.try_lock().is_some());
                    assert_eq!(projection_calls.get(), 4);
                    BindingEffectResultV2::Complete
                },
            )
            .unwrap();
        assert!(!projection.is_retired());
        assert!(armed.withdraw_binding_delegations_exact().is_err());
        armed
            .retire_endpoint_projection_precommit_with(|operation| {
                assert!(LEDGER.inner.try_lock().is_some());
                crate::iommu_bootstrap::modeled_input_projection_outcome_for_test(operation)
            })
            .unwrap();
        assert!(projection.is_retired());
        binding
            .withdraw_all_with(|_| BindingEffectResultV2::Complete)
            .unwrap();
        armed
            .confirm_target_absent_after_exact_abort_fixture(2, exact_abort_receipt_fixture(2))
            .unwrap();
        let inner = LEDGER.inner.lock();
        assert!(matches!(
            inner.slots[slot].state,
            InitialImageCleanupSlotStateV1::Vacant
        ));
        assert!(inner.slots[slot].endpoint_projection_owner.is_none());
    }

    #[test]
    fn unknown_input_projection_keeps_primary_slot_and_prevents_all_generic_cleanup() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let (plan, root, projection) =
            crate::iommu_bootstrap::modeled_input_projection_fixture_for_test();
        let projection = Arc::new(projection);
        let binding = Arc::new(IommuBindingCleanupCustodyV2::prepare(&plan).unwrap());
        binding.bind_created_root(root, &plan).unwrap();
        projection.bind_created_root(root, &plan).unwrap();
        let mut armed = armed_without_policy(&LEDGER, 2, 0);
        let slot = armed.slot;
        armed.retain_binding_owner(binding, root, &plan);
        armed.retain_endpoint_projection_owner(projection.clone(), root, &plan);
        assert!(
            armed
                .publish_binding_delegations_with(
                    |op| {
                        assert!(LEDGER.inner.try_lock().is_some());
                        let mut result =
                            crate::iommu_bootstrap::modeled_input_projection_outcome_for_test(op);
                        result.status = -abi::errno::EIO;
                        result
                    },
                    |_| panic!("unknown projection cannot publish bindings")
                )
                .is_err()
        );
        assert!(
            armed
                .retire_endpoint_projection_precommit_with(|_| panic!("no unknown cleanup"))
                .is_err()
        );
        drop(armed);
        let mut hooks = Hooks::terminal();
        assert!(matches!(
            LEDGER.drive_one_due(0, &mut hooks),
            Err(InitialImageCleanupErrorV1::LedgerFailStopped(
                InitialImageCleanupInvariantV1::EndpointProjectionCustodyUnresolved { pid: 2, .. }
            ))
        ));
        assert_eq!(
            hooks.binding_calls + hooks.observe_calls + hooks.kill_calls + hooks.reap_calls,
            0
        );
        let inner = LEDGER.inner.lock();
        assert!(Arc::ptr_eq(
            inner.slots[slot]
                .endpoint_projection_owner
                .as_ref()
                .unwrap(),
            &projection
        ));
        assert!(
            matches!(inner.slots[slot].state, InitialImageCleanupSlotStateV1::Entry(record) if record.target_teardown_evidence.is_none())
        );
    }

    #[test]
    fn deferred_precommit_projection_retains_owner_and_never_reports_cleanup_success() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let (plan, root, projection) =
            crate::iommu_bootstrap::modeled_input_projection_fixture_for_test();
        let projection = Arc::new(projection);
        let binding = Arc::new(IommuBindingCleanupCustodyV2::prepare(&plan).unwrap());
        binding.bind_created_root(root, &plan).unwrap();
        projection.bind_created_root(root, &plan).unwrap();
        let mut armed = armed_without_policy(&LEDGER, 2, 0);
        let slot = armed.slot;
        armed.retain_binding_owner(binding.clone(), root, &plan);
        armed.retain_endpoint_projection_owner(projection.clone(), root, &plan);
        armed
            .publish_binding_delegations_with(
                crate::iommu_bootstrap::modeled_input_projection_outcome_for_test,
                |_| BindingEffectResultV2::Complete,
            )
            .unwrap();
        let mut calls = 0;
        let result = armed.retire_endpoint_projection_precommit_with(|op| {
            calls += 1;
            let mut out = crate::iommu_bootstrap::modeled_input_projection_outcome_for_test(op);
            if calls == 2 {
                out.status = abi::endpoint_mmio::UNPROJECT_DEFERRED_READERS_ACTIVE;
            }
            out
        });
        assert_eq!(result, Err(libos_common::Error::WouldBlock));
        assert_eq!(calls, 2);
        assert!(!projection.is_retired());
        assert!(armed.withdraw_binding_delegations_exact().is_err());
        {
            let held = LEDGER.inner.lock();
            assert!(Arc::ptr_eq(
                held.slots[slot].endpoint_projection_owner.as_ref().unwrap(),
                &projection
            ));
            assert!(
                matches!(held.slots[slot].state, InitialImageCleanupSlotStateV1::Entry(record) if record.target_teardown_evidence.is_none())
            );
        }
        armed
            .retire_endpoint_projection_precommit_with(|op| {
                let crate::iommu_bootstrap::EndpointProjectionOperation::Unproject(request) = op
                else {
                    panic!("exact suffix")
                };
                assert_eq!(request.generation, 100);
                calls += 1;
                crate::iommu_bootstrap::modeled_input_projection_outcome_for_test(op)
            })
            .unwrap();
        assert_eq!(calls, 3, "successful prefix is never unprojected again");
        assert!(projection.is_retired());
    }

    #[test]
    fn unresolved_projection_cannot_confirm_absence_or_archive_a_target_slot() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let (plan, root, projection) =
            crate::iommu_bootstrap::modeled_input_projection_fixture_for_test();
        let projection = Arc::new(projection);
        let binding = Arc::new(IommuBindingCleanupCustodyV2::prepare(&plan).unwrap());
        binding.bind_created_root(root, &plan).unwrap();
        projection.bind_created_root(root, &plan).unwrap();
        let mut armed = armed_without_policy(&LEDGER, 2, 0);
        let slot = armed.slot;
        armed.retain_binding_owner(binding.clone(), root, &plan);
        armed.retain_endpoint_projection_owner(projection.clone(), root, &plan);
        projection
            .project_all_with(crate::iommu_bootstrap::modeled_input_projection_outcome_for_test)
            .unwrap();
        binding
            .withdraw_all_with(|_| BindingEffectResultV2::Complete)
            .unwrap();
        assert!(matches!(
            armed
                .confirm_target_absent_after_exact_abort_fixture(2, exact_abort_receipt_fixture(2)),
            Err(InitialImageCleanupErrorV1::LedgerFailStopped(
                InitialImageCleanupInvariantV1::EndpointProjectionCustodyUnresolved { pid: 2, .. }
            ))
        ));
        let inner = LEDGER.inner.lock();
        assert!(Arc::ptr_eq(
            inner.slots[slot]
                .endpoint_projection_owner
                .as_ref()
                .unwrap(),
            &projection
        ));
        assert!(
            matches!(inner.slots[slot].state, InitialImageCleanupSlotStateV1::Entry(record) if record.target_teardown_evidence.is_none())
        );
    }

    fn binding_slot_fixture_v2() -> (
        libos_common::namespace_plan::NamespaceProvisioningPlan,
        abi::capability::CapToken,
        alloc::sync::Arc<libos_common::iommu_binding_custody::IommuBindingCleanupCustodyV2>,
    ) {
        use libos_common::namespace_plan::{IommuBindingGrantV2, NamespaceProvisioningPlan};
        let mut plan = NamespaceProvisioningPlan::root();
        plan.select_bootstrap_reserved_target(2).unwrap();
        for index in 1..=2 {
            plan.add_iommu_binding(IommuBindingGrantV2 {
                controller_root: abi::capability::CapToken {
                    res_id: 0xf000_0010,
                    rights: 3,
                    mac: 10,
                },
                binding: abi::capability::CapToken {
                    res_id: 0xf000_0020 + index,
                    rights: 3,
                    mac: u64::from(index),
                },
                endpoint: index,
                hardware_domain: index,
                binding_generation: 1,
                purpose: abi::iommu_bootinfo::PURPOSE_INPUT,
            })
            .unwrap();
        }
        let root = abi::capability::CapToken {
            res_id: 0xe000_0002,
            rights: abi::capability::Rights::M.bits(),
            mac: 77,
        };
        let owner = alloc::sync::Arc::new(
            libos_common::iommu_binding_custody::IommuBindingCleanupCustodyV2::prepare(&plan)
                .unwrap(),
        );
        owner.bind_created_root(root, &plan).unwrap();
        (plan, root, owner)
    }

    #[test]
    fn binding_slot_rejects_changed_plan_root_and_owner_epoch_before_retaining() {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let (plan, root, owner) = binding_slot_fixture_v2();
        let mut armed = armed_without_policy(&LEDGER, 2, 0);
        let (mut changed_plan, _, _) = binding_slot_fixture_v2();
        changed_plan.allow_fs_path("/different-plan").unwrap();
        assert!(
            catch_unwind(AssertUnwindSafe(|| armed.retain_binding_owner(
                owner.clone(),
                root,
                &changed_plan
            )))
            .is_err()
        );
        let mut other_root = root;
        other_root.mac += 1;
        assert!(
            catch_unwind(AssertUnwindSafe(|| armed.retain_binding_owner(
                owner.clone(),
                other_root,
                &plan
            )))
            .is_err()
        );
        let epoch = armed.owner_epoch;
        armed.owner_epoch += 1;
        assert!(
            catch_unwind(AssertUnwindSafe(|| armed.retain_binding_owner(
                owner.clone(),
                root,
                &plan
            )))
            .is_err()
        );
        armed.owner_epoch = epoch;
        assert!(
            LEDGER.inner.lock().slots[armed.slot]
                .binding_owner
                .is_none()
        );
        armed.retain_binding_owner(owner.clone(), root, &plan);
        assert_eq!(alloc::sync::Arc::strong_count(&owner), 2);
        armed
            .confirm_target_absent_after_exact_abort_fixture(2, exact_abort_receipt_fixture(2))
            .unwrap();
        assert_eq!(alloc::sync::Arc::strong_count(&owner), 1);
    }

    #[test]
    fn binding_slot_partial_publication_busy_and_abort_keep_the_resident_owner() {
        use libos_common::iommu_binding_custody::{
            BindingCustodyErrorV2, BindingEffectResultV2, BindingSlotStateV2,
        };
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let (plan, root, owner) = binding_slot_fixture_v2();
        let mut armed = armed_without_policy(&LEDGER, 2, 0);
        let slot = armed.slot;
        armed.retain_binding_owner(owner.clone(), root, &plan);
        let mut calls = 0;
        assert_eq!(
            owner.publish_all_with(|_| {
                assert!(
                    LEDGER.inner.try_lock().is_some(),
                    "effect ran under cleanup mutex"
                );
                calls += 1;
                if calls == 1 {
                    BindingEffectResultV2::Complete
                } else {
                    BindingEffectResultV2::Rejected(-abi::errno::EBUSY as i64)
                }
            }),
            Err(BindingCustodyErrorV2::Rejected(-abi::errno::EBUSY as i64))
        );
        assert!(
            owner
                .withdraw_all_with(|_| BindingEffectResultV2::Rejected(-abi::errno::EBUSY as i64))
                .is_err()
        );
        assert!(matches!(
            armed
                .confirm_target_absent_after_exact_abort_fixture(2, exact_abort_receipt_fixture(2)),
            Err(InitialImageCleanupErrorV1::LedgerFailStopped(
                InitialImageCleanupInvariantV1::BindingCustodyUnresolved { pid: 2, .. }
            ))
        ));
        let inner = LEDGER.inner.lock();
        assert!(alloc::sync::Arc::ptr_eq(
            inner.slots[slot].binding_owner.as_ref().unwrap(),
            &owner
        ));
        assert!(
            matches!(inner.slots[slot].state, InitialImageCleanupSlotStateV1::Entry(record) if record.target_teardown_evidence.is_none())
        );
        assert_eq!(owner.state(0), Some(BindingSlotStateV2::Published));
        assert_eq!(owner.state(1), Some(BindingSlotStateV2::Prepared));
    }

    #[test]
    fn binding_slot_known_withdrawal_allows_exact_abort_and_slot_reuse() {
        use libos_common::iommu_binding_custody::BindingEffectResultV2;
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let (plan, root, owner) = binding_slot_fixture_v2();
        let mut armed = armed_without_policy(&LEDGER, 2, 0);
        let slot = armed.slot;
        let epoch = armed.owner_epoch;
        armed.retain_binding_owner(owner.clone(), root, &plan);
        owner
            .publish_all_with(|_| BindingEffectResultV2::Complete)
            .unwrap();
        owner
            .withdraw_all_with(|request| {
                assert_eq!(request.target_root, root);
                assert_eq!(
                    request.operation,
                    abi::iommu_control::REVOKE_BINDING_DELEGATION_V2
                );
                BindingEffectResultV2::Complete
            })
            .unwrap();
        armed
            .confirm_target_absent_after_exact_abort_fixture(2, exact_abort_receipt_fixture(2))
            .unwrap();
        assert!(LEDGER.inner.lock().slots[slot].binding_owner.is_none());
        let replacement = armed_without_policy(&LEDGER, 2, 0);
        assert_eq!(replacement.slot, slot);
        assert!(replacement.owner_epoch > epoch);
        replacement
            .confirm_target_absent_after_exact_abort_fixture(2, exact_abort_receipt_fixture(2))
            .unwrap();
        assert_eq!(LEDGER.invariant(), None);
    }

    #[test]
    fn binding_slot_unknown_publication_cannot_archive_or_lose_custody() {
        use libos_common::iommu_binding_custody::BindingEffectResultV2;
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let (plan, root, owner) = binding_slot_fixture_v2();
        let mut armed = armed_without_policy(&LEDGER, 2, 0);
        let slot = armed.slot;
        armed.retain_binding_owner(owner.clone(), root, &plan);
        assert!(
            owner
                .publish_all_with(|_| BindingEffectResultV2::Unknown(-abi::errno::EIO as i64))
                .is_err()
        );
        let retained = alloc::sync::Arc::downgrade(&owner);
        drop(owner);
        drop(armed);
        let mut hooks = Hooks::terminal();
        assert!(matches!(
            LEDGER.drive_one_due(u64::MAX, &mut hooks),
            Err(InitialImageCleanupErrorV1::LedgerFailStopped(
                InitialImageCleanupInvariantV1::BindingCustodyUnresolved { pid: 2, .. }
            ))
        ));
        assert_eq!(
            hooks.binding_calls
                + hooks.kill_calls
                + hooks.reap_calls
                + hooks.acl_calls
                + hooks.namespace_calls,
            0
        );
        assert!(retained.upgrade().is_some());
        assert!(matches!(
            LEDGER.inner.lock().slots[slot].state,
            InitialImageCleanupSlotStateV1::Entry(_)
        ));
    }

    #[test]
    fn binding_slot_busy_cleanup_retries_with_custody_before_any_target_teardown() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let (plan, root, owner) = binding_slot_fixture_v2();
        let mut armed = armed_without_policy(&LEDGER, 2, 0);
        armed.retain_binding_owner(owner.clone(), root, &plan);
        owner
            .publish_all_with(|_| BindingEffectResultV2::Complete)
            .unwrap();
        drop(armed);
        let mut hooks = Hooks::terminal();
        hooks.binding_ledger = Some(&LEDGER);
        hooks.binding_result = BindingEffectResultV2::Rejected(-abi::errno::EBUSY as i64);
        assert!(
            matches!(LEDGER.drive_one_due(0, &mut hooks), Ok(InitialImageCleanupDriveV1::RetryScheduled(snapshot)) if snapshot.retry.last_reason == Some(InitialImageCleanupRetryReasonV1::BindingWithdrawalBusy))
        );
        assert_eq!(hooks.binding_calls, 1);
        assert_eq!(hooks.observe_calls + hooks.kill_calls + hooks.reap_calls, 0);
        assert!(!owner.is_withdrawn());
        hooks.binding_result = BindingEffectResultV2::Complete;
        assert!(matches!(
            LEDGER.drive_one_due(u64::MAX, &mut hooks),
            Ok(InitialImageCleanupDriveV1::Archived(_))
        ));
        assert_eq!(hooks.binding_calls, 3);
        assert!(owner.is_withdrawn());
        assert_eq!(alloc::sync::Arc::strong_count(&owner), 1);
    }

    #[test]
    fn binding_slot_withdrawal_unwind_keeps_attempt_and_never_replays_effect() {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let (plan, root, owner) = binding_slot_fixture_v2();
        let mut armed = armed_without_policy(&LEDGER, 2, 0);
        let slot = armed.slot;
        armed.retain_binding_owner(owner.clone(), root, &plan);
        owner
            .publish_all_with(|_| BindingEffectResultV2::Complete)
            .unwrap();
        drop(armed);
        let mut hooks = Hooks::terminal();
        hooks.binding_ledger = Some(&LEDGER);
        hooks.panic_on_binding = true;
        assert!(catch_unwind(AssertUnwindSafe(|| LEDGER.drive_one_due(0, &mut hooks))).is_err());
        assert!(
            matches!(LEDGER.inner.lock().slots[slot].state, InitialImageCleanupSlotStateV1::Entry(record) if record.target_teardown_evidence.is_none())
        );
        assert_eq!(
            owner.state(1),
            Some(libos_common::iommu_binding_custody::BindingSlotStateV2::WithdrawalAttempted)
        );
        hooks.panic_on_binding = false;
        assert!(matches!(
            LEDGER.drive_one_due(u64::MAX, &mut hooks),
            Err(InitialImageCleanupErrorV1::LedgerFailStopped(
                InitialImageCleanupInvariantV1::BindingCustodyUnresolved { .. }
            ))
        ));
        assert_eq!(hooks.binding_calls, 1);
        assert_eq!(hooks.kill_calls + hooks.reap_calls, 0);
    }

    #[test]
    fn binding_slot_active_service_keeps_grants_until_terminal_observation() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let (plan, root, owner) = binding_slot_fixture_v2();
        let mut armed = armed_without_policy(&LEDGER, 2, 0);
        armed.retain_binding_owner(owner.clone(), root, &plan);
        let scope = NamespaceAclScopeV1::root(1, owner.plan_digest());
        let acl =
            libos_common::fs::prepare_namespace_acl_publication_v1(scope, plan.fs_acl()).unwrap();
        armed.attach_root_acl_exact(acl).unwrap();
        armed.publish_acl_exact_or_fail_stop(scope);
        owner
            .publish_all_with(|_| BindingEffectResultV2::Complete)
            .unwrap();
        armed
            .begin_bootstrap_scheduler_publication_attempt(17)
            .unwrap();
        armed
            .publish_bootstrap_active_after_verified_return(17)
            .unwrap();
        let mut hooks = Hooks::terminal();
        hooks.binding_ledger = Some(&LEDGER);
        hooks.observe = InitialImageTargetObservationV1::Live;
        assert_eq!(
            LEDGER.drive_one_due(PUBLISHED_ACTIVE_OBSERVE_BASE_MS_V1 - 1, &mut hooks),
            Ok(InitialImageCleanupDriveV1::Idle)
        );
        assert!(matches!(
            LEDGER.drive_one_due(PUBLISHED_ACTIVE_OBSERVE_BASE_MS_V1, &mut hooks),
            Ok(InitialImageCleanupDriveV1::RetryScheduled(_))
        ));
        assert_eq!(hooks.binding_calls + hooks.kill_calls + hooks.reap_calls, 0);
        assert!(!owner.is_withdrawn());
        hooks.observe = InitialImageTargetObservationV1::Terminal;
        assert!(matches!(
            LEDGER.drive_one_due(u64::MAX, &mut hooks),
            Ok(InitialImageCleanupDriveV1::Archived(_))
        ));
        assert_eq!(hooks.binding_calls, 2);
        assert_eq!(hooks.kill_calls, 0);
        assert_eq!(hooks.observe_calls_mode, 1);
        assert!(owner.is_withdrawn());
    }

    #[test]
    fn binding_slot_native_ports_do_not_treat_host_enosys_as_publication_or_withdrawal() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let (plan, root, owner) = binding_slot_fixture_v2();
        let mut armed = armed_without_policy(&LEDGER, 2, 0);
        armed.retain_binding_owner(owner.clone(), root, &plan);
        assert_eq!(
            armed.publish_binding_delegations_exact(),
            Err(libos_common::Error::PermissionDenied)
        );
        assert!(owner.is_withdrawn());
        owner
            .publish_all_with(|_| BindingEffectResultV2::Complete)
            .unwrap();
        assert_eq!(
            armed.withdraw_binding_delegations_exact(),
            Err(libos_common::Error::PermissionDenied)
        );
        assert!(!owner.is_withdrawn());
        owner
            .withdraw_all_with(|_| BindingEffectResultV2::Complete)
            .unwrap();
        armed
            .confirm_target_absent_after_exact_abort_fixture(2, exact_abort_receipt_fixture(2))
            .unwrap();
    }

    #[test]
    fn binding_slot_root_policy_must_use_the_same_immutable_plan() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let (plan, root, owner) = binding_slot_fixture_v2();
        let mut armed = armed_without_policy(&LEDGER, 2, 0);
        armed.retain_binding_owner(owner.clone(), root, &plan);
        let (wrong_acl, _) = prepared_root_acl();
        assert_eq!(
            armed.attach_root_acl_exact(wrong_acl),
            Err(InitialImageCleanupErrorV1::InvalidPolicyKey { pid: 2 })
        );
        let scope = NamespaceAclScopeV1::root(1, owner.plan_digest());
        let exact_acl =
            libos_common::fs::prepare_namespace_acl_publication_v1(scope, plan.fs_acl()).unwrap();
        armed.attach_root_acl_exact(exact_acl).unwrap();
        armed
            .confirm_target_absent_after_exact_abort_fixture(2, exact_abort_receipt_fixture(2))
            .unwrap();
    }

    fn armed_with_policy(
        ledger: &InitialImageCleanupLedgerV1,
        pid: u32,
        now_ms: u64,
    ) -> InitialImageCleanupArmedReservationV1<'_> {
        let namespace_lease = super::super::namespace_lease::reserve_namespace_lease_v1()
            .expect("reserve test namespace owner");
        let identity = namespace_lease.identity();
        let key = InitialImagePolicyCleanupKeyV1 {
            namespace_id: identity.namespace_id,
            generation: identity.generation,
            pid,
            plan_digest: PLAN_A,
        };
        let prepared_acl = prepared_acl_for_key(key);
        let mut armed = armed_without_policy(ledger, pid, now_ms);
        armed
            .attach_prepared_policy_exact(key, prepared_acl, namespace_lease)
            .expect("attach typed prepared policy custody");
        armed
    }

    fn bootstrap_policy_published(
        ledger: &InitialImageCleanupLedgerV1,
        pid: u32,
    ) -> InitialImageCleanupArmedReservationV1<'_> {
        let mut armed = armed_without_policy(ledger, pid, 0);
        let (prepared_acl, scope) = prepared_root_acl();
        armed.attach_root_acl_exact(prepared_acl).unwrap();
        armed.publish_acl_exact_or_fail_stop(scope);
        armed
    }

    fn exact_abort_receipt_fixture(pid: u32) -> abi::proc::EnvAbortReceiptV1 {
        let root = 0x20_0000;
        let root_res_id = abi::capability::ResId::make(abi::proc::ENV_ROOT_RESOURCE_TYPE, pid).0;
        abi::proc::EnvAbortReceiptV1 {
            version: abi::proc::ENV_ABORT_RECEIPT_VERSION_V1,
            pid,
            root_res_id,
            shared_root_remaining: 0,
            root,
            expected_high_leaf_count: 0,
            cleared_high_leaf_count: 0,
            proc_mem_removed: 1,
            page_tables_reclaimed: 1,
            ..abi::proc::EnvAbortReceiptV1::default()
        }
    }

    fn abort_replay_selector_fixture(pid: u32) -> abi::proc::EnvAbortCapabilityV1 {
        abi::proc::EnvAbortCapabilityV1 {
            version: abi::proc::ENV_ABORT_CAPABILITY_VERSION_V1,
            creator_pid: exact_pid(1, 0),
            target_pid: pid,
            reserved0: 0,
            root: 0x20_0000,
            token: abi::capability::CapToken {
                res_id: abi::capability::ResId::make(abi::proc::ENV_ABORT_RESOURCE_TYPE, pid).0,
                rights: abi::capability::Rights::A.bits(),
                mac: 0x6240_0000_0000_0001,
            },
        }
    }

    fn retain_abort_replay_fixture(mut armed: InitialImageCleanupArmedReservationV1<'_>) {
        let selector = abort_replay_selector_fixture(armed.pid);
        armed.retain_abort_receipt_replay_selector_infallible(selector);
    }

    fn abort_replay_record_fixture(pid: u32) -> InitialImageCleanupRecordV1 {
        let mut record = InitialImageCleanupRecordV1::reserved(pid, None);
        record.abort_replay_selector = Some(abort_replay_selector_fixture(pid));
        record.lifecycle = InitialImageCleanupLifecycleV1::AbortReceiptReplayPending;
        assert!(record.structurally_valid());
        record
    }

    fn kernel_committed_pending(
        ledger: &InitialImageCleanupLedgerV1,
        pid: u32,
        with_policy: bool,
    ) -> InitialImageCleanupArmedReservationV1<'_> {
        let mut armed = if with_policy {
            armed_with_policy(ledger, pid, 0)
        } else {
            let mut armed = armed_without_policy(ledger, pid, 0);
            let (prepared_acl, _scope) = prepared_root_acl();
            armed
                .attach_root_acl_exact(prepared_acl)
                .expect("attach typed root ACL custody");
            armed
        };
        if let Some(key) = armed.policy_key {
            armed.publish_namespace_exact_or_fail_stop(
                NamespaceLeaseIdentityV1 {
                    namespace_id: key.namespace_id,
                    generation: key.generation,
                },
                pid,
                key.plan_digest,
            );
            armed.publish_acl_exact_or_fail_stop(acl_scope_for_key(key));
        } else {
            let scope = match &armed.acl_owner {
                InitialImageOwnerLocationV1::Armed(InitialImageAclCustodyV1::Prepared(owner)) => {
                    owner.scope()
                }
                _ => panic!("prepared root ACL custody missing"),
            };
            armed.publish_acl_exact_or_fail_stop(scope);
        }
        armed
            .mark_kernel_committed_scheduler_pending()
            .expect("mark kernel committed scheduler pending");
        armed
    }

    fn publish(
        ledger: &InitialImageCleanupLedgerV1,
        pid: u32,
        with_policy: bool,
    ) -> InitialImagePublishedCustodyReceiptV1 {
        let armed = kernel_committed_pending(ledger, pid, with_policy);
        armed
            .publish_active()
            .expect("publish exact cleanup custody")
    }

    fn publish_then_quarantine(
        ledger: &InitialImageCleanupLedgerV1,
        pid: u32,
        with_policy: bool,
        now_ms: u64,
    ) -> InitialImagePublishedCustodyReceiptV1 {
        let receipt = publish(ledger, pid, with_policy);
        assert_eq!(
            ledger.quarantine_published_unknown_outcome_exact(receipt, now_ms),
            Ok(InitialImageCleanupInsertV1::Transitioned)
        );
        receipt
    }

    struct Hooks {
        binding_result: BindingEffectResultV2,
        binding_calls: u32,
        binding_ledger: Option<&'static InitialImageCleanupLedgerV1>,
        panic_on_binding: bool,
        replay: InitialImageAbortReceiptReplayV1,
        observe: InitialImageTargetObservationV1,
        kill: InitialImageTargetOperationV1,
        reap: InitialImageTargetReapV1,
        acl: InitialImagePolicyReclaimV1,
        namespace: InitialImagePolicyReclaimV1,
        replay_calls: u32,
        observe_calls: u32,
        kill_calls: u32,
        reap_calls: u32,
        observe_calls_mode: u32,
        acl_calls: u32,
        namespace_calls: u32,
        prepared_namespace_calls: u32,
        published_namespace_calls: u32,
        panic_on_acl_readiness: bool,
        panic_on_namespace_readiness: bool,
    }

    impl Hooks {
        fn terminal() -> Self {
            Self {
                binding_result: BindingEffectResultV2::Complete,
                binding_calls: 0,
                binding_ledger: None,
                panic_on_binding: false,
                replay: InitialImageAbortReceiptReplayV1::Complete,
                observe: InitialImageTargetObservationV1::Terminal,
                kill: InitialImageTargetOperationV1::Complete,
                reap: InitialImageTargetReapV1::Terminal,
                acl: InitialImagePolicyReclaimV1::Complete,
                namespace: InitialImagePolicyReclaimV1::Complete,
                replay_calls: 0,
                observe_calls: 0,
                kill_calls: 0,
                reap_calls: 0,
                observe_calls_mode: 0,
                acl_calls: 0,
                namespace_calls: 0,
                prepared_namespace_calls: 0,
                published_namespace_calls: 0,
                panic_on_acl_readiness: false,
                panic_on_namespace_readiness: false,
            }
        }
    }

    impl InitialImageCleanupHooksV1 for Hooks {
        fn withdraw_binding_nonblocking(
            &mut self,
            request: &abi::iommu_control::BindingDelegationRequestV2,
        ) -> BindingEffectResultV2 {
            self.binding_calls += 1;
            assert_eq!(
                request.operation,
                abi::iommu_control::REVOKE_BINDING_DELEGATION_V2
            );
            if let Some(ledger) = self.binding_ledger {
                assert!(
                    ledger.inner.try_lock().is_some(),
                    "withdraw ran under cleanup mutex"
                );
            }
            if self.panic_on_binding {
                panic!("synthetic binding withdrawal unwind");
            }
            self.binding_result
        }

        fn replay_abort_receipt_nonblocking(
            &mut self,
            _selector: abi::proc::EnvAbortCapabilityV1,
        ) -> InitialImageAbortReceiptReplayV1 {
            self.replay_calls += 1;
            self.replay
        }

        fn observe_target_nonblocking(&mut self, _pid: u32) -> InitialImageTargetObservationV1 {
            self.observe_calls += 1;
            self.observe
        }

        fn request_kill_nonblocking(&mut self, _pid: u32) -> InitialImageTargetOperationV1 {
            self.kill_calls += 1;
            self.kill
        }

        fn read_target_completion_nonblocking(
            &mut self,
            _pid: u32,
            mode: InitialImageCompletionReadV1,
        ) -> InitialImageTargetReapV1 {
            self.reap_calls += 1;
            if mode == InitialImageCompletionReadV1::ObservePublished {
                self.observe_calls_mode += 1;
            }
            self.reap
        }

        fn acl_reclaim_readiness_nonblocking(
            &mut self,
            _key: InitialImagePolicyCleanupKeyV1,
        ) -> InitialImagePolicyReclaimV1 {
            self.acl_calls += 1;
            if self.panic_on_acl_readiness {
                panic!("synthetic ACL readiness unwind");
            }
            self.acl
        }

        fn namespace_reclaim_readiness_nonblocking(
            &mut self,
            _key: InitialImagePolicyCleanupKeyV1,
            frontier: InitialImagePolicyFrontierV1,
        ) -> InitialImagePolicyReclaimV1 {
            self.namespace_calls += 1;
            if self.panic_on_namespace_readiness {
                panic!("synthetic namespace readiness unwind");
            }
            match frontier {
                InitialImagePolicyFrontierV1::PreparedDropQuarantine => {
                    self.prepared_namespace_calls += 1;
                }
                InitialImagePolicyFrontierV1::PublishedBound => {
                    self.published_namespace_calls += 1;
                }
                InitialImagePolicyFrontierV1::NotApplicable
                | InitialImagePolicyFrontierV1::Reclaimed => {}
            }
            self.namespace
        }
    }

    #[test]
    fn abort_replay_non_eagain_outcomes_are_fatal_in_one_call() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(1);
        let pid = exact_pid(41, 1);
        // Identity mismatch, InvalidArgument, PermissionDenied, NotFound, and
        // IOError (including raw EBUSY after errno translation) are all fatal.
        for code in [0x6240_0001, 1, 2, 3, 5] {
            let mut processing = InitialImageCleanupProcessingV1 {
                ledger: &LEDGER,
                slot: 7,
                custody_epoch: 1,
                record: abort_replay_record_fixture(pid),
                acl_owner: None,
                namespace_owner: None,
                binding_owner: None,
                endpoint_projection_owner: None,
                input_lifecycle_owner: None,
                active: false,
            };
            let mut hooks = Hooks::terminal();
            hooks.replay = InitialImageAbortReceiptReplayV1::FatalIdentityOrReceiptFailure { code };
            assert_eq!(
                execute_processing_v1(&mut processing, &mut hooks, |_| true),
                InitialImageProcessingOutcomeV1::FailStop(
                    InitialImageCleanupInvariantV1::AbortReceiptReplayFatal { slot: 7, pid, code }
                )
            );
            assert_eq!(hooks.replay_calls, 1);
            assert_eq!(hooks.observe_calls, 0);
            assert_eq!(hooks.kill_calls, 0);
            assert_eq!(hooks.reap_calls, 0);
            assert_eq!(hooks.acl_calls, 0);
            assert_eq!(hooks.namespace_calls, 0);
            assert_eq!(
                processing.record.abort_replay_selector,
                Some(abort_replay_selector_fixture(pid))
            );
        }
    }

    #[test]
    fn unresolved_input_receiver_blocks_teardown_before_any_hook() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(1);
        let pid = exact_pid(41, 1);
        let mut processing = InitialImageCleanupProcessingV1 {
            ledger: &LEDGER,
            slot: 7,
            custody_epoch: 1,
            record: abort_replay_record_fixture(pid),
            acl_owner: None,
            namespace_owner: None,
            binding_owner: None,
            endpoint_projection_owner: None,
            input_lifecycle_owner: None,
            active: false,
        };
        let mut hooks = Hooks::terminal();
        assert_eq!(
            execute_processing_v1(&mut processing, &mut hooks, |_| false),
            InitialImageProcessingOutcomeV1::FailStop(
                InitialImageCleanupInvariantV1::InputReceiverCustodyUnresolved { slot: 7, pid }
            )
        );
        assert_eq!(hooks.replay_calls, 0);
        assert_eq!(hooks.observe_calls, 0);
        assert_eq!(hooks.kill_calls, 0);
        processing.record.abort_replay_selector = None;
        processing.record.lifecycle = InitialImageCleanupLifecycleV1::PublishedActive;
        assert_eq!(
            execute_processing_v1(&mut processing, &mut hooks, |_| false),
            InitialImageProcessingOutcomeV1::FailStop(
                InitialImageCleanupInvariantV1::InputReceiverCustodyUnresolved { slot: 7, pid }
            )
        );
        assert_eq!(hooks.observe_calls, 1);
        assert_eq!(hooks.kill_calls, 0);
    }

    #[test]
    fn fatal_abort_replay_restores_selector_and_policy_custody_before_fail_stop() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(1);
        let ledger = &LEDGER;
        let pid = exact_pid(42, 1);
        retain_abort_replay_fixture(armed_with_policy(ledger, pid, 0));

        let mut hooks = Hooks::terminal();
        hooks.replay =
            InitialImageAbortReceiptReplayV1::FatalIdentityOrReceiptFailure { code: 0x6240_0001 };
        assert_eq!(
            ledger.drive_one_due(0, &mut hooks),
            Err(InitialImageCleanupErrorV1::LedgerFailStopped(
                InitialImageCleanupInvariantV1::AbortReceiptReplayFatal {
                    slot: 0,
                    pid,
                    code: 0x6240_0001,
                }
            ))
        );
        assert_eq!(hooks.replay_calls, 1);
        assert_eq!(hooks.observe_calls, 0);
        assert_eq!(hooks.kill_calls, 0);
        assert_eq!(hooks.reap_calls, 0);
        assert_eq!(hooks.acl_calls, 0);
        assert_eq!(hooks.namespace_calls, 0);

        let inner = ledger.inner.lock();
        let slot = &inner.slots[0];
        let InitialImageCleanupSlotStateV1::Entry(record) = slot.state else {
            panic!("fatal replay must restore resident entry custody");
        };
        assert_eq!(
            record.lifecycle,
            InitialImageCleanupLifecycleV1::AbortReceiptReplayPending
        );
        assert_eq!(
            record.abort_replay_selector,
            Some(abort_replay_selector_fixture(pid))
        );
        assert!(slot.acl_owner.is_some());
        assert!(slot.namespace_owner.is_some());
    }

    #[test]
    fn eagain_is_the_only_abort_replay_retry_and_retains_custody_past_threshold() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(1);
        let ledger = &LEDGER;
        let pid = exact_pid(43, 1);
        retain_abort_replay_fixture(armed_with_policy(ledger, pid, 0));
        let mut hooks = Hooks::terminal();
        hooks.replay = InitialImageAbortReceiptReplayV1::Pending;

        let first = ledger
            .drive_one_due(0, &mut hooks)
            .expect("EAGAIN schedules bounded replay");
        let InitialImageCleanupDriveV1::RetryScheduled(first) = first else {
            panic!("EAGAIN must be the replay retry transition");
        };
        assert!(first.abort_receipt_replay_retained);
        assert_eq!(first.retry.attempts, 1);
        assert!(first.retry.retry_threshold_reached);
        assert_eq!(first.retry.next_retry_ms, RETRY_BASE_MS_V1);
        assert_eq!(
            first.retry.last_reason,
            Some(InitialImageCleanupRetryReasonV1::AbortReceiptReplayPending)
        );
        assert_eq!(
            ledger.drive_one_due(24, &mut hooks),
            Ok(InitialImageCleanupDriveV1::Idle)
        );
        assert_eq!(hooks.replay_calls, 1);
        // The idle loop wakes for exactly this retry, not on every tick.
        assert_eq!(ledger.next_due_ms(), Ok(Some(RETRY_BASE_MS_V1)));

        let second = ledger
            .drive_one_due(RETRY_BASE_MS_V1, &mut hooks)
            .expect("due EAGAIN schedules the next bounded replay");
        let InitialImageCleanupDriveV1::RetryScheduled(second) = second else {
            panic!("due EAGAIN must remain retryable");
        };
        assert!(second.abort_receipt_replay_retained);
        assert_eq!(second.retry.attempts, 2);
        assert!(second.retry.retry_threshold_reached);
        assert_eq!(hooks.replay_calls, 2);
        assert_eq!(hooks.observe_calls, 0);
        assert_eq!(hooks.kill_calls, 0);
        assert_eq!(hooks.reap_calls, 0);

        let inner = ledger.inner.lock();
        let slot = &inner.slots[0];
        assert!(slot.acl_owner.is_some());
        assert!(slot.namespace_owner.is_some());
    }

    #[test]
    fn unbound_capacity_drop_returns_the_exact_fixed_slot() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let ledger = &LEDGER;
        let permit = ledger.reserve_capacity().expect("reserve capacity");
        assert_eq!(ledger.len(), Ok(1));
        drop(permit);
        assert_eq!(ledger.len(), Ok(0));
        assert_eq!(ledger.invariant(), None);
    }

    #[test]
    fn capacity_exhaustion_is_known_before_any_target_binding() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let ledger = &LEDGER;
        let permits: Vec<_> = (0..abi::proc::PID_SLOT_COUNT_V1)
            .map(|_| ledger.reserve_capacity().expect("bounded permit"))
            .collect();
        assert_eq!(ledger.len(), Ok(abi::proc::PID_SLOT_COUNT_V1));
        assert!(matches!(
            ledger.reserve_capacity(),
            Err(InitialImageCleanupErrorV1::CapacityExhausted)
        ));
        drop(permits);
        assert_eq!(ledger.len(), Ok(0));
    }

    #[test]
    fn bound_target_drop_never_fabricates_known_absence() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let ledger = &LEDGER;
        let pid = exact_pid(22, 1);
        let owner = ledger
            .reserve_capacity()
            .expect("reserve capacity")
            .bind_target_exact(pid, 91)
            .expect("bind exact target");
        drop(owner);
        let snapshot = ledger.snapshot(pid).expect("snapshot").unwrap();
        assert_eq!(
            snapshot.lifecycle,
            InitialImageCleanupLifecycleV1::TargetQuarantined
        );
        assert_eq!(snapshot.target_teardown_evidence, None);
    }

    #[test]
    fn only_linear_validated_abort_receipt_records_precommit_absence() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let ledger = &LEDGER;
        let pid = exact_pid(23, 1);
        let owner = armed_with_policy(ledger, pid, 93);
        let (known_absent, diagnostic) = owner
            .confirm_target_absent_after_exact_abort_fixture(pid, exact_abort_receipt_fixture(pid))
            .expect("consume exact abort evidence");
        assert_eq!(diagnostic.pid, pid);
        drop(known_absent);
        let snapshot = ledger.snapshot(pid).expect("snapshot").unwrap();
        assert_eq!(
            snapshot.lifecycle,
            InitialImageCleanupLifecycleV1::PolicyReclaimPending
        );
        assert_eq!(
            snapshot.target_teardown_evidence,
            Some(InitialImageTargetTeardownEvidenceV1::PrecommitTargetAbsentKnown)
        );
        let mut hooks = Hooks::terminal();
        assert!(matches!(
            ledger.drive_one_due(0, &mut hooks),
            Ok(InitialImageCleanupDriveV1::Archived(_))
        ));
        assert_eq!(hooks.observe_calls, 0);
    }

    #[test]
    fn precommit_drop_quarantines_target_and_explicit_abort_releases_exact_slot() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let ledger = &LEDGER;
        let pid = exact_pid(6, 1);
        {
            let owner = armed_without_policy(ledger, pid, 0);
            assert_eq!(owner.pid, pid);
            assert_eq!(owner.policy_key, None);
            assert_eq!(
                ledger.snapshot(pid).expect("snapshot").unwrap().lifecycle,
                InitialImageCleanupLifecycleV1::ReservedPrecommit
            );
        }
        let dropped = ledger.snapshot(pid).expect("snapshot").unwrap();
        assert_eq!(
            dropped.lifecycle,
            InitialImageCleanupLifecycleV1::TargetQuarantined
        );
        assert_eq!(dropped.target_teardown_evidence, None);
        let mut hooks = Hooks::terminal();
        assert!(matches!(
            ledger.drive_one_due(0, &mut hooks),
            Ok(InitialImageCleanupDriveV1::Archived(_))
        ));
        assert_eq!(ledger.len(), Ok(0));
        assert_eq!(ledger.invariant(), None);
    }

    #[test]
    fn implicit_precommit_drop_retains_prepared_policy_quarantine_cleanup() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let ledger = &LEDGER;
        let pid = exact_pid(17, 1);
        drop(armed_with_policy(ledger, pid, 0));
        let snapshot = ledger.snapshot(pid).expect("snapshot").unwrap();
        assert_eq!(
            snapshot.lifecycle,
            InitialImageCleanupLifecycleV1::TargetQuarantined
        );
        assert_eq!(snapshot.target_teardown_evidence, None);
        let mut hooks = Hooks::terminal();
        assert!(matches!(
            ledger.drive_one_due(0, &mut hooks),
            Ok(InitialImageCleanupDriveV1::Archived(_))
        ));
        assert_eq!(hooks.observe_calls, 1);
        assert_eq!(hooks.reap_calls, 1);
        assert_eq!(hooks.prepared_namespace_calls, 1);
    }

    #[test]
    fn reservation_unknown_outcome_enters_the_same_cleanup_state_machine() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let ledger = &LEDGER;
        let pid = exact_pid(7, 1);
        let owner = armed_with_policy(ledger, pid, 41);
        assert_eq!(
            owner.quarantine_unknown_outcome(),
            Ok(InitialImageCleanupInsertV1::Transitioned)
        );
        let snapshot = ledger.snapshot(pid).expect("snapshot").unwrap();
        assert_eq!(
            snapshot.lifecycle,
            InitialImageCleanupLifecycleV1::TargetQuarantined
        );
        assert_eq!(snapshot.retry.next_retry_ms, 41);

        let mut hooks = Hooks::terminal();
        assert!(matches!(
            ledger.drive_one_due(41, &mut hooks),
            Ok(InitialImageCleanupDriveV1::Archived(_))
        ));
        assert_eq!(ledger.len(), Ok(0));
    }

    #[test]
    fn armed_commit_closure_drop_retains_unknown_target_cleanup() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let ledger = &LEDGER;
        let pid = exact_pid(12, 1);
        let armed = armed_with_policy(ledger, pid, 77);

        // Models `move || kernel_commit(armed)` returning/panicking before it
        // can publish a known outcome: Drop must retain deny-closed custody.
        drop(armed);
        let snapshot = ledger.snapshot(pid).expect("snapshot").unwrap();
        assert_eq!(
            snapshot.lifecycle,
            InitialImageCleanupLifecycleV1::TargetQuarantined
        );
        assert_eq!(snapshot.retry.next_retry_ms, 77);
        assert_eq!(
            snapshot.acl_frontier,
            InitialImagePolicyFrontierV1::PreparedDropQuarantine
        );
        assert_eq!(
            snapshot.namespace_frontier,
            InitialImagePolicyFrontierV1::PreparedDropQuarantine
        );
        assert_eq!(ledger.len(), Ok(1));
        assert_eq!(ledger.invariant(), None);

        let mut hooks = Hooks::terminal();
        assert!(matches!(
            ledger.drive_one_due(77, &mut hooks),
            Ok(InitialImageCleanupDriveV1::Archived(_))
        ));
        assert_eq!(hooks.acl_calls, 1);
        assert_eq!(hooks.prepared_namespace_calls, 1);
        assert_eq!(hooks.published_namespace_calls, 0);
    }

    fn assert_postcommit_drop_is_exactly_quarantined_and_reclaimable(
        ledger: &InitialImageCleanupLedgerV1,
        pid: u32,
        with_policy: bool,
    ) {
        let snapshot = ledger.snapshot(pid).expect("snapshot").unwrap();
        assert_eq!(
            snapshot.lifecycle,
            InitialImageCleanupLifecycleV1::TargetQuarantined
        );
        assert_eq!(snapshot.target_teardown_evidence, None);
        if with_policy {
            assert_eq!(
                snapshot.acl_frontier,
                InitialImagePolicyFrontierV1::PublishedBound
            );
            assert_eq!(
                snapshot.namespace_frontier,
                InitialImagePolicyFrontierV1::PublishedBound
            );
        }
        let mut hooks = Hooks::terminal();
        assert!(matches!(
            ledger.drive_one_due(0, &mut hooks),
            Ok(InitialImageCleanupDriveV1::Archived(_))
        ));
        assert_eq!(ledger.len(), Ok(0));
        assert_eq!(ledger.invariant(), None);
    }

    #[test]
    fn dynamic_qos_error_drop_cannot_leave_kernel_committed_scheduler_pending() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let ledger = &LEDGER;
        let pid = exact_pid(25, 1);
        drop(kernel_committed_pending(ledger, pid, true));
        assert_postcommit_drop_is_exactly_quarantined_and_reclaimable(ledger, pid, true);
    }

    #[test]
    fn root_qos_error_drop_cannot_leave_kernel_committed_scheduler_pending() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let ledger = &LEDGER;
        let pid = exact_pid(26, 1);
        drop(kernel_committed_pending(ledger, pid, false));
        assert_postcommit_drop_is_exactly_quarantined_and_reclaimable(ledger, pid, false);
    }

    #[test]
    fn dynamic_scheduler_unwind_cannot_leave_kernel_committed_scheduler_pending() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let ledger = &LEDGER;
        let pid = exact_pid(27, 1);
        let owner = kernel_committed_pending(ledger, pid, true);
        let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let owner_dropped_during_unwind = owner;
            assert_eq!(owner_dropped_during_unwind.pid, pid);
            panic!("synthetic scheduler publication unwind");
        }));
        assert!(unwind.is_err());
        assert_postcommit_drop_is_exactly_quarantined_and_reclaimable(ledger, pid, true);
    }

    #[test]
    fn bootstrap_publication_unwind_is_sticky_and_never_retries_cleanup() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let ledger = &LEDGER;
        let mut owner = bootstrap_policy_published(ledger, 2);
        owner
            .begin_bootstrap_scheduler_publication_attempt(7)
            .unwrap();
        let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _owner = owner;
            panic!("test-only lost publication return");
        }));
        assert!(unwind.is_err());
        let snapshot = ledger.snapshot(2).unwrap().unwrap();
        assert_eq!(
            snapshot.lifecycle,
            InitialImageCleanupLifecycleV1::SchedulerPublicationUnknown { delivery_epoch: 7 }
        );
        assert!(snapshot.target_teardown_evidence.is_none());
        let mut hooks = Hooks::terminal();
        for now in [0, 1000, u64::MAX] {
            assert!(matches!(
                ledger.drive_one_due(now, &mut hooks).unwrap(),
                InitialImageCleanupDriveV1::Idle
            ));
        }
        assert_eq!(
            hooks.replay_calls + hooks.observe_calls + hooks.kill_calls + hooks.reap_calls,
            0
        );
        assert_eq!(hooks.acl_calls + hooks.namespace_calls, 0);
        assert_eq!(
            ledger.snapshot(2).unwrap().unwrap().lifecycle,
            snapshot.lifecycle
        );
    }

    #[test]
    fn bootstrap_publication_unknown_rejects_old_active_receipt_without_teardown() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let ledger = &LEDGER;
        let mut owner = bootstrap_policy_published(ledger, 3);
        owner
            .begin_bootstrap_scheduler_publication_attempt(9)
            .unwrap();
        assert!(owner.publish_active().is_err());
        let inner = ledger.inner.lock();
        assert!(inner.fail_stop.is_some());
        assert!(inner.slots.iter().any(|slot| matches!(
            slot.state,
            InitialImageCleanupSlotStateV1::Entry(record)
                if record.pid == 3
                    && record.lifecycle == InitialImageCleanupLifecycleV1::SchedulerPublicationUnknown { delivery_epoch: 9 }
                    && record.target_teardown_evidence.is_none()
                    && record.structurally_valid()
        )));
        drop(inner);
        let mut hooks = Hooks::terminal();
        assert!(ledger.drive_one_due(u64::MAX, &mut hooks).is_err());
        assert_eq!(
            hooks.replay_calls + hooks.observe_calls + hooks.kill_calls + hooks.reap_calls,
            0
        );
        assert_eq!(hooks.acl_calls + hooks.namespace_calls, 0);
    }

    #[test]
    fn bootstrap_verified_return_activates_only_the_exact_pending_epoch() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let mut owner = bootstrap_policy_published(&LEDGER, 2);
        owner
            .begin_bootstrap_scheduler_publication_attempt(11)
            .unwrap();
        let publication_epoch = owner.custody_epoch();
        let receipt = owner
            .publish_bootstrap_active_after_verified_return(11)
            .unwrap();
        assert_eq!(receipt.pid, 2);
        assert_eq!(receipt.publication_epoch, publication_epoch);
        assert_eq!(
            LEDGER.snapshot(2).unwrap().unwrap().lifecycle,
            InitialImageCleanupLifecycleV1::PublishedActive
        );
        assert_eq!(LEDGER.invariant(), None);
    }

    #[test]
    fn bootstrap_verified_return_rejects_epoch_mismatch_and_retains_unknown() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let mut owner = bootstrap_policy_published(&LEDGER, 3);
        owner
            .begin_bootstrap_scheduler_publication_attempt(11)
            .unwrap();
        assert!(
            owner
                .publish_bootstrap_active_after_verified_return(12)
                .is_err()
        );
        assert_eq!(
            LEDGER.snapshot(3).unwrap().unwrap().lifecycle,
            InitialImageCleanupLifecycleV1::SchedulerPublicationUnknown { delivery_epoch: 11 }
        );
        assert_eq!(LEDGER.invariant(), None);
        let mut hooks = Hooks::terminal();
        assert!(matches!(
            LEDGER.drive_one_due(u64::MAX, &mut hooks),
            Ok(InitialImageCleanupDriveV1::Idle)
        ));
        assert_eq!(
            hooks.observe_calls + hooks.kill_calls + hooks.reap_calls + hooks.replay_calls,
            0
        );
        assert_eq!(hooks.acl_calls + hooks.namespace_calls, 0);
    }

    #[test]
    fn bootstrap_verified_return_rejects_stale_cleanup_owner_epoch() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let mut owner = bootstrap_policy_published(&LEDGER, 2);
        owner
            .begin_bootstrap_scheduler_publication_attempt(13)
            .unwrap();
        let slot = owner.slot;
        let original_epoch = owner.owner_epoch;
        owner.owner_epoch += 1;
        assert!(
            owner
                .publish_bootstrap_active_after_verified_return(13)
                .is_err()
        );
        let inner = LEDGER.inner.lock();
        assert_eq!(inner.slots[slot].owner_epoch, original_epoch);
        assert!(matches!(inner.slots[slot].state,
            InitialImageCleanupSlotStateV1::Entry(record)
                if record.lifecycle == InitialImageCleanupLifecycleV1::SchedulerPublicationUnknown { delivery_epoch: 13 }));
    }

    #[test]
    fn bootstrap_publication_attempt_rejects_invalid_epoch_and_duplicate_without_state_loss() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let mut owner = bootstrap_policy_published(&LEDGER, 2);
        for delivery_epoch in [
            0,
            abi::proc::BOOTSTRAP_INITIAL_IMAGE_DELIVERY_EPOCH_MAX_V1 + 1,
        ] {
            assert!(
                owner
                    .begin_bootstrap_scheduler_publication_attempt(delivery_epoch)
                    .is_err()
            );
            assert_eq!(
                LEDGER.snapshot(2).unwrap().unwrap().lifecycle,
                InitialImageCleanupLifecycleV1::ReservedPrecommit
            );
        }
        owner
            .begin_bootstrap_scheduler_publication_attempt(7)
            .unwrap();
        for delivery_epoch in [7, 8] {
            assert!(
                owner
                    .begin_bootstrap_scheduler_publication_attempt(delivery_epoch)
                    .is_err()
            );
            assert_eq!(
                LEDGER.snapshot(2).unwrap().unwrap().lifecycle,
                InitialImageCleanupLifecycleV1::SchedulerPublicationUnknown { delivery_epoch: 7 }
            );
        }
        drop(owner);
        assert_eq!(LEDGER.invariant(), None);
    }

    #[test]
    fn bootstrap_publication_attempt_cannot_adopt_dynamic_or_postcommit_custody() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let dynamic_pid = exact_pid(6, 1);
        let mut dynamic = armed_without_policy(&LEDGER, dynamic_pid, 0);
        assert!(
            dynamic
                .begin_bootstrap_scheduler_publication_attempt(1)
                .is_err()
        );
        assert_eq!(
            LEDGER.snapshot(dynamic_pid).unwrap().unwrap().lifecycle,
            InitialImageCleanupLifecycleV1::ReservedPrecommit
        );
        let mut committed = kernel_committed_pending(&LEDGER, 2, false);
        assert!(
            committed
                .begin_bootstrap_scheduler_publication_attempt(1)
                .is_err()
        );
        assert_eq!(
            LEDGER.snapshot(2).unwrap().unwrap().lifecycle,
            InitialImageCleanupLifecycleV1::KernelCommittedSchedulerPending
        );
    }

    #[test]
    fn bootstrap_publication_attempt_requires_published_root_policy_owner() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let mut owner = armed_without_policy(&LEDGER, 2, 0);
        assert!(
            owner
                .begin_bootstrap_scheduler_publication_attempt(1)
                .is_err()
        );
        let (prepared_acl, scope) = prepared_root_acl();
        owner.attach_root_acl_exact(prepared_acl).unwrap();
        assert!(
            owner
                .begin_bootstrap_scheduler_publication_attempt(1)
                .is_err()
        );
        assert_eq!(
            LEDGER.snapshot(2).unwrap().unwrap().lifecycle,
            InitialImageCleanupLifecycleV1::ReservedPrecommit
        );
        owner.publish_acl_exact_or_fail_stop(scope);
        owner
            .begin_bootstrap_scheduler_publication_attempt(1)
            .unwrap();
        let inner = LEDGER.inner.lock();
        assert!(matches!(
            inner.slots[owner.slot].acl_owner,
            Some(InitialImageAclCustodyV1::Cleanup(_))
        ));
        assert!(matches!(
            owner.acl_owner,
            InitialImageOwnerLocationV1::Ledger
        ));
    }

    #[test]
    fn malformed_bootstrap_publication_unknown_fails_closed_before_cleanup() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let mut owner = bootstrap_policy_published(&LEDGER, 2);
        owner
            .begin_bootstrap_scheduler_publication_attempt(1)
            .unwrap();
        let slot = owner.slot;
        drop(owner);
        {
            let mut inner = LEDGER.inner.lock();
            let InitialImageCleanupSlotStateV1::Entry(record) = &mut inner.slots[slot].state else {
                panic!("exact retained entry");
            };
            record.lifecycle =
                InitialImageCleanupLifecycleV1::SchedulerPublicationUnknown { delivery_epoch: 0 };
        }
        let mut hooks = Hooks::terminal();
        assert!(LEDGER.drive_one_due(u64::MAX, &mut hooks).is_err());
        assert!(matches!(
            LEDGER.invariant(),
            Some(InitialImageCleanupInvariantV1::InvalidPendingRecord { .. })
        ));
        assert_eq!(
            hooks.replay_calls + hooks.observe_calls + hooks.kill_calls + hooks.reap_calls,
            0
        );
        assert_eq!(hooks.acl_calls + hooks.namespace_calls, 0);
    }

    #[test]
    fn root_scheduler_unwind_cannot_leave_kernel_committed_scheduler_pending() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let ledger = &LEDGER;
        let pid = exact_pid(28, 1);
        let owner = kernel_committed_pending(ledger, pid, false);
        let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let owner_dropped_during_unwind = owner;
            assert_eq!(owner_dropped_during_unwind.pid, pid);
            panic!("synthetic scheduler publication unwind");
        }));
        assert!(unwind.is_err());
        assert_postcommit_drop_is_exactly_quarantined_and_reclaimable(ledger, pid, false);
    }

    #[test]
    fn namespace_published_then_kernel_error_drop_preserves_mixed_frontier_until_reap() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let ledger = &LEDGER;
        let pid = exact_pid(18, 1);
        let mut armed = armed_with_policy(ledger, pid, 51);
        let key = armed.policy_key.expect("dynamic policy key");
        armed.publish_namespace_exact_or_fail_stop(
            NamespaceLeaseIdentityV1 {
                namespace_id: key.namespace_id,
                generation: key.generation,
            },
            pid,
            key.plan_digest,
        );

        let pending = ledger.snapshot(pid).expect("snapshot").unwrap();
        assert_eq!(
            pending.lifecycle,
            InitialImageCleanupLifecycleV1::PolicyBoundCommitPending
        );
        assert_eq!(
            pending.acl_frontier,
            InitialImagePolicyFrontierV1::PreparedDropQuarantine
        );
        assert_eq!(
            pending.namespace_frontier,
            InitialImagePolicyFrontierV1::PublishedBound
        );

        // Models a later ACL/Kernel error unwinding the infallible binding
        // receipt. The namespace is already Published and must never be
        // reconstructed as a prepared-owner quarantine.
        drop(armed);
        let quarantined = ledger.snapshot(pid).expect("snapshot").unwrap();
        assert_eq!(
            quarantined.lifecycle,
            InitialImageCleanupLifecycleV1::TargetQuarantined
        );
        assert_eq!(
            quarantined.acl_frontier,
            InitialImagePolicyFrontierV1::PreparedDropQuarantine
        );
        assert_eq!(
            quarantined.namespace_frontier,
            InitialImagePolicyFrontierV1::PublishedBound
        );

        let mut hooks = Hooks::terminal();
        hooks.reap = InitialImageTargetReapV1::Pending;
        let first = ledger
            .drive_one_due(51, &mut hooks)
            .expect("target teardown remains pending");
        assert!(matches!(
            first,
            InitialImageCleanupDriveV1::RetryScheduled(_)
        ));
        assert_eq!(hooks.acl_calls, 0);
        assert_eq!(hooks.namespace_calls, 0);

        hooks.reap = InitialImageTargetReapV1::Terminal;
        assert!(matches!(
            ledger.drive_one_due(51 + RETRY_BASE_MS_V1, &mut hooks),
            Ok(InitialImageCleanupDriveV1::Archived(_))
        ));
        assert_eq!(hooks.acl_calls, 1);
        assert_eq!(hooks.prepared_namespace_calls, 0);
        assert_eq!(hooks.published_namespace_calls, 1);
    }

    #[test]
    fn acl_published_then_kernel_error_drop_preserves_mixed_frontier() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let ledger = &LEDGER;
        let pid = exact_pid(19, 1);
        let mut armed = armed_with_policy(ledger, pid, 63);
        let key = armed.policy_key.expect("dynamic policy key");
        armed.publish_acl_exact_or_fail_stop(acl_scope_for_key(key));
        drop(armed);

        let quarantined = ledger.snapshot(pid).expect("snapshot").unwrap();
        assert_eq!(
            quarantined.lifecycle,
            InitialImageCleanupLifecycleV1::TargetQuarantined
        );
        assert_eq!(
            quarantined.acl_frontier,
            InitialImagePolicyFrontierV1::PublishedBound
        );
        assert_eq!(
            quarantined.namespace_frontier,
            InitialImagePolicyFrontierV1::PreparedDropQuarantine
        );

        let mut hooks = Hooks::terminal();
        hooks.observe = InitialImageTargetObservationV1::NotFound;
        assert!(matches!(
            ledger.drive_one_due(63, &mut hooks),
            Ok(InitialImageCleanupDriveV1::Archived(_))
        ));
        assert_eq!(hooks.acl_calls, 1);
        assert_eq!(hooks.prepared_namespace_calls, 1);
        assert_eq!(hooks.published_namespace_calls, 0);
    }

    #[test]
    fn publish_active_frontier_mismatch_retains_exact_target_quarantine() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let ledger = &LEDGER;
        let pid = exact_pid(20, 1);
        let mut armed = armed_with_policy(ledger, pid, 79);
        let ledger_slot = armed.slot;
        let key = armed.policy_key.expect("dynamic policy key");
        armed.publish_namespace_exact_or_fail_stop(
            NamespaceLeaseIdentityV1 {
                namespace_id: key.namespace_id,
                generation: key.generation,
            },
            pid,
            key.plan_digest,
        );

        // ACL is still prepared, so Kernel-success publication is an internal
        // protocol mismatch. The consumed owner must not deactivate before
        // exact TargetQuarantined custody is installed.
        assert!(matches!(
            armed.publish_active(),
            Err(InitialImageCleanupErrorV1::LedgerFailStopped(_))
        ));
        let inner = ledger.inner.lock();
        let InitialImageCleanupSlotStateV1::Entry(record) = inner.slots[ledger_slot].state else {
            panic!("exact cleanup entry must remain resident")
        };
        assert_eq!(record.pid, pid);
        assert_eq!(
            record.lifecycle,
            InitialImageCleanupLifecycleV1::TargetQuarantined
        );
        assert_eq!(
            record.acl_frontier,
            InitialImagePolicyFrontierV1::PreparedDropQuarantine
        );
        assert_eq!(
            record.namespace_frontier,
            InitialImagePolicyFrontierV1::PublishedBound
        );
        assert!(inner.fail_stop.is_some());
    }

    #[test]
    fn policy_publication_mark_errors_record_bound_fact_before_fail_stop() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let ledger = &LEDGER;
        let pid = exact_pid(21, 1);
        let mut armed = armed_with_policy(ledger, pid, 83);
        let ledger_slot = armed.slot;
        {
            let mut inner = ledger.inner.lock();
            inner.fail_stop = Some(InitialImageCleanupInvariantV1::CustodyEpochExhausted {
                slot: ledger_slot,
                pid,
            });
        }

        // These calls model already-completed exact registry publications.
        // Even though the ledger was independently fail-stopped, neither
        // typed transition may leave a false PreparedDropQuarantine frontier.
        let key = armed.policy_key.expect("dynamic policy key");
        let namespace_publish = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            armed.publish_namespace_exact_or_fail_stop(
                NamespaceLeaseIdentityV1 {
                    namespace_id: key.namespace_id,
                    generation: key.generation,
                },
                pid,
                key.plan_digest,
            );
        }));
        assert!(
            namespace_publish.is_err(),
            "ledger fail-stop must propagate"
        );
        let acl_publish = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            armed.publish_acl_exact_or_fail_stop(acl_scope_for_key(key));
        }));
        assert!(acl_publish.is_err(), "ledger fail-stop must propagate");

        let inner = ledger.inner.lock();
        let InitialImageCleanupSlotStateV1::Entry(record) = inner.slots[ledger_slot].state else {
            panic!("exact cleanup entry must remain resident")
        };
        assert_eq!(
            record.lifecycle,
            InitialImageCleanupLifecycleV1::TargetQuarantined
        );
        assert_eq!(
            record.acl_frontier,
            InitialImagePolicyFrontierV1::PublishedBound
        );
        assert_eq!(
            record.namespace_frontier,
            InitialImagePolicyFrontierV1::PublishedBound
        );
        drop(inner);
        drop(armed);
    }

    #[test]
    fn published_active_terminal_is_observed_without_stealing_client_status() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let ledger = &LEDGER;
        let pid = exact_pid(8, 1);
        let receipt = publish(ledger, pid, true);
        let active = ledger.snapshot(pid).expect("snapshot").unwrap();
        assert_eq!(
            active.lifecycle,
            InitialImageCleanupLifecycleV1::PublishedActive
        );
        assert_eq!(active.policy_key, receipt.policy_key);
        assert_eq!(
            active.acl_frontier,
            InitialImagePolicyFrontierV1::PublishedBound
        );

        let mut hooks = Hooks::terminal();
        assert!(matches!(
            ledger.drive_one_due(PUBLISHED_ACTIVE_OBSERVE_BASE_MS_V1, &mut hooks),
            Ok(InitialImageCleanupDriveV1::Archived(_))
        ));
        assert_eq!(hooks.observe_calls, 1);
        assert_eq!(hooks.kill_calls, 0);
        assert_eq!(hooks.reap_calls, 1);
        assert_eq!(hooks.observe_calls_mode, 1);
        assert_eq!(hooks.acl_calls, 1);
        assert_eq!(hooks.namespace_calls, 1);
        assert_eq!(hooks.acl_calls, 1);
        assert_eq!(hooks.prepared_namespace_calls, 0);
        assert_eq!(hooks.published_namespace_calls, 1);
    }

    #[test]
    fn published_live_target_is_never_killed_and_later_terminal_is_reclaimed() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(1);
        let ledger = &LEDGER;
        let pid = exact_pid(13, 1);
        publish(ledger, pid, true);
        let mut hooks = Hooks::terminal();
        hooks.observe = InitialImageTargetObservationV1::Live;

        assert_eq!(
            ledger.drive_one_due(PUBLISHED_ACTIVE_OBSERVE_BASE_MS_V1 - 1, &mut hooks),
            Ok(InitialImageCleanupDriveV1::Idle)
        );
        let first = ledger
            .drive_one_due(PUBLISHED_ACTIVE_OBSERVE_BASE_MS_V1, &mut hooks)
            .expect("active observation");
        let InitialImageCleanupDriveV1::RetryScheduled(snapshot) = first else {
            panic!("expected retained live target: {first:?}");
        };
        assert_eq!(
            snapshot.lifecycle,
            InitialImageCleanupLifecycleV1::PublishedActive
        );
        assert_eq!(snapshot.retry.attempts, 1);
        assert!(snapshot.retry.retry_threshold_reached);
        assert_eq!(
            snapshot.retry.last_reason,
            Some(InitialImageCleanupRetryReasonV1::PublishedTargetStillLive)
        );
        assert_eq!(snapshot.retry.next_retry_ms, 2_000);
        assert_eq!(hooks.kill_calls, 0);
        assert_eq!(hooks.reap_calls, 0);
        assert_eq!(ledger.len(), Ok(1));

        assert_eq!(
            ledger.drive_one_due(1_999, &mut hooks),
            Ok(InitialImageCleanupDriveV1::Idle)
        );
        hooks.observe = InitialImageTargetObservationV1::Terminal;
        assert!(matches!(
            ledger.drive_one_due(2_000, &mut hooks),
            Ok(InitialImageCleanupDriveV1::Archived(_))
        ));
        assert_eq!(hooks.kill_calls, 0);
        assert_eq!(hooks.reap_calls, 1);
        assert_eq!(hooks.acl_calls, 1);
        assert_eq!(hooks.namespace_calls, 1);
        assert_eq!(ledger.len(), Ok(0));
    }

    #[test]
    fn published_input_waits_for_parent_retirement_without_kill_or_reap() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(1);
        let (plan, root, projection) =
            crate::iommu_bootstrap::modeled_input_projection_fixture_for_test();
        projection.bind_created_root(root, &plan).unwrap();
        projection
            .project_all_with(crate::iommu_bootstrap::modeled_input_projection_outcome_for_test)
            .unwrap();
        publish(&LEDGER, 2, false);
        {
            let mut inner = LEDGER.inner.lock();
            let index = inner
                .slots
                .iter()
                .position(|slot| {
                    matches!(slot.state,
                InitialImageCleanupSlotStateV1::Entry(record) if record.pid == 2)
                })
                .unwrap();
            inner.slots[index].endpoint_projection_owner = Some(Arc::new(projection));
        }
        let mut hooks = Hooks::terminal();
        hooks.observe = InitialImageTargetObservationV1::Live;
        assert!(matches!(
            LEDGER.drive_one_due(PUBLISHED_ACTIVE_OBSERVE_BASE_MS_V1, &mut hooks),
            Ok(InitialImageCleanupDriveV1::RetryScheduled(_))
        ));
        assert_eq!(hooks.observe_calls, 1);
        assert_eq!(hooks.kill_calls + hooks.reap_calls + hooks.binding_calls, 0);
        assert_eq!(LEDGER.invariant(), None);
    }

    #[test]
    fn observed_terminal_cannot_reclaim_policy_before_exact_reap_frontier() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let ledger = &LEDGER;
        let pid = exact_pid(15, 1);
        publish(ledger, pid, true);
        let mut hooks = Hooks::terminal();
        hooks.reap = InitialImageTargetReapV1::Pending;

        let result = ledger
            .drive_one_due(PUBLISHED_ACTIVE_OBSERVE_BASE_MS_V1, &mut hooks)
            .expect("terminal observation");
        let InitialImageCleanupDriveV1::RetryScheduled(snapshot) = result else {
            panic!("reap must remain pending: {result:?}");
        };
        assert_eq!(
            snapshot.lifecycle,
            InitialImageCleanupLifecycleV1::PublishedActive
        );
        assert_eq!(snapshot.target_teardown_evidence, None);
        assert_eq!(hooks.reap_calls, 1);
        assert_eq!(hooks.acl_calls, 0);
        assert_eq!(hooks.namespace_calls, 0);

        hooks.reap = InitialImageTargetReapV1::Terminal;
        assert!(matches!(
            ledger.drive_one_due(2_000, &mut hooks),
            Ok(InitialImageCleanupDriveV1::Archived(_))
        ));
    }

    #[test]
    fn publication_receipt_survives_active_observation_processing_custody() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let ledger = &LEDGER;
        let pid = exact_pid(14, 1);
        let receipt = publish(ledger, pid, true);
        let mut hooks = Hooks::terminal();
        hooks.observe = InitialImageTargetObservationV1::Live;
        assert!(matches!(
            ledger.drive_one_due(PUBLISHED_ACTIVE_OBSERVE_BASE_MS_V1, &mut hooks),
            Ok(InitialImageCleanupDriveV1::RetryScheduled(_))
        ));

        assert_eq!(
            ledger.quarantine_published_unknown_outcome_exact(receipt, 1_500),
            Ok(InitialImageCleanupInsertV1::Transitioned)
        );
        hooks.observe = InitialImageTargetObservationV1::Terminal;
        assert!(matches!(
            ledger.drive_one_due(1_500, &mut hooks),
            Ok(InitialImageCleanupDriveV1::Archived(_))
        ));
    }

    #[test]
    fn stale_publication_receipt_cannot_touch_replacement_pid_generation() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let ledger = &LEDGER;
        let first_pid = exact_pid(16, 1);
        let stale = publish(ledger, first_pid, false);
        assert_eq!(
            ledger.quarantine_published_unknown_outcome_exact(stale, 0),
            Ok(InitialImageCleanupInsertV1::Transitioned)
        );
        let mut hooks = Hooks::terminal();
        hooks.observe = InitialImageTargetObservationV1::NotFound;
        assert!(matches!(
            ledger.drive_one_due(0, &mut hooks),
            Ok(InitialImageCleanupDriveV1::Archived(_))
        ));

        let replacement_pid = exact_pid(16, 2);
        publish(ledger, replacement_pid, false);
        assert!(matches!(
            ledger.quarantine_published_unknown_outcome_exact(stale, 0),
            Err(InitialImageCleanupErrorV1::StalePublishedReceipt { pid, .. })
                if pid == first_pid
        ));
        assert_eq!(
            ledger
                .snapshot(replacement_pid)
                .expect("replacement snapshot")
                .unwrap()
                .lifecycle,
            InitialImageCleanupLifecycleV1::PublishedActive
        );
    }

    #[test]
    fn normal_teardown_without_policy_archives_in_place() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let ledger = &LEDGER;
        let pid = exact_pid(9, 1);
        publish(ledger, pid, false);
        let mut hooks = Hooks::terminal();
        assert!(matches!(
            ledger.drive_one_due(PUBLISHED_ACTIVE_OBSERVE_BASE_MS_V1, &mut hooks),
            Ok(InitialImageCleanupDriveV1::Archived(_))
        ));
        assert_eq!(hooks.reap_calls, 1);
        assert_eq!(ledger.len(), Ok(0));
    }

    #[test]
    fn published_owner_drop_shape_is_deny_closed_and_fail_stops() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let ledger = &LEDGER;
        let pid = exact_pid(10, 1);
        let owner = armed_without_policy(ledger, pid, 0);
        {
            let mut inner = ledger.inner.lock();
            let InitialImageCleanupSlotStateV1::Entry(mut record) = inner.slots[owner.slot].state
            else {
                panic!("reserved entry")
            };
            record.lifecycle = InitialImageCleanupLifecycleV1::PublishedActive;
            inner.slots[owner.slot].state = InitialImageCleanupSlotStateV1::Entry(record);
        }
        drop(owner);
        assert!(matches!(
            ledger.invariant(),
            Some(InitialImageCleanupInvariantV1::PublishedOwnerDropped { .. })
        ));
    }

    #[test]
    fn live_target_is_killed_reaped_then_exact_policy_is_reclaimed() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let ledger = &LEDGER;
        let pid = exact_pid(abi::proc::PID_RESERVED_SERVICE_BOUND_V1 as u32, 1);
        let policy_receipt = publish_then_quarantine(&ledger, pid, true, 0);
        let mut hooks = Hooks::terminal();
        hooks.observe = InitialImageTargetObservationV1::Live;

        let result = ledger.drive_one_due(0, &mut hooks).expect("cleanup drive");
        let InitialImageCleanupDriveV1::Archived(receipt) = result else {
            panic!("expected archive: {result:?}");
        };
        assert_eq!(receipt.pid, pid);
        assert_eq!(receipt.policy_key, policy_receipt.policy_key);
        assert_eq!(
            receipt.target_teardown_evidence,
            InitialImageTargetTeardownEvidenceV1::CompletionTerminal
        );
        assert!(receipt.acl_reclaimed);
        assert!(receipt.namespace_reclaimed);
        assert_eq!(hooks.observe_calls, 1);
        assert_eq!(hooks.kill_calls, 1);
        assert_eq!(hooks.reap_calls, 1);
        assert_eq!(hooks.acl_calls, 1);
        assert_eq!(hooks.namespace_calls, 1);
        assert_eq!(ledger.len(), Ok(0));
    }

    #[test]
    fn retry_threshold_is_metadata_and_never_evicts_pending_cleanup() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(1);
        let ledger = &LEDGER;
        let pid = exact_pid(7, 1);
        publish_then_quarantine(&ledger, pid, false, 0);
        let mut hooks = Hooks::terminal();
        hooks.observe = InitialImageTargetObservationV1::RetryableFailure { code: 9 };

        let first = ledger.drive_one_due(0, &mut hooks).expect("first retry");
        let InitialImageCleanupDriveV1::RetryScheduled(snapshot) = first else {
            panic!("expected retry: {first:?}");
        };
        assert_eq!(snapshot.retry.attempts, 1);
        assert!(snapshot.retry.retry_threshold_reached);
        assert_eq!(snapshot.retry.next_retry_ms, RETRY_BASE_MS_V1);
        assert_eq!(
            ledger.drive_one_due(24, &mut hooks),
            Ok(InitialImageCleanupDriveV1::Idle)
        );

        hooks.observe = InitialImageTargetObservationV1::Terminal;
        assert!(matches!(
            ledger.drive_one_due(RETRY_BASE_MS_V1, &mut hooks),
            Ok(InitialImageCleanupDriveV1::Archived(_))
        ));
    }

    #[test]
    fn fixed_capacity_reservation_exhaustion_is_reversible_before_pid_binding() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let ledger = &LEDGER;
        for slot in 1..abi::proc::PID_SLOT_COUNT_V1 as u32 {
            let generation = if slot < abi::proc::PID_RESERVED_SERVICE_BOUND_V1 as u32 {
                0
            } else {
                1
            };
            let pid = exact_pid(slot, generation);
            publish(&ledger, pid, false);
        }
        assert_eq!(ledger.len(), Ok(abi::proc::PID_SLOT_COUNT_V1 - 1));
        let replacement_capacity = ledger
            .reserve_capacity()
            .expect("reserve remaining fixed capacity");
        assert_eq!(ledger.len(), Ok(abi::proc::PID_SLOT_COUNT_V1));
        assert!(matches!(
            ledger.reserve_capacity(),
            Err(InitialImageCleanupErrorV1::CapacityExhausted)
        ));
        drop(replacement_capacity);
        assert_eq!(ledger.len(), Ok(abi::proc::PID_SLOT_COUNT_V1 - 1));
        let invalid_capacity = ledger
            .reserve_capacity()
            .expect("reserve invalid-PID probe");
        assert!(matches!(
            invalid_capacity.bind_target_exact(0, 0),
            Err(InitialImageCleanupErrorV1::InvalidPid { pid: 0 })
        ));
    }

    #[test]
    fn stale_processing_rejoin_fail_stops_the_whole_ledger() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let ledger = &LEDGER;
        let pid = exact_pid(8, 1);
        publish_then_quarantine(&ledger, pid, false, 0);
        let processing = ledger.take_due(0).expect("take due").expect("processing");
        {
            let mut inner = ledger.inner.lock();
            inner.slots[processing.slot].state =
                InitialImageCleanupSlotStateV1::Processing(InitialImageProcessingMarkerV1 {
                    custody_epoch: processing.custody_epoch + 1,
                    record: processing.record,
                });
        }
        let outcome = InitialImageProcessingOutcomeV1::Retry {
            record: processing.record,
            reason: InitialImageCleanupRetryReasonV1::TargetObservationPending,
        };
        let result = ledger.finish_processing(processing, outcome, 0);
        assert!(matches!(
            result,
            Err(InitialImageCleanupErrorV1::LedgerFailStopped(
                InitialImageCleanupInvariantV1::StaleProcessingRejoin { .. }
            ))
        ));
        assert!(matches!(
            ledger.invariant(),
            Some(InitialImageCleanupInvariantV1::StaleProcessingRejoin { .. })
        ));
    }

    #[test]
    fn distinct_pid_generations_coexist_without_stale_identity_aliasing() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let ledger = &LEDGER;
        let first = exact_pid(9, 1);
        let replacement = exact_pid(9, 2);
        publish(&ledger, first, false);
        let replacement_owner = armed_without_policy(ledger, replacement, 0);
        assert_eq!(
            ledger.snapshot(replacement).expect("snapshot").unwrap().pid,
            replacement
        );
        assert_eq!(
            ledger.snapshot(first).expect("snapshot").unwrap().pid,
            first
        );
        assert!(matches!(
            ledger
                .reserve_capacity()
                .expect("reserve duplicate identity probe")
                .bind_target_exact(first, 0),
            Err(InitialImageCleanupErrorV1::SlotOccupied { resident_pid })
                if resident_pid == first
        ));
        drop(replacement_owner);
    }

    #[test]
    fn partial_policy_cleanup_tracks_each_destructive_operation_once() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let ledger = &LEDGER;
        let pid = exact_pid(10, 1);
        publish_then_quarantine(&ledger, pid, true, 0);
        let mut hooks = Hooks::terminal();
        hooks.namespace = InitialImagePolicyReclaimV1::Pending;

        let first = ledger
            .drive_one_due(0, &mut hooks)
            .expect("partial cleanup");
        let InitialImageCleanupDriveV1::RetryScheduled(snapshot) = first else {
            panic!("expected policy retry: {first:?}");
        };
        assert_eq!(
            snapshot.lifecycle,
            InitialImageCleanupLifecycleV1::PolicyReclaimPending
        );
        assert!(snapshot.target_teardown_evidence.is_some());
        assert!(snapshot.acl_reclaimed);
        assert!(!snapshot.namespace_reclaimed);
        assert_eq!(hooks.acl_calls, 1);
        assert_eq!(hooks.namespace_calls, 1);

        hooks.namespace = InitialImagePolicyReclaimV1::Complete;
        assert!(matches!(
            ledger.drive_one_due(RETRY_BASE_MS_V1, &mut hooks),
            Ok(InitialImageCleanupDriveV1::Archived(_))
        ));
        assert_eq!(hooks.observe_calls, 1, "target teardown is not repeated");
        assert_eq!(hooks.acl_calls, 1, "completed ACL reclaim is not repeated");
        assert_eq!(hooks.namespace_calls, 2);
    }

    #[test]
    fn cleanup_hook_unwind_restores_entry_owner_and_last_durable_frontier() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let ledger = &LEDGER;
        let pid = exact_pid(29, 1);
        publish_then_quarantine(ledger, pid, true, 0);
        let mut hooks = Hooks::terminal();
        hooks.panic_on_namespace_readiness = true;

        let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = ledger.drive_one_due(0, &mut hooks);
        }));
        assert!(unwind.is_err());

        let restored = ledger.snapshot(pid).expect("restored snapshot").unwrap();
        assert!(!restored.processing);
        assert_eq!(
            restored.lifecycle,
            InitialImageCleanupLifecycleV1::PolicyReclaimPending
        );
        assert!(restored.target_teardown_evidence.is_some());
        assert_eq!(
            restored.acl_frontier,
            InitialImagePolicyFrontierV1::Reclaimed,
            "ACL effect must be persisted before the namespace hook"
        );
        assert_eq!(
            restored.namespace_frontier,
            InitialImagePolicyFrontierV1::PublishedBound
        );
        assert_eq!(ledger.invariant(), None);

        hooks.panic_on_namespace_readiness = false;
        assert!(matches!(
            ledger.drive_one_due(0, &mut hooks),
            Ok(InitialImageCleanupDriveV1::Archived(_))
        ));
        assert_eq!(ledger.len(), Ok(0));
    }

    #[test]
    fn acl_retry_retains_both_linear_owners_until_exact_acl_reclaim_completes() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let ledger = &LEDGER;
        let pid = exact_pid(24, 1);
        publish_then_quarantine(ledger, pid, true, 0);
        let mut hooks = Hooks::terminal();
        hooks.acl = InitialImagePolicyReclaimV1::Pending;

        let first = ledger.drive_one_due(0, &mut hooks).expect("ACL retry");
        let InitialImageCleanupDriveV1::RetryScheduled(snapshot) = first else {
            panic!("expected retained ACL retry: {first:?}");
        };
        assert_eq!(
            snapshot.retry.last_reason,
            Some(InitialImageCleanupRetryReasonV1::AclReclaimPending)
        );
        assert!(!snapshot.acl_reclaimed);
        assert!(!snapshot.namespace_reclaimed);
        assert_eq!(hooks.acl_calls, 1);
        assert_eq!(hooks.namespace_calls, 0);

        hooks.acl = InitialImagePolicyReclaimV1::Complete;
        assert!(matches!(
            ledger.drive_one_due(RETRY_BASE_MS_V1, &mut hooks),
            Ok(InitialImageCleanupDriveV1::Archived(_))
        ));
        assert_eq!(hooks.observe_calls, 1, "target teardown is not repeated");
        assert_eq!(hooks.acl_calls, 2);
        assert_eq!(hooks.namespace_calls, 1);
        assert_eq!(ledger.len(), Ok(0));
    }

    #[test]
    fn no_policy_key_archives_immediately_after_target_teardown() {
        static LEDGER: InitialImageCleanupLedgerV1 = InitialImageCleanupLedgerV1::new(3);
        let ledger = &LEDGER;
        let pid = exact_pid(11, 1);
        publish_then_quarantine(&ledger, pid, false, 0);
        let mut hooks = Hooks::terminal();

        let result = ledger.drive_one_due(0, &mut hooks).expect("cleanup drive");
        let InitialImageCleanupDriveV1::Archived(receipt) = result else {
            panic!("expected archive: {result:?}");
        };
        assert_eq!(receipt.policy_key, None);
        assert!(receipt.acl_reclaimed);
        assert!(receipt.namespace_reclaimed);
        assert_eq!(hooks.acl_calls, 0);
        assert_eq!(hooks.namespace_calls, 0);
        assert_eq!(ledger.len(), Ok(0));
    }
}
