use abi::waitset::WaitSetFlags as WaitSet;
use kagiroi_rt::event::{EventPoller, EventReadyKind, EventStats, ReadyEvent};
use proptest::prelude::*;

#[derive(Clone, Copy, Debug)]
enum ModelOp {
    NotifyObject(u8),
    NotifyWaitSet(u8),
    Cancel(u8),
    Poll,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SlotState {
    object_id: u16,
    waitset: WaitSet,
    pending_signals: u16,
    cancel_pending: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RefModel {
    slots: [SlotState; 4],
    next_index: usize,
    stats: EventStats,
}

impl RefModel {
    fn new() -> Self {
        Self {
            slots: [
                SlotState {
                    object_id: 1,
                    waitset: WaitSet::IPC_STOR,
                    pending_signals: 0,
                    cancel_pending: false,
                },
                SlotState {
                    object_id: 2,
                    waitset: WaitSet::TIMER0,
                    pending_signals: 0,
                    cancel_pending: false,
                },
                SlotState {
                    object_id: 3,
                    waitset: WaitSet::IRQ_OTHER,
                    pending_signals: 0,
                    cancel_pending: false,
                },
                SlotState {
                    object_id: 4,
                    waitset: WaitSet::EVENTFD | WaitSet::FUTEX,
                    pending_signals: 0,
                    cancel_pending: false,
                },
            ],
            next_index: 0,
            stats: EventStats::default(),
        }
    }

    fn notify_object(&mut self, object_id: u16) {
        let slot = &mut self.slots[usize::from(object_id.saturating_sub(1))];
        if slot.cancel_pending {
            return;
        }
        if slot.pending_signals != 0 {
            self.stats.coalesced_signals = self.stats.coalesced_signals.saturating_add(1);
        }
        slot.pending_signals = slot.pending_signals.saturating_add(1);
    }

    fn notify_waitset(&mut self, ready: WaitSet) {
        let ready = WaitSet::from_bits_retain(ready.bits() & !WaitSet::CANCEL.bits());
        for idx in 0..self.slots.len() {
            if self.slots[idx].waitset.intersects(ready) {
                self.notify_object(self.slots[idx].object_id);
            }
        }
    }

    fn cancel(&mut self, object_id: u16) {
        self.slots[usize::from(object_id.saturating_sub(1))].cancel_pending = true;
    }

    fn wait_hint(&self) -> WaitSet {
        if self
            .slots
            .iter()
            .any(|slot| slot.cancel_pending || slot.pending_signals != 0)
        {
            return WaitSet::NONE;
        }
        self.slots
            .iter()
            .fold(WaitSet::NONE, |acc, slot| acc | slot.waitset)
    }

    fn poll(&mut self) -> Option<ReadyEvent> {
        let total = self.slots.len();
        for offset in 0..self.slots.len() {
            let idx = (self.next_index + offset) % total;
            let slot = &mut self.slots[idx];
            if !slot.cancel_pending {
                continue;
            }
            let object_id = slot.object_id;
            let waitset = slot.waitset;
            slot.cancel_pending = false;
            slot.pending_signals = 0;
            self.next_index = (idx + 1) % total;
            self.stats.delivered_cancels = self.stats.delivered_cancels.saturating_add(1);
            return Some(ReadyEvent {
                object_id,
                waitset,
                kind: EventReadyKind::Cancel,
                coalesced_signals: 0,
            });
        }

        for offset in 0..self.slots.len() {
            let idx = (self.next_index + offset) % total;
            let slot = &mut self.slots[idx];
            if slot.pending_signals == 0 {
                continue;
            }
            let object_id = slot.object_id;
            let waitset = slot.waitset;
            let coalesced = slot.pending_signals.saturating_sub(1);
            slot.pending_signals = 0;
            self.next_index = (idx + 1) % total;
            self.stats.delivered_signals = self.stats.delivered_signals.saturating_add(1);
            return Some(ReadyEvent {
                object_id,
                waitset,
                kind: EventReadyKind::Signal,
                coalesced_signals: coalesced,
            });
        }

        None
    }
}

fn op_strategy() -> impl Strategy<Value = ModelOp> {
    prop_oneof![
        (1u8..=4).prop_map(ModelOp::NotifyObject),
        (0u8..=15).prop_map(ModelOp::NotifyWaitSet),
        (1u8..=4).prop_map(ModelOp::Cancel),
        Just(ModelOp::Poll),
    ]
}

fn waitset_from_mask(mask: u8) -> WaitSet {
    let mut out = WaitSet::NONE;
    if (mask & 0b0001) != 0 {
        out |= WaitSet::IPC_STOR;
    }
    if (mask & 0b0010) != 0 {
        out |= WaitSet::TIMER0;
    }
    if (mask & 0b0100) != 0 {
        out |= WaitSet::IRQ_OTHER;
    }
    if (mask & 0b1000) != 0 {
        out |= WaitSet::EVENTFD | WaitSet::FUTEX;
    }
    out
}

fn new_actual() -> EventPoller<4> {
    let mut poller = EventPoller::<4>::new();
    poller.register(1, WaitSet::IPC_STOR).unwrap();
    poller.register(2, WaitSet::TIMER0).unwrap();
    poller.register(3, WaitSet::IRQ_OTHER).unwrap();
    poller
        .register(4, WaitSet::EVENTFD | WaitSet::FUTEX)
        .unwrap();
    poller
}

proptest! {
    #[test]
    fn event_poller_matches_reference_model(ops in prop::collection::vec(op_strategy(), 1..96)) {
        let mut actual = new_actual();
        let mut model = RefModel::new();

        for op in ops {
            match op {
                ModelOp::NotifyObject(id) => {
                    actual.notify_object(u16::from(id)).unwrap();
                    model.notify_object(u16::from(id));
                }
                ModelOp::NotifyWaitSet(mask) => {
                    let waitset = waitset_from_mask(mask);
                    actual.notify_waitset(waitset);
                    model.notify_waitset(waitset);
                }
                ModelOp::Cancel(id) => {
                    actual.cancel(u16::from(id)).unwrap();
                    model.cancel(u16::from(id));
                }
                ModelOp::Poll => {
                    prop_assert_eq!(actual.poll_next(), model.poll());
                }
            }
            prop_assert_eq!(actual.wait_hint(), model.wait_hint());
            prop_assert_eq!(actual.stats(), model.stats);
        }
    }

    #[test]
    fn pending_object_is_delivered_within_registered_bound(
        masks in prop::collection::vec(1u8..=15, 1..16),
    ) {
        let mut poller = new_actual();
        for mask in masks {
            poller.notify_waitset(waitset_from_mask(mask));
        }
        let pending_before = poller.pending_objects();
        let mut delivered = 0usize;
        for _ in 0..4 {
            if poller.poll_next().is_some() {
                delivered += 1;
            }
        }
        prop_assert_eq!(delivered, pending_before.min(4));
    }

    #[test]
    fn cancel_race_stays_fail_closed(
        id in 1u16..=4,
        storm_count in 1u8..8,
    ) {
        let mut poller = new_actual();
        for _ in 0..storm_count {
            poller.notify_object(id).unwrap();
        }
        poller.cancel(id).unwrap();
        let ready = poller.poll_next().expect("cancel must surface");
        prop_assert_eq!(ready.object_id, id);
        prop_assert_eq!(ready.kind, EventReadyKind::Cancel);
        prop_assert_eq!(poller.poll_next(), None);
    }
}
