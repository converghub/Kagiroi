//! ASCII commands carry three zero bytes after every character. For a
//! one-byte scalar, folding those three FNV-1a steps needs one multiply.
pub(super) fn hash<const FOLD: bool>(cmd: &[char]) -> u64 {
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &ch in cmd {
        let value = ch as u32;
        if FOLD && value <= 255 {
            hash = (hash ^ u64::from(value)).wrapping_mul(PRIME.wrapping_pow(4));
        } else {
            for byte in value.to_le_bytes() {
                hash = (hash ^ u64::from(byte)).wrapping_mul(PRIME);
            }
        }
    }
    hash
}

#[test]
fn both_display_images_keep_the_wire_hash_for_every_scalar_and_mixed_text() {
    assert_eq!(
        hash::<true>(&['r', 'o', 'u', 't', 'e', ' ', '0']),
        0x88551e53b67f985c
    );
    for ch in (0..=0x10ffff).filter_map(char::from_u32) {
        assert_eq!(hash::<true>(&[ch]), hash::<false>(&[ch]));
    }
    let mixed = ['a', '\0', 'ÿ', 'Ā', '編', '集', '🌏', '\u{300}', 'Z'];
    for n in 0..=mixed.len() {
        assert_eq!(hash::<true>(&mixed[..n]), hash::<false>(&mixed[..n]));
    }
}
