//! Architecture-neutral capability authentication core.
//!
//! This module owns only deterministic key derivation and fixed-width token
//! authentication. Resource lookup, expiry policy, logging, and boot-secret
//! custody stay in the kernel adapter.

use hmac::{Hmac, Mac};
use sha2::Sha256;
#[cfg(any(test, target_arch = "wasm32"))]
use subtle::ConstantTimeEq;

pub(crate) const CAPABILITY_KEY_DERIVATION_DOMAIN_V1: &[u8] = b"kagiroi-cap-key";
pub(crate) const CAPABILITY_TOKEN_DOMAIN_V3: &[u8] = b"kagiroi-cap-v3";

type HmacSha256 = Hmac<Sha256>;

fn derive_key(secret: &[u8; 32], key_id: u8, domain: &[u8]) -> [u8; 32] {
    let mut mac = HmacSha256::new_from_slice(secret).expect("HMAC-SHA256 accepts fixed key");
    mac.update(domain);
    mac.update(&[key_id]);
    let digest = mac.finalize().into_bytes();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

fn sign_with_domains(
    secret: &[u8; 32],
    res_id: u32,
    rights: u32,
    generation: u16,
    key_id: u8,
    expiry: u32,
    incarnation: u64,
    key_domain: &[u8],
    token_domain: &[u8],
) -> u64 {
    let derived = derive_key(secret, key_id, key_domain);
    let mut mac = HmacSha256::new_from_slice(&derived).expect("HMAC-SHA256 accepts fixed key");
    mac.update(token_domain);
    mac.update(&res_id.to_le_bytes());
    mac.update(&rights.to_le_bytes());
    mac.update(&generation.to_le_bytes());
    mac.update(&[key_id]);
    mac.update(&expiry.to_le_bytes());
    mac.update(&incarnation.to_le_bytes());
    let digest = mac.finalize().into_bytes();
    u64::from_le_bytes(
        digest[..8]
            .try_into()
            .expect("SHA-256 digest always contains eight bytes"),
    )
}

pub(crate) fn sign_capability_v3(
    secret: &[u8; 32],
    res_id: u32,
    rights: u32,
    generation: u16,
    key_id: u8,
    expiry: u32,
    incarnation: u64,
) -> u64 {
    sign_with_domains(
        secret,
        res_id,
        rights,
        generation,
        key_id,
        expiry,
        incarnation,
        CAPABILITY_KEY_DERIVATION_DOMAIN_V1,
        CAPABILITY_TOKEN_DOMAIN_V3,
    )
}

#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) fn verify_capability_v3(
    secret: &[u8; 32],
    res_id: u32,
    rights: u32,
    generation: u16,
    key_id: u8,
    expiry: u32,
    incarnation: u64,
    actual: u64,
) -> bool {
    let expected = sign_capability_v3(
        secret,
        res_id,
        rights,
        generation,
        key_id,
        expiry,
        incarnation,
    );
    expected.ct_eq(&actual).into()
}
