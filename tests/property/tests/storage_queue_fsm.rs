use libos_common::storage_queue_fsm::StorageQueueMachine;
use libos_common::task::WaitSet;
use proptest::prelude::*;

proptest! {
    #[test]
    fn waitset_never_empty(deltas in proptest::collection::vec(0u64..25, 1..32)) {
        let mut machine = StorageQueueMachine::new();
        let mut now = 0u64;
        for (idx, dt) in deltas.into_iter().enumerate() {
            now = now.saturating_add(dt);
            if idx == 0 {
                let _ = machine.mark_present(now);
            }
            let _ = machine.record_irq(now);
            let ws = machine.wait_hint(now);
            prop_assert!(!ws.is_empty());
            if machine.present_witness().is_none() {
                prop_assert!(ws.contains(WaitSet::TIMER0));
            }
        }
    }
}

#[test]
fn rate_limit_masks_when_budget_exceeded() {
    let mut machine = StorageQueueMachine::new();
    let start = 10;
    let _ = machine.mark_present(start);
    let mut masked = false;
    for _ in 0..40 {
        let out = machine.record_irq(start);
        if !out.allowed {
            masked = true;
            break;
        }
    }
    assert!(masked, "rate limiter should mask within budget window");
}
