//! Fixed binary envelope for one direct-QEMU guest Codex auth projection.
//!
//! This module defines only the bounded wire shape and its cryptographic
//! binding.  Transport ownership, publication policy, and command admission
//! remain libOS responsibilities.

use core::mem::ManuallyDrop;
use core::sync::atomic::{Ordering, compiler_fence};

use sha2::{Digest, Sha256};

pub const GUEST_CODEX_AUTH_FRAME_MAGIC_V1: [u8; 8] = *b"KCAUTHV1";
pub const GUEST_CODEX_AUTH_FRAME_VERSION_V1: u16 = 1;
pub const GUEST_CODEX_AUTH_FRAME_SEQUENCE_V1: u64 = 1;
pub const GUEST_CODEX_AUTH_ARM_COMMAND_V1: &str = "codex-auth-projection-arm-v1";
pub const GUEST_CODEX_AUTH_FRAME_HEADER_LEN_V1: usize = 360;
pub const GUEST_CODEX_AUTH_FRAME_PAYLOAD_MAX_V1: usize = 64 * 1024;
pub const GUEST_CODEX_AUTH_FRAME_MAX_LEN_V1: usize =
    GUEST_CODEX_AUTH_FRAME_HEADER_LEN_V1 + GUEST_CODEX_AUTH_FRAME_PAYLOAD_MAX_V1;

const MAGIC_OFFSET: usize = 0;
const VERSION_OFFSET: usize = 8;
const HEADER_LEN_OFFSET: usize = 10;
const FLAGS_OFFSET: usize = 12;
const SEQUENCE_OFFSET: usize = 16;
const PAYLOAD_LEN_OFFSET: usize = 24;
const RESERVED0_OFFSET: usize = 28;
const RUN_ID_OFFSET: usize = 32;
const SOURCE_GENERATION_OFFSET: usize = 48;
const CHALLENGE_OFFSET: usize = 80;
const TASK_ID_OFFSET: usize = 112;
const TURN_ONE_NONCE_OFFSET: usize = 128;
const QEMU_START_DIGEST_OFFSET: usize = 144;
const ENDPOINT_DIGEST_OFFSET: usize = 176;
const PROJECTION_ID_OFFSET: usize = 208;
const AUTH_METADATA_DIGEST_OFFSET: usize = 224;
const PAYLOAD_COMMITMENT_OFFSET: usize = 256;
const ONE_SHOT_HMAC_KEY_OFFSET: usize = 288;
const FRAME_HMAC_OFFSET: usize = 320;
const RESERVED1_OFFSET: usize = 352;
const RESERVED1_LEN: usize = 8;

const PAYLOAD_COMMITMENT_DOMAIN_V1: &[u8] = b"kagiroi.guest_codex_auth.payload_commitment.v1\0";
const FRAME_HMAC_DOMAIN_V1: &[u8] = b"kagiroi.guest_codex_auth.frame_hmac.v1\0";
const PROJECTION_BINDING_DOMAIN_V1: &[u8] = b"kagiroi.guest_codex_auth.projection_binding.v1\0";
const OWNER_ROOT_DOMAIN_V1: &[u8] = b"kagiroi.guest_codex_auth.owner_root.v1\0";

const _: () = assert!(RESERVED1_OFFSET + RESERVED1_LEN == GUEST_CODEX_AUTH_FRAME_HEADER_LEN_V1);

/// Non-secret identities that the guest later binds to the two command turns.
///
/// This deliberately has no `Debug` implementation so callers cannot
/// accidentally dump a complete collaboration identity alongside secret
/// frame material.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct GuestCodexAuthFrameBindingsV1 {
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

impl GuestCodexAuthFrameBindingsV1 {
    pub fn is_valid(&self) -> bool {
        nonzero(&self.run_id)
            && nonzero(&self.source_generation)
            && nonzero(&self.challenge)
            && nonzero(&self.task_id)
            && nonzero(&self.turn_one_nonce)
            && nonzero(&self.qemu_start_digest)
            && nonzero(&self.endpoint_digest)
            && nonzero(&self.projection_id)
            && nonzero(&self.auth_metadata_digest)
    }
}

/// Parsed non-secret header identity. Secret fields stay borrowed from the
/// caller-owned wire buffer during verification and are never copied into the
/// returned value.
pub struct GuestCodexAuthFrameHeaderV1 {
    bindings: GuestCodexAuthFrameBindingsV1,
    payload_len: usize,
}

/// Complete authenticated frame result with the opaque publication owner
/// root derived inside the verifier from the frame's one-shot HMAC key.
///
/// This type deliberately has no `Debug`, `Clone`, or `Copy` implementation.
/// Neither the raw key nor payload commitment can be recovered from it.
pub struct VerifiedGuestCodexAuthFrameV1 {
    bindings: GuestCodexAuthFrameBindingsV1,
    owner_root: crate::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOwnerRootV1,
}

impl VerifiedGuestCodexAuthFrameV1 {
    pub fn into_parts(
        self,
    ) -> (
        GuestCodexAuthFrameBindingsV1,
        crate::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOwnerRootV1,
    ) {
        (self.bindings, self.owner_root)
    }
}

impl GuestCodexAuthFrameHeaderV1 {
    pub const fn bindings(&self) -> GuestCodexAuthFrameBindingsV1 {
        self.bindings
    }

    pub const fn payload_len(&self) -> usize {
        self.payload_len
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuestCodexAuthFrameErrorV1 {
    InvalidHeaderLength,
    InvalidMagic,
    UnsupportedVersion,
    NonZeroReserved,
    InvalidSequence,
    InvalidPayloadLength,
    InvalidBinding,
    InvalidSecretMaterial,
    PayloadCommitmentMismatch,
    FrameHmacMismatch,
}

pub fn parse_guest_codex_auth_frame_header_v1(
    bytes: &[u8],
) -> Result<GuestCodexAuthFrameHeaderV1, GuestCodexAuthFrameErrorV1> {
    use GuestCodexAuthFrameErrorV1 as Error;

    if bytes.len() != GUEST_CODEX_AUTH_FRAME_HEADER_LEN_V1 {
        return Err(Error::InvalidHeaderLength);
    }
    if bytes[MAGIC_OFFSET..VERSION_OFFSET] != GUEST_CODEX_AUTH_FRAME_MAGIC_V1 {
        return Err(Error::InvalidMagic);
    }
    if read_u16(bytes, VERSION_OFFSET) != GUEST_CODEX_AUTH_FRAME_VERSION_V1 {
        return Err(Error::UnsupportedVersion);
    }
    if usize::from(read_u16(bytes, HEADER_LEN_OFFSET)) != GUEST_CODEX_AUTH_FRAME_HEADER_LEN_V1 {
        return Err(Error::InvalidHeaderLength);
    }
    if read_u32(bytes, FLAGS_OFFSET) != 0
        || read_u32(bytes, RESERVED0_OFFSET) != 0
        || bytes[RESERVED1_OFFSET..] != [0; RESERVED1_LEN]
    {
        return Err(Error::NonZeroReserved);
    }
    if read_u64(bytes, SEQUENCE_OFFSET) != GUEST_CODEX_AUTH_FRAME_SEQUENCE_V1 {
        return Err(Error::InvalidSequence);
    }
    let payload_len = read_u32(bytes, PAYLOAD_LEN_OFFSET) as usize;
    if payload_len == 0 || payload_len > GUEST_CODEX_AUTH_FRAME_PAYLOAD_MAX_V1 {
        return Err(Error::InvalidPayloadLength);
    }

    let bindings = GuestCodexAuthFrameBindingsV1 {
        run_id: read_array(bytes, RUN_ID_OFFSET),
        source_generation: read_array(bytes, SOURCE_GENERATION_OFFSET),
        challenge: read_array(bytes, CHALLENGE_OFFSET),
        task_id: read_array(bytes, TASK_ID_OFFSET),
        turn_one_nonce: read_array(bytes, TURN_ONE_NONCE_OFFSET),
        qemu_start_digest: read_array(bytes, QEMU_START_DIGEST_OFFSET),
        endpoint_digest: read_array(bytes, ENDPOINT_DIGEST_OFFSET),
        projection_id: read_array(bytes, PROJECTION_ID_OFFSET),
        auth_metadata_digest: read_array(bytes, AUTH_METADATA_DIGEST_OFFSET),
    };
    if !bindings.is_valid() {
        return Err(Error::InvalidBinding);
    }
    let payload_commitment = read_array_ref::<32>(bytes, PAYLOAD_COMMITMENT_OFFSET);
    let one_shot_hmac_key = read_array_ref::<32>(bytes, ONE_SHOT_HMAC_KEY_OFFSET);
    let frame_hmac = read_array_ref::<32>(bytes, FRAME_HMAC_OFFSET);
    if !nonzero(payload_commitment) || !nonzero(one_shot_hmac_key) || !nonzero(frame_hmac) {
        return Err(Error::InvalidSecretMaterial);
    }
    Ok(GuestCodexAuthFrameHeaderV1 {
        bindings,
        payload_len,
    })
}

/// Encodes the exact v1 header.  The caller computes the commitment and HMAC
/// with the helpers below; no secret-bearing semantic object is returned.
pub fn encode_guest_codex_auth_frame_header_v1(
    output: &mut [u8],
    bindings: &GuestCodexAuthFrameBindingsV1,
    payload_len: usize,
    payload_commitment: &[u8; 32],
    one_shot_hmac_key: &[u8; 32],
    frame_hmac: &[u8; 32],
) -> Result<(), GuestCodexAuthFrameErrorV1> {
    use GuestCodexAuthFrameErrorV1 as Error;

    // A failed second-pass encode must not leave an earlier secret-bearing
    // header in a reusable caller buffer.
    zeroize_bytes(output);
    if output.len() != GUEST_CODEX_AUTH_FRAME_HEADER_LEN_V1 {
        return Err(Error::InvalidHeaderLength);
    }
    if payload_len == 0 || payload_len > GUEST_CODEX_AUTH_FRAME_PAYLOAD_MAX_V1 {
        return Err(Error::InvalidPayloadLength);
    }
    if !bindings.is_valid() {
        return Err(Error::InvalidBinding);
    }
    if !nonzero(payload_commitment) || !nonzero(one_shot_hmac_key) {
        return Err(Error::InvalidSecretMaterial);
    }
    output[MAGIC_OFFSET..VERSION_OFFSET].copy_from_slice(&GUEST_CODEX_AUTH_FRAME_MAGIC_V1);
    write_u16(output, VERSION_OFFSET, GUEST_CODEX_AUTH_FRAME_VERSION_V1);
    write_u16(
        output,
        HEADER_LEN_OFFSET,
        GUEST_CODEX_AUTH_FRAME_HEADER_LEN_V1 as u16,
    );
    write_u64(output, SEQUENCE_OFFSET, GUEST_CODEX_AUTH_FRAME_SEQUENCE_V1);
    write_u32(output, PAYLOAD_LEN_OFFSET, payload_len as u32);
    output[RUN_ID_OFFSET..SOURCE_GENERATION_OFFSET].copy_from_slice(&bindings.run_id);
    output[SOURCE_GENERATION_OFFSET..CHALLENGE_OFFSET].copy_from_slice(&bindings.source_generation);
    output[CHALLENGE_OFFSET..TASK_ID_OFFSET].copy_from_slice(&bindings.challenge);
    output[TASK_ID_OFFSET..TURN_ONE_NONCE_OFFSET].copy_from_slice(&bindings.task_id);
    output[TURN_ONE_NONCE_OFFSET..QEMU_START_DIGEST_OFFSET]
        .copy_from_slice(&bindings.turn_one_nonce);
    output[QEMU_START_DIGEST_OFFSET..ENDPOINT_DIGEST_OFFSET]
        .copy_from_slice(&bindings.qemu_start_digest);
    output[ENDPOINT_DIGEST_OFFSET..PROJECTION_ID_OFFSET].copy_from_slice(&bindings.endpoint_digest);
    output[PROJECTION_ID_OFFSET..AUTH_METADATA_DIGEST_OFFSET]
        .copy_from_slice(&bindings.projection_id);
    output[AUTH_METADATA_DIGEST_OFFSET..PAYLOAD_COMMITMENT_OFFSET]
        .copy_from_slice(&bindings.auth_metadata_digest);
    output[PAYLOAD_COMMITMENT_OFFSET..ONE_SHOT_HMAC_KEY_OFFSET].copy_from_slice(payload_commitment);
    output[ONE_SHOT_HMAC_KEY_OFFSET..FRAME_HMAC_OFFSET].copy_from_slice(one_shot_hmac_key);
    output[FRAME_HMAC_OFFSET..RESERVED1_OFFSET].copy_from_slice(frame_hmac);
    Ok(())
}

/// Verifies the complete frame without exposing the received key,
/// commitment, or tag to the caller.  Both comparisons are completed before
/// either mismatch is reported.
pub fn verify_guest_codex_auth_frame_v1(
    header_bytes: &[u8],
    payload: &[u8],
) -> Result<GuestCodexAuthFrameBindingsV1, GuestCodexAuthFrameErrorV1> {
    let header = parse_guest_codex_auth_frame_header_v1(header_bytes)?;
    if payload.len() != header.payload_len {
        return Err(GuestCodexAuthFrameErrorV1::InvalidPayloadLength);
    }
    let expected_commitment = read_array_ref(header_bytes, PAYLOAD_COMMITMENT_OFFSET);
    let one_shot_hmac_key = read_array_ref(header_bytes, ONE_SHOT_HMAC_KEY_OFFSET);
    let expected_hmac = read_array_ref(header_bytes, FRAME_HMAC_OFFSET);
    let mut actual_commitment = guest_codex_auth_payload_commitment_v1(payload);
    let commitment_valid =
        guest_codex_auth_constant_time_tag_eq_v1(expected_commitment, &actual_commitment);
    let mut actual_hmac =
        match guest_codex_auth_frame_hmac_v1(header_bytes, payload, one_shot_hmac_key) {
            Ok(actual_hmac) => actual_hmac,
            Err(error) => {
                zeroize_bytes(&mut actual_commitment);
                return Err(error);
            }
        };
    let hmac_valid = guest_codex_auth_constant_time_tag_eq_v1(expected_hmac, &actual_hmac);
    let bindings = header.bindings;
    zeroize_bytes(&mut actual_commitment);
    zeroize_bytes(&mut actual_hmac);
    if !commitment_valid {
        return Err(GuestCodexAuthFrameErrorV1::PayloadCommitmentMismatch);
    }
    if !hmac_valid {
        return Err(GuestCodexAuthFrameErrorV1::FrameHmacMismatch);
    }
    Ok(bindings)
}

/// Verifies the complete frame and derives the publication owner root without
/// exposing the frame one-shot key, header secret fields, or payload
/// commitment to the caller.
pub fn verify_guest_codex_auth_frame_and_derive_owner_v1(
    header_bytes: &[u8],
    payload: &[u8],
) -> Result<VerifiedGuestCodexAuthFrameV1, GuestCodexAuthFrameErrorV1> {
    let bindings = verify_guest_codex_auth_frame_v1(header_bytes, payload)?;
    let one_shot_hmac_key = read_array_ref::<32>(header_bytes, ONE_SHOT_HMAC_KEY_OFFSET);
    let mut binding_digest = guest_codex_auth_projection_binding_digest_v1(&bindings);
    let mut owner_root_bytes =
        secure_hmac_sha256_parts(one_shot_hmac_key, &[OWNER_ROOT_DOMAIN_V1, &binding_digest]);
    zeroize_bytes(&mut binding_digest);
    let owner_root =
        crate::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOwnerRootV1::take_from_bytes(
            &mut owner_root_bytes,
        )
        .map_err(|_| GuestCodexAuthFrameErrorV1::InvalidSecretMaterial)?;
    Ok(VerifiedGuestCodexAuthFrameV1 {
        bindings,
        owner_root,
    })
}

pub fn guest_codex_auth_payload_commitment_v1(payload: &[u8]) -> [u8; 32] {
    let payload_len = (payload.len() as u64).to_le_bytes();
    secure_sha256_parts(&[PAYLOAD_COMMITMENT_DOMAIN_V1, &payload_len, payload])
}

/// Canonical non-secret digest used to correlate Ready/Installed events with
/// the exact arm request and the subsequently authenticated frame.
pub fn guest_codex_auth_projection_binding_digest_v1(
    bindings: &GuestCodexAuthFrameBindingsV1,
) -> [u8; 32] {
    secure_sha256_parts(&[
        PROJECTION_BINDING_DOMAIN_V1,
        &bindings.run_id,
        &bindings.source_generation,
        &bindings.challenge,
        &bindings.task_id,
        &bindings.turn_one_nonce,
        &bindings.qemu_start_digest,
        &bindings.endpoint_digest,
        &bindings.projection_id,
        &bindings.auth_metadata_digest,
    ])
}

/// Computes HMAC-SHA256 manually so this ABI contract does not acquire a
/// second MAC implementation or a default-feature dependency.
pub fn guest_codex_auth_frame_hmac_v1(
    header: &[u8],
    payload: &[u8],
    one_shot_hmac_key: &[u8; 32],
) -> Result<[u8; 32], GuestCodexAuthFrameErrorV1> {
    if header.len() != GUEST_CODEX_AUTH_FRAME_HEADER_LEN_V1 {
        return Err(GuestCodexAuthFrameErrorV1::InvalidHeaderLength);
    }
    if payload.is_empty() || payload.len() > GUEST_CODEX_AUTH_FRAME_PAYLOAD_MAX_V1 {
        return Err(GuestCodexAuthFrameErrorV1::InvalidPayloadLength);
    }
    if !nonzero(one_shot_hmac_key) {
        return Err(GuestCodexAuthFrameErrorV1::InvalidSecretMaterial);
    }

    let zero_frame_hmac = [0u8; 32];
    Ok(secure_hmac_sha256_parts(
        one_shot_hmac_key,
        &[
            FRAME_HMAC_DOMAIN_V1,
            &header[..FRAME_HMAC_OFFSET],
            &zero_frame_hmac,
            &header[RESERVED1_OFFSET..],
            payload,
        ],
    ))
}

pub fn guest_codex_auth_constant_time_tag_eq_v1(left: &[u8; 32], right: &[u8; 32]) -> bool {
    let mut difference = 0u8;
    for index in 0..left.len() {
        difference |= left[index] ^ right[index];
    }
    difference == 0
}

fn read_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(read_array(bytes, offset))
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(read_array(bytes, offset))
}

fn read_u64(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(read_array(bytes, offset))
}

fn read_array<const N: usize>(bytes: &[u8], offset: usize) -> [u8; N] {
    let mut output = [0u8; N];
    output.copy_from_slice(&bytes[offset..offset + N]);
    output
}

fn read_array_ref<const N: usize>(bytes: &[u8], offset: usize) -> &[u8; N] {
    // Every caller has already required the fixed v1 header length.
    bytes[offset..offset + N]
        .try_into()
        .expect("fixed guest Codex auth header slice")
}

fn write_u16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn write_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn write_u64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn nonzero(bytes: &[u8]) -> bool {
    bytes.iter().fold(0u8, |acc, byte| acc | byte) != 0
}

/// Hashes without leaving the final partial input block in the `sha2`
/// wrapper's internal block buffer.  `BlockBuffer::reset` only resets its
/// cursor, so the complete wrapper storage is volatile-cleared under
/// `ManuallyDrop` after finalization.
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

fn secure_hmac_sha256_parts(key: &[u8; 32], parts: &[&[u8]]) -> [u8; 32] {
    let mut inner_pad = [0x36u8; 64];
    let mut outer_pad = [0x5cu8; 64];
    for index in 0..key.len() {
        inner_pad[index] ^= key[index];
        outer_pad[index] ^= key[index];
    }
    let mut hasher = ManuallyDrop::new(Sha256::new());
    Digest::update(&mut *hasher, &inner_pad);
    for part in parts {
        Digest::update(&mut *hasher, *part);
    }
    let mut inner_digest: [u8; 32] = Digest::finalize_reset(&mut *hasher).into();
    Digest::update(&mut *hasher, &outer_pad);
    Digest::update(&mut *hasher, &inner_digest);
    let output: [u8; 32] = Digest::finalize_reset(&mut *hasher).into();
    let hasher_ptr = (&mut *hasher as *mut Sha256).cast::<u8>();
    for offset in 0..core::mem::size_of::<Sha256>() {
        unsafe { core::ptr::write_volatile(hasher_ptr.add(offset), 0) };
    }
    zeroize_bytes(&mut inner_pad);
    zeroize_bytes(&mut outer_pad);
    zeroize_bytes(&mut inner_digest);
    compiler_fence(Ordering::SeqCst);
    output
}

fn zeroize_bytes(bytes: &mut [u8]) {
    for byte in bytes {
        unsafe { core::ptr::write_volatile(byte as *mut u8, 0) };
    }
    compiler_fence(Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn valid_header(payload: &[u8]) -> [u8; GUEST_CODEX_AUTH_FRAME_HEADER_LEN_V1] {
        let mut output = [0u8; GUEST_CODEX_AUTH_FRAME_HEADER_LEN_V1];
        let key = [0xa5; 32];
        let commitment = guest_codex_auth_payload_commitment_v1(payload);
        encode_guest_codex_auth_frame_header_v1(
            &mut output,
            &bindings(),
            payload.len(),
            &commitment,
            &key,
            &[1; 32],
        )
        .unwrap();
        let tag = guest_codex_auth_frame_hmac_v1(&output, payload, &key).unwrap();
        output[FRAME_HMAC_OFFSET..RESERVED1_OFFSET].copy_from_slice(&tag);
        output
    }

    #[test]
    fn fixed_header_round_trip_binds_payload() {
        let payload = &[0x6bu8; 129];
        let header_bytes = valid_header(payload);
        let header = parse_guest_codex_auth_frame_header_v1(&header_bytes).unwrap();
        assert!(header.bindings() == bindings());
        assert_eq!(header.payload_len(), payload.len());
        drop(header);
        let verified = verify_guest_codex_auth_frame_v1(&header_bytes, payload).unwrap();
        assert!(verified == bindings());
    }

    #[test]
    fn verified_frame_derives_opaque_owner_for_context_bound_permit() {
        let payload = &[0x6bu8; 129];
        let header_bytes = valid_header(payload);
        let verified = verify_guest_codex_auth_frame_and_derive_owner_v1(&header_bytes, payload)
            .expect("verified owner");
        let (verified_bindings, owner_root) = verified.into_parts();
        assert!(verified_bindings == bindings());
        let mut authority = match owner_root.bind_generation(7) {
            Ok(authority) => authority,
            Err(_) => panic!("owner authority"),
        };
        let context = crate::linux_compat_ephemeral::linux_compat_ephemeral_private_file_consumer_binding_context_v1(
            &verified_bindings.run_id,
            &verified_bindings.task_id,
            &verified_bindings.turn_one_nonce,
            1,
        );
        let permit = authority
            .issue_consumer_permit(context)
            .expect("consumer permit");
        assert!(authority.accepts_consumer_permit(&permit));

        let mut tampered = payload.to_vec();
        tampered[0] ^= 1;
        assert!(matches!(
            verify_guest_codex_auth_frame_and_derive_owner_v1(&header_bytes, &tampered),
            Err(GuestCodexAuthFrameErrorV1::PayloadCommitmentMismatch)
        ));
    }

    #[test]
    fn canonical_crypto_vectors_are_stable() {
        let payload = &[0x6bu8; 129];
        let key = [0xa5; 32];
        let commitment = guest_codex_auth_payload_commitment_v1(payload);
        assert_eq!(
            commitment,
            [
                0x9c, 0x71, 0xe8, 0xb3, 0xfb, 0x7d, 0x2b, 0xc8, 0x36, 0x3d, 0x04, 0x2f, 0xe2, 0xd2,
                0x15, 0x5e, 0x6e, 0x35, 0xb0, 0x50, 0xa1, 0xc9, 0xd7, 0x1d, 0x98, 0x89, 0x5f, 0x0a,
                0x38, 0x7d, 0x71, 0xf8,
            ]
        );
        let mut header = [0u8; GUEST_CODEX_AUTH_FRAME_HEADER_LEN_V1];
        encode_guest_codex_auth_frame_header_v1(
            &mut header,
            &bindings(),
            payload.len(),
            &commitment,
            &key,
            &[1; 32],
        )
        .unwrap();
        assert_eq!(
            guest_codex_auth_frame_hmac_v1(&header, payload, &key).unwrap(),
            [
                0x3f, 0x5c, 0x34, 0x15, 0x87, 0xde, 0x70, 0x08, 0xde, 0xbc, 0x86, 0x8c, 0x4b, 0x75,
                0x1b, 0x28, 0x68, 0x8e, 0x0b, 0xaf, 0xd7, 0x52, 0x5a, 0x0c, 0x6f, 0x8e, 0xed, 0x45,
                0xe5, 0xec, 0xb8, 0x52,
            ]
        );
        assert_eq!(
            guest_codex_auth_projection_binding_digest_v1(&bindings()),
            [
                0xc2, 0x32, 0x46, 0xc3, 0x46, 0xf0, 0xb6, 0xaf, 0x50, 0xdc, 0x27, 0xd0, 0x03, 0xd4,
                0x1c, 0x50, 0x98, 0x21, 0xab, 0x91, 0x9f, 0xfc, 0xe1, 0xb8, 0xbd, 0x59, 0x3a, 0x6e,
                0x88, 0x12, 0x8a, 0x02,
            ]
        );
    }

    #[test]
    fn header_rejects_version_sequence_reserved_and_oversize() {
        let payload = b"{}";
        let valid = valid_header(payload);
        for (offset, value, expected) in [
            (
                VERSION_OFFSET,
                2u64,
                GuestCodexAuthFrameErrorV1::UnsupportedVersion,
            ),
            (
                SEQUENCE_OFFSET,
                2u64,
                GuestCodexAuthFrameErrorV1::InvalidSequence,
            ),
            (
                FLAGS_OFFSET,
                1u64,
                GuestCodexAuthFrameErrorV1::NonZeroReserved,
            ),
        ] {
            let mut candidate = valid;
            if offset == VERSION_OFFSET {
                write_u16(&mut candidate, offset, value as u16);
            } else if offset == SEQUENCE_OFFSET {
                write_u64(&mut candidate, offset, value);
            } else {
                write_u32(&mut candidate, offset, value as u32);
            }
            let error = match parse_guest_codex_auth_frame_header_v1(&candidate) {
                Ok(_) => panic!("mutated header unexpectedly accepted"),
                Err(error) => error,
            };
            assert_eq!(error, expected);
        }

        let mut oversized = valid;
        write_u32(
            &mut oversized,
            PAYLOAD_LEN_OFFSET,
            (GUEST_CODEX_AUTH_FRAME_PAYLOAD_MAX_V1 + 1) as u32,
        );
        let error = match parse_guest_codex_auth_frame_header_v1(&oversized) {
            Ok(_) => panic!("oversized header unexpectedly accepted"),
            Err(error) => error,
        };
        assert_eq!(error, GuestCodexAuthFrameErrorV1::InvalidPayloadLength);
    }

    #[test]
    fn failed_encode_clears_reusable_secret_header_buffer() {
        let mut output = [0xa5; GUEST_CODEX_AUTH_FRAME_HEADER_LEN_V1];
        assert_eq!(
            encode_guest_codex_auth_frame_header_v1(
                &mut output,
                &bindings(),
                0,
                &[1; 32],
                &[2; 32],
                &[3; 32],
            ),
            Err(GuestCodexAuthFrameErrorV1::InvalidPayloadLength)
        );
        assert!(output.iter().all(|byte| *byte == 0));
    }
}
