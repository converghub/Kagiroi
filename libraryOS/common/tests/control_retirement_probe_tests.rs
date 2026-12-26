//! Synthetic native storage; executes the unchanged actual RT consumer body.
use abi::{proof::Digest256, spawn::*};
use core::{
    cell::{Cell, RefCell},
    mem::size_of,
};
use kagiroi_rt::spawn::{
    SpawnRing, SpawnRingConsumeDecisionV2 as Decision, SpawnRingConsumeResultV2 as ResultV2,
    SpawnRingConsumeSinkV2 as Sink, SpawnRingLaneV2 as Lane,
};
use libos_common::control_retirement_probe as p;

fn ring() -> (SpawnRing, Vec<u64>) {
    let mut storage = vec![0; (size_of::<SpawnRingHeaderV2>() + 4 * 256).div_ceil(8)];
    let ring = SpawnRing::new(storage.as_mut_ptr() as usize, 4, 256);
    unsafe {
        ring.init().unwrap();
    }
    (ring, storage)
}
fn flags() -> u32 {
    spawn_ring_owner_pid_flags(SPAWN_RING_OWNER_DISPLAYOS, 2)
}
fn push(ring: &SpawnRing) -> u64 {
    ring.try_push_on_lane_with_trace(
        Lane::DisplayOs,
        SPAWN_MSG_KIND_REQUEST,
        flags(),
        77,
        &[0x5a; 24],
    )
    .unwrap()
    .sequence
}
fn probe<const N: usize>(mode: p::Mode) -> p::Probe<N> {
    let probe = p::Probe::new(p::Actor::Orchestrator);
    assert!(probe.configure(mode, Digest256([1; 32])));
    probe
}

#[test]
fn all_modes_keep_actual_callback_sink_scrub_release_and_result() {
    for mode in [p::Mode::Off, p::Mode::Counts, p::Mode::Timed] {
        for invalidate in [false, true] {
            let (ring, storage) = ring();
            let sequence = push(&ring);
            let payload = unsafe {
                storage
                    .as_ptr()
                    .cast::<u8>()
                    .add(size_of::<SpawnRingHeaderV2>() + size_of::<SpawnRingEntryV2>())
            };
            for offset in 24..ring.payload_capacity() {
                unsafe {
                    core::ptr::write_volatile(payload.add(offset).cast_mut(), 0xa5);
                }
            }
            let probe = probe::<4>(mode);
            let mut sink = Sink::<u32, 1>::new();
            let calls = Cell::new(0);
            let clocks = Cell::new(0);
            let order = RefCell::new(Vec::new());
            let result = probe.consume(
                &ring,
                Lane::DisplayOs,
                &mut sink,
                |entry| {
                    assert_eq!(entry.payload, &[0x5a; 24]);
                    calls.set(calls.get() + 1);
                    order.borrow_mut().push("callback");
                    if invalidate {
                        Decision::Invalidate(19)
                    } else {
                        Decision::Commit(19)
                    }
                },
                || {
                    let n = clocks.get();
                    clocks.set(n + 1);
                    order.borrow_mut().push(if n == 0 { "A" } else { "B" });
                    // At A the slot still has its original payload; at B actual
                    // scrub/clear/head Release have completed. No model scrub.
                    assert_eq!(
                        unsafe { core::ptr::read_volatile(payload) },
                        if n == 0 { 0x5a } else { 0 }
                    );
                    Some(p::Counter {
                        counter: 100 + n * 3,
                        frequency: 1_000_000,
                    })
                },
            );
            assert!(matches!(
                result,
                Ok(ResultV2::Committed { .. }) | Ok(ResultV2::Invalidated { .. })
            ));
            assert_eq!(calls.get(), 1);
            assert_eq!(sink.remove(0), Some(19));
            assert_eq!(ring.lane_fill_len(Lane::DisplayOs), Ok(0));
            assert_eq!(
                unsafe { core::slice::from_raw_parts(payload, ring.payload_capacity()) },
                vec![0; ring.payload_capacity()]
            );
            assert_eq!(clocks.get(), if mode == p::Mode::Timed { 2 } else { 0 });
            let state = probe.ledger();
            assert_eq!(state.entry_count(), usize::from(mode != p::Mode::Off));
            if mode != p::Mode::Off {
                let e = state.entries()[0];
                assert_eq!(e.identity.sequence, sequence);
                assert_eq!(e.identity.trace, 77);
                assert_eq!(e.identity.payload_len, 24);
                assert_eq!(e.identity.slot_capacity, ring.payload_capacity() as u32);
                assert_eq!(e.quality, 0);
                assert_eq!(p::Entry::decode(&e.encode()), Some(e));
                assert_eq!(e.a.is_some(), mode == p::Mode::Timed);
            } else {
                assert_eq!(state.counts(), &[0; p::STAGES]);
            }
            assert_eq!(
                *order.borrow(),
                if mode == p::Mode::Timed {
                    vec!["callback", "A", "B"]
                } else {
                    vec!["callback"]
                }
            );
        }
    }
}

#[test]
fn observer_lock_and_capacity_failure_preserve_actual_effect_and_freeze_is_immutable() {
    let (ring, _storage) = ring();
    let probe = probe::<1>(p::Mode::Timed);
    let mut sink = Sink::<(), 1>::new();
    push(&ring);
    let guard = probe.ledger();
    assert!(matches!(
        probe.consume(
            &ring,
            Lane::DisplayOs,
            &mut sink,
            |_| Decision::Commit(()),
            || Some(p::Counter {
                counter: 1,
                frequency: 1
            })
        ),
        Ok(ResultV2::Committed { .. })
    ));
    drop(guard);
    sink.remove(0);
    for _ in 0..3 {
        push(&ring);
        probe
            .consume(
                &ring,
                Lane::DisplayOs,
                &mut sink,
                |_| Decision::Commit(()),
                || {
                    Some(p::Counter {
                        counter: 1,
                        frequency: 1,
                    })
                },
            )
            .unwrap();
        sink.remove(0);
    }
    assert!(probe.freeze());
    assert!(!probe.freeze());
    let s = probe.ledger();
    assert_eq!(s.entry_count(), 1);
    assert_eq!(s.dropped(), 2);
    assert_ne!(s.quality() & p::Q_LOCK_UNAVAILABLE, 0);
    assert_ne!(s.quality() & p::Q_OVERFLOW, 0);
    let old = *s.counts();
    drop(s);
    probe.stage(p::Stage::Enqueued, p::Identity::ZERO);
    assert_eq!(*probe.ledger().counts(), old);
    push(&ring);
    assert!(matches!(
        probe.consume(
            &ring,
            Lane::DisplayOs,
            &mut sink,
            |_| Decision::Commit(()),
            || panic!("frozen probe clock")
        ),
        Ok(ResultV2::Committed { .. })
    ));
    assert_eq!(*probe.ledger().counts(), old);
    assert!(!probe.configure(p::Mode::Counts, Digest256([1; 32])));
}
