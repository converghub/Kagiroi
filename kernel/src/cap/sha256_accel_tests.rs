use super::sha256_accel::{HmacSha256Key, digest};
use hmac::{Hmac, Mac};
use sha2::Digest;

fn pattern(len: usize, seed: u8) -> [u8; 300] {
    let mut bytes = [0u8; 300];
    for (index, byte) in bytes.iter_mut().enumerate().take(len) {
        *byte = (index as u8).wrapping_mul(31).wrapping_add(seed) ^ (index >> 3) as u8;
    }
    bytes
}

#[test]
fn digest_equals_the_reference_at_every_padding_boundary() {
    // Empty, one-block and two-block paddings, and multi-block bodies.
    assert_eq!(
        digest(b"abc"),
        [
            0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
            0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
            0xf2, 0x00, 0x15, 0xad,
        ]
    );
    for len in 0..=300 {
        let bytes = pattern(len, 7);
        let expected: [u8; 32] = sha2::Sha256::digest(&bytes[..len]).into();
        assert_eq!(digest(&bytes[..len]), expected, "len={len}");
    }
}

#[test]
fn prepared_key_mac_equals_the_reference_for_split_messages() {
    for seed in [0u8, 1, 0x5a, 0xff] {
        let mut key = [0u8; 32];
        key.copy_from_slice(&pattern(32, seed)[..32]);
        let prepared = HmacSha256Key::new(&key);
        for len in [0usize, 1, 37, 55, 56, 63, 64, 65, 119, 120, 128, 300] {
            let bytes = pattern(len, seed.wrapping_add(3));
            let mut reference =
                Hmac::<sha2::Sha256>::new_from_slice(&key).expect("HMAC-SHA256 accepts fixed key");
            reference.update(&bytes[..len]);
            let expected: [u8; 32] = reference.finalize().into_bytes().into();
            let cut = len / 3;
            assert_eq!(
                prepared.mac(&[&bytes[..cut], &bytes[cut..len]]),
                expected,
                "seed={seed} len={len}"
            );
            // The prepared key is reusable: a second MAC is identical.
            assert_eq!(prepared.mac(&[&bytes[..len]]), expected);
        }
    }
}
