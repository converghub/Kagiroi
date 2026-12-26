//! S3's private, input-only update scanners. No allocator, system calls, code
//! pointers or writable arguments. The scalar tail is shared by all splice modes.
#![feature(portable_simd)]

const LIMIT: usize = 65_536;

#[cfg(target_arch = "aarch64")]
#[inline(always)]
fn asm64(a: &[u8; 64], b: &[u8; 64]) -> bool {
    let changed: u32;
    // SAFETY: both arrays are valid for all 64 bytes, including unaligned
    // starts. No access to the next block. Every register written is listed.
    unsafe {
        core::arch::asm!(
            "ldp q0, q1, [{a}]",
            "ldp q2, q3, [{b}]",
            "ldp q4, q5, [{a}, #32]",
            "ldp q6, q7, [{b}, #32]",
            "eor v0.16b, v0.16b, v2.16b",
            "eor v1.16b, v1.16b, v3.16b",
            "eor v4.16b, v4.16b, v6.16b",
            "eor v5.16b, v5.16b, v7.16b",
            "orr v0.16b, v0.16b, v1.16b",
            "orr v4.16b, v4.16b, v5.16b",
            "orr v0.16b, v0.16b, v4.16b",
            "umaxv b0, v0.16b",
            "umov {changed:w}, v0.b[0]",
            a = in(reg) a.as_ptr(), b = in(reg) b.as_ptr(),
            changed = lateout(reg) changed,
            out("v0") _, out("v1") _, out("v2") _, out("v3") _,
            out("v4") _, out("v5") _, out("v6") _, out("v7") _,
            options(nostack, readonly, pure, preserves_flags),
        );
    }
    changed == 0
}

#[inline(always)]
fn block<const N: usize, const BACK: bool>(s: &[u8], done: usize) -> &[u8; N] {
    let start = if BACK { s.len() - done - N } else { done };
    s[start..start + N].try_into().unwrap()
}

#[inline(always)]
fn same64<const MODE: u32>(a: &[u8; 64], b: &[u8; 64]) -> bool {
    use core::simd::{Simd, cmp::SimdPartialEq};
    #[cfg(target_arch = "aarch64")]
    if MODE == 2 {
        return asm64(a, b);
    }
    Simd::<u8, 64>::from_array(*a)
        .simd_eq(Simd::from_array(*b))
        .all()
}

fn common<const MODE: u32, const BACK: bool>(a: &[u8], b: &[u8]) -> usize {
    let n = a.len().min(b.len());
    let mut done = 0;
    if MODE != 0 {
        while n - done >= 64
            && same64::<MODE>(block::<64, BACK>(a, done), block::<64, BACK>(b, done))
        {
            done += 64;
        }
    }
    while n - done >= 8 {
        let diff = u64::from_le_bytes(*block::<8, BACK>(a, done))
            ^ u64::from_le_bytes(*block::<8, BACK>(b, done));
        if diff != 0 {
            let bits = if BACK {
                diff.leading_zeros()
            } else {
                diff.trailing_zeros()
            };
            return done + bits as usize / 8;
        }
        done += 8;
    }
    while done < n && block::<1, BACK>(a, done) == block::<1, BACK>(b, done) {
        done += 1;
    }
    done
}

/// The high word counts the common prefix. Never count its bytes twice.
fn spans<const MODE: u32>(old: &[u8], new: &[u8]) -> u64 {
    let first = common::<MODE, false>(old, new);
    let last = common::<MODE, true>(&old[first..], &new[first..]);
    ((first as u64) << 32) | last as u64
}

/// # Safety
/// The caller must keep two immutable byte buffers of the supplied lengths
/// alive until return. Overlapping buffers are allowed. Mode 2 is exposed
/// only on AArch64. An invalid selector never dispatches to another backend.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagiroi_spans_v1(
    a: *const u8,
    na: usize,
    b: *const u8,
    nb: usize,
    mode: u32,
) -> u64 {
    if a.is_null() || b.is_null() || na > LIMIT || nb > LIMIT {
        return u64::MAX;
    }
    // SAFETY: the caller owns both buffers, and the size and null checks
    // above precede slice construction.
    let (a, b) = unsafe {
        (
            core::slice::from_raw_parts(a, na),
            core::slice::from_raw_parts(b, nb),
        )
    };
    match mode {
        0 => spans::<0>(a, b),
        1 => spans::<1>(a, b),
        #[cfg(target_arch = "aarch64")]
        2 => spans::<2>(a, b),
        _ => u64::MAX,
    }
}

// A set bit witnesses at least one distinct three-byte string. Hash collisions
// can only make this underestimate smaller. Keep the table private to the call.
fn occupied_triples(data: &[u8]) -> u32 {
    let mut seen = [0u64; 1024];
    for w in data.windows(3) {
        let key = u32::from_be_bytes([0, w[0], w[1], w[2]]);
        let h = (key.wrapping_mul(0x9e37_79b1) >> 16) as usize;
        seen[h >> 6] |= 1 << (h & 63);
    }
    seen.iter().map(|word| word.count_ones()).sum()
}

/// # Safety
/// The caller owns a readable, immutable buffer of `len` bytes for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kagiroi_triples_v1(data: *const u8, len: usize) -> u32 {
    if data.is_null() || len > LIMIT {
        return u32::MAX;
    }
    // SAFETY: caller's lifetime guarantee and the preceding length check.
    occupied_triples(unsafe { core::slice::from_raw_parts(data, len) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(a: &[u8], b: &[u8]) {
        let first = a.iter().zip(b).take_while(|(x, y)| x == y).count();
        let last = a[first..]
            .iter()
            .rev()
            .zip(b[first..].iter().rev())
            .take_while(|(x, y)| x == y)
            .count();
        for mode in 0..=1 + u32::from(cfg!(target_arch = "aarch64")) {
            // SAFETY: ordinary borrowed slices are live through the call.
            let v = unsafe { kagiroi_spans_v1(a.as_ptr(), a.len(), b.as_ptr(), b.len(), mode) };
            assert_eq!((v >> 32, v as u32), (first as u64, last as u32));
        }
    }

    #[test]
    fn all_lanes_unequal_lengths_unaligned_and_embedded_zeros() {
        let a = (0..LIMIT + 17).map(|i| (i * 37) as u8).collect::<Vec<_>>();
        for n in [
            0, 1, 2, 7, 8, 9, 63, 64, 65, 127, 128, 129, 255, 256, 257, 4096, LIMIT,
        ] {
            for offset in 0..16 {
                let old = &a[offset..offset + n];
                check(old, old);
                check(old, &[]);
                for k in 0..n.min(130) {
                    let mut new = old.to_vec();
                    new[k] ^= 1 << (k % 8);
                    check(old, &new);
                    new[k] ^= 1 << (k % 8);
                    new[n - 1 - k] ^= 128;
                    check(old, &new);
                    if n < LIMIT {
                        new[n - 1 - k] ^= 128;
                        new.insert(k, 0);
                        check(old, &new);
                        check(&new, old);
                    }
                }
            }
        }
    }

    #[test]
    fn triple_hash_never_overcounts_even_with_collisions_or_self_overlap() {
        let mut seed = 1234u32;
        let bytes: Vec<_> = (0..LIMIT + 1)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed >> 24) as u8
            })
            .collect();
        for data in [
            &b""[..],
            b"\0\0",
            b"\0\0\0",
            b"aaaaaaa",
            b"abababababababa",
            b"abcabcabcabc",
            &bytes[1..32],
            &bytes[1..],
        ] {
            let unique = data.windows(3).collect::<std::collections::BTreeSet<_>>();
            // SAFETY: each buffer is live and no longer than LIMIT.
            let count = unsafe { kagiroi_triples_v1(data.as_ptr(), data.len()) } as usize;
            assert!(count <= unique.len());
            if data.len() == LIMIT {
                assert!(count < unique.len() && count > 30000);
            } else {
                assert_eq!(count, unique.len());
            }
        }
    }

    #[test]
    fn invalid_inputs_never_scan() {
        let p = b"x".as_ptr();
        // SAFETY: oversized and null inputs are rejected before any dereference.
        unsafe {
            assert_eq!(kagiroi_spans_v1(p, LIMIT + 1, p, 1, 0), u64::MAX);
            assert_eq!(kagiroi_spans_v1(p, 1, core::ptr::null(), 0, 1), u64::MAX);
            assert_eq!(kagiroi_spans_v1(p, 1, p, 1, 3), u64::MAX);
            assert_eq!(kagiroi_triples_v1(p, LIMIT + 1), u32::MAX);
            assert_eq!(kagiroi_triples_v1(core::ptr::null(), 0), u32::MAX);
        }
    }
}
