// Canonical, allocation-fallible page metadata. No mapping authority lives here.
// Dense receipts preserve teardown iteration; two arena AVL trees own all keys.
use crate::memory::page_resource_publication::MappingDependencyRegistryV1 as PageMetadataRows;

const PAGE_INDEX_NONE: usize = usize::MAX;

#[derive(Clone, Copy)]
struct PageIndexNode {
    key: u64,
    value: usize,
    left: usize,
    right: usize,
    parent: usize,
    height: u8,
}

struct PageKeyIndex {
    nodes: PageMetadataRows<PageIndexNode>,
    root: usize,
    first: usize,
    last: usize,
    free_head: usize,
    free_count: usize,
}

impl PageKeyIndex {
    fn new() -> Self {
        Self {
            nodes: PageMetadataRows::new(),
            root: PAGE_INDEX_NONE,
            first: PAGE_INDEX_NONE,
            last: PAGE_INDEX_NONE,
            free_head: PAGE_INDEX_NONE,
            free_count: 0,
        }
    }

    fn available(&self) -> usize {
        self.free_count
            .checked_add(self.nodes.capacity() - self.nodes.len())
            .expect("page index capacity overflow")
    }

    fn try_reserve(&mut self, additional: usize) -> Result<(), Errno> {
        let append = additional.saturating_sub(self.free_count);
        self.nodes.reserve_slots(append).map_err(|_| ENOMEM)
    }

    fn try_clone(&self) -> Result<Self, Errno> {
        fn copy_live(
            source: &PageKeyIndex,
            at: usize,
            parent: usize,
            nodes: &mut PageMetadataRows<PageIndexNode>,
        ) -> usize {
            if at == PAGE_INDEX_NONE {
                return PAGE_INDEX_NONE;
            }
            let old = source.nodes[at];
            assert_ne!(old.height, 0, "free node in live page index");
            assert!(
                nodes.len() < nodes.capacity(),
                "page index live count mismatch"
            );
            let next = nodes.len();
            nodes.push_reserved(PageIndexNode {
                parent,
                left: PAGE_INDEX_NONE,
                right: PAGE_INDEX_NONE,
                ..old
            });
            let left = copy_live(source, old.left, next, nodes);
            let right = copy_live(source, old.right, next, nodes);
            nodes[next].left = left;
            nodes[next].right = right;
            next
        }
        let live = self
            .nodes
            .len()
            .checked_sub(self.free_count)
            .expect("page index free count mismatch");
        let mut nodes = PageMetadataRows::new();
        nodes.reserve_slots(live).map_err(|_| ENOMEM)?;
        let root = copy_live(self, self.root, PAGE_INDEX_NONE, &mut nodes);
        assert_eq!(nodes.len(), live, "page index live count mismatch");
        let mut copy = Self {
            nodes,
            root,
            first: PAGE_INDEX_NONE,
            last: PAGE_INDEX_NONE,
            free_head: PAGE_INDEX_NONE,
            free_count: 0,
        };
        copy.refresh_extrema();
        Ok(copy)
    }

    fn find(&self, key: u64) -> usize {
        if self.root == PAGE_INDEX_NONE {
            return PAGE_INDEX_NONE;
        }
        if key >= self.nodes[self.last].key {
            return if key == self.nodes[self.last].key {
                self.last
            } else {
                PAGE_INDEX_NONE
            };
        }
        if key <= self.nodes[self.first].key {
            return if key == self.nodes[self.first].key {
                self.first
            } else {
                PAGE_INDEX_NONE
            };
        }
        let mut at = self.root;
        while at != PAGE_INDEX_NONE {
            let node = &self.nodes[at];
            at = match key.cmp(&node.key) {
                core::cmp::Ordering::Less => node.left,
                core::cmp::Ordering::Greater => node.right,
                core::cmp::Ordering::Equal => return at,
            };
        }
        PAGE_INDEX_NONE
    }

    fn get(&self, key: u64) -> Option<usize> {
        let at = self.find(key);
        (at != PAGE_INDEX_NONE).then(|| self.nodes[at].value)
    }

    fn set_existing(&mut self, key: u64, value: usize) {
        let at = self.find(key);
        assert_ne!(at, PAGE_INDEX_NONE, "missing canonical page index key");
        self.nodes[at].value = value;
    }

    fn lower_bound(&self, key: u64) -> usize {
        if self.root == PAGE_INDEX_NONE || key > self.nodes[self.last].key {
            return PAGE_INDEX_NONE;
        }
        if key <= self.nodes[self.first].key {
            return self.first;
        }
        let mut at = self.root;
        let mut found = PAGE_INDEX_NONE;
        while at != PAGE_INDEX_NONE {
            if self.nodes[at].key >= key {
                found = at;
                at = self.nodes[at].left;
            } else {
                at = self.nodes[at].right;
            }
        }
        found
    }

    fn minimum(&self, mut at: usize) -> usize {
        while self.nodes[at].left != PAGE_INDEX_NONE {
            at = self.nodes[at].left;
        }
        at
    }

    fn maximum(&self, mut at: usize) -> usize {
        while self.nodes[at].right != PAGE_INDEX_NONE {
            at = self.nodes[at].right;
        }
        at
    }

    fn refresh_extrema(&mut self) {
        if self.root == PAGE_INDEX_NONE {
            self.first = PAGE_INDEX_NONE;
            self.last = PAGE_INDEX_NONE;
        } else {
            self.first = self.minimum(self.root);
            self.last = self.maximum(self.root);
        }
    }

    fn successor(&self, mut at: usize) -> usize {
        if self.nodes[at].right != PAGE_INDEX_NONE {
            return self.minimum(self.nodes[at].right);
        }
        let mut parent = self.nodes[at].parent;
        while parent != PAGE_INDEX_NONE && self.nodes[parent].right == at {
            at = parent;
            parent = self.nodes[parent].parent;
        }
        parent
    }

    fn height(&self, at: usize) -> i16 {
        if at == PAGE_INDEX_NONE {
            0
        } else {
            i16::from(self.nodes[at].height)
        }
    }

    fn balance(&self, at: usize) -> i16 {
        self.height(self.nodes[at].left) - self.height(self.nodes[at].right)
    }

    fn update_height(&mut self, at: usize) {
        let height = 1 + self
            .height(self.nodes[at].left)
            .max(self.height(self.nodes[at].right));
        self.nodes[at].height = u8::try_from(height).expect("page index height exhausted");
    }

    fn replace_parent_edge(&mut self, old: usize, next: usize) {
        let parent = self.nodes[old].parent;
        if parent == PAGE_INDEX_NONE {
            assert_eq!(self.root, old, "page index root mismatch");
            self.root = next;
        } else if self.nodes[parent].left == old {
            self.nodes[parent].left = next;
        } else {
            assert_eq!(self.nodes[parent].right, old, "page index parent mismatch");
            self.nodes[parent].right = next;
        }
        if next != PAGE_INDEX_NONE {
            self.nodes[next].parent = parent;
        }
    }

    fn rotate_left(&mut self, old: usize) -> usize {
        let next = self.nodes[old].right;
        assert_ne!(next, PAGE_INDEX_NONE, "page index invalid left rotation");
        let middle = self.nodes[next].left;
        self.replace_parent_edge(old, next);
        self.nodes[next].left = old;
        self.nodes[old].parent = next;
        self.nodes[old].right = middle;
        if middle != PAGE_INDEX_NONE {
            self.nodes[middle].parent = old;
        }
        self.update_height(old);
        self.update_height(next);
        next
    }

    fn rotate_right(&mut self, old: usize) -> usize {
        let next = self.nodes[old].left;
        assert_ne!(next, PAGE_INDEX_NONE, "page index invalid right rotation");
        let middle = self.nodes[next].right;
        self.replace_parent_edge(old, next);
        self.nodes[next].right = old;
        self.nodes[old].parent = next;
        self.nodes[old].left = middle;
        if middle != PAGE_INDEX_NONE {
            self.nodes[middle].parent = old;
        }
        self.update_height(old);
        self.update_height(next);
        next
    }

    fn rebalance(&mut self, mut at: usize) {
        while at != PAGE_INDEX_NONE {
            let previous_height = self.nodes[at].height;
            self.update_height(at);
            let balance = self.balance(at);
            let balanced = if balance > 1 {
                let left = self.nodes[at].left;
                if self.balance(left) < 0 {
                    self.rotate_left(left);
                }
                self.rotate_right(at)
            } else if balance < -1 {
                let right = self.nodes[at].right;
                if self.balance(right) > 0 {
                    self.rotate_right(right);
                }
                self.rotate_left(at)
            } else {
                at
            };
            // A rotation can replace the subtree root. Its parent only needs
            // repair if the height of the whole subtree changed.
            if self.nodes[balanced].height == previous_height {
                break;
            }
            at = self.nodes[balanced].parent;
        }
    }

    // The returned parent is an arena index. Capacity reservations keep all
    // logical indices and tree edges stable.
    fn vacant_parent(&self, key: u64) -> Option<usize> {
        if self.root == PAGE_INDEX_NONE {
            return Some(PAGE_INDEX_NONE);
        }
        if key >= self.nodes[self.last].key {
            return (key > self.nodes[self.last].key).then_some(self.last);
        }
        if key <= self.nodes[self.first].key {
            return (key < self.nodes[self.first].key).then_some(self.first);
        }
        let mut parent = PAGE_INDEX_NONE;
        let mut at = self.root;
        while at != PAGE_INDEX_NONE {
            parent = at;
            let node = &self.nodes[at];
            at = match key.cmp(&node.key) {
                core::cmp::Ordering::Less => node.left,
                core::cmp::Ordering::Greater => node.right,
                core::cmp::Ordering::Equal => return None,
            };
        }
        Some(parent)
    }

    fn insert_reserved(&mut self, key: u64, value: usize) {
        let parent = self
            .vacant_parent(key)
            .expect("duplicate canonical page index key");
        self.insert_at_vacancy(parent, key, value);
    }

    fn insert_at_vacancy(&mut self, parent: usize, key: u64, value: usize) {
        debug_assert_eq!(
            if parent == PAGE_INDEX_NONE {
                self.root
            } else if key < self.nodes[parent].key {
                self.nodes[parent].left
            } else {
                self.nodes[parent].right
            },
            PAGE_INDEX_NONE
        );
        let node = PageIndexNode {
            key,
            value,
            left: PAGE_INDEX_NONE,
            right: PAGE_INDEX_NONE,
            parent,
            height: 1,
        };
        let slot = if self.free_head != PAGE_INDEX_NONE {
            let slot = self.free_head;
            assert_eq!(self.nodes[slot].height, 0, "live page index free slot");
            self.free_head = self.nodes[slot].left;
            self.free_count = self
                .free_count
                .checked_sub(1)
                .expect("page index free count");
            self.nodes[slot] = node;
            slot
        } else {
            assert!(
                self.nodes.len() < self.nodes.capacity(),
                "unreserved page index insertion"
            );
            let slot = self.nodes.len();
            self.nodes.push_reserved(node);
            slot
        };
        if parent == PAGE_INDEX_NONE {
            self.root = slot;
            self.first = slot;
            self.last = slot;
        } else if key < self.nodes[parent].key {
            self.nodes[parent].left = slot;
            if parent == self.first {
                self.first = slot;
            }
        } else {
            self.nodes[parent].right = slot;
            if parent == self.last {
                self.last = slot;
            }
        }
        self.rebalance(parent);
    }

    /// Remove the key held by one live node and return its value.
    fn remove_at(&mut self, mut at: usize) -> usize {
        assert_ne!(self.nodes[at].height, 0, "free page index removal");
        let value = self.nodes[at].value;
        if self.nodes[at].left != PAGE_INDEX_NONE && self.nodes[at].right != PAGE_INDEX_NONE {
            let successor = self.minimum(self.nodes[at].right);
            self.nodes[at].key = self.nodes[successor].key;
            self.nodes[at].value = self.nodes[successor].value;
            at = successor;
        }
        let parent = self.nodes[at].parent;
        let child = if self.nodes[at].left != PAGE_INDEX_NONE {
            self.nodes[at].left
        } else {
            self.nodes[at].right
        };
        self.replace_parent_edge(at, child);
        self.nodes[at].height = 0;
        self.nodes[at].left = self.free_head;
        self.free_head = at;
        self.free_count = self
            .free_count
            .checked_add(1)
            .expect("page index free count exhausted");
        self.rebalance(parent);
        // A two-child deletion moves the successor's key before recycling
        // its node. Refresh an endpoint whenever its actual node was freed.
        if at == self.first {
            self.first = if self.root == PAGE_INDEX_NONE {
                PAGE_INDEX_NONE
            } else {
                self.minimum(self.root)
            };
        }
        if at == self.last {
            self.last = if self.root == PAGE_INDEX_NONE {
                PAGE_INDEX_NONE
            } else {
                self.maximum(self.root)
            };
        }
        value
    }

    // Ordered receipt keys form a balanced tree directly. The median split
    // bounds stack depth by the number of bits in the logical row count.
    // All node storage was reserved by the original, larger inventory.
    fn build_if_increasing(&mut self, count: usize, item: impl Fn(usize) -> (u64, usize)) -> bool {
        if !(0..count)
            .map(|slot| item(slot).0)
            .is_sorted_by(|a, b| a < b)
        {
            return false;
        }
        fn build(
            nodes: &mut PageMetadataRows<PageIndexNode>,
            start: usize,
            end: usize,
            parent: usize,
            item: &impl Fn(usize) -> (u64, usize),
        ) -> usize {
            if start == end {
                return PAGE_INDEX_NONE;
            }
            let count = end - start;
            let middle = start + count / 2;
            let (key, value) = item(middle);
            let at = nodes.len();
            nodes.push_reserved(PageIndexNode {
                key,
                value,
                parent,
                left: PAGE_INDEX_NONE,
                right: PAGE_INDEX_NONE,
                height: count.ilog2() as u8 + 1,
            });
            let left = build(nodes, start, middle, at, item);
            let right = build(nodes, middle + 1, end, at, item);
            nodes[at].left = left;
            nodes[at].right = right;
            at
        }
        self.root = build(&mut self.nodes, 0, count, PAGE_INDEX_NONE, &item);
        self.refresh_extrema();
        true
    }

    fn clear(&mut self) {
        self.nodes.truncate(0);
        self.root = PAGE_INDEX_NONE;
        self.first = PAGE_INDEX_NONE;
        self.last = PAGE_INDEX_NONE;
        self.free_head = PAGE_INDEX_NONE;
        self.free_count = 0;
    }
}

struct PageBackingInventory {
    entries: PageMetadataRows<PageBackingReceipt>,
    by_va: PageKeyIndex,
    by_pa: PageKeyIndex,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Only the unpublished fork builder can hold rows without executable lookup
/// indexes. The child record is independent and stays empty until finish.
struct ForkBackingBuilder(PageBackingInventory);

#[cfg(any(test, kagiroi_linux_personality_active))]
trait ForkBackingStorage {
    fn fork_spare_available(&self) -> bool;
    fn reserve_fork_spare(
        &mut self,
        before: impl FnMut(usize) -> Result<(), Errno>,
    ) -> Result<(), Errno>;
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl ForkBackingStorage for ForkBackingBuilder {
    fn fork_spare_available(&self) -> bool {
        let rows = self.0.len();
        self.0.entries.capacity() > rows
            && self.0.by_va.available() > rows
            && self.0.by_pa.available() > rows
    }

    fn reserve_fork_spare(
        &mut self,
        mut before: impl FnMut(usize) -> Result<(), Errno>,
    ) -> Result<(), Errno> {
        let total = self.0.len().checked_add(1).ok_or(ENOMEM)?;
        before(0)?;
        self.0.entries.reserve_slots(1).map_err(|_| ENOMEM)?;
        before(1)?;
        self.0.by_va.try_reserve(total)?;
        before(2)?;
        self.0.by_pa.try_reserve(total)
    }
}

// The existing reservation-failure fixtures also exercise a populated record.
#[cfg(any(test, kagiroi_linux_personality_active))]
#[cfg(test)]
impl ForkBackingStorage for ProcMemRecord {
    fn fork_spare_available(&self) -> bool {
        self.page_backings.has_reserved(1)
    }
    fn reserve_fork_spare(
        &mut self,
        before: impl FnMut(usize) -> Result<(), Errno>,
    ) -> Result<(), Errno> {
        self.page_backings.try_reserve_with(1, before)
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl ForkBackingBuilder {
    fn new() -> Self {
        Self(PageBackingInventory::new())
    }

    fn finish(mut self) -> Result<PageBackingInventory, u64> {
        let count = self.0.len();
        let entries = &self.0.entries;
        let va_built = self
            .0
            .by_va
            .build_if_increasing(count, |i| (entries[i].va, i));
        if !va_built {
            // Heap, VMA and dormant shared-page walks need not be globally ordered.
            for (slot, receipt) in entries.iter().enumerate() {
                let parent = self.0.by_va.vacant_parent(receipt.va).ok_or(receipt.va)?;
                self.0.by_va.insert_at_vacancy(parent, receipt.va, slot);
            }
        }
        // A free list can hand out frames in descending order. In either
        // direction each unique key maps to exactly one resident row.
        let descending = count > 1 && entries[0].physical > entries[count - 1].physical;
        let pa_built = self.0.by_pa.build_if_increasing(count, |i| {
            (
                entries[if descending { count - 1 - i } else { i }].physical,
                1,
            )
        });
        if !pa_built {
            for slot in 0..count {
                self.0.add_pa_reserved(self.0.entries[slot].physical);
            }
        }
        Ok(self.0)
    }
}

impl PartialEq for PageBackingInventory {
    fn eq(&self, other: &Self) -> bool {
        self.iter().eq(other.iter())
    }
}
impl Eq for PageBackingInventory {}

impl core::fmt::Debug for PageBackingInventory {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl PageBackingInventory {
    fn new() -> Self {
        Self {
            entries: PageMetadataRows::new(),
            by_va: PageKeyIndex::new(),
            by_pa: PageKeyIndex::new(),
        }
    }

    fn len(&self) -> usize {
        self.entries.len()
    }

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn iter(&self) -> impl DoubleEndedIterator<Item = &PageBackingReceipt> + Clone {
        self.entries.iter()
    }


    fn try_reserve(&mut self, additional: usize) -> Result<(), Errno> {
        self.try_reserve_with(additional, |_| Ok(()))
    }

    fn try_reserve_with(
        &mut self,
        additional: usize,
        mut before_buffer: impl FnMut(usize) -> Result<(), Errno>,
    ) -> Result<(), Errno> {
        before_buffer(0)?;
        self.entries.reserve_slots(additional).map_err(|_| ENOMEM)?;
        before_buffer(1)?;
        self.by_va.try_reserve(additional)?;
        before_buffer(2)?;
        self.by_pa.try_reserve(additional)
    }

    fn has_reserved(&self, additional: usize) -> bool {
        self.entries.capacity() - self.entries.len() >= additional
            && self.by_va.available() >= additional
            && self.by_pa.available() >= additional
    }

    /// Keep the resident arenas and reserve only the maximum new keys for a
    /// held replacement batch. Reserve only new chunks, keeping existing
    /// entries and their indexes in place.
    fn reserve_replacement_capacity_with(
        &mut self,
        additional_entries: usize,
        additional_physical: usize,
        mut before_buffer: impl FnMut(usize, usize) -> Result<(), Errno>,
    ) -> Result<(), Errno> {
        let virtual_append = additional_entries.saturating_sub(self.by_va.free_count);
        let physical_append = additional_physical.saturating_sub(self.by_pa.free_count);
        before_buffer(
            0,
            self.entries
                .additional_row_bytes(additional_entries)
                .ok_or(ENOMEM)?,
        )?;
        self.entries
            .reserve_slots(additional_entries)
            .map_err(|_| ENOMEM)?;
        before_buffer(
            1,
            self.by_va
                .nodes
                .additional_row_bytes(virtual_append)
                .ok_or(ENOMEM)?,
        )?;
        self.by_va.try_reserve(additional_entries)?;
        before_buffer(
            2,
            self.by_pa
                .nodes
                .additional_row_bytes(physical_append)
                .ok_or(ENOMEM)?,
        )?;
        self.by_pa.try_reserve(additional_physical)
    }

    fn try_clone(&self) -> Result<Self, Errno> {
        self.try_clone_with(|_| Ok(()))
    }

    fn try_clone_with(
        &self,
        mut before_buffer: impl FnMut(usize) -> Result<(), Errno>,
    ) -> Result<Self, Errno> {
        let mut entries = PageMetadataRows::new();
        before_buffer(0)?;
        entries.reserve_slots(self.len()).map_err(|_| ENOMEM)?;
        for receipt in self.iter().copied() {
            entries.push_reserved(receipt);
        }
        before_buffer(1)?;
        let by_va = self.by_va.try_clone()?;
        before_buffer(2)?;
        let by_pa = self.by_pa.try_clone()?;
        Ok(Self {
            entries,
            by_va,
            by_pa,
        })
    }

    fn get_va(&self, va: u64) -> Option<PageBackingReceipt> {
        self.slot(va).map(|slot| self.entries[slot])
    }

    fn slot(&self, va: u64) -> Option<usize> {
        self.by_va.get(va).map(|slot| {
            assert_eq!(self.entries[slot].va, va, "page inventory VA slot mismatch");
            slot
        })
    }

    fn contains_physical(&self, physical: u64) -> bool {
        self.by_pa.get(physical).is_some()
    }

    fn uniquely_maps_physical(&self, physical: u64) -> bool {
        self.by_pa.get(physical) == Some(1)
    }

    fn has_va_in(&self, start: u64, end: u64) -> bool {
        let at = self.by_va.lower_bound(start);
        at != PAGE_INDEX_NONE && self.by_va.nodes[at].key < end
    }

    /// Resident page starts in ascending virtual-address order, without visiting holes.
    fn resident_pages_in(&self, start: u64, end: u64) -> impl Iterator<Item = &PageBackingReceipt> {
        let mut at = self.by_va.lower_bound(start);
        core::iter::from_fn(move || {
            if at == PAGE_INDEX_NONE {
                return None;
            }
            let node = &self.by_va.nodes[at];
            if node.key >= end {
                return None;
            }
            let page = &self.entries[node.value];
            assert_eq!(page.va, node.key, "page inventory range slot mismatch");
            at = self.by_va.successor(at);
            Some(page)
        })
    }

    /// The VA index contains exactly one slot per resident page. Follow its
    /// ordered successors once and reject gaps or changes in backing ownership.
    fn covers_resident_pages(&self, start: u64, end: u64, owner: MappingBackingOwnership) -> bool {
        if start >= end || start % PAGE_SIZE != 0 || end % PAGE_SIZE != 0 {
            return false;
        }
        let mut node = self.by_va.lower_bound(start);
        for va in (start..end).step_by(PAGE_SIZE as usize) {
            if node == PAGE_INDEX_NONE {
                return false;
            }
            let entry = &self.by_va.nodes[node];
            let receipt = &self.entries[entry.value];
            if entry.key != va || receipt.va != va || receipt.backing_ownership != owner {
                return false;
            }
            node = self.by_va.successor(node);
        }
        true
    }

    /// Visit externally backed pages whose start is within the half-open interval.
    /// The caller sorts the resulting unmap ranges, so either traversal is valid.
    fn visit_external_starts_in(
        &self,
        start: u64,
        end: u64,
        mut visit: impl FnMut(&PageBackingReceipt) -> Result<(), Errno>,
    ) -> Result<(), Errno> {
        if start >= end || self.is_empty() {
            return Ok(());
        }
        // Short unmaps use the VA index. When a span covers many possible
        // pages, a sequential pass avoids expensive tree successor walks.
        let span_pages = (end - start).div_ceil(PAGE_SIZE);
        if span_pages >= (self.len() as u64).div_ceil(8) {
            for page in self.iter() {
                if page.backing_ownership == MappingBackingOwnership::ExternalBorrowed
                    && start <= page.va
                    && page.va < end
                {
                    visit(page)?;
                }
            }
        } else {
            for page in self.resident_pages_in(start, end) {
                if page.backing_ownership == MappingBackingOwnership::ExternalBorrowed {
                    visit(page)?;
                }
            }
        }
        Ok(())
    }

    fn any_overlapping(
        &self,
        start: u64,
        end: u64,
        mut predicate: impl FnMut(PageBackingReceipt) -> bool,
    ) -> bool {
        let mut at = self.by_va.lower_bound(start.saturating_sub(PAGE_SIZE - 1));
        while at != PAGE_INDEX_NONE && self.by_va.nodes[at].key < end {
            let node = &self.by_va.nodes[at];
            let page = self.entries[node.value];
            assert_eq!(page.va, node.key, "page inventory range slot mismatch");
            if page
                .va
                .checked_add(PAGE_SIZE)
                .is_none_or(|page_end| page_end > start)
                && predicate(page)
            {
                return true;
            }
            at = self.by_va.successor(at);
        }
        false
    }

    fn add_pa_reserved(&mut self, physical: u64) {
        if let Some(count) = self.by_pa.get(physical) {
            self.by_pa.set_existing(
                physical,
                count.checked_add(1).expect("page alias count exhausted"),
            );
        } else {
            self.by_pa.insert_reserved(physical, 1);
        }
    }

    fn remove_pa(&mut self, physical: u64) {
        let at = self.by_pa.find(physical);
        assert_ne!(at, PAGE_INDEX_NONE, "missing page inventory PA");
        let count = self.by_pa.nodes[at].value;
        assert_ne!(count, 0, "zero page alias count");
        if count == 1 {
            self.by_pa.remove_at(at);
        } else {
            self.by_pa.nodes[at].value = count - 1;
        }
    }

    fn validate_replace_reserved(
        &self,
        next: PageBackingReceipt,
    ) -> Result<(Option<usize>, Option<PageBackingReceipt>), Errno> {
        let slot = self.slot(next.va);
        let previous = slot.map(|slot| self.entries[slot]);
        if previous.is_none()
            && (self.entries.len() == self.entries.capacity() || self.by_va.available() == 0)
        {
            return Err(ENOMEM);
        }
        if previous.is_none_or(|old| old.physical != next.physical) {
            if let Some(count) = self.by_pa.get(next.physical) {
                count.checked_add(1).ok_or(ENOMEM)?;
            } else if self.by_pa.available() == 0
                && previous.is_none_or(|old| self.by_pa.get(old.physical) != Some(1))
            {
                return Err(ENOMEM);
            }
        }
        Ok((slot, previous))
    }

    // All errors precede metadata mutation. No allocation occurs in publication.
    fn replace_reserved(
        &mut self,
        next: PageBackingReceipt,
    ) -> Result<Option<PageBackingReceipt>, Errno> {
        let (slot, previous) = self.validate_replace_reserved(next)?;
        if let Some(previous) = previous {
            if previous.physical != next.physical {
                self.remove_pa(previous.physical);
                self.add_pa_reserved(next.physical);
            }
            self.entries[slot.expect("checked page slot")] = next;
        } else {
            self.add_pa_reserved(next.physical);
            self.by_va.insert_reserved(next.va, self.entries.len());
            self.entries.push_reserved(next);
        }
        Ok(previous)
    }

    fn insert_reserved(&mut self, next: PageBackingReceipt) -> Result<(), Errno> {
        if self.slot(next.va).is_some() {
            return Err(EBUSY);
        }
        self.replace_reserved(next).map(|_| ())
    }

    fn push(&mut self, next: PageBackingReceipt) {
        self.insert_reserved(next)
            .unwrap_or_else(|_| panic!("unprepared page inventory publication"));
    }

    fn take(&mut self, va: u64) -> Option<PageBackingReceipt> {
        let node = self.by_va.find(va);
        (node != PAGE_INDEX_NONE).then(|| self.take_node(node))
    }

    /// Remove the receipt named by one live VA node. The last dense receipt
    /// fills the vacated slot, so no other receipt changes position.
    fn take_node(&mut self, node: usize) -> PageBackingReceipt {
        let PageIndexNode {
            key: va,
            value: slot,
            ..
        } = self.by_va.nodes[node];
        assert_eq!(self.entries[slot].va, va, "page inventory VA slot mismatch");
        self.by_va.remove_at(node);
        let previous = self.entries.swap_remove(slot);
        self.remove_pa(previous.physical);
        if slot < self.entries.len() {
            self.by_va.set_existing(self.entries[slot].va, slot);
        }
        previous
    }

    // A small range costs in proportion to the pages it removes, not to the
    // pages that stay. A large range compacts the survivors and rebuilds both
    // trees. Both reuse all arena storage; only the large path keeps the
    // survivors' relative order.
    fn remove_range(&mut self, start: u64, end: u64) {
        let mut node = self.by_va.lower_bound(start);
        if node == PAGE_INDEX_NONE || self.by_va.nodes[node].key >= end {
            return;
        }
        if node == self.by_va.minimum(self.by_va.root)
            && self.by_va.lower_bound(end) == PAGE_INDEX_NONE
        {
            self.clear();
            return;
        }

        // For a small range, keep both live trees and every unrelated dense
        // slot. Demand faults append receipts in fault order, so the pages of
        // one address range lie anywhere in the dense rows; compacting them in
        // order would touch every receipt stored after the first one removed.
        let len = self.len();
        let incremental_limit = len / 4;
        let mut removed = 0;
        while node != PAGE_INDEX_NONE
            && self.by_va.nodes[node].key < end
            && removed < incremental_limit
        {
            removed += 1;
            node = self.by_va.successor(node);
        }
        if node == PAGE_INDEX_NONE || self.by_va.nodes[node].key >= end {
            // A removal can move a key to another arena node, so each step
            // looks up the lowest page that remains in the range.
            for _ in 0..removed {
                let node = self.by_va.lower_bound(start);
                assert!(
                    node != PAGE_INDEX_NONE && self.by_va.nodes[node].key < end,
                    "page inventory range count mismatch"
                );
                self.take_node(node);
            }
            return;
        }

        let mut retained = 0;
        for index in 0..len {
            let receipt = self.entries[index];
            if receipt.va < start || receipt.va >= end {
                self.entries[retained] = receipt;
                retained += 1;
            }
        }
        self.entries.truncate(retained);
        self.by_va.clear();
        self.by_pa.clear();
        let entries = &self.entries;
        let va_built = self
            .by_va
            .build_if_increasing(retained, |slot| (entries[slot].va, slot));
        let pa_built = self
            .by_pa
            .build_if_increasing(retained, |slot| (entries[slot].physical, 1));
        if !va_built || !pa_built {
            for slot in 0..retained {
                let receipt = self.entries[slot];
                if !va_built {
                    self.by_va.insert_reserved(receipt.va, slot);
                }
                if !pa_built {
                    self.add_pa_reserved(receipt.physical);
                }
            }
        }
    }

    fn clear(&mut self) {
        self.entries.truncate(0);
        self.by_va.clear();
        self.by_pa.clear();
    }

    #[cfg(test)]
    fn with_capacity(capacity: usize) -> Self {
        let mut inventory = Self::new();
        inventory.try_reserve(capacity).unwrap();
        inventory
    }
}

#[cfg(test)]
mod page_inventory_tests {
    use super::*;
    use alloc::collections::BTreeMap;
    use alloc::vec;

    fn page(key: u64, physical: u64) -> PageBackingReceipt {
        PageBackingReceipt {
            va: key,
            physical,
            backing_ownership: MappingBackingOwnership::ExternalBorrowed,
            resource: None,
            allocator_identity: None,
            provenance: PageBackingProvenanceV1::Frame,
            permission_ceiling: (key % 8) as u32,
        }
    }

    fn index_oracle(index: &PageKeyIndex, expected: &BTreeMap<u64, usize>) {
        assert_eq!(
            (index.first != PAGE_INDEX_NONE).then(|| index.nodes[index.first].key),
            expected.keys().next().copied()
        );
        assert_eq!(
            (index.last != PAGE_INDEX_NONE).then(|| index.nodes[index.last].key),
            expected.keys().next_back().copied()
        );
        fn walk(
            index: &PageKeyIndex,
            at: usize,
            parent: usize,
            lower: Option<u64>,
            upper: Option<u64>,
            seen: &mut [bool],
            observed: &mut BTreeMap<u64, usize>,
        ) -> i16 {
            if at == PAGE_INDEX_NONE {
                return 0;
            }
            assert!(!seen[at], "index cycle or shared child");
            seen[at] = true;
            let node = index.nodes[at];
            assert_eq!(node.parent, parent);
            assert!(node.height > 0);
            assert!(lower.is_none_or(|key| key < node.key));
            assert!(upper.is_none_or(|key| node.key < key));
            assert_eq!(observed.insert(node.key, node.value), None);
            let left = walk(index, node.left, at, lower, Some(node.key), seen, observed);
            let right = walk(index, node.right, at, Some(node.key), upper, seen, observed);
            assert!((left - right).abs() <= 1, "AVL balance key={}", node.key);
            assert_eq!(i16::from(node.height), 1 + left.max(right));
            1 + left.max(right)
        }
        let mut seen = vec![false; index.nodes.len()];
        let mut observed = BTreeMap::new();
        walk(
            index,
            index.root,
            PAGE_INDEX_NONE,
            None,
            None,
            &mut seen,
            &mut observed,
        );
        assert_eq!(&observed, expected);
        let mut at = index.free_head;
        let mut free = 0;
        while at != PAGE_INDEX_NONE {
            assert!(!seen[at], "free cycle or live free slot");
            seen[at] = true;
            assert_eq!(index.nodes[at].height, 0);
            free += 1;
            at = index.nodes[at].left;
        }
        assert_eq!(free, index.free_count);
        assert!(seen.into_iter().all(|value| value));
        for (key, value) in expected {
            assert_eq!(index.get(*key), Some(*value));
        }
    }

    fn oracle(inventory: &PageBackingInventory, expected: &[PageBackingReceipt]) {
        assert!(inventory.iter().eq(expected.iter()));
        let mut va = BTreeMap::new();
        let mut pa = BTreeMap::new();
        for (slot, receipt) in expected.iter().enumerate() {
            assert_eq!(va.insert(receipt.va, slot), None);
            *pa.entry(receipt.physical).or_insert(0) += 1;
            assert_eq!(inventory.get_va(receipt.va), Some(*receipt));
        }
        index_oracle(&inventory.by_va, &va);
        index_oracle(&inventory.by_pa, &pa);
    }

    /// The dense order `remove_range` leaves. A small range removes its pages
    /// in ascending address order and moves the last receipt into each vacated
    /// slot; any other range keeps the survivors in order.
    fn remove_range_model(expected: &mut Vec<PageBackingReceipt>, start: u64, end: u64) {
        let inside = |page: &PageBackingReceipt| start <= page.va && page.va < end;
        let removed = expected.iter().filter(|page| inside(page)).count();
        if removed == expected.len() || removed > expected.len() / 4 {
            expected.retain(|page| !inside(page));
            return;
        }
        for _ in 0..removed {
            let slot = (0..expected.len())
                .filter(|slot| inside(&expected[*slot]))
                .min_by_key(|slot| expected[*slot].va)
                .unwrap();
            expected.swap_remove(slot);
        }
    }

    #[test]
    fn inventory_mixed_operations_match_dense_and_full_key_oracles() {
        let mut inventory = PageBackingInventory::with_capacity(1024);
        let mut expected: Vec<PageBackingReceipt> = Vec::new();
        let mut random = 0x8a34_c901_7e16_5b2du64;
        for step in 0..12000 {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            let key = ((random >> 16) % 512) * PAGE_SIZE;
            let next = page(key, 0x40000000 + ((random >> 32) % 97) * PAGE_SIZE);
            match random % 16 {
                0..=8 => {
                    let old = expected.iter().position(|old| old.va == key).map(|slot| {
                        let old = expected[slot];
                        expected[slot] = next;
                        old
                    });
                    if old.is_none() {
                        expected.push(next);
                    }
                    assert_eq!(inventory.replace_reserved(next).unwrap(), old);
                }
                9..=13 => {
                    let old = expected
                        .iter()
                        .position(|old| old.va == key)
                        .map(|slot| expected.swap_remove(slot));
                    assert_eq!(inventory.take(key), old);
                }
                14 => {
                    let end = key + 4 * PAGE_SIZE;
                    remove_range_model(&mut expected, key, end);
                    inventory.remove_range(key, end);
                }
                _ => {
                    let cloned = inventory.try_clone().unwrap();
                    oracle(&cloned, &expected);
                    if step % 127 == 0 {
                        inventory.clear();
                        expected.clear();
                    }
                }
            }
            oracle(&inventory, &expected);
        }
    }

    #[test]
    fn small_range_across_chunks_keeps_alias_counts_and_fills_from_the_tail() {
        for (first, count) in [(0, 1), (127, 3), (17, 260)] {
            let mut pages = PageBackingInventory::with_capacity(1200);
            let mut expected = Vec::new();
            for i in 0..1200 {
                let receipt = page((1 + i) * PAGE_SIZE, (1 + i % 91) * PAGE_SIZE);
                pages.push(receipt);
                expected.push(receipt);
            }
            // Make the index arena contain a free node before the removal.
            pages.take(1200 * PAGE_SIZE).unwrap();
            expected.pop();
            let (start, end) = ((1 + first) * PAGE_SIZE, (1 + first + count) * PAGE_SIZE);
            pages.remove_range(start, end);
            remove_range_model(&mut expected, start, end);
            assert_eq!(expected.len(), 1199 - count as usize);
            oracle(&pages, &expected);
            let replacement = page((1 + first) * PAGE_SIZE, PAGE_SIZE);
            pages.push(replacement);
            expected.push(replacement);
            oracle(&pages, &expected);
        }
    }

    #[test]
    fn middle_half_preserves_dense_order_alias_counts_and_reserved_storage() {
        const PAGES: usize = 1024;
        for ordered_va in [false, true] {
            for ordered_pa in [false, true] {
                let mut live = PageBackingInventory::with_capacity(PAGES);
                let mut model = Vec::new();
                for slot in 0..PAGES {
                    let key = if ordered_va {
                        slot
                    } else {
                        (slot * 73) % PAGES
                    };
                    let frame = if ordered_pa { slot } else { slot % 43 };
                    let receipt =
                        page((key as u64 + 1) * PAGE_SIZE, (frame as u64 + 1) * PAGE_SIZE);
                    live.push(receipt);
                    model.push(receipt);
                }
                let capacity = (
                    live.entries.capacity(),
                    live.by_va.nodes.capacity(),
                    live.by_pa.nodes.capacity(),
                );
                let start = (PAGES as u64 / 4 + 1) * PAGE_SIZE;
                let end = start + (PAGES as u64 / 2) * PAGE_SIZE;
                live.remove_range(start, end);
                model.retain(|receipt| receipt.va < start || receipt.va >= end);
                oracle(&live, &model);
                let returned = page(start, 17 * PAGE_SIZE);
                live.push(returned);
                model.push(returned);
                oracle(&live, &model);
                live.remove_range(0, u64::MAX);
                oracle(&live, &[]);
                assert_eq!(
                    (
                        live.entries.capacity(),
                        live.by_va.nodes.capacity(),
                        live.by_pa.nodes.capacity()
                    ),
                    capacity
                );
            }
        }
    }

    #[test]
    fn every_reserve_and_clone_failure_leaves_logical_inventory_unchanged() {
        let mut inventory = PageBackingInventory::with_capacity(4);
        let mut expected = Vec::new();
        for key in 0..4 {
            let receipt = page(key * PAGE_SIZE, 0x40000000 + key * PAGE_SIZE);
            inventory.push(receipt);
            expected.push(receipt);
        }
        for buffer in 0..3 {
            assert_eq!(
                inventory.try_reserve_with(1024, |step| if step == buffer {
                    Err(ENOMEM)
                } else {
                    Ok(())
                }),
                Err(ENOMEM)
            );
            oracle(&inventory, &expected);
            assert!(matches!(
                inventory.try_clone_with(|step| if step == buffer { Err(ENOMEM) } else { Ok(()) }),
                Err(ENOMEM)
            ));
            oracle(&inventory, &expected);
        }
        assert_eq!(inventory.try_reserve(usize::MAX), Err(ENOMEM));
        oracle(&inventory, &expected);
    }

    #[test]
    fn private_frame_return_requires_the_only_remaining_virtual_alias() {
        let mut pages = PageBackingInventory::new();
        pages.try_reserve(2).unwrap();
        let first = page(0x1000, 0x8000);
        let alias = page(0x2000, 0x8000);
        pages.insert_reserved(first).unwrap();
        assert!(pages.uniquely_maps_physical(first.physical));
        pages.insert_reserved(alias).unwrap();
        assert!(!pages.uniquely_maps_physical(first.physical));
        assert_eq!(pages.take(first.va), Some(first));
        assert!(pages.uniquely_maps_physical(alias.physical));
        assert_eq!(pages.take(alias.va), Some(alias));
        assert!(!pages.uniquely_maps_physical(alias.physical));
    }

    #[test]
    fn unreserved_duplicate_and_alias_count_exhaustion_fail_before_publication() {
        let mut empty = PageBackingInventory::new();
        assert_eq!(empty.insert_reserved(page(0x1000, 0x40000000)), Err(ENOMEM));
        oracle(&empty, &[]);
        let mut inventory = PageBackingInventory::with_capacity(2);
        let a = page(0x1000, 0x40000000);
        inventory.push(a);
        assert_eq!(
            inventory.insert_reserved(page(a.va, 0x50000000)),
            Err(EBUSY)
        );
        inventory.by_pa.set_existing(a.physical, usize::MAX);
        assert_eq!(
            inventory.insert_reserved(page(0x2000, a.physical)),
            Err(ENOMEM)
        );
        assert!(inventory.iter().eq([&a]));
        inventory.by_pa.set_existing(a.physical, 1);
        oracle(&inventory, &[a]);
        let b = page(a.va, 0x50000000);
        assert_eq!(inventory.replace_reserved(b).unwrap(), Some(a));
        oracle(&inventory, &[b]);
    }

    #[test]
    fn resident_coverage_uses_ordered_exact_pages_and_ownership() {
        let mut inventory = PageBackingInventory::with_capacity(8);
        for va in [0x3000, 0x1000, 0x5000, 0x2000] {
            inventory.push(page(va, va));
        }
        let owner = MappingBackingOwnership::ExternalBorrowed;
        assert!(inventory.covers_resident_pages(0x1000, 0x4000, owner));
        assert!(inventory.covers_resident_pages(0x5000, 0x6000, owner));
        assert!(!inventory.covers_resident_pages(0x1000, 0x6000, owner));
        assert!(!inventory.covers_resident_pages(
            0x1000,
            0x4000,
            MappingBackingOwnership::UserPagePoolOwned
        ));
        assert!(!inventory.covers_resident_pages(0x1001, 0x2000, owner));
        assert!(!inventory.covers_resident_pages(0x1000, 0x1000, owner));
        inventory.take(0x2000).unwrap();
        assert!(!inventory.covers_resident_pages(0x1000, 0x4000, owner));
    }

    #[test]
    fn range_queries_match_scan_for_unaligned_empty_and_overflow_edges() {
        let mut inventory = PageBackingInventory::with_capacity(8);
        for key in [0, 1, 4095, 4096, 8192, u64::MAX - 4095, u64::MAX - 1] {
            inventory.push(page(key, key));
        }
        for start in [
            0,
            1,
            4095,
            4096,
            4097,
            8192,
            12288,
            u64::MAX - 4095,
            u64::MAX,
        ] {
            for len in [0, 1, 4095, 4096, 8192] {
                let Some(end) = start.checked_add(len) else {
                    continue;
                };
                let mut pages: Vec<_> = inventory
                    .iter()
                    .filter(|page| start <= page.va && page.va < end)
                    .collect();
                pages.sort_unstable_by_key(|page| page.va);
                assert_eq!(inventory.has_va_in(start, end), !pages.is_empty());
                assert!(inventory.resident_pages_in(start, end).eq(pages));
                for mask in [0, 1, 2, 4, 7] {
                    let expected = inventory.entries.iter().any(|page| {
                        page.va < end
                            && page
                                .va
                                .checked_add(PAGE_SIZE)
                                .is_none_or(|page_end| page_end > start)
                            && page.permission_ceiling & mask != 0
                    });
                    assert_eq!(
                        inventory
                            .any_overlapping(start, end, |page| page.permission_ceiling & mask
                                != 0),
                        expected
                    );
                }
            }
        }
    }
}
