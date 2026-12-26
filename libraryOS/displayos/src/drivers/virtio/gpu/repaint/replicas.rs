// The caller holds the sole writer and supplies disjoint, stable buffers.
// Each copy is a complete little-endian frame, with no references to the
// original pixels or to the other copies. A generation names one frame.
const COPIES: usize = 5;
const HEADER: usize = 8;

fn width(pixels: usize) -> Option<usize> {
    u32::try_from(pixels).ok()?;
    let words = pixels / COPIES;
    (pixels.is_multiple_of(COPIES) && words >= HEADER + 2).then_some(words)
}

fn header(generation: u64, pixels: usize, runs: usize) -> [u32; HEADER] {
    [
        u32::from_ne_bytes(*b"KGPX"),
        u32::from_ne_bytes(*b"L001"),
        (generation as u32).to_le(),
        ((generation >> 32) as u32).to_le(),
        (pixels as u32).to_le(),
        (runs as u32).to_le(),
        0,
        0,
    ]
}

/// Count maximal runs before touching the vault. A frame that would
/// exceed one slot must leave the previous generation intact.
pub(super) fn seal(pixels: &[u32], vault: &mut [u32], generation: u64) -> Option<usize> {
    let words = width(pixels.len())?;
    let limit = (words - HEADER) / 2;
    let groups = || pixels.chunk_by(|a, b| a == b);
    let runs = groups().take(limit + 1).count();
    if runs > limit || pixels.len() != vault.len() {
        return None;
    }
    let (first, others) = vault.split_at_mut(words);
    first[..HEADER].copy_from_slice(&header(generation, pixels.len(), runs));
    let (body, tail) = first[HEADER..].split_at_mut(2 * runs);
    for (pair, group) in body.chunks_exact_mut(2).zip(groups()) {
        pair[0] = (group.len() as u32).to_le();
        pair[1] = group[0].to_le();
    }
    tail.fill(0);
    for slot in others.chunks_exact_mut(words) {
        slot.copy_from_slice(first);
    }
    Some(runs)
}

// Only called on whole slots after checking width. Bound both the
// encoded input and the exact expansion before allowing any output.
fn records(slot: &[u32], generation: u64, pixels: usize) -> Option<&[u32]> {
    let runs = u32::from_le(slot[5]) as usize;
    if runs == 0
        || runs > (slot.len() - HEADER) / 2
        || slot[..HEADER] != header(generation, pixels, runs)
    {
        return None;
    }
    let (body, tail) = slot[HEADER..].split_at(2 * runs);
    if tail.iter().any(|&word| word != 0) {
        return None;
    }
    let mut remaining = pixels;
    let mut previous = None;
    for pair in body.chunks_exact(2) {
        let count = u32::from_le(pair[0]) as usize;
        if count == 0 || previous == Some(pair[1]) {
            return None;
        }
        remaining = remaining.checked_sub(count)?;
        previous = Some(pair[1]);
    }
    (remaining == 0).then_some(body)
}

/// Offline fault injection requires a pristine vote. Change a colour
/// while preserving the maximality of every run in the damaged copy.
pub(super) fn damage(
    vault: &mut [u32],
    generation: u64,
    erased: [usize; 2],
    corrupt: usize,
) -> bool {
    let Some(words) = width(vault.len()) else {
        return false;
    };
    let first = &vault[..words];
    if corrupt >= COPIES
        || erased.iter().any(|&i| i >= COPIES || i == corrupt)
        || erased[0] == erased[1]
        || vault[words..].chunks_exact(words).any(|slot| slot != first)
    {
        return false;
    }
    let Some(body) = records(first, generation, vault.len()) else {
        return false;
    };
    let bit = if body.len() >= 4 && body[3] == (body[1] ^ 1u32.to_le()) {
        2u32.to_le()
    } else {
        1u32.to_le()
    };
    for (i, slot) in vault.chunks_exact_mut(words).enumerate() {
        if erased.contains(&i) {
            slot.fill(0);
        } else if i == corrupt {
            slot[HEADER + 1] ^= bit;
        }
    }
    true
}

/// Cancel unequal pairs, then independently count support for the
/// remaining candidate. Only all-zero slots are erasures. Even stale or
/// malformed nonzero copies count against a winning frame's majority.
pub(super) fn restore(vault: &[u32], generation: u64, pixels: &mut [u32]) -> Option<usize> {
    let words = width(vault.len())?;
    if pixels.len() != vault.len() {
        return None;
    }
    let slots = vault.chunks_exact(words);
    let mut live = 0;
    let mut balance = 0;
    let mut candidate: &[u32] = &[];
    for slot in slots.clone() {
        if slot.iter().all(|&word| word == 0) {
            continue;
        }
        live += 1;
        if balance == 0 {
            candidate = slot;
            balance = 1;
        } else if slot == candidate {
            balance += 1;
        } else {
            balance -= 1;
        }
    }
    if live < 3 || balance == 0 {
        return None;
    }
    let mut matches = slots.enumerate().filter(|&(_, slot)| slot == candidate);
    let (first, _) = matches.next()?;
    if 2 * (1 + matches.count()) <= live {
        return None;
    }
    let body = records(candidate, generation, pixels.len())?;
    let mut start = 0;
    for pair in body.chunks_exact(2) {
        let end = start + u32::from_le(pair[0]) as usize;
        pixels[start..end].fill(u32::from_le(pair[1]));
        start = end;
    }
    Some(first)
}

#[cfg(test)]
mod tests {
    use super::*;
    include!("replicas_tests.rs");
}
