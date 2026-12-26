use libos_common::storage_queue_fsm::{Phase as StoragePhase, StorageQueueMachine};
use libos_common::telemetry_ring::TelemetryRingMachine;
use libos_common::telemetry_ring::{Present as RingPresent, Witness as RingWitness};
use property_tests::semantic_model::{
    StoragePhase as StoragePhaseRef, StorageQueueRefState, TelemetryRingRefState,
};
use proptest::prelude::*;

#[derive(Clone, Copy, Debug)]
enum StorageOp {
    MarkPresent { now_ms: u64 },
    MarkMissing,
    RecordIrq { now_ms: u64 },
    RecordUsed { seq: u64 },
    RecordAck,
    Observe { now_ms: u64 },
}

fn storage_ops() -> impl Strategy<Value = Vec<StorageOp>> {
    prop::collection::vec(
        prop_oneof![
            (0u64..256).prop_map(|now_ms| StorageOp::MarkPresent { now_ms }),
            Just(StorageOp::MarkMissing),
            (0u64..256).prop_map(|now_ms| StorageOp::RecordIrq { now_ms }),
            (1u64..128).prop_map(|seq| StorageOp::RecordUsed { seq }),
            Just(StorageOp::RecordAck),
            (0u64..256).prop_map(|now_ms| StorageOp::Observe { now_ms }),
        ],
        1..64,
    )
}

fn map_storage_phase(phase: StoragePhase) -> StoragePhaseRef {
    match phase {
        StoragePhase::Idle => StoragePhaseRef::Idle,
        StoragePhase::HaveUsed => StoragePhaseRef::HaveUsed,
        StoragePhase::AckPending => StoragePhaseRef::AckPending,
        StoragePhase::Rebuild => StoragePhaseRef::Rebuild,
    }
}

proptest! {
    #[test]
    fn storage_queue_machine_matches_reference_model(ops in storage_ops()) {
        let mut machine = StorageQueueMachine::new();
        let mut reference = StorageQueueRefState::new();

        for op in ops {
            match op {
                StorageOp::MarkPresent { now_ms } => {
                    let _ = machine.mark_present(now_ms);
                    reference.mark_present(now_ms);
                }
                StorageOp::MarkMissing => {
                    let _ = machine.mark_missing(0);
                    reference.mark_missing();
                }
                StorageOp::RecordIrq { now_ms } => {
                    let actual = machine.record_irq(now_ms);
                    let expected = reference.record_irq(now_ms);
                    prop_assert_eq!(actual.allowed, expected.allowed);
                    prop_assert_eq!(actual.masked_until_ms, expected.masked_until_ms);
                }
                StorageOp::RecordUsed { seq } => {
                    if let Some(witness) = machine.present_witness() {
                        machine.record_used(witness, seq);
                    }
                    reference.record_used(seq);
                }
                StorageOp::RecordAck => {
                    if let Some(witness) = machine.present_witness() {
                        machine.record_ack(witness);
                    }
                    reference.record_ack();
                }
                StorageOp::Observe { now_ms } => {
                    let actual = machine.wait_hint(now_ms);
                    let expected = reference.wait_hint(now_ms);
                    prop_assert_eq!(actual.bits(), expected.bits());
                    prop_assert!(actual.contains(libos_common::task::WaitSet::IPC_STOR));
                }
            }

            let actual_phase = map_storage_phase(machine.phase());
            prop_assert_eq!(actual_phase, reference.phase());
            prop_assert_eq!(machine.invariant_holds(), reference.invariant_holds());
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum RingOp {
    MarkPresent,
    MarkMissing,
    Emit { seq: u64 },
    Drop,
    Observe,
}

fn ring_ops() -> impl Strategy<Value = Vec<RingOp>> {
    prop::collection::vec(
        prop_oneof![
            Just(RingOp::MarkPresent),
            Just(RingOp::MarkMissing),
            (1u64..128).prop_map(|seq| RingOp::Emit { seq }),
            Just(RingOp::Drop),
            Just(RingOp::Observe),
        ],
        1..64,
    )
}

proptest! {
    #[test]
    fn telemetry_ring_machine_matches_reference_model(ops in ring_ops()) {
        let mut machine = TelemetryRingMachine::default();
        let mut reference = TelemetryRingRefState::new();
        let mut present = false;

        for op in ops {
            match op {
                RingOp::MarkPresent => {
                    let _ = machine.mark_present();
                    present = true;
                    reference.mark_present();
                }
                RingOp::MarkMissing => {
                    let _ = machine.mark_missing();
                    present = false;
                    reference.mark_missing();
                }
                RingOp::Emit { seq } => {
                    if present {
                        machine.record_emit(RingWitness::<RingPresent>::new(), seq);
                    }
                    reference.record_emit(seq);
                }
                RingOp::Drop => {
                    if present {
                        machine.record_drop(RingWitness::<RingPresent>::new());
                    }
                    reference.record_drop();
                }
                RingOp::Observe => {}
            }

            prop_assert_eq!(machine.wait_hint().bits(), reference.wait_hint().bits());
            prop_assert_eq!(machine.last_seq(), reference.last_seq());
            prop_assert_eq!(machine.drops(), reference.drops());
            prop_assert_eq!(machine.invariant_holds(), reference.invariant_holds());
        }
    }
}
