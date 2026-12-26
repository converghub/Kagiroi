//! A single diagnostic hello KEX that runs both statically linked subroutines.
#[path = "ranges.rs"]
mod ranges;
use ranges::{Operands, Version, bignum_add, kagiroi_bignum_add_rust};
use sha2::{Digest, Sha256};

const WORDS: usize = 32;
const CAP: usize = 3 * WORDS + 6;
const SENTINEL: u64 = 0x93582b7649ca8f37;
const LEFT: usize = WORDS + 3;
const RIGHT: usize = 2 * WORDS + 4;

fn prepare(arena: &mut [u64; CAP], pattern: usize) {
    arena.fill(SENTINEL);
    for i in 0..WORDS {
        arena[LEFT + i] = if pattern < 2 {
            u64::MAX
        } else {
            0x9e3779b97f4a7c15u64.wrapping_mul(i as u64 + 3)
        };
        arena[RIGHT + i] = match pattern {
            0 => u64::from(i == 0),
            1 => u64::MAX,
            2 => 0x94d049bb133111ebu64.wrapping_mul(i as u64 + 5),
            _ => 0,
        };
    }
}
fn ops(arena: &mut [u64; CAP], p: usize, m: usize, n: usize) -> Operands<'_> {
    Operands::new(arena, 1..p + 1, LEFT..LEFT + m, RIGHT..RIGHT + n)
        .expect("fixed disjoint buffers")
}

fn verified_outputs() -> Option<([u8; 32], u32)> {
    let mut transcript = Sha256::new();
    let mut cases = 0;
    for p in [0, 1, 2, 7, 32] {
        for m in [0, 1, 2, 7, 32] {
            for n in [0, 1, 2, 7, 32] {
                for pattern in 0..4 {
                    let mut rust = [0; CAP];
                    prepare(&mut rust, pattern);
                    let original = rust;
                    let mut aws = rust;
                    let carry = ops(&mut rust, p, m, n).run(Version::Rust);
                    let native = ops(&mut aws, p, m, n).run(Version::Aws);
                    if carry != native
                        || native > 1
                        || rust != aws
                        || rust[..1] != original[..1]
                        || rust[1 + p..] != original[1 + p..]
                    {
                        return None;
                    }
                    transcript.update([p as u8, m as u8, n as u8, pattern as u8]);
                    transcript.update(native.to_le_bytes());
                    for word in &aws[1..1 + p] {
                        transcript.update(word.to_le_bytes());
                    }
                    cases += 1;
                }
            }
        }
    }
    let mut arena = [0; CAP];
    // The subroutine permits identical starts, but the safe API deliberately
    // admits disjoint output only. Partial overlap and bad capacities stop here.
    if Operands::new(&mut arena, 1..3, 1..3, 5..8).is_ok()
        || Operands::new(&mut arena, 1..4, 2..5, 5..8).is_ok()
        || Operands::new(&mut arena, 1..CAP + 1, 0..0, 0..0).is_ok()
    {
        return None;
    }
    Some((transcript.finalize().into(), cases))
}

#[inline]
fn clock() -> u64 {
    let ticks: u64;
    unsafe {
        core::arch::asm!("isb","mrs {}, cntvct_el0",out(reg) ticks,options(nostack,preserves_flags));
    }
    ticks
}
fn frequency() -> u64 {
    let hz: u64;
    unsafe {
        core::arch::asm!("mrs {}, cntfrq_el0",out(reg) hz,options(nomem,nostack,preserves_flags));
    }
    hz
}
// Start from the same disjoint buffers and do the same number of additions.
// "whole" includes buffer preparation and checked selection on every call.
fn timed(version: Version, len: usize, whole: bool, iterations: u32) -> u64 {
    let mut arena = [0; CAP];
    prepare(&mut arena, 2);
    let start;
    if whole {
        start = clock();
        for i in 0..iterations {
            prepare(&mut arena, (i & 3) as usize);
            core::hint::black_box(ops(&mut arena, len, len, len).run(version));
            core::hint::black_box(&arena);
        }
    } else {
        let mut operation = ops(&mut arena, len, len, len);
        start = clock();
        operation.repeated(version, iterations);
    }
    clock().saturating_sub(start)
}

pub(super) fn run() -> i32 {
    let Some((transcript, cases)) = verified_outputs() else {
        return 2;
    };
    let hz = frequency();
    if hz == 0 {
        return 3;
    }
    let entry = bignum_add as *const u8;
    // The frozen upstream theorem binds exactly 56 instructions. The host
    // independently checks the ELF symbol extent and KEX RX bytes.
    let loaded = unsafe { core::slice::from_raw_parts(entry, 224) };
    let mut bytes = [0u8; 320];
    bytes[..8].copy_from_slice(b"KBADDV01");
    bytes[8..16].copy_from_slice(&(entry as usize as u64).to_le_bytes());
    bytes[16..24]
        .copy_from_slice(&(kagiroi_bignum_add_rust as *const u8 as usize as u64).to_le_bytes());
    bytes[24..32].copy_from_slice(&hz.to_le_bytes());
    bytes[32..36].copy_from_slice(&cases.to_le_bytes());
    bytes[36..40].copy_from_slice(&224u32.to_le_bytes());
    bytes[40..72].copy_from_slice(&Sha256::digest(loaded));
    bytes[72..104].copy_from_slice(&transcript);
    let mut at = 104;
    for length in [2usize, 32] {
        for whole in [false, true] {
            for repeat in 0..3 {
                let rounds = if length == 2 { 8192 } else { 2048 };
                let versions = if repeat % 2 == 0 {
                    [Version::Rust, Version::Aws]
                } else {
                    [Version::Aws, Version::Rust]
                };
                for version in versions {
                    let ticks = timed(version, length, whole, rounds);
                    if ticks == 0 {
                        return 4;
                    }
                    bytes[at..at + 8].copy_from_slice(&ticks.to_le_bytes());
                    at += 8;
                }
            }
        }
    }
    super::write_stdout(&bytes[..at])
}
