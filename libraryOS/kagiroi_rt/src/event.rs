use crate::waitset::{WaitObjectClassV1, WaitSetFlags};

pub type EventObjectId = u16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventReadyKind {
    Signal,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadyEvent {
    pub object_id: EventObjectId,
    pub waitset: WaitSetFlags,
    pub kind: EventReadyKind,
    pub coalesced_signals: u16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EventStats {
    pub delivered_signals: u32,
    pub delivered_cancels: u32,
    pub coalesced_signals: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventError {
    Full,
    DuplicateObject,
    EmptyWaitSet,
    UnknownObject,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct EventSlot {
    active: bool,
    object_id: EventObjectId,
    waitset: WaitSetFlags,
    pending_signals: u16,
    cancel_pending: bool,
}

pub struct EventPoller<const N: usize> {
    slots: [EventSlot; N],
    next_index: usize,
    stats: EventStats,
}

impl<const N: usize> Default for EventPoller<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> EventPoller<N> {
    pub const fn new() -> Self {
        Self {
            slots: [EventSlot {
                active: false,
                object_id: 0,
                waitset: WaitSetFlags::NONE,
                pending_signals: 0,
                cancel_pending: false,
            }; N],
            next_index: 0,
            stats: EventStats {
                delivered_signals: 0,
                delivered_cancels: 0,
                coalesced_signals: 0,
            },
        }
    }

    pub fn register(
        &mut self,
        object_id: EventObjectId,
        waitset: WaitSetFlags,
    ) -> Result<(), EventError> {
        let waitset = crate::waitset::without_cancel(waitset);
        if waitset.is_empty() {
            return Err(EventError::EmptyWaitSet);
        }
        if self.find_index(object_id).is_some() {
            return Err(EventError::DuplicateObject);
        }
        let Some(idx) = self.slots.iter().position(|slot| !slot.active) else {
            return Err(EventError::Full);
        };
        self.slots[idx] = EventSlot {
            active: true,
            object_id,
            waitset,
            pending_signals: 0,
            cancel_pending: false,
        };
        Ok(())
    }

    pub fn register_class(
        &mut self,
        object_id: EventObjectId,
        class: WaitObjectClassV1,
    ) -> Result<(), EventError> {
        self.register(object_id, class.waitset_hint())
    }

    pub fn notify_object(&mut self, object_id: EventObjectId) -> Result<(), EventError> {
        let Some(idx) = self.find_index(object_id) else {
            return Err(EventError::UnknownObject);
        };
        self.mark_signal(idx);
        Ok(())
    }

    pub fn notify_waitset(&mut self, waitset: WaitSetFlags) -> usize {
        let ready = crate::waitset::without_cancel(waitset);
        let mut matched = 0;
        for idx in 0..self.slots.len() {
            if !self.slots[idx].active || !self.slots[idx].waitset.intersects(ready) {
                continue;
            }
            matched += 1;
            self.mark_signal(idx);
        }
        matched
    }

    pub fn cancel(&mut self, object_id: EventObjectId) -> Result<(), EventError> {
        let Some(idx) = self.find_index(object_id) else {
            return Err(EventError::UnknownObject);
        };
        self.slots[idx].cancel_pending = true;
        Ok(())
    }

    pub fn wait_hint(&self) -> WaitSetFlags {
        if self.has_ready() {
            return WaitSetFlags::NONE;
        }
        let mut combined = WaitSetFlags::NONE;
        for slot in &self.slots {
            if slot.active {
                combined |= slot.waitset;
            }
        }
        combined
    }

    pub fn has_ready(&self) -> bool {
        self.slots
            .iter()
            .any(|slot| slot.active && (slot.cancel_pending || slot.pending_signals != 0))
    }

    pub fn pending_objects(&self) -> usize {
        self.slots
            .iter()
            .filter(|slot| slot.active && (slot.cancel_pending || slot.pending_signals != 0))
            .count()
    }

    pub fn stats(&self) -> EventStats {
        self.stats
    }

    pub fn poll_next(&mut self) -> Option<ReadyEvent> {
        let total = self.slots.len();
        if total == 0 {
            return None;
        }

        for offset in 0..total {
            let idx = (self.next_index + offset) % total;
            let slot = &mut self.slots[idx];
            if !slot.active || !slot.cancel_pending {
                continue;
            }
            slot.cancel_pending = false;
            slot.pending_signals = 0;
            self.next_index = (idx + 1) % total;
            self.stats.delivered_cancels = self.stats.delivered_cancels.saturating_add(1);
            return Some(ReadyEvent {
                object_id: slot.object_id,
                waitset: slot.waitset,
                kind: EventReadyKind::Cancel,
                coalesced_signals: 0,
            });
        }

        for offset in 0..total {
            let idx = (self.next_index + offset) % total;
            let slot = &mut self.slots[idx];
            if !slot.active || slot.pending_signals == 0 {
                continue;
            }
            let coalesced = slot.pending_signals.saturating_sub(1);
            slot.pending_signals = 0;
            self.next_index = (idx + 1) % total;
            self.stats.delivered_signals = self.stats.delivered_signals.saturating_add(1);
            return Some(ReadyEvent {
                object_id: slot.object_id,
                waitset: slot.waitset,
                kind: EventReadyKind::Signal,
                coalesced_signals: coalesced,
            });
        }
        None
    }

    fn mark_signal(&mut self, idx: usize) {
        let slot = &mut self.slots[idx];
        if slot.cancel_pending {
            return;
        }
        if slot.pending_signals != 0 {
            self.stats.coalesced_signals = self.stats.coalesced_signals.saturating_add(1);
        }
        slot.pending_signals = slot.pending_signals.saturating_add(1);
    }

    fn find_index(&self, object_id: EventObjectId) -> Option<usize> {
        self.slots
            .iter()
            .position(|slot| slot.active && slot.object_id == object_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_rejects_empty_waitset_and_duplicates() {
        let mut poller = EventPoller::<2>::new();
        assert_eq!(
            poller.register(1, WaitSetFlags::NONE),
            Err(EventError::EmptyWaitSet)
        );
        poller.register(1, WaitSetFlags::IPC_STOR).unwrap();
        assert_eq!(
            poller.register(1, WaitSetFlags::TIMER0),
            Err(EventError::DuplicateObject)
        );
    }

    #[test]
    fn pending_signal_prevents_sleep_until_drained() {
        let mut poller = EventPoller::<2>::new();
        poller.register(7, WaitSetFlags::IPC_STOR).unwrap();
        assert_eq!(poller.wait_hint(), WaitSetFlags::IPC_STOR);
        poller.notify_object(7).unwrap();
        assert_eq!(poller.wait_hint(), WaitSetFlags::NONE);
        assert_eq!(
            poller.poll_next(),
            Some(ReadyEvent {
                object_id: 7,
                waitset: WaitSetFlags::IPC_STOR,
                kind: EventReadyKind::Signal,
                coalesced_signals: 0,
            })
        );
        assert_eq!(poller.wait_hint(), WaitSetFlags::IPC_STOR);
    }

    #[test]
    fn cancel_dominates_pending_signal() {
        let mut poller = EventPoller::<1>::new();
        poller.register(3, WaitSetFlags::EVENTFD).unwrap();
        poller.notify_object(3).unwrap();
        poller.cancel(3).unwrap();
        assert_eq!(
            poller.poll_next(),
            Some(ReadyEvent {
                object_id: 3,
                waitset: WaitSetFlags::EVENTFD,
                kind: EventReadyKind::Cancel,
                coalesced_signals: 0,
            })
        );
        assert_eq!(poller.poll_next(), None);
    }

    #[test]
    fn ready_delivery_is_round_robin() {
        let mut poller = EventPoller::<3>::new();
        poller.register(1, WaitSetFlags::IPC_STOR).unwrap();
        poller.register(2, WaitSetFlags::TIMER0).unwrap();
        poller.register(3, WaitSetFlags::IRQ_OTHER).unwrap();
        poller.notify_object(1).unwrap();
        poller.notify_object(2).unwrap();
        poller.notify_object(3).unwrap();
        assert_eq!(poller.poll_next().unwrap().object_id, 1);
        assert_eq!(poller.poll_next().unwrap().object_id, 2);
        assert_eq!(poller.poll_next().unwrap().object_id, 3);
        assert_eq!(poller.poll_next(), None);
    }

    #[test]
    fn repeated_waitset_wakes_coalesce_storms() {
        let mut poller = EventPoller::<1>::new();
        poller.register(1, WaitSetFlags::IPC_STOR).unwrap();
        assert_eq!(poller.notify_waitset(WaitSetFlags::IPC_STOR), 1);
        assert_eq!(poller.notify_waitset(WaitSetFlags::IPC_STOR), 1);
        assert_eq!(poller.notify_waitset(WaitSetFlags::IPC_STOR), 1);
        let ready = poller.poll_next().unwrap();
        assert_eq!(ready.kind, EventReadyKind::Signal);
        assert_eq!(ready.coalesced_signals, 2);
        assert_eq!(
            poller.stats(),
            EventStats {
                delivered_signals: 1,
                delivered_cancels: 0,
                coalesced_signals: 2,
            }
        );
    }

    #[test]
    fn mixed_workload_drains_within_registered_object_bound() {
        let mut poller = EventPoller::<4>::new();
        poller.register(10, WaitSetFlags::IPC_STOR).unwrap();
        poller.register(20, WaitSetFlags::TIMER0).unwrap();
        poller.register(30, WaitSetFlags::IRQ_OTHER).unwrap();
        poller.register(40, WaitSetFlags::EVENTFD).unwrap();
        poller.notify_waitset(WaitSetFlags::IPC_STOR | WaitSetFlags::IRQ_OTHER);
        poller.notify_object(20).unwrap();
        poller.notify_object(40).unwrap();

        let mut seen = [0u16; 4];
        for slot in &mut seen {
            *slot = poller.poll_next().expect("ready event").object_id;
        }
        seen.sort_unstable();
        assert_eq!(seen, [10, 20, 30, 40]);
        assert_eq!(poller.poll_next(), None);
    }
}
