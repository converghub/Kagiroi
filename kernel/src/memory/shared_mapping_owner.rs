//! Ownership and accounting for shared memory aliases. A retained owner
//! binds an interval and a permission ceiling to one backing object. The
//! mapping transaction has the page-table authority and supplies the
//! operation that publishes or withdraws the prepared range.
use crate::sync::Mutex;
use alloc::sync::Arc;

/// Byte range that can be lent in one identity-mapped IOMMU command.
/// The caller owns the backing object for the lifetime of the returned range.
pub(crate) fn shared_read_prefix(
    offset: u64,
    bytes: u64,
    file_size: u64,
    page_limit: u64,
    physical_at: impl Fn(usize) -> Option<u64>,
) -> Option<(u64, u64, u64, u64)> {
    const PAGE: u64 = 4096;
    if bytes == 0 || page_limit == 0 || offset.checked_add(bytes)? > file_size {
        return None;
    }
    let first = usize::try_from(offset / PAGE).ok()?;
    let physical = physical_at(first)?;
    if physical % PAGE != 0 {
        return None;
    }
    let inside = offset % PAGE;
    let wanted = inside.checked_add(bytes)?.div_ceil(PAGE).min(page_limit);
    let mut pages = 1;
    while pages < wanted {
        let next = physical.checked_add(pages.checked_mul(PAGE)?)?;
        if physical_at(first.checked_add(usize::try_from(pages).ok()?)?) != Some(next) {
            break;
        }
        pages += 1;
    }
    Some((
        physical / PAGE,
        pages,
        physical.checked_add(inside)?,
        bytes.min(pages.checked_mul(PAGE)? - inside),
    ))
}

pub(crate) fn retain_writable_bytes(current: usize, prot: u32, len: usize) -> Option<usize> {
    if prot & 2 == 0 {
        Some(current)
    } else {
        current.checked_add(len)
    }
}
pub(crate) fn release_writable_bytes(current: usize, prot: u32, len: usize) -> Option<usize> {
    if prot & 2 == 0 {
        Some(current)
    } else {
        current.checked_sub(len)
    }
}

pub(crate) trait SharedMappingAccountingV1 {
    type File: Clone;
    fn retain_mapping(&mut self, prot: u32, len: usize);
    fn release_mapping(&mut self, prot: u32, len: usize);
    fn permits_new_writable_mapping(&self) -> bool;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MappingOwnerPrepareErrorV1 {
    Invalid,
    Allocation,
    PermissionCeiling,
    WriteSealed,
}

/// Counts owned writable-alias obligations, including prepared metadata. A
/// staged clone keeps the object and seal exclusion alive before publication;
/// dropping an aborted preparation reverses only that owned obligation.
pub(crate) struct SharedMappingOwnerV1<T: SharedMappingAccountingV1> {
    pub(crate) start: u64,
    pub(crate) len: usize,
    pub(crate) prot: u32,
    pub(crate) obj: Arc<Mutex<T>>,
    pub(crate) obj_page_off: usize,
    pub(crate) file: Option<T::File>,
    pub(crate) max_prot: u32,
    pub(crate) fault_on_touch: bool,
    /// Lent only to the address space it was mapped into (the client side of
    /// a compatibility connection). A fork child's copy is dropped.
    pub(crate) fork_private: bool,
    _accounted: (),
}

pub(crate) struct PreparedMappingUnmapV1<T: SharedMappingAccountingV1> {
    next: alloc::vec::Vec<SharedMappingOwnerV1<T>>,
    ranges: alloc::vec::Vec<(u64, usize, bool)>,
}

/// Owners taken off their list with the pages they lent. The last release of
/// an object frees its pages: let this go once the address space's writer
/// and the list are released.
pub(crate) struct RetiredMappingsV1<T: SharedMappingAccountingV1> {
    ranges: alloc::vec::Vec<(u64, usize, bool)>,
    _owners: alloc::vec::Vec<SharedMappingOwnerV1<T>>,
}

impl<T: SharedMappingAccountingV1> RetiredMappingsV1<T> {
    /// Visit the parts of `start..start + len` that no retired owner lent,
    /// in address order. The rest is vacant since the retirement: another
    /// core may have lent new pages there, which are not the caller's.
    pub(crate) fn for_each_rest<E>(
        mut self,
        start: u64,
        len: usize,
        mut visit: impl FnMut(u64, usize) -> Result<(), E>,
    ) -> Result<(), E> {
        self.ranges.sort_unstable_by_key(|&(lent, _, _)| lent);
        let end = start.saturating_add(len as u64);
        let mut at = start;
        for &(lent, bytes, _) in &self.ranges {
            if at < lent {
                visit(at, (lent - at) as usize)?;
            }
            at = at.max(lent.saturating_add(bytes as u64));
        }
        if at < end {
            visit(at, (end - at) as usize)?;
        }
        Ok(())
    }
}

impl<T: SharedMappingAccountingV1> SharedMappingOwnerV1<T> {
    /// Whether any owner lends a page of `start..start + len`.
    pub(crate) fn lends_in(source: &[Self], start: u64, len: usize) -> bool {
        let end = start.saturating_add(len as u64);
        source
            .iter()
            .any(|m| start < m.start.saturating_add(m.len as u64) && m.start < end)
    }

    /// Take the owners of `start..start + len` off the list with the pages
    /// they lend: `unmap` runs while the list is held, so an alias another
    /// core lends to the same address space is neither lost from the list
    /// nor unmapped in the place of an old one. The caller holds that address
    /// space's writer. `None`: no owner lends there.
    pub(crate) fn retire<E: From<MappingOwnerPrepareErrorV1>>(
        maps: &Mutex<alloc::vec::Vec<Self>>,
        start: u64,
        len: usize,
        unmap: impl FnOnce(&[(u64, usize, bool)]) -> Result<(), E>,
    ) -> Result<Option<RetiredMappingsV1<T>>, E> {
        let mut owners = maps.lock();
        let Some(PreparedMappingUnmapV1 { next, ranges }) =
            Self::try_prepare_unmap(&owners, start, len)?
        else {
            return Ok(None);
        };
        unmap(&ranges)?;
        let retired = core::mem::replace(&mut *owners, next);
        Ok(Some(RetiredMappingsV1 {
            ranges,
            _owners: retired,
        }))
    }

    pub(crate) fn try_prepare_unmap(
        source: &[Self],
        start: u64,
        len: usize,
    ) -> Result<Option<PreparedMappingUnmapV1<T>>, MappingOwnerPrepareErrorV1> {
        let end = start
            .checked_add(len as u64)
            .ok_or(MappingOwnerPrepareErrorV1::Invalid)?;
        if len == 0 || start % 4096 != 0 || len % 4096 != 0 {
            return Err(MappingOwnerPrepareErrorV1::Invalid);
        }
        if !Self::lends_in(source, start, len) {
            return Ok(None);
        }
        let mut ranges = alloc::vec::Vec::new();
        ranges
            .try_reserve_exact(source.len())
            .map_err(|_| MappingOwnerPrepareErrorV1::Allocation)?;
        let mut next = alloc::vec::Vec::new();
        // A following fixed replacement may append one new owner. Reserve
        // that slot here, before retiring any old page/receipt.
        let capacity = source
            .len()
            .checked_mul(2)
            .and_then(|n| n.checked_add(1))
            .ok_or(MappingOwnerPrepareErrorV1::Allocation)?;
        next.try_reserve_exact(capacity)
            .map_err(|_| MappingOwnerPrepareErrorV1::Allocation)?;
        for m in source {
            let map_end = m
                .start
                .checked_add(m.len as u64)
                .ok_or(MappingOwnerPrepareErrorV1::Invalid)?;
            let lo = start.max(m.start);
            let hi = end.min(map_end);
            if lo >= hi {
                next.push(m.clone());
                continue;
            }
            ranges.push((lo, (hi - lo) as usize, m.fault_on_touch));
            if m.start < lo {
                next.push(m.try_segment(m.start, (lo - m.start) as usize, m.prot)?);
            }
            if hi < map_end {
                next.push(m.try_segment(hi, (map_end - hi) as usize, m.prot)?);
            }
        }
        Ok(Some(PreparedMappingUnmapV1 { next, ranges }))
    }

    /// The object page and the permission ceiling that the owner covering
    /// `va` lends. Ranges are disjoint, so at most one owner answers; an
    /// address in no owner, including one already unmapped, has no page.
    pub(crate) fn shared_page_at(source: &[Self], va: u64) -> Option<(Arc<Mutex<T>>, usize, u32)> {
        let map = source.iter().find(|map| {
            map.fault_on_touch
                && map.start <= va
                && map
                    .start
                    .checked_add(map.len as u64)
                    .is_some_and(|end| va < end)
        })?;
        let index = map
            .obj_page_off
            .checked_add(usize::try_from((va - map.start) / 4096).ok()?)?;
        Some((Arc::clone(&map.obj), index, map.max_prot))
    }

    /// mremap retains an existing alias's write intent. It does not perform
    /// the new-mmap admission that FUTURE_WRITE seals exclude.
    pub(crate) fn retain_for_relocation(
        &self,
        start: u64,
        len: usize,
        obj_page_off: usize,
    ) -> Self {
        let mut next = Self::new(start, len, self.prot, Arc::clone(&self.obj), obj_page_off);
        next.file.clone_from(&self.file);
        next.max_prot = self.max_prot;
        next.fault_on_touch = self.fault_on_touch;
        next.fork_private = self.fork_private;
        next
    }

    pub(crate) fn try_fork_mapset(
        source: &Arc<Mutex<alloc::vec::Vec<Self>>>,
    ) -> Result<Arc<Mutex<alloc::vec::Vec<Self>>>, MappingOwnerPrepareErrorV1> {
        Self::try_fork_mapset_with(source, |maps| {
            Arc::try_new(Mutex::new(maps)).map_err(|_| MappingOwnerPrepareErrorV1::Allocation)
        })
    }

    /// After a fork copy, before the child can run: the child's copies of
    /// fork-private owners are dropped, so they lend no page and keep none of
    /// the parent's pages alive. The range the parent's pages were left to
    /// fault in on first touch faults in the child. A child that needs a
    /// connection gets its own (stage 5b-2).
    pub(crate) fn drop_fork_private(maps: &mut alloc::vec::Vec<Self>) -> usize {
        let before = maps.len();
        maps.retain(|map| !map.fork_private);
        before - maps.len()
    }

    fn try_fork_mapset_with(
        source: &Arc<Mutex<alloc::vec::Vec<Self>>>,
        publish: impl FnOnce(
            alloc::vec::Vec<Self>,
        )
            -> Result<Arc<Mutex<alloc::vec::Vec<Self>>>, MappingOwnerPrepareErrorV1>,
    ) -> Result<Arc<Mutex<alloc::vec::Vec<Self>>>, MappingOwnerPrepareErrorV1> {
        let source = source.lock();
        let mut maps = alloc::vec::Vec::new();
        maps.try_reserve_exact(source.len())
            .map_err(|_| MappingOwnerPrepareErrorV1::Allocation)?;
        maps.extend(source.iter().cloned());
        drop(source);
        // Arc allocation is fallible before effects. Its error drops every
        // prepared owner, while the source mapset and accounting stay intact.
        publish(maps)
    }

    pub(crate) fn new(
        start: u64,
        len: usize,
        prot: u32,
        obj: Arc<Mutex<T>>,
        obj_page_off: usize,
    ) -> Self {
        obj.lock().retain_mapping(prot, len);
        Self {
            start,
            len,
            prot,
            obj,
            obj_page_off,
            file: None,
            max_prot: 7,
            fault_on_touch: false,
            fork_private: false,
            _accounted: (),
        }
    }

    /// New aliases and write promotions admit their intent atomically with
    /// seal exclusion. Retaining an existing owner is deliberately separate.
    pub(crate) fn try_new_alias(
        start: u64,
        len: usize,
        prot: u32,
        obj: Arc<Mutex<T>>,
        obj_page_off: usize,
    ) -> Result<Self, MappingOwnerPrepareErrorV1> {
        {
            let mut object = obj.lock();
            if prot & 2 != 0 && !object.permits_new_writable_mapping() {
                return Err(MappingOwnerPrepareErrorV1::WriteSealed);
            }
            object.retain_mapping(prot, len);
        }
        Ok(Self {
            start,
            len,
            prot,
            obj,
            obj_page_off,
            file: None,
            max_prot: 7,
            fault_on_touch: false,
            fork_private: false,
            _accounted: (),
        })
    }

    fn try_segment(
        &self,
        start: u64,
        len: usize,
        prot: u32,
    ) -> Result<Self, MappingOwnerPrepareErrorV1> {
        if prot & !self.max_prot != 0 {
            return Err(MappingOwnerPrepareErrorV1::PermissionCeiling);
        }
        if start < self.start
            || len == 0
            || start
                .checked_add(len as u64)
                .is_none_or(|end| end > self.start.saturating_add(self.len as u64))
            || (start - self.start) % 4096 != 0
        {
            return Err(MappingOwnerPrepareErrorV1::Invalid);
        }
        let offset = self
            .obj_page_off
            .checked_add(((start - self.start) / 4096) as usize)
            .ok_or(MappingOwnerPrepareErrorV1::Invalid)?;
        {
            let mut object = self.obj.lock();
            if prot & 2 != 0 && self.prot & 2 == 0 && !object.permits_new_writable_mapping() {
                return Err(MappingOwnerPrepareErrorV1::WriteSealed);
            }
            object.retain_mapping(prot, len);
        }
        Ok(Self {
            start,
            len,
            prot,
            obj: Arc::clone(&self.obj),
            obj_page_off: offset,
            file: self.file.clone(),
            max_prot: self.max_prot,
            fault_on_touch: self.fault_on_touch,
            fork_private: self.fork_private,
            _accounted: (),
        })
    }

    pub(crate) fn try_reprotect(
        source: &[Self],
        start: u64,
        len: usize,
        prot: u32,
    ) -> Result<alloc::vec::Vec<Self>, MappingOwnerPrepareErrorV1> {
        let end = start
            .checked_add(len as u64)
            .ok_or(MappingOwnerPrepareErrorV1::Invalid)?;
        let mut next = alloc::vec::Vec::new();
        next.try_reserve_exact(
            source
                .len()
                .checked_mul(3)
                .ok_or(MappingOwnerPrepareErrorV1::Allocation)?,
        )
        .map_err(|_| MappingOwnerPrepareErrorV1::Allocation)?;
        for map in source {
            let map_end = map
                .start
                .checked_add(map.len as u64)
                .ok_or(MappingOwnerPrepareErrorV1::Invalid)?;
            let lo = start.max(map.start);
            let hi = end.min(map_end);
            if lo >= hi {
                next.push(map.clone());
                continue;
            }
            if map.start < lo {
                next.push(map.try_segment(map.start, (lo - map.start) as usize, map.prot)?);
            }
            next.push(map.try_segment(lo, (hi - lo) as usize, prot)?);
            if hi < map_end {
                next.push(map.try_segment(hi, (map_end - hi) as usize, map.prot)?);
            }
        }
        Ok(next)
    }
}

impl<T: SharedMappingAccountingV1> Clone for SharedMappingOwnerV1<T> {
    fn clone(&self) -> Self {
        self.retain_for_relocation(self.start, self.len, self.obj_page_off)
    }
}

impl<T: SharedMappingAccountingV1> Drop for SharedMappingOwnerV1<T> {
    fn drop(&mut self) {
        self.obj.lock().release_mapping(self.prot, self.len);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{vec, vec::Vec};
    use core::sync::atomic::{AtomicUsize, Ordering};

    struct Object {
        writable: usize,
        value: u64,
        permits_write: bool,
        freed: Arc<AtomicUsize>,
    }
    impl SharedMappingAccountingV1 for Object {
        type File = ();
        fn retain_mapping(&mut self, prot: u32, len: usize) {
            self.writable = retain_writable_bytes(self.writable, prot, len).unwrap();
        }
        fn release_mapping(&mut self, prot: u32, len: usize) {
            self.writable = release_writable_bytes(self.writable, prot, len).unwrap();
        }
        fn permits_new_writable_mapping(&self) -> bool {
            self.permits_write
        }
    }
    impl Drop for Object {
        fn drop(&mut self) {
            assert_eq!(self.writable, 0);
            self.freed.fetch_add(1, Ordering::SeqCst);
        }
    }
    #[test]
    fn shared_read_preserves_offset_file_length_and_physical_discontinuities() {
        let pages = [0x4000, 0x5000, 0x9000];
        let span = |offset, bytes, limit| {
            shared_read_prefix(offset, bytes, 8192 + 20, limit, |index| {
                pages.get(index).copied()
            })
        };
        assert_eq!(span(4090, 4122, 16), Some((4, 2, 0x4ffa, 4102)));
        assert_eq!(span(4090, 4122, 1), Some((4, 1, 0x4ffa, 6)));
        assert_eq!(span(8192, 20, 16), Some((9, 1, 0x9000, 20)));
        assert_eq!(span(8192, 21, 16), None);
        assert_eq!(span(u64::MAX, 1, 16), None);
        assert_eq!(span(0, 0, 16), None);
        assert_eq!(span(0, 4, 0), None);
        assert_eq!(shared_read_prefix(0, 1, 4096, 1, |_| None), None);
    }

    fn object() -> (Arc<Mutex<Object>>, Arc<AtomicUsize>) {
        let freed = Arc::new(AtomicUsize::new(0));
        (
            Arc::new(Mutex::new(Object {
                writable: 0,
                value: 7,
                permits_write: true,
                freed: Arc::clone(&freed),
            })),
            freed,
        )
    }

    #[test]
    fn readonly_owners_retain_object_without_writable_seal_obligation() {
        let (obj, freed) = object();
        let map = SharedMappingOwnerV1::new(0x1000, 4096, 1, Arc::clone(&obj), 0);
        let clone = map.clone();
        drop(map);
        drop(obj);
        assert_eq!(clone.obj.lock().writable, 0);
        assert_eq!(freed.load(Ordering::SeqCst), 0);
        drop(clone);
        assert_eq!(freed.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn counter_exhaustion_and_underflow_never_saturate_into_false_accounting() {
        assert_eq!(retain_writable_bytes(usize::MAX, 3, 1), None);
        assert_eq!(release_writable_bytes(0, 3, 1), None);
        assert_eq!(retain_writable_bytes(usize::MAX, 1, 1), Some(usize::MAX));
        assert_eq!(release_writable_bytes(0, 1, 1), Some(0));
    }

    #[test]
    fn future_write_seal_allows_existing_owner_clone_but_rejects_new_alias_and_promotion() {
        let (obj, _) = object();
        let parent = SharedMappingOwnerV1::new(0x1000, 4096, 3, Arc::clone(&obj), 0);
        obj.lock().permits_write = false;
        let retained = parent.clone();
        assert!(SharedMappingOwnerV1::try_new_alias(0x2000, 4096, 3, Arc::clone(&obj), 0).is_err());
        drop(retained);
        assert_eq!(obj.lock().writable, 4096);
        let readonly = SharedMappingOwnerV1::try_reprotect(&[parent], 0x1000, 4096, 1).unwrap();
        assert_eq!(obj.lock().writable, 0);
        assert!(matches!(
            SharedMappingOwnerV1::try_reprotect(&readonly, 0x1000, 4096, 3),
            Err(MappingOwnerPrepareErrorV1::WriteSealed)
        ));
        assert_eq!(obj.lock().writable, 0);
    }

    #[test]
    fn descriptor_ceiling_survives_alias_relocation_and_partial_reprotect() {
        let (object, _) = object();
        let mut parent = SharedMappingOwnerV1::new(0x1000, 8192, 1, Arc::clone(&object), 0);
        parent.max_prot = 5;
        let moved = parent.retain_for_relocation(0x4000, 8192, 0);
        let split = SharedMappingOwnerV1::try_reprotect(&[moved], 0x5000, 4096, 0).unwrap();
        assert!(split.iter().all(|m| m.max_prot == 5));
        assert!(matches!(
            SharedMappingOwnerV1::try_reprotect(&split, 0x5000, 4096, 3),
            Err(MappingOwnerPrepareErrorV1::PermissionCeiling)
        ));
        assert_eq!(object.lock().writable, 0);
    }

    #[test]
    fn fork_arc_allocation_failure_restores_prepared_accounting_and_source_bytes() {
        let (obj, _) = object();
        let source = Arc::new(Mutex::new(vec![SharedMappingOwnerV1::new(
            0x1000,
            4096,
            3,
            Arc::clone(&obj),
            0,
        )]));
        let result = SharedMappingOwnerV1::try_fork_mapset_with(&source, |prepared| {
            assert_eq!(obj.lock().writable, 8192);
            assert_eq!(prepared.len(), 1);
            drop(prepared);
            Err(MappingOwnerPrepareErrorV1::Allocation)
        });
        assert!(matches!(
            result,
            Err(MappingOwnerPrepareErrorV1::Allocation)
        ));
        assert_eq!(obj.lock().writable, 4096);
        let map = source.lock();
        assert_eq!(
            (map[0].start, map[0].len, map[0].prot, map[0].obj_page_off),
            (0x1000, 4096, 3, 0)
        );
    }

    #[test]
    fn existing_writable_mremap_retains_intent_after_future_write_seal() {
        let (obj, _) = object();
        let old = SharedMappingOwnerV1::new(0x1000, 4096, 3, Arc::clone(&obj), 0);
        obj.lock().permits_write = false;
        let relocated = old.retain_for_relocation(0x4000, 8192, 0);
        assert_eq!(
            (relocated.start, relocated.len, relocated.prot),
            (0x4000, 8192, 3)
        );
        assert_eq!(obj.lock().writable, 3 * 4096);
        drop(old);
        assert_eq!(obj.lock().writable, 8192);
        drop(relocated);
        assert_eq!(obj.lock().writable, 0);
    }

    type Mapset = Arc<Mutex<Vec<SharedMappingOwnerV1<Object>>>>;

    #[derive(Debug)]
    enum Refusal {
        Pages,
        Owners,
    }
    impl From<MappingOwnerPrepareErrorV1> for Refusal {
        fn from(_: MappingOwnerPrepareErrorV1) -> Self {
            Self::Owners
        }
    }

    fn retire(
        maps: &Mutex<Vec<SharedMappingOwnerV1<Object>>>,
        start: u64,
        len: usize,
    ) -> RetiredMappingsV1<Object> {
        SharedMappingOwnerV1::retire(maps, start, len, |_| Ok::<(), Refusal>(()))
            .unwrap()
            .unwrap()
    }

    /// The pages and the range they lay in go in one step. A caller that
    /// unmapped the whole range once more took the window another CPU had
    /// opened in it meanwhile: the file server then died on its first word.
    #[test]
    fn a_window_opened_in_a_vacated_range_is_never_asked_for_again() {
        let (obj, _) = object();
        let owner = |start, pages: usize| {
            SharedMappingOwnerV1::new(start, pages * 4096, 3, Arc::clone(&obj), 0)
        };
        let rest = |maps: Vec<SharedMappingOwnerV1<Object>>, start, len| {
            let mut left = Vec::new();
            retire(&Mutex::new(maps), start, len)
                .for_each_rest(start, len, |start, len| {
                    left.push((start, len));
                    Ok::<(), ()>(())
                })
                .unwrap();
            left
        };
        // One window, exactly: nothing is left to unmap a second time.
        assert_eq!(rest(vec![owner(0x10000, 8)], 0x10000, 8 * 4096), vec![]);
        // Owners in any order: only what none of them lent is left.
        assert_eq!(
            rest(
                vec![owner(0x15000, 1), owner(0x12000, 2)],
                0x10000,
                8 * 4096
            ),
            vec![(0x10000, 0x2000), (0x14000, 0x1000), (0x16000, 0x2000)]
        );
        // An owner reaching past the range counts only inside it.
        assert_eq!(
            rest(vec![owner(0xf000, 3)], 0x10000, 4 * 4096),
            vec![(0x12000, 0x2000)]
        );
        assert_eq!(obj.lock().writable, 0);
    }

    /// Another CPU maps a window while this one takes its own down. Its owner
    /// waits for the list instead of being written over with an older copy.
    #[test]
    fn an_owner_added_while_another_window_goes_is_kept() {
        let (obj, _) = object();
        let owner = |start| SharedMappingOwnerV1::new(start, 4096, 3, Arc::clone(&obj), 0);
        let maps = Arc::new(Mutex::new(vec![owner(0x1000), owner(0x2000)]));
        let (unmapping, started) = std::sync::mpsc::channel();
        let other = std::thread::spawn({
            let (maps, added) = (Arc::clone(&maps), owner(0x9000));
            move || {
                started.recv().unwrap();
                maps.lock().push(added);
            }
        });
        let retired = SharedMappingOwnerV1::retire(&maps, 0x1000, 4096, |_| {
            unmapping.send(()).unwrap();
            assert!(maps.try_lock().is_none(), "the list changes with the pages");
            Ok::<(), Refusal>(())
        })
        .unwrap()
        .unwrap();
        other.join().unwrap();
        let mut left: Vec<_> = maps.lock().iter().map(|map| map.start).collect();
        left.sort_unstable();
        assert_eq!(left, vec![0x2000, 0x9000]);
        // The old owners' accounting ends with the caller, not under the lock.
        assert_eq!(obj.lock().writable, 4 * 4096);
        drop(retired);
        assert_eq!(obj.lock().writable, 2 * 4096);
        assert!(!SharedMappingOwnerV1::lends_in(&maps.lock(), 0x1000, 4096));
        assert!(SharedMappingOwnerV1::lends_in(&maps.lock(), 0x8000, 0x2000));
        assert!(
            SharedMappingOwnerV1::retire(&maps, 0x1000, 4096, |_| -> Result<(), Refusal> {
                unreachable!("nothing is lent there")
            })
            .unwrap()
            .is_none()
        );
    }

    fn page_of(maps: &Mapset, va: u64) -> Option<(usize, u32)> {
        SharedMappingOwnerV1::shared_page_at(&maps.lock(), va)
            .map(|(_, index, ceiling)| (index, ceiling))
    }

    #[test]
    fn eager_and_deferred_aliases_keep_their_residency_contract_on_split_fork_and_unmap() {
        let (obj, _) = object();
        let first = 0x40000;
        for deferred in [false, true] {
            let mut mapping = SharedMappingOwnerV1::new(first, 3 * 4096, 3, obj.clone(), 0);
            mapping.fault_on_touch = deferred;
            let other = SharedMappingOwnerV1::new(first + 3 * 4096, 4096, 1, obj.clone(), 0);
            let maps = Arc::new(Mutex::new(vec![mapping, other]));
            let child = SharedMappingOwnerV1::try_fork_mapset(&maps).unwrap();
            assert_eq!(page_of(&child, first).is_some(), deferred);
            let split = SharedMappingOwnerV1::try_reprotect(&child.lock(), first, 4096, 1).unwrap();
            *child.lock() = split;
            SharedMappingOwnerV1::retire(&child, first + 4096, 3 * 4096, |ranges| {
                assert_eq!(
                    ranges,
                    &[
                        (first + 4096, 2 * 4096, deferred),
                        (first + 3 * 4096, 4096, false)
                    ]
                );
                Ok::<(), Refusal>(())
            })
            .unwrap()
            .unwrap();
            assert_eq!(page_of(&child, first).is_some(), deferred);
            assert!(page_of(&child, first + 4096).is_none());
        }
    }

    #[test]
    fn two_processes_and_a_fork_child_resolve_one_address_to_the_same_object_page() {
        let (obj, freed) = object();
        // Two processes map the same object at different addresses and offsets.
        let first: Mapset = Arc::new(Mutex::new(vec![SharedMappingOwnerV1::new(
            0x10000,
            4 * 4096,
            3,
            Arc::clone(&obj),
            0,
        )]));
        let mut readonly = SharedMappingOwnerV1::new(0x90000, 2 * 4096, 1, Arc::clone(&obj), 2);
        first.lock()[0].fault_on_touch = true;
        readonly.fault_on_touch = true;
        readonly.max_prot = 1;
        let second: Mapset = Arc::new(Mutex::new(vec![readonly]));
        let (first_object, first_index, _) =
            SharedMappingOwnerV1::shared_page_at(&first.lock(), 0x10000 + 3 * 4096 + 17).unwrap();
        let (second_object, second_index, ceiling) =
            SharedMappingOwnerV1::shared_page_at(&second.lock(), 0x90000 + 4096).unwrap();
        assert!(Arc::ptr_eq(&first_object, &second_object) && Arc::ptr_eq(&first_object, &obj));
        assert_eq!((first_index, second_index, ceiling), (3, 3, 1));
        drop((first_object, second_object));
        // Outside every owner, including the page just past its end, nothing is lent.
        assert_eq!(page_of(&first, 0xffff), None);
        assert_eq!(page_of(&first, 0x10000 + 4 * 4096), None);
        assert_eq!(page_of(&first, u64::MAX), None);
        assert_eq!(page_of(&first, 0x10000), Some((0, 7)));

        // A fork child has its own mapset and still names the same object page,
        // also after the parent unmapped and released its owner.
        let child = SharedMappingOwnerV1::try_fork_mapset(&first).unwrap();
        assert!(!Arc::ptr_eq(&child, &first));
        first.lock().clear();
        assert_eq!(page_of(&first, 0x10000 + 4096), None);
        let (child_object, child_index, _) =
            SharedMappingOwnerV1::shared_page_at(&child.lock(), 0x10000 + 4096).unwrap();
        assert!(Arc::ptr_eq(&child_object, &obj));
        assert_eq!(child_index, 1);
        child_object.lock().value = 99;
        assert_eq!(obj.lock().value, 99);
        drop(child_object);
        drop((child, second, obj));
        assert_eq!(freed.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_fork_child_copy_of_a_fork_private_owner_lends_no_page() {
        let (obj, freed) = object();
        let (private_obj, private_freed) = object();
        let mut private =
            SharedMappingOwnerV1::new(0x20000, 2 * 4096, 3, Arc::clone(&private_obj), 0);
        private.fault_on_touch = true;
        private.fork_private = true;
        let mut shared = SharedMappingOwnerV1::new(0x40000, 4096, 3, Arc::clone(&obj), 5);
        shared.fault_on_touch = true;
        let parent: Mapset = Arc::new(Mutex::new(vec![private, shared]));
        // During the copy the child's source still names the page: the fork
        // leaves the parent's resident page to the child's first touch.
        let child = SharedMappingOwnerV1::try_fork_mapset(&parent).unwrap();
        assert_eq!(page_of(&child, 0x20000 + 4096), Some((1, 7)));
        // Before the child runs its private copies are dropped.
        assert_eq!(
            SharedMappingOwnerV1::drop_fork_private(&mut child.lock()),
            1
        );
        assert_eq!(child.lock().len(), 1);
        assert_eq!(page_of(&child, 0x20000), None);
        assert_eq!(page_of(&child, 0x20000 + 4096), None);
        assert_eq!(page_of(&child, 0x40000), Some((5, 7)));
        // The parent keeps its pages; a move of its own owner stays
        // fork-private, and a grandchild's copy has nothing of them.
        assert_eq!(page_of(&parent, 0x20000), Some((0, 7)));
        let moved = parent.lock()[0].retain_for_relocation(0x80000, 4096, 1);
        assert!(moved.fork_private);
        let grandchild = SharedMappingOwnerV1::try_fork_mapset(&child).unwrap();
        assert_eq!(page_of(&grandchild, 0x20000), None);
        // The child kept nothing of the parent's private pages alive: they
        // go with the parent's own owners.
        drop((moved, parent));
        drop(private_obj);
        assert_eq!(private_freed.load(Ordering::SeqCst), 1);
        drop((grandchild, child, obj));
        assert_eq!(freed.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn partial_unmap_reprotect_and_relocation_keep_the_remaining_page_offsets() {
        let (obj, _) = object();
        let maps: Mapset = Arc::new(Mutex::new(vec![SharedMappingOwnerV1::new(
            0x40000,
            8 * 4096,
            3,
            Arc::clone(&obj),
            5,
        )]));
        assert_eq!(page_of(&maps, 0x40000), None);
        maps.lock()[0].fault_on_touch = true;
        // Unmap pages 2..5. The removed range lends nothing; both remainders
        // keep the object offsets they had before.
        SharedMappingOwnerV1::retire(&maps, 0x40000 + 2 * 4096, 3 * 4096, |ranges| {
            assert_eq!(ranges, &[(0x40000 + 2 * 4096, 3 * 4096, true)]);
            Ok::<(), Refusal>(())
        })
        .unwrap()
        .unwrap();
        for page in 0..8u64 {
            let lent = page_of(&maps, 0x40000 + page * 4096);
            if (2..5).contains(&page) {
                assert_eq!(lent, None);
            } else {
                assert_eq!(lent, Some((5 + page as usize, 7)));
            }
        }
        // A failed unmap of the tail publishes nothing.
        assert!(
            SharedMappingOwnerV1::retire(&maps, 0x40000 + 6 * 4096, 2 * 4096, |_| {
                Err(Refusal::Pages)
            })
            .is_err()
        );
        assert_eq!(page_of(&maps, 0x40000 + 7 * 4096), Some((12, 7)));
        // Changing the protection of one page splits the owner, not the pages.
        let next =
            SharedMappingOwnerV1::try_reprotect(&maps.lock(), 0x40000 + 6 * 4096, 4096, 1).unwrap();
        *maps.lock() = next;
        for page in 5..8u64 {
            assert_eq!(
                page_of(&maps, 0x40000 + page * 4096),
                Some((5 + page as usize, 7))
            );
        }
        // mremap publishes the moved alias at its new address with the same pages.
        let moved = maps.lock()[0].retain_for_relocation(0x200000, 2 * 4096, 5);
        maps.lock().push(moved);
        assert_eq!(page_of(&maps, 0x200000 + 4096), Some((6, 7)));
        maps.lock().clear();
        assert_eq!(obj.lock().writable, 0);
    }
}

#[cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    kagiroi_linux_personality_active
))]
pub(crate) fn retain_read_run<T: SharedMappingAccountingV1>(
    maps: &[SharedMappingOwnerV1<T>],
    addr: u64,
    bytes: u64,
) -> Option<crate::iommu::dma::SharedReadRun>
where
    Mutex<T>: crate::iommu::dma::SharedDmaBacking + 'static,
{
    const PROT_READ: u32 = 1;
    let end = addr.checked_add(bytes)?;
    if bytes == 0 {
        return None;
    }
    let mapping = maps.iter().find(|m| {
        m.prot & PROT_READ != 0
            && m.start <= addr
            && m.start
                .checked_add(m.len as u64)
                .is_some_and(|limit| end <= limit)
    })?;
    let offset = (mapping.obj_page_off as u64)
        .checked_mul(super::page_backing::PAGE_BYTES as u64)?
        .checked_add(addr - mapping.start)?;
    crate::iommu::dma::SharedReadRun::retain(mapping.obj.clone(), offset, bytes)
}

#[cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    kagiroi_linux_personality_active
))]
pub(crate) fn covers<T: SharedMappingAccountingV1>(
    maps: &[SharedMappingOwnerV1<T>],
    addr: u64,
    len: u64,
) -> bool {
    if len == 0 {
        return false;
    }
    let Some(end) = addr.checked_add(len) else {
        return false;
    };
    let mut spans: alloc::vec::Vec<(u64, u64)> = maps
        .iter()
        .map(|m| (m.start, m.start.saturating_add(m.len as u64)))
        .filter(|&(start, stop)| start < end && stop > addr)
        .collect();
    spans.sort_unstable();
    let mut cursor = addr;
    for (start, stop) in spans {
        if start > cursor {
            return false;
        }
        cursor = cursor.max(stop);
        if cursor >= end {
            return true;
        }
    }
    false
}
