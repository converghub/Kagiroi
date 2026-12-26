//! Guest-owned, one-shot Codex auth projection for direct QEMU collaboration.
//!
//! The transport and kernel mechanisms are deliberately opaque.  DisplayOS
//! owns frame interpretation, exact collaboration binding, publication at the
//! fixed Linux-compatible consumer path, and terminal revocation.

use alloc::vec::Vec;
use core::sync::atomic::{Ordering, compiler_fence};

use crate::util::sync::Mutex;

use abi::guest_codex_auth::{
    GUEST_CODEX_AUTH_FRAME_HEADER_LEN_V1, GuestCodexAuthFrameBindingsV1,
    guest_codex_auth_projection_binding_digest_v1, parse_guest_codex_auth_frame_header_v1,
    verify_guest_codex_auth_frame_and_derive_owner_v1,
};
use abi::linux_compat_ephemeral::{
    LinuxCompatEphemeralPrivateFileOperationOutcomeV1,
    LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1,
    LinuxCompatEphemeralPrivateFileOwnerAuthorityV1, LinuxCompatEphemeralPrivateFileOwnerRootV1,
    linux_compat_ephemeral_private_file_bounded_deadline_v1,
    linux_compat_ephemeral_private_file_consumer_binding_context_v1,
};

const GUEST_CODEX_AUTH_PATH_V1: &str = "/root/.codex/auth.json";
const GUEST_CODEX_AUTH_RECEIVE_TIMEOUT_MS_V1: u64 = 30_000;
const GUEST_CODEX_AUTH_REVOKE_RETRY_LIMIT_V1: u8 = 3;
// Covers receive + spawn + backend + turn-two continuation bounds while
// remaining at the ABI protection-mechanism ceiling.
const GUEST_CODEX_AUTH_CUSTODY_LEASE_TICKS_V1: u64 =
    abi::linux_compat_ephemeral::LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_LEASE_MAX_TICKS_V1;
const GUEST_CODEX_AUTH_READ_SLICE_V1: usize = abi::syscall::OPAQUE_UART_RX_LEASE_V1_MAX_READ_LEN;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GuestCodexAuthProjectionPhaseV1 {
    Waiting = 0,
    Ready = 1,
    Installed = 2,
    Revoked = 3,
    Invalidated = 4,
}

#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GuestCodexAuthProjectionInvalidationV1 {
    FeatureUnavailable = 1,
    LeaseAcquireFailed = 2,
    LeaseReadFailed = 3,
    LeaseReleaseFailed = 4,
    ReceiveTimedOut = 5,
    FrameTruncated = 6,
    FrameOversized = 7,
    FrameAllocationFailed = 8,
    FrameTrailingBytes = 9,
    FrameMalformed = 10,
    FrameBindingMismatch = 11,
    FrameCommitmentMismatch = 12,
    FrameHmacMismatch = 13,
    FrameReplay = 14,
    PublishFailed = 15,
    CommandGateUnavailable = 16,
    CommandGateMismatch = 17,
    CommandGateReplay = 18,
    RevokeFailed = 19,
    EvidenceEmitFailed = 20,
    ContinuationTimedOut = 21,
    RevokeNamespacePoisoned = 22,
}

/// Non-secret state intended for typed KLog integration.  It deliberately
/// excludes all frame bindings, digests, payload sizes, kernel generations,
/// and filesystem paths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GuestCodexAuthProjectionObservationV1 {
    pub phase: GuestCodexAuthProjectionPhaseV1,
    pub invalidation: Option<GuestCodexAuthProjectionInvalidationV1>,
    pub transition_sequence: u64,
    pub ready_count: u32,
    pub installed_count: u32,
    pub revoked_count: u32,
    pub invalidated_count: u32,
}

/// Non-secret exact identities available to the later typed event encoder.
/// This is separate from the public observation so ordinary status snapshots
/// cannot disclose a complete collaboration binding by accident.
#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct GuestCodexAuthProjectionExpectedBindingsV1 {
    pub run_id: [u8; 16],
    pub source_generation: [u8; 32],
    pub challenge: [u8; 32],
    pub task_id: [u8; 16],
    pub turn_one_nonce: [u8; 16],
    pub qemu_start_digest: [u8; 32],
    pub endpoint_digest: [u8; 32],
    pub projection_id: [u8; 16],
    pub auth_metadata_digest: [u8; 32],
}

impl GuestCodexAuthProjectionExpectedBindingsV1 {
    fn as_frame_bindings(self) -> GuestCodexAuthFrameBindingsV1 {
        GuestCodexAuthFrameBindingsV1 {
            run_id: self.run_id,
            source_generation: self.source_generation,
            challenge: self.challenge,
            task_id: self.task_id,
            turn_one_nonce: self.turn_one_nonce,
            qemu_start_digest: self.qemu_start_digest,
            endpoint_digest: self.endpoint_digest,
            projection_id: self.projection_id,
            auth_metadata_digest: self.auth_metadata_digest,
        }
    }
}

/// Full non-secret event material for Ready/Installed/Revoked/Invalidated
/// KLog emission.  It has no `Debug` implementation so generic snapshot/log
/// formatting cannot dump the complete binding.
#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct GuestCodexAuthProjectionEvidenceV1 {
    pub phase: GuestCodexAuthProjectionPhaseV1,
    /// `None` is encoded as wire reason 0 and is valid only for the three
    /// non-invalid terminal/edge phases.
    pub invalidation: Option<GuestCodexAuthProjectionInvalidationV1>,
    pub transition_sequence: u64,
    pub expected: GuestCodexAuthProjectionExpectedBindingsV1,
    pub canonical_binding_digest: [u8; 32],
}

/// Exact turn-one values already available to the guest command envelope.
/// This type intentionally has no `Debug` implementation.
#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct GuestCodexAuthTurnOneGateV1 {
    pub run_id: [u8; 16],
    pub source_generation: [u8; 32],
    pub challenge: [u8; 32],
    pub task_id: [u8; 16],
    pub request_nonce: [u8; 16],
}

/// Exact continuation values already available to the turn-two command.
/// This type intentionally has no `Debug` implementation.
#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct GuestCodexAuthTurnTwoGateV1 {
    pub run_id: [u8; 16],
    pub task_id: [u8; 16],
    pub request_nonce: [u8; 16],
}

/// Exact identity supplied only when the collaboration is terminal.  The
/// nonce may be the authorized turn-one nonce on an early failure, or the
/// authorized turn-two nonce on normal completion.
#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct GuestCodexAuthTerminalGateV1 {
    pub run_id: [u8; 16],
    pub task_id: [u8; 16],
    pub request_nonce: [u8; 16],
}

/// Exact command-turn identity bound into a consumer-only spawn permit.
/// It has no `Debug` implementation to avoid accidental full identity logs.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct GuestCodexAuthConsumerPermitContextV1 {
    pub run_id: [u8; 16],
    pub task_id: [u8; 16],
    pub request_nonce: [u8; 16],
    pub turn: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GuestCodexAuthCommandGateErrorV1 {
    NotInstalled,
    Mismatch,
    Replay,
    RevokeFailed,
    RevokeNamespacePoisoned,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GuestCodexAuthCommandGateInvalidationV1 {
    Unavailable,
    Mismatch,
    Replay,
    ContinuationTimedOut,
}

impl GuestCodexAuthCommandGateInvalidationV1 {
    const fn projection_reason(self) -> GuestCodexAuthProjectionInvalidationV1 {
        match self {
            Self::Unavailable => GuestCodexAuthProjectionInvalidationV1::CommandGateUnavailable,
            Self::Mismatch => GuestCodexAuthProjectionInvalidationV1::CommandGateMismatch,
            Self::Replay => GuestCodexAuthProjectionInvalidationV1::CommandGateReplay,
            Self::ContinuationTimedOut => {
                GuestCodexAuthProjectionInvalidationV1::ContinuationTimedOut
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProjectionIoErrorV1 {
    WouldBlock,
    Failed,
}

trait GuestCodexAuthProjectionIoV1 {
    fn features_available(&mut self) -> bool;
    fn acquire_uart_rx_lease(&mut self) -> Result<u32, ProjectionIoErrorV1>;
    fn read_uart_rx_lease(
        &mut self,
        token: u32,
        output: &mut [u8],
    ) -> Result<usize, ProjectionIoErrorV1>;
    fn release_uart_rx_lease(&mut self, token: u32) -> Result<(), ProjectionIoErrorV1>;
    fn publish_auth(
        &mut self,
        payload: &[u8],
        lease_deadline_tick: u64,
        owner_root: LinuxCompatEphemeralPrivateFileOwnerRootV1,
    ) -> Result<LinuxCompatEphemeralPrivateFileOwnerAuthorityV1, ProjectionIoErrorV1>;
    fn unbind_auth_consumer(
        &mut self,
        authority: &LinuxCompatEphemeralPrivateFileOwnerAuthorityV1,
        consumer_pid: u32,
        epoch: u64,
        binding_context: [u8; 32],
    ) -> Result<LinuxCompatEphemeralPrivateFileOperationOutcomeV1, ProjectionIoErrorV1>;
    fn revoke_auth(
        &mut self,
        authority: &LinuxCompatEphemeralPrivateFileOwnerAuthorityV1,
    ) -> Result<LinuxCompatEphemeralPrivateFileOperationOutcomeV1, ProjectionIoErrorV1>;
}

struct SystemProjectionIoV1;

impl GuestCodexAuthProjectionIoV1 for SystemProjectionIoV1 {
    fn features_available(&mut self) -> bool {
        #[cfg(target_arch = "aarch64")]
        {
            let Some(boot_info) = (unsafe {
                libos_common::bootinfo::BootInfo::from_ptr(
                    libos_common::bootinfo::BOOTINFO_UVA as *const u8,
                )
            }) else {
                return false;
            };
            boot_info.is_valid_tlv()
                && boot_info.has_abi_feature(abi::version::EXO_ABI_FEATURE_OPAQUE_UART_RX_LEASE_V1)
                && boot_info.has_abi_feature(
                    abi::version::EXO_ABI_FEATURE_LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_V1,
                )
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            false
        }
    }

    fn acquire_uart_rx_lease(&mut self) -> Result<u32, ProjectionIoErrorV1> {
        let result = crate::host::syscall::sys_exo_opaque_uart_rx_lease_acquire_v1();
        if result > 0 {
            u32::try_from(result).map_err(|_| ProjectionIoErrorV1::Failed)
        } else if result == -abi::errno::EBUSY || result == -abi::errno::EAGAIN {
            Err(ProjectionIoErrorV1::WouldBlock)
        } else {
            Err(ProjectionIoErrorV1::Failed)
        }
    }

    fn read_uart_rx_lease(
        &mut self,
        token: u32,
        output: &mut [u8],
    ) -> Result<usize, ProjectionIoErrorV1> {
        let result = crate::host::syscall::sys_exo_opaque_uart_rx_lease_read_v1(
            token,
            output.as_mut_ptr(),
            output.len(),
        );
        if result > 0 {
            usize::try_from(result).map_err(|_| ProjectionIoErrorV1::Failed)
        } else if result == 0 || result == -abi::errno::EAGAIN || result == -abi::errno::EBUSY {
            Err(ProjectionIoErrorV1::WouldBlock)
        } else {
            Err(ProjectionIoErrorV1::Failed)
        }
    }

    fn release_uart_rx_lease(&mut self, token: u32) -> Result<(), ProjectionIoErrorV1> {
        match crate::host::syscall::sys_exo_opaque_uart_rx_lease_release_v1(token) {
            0 => Ok(()),
            _ => Err(ProjectionIoErrorV1::Failed),
        }
    }

    fn publish_auth(
        &mut self,
        payload: &[u8],
        lease_deadline_tick: u64,
        owner_root: LinuxCompatEphemeralPrivateFileOwnerRootV1,
    ) -> Result<LinuxCompatEphemeralPrivateFileOwnerAuthorityV1, ProjectionIoErrorV1> {
        crate::host::syscall::sys_exo_linux_compat_ephemeral_private_file_publish_v1(
            GUEST_CODEX_AUTH_PATH_V1,
            payload,
            lease_deadline_tick,
            owner_root,
        )
        .map_err(|_| ProjectionIoErrorV1::Failed)
    }

    fn unbind_auth_consumer(
        &mut self,
        authority: &LinuxCompatEphemeralPrivateFileOwnerAuthorityV1,
        consumer_pid: u32,
        epoch: u64,
        binding_context: [u8; 32],
    ) -> Result<LinuxCompatEphemeralPrivateFileOperationOutcomeV1, ProjectionIoErrorV1> {
        crate::host::syscall::sys_exo_linux_compat_ephemeral_private_file_unbind_consumer_v1(
            authority,
            consumer_pid,
            epoch,
            binding_context,
        )
        .map_err(|_| ProjectionIoErrorV1::Failed)
    }

    fn revoke_auth(
        &mut self,
        authority: &LinuxCompatEphemeralPrivateFileOwnerAuthorityV1,
    ) -> Result<LinuxCompatEphemeralPrivateFileOperationOutcomeV1, ProjectionIoErrorV1> {
        crate::host::syscall::sys_exo_linux_compat_ephemeral_private_file_revoke_v1(authority)
            .map_err(|_| ProjectionIoErrorV1::Failed)
    }
}

struct ValidatedGuestCodexAuthFrameV1 {
    bindings: GuestCodexAuthFrameBindingsV1,
    owner_root: Option<LinuxCompatEphemeralPrivateFileOwnerRootV1>,
    payload: Vec<u8>,
}

impl Drop for ValidatedGuestCodexAuthFrameV1 {
    fn drop(&mut self) {
        zeroize_bytes(self.payload.as_mut_slice());
        self.payload.clear();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FrameReceiveErrorV1 {
    Truncated,
    Oversized,
    TrailingBytes,
    Malformed,
    CommitmentMismatch,
    HmacMismatch,
    Replay,
    AllocationFailed,
}

struct GuestCodexAuthFrameReceiverV1 {
    header: [u8; GUEST_CODEX_AUTH_FRAME_HEADER_LEN_V1],
    header_len: usize,
    payload: Vec<u8>,
    expected_payload_len: Option<usize>,
    frame_complete: bool,
}

impl GuestCodexAuthFrameReceiverV1 {
    const fn new() -> Self {
        Self {
            header: [0; GUEST_CODEX_AUTH_FRAME_HEADER_LEN_V1],
            header_len: 0,
            payload: Vec::new(),
            expected_payload_len: None,
            frame_complete: false,
        }
    }

    fn ingest(&mut self, mut bytes: &[u8]) -> Result<bool, FrameReceiveErrorV1> {
        if self.frame_complete {
            return Err(FrameReceiveErrorV1::Replay);
        }
        if self.header_len < self.header.len() {
            let take = bytes.len().min(self.header.len() - self.header_len);
            self.header[self.header_len..self.header_len + take].copy_from_slice(&bytes[..take]);
            self.header_len += take;
            bytes = &bytes[take..];
            if self.header_len < self.header.len() {
                return Ok(false);
            }
            let header =
                parse_guest_codex_auth_frame_header_v1(&self.header).map_err(
                    |error| match error {
                        abi::guest_codex_auth::GuestCodexAuthFrameErrorV1::InvalidPayloadLength => {
                            FrameReceiveErrorV1::Oversized
                        }
                        _ => FrameReceiveErrorV1::Malformed,
                    },
                )?;
            let expected = header.payload_len();
            drop(header);
            self.payload
                .try_reserve_exact(expected)
                .map_err(|_| FrameReceiveErrorV1::AllocationFailed)?;
            self.expected_payload_len = Some(expected);
        }

        let expected = self
            .expected_payload_len
            .ok_or(FrameReceiveErrorV1::Malformed)?;
        let remaining = expected.saturating_sub(self.payload.len());
        let take = bytes.len().min(remaining);
        self.payload.extend_from_slice(&bytes[..take]);
        bytes = &bytes[take..];
        if !bytes.is_empty() {
            return Err(FrameReceiveErrorV1::TrailingBytes);
        }
        self.frame_complete = self.payload.len() == expected;
        Ok(self.frame_complete)
    }

    fn finish(&mut self) -> Result<ValidatedGuestCodexAuthFrameV1, FrameReceiveErrorV1> {
        if self.header_len != self.header.len()
            || self.expected_payload_len != Some(self.payload.len())
            || !self.frame_complete
        {
            return Err(FrameReceiveErrorV1::Truncated);
        }
        let verified =
            verify_guest_codex_auth_frame_and_derive_owner_v1(&self.header, &self.payload)
                .map_err(|error| {
                    match error {
                abi::guest_codex_auth::GuestCodexAuthFrameErrorV1::PayloadCommitmentMismatch => {
                    FrameReceiveErrorV1::CommitmentMismatch
                }
                abi::guest_codex_auth::GuestCodexAuthFrameErrorV1::FrameHmacMismatch => {
                    FrameReceiveErrorV1::HmacMismatch
                }
                _ => FrameReceiveErrorV1::Malformed,
            }
                })?;
        let (bindings, owner_root) = verified.into_parts();
        let payload = core::mem::take(&mut self.payload);
        self.clear();
        Ok(ValidatedGuestCodexAuthFrameV1 {
            bindings,
            owner_root: Some(owner_root),
            payload,
        })
    }

    fn clear(&mut self) {
        zeroize_bytes(&mut self.header);
        zeroize_bytes(self.payload.as_mut_slice());
        self.payload.clear();
        self.header_len = 0;
        self.expected_payload_len = None;
        self.frame_complete = false;
    }
}

impl Drop for GuestCodexAuthFrameReceiverV1 {
    fn drop(&mut self) {
        self.clear();
    }
}

struct InstalledGuestCodexAuthProjectionV1 {
    bindings: GuestCodexAuthFrameBindingsV1,
    authority: LinuxCompatEphemeralPrivateFileOwnerAuthorityV1,
    lease_deadline_tick: u64,
    bound_consumer: Option<GuestCodexAuthConsumerBindingV1>,
    spawn_handoff_outstanding: Option<GuestCodexAuthConsumerPermitMetadataV1>,
    turn_one_authorized: bool,
    turn_two_nonce: Option<[u8; 16]>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct GuestCodexAuthConsumerPermitMetadataV1 {
    epoch: u64,
    binding_context: [u8; 32],
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct GuestCodexAuthConsumerBindingV1 {
    consumer_pid: u32,
    epoch: u64,
    binding_context: [u8; 32],
}

#[derive(Clone, Copy)]
struct GuestCodexAuthPendingRevokeV1 {
    attempts_remaining: u8,
}

struct GuestCodexAuthProjectionStateV1 {
    phase: GuestCodexAuthProjectionPhaseV1,
    invalidation: Option<GuestCodexAuthProjectionInvalidationV1>,
    armed: bool,
    deadline_ms: Option<u64>,
    lease_token: Option<u32>,
    receiver: GuestCodexAuthFrameReceiverV1,
    expected: Option<GuestCodexAuthProjectionExpectedBindingsV1>,
    installed: Option<InstalledGuestCodexAuthProjectionV1>,
    pending_revoke: Option<GuestCodexAuthPendingRevokeV1>,
    features_verified: bool,
    transition_sequence: u64,
    last_emitted_transition_sequence: u64,
    ready_count: u32,
    installed_count: u32,
    revoked_count: u32,
    invalidated_count: u32,
}

impl GuestCodexAuthProjectionStateV1 {
    const fn new() -> Self {
        Self {
            phase: GuestCodexAuthProjectionPhaseV1::Waiting,
            invalidation: None,
            armed: false,
            deadline_ms: None,
            lease_token: None,
            receiver: GuestCodexAuthFrameReceiverV1::new(),
            expected: None,
            installed: None,
            pending_revoke: None,
            features_verified: false,
            transition_sequence: 0,
            last_emitted_transition_sequence: 0,
            ready_count: 0,
            installed_count: 0,
            revoked_count: 0,
            invalidated_count: 0,
        }
    }

    fn observation(&self) -> GuestCodexAuthProjectionObservationV1 {
        GuestCodexAuthProjectionObservationV1 {
            phase: self.phase,
            invalidation: self.invalidation,
            transition_sequence: self.transition_sequence,
            ready_count: self.ready_count,
            installed_count: self.installed_count,
            revoked_count: self.revoked_count,
            invalidated_count: self.invalidated_count,
        }
    }

    fn is_armed(&self) -> bool {
        self.armed
    }

    fn evidence(&self) -> Option<GuestCodexAuthProjectionEvidenceV1> {
        if matches!(self.phase, GuestCodexAuthProjectionPhaseV1::Waiting) {
            return None;
        }
        let expected = self.expected?;
        Some(GuestCodexAuthProjectionEvidenceV1 {
            phase: self.phase,
            invalidation: self.invalidation,
            transition_sequence: self.transition_sequence,
            canonical_binding_digest: guest_codex_auth_projection_binding_digest_v1(
                &expected.as_frame_bindings(),
            ),
            expected,
        })
    }

    fn emit_pending_transition<I: GuestCodexAuthProjectionIoV1>(&mut self, io: &mut I) -> bool {
        self.emit_pending_transition_with(io, |payload| {
            crate::trace::klog2::emit_guest_codex_auth_projection_lifecycle(payload)
        })
    }

    fn emit_pending_transition_with<I, F>(&mut self, io: &mut I, mut emit: F) -> bool
    where
        I: GuestCodexAuthProjectionIoV1,
        F: FnMut(&abi::klog2::KlogGuestCodexAuthProjectionLifecycleV1) -> bool,
    {
        let Some(evidence) = self.evidence() else {
            return true;
        };
        if evidence.transition_sequence == self.last_emitted_transition_sequence {
            return true;
        }
        let expected_sequence = self.last_emitted_transition_sequence.saturating_add(1);
        let invalidation_reason = evidence.invalidation.map(|reason| reason as u16);
        let phase_reason_valid = if evidence.phase == GuestCodexAuthProjectionPhaseV1::Invalidated {
            invalidation_reason.is_some()
        } else {
            invalidation_reason.is_none()
        };
        if evidence.transition_sequence != expected_sequence || !phase_reason_valid {
            crate::trace::klog2::invalidate_guest_command_artifact_stream();
            if self.phase != GuestCodexAuthProjectionPhaseV1::Invalidated {
                self.invalidate_and_revoke(
                    GuestCodexAuthProjectionInvalidationV1::EvidenceEmitFailed,
                    io,
                );
            }
            return false;
        }
        let expected = evidence.expected;
        let payload = abi::klog2::KlogGuestCodexAuthProjectionLifecycleV1 {
            phase: evidence.phase as u16,
            reason: invalidation_reason.unwrap_or(0),
            reserved: 0,
            transition_sequence: evidence.transition_sequence,
            run_id: abi::proof::TraceId128::from_bytes(expected.run_id),
            source_generation: abi::proof::Digest256::from_bytes(expected.source_generation),
            challenge_digest: abi::proof::Digest256::from_bytes(expected.challenge),
            task_id: abi::proof::TraceId128::from_bytes(expected.task_id),
            turn_one_nonce: abi::proof::TraceId128::from_bytes(expected.turn_one_nonce),
            qemu_start_digest: abi::proof::Digest256::from_bytes(expected.qemu_start_digest),
            endpoint_digest: abi::proof::Digest256::from_bytes(expected.endpoint_digest),
            projection_id: abi::proof::TraceId128::from_bytes(expected.projection_id),
            auth_metadata_digest: abi::proof::Digest256::from_bytes(expected.auth_metadata_digest),
            canonical_binding_digest: abi::proof::Digest256::from_bytes(
                evidence.canonical_binding_digest,
            ),
        };
        if !emit(&payload) {
            crate::trace::klog2::invalidate_guest_command_artifact_stream();
            if self.phase != GuestCodexAuthProjectionPhaseV1::Invalidated {
                self.invalidate_and_revoke(
                    GuestCodexAuthProjectionInvalidationV1::EvidenceEmitFailed,
                    io,
                );
            }
            return false;
        }
        self.last_emitted_transition_sequence = evidence.transition_sequence;
        true
    }

    fn arm<I: GuestCodexAuthProjectionIoV1>(
        &mut self,
        expected: GuestCodexAuthProjectionExpectedBindingsV1,
        io: &mut I,
    ) -> Result<(), GuestCodexAuthCommandGateErrorV1> {
        if self.phase != GuestCodexAuthProjectionPhaseV1::Waiting || self.armed {
            self.invalidate_and_revoke(GuestCodexAuthProjectionInvalidationV1::FrameReplay, io);
            return Err(GuestCodexAuthCommandGateErrorV1::Replay);
        }
        // Retain the exact host-arm identity even when it is malformed so an
        // Invalidated event can be bound to the rejected collaboration rather
        // than becoming an unidentifiable status-only failure.
        self.expected = Some(expected);
        self.armed = true;
        if !expected.as_frame_bindings().is_valid() {
            self.invalidate(
                GuestCodexAuthProjectionInvalidationV1::CommandGateMismatch,
                io,
            );
            return Err(GuestCodexAuthCommandGateErrorV1::Mismatch);
        }
        Ok(())
    }

    fn reject_arm_attempt<I: GuestCodexAuthProjectionIoV1>(
        &mut self,
        io: &mut I,
    ) -> Result<(), GuestCodexAuthCommandGateErrorV1> {
        if self.phase != GuestCodexAuthProjectionPhaseV1::Waiting || self.armed {
            self.invalidate_and_revoke(GuestCodexAuthProjectionInvalidationV1::FrameReplay, io);
            return Err(GuestCodexAuthCommandGateErrorV1::Replay);
        }
        // A recognized but malformed arm envelope must never remain
        // indistinguishable from a normal unarmed boot.  There is no complete
        // nine-field identity to emit, so retain no synthetic binding and let
        // the host time out while the guest command gate stays closed.
        self.armed = true;
        self.invalidate(
            GuestCodexAuthProjectionInvalidationV1::CommandGateMismatch,
            io,
        );
        Err(GuestCodexAuthCommandGateErrorV1::Mismatch)
    }

    fn tick<I: GuestCodexAuthProjectionIoV1>(&mut self, now_ms: u64, io: &mut I) {
        match self.phase {
            GuestCodexAuthProjectionPhaseV1::Waiting if self.armed => {
                let deadline = *self.deadline_ms.get_or_insert_with(|| {
                    now_ms.saturating_add(GUEST_CODEX_AUTH_RECEIVE_TIMEOUT_MS_V1)
                });
                if now_ms >= deadline {
                    self.invalidate(GuestCodexAuthProjectionInvalidationV1::ReceiveTimedOut, io);
                    return;
                }
                if !self.features_verified {
                    if !io.features_available() {
                        self.invalidate(
                            GuestCodexAuthProjectionInvalidationV1::FeatureUnavailable,
                            io,
                        );
                        return;
                    }
                    self.features_verified = true;
                }
                match io.acquire_uart_rx_lease() {
                    Ok(token) if token != 0 => {
                        self.lease_token = Some(token);
                        self.phase = GuestCodexAuthProjectionPhaseV1::Ready;
                        self.ready_count = self.ready_count.saturating_add(1);
                        self.transition_sequence = self.transition_sequence.saturating_add(1);
                        // Preserve a full observable Ready transition before
                        // any secret-bearing byte can be consumed.
                        return;
                    }
                    Ok(_) => {
                        self.invalidate(
                            GuestCodexAuthProjectionInvalidationV1::LeaseAcquireFailed,
                            io,
                        );
                        return;
                    }
                    Err(ProjectionIoErrorV1::WouldBlock) => return,
                    Err(ProjectionIoErrorV1::Failed) => {
                        self.invalidate(
                            GuestCodexAuthProjectionInvalidationV1::LeaseAcquireFailed,
                            io,
                        );
                        return;
                    }
                }
            }
            GuestCodexAuthProjectionPhaseV1::Waiting => return,
            GuestCodexAuthProjectionPhaseV1::Ready => {}
            GuestCodexAuthProjectionPhaseV1::Installed => {
                if self
                    .installed
                    .as_ref()
                    .is_some_and(|installed| now_ms >= installed.lease_deadline_tick)
                {
                    self.invalidate_and_revoke(
                        GuestCodexAuthProjectionInvalidationV1::ContinuationTimedOut,
                        io,
                    );
                }
                return;
            }
            GuestCodexAuthProjectionPhaseV1::Revoked => return,
            GuestCodexAuthProjectionPhaseV1::Invalidated
                if self.invalidation
                    == Some(GuestCodexAuthProjectionInvalidationV1::RevokeFailed) =>
            {
                let _ = self.retry_pending_revoke(io);
                return;
            }
            GuestCodexAuthProjectionPhaseV1::Invalidated => return,
        }

        let Some(deadline) = self.deadline_ms else {
            self.invalidate(GuestCodexAuthProjectionInvalidationV1::ReceiveTimedOut, io);
            return;
        };
        if now_ms >= deadline {
            self.invalidate(GuestCodexAuthProjectionInvalidationV1::ReceiveTimedOut, io);
            return;
        }
        let Some(token) = self.lease_token else {
            self.invalidate(GuestCodexAuthProjectionInvalidationV1::LeaseReadFailed, io);
            return;
        };
        let frame_was_complete = self.receiver.frame_complete;
        let mut input = [0u8; GUEST_CODEX_AUTH_READ_SLICE_V1];
        let read = io.read_uart_rx_lease(token, &mut input);
        let received = match read {
            Ok(received) if received <= input.len() => received,
            Ok(_) => {
                zeroize_bytes(&mut input);
                self.invalidate(GuestCodexAuthProjectionInvalidationV1::LeaseReadFailed, io);
                return;
            }
            Err(ProjectionIoErrorV1::WouldBlock) => {
                if frame_was_complete {
                    0
                } else {
                    zeroize_bytes(&mut input);
                    return;
                }
            }
            Err(ProjectionIoErrorV1::Failed) => {
                zeroize_bytes(&mut input);
                self.invalidate(GuestCodexAuthProjectionInvalidationV1::LeaseReadFailed, io);
                return;
            }
        };
        if frame_was_complete && received != 0 {
            zeroize_bytes(&mut input);
            self.invalidate(GuestCodexAuthProjectionInvalidationV1::FrameReplay, io);
            return;
        }
        let ingest = if frame_was_complete {
            Ok(true)
        } else {
            self.receiver.ingest(&input[..received])
        };
        zeroize_bytes(&mut input);
        match ingest {
            Ok(false) => return,
            // Require one bounded empty read after the exact frame. This
            // closes the 4 KiB read-boundary replay case before publication.
            Ok(true) if !frame_was_complete => return,
            Ok(true) => {}
            Err(error) => {
                self.invalidate(frame_receive_invalidation(error), io);
                return;
            }
        }
        let mut frame = match self.receiver.finish() {
            Ok(frame) => frame,
            Err(error) => {
                self.invalidate(frame_receive_invalidation(error), io);
                return;
            }
        };
        let Some(expected) = self.expected else {
            self.invalidate(
                GuestCodexAuthProjectionInvalidationV1::FrameBindingMismatch,
                io,
            );
            return;
        };
        if !frame_bindings_match(&frame.bindings, &expected.as_frame_bindings()) {
            self.invalidate(
                GuestCodexAuthProjectionInvalidationV1::FrameBindingMismatch,
                io,
            );
            return;
        }
        if io.release_uart_rx_lease(token).is_err() {
            self.invalidate(
                GuestCodexAuthProjectionInvalidationV1::LeaseReleaseFailed,
                io,
            );
            return;
        }
        self.lease_token = None;
        let Some(owner_root) = frame.owner_root.take() else {
            self.invalidate(GuestCodexAuthProjectionInvalidationV1::PublishFailed, io);
            return;
        };
        let lease_deadline_tick = match linux_compat_ephemeral_private_file_bounded_deadline_v1(
            now_ms,
            GUEST_CODEX_AUTH_CUSTODY_LEASE_TICKS_V1,
        ) {
            Ok(deadline) => deadline,
            Err(_) => {
                self.invalidate(GuestCodexAuthProjectionInvalidationV1::PublishFailed, io);
                return;
            }
        };
        let authority = match io.publish_auth(&frame.payload, lease_deadline_tick, owner_root) {
            Ok(authority) if authority.is_valid() => authority,
            _ => {
                self.invalidate(GuestCodexAuthProjectionInvalidationV1::PublishFailed, io);
                return;
            }
        };
        self.installed = Some(InstalledGuestCodexAuthProjectionV1 {
            bindings: frame.bindings,
            authority,
            lease_deadline_tick,
            bound_consumer: None,
            spawn_handoff_outstanding: None,
            turn_one_authorized: false,
            turn_two_nonce: None,
        });
        self.pending_revoke = None;
        self.phase = GuestCodexAuthProjectionPhaseV1::Installed;
        self.installed_count = self.installed_count.saturating_add(1);
        self.transition_sequence = self.transition_sequence.saturating_add(1);
    }

    fn spawn_permit(
        &mut self,
        context: GuestCodexAuthConsumerPermitContextV1,
    ) -> Option<LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1> {
        if self.phase != GuestCodexAuthProjectionPhaseV1::Installed {
            return None;
        }
        let installed = self.installed.as_mut()?;
        if installed.bound_consumer.is_some() || installed.spawn_handoff_outstanding.is_some() {
            return None;
        }
        let nonce_valid = match context.turn {
            1 => ct_eq(&installed.bindings.turn_one_nonce, &context.request_nonce),
            2 => {
                nonzero(&context.request_nonce)
                    && !ct_eq(&installed.bindings.turn_one_nonce, &context.request_nonce)
            }
            _ => false,
        };
        if !ct_eq(&installed.bindings.run_id, &context.run_id)
            || !ct_eq(&installed.bindings.task_id, &context.task_id)
            || !nonce_valid
        {
            return None;
        }
        let binding_context = linux_compat_ephemeral_private_file_consumer_binding_context_v1(
            &context.run_id,
            &context.task_id,
            &context.request_nonce,
            context.turn,
        );
        let permit = installed
            .authority
            .issue_consumer_permit(binding_context)
            .ok()?;
        installed.spawn_handoff_outstanding = Some(GuestCodexAuthConsumerPermitMetadataV1 {
            epoch: permit.epoch(),
            binding_context,
        });
        Some(permit)
    }

    fn note_consumer_bound(
        &mut self,
        consumer_pid: u32,
    ) -> Result<(), GuestCodexAuthCommandGateErrorV1> {
        if self.phase != GuestCodexAuthProjectionPhaseV1::Installed
            || !abi::proc::exact_pid_identity_is_valid_v1(consumer_pid)
        {
            return Err(GuestCodexAuthCommandGateErrorV1::NotInstalled);
        }
        let Some(installed) = self.installed.as_mut() else {
            return Err(GuestCodexAuthCommandGateErrorV1::NotInstalled);
        };
        if installed.bound_consumer.is_some() {
            return Err(GuestCodexAuthCommandGateErrorV1::Replay);
        }
        let Some(metadata) = installed.spawn_handoff_outstanding.take() else {
            return Err(GuestCodexAuthCommandGateErrorV1::Replay);
        };
        installed.bound_consumer = Some(GuestCodexAuthConsumerBindingV1 {
            consumer_pid,
            epoch: metadata.epoch,
            binding_context: metadata.binding_context,
        });
        Ok(())
    }

    fn release_consumer<I: GuestCodexAuthProjectionIoV1>(
        &mut self,
        consumer_pid: u32,
        io: &mut I,
    ) -> Result<(), GuestCodexAuthCommandGateErrorV1> {
        if self.phase != GuestCodexAuthProjectionPhaseV1::Installed {
            return Err(GuestCodexAuthCommandGateErrorV1::NotInstalled);
        }
        let Some(installed) = self.installed.as_mut() else {
            return Err(GuestCodexAuthCommandGateErrorV1::NotInstalled);
        };
        let Some(binding) = installed.bound_consumer else {
            return Err(GuestCodexAuthCommandGateErrorV1::Mismatch);
        };
        if binding.consumer_pid != consumer_pid {
            return Err(GuestCodexAuthCommandGateErrorV1::Mismatch);
        }
        let outcome = io
            .unbind_auth_consumer(
                &installed.authority,
                consumer_pid,
                binding.epoch,
                binding.binding_context,
            )
            .map_err(|_| GuestCodexAuthCommandGateErrorV1::RevokeFailed)?;
        if outcome == LinuxCompatEphemeralPrivateFileOperationOutcomeV1::TerminalNamespacePoisoned {
            self.finish_terminal_invalidation(
                GuestCodexAuthProjectionInvalidationV1::RevokeNamespacePoisoned,
            );
            return Err(GuestCodexAuthCommandGateErrorV1::RevokeNamespacePoisoned);
        }
        installed
            .authority
            .advance_after_unbind(binding.epoch)
            .map_err(|_| GuestCodexAuthCommandGateErrorV1::RevokeFailed)?;
        installed.bound_consumer = None;
        Ok(())
    }

    fn authorize_turn_one<I: GuestCodexAuthProjectionIoV1>(
        &mut self,
        gate: GuestCodexAuthTurnOneGateV1,
        io: &mut I,
    ) -> Result<(), GuestCodexAuthCommandGateErrorV1> {
        if self.phase != GuestCodexAuthProjectionPhaseV1::Installed {
            if self.armed
                && matches!(
                    self.phase,
                    GuestCodexAuthProjectionPhaseV1::Waiting
                        | GuestCodexAuthProjectionPhaseV1::Ready
                )
            {
                self.invalidate_and_revoke(
                    GuestCodexAuthProjectionInvalidationV1::CommandGateUnavailable,
                    io,
                );
            }
            return Err(GuestCodexAuthCommandGateErrorV1::NotInstalled);
        }
        let Some(installed) = self.installed.as_mut() else {
            self.invalidate(
                GuestCodexAuthProjectionInvalidationV1::CommandGateUnavailable,
                io,
            );
            return Err(GuestCodexAuthCommandGateErrorV1::NotInstalled);
        };
        if installed.turn_one_authorized {
            self.invalidate_and_revoke(
                GuestCodexAuthProjectionInvalidationV1::CommandGateReplay,
                io,
            );
            return Err(GuestCodexAuthCommandGateErrorV1::Replay);
        }
        let bindings = installed.bindings;
        if !ct_eq(&bindings.run_id, &gate.run_id)
            || !ct_eq(&bindings.source_generation, &gate.source_generation)
            || !ct_eq(&bindings.challenge, &gate.challenge)
            || !ct_eq(&bindings.task_id, &gate.task_id)
            || !ct_eq(&bindings.turn_one_nonce, &gate.request_nonce)
        {
            self.invalidate_and_revoke(
                GuestCodexAuthProjectionInvalidationV1::CommandGateMismatch,
                io,
            );
            return Err(GuestCodexAuthCommandGateErrorV1::Mismatch);
        }
        installed.turn_one_authorized = true;
        Ok(())
    }

    fn invalidate_command_gate<I: GuestCodexAuthProjectionIoV1>(
        &mut self,
        reason: GuestCodexAuthCommandGateInvalidationV1,
        io: &mut I,
    ) -> Result<(), GuestCodexAuthCommandGateErrorV1> {
        if !self.armed
            || !matches!(
                self.phase,
                GuestCodexAuthProjectionPhaseV1::Waiting
                    | GuestCodexAuthProjectionPhaseV1::Ready
                    | GuestCodexAuthProjectionPhaseV1::Installed
            )
        {
            return Err(GuestCodexAuthCommandGateErrorV1::NotInstalled);
        }
        self.invalidate_and_revoke(reason.projection_reason(), io);
        match self.invalidation {
            Some(GuestCodexAuthProjectionInvalidationV1::RevokeFailed) => {
                Err(GuestCodexAuthCommandGateErrorV1::RevokeFailed)
            }
            Some(GuestCodexAuthProjectionInvalidationV1::RevokeNamespacePoisoned) => {
                Err(GuestCodexAuthCommandGateErrorV1::RevokeNamespacePoisoned)
            }
            _ => Ok(()),
        }
    }

    fn authorize_turn_two<I: GuestCodexAuthProjectionIoV1>(
        &mut self,
        gate: GuestCodexAuthTurnTwoGateV1,
        io: &mut I,
    ) -> Result<(), GuestCodexAuthCommandGateErrorV1> {
        if self.phase != GuestCodexAuthProjectionPhaseV1::Installed {
            if self.armed
                && matches!(
                    self.phase,
                    GuestCodexAuthProjectionPhaseV1::Waiting
                        | GuestCodexAuthProjectionPhaseV1::Ready
                )
            {
                self.invalidate_and_revoke(
                    GuestCodexAuthProjectionInvalidationV1::CommandGateUnavailable,
                    io,
                );
            }
            return Err(GuestCodexAuthCommandGateErrorV1::NotInstalled);
        }
        let Some(installed) = self.installed.as_mut() else {
            self.invalidate(
                GuestCodexAuthProjectionInvalidationV1::CommandGateUnavailable,
                io,
            );
            return Err(GuestCodexAuthCommandGateErrorV1::NotInstalled);
        };
        if !installed.turn_one_authorized || installed.turn_two_nonce.is_some() {
            self.invalidate_and_revoke(
                GuestCodexAuthProjectionInvalidationV1::CommandGateReplay,
                io,
            );
            return Err(GuestCodexAuthCommandGateErrorV1::Replay);
        }
        let bindings = installed.bindings;
        if !ct_eq(&bindings.run_id, &gate.run_id)
            || !ct_eq(&bindings.task_id, &gate.task_id)
            || !nonzero(&gate.request_nonce)
            || ct_eq(&bindings.turn_one_nonce, &gate.request_nonce)
        {
            self.invalidate_and_revoke(
                GuestCodexAuthProjectionInvalidationV1::CommandGateMismatch,
                io,
            );
            return Err(GuestCodexAuthCommandGateErrorV1::Mismatch);
        }
        installed.turn_two_nonce = Some(gate.request_nonce);
        Ok(())
    }

    fn revoke_after_terminal<I: GuestCodexAuthProjectionIoV1>(
        &mut self,
        gate: GuestCodexAuthTerminalGateV1,
        io: &mut I,
    ) -> Result<(), GuestCodexAuthCommandGateErrorV1> {
        let can_revoke = self.phase == GuestCodexAuthProjectionPhaseV1::Installed
            || (self.phase == GuestCodexAuthProjectionPhaseV1::Invalidated
                && self.invalidation == Some(GuestCodexAuthProjectionInvalidationV1::RevokeFailed));
        if !can_revoke {
            return Err(GuestCodexAuthCommandGateErrorV1::NotInstalled);
        }
        let Some((expected_nonce, turn_one_authorized, installed_run_id, installed_task_id)) =
            self.installed.as_ref().map(|installed| {
                (
                    installed
                        .turn_two_nonce
                        .unwrap_or(installed.bindings.turn_one_nonce),
                    installed.turn_one_authorized,
                    installed.bindings.run_id,
                    installed.bindings.task_id,
                )
            })
        else {
            return Err(GuestCodexAuthCommandGateErrorV1::NotInstalled);
        };
        if !turn_one_authorized
            || !ct_eq(&installed_run_id, &gate.run_id)
            || !ct_eq(&installed_task_id, &gate.task_id)
            || !ct_eq(&expected_nonce, &gate.request_nonce)
        {
            self.invalidate_and_revoke(
                GuestCodexAuthProjectionInvalidationV1::CommandGateMismatch,
                io,
            );
            return Err(GuestCodexAuthCommandGateErrorV1::Mismatch);
        }
        if self.phase == GuestCodexAuthProjectionPhaseV1::Invalidated {
            return self.retry_pending_revoke(io);
        }
        let Some(installed) = self.installed.as_ref() else {
            return Err(GuestCodexAuthCommandGateErrorV1::NotInstalled);
        };
        match io.revoke_auth(&installed.authority) {
            Err(_) => {
                self.schedule_revoke_retry();
                self.phase = GuestCodexAuthProjectionPhaseV1::Invalidated;
                self.invalidation = Some(GuestCodexAuthProjectionInvalidationV1::RevokeFailed);
                self.invalidated_count = self.invalidated_count.saturating_add(1);
                self.transition_sequence = self.transition_sequence.saturating_add(1);
                return Err(GuestCodexAuthCommandGateErrorV1::RevokeFailed);
            }
            Ok(LinuxCompatEphemeralPrivateFileOperationOutcomeV1::TerminalNamespacePoisoned) => {
                self.finish_terminal_invalidation(
                    GuestCodexAuthProjectionInvalidationV1::RevokeNamespacePoisoned,
                );
                return Err(GuestCodexAuthCommandGateErrorV1::RevokeNamespacePoisoned);
            }
            Ok(
                LinuxCompatEphemeralPrivateFileOperationOutcomeV1::Applied
                | LinuxCompatEphemeralPrivateFileOperationOutcomeV1::AlreadyTerminal,
            ) => {}
        }
        self.finish_revoke();
        Ok(())
    }

    fn schedule_revoke_retry(&mut self) {
        self.pending_revoke
            .get_or_insert(GuestCodexAuthPendingRevokeV1 {
                attempts_remaining: GUEST_CODEX_AUTH_REVOKE_RETRY_LIMIT_V1,
            });
    }

    fn retry_pending_revoke<I: GuestCodexAuthProjectionIoV1>(
        &mut self,
        io: &mut I,
    ) -> Result<(), GuestCodexAuthCommandGateErrorV1> {
        if self.phase != GuestCodexAuthProjectionPhaseV1::Invalidated
            || self.invalidation != Some(GuestCodexAuthProjectionInvalidationV1::RevokeFailed)
        {
            return Err(GuestCodexAuthCommandGateErrorV1::NotInstalled);
        }
        let Some(pending) = self.pending_revoke.as_mut() else {
            return Err(GuestCodexAuthCommandGateErrorV1::RevokeFailed);
        };
        if pending.attempts_remaining == 0 {
            return Err(GuestCodexAuthCommandGateErrorV1::RevokeFailed);
        }
        pending.attempts_remaining -= 1;
        let Some(installed) = self.installed.as_ref() else {
            self.pending_revoke = None;
            return Err(GuestCodexAuthCommandGateErrorV1::NotInstalled);
        };
        match io.revoke_auth(&installed.authority) {
            Err(_) => return Err(GuestCodexAuthCommandGateErrorV1::RevokeFailed),
            Ok(LinuxCompatEphemeralPrivateFileOperationOutcomeV1::TerminalNamespacePoisoned) => {
                self.finish_terminal_invalidation(
                    GuestCodexAuthProjectionInvalidationV1::RevokeNamespacePoisoned,
                );
                return Err(GuestCodexAuthCommandGateErrorV1::RevokeNamespacePoisoned);
            }
            Ok(
                LinuxCompatEphemeralPrivateFileOperationOutcomeV1::Applied
                | LinuxCompatEphemeralPrivateFileOperationOutcomeV1::AlreadyTerminal,
            ) => {}
        }
        self.finish_revoke();
        Ok(())
    }

    fn finish_revoke(&mut self) {
        self.installed = None;
        self.pending_revoke = None;
        self.phase = GuestCodexAuthProjectionPhaseV1::Revoked;
        self.invalidation = None;
        self.revoked_count = self.revoked_count.saturating_add(1);
        self.transition_sequence = self.transition_sequence.saturating_add(1);
    }

    fn finish_terminal_invalidation(&mut self, reason: GuestCodexAuthProjectionInvalidationV1) {
        self.installed = None;
        self.pending_revoke = None;
        self.phase = GuestCodexAuthProjectionPhaseV1::Invalidated;
        self.invalidation = Some(reason);
        self.invalidated_count = self.invalidated_count.saturating_add(1);
        self.transition_sequence = self.transition_sequence.saturating_add(1);
    }

    fn invalidate<I: GuestCodexAuthProjectionIoV1>(
        &mut self,
        mut reason: GuestCodexAuthProjectionInvalidationV1,
        io: &mut I,
    ) {
        if let Some(token) = self.lease_token.take() {
            if io.release_uart_rx_lease(token).is_err() {
                reason = GuestCodexAuthProjectionInvalidationV1::LeaseReleaseFailed;
            }
        }
        self.receiver.clear();
        self.phase = GuestCodexAuthProjectionPhaseV1::Invalidated;
        self.invalidation = Some(reason);
        self.invalidated_count = self.invalidated_count.saturating_add(1);
        self.transition_sequence = self.transition_sequence.saturating_add(1);
    }

    fn invalidate_and_revoke<I: GuestCodexAuthProjectionIoV1>(
        &mut self,
        mut reason: GuestCodexAuthProjectionInvalidationV1,
        io: &mut I,
    ) {
        if let Some(installed) = self.installed.take() {
            match io.revoke_auth(&installed.authority) {
                Err(_) => {
                    self.installed = Some(installed);
                    self.schedule_revoke_retry();
                    reason = GuestCodexAuthProjectionInvalidationV1::RevokeFailed;
                }
                Ok(
                    LinuxCompatEphemeralPrivateFileOperationOutcomeV1::TerminalNamespacePoisoned,
                ) => {
                    self.pending_revoke = None;
                    reason = GuestCodexAuthProjectionInvalidationV1::RevokeNamespacePoisoned;
                }
                Ok(
                    LinuxCompatEphemeralPrivateFileOperationOutcomeV1::Applied
                    | LinuxCompatEphemeralPrivateFileOperationOutcomeV1::AlreadyTerminal,
                ) => {
                    self.pending_revoke = None;
                }
            }
        }
        self.invalidate(reason, io);
    }
}

fn frame_receive_invalidation(
    error: FrameReceiveErrorV1,
) -> GuestCodexAuthProjectionInvalidationV1 {
    match error {
        FrameReceiveErrorV1::Truncated => GuestCodexAuthProjectionInvalidationV1::FrameTruncated,
        FrameReceiveErrorV1::Oversized => GuestCodexAuthProjectionInvalidationV1::FrameOversized,
        FrameReceiveErrorV1::AllocationFailed => {
            GuestCodexAuthProjectionInvalidationV1::FrameAllocationFailed
        }
        FrameReceiveErrorV1::TrailingBytes => {
            GuestCodexAuthProjectionInvalidationV1::FrameTrailingBytes
        }
        FrameReceiveErrorV1::Malformed => GuestCodexAuthProjectionInvalidationV1::FrameMalformed,
        FrameReceiveErrorV1::CommitmentMismatch => {
            GuestCodexAuthProjectionInvalidationV1::FrameCommitmentMismatch
        }
        FrameReceiveErrorV1::HmacMismatch => {
            GuestCodexAuthProjectionInvalidationV1::FrameHmacMismatch
        }
        FrameReceiveErrorV1::Replay => GuestCodexAuthProjectionInvalidationV1::FrameReplay,
    }
}

fn ct_eq<const N: usize>(left: &[u8; N], right: &[u8; N]) -> bool {
    let mut difference = 0u8;
    for index in 0..N {
        difference |= left[index] ^ right[index];
    }
    difference == 0
}

fn frame_bindings_match(
    left: &GuestCodexAuthFrameBindingsV1,
    right: &GuestCodexAuthFrameBindingsV1,
) -> bool {
    let mut matches = 1u8;
    matches &= ct_eq(&left.run_id, &right.run_id) as u8;
    matches &= ct_eq(&left.source_generation, &right.source_generation) as u8;
    matches &= ct_eq(&left.challenge, &right.challenge) as u8;
    matches &= ct_eq(&left.task_id, &right.task_id) as u8;
    matches &= ct_eq(&left.turn_one_nonce, &right.turn_one_nonce) as u8;
    matches &= ct_eq(&left.qemu_start_digest, &right.qemu_start_digest) as u8;
    matches &= ct_eq(&left.endpoint_digest, &right.endpoint_digest) as u8;
    matches &= ct_eq(&left.projection_id, &right.projection_id) as u8;
    matches &= ct_eq(&left.auth_metadata_digest, &right.auth_metadata_digest) as u8;
    matches == 1
}

fn nonzero(bytes: &[u8]) -> bool {
    bytes.iter().fold(0u8, |acc, byte| acc | byte) != 0
}

fn zeroize_bytes(bytes: &mut [u8]) {
    for byte in bytes {
        unsafe { core::ptr::write_volatile(byte as *mut u8, 0) };
    }
    compiler_fence(Ordering::SeqCst);
}

static GUEST_CODEX_AUTH_PROJECTION_V1: Mutex<GuestCodexAuthProjectionStateV1> =
    Mutex::new(GuestCodexAuthProjectionStateV1::new());

#[allow(dead_code)]
pub(crate) fn guest_codex_auth_projection_arm_v1(
    expected: GuestCodexAuthProjectionExpectedBindingsV1,
) -> Result<(), GuestCodexAuthCommandGateErrorV1> {
    let mut state = GUEST_CODEX_AUTH_PROJECTION_V1.lock();
    let result = state.arm(expected, &mut SystemProjectionIoV1);
    let emitted = state.emit_pending_transition(&mut SystemProjectionIoV1);
    if result.is_ok() && !emitted {
        Err(GuestCodexAuthCommandGateErrorV1::NotInstalled)
    } else {
        result
    }
}

pub(crate) fn guest_codex_auth_projection_reject_arm_attempt_v1() {
    let mut state = GUEST_CODEX_AUTH_PROJECTION_V1.lock();
    let _ = state.reject_arm_attempt(&mut SystemProjectionIoV1);
    let _ = state.emit_pending_transition(&mut SystemProjectionIoV1);
}

pub(crate) fn guest_codex_auth_projection_tick(now_ms: u64) {
    let mut state = GUEST_CODEX_AUTH_PROJECTION_V1.lock();
    state.tick(now_ms, &mut SystemProjectionIoV1);
}

pub(crate) fn guest_codex_auth_projection_emit_pending_v1() -> bool {
    GUEST_CODEX_AUTH_PROJECTION_V1
        .lock()
        .emit_pending_transition(&mut SystemProjectionIoV1)
}

#[allow(dead_code)]
pub(crate) fn guest_codex_auth_projection_observation_v1() -> GuestCodexAuthProjectionObservationV1
{
    GUEST_CODEX_AUTH_PROJECTION_V1.lock().observation()
}

#[allow(dead_code)]
pub(crate) fn guest_codex_auth_projection_evidence_v1() -> Option<GuestCodexAuthProjectionEvidenceV1>
{
    GUEST_CODEX_AUTH_PROJECTION_V1.lock().evidence()
}

#[allow(dead_code)]
pub(crate) fn guest_codex_auth_projection_is_armed_v1() -> bool {
    GUEST_CODEX_AUTH_PROJECTION_V1.lock().is_armed()
}

#[allow(dead_code)]
pub(crate) fn guest_codex_auth_projection_spawn_permit_v1(
    context: GuestCodexAuthConsumerPermitContextV1,
) -> Option<LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1> {
    GUEST_CODEX_AUTH_PROJECTION_V1.lock().spawn_permit(context)
}

#[allow(dead_code)]
pub(crate) fn guest_codex_auth_projection_note_consumer_bound_v1(
    consumer_pid: u32,
) -> Result<(), GuestCodexAuthCommandGateErrorV1> {
    GUEST_CODEX_AUTH_PROJECTION_V1
        .lock()
        .note_consumer_bound(consumer_pid)
}

#[allow(dead_code)]
pub(crate) fn guest_codex_auth_projection_release_consumer_v1(
    consumer_pid: u32,
) -> Result<(), GuestCodexAuthCommandGateErrorV1> {
    GUEST_CODEX_AUTH_PROJECTION_V1
        .lock()
        .release_consumer(consumer_pid, &mut SystemProjectionIoV1)
}

#[allow(dead_code)]
pub(crate) fn guest_codex_auth_projection_authorize_turn_one_v1(
    gate: GuestCodexAuthTurnOneGateV1,
) -> Result<(), GuestCodexAuthCommandGateErrorV1> {
    let mut state = GUEST_CODEX_AUTH_PROJECTION_V1.lock();
    let result = state.authorize_turn_one(gate, &mut SystemProjectionIoV1);
    let emitted = state.emit_pending_transition(&mut SystemProjectionIoV1);
    if result.is_ok() && !emitted {
        Err(GuestCodexAuthCommandGateErrorV1::NotInstalled)
    } else {
        result
    }
}

#[allow(dead_code)]
pub(crate) fn guest_codex_auth_projection_invalidate_command_gate_v1(
    reason: GuestCodexAuthCommandGateInvalidationV1,
) -> Result<(), GuestCodexAuthCommandGateErrorV1> {
    let mut state = GUEST_CODEX_AUTH_PROJECTION_V1.lock();
    let result = state.invalidate_command_gate(reason, &mut SystemProjectionIoV1);
    let emitted = state.emit_pending_transition(&mut SystemProjectionIoV1);
    if result.is_ok() && !emitted {
        Err(GuestCodexAuthCommandGateErrorV1::RevokeFailed)
    } else {
        result
    }
}

#[allow(dead_code)]
pub(crate) fn guest_codex_auth_projection_authorize_turn_two_v1(
    gate: GuestCodexAuthTurnTwoGateV1,
) -> Result<(), GuestCodexAuthCommandGateErrorV1> {
    let mut state = GUEST_CODEX_AUTH_PROJECTION_V1.lock();
    let result = state.authorize_turn_two(gate, &mut SystemProjectionIoV1);
    let emitted = state.emit_pending_transition(&mut SystemProjectionIoV1);
    if result.is_ok() && !emitted {
        Err(GuestCodexAuthCommandGateErrorV1::NotInstalled)
    } else {
        result
    }
}

#[allow(dead_code)]
pub(crate) fn guest_codex_auth_projection_revoke_after_terminal_v1(
    gate: GuestCodexAuthTerminalGateV1,
) -> Result<(), GuestCodexAuthCommandGateErrorV1> {
    let mut state = GUEST_CODEX_AUTH_PROJECTION_V1.lock();
    let result = state.revoke_after_terminal(gate, &mut SystemProjectionIoV1);
    let emitted = state.emit_pending_transition(&mut SystemProjectionIoV1);
    if result.is_ok() && !emitted {
        Err(GuestCodexAuthCommandGateErrorV1::RevokeFailed)
    } else {
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::guest_codex_auth::{
        GUEST_CODEX_AUTH_FRAME_PAYLOAD_MAX_V1, guest_codex_auth_frame_hmac_v1,
        guest_codex_auth_payload_commitment_v1,
    };
    use alloc::vec;

    struct FakeProjectionIoV1 {
        features: bool,
        input: Vec<u8>,
        input_offset: usize,
        lease_held: bool,
        published: Option<Vec<u8>>,
        published_lease_deadline_tick: Option<u64>,
        revoked: bool,
        revoke_attempts: u8,
        publish_fails: bool,
        revoke_fails: bool,
        revoke_outcome: LinuxCompatEphemeralPrivateFileOperationOutcomeV1,
    }

    impl FakeProjectionIoV1 {
        fn new(input: Vec<u8>) -> Self {
            Self {
                features: true,
                input,
                input_offset: 0,
                lease_held: false,
                published: None,
                published_lease_deadline_tick: None,
                revoked: false,
                revoke_attempts: 0,
                publish_fails: false,
                revoke_fails: false,
                revoke_outcome: LinuxCompatEphemeralPrivateFileOperationOutcomeV1::Applied,
            }
        }
    }

    impl GuestCodexAuthProjectionIoV1 for FakeProjectionIoV1 {
        fn features_available(&mut self) -> bool {
            self.features
        }

        fn acquire_uart_rx_lease(&mut self) -> Result<u32, ProjectionIoErrorV1> {
            if self.lease_held {
                Err(ProjectionIoErrorV1::WouldBlock)
            } else {
                self.lease_held = true;
                Ok(7)
            }
        }

        fn read_uart_rx_lease(
            &mut self,
            token: u32,
            output: &mut [u8],
        ) -> Result<usize, ProjectionIoErrorV1> {
            if !self.lease_held || token != 7 {
                return Err(ProjectionIoErrorV1::Failed);
            }
            if self.input_offset == self.input.len() {
                return Err(ProjectionIoErrorV1::WouldBlock);
            }
            let count = output.len().min(self.input.len() - self.input_offset);
            output[..count]
                .copy_from_slice(&self.input[self.input_offset..self.input_offset + count]);
            zeroize_bytes(&mut self.input[self.input_offset..self.input_offset + count]);
            self.input_offset += count;
            Ok(count)
        }

        fn release_uart_rx_lease(&mut self, token: u32) -> Result<(), ProjectionIoErrorV1> {
            if !self.lease_held || token != 7 {
                return Err(ProjectionIoErrorV1::Failed);
            }
            self.lease_held = false;
            Ok(())
        }

        fn publish_auth(
            &mut self,
            payload: &[u8],
            lease_deadline_tick: u64,
            owner_root: LinuxCompatEphemeralPrivateFileOwnerRootV1,
        ) -> Result<LinuxCompatEphemeralPrivateFileOwnerAuthorityV1, ProjectionIoErrorV1> {
            if self.publish_fails {
                return Err(ProjectionIoErrorV1::Failed);
            }
            if lease_deadline_tick == 0 {
                return Err(ProjectionIoErrorV1::Failed);
            }
            self.published = Some(payload.to_vec());
            self.published_lease_deadline_tick = Some(lease_deadline_tick);
            owner_root
                .bind_generation(11)
                .map_err(|_| ProjectionIoErrorV1::Failed)
        }

        fn unbind_auth_consumer(
            &mut self,
            authority: &LinuxCompatEphemeralPrivateFileOwnerAuthorityV1,
            consumer_pid: u32,
            epoch: u64,
            binding_context: [u8; 32],
        ) -> Result<LinuxCompatEphemeralPrivateFileOperationOutcomeV1, ProjectionIoErrorV1>
        {
            if authority.generation() != 11
                || !abi::proc::exact_pid_identity_is_valid_v1(consumer_pid)
                || epoch == 0
                || binding_context == [0; 32]
            {
                return Err(ProjectionIoErrorV1::Failed);
            }
            Ok(LinuxCompatEphemeralPrivateFileOperationOutcomeV1::Applied)
        }

        fn revoke_auth(
            &mut self,
            authority: &LinuxCompatEphemeralPrivateFileOwnerAuthorityV1,
        ) -> Result<LinuxCompatEphemeralPrivateFileOperationOutcomeV1, ProjectionIoErrorV1>
        {
            self.revoke_attempts = self.revoke_attempts.saturating_add(1);
            if authority.generation() != 11 || self.revoke_fails {
                return Err(ProjectionIoErrorV1::Failed);
            }
            if let Some(payload) = self.published.as_mut() {
                zeroize_bytes(payload.as_mut_slice());
                payload.clear();
            }
            self.published = None;
            self.revoked = true;
            Ok(self.revoke_outcome)
        }
    }

    fn bindings() -> GuestCodexAuthFrameBindingsV1 {
        GuestCodexAuthFrameBindingsV1 {
            run_id: [1; 16],
            source_generation: [2; 32],
            challenge: [3; 32],
            task_id: [4; 16],
            turn_one_nonce: [5; 16],
            qemu_start_digest: [6; 32],
            endpoint_digest: [7; 32],
            projection_id: [8; 16],
            auth_metadata_digest: [9; 32],
        }
    }

    fn permit_context(turn: u8, request_nonce: [u8; 16]) -> GuestCodexAuthConsumerPermitContextV1 {
        GuestCodexAuthConsumerPermitContextV1 {
            run_id: [1; 16],
            task_id: [4; 16],
            request_nonce,
            turn,
        }
    }

    fn expected_bindings() -> GuestCodexAuthProjectionExpectedBindingsV1 {
        let bindings = bindings();
        GuestCodexAuthProjectionExpectedBindingsV1 {
            run_id: bindings.run_id,
            source_generation: bindings.source_generation,
            challenge: bindings.challenge,
            task_id: bindings.task_id,
            turn_one_nonce: bindings.turn_one_nonce,
            qemu_start_digest: bindings.qemu_start_digest,
            endpoint_digest: bindings.endpoint_digest,
            projection_id: bindings.projection_id,
            auth_metadata_digest: bindings.auth_metadata_digest,
        }
    }

    fn frame(payload: &[u8]) -> Vec<u8> {
        let key = [0xa5; 32];
        let commitment = guest_codex_auth_payload_commitment_v1(payload);
        let mut header = [0u8; GUEST_CODEX_AUTH_FRAME_HEADER_LEN_V1];
        abi::guest_codex_auth::encode_guest_codex_auth_frame_header_v1(
            &mut header,
            &bindings(),
            payload.len(),
            &commitment,
            &key,
            &[1; 32],
        )
        .unwrap();
        let hmac = guest_codex_auth_frame_hmac_v1(&header, payload, &key).unwrap();
        abi::guest_codex_auth::encode_guest_codex_auth_frame_header_v1(
            &mut header,
            &bindings(),
            payload.len(),
            &commitment,
            &key,
            &hmac,
        )
        .unwrap();
        let mut output = header.to_vec();
        output.extend_from_slice(payload);
        output
    }

    fn drive_to_terminal(state: &mut GuestCodexAuthProjectionStateV1, io: &mut FakeProjectionIoV1) {
        state.arm(expected_bindings(), io).unwrap();
        for now_ms in 1..32 {
            state.tick(now_ms, io);
            if state.phase != GuestCodexAuthProjectionPhaseV1::Ready
                && state.phase != GuestCodexAuthProjectionPhaseV1::Waiting
            {
                break;
            }
        }
    }

    fn finish_error(receiver: &mut GuestCodexAuthFrameReceiverV1) -> FrameReceiveErrorV1 {
        match receiver.finish() {
            Ok(_) => panic!("frame unexpectedly completed"),
            Err(error) => error,
        }
    }

    #[test]
    fn transition_evidence_is_exact_once_and_emit_failure_revokes_auth() {
        let mut io = FakeProjectionIoV1::new(frame(b"{}"));
        let mut state = GuestCodexAuthProjectionStateV1::new();
        state.arm(expected_bindings(), &mut io).unwrap();
        state.tick(1, &mut io);

        let mut ready_emits = 0u32;
        assert!(state.emit_pending_transition_with(&mut io, |payload| {
            ready_emits += 1;
            assert_eq!(payload.phase, GuestCodexAuthProjectionPhaseV1::Ready as u16);
            assert_eq!(payload.reason, 0);
            assert_eq!(payload.transition_sequence, 1);
            true
        }));
        assert!(state.emit_pending_transition_with(&mut io, |_| {
            ready_emits += 1;
            true
        }));
        assert_eq!(ready_emits, 1);

        for now_ms in 2..8 {
            state.tick(now_ms, &mut io);
            if state.phase == GuestCodexAuthProjectionPhaseV1::Installed {
                break;
            }
        }
        assert_eq!(state.phase, GuestCodexAuthProjectionPhaseV1::Installed);
        assert!(io.published.is_some());
        assert!(io.published_lease_deadline_tick.is_some());
        let mut installed_emit_attempts = 0u32;
        assert!(!state.emit_pending_transition_with(&mut io, |_| {
            installed_emit_attempts += 1;
            false
        }));
        assert_eq!(installed_emit_attempts, 1);
        assert_eq!(state.phase, GuestCodexAuthProjectionPhaseV1::Invalidated);
        assert_eq!(
            state.invalidation,
            Some(GuestCodexAuthProjectionInvalidationV1::EvidenceEmitFailed)
        );
        assert!(io.revoked);
        assert!(io.published.is_none());
    }

    #[test]
    fn invalidated_transition_emits_typed_reason_after_ready() {
        let mut io = FakeProjectionIoV1::new(Vec::new());
        let mut state = GuestCodexAuthProjectionStateV1::new();
        state.arm(expected_bindings(), &mut io).unwrap();
        state.tick(1, &mut io);
        assert!(state.emit_pending_transition_with(&mut io, |_| true));
        state.tick(1 + GUEST_CODEX_AUTH_RECEIVE_TIMEOUT_MS_V1, &mut io);
        let mut observed = None;
        assert!(state.emit_pending_transition_with(&mut io, |payload| {
            observed = Some((payload.phase, payload.reason, payload.transition_sequence));
            true
        }));
        assert_eq!(
            observed,
            Some((
                GuestCodexAuthProjectionPhaseV1::Invalidated as u16,
                GuestCodexAuthProjectionInvalidationV1::ReceiveTimedOut as u16,
                2,
            ))
        );
    }

    #[test]
    fn revoke_failure_retains_exact_generation_for_bounded_retry() {
        let mut io = FakeProjectionIoV1::new(frame(b"{}"));
        let mut state = GuestCodexAuthProjectionStateV1::new();
        drive_to_terminal(&mut state, &mut io);
        state
            .authorize_turn_one(
                GuestCodexAuthTurnOneGateV1 {
                    run_id: [1; 16],
                    source_generation: [2; 32],
                    challenge: [3; 32],
                    task_id: [4; 16],
                    request_nonce: [5; 16],
                },
                &mut io,
            )
            .unwrap();
        let gate = GuestCodexAuthTerminalGateV1 {
            run_id: [1; 16],
            task_id: [4; 16],
            request_nonce: [5; 16],
        };
        io.revoke_fails = true;
        assert_eq!(
            state.revoke_after_terminal(gate, &mut io),
            Err(GuestCodexAuthCommandGateErrorV1::RevokeFailed)
        );
        assert_eq!(state.phase, GuestCodexAuthProjectionPhaseV1::Invalidated);
        assert_eq!(
            state.invalidation,
            Some(GuestCodexAuthProjectionInvalidationV1::RevokeFailed)
        );
        assert!(io.published.is_some());
        assert_eq!(state.transition_sequence, 3);
        assert_eq!(io.revoke_attempts, 1);
        io.revoke_fails = false;
        state.tick(100, &mut io);
        assert_eq!(state.phase, GuestCodexAuthProjectionPhaseV1::Revoked);
        assert_eq!(state.transition_sequence, 4);
        assert_eq!(io.revoke_attempts, 2);
        assert!(io.revoked);
        assert!(io.published.is_none());
    }

    #[test]
    fn namespace_poison_after_revoke_is_terminal_invalidated_without_retry() {
        let mut io = FakeProjectionIoV1::new(frame(b"{}"));
        let mut state = GuestCodexAuthProjectionStateV1::new();
        drive_to_terminal(&mut state, &mut io);
        state
            .authorize_turn_one(
                GuestCodexAuthTurnOneGateV1 {
                    run_id: [1; 16],
                    source_generation: [2; 32],
                    challenge: [3; 32],
                    task_id: [4; 16],
                    request_nonce: [5; 16],
                },
                &mut io,
            )
            .unwrap();
        io.revoke_outcome =
            LinuxCompatEphemeralPrivateFileOperationOutcomeV1::TerminalNamespacePoisoned;
        assert_eq!(
            state.revoke_after_terminal(
                GuestCodexAuthTerminalGateV1 {
                    run_id: [1; 16],
                    task_id: [4; 16],
                    request_nonce: [5; 16],
                },
                &mut io,
            ),
            Err(GuestCodexAuthCommandGateErrorV1::RevokeNamespacePoisoned)
        );
        assert_eq!(state.phase, GuestCodexAuthProjectionPhaseV1::Invalidated);
        assert_eq!(
            state.invalidation,
            Some(GuestCodexAuthProjectionInvalidationV1::RevokeNamespacePoisoned)
        );
        assert!(state.installed.is_none());
        assert!(state.pending_revoke.is_none());
        assert!(io.published.is_none());
        assert_eq!(io.revoke_attempts, 1);
        state.tick(100, &mut io);
        assert_eq!(io.revoke_attempts, 1);
        assert_eq!(state.phase, GuestCodexAuthProjectionPhaseV1::Invalidated);
        assert_eq!(state.revoked_count, 0);
    }

    #[test]
    fn exact_generation_terminal_outcomes_are_typed() {
        for outcome in [
            LinuxCompatEphemeralPrivateFileOperationOutcomeV1::Applied,
            LinuxCompatEphemeralPrivateFileOperationOutcomeV1::AlreadyTerminal,
            LinuxCompatEphemeralPrivateFileOperationOutcomeV1::TerminalNamespacePoisoned,
        ] {
            assert_eq!(
                LinuxCompatEphemeralPrivateFileOperationOutcomeV1::from_syscall_result(
                    outcome as isize,
                ),
                Some(outcome),
            );
        }
        assert_eq!(
            LinuxCompatEphemeralPrivateFileOperationOutcomeV1::from_syscall_result(
                -abi::errno::ESTALE,
            ),
            None,
        );
    }

    #[test]
    fn continuation_timeout_revokes_exact_auth_and_is_typed_invalidated() {
        let mut io = FakeProjectionIoV1::new(frame(b"{}"));
        let mut state = GuestCodexAuthProjectionStateV1::new();
        drive_to_terminal(&mut state, &mut io);
        state
            .authorize_turn_one(
                GuestCodexAuthTurnOneGateV1 {
                    run_id: [1; 16],
                    source_generation: [2; 32],
                    challenge: [3; 32],
                    task_id: [4; 16],
                    request_nonce: [5; 16],
                },
                &mut io,
            )
            .unwrap();
        state
            .invalidate_command_gate(
                GuestCodexAuthCommandGateInvalidationV1::ContinuationTimedOut,
                &mut io,
            )
            .unwrap();
        assert_eq!(state.phase, GuestCodexAuthProjectionPhaseV1::Invalidated);
        assert_eq!(
            state.invalidation,
            Some(GuestCodexAuthProjectionInvalidationV1::ContinuationTimedOut)
        );
        assert_eq!(state.transition_sequence, 3);
        assert_eq!(io.revoke_attempts, 1);
        assert!(io.revoked);
        assert!(io.published.is_none());
    }

    #[test]
    fn custody_lease_expiry_is_terminal_invalidated_even_after_kernel_scrub() {
        let mut io = FakeProjectionIoV1::new(frame(b"{}"));
        let mut state = GuestCodexAuthProjectionStateV1::new();
        drive_to_terminal(&mut state, &mut io);
        let deadline = state
            .installed
            .as_ref()
            .expect("installed")
            .lease_deadline_tick;
        io.revoke_outcome = LinuxCompatEphemeralPrivateFileOperationOutcomeV1::AlreadyTerminal;

        state.tick(deadline, &mut io);

        assert_eq!(state.phase, GuestCodexAuthProjectionPhaseV1::Invalidated);
        assert_eq!(
            state.invalidation,
            Some(GuestCodexAuthProjectionInvalidationV1::ContinuationTimedOut)
        );
        assert!(state.installed.is_none());
        assert_eq!(state.revoked_count, 0);
        assert_eq!(io.revoke_attempts, 1);
        assert!(io.revoked);
    }

    #[test]
    fn revoke_retry_is_bounded_and_does_not_emit_duplicate_invalidated_transitions() {
        let mut io = FakeProjectionIoV1::new(frame(b"{}"));
        let mut state = GuestCodexAuthProjectionStateV1::new();
        drive_to_terminal(&mut state, &mut io);
        state
            .authorize_turn_one(
                GuestCodexAuthTurnOneGateV1 {
                    run_id: [1; 16],
                    source_generation: [2; 32],
                    challenge: [3; 32],
                    task_id: [4; 16],
                    request_nonce: [5; 16],
                },
                &mut io,
            )
            .unwrap();
        io.revoke_fails = true;
        assert_eq!(
            state.revoke_after_terminal(
                GuestCodexAuthTerminalGateV1 {
                    run_id: [1; 16],
                    task_id: [4; 16],
                    request_nonce: [5; 16],
                },
                &mut io,
            ),
            Err(GuestCodexAuthCommandGateErrorV1::RevokeFailed)
        );
        for now_ms in 100..110 {
            state.tick(now_ms, &mut io);
        }
        assert_eq!(
            io.revoke_attempts,
            1 + GUEST_CODEX_AUTH_REVOKE_RETRY_LIMIT_V1
        );
        assert_eq!(state.phase, GuestCodexAuthProjectionPhaseV1::Invalidated);
        assert_eq!(state.transition_sequence, 3);
        assert!(io.published.is_some());
    }

    #[test]
    fn spawn_permit_is_owned_context_bound_and_only_one_may_be_outstanding() {
        let mut io = FakeProjectionIoV1::new(frame(b"{}"));
        let mut state = GuestCodexAuthProjectionStateV1::new();
        drive_to_terminal(&mut state, &mut io);
        assert!(state.spawn_permit(permit_context(1, [6; 16])).is_none());
        let handoff = state
            .spawn_permit(permit_context(1, [5; 16]))
            .expect("first owned permit");
        assert!(core::mem::needs_drop::<
            LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1,
        >());
        assert!(handoff.is_valid());
        assert!(state.spawn_permit(permit_context(1, [5; 16])).is_none());
        state
            .note_consumer_bound(0x0001_0040)
            .expect("exact handoff is bound once");
        assert!(state.spawn_permit(permit_context(1, [5; 16])).is_none());
        drop(handoff);
    }

    #[test]
    fn frame_positive_installs_and_exact_gates_revoke() {
        let payload = &[0x5au8; 257];
        let mut io = FakeProjectionIoV1::new(frame(payload));
        let mut state = GuestCodexAuthProjectionStateV1::new();
        drive_to_terminal(&mut state, &mut io);
        assert_eq!(state.phase, GuestCodexAuthProjectionPhaseV1::Installed);
        let evidence = state.evidence().expect("installed evidence");
        assert_eq!(evidence.phase, GuestCodexAuthProjectionPhaseV1::Installed);
        assert_eq!(evidence.invalidation, None);
        assert!(evidence.expected == expected_bindings());
        assert_eq!(
            evidence.canonical_binding_digest,
            guest_codex_auth_projection_binding_digest_v1(&bindings())
        );
        assert!(
            io.published
                .as_deref()
                .is_some_and(|published| published == &payload[..])
        );
        state
            .authorize_turn_one(
                GuestCodexAuthTurnOneGateV1 {
                    run_id: [1; 16],
                    source_generation: [2; 32],
                    challenge: [3; 32],
                    task_id: [4; 16],
                    request_nonce: [5; 16],
                },
                &mut io,
            )
            .unwrap();
        state
            .authorize_turn_two(
                GuestCodexAuthTurnTwoGateV1 {
                    run_id: [1; 16],
                    task_id: [4; 16],
                    request_nonce: [10; 16],
                },
                &mut io,
            )
            .unwrap();
        state
            .revoke_after_terminal(
                GuestCodexAuthTerminalGateV1 {
                    run_id: [1; 16],
                    task_id: [4; 16],
                    request_nonce: [10; 16],
                },
                &mut io,
            )
            .unwrap();
        assert_eq!(state.phase, GuestCodexAuthProjectionPhaseV1::Revoked);
        assert!(state.is_armed());
        assert!(io.revoked);
        assert!(io.published.is_none());
        let evidence = state.evidence().expect("revoked evidence");
        assert_eq!(evidence.phase, GuestCodexAuthProjectionPhaseV1::Revoked);
        assert_eq!(evidence.invalidation, None);
        assert!(evidence.expected == expected_bindings());
    }

    #[test]
    fn ready_observation_precedes_secret_receive_and_exposes_only_nonsecret_evidence() {
        let mut io = FakeProjectionIoV1::new(frame(b"{}"));
        let mut state = GuestCodexAuthProjectionStateV1::new();
        state.arm(expected_bindings(), &mut io).unwrap();
        state.tick(1, &mut io);
        assert_eq!(state.phase, GuestCodexAuthProjectionPhaseV1::Ready);
        assert_eq!(io.input_offset, 0);
        let evidence = state.evidence().expect("ready evidence");
        assert_eq!(evidence.phase, GuestCodexAuthProjectionPhaseV1::Ready);
        assert_eq!(evidence.invalidation, None);
        assert!(evidence.expected == expected_bindings());
        assert_eq!(
            evidence.canonical_binding_digest,
            guest_codex_auth_projection_binding_digest_v1(&bindings())
        );
    }

    #[test]
    fn command_before_install_invalidates_waiting_and_ready_projection() {
        let turn_one = GuestCodexAuthTurnOneGateV1 {
            run_id: [1; 16],
            source_generation: [2; 32],
            challenge: [3; 32],
            task_id: [4; 16],
            request_nonce: [5; 16],
        };
        let mut waiting_io = FakeProjectionIoV1::new(frame(b"{}"));
        let mut waiting = GuestCodexAuthProjectionStateV1::new();
        waiting.arm(expected_bindings(), &mut waiting_io).unwrap();
        assert_eq!(
            waiting.authorize_turn_one(turn_one, &mut waiting_io),
            Err(GuestCodexAuthCommandGateErrorV1::NotInstalled)
        );
        assert_eq!(waiting.phase, GuestCodexAuthProjectionPhaseV1::Invalidated);
        assert_eq!(
            waiting.invalidation,
            Some(GuestCodexAuthProjectionInvalidationV1::CommandGateUnavailable)
        );
        assert!(!waiting_io.lease_held);

        let mut ready_io = FakeProjectionIoV1::new(frame(b"{}"));
        let mut ready = GuestCodexAuthProjectionStateV1::new();
        ready.arm(expected_bindings(), &mut ready_io).unwrap();
        ready.tick(1, &mut ready_io);
        assert_eq!(ready.phase, GuestCodexAuthProjectionPhaseV1::Ready);
        assert!(ready_io.lease_held);
        assert_eq!(
            ready.authorize_turn_two(
                GuestCodexAuthTurnTwoGateV1 {
                    run_id: [1; 16],
                    task_id: [4; 16],
                    request_nonce: [10; 16],
                },
                &mut ready_io,
            ),
            Err(GuestCodexAuthCommandGateErrorV1::NotInstalled)
        );
        assert_eq!(ready.phase, GuestCodexAuthProjectionPhaseV1::Invalidated);
        assert_eq!(
            ready.invalidation,
            Some(GuestCodexAuthProjectionInvalidationV1::CommandGateUnavailable)
        );
        assert!(!ready_io.lease_held);
        let evidence = ready.evidence().expect("ready race invalidation evidence");
        assert_eq!(evidence.phase, GuestCodexAuthProjectionPhaseV1::Invalidated);
        assert_eq!(
            evidence.invalidation,
            Some(GuestCodexAuthProjectionInvalidationV1::CommandGateUnavailable)
        );
    }

    #[test]
    fn installed_command_gate_failure_revokes_and_emits_invalidated_not_revoked() {
        let mut io = FakeProjectionIoV1::new(frame(b"{}"));
        let mut state = GuestCodexAuthProjectionStateV1::new();
        state.arm(expected_bindings(), &mut io).unwrap();
        state.tick(1, &mut io);
        assert!(state.emit_pending_transition_with(&mut io, |_| true));
        for now_ms in 2..8 {
            state.tick(now_ms, &mut io);
            if state.phase == GuestCodexAuthProjectionPhaseV1::Installed {
                break;
            }
        }
        assert_eq!(state.phase, GuestCodexAuthProjectionPhaseV1::Installed);
        assert!(state.emit_pending_transition_with(&mut io, |_| true));
        assert!(io.published.is_some());

        state
            .invalidate_command_gate(
                GuestCodexAuthCommandGateInvalidationV1::Unavailable,
                &mut io,
            )
            .unwrap();
        assert_eq!(state.phase, GuestCodexAuthProjectionPhaseV1::Invalidated);
        assert_eq!(
            state.invalidation,
            Some(GuestCodexAuthProjectionInvalidationV1::CommandGateUnavailable)
        );
        assert!(io.revoked);
        assert!(io.published.is_none());
        assert!(state.is_armed());
        let evidence = state
            .evidence()
            .expect("command gate invalidation evidence");
        assert_eq!(evidence.phase, GuestCodexAuthProjectionPhaseV1::Invalidated);
        assert_eq!(
            evidence.invalidation,
            Some(GuestCodexAuthProjectionInvalidationV1::CommandGateUnavailable)
        );
        let mut emitted = None;
        assert!(state.emit_pending_transition_with(&mut io, |payload| {
            emitted = Some((payload.phase, payload.reason, payload.transition_sequence));
            true
        }));
        assert_eq!(
            emitted,
            Some((
                GuestCodexAuthProjectionPhaseV1::Invalidated as u16,
                GuestCodexAuthProjectionInvalidationV1::CommandGateUnavailable as u16,
                3,
            ))
        );

        assert_eq!(
            state
                .invalidate_command_gate(GuestCodexAuthCommandGateInvalidationV1::Replay, &mut io,),
            Err(GuestCodexAuthCommandGateErrorV1::NotInstalled)
        );
    }

    #[test]
    fn receiver_rejects_truncated_trailing_and_replay() {
        let complete = frame(b"{}");
        let mut truncated = GuestCodexAuthFrameReceiverV1::new();
        assert!(!truncated.ingest(&complete[..complete.len() - 1]).unwrap());
        assert_eq!(finish_error(&mut truncated), FrameReceiveErrorV1::Truncated);

        let mut trailing = GuestCodexAuthFrameReceiverV1::new();
        let mut extra = complete.clone();
        extra.push(0);
        assert_eq!(
            trailing.ingest(&extra).unwrap_err(),
            FrameReceiveErrorV1::TrailingBytes
        );

        let mut replay = GuestCodexAuthFrameReceiverV1::new();
        assert!(replay.ingest(&complete).unwrap());
        assert_eq!(
            replay.ingest(&complete).unwrap_err(),
            FrameReceiveErrorV1::Replay
        );
    }

    #[test]
    fn state_rejects_replay_split_at_uart_read_boundary_before_publish() {
        let payload =
            vec![0x5a; GUEST_CODEX_AUTH_READ_SLICE_V1 - GUEST_CODEX_AUTH_FRAME_HEADER_LEN_V1];
        let mut input = frame(&payload);
        assert_eq!(input.len(), GUEST_CODEX_AUTH_READ_SLICE_V1);
        input.extend_from_slice(&frame(b"{}"));
        let mut io = FakeProjectionIoV1::new(input);
        let mut state = GuestCodexAuthProjectionStateV1::new();
        state.arm(expected_bindings(), &mut io).unwrap();
        state.tick(1, &mut io);
        state.tick(2, &mut io);
        assert_eq!(state.phase, GuestCodexAuthProjectionPhaseV1::Ready);
        assert!(io.published.is_none());
        state.tick(3, &mut io);
        assert_eq!(state.phase, GuestCodexAuthProjectionPhaseV1::Invalidated);
        assert_eq!(
            state.invalidation,
            Some(GuestCodexAuthProjectionInvalidationV1::FrameReplay)
        );
        assert!(io.published.is_none());
    }

    #[test]
    fn receiver_rejects_version_reserved_sequence_oversize_and_bad_mac() {
        for (offset, bytes, expected) in [
            (
                8usize,
                2u16.to_le_bytes().to_vec(),
                FrameReceiveErrorV1::Malformed,
            ),
            (
                12usize,
                1u32.to_le_bytes().to_vec(),
                FrameReceiveErrorV1::Malformed,
            ),
            (
                16usize,
                2u64.to_le_bytes().to_vec(),
                FrameReceiveErrorV1::Malformed,
            ),
            (
                24usize,
                ((GUEST_CODEX_AUTH_FRAME_PAYLOAD_MAX_V1 + 1) as u32)
                    .to_le_bytes()
                    .to_vec(),
                FrameReceiveErrorV1::Oversized,
            ),
        ] {
            let mut candidate = frame(b"{}");
            candidate[offset..offset + bytes.len()].copy_from_slice(&bytes);
            let mut receiver = GuestCodexAuthFrameReceiverV1::new();
            assert_eq!(receiver.ingest(&candidate).unwrap_err(), expected);
        }

        let mut bad_mac = frame(b"{}");
        bad_mac[320] ^= 0x80;
        let mut receiver = GuestCodexAuthFrameReceiverV1::new();
        assert!(receiver.ingest(&bad_mac).unwrap());
        assert_eq!(
            finish_error(&mut receiver),
            FrameReceiveErrorV1::HmacMismatch
        );

        let mut bad_commitment = frame(b"{}");
        bad_commitment[256] ^= 0x40;
        let mut receiver = GuestCodexAuthFrameReceiverV1::new();
        assert!(receiver.ingest(&bad_commitment).unwrap());
        assert_eq!(
            finish_error(&mut receiver),
            FrameReceiveErrorV1::CommitmentMismatch
        );
    }

    #[test]
    fn state_timeout_gate_mismatch_and_publish_failure_fail_closed() {
        let mut timeout_io = FakeProjectionIoV1::new(Vec::new());
        let mut timeout = GuestCodexAuthProjectionStateV1::new();
        timeout.arm(expected_bindings(), &mut timeout_io).unwrap();
        timeout.tick(1, &mut timeout_io);
        timeout.tick(1 + GUEST_CODEX_AUTH_RECEIVE_TIMEOUT_MS_V1, &mut timeout_io);
        assert_eq!(timeout.phase, GuestCodexAuthProjectionPhaseV1::Invalidated);
        assert_eq!(
            timeout.invalidation,
            Some(GuestCodexAuthProjectionInvalidationV1::ReceiveTimedOut)
        );
        let timeout_evidence = timeout.evidence().expect("timeout evidence");
        assert_eq!(
            timeout_evidence.invalidation,
            Some(GuestCodexAuthProjectionInvalidationV1::ReceiveTimedOut)
        );
        assert!(timeout_evidence.expected == expected_bindings());

        let mut mismatch_io = FakeProjectionIoV1::new(frame(b"{}"));
        let mut mismatch = GuestCodexAuthProjectionStateV1::new();
        drive_to_terminal(&mut mismatch, &mut mismatch_io);
        assert_eq!(
            mismatch.authorize_turn_one(
                GuestCodexAuthTurnOneGateV1 {
                    run_id: [99; 16],
                    source_generation: [2; 32],
                    challenge: [3; 32],
                    task_id: [4; 16],
                    request_nonce: [5; 16],
                },
                &mut mismatch_io,
            ),
            Err(GuestCodexAuthCommandGateErrorV1::Mismatch)
        );
        assert_eq!(mismatch.phase, GuestCodexAuthProjectionPhaseV1::Invalidated);
        assert!(mismatch_io.revoked);

        let mut publish_io = FakeProjectionIoV1::new(frame(b"{}"));
        publish_io.publish_fails = true;
        let mut publish = GuestCodexAuthProjectionStateV1::new();
        drive_to_terminal(&mut publish, &mut publish_io);
        assert_eq!(publish.phase, GuestCodexAuthProjectionPhaseV1::Invalidated);
        assert_eq!(
            publish.invalidation,
            Some(GuestCodexAuthProjectionInvalidationV1::PublishFailed)
        );

        let mut binding_io = FakeProjectionIoV1::new(frame(b"{}"));
        let mut binding_mismatch = GuestCodexAuthProjectionStateV1::new();
        let mut wrong_expected = expected_bindings();
        wrong_expected.endpoint_digest = [0xee; 32];
        binding_mismatch
            .arm(wrong_expected, &mut binding_io)
            .unwrap();
        for now_ms in 1..4 {
            binding_mismatch.tick(now_ms, &mut binding_io);
        }
        assert_eq!(
            binding_mismatch.invalidation,
            Some(GuestCodexAuthProjectionInvalidationV1::FrameBindingMismatch)
        );
        assert!(!binding_io.lease_held);
        assert!(binding_io.published.is_none());
    }

    #[test]
    fn volatile_zeroization_and_duplicate_arm_are_observable_without_secrets() {
        let mut secret = vec![0xa5; 64];
        zeroize_bytes(&mut secret);
        assert!(secret.iter().all(|byte| *byte == 0));

        let mut state = GuestCodexAuthProjectionStateV1::new();
        let mut io = FakeProjectionIoV1::new(Vec::new());
        assert!(!state.is_armed());
        state.arm(expected_bindings(), &mut io).unwrap();
        assert!(state.is_armed());
        assert_eq!(
            state.arm(expected_bindings(), &mut io),
            Err(GuestCodexAuthCommandGateErrorV1::Replay)
        );
        assert!(state.is_armed());
        let observation = state.observation();
        assert_eq!(
            observation.phase,
            GuestCodexAuthProjectionPhaseV1::Invalidated
        );
        assert_eq!(observation.invalidated_count, 1);
        let evidence = state.evidence().expect("duplicate arm evidence");
        assert_eq!(evidence.phase, GuestCodexAuthProjectionPhaseV1::Invalidated);
        assert_eq!(
            evidence.invalidation,
            Some(GuestCodexAuthProjectionInvalidationV1::FrameReplay)
        );
        assert!(evidence.expected == expected_bindings());
    }

    #[test]
    fn malformed_arm_attempt_is_sticky_and_cannot_become_legacy_unarmed() {
        let mut state = GuestCodexAuthProjectionStateV1::new();
        let mut io = FakeProjectionIoV1::new(Vec::new());

        assert!(!state.is_armed());
        assert_eq!(
            state.reject_arm_attempt(&mut io),
            Err(GuestCodexAuthCommandGateErrorV1::Mismatch)
        );
        assert!(state.is_armed());
        assert_eq!(state.phase, GuestCodexAuthProjectionPhaseV1::Invalidated);
        assert_eq!(
            state.invalidation,
            Some(GuestCodexAuthProjectionInvalidationV1::CommandGateMismatch)
        );
        assert!(state.evidence().is_none());
        assert_eq!(
            state.arm(expected_bindings(), &mut io),
            Err(GuestCodexAuthCommandGateErrorV1::Replay)
        );
        assert!(state.is_armed());
    }
}
