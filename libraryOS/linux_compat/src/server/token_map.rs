//! An open-addressing table for the server's per-request lookups. A lookup
//! follows one probe sequence and never allocates; growth is fallible, so an
//! exhausted service heap is reported to the caller instead of aborting the
//! resident image. The table stays at most half full, so a probe always ends.
use alloc::vec::Vec;

pub(crate) trait FlatKey: Copy + Eq {
    fn spread(self) -> u64;
}

/// The SplitMix64 finalizer: sequential tokens land on unrelated slots.
pub(crate) const fn mix(value: u64) -> u64 {
    let mut z = value.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

impl FlatKey for u64 {
    fn spread(self) -> u64 {
        mix(self)
    }
}

impl FlatKey for u32 {
    fn spread(self) -> u64 {
        mix(u64::from(self))
    }
}

impl FlatKey for (u64, u64) {
    fn spread(self) -> u64 {
        mix(self.0 ^ mix(self.1))
    }
}

/// The table reached its entry limit, or the service heap refused to grow it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Full;

pub(crate) struct FlatMap<K, V> {
    slots: Vec<Option<(K, V)>>,
    len: usize,
    limit: usize,
}

impl<K: FlatKey, V> FlatMap<K, V> {
    /// `limit` bounds the number of entries, independent of the heap.
    pub(crate) const fn new(limit: usize) -> Self {
        Self {
            slots: Vec::new(),
            len: 0,
            limit,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.len
    }

    fn home(&self, key: K) -> usize {
        // Callers check that the table has slots; the length is a power of two.
        key.spread() as usize & (self.slots.len() - 1)
    }

    fn find(&self, key: K) -> Option<usize> {
        if self.slots.is_empty() {
            return None;
        }
        let mask = self.slots.len() - 1;
        let mut at = self.home(key);
        loop {
            match self.slots.get(at)? {
                None => return None,
                Some((stored, _)) if *stored == key => return Some(at),
                Some(_) => at = (at + 1) & mask,
            }
        }
    }

    pub(crate) fn get(&self, key: K) -> Option<&V> {
        let at = self.find(key)?;
        self.slots.get(at)?.as_ref().map(|(_, value)| value)
    }

    pub(crate) fn get_mut(&mut self, key: K) -> Option<&mut V> {
        let at = self.find(key)?;
        self.slots.get_mut(at)?.as_mut().map(|(_, value)| value)
    }

    pub(crate) fn contains(&self, key: K) -> bool {
        self.find(key).is_some()
    }

    /// Ensure `additional` new keys can be inserted without allocating.
    pub(crate) fn reserve(&mut self, additional: usize) -> Result<(), Full> {
        let wanted = self.len.checked_add(additional).ok_or(Full)?;
        if wanted > self.limit {
            return Err(Full);
        }
        let mut capacity = self.slots.len().max(8);
        while wanted.checked_mul(2).ok_or(Full)? > capacity {
            capacity = capacity.checked_mul(2).ok_or(Full)?;
        }
        if capacity == self.slots.len() {
            return Ok(());
        }
        let mut slots = Vec::new();
        slots.try_reserve_exact(capacity).map_err(|_| Full)?;
        slots.resize_with(capacity, || None);
        let old = core::mem::replace(&mut self.slots, slots);
        for (key, value) in old.into_iter().flatten() {
            self.place(key, value);
        }
        Ok(())
    }

    fn place(&mut self, key: K, value: V) {
        let mask = self.slots.len() - 1;
        let mut at = self.home(key);
        while matches!(self.slots.get(at), Some(Some(_))) {
            at = (at + 1) & mask;
        }
        if let Some(slot) = self.slots.get_mut(at) {
            *slot = Some((key, value));
        }
    }

    /// Replaces the value of a present key; a new key may need to grow.
    pub(crate) fn insert(&mut self, key: K, value: V) -> Result<Option<V>, Full> {
        if let Some(at) = self.find(key)
            && let Some(Some((_, stored))) = self.slots.get_mut(at)
        {
            return Ok(Some(core::mem::replace(stored, value)));
        }
        self.reserve(1)?;
        self.place(key, value);
        self.len += 1;
        Ok(None)
    }

    pub(crate) fn remove(&mut self, key: K) -> Option<V> {
        let mut hole = self.find(key)?;
        let (_, value) = self.slots.get_mut(hole)?.take()?;
        self.len -= 1;
        // Backward-shift deletion: pull every later member of the cluster
        // whose probe sequence passes the hole, so no tombstones remain.
        let mask = self.slots.len() - 1;
        let mut next = (hole + 1) & mask;
        while let Some(Some((stored, _))) = self.slots.get(next) {
            let home = self.home(*stored);
            if (next.wrapping_sub(home) & mask) >= (next.wrapping_sub(hole) & mask) {
                let moved = self.slots.get_mut(next).and_then(Option::take);
                if let Some(slot) = self.slots.get_mut(hole) {
                    *slot = moved;
                }
                hole = next;
            }
            next = (next + 1) & mask;
        }
        Some(value)
    }

    /// Remove every entry for which `keep` answers false, handing it to `removed`.
    pub(crate) fn drain_where(
        &mut self,
        mut keep: impl FnMut(K, &V) -> bool,
        mut removed: impl FnMut(K, V),
    ) {
        let mut at = 0;
        while at < self.slots.len() {
            let victim = match self.slots.get(at) {
                Some(Some((key, value))) if !keep(*key, value) => Some(*key),
                _ => None,
            };
            match victim.and_then(|key| self.remove(key).map(|value| (key, value))) {
                // The shift may have moved a later entry into this slot.
                Some((key, value)) => removed(key, value),
                None => at += 1,
            }
        }
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (K, &V)> {
        self.slots
            .iter()
            .filter_map(|slot| slot.as_ref().map(|(key, value)| (*key, value)))
    }

    /// Up to `out.len()` keys in slot order from `cursor`, wrapping once, and
    /// the cursor after the last one, so successive calls visit every entry.
    pub(crate) fn keys_from(&self, cursor: usize, out: &mut [K]) -> (usize, usize) {
        let total = self.slots.len();
        if total == 0 {
            return (0, 0);
        }
        let mut count = 0;
        let mut at = cursor % total;
        for _ in 0..total {
            if count == out.len() {
                break;
            }
            if let (Some(Some((key, _))), Some(slot)) = (self.slots.get(at), out.get_mut(count)) {
                *slot = *key;
                count += 1;
            }
            at = (at + 1) % total;
        }
        (count, at)
    }

    pub(crate) fn clear(&mut self) {
        self.slots.iter_mut().for_each(|slot| *slot = None);
        self.len = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
    struct Clustered(u64);
    impl FlatKey for Clustered {
        // Most keys share a home slot, so clusters wrap and shift on removal.
        fn spread(self) -> u64 {
            (self.0 % 3).wrapping_sub(1)
        }
    }

    fn next(seed: &mut u64) -> u64 {
        *seed = mix(*seed);
        *seed
    }

    fn agrees_with_ordered_map<K: FlatKey + Ord + core::fmt::Debug>(make: fn(u64) -> K) {
        let mut seed = 7;
        let mut table = FlatMap::new(64);
        let mut model = BTreeMap::new();
        for step in 0..20_000u64 {
            let key = make(next(&mut seed) % 96);
            match next(&mut seed) % 4 {
                0 | 1 => {
                    let result = table.insert(key, step);
                    if model.len() >= 64 && !model.contains_key(&key) {
                        assert_eq!(result, Err(Full));
                    } else {
                        assert_eq!(result, Ok(model.insert(key, step)));
                    }
                }
                2 => assert_eq!(table.remove(key), model.remove(&key)),
                _ => {
                    let keep = next(&mut seed) % 2 == 0;
                    let mut gone = Vec::new();
                    table.drain_where(|k, _| keep || k != key, |k, v| gone.push((k, v)));
                    let expected: Vec<_> =
                        model.remove(&key).map(|v| (key, v)).into_iter().collect();
                    if keep {
                        assert!(gone.is_empty());
                        if let Some((k, v)) = expected.first() {
                            model.insert(*k, *v);
                        }
                    } else {
                        assert_eq!(gone, expected);
                    }
                }
            }
            assert_eq!(table.len(), model.len());
            for probe in 0..96 {
                let key = make(probe);
                assert_eq!(table.get(key), model.get(&key));
            }
        }
        let mut seen: Vec<_> = table.iter().map(|(k, v)| (k, *v)).collect();
        seen.sort();
        assert_eq!(seen, model.into_iter().collect::<Vec<_>>());
    }

    #[test]
    fn lookups_insertions_and_removals_match_an_ordered_map() {
        agrees_with_ordered_map(|value| value);
        agrees_with_ordered_map(Clustered);
    }

    #[test]
    fn draining_clustered_entries_visits_each_entry_once() {
        let mut table = FlatMap::new(32);
        for key in 0..16 {
            table.insert(Clustered(key), key).unwrap();
        }
        let mut gone = Vec::new();
        table.drain_where(
            |key, _| key.0 % 2 == 0,
            |key, value| gone.push((key.0, value)),
        );
        gone.sort();
        assert_eq!(gone, (1..16).step_by(2).map(|k| (k, k)).collect::<Vec<_>>());
        assert_eq!(table.len(), 8);
        for key in 0..16 {
            assert_eq!(table.get(Clustered(key)).is_some(), key % 2 == 0);
        }
    }

    #[test]
    fn reserved_room_admits_inserts_without_growth_and_respects_the_limit() {
        let mut table = FlatMap::new(5);
        table.reserve(5).unwrap();
        let slots = table.slots.len();
        for key in 0..5u64 {
            table.insert(key, ()).unwrap();
        }
        assert_eq!(table.slots.len(), slots);
        assert_eq!(table.reserve(1), Err(Full));
        assert_eq!(table.insert(9, ()), Err(Full));
        assert_eq!(table.insert(4, ()), Ok(Some(())));
    }

    #[test]
    fn rotating_cursor_visits_every_key_across_calls() {
        let mut table = FlatMap::new(64);
        for key in 0..20u32 {
            table.insert(key, ()).unwrap();
        }
        let mut seen = Vec::new();
        let mut cursor = 0;
        for _ in 0..5 {
            let mut out = [0u32; 4];
            let (count, next) = table.keys_from(cursor, &mut out);
            assert_eq!(count, 4);
            seen.extend_from_slice(&out[..count]);
            cursor = next;
        }
        seen.sort();
        assert_eq!(seen, (0..20).collect::<Vec<_>>());
        table.clear();
        assert_eq!(table.len(), 0);
        assert_eq!(table.keys_from(cursor, &mut [0; 4]).0, 0);
    }
}
