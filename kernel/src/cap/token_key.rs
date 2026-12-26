//! Capability token keys prepared once per key id.
//!
//! `auth_core` derives the token key and keys an HMAC for every signature.
//! Both depend only on the boot secret and the key id, so the keyed state is
//! prepared once and reused. Every token equals `auth_core`'s token for the
//! same inputs; comparison stays constant-time.

use super::auth_core::{CAPABILITY_KEY_DERIVATION_DOMAIN_V1, CAPABILITY_TOKEN_DOMAIN_V3};
use super::sha256_accel::HmacSha256Key;
use subtle::ConstantTimeEq;

#[derive(Clone)]
pub(crate) struct CapabilityTokenKeyV3 {
    key: HmacSha256Key,
    key_id: u8,
}

impl CapabilityTokenKeyV3 {
    pub(crate) fn derive(secret: &[u8; 32], key_id: u8) -> Self {
        let derived =
            HmacSha256Key::new(secret).mac(&[CAPABILITY_KEY_DERIVATION_DOMAIN_V1, &[key_id]]);
        Self {
            key: HmacSha256Key::new(&derived),
            key_id,
        }
    }

    pub(crate) fn sign(
        &self,
        res_id: u32,
        rights: u32,
        generation: u16,
        expiry: u32,
        incarnation: u64,
    ) -> u64 {
        let digest = self.key.mac(&[
            CAPABILITY_TOKEN_DOMAIN_V3,
            &res_id.to_le_bytes(),
            &rights.to_le_bytes(),
            &generation.to_le_bytes(),
            &[self.key_id],
            &expiry.to_le_bytes(),
            &incarnation.to_le_bytes(),
        ]);
        u64::from_le_bytes(
            digest[..8]
                .try_into()
                .expect("SHA-256 digest always contains eight bytes"),
        )
    }

    pub(crate) fn verify(
        &self,
        res_id: u32,
        rights: u32,
        generation: u16,
        expiry: u32,
        incarnation: u64,
        actual: u64,
    ) -> bool {
        self.sign(res_id, rights, generation, expiry, incarnation)
            .ct_eq(&actual)
            .into()
    }
}

#[cfg(test)]
mod tests {
    use super::super::auth_core::{sign_capability_v3, verify_capability_v3};
    use super::*;

    #[test]
    fn prepared_key_tokens_equal_the_per_call_derivation() {
        for secret_seed in [0u8, 0x5a, 0xff] {
            let mut secret = [secret_seed; 32];
            secret[7] ^= 0x31;
            for key_id in [0u8, 1, 0x29, 0xff] {
                let key = CapabilityTokenKeyV3::derive(&secret, key_id);
                for (res_id, rights, generation, expiry, incarnation) in [
                    (0u32, 0u32, 1u16, 0u32, 0u64),
                    (0x1234_5678, 0xb, 0x1357, 0x2468_ace0, 0x0123_4567_89ab_cdef),
                    (u32::MAX, u32::MAX, u16::MAX, u32::MAX, u64::MAX),
                    (7, 3, 2, 0, 1),
                ] {
                    let expected = sign_capability_v3(
                        &secret,
                        res_id,
                        rights,
                        generation,
                        key_id,
                        expiry,
                        incarnation,
                    );
                    assert_eq!(
                        key.sign(res_id, rights, generation, expiry, incarnation),
                        expected
                    );
                    assert!(key.verify(res_id, rights, generation, expiry, incarnation, expected));
                    assert!(!key.verify(
                        res_id,
                        rights,
                        generation,
                        expiry,
                        incarnation,
                        expected ^ 1
                    ));
                    assert!(verify_capability_v3(
                        &secret,
                        res_id,
                        rights,
                        generation,
                        key_id,
                        expiry,
                        incarnation,
                        key.sign(res_id, rights, generation, expiry, incarnation),
                    ));
                }
            }
        }
    }
}
