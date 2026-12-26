//! Exact equality on two stable scanline segments. The bare-metal memcmp
//! used to branch for every *byte* of even very large, identical gaps.
//! Compare all words, including both edges. A second flipped bit cannot
//! cancel the first.

use core::ops::{BitOrAssign, BitXor};

#[inline(always)]
fn words<T, const N: usize>(a: &[T], b: &[T]) -> bool
where
    T: Copy + Default + Eq + BitOrAssign + BitXor<Output = T>,
{
    if a.len() != b.len() {
        return false;
    }
    let (blocks, end) = a.as_chunks::<N>();
    let (other, tail) = b.as_chunks::<N>();
    let mut mask = T::default();
    for (x, y) in blocks.iter().zip(other) {
        for i in 0..N {
            mask |= x[i] ^ y[i];
        }
    }
    for (&x, &y) in end.iter().zip(tail) {
        mask |= x ^ y;
    }
    mask == T::default()
}

#[inline]
pub(crate) fn pixels(a: &[u32], b: &[u32]) -> bool {
    words::<u32, 32>(a, b)
}

#[inline]
pub(crate) fn bytes(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    // SAFETY: all 64-bit patterns are valid. The inputs are immutable
    // initialized byte slices. align_to keeps each borrow strictly within
    // its original allocation, even for empty and unaligned inputs.
    let (first, middle, last) = unsafe { a.align_to::<u64>() };
    let (lead, body, rest) = unsafe { b.align_to::<u64>() };
    if first.len() != lead.len() || last.len() != rest.len() {
        return a == b;
    }
    first == lead && last == rest && words::<u64, 16>(middle, body)
}
