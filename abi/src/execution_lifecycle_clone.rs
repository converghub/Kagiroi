//! ThreadClone payload vocabulary frozen by the A4.2 contract
//! (`docs/plans/linux-process-lifecycle-transport-v1.md` section 7.2).
//!
//! Copyable correlation data only, never transition authority. Until the
//! A4.2 cutover every lifecycle syscall entry still rejects
//! `ExecutionLifecycleOperationV1::ThreadClone`: the ThreadClone wire
//! validators below and the Kernel lifecycle core's Kernel-internal clone
//! entries stay production caller-zero until the parent capture origin
//! connects them.
//! Validation here is mechanical consistency only: Linux
//! flag semantics belong to LinuxCompat, and identity against the captured
//! origin belongs to the Kernel owner.

use crate::execution_creation::ExecutionCreationBindingV1;
use crate::execution_lifecycle::{
    EXECUTION_LIFECYCLE_ABI_VERSION_V1, EXECUTION_LIFECYCLE_ENDPOINT_DECISION_SIZE_V1,
    EXECUTION_LIFECYCLE_ENVELOPE_SIZE_V1, EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1,
    EXECUTION_LIFECYCLE_MECHANISM_SCHEMA_THREAD_CLONE_V1, EXECUTION_LIFECYCLE_OFFER_SUBMIT_SIZE_V1,
    EXECUTION_LIFECYCLE_PAYLOAD_VERSION_V1, EXECUTION_LIFECYCLE_POLICY_SCHEMA_THREAD_CLONE_V1,
    ExecutionLifecycleDecisionKindV1, ExecutionLifecycleEndpointDecisionV1,
    ExecutionLifecycleMechanismPlanEnvelopeV1, ExecutionLifecycleOfferSubmitV1,
    ExecutionLifecycleOperationV1, ExecutionLifecyclePolicyEnvelopeV1, ExecutionLifecycleReasonV1,
    ExecutionLifecycleTargetDispositionV1, ExecutionLifecycleWireValidationErrorV1,
};
use crate::proof::Digest256;

pub const EXECUTION_CLONE_PAYLOAD_VERSION_V1: u16 = 1;
pub const EXECUTION_LIFECYCLE_THREAD_CLONE_POLICY_PAYLOAD_SIZE_V1: u16 = 160;
pub const EXECUTION_CLONE_MECHANISM_PLAN_PAYLOAD_SIZE_V1: u16 = 256;

pub const LINUX_CLONE_SYSCALL_NR_V1: u16 = 220;
pub const LINUX_CLONE3_SYSCALL_NR_V1: u16 = 435;

pub const EXECUTION_CLONE_RESOURCE_INHERIT_NAMESPACE_V1: u32 = 1 << 0;
pub const EXECUTION_CLONE_RESOURCE_INHERIT_LOG_ROUTE_V1: u32 = 1 << 1;
pub const EXECUTION_CLONE_RESOURCE_INHERIT_SCHED_CONFIG_V1: u32 = 1 << 2;
pub const EXECUTION_CLONE_RESOURCE_INHERIT_DELEGABLE_CAPS_V1: u32 = 1 << 3;
/// Transitional Linux personality state operations; removed with the A5
/// owned nr94 cutover and B2.3B wait/reap (section 7.2, decision 5).
pub const EXECUTION_CLONE_RESOURCE_LINUX_SHARE_FILES_V1: u32 = 1 << 8;
pub const EXECUTION_CLONE_RESOURCE_LINUX_COPY_FILES_V1: u32 = 1 << 9;
pub const EXECUTION_CLONE_RESOURCE_LINUX_SHARE_FS_V1: u32 = 1 << 10;
pub const EXECUTION_CLONE_RESOURCE_LINUX_SHARE_SIGHAND_V1: u32 = 1 << 11;
pub const EXECUTION_CLONE_RESOURCE_LINUX_SHARE_SYSVSEM_V1: u32 = 1 << 12;
/// New private-ID mapping domain for a copy-on-write process. Native fs,
/// network, and PID namespace bindings still use the independent inherit bit.
pub const EXECUTION_CLONE_RESOURCE_NEW_ID_DOMAIN_V1: u32 = 1 << 13;
/// A fresh Linux process-number domain in the same native protection domain.
pub const EXECUTION_CLONE_RESOURCE_NEW_PID_DOMAIN_V1: u32 = 1 << 14;
pub const EXECUTION_CLONE_RESOURCE_KNOWN_MASK_V1: u32 =
    EXECUTION_CLONE_RESOURCE_INHERIT_NAMESPACE_V1
        | EXECUTION_CLONE_RESOURCE_INHERIT_LOG_ROUTE_V1
        | EXECUTION_CLONE_RESOURCE_INHERIT_SCHED_CONFIG_V1
        | EXECUTION_CLONE_RESOURCE_INHERIT_DELEGABLE_CAPS_V1
        | EXECUTION_CLONE_RESOURCE_LINUX_SHARE_FILES_V1
        | EXECUTION_CLONE_RESOURCE_LINUX_COPY_FILES_V1
        | EXECUTION_CLONE_RESOURCE_LINUX_SHARE_FS_V1
        | EXECUTION_CLONE_RESOURCE_LINUX_SHARE_SIGHAND_V1
        | EXECUTION_CLONE_RESOURCE_LINUX_SHARE_SYSVSEM_V1
        | EXECUTION_CLONE_RESOURCE_NEW_ID_DOMAIN_V1
        | EXECUTION_CLONE_RESOURCE_NEW_PID_DOMAIN_V1;

pub const EXECUTION_CLONE_PLAN_SET_TLS_V1: u32 = 1 << 0;
pub const EXECUTION_CLONE_PLAN_KNOWN_BITS_V1: u32 = EXECUTION_CLONE_PLAN_SET_TLS_V1;

#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionCloneAddressSpaceModeV1 {
    ShareRootSameGroup = 1,
    CopyOnWriteNewGroup = 2,
    ShareRootNewGroup = 3,
}

impl ExecutionCloneAddressSpaceModeV1 {
    pub const fn from_wire(value: u16) -> Option<Self> {
        match value {
            1 => Some(Self::ShareRootSameGroup),
            2 => Some(Self::CopyOnWriteNewGroup),
            3 => Some(Self::ShareRootNewGroup),
            _ => None,
        }
    }

    pub const fn creates_group(self) -> bool {
        !matches!(self, Self::ShareRootSameGroup)
    }
}

#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionCloneParentDispositionV1 {
    ResumeWithChildTid = 1,
    ParkUntilChildExecOrExit = 2,
}

impl ExecutionCloneParentDispositionV1 {
    pub const fn from_wire(value: u16) -> Option<Self> {
        match value {
            1 => Some(Self::ResumeWithChildTid),
            2 => Some(Self::ParkUntilChildExecOrExit),
            _ => None,
        }
    }
}

/// Policy payload (schema `0x0102`). The Kernel fills it from the trapped
/// syscall without interpreting any argument.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExecutionLifecycleThreadClonePolicyPayloadV1 {
    pub version: u16,
    pub size: u16,
    pub flags: u32,
    pub syscall_nr: u16,
    pub reserved0: u16,
    pub parent_pid: u32,
    pub child_pid: u32,
    pub reserved1: u32,
    pub raw_flags: u64,
    pub stack: u64,
    pub stack_size: u64,
    pub parent_tid_addr: u64,
    pub child_tid_addr: u64,
    pub tls: u64,
    pub pidfd_addr: u64,
    pub exit_signal: u64,
    pub set_tid_addr: u64,
    pub set_tid_size: u64,
    pub cgroup: u64,
    pub parent_root: u64,
    pub parent_address_space_incarnation: u64,
    pub parent_address_revision: u64,
    pub parent_trap_generation: u64,
    pub reserved2: [u8; 16],
}

/// Policy-free clone mechanism plan (schema `0x0202`, the section 7
/// `ExecutionCloneMechanismPlanV1`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExecutionCloneMechanismPlanPayloadV1 {
    pub version: u16,
    pub size: u16,
    pub flags: u32,
    pub child_pid: u32,
    pub parent_pid: u32,
    pub address_space_mode: u16,
    pub parent_disposition: u16,
    pub resource_operation_mask: u32,
    pub linux_group_id: u32,
    pub linux_parent_group_id: u32,
    pub child_stack: u64,
    pub child_tls: u64,
    pub parent_tid_addr: u64,
    pub child_tid_addr: u64,
    pub clear_child_tid_addr: u64,
    pub parent_tid_value: u32,
    pub child_tid_value: u32,
    pub exit_signal: u32,
    pub plan_bits: u32,
    pub registry_generation: u64,
    pub topology_sequence: u64,
    pub endpoint_binding_generation: u64,
    pub mechanism_receipt_digest: Digest256,
    pub policy_envelope_digest: Digest256,
    pub offer_digest: Digest256,
    pub reserved0: [u8; 48],
}

const _: () = {
    use core::mem::{align_of, offset_of, size_of};
    type P = ExecutionLifecycleThreadClonePolicyPayloadV1;
    assert!(size_of::<P>() == EXECUTION_LIFECYCLE_THREAD_CLONE_POLICY_PAYLOAD_SIZE_V1 as usize);
    assert!(align_of::<P>() == 8);
    assert!(offset_of!(P, syscall_nr) == 8);
    assert!(offset_of!(P, parent_pid) == 12);
    assert!(offset_of!(P, child_pid) == 16);
    assert!(offset_of!(P, raw_flags) == 24);
    assert!(offset_of!(P, cgroup) == 104);
    assert!(offset_of!(P, parent_root) == 112);
    assert!(offset_of!(P, parent_trap_generation) == 136);
    assert!(offset_of!(P, reserved2) == 144);

    type M = ExecutionCloneMechanismPlanPayloadV1;
    assert!(size_of::<M>() == EXECUTION_CLONE_MECHANISM_PLAN_PAYLOAD_SIZE_V1 as usize);
    assert!(align_of::<M>() == 8);
    assert!(offset_of!(M, child_pid) == 8);
    assert!(offset_of!(M, address_space_mode) == 16);
    assert!(offset_of!(M, resource_operation_mask) == 20);
    assert!(offset_of!(M, linux_group_id) == 24);
    assert!(offset_of!(M, child_stack) == 32);
    assert!(offset_of!(M, parent_tid_addr) == 48);
    assert!(offset_of!(M, clear_child_tid_addr) == 64);
    assert!(offset_of!(M, parent_tid_value) == 72);
    assert!(offset_of!(M, plan_bits) == 84);
    assert!(offset_of!(M, registry_generation) == 88);
    assert!(offset_of!(M, mechanism_receipt_digest) == 112);
    assert!(offset_of!(M, policy_envelope_digest) == 144);
    assert!(offset_of!(M, offer_digest) == 176);
    assert!(offset_of!(M, reserved0) == 208);
    // Both payloads fit the shared 432-byte envelope payload.
    assert!(size_of::<P>() <= crate::execution_lifecycle::EXECUTION_LIFECYCLE_PAYLOAD_MAX_V1);
    assert!(size_of::<M>() <= crate::execution_lifecycle::EXECUTION_LIFECYCLE_PAYLOAD_MAX_V1);
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionCloneValidationErrorV1 {
    Truncated,
    UnsupportedVersion,
    InvalidSize,
    NonZeroReserved,
    InvalidSyscall,
    InvalidIdentity,
    InvalidAddressSpaceMode,
    InvalidParentDisposition,
    InconsistentPlan,
    UnknownResourceOperation,
    MisalignedAddress,
    InvalidGeneration,
    InvalidDigest,
}

type Error = ExecutionCloneValidationErrorV1;

struct LeWriter<'a> {
    bytes: &'a mut [u8],
    at: usize,
}

impl LeWriter<'_> {
    fn u16(&mut self, value: u16) {
        self.bytes[self.at..self.at + 2].copy_from_slice(&value.to_le_bytes());
        self.at += 2;
    }
    fn u32(&mut self, value: u32) {
        self.bytes[self.at..self.at + 4].copy_from_slice(&value.to_le_bytes());
        self.at += 4;
    }
    fn u64(&mut self, value: u64) {
        self.bytes[self.at..self.at + 8].copy_from_slice(&value.to_le_bytes());
        self.at += 8;
    }
    fn raw(&mut self, value: &[u8]) {
        self.bytes[self.at..self.at + value.len()].copy_from_slice(value);
        self.at += value.len();
    }
}

struct LeReader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl LeReader<'_> {
    fn take<const N: usize>(&mut self) -> [u8; N] {
        let mut out = [0; N];
        out.copy_from_slice(&self.bytes[self.at..self.at + N]);
        self.at += N;
        out
    }
    fn u16(&mut self) -> u16 {
        u16::from_le_bytes(self.take())
    }
    fn u32(&mut self) -> u32 {
        u32::from_le_bytes(self.take())
    }
    fn u64(&mut self) -> u64 {
        u64::from_le_bytes(self.take())
    }
    fn digest(&mut self) -> Digest256 {
        Digest256::from_bytes(self.take())
    }
}

impl ExecutionLifecycleThreadClonePolicyPayloadV1 {
    pub const BYTES: usize = EXECUTION_LIFECYCLE_THREAD_CLONE_POLICY_PAYLOAD_SIZE_V1 as usize;

    pub fn to_le_bytes(&self) -> [u8; Self::BYTES] {
        let mut bytes = [0; Self::BYTES];
        let mut w = LeWriter {
            bytes: &mut bytes,
            at: 0,
        };
        w.u16(self.version);
        w.u16(self.size);
        w.u32(self.flags);
        w.u16(self.syscall_nr);
        w.u16(self.reserved0);
        w.u32(self.parent_pid);
        w.u32(self.child_pid);
        w.u32(self.reserved1);
        for value in [
            self.raw_flags,
            self.stack,
            self.stack_size,
            self.parent_tid_addr,
            self.child_tid_addr,
            self.tls,
            self.pidfd_addr,
            self.exit_signal,
            self.set_tid_addr,
            self.set_tid_size,
            self.cgroup,
            self.parent_root,
            self.parent_address_space_incarnation,
            self.parent_address_revision,
            self.parent_trap_generation,
        ] {
            w.u64(value);
        }
        w.raw(&self.reserved2);
        bytes
    }

    pub fn from_le_bytes(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < Self::BYTES {
            return Err(Error::Truncated);
        }
        let mut r = LeReader { bytes, at: 0 };
        Ok(Self {
            version: r.u16(),
            size: r.u16(),
            flags: r.u32(),
            syscall_nr: r.u16(),
            reserved0: r.u16(),
            parent_pid: r.u32(),
            child_pid: r.u32(),
            reserved1: r.u32(),
            raw_flags: r.u64(),
            stack: r.u64(),
            stack_size: r.u64(),
            parent_tid_addr: r.u64(),
            child_tid_addr: r.u64(),
            tls: r.u64(),
            pidfd_addr: r.u64(),
            exit_signal: r.u64(),
            set_tid_addr: r.u64(),
            set_tid_size: r.u64(),
            cgroup: r.u64(),
            parent_root: r.u64(),
            parent_address_space_incarnation: r.u64(),
            parent_address_revision: r.u64(),
            parent_trap_generation: r.u64(),
            reserved2: r.take(),
        })
    }
}

impl ExecutionCloneMechanismPlanPayloadV1 {
    pub const BYTES: usize = EXECUTION_CLONE_MECHANISM_PLAN_PAYLOAD_SIZE_V1 as usize;

    pub fn to_le_bytes(&self) -> [u8; Self::BYTES] {
        let mut bytes = [0; Self::BYTES];
        let mut w = LeWriter {
            bytes: &mut bytes,
            at: 0,
        };
        w.u16(self.version);
        w.u16(self.size);
        w.u32(self.flags);
        w.u32(self.child_pid);
        w.u32(self.parent_pid);
        w.u16(self.address_space_mode);
        w.u16(self.parent_disposition);
        w.u32(self.resource_operation_mask);
        w.u32(self.linux_group_id);
        w.u32(self.linux_parent_group_id);
        for value in [
            self.child_stack,
            self.child_tls,
            self.parent_tid_addr,
            self.child_tid_addr,
            self.clear_child_tid_addr,
        ] {
            w.u64(value);
        }
        for value in [
            self.parent_tid_value,
            self.child_tid_value,
            self.exit_signal,
            self.plan_bits,
        ] {
            w.u32(value);
        }
        for value in [
            self.registry_generation,
            self.topology_sequence,
            self.endpoint_binding_generation,
        ] {
            w.u64(value);
        }
        w.raw(&self.mechanism_receipt_digest.0);
        w.raw(&self.policy_envelope_digest.0);
        w.raw(&self.offer_digest.0);
        w.raw(&self.reserved0);
        bytes
    }

    pub fn from_le_bytes(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < Self::BYTES {
            return Err(Error::Truncated);
        }
        let mut r = LeReader { bytes, at: 0 };
        Ok(Self {
            version: r.u16(),
            size: r.u16(),
            flags: r.u32(),
            child_pid: r.u32(),
            parent_pid: r.u32(),
            address_space_mode: r.u16(),
            parent_disposition: r.u16(),
            resource_operation_mask: r.u32(),
            linux_group_id: r.u32(),
            linux_parent_group_id: r.u32(),
            child_stack: r.u64(),
            child_tls: r.u64(),
            parent_tid_addr: r.u64(),
            child_tid_addr: r.u64(),
            clear_child_tid_addr: r.u64(),
            parent_tid_value: r.u32(),
            child_tid_value: r.u32(),
            exit_signal: r.u32(),
            plan_bits: r.u32(),
            registry_generation: r.u64(),
            topology_sequence: r.u64(),
            endpoint_binding_generation: r.u64(),
            mechanism_receipt_digest: r.digest(),
            policy_envelope_digest: r.digest(),
            offer_digest: r.digest(),
            reserved0: r.take(),
        })
    }
}

const fn distinct_valid_pids(a: u32, b: u32) -> bool {
    a != b
        && crate::proc::exact_pid_identity_is_valid_v1(a)
        && crate::proc::exact_pid_identity_is_valid_v1(b)
}

const fn tid_address_ok(address: u64) -> bool {
    address % 4 == 0
}

/// Mechanical checks of a Kernel-filled policy payload. clone (220) carries
/// its exit signal inside `raw_flags`, so the clone3-only fields stay zero.
pub fn validate_thread_clone_policy_payload_v1(
    payload: &ExecutionLifecycleThreadClonePolicyPayloadV1,
) -> Result<(), Error> {
    if payload.version != EXECUTION_CLONE_PAYLOAD_VERSION_V1 {
        return Err(Error::UnsupportedVersion);
    }
    if payload.size != EXECUTION_LIFECYCLE_THREAD_CLONE_POLICY_PAYLOAD_SIZE_V1 {
        return Err(Error::InvalidSize);
    }
    if payload.flags != 0
        || payload.reserved0 != 0
        || payload.reserved1 != 0
        || payload.reserved2 != [0; 16]
    {
        return Err(Error::NonZeroReserved);
    }
    match payload.syscall_nr {
        LINUX_CLONE3_SYSCALL_NR_V1 => {}
        LINUX_CLONE_SYSCALL_NR_V1
            if payload.stack_size == 0
                && payload.pidfd_addr == 0
                && payload.exit_signal == 0
                && payload.set_tid_addr == 0
                && payload.set_tid_size == 0
                && payload.cgroup == 0 => {}
        _ => return Err(Error::InvalidSyscall),
    }
    if !distinct_valid_pids(payload.parent_pid, payload.child_pid) {
        return Err(Error::InvalidIdentity);
    }
    if payload.parent_root == 0 || payload.parent_root & 0xfff != 0 {
        return Err(Error::InvalidIdentity);
    }
    if payload.parent_address_space_incarnation == 0
        || payload.parent_address_revision == 0
        || payload.parent_trap_generation == 0
    {
        return Err(Error::InvalidGeneration);
    }
    Ok(())
}

/// Mechanical checks of a LinuxCompat-built plan. A same-group clone shares
/// the root and resumes the parent; a new group's id is the child itself;
/// a shared-root new group (vfork) parks the parent until the child's exec or
/// exit under the composite two-TGID fence.
pub fn validate_execution_clone_mechanism_plan_payload_v1(
    plan: &ExecutionCloneMechanismPlanPayloadV1,
) -> Result<(), Error> {
    if plan.version != EXECUTION_CLONE_PAYLOAD_VERSION_V1 {
        return Err(Error::UnsupportedVersion);
    }
    if plan.size != EXECUTION_CLONE_MECHANISM_PLAN_PAYLOAD_SIZE_V1 {
        return Err(Error::InvalidSize);
    }
    if plan.flags != 0 || plan.reserved0 != [0; 48] {
        return Err(Error::NonZeroReserved);
    }
    if !distinct_valid_pids(plan.parent_pid, plan.child_pid)
        || !crate::proc::exact_pid_identity_is_valid_v1(plan.linux_group_id)
        || !crate::proc::exact_pid_identity_is_valid_v1(plan.linux_parent_group_id)
    {
        return Err(Error::InvalidIdentity);
    }
    let mode = ExecutionCloneAddressSpaceModeV1::from_wire(plan.address_space_mode)
        .ok_or(Error::InvalidAddressSpaceMode)?;
    let disposition = ExecutionCloneParentDispositionV1::from_wire(plan.parent_disposition)
        .ok_or(Error::InvalidParentDisposition)?;
    let group_consistent = if mode.creates_group() {
        plan.linux_group_id == plan.child_pid
    } else {
        plan.linux_group_id != plan.child_pid
    };
    let disposition_consistent = match mode {
        ExecutionCloneAddressSpaceModeV1::ShareRootSameGroup => {
            disposition == ExecutionCloneParentDispositionV1::ResumeWithChildTid
        }
        ExecutionCloneAddressSpaceModeV1::ShareRootNewGroup => {
            disposition == ExecutionCloneParentDispositionV1::ParkUntilChildExecOrExit
        }
        ExecutionCloneAddressSpaceModeV1::CopyOnWriteNewGroup => true,
    };
    if !group_consistent || !disposition_consistent {
        return Err(Error::InconsistentPlan);
    }
    let pid_domain_resources = EXECUTION_CLONE_RESOURCE_INHERIT_NAMESPACE_V1
        | EXECUTION_CLONE_RESOURCE_LINUX_COPY_FILES_V1;
    if plan.resource_operation_mask & EXECUTION_CLONE_RESOURCE_NEW_PID_DOMAIN_V1 != 0
        && (mode != ExecutionCloneAddressSpaceModeV1::CopyOnWriteNewGroup
            || plan.resource_operation_mask & pid_domain_resources != pid_domain_resources)
    {
        return Err(Error::InconsistentPlan);
    }
    if plan.resource_operation_mask & EXECUTION_CLONE_RESOURCE_NEW_ID_DOMAIN_V1 != 0
        && (mode != ExecutionCloneAddressSpaceModeV1::CopyOnWriteNewGroup
            || plan.resource_operation_mask & EXECUTION_CLONE_RESOURCE_LINUX_COPY_FILES_V1 == 0
            || plan.resource_operation_mask
                & (EXECUTION_CLONE_RESOURCE_LINUX_SHARE_FS_V1
                    | EXECUTION_CLONE_RESOURCE_LINUX_SHARE_FILES_V1)
                != 0)
    {
        return Err(Error::InconsistentPlan);
    }
    if plan.resource_operation_mask & !EXECUTION_CLONE_RESOURCE_KNOWN_MASK_V1 != 0
        || plan.plan_bits & !EXECUTION_CLONE_PLAN_KNOWN_BITS_V1 != 0
    {
        return Err(Error::UnknownResourceOperation);
    }
    let files = EXECUTION_CLONE_RESOURCE_LINUX_SHARE_FILES_V1
        | EXECUTION_CLONE_RESOURCE_LINUX_COPY_FILES_V1;
    if plan.resource_operation_mask & files == files
        || (plan.plan_bits & EXECUTION_CLONE_PLAN_SET_TLS_V1 == 0 && plan.child_tls != 0)
        || (plan.parent_tid_addr == 0 && plan.parent_tid_value != 0)
        || (plan.child_tid_addr == 0 && plan.child_tid_value != 0)
    {
        return Err(Error::InconsistentPlan);
    }
    if !tid_address_ok(plan.parent_tid_addr)
        || !tid_address_ok(plan.child_tid_addr)
        || !tid_address_ok(plan.clear_child_tid_addr)
        || plan.child_stack % 16 != 0
    {
        return Err(Error::MisalignedAddress);
    }
    if plan.registry_generation == 0
        || plan.topology_sequence == 0
        || plan.endpoint_binding_generation == 0
    {
        return Err(Error::InvalidGeneration);
    }
    if plan.mechanism_receipt_digest.is_zero()
        || plan.policy_envelope_digest.is_zero()
        || plan.offer_digest.is_zero()
    {
        return Err(Error::InvalidDigest);
    }
    Ok(())
}

type WireError = ExecutionLifecycleWireValidationErrorV1;

/// The common frame of a ThreadClone envelope. The policy (`0x0102`) and
/// mechanism-plan (`0x0202`) envelopes have identical wire layouts.
struct ThreadCloneEnvelopeFrameV1<'a> {
    version: u16,
    size: u16,
    schema: u16,
    operation: u16,
    payload_len: u16,
    proof_and_reserved_zero: bool,
    payload: &'a [u8],
    digest: &'a Digest256,
}

impl ThreadCloneEnvelopeFrameV1<'_> {
    fn validate(&self, expected_schema: u16, expected_len: u16) -> Result<(), WireError> {
        if self.version != EXECUTION_LIFECYCLE_PAYLOAD_VERSION_V1 {
            return Err(WireError::UnsupportedVersion);
        }
        if self.size != EXECUTION_LIFECYCLE_ENVELOPE_SIZE_V1 {
            return Err(WireError::InvalidSize);
        }
        if self.schema != expected_schema
            || self.operation != ExecutionLifecycleOperationV1::ThreadClone as u16
            || self.payload_len != expected_len
        {
            return Err(WireError::InvalidEnvelope);
        }
        if !self.proof_and_reserved_zero
            || self.payload[usize::from(expected_len)..]
                .iter()
                .any(|byte| *byte != 0)
        {
            return Err(WireError::NonZeroProofOrReserved);
        }
        if self.digest.is_zero() {
            return Err(WireError::InvalidDigest);
        }
        Ok(())
    }
}

/// Kernel-filled ThreadClone policy envelope: frame plus the mechanical
/// payload checks above.
pub fn validate_execution_lifecycle_thread_clone_policy_envelope_v1(
    envelope: &ExecutionLifecyclePolicyEnvelopeV1,
) -> Result<ExecutionLifecycleThreadClonePolicyPayloadV1, WireError> {
    ThreadCloneEnvelopeFrameV1 {
        version: envelope.version,
        size: envelope.size,
        schema: envelope.schema,
        operation: envelope.operation,
        payload_len: envelope.payload_len,
        proof_and_reserved_zero: envelope.acceptance_eligible == 0
            && envelope.release_proof == 0
            && envelope.reserved0 == [0; 4]
            && envelope.reserved1 == [0; 32],
        payload: &envelope.payload,
        digest: &envelope.envelope_digest,
    }
    .validate(
        EXECUTION_LIFECYCLE_POLICY_SCHEMA_THREAD_CLONE_V1,
        EXECUTION_LIFECYCLE_THREAD_CLONE_POLICY_PAYLOAD_SIZE_V1,
    )?;
    let payload = ExecutionLifecycleThreadClonePolicyPayloadV1::from_le_bytes(&envelope.payload)
        .map_err(|_| WireError::InvalidEnvelope)?;
    validate_thread_clone_policy_payload_v1(&payload).map_err(|_| WireError::InvalidEnvelope)?;
    Ok(payload)
}

/// LinuxCompat-built clone mechanism-plan envelope: frame plus the
/// mechanical plan checks above.
pub fn validate_execution_lifecycle_clone_mechanism_plan_envelope_v1(
    envelope: &ExecutionLifecycleMechanismPlanEnvelopeV1,
) -> Result<ExecutionCloneMechanismPlanPayloadV1, WireError> {
    ThreadCloneEnvelopeFrameV1 {
        version: envelope.version,
        size: envelope.size,
        schema: envelope.schema,
        operation: envelope.operation,
        payload_len: envelope.payload_len,
        proof_and_reserved_zero: envelope.acceptance_eligible == 0
            && envelope.release_proof == 0
            && envelope.reserved0 == [0; 4]
            && envelope.reserved1 == [0; 32],
        payload: &envelope.payload,
        digest: &envelope.envelope_digest,
    }
    .validate(
        EXECUTION_LIFECYCLE_MECHANISM_SCHEMA_THREAD_CLONE_V1,
        EXECUTION_CLONE_MECHANISM_PLAN_PAYLOAD_SIZE_V1,
    )?;
    let plan = ExecutionCloneMechanismPlanPayloadV1::from_le_bytes(&envelope.payload)
        .map_err(|_| WireError::InvalidEnvelope)?;
    validate_execution_clone_mechanism_plan_payload_v1(&plan)
        .map_err(|_| WireError::InvalidEnvelope)?;
    Ok(plan)
}

/// The Kernel-built ThreadClone offer record carried in the endpoint event
/// body (section 7.2): no creation binding, and the captured parent and
/// reserved child in the policy payload are both distinct from the endpoint.
/// Identity against the captured origin stays with the Kernel owner.
pub fn validate_execution_lifecycle_thread_clone_offer_submit_v1(
    offer: &ExecutionLifecycleOfferSubmitV1,
) -> Result<ExecutionLifecycleThreadClonePolicyPayloadV1, WireError> {
    if offer.version != EXECUTION_LIFECYCLE_ABI_VERSION_V1 {
        return Err(WireError::UnsupportedVersion);
    }
    if offer.size != EXECUTION_LIFECYCLE_OFFER_SUBMIT_SIZE_V1 {
        return Err(WireError::InvalidSize);
    }
    if offer.operation != ExecutionLifecycleOperationV1::ThreadClone as u16
        || offer.policy_schema != EXECUTION_LIFECYCLE_POLICY_SCHEMA_THREAD_CLONE_V1
    {
        return Err(WireError::UnsupportedOperation);
    }
    if offer.acceptance_eligible != 0
        || offer.release_proof != 0
        || offer.reserved0 != [0; 6]
        || offer.reserved1 != 0
    {
        return Err(WireError::NonZeroProofOrReserved);
    }
    if offer.operation_sequence == 0
        || offer.correlation_nonce.is_zero()
        || !crate::proc::exact_pid_identity_is_valid_v1(offer.endpoint_pid)
        || offer.binding_generation == 0
        || offer.endpoint_role_digest.is_zero()
    {
        return Err(WireError::InvalidGeneration);
    }
    if offer.creation_binding != ExecutionCreationBindingV1::default() {
        return Err(WireError::InvalidIdentity);
    }
    let payload =
        validate_execution_lifecycle_thread_clone_policy_envelope_v1(&offer.policy_envelope)?;
    if payload.parent_pid == offer.endpoint_pid || payload.child_pid == offer.endpoint_pid {
        return Err(WireError::InvalidIdentity);
    }
    Ok(payload)
}

/// A mechanically valid ThreadClone endpoint decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionLifecycleThreadCloneDecisionV1 {
    /// Permit carrying the decoded clone plan.
    Permit(ExecutionCloneMechanismPlanPayloadV1),
    /// Reject carrying the negative Linux errno read from `reserved1`.
    Reject {
        errno: i32,
    },
    InvalidationAck,
}

/// Linux errno range a ThreadClone reject may carry (negative, nonzero).
const LINUX_MAX_ERRNO_V1: i32 = 4095;

/// Mechanical checks of a ThreadClone endpoint decision (section 7.2). The
/// clone parent is a dynamic PID; only a Reject may carry a nonzero
/// `reserved1`, read as a negative Linux errno. Identity against the offer and
/// the captured origin stays with the Kernel owner.
pub fn validate_execution_lifecycle_thread_clone_endpoint_decision_v1(
    decision: &ExecutionLifecycleEndpointDecisionV1,
) -> Result<ExecutionLifecycleThreadCloneDecisionV1, WireError> {
    if decision.version != EXECUTION_LIFECYCLE_ABI_VERSION_V1 {
        return Err(WireError::UnsupportedVersion);
    }
    if decision.size != EXECUTION_LIFECYCLE_ENDPOINT_DECISION_SIZE_V1 {
        return Err(WireError::InvalidSize);
    }
    if decision.operation != ExecutionLifecycleOperationV1::ThreadClone as u16 {
        return Err(WireError::UnsupportedOperation);
    }
    let reject = decision.decision_kind == ExecutionLifecycleDecisionKindV1::Reject as u16;
    if decision.acceptance_eligible != 0
        || decision.release_proof != 0
        || decision.reserved0 != [0; 6]
        || (!reject && decision.reserved1 != 0)
        || decision.reserved2 != [0; 48]
    {
        return Err(WireError::NonZeroProofOrReserved);
    }
    if decision.slot_index as usize >= EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1
        || !crate::proc::is_dynamic_pid_v1(decision.target_pid)
        || !crate::proc::is_dynamic_pid_v1(decision.creator_pid)
        || !crate::proc::exact_pid_identity_is_valid_v1(decision.endpoint_pid)
        || decision.target_pid == decision.endpoint_pid
        || decision.target_pid == decision.creator_pid
        || decision.endpoint_pid == decision.creator_pid
        || decision.slot_generation == 0
        || decision.binding_generation == 0
        || decision.endpoint_delivery_generation == 0
    {
        return Err(WireError::InvalidIdentity);
    }
    if decision.offer_digest.is_zero()
        || decision.endpoint_event_digest.is_zero()
        || decision.decision_digest.is_zero()
    {
        return Err(WireError::InvalidDigest);
    }
    match decision.decision_kind {
        value if value == ExecutionLifecycleDecisionKindV1::Permit as u16 => {
            if decision.decision_reason != ExecutionLifecycleReasonV1::None as u16
                || decision.target_disposition
                    != ExecutionLifecycleTargetDispositionV1::ClosedPresent as u16
                || decision.registry_generation == 0
                || decision.topology_sequence == 0
            {
                return Err(WireError::InvalidDecision);
            }
            let plan = validate_execution_lifecycle_clone_mechanism_plan_envelope_v1(
                &decision.mechanism_plan,
            )?;
            if decision.mechanism_plan_or_invalidation_digest
                != decision.mechanism_plan.envelope_digest
            {
                return Err(WireError::InvalidDigest);
            }
            if plan.child_pid != decision.target_pid
                || plan.parent_pid != decision.creator_pid
                || plan.registry_generation != decision.registry_generation
                || plan.topology_sequence != decision.topology_sequence
                || plan.endpoint_binding_generation != decision.binding_generation
                || plan.offer_digest != decision.offer_digest
            {
                return Err(WireError::InvalidIdentity);
            }
            Ok(ExecutionLifecycleThreadCloneDecisionV1::Permit(plan))
        }
        value if value == ExecutionLifecycleDecisionKindV1::Reject as u16 => {
            let errno = decision.reserved1 as i32;
            if !(-LINUX_MAX_ERRNO_V1..0).contains(&errno) {
                return Err(WireError::InvalidReason);
            }
            if !crate::execution_lifecycle::linux_reject_reason_is_allowed_v1(
                decision.decision_reason,
            ) {
                return Err(WireError::InvalidReason);
            }
            if !crate::execution_lifecycle::reject_reason_disposition_matches_v1(
                decision.decision_reason,
                decision.target_disposition,
            ) {
                return Err(WireError::InvalidDisposition);
            }
            if (decision.registry_generation == 0) != (decision.topology_sequence == 0) {
                return Err(WireError::InvalidGeneration);
            }
            if !decision.mechanism_plan_or_invalidation_digest.is_zero()
                || !crate::execution_lifecycle::mechanism_plan_is_zero_v1(&decision.mechanism_plan)
            {
                return Err(WireError::InvalidEnvelope);
            }
            Ok(ExecutionLifecycleThreadCloneDecisionV1::Reject { errno })
        }
        value if value == ExecutionLifecycleDecisionKindV1::InvalidationAck as u16 => {
            if decision.decision_reason == ExecutionLifecycleReasonV1::None as u16
                || !matches!(
                    decision.target_disposition,
                    value if value
                        == ExecutionLifecycleTargetDispositionV1::ClosedPresent as u16
                        || value == ExecutionLifecycleTargetDispositionV1::TargetAbsent as u16
                        || value == ExecutionLifecycleTargetDispositionV1::OutcomeUnknown as u16
                )
            {
                return Err(WireError::InvalidDecision);
            }
            if decision.mechanism_plan_or_invalidation_digest.is_zero()
                || !crate::execution_lifecycle::mechanism_plan_is_zero_v1(&decision.mechanism_plan)
            {
                return Err(WireError::InvalidEnvelope);
            }
            Ok(ExecutionLifecycleThreadCloneDecisionV1::InvalidationAck)
        }
        _ => Err(WireError::InvalidDecision),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PARENT: u32 = (3 << crate::proc::PID_INDEX_BITS_V1) | 41;
    const CHILD: u32 = (5 << crate::proc::PID_INDEX_BITS_V1) | 42;

    fn policy() -> ExecutionLifecycleThreadClonePolicyPayloadV1 {
        ExecutionLifecycleThreadClonePolicyPayloadV1 {
            version: EXECUTION_CLONE_PAYLOAD_VERSION_V1,
            size: EXECUTION_LIFECYCLE_THREAD_CLONE_POLICY_PAYLOAD_SIZE_V1,
            syscall_nr: LINUX_CLONE_SYSCALL_NR_V1,
            parent_pid: PARENT,
            child_pid: CHILD,
            raw_flags: 0x3d0f00,
            stack: 0x3687_4a440,
            parent_tid_addr: 0x3687_4ac50,
            child_tid_addr: 0x3687_4ac50,
            tls: 0x3687_4b2c0,
            parent_root: 0x6b1b_7000,
            parent_address_space_incarnation: 7,
            parent_address_revision: 1,
            parent_trap_generation: 9,
            ..Default::default()
        }
    }

    fn thread_plan() -> ExecutionCloneMechanismPlanPayloadV1 {
        ExecutionCloneMechanismPlanPayloadV1 {
            version: EXECUTION_CLONE_PAYLOAD_VERSION_V1,
            size: EXECUTION_CLONE_MECHANISM_PLAN_PAYLOAD_SIZE_V1,
            flags: 0,
            child_pid: CHILD,
            parent_pid: PARENT,
            address_space_mode: ExecutionCloneAddressSpaceModeV1::ShareRootSameGroup as u16,
            parent_disposition: ExecutionCloneParentDispositionV1::ResumeWithChildTid as u16,
            resource_operation_mask: EXECUTION_CLONE_RESOURCE_INHERIT_NAMESPACE_V1
                | EXECUTION_CLONE_RESOURCE_LINUX_SHARE_FILES_V1
                | EXECUTION_CLONE_RESOURCE_LINUX_SHARE_SIGHAND_V1,
            linux_group_id: PARENT,
            linux_parent_group_id: PARENT,
            child_stack: 0x3687_4a440,
            child_tls: 0x3687_4b2c0,
            parent_tid_addr: 0x3687_4ac50,
            child_tid_addr: 0,
            clear_child_tid_addr: 0x3687_4ac50,
            parent_tid_value: 42,
            child_tid_value: 0,
            exit_signal: 0,
            plan_bits: EXECUTION_CLONE_PLAN_SET_TLS_V1,
            registry_generation: 3,
            topology_sequence: 4,
            endpoint_binding_generation: 5,
            mechanism_receipt_digest: Digest256::from_bytes([1; 32]),
            policy_envelope_digest: Digest256::from_bytes([2; 32]),
            offer_digest: Digest256::from_bytes([3; 32]),
            reserved0: [0; 48],
        }
    }

    #[test]
    fn policy_payload_is_mechanically_exact() {
        assert_eq!(validate_thread_clone_policy_payload_v1(&policy()), Ok(()));
        let mut clone3 = policy();
        clone3.syscall_nr = LINUX_CLONE3_SYSCALL_NR_V1;
        clone3.exit_signal = 17;
        clone3.stack_size = 0x1000;
        assert_eq!(validate_thread_clone_policy_payload_v1(&clone3), Ok(()));
        let cases: [(fn(&mut ExecutionLifecycleThreadClonePolicyPayloadV1), Error); 9] = [
            (|p| p.version = 2, Error::UnsupportedVersion),
            (|p| p.size = 128, Error::InvalidSize),
            (|p| p.reserved2[15] = 1, Error::NonZeroReserved),
            (|p| p.syscall_nr = 56, Error::InvalidSyscall),
            (|p| p.exit_signal = 17, Error::InvalidSyscall),
            (|p| p.child_pid = p.parent_pid, Error::InvalidIdentity),
            (|p| p.child_pid = 0, Error::InvalidIdentity),
            (|p| p.parent_root = 0x6b1b_7008, Error::InvalidIdentity),
            (|p| p.parent_trap_generation = 0, Error::InvalidGeneration),
        ];
        for (mutate, expected) in cases {
            let mut payload = policy();
            mutate(&mut payload);
            assert_eq!(
                validate_thread_clone_policy_payload_v1(&payload),
                Err(expected)
            );
        }
    }

    #[test]
    fn mechanism_plan_accepts_thread_fork_and_vfork_shapes_only() {
        assert_eq!(
            validate_execution_clone_mechanism_plan_payload_v1(&thread_plan()),
            Ok(())
        );
        let mut fork = thread_plan();
        fork.address_space_mode = ExecutionCloneAddressSpaceModeV1::CopyOnWriteNewGroup as u16;
        fork.linux_group_id = CHILD;
        fork.resource_operation_mask = EXECUTION_CLONE_RESOURCE_LINUX_COPY_FILES_V1;
        fork.exit_signal = 17;
        assert_eq!(
            validate_execution_clone_mechanism_plan_payload_v1(&fork),
            Ok(())
        );
        let mut vfork = fork;
        vfork.address_space_mode = ExecutionCloneAddressSpaceModeV1::ShareRootNewGroup as u16;
        vfork.parent_disposition =
            ExecutionCloneParentDispositionV1::ParkUntilChildExecOrExit as u16;
        assert_eq!(
            validate_execution_clone_mechanism_plan_payload_v1(&vfork),
            Ok(())
        );
        let cases: [(fn(&mut ExecutionCloneMechanismPlanPayloadV1), Error); 14] = [
            (|p| p.flags = 1, Error::NonZeroReserved),
            (|p| p.reserved0[0] = 1, Error::NonZeroReserved),
            (|p| p.child_pid = p.parent_pid, Error::InvalidIdentity),
            (|p| p.address_space_mode = 4, Error::InvalidAddressSpaceMode),
            (
                |p| p.parent_disposition = 0,
                Error::InvalidParentDisposition,
            ),
            // A same-group thread cannot name itself as the group.
            (|p| p.linux_group_id = p.child_pid, Error::InconsistentPlan),
            // A same-group thread never parks its parent.
            (
                |p| {
                    p.parent_disposition =
                        ExecutionCloneParentDispositionV1::ParkUntilChildExecOrExit as u16
                },
                Error::InconsistentPlan,
            ),
            (
                |p| p.resource_operation_mask |= 1 << 31,
                Error::UnknownResourceOperation,
            ),
            (|p| p.plan_bits |= 1 << 5, Error::UnknownResourceOperation),
            (
                |p| p.resource_operation_mask |= EXECUTION_CLONE_RESOURCE_LINUX_COPY_FILES_V1,
                Error::InconsistentPlan,
            ),
            (|p| p.plan_bits = 0, Error::InconsistentPlan),
            (|p| p.child_tid_value = 7, Error::InconsistentPlan),
            (|p| p.parent_tid_addr += 2, Error::MisalignedAddress),
            (|p| p.offer_digest = Digest256::zero(), Error::InvalidDigest),
        ];
        for (mutate, expected) in cases {
            let mut plan = thread_plan();
            mutate(&mut plan);
            assert_eq!(
                validate_execution_clone_mechanism_plan_payload_v1(&plan),
                Err(expected)
            );
        }
        // A shared-root new group must park its parent (composite fence).
        let mut unfenced = vfork;
        unfenced.parent_disposition = ExecutionCloneParentDispositionV1::ResumeWithChildTid as u16;
        assert_eq!(
            validate_execution_clone_mechanism_plan_payload_v1(&unfenced),
            Err(Error::InconsistentPlan)
        );
        let mut zero_generation = thread_plan();
        zero_generation.topology_sequence = 0;
        assert_eq!(
            validate_execution_clone_mechanism_plan_payload_v1(&zero_generation),
            Err(Error::InvalidGeneration)
        );
    }

    fn policy_envelope() -> ExecutionLifecyclePolicyEnvelopeV1 {
        let mut envelope = ExecutionLifecyclePolicyEnvelopeV1 {
            version: EXECUTION_LIFECYCLE_PAYLOAD_VERSION_V1,
            size: EXECUTION_LIFECYCLE_ENVELOPE_SIZE_V1,
            schema: EXECUTION_LIFECYCLE_POLICY_SCHEMA_THREAD_CLONE_V1,
            operation: ExecutionLifecycleOperationV1::ThreadClone as u16,
            payload_len: EXECUTION_LIFECYCLE_THREAD_CLONE_POLICY_PAYLOAD_SIZE_V1,
            acceptance_eligible: 0,
            release_proof: 0,
            reserved0: [0; 4],
            payload: [0; crate::execution_lifecycle::EXECUTION_LIFECYCLE_PAYLOAD_MAX_V1],
            envelope_digest: Digest256::from_bytes([4; 32]),
            reserved1: [0; 32],
        };
        envelope.payload[..160].copy_from_slice(&policy().to_le_bytes());
        envelope
    }

    fn offer() -> ExecutionLifecycleOfferSubmitV1 {
        ExecutionLifecycleOfferSubmitV1 {
            version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
            size: EXECUTION_LIFECYCLE_OFFER_SUBMIT_SIZE_V1,
            operation: ExecutionLifecycleOperationV1::ThreadClone as u16,
            policy_schema: EXECUTION_LIFECYCLE_POLICY_SCHEMA_THREAD_CLONE_V1,
            acceptance_eligible: 0,
            release_proof: 0,
            reserved0: [0; 6],
            operation_sequence: 1,
            correlation_nonce: crate::proof::Correlation128::from_u128(9),
            endpoint_pid: 2,
            reserved1: 0,
            binding_generation: 7,
            endpoint_role_digest: Digest256::from_bytes([5; 32]),
            creation_binding: ExecutionCreationBindingV1::default(),
            policy_envelope: policy_envelope(),
        }
    }

    #[test]
    fn kernel_built_thread_clone_offer_wire_is_exact() {
        assert_eq!(
            validate_execution_lifecycle_thread_clone_offer_submit_v1(&offer()),
            Ok(policy())
        );
        let cases: [(fn(&mut ExecutionLifecycleOfferSubmitV1), WireError); 9] = [
            (
                |o| o.operation = ExecutionLifecycleOperationV1::InitialProcess as u16,
                WireError::UnsupportedOperation,
            ),
            (
                |o| o.policy_schema = 0x0101,
                WireError::UnsupportedOperation,
            ),
            (
                |o| o.acceptance_eligible = 1,
                WireError::NonZeroProofOrReserved,
            ),
            (|o| o.binding_generation = 0, WireError::InvalidGeneration),
            (
                |o| o.creation_binding.target_pid = 9,
                WireError::InvalidIdentity,
            ),
            (|o| o.endpoint_pid = PARENT, WireError::InvalidIdentity),
            (
                |o| o.policy_envelope.payload_len = 128,
                WireError::InvalidEnvelope,
            ),
            (
                |o| o.policy_envelope.payload[200] = 1,
                WireError::NonZeroProofOrReserved,
            ),
            (
                |o| o.policy_envelope.payload[8] = 56,
                WireError::InvalidEnvelope,
            ),
        ];
        for (mutate, expected) in cases {
            let mut wire = offer();
            mutate(&mut wire);
            assert_eq!(
                validate_execution_lifecycle_thread_clone_offer_submit_v1(&wire),
                Err(expected)
            );
        }
    }

    fn plan_envelope(
        plan: ExecutionCloneMechanismPlanPayloadV1,
    ) -> ExecutionLifecycleMechanismPlanEnvelopeV1 {
        let mut envelope = ExecutionLifecycleMechanismPlanEnvelopeV1 {
            version: EXECUTION_LIFECYCLE_PAYLOAD_VERSION_V1,
            size: EXECUTION_LIFECYCLE_ENVELOPE_SIZE_V1,
            schema: EXECUTION_LIFECYCLE_MECHANISM_SCHEMA_THREAD_CLONE_V1,
            operation: ExecutionLifecycleOperationV1::ThreadClone as u16,
            payload_len: EXECUTION_CLONE_MECHANISM_PLAN_PAYLOAD_SIZE_V1,
            acceptance_eligible: 0,
            release_proof: 0,
            reserved0: [0; 4],
            payload: [0; crate::execution_lifecycle::EXECUTION_LIFECYCLE_PAYLOAD_MAX_V1],
            envelope_digest: Digest256::from_bytes([6; 32]),
            reserved1: [0; 32],
        };
        envelope.payload[..256].copy_from_slice(&plan.to_le_bytes());
        envelope
    }

    fn permit_decision() -> ExecutionLifecycleEndpointDecisionV1 {
        let plan = thread_plan();
        let mechanism_plan = plan_envelope(plan);
        ExecutionLifecycleEndpointDecisionV1 {
            version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
            size: EXECUTION_LIFECYCLE_ENDPOINT_DECISION_SIZE_V1,
            decision_kind: ExecutionLifecycleDecisionKindV1::Permit as u16,
            operation: ExecutionLifecycleOperationV1::ThreadClone as u16,
            acceptance_eligible: 0,
            release_proof: 0,
            reserved0: [0; 6],
            slot_index: 3,
            target_pid: CHILD,
            endpoint_pid: 2,
            creator_pid: PARENT,
            slot_generation: 1,
            binding_generation: plan.endpoint_binding_generation,
            endpoint_delivery_generation: 1,
            registry_generation: plan.registry_generation,
            topology_sequence: plan.topology_sequence,
            decision_reason: ExecutionLifecycleReasonV1::None as u16,
            target_disposition: ExecutionLifecycleTargetDispositionV1::ClosedPresent as u16,
            reserved1: 0,
            offer_digest: plan.offer_digest,
            endpoint_event_digest: Digest256::from_bytes([7; 32]),
            mechanism_plan_or_invalidation_digest: mechanism_plan.envelope_digest,
            decision_digest: Digest256::from_bytes([8; 32]),
            reserved2: [0; 48],
            mechanism_plan,
        }
    }

    #[test]
    fn thread_clone_endpoint_decision_wire_is_exact() {
        assert_eq!(
            validate_execution_lifecycle_thread_clone_endpoint_decision_v1(&permit_decision()),
            Ok(ExecutionLifecycleThreadCloneDecisionV1::Permit(
                thread_plan()
            ))
        );
        let mut reject = permit_decision();
        reject.decision_kind = ExecutionLifecycleDecisionKindV1::Reject as u16;
        reject.decision_reason = ExecutionLifecycleReasonV1::PolicyRejected as u16;
        reject.registry_generation = 0;
        reject.topology_sequence = 0;
        reject.mechanism_plan_or_invalidation_digest = Digest256::zero();
        reject.mechanism_plan = ExecutionLifecycleMechanismPlanEnvelopeV1 {
            version: 0,
            size: 0,
            schema: 0,
            operation: 0,
            payload_len: 0,
            acceptance_eligible: 0,
            release_proof: 0,
            reserved0: [0; 4],
            payload: [0; crate::execution_lifecycle::EXECUTION_LIFECYCLE_PAYLOAD_MAX_V1],
            envelope_digest: Digest256::zero(),
            reserved1: [0; 32],
        };
        reject.reserved1 = (-11i32) as u32;
        assert_eq!(
            validate_execution_lifecycle_thread_clone_endpoint_decision_v1(&reject),
            Ok(ExecutionLifecycleThreadCloneDecisionV1::Reject { errno: -11 })
        );
        let mut absent = reject;
        absent.decision_reason = ExecutionLifecycleReasonV1::TargetAbsent as u16;
        assert_eq!(
            validate_execution_lifecycle_thread_clone_endpoint_decision_v1(&absent),
            Err(WireError::InvalidDisposition)
        );
        let mut half_registry = reject;
        half_registry.registry_generation = 3;
        assert_eq!(
            validate_execution_lifecycle_thread_clone_endpoint_decision_v1(&half_registry),
            Err(WireError::InvalidGeneration)
        );
        let cases: [(fn(&mut ExecutionLifecycleEndpointDecisionV1), WireError); 7] = [
            (
                |d| d.operation = ExecutionLifecycleOperationV1::InitialProcess as u16,
                WireError::UnsupportedOperation,
            ),
            (
                |d| d.reserved1 = (-11i32) as u32,
                WireError::NonZeroProofOrReserved,
            ),
            (|d| d.creator_pid = 1, WireError::InvalidIdentity),
            (
                |d| d.mechanism_plan.payload[8] ^= 1,
                WireError::InvalidIdentity,
            ),
            (
                |d| d.mechanism_plan_or_invalidation_digest = Digest256::from_bytes([9; 32]),
                WireError::InvalidDigest,
            ),
            (|d| d.topology_sequence += 1, WireError::InvalidIdentity),
            (|d| d.decision_kind = 9, WireError::InvalidDecision),
        ];
        for (mutate, expected) in cases {
            let mut decision = permit_decision();
            mutate(&mut decision);
            assert_eq!(
                validate_execution_lifecycle_thread_clone_endpoint_decision_v1(&decision),
                Err(expected)
            );
        }
        for bad_errno in [0i32, 4, -4096] {
            let mut decision = reject;
            decision.reserved1 = bad_errno as u32;
            assert_eq!(
                validate_execution_lifecycle_thread_clone_endpoint_decision_v1(&decision),
                Err(WireError::InvalidReason)
            );
        }
    }

    #[test]
    fn clone_mechanism_plan_envelope_wire_is_exact() {
        let mut envelope = ExecutionLifecycleMechanismPlanEnvelopeV1 {
            version: EXECUTION_LIFECYCLE_PAYLOAD_VERSION_V1,
            size: EXECUTION_LIFECYCLE_ENVELOPE_SIZE_V1,
            schema: EXECUTION_LIFECYCLE_MECHANISM_SCHEMA_THREAD_CLONE_V1,
            operation: ExecutionLifecycleOperationV1::ThreadClone as u16,
            payload_len: EXECUTION_CLONE_MECHANISM_PLAN_PAYLOAD_SIZE_V1,
            acceptance_eligible: 0,
            release_proof: 0,
            reserved0: [0; 4],
            payload: [0; crate::execution_lifecycle::EXECUTION_LIFECYCLE_PAYLOAD_MAX_V1],
            envelope_digest: Digest256::from_bytes([6; 32]),
            reserved1: [0; 32],
        };
        envelope.payload[..256].copy_from_slice(&thread_plan().to_le_bytes());
        assert_eq!(
            validate_execution_lifecycle_clone_mechanism_plan_envelope_v1(&envelope),
            Ok(thread_plan())
        );
        let mut initial_schema = envelope;
        initial_schema.schema = 0x0201;
        let mut zero_digest = envelope;
        zero_digest.envelope_digest = Digest256::zero();
        let mut bad_plan = envelope;
        bad_plan.payload[16] = 9;
        for (wire, expected) in [
            (initial_schema, WireError::InvalidEnvelope),
            (zero_digest, WireError::InvalidDigest),
            (bad_plan, WireError::InvalidEnvelope),
        ] {
            assert_eq!(
                validate_execution_lifecycle_clone_mechanism_plan_envelope_v1(&wire),
                Err(expected)
            );
        }
    }
}
