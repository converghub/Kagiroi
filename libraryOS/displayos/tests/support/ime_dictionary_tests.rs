include!("../../src/ui/ime/dict.rs");

mod tests {
    use super::*;

    fn slow(mut state: u32, bytes: &[u8]) -> u32 {
        for &x in bytes {
            state ^= u32::from(x);
            for _ in 0..8 {
                state = if state & 1 == 1 {
                    (state >> 1) ^ 0xEDB8_8320
                } else {
                    state >> 1
                };
            }
        }
        state
    }

    #[test]
    fn dictionary_checksum_agrees_with_all_bit_steps_and_every_lane() {
        assert_eq!(crc32(&[]), 0);
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
        let bytes = &BYTES[16..];
        let expected = u32_at(BYTES, 12);
        assert_eq!(crc32(bytes), expected);
        assert_eq!(!slow(!0, bytes), expected);
        for lane in 0..8 {
            for value in 0..=255 {
                let mut word = [0; 8];
                word[lane] = value;
                assert_eq!(update(0, &word), slow(0, &word));
            }
        }
        for bit in 0..32 {
            let start = 1 << bit;
            assert_eq!(update(start, &[0; 8]), slow(start, &[0; 8]));
        }
        for offset in 0..16 {
            for len in 0..129 {
                let word = &bytes[offset..offset + len];
                let mid = len / 2;
                assert_eq!(update(!0, word), slow(!0, word));
                assert_eq!(update(update(!0, &word[..mid]), &word[mid..]), !crc32(word));
            }
        }
    }
}
