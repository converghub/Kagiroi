//! Which slot of the live code region holds what. Machine-independent; the
//! host tests run it as it is.

use abi::kernel_code::{Head, SLOTS};
use sha2::{Digest as _, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    Shape,
    /// The slot holds code already. Code is never replaced in place: old
    /// pointers into it may be anywhere.
    Taken,
    /// No such code is here, or its file is not complete.
    Nothing,
    /// The bytes are not the ones that were signed.
    Contents,
}

struct Filling {
    head: Head,
    slot: usize,
    done: u64,
    hash: Sha256,
}

pub(crate) struct Custody {
    /// The vectors of the code in each slot; 0 for a free one.
    slots: [u64; SLOTS],
    filling: Option<Filling>,
}

impl Custody {
    pub(crate) const fn new() -> Self {
        Self {
            slots: [0; SLOTS],
            filling: None,
        }
    }

    pub(crate) fn used(&self) -> u64 {
        self.slots
            .iter()
            .enumerate()
            .filter(|(_, vectors)| **vectors != 0)
            .fold(0, |used, (slot, _)| used | 1 << slot)
    }

    pub(crate) fn holds(&self, vectors: u64) -> bool {
        vectors != 0 && self.slots.contains(&vectors)
    }

    /// Where the slot begins that `head`'s code goes to.
    pub(crate) fn begin(&mut self, head: Head, region: u64) -> Result<u64, Refusal> {
        self.filling = None;
        let slot = head.slot(region).ok_or(Refusal::Shape)?;
        if self.slots[slot] != 0 {
            return Err(Refusal::Taken);
        }
        self.filling = Some(Filling {
            head,
            slot,
            done: 0,
            hash: Sha256::new(),
        });
        Ok(head.vectors)
    }

    /// Where the file's next byte goes, and how many follow it there.
    pub(crate) fn place(&self) -> Result<(Option<u64>, u64), Refusal> {
        let filling = self.filling.as_ref().ok_or(Refusal::Nothing)?;
        filling.head.place(filling.done).ok_or(Refusal::Shape)
    }

    pub(crate) fn took(&mut self, bytes: &[u8]) {
        if let Some(filling) = &mut self.filling {
            filling.hash.update(bytes);
            filling.done += bytes.len() as u64;
        }
    }

    /// The code with these vectors is all there and as it was signed. What
    /// was begun is over either way.
    pub(crate) fn finish(&mut self, vectors: u64) -> Result<Head, Refusal> {
        let filling = self.filling.take().ok_or(Refusal::Nothing)?;
        if filling.head.vectors != vectors || filling.head.place(filling.done).is_some() {
            return Err(Refusal::Nothing);
        }
        if <[u8; 32]>::from(filling.hash.finalize()) != filling.head.contents {
            return Err(Refusal::Contents);
        }
        // From here on its blocks are not written again, whatever follows.
        self.slots[filling.slot] = u64::MAX;
        Ok(filling.head)
    }

    /// The code [`Custody::finish`] gave out last may run from now on.
    pub(crate) fn keep(&mut self, vectors: u64) {
        if let Some(slot) = self.slots.iter_mut().find(|slot| **slot == u64::MAX) {
            *slot = vectors;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::kernel_code::{BLOCK, PAGE, SLOT_BYTES, Segment};
    use alloc::vec;

    const REGION: u64 = 0x5f00_0000;

    fn head(slot: u64, contents: &[u8]) -> Head {
        let start = REGION + slot * SLOT_BYTES;
        let segment = |index: u64| Segment {
            address: start + index * BLOCK,
            file: PAGE as u64,
            size: PAGE as u64,
        };
        Head {
            vectors: start,
            probe: start + 4,
            started: [(1, 1); 2],
            started_digest: [0; 32],
            segments: [segment(0), segment(1), segment(2)],
            contents: Sha256::digest(contents).into(),
        }
    }

    fn fill(custody: &mut Custody, bytes: &[u8]) {
        let mut done = 0;
        while done < bytes.len() {
            let (_, room) = custody.place().unwrap();
            let now = (room as usize).min(bytes.len() - done).min(1000);
            custody.took(&bytes[done..done + now]);
            done += now;
        }
    }

    #[test]
    fn code_runs_only_when_all_of_it_is_what_was_signed() {
        let bytes = vec![5; 3 * PAGE];
        let head = head(0, &bytes);
        let mut custody = Custody::new();
        assert_eq!(custody.place(), Err(Refusal::Nothing));
        custody.begin(head, REGION).unwrap();
        fill(&mut custody, &bytes[..2 * PAGE]);
        assert_eq!(custody.finish(head.vectors), Err(Refusal::Nothing));
        // Begun again from the start.
        custody.begin(head, REGION).unwrap();
        let mut other = bytes.clone();
        other[PAGE + 7] ^= 1;
        fill(&mut custody, &other);
        assert_eq!(custody.place(), Err(Refusal::Shape));
        assert_eq!(custody.finish(head.vectors), Err(Refusal::Contents));
        assert_eq!(custody.used(), 0);

        custody.begin(head, REGION).unwrap();
        fill(&mut custody, &bytes);
        assert!(!custody.holds(head.vectors));
        assert_eq!(custody.finish(head.vectors), Ok(head));
        assert!(!custody.holds(head.vectors));
        custody.keep(head.vectors);
        assert!(custody.holds(head.vectors));
        assert_eq!(custody.used(), 1);
    }

    #[test]
    fn code_is_never_replaced_in_place() {
        let bytes = vec![5; 3 * PAGE];
        let first = head(1, &bytes);
        let mut custody = Custody::new();
        custody.begin(first, REGION).unwrap();
        fill(&mut custody, &bytes);
        custody.finish(first.vectors).unwrap();
        // Even when it answered wrongly and was never kept.
        assert_eq!(custody.begin(first, REGION), Err(Refusal::Taken));
        assert!(!custody.holds(first.vectors));
        assert!(!custody.holds(0));
        assert!(!custody.holds(u64::MAX - 1));
        let second = head(2, &bytes);
        assert_eq!(custody.begin(second, REGION), Ok(second.vectors));
    }
}
