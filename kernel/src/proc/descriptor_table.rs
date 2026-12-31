//! Numbered descriptor custody for one shared process table.
//!
//! Each insertion takes a holder, each removal returns the retained entry,
//! and retirement wakes waiters after its guards. The caller chooses the
//! floor for implicit numbers and encodes results in its own ABI.

use super::descriptor_retirement::{self, RetainedFdOwnerV1};
use crate::sync::Mutex;
use alloc::{collections::BTreeMap, sync::Arc, vec::Vec};

/// A fact carried by the first queued entry only. A request can specify
/// grouping. Whether a group owns native companions is a table decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Transfer {
    Single,
    Triple,
    Native,
}

/// What a table asks of an entry.
pub(crate) trait TableEntry: Clone {
    /// Record the public source without adding a holder of it.
    fn bind_companion(&mut self, _source: &Self) {}
    /// The exec mark: the entry leaves the table when its image is replaced.
    fn marked(&self) -> bool;
    fn set_marked(&mut self, mark: bool);
    /// A table starts holding the entry (an insertion, a fork's copy).
    fn held(&mut self);
    /// A table no longer holds the entry: the threads its object wakes.
    fn released(&self) -> Vec<u32>;
    /// Wake the threads of every released entry, once each.
    fn wake(threads: Vec<u32>);
}

/// A removed number still holds its resource until the caller has released
/// all table and registry guards. Dropping an unfinished owner fails closed.
#[must_use = "finish detached descriptors after all registry guards"]
pub(crate) struct DetachedEntry<E: TableEntry> {
    owner: RetainedFdOwnerV1<DetachedPayload<E>>,
}

struct DetachedPayload<E> {
    entry: E,
    endpoint_released: bool,
    waiters: Vec<u32>,
}

impl<E: TableEntry> DetachedEntry<E> {
    pub(crate) fn new(entry: E) -> Self {
        Self {
            owner: RetainedFdOwnerV1::new(DetachedPayload {
                entry,
                endpoint_released: false,
                waiters: Vec::new(),
            }),
        }
    }

    pub(crate) fn entry(&self) -> &E {
        &self.owner.get().entry
    }

    fn release_endpoint(&mut self) {
        let payload = self.owner.get_mut();
        if !payload.endpoint_released {
            payload.waiters = payload.entry.released();
            payload.endpoint_released = true;
        }
    }

    pub(crate) fn finish(mut self) {
        self.release_endpoint();
        self.owner.finish_with(|payload| E::wake(payload.waiters));
    }

    /// A successful rollback returns the provisional entry and has already
    /// put the old description back. Only a committed or superseded
    /// replacement closes that description. In all cases release both
    /// detached holds outside the table and registry guards.
    pub(crate) fn finish_replacement(
        replaced: Option<Self>,
        retracted: Option<Self>,
        closed: impl FnOnce(&E),
    ) {
        if retracted.is_none()
            && let Some(old) = &replaced
        {
            closed(old.entry());
        }
        if let Some(temporary) = retracted {
            temporary.finish();
        }
        if let Some(old) = replaced {
            old.finish();
        }
    }
}

pub(crate) struct DetachedBatch<E: TableEntry> {
    pub(crate) changed: usize,
    pub(crate) entries: Vec<DetachedEntry<E>>,
}

impl<E: TableEntry> DetachedBatch<E> {
    pub(crate) fn finish(mut self, notify: impl FnMut(u32)) -> usize {
        for entry in &mut self.entries {
            entry.release_endpoint();
        }
        // EOF and hangup become final before the union of waiters is raised.
        descriptor_retirement::dispatch_waiter_union(
            &mut self.entries,
            |entry| &mut entry.owner.get_mut().waiters,
            notify,
        );
        for entry in self.entries {
            entry.finish();
        }
        self.changed
    }
}

/// Receipt for one publication in this table, independent of the resource
/// identity (two publications may hold the same resource).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DescriptorPublication {
    pub(crate) number: i32,
    revision: u64,
}

#[derive(Clone)]
struct Slot<E> {
    entry: E,
    /// Only native companion publications live outside the application
    /// number set. Inherited high public slots remain public.
    companion: bool,
    revision: u64,
}

pub(crate) struct DescriptorTable<E: TableEntry, const FIRST: i32> {
    floor: i32,
    /// Exclusive upper bounds for new numbers and future changes to the bound.
    bounds: Option<[i32; 2]>,
    /// The first unallocated number at or above the floor, ignoring bounds.
    next_fd: i32,
    entries: BTreeMap<i32, Slot<E>>,
    /// Changes with every change of the table: an exec's snapshot taken
    /// before one is stale.
    rev: u64,
}

/// The table a clone's child names: its parent's own with CLONE_FILES,
/// otherwise a copy.
pub(crate) fn table_for_child<E: TableEntry, const FIRST: i32>(
    parent: &Arc<Mutex<DescriptorTable<E, FIRST>>>,
    share_files: bool,
) -> Arc<Mutex<DescriptorTable<E, FIRST>>> {
    if share_files {
        return parent.clone();
    }
    let copy = parent.lock().clone();
    Arc::new(Mutex::new(copy))
}

impl<E: TableEntry, const FIRST: i32> Clone for DescriptorTable<E, FIRST> {
    fn clone(&self) -> Self {
        // BTreeMap::clone preserves the existing sorted tree.
        let mut entries = self.entries.clone();
        entries.values_mut().for_each(|slot| slot.entry.held());
        Self {
            floor: self.floor,
            bounds: self.bounds,
            next_fd: self.next_fd,
            entries,
            rev: self.rev,
        }
    }
}

impl<E: TableEntry, const FIRST: i32> Drop for DescriptorTable<E, FIRST> {
    fn drop(&mut self) {
        // Every entry is released before the union of its threads is woken.
        let mut threads = Vec::new();
        for slot in self.entries.values() {
            threads.extend(slot.entry.released());
        }
        E::wake(threads);
    }
}

impl<E: TableEntry, const FIRST: i32> DescriptorTable<E, FIRST> {
    pub(crate) fn new() -> Self {
        Self {
            floor: FIRST,
            bounds: None,
            next_fd: FIRST,
            entries: BTreeMap::new(),
            rev: 1,
        }
    }

    pub(crate) fn next_number(&self) -> i32 {
        self.next_fd
    }

    pub(crate) fn bounds(&self) -> Option<[i32; 2]> {
        self.bounds
    }

    /// A smaller bound leaves existing publications and the free cursor intact.
    pub(crate) fn set_bounds(&mut self, pair: [i32; 2]) -> Result<(), isize> {
        let [current, maximum] = pair;
        if current < 0 || current > maximum {
            return Err(-abi::errno::EINVAL);
        }
        if self.bounds.is_some_and(|[_, old]| maximum > old) {
            return Err(-abi::errno::EPERM);
        }
        if self.bounds != Some(pair) {
            self.bounds = Some(pair);
            self.mark_changed();
        }
        Ok(())
    }

    pub(crate) fn allows_number(&self, number: i32) -> bool {
        let upper = self.bounds.map_or(i32::MAX, |[current, _]| current);
        (0..upper).contains(&number)
    }

    /// Only release part of the original low-number reservation. Explicit
    /// placements, publications and all object lifetimes are unchanged.
    pub(crate) fn set_floor(&mut self, bound: u64) -> Result<isize, isize> {
        let floor = i32::try_from(bound).map_err(|_| -abi::errno::EINVAL)?;
        if floor > FIRST {
            return Err(-abi::errno::EINVAL);
        }
        self.change_floor(floor);
        Ok(0)
    }

    pub(crate) fn restore_floor(&mut self) {
        self.change_floor(FIRST);
    }

    fn change_floor(&mut self, floor: i32) {
        if floor != self.floor {
            self.floor = floor;
            self.next_fd = self.lowest_free(floor);
            self.mark_changed();
        }
    }

    pub(crate) fn insert_next(&mut self, entry: E) -> Option<DescriptorPublication> {
        let number = self.next_number();
        if !self.allows_number(number) {
            return None;
        }
        let replaced = self.put(number, entry);
        debug_assert!(replaced.is_none());
        Some(self.publication(number).expect("published new descriptor"))
    }

    pub(crate) fn revision(&self) -> u64 {
        self.rev
    }

    pub(crate) fn entries(
        &self,
    ) -> impl DoubleEndedIterator<Item = (&i32, &E)> + ExactSizeIterator {
        self.entries.iter().map(|(fd, slot)| (fd, &slot.entry))
    }

    pub(crate) fn starting_at(&self, fd: i32) -> impl DoubleEndedIterator<Item = (&i32, &E)> {
        self.entries.range(fd..).map(|(fd, slot)| (fd, &slot.entry))
    }

    /// The caller holds the table's owner through image publication and has
    /// already reserved room for the removed holders. Preserve the assigned
    /// numbers if the recorded resource identity no longer matches.
    pub(crate) fn detach_prepared(
        &mut self,
        records: &[(i32, u64)],
        revision: u64,
        out: &mut Vec<E>,
        identity: impl Fn(&E) -> u64,
    ) {
        assert_eq!(self.rev.checked_add(records.len() as u64), Some(revision));
        for &(fd, expected) in records {
            if self
                .get(fd)
                .is_some_and(|entry| identity(entry) == expected)
            {
                assert!(out.len() < out.capacity());
                let entry = self.entries.remove(&fd).expect("prepared descriptor");
                self.note_removed_number(fd);
                out.push(entry.entry);
            }
        }
        self.rev = revision;
    }

    pub(crate) fn mark_changed(&mut self) {
        self.rev = self.rev.wrapping_add(1).max(1);
    }

    pub(crate) fn get(&self, fd: i32) -> Option<&E> {
        self.entries.get(&fd).map(|slot| &slot.entry)
    }

    pub(crate) fn get_mut(&mut self, fd: i32) -> Option<&mut E> {
        self.entries.get_mut(&fd).map(|slot| &mut slot.entry)
    }

    /// The lowest number at or above `floor` no entry holds.
    pub(crate) fn lowest_free(&self, floor: i32) -> i32 {
        let mut fd = floor;
        for (&used, _) in self.entries.range(floor..) {
            if fd != used {
                break;
            }
            fd = fd.saturating_add(1);
        }
        fd
    }

    #[cfg(test)]
    pub(crate) fn seed(&mut self, fd: i32, entry: E) -> Option<E> {
        assert!(self.allows_number(fd));
        self.put(fd, entry)
    }

    /// Install an admitted entry or restore an exact publication on rollback.
    /// The caller finishes any displaced holder after releasing its guards.
    fn put(&mut self, fd: i32, mut entry: E) -> Option<E> {
        entry.held();
        self.mark_changed();
        let old = self.entries.insert(
            fd,
            Slot {
                entry,
                companion: false,
                revision: self.rev,
            },
        );
        if fd == self.next_fd {
            self.next_fd = self.lowest_free(fd.saturating_add(1));
        }
        old.map(|slot| slot.entry)
    }

    /// Published inside the table guard. The native range is disjoint
    /// from all application allocations on an initialized table.
    fn put_companion(&mut self, n: i32, entry: E) {
        debug_assert!(abi::poll_arm::companion_v1(n as u64));
        let old = self.put(n, entry);
        debug_assert!(old.is_none());
        self.entries
            .get_mut(&n)
            .expect("published companion")
            .companion = true;
    }

    /// Hold a read end for an existing native pair. Both the pairing
    /// proof and publication use one locked view of the table. A user
    /// cannot turn an arbitrary descriptor into a private copy.
    pub(crate) fn retain_paired(
        &mut self,
        public: i32,
        peer: i32,
        matched: impl FnOnce(&E, &E) -> bool,
    ) -> Result<i32, isize> {
        use abi::errno::{EBADF, EINVAL, EMFILE};
        use abi::poll_arm::{COMPANION_END_V1, COMPANION_FIRST_V1};
        if self.is_companion(public) || !self.is_companion(peer) {
            return Err(-EBADF);
        }
        let reader = self.get(public).ok_or(-EBADF)?;
        if !matched(reader, self.get(peer).ok_or(-EBADF)?) {
            return Err(-EINVAL);
        }
        let n = self.lowest_free(COMPANION_FIRST_V1);
        if n >= COMPANION_END_V1 {
            return Err(-EMFILE);
        }
        let mut hold = reader.clone();
        hold.set_marked(true);
        self.put_companion(n, hold);
        Ok(n)
    }

    /// A native endpoint can have two companion resources. The caller
    /// receives all three numbers before a single entry becomes visible.
    /// The current and maximum user bounds are unchanged throughout.
    pub(crate) fn install_group(
        &mut self,
        entries: [E; 3],
        copy: impl FnOnce(&[u8; 12]) -> Result<(), ()>,
    ) -> Result<(), isize> {
        self.publish_group(entries, true, copy).map(|_| ())
    }

    /// Take all three snapshots under one guard. A private slot may
    /// travel only with both of its original partners, in order. Public
    /// numbers, even high inherited numbers, stay public.
    pub(crate) fn capture_group(
        &self,
        numbers: [i32; 3],
        linked: impl FnOnce(&E, &E, &E) -> bool,
    ) -> Result<([E; 3], Transfer), isize> {
        let [a, b, c] = numbers.map(|n| self.get(n).ok_or(-abi::errno::EBADF));
        let (a, b, c) = (a?, b?, c?);
        let transfer = match numbers.map(|n| self.is_companion(n)) {
            [false, false, false] => Transfer::Triple,
            [false, true, true] if linked(a, b, c) => Transfer::Native,
            _ => return Err(-abi::errno::EBADF),
        };
        Ok(([a.clone(), b.clone(), c.clone()], transfer))
    }

    /// Both ordinary and native transfers reserve the entire group
    /// before the first insertion. The owner lock covers all three.
    fn publish_group(
        &mut self,
        mut entries: [E; 3],
        native: bool,
        copy: impl FnOnce(&[u8; 12]) -> Result<(), ()>,
    ) -> Result<[DescriptorPublication; 3], isize> {
        use abi::poll_arm::{COMPANION_END_V1, COMPANION_FIRST_V1};
        if native
            && !self
                .bounds
                .is_some_and(|[_, high]| high <= COMPANION_FIRST_V1)
        {
            return Err(-abi::errno::EOPNOTSUPP);
        }
        let public = self.next_number();
        if !self.allows_number(public) {
            return Err(-abi::errno::EMFILE);
        }
        let after = if native {
            COMPANION_FIRST_V1
        } else {
            public.saturating_add(1)
        };
        let peer = self.lowest_free(after);
        let storage = self.lowest_free(peer.saturating_add(1));
        if (native && storage >= COMPANION_END_V1) || (!native && !self.allows_number(storage)) {
            return Err(-abi::errno::EMFILE);
        }
        let numbers = [public, peer, storage];
        let mut bytes = [0; 12];
        for (target, n) in bytes.chunks_exact_mut(4).zip(numbers) {
            target.copy_from_slice(&n.to_le_bytes());
        }
        copy(&bytes).map_err(|_| -abi::errno::EFAULT)?;
        if native {
            let [source, peer, storage] = &mut entries;
            peer.bind_companion(source);
            storage.bind_companion(source);
        }
        for (n, entry) in numbers.into_iter().zip(entries) {
            if !native || n == public {
                let old = self.put(n, entry);
                debug_assert!(old.is_none());
            } else {
                self.put_companion(n, entry);
            }
        }
        Ok(numbers.map(|n| self.publication(n).expect("group under owner lock")))
    }

    /// Publish exactly a prefix of complete units. The caller holds all
    /// old queue references through publication and owns their release.
    /// A wire buffer can end inside a group. Never interpret its leading
    /// part or a later entry as an independent publication.
    pub(crate) fn publish_transfers(
        &mut self,
        entries: Vec<E>,
        groups: bool,
        native_allowed: bool,
        marked: bool,
        mut prepare: impl FnMut(&mut E) -> Transfer,
        mut record: impl FnMut(DescriptorPublication, bool),
    ) {
        let mut entries = entries.into_iter();
        while let Some(mut head) = entries.next() {
            let transfer = prepare(&mut head);
            head.set_marked(marked);
            if transfer == Transfer::Single {
                let Some(single) = self.insert_next(head) else {
                    break;
                };
                record(single, false);
                continue;
            }
            let native = transfer == Transfer::Native;
            if !groups || (native && !native_allowed) {
                break;
            }
            let (Some(mut second), Some(mut third)) = (entries.next(), entries.next()) else {
                break;
            };
            if prepare(&mut second) != Transfer::Single || prepare(&mut third) != Transfer::Single {
                break;
            }
            second.set_marked(marked || native);
            third.set_marked(marked || native);
            let Ok([a, b, c]) = self.publish_group([head, second, third], native, |_| Ok(()))
            else {
                break;
            };
            record(a, true);
            record(b, false);
            record(c, false);
        }
    }

    pub(crate) fn is_companion(&self, fd: i32) -> bool {
        self.entries.get(&fd).is_some_and(|slot| slot.companion)
    }

    /// Deliver both numbers before publishing either descriptor.
    pub(crate) fn install_pair(
        &mut self,
        entries: [E; 2],
        copy: impl FnOnce(&[u8; 8]) -> Result<(), ()>,
    ) -> Result<(i32, i32), isize> {
        let first = self.next_number();
        let second = self.lowest_free(first.saturating_add(1));
        if !self.allows_number(first) || !self.allows_number(second) {
            return Err(-abi::errno::EMFILE);
        }
        let copy_numbers = |[first, second]: [i32; 2]| {
            let mut bytes = [0u8; 8];
            bytes[..4].copy_from_slice(&first.to_le_bytes());
            bytes[4..].copy_from_slice(&second.to_le_bytes());
            copy(&bytes)
        };
        descriptor_retirement::publish_fd_pair([first, second], copy_numbers, || {
            for (number, entry) in [first, second].into_iter().zip(entries) {
                let replaced = self.put(number, entry);
                debug_assert!(replaced.is_none());
            }
        })?;
        Ok((first, second))
    }

    /// The predicate and detachment see exactly the same publication.
    pub(crate) fn take_if(
        &mut self,
        number: i32,
        allowed: impl FnOnce(&E) -> bool,
    ) -> Option<DetachedEntry<E>> {
        self.remove_if(number, allowed).map(DetachedEntry::new)
    }

    /// Place an entry in the first free slot or replace a held entry
    /// that the caller's capability rule authorizes.
    pub(crate) fn place(
        &mut self,
        entry: E,
        replace: Option<i32>,
        permits_replace: impl FnOnce(&E) -> bool,
    ) -> Result<(DescriptorPublication, Option<DetachedEntry<E>>), isize> {
        let Some(number) = replace else {
            let published = self.insert_next(entry).ok_or(-abi::errno::EMFILE)?;
            return Ok((published, None));
        };
        if !self.allows_number(number) || !self.get(number).is_some_and(permits_replace) {
            return Err(-abi::errno::EBADF);
        }
        let old = self.put(number, entry).map(DetachedEntry::new);
        let published = self.publication(number).expect("placed descriptor");
        Ok((published, old))
    }

    /// The entry `fd` held, not yet released.
    pub(crate) fn remove(&mut self, fd: i32) -> Option<E> {
        self.remove_if(fd, |_| true)
    }

    fn remove_if(&mut self, fd: i32, allowed: impl FnOnce(&E) -> bool) -> Option<E> {
        use alloc::collections::btree_map::Entry;
        let Entry::Occupied(slot) = self.entries.entry(fd) else {
            return None;
        };
        if !allowed(&slot.get().entry) {
            return None;
        }
        let entry = slot.remove();
        self.note_removed_number(fd);
        self.mark_changed();
        Some(entry.entry)
    }

    pub(crate) fn publication(&self, number: i32) -> Option<DescriptorPublication> {
        let revision = self.entries.get(&number)?.revision;
        Some(DescriptorPublication { number, revision })
    }

    /// Take back only the publication being rolled back. The table can be
    /// shared while the caller copies its reply, and a peer may reuse a number.
    pub(crate) fn rollback(
        &mut self,
        publication: DescriptorPublication,
        restore: Option<E>,
    ) -> Option<E> {
        let number = publication.number;
        if self.publication(number) != Some(publication) {
            return None;
        }
        // A peer may have lowered the bound since the tentative placement.
        // This exact restoration is not a new allocation.
        match restore {
            Some(entry) => self.put(number, entry),
            None => self.remove(number),
        }
    }

    fn note_removed_number(&mut self, fd: i32) {
        if fd >= self.floor {
            self.next_fd = self.next_fd.min(fd);
        }
    }

    /// A copy of entry `fd` at the lowest free number at or above `floor`
    /// (the table's own floor for `None`), with the exec mark `mark`.
    /// `None`: no entry `fd`, or no number left.
    pub(crate) fn copy_lowest(&mut self, fd: i32, floor: Option<i32>, mark: bool) -> Option<i32> {
        if self.is_companion(fd) {
            return None;
        }
        let source = self.get(fd)?;
        let number = floor.map_or(self.next_fd, |floor| self.lowest_free(floor));
        if !self.allows_number(number) {
            return None;
        }
        let mut entry = source.clone();
        entry.set_marked(mark);
        self.put(number, entry);
        Some(number)
    }

    /// Fail if the source is absent or the destination is outside the bounds.
    pub(crate) fn copy_onto(&mut self, fd: i32, number: i32, mark: bool) -> Result<Option<E>, ()> {
        if !self.allows_number(number) || self.is_companion(fd) {
            return Err(());
        }
        let mut entry = self.get(fd).ok_or(())?.clone();
        entry.set_marked(mark);
        Ok(self.put(number, entry))
    }

    /// Mark every entry from `first` to `last` (none when `last` is
    /// below `first`); returns how many.
    pub(crate) fn mark_range(&mut self, first: i32, last: i32) -> usize {
        if last < first {
            return 0;
        }
        let mut count = 0;
        for entry in self
            .entries
            .range_mut(first..=last)
            .filter(|(_, slot)| !slot.companion)
            .map(|(_, slot)| &mut slot.entry)
        {
            entry.set_marked(true);
            count += 1;
        }
        self.mark_changed();
        count
    }

    /// Remove every entry from `first` to `last` (none when `last` is below
    /// `first`) into `out` (as `wrap` makes it), room for which is reserved
    /// before the first removal. `Err`: no room.
    pub(crate) fn remove_range<T>(
        &mut self,
        first: i32,
        last: i32,
        out: &mut Vec<T>,
        wrap: impl FnMut(E) -> T,
    ) -> Result<(), ()> {
        if last < first {
            return Ok(());
        }
        let range = first..=last;
        out.try_reserve_exact(self.entries.range(range.clone()).count())
            .map_err(|_| ())?;
        out.extend(
            self.entries
                .extract_if(range, |_, slot| !slot.companion)
                .map(|(_, slot)| slot.entry)
                .map(wrap),
        );
        if last >= self.floor {
            self.note_removed_number(first.max(self.floor));
        }
        self.mark_changed();
        Ok(())
    }
}
