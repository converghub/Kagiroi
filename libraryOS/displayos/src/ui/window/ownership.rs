//! DisplayOS-local window identities. These are UI correlation values, not
//! Kernel capabilities or runtime acceptance evidence.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WindowLease {
    id: u16,
    client: u32,
    object: u32,
    generation: u64,
}

impl WindowLease {
    pub(crate) fn id(self) -> u16 {
        self.id
    }

    pub(crate) fn generation(self) -> u64 {
        self.generation
    }

    pub(crate) fn belongs_to(self, client: u32, object: u32) -> bool {
        self.client == client && self.object == object
    }
}

pub(crate) struct WindowSlots<const N: usize> {
    base: u16,
    next_generation: u64,
    slots: [Option<WindowLease>; N],
}

impl<const N: usize> WindowSlots<N> {
    pub(crate) const fn new(base: u16) -> Self {
        Self {
            base,
            next_generation: 1,
            slots: [None; N],
        }
    }

    pub(crate) fn reserve(
        &mut self,
        client: u32,
        object: u32,
        mut available: impl FnMut(u16) -> bool,
    ) -> Option<WindowLease> {
        if client == 0
            || object == 0
            || self
                .slots
                .iter()
                .flatten()
                .any(|s| s.client == client && s.object == object)
        {
            return None;
        }
        let next = self.next_generation.checked_add(1)?;
        for (index, slot) in self.slots.iter_mut().enumerate() {
            if slot.is_some() {
                continue;
            }
            let id = self.base.checked_add(u16::try_from(index).ok()?)?;
            if id == 0 || !available(id) {
                continue;
            }
            let lease = WindowLease {
                id,
                client,
                object,
                generation: self.next_generation,
            };
            *slot = Some(lease);
            self.next_generation = next;
            return Some(lease);
        }
        None
    }

    /// Remove renderer state before allowing another owner to reuse the ID.
    /// A rejected/stale identity never invokes cleanup; refused cleanup pins
    /// the slot so it cannot silently authorize a different owner.
    pub(crate) fn retire(
        &mut self,
        client: u32,
        object: u32,
        lease: WindowLease,
        cleanup: impl FnOnce(WindowLease) -> bool,
    ) -> bool {
        let Some(index) = lease.id.checked_sub(self.base).map(usize::from) else {
            return false;
        };
        let Some(slot) = self.slots.get_mut(index) else {
            return false;
        };
        if !lease.belongs_to(client, object) || *slot != Some(lease) || !cleanup(lease) {
            return false;
        }
        *slot = None;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_object_number_in_two_clients_has_distinct_live_windows() {
        let mut slots = WindowSlots::<2>::new(360);
        let a = slots.reserve(1, 7, |_| true).unwrap();
        let b = slots.reserve(2, 7, |_| true).unwrap();
        assert_ne!(a.id(), b.id());
        assert!(slots.reserve(1, 7, |_| panic!("duplicate")).is_none());
        assert!(slots.reserve(3, 7, |_| panic!("full")).is_none());
    }

    #[test]
    fn retiring_checks_full_owner_and_generation_before_effects() {
        let mut slots = WindowSlots::<1>::new(360);
        let a = slots.reserve(1, 7, |_| true).unwrap();
        assert!(!slots.retire(2, 7, a, |_| panic!("foreign caller")));
        let wrong = WindowLease { client: 2, ..a };
        assert!(!slots.retire(1, 7, wrong, |_| panic!("wrong owner")));
        assert!(slots.retire(1, 7, a, |seen| {
            assert_eq!(seen, a);
            true
        }));
        assert!(!slots.retire(1, 7, a, |_| panic!("duplicate")));
        let b = slots.reserve(1, 7, |_| true).unwrap();
        assert_eq!(a.id(), b.id());
        assert!(a.generation() < b.generation());
        assert!(!slots.retire(1, 7, a, |_| panic!("stale identity")));
        assert!(slots.retire(1, 7, b, |_| true));
    }

    #[test]
    fn refused_cleanup_retains_slot_until_exact_success() {
        let mut slots = WindowSlots::<1>::new(360);
        let lease = slots.reserve(1, 9, |_| true).unwrap();
        assert!(!slots.retire(1, 9, lease, |_| false));
        assert!(slots.reserve(2, 9, |_| panic!("still owned")).is_none());
        assert!(slots.retire(1, 9, lease, |_| true));
        assert!(slots.reserve(2, 9, |_| true).is_some());
    }

    #[test]
    fn occupied_native_ids_and_invalid_owner_are_never_reserved() {
        let mut slots = WindowSlots::<2>::new(360);
        assert!(slots.reserve(0, 1, |_| panic!("zero client")).is_none());
        assert!(slots.reserve(1, 0, |_| panic!("zero object")).is_none());
        assert_eq!(slots.reserve(1, 1, |id| id != 360).unwrap().id(), 361);
        assert!(slots.reserve(2, 1, |id| id != 360).is_none());
    }

    #[test]
    fn identity_exhaustion_never_wraps_or_calls_renderer() {
        let mut slots = WindowSlots::<2>::new(u16::MAX);
        assert_eq!(slots.reserve(1, 1, |_| true).unwrap().id(), u16::MAX);
        assert!(slots.reserve(2, 1, |_| panic!("overflow")).is_none());
        let mut slots = WindowSlots::<1>::new(360);
        slots.next_generation = u64::MAX;
        assert!(
            slots
                .reserve(1, 1, |_| panic!("generation overflow"))
                .is_none()
        );
    }
}
