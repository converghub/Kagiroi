//! Actual SPSC ring and enrolled owner through the production service order.
//! No process, scheduler handoff, or acceptance authority is created here.
use super::owner;
#[path = "../../src/runtime/tasks/wayland_runtime/service_cycle.rs"]
mod service_cycle;
use libos_common::spawn_transport::*;
use std::cell::{Cell, RefCell};

fn exercise(new_order: bool, response_ms: u64) -> owner::Owner {
    use abi::spawn::*;
    let words = (SPAWN_RING_HEADER_BYTES + 2 * 128).div_ceil(8);
    let mut backing = vec![0u64; words];
    let ring = SpawnRing::new(backing.as_mut_ptr() as usize, 2, 128);
    unsafe {
        ring.init().unwrap();
    }
    let lane = SpawnRingLaneV2::DisplayOs;
    let flags = spawn_ring_owner_pid_flags(lane.owner(), 1);
    let mut bytes = [0u8; 24];
    bytes[..8].copy_from_slice(&7u64.to_le_bytes());
    bytes[16..20].copy_from_slice(&8206u32.to_le_bytes());
    ring.try_push_on_lane_with_trace(lane, SPAWN_MSG_KIND_RESPONSE, flags, 220, b"heartbeat")
        .unwrap();
    assert_eq!(
        ring.try_push_on_lane_with_trace(lane, SPAWN_MSG_KIND_RESPONSE, flags, 214, &bytes),
        Err(SpawnRingError::Full)
    );
    let pending = Cell::new(true);
    let data_ran = Cell::new(false);
    let handoff_ran = Cell::new(false);
    let finish_ran = Cell::new(false);
    let mut o = owner::Owner::new();
    let request =
        libos_common::mac_graphics_keymap::RequestV1::new([3; 32], 1, 4103, 1, 14, 0).unwrap();
    o.queue(request).unwrap();
    o.spawn_progress.as_mut().unwrap().queued(53188, 65188);
    o.published(214, 7).unwrap();
    let o = RefCell::new(o);
    let dependency = || {
        let mut sink = SpawnRingConsumeSinkV2::<bool, 1>::new();
        let result = ring
            .try_consume_on_lane_with_sink(lane, &mut sink, |entry| {
                assert_eq!(entry.kind, SPAWN_MSG_KIND_RESPONSE);
                if entry.trace_id == 214 {
                    assert_eq!(entry.payload.len(), 24);
                    let req_seq = u64::from_le_bytes(entry.payload[..8].try_into().unwrap());
                    let pid = u32::from_le_bytes(entry.payload[16..20].try_into().unwrap());
                    let actual = SpawnResponseV2 {
                        req_seq,
                        status: 0,
                        reason: 0,
                        pid,
                        cap_count: 0,
                    };
                    let accepted = o
                        .borrow_mut()
                        .accepted(entry.trace_id, actual, response_ms, 65188)
                        .is_ok();
                    SpawnRingConsumeDecisionV2::Commit(accepted)
                } else {
                    assert_eq!(entry.trace_id, 220);
                    SpawnRingConsumeDecisionV2::Commit(false)
                }
            })
            .unwrap();
        assert!(matches!(
            result,
            SpawnRingConsumeResultV2::Committed { .. } | SpawnRingConsumeResultV2::Empty { .. }
        ));
    };
    let prepare = || {
        data_ran.set(true);
        Some(())
    };
    let handoff = |()| {
        assert!(data_ran.get());
        handoff_ran.set(true);
        if pending.get() {
            match ring.try_push_on_lane_with_trace(
                lane,
                SPAWN_MSG_KIND_RESPONSE,
                flags,
                214,
                &bytes,
            ) {
                Ok(_) => pending.set(false),
                Err(SpawnRingError::Full) => {}
                Err(e) => panic!("{e:?}"),
            }
        }
    };
    let finish = |(), ()| {
        assert!(handoff_ran.get());
        finish_ran.set(true);
    };
    if new_order {
        service_cycle::drive(dependency, prepare, handoff, || {}, finish);
    } else {
        let p = prepare().unwrap();
        handoff(p);
        finish(p, ());
    }
    assert!(finish_ran.get());
    if new_order {
        assert!(!pending.get());
    } else {
        assert!(pending.get());
    }
    o.into_inner()
}

#[test]
fn occupied_response_head_is_consumed_before_existing_handoff_republishes_helper() {
    let old = exercise(false, 65187);
    assert_eq!(old.phase, owner::Phase::Published);
    assert!(old.helper_pid.is_none());
    let new = exercise(true, 65187);
    assert_eq!(new.phase, owner::Phase::Spawned);
    assert_eq!(new.helper_pid, Some(8206));
    assert!(new.receipt().is_none()); // response is not FD delivery/actual exit.
}

#[test]
fn deadline_or_late_response_never_resets_exchange_deadline_or_rescues_owner() {
    for now in [65188, 65764] {
        let mut o = exercise(true, now);
        assert_eq!(o.error, Some("deadline"));
        assert_eq!(o.phase, owner::Phase::Unknown);
        assert!(o.helper_pid.is_none());
        assert!(o.lifecycle.is_none());
        assert!(o.control_progress.is_none());
        assert!(o.deadline(now, 12000).is_err());
        let before = o.spawn_progress;
        let response = abi::spawn::SpawnResponseV2 {
            req_seq: 7,
            status: 0,
            reason: 0,
            pid: 8206,
            cap_count: 0,
        };
        assert!(o.accepted(214, response, 65187, 65188).is_err());
        assert_eq!(o.error, Some("deadline"));
        assert_eq!(o.spawn_progress, before);
    }
}

#[test]
fn no_bootstrap_plan_still_services_published_dependency_after_data_phase() {
    let calls = RefCell::new(Vec::new());
    service_cycle::drive(
        || calls.borrow_mut().push("consumer"),
        || {
            calls.borrow_mut().push("data");
            None::<()>
        },
        |_| panic!("no plan"),
        || panic!("no post-return IO without a plan"),
        |_, _: ()| panic!("no plan"),
    );
    assert_eq!(*calls.borrow(), ["consumer", "data", "consumer"]);
}
