//! Producer. Enumerate exact covers, always anchoring the next group
//! on the first remaining role. The checker does not call this code.
use super::{Contract, MAX_ROLES, Proposal};

pub fn propose<const N: usize>(c: &Contract<N>) -> Option<Proposal<N>> {
    if !(1..=MAX_ROLES).contains(&N) || c.epoch == 0 {
        return None;
    }
    let all = ((1_u16 << N) - 1) as u8;
    if c.roles
        .iter()
        .enumerate()
        .any(|(i, r)| r.separate & (!all | (1 << i)) != 0)
    {
        return None;
    }
    let mut p = Proposal {
        input: *c,
        owners: [0; N],
        offsets: [0; N],
        grants: [0; N],
        parity: 0,
        crossing: 0,
    };
    let mut best = None;
    extend(all, &mut p, &mut best);
    best
}

fn cost<const N: usize>(p: &Proposal<N>) -> (u64, u32, [u8; N]) {
    (p.crossing + u64::from(p.parity), p.parity, p.owners)
}

fn extend<const N: usize>(left: u8, p: &mut Proposal<N>, best: &mut Option<Proposal<N>>) {
    if left == 0 {
        if best.as_ref().is_none_or(|b| cost(p) < cost(b)) {
            *best = Some(p.clone());
        }
        return;
    }
    let first = left.trailing_zeros() as u8;
    let anchor = 1_u8 << first;
    let rest = left ^ anchor;
    let mut subset = rest;
    loop {
        let mask = subset | anchor;
        let mut grants = 0;
        let mut limit = u32::MAX;
        let mut forbidden = 0;
        let mut width = 0_u64;
        let mut cut = 0_u64;
        for (i, r) in p.input.roles.iter().enumerate() {
            if mask & (1 << i) == 0 {
                continue;
            }
            grants |= r.needs;
            limit &= r.ceiling;
            forbidden |= r.separate;
            p.owners[i] = first;
            p.offsets[i] = width as u32;
            width += u64::from(r.bytes);
            for (j, bytes) in p.input.traffic[i].iter().enumerate() {
                if mask & (1 << j) == 0 {
                    cut += u64::from(*bytes);
                }
            }
        }
        if grants & !limit == 0 && forbidden & mask == 0 && width <= u64::from(u32::MAX) {
            for (i, g) in p.grants.iter_mut().enumerate() {
                if mask & (1 << i) != 0 {
                    *g = grants;
                }
            }
            let old = p.parity;
            p.parity = old.max(width as u32);
            p.crossing += cut;
            extend(left ^ mask, p, best);
            p.crossing -= cut;
            p.parity = old;
        }
        if subset == 0 {
            break;
        }
        subset = (subset - 1) & rest;
    }
}
