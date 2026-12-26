//! Repair up to sixteen 64-byte stripes with one register schedule.
//! Each logical slot holds independent words with the same erasure mask.
//! The words share the elimination steps but never exchange data.
use super::layout::Layout;
use alloc::{vec, vec::Vec};
use core::ops::{BitXor, BitXorAssign};

#[derive(Clone, Copy, Default, PartialEq)]
#[repr(C, align(16))]
struct Pair<const VECTOR: bool>([u64; 2]);

impl<const VECTOR: bool> BitXor for Pair<VECTOR> {
    type Output = Self;

    #[inline(always)]
    fn bitxor(self, rhs: Self) -> Self {
        #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
        if VECTOR {
            use core::arch::aarch64::{vdupq_n_u64, veorq_u64, vgetq_lane_u64, vsetq_lane_u64};
            // SAFETY: the compile-time guard requires AArch64 NEON. Only
            // register values and the constant lane indices 0 and 1 are used.
            unsafe {
                let pack = |Self([lo, hi])| vsetq_lane_u64::<1>(hi, vdupq_n_u64(lo));
                let x = veorq_u64(pack(self), pack(rhs));
                return Self([vgetq_lane_u64::<0>(x), vgetq_lane_u64::<1>(x)]);
            }
        }
        Self([self.0[0] ^ rhs.0[0], self.0[1] ^ rhs.0[1]])
    }
}

impl<const VECTOR: bool> BitXorAssign for Pair<VECTOR> {
    #[inline(always)]
    fn bitxor_assign(&mut self, rhs: Self) {
        *self = *self ^ rhs;
    }
}

// A tree of adjacent pairs makes the width a compile-time choice even
// under the guest's size-oriented optimization profile.
trait Stripes: Copy + Default + PartialEq + BitXorAssign + BitXor<Output = Self> {
    const COUNT: usize;
    fn union(self, rhs: Self) -> Self;
    fn load(data: &[[u8; 8]], i: usize) -> Self;
    fn store(self, data: &mut [[u8; 8]], i: usize);
}

impl<const VECTOR: bool> Stripes for Pair<VECTOR> {
    const COUNT: usize = 2;
    #[inline(always)]
    fn union(self, rhs: Self) -> Self {
        Self([self.0[0] | rhs.0[0], self.0[1] | rhs.0[1]])
    }
    #[inline(always)]
    fn load(data: &[[u8; 8]], i: usize) -> Self {
        Pair([u64::from_le_bytes(data[i]), u64::from_le_bytes(data[i + 8])])
    }
    #[inline(always)]
    fn store(self, data: &mut [[u8; 8]], i: usize) {
        data[i] = self.0[0].to_le_bytes();
        data[i + 8] = self.0[1].to_le_bytes();
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq)]
struct Twice<W>(W, W);

impl<W: Stripes> BitXor for Twice<W> {
    type Output = Self;
    #[inline(always)]
    fn bitxor(self, rhs: Self) -> Self {
        Self(self.0 ^ rhs.0, self.1 ^ rhs.1)
    }
}

impl<W: Stripes> BitXorAssign for Twice<W> {
    #[inline(always)]
    fn bitxor_assign(&mut self, rhs: Self) {
        *self = *self ^ rhs;
    }
}

impl<W: Stripes> Stripes for Twice<W> {
    const COUNT: usize = 2 * W::COUNT;
    #[inline(always)]
    fn union(self, rhs: Self) -> Self {
        Self(self.0.union(rhs.0), self.1.union(rhs.1))
    }
    #[inline(always)]
    fn load(data: &[[u8; 8]], i: usize) -> Self {
        Self(W::load(data, i), W::load(data, i + W::COUNT * 8))
    }
    #[inline(always)]
    fn store(self, data: &mut [[u8; 8]], i: usize) {
        self.0.store(data, i);
        self.1.store(data, i + W::COUNT * 8);
    }
}

// Compile the erasure pattern once per request. Low bits name surviving
// inputs, high bits name at most eight parity rows. Never consult a lost
// word, even when an early parity row is dependent on earlier ones.
struct Decoder {
    rows: [usize; 8],
    recipes: [u16; 8],
}

impl Decoder {
    fn compile(rows: &[u8], lost: u8) -> Option<Self> {
        let mut basis = [(0u8, 0u16); 8];
        let mut decoder = Self {
            rows: [0; 8],
            recipes: [0; 8],
        };
        let mut selected = 0;
        for (index, &row) in rows.iter().enumerate() {
            if selected == lost.count_ones() as usize {
                break;
            }
            let mut unknown = row & lost;
            let mut terms = u16::from(row & !lost) | (1 << (8 + selected));
            while unknown != 0 {
                let pivot = &mut basis[unknown.trailing_zeros() as usize];
                if pivot.0 == 0 {
                    *pivot = (unknown, terms);
                    decoder.rows[selected] = index;
                    selected += 1;
                    break;
                }
                unknown ^= pivot.0;
                terms ^= pivot.1;
            }
        }
        for i in (0..8).rev() {
            if lost & (1 << i) != 0 {
                let (mask, terms) = basis[i];
                if mask == 0 {
                    return None;
                }
                decoder.recipes[i] = terms ^ super::equation(mask, &decoder.recipes);
            }
        }
        Some(decoder)
    }

    #[inline(always)]
    fn recover<W: Stripes>(&self, words: &mut [W; 8], parity: &[W]) {
        for (i, mut bits) in self.recipes.into_iter().enumerate() {
            if bits == 0 {
                continue;
            }
            let mut word = W::default();
            while bits != 0 {
                let p = bits.trailing_zeros() as usize;
                word ^= if p < 8 {
                    words[p]
                } else {
                    parity[self.rows[p - 8]]
                };
                bits &= bits - 1;
            }
            words[i] = word;
        }
    }
}

#[inline(always)]
fn verify_parity<W: Stripes>(
    layout: &Layout,
    cells: &mut [W],
    rows: &[u8],
    words: &[W; 8],
    parity: &[W],
) -> Option<()> {
    // Include all redundant rows in the integrity test, not just the
    // independent subset from which the missing symbols were decoded.
    let mut changed = W::default();
    layout.evaluate_into(cells, words, rows, |i, value| {
        changed = changed.union(value ^ parity[i])
    });
    if changed != W::default() {
        return None;
    }
    Some(())
}

type Four<const VECTOR: bool> = Twice<Pair<VECTOR>>;
type Eight<const VECTOR: bool> = Twice<Four<VECTOR>>;
type Sixteen<const VECTOR: bool> = Twice<Eight<VECTOR>>;

#[inline(never)]
pub(super) fn repair(rows: &[u8], input: &[u8], lost: u8, layout: &Layout) -> Option<Vec<u8>> {
    // Use a single tile when possible. Each additional live stripe
    // consumes eight more bytes per scheduled slot.
    if input.len() > 512 {
        repair_paired::<Sixteen<true>>(rows, input, lost, layout)
    } else if input.len() > 256 {
        repair_paired::<Eight<true>>(rows, input, lost, layout)
    } else if input.len() > 128 {
        repair_paired::<Four<true>>(rows, input, lost, layout)
    } else {
        repair_paired::<Pair<true>>(rows, input, lost, layout)
    }
}

#[inline(never)]
fn repair_paired<W: Stripes>(
    rows: &[u8],
    input: &[u8],
    lost: u8,
    layout: &Layout,
) -> Option<Vec<u8>> {
    const {
        assert!(W::COUNT <= 16);
    }
    if rows.len() > 32 {
        return None;
    }
    let peak = layout.slots_for(rows)?;
    let decoder = Decoder::compile(rows, lost)?;
    let mut cells = vec![W::default(); peak];
    let mut output = Vec::with_capacity(input.len());
    for block in input.chunks(64 * W::COUNT) {
        let mut padded = [0u8; 1024];
        padded[..block.len()].copy_from_slice(block);
        let (data, _) = padded.as_chunks_mut::<8>();
        let mut words: [W; 8] = core::array::from_fn(|i| W::load(data, i));
        let mut parity = [W::default(); 32];
        layout.evaluate_into(&mut cells, &words, rows, |i, value| parity[i] = value);
        for (i, word) in words.iter_mut().enumerate() {
            if lost & (1 << i) != 0 {
                *word = W::default();
            }
        }
        decoder.recover(&mut words, &parity);
        verify_parity(layout, &mut cells, rows, &words, &parity)?;
        for (i, word) in words.into_iter().enumerate() {
            word.store(data, i);
        }
        output.extend_from_slice(&padded[..block.len()]);
    }
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::super::{codec::Circuit, repair_scalar};
    use super::*;

    // Generation 56 includes duplicate and directly available outputs.
    const ROWS: [u8; 28] = [
        0xff, 0x1d, 0x2b, 0x47, 0x03, 0x05, 0x09, 0x01, 0x80, 0xf0, 0x30, 0x50, 0x80, 0xee, 0x96,
        0x4a, 0x20, 0xfc, 0x9a, 0x34, 0x42, 0xed, 0xe3, 0x26, 0x58, 0x9d, 0x75, 0x0e,
    ];

    fn payload() -> Vec<u8> {
        (0..4000).map(|i| (i * 97 + i / 11) as u8).collect()
    }

    #[test]
    fn all_tile_widths_and_padded_tails_agree_for_every_erasure() {
        let data = payload();
        let circuit = Circuit::scheduled(&ROWS, [1, 2, 6]).unwrap();
        let layout = circuit.layout().unwrap();
        for n in [
            0, 1, 63, 64, 65, 127, 128, 129, 191, 192, 193, 255, 256, 257, 383, 384, 385, 511, 512,
            513, 1023, 1024, 1025, 4000,
        ] {
            let input = &data[..n];
            for lost in 0..=255 {
                let result = repair(&ROWS, input, lost, layout);
                assert_eq!(result.as_deref(), Some(input));
                assert_eq!(
                    result,
                    repair_paired::<Pair<false>>(&ROWS, input, lost, layout)
                );
                assert_eq!(result, repair_scalar(&ROWS, input, lost, Some(&circuit)));
            }
        }
    }

    #[test]
    fn subsets_duplicates_and_inconsistent_equations_fail_as_in_scalar_repair() {
        let data = payload();
        let circuit = Circuit::scheduled(&ROWS, [1, 2, 6]).unwrap();
        let layout = circuit.layout().unwrap();
        for rows in [&ROWS[..1], &[0xff, 0xff], &[0x80, 0xff, 0x80]] {
            for lost in 0..=255 {
                assert_eq!(
                    repair(rows, &data[..257], lost, layout),
                    repair_scalar(rows, &data[..257], lost, Some(&circuit))
                );
            }
        }
        assert!(repair(&ROWS[..1], &data, 3, layout).is_none());
        assert!(repair(&[0], &data, 1, layout).is_none());
        assert!(repair(&[1; 33], &data, 1, layout).is_none());
        let rows = [1, 1];
        let mut cells = vec![Pair::<true>::default(); layout.slots_for(&rows).unwrap()];
        let words = [Pair::<true>::default(); 8];
        // A repeated equation never enters the inverse. A discrepancy in
        // that row, on either side of the vector, must still reject it.
        for corrupt in [Pair::<true>([1, 0]), Pair::<true>([0, 1])] {
            let parity = [Pair::default(), corrupt];
            assert!(verify_parity(layout, &mut cells, &rows, &words, &parity).is_none());
        }
    }

    #[test]
    fn inverse_never_depends_on_the_missing_data_and_matches_scalar_rank() {
        for n in 0..=ROWS.len() {
            for lost in 0..=255u8 {
                let rows = &ROWS[..n];
                let decoder = Decoder::compile(rows, lost);
                assert_eq!(
                    decoder.is_some(),
                    super::super::solve(rows, lost, [0; 32]).is_some()
                );
                if let Some(d) = decoder {
                    for (i, mut mask) in d.recipes.into_iter().enumerate() {
                        assert_eq!(mask as u8 & lost, 0);
                        let mut signal = mask as u8;
                        mask >>= 8;
                        while mask != 0 {
                            signal ^= rows[d.rows[mask.trailing_zeros() as usize]];
                            mask &= mask - 1;
                        }
                        assert_eq!(signal, lost & (1 << i));
                    }
                }
            }
        }
    }
}
