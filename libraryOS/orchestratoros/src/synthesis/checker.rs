//! Small checker, independent of the exact-cover search. Enumerate by
//! adjoining one role at a time to a prior representative or to itself.
//! Induction on the last role gives every partition exactly once.
use super::{Contract, MAX_ROLES, Proposal};

#[derive(Debug)]
pub struct Certified<const N: usize>(Proposal<N>);

impl<const N: usize> Certified<N> {
    pub fn contract(&self) -> &Contract<N> {
        &self.0.input
    }
    pub fn owner(&self, role: usize) -> usize {
        usize::from(self.0.owners[role])
    }
    pub fn offset(&self, role: usize) -> usize {
        self.0.offsets[role] as usize
    }
    pub fn len_of(&self, role: usize) -> usize {
        self.0.input.roles[role].bytes as usize
    }
    pub fn parity(&self) -> usize {
        self.0.parity as usize
    }
    pub fn crossing(&self) -> u64 {
        self.0.crossing
    }
    pub fn owners(&self) -> [u8; N] {
        self.0.owners
    }
    pub fn grants(&self, role: usize) -> u32 {
        self.0.grants[role]
    }
}

/// Bind *all* obligations to the trusted input. Reject noncanonical owners,
/// gaps/overlaps in a repair row, surplus grants and suboptimal witnesses.
pub fn verify<const N: usize>(c: &Contract<N>, proof: &Proposal<N>) -> Option<Certified<N>> {
    let layout = feasible(c, proof)?;
    let target = (
        proof.crossing + u64::from(proof.parity),
        proof.parity,
        proof.owners,
    );
    no_better(c, &target, 0, &mut [0; N], &mut [0; N], 0).then_some(layout)
}

// Internal only. Temporal plans price trajectories separately and can
// reuse the same safety and erasure invariants without the one-step objective.
pub(super) fn feasible<const N: usize>(
    c: &Contract<N>,
    proof: &Proposal<N>,
) -> Option<Certified<N>> {
    if N == 0 || N > MAX_ROLES || c.epoch == 0 || *c != proof.input {
        return None;
    }
    for (i, &owner) in proof.owners.iter().enumerate() {
        let o = usize::from(owner);
        if o > i || proof.owners[o] != owner || c.roles[i].separate >> N != 0 {
            return None;
        }
    }
    let mut sizes = [0u32; N];
    let mut rights = [0u32; N];
    let mut sum = 0_u64;
    for (i, r) in c.roles.iter().enumerate() {
        let o = usize::from(proof.owners[i]);
        if proof.offsets[i] != sizes[o] {
            return None;
        }
        sizes[o] = sizes[o].checked_add(r.bytes)?;
        rights[o] |= r.needs;
        for j in 0..N {
            if proof.owners[i] == proof.owners[j] {
                if r.separate & (1 << j) != 0 {
                    return None;
                }
            } else {
                sum += u64::from(c.traffic[i][j]);
            }
        }
    }
    for (i, r) in c.roles.iter().enumerate() {
        let grants = rights[usize::from(proof.owners[i])];
        if proof.grants[i] != grants || grants & !r.ceiling != 0 {
            return None;
        }
    }
    if sizes.into_iter().max()? != proof.parity || proof.crossing != sum {
        return None;
    }
    Some(Certified(proof.clone()))
}

fn no_better<const N: usize>(
    c: &Contract<N>,
    target: &(u64, u32, [u8; N]),
    i: usize,
    owners: &mut [u8; N],
    loads: &mut [u32; N],
    cut: u64,
) -> bool {
    if i == N {
        let peak = loads.iter().copied().max().unwrap_or_default();
        return (cut + u64::from(peak), peak, *owners) >= *target;
    }
    let r = c.roles[i];
    for o in 0..=i {
        if o < i && usize::from(owners[o]) != o {
            continue;
        }
        let Some(total) = loads[o].checked_add(r.bytes) else {
            continue;
        };
        // Pairwise inclusion is equivalent to containing the union.
        let mut extra = 0;
        let compatible = (0..i).all(|j| {
            let other = c.roles[j];
            if usize::from(owners[j]) == o {
                r.needs & !other.ceiling == 0
                    && other.needs & !r.ceiling == 0
                    && r.separate & (1 << j) == 0
                    && other.separate & (1 << i) == 0
            } else {
                extra += u64::from(c.traffic[i][j]) + u64::from(c.traffic[j][i]);
                true
            }
        });
        if compatible {
            owners[i] = o as u8;
            loads[o] = total;
            if !no_better(c, target, i + 1, owners, loads, cut + extra) {
                return false;
            }
            loads[o] -= r.bytes;
        }
    }
    true
}
