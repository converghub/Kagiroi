include!("../../src/runtime/tasks/owned_child_cleanup.rs");

mod tests {
    use super::*;
    const A: u32 = (1 << abi::proc::PID_INDEX_BITS_V1) | 7;
    const B: u32 = (1 << abi::proc::PID_INDEX_BITS_V1) | 8;
    const C: u32 = (1 << abi::proc::PID_INDEX_BITS_V1) | 9;

    #[test]
    fn delayed_reap_retains_pid_and_never_repeats_kill() {
        let mut state = OwnedChildCleanup::new();
        assert!(state.track(A));
        let mut signals = 0;
        for _ in 0..3 {
            state.poll(
                |pid| {
                    assert_eq!(pid, A);
                    Ok::<_, ()>(None)
                },
                |_| {
                    signals += 1;
                    Ok::<_, ()>(())
                },
            );
            assert!(matches!(state.slots[0], Slot::Pending { pid: A, .. }));
        }
        assert_eq!(signals, 1);
        state.poll(
            |_| Ok::<_, ()>(Some(0)),
            |_| -> Result<(), ()> { panic!("already exited") },
        );
        assert_eq!(state.slots[0], Slot::Reaped { pid: A });
        assert!(state.track(A));
        state.poll(
            |_| -> Result<Option<i32>, ()> { panic!("replayed PID") },
            |_| Ok::<_, ()>(()),
        );
    }

    #[test]
    fn wait_error_does_not_signal_or_forget_child() {
        let mut state = OwnedChildCleanup::new();
        assert!(state.track(A));
        state.poll(
            |_| Err::<Option<i32>, _>(()),
            |_| -> Result<(), ()> { panic!("ownership unknown") },
        );
        assert_eq!(
            state.slots[0],
            Slot::Pending {
                pid: A,
                signal_attempted: false
            }
        );
        state.poll(
            |_| Ok::<_, ()>(Some(9)),
            |_| -> Result<(), ()> { panic!("reaped") },
        );
        assert_eq!(state.slots[0], Slot::Reaped { pid: A });
    }

    #[test]
    fn failed_kill_is_not_retried_or_reported_as_reaped() {
        let mut state = OwnedChildCleanup::new();
        assert!(state.track(A));
        state.poll(|_| Ok::<_, ()>(None), |_| Err::<(), _>(()));
        state.poll(
            |_| Ok::<_, ()>(None),
            |_| -> Result<(), ()> { panic!("duplicate signal") },
        );
        assert_eq!(
            state.slots[0],
            Slot::Pending {
                pid: A,
                signal_attempted: true
            }
        );
        state.poll(
            |_| Ok::<_, ()>(Some(-9)),
            |_| -> Result<(), ()> { panic!("already reaped") },
        );
        assert_eq!(state.slots[0], Slot::Reaped { pid: A });
    }

    #[test]
    fn capacity_preserves_known_and_reaped_identities_without_eviction() {
        let mut state = OwnedChildCleanup::new();
        assert!(!state.track(0));
        assert!(state.can_track(&[A, A]));
        assert!(state.track(A));
        assert!(!state.can_track(&[B, C]));
        assert!(state.can_track(&[A, B]));
        assert!(state.track(B));
        assert!(!state.track(C));
        assert!(!state.can_track(&[C, 0]));
        state.poll(
            |_| Ok::<_, ()>(Some(0)),
            |_| -> Result<(), ()> { panic!("not running") },
        );
        assert!(state.can_track(&[A, B]));
        assert!(!state.can_track(&[C]));
        assert_eq!(
            state.slots,
            [Slot::Reaped { pid: A }, Slot::Reaped { pid: B }]
        );
    }

    #[test]
    fn late_pair_is_retained_atomically_before_transport_dequeue() {
        let mut state = OwnedChildCleanup::new();
        assert!(state.track_pair(&[A, 0]));
        let before = state.slots;
        assert!(!state.track_pair(&[B, C]));
        assert_eq!(state.slots, before);
        assert!(state.track_pair(&[A, B]));
        assert!(state.track_pair(&[B, B]));
        assert!(!state.track_pair(&[A, C]));
    }

    #[test]
    fn response_binding_rejects_malformed_reserved_and_wrong_sequence_pids() {
        let response = abi::spawn::SpawnResponseV2 {
            req_seq: 11,
            status: abi::spawn::SPAWN_RESP_STATUS_OK,
            pid: A,
            ..Default::default()
        };
        for pid in [0, 1, 7, (1 << abi::proc::PID_INDEX_BITS_V1) | 1, u32::MAX] {
            let mut state = OwnedChildCleanup::new();
            assert!(!state.track(pid));
            assert!(!state.track_responses(&abi::spawn::SpawnResponseV2 { pid, ..response }, None));
            assert_eq!(state.slots, [Slot::Empty; 2]);
        }
        let mut state = OwnedChildCleanup::new();
        assert!(!state.track_responses(
            &abi::spawn::SpawnResponseV2 {
                req_seq: 0,
                ..response
            },
            None
        ));
        assert!(!state.track_responses(
            &abi::spawn::SpawnResponseV2 {
                status: abi::spawn::SPAWN_RESP_STATUS_TIMEOUT,
                ..response
            },
            None
        ));
        assert!(!state.track_responses(
            &response,
            Some(&abi::spawn::SpawnResponseV2 {
                req_seq: 12,
                pid: B,
                ..response
            })
        ));
        assert_eq!(state.slots, [Slot::Empty; 2]);
        assert!(state.track_responses(
            &response,
            Some(&abi::spawn::SpawnResponseV2 { pid: B, ..response })
        ));
    }

    #[test]
    fn already_consumed_terminal_status_is_not_waited_or_signaled_again() {
        let mut state = OwnedChildCleanup::new();
        assert!(state.record_reaped(A));
        assert!(state.track_pair(&[A, 0]));
        state.poll(
            |_| -> Result<Option<i32>, ()> { panic!("status already consumed") },
            |_| -> Result<(), ()> { panic!("reaped child") },
        );
        assert_eq!(state.slots[0], Slot::Reaped { pid: A });
        assert!(!state.record_reaped(0));
        assert!(state.record_reaped(B));
        assert!(!state.record_reaped(C));
    }
}
