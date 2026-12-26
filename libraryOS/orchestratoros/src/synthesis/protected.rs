//! Systematic one-erasure storage for a certified partition. The parity
//! keeper belongs to the trusted caller, never to a role with fewer rights.
//! Volatile only. Known erasure is different from undetected corruption.
use super::Certified;
use alloc::{vec, vec::Vec};

pub struct Protected<const N: usize> {
    plan: Certified<N>,
    blocks: [Option<Vec<u8>>; N],
    parity: Vec<u8>,
}

fn add(target: &mut [u8], bytes: &[u8]) {
    for (a, b) in target.iter_mut().zip(bytes) {
        *a ^= *b;
    }
}

impl<const N: usize> Protected<N> {
    pub fn pack(plan: Certified<N>, payload: [&[u8]; N]) -> Option<Self> {
        if (0..N).any(|i| payload[i].len() != plan.len_of(i)) {
            return None;
        }
        let mut blocks: [Option<Vec<u8>>; N] = core::array::from_fn(|_| None);
        let mut parity = vec![0; plan.parity()];
        for (i, data) in payload.into_iter().enumerate() {
            let block = blocks[plan.owner(i)].get_or_insert_with(Vec::new);
            if block.len() != plan.offset(i) {
                return None;
            }
            block.extend_from_slice(data);
            add(&mut parity[plan.offset(i)..], data);
        }
        Some(Self {
            plan,
            blocks,
            parity,
        })
    }

    pub fn plan(&self) -> &Certified<N> {
        &self.plan
    }

    pub fn read(&self, i: usize) -> Option<&[u8]> {
        if i >= N {
            return None;
        }
        let from = self.plan.offset(i);
        self.blocks[self.plan.owner(i)]
            .as_deref()?
            .get(from..from + self.plan.len_of(i))
    }

    /// A range of the missing owner, computed without reading *any*
    /// of that owner's bytes. Empty and uneven rows are zero extended.
    fn recover(&self, owner: usize, from: usize, len: usize) -> Option<Vec<u8>> {
        let mut restored = self.parity.get(from..from.checked_add(len)?)?.to_vec();
        for (j, block) in self.blocks.iter().enumerate() {
            if j == owner || self.plan.owner(j) != j {
                continue;
            }
            let data = block.as_deref()?;
            add(&mut restored, data.get(from..).unwrap_or_default());
        }
        Some(restored)
    }

    pub fn reconstruct(&self, i: usize) -> Option<Vec<u8>> {
        if i >= N {
            return None;
        }
        self.recover(self.plan.owner(i), self.plan.offset(i), self.plan.len_of(i))
    }

    /// Notify the trusted keeper that an entire owner has gone away.
    /// Do not intentionally degrade another group before repair.
    pub fn lose_owner(&mut self, i: usize) -> Option<()> {
        if i >= N {
            return None;
        }
        let owner = self.plan.owner(i);
        if (0..N).any(|j| j != owner && self.plan.owner(j) == j && self.blocks[j].is_none()) {
            return None;
        }
        self.blocks[owner] = None;
        Some(())
    }

    /// Recover before use on a known erasure. The caller still verifies
    /// application integrity against its independent digest before release.
    pub fn read_or_repair(&mut self, i: usize) -> Option<&[u8]> {
        if self.read(i).is_none() {
            self.replace_owner(i)?;
        }
        self.read(i)
    }

    /// Retire an entire owner before rebuilding it. Only one group may be
    /// absent. The layout cannot change while repair is in progress.
    pub fn replace_owner(&mut self, i: usize) -> Option<()> {
        if i >= N {
            return None;
        }
        let owner = self.plan.owner(i);
        // Length belongs to the surviving certificate, not to the
        // failed storage. Never retire a second owner while degraded.
        self.lose_owner(i)?;
        let len = (0..N)
            .filter(|&j| self.plan.owner(j) == owner)
            .map(|j| self.plan.offset(j) + self.plan.len_of(j))
            .max()?;
        self.blocks[owner] = Some(self.recover(owner, 0, len)?);
        Some(())
    }

    /// In-place, same-width update. A change of length requires a new
    /// contract. P' = P xor old xor new at the affected columns only.
    pub fn patch(&mut self, i: usize, start: usize, change: &[u8]) -> Option<()> {
        if i >= N || start.checked_add(change.len())? > self.plan.len_of(i) {
            return None;
        }
        let from = self.plan.offset(i) + start;
        let to = from + change.len();
        let dest = self.blocks[self.plan.owner(i)]
            .as_mut()?
            .get_mut(from..to)?;
        let cols = self.parity.get_mut(from..to)?;
        add(cols, dest);
        dest.copy_from_slice(change);
        add(cols, dest);
        Some(())
    }
}

#[test]
fn lost_owner_can_be_absent_before_repair_and_a_second_loss_is_refused() {
    use super::{Contract, Role, propose, verify};
    let c = Contract {
        epoch: 1,
        roles: [Role {
            bytes: 3,
            needs: 0,
            ceiling: 0,
            separate: 0,
        }; 3],
        traffic: [[0; 3]; 3],
    };
    let mut data = Protected::pack(
        verify(&c, &propose(&c).unwrap()).unwrap(),
        [b"abc", b"def", b"ghi"],
    )
    .unwrap();
    data.blocks[0] = None;
    assert!(data.replace_owner(1).is_none());
    assert_eq!(data.read(1), Some(&b"def"[..]));
    data.replace_owner(0).unwrap();
    assert_eq!(data.read(0), Some(&b"abc"[..]));
    data.blocks[0] = None;
    data.blocks[1] = None;
    assert!(data.replace_owner(0).is_none());
    assert!(data.reconstruct(1).is_none());
}
