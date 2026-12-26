//! Policy-free, generation-bound publication of one opaque private file.
//!
//! The publisher retains a non-serializable owner root. Spawn requests carry
//! only a generation/epoch/context-bound one-shot consumer permit. The two
//! authority classes are intentionally different Rust types and wire shapes.

use core::mem::{ManuallyDrop, size_of};
use core::sync::atomic::{Ordering, compiler_fence};

use sha2::{Digest, Sha256};

pub const LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_VERSION_V1: u16 = 1;
pub const LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_OP_PUBLISH_V1: u16 = 1;
pub const LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_OP_BIND_CONSUMER_V1: u16 = 2;
pub const LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_OP_UNBIND_CONSUMER_PERMIT_V1: u16 = 3;
pub const LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_OP_REVOKE_OWNER_V1: u16 = 4;
pub const LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_OP_UNBIND_CONSUMER_OWNER_V1: u16 = 5;
pub const LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_PATH_MAX_V1: usize = 256;
pub const LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_DATA_MAX_V1: usize = 64 * 1024;
pub const LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_INITIAL_CONSUMER_EPOCH_V1: u64 = 1;
/// Maximum owner-selected absolute lease horizon in the kernel's 1 kHz tick
/// domain. Policy remains with the owner; the kernel enforces only this
/// bounded protection-mechanism ceiling.
pub const LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_LEASE_MAX_TICKS_V1: u64 = 900_000;

const CONSUMER_PERMIT_HMAC_DOMAIN_V1: &[u8] =
    b"kagiroi.linux-compat.ephemeral-private-file.consumer-permit.v1\0";
const CONSUMER_PERMIT_COMMITMENT_DOMAIN_V1: &[u8] =
    b"kagiroi.linux-compat.ephemeral-private-file.consumer-permit-commitment.v1\0";
const OWNER_TOMBSTONE_DOMAIN_V1: &[u8] =
    b"kagiroi.linux-compat.ephemeral-private-file.owner-tombstone.v1\0";
const CONSUMER_BINDING_CONTEXT_DOMAIN_V1: &[u8] =
    b"kagiroi.linux-compat.ephemeral-private-file.consumer-binding-context.v1\0";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinuxCompatEphemeralPrivateFileAuthorityErrorV1 {
    InvalidAuthority,
    InvalidPermit,
    InvalidWireDestination,
    InvalidLeaseDeadline,
    PermitOutstanding,
    EpochExhausted,
}

/// Secret root held only by the verified frame receiver until publication.
///
/// It has no `Debug`, `Clone`, `Copy`, or wire serializer. The authenticated
/// frame verifier constructs it without returning the frame one-shot key.
pub struct LinuxCompatEphemeralPrivateFileOwnerRootV1 {
    bytes: [u8; 32],
    lease_deadline_tick: u64,
}

impl LinuxCompatEphemeralPrivateFileOwnerRootV1 {
    pub fn take_from_bytes(
        source: &mut [u8; 32],
    ) -> Result<Self, LinuxCompatEphemeralPrivateFileAuthorityErrorV1> {
        let valid = nonzero(source);
        let root = valid.then_some(Self {
            bytes: *source,
            lease_deadline_tick: 0,
        });
        volatile_zeroize_bytes(source);
        root.ok_or(LinuxCompatEphemeralPrivateFileAuthorityErrorV1::InvalidAuthority)
    }

    pub fn is_valid(&self) -> bool {
        nonzero(&self.bytes)
    }

    pub fn lease_deadline_tick(&self) -> u64 {
        self.lease_deadline_tick
    }

    pub fn publish_request(
        &self,
        path_ptr: u64,
        path_len: u32,
        data_ptr: u64,
        data_len: u32,
        lease_deadline_tick: u64,
    ) -> Result<
        LinuxCompatEphemeralPrivateFileRequestV1,
        LinuxCompatEphemeralPrivateFileAuthorityErrorV1,
    > {
        if !self.is_valid() {
            return Err(LinuxCompatEphemeralPrivateFileAuthorityErrorV1::InvalidAuthority);
        }
        if lease_deadline_tick == 0 {
            return Err(LinuxCompatEphemeralPrivateFileAuthorityErrorV1::InvalidLeaseDeadline);
        }
        Ok(LinuxCompatEphemeralPrivateFileRequestV1::publish(
            path_ptr,
            path_len,
            data_ptr,
            data_len,
            lease_deadline_tick,
            self.bytes,
        ))
    }

    pub fn bind_generation(
        mut self,
        generation: u64,
    ) -> Result<LinuxCompatEphemeralPrivateFileOwnerAuthorityV1, Self> {
        if generation == 0 || !self.is_valid() {
            return Err(self);
        }
        let root = core::mem::replace(&mut self.bytes, [0; 32]);
        Ok(LinuxCompatEphemeralPrivateFileOwnerAuthorityV1 {
            generation,
            next_consumer_epoch: LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_INITIAL_CONSUMER_EPOCH_V1,
            permit_outstanding: false,
            root,
        })
    }
}

impl Drop for LinuxCompatEphemeralPrivateFileOwnerRootV1 {
    fn drop(&mut self) {
        volatile_zeroize_bytes(&mut self.bytes);
        self.lease_deadline_tick = 0;
    }
}

/// Non-serializable publisher custody for one exact generation.
///
/// Only operation-specific request constructors can project the root into a
/// transient syscall request. There is deliberately no generic callback,
/// duplicate, POD conversion, or spawn serialization API.
pub struct LinuxCompatEphemeralPrivateFileOwnerAuthorityV1 {
    generation: u64,
    next_consumer_epoch: u64,
    permit_outstanding: bool,
    root: [u8; 32],
}

impl LinuxCompatEphemeralPrivateFileOwnerAuthorityV1 {
    pub fn new(
        generation: u64,
        mut root: [u8; 32],
    ) -> Result<Self, LinuxCompatEphemeralPrivateFileAuthorityErrorV1> {
        if generation == 0 || !nonzero(&root) {
            volatile_zeroize_bytes(&mut root);
            return Err(LinuxCompatEphemeralPrivateFileAuthorityErrorV1::InvalidAuthority);
        }
        Ok(Self {
            generation,
            next_consumer_epoch: LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_INITIAL_CONSUMER_EPOCH_V1,
            permit_outstanding: false,
            root,
        })
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn next_consumer_epoch(&self) -> u64 {
        self.next_consumer_epoch
    }

    pub fn is_valid(&self) -> bool {
        self.generation != 0 && self.next_consumer_epoch != 0 && nonzero(&self.root)
    }

    pub fn issue_consumer_permit(
        &mut self,
        binding_context: [u8; 32],
    ) -> Result<
        LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1,
        LinuxCompatEphemeralPrivateFileAuthorityErrorV1,
    > {
        if !self.is_valid() || !nonzero(&binding_context) {
            return Err(LinuxCompatEphemeralPrivateFileAuthorityErrorV1::InvalidAuthority);
        }
        if self.permit_outstanding {
            return Err(LinuxCompatEphemeralPrivateFileAuthorityErrorV1::PermitOutstanding);
        }
        let epoch = self.next_consumer_epoch;
        let tag = consumer_permit_tag_v1(&self.root, self.generation, epoch, &binding_context);
        let permit = LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1::new(
            self.generation,
            epoch,
            binding_context,
            tag,
        )?;
        self.permit_outstanding = true;
        Ok(permit)
    }

    pub fn accepts_consumer_permit(
        &self,
        permit: &LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1,
    ) -> bool {
        if !self.is_valid()
            || !permit.is_valid()
            || self.generation != permit.generation()
            || self.next_consumer_epoch != permit.epoch()
        {
            return false;
        }
        let mut expected = consumer_permit_tag_v1(
            &self.root,
            self.generation,
            permit.epoch(),
            permit.binding_context(),
        );
        let matches = constant_time_eq(&expected, permit.tag());
        volatile_zeroize_bytes(&mut expected);
        matches
    }

    pub fn owner_unbind_request(
        &self,
        consumer_pid: u32,
        consumer_tgid: u32,
        epoch: u64,
        binding_context: [u8; 32],
    ) -> Result<
        LinuxCompatEphemeralPrivateFileRequestV1,
        LinuxCompatEphemeralPrivateFileAuthorityErrorV1,
    > {
        if !self.is_valid()
            || epoch == 0
            || !nonzero(&binding_context)
            || consumer_pid == 0
            || consumer_pid != consumer_tgid
        {
            return Err(LinuxCompatEphemeralPrivateFileAuthorityErrorV1::InvalidAuthority);
        }
        Ok(LinuxCompatEphemeralPrivateFileRequestV1::owner_operation(
            LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_OP_UNBIND_CONSUMER_OWNER_V1,
            self.generation,
            epoch,
            consumer_pid,
            consumer_tgid,
            self.root,
            binding_context,
        ))
    }

    pub fn revoke_request(
        &self,
    ) -> Result<
        LinuxCompatEphemeralPrivateFileRequestV1,
        LinuxCompatEphemeralPrivateFileAuthorityErrorV1,
    > {
        if !self.is_valid() {
            return Err(LinuxCompatEphemeralPrivateFileAuthorityErrorV1::InvalidAuthority);
        }
        Ok(LinuxCompatEphemeralPrivateFileRequestV1::owner_operation(
            LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_OP_REVOKE_OWNER_V1,
            self.generation,
            0,
            0,
            0,
            self.root,
            [0; 32],
        ))
    }

    pub fn advance_after_unbind(
        &mut self,
        consumed_epoch: u64,
    ) -> Result<(), LinuxCompatEphemeralPrivateFileAuthorityErrorV1> {
        if consumed_epoch != self.next_consumer_epoch {
            return Err(LinuxCompatEphemeralPrivateFileAuthorityErrorV1::InvalidPermit);
        }
        self.next_consumer_epoch = consumed_epoch
            .checked_add(1)
            .filter(|epoch| *epoch != 0)
            .ok_or(LinuxCompatEphemeralPrivateFileAuthorityErrorV1::EpochExhausted)?;
        self.permit_outstanding = false;
        Ok(())
    }

    pub fn same_owner_authority(&self, candidate: &Self) -> bool {
        self.generation == candidate.generation && constant_time_eq(&self.root, &candidate.root)
    }

    pub fn tombstone_commitment(&self) -> [u8; 32] {
        secure_hmac_sha256_parts(
            &self.root,
            &[OWNER_TOMBSTONE_DOMAIN_V1, &self.generation.to_le_bytes()],
        )
    }

    pub fn volatile_zeroize(&mut self) {
        volatile_zeroize_bytes(&mut self.root);
        self.generation = 0;
        self.next_consumer_epoch = 0;
        self.permit_outstanding = false;
        compiler_fence(Ordering::SeqCst);
    }
}

impl Drop for LinuxCompatEphemeralPrivateFileOwnerAuthorityV1 {
    fn drop(&mut self) {
        self.volatile_zeroize();
    }
}

/// Fixed-layout transient wire view of a consumer-only permit. It never
/// contains owner root material and cannot authorize publish, owner-unbind,
/// or revoke. Its fields are private and it deliberately has no `Clone`,
/// `Copy`, or `Debug`; raw bearer material can only move into owned custody.
///
/// ```compile_fail
/// let wire = abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileConsumerPermitWireV1::new(
///     1, 1, [1; 32], [2; 32],
/// );
/// let _moved = wire;
/// let _duplicate = wire;
/// ```
///
/// ```compile_fail
/// let wire = abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileConsumerPermitWireV1::new(
///     1, 1, [1; 32], [2; 32],
/// );
/// let _ = format!("{wire:?}");
/// ```
///
/// ```compile_fail
/// let wire = abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileConsumerPermitWireV1::new(
///     1, 1, [1; 32], [2; 32],
/// );
/// let _raw_bearer = wire.tag;
/// ```
#[repr(C)]
pub struct LinuxCompatEphemeralPrivateFileConsumerPermitWireV1 {
    generation: u64,
    epoch: u64,
    binding_context: [u8; 32],
    tag: [u8; 32],
}

impl LinuxCompatEphemeralPrivateFileConsumerPermitWireV1 {
    pub const fn new(
        generation: u64,
        epoch: u64,
        binding_context: [u8; 32],
        tag: [u8; 32],
    ) -> Self {
        Self {
            generation,
            epoch,
            binding_context,
            tag,
        }
    }

    fn is_valid(&self) -> bool {
        self.generation != 0
            && self.epoch != 0
            && nonzero(&self.binding_context)
            && nonzero(&self.tag)
    }

    fn volatile_zeroize(&mut self) {
        volatile_zeroize_bytes(&mut self.binding_context);
        volatile_zeroize_bytes(&mut self.tag);
        self.generation = 0;
        self.epoch = 0;
        compiler_fence(Ordering::SeqCst);
    }
}

impl Drop for LinuxCompatEphemeralPrivateFileConsumerPermitWireV1 {
    fn drop(&mut self) {
        self.volatile_zeroize();
    }
}

/// Linear semantic custody for the consumer-only spawn permit.
pub struct LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1 {
    wire: LinuxCompatEphemeralPrivateFileConsumerPermitWireV1,
}

impl LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1 {
    pub fn new(
        generation: u64,
        epoch: u64,
        binding_context: [u8; 32],
        tag: [u8; 32],
    ) -> Result<Self, LinuxCompatEphemeralPrivateFileAuthorityErrorV1> {
        let mut wire = LinuxCompatEphemeralPrivateFileConsumerPermitWireV1::new(
            generation,
            epoch,
            binding_context,
            tag,
        );
        Self::take_from_wire(&mut wire)
    }

    pub fn take_from_wire(
        source: &mut LinuxCompatEphemeralPrivateFileConsumerPermitWireV1,
    ) -> Result<Self, LinuxCompatEphemeralPrivateFileAuthorityErrorV1> {
        let mut wire = core::mem::replace(
            source,
            LinuxCompatEphemeralPrivateFileConsumerPermitWireV1::new(0, 0, [0; 32], [0; 32]),
        );
        if wire.is_valid() {
            Ok(Self { wire })
        } else {
            wire.volatile_zeroize();
            Err(LinuxCompatEphemeralPrivateFileAuthorityErrorV1::InvalidPermit)
        }
    }

    pub fn generation(&self) -> u64 {
        self.wire.generation
    }

    pub fn epoch(&self) -> u64 {
        self.wire.epoch
    }

    pub fn binding_context(&self) -> &[u8; 32] {
        &self.wire.binding_context
    }

    fn tag(&self) -> &[u8; 32] {
        &self.wire.tag
    }

    pub fn is_valid(&self) -> bool {
        self.wire.is_valid()
    }

    pub fn same_permit(&self, candidate: &Self) -> bool {
        self.generation() == candidate.generation()
            && self.epoch() == candidate.epoch()
            && constant_time_eq(self.binding_context(), candidate.binding_context())
            && constant_time_eq(self.tag(), candidate.tag())
    }

    pub fn bind_request(
        &self,
        consumer_pid: u32,
        consumer_tgid: u32,
    ) -> Result<
        LinuxCompatEphemeralPrivateFileRequestV1,
        LinuxCompatEphemeralPrivateFileAuthorityErrorV1,
    > {
        self.consumer_request(
            LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_OP_BIND_CONSUMER_V1,
            consumer_pid,
            consumer_tgid,
        )
    }

    pub fn rollback_unbind_request(
        &self,
        consumer_pid: u32,
        consumer_tgid: u32,
    ) -> Result<
        LinuxCompatEphemeralPrivateFileRequestV1,
        LinuxCompatEphemeralPrivateFileAuthorityErrorV1,
    > {
        self.consumer_request(
            LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_OP_UNBIND_CONSUMER_PERMIT_V1,
            consumer_pid,
            consumer_tgid,
        )
    }

    fn consumer_request(
        &self,
        operation: u16,
        consumer_pid: u32,
        consumer_tgid: u32,
    ) -> Result<
        LinuxCompatEphemeralPrivateFileRequestV1,
        LinuxCompatEphemeralPrivateFileAuthorityErrorV1,
    > {
        if !self.is_valid() || consumer_pid == 0 || consumer_pid != consumer_tgid {
            return Err(LinuxCompatEphemeralPrivateFileAuthorityErrorV1::InvalidPermit);
        }
        Ok(LinuxCompatEphemeralPrivateFileRequestV1::permit_operation(
            operation,
            self.wire.generation,
            self.wire.epoch,
            self.wire.binding_context,
            self.wire.tag,
            consumer_pid,
            consumer_tgid,
        ))
    }

    pub fn serialize_once(self) -> LinuxCompatEphemeralPrivateFilePermitSerializationV1 {
        LinuxCompatEphemeralPrivateFilePermitSerializationV1 { permit: Some(self) }
    }

    pub fn volatile_zeroize(&mut self) {
        self.wire.volatile_zeroize();
    }
}

impl Drop for LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1 {
    fn drop(&mut self) {
        self.volatile_zeroize();
    }
}

pub struct LinuxCompatEphemeralPrivateFilePermitSerializationV1 {
    permit: Option<LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1>,
}

impl LinuxCompatEphemeralPrivateFilePermitSerializationV1 {
    pub fn write_wire_bytes_once(
        mut self,
        destination: &mut [u8],
    ) -> Result<(), LinuxCompatEphemeralPrivateFileAuthorityErrorV1> {
        if destination.len() != size_of::<LinuxCompatEphemeralPrivateFileConsumerPermitWireV1>() {
            return Err(LinuxCompatEphemeralPrivateFileAuthorityErrorV1::InvalidWireDestination);
        }
        let permit = self
            .permit
            .take()
            .ok_or(LinuxCompatEphemeralPrivateFileAuthorityErrorV1::InvalidPermit)?;
        if !permit.is_valid() {
            return Err(LinuxCompatEphemeralPrivateFileAuthorityErrorV1::InvalidPermit);
        }
        let source = unsafe {
            core::slice::from_raw_parts(
                (&raw const permit.wire).cast::<u8>(),
                size_of::<LinuxCompatEphemeralPrivateFileConsumerPermitWireV1>(),
            )
        };
        destination.copy_from_slice(source);
        Ok(())
    }
}

impl Drop for LinuxCompatEphemeralPrivateFilePermitSerializationV1 {
    fn drop(&mut self) {
        drop(self.permit.take());
    }
}

#[repr(C)]
pub struct LinuxCompatEphemeralPrivateFileRequestV1 {
    pub version: u16,
    pub size: u16,
    pub operation: u16,
    pub reserved0: u16,
    pub generation: u64,
    pub permit_epoch: u64,
    pub path_ptr: u64,
    pub data_ptr: u64,
    pub path_len: u32,
    pub data_len: u32,
    pub consumer_pid: u32,
    pub consumer_tgid: u32,
    /// Owner root for publish/owner operations, permit tag for permit ops.
    authorization: [u8; 32],
    /// Non-secret consumer binding context for bind/unbind operations.
    binding_context: [u8; 32],
    /// Owner-selected absolute expiry in the kernel scheduler tick domain.
    /// It is non-zero only for publication.
    pub lease_deadline_tick: u64,
}

impl LinuxCompatEphemeralPrivateFileRequestV1 {
    pub const fn wire_size() -> usize {
        size_of::<Self>()
    }

    const fn publish(
        path_ptr: u64,
        path_len: u32,
        data_ptr: u64,
        data_len: u32,
        lease_deadline_tick: u64,
        authorization: [u8; 32],
    ) -> Self {
        Self {
            version: LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_VERSION_V1,
            size: size_of::<Self>() as u16,
            operation: LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_OP_PUBLISH_V1,
            reserved0: 0,
            generation: 0,
            permit_epoch: 0,
            path_ptr,
            data_ptr,
            path_len,
            data_len,
            consumer_pid: 0,
            consumer_tgid: 0,
            authorization,
            binding_context: [0; 32],
            lease_deadline_tick,
        }
    }

    const fn permit_operation(
        operation: u16,
        generation: u64,
        permit_epoch: u64,
        binding_context: [u8; 32],
        permit_tag: [u8; 32],
        consumer_pid: u32,
        consumer_tgid: u32,
    ) -> Self {
        Self {
            version: LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_VERSION_V1,
            size: size_of::<Self>() as u16,
            operation,
            reserved0: 0,
            generation,
            permit_epoch,
            path_ptr: 0,
            data_ptr: 0,
            path_len: 0,
            data_len: 0,
            consumer_pid,
            consumer_tgid,
            authorization: permit_tag,
            binding_context,
            lease_deadline_tick: 0,
        }
    }

    const fn owner_operation(
        operation: u16,
        generation: u64,
        permit_epoch: u64,
        consumer_pid: u32,
        consumer_tgid: u32,
        authorization: [u8; 32],
        binding_context: [u8; 32],
    ) -> Self {
        Self {
            version: LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_VERSION_V1,
            size: size_of::<Self>() as u16,
            operation,
            reserved0: 0,
            generation,
            permit_epoch,
            path_ptr: 0,
            data_ptr: 0,
            path_len: 0,
            data_len: 0,
            consumer_pid,
            consumer_tgid,
            authorization,
            binding_context,
            lease_deadline_tick: 0,
        }
    }

    pub fn take_owner_authority(
        &mut self,
    ) -> Result<
        LinuxCompatEphemeralPrivateFileOwnerAuthorityV1,
        LinuxCompatEphemeralPrivateFileAuthorityErrorV1,
    > {
        let root = core::mem::replace(&mut self.authorization, [0; 32]);
        let generation = core::mem::replace(&mut self.generation, 0);
        let mut authority = LinuxCompatEphemeralPrivateFileOwnerAuthorityV1::new(generation, root)?;
        if self.permit_epoch != 0 {
            authority.next_consumer_epoch = self.permit_epoch;
        }
        Ok(authority)
    }

    pub fn take_publish_owner_root(
        &mut self,
    ) -> Result<
        LinuxCompatEphemeralPrivateFileOwnerRootV1,
        LinuxCompatEphemeralPrivateFileAuthorityErrorV1,
    > {
        if self.operation != LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_OP_PUBLISH_V1 {
            return Err(LinuxCompatEphemeralPrivateFileAuthorityErrorV1::InvalidAuthority);
        }
        let mut root =
            LinuxCompatEphemeralPrivateFileOwnerRootV1::take_from_bytes(&mut self.authorization)?;
        root.lease_deadline_tick = core::mem::replace(&mut self.lease_deadline_tick, 0);
        Ok(root)
    }

    pub fn binding_context_value(&self) -> [u8; 32] {
        self.binding_context
    }

    pub fn take_consumer_permit(
        &mut self,
    ) -> Result<
        LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1,
        LinuxCompatEphemeralPrivateFileAuthorityErrorV1,
    > {
        let mut wire = LinuxCompatEphemeralPrivateFileConsumerPermitWireV1::new(
            core::mem::replace(&mut self.generation, 0),
            core::mem::replace(&mut self.permit_epoch, 0),
            core::mem::replace(&mut self.binding_context, [0; 32]),
            core::mem::replace(&mut self.authorization, [0; 32]),
        );
        LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1::take_from_wire(&mut wire)
    }

    pub fn volatile_zeroize_authority(&mut self) {
        volatile_zeroize_bytes(&mut self.authorization);
        volatile_zeroize_bytes(&mut self.binding_context);
        self.generation = 0;
        self.permit_epoch = 0;
        self.lease_deadline_tick = 0;
        compiler_fence(Ordering::SeqCst);
    }
}

impl Drop for LinuxCompatEphemeralPrivateFileRequestV1 {
    fn drop(&mut self) {
        self.volatile_zeroize_authority();
    }
}

#[repr(isize)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinuxCompatEphemeralPrivateFileOperationOutcomeV1 {
    Applied = 0,
    AlreadyTerminal = 1,
    TerminalNamespacePoisoned = 2,
}

impl LinuxCompatEphemeralPrivateFileOperationOutcomeV1 {
    pub fn from_syscall_result(result: isize) -> Option<Self> {
        match result {
            0 => Some(Self::Applied),
            1 => Some(Self::AlreadyTerminal),
            2 => Some(Self::TerminalNamespacePoisoned),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinuxCompatEphemeralPrivateFileRequestErrorV1 {
    UnsupportedVersion,
    InvalidSize,
    UnknownOperation,
    NonZeroReserved,
    InvalidPath,
    InvalidData,
    InvalidGeneration,
    InvalidEpoch,
    InvalidConsumer,
    InvalidAuthorization,
    InvalidBindingContext,
    InvalidLeaseDeadline,
}

pub fn validate_linux_compat_ephemeral_private_file_request_v1(
    request: &LinuxCompatEphemeralPrivateFileRequestV1,
) -> Result<(), LinuxCompatEphemeralPrivateFileRequestErrorV1> {
    use LinuxCompatEphemeralPrivateFileRequestErrorV1 as Error;

    if request.version != LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_VERSION_V1 {
        return Err(Error::UnsupportedVersion);
    }
    if usize::from(request.size) != LinuxCompatEphemeralPrivateFileRequestV1::wire_size() {
        return Err(Error::InvalidSize);
    }
    if request.reserved0 != 0 {
        return Err(Error::NonZeroReserved);
    }
    if !nonzero(&request.authorization) {
        return Err(Error::InvalidAuthorization);
    }
    match request.operation {
        LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_OP_PUBLISH_V1 => {
            if request.generation != 0 || request.permit_epoch != 0 {
                return Err(Error::InvalidGeneration);
            }
            let path_len = request.path_len as usize;
            let data_len = request.data_len as usize;
            if request.path_ptr == 0
                || path_len == 0
                || path_len > LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_PATH_MAX_V1
            {
                return Err(Error::InvalidPath);
            }
            if request.data_ptr == 0
                || data_len == 0
                || data_len > LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_DATA_MAX_V1
            {
                return Err(Error::InvalidData);
            }
            if request.consumer_pid != 0 || request.consumer_tgid != 0 {
                return Err(Error::InvalidConsumer);
            }
            if request.lease_deadline_tick == 0 {
                return Err(Error::InvalidLeaseDeadline);
            }
            if nonzero(&request.binding_context) {
                return Err(Error::InvalidBindingContext);
            }
        }
        LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_OP_BIND_CONSUMER_V1
        | LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_OP_UNBIND_CONSUMER_PERMIT_V1 => {
            if request.lease_deadline_tick != 0 {
                return Err(Error::InvalidLeaseDeadline);
            }
            validate_consumer_operation_v1(request)?;
        }
        LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_OP_UNBIND_CONSUMER_OWNER_V1 => {
            if request.lease_deadline_tick != 0 {
                return Err(Error::InvalidLeaseDeadline);
            }
            validate_consumer_operation_v1(request)?;
        }
        LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_OP_REVOKE_OWNER_V1 => {
            if request.generation == 0 {
                return Err(Error::InvalidGeneration);
            }
            if request.permit_epoch != 0 {
                return Err(Error::InvalidEpoch);
            }
            if request.path_ptr != 0
                || request.data_ptr != 0
                || request.path_len != 0
                || request.data_len != 0
            {
                return Err(Error::InvalidData);
            }
            if request.consumer_pid != 0 || request.consumer_tgid != 0 {
                return Err(Error::InvalidConsumer);
            }
            if nonzero(&request.binding_context) {
                return Err(Error::InvalidBindingContext);
            }
            if request.lease_deadline_tick != 0 {
                return Err(Error::InvalidLeaseDeadline);
            }
        }
        _ => return Err(Error::UnknownOperation),
    }
    Ok(())
}

pub fn linux_compat_ephemeral_private_file_bounded_deadline_v1(
    now_tick: u64,
    lease_ticks: u64,
) -> Result<u64, LinuxCompatEphemeralPrivateFileAuthorityErrorV1> {
    if lease_ticks == 0 || lease_ticks > LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_LEASE_MAX_TICKS_V1 {
        return Err(LinuxCompatEphemeralPrivateFileAuthorityErrorV1::InvalidLeaseDeadline);
    }
    now_tick
        .checked_add(lease_ticks)
        .filter(|deadline| *deadline != 0)
        .ok_or(LinuxCompatEphemeralPrivateFileAuthorityErrorV1::InvalidLeaseDeadline)
}

pub fn linux_compat_ephemeral_private_file_deadline_is_bounded_v1(
    now_tick: u64,
    deadline_tick: u64,
) -> bool {
    deadline_tick
        .checked_sub(now_tick)
        .is_some_and(|remaining| {
            remaining != 0 && remaining <= LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_LEASE_MAX_TICKS_V1
        })
}

fn validate_consumer_operation_v1(
    request: &LinuxCompatEphemeralPrivateFileRequestV1,
) -> Result<(), LinuxCompatEphemeralPrivateFileRequestErrorV1> {
    use LinuxCompatEphemeralPrivateFileRequestErrorV1 as Error;
    if request.generation == 0 {
        return Err(Error::InvalidGeneration);
    }
    if request.permit_epoch == 0 {
        return Err(Error::InvalidEpoch);
    }
    if request.path_ptr != 0
        || request.data_ptr != 0
        || request.path_len != 0
        || request.data_len != 0
    {
        return Err(Error::InvalidData);
    }
    if !crate::proc::exact_pid_identity_is_valid_v1(request.consumer_pid)
        || request.consumer_pid != request.consumer_tgid
    {
        return Err(Error::InvalidConsumer);
    }
    if !nonzero(&request.binding_context) {
        return Err(Error::InvalidBindingContext);
    }
    Ok(())
}

pub fn linux_compat_ephemeral_private_file_consumer_binding_context_v1(
    run_id: &[u8; 16],
    task_id: &[u8; 16],
    request_nonce: &[u8; 16],
    turn: u8,
) -> [u8; 32] {
    secure_sha256_parts(&[
        CONSUMER_BINDING_CONTEXT_DOMAIN_V1,
        run_id,
        task_id,
        request_nonce,
        &[turn],
    ])
}

pub fn linux_compat_ephemeral_private_file_consumer_permit_commitment_v1(
    permit: &LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1,
) -> Result<[u8; 32], LinuxCompatEphemeralPrivateFileAuthorityErrorV1> {
    if !permit.is_valid() {
        return Err(LinuxCompatEphemeralPrivateFileAuthorityErrorV1::InvalidPermit);
    }
    Ok(secure_sha256_parts(&[
        CONSUMER_PERMIT_COMMITMENT_DOMAIN_V1,
        &permit.generation().to_le_bytes(),
        &permit.epoch().to_le_bytes(),
        permit.binding_context(),
        permit.tag(),
    ]))
}

fn consumer_permit_tag_v1(
    root: &[u8; 32],
    generation: u64,
    epoch: u64,
    binding_context: &[u8; 32],
) -> [u8; 32] {
    secure_hmac_sha256_parts(
        root,
        &[
            CONSUMER_PERMIT_HMAC_DOMAIN_V1,
            &generation.to_le_bytes(),
            &epoch.to_le_bytes(),
            binding_context,
        ],
    )
}

fn secure_hmac_sha256_parts(key: &[u8; 32], parts: &[&[u8]]) -> [u8; 32] {
    let mut inner_pad = [0x36u8; 64];
    let mut outer_pad = [0x5cu8; 64];
    for index in 0..key.len() {
        inner_pad[index] ^= key[index];
        outer_pad[index] ^= key[index];
    }
    let mut hasher_parts = [&[][..]; 8];
    hasher_parts[0] = &inner_pad;
    for (destination, source) in hasher_parts[1..].iter_mut().zip(parts.iter()) {
        *destination = source;
    }
    let mut inner_digest = secure_sha256_parts(&hasher_parts[..parts.len() + 1]);
    let result = secure_sha256_parts(&[&outer_pad, &inner_digest]);
    volatile_zeroize_bytes(&mut inner_pad);
    volatile_zeroize_bytes(&mut outer_pad);
    volatile_zeroize_bytes(&mut inner_digest);
    result
}

fn secure_sha256_parts(parts: &[&[u8]]) -> [u8; 32] {
    let mut hasher = ManuallyDrop::new(Sha256::new());
    for part in parts {
        Digest::update(&mut *hasher, *part);
    }
    let output: [u8; 32] = Digest::finalize_reset(&mut *hasher).into();
    let hasher_ptr = (&mut *hasher as *mut Sha256).cast::<u8>();
    for offset in 0..core::mem::size_of::<Sha256>() {
        unsafe { core::ptr::write_volatile(hasher_ptr.add(offset), 0) };
    }
    compiler_fence(Ordering::SeqCst);
    output
}

fn constant_time_eq(left: &[u8; 32], right: &[u8; 32]) -> bool {
    left.iter()
        .zip(right.iter())
        .fold(0u8, |difference, (left, right)| {
            difference | (*left ^ *right)
        })
        == 0
}

fn nonzero(bytes: &[u8]) -> bool {
    bytes.iter().fold(0u8, |value, byte| value | *byte) != 0
}

fn volatile_zeroize_bytes(bytes: &mut [u8]) {
    for byte in bytes {
        unsafe { core::ptr::write_volatile(byte, 0) };
    }
    compiler_fence(Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owner() -> LinuxCompatEphemeralPrivateFileOwnerAuthorityV1 {
        LinuxCompatEphemeralPrivateFileOwnerAuthorityV1::new(7, [0x5a; 32])
            .expect("owner authority")
    }

    fn context(turn: u8) -> [u8; 32] {
        linux_compat_ephemeral_private_file_consumer_binding_context_v1(
            &[1; 16],
            &[2; 16],
            &[turn; 16],
            turn,
        )
    }

    #[test]
    fn owner_and_spawn_permit_are_distinct_linear_types() {
        assert!(core::mem::needs_drop::<
            LinuxCompatEphemeralPrivateFileOwnerAuthorityV1,
        >());
        assert!(core::mem::needs_drop::<
            LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1,
        >());
        // A type with `Drop` cannot implement `Copy`; every transient wire
        // instance therefore owns and clears exactly one bearer copy.
        assert!(core::mem::needs_drop::<
            LinuxCompatEphemeralPrivateFileConsumerPermitWireV1,
        >());
        assert_eq!(
            size_of::<LinuxCompatEphemeralPrivateFileConsumerPermitWireV1>(),
            80
        );
        assert_eq!(LinuxCompatEphemeralPrivateFileRequestV1::wire_size(), 128);
    }

    #[test]
    fn permit_is_generation_epoch_and_context_bound() {
        let mut authority = owner();
        let first = authority.issue_consumer_permit(context(1)).expect("permit");
        assert!(authority.accepts_consumer_permit(&first));

        assert!(matches!(
            authority.issue_consumer_permit(context(2)),
            Err(LinuxCompatEphemeralPrivateFileAuthorityErrorV1::PermitOutstanding)
        ));
        let mut alternate = owner();
        let different_context = alternate.issue_consumer_permit(context(2)).expect("permit");
        assert!(!first.same_permit(&different_context));

        authority
            .advance_after_unbind(first.epoch())
            .expect("advance");
        assert!(!authority.accepts_consumer_permit(&first));
        let second = authority.issue_consumer_permit(context(2)).expect("permit");
        assert_eq!(second.epoch(), 2);
        assert!(authority.accepts_consumer_permit(&second));
    }

    #[test]
    fn permit_wire_take_and_serialization_are_one_shot() {
        let permit = owner().issue_consumer_permit(context(1)).expect("permit");
        let mut bytes = [0u8; size_of::<LinuxCompatEphemeralPrivateFileConsumerPermitWireV1>()];
        permit
            .serialize_once()
            .write_wire_bytes_once(&mut bytes)
            .expect("serialize");
        let mut wire = unsafe {
            core::ptr::read_unaligned(
                bytes
                    .as_ptr()
                    .cast::<LinuxCompatEphemeralPrivateFileConsumerPermitWireV1>(),
            )
        };
        let owned = LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1::take_from_wire(&mut wire)
            .expect("take");
        assert!(owned.is_valid());
        assert!(!wire.is_valid());
    }

    #[test]
    fn permit_commitment_is_domain_separated_and_wrong_tag_is_rejected() {
        let mut authority = owner();
        let permit = authority.issue_consumer_permit(context(3)).expect("permit");
        let commitment = linux_compat_ephemeral_private_file_consumer_permit_commitment_v1(&permit)
            .expect("commitment");
        let mut wrong_tag = *permit.tag();
        wrong_tag[0] ^= 0x80;
        let wrong = LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1::new(
            permit.generation(),
            permit.epoch(),
            *permit.binding_context(),
            wrong_tag,
        )
        .expect("well-shaped wrong permit");
        let wrong_commitment =
            linux_compat_ephemeral_private_file_consumer_permit_commitment_v1(&wrong)
                .expect("wrong commitment");
        assert_ne!(commitment, wrong_commitment);
        assert!(!authority.accepts_consumer_permit(&wrong));
    }

    #[test]
    fn owner_lease_deadline_is_absolute_bounded_and_nonwrapping() {
        let deadline = linux_compat_ephemeral_private_file_bounded_deadline_v1(100, 900_000)
            .expect("bounded deadline");
        assert_eq!(deadline, 900_100);
        assert!(linux_compat_ephemeral_private_file_deadline_is_bounded_v1(
            100, deadline
        ));
        assert_eq!(
            linux_compat_ephemeral_private_file_bounded_deadline_v1(100, 0),
            Err(LinuxCompatEphemeralPrivateFileAuthorityErrorV1::InvalidLeaseDeadline)
        );
        assert_eq!(
            linux_compat_ephemeral_private_file_bounded_deadline_v1(u64::MAX - 1, 2),
            Err(LinuxCompatEphemeralPrivateFileAuthorityErrorV1::InvalidLeaseDeadline)
        );
        assert!(!linux_compat_ephemeral_private_file_deadline_is_bounded_v1(
            100, 100
        ));
        assert!(!linux_compat_ephemeral_private_file_deadline_is_bounded_v1(
            100, 900_101
        ));

        let mut root_bytes = [0x7a; 32];
        let root = LinuxCompatEphemeralPrivateFileOwnerRootV1::take_from_bytes(&mut root_bytes)
            .expect("root");
        assert!(matches!(
            root.publish_request(1, 1, 2, 1, 0),
            Err(LinuxCompatEphemeralPrivateFileAuthorityErrorV1::InvalidLeaseDeadline)
        ));

        let mut publish_root_bytes = [0x7b; 32];
        let publish_root =
            LinuxCompatEphemeralPrivateFileOwnerRootV1::take_from_bytes(&mut publish_root_bytes)
                .expect("publish root");
        let mut request = publish_root
            .publish_request(1, 1, 2, 1, deadline)
            .expect("publish request");
        assert_eq!(
            validate_linux_compat_ephemeral_private_file_request_v1(&request),
            Ok(())
        );
        let kernel_root = request
            .take_publish_owner_root()
            .expect("kernel owner root");
        assert_eq!(kernel_root.lease_deadline_tick(), deadline);
        assert_eq!(request.lease_deadline_tick, 0);
    }
}
