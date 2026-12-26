use super::scanline::{bytes, pixels};

#[repr(align(64))]
struct Aligned([u8; 544]);

#[test]
fn compares_both_edges_and_each_bit_even_across_distinct_alignments() {
    for x in 0..8 {
        for y in 0..8 {
            let left = Aligned(core::array::from_fn(|i| {
                (i as u8).wrapping_mul(197).wrapping_add(43)
            }));
            let mut right = Aligned([0; 544]);
            let a = &left.0[x..x + 516];
            let b = &mut right.0[y..y + a.len()];
            b.copy_from_slice(a);
            for n in 0..a.len() {
                assert!(bytes(&a[..n], &b[..n]));
                assert!(!bytes(&a[..n + 1], &b[..n]));
                assert!(!bytes(&a[..n], &b[..n + 1]));
                b[n] ^= 0x80;
                assert!(bytes(&a[..n], &b[..n]));
                assert!(!bytes(&a[..n + 1], &b[..n + 1]));
                b[n] ^= 0x80;
            }
            for i in 0..a.len() {
                for bit in 0..8 {
                    b[i] ^= 1 << bit;
                    assert!(!bytes(a, b), "x={x} y={y} i={i} bit={bit}");
                    b[i] ^= 1 << bit;
                }
            }
            // The same bit twice in one word lane must not cancel.
            b[12] ^= 0x20;
            b[140] ^= 0x20;
            assert!(!bytes(a, b));
        }
    }
}

#[test]
fn pixels_match_the_scalar_oracle_with_every_remainder() {
    let left: [u32; 322] = core::array::from_fn(|i| (i as u32).wrapping_mul(2097941));
    for x in 0..2 {
        for y in 0..2 {
            let mut right = [0u32; 322];
            let a = &left[x..x + 320];
            let b = &mut right[y..y + a.len()];
            b.copy_from_slice(a);
            for n in 0..a.len() {
                assert!(pixels(&a[..n], &b[..n]));
                assert!(!pixels(&a[..n], &b[..n + 1]));
                assert!(!pixels(&a[..n + 1], &b[..n]));
                for bit in 0..32 {
                    b[n] ^= 1 << bit;
                    for k in [n, n + 1, a.len()] {
                        assert_eq!(pixels(&a[..k], &b[..k]), a[..k] == b[..k]);
                    }
                    b[n] ^= 1 << bit;
                }
            }
        }
    }
}
