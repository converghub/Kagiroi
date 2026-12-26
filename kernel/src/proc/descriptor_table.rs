//! Numbered descriptor custody for one shared process table.
//!
//! Each insertion takes a holder, each removal returns the retained entry,
//! and retirement wakes waiters after its guards. The caller chooses the
//! floor for implicit numbers and encodes results in its own ABI.

use super::descriptor_retirement::{self, RetainedFdOwnerV1};
use crate::sync::Mutex;
use alloc::{collections::BTreeMap, sync::Arc, vec::Vec};

/// What a table asks of an entry.
pub(crate) trait TableEntry: Clone {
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
    revision: u64,
}

pub(crate) struct DescriptorTable<E: TableEntry, const FIRST: i32> {
    /// The first unallocated number at or above the caller's floor.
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
            next_fd: FIRST,
            entries: BTreeMap::new(),
            rev: 1,
        }
    }

    pub(crate) fn next_number(&self) -> i32 {
        self.next_fd
    }

    pub(crate) fn insert_next(&mut self, entry: E) -> Option<DescriptorPublication> {
        let number = self.next_number();
        if number == i32::MAX {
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

    /// Put `entry` at `fd`; the entry the number held is returned, not yet
    /// released (its holder finishes it after every guard).
    pub(crate) fn put(&mut self, fd: i32, mut entry: E) -> Option<E> {
        entry.held();
        self.mark_changed();
        let old = self.entries.insert(
            fd,
            Slot {
                entry,
                revision: self.rev,
            },
        );
        if fd == self.next_fd {
            self.next_fd = self.lowest_free(fd.saturating_add(1));
        }
        old.map(|slot| slot.entry)
    }

    /// Deliver both numbers before publishing either descriptor.
    pub(crate) fn install_pair(
        &mut self,
        entries: [E; 2],
        copy: impl FnOnce(&[u8; 8]) -> Result<(), ()>,
    ) -> Result<(i32, i32), isize> {
        let first = self.next_number();
        let second = self.lowest_free(first.saturating_add(1));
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
        if !self.get(number).is_some_and(permits_replace) {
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
        match restore {
            Some(entry) => self.put(number, entry),
            None => self.remove(number),
        }
    }

    fn note_removed_number(&mut self, fd: i32) {
        if fd >= FIRST {
            self.next_fd = self.next_fd.min(fd);
        }
    }

    /// A copy of entry `fd` at the lowest free number at or above `floor`
    /// (the table's own floor for `None`), with the exec mark `mark`.
    /// `None`: no entry `fd`, or no number left.
    pub(crate) fn copy_lowest(&mut self, fd: i32, floor: Option<i32>, mark: bool) -> Option<i32> {
        let mut entry = self.get(fd)?.clone();
        entry.set_marked(mark);
        let number = floor.map_or(self.next_fd, |floor| self.lowest_free(floor.max(0)));
        if number == i32::MAX {
            return None;
        }
        self.put(number, entry);
        Some(number)
    }

    /// A copy of entry `fd` onto `number`; `Err`: no entry `fd`.
    pub(crate) fn copy_onto(&mut self, fd: i32, number: i32, mark: bool) -> Result<Option<E>, ()> {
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
                .extract_if(range, |_, _| true)
                .map(|(_, slot)| slot.entry)
                .map(wrap),
        );
        if last >= FIRST {
            self.note_removed_number(first.max(FIRST));
        }
        self.mark_changed();
        Ok(())
    }
}
