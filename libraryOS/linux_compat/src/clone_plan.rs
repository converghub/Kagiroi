//! Linux clone/clone3 flag interpretation for the A4.2 ThreadClone contract
//! (`docs/plans/linux-process-lifecycle-transport-v1.md` section 7.2).
//!
//! Pure LinuxCompat policy. It maps the raw syscall arguments that the Kernel
//! copied into the opaque ThreadClone policy payload, plus registry-derived
//! parent facts, to the policy half of the policy-free
//! `ExecutionCloneMechanismPlanPayloadV1`, or to a Linux errno. It performs no
//! transport and grants no authority: the plan is copied correlation data that
//! the Kernel validates against its captured origin. Its single production
//! caller is the LinuxCompat lifecycle endpoint's ThreadClone serve path; the
//! Kernel publishes no ThreadClone offer before the A4.2-5 cutover.
//!
//! The accepted flag set and the per-mode restrictions mirror the pre-cutover
//! Kernel interpretation (`linux_clone_mode_from_flags`), tightened only where
//! Linux itself rejects a combination (thread without a shared signal table,
//! clone3 signal/stack rules), where the frozen plan ABI cannot express the
//! request (a shared-root child that does not park its parent), or where the
//! transitional Kernel mirror cannot (a thread without CLONE_FILES).
#![allow(dead_code)]

use abi::errno::{EAGAIN, EINVAL};
use abi::execution_lifecycle_clone::{
    EXECUTION_CLONE_MECHANISM_PLAN_PAYLOAD_SIZE_V1, EXECUTION_CLONE_PAYLOAD_VERSION_V1,
    EXECUTION_CLONE_PLAN_SET_TLS_V1, EXECUTION_CLONE_RESOURCE_INHERIT_DELEGABLE_CAPS_V1,
    EXECUTION_CLONE_RESOURCE_INHERIT_LOG_ROUTE_V1, EXECUTION_CLONE_RESOURCE_INHERIT_NAMESPACE_V1,
    EXECUTION_CLONE_RESOURCE_INHERIT_SCHED_CONFIG_V1, EXECUTION_CLONE_RESOURCE_LINUX_COPY_FILES_V1,
    EXECUTION_CLONE_RESOURCE_LINUX_SHARE_FILES_V1, EXECUTION_CLONE_RESOURCE_LINUX_SHARE_FS_V1,
    EXECUTION_CLONE_RESOURCE_LINUX_SHARE_SIGHAND_V1,
    EXECUTION_CLONE_RESOURCE_LINUX_SHARE_SYSVSEM_V1, ExecutionCloneAddressSpaceModeV1,
    ExecutionCloneMechanismPlanPayloadV1, ExecutionCloneParentDispositionV1,
    ExecutionCloneValidationErrorV1, ExecutionLifecycleThreadClonePolicyPayloadV1,
    LINUX_CLONE_SYSCALL_NR_V1, LINUX_CLONE3_SYSCALL_NR_V1,
    validate_execution_clone_mechanism_plan_payload_v1, validate_thread_clone_policy_payload_v1,
};
use abi::proc::{exact_pid_identity_is_valid_v1, is_dynamic_pid_v1};
use abi::proof::Digest256;

/// Linux uapi clone flag values. Only this module interprets them.
pub(crate) const LINUX_CLONE_CSIGNAL_V1: u64 = 0x0000_00ff;
pub(crate) const LINUX_CLONE_VM_V1: u64 = 0x0000_0100;
pub(crate) const LINUX_CLONE_FS_V1: u64 = 0x0000_0200;
pub(crate) const LINUX_CLONE_FILES_V1: u64 = 0x0000_0400;
pub(crate) const LINUX_CLONE_SIGHAND_V1: u64 = 0x0000_0800;
pub(crate) const LINUX_CLONE_VFORK_V1: u64 = 0x0000_4000;
pub(crate) const LINUX_CLONE_THREAD_V1: u64 = 0x0001_0000;
pub(crate) const LINUX_CLONE_SYSVSEM_V1: u64 = 0x0004_0000;
pub(crate) const LINUX_CLONE_SETTLS_V1: u64 = 0x0008_0000;
pub(crate) const LINUX_CLONE_PARENT_SETTID_V1: u64 = 0x0010_0000;
pub(crate) const LINUX_CLONE_CHILD_CLEARTID_V1: u64 = 0x0020_0000;
pub(crate) const LINUX_CLONE_DETACHED_V1: u64 = 0x0040_0000;
pub(crate) const LINUX_CLONE_CHILD_SETTID_V1: u64 = 0x0100_0000;

pub(crate) const LINUX_CLONE_NEWPID_V1: u64 = 0x2000_0000;
pub(crate) const LINUX_CLONE_NEWUSER_V1: u64 = 0x1000_0000;
pub(crate) const LINUX_CLONE_SUPPORTED_FLAGS_V1: u64 = LINUX_CLONE_NEWPID_V1
    | LINUX_CLONE_NEWUSER_V1
    | LINUX_CLONE_VM_V1
    | LINUX_CLONE_FS_V1
    | LINUX_CLONE_FILES_V1
    | LINUX_CLONE_SIGHAND_V1
    | LINUX_CLONE_VFORK_V1
    | LINUX_CLONE_THREAD_V1
    | LINUX_CLONE_SYSVSEM_V1
    | LINUX_CLONE_SETTLS_V1
    | LINUX_CLONE_PARENT_SETTID_V1
    | LINUX_CLONE_CHILD_CLEARTID_V1
    | LINUX_CLONE_DETACHED_V1
    | LINUX_CLONE_CHILD_SETTID_V1;

/// A shared-root new group is only the vfork / posix_spawn shape.
const LINUX_CLONE_SHARED_ROOT_NEW_GROUP_FLAGS_V1: u64 = LINUX_CLONE_VM_V1 | LINUX_CLONE_VFORK_V1;

/// A copy-on-write child keeps the pre-cutover fork-like set; CLONE_VFORK only
/// selects parent parking.
const LINUX_CLONE_COPY_ON_WRITE_FLAGS_V1: u64 = LINUX_CLONE_NEWPID_V1
    | LINUX_CLONE_NEWUSER_V1
    | LINUX_CLONE_VFORK_V1
    | LINUX_CLONE_CHILD_SETTID_V1
    | LINUX_CLONE_CHILD_CLEARTID_V1;

/// AArch64 `_NSIG`. Exit signals above it name no deliverable signal.
const LINUX_MAX_SIGNAL_V1: u64 = 64;

const LINUX_MAX_ERRNO_V1: u16 = 4095;

const LINUX_CLONE_ALWAYS_INHERITED_RESOURCES_V1: u32 = EXECUTION_CLONE_RESOURCE_INHERIT_NAMESPACE_V1
    | EXECUTION_CLONE_RESOURCE_INHERIT_LOG_ROUTE_V1
    | EXECUTION_CLONE_RESOURCE_INHERIT_SCHED_CONFIG_V1
    | EXECUTION_CLONE_RESOURCE_INHERIT_DELEGABLE_CAPS_V1;

/// Positive Linux errno carried by a ThreadClone Reject decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LinuxCloneErrnoV1(u16);

impl LinuxCloneErrnoV1 {
    pub(crate) const EINVAL: Self = Self(EINVAL as u16);
    /// Registry conflict or capacity: the parent may retry the clone.
    pub(crate) const EAGAIN: Self = Self(EAGAIN as u16);

    pub(crate) const fn new(errno: isize) -> Option<Self> {
        if errno > 0 && errno <= LINUX_MAX_ERRNO_V1 as isize {
            Some(Self(errno as u16))
        } else {
            None
        }
    }

    pub(crate) const fn get(self) -> u16 {
        self.0
    }

    /// `ExecutionLifecycleEndpointDecisionV1.reserved1` carries `-errno` as a
    /// two's-complement `u32` for a ThreadClone Reject (section 7.2).
    pub(crate) const fn decision_word(self) -> u32 {
        (-(self.0 as i32)) as u32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LinuxClonePlanErrorV1 {
    /// Linux-visible policy rejection; the parent resumes with `-errno`.
    Errno(LinuxCloneErrnoV1),
    /// The Kernel-filled payload is not a mechanically valid policy payload.
    /// This is never a Linux verdict and never reaches a Reject decision.
    MalformedPayload(ExecutionCloneValidationErrorV1),
    /// Registry-derived parent facts are not exact live identities.
    InvalidParentFacts,
}

const fn reject(errno: LinuxCloneErrnoV1) -> LinuxClonePlanErrorV1 {
    LinuxClonePlanErrorV1::Errno(errno)
}

/// Facts LinuxCompat already owns about the parent's live thread group. They
/// come from the exact registry record of the calling thread, never from the
/// Kernel or from Proc statistics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LinuxCloneParentFactsV1 {
    /// TGID of the calling (parent) thread.
    pub(crate) parent_tgid: u32,
    /// Linux parent of the calling thread group: the PID 1 reaper placeholder
    /// or an exact live TGID.
    pub(crate) parent_group_parent: u32,
}

/// Exact correlation values that bind a policy decision to one delivered
/// offer and one LinuxCompat registration. They carry no Linux policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LinuxClonePlanCorrelationV1 {
    pub(crate) registry_generation: u64,
    pub(crate) topology_sequence: u64,
    pub(crate) endpoint_binding_generation: u64,
    pub(crate) mechanism_receipt_digest: Digest256,
    pub(crate) policy_envelope_digest: Digest256,
    pub(crate) offer_digest: Digest256,
}

/// Policy half of one clone mechanism plan. Fields are private: the only
/// producer is `plan_linux_clone_v1`, and the only consumer projection is
/// the validated ABI payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LinuxClonePlanPolicyV1 {
    child_pid: u32,
    parent_pid: u32,
    address_space_mode: ExecutionCloneAddressSpaceModeV1,
    parent_disposition: ExecutionCloneParentDispositionV1,
    resource_operation_mask: u32,
    linux_group_id: u32,
    linux_parent_group_id: u32,
    child_stack: u64,
    child_tls: u64,
    parent_tid_addr: u64,
    child_tid_addr: u64,
    clear_child_tid_addr: u64,
    parent_tid_value: u32,
    child_tid_value: u32,
    exit_signal: u32,
    plan_bits: u32,
}

impl LinuxClonePlanPolicyV1 {
    pub(crate) const fn child_pid(&self) -> u32 {
        self.child_pid
    }

    pub(crate) const fn parent_pid(&self) -> u32 {
        self.parent_pid
    }

    pub(crate) const fn address_space_mode(&self) -> ExecutionCloneAddressSpaceModeV1 {
        self.address_space_mode
    }

    pub(crate) const fn parent_disposition(&self) -> ExecutionCloneParentDispositionV1 {
        self.parent_disposition
    }

    pub(crate) const fn linux_group_id(&self) -> u32 {
        self.linux_group_id
    }

    pub(crate) const fn linux_parent_group_id(&self) -> u32 {
        self.linux_parent_group_id
    }

    /// Clear-child-tid address the registry stores for the child thread.
    pub(crate) const fn clear_child_tid_addr(&self) -> u64 {
        self.clear_child_tid_addr
    }

    /// Complete policy-free plan payload, accepted only when the ABI
    /// mechanical validator accepts it.
    pub(crate) fn to_mechanism_plan_payload(
        &self,
        correlation: LinuxClonePlanCorrelationV1,
    ) -> Result<ExecutionCloneMechanismPlanPayloadV1, ExecutionCloneValidationErrorV1> {
        let payload = ExecutionCloneMechanismPlanPayloadV1 {
            version: EXECUTION_CLONE_PAYLOAD_VERSION_V1,
            size: EXECUTION_CLONE_MECHANISM_PLAN_PAYLOAD_SIZE_V1,
            flags: 0,
            child_pid: self.child_pid,
            parent_pid: self.parent_pid,
            address_space_mode: self.address_space_mode as u16,
            parent_disposition: self.parent_disposition as u16,
            resource_operation_mask: self.resource_operation_mask,
            linux_group_id: self.linux_group_id,
            linux_parent_group_id: self.linux_parent_group_id,
            child_stack: self.child_stack,
            child_tls: self.child_tls,
            parent_tid_addr: self.parent_tid_addr,
            child_tid_addr: self.child_tid_addr,
            clear_child_tid_addr: self.clear_child_tid_addr,
            parent_tid_value: self.parent_tid_value,
            child_tid_value: self.child_tid_value,
            exit_signal: self.exit_signal,
            plan_bits: self.plan_bits,
            registry_generation: correlation.registry_generation,
            topology_sequence: correlation.topology_sequence,
            endpoint_binding_generation: correlation.endpoint_binding_generation,
            mechanism_receipt_digest: correlation.mechanism_receipt_digest,
            policy_envelope_digest: correlation.policy_envelope_digest,
            offer_digest: correlation.offer_digest,
            reserved0: [0; 48],
        };
        validate_execution_clone_mechanism_plan_payload_v1(&payload)?;
        Ok(payload)
    }
}

/// Decoded Linux request after the syscall-specific argument rules.
struct LinuxCloneRequestV1 {
    flags: u64,
    exit_signal: u64,
    child_stack: u64,
}

const fn tid_address_is_representable(address: u64) -> bool {
    address % 4 == 0
}

fn decode_clone_request(
    payload: &ExecutionLifecycleThreadClonePolicyPayloadV1,
) -> Result<LinuxCloneRequestV1, LinuxClonePlanErrorV1> {
    match payload.syscall_nr {
        // clone(2): the exit signal travels in the low flag byte and the stack
        // argument is the child SP itself. Upper flag bits are rejected like
        // every other unsupported bit.
        LINUX_CLONE_SYSCALL_NR_V1 => Ok(LinuxCloneRequestV1 {
            flags: payload.raw_flags & !LINUX_CLONE_CSIGNAL_V1,
            exit_signal: payload.raw_flags & LINUX_CLONE_CSIGNAL_V1,
            child_stack: payload.stack,
        }),
        // clone3(2): Linux reserves the CSIGNAL and CLONE_DETACHED bits, takes
        // the exit signal from its own field, and requires stack and
        // stack_size to be both zero or both nonzero. SP is the stack top.
        LINUX_CLONE3_SYSCALL_NR_V1 => {
            if payload.raw_flags & (LINUX_CLONE_CSIGNAL_V1 | LINUX_CLONE_DETACHED_V1) != 0
                || payload.exit_signal & !LINUX_CLONE_CSIGNAL_V1 != 0
                || payload.set_tid_addr != 0
                || payload.set_tid_size != 0
                || (payload.stack == 0) != (payload.stack_size == 0)
            {
                return Err(reject(LinuxCloneErrnoV1::EINVAL));
            }
            let child_stack = if payload.stack == 0 {
                0
            } else {
                payload
                    .stack
                    .checked_add(payload.stack_size)
                    .ok_or(reject(LinuxCloneErrnoV1::EINVAL))?
            };
            Ok(LinuxCloneRequestV1 {
                flags: payload.raw_flags,
                exit_signal: payload.exit_signal,
                child_stack,
            })
        }
        _ => Err(LinuxClonePlanErrorV1::MalformedPayload(
            ExecutionCloneValidationErrorV1::InvalidSyscall,
        )),
    }
}

/// Interprets one Kernel-filled ThreadClone policy payload.
///
/// Mode selection:
/// - `CLONE_THREAD` joins the parent's group on the shared root and resumes
///   the parent with the child TID.
/// - `CLONE_VM` without `CLONE_THREAD` is a new group on the shared root; it
///   is representable only as vfork / posix_spawn (`CLONE_VFORK`), which parks
///   the parent until the child's exec or exit.
/// - Everything else is a copy-on-write new group; `CLONE_VFORK` parks the
///   parent.
pub(crate) fn plan_linux_clone_v1(
    payload: &ExecutionLifecycleThreadClonePolicyPayloadV1,
    facts: LinuxCloneParentFactsV1,
) -> Result<LinuxClonePlanPolicyV1, LinuxClonePlanErrorV1> {
    validate_thread_clone_policy_payload_v1(payload)
        .map_err(LinuxClonePlanErrorV1::MalformedPayload)?;
    if !is_dynamic_pid_v1(payload.parent_pid) || !is_dynamic_pid_v1(payload.child_pid) {
        return Err(LinuxClonePlanErrorV1::MalformedPayload(
            ExecutionCloneValidationErrorV1::InvalidIdentity,
        ));
    }
    if !is_dynamic_pid_v1(facts.parent_tgid)
        || facts.parent_tgid == payload.child_pid
        || !exact_pid_identity_is_valid_v1(facts.parent_group_parent)
        || facts.parent_group_parent == payload.child_pid
        || facts.parent_group_parent == facts.parent_tgid
    {
        return Err(LinuxClonePlanErrorV1::InvalidParentFacts);
    }

    let request = decode_clone_request(payload)?;
    let flags = request.flags;
    if flags & !LINUX_CLONE_SUPPORTED_FLAGS_V1 != 0 {
        return Err(reject(LinuxCloneErrnoV1::EINVAL));
    }
    let has = |flag: u64| flags & flag != 0;
    // Linux: a thread shares the signal table, and a shared signal table
    // shares the address space.
    if (has(LINUX_CLONE_THREAD_V1) && !has(LINUX_CLONE_SIGHAND_V1))
        || (has(LINUX_CLONE_SIGHAND_V1) && !has(LINUX_CLONE_VM_V1))
    {
        return Err(reject(LinuxCloneErrnoV1::EINVAL));
    }
    if has(LINUX_CLONE_NEWPID_V1) && has(LINUX_CLONE_VM_V1) {
        return Err(reject(LinuxCloneErrnoV1::EINVAL));
    }
    if has(LINUX_CLONE_NEWUSER_V1)
        && (has(LINUX_CLONE_VM_V1) || has(LINUX_CLONE_THREAD_V1) || has(LINUX_CLONE_FS_V1))
    {
        return Err(reject(LinuxCloneErrnoV1::EINVAL));
    }
    if request.child_stack % 16 != 0 {
        return Err(reject(LinuxCloneErrnoV1::EINVAL));
    }
    // A new group's exit signal must name a deliverable signal; a thread
    // never signals its parent on exit.
    if !has(LINUX_CLONE_THREAD_V1) && request.exit_signal > LINUX_MAX_SIGNAL_V1 {
        return Err(reject(LinuxCloneErrnoV1::EINVAL));
    }

    let (address_space_mode, parent_disposition, exit_signal) = if has(LINUX_CLONE_THREAD_V1) {
        // A same-group thread never parks its parent, so a thread vfork is
        // not representable. clone3 rejects an exit signal for a thread;
        // clone(2) ignores it, as Linux does.
        // The transitional Kernel mirror (section 7.2, decision 5) keeps one
        // file table per thread group, so a thread that copies the file
        // table is refused here as EINVAL instead of by the Kernel.
        if has(LINUX_CLONE_VFORK_V1)
            || !has(LINUX_CLONE_FILES_V1)
            || (payload.syscall_nr == LINUX_CLONE3_SYSCALL_NR_V1 && request.exit_signal != 0)
        {
            return Err(reject(LinuxCloneErrnoV1::EINVAL));
        }
        (
            ExecutionCloneAddressSpaceModeV1::ShareRootSameGroup,
            ExecutionCloneParentDispositionV1::ResumeWithChildTid,
            0,
        )
    } else if has(LINUX_CLONE_VM_V1) {
        let shared_fs_helper =
            LINUX_CLONE_SHARED_ROOT_NEW_GROUP_FLAGS_V1 | LINUX_CLONE_FS_V1 | LINUX_CLONE_SETTLS_V1;
        if (flags != LINUX_CLONE_SHARED_ROOT_NEW_GROUP_FLAGS_V1 && flags != shared_fs_helper)
            || request.child_stack == 0
            || (flags == shared_fs_helper && payload.tls == 0)
        {
            return Err(reject(LinuxCloneErrnoV1::EINVAL));
        }
        (
            ExecutionCloneAddressSpaceModeV1::ShareRootNewGroup,
            ExecutionCloneParentDispositionV1::ParkUntilChildExecOrExit,
            request.exit_signal as u32,
        )
    } else {
        // glibc clone uses a caller-provided trampoline stack even when the
        // new group gets a private, copy-on-write address space. The child
        // context already applies the supplied (validated) stack top.
        // A bare clone(SIGCHLD, 0) need not initialize the trailing argument
        // registers. Only the flags can request a parent TID store or TLS,
        // and neither flag is in the copy-on-write set. Keep the existing
        // checks for the explicit fields in a clone3 argument block.
        if flags & !LINUX_CLONE_COPY_ON_WRITE_FLAGS_V1 != 0
            || (payload.syscall_nr == LINUX_CLONE3_SYSCALL_NR_V1
                && (payload.parent_tid_addr != 0 || payload.tls != 0))
        {
            return Err(reject(LinuxCloneErrnoV1::EINVAL));
        }
        let disposition = if has(LINUX_CLONE_VFORK_V1) {
            ExecutionCloneParentDispositionV1::ParkUntilChildExecOrExit
        } else {
            ExecutionCloneParentDispositionV1::ResumeWithChildTid
        };
        (
            ExecutionCloneAddressSpaceModeV1::CopyOnWriteNewGroup,
            disposition,
            request.exit_signal as u32,
        )
    };

    let mut resource_operation_mask = LINUX_CLONE_ALWAYS_INHERITED_RESOURCES_V1;
    resource_operation_mask |= if has(LINUX_CLONE_FILES_V1) {
        EXECUTION_CLONE_RESOURCE_LINUX_SHARE_FILES_V1
    } else {
        EXECUTION_CLONE_RESOURCE_LINUX_COPY_FILES_V1
    };
    if has(LINUX_CLONE_FS_V1) {
        resource_operation_mask |= EXECUTION_CLONE_RESOURCE_LINUX_SHARE_FS_V1;
    }
    if has(LINUX_CLONE_NEWPID_V1) {
        resource_operation_mask |=
            abi::execution_lifecycle_clone::EXECUTION_CLONE_RESOURCE_NEW_PID_DOMAIN_V1;
    }
    if has(LINUX_CLONE_NEWUSER_V1) {
        resource_operation_mask |=
            abi::execution_lifecycle_clone::EXECUTION_CLONE_RESOURCE_NEW_ID_DOMAIN_V1;
    }
    if has(LINUX_CLONE_SIGHAND_V1) {
        resource_operation_mask |= EXECUTION_CLONE_RESOURCE_LINUX_SHARE_SIGHAND_V1;
    }
    if has(LINUX_CLONE_SYSVSEM_V1) {
        resource_operation_mask |= EXECUTION_CLONE_RESOURCE_LINUX_SHARE_SYSVSEM_V1;
    }

    let (child_tls, plan_bits) = if has(LINUX_CLONE_SETTLS_V1) {
        (payload.tls, EXECUTION_CLONE_PLAN_SET_TLS_V1)
    } else {
        (0, 0)
    };

    // The Linux-visible TID is the exact full-generation Kagiroi PID, the
    // value the pre-cutover Kernel stores and returns.
    let child_tid = payload.child_pid;
    let (parent_tid_addr, parent_tid_value) =
        if has(LINUX_CLONE_PARENT_SETTID_V1) && payload.parent_tid_addr != 0 {
            (payload.parent_tid_addr, child_tid)
        } else {
            (0, 0)
        };
    let (child_tid_addr, child_tid_value) =
        if has(LINUX_CLONE_CHILD_SETTID_V1) && payload.child_tid_addr != 0 {
            (payload.child_tid_addr, child_tid)
        } else {
            (0, 0)
        };
    let clear_child_tid_addr = if has(LINUX_CLONE_CHILD_CLEARTID_V1) {
        payload.child_tid_addr
    } else {
        0
    };
    if !tid_address_is_representable(parent_tid_addr)
        || !tid_address_is_representable(child_tid_addr)
        || !tid_address_is_representable(clear_child_tid_addr)
    {
        return Err(reject(LinuxCloneErrnoV1::EINVAL));
    }

    let (linux_group_id, linux_parent_group_id) = if address_space_mode.creates_group() {
        (payload.child_pid, facts.parent_tgid)
    } else {
        (facts.parent_tgid, facts.parent_group_parent)
    };

    Ok(LinuxClonePlanPolicyV1 {
        child_pid: payload.child_pid,
        parent_pid: payload.parent_pid,
        address_space_mode,
        parent_disposition,
        resource_operation_mask,
        linux_group_id,
        linux_parent_group_id,
        child_stack: request.child_stack,
        child_tls,
        parent_tid_addr,
        child_tid_addr,
        clear_child_tid_addr,
        parent_tid_value,
        child_tid_value,
        exit_signal,
        plan_bits,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::execution_lifecycle_clone::{
        EXECUTION_CLONE_RESOURCE_KNOWN_MASK_V1,
        EXECUTION_LIFECYCLE_THREAD_CLONE_POLICY_PAYLOAD_SIZE_V1,
    };
    use abi::proc::PID_INDEX_BITS_V1;

    const PARENT: u32 = (3 << PID_INDEX_BITS_V1) | 41;
    const LEADER: u32 = (2 << PID_INDEX_BITS_V1) | 40;
    const CHILD: u32 = (5 << PID_INDEX_BITS_V1) | 42;
    const GRANDPARENT: u32 = (4 << PID_INDEX_BITS_V1) | 39;
    const SIGCHLD: u64 = 17;
    const PTHREAD_FLAGS: u64 = 0x3d0f00;
    const STACK: u64 = 0x3687_4a440;
    const TID_SLOT: u64 = 0x3687_4ac50;
    const TLS: u64 = 0x3687_4b2c0;

    fn facts() -> LinuxCloneParentFactsV1 {
        LinuxCloneParentFactsV1 {
            parent_tgid: LEADER,
            parent_group_parent: GRANDPARENT,
        }
    }

    fn clone_payload(
        raw_flags: u64,
        stack: u64,
        parent_tid_addr: u64,
        tls: u64,
        child_tid_addr: u64,
    ) -> ExecutionLifecycleThreadClonePolicyPayloadV1 {
        ExecutionLifecycleThreadClonePolicyPayloadV1 {
            version: EXECUTION_CLONE_PAYLOAD_VERSION_V1,
            size: EXECUTION_LIFECYCLE_THREAD_CLONE_POLICY_PAYLOAD_SIZE_V1,
            syscall_nr: LINUX_CLONE_SYSCALL_NR_V1,
            parent_pid: PARENT,
            child_pid: CHILD,
            raw_flags,
            stack,
            parent_tid_addr,
            child_tid_addr,
            tls,
            parent_root: 0x6b1b_7000,
            parent_address_space_incarnation: 7,
            parent_address_revision: 1,
            parent_trap_generation: 9,
            ..Default::default()
        }
    }

    fn clone3_payload(
        flags: u64,
        exit_signal: u64,
        stack: u64,
        stack_size: u64,
    ) -> ExecutionLifecycleThreadClonePolicyPayloadV1 {
        ExecutionLifecycleThreadClonePolicyPayloadV1 {
            syscall_nr: LINUX_CLONE3_SYSCALL_NR_V1,
            exit_signal,
            stack_size,
            ..clone_payload(flags, stack, TID_SLOT, TLS, TID_SLOT)
        }
    }

    fn correlation() -> LinuxClonePlanCorrelationV1 {
        LinuxClonePlanCorrelationV1 {
            registry_generation: 11,
            topology_sequence: 12,
            endpoint_binding_generation: 13,
            mechanism_receipt_digest: Digest256::from_bytes([1; 32]),
            policy_envelope_digest: Digest256::from_bytes([2; 32]),
            offer_digest: Digest256::from_bytes([3; 32]),
        }
    }

    fn accepted(
        payload: &ExecutionLifecycleThreadClonePolicyPayloadV1,
    ) -> (LinuxClonePlanPolicyV1, ExecutionCloneMechanismPlanPayloadV1) {
        let policy = plan_linux_clone_v1(payload, facts()).expect("accepted clone");
        let plan = policy
            .to_mechanism_plan_payload(correlation())
            .expect("planner output must pass the ABI plan validator");
        assert_eq!(
            validate_execution_clone_mechanism_plan_payload_v1(&plan),
            Ok(())
        );
        assert_eq!(
            plan.resource_operation_mask & !EXECUTION_CLONE_RESOURCE_KNOWN_MASK_V1,
            0
        );
        assert_eq!(
            plan.resource_operation_mask & LINUX_CLONE_ALWAYS_INHERITED_RESOURCES_V1,
            LINUX_CLONE_ALWAYS_INHERITED_RESOURCES_V1
        );
        assert_eq!(
            ExecutionCloneMechanismPlanPayloadV1::from_le_bytes(&plan.to_le_bytes()),
            Ok(plan)
        );
        (policy, plan)
    }

    fn rejected(payload: &ExecutionLifecycleThreadClonePolicyPayloadV1) -> LinuxClonePlanErrorV1 {
        plan_linux_clone_v1(payload, facts()).expect_err("rejected clone")
    }

    const EINVAL_REJECT: LinuxClonePlanErrorV1 =
        LinuxClonePlanErrorV1::Errno(LinuxCloneErrnoV1::EINVAL);

    #[test]
    fn pthread_create_shape_joins_the_parent_group_and_resumes_with_tid() {
        let payload = clone_payload(PTHREAD_FLAGS, STACK, TID_SLOT, TLS, TID_SLOT);
        let (policy, plan) = accepted(&payload);
        assert_eq!(
            policy.address_space_mode(),
            ExecutionCloneAddressSpaceModeV1::ShareRootSameGroup
        );
        assert_eq!(
            policy.parent_disposition(),
            ExecutionCloneParentDispositionV1::ResumeWithChildTid
        );
        assert_eq!(plan.linux_group_id, LEADER);
        assert_eq!(plan.linux_parent_group_id, GRANDPARENT);
        assert_eq!(plan.child_stack, STACK);
        assert_eq!(plan.child_tls, TLS);
        assert_eq!(plan.plan_bits, EXECUTION_CLONE_PLAN_SET_TLS_V1);
        assert_eq!(
            (plan.parent_tid_addr, plan.parent_tid_value),
            (TID_SLOT, CHILD)
        );
        // 0x3d0f00 has CHILD_CLEARTID but not CHILD_SETTID.
        assert_eq!((plan.child_tid_addr, plan.child_tid_value), (0, 0));
        assert_eq!(plan.clear_child_tid_addr, TID_SLOT);
        assert_eq!(policy.clear_child_tid_addr(), TID_SLOT);
        assert_eq!(plan.exit_signal, 0);
        assert_eq!(
            plan.resource_operation_mask,
            LINUX_CLONE_ALWAYS_INHERITED_RESOURCES_V1
                | EXECUTION_CLONE_RESOURCE_LINUX_SHARE_FILES_V1
                | EXECUTION_CLONE_RESOURCE_LINUX_SHARE_FS_V1
                | EXECUTION_CLONE_RESOURCE_LINUX_SHARE_SIGHAND_V1
                | EXECUTION_CLONE_RESOURCE_LINUX_SHARE_SYSVSEM_V1
        );
        // clone(2) ignores the low byte for a thread, as Linux does.
        let (_, signalled) = accepted(&clone_payload(
            PTHREAD_FLAGS | SIGCHLD,
            STACK,
            TID_SLOT,
            TLS,
            TID_SLOT,
        ));
        assert_eq!(signalled.exit_signal, 0);
        // Even an out-of-range low byte is ignored for a thread.
        let (_, ignored) = accepted(&clone_payload(
            PTHREAD_FLAGS | 0xff,
            STACK,
            TID_SLOT,
            TLS,
            TID_SLOT,
        ));
        assert_eq!(ignored.exit_signal, 0);
    }

    #[test]
    fn pid_namespace_clone_binds_only_a_new_copy_on_write_process() {
        use abi::execution_lifecycle_clone::{
            EXECUTION_CLONE_RESOURCE_NEW_ID_DOMAIN_V1, EXECUTION_CLONE_RESOURCE_NEW_PID_DOMAIN_V1,
            ExecutionCloneValidationErrorV1,
        };
        for user in [0, LINUX_CLONE_NEWUSER_V1] {
            let (_, plan) = accepted(&clone_payload(
                user | LINUX_CLONE_NEWPID_V1 | SIGCHLD,
                0,
                0,
                0,
                0,
            ));
            assert_ne!(
                plan.resource_operation_mask & EXECUTION_CLONE_RESOURCE_NEW_PID_DOMAIN_V1,
                0
            );
            assert_eq!(
                plan.resource_operation_mask & EXECUTION_CLONE_RESOURCE_NEW_ID_DOMAIN_V1 != 0,
                user != 0
            );
            let mut detached = plan;
            detached.resource_operation_mask &= !EXECUTION_CLONE_RESOURCE_INHERIT_NAMESPACE_V1;
            assert_eq!(
                validate_execution_clone_mechanism_plan_payload_v1(&detached),
                Err(ExecutionCloneValidationErrorV1::InconsistentPlan)
            );
        }
        let (_, mut thread) = accepted(&clone_payload(
            PTHREAD_FLAGS,
            STACK,
            TID_SLOT,
            TLS,
            TID_SLOT,
        ));
        thread.resource_operation_mask |= EXECUTION_CLONE_RESOURCE_NEW_PID_DOMAIN_V1;
        assert_eq!(
            validate_execution_clone_mechanism_plan_payload_v1(&thread),
            Err(ExecutionCloneValidationErrorV1::InconsistentPlan)
        );
    }

    #[test]
    fn user_namespace_clone_requires_a_private_new_group() {
        use abi::execution_lifecycle_clone::{
            EXECUTION_CLONE_RESOURCE_NEW_ID_DOMAIN_V1, ExecutionCloneValidationErrorV1,
        };
        let (_, plan) = accepted(&clone_payload(LINUX_CLONE_NEWUSER_V1 | SIGCHLD, 0, 0, 0, 0));
        assert_ne!(
            plan.resource_operation_mask & EXECUTION_CLONE_RESOURCE_NEW_ID_DOMAIN_V1,
            0
        );
        for other in [LINUX_CLONE_VM_V1, LINUX_CLONE_THREAD_V1, LINUX_CLONE_FS_V1] {
            assert_eq!(
                rejected(&clone_payload(
                    LINUX_CLONE_NEWUSER_V1 | other | SIGCHLD,
                    0,
                    0,
                    0,
                    0
                )),
                EINVAL_REJECT
            );
        }
        let (_, mut shared) = accepted(&clone_payload(
            PTHREAD_FLAGS,
            STACK,
            TID_SLOT,
            TLS,
            TID_SLOT,
        ));
        shared.resource_operation_mask |= EXECUTION_CLONE_RESOURCE_NEW_ID_DOMAIN_V1;
        assert_eq!(
            validate_execution_clone_mechanism_plan_payload_v1(&shared),
            Err(ExecutionCloneValidationErrorV1::InconsistentPlan)
        );
    }

    #[test]
    fn fork_shape_is_a_copy_on_write_group_that_resumes_the_parent() {
        let flags = LINUX_CLONE_CHILD_SETTID_V1 | LINUX_CLONE_CHILD_CLEARTID_V1 | SIGCHLD;
        let (policy, plan) = accepted(&clone_payload(flags, 0, 0, 0, TID_SLOT));
        assert_eq!(
            policy.address_space_mode(),
            ExecutionCloneAddressSpaceModeV1::CopyOnWriteNewGroup
        );
        assert_eq!(
            policy.parent_disposition(),
            ExecutionCloneParentDispositionV1::ResumeWithChildTid
        );
        assert_eq!(plan.linux_group_id, CHILD);
        assert_eq!(plan.linux_parent_group_id, LEADER);
        assert_eq!(
            (plan.child_tid_addr, plan.child_tid_value),
            (TID_SLOT, CHILD)
        );
        assert_eq!(plan.clear_child_tid_addr, TID_SLOT);
        assert_eq!((plan.parent_tid_addr, plan.parent_tid_value), (0, 0));
        assert_eq!(
            (plan.child_stack, plan.child_tls, plan.plan_bits),
            (0, 0, 0)
        );
        assert_eq!(plan.exit_signal, 17);
        assert_eq!(
            plan.resource_operation_mask,
            LINUX_CLONE_ALWAYS_INHERITED_RESOURCES_V1
                | EXECUTION_CLONE_RESOURCE_LINUX_COPY_FILES_V1
        );
        // Bare fork (musl) keeps the same mode with no TID effects.
        let (_, bare) = accepted(&clone_payload(SIGCHLD, 0, 0, 0, 0));
        assert_eq!((bare.child_tid_addr, bare.clear_child_tid_addr), (0, 0));
    }

    #[test]
    fn fork_ignores_unused_registers_without_granting_tid_or_tls_operations() {
        let (_, bare) = accepted(&clone_payload(SIGCHLD, 0, 0, 0, 0));
        for (parent, tls, child) in [
            (TID_SLOT, 0, 0),
            (0, TLS, 0),
            (123, 321, 111),
            (u64::MAX, u64::MAX, u64::MAX),
        ] {
            let (_, actual) = accepted(&clone_payload(SIGCHLD, 0, parent, tls, child));
            assert_eq!(actual, bare);
        }
        let child_tid = SIGCHLD | LINUX_CLONE_CHILD_SETTID_V1;
        let (_, written) = accepted(&clone_payload(child_tid, 0, 123, 321, TID_SLOT));
        assert_eq!(
            (written.child_tid_addr, written.child_tid_value),
            (TID_SLOT, CHILD)
        );
        assert_eq!(
            rejected(&clone_payload(child_tid, 0, 123, 321, 111)),
            EINVAL_REJECT
        );
        assert_eq!(rejected(&clone3_payload(0, SIGCHLD, 0, 0)), EINVAL_REJECT);
    }

    #[test]
    fn shared_fs_helper_parks_parent_and_keeps_a_private_fd_table_and_tls() {
        let flags =
            LINUX_CLONE_SHARED_ROOT_NEW_GROUP_FLAGS_V1 | LINUX_CLONE_FS_V1 | LINUX_CLONE_SETTLS_V1;
        let (_, plan) = accepted(&clone_payload(flags | SIGCHLD, STACK, 0, TLS, 0));
        assert_eq!(plan.child_tls, TLS);
        assert_eq!(
            plan.resource_operation_mask,
            LINUX_CLONE_ALWAYS_INHERITED_RESOURCES_V1
                | EXECUTION_CLONE_RESOURCE_LINUX_COPY_FILES_V1
                | EXECUTION_CLONE_RESOURCE_LINUX_SHARE_FS_V1
        );
        assert_eq!(
            plan.parent_disposition,
            ExecutionCloneParentDispositionV1::ParkUntilChildExecOrExit as u16
        );
    }

    #[test]
    fn vfork_and_posix_spawn_share_the_root_in_a_new_group_and_park_the_parent() {
        let flags = LINUX_CLONE_VM_V1 | LINUX_CLONE_VFORK_V1 | SIGCHLD;
        // Pointer arguments without their flags are ignored, as before.
        let (policy, plan) = accepted(&clone_payload(flags, STACK, TID_SLOT, TLS, TID_SLOT));
        assert_eq!(
            policy.address_space_mode(),
            ExecutionCloneAddressSpaceModeV1::ShareRootNewGroup
        );
        assert_eq!(
            policy.parent_disposition(),
            ExecutionCloneParentDispositionV1::ParkUntilChildExecOrExit
        );
        assert_eq!(plan.linux_group_id, CHILD);
        assert_eq!(plan.linux_parent_group_id, LEADER);
        assert_eq!(plan.child_stack, STACK);
        assert_eq!(
            (
                plan.parent_tid_addr,
                plan.child_tid_addr,
                plan.clear_child_tid_addr,
                plan.child_tls,
                plan.plan_bits
            ),
            (0, 0, 0, 0, 0)
        );
        assert_eq!(plan.exit_signal, 17);
        assert_eq!(
            plan.resource_operation_mask,
            LINUX_CLONE_ALWAYS_INHERITED_RESOURCES_V1
                | EXECUTION_CLONE_RESOURCE_LINUX_COPY_FILES_V1
        );
        // clone3 posix_spawn: SP is the stack top.
        let (_, spawn3) = accepted(&clone3_payload(
            LINUX_CLONE_VM_V1 | LINUX_CLONE_VFORK_V1,
            SIGCHLD,
            0x7000_0000,
            0x8000,
        ));
        assert_eq!(spawn3.child_stack, 0x7000_8000);
        // A shared root without parking is not representable; a shared-root
        // child without its own stack is the pre-cutover reject.
        for invalid in [
            clone_payload(LINUX_CLONE_VM_V1 | SIGCHLD, STACK, 0, 0, 0),
            clone_payload(flags, 0, 0, 0, 0),
            clone_payload(flags | LINUX_CLONE_CHILD_SETTID_V1, STACK, 0, 0, TID_SLOT),
            clone_payload(flags | LINUX_CLONE_DETACHED_V1, STACK, 0, 0, 0),
        ] {
            assert_eq!(rejected(&invalid), EINVAL_REJECT);
        }
    }

    #[test]
    fn vfork_without_vm_is_a_parked_copy_on_write_child() {
        let (policy, plan) = accepted(&clone_payload(LINUX_CLONE_VFORK_V1 | SIGCHLD, 0, 0, 0, 0));
        assert_eq!(
            policy.address_space_mode(),
            ExecutionCloneAddressSpaceModeV1::CopyOnWriteNewGroup
        );
        assert_eq!(
            policy.parent_disposition(),
            ExecutionCloneParentDispositionV1::ParkUntilChildExecOrExit
        );
        assert_eq!(plan.linux_group_id, CHILD);
    }

    #[test]
    fn private_clone_applies_the_glibc_trampoline_stack_before_entering_the_child() {
        for ns in [
            0,
            LINUX_CLONE_NEWUSER_V1,
            LINUX_CLONE_NEWUSER_V1 | LINUX_CLONE_NEWPID_V1,
        ] {
            let (policy, plan) = accepted(&clone_payload(ns | SIGCHLD, STACK, 0, 0, 0));
            assert_eq!(plan.child_stack, STACK);
            assert_eq!(
                policy.address_space_mode(),
                ExecutionCloneAddressSpaceModeV1::CopyOnWriteNewGroup
            );
        }
        assert_eq!(
            rejected(&clone_payload(
                LINUX_CLONE_NEWUSER_V1 | SIGCHLD,
                STACK + 1,
                0,
                0,
                0
            )),
            EINVAL_REJECT
        );
    }

    #[test]
    fn clone3_thread_uses_stack_top_and_the_explicit_fields() {
        let (policy, plan) = accepted(&clone3_payload(PTHREAD_FLAGS, 0, 0x7000_0000, 0x2_0000));
        assert_eq!(
            policy.address_space_mode(),
            ExecutionCloneAddressSpaceModeV1::ShareRootSameGroup
        );
        assert_eq!(plan.child_stack, 0x7002_0000);
        assert_eq!(plan.child_tls, TLS);
        assert_eq!(
            (plan.parent_tid_addr, plan.parent_tid_value),
            (TID_SLOT, CHILD)
        );
        assert_eq!(plan.clear_child_tid_addr, TID_SLOT);
        // clone3 fork takes its exit signal from the field.
        let fork = ExecutionLifecycleThreadClonePolicyPayloadV1 {
            parent_tid_addr: 0,
            tls: 0,
            ..clone3_payload(
                LINUX_CLONE_CHILD_SETTID_V1 | LINUX_CLONE_CHILD_CLEARTID_V1,
                SIGCHLD,
                0,
                0,
            )
        };
        let (_, fork_plan) = accepted(&fork);
        assert_eq!(fork_plan.exit_signal, 17);
        assert_eq!(fork_plan.child_tid_value, CHILD);
    }

    #[test]
    fn clone3_rejects_linux_reserved_fields_and_unsupported_extensions() {
        for invalid in [
            // CSIGNAL and CLONE_DETACHED bits are reserved for clone3.
            clone3_payload(PTHREAD_FLAGS | SIGCHLD, 0, 0x7000_0000, 0x1000),
            clone3_payload(
                PTHREAD_FLAGS | LINUX_CLONE_DETACHED_V1,
                0,
                0x7000_0000,
                0x1000,
            ),
            // A thread never names an exit signal in clone3.
            clone3_payload(PTHREAD_FLAGS, SIGCHLD, 0x7000_0000, 0x1000),
            // Exit signal outside CSIGNAL or above _NSIG.
            clone3_payload(
                LINUX_CLONE_VM_V1 | LINUX_CLONE_VFORK_V1,
                0x100,
                0x7000_0000,
                0x1000,
            ),
            clone3_payload(
                LINUX_CLONE_VM_V1 | LINUX_CLONE_VFORK_V1,
                65,
                0x7000_0000,
                0x1000,
            ),
            // Stack and size are both zero or both nonzero; no overflow.
            clone3_payload(PTHREAD_FLAGS, 0, 0x7000_0000, 0),
            clone3_payload(PTHREAD_FLAGS, 0, 0, 0x1000),
            clone3_payload(PTHREAD_FLAGS, 0, u64::MAX - 7, 0x10),
            ExecutionLifecycleThreadClonePolicyPayloadV1 {
                set_tid_addr: 0x1000,
                set_tid_size: 1,
                ..clone3_payload(PTHREAD_FLAGS, 0, 0x7000_0000, 0x1000)
            },
        ] {
            assert_eq!(rejected(&invalid), EINVAL_REJECT, "{invalid:?}");
        }
        // pidfd / cgroup fields without their (unsupported) flags are ignored.
        let ignored = ExecutionLifecycleThreadClonePolicyPayloadV1 {
            pidfd_addr: 0x1000,
            cgroup: 3,
            ..clone3_payload(PTHREAD_FLAGS, 0, 0x7000_0000, 0x1000)
        };
        accepted(&ignored);
    }

    #[test]
    fn settls_and_settid_effects_follow_exactly_their_flags() {
        let base = LINUX_CLONE_VM_V1
            | LINUX_CLONE_SIGHAND_V1
            | LINUX_CLONE_THREAD_V1
            | LINUX_CLONE_FILES_V1;
        let (_, no_tls) = accepted(&clone_payload(base, STACK, TID_SLOT, TLS, TID_SLOT));
        assert_eq!((no_tls.child_tls, no_tls.plan_bits), (0, 0));
        assert_eq!(
            (
                no_tls.parent_tid_addr,
                no_tls.child_tid_addr,
                no_tls.clear_child_tid_addr
            ),
            (0, 0, 0)
        );
        let (_, tls_zero) = accepted(&clone_payload(base | LINUX_CLONE_SETTLS_V1, STACK, 0, 0, 0));
        assert_eq!(
            (tls_zero.child_tls, tls_zero.plan_bits),
            (0, EXECUTION_CLONE_PLAN_SET_TLS_V1)
        );
        let (_, parent_tid) = accepted(&clone_payload(
            base | LINUX_CLONE_PARENT_SETTID_V1,
            STACK,
            TID_SLOT,
            0,
            0,
        ));
        assert_eq!(
            (parent_tid.parent_tid_addr, parent_tid.parent_tid_value),
            (TID_SLOT, CHILD)
        );
        // A null destination publishes nothing, as before the cutover.
        let (_, null_parent_tid) = accepted(&clone_payload(
            base | LINUX_CLONE_PARENT_SETTID_V1,
            STACK,
            0,
            0,
            0,
        ));
        assert_eq!(
            (
                null_parent_tid.parent_tid_addr,
                null_parent_tid.parent_tid_value
            ),
            (0, 0)
        );
        let (_, child_tids) = accepted(&clone_payload(
            base | LINUX_CLONE_CHILD_SETTID_V1 | LINUX_CLONE_CHILD_CLEARTID_V1,
            STACK,
            0,
            0,
            TID_SLOT,
        ));
        assert_eq!(
            (
                child_tids.child_tid_addr,
                child_tids.child_tid_value,
                child_tids.clear_child_tid_addr
            ),
            (TID_SLOT, CHILD, TID_SLOT)
        );
        // A thread always shares the file table; without CLONE_FILES the
        // transitional Kernel mirror cannot express it, so the planner
        // refuses it as EINVAL before any registry step.
        assert_eq!(
            no_tls.resource_operation_mask & EXECUTION_CLONE_RESOURCE_LINUX_SHARE_FILES_V1,
            EXECUTION_CLONE_RESOURCE_LINUX_SHARE_FILES_V1
        );
        assert_eq!(
            rejected(&clone_payload(
                LINUX_CLONE_VM_V1 | LINUX_CLONE_SIGHAND_V1 | LINUX_CLONE_THREAD_V1,
                STACK,
                0,
                0,
                0,
            )),
            EINVAL_REJECT
        );
    }

    #[test]
    fn invalid_linux_combinations_and_unknown_flags_reject_einval() {
        let thread = LINUX_CLONE_VM_V1 | LINUX_CLONE_SIGHAND_V1 | LINUX_CLONE_THREAD_V1;
        for invalid in [
            // Linux: a thread needs a shared signal table and address space.
            clone_payload(LINUX_CLONE_VM_V1 | LINUX_CLONE_THREAD_V1, STACK, 0, 0, 0),
            clone_payload(
                LINUX_CLONE_SIGHAND_V1 | LINUX_CLONE_THREAD_V1,
                STACK,
                0,
                0,
                0,
            ),
            clone_payload(LINUX_CLONE_SIGHAND_V1 | SIGCHLD, 0, 0, 0, 0),
            // A thread never parks its parent.
            clone_payload(thread | LINUX_CLONE_VFORK_V1, STACK, 0, 0, 0),
            // Unknown or unsupported flags (CLONE_PIDFD, CLONE_NEWNS, CLONE_PARENT,
            // CLONE_UNTRACED, upper word bits).
            clone_payload(thread | 0x1000, STACK, 0, 0, 0),
            clone_payload(SIGCHLD | 0x0002_0000, 0, 0, 0, 0),
            clone_payload(SIGCHLD | 0x8000, 0, 0, 0, 0),
            clone_payload(SIGCHLD | 0x0080_0000, 0, 0, 0, 0),
            clone_payload(SIGCHLD | (1 << 32), 0, 0, 0, 0),
            // A copy-on-write child cannot request shared tables, new TLS
            // or a parent TID store.
            clone_payload(LINUX_CLONE_FILES_V1 | SIGCHLD, 0, 0, 0, 0),
            clone_payload(LINUX_CLONE_FS_V1 | SIGCHLD, 0, 0, 0, 0),
            clone_payload(LINUX_CLONE_SYSVSEM_V1 | SIGCHLD, 0, 0, 0, 0),
            clone_payload(LINUX_CLONE_SETTLS_V1 | SIGCHLD, 0, 0, TLS, 0),
            clone_payload(LINUX_CLONE_PARENT_SETTID_V1 | SIGCHLD, 0, TID_SLOT, 0, 0),
            clone_payload(LINUX_CLONE_DETACHED_V1 | SIGCHLD, 0, 0, 0, 0),
            // Exit signal above _NSIG.
            clone_payload(65, 0, 0, 0, 0),
            // Misaligned stack or TID destinations are not representable.
            clone_payload(PTHREAD_FLAGS, STACK + 8, TID_SLOT, TLS, TID_SLOT),
            clone_payload(PTHREAD_FLAGS, STACK, TID_SLOT + 2, TLS, TID_SLOT),
            clone_payload(PTHREAD_FLAGS, STACK, TID_SLOT, TLS, TID_SLOT + 1),
        ] {
            assert_eq!(rejected(&invalid), EINVAL_REJECT, "{invalid:?}");
        }
    }

    #[test]
    fn malformed_payload_or_parent_facts_are_not_linux_verdicts() {
        let mut wrong_syscall = clone_payload(PTHREAD_FLAGS, STACK, TID_SLOT, TLS, TID_SLOT);
        wrong_syscall.syscall_nr = 56;
        assert_eq!(
            rejected(&wrong_syscall),
            LinuxClonePlanErrorV1::MalformedPayload(
                ExecutionCloneValidationErrorV1::InvalidSyscall
            )
        );
        let mut reserved = clone_payload(PTHREAD_FLAGS, STACK, TID_SLOT, TLS, TID_SLOT);
        reserved.reserved2[3] = 1;
        assert_eq!(
            rejected(&reserved),
            LinuxClonePlanErrorV1::MalformedPayload(
                ExecutionCloneValidationErrorV1::NonZeroReserved
            )
        );
        let payload = clone_payload(PTHREAD_FLAGS, STACK, TID_SLOT, TLS, TID_SLOT);
        for invalid_facts in [
            LinuxCloneParentFactsV1 {
                parent_tgid: 3,
                ..facts()
            },
            LinuxCloneParentFactsV1 {
                parent_tgid: CHILD,
                ..facts()
            },
            LinuxCloneParentFactsV1 {
                parent_group_parent: 0,
                ..facts()
            },
            LinuxCloneParentFactsV1 {
                parent_group_parent: LEADER,
                ..facts()
            },
        ] {
            assert_eq!(
                plan_linux_clone_v1(&payload, invalid_facts),
                Err(LinuxClonePlanErrorV1::InvalidParentFacts)
            );
        }
        // The PID 1 reaper placeholder is an exact parent identity.
        let init_parent = LinuxCloneParentFactsV1 {
            parent_group_parent: 1,
            ..facts()
        };
        let policy = plan_linux_clone_v1(&payload, init_parent).unwrap();
        assert_eq!(policy.linux_parent_group_id(), 1);
        policy.to_mechanism_plan_payload(correlation()).unwrap();
    }

    #[test]
    fn plan_projection_requires_nonzero_correlation_and_exact_abi_shape() {
        let policy = plan_linux_clone_v1(
            &clone_payload(PTHREAD_FLAGS, STACK, TID_SLOT, TLS, TID_SLOT),
            facts(),
        )
        .unwrap();
        let plan = policy.to_mechanism_plan_payload(correlation()).unwrap();
        let bytes = plan.to_le_bytes();
        assert_eq!(&bytes[8..12], &CHILD.to_le_bytes());
        assert_eq!(&bytes[12..16], &PARENT.to_le_bytes());
        assert_eq!(&bytes[16..18], &1u16.to_le_bytes());
        assert_eq!(&bytes[24..28], &LEADER.to_le_bytes());
        assert_eq!(&bytes[64..72], &TID_SLOT.to_le_bytes());
        assert_eq!(&bytes[208..256], &[0; 48]);
        for broken in [
            LinuxClonePlanCorrelationV1 {
                registry_generation: 0,
                ..correlation()
            },
            LinuxClonePlanCorrelationV1 {
                offer_digest: Digest256::zero(),
                ..correlation()
            },
        ] {
            assert!(policy.to_mechanism_plan_payload(broken).is_err());
        }
    }
}
