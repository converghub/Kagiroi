use crate::event::{EventPoller, EventReadyKind, EventStats};

pub use abi::waitset::{WaitObjectClassV1, WaitSetCtlOpV1, WaitSetFlags};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WaitObject {
    pub object_id: u16,
    pub class: WaitObjectClassV1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WaitReady {
    pub object_id: u16,
    pub class: WaitObjectClassV1,
    pub waitset: WaitSetFlags,
    pub cancelled: bool,
    pub coalesced_signals: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitMuxError {
    Full,
    DuplicateObject,
    EmptyWaitSet,
    UnknownObject,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct WaitObjectSlot {
    active: bool,
    object: WaitObject,
}

pub struct WaitMux<const N: usize> {
    poller: EventPoller<N>,
    objects: [WaitObjectSlot; N],
}

impl<const N: usize> Default for WaitMux<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> WaitMux<N> {
    pub const fn new() -> Self {
        Self {
            poller: EventPoller::new(),
            objects: [WaitObjectSlot {
                active: false,
                object: WaitObject {
                    object_id: 0,
                    class: WaitObjectClassV1::Invalid,
                },
            }; N],
        }
    }

    pub fn register(&mut self, object: WaitObject) -> Result<(), WaitMuxError> {
        self.poller
            .register_class(object.object_id, object.class)
            .map_err(map_err)?;
        let Some(idx) = self.objects.iter().position(|slot| !slot.active) else {
            return Err(WaitMuxError::Full);
        };
        self.objects[idx] = WaitObjectSlot {
            active: true,
            object,
        };
        Ok(())
    }

    pub fn notify_object(&mut self, object_id: u16) -> Result<(), WaitMuxError> {
        self.poller.notify_object(object_id).map_err(map_err)
    }

    pub fn notify_waitset(&mut self, waitset: WaitSetFlags) -> usize {
        self.poller.notify_waitset(waitset)
    }

    pub fn cancel(&mut self, object_id: u16) -> Result<(), WaitMuxError> {
        self.poller.cancel(object_id).map_err(map_err)
    }

    pub fn wait_hint(&self) -> WaitSetFlags {
        self.poller.wait_hint()
    }

    pub fn has_ready(&self) -> bool {
        self.poller.has_ready()
    }

    pub fn pending_objects(&self) -> usize {
        self.poller.pending_objects()
    }

    pub fn stats(&self) -> EventStats {
        self.poller.stats()
    }

    pub fn poll_next(&mut self) -> Option<WaitReady> {
        let ready = self.poller.poll_next()?;
        let class = self
            .object_class(ready.object_id)
            .unwrap_or(WaitObjectClassV1::Invalid);
        Some(WaitReady {
            object_id: ready.object_id,
            class,
            waitset: ready.waitset,
            cancelled: ready.kind == EventReadyKind::Cancel,
            coalesced_signals: ready.coalesced_signals,
        })
    }

    fn object_class(&self, object_id: u16) -> Option<WaitObjectClassV1> {
        self.objects.iter().find_map(|slot| {
            if slot.active && slot.object.object_id == object_id {
                Some(slot.object.class)
            } else {
                None
            }
        })
    }
}

#[inline(always)]
pub const fn without_cancel(waitset: WaitSetFlags) -> WaitSetFlags {
    WaitSetFlags::from_bits_retain(waitset.bits() & !WaitSetFlags::CANCEL.bits())
}

fn map_err(err: crate::event::EventError) -> WaitMuxError {
    match err {
        crate::event::EventError::Full => WaitMuxError::Full,
        crate::event::EventError::DuplicateObject => WaitMuxError::DuplicateObject,
        crate::event::EventError::EmptyWaitSet => WaitMuxError::EmptyWaitSet,
        crate::event::EventError::UnknownObject => WaitMuxError::UnknownObject,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_cancel_drops_cancel_bit_only() {
        let flags = WaitSetFlags::EVENTFD | WaitSetFlags::FUTEX | WaitSetFlags::CANCEL;
        let actual = without_cancel(flags);
        assert_eq!(actual, WaitSetFlags::EVENTFD | WaitSetFlags::FUTEX);
    }

    #[test]
    fn wait_object_class_maps_to_expected_waitset() {
        assert_eq!(
            WaitObjectClassV1::Doorbell.waitset_hint(),
            WaitSetFlags::IPC_STOR
        );
        assert_eq!(
            WaitObjectClassV1::Timer.waitset_hint(),
            WaitSetFlags::TIMER0
        );
        assert_eq!(WaitObjectClassV1::Futex.waitset_hint(), WaitSetFlags::FUTEX);
        assert_eq!(
            WaitObjectClassV1::EventFd.waitset_hint(),
            WaitSetFlags::EVENTFD
        );
    }

    #[test]
    fn wait_mux_exposes_object_centric_ready_records() {
        let mut mux = WaitMux::<2>::new();
        mux.register(WaitObject {
            object_id: 11,
            class: WaitObjectClassV1::Doorbell,
        })
        .unwrap();
        mux.register(WaitObject {
            object_id: 22,
            class: WaitObjectClassV1::Timer,
        })
        .unwrap();

        mux.notify_object(11).unwrap();
        mux.cancel(22).unwrap();
        assert_eq!(mux.wait_hint(), WaitSetFlags::NONE);

        let first = mux.poll_next().unwrap();
        assert!(first.cancelled);
        assert_eq!(first.class, WaitObjectClassV1::Timer);

        let second = mux.poll_next().unwrap();
        assert!(!second.cancelled);
        assert_eq!(second.class, WaitObjectClassV1::Doorbell);
        assert_eq!(mux.poll_next(), None);
    }
}
