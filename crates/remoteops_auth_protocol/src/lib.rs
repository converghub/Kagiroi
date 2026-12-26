#![no_std]
#![forbid(unsafe_code)]
//! Canonical authenticated RemoteOps control-plane wire mechanism.
//!
//! This crate owns exact binary framing, mutually authenticated session
//! binding, domain-separated HMAC-SHA256, bounded replay/custody state, and
//! fail-closed invalidation. Endpoint selection, authorization policy,
//! DiagnosticsOS dispatch, retry, product truth, acceptance, and release
//! policy remain outside this crate.

extern crate alloc;

use alloc::collections::VecDeque;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::Cell;
use core::fmt;

use hmac::{Hmac, Mac as _};
use sha2::{Digest as _, Sha256};
use subtle::ConstantTimeEq as _;
use zeroize::Zeroize as _;

type HmacSha256 = Hmac<Sha256>;

pub const CONTRACT_ID: &str = "remoteops.authenticated_channel.v2";
pub const ACCEPTANCE_ELIGIBLE: bool = false;
pub const RELEASE_PROOF: bool = false;
pub const WIRE_VERSION_V2: u16 = 2;
pub const WIRE_FLAGS_V2: u16 = 0;
pub const MAX_IDENTIFIER_LEN: usize = 128;
pub const MAX_CONTROL_FRAME_BYTES: usize = 1024 * 1024;
pub const MAX_IN_FLIGHT_BYTES: usize = MAX_CONTROL_FRAME_BYTES * 2;
// One control transaction per exact channel keeps terminal custody singular.
pub const MAX_IN_FLIGHT_REQUESTS: usize = 1;
pub const CANONICAL_AUTHORITY_HEX_LEN: usize = 32;
const MAX_REPLAY_LEDGER_ENTRIES: usize = 64;

// This frozen V1 report is the only retained V1 public surface. Existing
// callers use it as a zero-effect diagnostic while the V2 runtime is not
// active. It is not a V1 transport, parser, descriptor, or compatibility path.
pub const REMOTEOPS_SECURITY_FLOOR_SCHEMA_V1: &str = "kagiroi.remoteops.security_floor.v1";
pub const REMOTEOPS_AUTHENTICATED_TRANSPORT_NOT_ACTIVE: &str =
    "remoteops_authenticated_transport_not_active";

const REMOTEOPS_SECURITY_FLOOR_REPORT_V1_JSON: &[u8] = br#"{"schema":"kagiroi.remoteops.security_floor.v1","role":"security_floor","status":"blocked","blocking_reason":"remoteops_authenticated_transport_not_active","migration_disabled":true,"attempted":false,"network_write_attempted":false,"mutation_allowed":false,"source_identity_verified":false,"system_truth_eligible":false,"acceptance_eligible":false,"release_proof":false}"#;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RemoteOpsSecurityFloorReportV1 {
    _sealed: (),
}

impl RemoteOpsSecurityFloorReportV1 {
    pub const fn canonical() -> Self {
        Self { _sealed: () }
    }

    pub const fn schema(&self) -> &'static str {
        REMOTEOPS_SECURITY_FLOOR_SCHEMA_V1
    }

    pub const fn role(&self) -> &'static str {
        "security_floor"
    }

    pub const fn blocking_reason(&self) -> &'static str {
        REMOTEOPS_AUTHENTICATED_TRANSPORT_NOT_ACTIVE
    }

    pub const fn status(&self) -> &'static str {
        "blocked"
    }

    pub const fn migration_disabled(&self) -> bool {
        true
    }

    pub const fn attempted(&self) -> bool {
        false
    }

    pub const fn network_write_attempted(&self) -> bool {
        false
    }

    pub const fn mutation_allowed(&self) -> bool {
        false
    }

    pub const fn source_identity_verified(&self) -> bool {
        false
    }

    pub const fn system_truth_eligible(&self) -> bool {
        false
    }

    pub const fn acceptance_eligible(&self) -> bool {
        false
    }

    pub const fn release_proof(&self) -> bool {
        false
    }

    pub const fn canonical_json_bytes(&self) -> &'static [u8] {
        REMOTEOPS_SECURITY_FLOOR_REPORT_V1_JSON
    }
}

impl fmt::Display for RemoteOpsSecurityFloorReportV1 {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let json = core::str::from_utf8(self.canonical_json_bytes()).map_err(|_| fmt::Error)?;
        formatter.write_str(json)
    }
}

impl core::error::Error for RemoteOpsSecurityFloorReportV1 {}

const DESCRIPTOR_MAGIC: [u8; 4] = *b"RCD2";
const CLIENT_BIND_HELLO_MAGIC: [u8; 4] = *b"RBH2";
const SERVER_BIND_CHALLENGE_MAGIC: [u8; 4] = *b"RBC2";
const CLIENT_BIND_PROOF_MAGIC: [u8; 4] = *b"RBP2";
const SESSION_BIND_ACK_MAGIC: [u8; 4] = *b"RBA2";
const REQUEST_MAGIC: [u8; 4] = *b"RAQ2";
const RESPONSE_MAGIC: [u8; 4] = *b"RAP2";
const TERMINAL_ACK_MAGIC: [u8; 4] = *b"RTA2";

const KDF_DOMAIN: &[u8] = b"kagiroi.remoteops.authenticated_channel.key_derivation.v2\n";
const DESCRIPTOR_KEY_LABEL: &[u8] = b"descriptor";
const CHALLENGE_KEY_LABEL: &[u8] = b"server_challenge";
const PROOF_KEY_LABEL: &[u8] = b"client_proof";
const BIND_ACK_KEY_LABEL: &[u8] = b"session_bind_ack";
const REQUEST_KEY_LABEL: &[u8] = b"request_seed";
const RESPONSE_KEY_LABEL: &[u8] = b"response_seed";
const TERMINAL_ACK_KEY_LABEL: &[u8] = b"terminal_ack_seed";
const DESCRIPTOR_MAC_DOMAIN: &[u8] = b"kagiroi.remoteops.channel_descriptor.v2\n";
const CHALLENGE_MAC_DOMAIN: &[u8] = b"kagiroi.remoteops.server_bind_challenge.v2\n";
const PROOF_MAC_DOMAIN: &[u8] = b"kagiroi.remoteops.client_bind_proof.v2\n";
const BIND_ACK_MAC_DOMAIN: &[u8] = b"kagiroi.remoteops.session_bind_ack.v2\n";
const SESSION_REQUEST_KDF_DOMAIN: &[u8] = b"kagiroi.remoteops.session_request_key.v2\n";
const SESSION_RESPONSE_KDF_DOMAIN: &[u8] = b"kagiroi.remoteops.session_response_key.v2\n";
const SESSION_TERMINAL_ACK_KDF_DOMAIN: &[u8] = b"kagiroi.remoteops.session_terminal_ack_key.v2\n";
const REQUEST_MAC_DOMAIN: &[u8] = b"kagiroi.remoteops.authenticated_request.v2\n";
const RESPONSE_MAC_DOMAIN: &[u8] = b"kagiroi.remoteops.authenticated_response.v2\n";
const TERMINAL_ACK_MAC_DOMAIN: &[u8] = b"kagiroi.remoteops.terminal_ack.v2\n";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u16)]
pub enum RemoteOpsChannelInvalidationReasonV2 {
    MalformedMagic = 1,
    UnsupportedVersion = 2,
    UnknownFlags = 3,
    Truncated = 4,
    TrailingBytes = 5,
    LengthOverflow = 6,
    AllocationFailed = 7,
    InvalidIdentifier = 8,
    ZeroRequiredValue = 9,
    DescriptorTimeInvalid = 10,
    DescriptorExpired = 11,
    DescriptorMacMismatch = 12,
    ChallengeMacMismatch = 13,
    ProofMacMismatch = 14,
    RequestMacMismatch = 15,
    ResponseMacMismatch = 16,
    PayloadDigestMismatch = 17,
    WrongTarget = 18,
    WrongTargetGeneration = 19,
    WrongExecutionDomain = 20,
    WrongExecutionDomainActivationReceipt = 21,
    WrongRunId = 22,
    WrongGuestBootId = 23,
    WrongQemuProcessIdentity = 24,
    WrongChannelInstance = 25,
    WrongHostEndpointIdentity = 26,
    WrongGuestPortInstance = 27,
    WrongAuthorityGeneration = 28,
    WrongDiagnosticsFullPid = 29,
    WrongDiagnosticsRootGeneration = 30,
    WrongDiagnosticsServiceGeneration = 31,
    WrongAuthorityProjectionReceipt = 32,
    WrongDescriptorDigest = 33,
    WrongSession = 34,
    WrongClientNonce = 35,
    WrongServerNonce = 36,
    WrongRequestId = 37,
    WrongRequestDigest = 38,
    UnknownMethodClass = 39,
    UnknownDisposition = 40,
    InvalidTerminalDisposition = 41,
    SequenceGap = 42,
    SequenceReordered = 43,
    DuplicateDigestMismatch = 44,
    DuplicateTerminal = 45,
    ReplayEntryUnavailable = 46,
    ReplayLedgerFull = 47,
    InFlightRequestLimit = 48,
    InFlightByteLimit = 49,
    SequenceExhausted = 50,
    InvalidAuthorityEncoding = 51,
    NonCanonicalAuthorityEncoding = 52,
    ZeroAuthority = 53,
    TerminalAfterTerminal = 54,
    ProgressAfterTerminal = 55,
    ContradictoryTerminal = 56,
    ResultCustodyLost = 57,
    DispatchCustodyLost = 58,
    ForeignSessionCustody = 59,
    MissingClientProof = 60,
    WrongSessionRole = 61,
    EmptyFrame = 62,
    FramePending = 63,
    HalfCloseBeforeFrame = 64,
    TerminalTransitionInvalid = 65,
    SessionClosed = 66,
    BindAckMacMismatch = 67,
    MissingSessionBindAck = 68,
    TerminalAckMacMismatch = 69,
    WrongChallengeDigest = 70,
    WrongProofDigest = 71,
    WrongResponseSequence = 72,
    WrongResponseDigest = 73,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProtocolErrorV2 {
    pub reason: RemoteOpsChannelInvalidationReasonV2,
}

impl ProtocolErrorV2 {
    const fn new(reason: RemoteOpsChannelInvalidationReasonV2) -> Self {
        Self { reason }
    }
}

impl fmt::Display for ProtocolErrorV2 {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "remoteops channel invalidated: {:?}",
            self.reason
        )
    }
}

impl core::error::Error for ProtocolErrorV2 {}

pub type ProtocolResultV2<T> = Result<T, ProtocolErrorV2>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WireAuthenticationErrorV2 {
    Unauthenticated(RemoteOpsChannelInvalidationReasonV2),
    Authenticated(RemoteOpsChannelInvalidationReasonV2),
}

impl From<ProtocolErrorV2> for WireAuthenticationErrorV2 {
    fn from(error: ProtocolErrorV2) -> Self {
        Self::Unauthenticated(error.reason)
    }
}

fn authenticated_wire_error(error: ProtocolErrorV2) -> WireAuthenticationErrorV2 {
    WireAuthenticationErrorV2::Authenticated(error.reason)
}

macro_rules! identity32 {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub struct $name([u8; 32]);

        impl $name {
            pub fn new(bytes: [u8; 32]) -> ProtocolResultV2<Self> {
                require_nonzero(&bytes)?;
                Ok(Self(bytes))
            }

            pub const fn as_bytes(&self) -> &[u8; 32] {
                &self.0
            }
        }
    };
}

macro_rules! generation64 {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub struct $name(u64);

        impl $name {
            pub fn new(value: u64) -> ProtocolResultV2<Self> {
                require_nonzero_u64(value)?;
                Ok(Self(value))
            }

            pub const fn get(self) -> u64 {
                self.0
            }
        }
    };
}

identity32!(RunIdV2);
identity32!(GuestBootIdV2);
identity32!(QemuProcessIdentityV2);
identity32!(ChannelInstanceIdV2);
identity32!(HostEndpointIdentityV2);
identity32!(GuestPortInstanceV2);
identity32!(DiagnosticsAuthorityProjectionReceiptDigestV2);
identity32!(ExecutionDomainIdentityV2);
identity32!(ExecutionDomainActivationReceiptDigestV2);
identity32!(NonceV2);

generation64!(TargetGenerationV2);
generation64!(AuthorityGenerationV2);
generation64!(DiagnosticsRootGenerationV2);
generation64!(DiagnosticsServiceGenerationV2);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DiagnosticsFullPidV2(u32);

impl DiagnosticsFullPidV2 {
    pub fn new(value: u32) -> ProtocolResultV2<Self> {
        if value == 0 {
            return Err(ProtocolErrorV2::new(
                RemoteOpsChannelInvalidationReasonV2::ZeroRequiredValue,
            ));
        }
        Ok(Self(value))
    }

    pub const fn get(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ComputedWireDigestV2([u8; 32]);

impl ComputedWireDigestV2 {
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MacTagV2([u8; 32]);

impl MacTagV2 {
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CanonicalIdentifierV2(Vec<u8>);

impl CanonicalIdentifierV2 {
    pub fn new(value: &str) -> ProtocolResultV2<Self> {
        Self::from_bytes(value.as_bytes())
    }

    fn from_bytes(value: &[u8]) -> ProtocolResultV2<Self> {
        if value.is_empty()
            || value.len() > MAX_IDENTIFIER_LEN
            || !value.iter().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'/' | b'-')
            })
        {
            return Err(ProtocolErrorV2::new(
                RemoteOpsChannelInvalidationReasonV2::InvalidIdentifier,
            ));
        }
        Ok(Self(copy_bytes(value)?))
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.0).expect("canonical identifier is ASCII")
    }

    fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RemoteOpsChannelBindingV2 {
    run_id: RunIdV2,
    guest_boot_id: GuestBootIdV2,
    qemu_process_identity: QemuProcessIdentityV2,
    channel_instance_id: ChannelInstanceIdV2,
    host_endpoint_identity: HostEndpointIdentityV2,
    guest_port_instance: GuestPortInstanceV2,
    authority_generation: AuthorityGenerationV2,
    diagnosticsos_full_pid: DiagnosticsFullPidV2,
    diagnosticsos_root_generation: DiagnosticsRootGenerationV2,
    diagnosticsos_service_generation: DiagnosticsServiceGenerationV2,
    diagnosticsos_authority_projection_receipt_digest:
        DiagnosticsAuthorityProjectionReceiptDigestV2,
}

impl RemoteOpsChannelBindingV2 {
    #[allow(clippy::too_many_arguments)]
    pub const fn new(
        run_id: RunIdV2,
        guest_boot_id: GuestBootIdV2,
        qemu_process_identity: QemuProcessIdentityV2,
        channel_instance_id: ChannelInstanceIdV2,
        host_endpoint_identity: HostEndpointIdentityV2,
        guest_port_instance: GuestPortInstanceV2,
        authority_generation: AuthorityGenerationV2,
        diagnosticsos_full_pid: DiagnosticsFullPidV2,
        diagnosticsos_root_generation: DiagnosticsRootGenerationV2,
        diagnosticsos_service_generation: DiagnosticsServiceGenerationV2,
        diagnosticsos_authority_projection_receipt_digest:
            DiagnosticsAuthorityProjectionReceiptDigestV2,
    ) -> Self {
        Self {
            run_id,
            guest_boot_id,
            qemu_process_identity,
            channel_instance_id,
            host_endpoint_identity,
            guest_port_instance,
            authority_generation,
            diagnosticsos_full_pid,
            diagnosticsos_root_generation,
            diagnosticsos_service_generation,
            diagnosticsos_authority_projection_receipt_digest,
        }
    }

    pub const fn run_id(&self) -> RunIdV2 {
        self.run_id
    }
    pub const fn guest_boot_id(&self) -> GuestBootIdV2 {
        self.guest_boot_id
    }
    pub const fn qemu_process_identity(&self) -> QemuProcessIdentityV2 {
        self.qemu_process_identity
    }
    pub const fn channel_instance_id(&self) -> ChannelInstanceIdV2 {
        self.channel_instance_id
    }
    pub const fn host_endpoint_identity(&self) -> HostEndpointIdentityV2 {
        self.host_endpoint_identity
    }
    pub const fn guest_port_instance(&self) -> GuestPortInstanceV2 {
        self.guest_port_instance
    }
    pub const fn authority_generation(&self) -> AuthorityGenerationV2 {
        self.authority_generation
    }
    pub const fn diagnosticsos_full_pid(&self) -> DiagnosticsFullPidV2 {
        self.diagnosticsos_full_pid
    }
    pub const fn diagnosticsos_root_generation(&self) -> DiagnosticsRootGenerationV2 {
        self.diagnosticsos_root_generation
    }
    pub const fn diagnosticsos_service_generation(&self) -> DiagnosticsServiceGenerationV2 {
        self.diagnosticsos_service_generation
    }
    pub const fn diagnosticsos_authority_projection_receipt_digest(
        &self,
    ) -> DiagnosticsAuthorityProjectionReceiptDigestV2 {
        self.diagnosticsos_authority_projection_receipt_digest
    }
}

pub struct RemoteOpsAuthorityKeyV2([u8; 16]);

impl RemoteOpsAuthorityKeyV2 {
    pub fn from_canonical_ascii_hex(bytes: &[u8]) -> ProtocolResultV2<Self> {
        if bytes.len() != CANONICAL_AUTHORITY_HEX_LEN
            || !bytes
                .iter()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte))
        {
            let noncanonical = bytes.len() == CANONICAL_AUTHORITY_HEX_LEN
                && bytes.iter().all(|byte| byte.is_ascii_hexdigit())
                && bytes.iter().any(|byte| byte.is_ascii_uppercase());
            return Err(ProtocolErrorV2::new(if noncanonical {
                RemoteOpsChannelInvalidationReasonV2::NonCanonicalAuthorityEncoding
            } else {
                RemoteOpsChannelInvalidationReasonV2::InvalidAuthorityEncoding
            }));
        }
        let mut decoded = [0; 16];
        for (index, pair) in bytes.chunks_exact(2).enumerate() {
            decoded[index] = (lower_hex_digit(pair[0]) << 4) | lower_hex_digit(pair[1]);
        }
        if bool::from(decoded.ct_eq(&[0; 16])) {
            decoded.zeroize();
            return Err(ProtocolErrorV2::new(
                RemoteOpsChannelInvalidationReasonV2::ZeroAuthority,
            ));
        }
        Ok(Self(decoded))
    }

    pub fn derive_mac_keys(&self) -> RemoteOpsMacKeysV2 {
        RemoteOpsMacKeysV2 {
            descriptor: DescriptorMacKeyV2(derive_key(&self.0, DESCRIPTOR_KEY_LABEL)),
            challenge: ChallengeMacKeyV2(derive_key(&self.0, CHALLENGE_KEY_LABEL)),
            proof: ProofMacKeyV2(derive_key(&self.0, PROOF_KEY_LABEL)),
            bind_ack: BindAckMacKeyV2(derive_key(&self.0, BIND_ACK_KEY_LABEL)),
            request_seed: RequestSeedKeyV2(derive_key(&self.0, REQUEST_KEY_LABEL)),
            response_seed: ResponseSeedKeyV2(derive_key(&self.0, RESPONSE_KEY_LABEL)),
            terminal_ack_seed: TerminalAckSeedKeyV2(derive_key(&self.0, TERMINAL_ACK_KEY_LABEL)),
        }
    }
}

impl Drop for RemoteOpsAuthorityKeyV2 {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

macro_rules! secret_key_type {
    ($visibility:vis $name:ident) => {
        $visibility struct $name([u8; 32]);

        impl Drop for $name {
            fn drop(&mut self) {
                self.0.zeroize();
            }
        }
    };
}

secret_key_type!(pub DescriptorMacKeyV2);
secret_key_type!(pub ChallengeMacKeyV2);
secret_key_type!(pub ProofMacKeyV2);
secret_key_type!(pub(crate) BindAckMacKeyV2);
secret_key_type!(pub RequestSeedKeyV2);
secret_key_type!(pub ResponseSeedKeyV2);
secret_key_type!(pub(crate) TerminalAckSeedKeyV2);
secret_key_type!(pub SessionRequestMacKeyV2);
secret_key_type!(pub SessionResponseMacKeyV2);
secret_key_type!(pub(crate) SessionTerminalAckMacKeyV2);

pub struct RemoteOpsMacKeysV2 {
    descriptor: DescriptorMacKeyV2,
    challenge: ChallengeMacKeyV2,
    proof: ProofMacKeyV2,
    bind_ack: BindAckMacKeyV2,
    request_seed: RequestSeedKeyV2,
    response_seed: ResponseSeedKeyV2,
    terminal_ack_seed: TerminalAckSeedKeyV2,
}

impl RemoteOpsMacKeysV2 {
    pub const fn descriptor(&self) -> &DescriptorMacKeyV2 {
        &self.descriptor
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RemoteOpsChannelDescriptorUnsignedV2 {
    pub selected_target_id: CanonicalIdentifierV2,
    pub selected_target_generation: TargetGenerationV2,
    pub execution_domain_identity: ExecutionDomainIdentityV2,
    pub execution_domain_activation_receipt_digest: ExecutionDomainActivationReceiptDigestV2,
    pub binding: RemoteOpsChannelBindingV2,
    pub created_mono_ns: u64,
    pub expires_mono_ns: u64,
}

impl RemoteOpsChannelDescriptorUnsignedV2 {
    pub fn validate(&self) -> ProtocolResultV2<()> {
        if self.created_mono_ns == 0 || self.expires_mono_ns <= self.created_mono_ns {
            return Err(ProtocolErrorV2::new(
                RemoteOpsChannelInvalidationReasonV2::DescriptorTimeInvalid,
            ));
        }
        Ok(())
    }

    pub fn sign(self, key: &DescriptorMacKeyV2) -> ProtocolResultV2<SignedChannelDescriptorV2> {
        self.validate()?;
        let canonical = encode_descriptor_unsigned(&self)?.finish();
        let descriptor_mac = MacTagV2(compute_mac(&key.0, DESCRIPTOR_MAC_DOMAIN, &canonical));
        Ok(SignedChannelDescriptorV2 {
            metadata: self,
            descriptor_mac,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SignedChannelDescriptorV2 {
    metadata: RemoteOpsChannelDescriptorUnsignedV2,
    descriptor_mac: MacTagV2,
}

pub struct ChannelDescriptorExpectationV2<'a> {
    pub selected_target_id: &'a CanonicalIdentifierV2,
    pub selected_target_generation: TargetGenerationV2,
    pub execution_domain_identity: ExecutionDomainIdentityV2,
    pub execution_domain_activation_receipt_digest: ExecutionDomainActivationReceiptDigestV2,
    pub binding: RemoteOpsChannelBindingV2,
    pub now_mono_ns: u64,
}

impl SignedChannelDescriptorV2 {
    pub const fn metadata(&self) -> &RemoteOpsChannelDescriptorUnsignedV2 {
        &self.metadata
    }

    pub const fn descriptor_mac(&self) -> MacTagV2 {
        self.descriptor_mac
    }

    pub fn encode(&self) -> ProtocolResultV2<Vec<u8>> {
        let mut encoded = encode_descriptor_unsigned(&self.metadata)?;
        encoded.bytes(&self.descriptor_mac.0)?;
        validate_control_message_len(encoded.len())?;
        Ok(encoded.finish())
    }

    pub fn digest(&self) -> ProtocolResultV2<ComputedWireDigestV2> {
        Ok(sha256(&self.encode()?))
    }
}

/// A sealed, move-only descriptor capability produced only by exact decode,
/// MAC, identity, binding, and lifetime verification.
///
/// ```compile_fail
/// use remoteops_auth_protocol::VerifiedChannelDescriptorV2;
/// let _ = VerifiedChannelDescriptorV2::new();
/// ```
///
/// ```compile_fail
/// use remoteops_auth_protocol::VerifiedChannelDescriptorV2;
/// fn clone_verified(value: VerifiedChannelDescriptorV2) { let _ = value.clone(); }
/// ```
pub struct VerifiedChannelDescriptorV2 {
    signed: SignedChannelDescriptorV2,
}

impl VerifiedChannelDescriptorV2 {
    fn metadata(&self) -> &RemoteOpsChannelDescriptorUnsignedV2 {
        &self.signed.metadata
    }

    fn digest(&self) -> ProtocolResultV2<ComputedWireDigestV2> {
        self.signed.digest()
    }

    pub fn decode_and_verify(
        bytes: &[u8],
        key: &DescriptorMacKeyV2,
        expected: ChannelDescriptorExpectationV2<'_>,
    ) -> ProtocolResultV2<Self> {
        validate_control_message_len(bytes.len())?;
        let mut decoder = DecoderV2::new(bytes);
        decoder.expect_magic(DESCRIPTOR_MAGIC)?;
        decoder.expect_version_flags()?;
        let metadata = RemoteOpsChannelDescriptorUnsignedV2 {
            selected_target_id: CanonicalIdentifierV2::from_bytes(decoder.take_len_u16()?)?,
            selected_target_generation: TargetGenerationV2::new(decoder.take_u64()?)?,
            execution_domain_identity: ExecutionDomainIdentityV2::new(decoder.take_array_32()?)?,
            execution_domain_activation_receipt_digest:
                ExecutionDomainActivationReceiptDigestV2::new(decoder.take_array_32()?)?,
            binding: decode_binding(&mut decoder)?,
            created_mono_ns: decoder.take_u64()?,
            expires_mono_ns: decoder.take_u64()?,
        };
        let descriptor_mac = MacTagV2(decoder.take_array_32()?);
        decoder.finish()?;
        metadata.validate()?;
        let canonical = encode_descriptor_unsigned(&metadata)?.finish();
        verify_mac(
            &key.0,
            DESCRIPTOR_MAC_DOMAIN,
            &canonical,
            &descriptor_mac.0,
            RemoteOpsChannelInvalidationReasonV2::DescriptorMacMismatch,
        )?;
        if metadata.selected_target_id != *expected.selected_target_id {
            return Err(ProtocolErrorV2::new(
                RemoteOpsChannelInvalidationReasonV2::WrongTarget,
            ));
        }
        compare_u64(
            metadata.selected_target_generation.get(),
            expected.selected_target_generation.get(),
            RemoteOpsChannelInvalidationReasonV2::WrongTargetGeneration,
        )?;
        compare_bytes32(
            metadata.execution_domain_identity.as_bytes(),
            expected.execution_domain_identity.as_bytes(),
            RemoteOpsChannelInvalidationReasonV2::WrongExecutionDomain,
        )?;
        compare_bytes32(
            metadata
                .execution_domain_activation_receipt_digest
                .as_bytes(),
            expected
                .execution_domain_activation_receipt_digest
                .as_bytes(),
            RemoteOpsChannelInvalidationReasonV2::WrongExecutionDomainActivationReceipt,
        )?;
        compare_binding(&metadata.binding, &expected.binding)?;
        if expected.now_mono_ns < metadata.created_mono_ns
            || expected.now_mono_ns >= metadata.expires_mono_ns
        {
            return Err(ProtocolErrorV2::new(
                RemoteOpsChannelInvalidationReasonV2::DescriptorExpired,
            ));
        }
        Ok(Self {
            signed: SignedChannelDescriptorV2 {
                metadata,
                descriptor_mac,
            },
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct SessionContextV2 {
    descriptor_digest: ComputedWireDigestV2,
    binding: RemoteOpsChannelBindingV2,
    session_id: u64,
    client_nonce: NonceV2,
    server_nonce: NonceV2,
}

impl SessionContextV2 {
    fn validate(&self) -> ProtocolResultV2<()> {
        require_nonzero_u64(self.session_id)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ClientBindHelloV2 {
    descriptor_digest: ComputedWireDigestV2,
    binding: RemoteOpsChannelBindingV2,
    client_nonce: NonceV2,
}

impl ClientBindHelloV2 {
    pub const fn client_nonce(&self) -> NonceV2 {
        self.client_nonce
    }

    pub fn encode(&self) -> ProtocolResultV2<Vec<u8>> {
        let mut encoder = EncoderV2::new(320)?;
        encoder.bytes(&CLIENT_BIND_HELLO_MAGIC)?;
        encoder.version_flags()?;
        encoder.bytes(self.descriptor_digest.as_bytes())?;
        encode_binding(&mut encoder, &self.binding)?;
        encoder.bytes(self.client_nonce.as_bytes())?;
        validate_control_message_len(encoder.len())?;
        Ok(encoder.finish())
    }

    fn decode(bytes: &[u8]) -> ProtocolResultV2<Self> {
        validate_control_message_len(bytes.len())?;
        let mut decoder = DecoderV2::new(bytes);
        decoder.expect_magic(CLIENT_BIND_HELLO_MAGIC)?;
        decoder.expect_version_flags()?;
        let value = Self {
            descriptor_digest: ComputedWireDigestV2(decoder.take_array_32()?),
            binding: decode_binding(&mut decoder)?,
            client_nonce: NonceV2::new(decoder.take_array_32()?)?,
        };
        decoder.finish()?;
        Ok(value)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ServerBindChallengeUnsignedV2 {
    context: SessionContextV2,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ServerBindChallengeV2 {
    metadata: ServerBindChallengeUnsignedV2,
    challenge_mac: MacTagV2,
}

impl ServerBindChallengeV2 {
    fn sign(
        metadata: ServerBindChallengeUnsignedV2,
        key: &ChallengeMacKeyV2,
    ) -> ProtocolResultV2<Self> {
        metadata.context.validate()?;
        let canonical = encode_challenge_unsigned(&metadata)?.finish();
        Ok(Self {
            metadata,
            challenge_mac: MacTagV2(compute_mac(&key.0, CHALLENGE_MAC_DOMAIN, &canonical)),
        })
    }

    pub fn encode(&self) -> ProtocolResultV2<Vec<u8>> {
        let mut encoded = encode_challenge_unsigned(&self.metadata)?;
        encoded.bytes(&self.challenge_mac.0)?;
        validate_control_message_len(encoded.len())?;
        Ok(encoded.finish())
    }

    fn decode_and_verify(
        bytes: &[u8],
        key: &ChallengeMacKeyV2,
        expected_descriptor_digest: ComputedWireDigestV2,
        expected_binding: RemoteOpsChannelBindingV2,
        expected_client_nonce: NonceV2,
    ) -> ProtocolResultV2<Self> {
        validate_control_message_len(bytes.len())?;
        let mut decoder = DecoderV2::new(bytes);
        decoder.expect_magic(SERVER_BIND_CHALLENGE_MAGIC)?;
        decoder.expect_version_flags()?;
        let metadata = ServerBindChallengeUnsignedV2 {
            context: decode_session_context(&mut decoder)?,
        };
        let challenge_mac = MacTagV2(decoder.take_array_32()?);
        decoder.finish()?;
        metadata.context.validate()?;
        let canonical = encode_challenge_unsigned(&metadata)?.finish();
        verify_mac(
            &key.0,
            CHALLENGE_MAC_DOMAIN,
            &canonical,
            &challenge_mac.0,
            RemoteOpsChannelInvalidationReasonV2::ChallengeMacMismatch,
        )?;
        compare_digest(
            metadata.context.descriptor_digest,
            expected_descriptor_digest,
            RemoteOpsChannelInvalidationReasonV2::WrongDescriptorDigest,
        )?;
        compare_binding(&metadata.context.binding, &expected_binding)?;
        compare_bytes32(
            metadata.context.client_nonce.as_bytes(),
            expected_client_nonce.as_bytes(),
            RemoteOpsChannelInvalidationReasonV2::WrongClientNonce,
        )?;
        Ok(Self {
            metadata,
            challenge_mac,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ClientBindProofUnsignedV2 {
    context: SessionContextV2,
    challenge_wire_digest: ComputedWireDigestV2,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ClientBindProofV2 {
    metadata: ClientBindProofUnsignedV2,
    proof_mac: MacTagV2,
}

impl ClientBindProofV2 {
    fn sign(metadata: ClientBindProofUnsignedV2, key: &ProofMacKeyV2) -> ProtocolResultV2<Self> {
        metadata.context.validate()?;
        let canonical = encode_proof_unsigned(&metadata)?.finish();
        Ok(Self {
            metadata,
            proof_mac: MacTagV2(compute_mac(&key.0, PROOF_MAC_DOMAIN, &canonical)),
        })
    }

    pub fn encode(&self) -> ProtocolResultV2<Vec<u8>> {
        let mut encoded = encode_proof_unsigned(&self.metadata)?;
        encoded.bytes(&self.proof_mac.0)?;
        validate_control_message_len(encoded.len())?;
        Ok(encoded.finish())
    }

    fn decode_and_verify(
        bytes: &[u8],
        key: &ProofMacKeyV2,
        expected_context: SessionContextV2,
        expected_challenge_wire_digest: ComputedWireDigestV2,
    ) -> ProtocolResultV2<Self> {
        validate_control_message_len(bytes.len())?;
        let mut decoder = DecoderV2::new(bytes);
        decoder.expect_magic(CLIENT_BIND_PROOF_MAGIC)?;
        decoder.expect_version_flags()?;
        let metadata = ClientBindProofUnsignedV2 {
            context: decode_session_context(&mut decoder)?,
            challenge_wire_digest: ComputedWireDigestV2(decoder.take_array_32()?),
        };
        let proof_mac = MacTagV2(decoder.take_array_32()?);
        decoder.finish()?;
        let canonical = encode_proof_unsigned(&metadata)?.finish();
        verify_mac(
            &key.0,
            PROOF_MAC_DOMAIN,
            &canonical,
            &proof_mac.0,
            RemoteOpsChannelInvalidationReasonV2::ProofMacMismatch,
        )?;
        validate_session_context(&metadata.context, &expected_context)?;
        compare_digest(
            metadata.challenge_wire_digest,
            expected_challenge_wire_digest,
            RemoteOpsChannelInvalidationReasonV2::WrongChallengeDigest,
        )?;
        Ok(Self {
            metadata,
            proof_mac,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct SessionBindAckUnsignedV2 {
    context: SessionContextV2,
    proof_wire_digest: ComputedWireDigestV2,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SessionBindAckV2 {
    metadata: SessionBindAckUnsignedV2,
    bind_ack_mac: MacTagV2,
}

impl SessionBindAckV2 {
    fn sign(metadata: SessionBindAckUnsignedV2, key: &BindAckMacKeyV2) -> ProtocolResultV2<Self> {
        metadata.context.validate()?;
        let canonical = encode_session_bind_ack_unsigned(&metadata)?.finish();
        Ok(Self {
            metadata,
            bind_ack_mac: MacTagV2(compute_mac(&key.0, BIND_ACK_MAC_DOMAIN, &canonical)),
        })
    }

    pub fn encode(&self) -> ProtocolResultV2<Vec<u8>> {
        let mut encoded = encode_session_bind_ack_unsigned(&self.metadata)?;
        encoded.bytes(&self.bind_ack_mac.0)?;
        validate_control_message_len(encoded.len())?;
        Ok(encoded.finish())
    }

    fn decode_and_verify(
        bytes: &[u8],
        key: &BindAckMacKeyV2,
        expected_context: SessionContextV2,
        expected_proof_wire_digest: ComputedWireDigestV2,
    ) -> ProtocolResultV2<Self> {
        validate_control_message_len(bytes.len())?;
        let mut decoder = DecoderV2::new(bytes);
        decoder.expect_magic(SESSION_BIND_ACK_MAGIC)?;
        decoder.expect_version_flags()?;
        let metadata = SessionBindAckUnsignedV2 {
            context: decode_session_context(&mut decoder)?,
            proof_wire_digest: ComputedWireDigestV2(decoder.take_array_32()?),
        };
        let bind_ack_mac = MacTagV2(decoder.take_array_32()?);
        decoder.finish()?;
        let canonical = encode_session_bind_ack_unsigned(&metadata)?.finish();
        verify_mac(
            &key.0,
            BIND_ACK_MAC_DOMAIN,
            &canonical,
            &bind_ack_mac.0,
            RemoteOpsChannelInvalidationReasonV2::BindAckMacMismatch,
        )?;
        validate_session_context(&metadata.context, &expected_context)?;
        compare_digest(
            metadata.proof_wire_digest,
            expected_proof_wire_digest,
            RemoteOpsChannelInvalidationReasonV2::WrongProofDigest,
        )?;
        Ok(Self {
            metadata,
            bind_ack_mac,
        })
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum SessionRoleV2 {
    Host,
    Guest,
}

/// A sealed, move-only session capability produced only by the mutual bind.
///
/// ```compile_fail
/// use remoteops_auth_protocol::SessionBoundV2;
/// let _ = SessionBoundV2::new();
/// ```
///
/// ```compile_fail
/// use remoteops_auth_protocol::SessionBoundV2;
/// fn clone_bound(value: SessionBoundV2) { let _ = value.clone(); }
/// ```
///
/// ```compile_fail
/// use remoteops_auth_protocol::SessionBoundV2;
/// fn debug_bound(value: SessionBoundV2) { let _ = format!("{value:?}"); }
/// ```
pub struct SessionBoundV2 {
    context: SessionContextV2,
    role: SessionRoleV2,
    request_key: SessionRequestMacKeyV2,
    response_key: SessionResponseMacKeyV2,
    terminal_ack_key: SessionTerminalAckMacKeyV2,
}

impl SessionBoundV2 {
    pub fn into_authenticated_session(self) -> ProtocolResultV2<AuthenticatedSessionV2> {
        AuthenticatedSessionV2::from_bound_with_limits(
            self,
            MAX_REPLAY_LEDGER_ENTRIES,
            MAX_IN_FLIGHT_BYTES,
            MAX_IN_FLIGHT_REQUESTS,
        )
    }
}

pub struct HostAwaitingChallengeV2 {
    descriptor_digest: ComputedWireDigestV2,
    binding: RemoteOpsChannelBindingV2,
    client_nonce: NonceV2,
}

impl HostAwaitingChallengeV2 {
    pub fn verify_challenge(
        self,
        challenge_wire: &[u8],
        keys: &RemoteOpsMacKeysV2,
    ) -> ProtocolResultV2<(ClientBindProofV2, HostProofPendingV2)> {
        let challenge = ServerBindChallengeV2::decode_and_verify(
            challenge_wire,
            &keys.challenge,
            self.descriptor_digest,
            self.binding,
            self.client_nonce,
        )?;
        let context = challenge.metadata.context;
        let proof = ClientBindProofV2::sign(
            ClientBindProofUnsignedV2 {
                context,
                challenge_wire_digest: sha256(challenge_wire),
            },
            &keys.proof,
        )?;
        let proof_wire_digest = sha256(&proof.encode()?);
        Ok((
            proof,
            HostProofPendingV2 {
                context,
                proof_wire_digest,
            },
        ))
    }
}

/// Host-side bind state after the client proof is committed but before the
/// guest's authenticated proof-acceptance ACK is verified.
pub struct HostProofPendingV2 {
    context: SessionContextV2,
    proof_wire_digest: ComputedWireDigestV2,
}

impl HostProofPendingV2 {
    pub fn verify_session_bind_ack(
        self,
        ack_wire: &[u8],
        keys: &RemoteOpsMacKeysV2,
    ) -> ProtocolResultV2<SessionBoundV2> {
        SessionBindAckV2::decode_and_verify(
            ack_wire,
            &keys.bind_ack,
            self.context,
            self.proof_wire_digest,
        )?;
        make_session_bound(self.context, SessionRoleV2::Host, keys)
    }

    pub fn reject_missing_ack(self) -> ProtocolErrorV2 {
        ProtocolErrorV2::new(RemoteOpsChannelInvalidationReasonV2::MissingSessionBindAck)
    }
}

pub struct GuestAwaitingProofV2 {
    context: SessionContextV2,
    challenge_wire_digest: ComputedWireDigestV2,
}

impl GuestAwaitingProofV2 {
    pub fn verify_client_proof(
        self,
        proof_wire: &[u8],
        keys: &RemoteOpsMacKeysV2,
    ) -> ProtocolResultV2<(SessionBindAckV2, SessionBoundV2)> {
        ClientBindProofV2::decode_and_verify(
            proof_wire,
            &keys.proof,
            self.context,
            self.challenge_wire_digest,
        )?;
        let ack = SessionBindAckV2::sign(
            SessionBindAckUnsignedV2 {
                context: self.context,
                proof_wire_digest: sha256(proof_wire),
            },
            &keys.bind_ack,
        )?;
        Ok((
            ack,
            make_session_bound(self.context, SessionRoleV2::Guest, keys)?,
        ))
    }

    pub fn reject_missing_proof(self) -> ProtocolErrorV2 {
        ProtocolErrorV2::new(RemoteOpsChannelInvalidationReasonV2::MissingClientProof)
    }
}

/// Begin a host bind only from a sealed verified descriptor capability.
///
/// ```compile_fail
/// # use remoteops_auth_protocol::*;
/// # fn attempt(
/// #     descriptor: &SignedChannelDescriptorV2,
/// #     nonce: NonceV2,
/// # ) {
/// let _ = begin_host_bind(descriptor, nonce);
/// # }
/// ```
pub fn begin_host_bind(
    descriptor: &VerifiedChannelDescriptorV2,
    client_nonce: NonceV2,
) -> ProtocolResultV2<(ClientBindHelloV2, HostAwaitingChallengeV2)> {
    let descriptor_digest = descriptor.digest()?;
    let binding = descriptor.metadata().binding;
    let hello = ClientBindHelloV2 {
        descriptor_digest,
        binding,
        client_nonce,
    };
    Ok((
        hello,
        HostAwaitingChallengeV2 {
            descriptor_digest,
            binding,
            client_nonce,
        },
    ))
}

pub fn accept_client_bind_hello(
    descriptor: &VerifiedChannelDescriptorV2,
    hello_wire: &[u8],
    session_id: u64,
    server_nonce: NonceV2,
    keys: &RemoteOpsMacKeysV2,
) -> ProtocolResultV2<(ServerBindChallengeV2, GuestAwaitingProofV2)> {
    require_nonzero_u64(session_id)?;
    let hello = ClientBindHelloV2::decode(hello_wire)?;
    let descriptor_digest = descriptor.digest()?;
    compare_digest(
        hello.descriptor_digest,
        descriptor_digest,
        RemoteOpsChannelInvalidationReasonV2::WrongDescriptorDigest,
    )?;
    compare_binding(&hello.binding, &descriptor.metadata().binding)?;
    let context = SessionContextV2 {
        descriptor_digest,
        binding: descriptor.metadata().binding,
        session_id,
        client_nonce: hello.client_nonce,
        server_nonce,
    };
    let challenge =
        ServerBindChallengeV2::sign(ServerBindChallengeUnsignedV2 { context }, &keys.challenge)?;
    let challenge_wire_digest = sha256(&challenge.encode()?);
    Ok((
        challenge,
        GuestAwaitingProofV2 {
            context,
            challenge_wire_digest,
        },
    ))
}

fn make_session_bound(
    context: SessionContextV2,
    role: SessionRoleV2,
    keys: &RemoteOpsMacKeysV2,
) -> ProtocolResultV2<SessionBoundV2> {
    let canonical = encode_session_context_bytes(&context)?;
    Ok(SessionBoundV2 {
        context,
        role,
        request_key: SessionRequestMacKeyV2(derive_session_key(
            &keys.request_seed.0,
            SESSION_REQUEST_KDF_DOMAIN,
            &canonical,
        )),
        response_key: SessionResponseMacKeyV2(derive_session_key(
            &keys.response_seed.0,
            SESSION_RESPONSE_KDF_DOMAIN,
            &canonical,
        )),
        terminal_ack_key: SessionTerminalAckMacKeyV2(derive_session_key(
            &keys.terminal_ack_seed.0,
            SESSION_TERMINAL_ACK_KDF_DOMAIN,
            &canonical,
        )),
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u16)]
pub enum MethodClassV2 {
    Public = 1,
    Query = 2,
    Mutating = 3,
    Admin = 4,
    ArtifactControl = 5,
}

impl MethodClassV2 {
    fn from_wire(value: u16) -> ProtocolResultV2<Self> {
        match value {
            1 => Ok(Self::Public),
            2 => Ok(Self::Query),
            3 => Ok(Self::Mutating),
            4 => Ok(Self::Admin),
            5 => Ok(Self::ArtifactControl),
            _ => Err(ProtocolErrorV2::new(
                RemoteOpsChannelInvalidationReasonV2::UnknownMethodClass,
            )),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RemoteOpsAuthenticatedRequestV2 {
    context: SessionContextV2,
    sequence: u64,
    request_id: u64,
    method_class: MethodClassV2,
    payload_digest: ComputedWireDigestV2,
    request_mac: MacTagV2,
    payload: Vec<u8>,
}

struct PendingReplayAuthenticatedRequestV2 {
    envelope: RemoteOpsAuthenticatedRequestV2,
    wire_digest: ComputedWireDigestV2,
    wire_len: usize,
}

impl RemoteOpsAuthenticatedRequestV2 {
    fn new_signed(
        context: SessionContextV2,
        sequence: u64,
        request_id: u64,
        method_class: MethodClassV2,
        payload: &[u8],
        key: &SessionRequestMacKeyV2,
    ) -> ProtocolResultV2<Self> {
        context.validate()?;
        require_nonzero_u64(sequence)?;
        require_nonzero_u64(request_id)?;
        validate_payload_len(payload.len())?;
        let payload_digest = sha256(payload);
        let mut header = encode_request_header_fields(
            context,
            sequence,
            request_id,
            method_class as u16,
            payload.len(),
            payload_digest,
        )?;
        let request_mac = MacTagV2(compute_mac_chunks(
            &key.0,
            REQUEST_MAC_DOMAIN,
            &[header.as_slice(), payload],
        ));
        let payload = copy_bytes(payload)?;
        header.bytes(&request_mac.0)?;
        header.bytes(&payload)?;
        validate_control_message_len(header.len())?;
        Ok(Self {
            context,
            sequence,
            request_id,
            method_class,
            payload_digest,
            request_mac,
            payload,
        })
    }

    pub const fn sequence(&self) -> u64 {
        self.sequence
    }

    pub const fn request_id(&self) -> u64 {
        self.request_id
    }

    pub const fn method_class(&self) -> MethodClassV2 {
        self.method_class
    }

    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    pub fn encode(&self) -> ProtocolResultV2<Vec<u8>> {
        let mut encoded = encode_request_header_fields(
            self.context,
            self.sequence,
            self.request_id,
            self.method_class as u16,
            self.payload.len(),
            self.payload_digest,
        )?;
        encoded.bytes(&self.request_mac.0)?;
        encoded.bytes(&self.payload)?;
        validate_control_message_len(encoded.len())?;
        Ok(encoded.finish())
    }

    fn decode_and_authenticate(
        wire: &[u8],
        key: &SessionRequestMacKeyV2,
        expected_context: SessionContextV2,
    ) -> Result<PendingReplayAuthenticatedRequestV2, WireAuthenticationErrorV2> {
        validate_control_message_len(wire.len())?;
        let mut decoder = DecoderV2::new(wire);
        decoder.expect_magic(REQUEST_MAGIC)?;
        decoder.expect_version_flags()?;
        let context = decode_session_context(&mut decoder)?;
        let sequence = decoder.take_u64()?;
        let request_id = decoder.take_u64()?;
        let method_class_wire = decoder.take_u16()?;
        let payload_len = decoder.take_u32()? as usize;
        validate_payload_len(payload_len)?;
        let payload_digest = ComputedWireDigestV2(decoder.take_array_32()?);
        let mac_offset = decoder.offset();
        let request_mac = MacTagV2(decoder.take_array_32()?);
        let payload = decoder.take_exact(payload_len)?;
        decoder.finish()?;

        verify_mac_chunks_wire(
            &key.0,
            REQUEST_MAC_DOMAIN,
            &[&wire[..mac_offset], payload],
            &request_mac.0,
            RemoteOpsChannelInvalidationReasonV2::RequestMacMismatch,
        )?;
        validate_session_context(&context, &expected_context).map_err(authenticated_wire_error)?;
        require_nonzero_u64(sequence).map_err(authenticated_wire_error)?;
        require_nonzero_u64(request_id).map_err(authenticated_wire_error)?;
        let method_class =
            MethodClassV2::from_wire(method_class_wire).map_err(authenticated_wire_error)?;
        compare_digest(
            payload_digest,
            sha256(payload),
            RemoteOpsChannelInvalidationReasonV2::PayloadDigestMismatch,
        )
        .map_err(authenticated_wire_error)?;
        let payload = copy_bytes(payload).map_err(authenticated_wire_error)?;
        Ok(PendingReplayAuthenticatedRequestV2 {
            envelope: Self {
                context,
                sequence,
                request_id,
                method_class,
                payload_digest,
                request_mac,
                payload,
            },
            wire_digest: sha256(wire),
            wire_len: wire.len(),
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u16)]
pub enum ResponseDispositionV2 {
    Progress = 1,
    Complete = 2,
    Rejected = 3,
    Failed = 4,
}

impl ResponseDispositionV2 {
    const fn is_terminal(self) -> bool {
        !matches!(self, Self::Progress)
    }

    fn from_wire(value: u16) -> ProtocolResultV2<Self> {
        match value {
            1 => Ok(Self::Progress),
            2 => Ok(Self::Complete),
            3 => Ok(Self::Rejected),
            4 => Ok(Self::Failed),
            _ => Err(ProtocolErrorV2::new(
                RemoteOpsChannelInvalidationReasonV2::UnknownDisposition,
            )),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RemoteOpsAuthenticatedResponseV2 {
    context: SessionContextV2,
    sequence: u64,
    request_id: u64,
    request_wire_digest: ComputedWireDigestV2,
    disposition: ResponseDispositionV2,
    terminal: bool,
    payload_digest: ComputedWireDigestV2,
    response_mac: MacTagV2,
    payload: Vec<u8>,
}

struct PendingReplayAuthenticatedResponseV2 {
    envelope: RemoteOpsAuthenticatedResponseV2,
    wire_digest: ComputedWireDigestV2,
    wire_len: usize,
}

impl RemoteOpsAuthenticatedResponseV2 {
    #[allow(clippy::too_many_arguments)]
    fn new_signed(
        context: SessionContextV2,
        sequence: u64,
        request_id: u64,
        request_wire_digest: ComputedWireDigestV2,
        disposition: ResponseDispositionV2,
        payload: &[u8],
        key: &SessionResponseMacKeyV2,
    ) -> ProtocolResultV2<Self> {
        context.validate()?;
        require_nonzero_u64(sequence)?;
        require_nonzero_u64(request_id)?;
        validate_payload_len(payload.len())?;
        let terminal = disposition.is_terminal();
        let payload_digest = sha256(payload);
        let mut header = encode_response_header_fields(
            context,
            sequence,
            request_id,
            request_wire_digest,
            disposition as u16,
            terminal,
            payload.len(),
            payload_digest,
        )?;
        let response_mac = MacTagV2(compute_mac_chunks(
            &key.0,
            RESPONSE_MAC_DOMAIN,
            &[header.as_slice(), payload],
        ));
        let payload = copy_bytes(payload)?;
        header.bytes(&response_mac.0)?;
        header.bytes(&payload)?;
        validate_control_message_len(header.len())?;
        Ok(Self {
            context,
            sequence,
            request_id,
            request_wire_digest,
            disposition,
            terminal,
            payload_digest,
            response_mac,
            payload,
        })
    }

    pub const fn sequence(&self) -> u64 {
        self.sequence
    }

    pub const fn disposition(&self) -> ResponseDispositionV2 {
        self.disposition
    }

    pub const fn is_terminal(&self) -> bool {
        self.terminal
    }

    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    pub fn encode(&self) -> ProtocolResultV2<Vec<u8>> {
        let mut encoded = encode_response_header_fields(
            self.context,
            self.sequence,
            self.request_id,
            self.request_wire_digest,
            self.disposition as u16,
            self.terminal,
            self.payload.len(),
            self.payload_digest,
        )?;
        encoded.bytes(&self.response_mac.0)?;
        encoded.bytes(&self.payload)?;
        validate_control_message_len(encoded.len())?;
        Ok(encoded.finish())
    }

    fn decode_and_authenticate(
        wire: &[u8],
        key: &SessionResponseMacKeyV2,
        expected: &ResponseExpectationV2,
    ) -> Result<PendingReplayAuthenticatedResponseV2, WireAuthenticationErrorV2> {
        validate_control_message_len(wire.len())?;
        let mut decoder = DecoderV2::new(wire);
        decoder.expect_magic(RESPONSE_MAGIC)?;
        decoder.expect_version_flags()?;
        let context = decode_session_context(&mut decoder)?;
        let sequence = decoder.take_u64()?;
        let request_id = decoder.take_u64()?;
        let request_wire_digest = ComputedWireDigestV2(decoder.take_array_32()?);
        let disposition_wire = decoder.take_u16()?;
        let terminal_wire = decoder.take_u8()?;
        let payload_len = decoder.take_u32()? as usize;
        validate_payload_len(payload_len)?;
        let payload_digest = ComputedWireDigestV2(decoder.take_array_32()?);
        let mac_offset = decoder.offset();
        let response_mac = MacTagV2(decoder.take_array_32()?);
        let payload = decoder.take_exact(payload_len)?;
        decoder.finish()?;

        verify_mac_chunks_wire(
            &key.0,
            RESPONSE_MAC_DOMAIN,
            &[&wire[..mac_offset], payload],
            &response_mac.0,
            RemoteOpsChannelInvalidationReasonV2::ResponseMacMismatch,
        )?;
        validate_session_context(&context, &expected.context).map_err(authenticated_wire_error)?;
        require_nonzero_u64(sequence).map_err(authenticated_wire_error)?;
        require_nonzero_u64(request_id).map_err(authenticated_wire_error)?;
        if request_id != expected.request_id {
            return Err(WireAuthenticationErrorV2::Authenticated(
                RemoteOpsChannelInvalidationReasonV2::WrongRequestId,
            ));
        }
        compare_digest(
            request_wire_digest,
            expected.request_wire_digest,
            RemoteOpsChannelInvalidationReasonV2::WrongRequestDigest,
        )
        .map_err(authenticated_wire_error)?;
        let disposition =
            ResponseDispositionV2::from_wire(disposition_wire).map_err(authenticated_wire_error)?;
        let terminal = match terminal_wire {
            0 => false,
            1 => true,
            _ => {
                return Err(WireAuthenticationErrorV2::Authenticated(
                    RemoteOpsChannelInvalidationReasonV2::InvalidTerminalDisposition,
                ));
            }
        };
        if terminal != disposition.is_terminal() {
            return Err(WireAuthenticationErrorV2::Authenticated(
                RemoteOpsChannelInvalidationReasonV2::InvalidTerminalDisposition,
            ));
        }
        compare_digest(
            payload_digest,
            sha256(payload),
            RemoteOpsChannelInvalidationReasonV2::PayloadDigestMismatch,
        )
        .map_err(authenticated_wire_error)?;
        let payload = copy_bytes(payload).map_err(authenticated_wire_error)?;
        Ok(PendingReplayAuthenticatedResponseV2 {
            envelope: Self {
                context,
                sequence,
                request_id,
                request_wire_digest,
                disposition,
                terminal,
                payload_digest,
                response_mac,
                payload,
            },
            wire_digest: sha256(wire),
            wire_len: wire.len(),
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct TerminalAckUnsignedV2 {
    context: SessionContextV2,
    ack_sequence: u64,
    response_sequence: u64,
    request_wire_digest: ComputedWireDigestV2,
    response_wire_digest: ComputedWireDigestV2,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TerminalAckV2 {
    metadata: TerminalAckUnsignedV2,
    terminal_ack_mac: MacTagV2,
}

impl TerminalAckV2 {
    fn sign(
        metadata: TerminalAckUnsignedV2,
        key: &SessionTerminalAckMacKeyV2,
    ) -> ProtocolResultV2<Self> {
        metadata.context.validate()?;
        require_nonzero_u64(metadata.ack_sequence)?;
        require_nonzero_u64(metadata.response_sequence)?;
        let canonical = encode_terminal_ack_unsigned(&metadata)?.finish();
        Ok(Self {
            metadata,
            terminal_ack_mac: MacTagV2(compute_mac(&key.0, TERMINAL_ACK_MAC_DOMAIN, &canonical)),
        })
    }

    pub fn encode(&self) -> ProtocolResultV2<Vec<u8>> {
        let mut encoded = encode_terminal_ack_unsigned(&self.metadata)?;
        encoded.bytes(&self.terminal_ack_mac.0)?;
        validate_control_message_len(encoded.len())?;
        Ok(encoded.finish())
    }

    fn decode_and_verify(
        wire: &[u8],
        key: &SessionTerminalAckMacKeyV2,
        expected: TerminalAckExpectationV2,
    ) -> ProtocolResultV2<Self> {
        validate_control_message_len(wire.len())?;
        let mut decoder = DecoderV2::new(wire);
        decoder.expect_magic(TERMINAL_ACK_MAGIC)?;
        decoder.expect_version_flags()?;
        let metadata = TerminalAckUnsignedV2 {
            context: decode_session_context(&mut decoder)?,
            ack_sequence: decoder.take_u64()?,
            response_sequence: decoder.take_u64()?,
            request_wire_digest: ComputedWireDigestV2(decoder.take_array_32()?),
            response_wire_digest: ComputedWireDigestV2(decoder.take_array_32()?),
        };
        let terminal_ack_mac = MacTagV2(decoder.take_array_32()?);
        decoder.finish()?;
        let canonical = encode_terminal_ack_unsigned(&metadata)?.finish();
        verify_mac(
            &key.0,
            TERMINAL_ACK_MAC_DOMAIN,
            &canonical,
            &terminal_ack_mac.0,
            RemoteOpsChannelInvalidationReasonV2::TerminalAckMacMismatch,
        )?;
        validate_session_context(&metadata.context, &expected.context)?;
        require_nonzero_u64(metadata.ack_sequence)?;
        require_nonzero_u64(metadata.response_sequence)?;
        compare_u64(
            metadata.response_sequence,
            expected.response_sequence,
            RemoteOpsChannelInvalidationReasonV2::WrongResponseSequence,
        )?;
        compare_digest(
            metadata.request_wire_digest,
            expected.request_wire_digest,
            RemoteOpsChannelInvalidationReasonV2::WrongRequestDigest,
        )?;
        compare_digest(
            metadata.response_wire_digest,
            expected.response_wire_digest,
            RemoteOpsChannelInvalidationReasonV2::WrongResponseDigest,
        )?;
        Ok(Self {
            metadata,
            terminal_ack_mac,
        })
    }
}

#[derive(Clone, Copy)]
struct TerminalAckExpectationV2 {
    context: SessionContextV2,
    response_sequence: u64,
    request_wire_digest: ComputedWireDigestV2,
    response_wire_digest: ComputedWireDigestV2,
}

pub struct OutboundRequestV2 {
    wire: Vec<u8>,
    expectation: ResponseExpectationV2,
    session_seal: Rc<()>,
}

impl OutboundRequestV2 {
    pub fn wire(&self) -> &[u8] {
        &self.wire
    }

    pub const fn request_id(&self) -> u64 {
        self.expectation.request_id
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ResponseExpectationV2 {
    context: SessionContextV2,
    request_id: u64,
    request_wire_digest: ComputedWireDigestV2,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ControlFrameIngestStateV2 {
    NeedMore,
    FrameReady,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ControlFrameIngestV2 {
    pub consumed: usize,
    pub state: ControlFrameIngestStateV2,
}

pub struct ControlFrameDecoderV2 {
    prefix: [u8; 4],
    prefix_len: usize,
    expected_len: Option<usize>,
    payload: Vec<u8>,
    frame_ready: bool,
    invalidated: Option<ProtocolErrorV2>,
}

impl Default for ControlFrameDecoderV2 {
    fn default() -> Self {
        Self::new()
    }
}

impl ControlFrameDecoderV2 {
    pub const fn new() -> Self {
        Self {
            prefix: [0; 4],
            prefix_len: 0,
            expected_len: None,
            payload: Vec::new(),
            frame_ready: false,
            invalidated: None,
        }
    }

    pub fn ingest(&mut self, input: &[u8]) -> ProtocolResultV2<ControlFrameIngestV2> {
        if let Some(error) = self.invalidated {
            return Err(error);
        }
        if self.frame_ready {
            return self.fail(RemoteOpsChannelInvalidationReasonV2::FramePending);
        }

        let mut consumed = 0;
        while self.prefix_len < self.prefix.len() && consumed < input.len() {
            self.prefix[self.prefix_len] = input[consumed];
            self.prefix_len += 1;
            consumed += 1;
        }
        if self.prefix_len < self.prefix.len() {
            return Ok(ControlFrameIngestV2 {
                consumed,
                state: ControlFrameIngestStateV2::NeedMore,
            });
        }

        if self.expected_len.is_none() {
            let expected_len = u32::from_be_bytes(self.prefix) as usize;
            if expected_len == 0 {
                return self.fail(RemoteOpsChannelInvalidationReasonV2::EmptyFrame);
            }
            if expected_len > MAX_CONTROL_FRAME_BYTES {
                return self.fail(RemoteOpsChannelInvalidationReasonV2::LengthOverflow);
            }
            if self.payload.try_reserve_exact(expected_len).is_err() {
                return self.fail(RemoteOpsChannelInvalidationReasonV2::AllocationFailed);
            }
            self.expected_len = Some(expected_len);
        }

        let expected_len = self.expected_len.expect("frame length initialized");
        let remaining = expected_len.saturating_sub(self.payload.len());
        let available = input.len().saturating_sub(consumed);
        let take = core::cmp::min(remaining, available);
        if take != 0 {
            if self.payload.try_reserve(take).is_err() {
                return self.fail(RemoteOpsChannelInvalidationReasonV2::AllocationFailed);
            }
            self.payload
                .extend_from_slice(&input[consumed..consumed + take]);
            consumed += take;
        }
        if self.payload.len() == expected_len {
            self.frame_ready = true;
            Ok(ControlFrameIngestV2 {
                consumed,
                state: ControlFrameIngestStateV2::FrameReady,
            })
        } else {
            Ok(ControlFrameIngestV2 {
                consumed,
                state: ControlFrameIngestStateV2::NeedMore,
            })
        }
    }

    pub fn take_frame(&mut self) -> Option<Vec<u8>> {
        if !self.frame_ready || self.invalidated.is_some() {
            return None;
        }
        let mut frame = Vec::new();
        core::mem::swap(&mut frame, &mut self.payload);
        self.prefix = [0; 4];
        self.prefix_len = 0;
        self.expected_len = None;
        self.frame_ready = false;
        Some(frame)
    }

    pub fn finish(&mut self) -> ProtocolResultV2<()> {
        if let Some(error) = self.invalidated {
            return Err(error);
        }
        if self.frame_ready || self.prefix_len != 0 || self.expected_len.is_some() {
            return self.fail(RemoteOpsChannelInvalidationReasonV2::HalfCloseBeforeFrame);
        }
        Ok(())
    }

    fn fail<T>(&mut self, reason: RemoteOpsChannelInvalidationReasonV2) -> ProtocolResultV2<T> {
        Err(self.latch(reason))
    }

    fn latch(&mut self, reason: RemoteOpsChannelInvalidationReasonV2) -> ProtocolErrorV2 {
        let error = self
            .invalidated
            .unwrap_or_else(|| ProtocolErrorV2::new(reason));
        self.invalidated = Some(error);
        error
    }
}

pub fn encode_control_frame(message: &[u8]) -> ProtocolResultV2<Vec<u8>> {
    validate_control_message_len(message.len())?;
    let length = u32::try_from(message.len())
        .map_err(|_| ProtocolErrorV2::new(RemoteOpsChannelInvalidationReasonV2::LengthOverflow))?;
    let mut frame = Vec::new();
    frame.try_reserve_exact(4 + message.len()).map_err(|_| {
        ProtocolErrorV2::new(RemoteOpsChannelInvalidationReasonV2::AllocationFailed)
    })?;
    frame.extend_from_slice(&length.to_be_bytes());
    frame.extend_from_slice(message);
    Ok(frame)
}

#[derive(Clone, Copy)]
struct ReplayEntryV2 {
    sequence: u64,
    wire_digest: ComputedWireDigestV2,
    terminal: bool,
}

struct DirectionalReplayLedgerV2 {
    entries: VecDeque<ReplayEntryV2>,
    max_entries: usize,
    highest_sequence: Option<u64>,
    terminal_sequence: Option<u64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ReplayAdmissionV2 {
    Fresh,
    ExactDuplicate,
}

impl DirectionalReplayLedgerV2 {
    fn new(max_entries: usize) -> ProtocolResultV2<Self> {
        if max_entries == 0 || max_entries > MAX_REPLAY_LEDGER_ENTRIES {
            return Err(ProtocolErrorV2::new(
                RemoteOpsChannelInvalidationReasonV2::ReplayLedgerFull,
            ));
        }
        let mut entries = VecDeque::new();
        entries.try_reserve_exact(max_entries).map_err(|_| {
            ProtocolErrorV2::new(RemoteOpsChannelInvalidationReasonV2::AllocationFailed)
        })?;
        Ok(Self {
            entries,
            max_entries,
            highest_sequence: None,
            terminal_sequence: None,
        })
    }

    fn classify(
        &self,
        sequence: u64,
        wire_digest: ComputedWireDigestV2,
        terminal: bool,
    ) -> ProtocolResultV2<ReplayAdmissionV2> {
        require_nonzero_u64(sequence)?;
        if let Some(terminal_sequence) = self.terminal_sequence {
            if sequence > terminal_sequence {
                return Err(ProtocolErrorV2::new(if terminal {
                    RemoteOpsChannelInvalidationReasonV2::TerminalAfterTerminal
                } else {
                    RemoteOpsChannelInvalidationReasonV2::ProgressAfterTerminal
                }));
            }
        }
        if let Some(highest_sequence) = self.highest_sequence {
            if sequence <= highest_sequence {
                let Some(existing) = self.entries.iter().find(|entry| entry.sequence == sequence)
                else {
                    return Err(ProtocolErrorV2::new(
                        RemoteOpsChannelInvalidationReasonV2::SequenceReordered,
                    ));
                };
                if !constant_time_equal(existing.wire_digest.as_bytes(), wire_digest.as_bytes()) {
                    return Err(ProtocolErrorV2::new(
                        RemoteOpsChannelInvalidationReasonV2::DuplicateDigestMismatch,
                    ));
                }
                if existing.terminal != terminal {
                    return Err(ProtocolErrorV2::new(
                        RemoteOpsChannelInvalidationReasonV2::ContradictoryTerminal,
                    ));
                }
                return Ok(ReplayAdmissionV2::ExactDuplicate);
            }
            let Some(expected) = highest_sequence.checked_add(1) else {
                return Err(ProtocolErrorV2::new(
                    RemoteOpsChannelInvalidationReasonV2::SequenceExhausted,
                ));
            };
            if sequence != expected {
                return Err(ProtocolErrorV2::new(
                    RemoteOpsChannelInvalidationReasonV2::SequenceGap,
                ));
            }
        } else if sequence != 1 {
            return Err(ProtocolErrorV2::new(
                RemoteOpsChannelInvalidationReasonV2::SequenceGap,
            ));
        }
        if self.entries.len() >= self.max_entries {
            return Err(ProtocolErrorV2::new(
                RemoteOpsChannelInvalidationReasonV2::ReplayLedgerFull,
            ));
        }
        Ok(ReplayAdmissionV2::Fresh)
    }

    fn commit_fresh(&mut self, sequence: u64, wire_digest: ComputedWireDigestV2, terminal: bool) {
        self.entries.push_back(ReplayEntryV2 {
            sequence,
            wire_digest,
            terminal,
        });
        self.highest_sequence = Some(sequence);
        if terminal {
            self.terminal_sequence = Some(sequence);
        }
    }

    fn forget(&mut self, sequence: u64) -> bool {
        let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.sequence == sequence)
        else {
            return false;
        };
        self.entries.remove(index).is_some()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SessionInvalidationReceiptV2 {
    reason: RemoteOpsChannelInvalidationReasonV2,
    evidence_digest: ComputedWireDigestV2,
}

impl SessionInvalidationReceiptV2 {
    pub const fn reason(&self) -> RemoteOpsChannelInvalidationReasonV2 {
        self.reason
    }

    pub const fn evidence_digest(&self) -> ComputedWireDigestV2 {
        self.evidence_digest
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UnauthenticatedDropV2 {
    _sealed: (),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SessionAdmissionErrorV2 {
    UnauthenticatedDrop(UnauthenticatedDropV2),
    Invalidated(SessionInvalidationReceiptV2),
}

pub type SessionAdmissionResultV2<T> = Result<T, SessionAdmissionErrorV2>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuthenticatedSessionStateV2 {
    Active,
    ResponseMacCommitted,
    ResponseEnqueued,
    TerminalAcked,
    Closed,
    RetainedUnderCustody,
    Invalidated(SessionInvalidationReceiptV2),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LocalOnlyPreAuthEvidenceV2 {
    reason: RemoteOpsChannelInvalidationReasonV2,
    wire_digest: ComputedWireDigestV2,
}

impl LocalOnlyPreAuthEvidenceV2 {
    pub const fn reason(&self) -> RemoteOpsChannelInvalidationReasonV2 {
        self.reason
    }

    pub const fn wire_digest(&self) -> ComputedWireDigestV2 {
        self.wire_digest
    }

    pub const fn acceptance_eligible(&self) -> bool {
        false
    }

    pub const fn release_proof(&self) -> bool {
        false
    }
}

fn record_first_custody_loss(
    loss: &Cell<Option<ComputedWireDigestV2>>,
    wire_digest: ComputedWireDigestV2,
) {
    if loss.get().is_none() {
        loss.set(Some(wire_digest));
    }
}

/// Reference carried by an authenticated ArtifactControl request. The entire
/// manifest and its contents travel separately over the Task data plane.
pub const MAX_TASK_BUNDLE_BYTES: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TaskBundleErrorV1 {
    InvalidTaskId,
    InvalidTransferGeneration,
    BundleLength,
    WrongChannel,
    WrongMethod,
    NotCompleted,
    ReferenceMismatch,
}

/// The binary suffix of a canonical host Task ID, its current candidate
/// revision (zero is the base), and the independently expected transfer epoch.
/// The service supplies these from its Task record and its active transfer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TaskBundleTargetV1 {
    task: [u8; 32],
    revision: u64,
    generation: u64,
}

impl TaskBundleTargetV1 {
    pub fn new(task_id: &str, revision: u64, generation: u64) -> Result<Self, TaskBundleErrorV1> {
        let suffix = task_id
            .strip_prefix("task-")
            .filter(|suffix| suffix.len() == 64)
            .ok_or(TaskBundleErrorV1::InvalidTaskId)?;
        if generation == 0 {
            return Err(TaskBundleErrorV1::InvalidTransferGeneration);
        }
        let nibble = |byte| match byte {
            b'0'..=b'9' => Ok(byte - b'0'),
            b'a'..=b'f' => Ok(byte - b'a' + 10),
            _ => Err(TaskBundleErrorV1::InvalidTaskId),
        };
        let mut task = [0; 32];
        for (slot, pair) in task.iter_mut().zip(suffix.as_bytes().chunks_exact(2)) {
            *slot = (nibble(pair[0])? << 4) | nibble(pair[1])?;
        }
        Ok(Self {
            task,
            revision,
            generation,
        })
    }
}

/// Fixed-size input reference: exact Task, revision, transfer generation,
/// size and SHA-256 of the manifest and all file bytes as transferred.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TaskInputBundleReferenceV1([u8; 88]);

impl TaskInputBundleReferenceV1 {
    pub fn for_bytes(target: TaskBundleTargetV1, bytes: &[u8]) -> Result<Self, TaskBundleErrorV1> {
        Ok(Self(task_bundle_reference(b"TBI1", target, bytes)?))
    }
}

fn task_bundle_reference(
    kind: &[u8; 4],
    target: TaskBundleTargetV1,
    bytes: &[u8],
) -> Result<[u8; 88], TaskBundleErrorV1> {
    if bytes.is_empty() || bytes.len() > MAX_TASK_BUNDLE_BYTES {
        return Err(TaskBundleErrorV1::BundleLength);
    }
    let mut wire = [0; 88];
    wire[..4].copy_from_slice(kind);
    wire[4..36].copy_from_slice(&target.task);
    wire[36..44].copy_from_slice(&target.revision.to_be_bytes());
    wire[44..52].copy_from_slice(&target.generation.to_be_bytes());
    wire[52..56].copy_from_slice(&(bytes.len() as u32).to_be_bytes());
    wire[56..].copy_from_slice(sha256(bytes).as_bytes());
    Ok(wire)
}

/// Holds the original input alongside the authenticated request until its result
/// is saved. The authority owner supplies the current binding and Task target.
pub struct OutboundTaskExchangeV1 {
    request: OutboundRequestV2,
    input: TaskInputBundleReferenceV1,
}

impl OutboundTaskExchangeV1 {
    pub fn request(&self) -> &OutboundRequestV2 {
        &self.request
    }

    pub fn verify_result(
        &self,
        response: &FreshAuthenticatedResponseV2,
        active_channel: &RemoteOpsChannelBindingV2,
        current_target: TaskBundleTargetV1,
        current_input: &[u8],
        result: &[u8],
    ) -> Result<(), TaskBundleErrorV1> {
        let expected = &self.request.expectation;
        if !Rc::ptr_eq(&self.request.session_seal, &response.session_seal)
            || response.envelope.context.binding != *active_channel
            || response.envelope.request_wire_digest != expected.request_wire_digest
            || response.envelope.request_id != expected.request_id
        {
            return Err(TaskBundleErrorV1::WrongChannel);
        }
        if response.envelope.disposition != ResponseDispositionV2::Complete {
            return Err(TaskBundleErrorV1::NotCompleted);
        }
        if TaskInputBundleReferenceV1::for_bytes(current_target, current_input)? != self.input
            || response.envelope.payload()
                != task_bundle_reference(b"TBR1", current_target, result)?
        {
            return Err(TaskBundleErrorV1::ReferenceMismatch);
        }
        Ok(())
    }
}

impl AuthenticatedSessionV2 {
    pub fn is_bound_to(&self, channel: &RemoteOpsChannelBindingV2) -> bool {
        self.context.binding == *channel
    }

    pub fn create_task_exchange(
        &mut self,
        request_id: u64,
        input: TaskInputBundleReferenceV1,
    ) -> SessionAdmissionResultV2<OutboundTaskExchangeV1> {
        Ok(OutboundTaskExchangeV1 {
            request: self.create_task_input_request(request_id, &input)?,
            input,
        })
    }

    pub fn create_task_input_request(
        &mut self,
        request_id: u64,
        reference: &TaskInputBundleReferenceV1,
    ) -> SessionAdmissionResultV2<OutboundRequestV2> {
        self.create_request(request_id, MethodClassV2::ArtifactControl, &reference.0)
    }
}

impl RequestTransactionHandleV2 {
    /// Build the reference for a terminal Complete reply only after validating
    /// the input from the separate Task data plane against this transaction.
    pub fn task_result_reference(
        &self,
        active_channel: &RemoteOpsChannelBindingV2,
        target: TaskBundleTargetV1,
        input: &[u8],
        result: &[u8],
    ) -> Result<[u8; 88], TaskBundleErrorV1> {
        self.verify_task_input(active_channel, target, input)?;
        task_bundle_reference(b"TBR1", target, result)
    }

    /// Check the received data against this already admitted request and the
    /// service's independent activation and Task state, before file decoding.
    /// This grants no write or ACK and leaves terminal custody with the caller.
    pub fn verify_task_input(
        &self,
        active_channel: &RemoteOpsChannelBindingV2,
        target: TaskBundleTargetV1,
        bytes: &[u8],
    ) -> Result<(), TaskBundleErrorV1> {
        if self.envelope.context.binding != *active_channel {
            return Err(TaskBundleErrorV1::WrongChannel);
        }
        if self.envelope.method_class() != MethodClassV2::ArtifactControl {
            return Err(TaskBundleErrorV1::WrongMethod);
        }
        let expected = TaskInputBundleReferenceV1::for_bytes(target, bytes)?;
        if self.envelope.payload() != expected.0 {
            return Err(TaskBundleErrorV1::ReferenceMismatch);
        }
        Ok(())
    }
}

pub struct RequestTransactionHandleV2 {
    envelope: RemoteOpsAuthenticatedRequestV2,
    request_wire_digest: ComputedWireDigestV2,
    dispatch_custody_loss: Rc<Cell<Option<ComputedWireDigestV2>>>,
    session_seal: Rc<()>,
    custody_armed: bool,
}

impl RequestTransactionHandleV2 {
    pub fn request(&self) -> &RemoteOpsAuthenticatedRequestV2 {
        &self.envelope
    }
}

impl Drop for RequestTransactionHandleV2 {
    fn drop(&mut self) {
        if self.custody_armed {
            record_first_custody_loss(&self.dispatch_custody_loss, self.request_wire_digest);
        }
    }
}

pub struct InFlightRequestWaitHandleV2 {
    sequence: u64,
    request_wire_digest: ComputedWireDigestV2,
    session_seal: Rc<()>,
}

pub struct CommittedResponseReplayHandleV2 {
    sequence: u64,
    request_wire_digest: ComputedWireDigestV2,
    response_wire_digest: ComputedWireDigestV2,
    session_seal: Rc<()>,
}

pub enum DuplicateRequestResolutionV2 {
    InFlight(InFlightRequestWaitHandleV2),
    Committed(CommittedResponseReplayHandleV2),
}

pub enum AuthenticatedRequestAdmissionV2 {
    Fresh(RequestTransactionHandleV2),
    ExactDuplicate(DuplicateRequestResolutionV2),
}

pub struct FreshAuthenticatedResponseV2 {
    envelope: RemoteOpsAuthenticatedResponseV2,
    wire: Vec<u8>,
    wire_digest: ComputedWireDigestV2,
    session_seal: Rc<()>,
    result_custody_loss: Rc<Cell<Option<ComputedWireDigestV2>>>,
    custody_armed: bool,
}

impl FreshAuthenticatedResponseV2 {
    pub const fn response(&self) -> &RemoteOpsAuthenticatedResponseV2 {
        &self.envelope
    }

    pub fn wire(&self) -> &[u8] {
        &self.wire
    }
}

impl Drop for FreshAuthenticatedResponseV2 {
    fn drop(&mut self) {
        if self.custody_armed {
            record_first_custody_loss(&self.result_custody_loss, self.wire_digest);
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ExactDuplicateAuthenticatedResponseV2 {
    sequence: u64,
    request_id: u64,
    disposition: ResponseDispositionV2,
    terminal: bool,
    payload_digest: ComputedWireDigestV2,
    wire_digest: ComputedWireDigestV2,
}

impl ExactDuplicateAuthenticatedResponseV2 {
    pub const fn sequence(&self) -> u64 {
        self.sequence
    }

    pub const fn request_id(&self) -> u64 {
        self.request_id
    }

    pub const fn disposition(&self) -> ResponseDispositionV2 {
        self.disposition
    }

    pub const fn is_terminal(&self) -> bool {
        self.terminal
    }

    pub const fn payload_digest(&self) -> ComputedWireDigestV2 {
        self.payload_digest
    }

    pub const fn wire_digest(&self) -> ComputedWireDigestV2 {
        self.wire_digest
    }
}

pub enum AuthenticatedResponseAdmissionV2 {
    Fresh(FreshAuthenticatedResponseV2),
    ExactDuplicate(ExactDuplicateAuthenticatedResponseV2),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TerminalPhaseV2 {
    ResponseMacCommitted,
    ResponseEnqueued,
    TerminalAcked,
    Closed,
    RetainedUnderCustody,
}

struct CommittedTerminalResultV2 {
    wire: Vec<u8>,
    wire_digest: ComputedWireDigestV2,
    phase: TerminalPhaseV2,
}

enum RequestResultCustodyV2 {
    InFlight,
    Committed(CommittedTerminalResultV2),
}

struct RequestResultEntryV2 {
    sequence: u64,
    request_wire_digest: ComputedWireDigestV2,
    custody: RequestResultCustodyV2,
}

pub struct CommittedProgressResponseHandleV2 {
    wire: Vec<u8>,
    wire_digest: ComputedWireDigestV2,
    session_seal: Rc<()>,
    result_custody_loss: Rc<Cell<Option<ComputedWireDigestV2>>>,
    custody_armed: bool,
}

impl CommittedProgressResponseHandleV2 {
    pub fn wire(&self) -> &[u8] {
        &self.wire
    }

    pub const fn wire_digest(&self) -> ComputedWireDigestV2 {
        self.wire_digest
    }
}

impl Drop for CommittedProgressResponseHandleV2 {
    fn drop(&mut self) {
        if self.custody_armed {
            record_first_custody_loss(&self.result_custody_loss, self.wire_digest);
        }
    }
}

pub struct CommittedResponseHandleV2 {
    sequence: u64,
    response_sequence: u64,
    request_wire_digest: ComputedWireDigestV2,
    response_wire_digest: ComputedWireDigestV2,
    session_seal: Rc<()>,
    result_custody_loss: Rc<Cell<Option<ComputedWireDigestV2>>>,
    custody_armed: bool,
}

impl Drop for CommittedResponseHandleV2 {
    fn drop(&mut self) {
        if self.custody_armed {
            record_first_custody_loss(&self.result_custody_loss, self.response_wire_digest);
        }
    }
}

pub struct EnqueuedResponseHandleV2 {
    sequence: u64,
    response_sequence: u64,
    request_wire_digest: ComputedWireDigestV2,
    response_wire_digest: ComputedWireDigestV2,
    session_seal: Rc<()>,
    result_custody_loss: Rc<Cell<Option<ComputedWireDigestV2>>>,
    custody_armed: bool,
}

impl Drop for EnqueuedResponseHandleV2 {
    fn drop(&mut self) {
        if self.custody_armed {
            record_first_custody_loss(&self.result_custody_loss, self.response_wire_digest);
        }
    }
}

pub struct TerminalAckedHandleV2 {
    sequence: u64,
    request_wire_digest: ComputedWireDigestV2,
    response_wire_digest: ComputedWireDigestV2,
    session_seal: Rc<()>,
    result_custody_loss: Rc<Cell<Option<ComputedWireDigestV2>>>,
    custody_armed: bool,
}

impl Drop for TerminalAckedHandleV2 {
    fn drop(&mut self) {
        if self.custody_armed {
            record_first_custody_loss(&self.result_custody_loss, self.response_wire_digest);
        }
    }
}

/// Host-side custody after the terminal ACK MAC is committed and before the
/// exact ACK wire is enqueued.
///
/// ```compile_fail
/// # use remoteops_auth_protocol::*;
/// # fn cannot_close(
/// #     session: &mut AuthenticatedSessionV2,
/// #     handle: CommittedTerminalAckHandleV2,
/// # ) {
/// let _ = session.close_received_terminal(handle, TerminalCloseDispositionV2::Closed);
/// # }
/// ```
pub struct CommittedTerminalAckHandleV2 {
    ack_wire: Vec<u8>,
    ack_wire_digest: ComputedWireDigestV2,
    response_wire: Vec<u8>,
    response_wire_digest: ComputedWireDigestV2,
    session_seal: Rc<()>,
    result_custody_loss: Rc<Cell<Option<ComputedWireDigestV2>>>,
    custody_armed: bool,
}

impl CommittedTerminalAckHandleV2 {
    pub fn ack_wire(&self) -> &[u8] {
        &self.ack_wire
    }
}

impl Drop for CommittedTerminalAckHandleV2 {
    fn drop(&mut self) {
        if self.custody_armed {
            record_first_custody_loss(&self.result_custody_loss, self.ack_wire_digest);
        }
    }
}

pub struct ReceivedTerminalAckedHandleV2 {
    wire: Vec<u8>,
    wire_digest: ComputedWireDigestV2,
    session_seal: Rc<()>,
    result_custody_loss: Rc<Cell<Option<ComputedWireDigestV2>>>,
    custody_armed: bool,
}

impl Drop for ReceivedTerminalAckedHandleV2 {
    fn drop(&mut self) {
        if self.custody_armed {
            record_first_custody_loss(&self.result_custody_loss, self.wire_digest);
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TerminalCloseDispositionV2 {
    Closed,
    RetainedUnderCustody,
}

struct RetainedTerminalResponseV2 {
    wire: Vec<u8>,
    wire_digest: ComputedWireDigestV2,
}

pub struct CommittedResponseViewV2<'a> {
    wire: &'a [u8],
    wire_digest: ComputedWireDigestV2,
}

impl<'a> CommittedResponseViewV2<'a> {
    pub const fn wire(&self) -> &'a [u8] {
        self.wire
    }

    pub const fn wire_digest(&self) -> ComputedWireDigestV2 {
        self.wire_digest
    }
}

/// An authenticated session has no public raw-context constructor. The only
/// public origin is `SessionBoundV2::into_authenticated_session`.
///
/// ```compile_fail
/// use remoteops_auth_protocol::AuthenticatedSessionV2;
/// let _ = AuthenticatedSessionV2::new();
/// ```
pub struct AuthenticatedSessionV2 {
    context: SessionContextV2,
    role: SessionRoleV2,
    request_key: SessionRequestMacKeyV2,
    response_key: SessionResponseMacKeyV2,
    terminal_ack_key: SessionTerminalAckMacKeyV2,
    state: AuthenticatedSessionStateV2,
    session_seal: Rc<()>,
    dispatch_custody_loss: Rc<Cell<Option<ComputedWireDigestV2>>>,
    result_custody_loss: Rc<Cell<Option<ComputedWireDigestV2>>>,
    request_replay: DirectionalReplayLedgerV2,
    response_replay: DirectionalReplayLedgerV2,
    terminal_ack_replay: DirectionalReplayLedgerV2,
    request_results: VecDeque<RequestResultEntryV2>,
    max_in_flight_bytes: usize,
    max_in_flight_requests: usize,
    aggregate_bytes: usize,
    in_flight_requests: usize,
    next_outbound_request_sequence: u64,
    next_outbound_response_sequence: u64,
    next_outbound_terminal_ack_sequence: u64,
    outbound_request_created: bool,
    retained_terminal_response: Option<RetainedTerminalResponseV2>,
    last_local_preauth_evidence: Option<LocalOnlyPreAuthEvidenceV2>,
}

impl AuthenticatedSessionV2 {
    fn from_bound_with_limits(
        bound: SessionBoundV2,
        max_replay_entries: usize,
        max_in_flight_bytes: usize,
        max_in_flight_requests: usize,
    ) -> ProtocolResultV2<Self> {
        if max_in_flight_bytes == 0
            || max_in_flight_bytes > MAX_IN_FLIGHT_BYTES
            || max_in_flight_requests == 0
            || max_in_flight_requests > MAX_IN_FLIGHT_REQUESTS
        {
            return Err(ProtocolErrorV2::new(
                RemoteOpsChannelInvalidationReasonV2::InFlightByteLimit,
            ));
        }
        let request_replay = DirectionalReplayLedgerV2::new(max_replay_entries)?;
        let response_replay = DirectionalReplayLedgerV2::new(max_replay_entries)?;
        let terminal_ack_replay = DirectionalReplayLedgerV2::new(1)?;
        let mut request_results = VecDeque::new();
        request_results
            .try_reserve_exact(max_replay_entries)
            .map_err(|_| {
                ProtocolErrorV2::new(RemoteOpsChannelInvalidationReasonV2::AllocationFailed)
            })?;
        Ok(Self {
            context: bound.context,
            role: bound.role,
            request_key: bound.request_key,
            response_key: bound.response_key,
            terminal_ack_key: bound.terminal_ack_key,
            state: AuthenticatedSessionStateV2::Active,
            session_seal: Rc::new(()),
            dispatch_custody_loss: Rc::new(Cell::new(None)),
            result_custody_loss: Rc::new(Cell::new(None)),
            request_replay,
            response_replay,
            terminal_ack_replay,
            request_results,
            max_in_flight_bytes,
            max_in_flight_requests,
            aggregate_bytes: 0,
            in_flight_requests: 0,
            next_outbound_request_sequence: 1,
            next_outbound_response_sequence: 1,
            next_outbound_terminal_ack_sequence: 1,
            outbound_request_created: false,
            retained_terminal_response: None,
            last_local_preauth_evidence: None,
        })
    }

    pub fn state(&self) -> AuthenticatedSessionStateV2 {
        if matches!(self.state, AuthenticatedSessionStateV2::Invalidated(_)) {
            return self.state;
        }
        if let Some(digest) = self.dispatch_custody_loss.get() {
            return AuthenticatedSessionStateV2::Invalidated(session_invalidation_receipt(
                RemoteOpsChannelInvalidationReasonV2::DispatchCustodyLost,
                digest,
            ));
        }
        if let Some(digest) = self.result_custody_loss.get() {
            return AuthenticatedSessionStateV2::Invalidated(session_invalidation_receipt(
                RemoteOpsChannelInvalidationReasonV2::ResultCustodyLost,
                digest,
            ));
        }
        self.state
    }

    pub fn take_local_preauth_evidence(&mut self) -> Option<LocalOnlyPreAuthEvidenceV2> {
        self.last_local_preauth_evidence.take()
    }

    pub fn create_request(
        &mut self,
        request_id: u64,
        method_class: MethodClassV2,
        payload: &[u8],
    ) -> SessionAdmissionResultV2<OutboundRequestV2> {
        self.sync_custody_loss()?;
        self.require_role(SessionRoleV2::Host)?;
        self.require_active()?;
        if self.outbound_request_created {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::InFlightRequestLimit,
                    sha256(payload),
                ),
            ));
        }
        let sequence = self.next_outbound_request_sequence;
        let request = match RemoteOpsAuthenticatedRequestV2::new_signed(
            self.context,
            sequence,
            request_id,
            method_class,
            payload,
            &self.request_key,
        ) {
            Ok(request) => request,
            Err(error) => {
                return Err(SessionAdmissionErrorV2::Invalidated(
                    self.latch_invalidation(error.reason, sha256(payload)),
                ));
            }
        };
        let wire = match request.encode() {
            Ok(wire) => wire,
            Err(error) => {
                return Err(SessionAdmissionErrorV2::Invalidated(
                    self.latch_invalidation(error.reason, sha256(payload)),
                ));
            }
        };
        let request_wire_digest = sha256(&wire);
        let Some(new_aggregate_bytes) = self.aggregate_bytes.checked_add(wire.len()) else {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::InFlightByteLimit,
                    request_wire_digest,
                ),
            ));
        };
        if new_aggregate_bytes > self.max_in_flight_bytes {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::InFlightByteLimit,
                    request_wire_digest,
                ),
            ));
        }
        let Some(next_sequence) = sequence.checked_add(1) else {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::SequenceExhausted,
                    request_wire_digest,
                ),
            ));
        };
        self.aggregate_bytes = new_aggregate_bytes;
        self.next_outbound_request_sequence = next_sequence;
        self.outbound_request_created = true;
        Ok(OutboundRequestV2 {
            wire,
            expectation: ResponseExpectationV2 {
                context: self.context,
                request_id,
                request_wire_digest,
            },
            session_seal: Rc::clone(&self.session_seal),
        })
    }

    pub fn admit_request_wire(
        &mut self,
        wire: &[u8],
    ) -> SessionAdmissionResultV2<AuthenticatedRequestAdmissionV2> {
        self.sync_custody_loss()?;
        self.require_role(SessionRoleV2::Guest)?;
        if matches!(
            self.state,
            AuthenticatedSessionStateV2::Closed | AuthenticatedSessionStateV2::Invalidated(_)
        ) {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::SessionClosed,
                    sha256(wire),
                ),
            ));
        }
        let wire_digest = sha256(wire);
        let pending = match RemoteOpsAuthenticatedRequestV2::decode_and_authenticate(
            wire,
            &self.request_key,
            self.context,
        ) {
            Ok(pending) => pending,
            Err(WireAuthenticationErrorV2::Unauthenticated(reason)) => {
                self.record_preauth_drop(reason, wire_digest);
                return Err(SessionAdmissionErrorV2::UnauthenticatedDrop(
                    UnauthenticatedDropV2 { _sealed: () },
                ));
            }
            Err(WireAuthenticationErrorV2::Authenticated(reason)) => {
                return Err(SessionAdmissionErrorV2::Invalidated(
                    self.latch_invalidation(reason, wire_digest),
                ));
            }
        };
        let sequence = pending.envelope.sequence;
        let admission = match self
            .request_replay
            .classify(sequence, pending.wire_digest, false)
        {
            Ok(admission) => admission,
            Err(error) => {
                return Err(SessionAdmissionErrorV2::Invalidated(
                    self.latch_invalidation(error.reason, pending.wire_digest),
                ));
            }
        };
        if admission == ReplayAdmissionV2::ExactDuplicate {
            return Ok(AuthenticatedRequestAdmissionV2::ExactDuplicate(
                self.resolve_duplicate(sequence, pending.wire_digest)?,
            ));
        }
        if self.state != AuthenticatedSessionStateV2::Active {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::TerminalAfterTerminal,
                    pending.wire_digest,
                ),
            ));
        }
        let Some(new_in_flight_requests) = self.in_flight_requests.checked_add(1) else {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::InFlightRequestLimit,
                    pending.wire_digest,
                ),
            ));
        };
        if new_in_flight_requests > self.max_in_flight_requests {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::InFlightRequestLimit,
                    pending.wire_digest,
                ),
            ));
        }
        let Some(new_aggregate_bytes) = self.aggregate_bytes.checked_add(pending.wire_len) else {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::InFlightByteLimit,
                    pending.wire_digest,
                ),
            ));
        };
        if new_aggregate_bytes > self.max_in_flight_bytes {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::InFlightByteLimit,
                    pending.wire_digest,
                ),
            ));
        }

        self.request_replay
            .commit_fresh(sequence, pending.wire_digest, false);
        self.request_results.push_back(RequestResultEntryV2 {
            sequence,
            request_wire_digest: pending.wire_digest,
            custody: RequestResultCustodyV2::InFlight,
        });
        self.aggregate_bytes = new_aggregate_bytes;
        self.in_flight_requests = new_in_flight_requests;
        Ok(AuthenticatedRequestAdmissionV2::Fresh(
            RequestTransactionHandleV2 {
                envelope: pending.envelope,
                request_wire_digest: pending.wire_digest,
                dispatch_custody_loss: Rc::clone(&self.dispatch_custody_loss),
                session_seal: Rc::clone(&self.session_seal),
                custody_armed: true,
            },
        ))
    }

    pub fn poll_duplicate_request(
        &mut self,
        wait: InFlightRequestWaitHandleV2,
    ) -> SessionAdmissionResultV2<DuplicateRequestResolutionV2> {
        self.sync_custody_loss()?;
        if !Rc::ptr_eq(&wait.session_seal, &self.session_seal) {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::ForeignSessionCustody,
                    wait.request_wire_digest,
                ),
            ));
        }
        self.resolve_duplicate(wait.sequence, wait.request_wire_digest)
    }

    pub fn commit_progress_response(
        &mut self,
        transaction: &RequestTransactionHandleV2,
        payload: &[u8],
    ) -> SessionAdmissionResultV2<CommittedProgressResponseHandleV2> {
        self.sync_custody_loss()?;
        self.require_role(SessionRoleV2::Guest)?;
        if !Rc::ptr_eq(&transaction.session_seal, &self.session_seal) {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::ForeignSessionCustody,
                    transaction.request_wire_digest,
                ),
            ));
        }
        self.require_active()?;
        let Some(index) = self.request_result_index(
            transaction.envelope.sequence,
            transaction.request_wire_digest,
        ) else {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::ReplayEntryUnavailable,
                    transaction.request_wire_digest,
                ),
            ));
        };
        if !matches!(
            self.request_results[index].custody,
            RequestResultCustodyV2::InFlight
        ) {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::DuplicateTerminal,
                    transaction.request_wire_digest,
                ),
            ));
        }
        let response_sequence = self.next_outbound_response_sequence;
        let response = match RemoteOpsAuthenticatedResponseV2::new_signed(
            self.context,
            response_sequence,
            transaction.envelope.request_id,
            transaction.request_wire_digest,
            ResponseDispositionV2::Progress,
            payload,
            &self.response_key,
        ) {
            Ok(response) => response,
            Err(error) => {
                return Err(SessionAdmissionErrorV2::Invalidated(
                    self.latch_invalidation(error.reason, transaction.request_wire_digest),
                ));
            }
        };
        let wire = match response.encode() {
            Ok(wire) => wire,
            Err(error) => {
                return Err(SessionAdmissionErrorV2::Invalidated(
                    self.latch_invalidation(error.reason, transaction.request_wire_digest),
                ));
            }
        };
        let wire_digest = sha256(&wire);
        let Some(new_aggregate_bytes) = self.aggregate_bytes.checked_add(wire.len()) else {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::InFlightByteLimit,
                    wire_digest,
                ),
            ));
        };
        if new_aggregate_bytes > self.max_in_flight_bytes {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::InFlightByteLimit,
                    wire_digest,
                ),
            ));
        }
        let Some(next_response_sequence) = response_sequence.checked_add(1) else {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::SequenceExhausted,
                    wire_digest,
                ),
            ));
        };
        self.aggregate_bytes = new_aggregate_bytes;
        self.next_outbound_response_sequence = next_response_sequence;
        Ok(CommittedProgressResponseHandleV2 {
            wire,
            wire_digest,
            session_seal: Rc::clone(&self.session_seal),
            result_custody_loss: Rc::clone(&self.result_custody_loss),
            custody_armed: true,
        })
    }

    pub fn mark_progress_response_enqueued(
        &mut self,
        mut handle: CommittedProgressResponseHandleV2,
    ) -> SessionAdmissionResultV2<()> {
        self.sync_custody_loss()?;
        self.require_role(SessionRoleV2::Guest)?;
        self.require_active()?;
        if !Rc::ptr_eq(&handle.session_seal, &self.session_seal) {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::ForeignSessionCustody,
                    handle.wire_digest,
                ),
            ));
        }
        let Some(new_aggregate_bytes) = self.aggregate_bytes.checked_sub(handle.wire.len()) else {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::ResultCustodyLost,
                    handle.wire_digest,
                ),
            ));
        };
        handle.custody_armed = false;
        self.aggregate_bytes = new_aggregate_bytes;
        Ok(())
    }

    pub fn commit_terminal_response(
        &mut self,
        mut transaction: RequestTransactionHandleV2,
        disposition: ResponseDispositionV2,
        payload: &[u8],
    ) -> SessionAdmissionResultV2<CommittedResponseHandleV2> {
        self.sync_custody_loss()?;
        self.require_role(SessionRoleV2::Guest)?;
        if !Rc::ptr_eq(&transaction.session_seal, &self.session_seal) {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::ForeignSessionCustody,
                    transaction.request_wire_digest,
                ),
            ));
        }
        if !disposition.is_terminal() {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::InvalidTerminalDisposition,
                    transaction.request_wire_digest,
                ),
            ));
        }
        self.require_active()?;
        let Some(index) = self.request_result_index(
            transaction.envelope.sequence,
            transaction.request_wire_digest,
        ) else {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::ReplayEntryUnavailable,
                    transaction.request_wire_digest,
                ),
            ));
        };
        if !matches!(
            self.request_results[index].custody,
            RequestResultCustodyV2::InFlight
        ) {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::DuplicateTerminal,
                    transaction.request_wire_digest,
                ),
            ));
        }

        let response_sequence = self.next_outbound_response_sequence;
        let response = match RemoteOpsAuthenticatedResponseV2::new_signed(
            self.context,
            response_sequence,
            transaction.envelope.request_id,
            transaction.request_wire_digest,
            disposition,
            payload,
            &self.response_key,
        ) {
            Ok(response) => response,
            Err(error) => {
                return Err(SessionAdmissionErrorV2::Invalidated(
                    self.latch_invalidation(error.reason, transaction.request_wire_digest),
                ));
            }
        };
        let response_wire = match response.encode() {
            Ok(wire) => wire,
            Err(error) => {
                return Err(SessionAdmissionErrorV2::Invalidated(
                    self.latch_invalidation(error.reason, transaction.request_wire_digest),
                ));
            }
        };
        let response_wire_digest = sha256(&response_wire);
        let Some(new_aggregate_bytes) = self.aggregate_bytes.checked_add(response_wire.len())
        else {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::InFlightByteLimit,
                    response_wire_digest,
                ),
            ));
        };
        if new_aggregate_bytes > self.max_in_flight_bytes {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::InFlightByteLimit,
                    response_wire_digest,
                ),
            ));
        }
        let Some(next_response_sequence) = response_sequence.checked_add(1) else {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::SequenceExhausted,
                    response_wire_digest,
                ),
            ));
        };
        let Some(new_in_flight_requests) = self.in_flight_requests.checked_sub(1) else {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::ResultCustodyLost,
                    transaction.request_wire_digest,
                ),
            ));
        };

        transaction.custody_armed = false;
        self.request_results[index].custody =
            RequestResultCustodyV2::Committed(CommittedTerminalResultV2 {
                wire: response_wire,
                wire_digest: response_wire_digest,
                phase: TerminalPhaseV2::ResponseMacCommitted,
            });
        self.aggregate_bytes = new_aggregate_bytes;
        self.in_flight_requests = new_in_flight_requests;
        self.next_outbound_response_sequence = next_response_sequence;
        self.state = AuthenticatedSessionStateV2::ResponseMacCommitted;
        Ok(CommittedResponseHandleV2 {
            sequence: transaction.envelope.sequence,
            response_sequence,
            request_wire_digest: transaction.request_wire_digest,
            response_wire_digest,
            session_seal: Rc::clone(&self.session_seal),
            result_custody_loss: Rc::clone(&self.result_custody_loss),
            custody_armed: true,
        })
    }

    pub fn committed_response_wire<'a>(
        &'a mut self,
        handle: &CommittedResponseHandleV2,
    ) -> SessionAdmissionResultV2<CommittedResponseViewV2<'a>> {
        self.sync_custody_loss()?;
        self.committed_response_view(
            handle.sequence,
            handle.request_wire_digest,
            handle.response_wire_digest,
            &handle.session_seal,
        )
    }

    pub fn replayed_response_wire<'a>(
        &'a mut self,
        handle: &CommittedResponseReplayHandleV2,
    ) -> SessionAdmissionResultV2<CommittedResponseViewV2<'a>> {
        self.sync_custody_loss()?;
        self.committed_response_view(
            handle.sequence,
            handle.request_wire_digest,
            handle.response_wire_digest,
            &handle.session_seal,
        )
    }

    pub fn mark_response_enqueued(
        &mut self,
        mut handle: CommittedResponseHandleV2,
    ) -> SessionAdmissionResultV2<EnqueuedResponseHandleV2> {
        self.sync_custody_loss()?;
        self.require_terminal_transition(
            AuthenticatedSessionStateV2::ResponseMacCommitted,
            handle.response_wire_digest,
        )?;
        self.update_terminal_phase(
            handle.sequence,
            handle.request_wire_digest,
            handle.response_wire_digest,
            &handle.session_seal,
            TerminalPhaseV2::ResponseMacCommitted,
            TerminalPhaseV2::ResponseEnqueued,
        )?;
        handle.custody_armed = false;
        self.state = AuthenticatedSessionStateV2::ResponseEnqueued;
        Ok(EnqueuedResponseHandleV2 {
            sequence: handle.sequence,
            response_sequence: handle.response_sequence,
            request_wire_digest: handle.request_wire_digest,
            response_wire_digest: handle.response_wire_digest,
            session_seal: Rc::clone(&handle.session_seal),
            result_custody_loss: Rc::clone(&self.result_custody_loss),
            custody_armed: true,
        })
    }

    pub fn admit_terminal_ack_wire(
        &mut self,
        mut handle: EnqueuedResponseHandleV2,
        ack_wire: &[u8],
    ) -> SessionAdmissionResultV2<TerminalAckedHandleV2> {
        self.sync_custody_loss()?;
        self.require_role(SessionRoleV2::Guest)?;
        self.require_terminal_transition(
            AuthenticatedSessionStateV2::ResponseEnqueued,
            handle.response_wire_digest,
        )?;
        if !Rc::ptr_eq(&handle.session_seal, &self.session_seal) {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::ForeignSessionCustody,
                    handle.response_wire_digest,
                ),
            ));
        }
        let ack = match TerminalAckV2::decode_and_verify(
            ack_wire,
            &self.terminal_ack_key,
            TerminalAckExpectationV2 {
                context: self.context,
                response_sequence: handle.response_sequence,
                request_wire_digest: handle.request_wire_digest,
                response_wire_digest: handle.response_wire_digest,
            },
        ) {
            Ok(ack) => ack,
            Err(error) => {
                return Err(SessionAdmissionErrorV2::Invalidated(
                    self.latch_invalidation(error.reason, sha256(ack_wire)),
                ));
            }
        };
        let ack_wire_digest = sha256(ack_wire);
        let admission = match self.terminal_ack_replay.classify(
            ack.metadata.ack_sequence,
            ack_wire_digest,
            true,
        ) {
            Ok(admission) => admission,
            Err(error) => {
                return Err(SessionAdmissionErrorV2::Invalidated(
                    self.latch_invalidation(error.reason, ack_wire_digest),
                ));
            }
        };
        if admission == ReplayAdmissionV2::ExactDuplicate {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::DuplicateTerminal,
                    ack_wire_digest,
                ),
            ));
        }
        self.update_terminal_phase(
            handle.sequence,
            handle.request_wire_digest,
            handle.response_wire_digest,
            &handle.session_seal,
            TerminalPhaseV2::ResponseEnqueued,
            TerminalPhaseV2::TerminalAcked,
        )?;
        self.terminal_ack_replay
            .commit_fresh(ack.metadata.ack_sequence, ack_wire_digest, true);
        handle.custody_armed = false;
        self.state = AuthenticatedSessionStateV2::TerminalAcked;
        Ok(TerminalAckedHandleV2 {
            sequence: handle.sequence,
            request_wire_digest: handle.request_wire_digest,
            response_wire_digest: handle.response_wire_digest,
            session_seal: Rc::clone(&handle.session_seal),
            result_custody_loss: Rc::clone(&self.result_custody_loss),
            custody_armed: true,
        })
    }

    pub fn close_sent_terminal(
        &mut self,
        mut handle: TerminalAckedHandleV2,
        disposition: TerminalCloseDispositionV2,
    ) -> SessionAdmissionResultV2<()> {
        self.sync_custody_loss()?;
        self.require_terminal_transition(
            AuthenticatedSessionStateV2::TerminalAcked,
            handle.response_wire_digest,
        )?;
        let (phase, state) = match disposition {
            TerminalCloseDispositionV2::Closed => {
                (TerminalPhaseV2::Closed, AuthenticatedSessionStateV2::Closed)
            }
            TerminalCloseDispositionV2::RetainedUnderCustody => (
                TerminalPhaseV2::RetainedUnderCustody,
                AuthenticatedSessionStateV2::RetainedUnderCustody,
            ),
        };
        self.update_terminal_phase(
            handle.sequence,
            handle.request_wire_digest,
            handle.response_wire_digest,
            &handle.session_seal,
            TerminalPhaseV2::TerminalAcked,
            phase,
        )?;
        handle.custody_armed = false;
        self.state = state;
        Ok(())
    }

    pub fn admit_response_wire(
        &mut self,
        wire: &[u8],
        request: &OutboundRequestV2,
    ) -> SessionAdmissionResultV2<AuthenticatedResponseAdmissionV2> {
        self.sync_custody_loss()?;
        self.require_role(SessionRoleV2::Host)?;
        if !Rc::ptr_eq(&request.session_seal, &self.session_seal) {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::ForeignSessionCustody,
                    sha256(wire),
                ),
            ));
        }
        if matches!(
            self.state,
            AuthenticatedSessionStateV2::Closed
                | AuthenticatedSessionStateV2::RetainedUnderCustody
                | AuthenticatedSessionStateV2::Invalidated(_)
        ) {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::SessionClosed,
                    sha256(wire),
                ),
            ));
        }
        let wire_digest = sha256(wire);
        let pending = match RemoteOpsAuthenticatedResponseV2::decode_and_authenticate(
            wire,
            &self.response_key,
            &request.expectation,
        ) {
            Ok(pending) => pending,
            Err(WireAuthenticationErrorV2::Unauthenticated(reason)) => {
                self.record_preauth_drop(reason, wire_digest);
                return Err(SessionAdmissionErrorV2::UnauthenticatedDrop(
                    UnauthenticatedDropV2 { _sealed: () },
                ));
            }
            Err(WireAuthenticationErrorV2::Authenticated(reason)) => {
                return Err(SessionAdmissionErrorV2::Invalidated(
                    self.latch_invalidation(reason, wire_digest),
                ));
            }
        };
        let terminal = pending.envelope.terminal;
        let admission = match self.response_replay.classify(
            pending.envelope.sequence,
            pending.wire_digest,
            terminal,
        ) {
            Ok(admission) => admission,
            Err(error) => {
                return Err(SessionAdmissionErrorV2::Invalidated(
                    self.latch_invalidation(error.reason, pending.wire_digest),
                ));
            }
        };
        if admission == ReplayAdmissionV2::ExactDuplicate {
            return Ok(AuthenticatedResponseAdmissionV2::ExactDuplicate(
                ExactDuplicateAuthenticatedResponseV2 {
                    sequence: pending.envelope.sequence,
                    request_id: pending.envelope.request_id,
                    disposition: pending.envelope.disposition,
                    terminal: pending.envelope.terminal,
                    payload_digest: pending.envelope.payload_digest,
                    wire_digest: pending.wire_digest,
                },
            ));
        }
        if terminal && self.state != AuthenticatedSessionStateV2::Active {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::TerminalAfterTerminal,
                    pending.wire_digest,
                ),
            ));
        }
        if !terminal && self.state != AuthenticatedSessionStateV2::Active {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::ProgressAfterTerminal,
                    pending.wire_digest,
                ),
            ));
        }
        let Some(new_aggregate_bytes) = self.aggregate_bytes.checked_add(pending.wire_len) else {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::InFlightByteLimit,
                    pending.wire_digest,
                ),
            ));
        };
        if new_aggregate_bytes > self.max_in_flight_bytes {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::InFlightByteLimit,
                    pending.wire_digest,
                ),
            ));
        }
        let exact_wire = match copy_bytes(wire) {
            Ok(exact_wire) => exact_wire,
            Err(error) => {
                return Err(SessionAdmissionErrorV2::Invalidated(
                    self.latch_invalidation(error.reason, pending.wire_digest),
                ));
            }
        };
        let response_sequence = pending.envelope.sequence;
        self.response_replay
            .commit_fresh(response_sequence, pending.wire_digest, terminal);
        self.aggregate_bytes = new_aggregate_bytes;
        if terminal {
            self.state = AuthenticatedSessionStateV2::ResponseEnqueued;
        }
        Ok(AuthenticatedResponseAdmissionV2::Fresh(
            FreshAuthenticatedResponseV2 {
                envelope: pending.envelope,
                wire: exact_wire,
                wire_digest: pending.wire_digest,
                session_seal: Rc::clone(&self.session_seal),
                result_custody_loss: Rc::clone(&self.result_custody_loss),
                custody_armed: true,
            },
        ))
    }

    pub fn release_progress_response(
        &mut self,
        mut response: FreshAuthenticatedResponseV2,
    ) -> SessionAdmissionResultV2<()> {
        self.sync_custody_loss()?;
        self.require_role(SessionRoleV2::Host)?;
        if !Rc::ptr_eq(&response.session_seal, &self.session_seal) {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::ForeignSessionCustody,
                    response.wire_digest,
                ),
            ));
        }
        if response.envelope.terminal || self.state != AuthenticatedSessionStateV2::Active {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::TerminalTransitionInvalid,
                    response.wire_digest,
                ),
            ));
        }
        let Some(new_aggregate_bytes) = self.aggregate_bytes.checked_sub(response.wire.len())
        else {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::ResultCustodyLost,
                    response.wire_digest,
                ),
            ));
        };
        if !self
            .response_replay
            .entries
            .iter()
            .any(|entry| entry.sequence == response.envelope.sequence)
        {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::ReplayEntryUnavailable,
                    response.wire_digest,
                ),
            ));
        }
        response.custody_armed = false;
        self.aggregate_bytes = new_aggregate_bytes;
        let forgotten = self.response_replay.forget(response.envelope.sequence);
        debug_assert!(forgotten, "preflighted replay entry must be removable");
        Ok(())
    }

    pub fn ack_received_terminal(
        &mut self,
        mut response: FreshAuthenticatedResponseV2,
    ) -> SessionAdmissionResultV2<CommittedTerminalAckHandleV2> {
        self.sync_custody_loss()?;
        self.require_role(SessionRoleV2::Host)?;
        if !Rc::ptr_eq(&response.session_seal, &self.session_seal) {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::ForeignSessionCustody,
                    response.wire_digest,
                ),
            ));
        }
        if !response.envelope.terminal
            || self.state != AuthenticatedSessionStateV2::ResponseEnqueued
        {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::TerminalTransitionInvalid,
                    response.wire_digest,
                ),
            ));
        }
        let ack_sequence = self.next_outbound_terminal_ack_sequence;
        let ack = match TerminalAckV2::sign(
            TerminalAckUnsignedV2 {
                context: self.context,
                ack_sequence,
                response_sequence: response.envelope.sequence,
                request_wire_digest: response.envelope.request_wire_digest,
                response_wire_digest: response.wire_digest,
            },
            &self.terminal_ack_key,
        ) {
            Ok(ack) => ack,
            Err(error) => {
                return Err(SessionAdmissionErrorV2::Invalidated(
                    self.latch_invalidation(error.reason, response.wire_digest),
                ));
            }
        };
        let ack_wire = match ack.encode() {
            Ok(ack_wire) => ack_wire,
            Err(error) => {
                return Err(SessionAdmissionErrorV2::Invalidated(
                    self.latch_invalidation(error.reason, response.wire_digest),
                ));
            }
        };
        let Some(next_ack_sequence) = ack_sequence.checked_add(1) else {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::SequenceExhausted,
                    response.wire_digest,
                ),
            ));
        };
        let ack_wire_digest = sha256(&ack_wire);
        let exact_wire = core::mem::take(&mut response.wire);
        response.custody_armed = false;
        self.next_outbound_terminal_ack_sequence = next_ack_sequence;
        Ok(CommittedTerminalAckHandleV2 {
            ack_wire,
            ack_wire_digest,
            response_wire: exact_wire,
            response_wire_digest: response.wire_digest,
            session_seal: Rc::clone(&response.session_seal),
            result_custody_loss: Rc::clone(&self.result_custody_loss),
            custody_armed: true,
        })
    }

    pub fn mark_terminal_ack_enqueued(
        &mut self,
        mut handle: CommittedTerminalAckHandleV2,
    ) -> SessionAdmissionResultV2<ReceivedTerminalAckedHandleV2> {
        self.sync_custody_loss()?;
        self.require_role(SessionRoleV2::Host)?;
        if !Rc::ptr_eq(&handle.session_seal, &self.session_seal) {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::ForeignSessionCustody,
                    handle.response_wire_digest,
                ),
            ));
        }
        self.require_terminal_transition(
            AuthenticatedSessionStateV2::ResponseEnqueued,
            handle.response_wire_digest,
        )?;
        let response_wire = core::mem::take(&mut handle.response_wire);
        handle.custody_armed = false;
        self.state = AuthenticatedSessionStateV2::TerminalAcked;
        Ok(ReceivedTerminalAckedHandleV2 {
            wire: response_wire,
            wire_digest: handle.response_wire_digest,
            session_seal: Rc::clone(&handle.session_seal),
            result_custody_loss: Rc::clone(&self.result_custody_loss),
            custody_armed: true,
        })
    }

    pub fn close_received_terminal(
        &mut self,
        mut handle: ReceivedTerminalAckedHandleV2,
        disposition: TerminalCloseDispositionV2,
    ) -> SessionAdmissionResultV2<()> {
        self.sync_custody_loss()?;
        if !Rc::ptr_eq(&handle.session_seal, &self.session_seal) {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::ForeignSessionCustody,
                    handle.wire_digest,
                ),
            ));
        }
        self.require_terminal_transition(
            AuthenticatedSessionStateV2::TerminalAcked,
            handle.wire_digest,
        )?;
        let new_aggregate_bytes = match disposition {
            TerminalCloseDispositionV2::Closed => {
                let Some(new_aggregate_bytes) = self.aggregate_bytes.checked_sub(handle.wire.len())
                else {
                    return Err(SessionAdmissionErrorV2::Invalidated(
                        self.latch_invalidation(
                            RemoteOpsChannelInvalidationReasonV2::ResultCustodyLost,
                            handle.wire_digest,
                        ),
                    ));
                };
                new_aggregate_bytes
            }
            TerminalCloseDispositionV2::RetainedUnderCustody => self.aggregate_bytes,
        };
        handle.custody_armed = false;
        if disposition == TerminalCloseDispositionV2::RetainedUnderCustody {
            self.retained_terminal_response = Some(RetainedTerminalResponseV2 {
                wire: core::mem::take(&mut handle.wire),
                wire_digest: handle.wire_digest,
            });
        }
        self.aggregate_bytes = new_aggregate_bytes;
        self.state = match disposition {
            TerminalCloseDispositionV2::Closed => AuthenticatedSessionStateV2::Closed,
            TerminalCloseDispositionV2::RetainedUnderCustody => {
                AuthenticatedSessionStateV2::RetainedUnderCustody
            }
        };
        Ok(())
    }

    pub fn retained_terminal_response_wire(&self) -> Option<CommittedResponseViewV2<'_>> {
        if self.state != AuthenticatedSessionStateV2::RetainedUnderCustody {
            return None;
        }
        self.retained_terminal_response
            .as_ref()
            .map(|retained| CommittedResponseViewV2 {
                wire: &retained.wire,
                wire_digest: retained.wire_digest,
            })
    }

    fn resolve_duplicate(
        &mut self,
        sequence: u64,
        request_wire_digest: ComputedWireDigestV2,
    ) -> SessionAdmissionResultV2<DuplicateRequestResolutionV2> {
        let Some(index) = self.request_result_index(sequence, request_wire_digest) else {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::ReplayEntryUnavailable,
                    request_wire_digest,
                ),
            ));
        };
        Ok(match &self.request_results[index].custody {
            RequestResultCustodyV2::InFlight => {
                DuplicateRequestResolutionV2::InFlight(InFlightRequestWaitHandleV2 {
                    sequence,
                    request_wire_digest,
                    session_seal: Rc::clone(&self.session_seal),
                })
            }
            RequestResultCustodyV2::Committed(committed) => {
                DuplicateRequestResolutionV2::Committed(CommittedResponseReplayHandleV2 {
                    sequence,
                    request_wire_digest,
                    response_wire_digest: committed.wire_digest,
                    session_seal: Rc::clone(&self.session_seal),
                })
            }
        })
    }

    fn committed_response_view<'a>(
        &'a mut self,
        sequence: u64,
        request_wire_digest: ComputedWireDigestV2,
        response_wire_digest: ComputedWireDigestV2,
        session_seal: &Rc<()>,
    ) -> SessionAdmissionResultV2<CommittedResponseViewV2<'a>> {
        if !Rc::ptr_eq(session_seal, &self.session_seal) {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::ForeignSessionCustody,
                    response_wire_digest,
                ),
            ));
        }
        let Some(index) = self.request_result_index(sequence, request_wire_digest) else {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::ResultCustodyLost,
                    response_wire_digest,
                ),
            ));
        };
        let valid = matches!(
            &self.request_results[index].custody,
            RequestResultCustodyV2::Committed(committed)
                if committed.wire_digest == response_wire_digest
        );
        if !valid {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::ResultCustodyLost,
                    response_wire_digest,
                ),
            ));
        }
        let RequestResultCustodyV2::Committed(committed) = &self.request_results[index].custody
        else {
            unreachable!("validated committed response custody")
        };
        Ok(CommittedResponseViewV2 {
            wire: &committed.wire,
            wire_digest: committed.wire_digest,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn update_terminal_phase(
        &mut self,
        sequence: u64,
        request_wire_digest: ComputedWireDigestV2,
        response_wire_digest: ComputedWireDigestV2,
        session_seal: &Rc<()>,
        expected: TerminalPhaseV2,
        next: TerminalPhaseV2,
    ) -> SessionAdmissionResultV2<()> {
        if !Rc::ptr_eq(session_seal, &self.session_seal) {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::ForeignSessionCustody,
                    response_wire_digest,
                ),
            ));
        }
        let Some(index) = self.request_result_index(sequence, request_wire_digest) else {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::ResultCustodyLost,
                    response_wire_digest,
                ),
            ));
        };
        let valid = matches!(
            &self.request_results[index].custody,
            RequestResultCustodyV2::Committed(committed)
                if committed.wire_digest == response_wire_digest && committed.phase == expected
        );
        if !valid {
            return Err(SessionAdmissionErrorV2::Invalidated(
                self.latch_invalidation(
                    RemoteOpsChannelInvalidationReasonV2::TerminalTransitionInvalid,
                    response_wire_digest,
                ),
            ));
        }
        let RequestResultCustodyV2::Committed(committed) = &mut self.request_results[index].custody
        else {
            unreachable!("validated terminal custody")
        };
        committed.phase = next;
        Ok(())
    }

    fn request_result_index(
        &self,
        sequence: u64,
        request_wire_digest: ComputedWireDigestV2,
    ) -> Option<usize> {
        self.request_results.iter().position(|entry| {
            entry.sequence == sequence
                && constant_time_equal(
                    entry.request_wire_digest.as_bytes(),
                    request_wire_digest.as_bytes(),
                )
        })
    }

    fn require_role(&mut self, expected: SessionRoleV2) -> SessionAdmissionResultV2<()> {
        if self.role == expected {
            return Ok(());
        }
        Err(SessionAdmissionErrorV2::Invalidated(
            self.latch_invalidation(
                RemoteOpsChannelInvalidationReasonV2::WrongSessionRole,
                sha256(&[self.role as u8, expected as u8]),
            ),
        ))
    }

    fn require_active(&mut self) -> SessionAdmissionResultV2<()> {
        self.sync_custody_loss()?;
        if self.state == AuthenticatedSessionStateV2::Active {
            return Ok(());
        }
        Err(SessionAdmissionErrorV2::Invalidated(
            self.latch_invalidation(
                RemoteOpsChannelInvalidationReasonV2::TerminalTransitionInvalid,
                sha256(&[self.state_tag()]),
            ),
        ))
    }

    fn require_terminal_transition(
        &mut self,
        expected: AuthenticatedSessionStateV2,
        evidence: ComputedWireDigestV2,
    ) -> SessionAdmissionResultV2<()> {
        if self.state == expected {
            return Ok(());
        }
        Err(SessionAdmissionErrorV2::Invalidated(
            self.latch_invalidation(
                RemoteOpsChannelInvalidationReasonV2::TerminalTransitionInvalid,
                evidence,
            ),
        ))
    }

    fn sync_custody_loss(&mut self) -> SessionAdmissionResultV2<()> {
        let state = self.state();
        if let AuthenticatedSessionStateV2::Invalidated(receipt) = state {
            self.state = state;
            return Err(SessionAdmissionErrorV2::Invalidated(receipt));
        }
        Ok(())
    }

    fn record_preauth_drop(
        &mut self,
        reason: RemoteOpsChannelInvalidationReasonV2,
        wire_digest: ComputedWireDigestV2,
    ) {
        self.last_local_preauth_evidence = Some(LocalOnlyPreAuthEvidenceV2 {
            reason,
            wire_digest,
        });
    }

    fn latch_invalidation(
        &mut self,
        reason: RemoteOpsChannelInvalidationReasonV2,
        wire_digest: ComputedWireDigestV2,
    ) -> SessionInvalidationReceiptV2 {
        if let AuthenticatedSessionStateV2::Invalidated(receipt) = self.state {
            return receipt;
        }
        let receipt = session_invalidation_receipt(reason, wire_digest);
        self.state = AuthenticatedSessionStateV2::Invalidated(receipt);
        receipt
    }

    fn state_tag(&self) -> u8 {
        match self.state {
            AuthenticatedSessionStateV2::Active => 1,
            AuthenticatedSessionStateV2::ResponseMacCommitted => 2,
            AuthenticatedSessionStateV2::ResponseEnqueued => 3,
            AuthenticatedSessionStateV2::TerminalAcked => 4,
            AuthenticatedSessionStateV2::Closed => 5,
            AuthenticatedSessionStateV2::RetainedUnderCustody => 6,
            AuthenticatedSessionStateV2::Invalidated(_) => 7,
        }
    }
}

fn encode_descriptor_unsigned(
    metadata: &RemoteOpsChannelDescriptorUnsignedV2,
) -> ProtocolResultV2<EncoderV2> {
    metadata.validate()?;
    let mut encoder = EncoderV2::new(512)?;
    encoder.bytes(&DESCRIPTOR_MAGIC)?;
    encoder.version_flags()?;
    encoder.len_u16(metadata.selected_target_id.as_bytes())?;
    encoder.u64(metadata.selected_target_generation.get())?;
    encoder.bytes(metadata.execution_domain_identity.as_bytes())?;
    encoder.bytes(
        metadata
            .execution_domain_activation_receipt_digest
            .as_bytes(),
    )?;
    encode_binding(&mut encoder, &metadata.binding)?;
    encoder.u64(metadata.created_mono_ns)?;
    encoder.u64(metadata.expires_mono_ns)?;
    Ok(encoder)
}

fn encode_challenge_unsigned(
    metadata: &ServerBindChallengeUnsignedV2,
) -> ProtocolResultV2<EncoderV2> {
    let mut encoder = EncoderV2::new(384)?;
    encoder.bytes(&SERVER_BIND_CHALLENGE_MAGIC)?;
    encoder.version_flags()?;
    encode_session_context(&mut encoder, &metadata.context)?;
    Ok(encoder)
}

fn encode_proof_unsigned(metadata: &ClientBindProofUnsignedV2) -> ProtocolResultV2<EncoderV2> {
    let mut encoder = EncoderV2::new(416)?;
    encoder.bytes(&CLIENT_BIND_PROOF_MAGIC)?;
    encoder.version_flags()?;
    encode_session_context(&mut encoder, &metadata.context)?;
    encoder.bytes(metadata.challenge_wire_digest.as_bytes())?;
    Ok(encoder)
}

fn encode_session_bind_ack_unsigned(
    metadata: &SessionBindAckUnsignedV2,
) -> ProtocolResultV2<EncoderV2> {
    let mut encoder = EncoderV2::new(416)?;
    encoder.bytes(&SESSION_BIND_ACK_MAGIC)?;
    encoder.version_flags()?;
    encode_session_context(&mut encoder, &metadata.context)?;
    encoder.bytes(metadata.proof_wire_digest.as_bytes())?;
    Ok(encoder)
}

fn encode_request_header_fields(
    context: SessionContextV2,
    sequence: u64,
    request_id: u64,
    method_class_wire: u16,
    payload_len: usize,
    payload_digest: ComputedWireDigestV2,
) -> ProtocolResultV2<EncoderV2> {
    let mut encoder = EncoderV2::new(512)?;
    encoder.bytes(&REQUEST_MAGIC)?;
    encoder.version_flags()?;
    encode_session_context(&mut encoder, &context)?;
    encoder.u64(sequence)?;
    encoder.u64(request_id)?;
    encoder.u16(method_class_wire)?;
    encoder.u32(payload_len_u32(payload_len)?)?;
    encoder.bytes(payload_digest.as_bytes())?;
    Ok(encoder)
}

#[allow(clippy::too_many_arguments)]
fn encode_response_header_fields(
    context: SessionContextV2,
    sequence: u64,
    request_id: u64,
    request_wire_digest: ComputedWireDigestV2,
    disposition_wire: u16,
    terminal: bool,
    payload_len: usize,
    payload_digest: ComputedWireDigestV2,
) -> ProtocolResultV2<EncoderV2> {
    let mut encoder = EncoderV2::new(544)?;
    encoder.bytes(&RESPONSE_MAGIC)?;
    encoder.version_flags()?;
    encode_session_context(&mut encoder, &context)?;
    encoder.u64(sequence)?;
    encoder.u64(request_id)?;
    encoder.bytes(request_wire_digest.as_bytes())?;
    encoder.u16(disposition_wire)?;
    encoder.u8(u8::from(terminal))?;
    encoder.u32(payload_len_u32(payload_len)?)?;
    encoder.bytes(payload_digest.as_bytes())?;
    Ok(encoder)
}

fn encode_terminal_ack_unsigned(metadata: &TerminalAckUnsignedV2) -> ProtocolResultV2<EncoderV2> {
    let mut encoder = EncoderV2::new(480)?;
    encoder.bytes(&TERMINAL_ACK_MAGIC)?;
    encoder.version_flags()?;
    encode_session_context(&mut encoder, &metadata.context)?;
    encoder.u64(metadata.ack_sequence)?;
    encoder.u64(metadata.response_sequence)?;
    encoder.bytes(metadata.request_wire_digest.as_bytes())?;
    encoder.bytes(metadata.response_wire_digest.as_bytes())?;
    Ok(encoder)
}

fn encode_session_context(
    encoder: &mut EncoderV2,
    context: &SessionContextV2,
) -> ProtocolResultV2<()> {
    context.validate()?;
    encoder.bytes(context.descriptor_digest.as_bytes())?;
    encode_binding(encoder, &context.binding)?;
    encoder.u64(context.session_id)?;
    encoder.bytes(context.client_nonce.as_bytes())?;
    encoder.bytes(context.server_nonce.as_bytes())?;
    Ok(())
}

fn encode_session_context_bytes(context: &SessionContextV2) -> ProtocolResultV2<Vec<u8>> {
    let mut encoder = EncoderV2::new(384)?;
    encode_session_context(&mut encoder, context)?;
    Ok(encoder.finish())
}

fn decode_session_context(decoder: &mut DecoderV2<'_>) -> ProtocolResultV2<SessionContextV2> {
    let context = SessionContextV2 {
        descriptor_digest: ComputedWireDigestV2(decoder.take_array_32()?),
        binding: decode_binding(decoder)?,
        session_id: decoder.take_u64()?,
        client_nonce: NonceV2::new(decoder.take_array_32()?)?,
        server_nonce: NonceV2::new(decoder.take_array_32()?)?,
    };
    context.validate()?;
    Ok(context)
}

fn encode_binding(
    encoder: &mut EncoderV2,
    binding: &RemoteOpsChannelBindingV2,
) -> ProtocolResultV2<()> {
    encoder.bytes(binding.run_id.as_bytes())?;
    encoder.bytes(binding.guest_boot_id.as_bytes())?;
    encoder.bytes(binding.qemu_process_identity.as_bytes())?;
    encoder.bytes(binding.channel_instance_id.as_bytes())?;
    encoder.bytes(binding.host_endpoint_identity.as_bytes())?;
    encoder.bytes(binding.guest_port_instance.as_bytes())?;
    encoder.u64(binding.authority_generation.get())?;
    encoder.u32(binding.diagnosticsos_full_pid.get())?;
    encoder.u64(binding.diagnosticsos_root_generation.get())?;
    encoder.u64(binding.diagnosticsos_service_generation.get())?;
    encoder.bytes(
        binding
            .diagnosticsos_authority_projection_receipt_digest
            .as_bytes(),
    )?;
    Ok(())
}

fn decode_binding(decoder: &mut DecoderV2<'_>) -> ProtocolResultV2<RemoteOpsChannelBindingV2> {
    Ok(RemoteOpsChannelBindingV2::new(
        RunIdV2::new(decoder.take_array_32()?)?,
        GuestBootIdV2::new(decoder.take_array_32()?)?,
        QemuProcessIdentityV2::new(decoder.take_array_32()?)?,
        ChannelInstanceIdV2::new(decoder.take_array_32()?)?,
        HostEndpointIdentityV2::new(decoder.take_array_32()?)?,
        GuestPortInstanceV2::new(decoder.take_array_32()?)?,
        AuthorityGenerationV2::new(decoder.take_u64()?)?,
        DiagnosticsFullPidV2::new(decoder.take_u32()?)?,
        DiagnosticsRootGenerationV2::new(decoder.take_u64()?)?,
        DiagnosticsServiceGenerationV2::new(decoder.take_u64()?)?,
        DiagnosticsAuthorityProjectionReceiptDigestV2::new(decoder.take_array_32()?)?,
    ))
}

fn compare_binding(
    actual: &RemoteOpsChannelBindingV2,
    expected: &RemoteOpsChannelBindingV2,
) -> ProtocolResultV2<()> {
    compare_bytes32(
        actual.run_id.as_bytes(),
        expected.run_id.as_bytes(),
        RemoteOpsChannelInvalidationReasonV2::WrongRunId,
    )?;
    compare_bytes32(
        actual.guest_boot_id.as_bytes(),
        expected.guest_boot_id.as_bytes(),
        RemoteOpsChannelInvalidationReasonV2::WrongGuestBootId,
    )?;
    compare_bytes32(
        actual.qemu_process_identity.as_bytes(),
        expected.qemu_process_identity.as_bytes(),
        RemoteOpsChannelInvalidationReasonV2::WrongQemuProcessIdentity,
    )?;
    compare_bytes32(
        actual.channel_instance_id.as_bytes(),
        expected.channel_instance_id.as_bytes(),
        RemoteOpsChannelInvalidationReasonV2::WrongChannelInstance,
    )?;
    compare_bytes32(
        actual.host_endpoint_identity.as_bytes(),
        expected.host_endpoint_identity.as_bytes(),
        RemoteOpsChannelInvalidationReasonV2::WrongHostEndpointIdentity,
    )?;
    compare_bytes32(
        actual.guest_port_instance.as_bytes(),
        expected.guest_port_instance.as_bytes(),
        RemoteOpsChannelInvalidationReasonV2::WrongGuestPortInstance,
    )?;
    compare_u64(
        actual.authority_generation.get(),
        expected.authority_generation.get(),
        RemoteOpsChannelInvalidationReasonV2::WrongAuthorityGeneration,
    )?;
    if actual.diagnosticsos_full_pid != expected.diagnosticsos_full_pid {
        return Err(ProtocolErrorV2::new(
            RemoteOpsChannelInvalidationReasonV2::WrongDiagnosticsFullPid,
        ));
    }
    compare_u64(
        actual.diagnosticsos_root_generation.get(),
        expected.diagnosticsos_root_generation.get(),
        RemoteOpsChannelInvalidationReasonV2::WrongDiagnosticsRootGeneration,
    )?;
    compare_u64(
        actual.diagnosticsos_service_generation.get(),
        expected.diagnosticsos_service_generation.get(),
        RemoteOpsChannelInvalidationReasonV2::WrongDiagnosticsServiceGeneration,
    )?;
    compare_bytes32(
        actual
            .diagnosticsos_authority_projection_receipt_digest
            .as_bytes(),
        expected
            .diagnosticsos_authority_projection_receipt_digest
            .as_bytes(),
        RemoteOpsChannelInvalidationReasonV2::WrongAuthorityProjectionReceipt,
    )?;
    Ok(())
}

fn validate_session_context(
    actual: &SessionContextV2,
    expected: &SessionContextV2,
) -> ProtocolResultV2<()> {
    compare_digest(
        actual.descriptor_digest,
        expected.descriptor_digest,
        RemoteOpsChannelInvalidationReasonV2::WrongDescriptorDigest,
    )?;
    compare_binding(&actual.binding, &expected.binding)?;
    compare_u64(
        actual.session_id,
        expected.session_id,
        RemoteOpsChannelInvalidationReasonV2::WrongSession,
    )?;
    compare_bytes32(
        actual.client_nonce.as_bytes(),
        expected.client_nonce.as_bytes(),
        RemoteOpsChannelInvalidationReasonV2::WrongClientNonce,
    )?;
    compare_bytes32(
        actual.server_nonce.as_bytes(),
        expected.server_nonce.as_bytes(),
        RemoteOpsChannelInvalidationReasonV2::WrongServerNonce,
    )?;
    Ok(())
}

fn session_invalidation_receipt(
    reason: RemoteOpsChannelInvalidationReasonV2,
    wire_digest: ComputedWireDigestV2,
) -> SessionInvalidationReceiptV2 {
    let reason_bytes = (reason as u16).to_be_bytes();
    SessionInvalidationReceiptV2 {
        reason,
        evidence_digest: sha256_chunks(&[
            b"kagiroi.remoteops.session_invalidation.v2\n",
            &reason_bytes,
            wire_digest.as_bytes(),
        ]),
    }
}

fn derive_key(authority: &[u8; 16], label: &[u8]) -> [u8; 32] {
    compute_mac_chunks(authority, KDF_DOMAIN, &[label])
}

fn derive_session_key(seed: &[u8; 32], domain: &[u8], context: &[u8]) -> [u8; 32] {
    compute_mac_chunks(seed, domain, &[context])
}

fn compute_mac(key: &[u8], domain: &[u8], canonical: &[u8]) -> [u8; 32] {
    compute_mac_chunks(key, domain, &[canonical])
}

fn compute_mac_chunks(key: &[u8], domain: &[u8], chunks: &[&[u8]]) -> [u8; 32] {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts arbitrary key length");
    mac.update(domain);
    for chunk in chunks {
        mac.update(chunk);
    }
    mac.finalize().into_bytes().into()
}

fn verify_mac(
    key: &[u8],
    domain: &[u8],
    canonical: &[u8],
    actual: &[u8; 32],
    mismatch: RemoteOpsChannelInvalidationReasonV2,
) -> ProtocolResultV2<()> {
    let expected = compute_mac(key, domain, canonical);
    if constant_time_equal(&expected, actual) {
        Ok(())
    } else {
        Err(ProtocolErrorV2::new(mismatch))
    }
}

fn verify_mac_chunks_wire(
    key: &[u8],
    domain: &[u8],
    chunks: &[&[u8]],
    actual: &[u8; 32],
    mismatch: RemoteOpsChannelInvalidationReasonV2,
) -> Result<(), WireAuthenticationErrorV2> {
    let expected = compute_mac_chunks(key, domain, chunks);
    if constant_time_equal(&expected, actual) {
        Ok(())
    } else {
        Err(WireAuthenticationErrorV2::Unauthenticated(mismatch))
    }
}

fn sha256(bytes: &[u8]) -> ComputedWireDigestV2 {
    ComputedWireDigestV2(Sha256::digest(bytes).into())
}

fn sha256_chunks(chunks: &[&[u8]]) -> ComputedWireDigestV2 {
    let mut digest = Sha256::new();
    for chunk in chunks {
        digest.update(chunk);
    }
    ComputedWireDigestV2(digest.finalize().into())
}

fn compare_digest(
    actual: ComputedWireDigestV2,
    expected: ComputedWireDigestV2,
    reason: RemoteOpsChannelInvalidationReasonV2,
) -> ProtocolResultV2<()> {
    compare_bytes32(actual.as_bytes(), expected.as_bytes(), reason)
}

fn compare_bytes32(
    actual: &[u8; 32],
    expected: &[u8; 32],
    reason: RemoteOpsChannelInvalidationReasonV2,
) -> ProtocolResultV2<()> {
    if constant_time_equal(actual, expected) {
        Ok(())
    } else {
        Err(ProtocolErrorV2::new(reason))
    }
}

fn compare_u64(
    actual: u64,
    expected: u64,
    reason: RemoteOpsChannelInvalidationReasonV2,
) -> ProtocolResultV2<()> {
    if actual == expected {
        Ok(())
    } else {
        Err(ProtocolErrorV2::new(reason))
    }
}

fn constant_time_equal(left: &[u8; 32], right: &[u8; 32]) -> bool {
    bool::from(left.ct_eq(right))
}

fn require_nonzero(bytes: &[u8; 32]) -> ProtocolResultV2<()> {
    if bool::from(bytes.ct_eq(&[0; 32])) {
        Err(ProtocolErrorV2::new(
            RemoteOpsChannelInvalidationReasonV2::ZeroRequiredValue,
        ))
    } else {
        Ok(())
    }
}

fn require_nonzero_u64(value: u64) -> ProtocolResultV2<()> {
    if value == 0 {
        Err(ProtocolErrorV2::new(
            RemoteOpsChannelInvalidationReasonV2::ZeroRequiredValue,
        ))
    } else {
        Ok(())
    }
}

fn lower_hex_digit(byte: u8) -> u8 {
    match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'f' => byte - b'a' + 10,
        _ => 0,
    }
}

fn validate_payload_len(length: usize) -> ProtocolResultV2<()> {
    if length > MAX_CONTROL_FRAME_BYTES {
        Err(ProtocolErrorV2::new(
            RemoteOpsChannelInvalidationReasonV2::LengthOverflow,
        ))
    } else {
        Ok(())
    }
}

fn validate_control_message_len(length: usize) -> ProtocolResultV2<()> {
    if length == 0 {
        Err(ProtocolErrorV2::new(
            RemoteOpsChannelInvalidationReasonV2::EmptyFrame,
        ))
    } else if length > MAX_CONTROL_FRAME_BYTES {
        Err(ProtocolErrorV2::new(
            RemoteOpsChannelInvalidationReasonV2::LengthOverflow,
        ))
    } else {
        Ok(())
    }
}

fn payload_len_u32(length: usize) -> ProtocolResultV2<u32> {
    validate_payload_len(length)?;
    u32::try_from(length)
        .map_err(|_| ProtocolErrorV2::new(RemoteOpsChannelInvalidationReasonV2::LengthOverflow))
}

fn copy_bytes(bytes: &[u8]) -> ProtocolResultV2<Vec<u8>> {
    let mut copy = Vec::new();
    copy.try_reserve_exact(bytes.len()).map_err(|_| {
        ProtocolErrorV2::new(RemoteOpsChannelInvalidationReasonV2::AllocationFailed)
    })?;
    copy.extend_from_slice(bytes);
    Ok(copy)
}

struct EncoderV2 {
    bytes: Vec<u8>,
}

impl EncoderV2 {
    fn new(capacity: usize) -> ProtocolResultV2<Self> {
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(capacity).map_err(|_| {
            ProtocolErrorV2::new(RemoteOpsChannelInvalidationReasonV2::AllocationFailed)
        })?;
        Ok(Self { bytes })
    }

    fn bytes(&mut self, value: &[u8]) -> ProtocolResultV2<()> {
        self.bytes.try_reserve(value.len()).map_err(|_| {
            ProtocolErrorV2::new(RemoteOpsChannelInvalidationReasonV2::AllocationFailed)
        })?;
        self.bytes.extend_from_slice(value);
        Ok(())
    }

    fn version_flags(&mut self) -> ProtocolResultV2<()> {
        self.u16(WIRE_VERSION_V2)?;
        self.u16(WIRE_FLAGS_V2)
    }

    fn u8(&mut self, value: u8) -> ProtocolResultV2<()> {
        self.bytes(&[value])
    }

    fn u16(&mut self, value: u16) -> ProtocolResultV2<()> {
        self.bytes(&value.to_be_bytes())
    }

    fn u32(&mut self, value: u32) -> ProtocolResultV2<()> {
        self.bytes(&value.to_be_bytes())
    }

    fn u64(&mut self, value: u64) -> ProtocolResultV2<()> {
        self.bytes(&value.to_be_bytes())
    }

    fn len_u16(&mut self, value: &[u8]) -> ProtocolResultV2<()> {
        let length = u16::try_from(value.len()).map_err(|_| {
            ProtocolErrorV2::new(RemoteOpsChannelInvalidationReasonV2::LengthOverflow)
        })?;
        self.u16(length)?;
        self.bytes(value)
    }

    fn len(&self) -> usize {
        self.bytes.len()
    }

    fn as_slice(&self) -> &[u8] {
        &self.bytes
    }

    fn finish(self) -> Vec<u8> {
        self.bytes
    }
}

struct DecoderV2<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> DecoderV2<'a> {
    const fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn offset(&self) -> usize {
        self.offset
    }

    fn expect_magic(&mut self, expected: [u8; 4]) -> ProtocolResultV2<()> {
        if self.take_exact(4)? != expected {
            return Err(ProtocolErrorV2::new(
                RemoteOpsChannelInvalidationReasonV2::MalformedMagic,
            ));
        }
        Ok(())
    }

    fn expect_version_flags(&mut self) -> ProtocolResultV2<()> {
        if self.take_u16()? != WIRE_VERSION_V2 {
            return Err(ProtocolErrorV2::new(
                RemoteOpsChannelInvalidationReasonV2::UnsupportedVersion,
            ));
        }
        if self.take_u16()? != WIRE_FLAGS_V2 {
            return Err(ProtocolErrorV2::new(
                RemoteOpsChannelInvalidationReasonV2::UnknownFlags,
            ));
        }
        Ok(())
    }

    fn take_u8(&mut self) -> ProtocolResultV2<u8> {
        Ok(self.take_exact(1)?[0])
    }

    fn take_u16(&mut self) -> ProtocolResultV2<u16> {
        Ok(u16::from_be_bytes(
            self.take_exact(2)?.try_into().expect("exact u16 bytes"),
        ))
    }

    fn take_u32(&mut self) -> ProtocolResultV2<u32> {
        Ok(u32::from_be_bytes(
            self.take_exact(4)?.try_into().expect("exact u32 bytes"),
        ))
    }

    fn take_u64(&mut self) -> ProtocolResultV2<u64> {
        Ok(u64::from_be_bytes(
            self.take_exact(8)?.try_into().expect("exact u64 bytes"),
        ))
    }

    fn take_array_32(&mut self) -> ProtocolResultV2<[u8; 32]> {
        Ok(self
            .take_exact(32)?
            .try_into()
            .expect("exact 32-byte field"))
    }

    fn take_len_u16(&mut self) -> ProtocolResultV2<&'a [u8]> {
        let length = self.take_u16()? as usize;
        self.take_exact(length)
    }

    fn take_exact(&mut self, length: usize) -> ProtocolResultV2<&'a [u8]> {
        let end = self.offset.checked_add(length).ok_or_else(|| {
            ProtocolErrorV2::new(RemoteOpsChannelInvalidationReasonV2::LengthOverflow)
        })?;
        if end > self.bytes.len() {
            return Err(ProtocolErrorV2::new(
                RemoteOpsChannelInvalidationReasonV2::Truncated,
            ));
        }
        let value = &self.bytes[self.offset..end];
        self.offset = end;
        Ok(value)
    }

    fn finish(&self) -> ProtocolResultV2<()> {
        if self.offset == self.bytes.len() {
            Ok(())
        } else {
            Err(ProtocolErrorV2::new(
                RemoteOpsChannelInvalidationReasonV2::TrailingBytes,
            ))
        }
    }
}

#[cfg(test)]
mod tests;
