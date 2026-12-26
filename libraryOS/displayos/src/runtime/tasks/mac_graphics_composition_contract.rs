//! Linear actor-side record binding, separate from GPU mechanism authority.
use abi::proof::Digest256;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Identity {
    pub generation: u64,
    pub ordinal: u32,
    pub frame_id: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Empty,
    Held,
    Bound,
    Acked,
    Unknown,
}
pub(crate) struct Binding {
    phase: Phase,
    key: Option<Identity>,
    expected: Option<Digest256>,
    frame_limit: u32,
}
impl Binding {
    pub const fn new() -> Self {
        Self {
            phase: Phase::Empty,
            key: None,
            expected: None,
            frame_limit: 3,
        }
    }
    /// Closed candidate mode, never an arbitrary caller-selected frame count.
    pub const fn new_interaction12() -> Self {
        Self {
            phase: Phase::Empty,
            key: None,
            expected: None,
            frame_limit: 12,
        }
    }
    pub fn invalidate(&mut self) {
        self.phase = Phase::Unknown;
    }
    fn fail<T>(&mut self) -> Result<T, ()> {
        self.invalidate();
        Err(())
    }
    pub fn held(&mut self, key: Identity, digest: Digest256) -> Result<(), ()> {
        if digest.is_zero()
            || key.generation == 0
            || !(1..=self.frame_limit).contains(&key.ordinal)
            || key.frame_id == 0
            || !match self.phase {
                Phase::Empty => key.ordinal == 1,
                Phase::Acked => self.key.is_some_and(|old| {
                    old.generation == key.generation
                        && old.ordinal + 1 == key.ordinal
                        && old.frame_id < key.frame_id
                }),
                _ => false,
            }
        {
            return self.fail();
        }
        self.key = Some(key);
        self.expected = Some(digest);
        self.phase = Phase::Held;
        Ok(())
    }
    pub fn bind(&mut self, key: Identity, digest: Digest256) -> Result<(), ()> {
        if self.phase != Phase::Held || self.key != Some(key) || self.expected != Some(digest) {
            return self.fail();
        }
        self.phase = Phase::Bound;
        Ok(())
    }
    pub fn acknowledge(&mut self, key: Identity, digest: Digest256) -> Result<(), ()> {
        if self.phase != Phase::Bound || self.key != Some(key) || self.expected != Some(digest) {
            return self.fail();
        }
        self.phase = Phase::Acked;
        Ok(())
    }
}
/// Actual service call order only: no authority, retry or effect replay. Every
/// callback returns before the next boundary is entered; stamps run outside
/// the GPU/actor state locks held by the corresponding effects.
pub(crate) fn close_sequence<G, T>(
    mut stamp: impl FnMut(u32),
    prepare: impl FnOnce() -> Result<G, u32>,
    cleanup: impl FnOnce(G) -> Result<(), libos_common::mac_graphics_frame::CloseFailureV1>,
    physical: impl FnOnce() -> Result<(), libos_common::mac_graphics_frame::CloseFailureV1>,
    evidence: impl FnOnce() -> Option<T>,
) -> Result<T, libos_common::mac_graphics_frame::CloseFailureV1> {
    use libos_common::mac_graphics_frame::CloseFailureV1 as Failure;
    stamp(10);
    let generation = prepare().map_err(|reason| Failure::new(10, reason))?;
    cleanup(generation)?;
    stamp(11);
    physical()?;
    stamp(12);
    evidence().ok_or(Failure::new(12, 320))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn interaction_constructor_requires_twelve_ordered_acks_and_rejects_thirteenth() {
        let mut binding = Binding::new_interaction12();
        for ordinal in 1..=12 {
            let id = Identity {
                generation: 9,
                ordinal,
                frame_id: 50 + ordinal as u64,
            };
            let digest = Digest256([ordinal as u8; 32]);
            binding.held(id, digest).unwrap();
            binding.bind(id, digest).unwrap();
            binding.acknowledge(id, digest).unwrap();
        }
        assert!(
            binding
                .held(
                    Identity {
                        generation: 9,
                        ordinal: 13,
                        frame_id: 100
                    },
                    Digest256([13; 32])
                )
                .is_err()
        );
    }
    #[test]
    fn close_callbacks_stop_at_actual_failed_boundary_without_replay() {
        use libos_common::mac_graphics_frame::CloseFailureV1 as Failure;
        use std::cell::RefCell;
        for fail in 0..4 {
            let calls = RefCell::new(std::vec::Vec::new());
            let stages = RefCell::new(std::vec::Vec::new());
            let result = close_sequence(
                |stage| stages.borrow_mut().push(stage),
                || {
                    calls.borrow_mut().push(0);
                    if fail == 0 { Err(221) } else { Ok(47) }
                },
                |generation| {
                    calls.borrow_mut().push(1);
                    assert_eq!(generation, 47);
                    if fail == 1 {
                        Err(Failure::device(10, 0x1205))
                    } else {
                        Ok(())
                    }
                },
                || {
                    calls.borrow_mut().push(2);
                    if fail == 2 {
                        Err(Failure::new(11, 303))
                    } else {
                        Ok(())
                    }
                },
                || {
                    calls.borrow_mut().push(3);
                    if fail == 3 { None } else { Some(99) }
                },
            );
            assert_eq!(*calls.borrow(), (0..=fail).collect::<std::vec::Vec<_>>());
            let expected = [
                Failure::new(10, 221),
                Failure::device(10, 0x1205),
                Failure::new(11, 303),
                Failure::new(12, 320),
            ][fail];
            assert_eq!(result, Err(expected));
            assert_eq!(
                *stages.borrow(),
                match fail {
                    0 | 1 => std::vec![10],
                    2 => std::vec![10, 11],
                    _ => std::vec![10, 11, 12],
                }
            );
        }
    }
    #[test]
    fn close_callbacks_publish_actual_evidence_only_after_one_physical_close() {
        use std::cell::RefCell;
        let calls = RefCell::new(std::vec::Vec::new());
        let result = close_sequence(
            |stage| calls.borrow_mut().push(stage),
            || {
                calls.borrow_mut().push(1);
                Ok(47)
            },
            |generation| {
                assert_eq!(generation, 47);
                calls.borrow_mut().push(2);
                Ok(())
            },
            || {
                calls.borrow_mut().push(3);
                Ok(())
            },
            || {
                calls.borrow_mut().push(4);
                Some(99)
            },
        );
        assert_eq!(result, Ok(99));
        assert_eq!(*calls.borrow(), std::vec![10, 1, 2, 11, 3, 12, 4]);
    }
    #[test]
    fn cpu_unmap_status_survives_actual_close_sequence_without_final_evidence() {
        use libos_common::mac_graphics_frame::{CloseFailureV1, CpuMappingUnmapKindV1};
        for mapping in [
            CpuMappingUnmapKindV1::Backing,
            CpuMappingUnmapKindV1::Config,
        ] {
            let failure = CloseFailureV1::cpu_unmap_errno(mapping, -12).unwrap();
            assert_eq!(
                close_sequence(
                    |_| {},
                    || Ok(47),
                    |_| Ok(()),
                    || Err(failure),
                    || -> Option<()> { panic!("failed physical close cannot mint evidence") },
                ),
                Err(failure)
            );
        }
    }
    #[test]
    fn wrong_or_duplicate_bind_ack_are_sticky_and_never_allow_correct_retry() {
        let id = Identity {
            generation: 9,
            ordinal: 1,
            frame_id: 50,
        };
        let digest = Digest256([1; 32]);
        for defect in 0..4 {
            let mut b = Binding::new();
            b.held(id, digest).unwrap();
            match defect {
                0 => assert!(b.bind(id, Digest256([2; 32])).is_err()),
                1 => {
                    b.bind(id, digest).unwrap();
                    assert!(b.bind(id, digest).is_err());
                }
                2 => {
                    b.bind(id, digest).unwrap();
                    assert!(b.acknowledge(id, Digest256([2; 32])).is_err());
                }
                _ => {
                    b.bind(id, digest).unwrap();
                    b.acknowledge(id, digest).unwrap();
                    assert!(b.acknowledge(id, digest).is_err());
                }
            }
            assert!(b.bind(id, digest).is_err());
            assert!(b.acknowledge(id, digest).is_err());
            assert!(
                b.held(
                    Identity {
                        ordinal: 2,
                        frame_id: 51,
                        ..id
                    },
                    digest
                )
                .is_err()
            );
        }
    }
    #[test]
    fn three_full_record_digests_require_ordered_one_bind_one_ack() {
        let mut b = Binding::new();
        for ordinal in 1..=3 {
            let id = Identity {
                generation: 9,
                ordinal,
                frame_id: 50 + u64::from(ordinal),
            };
            let digest = Digest256([ordinal as u8; 32]);
            b.held(id, digest).unwrap();
            b.bind(id, digest).unwrap();
            b.acknowledge(id, digest).unwrap();
        }
        assert!(
            b.held(
                Identity {
                    generation: 9,
                    ordinal: 4,
                    frame_id: 60
                },
                Digest256([4; 32])
            )
            .is_err()
        );
    }
}
