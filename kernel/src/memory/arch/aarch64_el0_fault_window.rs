// Keep the first and last two pages of each 256 KiB interval demand-only.
// Four resident neighbours across a boundary establish locality without
// carrying predictions from a prior address space or an unmapped VMA.
const EL0_FAULT_WINDOW_PAGES: u64 = 64;

fn el0_fault_window_locality_start(va: u64) -> Option<u64> {
    if va % (EL0_FAULT_WINDOW_PAGES * PAGE_SIZE) != 2 * PAGE_SIZE {
        return None;
    }
    va.checked_sub(4 * PAGE_SIZE)
}

fn soft_user_frame_watermark(total: u64) -> u64 {
    (total.saturating_mul(10) / 100).max(256)
}

fn el0_fault_has_headroom(pages: usize, (available, total): (u64, u64)) -> bool {
    total != 0 && available.saturating_sub(pages as u64) > soft_user_frame_watermark(total)
}

#[cfg(test)]
#[test]
fn fault_window_respects_the_existing_soft_reclaim_floor() {
    assert!(!el0_fault_has_headroom(60, (10000, 0)));
    assert!(!el0_fault_has_headroom(60, (59, 4096)));
    assert!(!el0_fault_has_headroom(60, (469, 4096)));
    assert!(el0_fault_has_headroom(60, (470, 4096)));
    assert!(!el0_fault_has_headroom(60, (316, 512)));
    assert!(el0_fault_has_headroom(60, (317, 512)));
}

fn el0_data_translation_fault(lower_el_data_abort: bool, code: u32) -> bool {
    lower_el_data_abort && matches!(code, 4 | 6)
}

/// An EL0 instruction fetch needs an executable VMA. A page mapped again
/// without PROT_EXEC faults on the same instruction forever, so the fetch
/// ends the process instead of returning to it.
fn vma_permits_instruction_fetch(prot: u32, instruction_fetch: bool) -> bool {
    !instruction_fetch || prot & PROT_EXEC != 0
}

#[derive(Clone, Copy)]
enum FileReadDirection {
    Forward,
    Backward,
}

impl FileReadDirection {
    fn at_offset(offset: usize) -> Option<Self> {
        let phase = offset as u64 / PAGE_SIZE % EL0_FAULT_WINDOW_PAGES;
        if phase == 4 {
            Some(Self::Forward)
        } else if phase == EL0_FAULT_WINDOW_PAGES - 5 {
            Some(Self::Backward)
        } else {
            None
        }
    }
}

impl ProcMemRecord {
    fn has_private_fault_anchors(&self, anchors: u64) -> bool {
        use crate::memory::allocator_provenance_core::{AllocationClassV1, AllocatorDomainV1};

        for offset in 0..4 {
            let Some(receipt) = self.page_backing(anchors + offset * PAGE_SIZE) else {
                return false;
            };
            let Some(allocation) = receipt.allocator_identity else {
                return false;
            };
            if receipt.backing_ownership != MappingBackingOwnership::UserPagePoolOwned
                || receipt.resource.is_some()
                || receipt.provenance != PageBackingProvenanceV1::Frame
                || allocation.domain() != AllocatorDomainV1::UserPage4K
                || allocation.class() != AllocationClassV1::UserData
                || allocation.physical_start() != receipt.physical
                || allocation.byte_len() != PAGE_SIZE
            {
                return false;
            }
        }
        true
    }

    /// Return complete initialized pages inside one immutable file mapping
    /// and one read-only VMA. Both boundaries are checked under the writer.
    fn file_read_fault_window(
        &self,
        va: u64,
        direction: FileReadDirection,
    ) -> Option<(Vma, *const u8)> {
        let area = self.find_vma(va)?;
        if area.prot != PROT_READ
            || area.flags & MAP_TYPE_MASK != MAP_PRIVATE
            || area.backing_ownership != MappingBackingOwnership::UserPagePoolOwned
        {
            return None;
        }
        let slot = self
            .file_maps
            .partition_point(|map| map.start <= va)
            .checked_sub(1)?;
        let map = &self.file_maps[slot];
        let valid = map
            .len
            .min(map.valid_len)
            .min(map.file_len.checked_sub(map.file_off)?);
        let lo = area.start.max(map.start);
        let hi = area.end().min(map.start.checked_add(valid as u64)?);
        let after = va.checked_add(PAGE_SIZE)?;
        if va < lo || after > hi || (map.snapshot.is_none() && map.file_addr == 0) {
            return None;
        }
        // Four demand pages remain between consecutive batches in either
        // direction. A sparse reader cannot start a batch using its own last
        // read-ahead page as the only evidence of sequential access.
        let max_bytes = (EL0_FAULT_WINDOW_PAGES - 4) * PAGE_SIZE;
        let (anchors, first, end) = match direction {
            FileReadDirection::Forward => {
                let anchors = va.checked_sub(4 * PAGE_SIZE)?;
                let length = ((hi - va) / PAGE_SIZE * PAGE_SIZE).min(max_bytes);
                (anchors, va, va.checked_add(length)?)
            }
            FileReadDirection::Backward => {
                let length = (after - lo).min(max_bytes);
                (after, after.checked_sub(length)?, after)
            }
        };
        let anchors_end = anchors.checked_add(4 * PAGE_SIZE)?;
        if anchors < lo
            || anchors_end > hi
            || end - first < 2 * PAGE_SIZE
            || self.page_backings.any_overlapping(first, end, |_| true)
            || self.low_blocks.iter().any(|block| {
                block.start < end.max(anchors_end)
                    && block.start.saturating_add(LOW_USER_BLOCK_SIZE) > first.min(anchors)
            })
            || !self.has_private_fault_anchors(anchors)
        {
            return None;
        }
        let length = usize::try_from(end - first).ok()?;
        let offset = map
            .file_off
            .checked_add(usize::try_from(first - map.start).ok()?)?;
        let source = map.source_ptr(offset, length)?;
        Some((
            Vma {
                start: first,
                len: length,
                ..area
            },
            source,
        ))
    }

    fn el0_fault_window_pages(&self, va: u64) -> Option<usize> {
        let anchors = el0_fault_window_locality_start(va)?;
        let area = self.find_vma(va)?;
        if anchors < area.start
            || area.flags & MAP_TYPE_MASK != MAP_PRIVATE
            || area.prot & (PROT_WRITE | PROT_EXEC) != PROT_WRITE
        {
            return None;
        }
        // Each anchor must be an ordinary private 4 KiB frame in this same
        // live VMA. Borrowed resources and lazy file-backed tail pages cannot
        // start a speculative anonymous batch.
        self.validate_private_discard(anchors, va).ok()?;
        if !self.has_private_fault_anchors(anchors) {
            return None;
        }
        let pages = ((area.end() - va) / PAGE_SIZE).min(EL0_FAULT_WINDOW_PAGES - 4);
        (pages >= 2).then_some(pages as usize)
    }
}

#[cfg(test)]
mod el0_fault_window_tests {
    use super::page_metadata_tests::{receipt, record};
    use super::*;
    use crate::memory::allocator_provenance_core::{
        AllocationClassV1, AllocationOriginV1, AllocationProvenanceLedgerV1, AllocatorDomainV1,
    };

    const WINDOW: u64 = EL0_FAULT_WINDOW_PAGES * PAGE_SIZE;
    type Frames = AllocationProvenanceLedgerV1<913>;

    fn private_area(count: usize) -> ProcMemRecord {
        let mut live = record(0);
        live.areas.push(Vma {
            start: MMAP_BASE,
            len: count * WINDOW as usize,
            prot: PROT_WRITE,
            flags: MAP_PRIVATE,
            zero_fill_on_discard: true,
            initial_exec_stack: false,
            backing_ownership: MappingBackingOwnership::UserPagePoolOwned,
        });
        live.reserve_page_backings(count * EL0_FAULT_WINDOW_PAGES as usize)
            .unwrap();
        live
    }

    fn add_frame(live: &mut ProcMemRecord, allocator: &mut Frames, va: u64) {
        let pa = 0x4000_0000 + (va - MMAP_BASE);
        let allocation = allocator
            .issue_fresh(
                pa,
                AllocationClassV1::UserData,
                AllocationOriginV1::FreshExtent,
            )
            .unwrap()
            .identity();
        live.page_backings.push(PageBackingReceipt {
            allocator_identity: Some(allocation),
            resource: None,
            ..receipt(va, pa)
        });
    }

    #[test]
    fn instruction_fetch_needs_an_executable_vma() {
        for prot in 0..8 {
            assert!(vma_permits_instruction_fetch(prot, false));
            assert_eq!(
                vma_permits_instruction_fetch(prot, true),
                prot & PROT_EXEC != 0
            );
        }
    }

    #[test]
    fn only_lower_el_data_translation_faults_can_group_private_pages() {
        for code in 0..32 {
            assert!(!el0_data_translation_fault(false, code));
            assert_eq!(
                el0_data_translation_fault(true, code),
                matches!(code, 4 | 6)
            );
        }
    }

    #[test]
    fn read_window_stays_within_one_file_and_one_read_only_vma() {
        let mut live = private_area(3);
        live.areas[0].prot = PROT_READ;
        let first = MMAP_BASE + WINDOW + 2 * PAGE_SIZE;
        let anchors = first - 4 * PAGE_SIZE;
        let mut allocator = Frames::new(AllocatorDomainV1::UserPage4K);
        let delta = (first - MMAP_BASE) as usize;
        let archive = alloc::vec![0xa1u8; 3 * WINDOW as usize + 19];
        let map = FileLazyMap {
            start: MMAP_BASE,
            len: 3 * WINDOW as usize,
            maximum_prot: None,
            snapshot: None,
            file_addr: archive.as_ptr() as usize,
            file_len: archive.len(),
            file_off: 19,
            valid_len: delta + 3 * PAGE_SIZE as usize + 113,
        };
        live.file_maps.push(map.clone());
        // Sparse touches and missing anchors keep the single demanded page.
        for offset in 0..4 {
            assert!(
                live.file_read_fault_window(first, FileReadDirection::Forward)
                    .is_none()
            );
            add_frame(&mut live, &mut allocator, anchors + offset * PAGE_SIZE);
        }
        let (area, source) = live
            .file_read_fault_window(first, FileReadDirection::Forward)
            .unwrap();
        assert_eq!(area.start, first);
        assert_eq!(area.len, 3 * PAGE_SIZE as usize);
        assert_eq!(source, archive.as_ptr().wrapping_add(delta + 19));
        for prot in [
            0,
            PROT_WRITE,
            PROT_EXEC,
            PROT_READ | PROT_WRITE,
            PROT_READ | PROT_EXEC,
        ] {
            live.areas[0].prot = prot;
            assert!(
                live.file_read_fault_window(first, FileReadDirection::Forward)
                    .is_none()
            );
        }
        live.areas[0].prot = PROT_READ;
        live.file_maps[0].file_len = 19 + delta + 2 * PAGE_SIZE as usize - 1;
        assert!(
            live.file_read_fault_window(first, FileReadDirection::Forward)
                .is_none()
        );
        live.file_maps[0] = FileLazyMap {
            start: first,
            ..map.clone()
        };
        assert!(
            live.file_read_fault_window(first, FileReadDirection::Forward)
                .is_none()
        );
        live.file_maps[0] = map;
        live.areas[0].flags = 1;
        assert!(
            live.file_read_fault_window(first, FileReadDirection::Forward)
                .is_none()
        );
        live.areas[0].flags = MAP_PRIVATE;
        add_frame(&mut live, &mut allocator, first + PAGE_SIZE);
        assert!(
            live.file_read_fault_window(first, FileReadDirection::Forward)
                .is_none()
        );
    }

    #[test]
    fn reverse_file_window_requires_four_following_pages_and_preserves_file_start() {
        let mut live = private_area(3);
        live.areas[0].prot = PROT_READ;
        let start = MMAP_BASE + 2 * PAGE_SIZE;
        let archive = alloc::vec![0xa1u8; 80 * PAGE_SIZE as usize];
        let map = FileLazyMap {
            start,
            len: 70 * PAGE_SIZE as usize,
            maximum_prot: None,
            snapshot: None,
            file_addr: archive.as_ptr() as usize,
            file_len: archive.len(),
            file_off: 3 * PAGE_SIZE as usize,
            valid_len: 70 * PAGE_SIZE as usize,
        };
        live.file_maps.push(map.clone());
        assert!(matches!(
            FileReadDirection::at_offset(4 * PAGE_SIZE as usize),
            Some(FileReadDirection::Forward)
        ));
        assert!(FileReadDirection::at_offset(5 * PAGE_SIZE as usize).is_none());
        for page in (0..1024).step_by(EL0_FAULT_WINDOW_PAGES as usize) {
            assert!(FileReadDirection::at_offset(page * PAGE_SIZE as usize).is_none());
        }
        let va = start + 56 * PAGE_SIZE;
        let offset = map.file_off + (va - start) as usize;
        let backward = FileReadDirection::at_offset(offset).unwrap();
        assert!(matches!(backward, FileReadDirection::Backward));
        let mut allocator = Frames::new(AllocatorDomainV1::UserPage4K);
        for i in 1..=4 {
            assert!(live.file_read_fault_window(va, backward).is_none());
            add_frame(&mut live, &mut allocator, va + i * PAGE_SIZE);
        }
        let (area, source) = live.file_read_fault_window(va, backward).unwrap();
        assert_eq!(area.start, start);
        assert_eq!(area.len, 57 * PAGE_SIZE as usize);
        assert_eq!(source, archive.as_ptr().wrapping_add(map.file_off));
        live.file_maps[0].valid_len = 60 * PAGE_SIZE as usize;
        assert!(live.file_read_fault_window(va, backward).is_none());
        live.file_maps[0] = map;
        add_frame(&mut live, &mut allocator, va - PAGE_SIZE);
        assert!(live.file_read_fault_window(va, backward).is_none());
    }

    #[test]
    fn sparse_repeated_touches_do_not_create_unrequested_frames() {
        fn walk(touches: impl IntoIterator<Item = u64>) -> (usize, usize) {
            let mut live = private_area(8);
            let mut allocator = Frames::new(AllocatorDomainV1::UserPage4K);
            let mut faults = 0;
            let mut resident = 0;
            for index in touches {
                let va = MMAP_BASE + index * PAGE_SIZE;
                if live.page_backing(va).is_some() {
                    continue;
                }
                faults += 1;
                let pages = live.el0_fault_window_pages(va).unwrap_or(1);
                if pages > 1 {
                    live.private_zero_fill_area(va, va + pages as u64 * PAGE_SIZE)
                        .unwrap();
                }
                for at in 0..pages {
                    add_frame(&mut live, &mut allocator, va + at as u64 * PAGE_SIZE);
                }
                resident += pages;
            }
            (faults, resident)
        }
        assert_eq!(walk((0..512).step_by(64)), (8, 8));
        assert_eq!(
            walk((0..8).flat_map(|w| (0..3).map(move |i| 64 * w + i))),
            (24, 24)
        );
        assert_eq!(walk(0..512), (99, 512));
    }

    #[test]
    fn eligibility_requires_private_anchors_and_stops_at_the_current_vma_end() {
        let trigger = MMAP_BASE + WINDOW + 2 * PAGE_SIZE;
        let first = trigger - 4 * PAGE_SIZE;
        let mut live = private_area(3);
        let mut allocator = Frames::new(AllocatorDomainV1::UserPage4K);
        for i in 0..4 {
            assert_eq!(live.el0_fault_window_pages(trigger), None);
            add_frame(&mut live, &mut allocator, first + i * PAGE_SIZE);
        }
        assert_eq!(live.el0_fault_window_pages(trigger), Some(60));
        assert_eq!(live.el0_fault_window_pages(trigger + WINDOW), None);
        for va in [
            trigger - PAGE_SIZE,
            trigger + PAGE_SIZE,
            trigger + 1,
            u64::MAX,
            0,
        ] {
            assert_eq!(live.el0_fault_window_pages(va), None);
        }
        let original = live.areas[0];
        for ineligible in [
            Vma {
                start: first + PAGE_SIZE,
                ..original
            },
            Vma {
                flags: 1,
                ..original
            },
            Vma {
                prot: PROT_WRITE | PROT_EXEC,
                ..original
            },
            Vma {
                prot: 0,
                ..original
            },
            Vma {
                zero_fill_on_discard: false,
                ..original
            },
            Vma {
                backing_ownership: MappingBackingOwnership::ExternalBorrowed,
                ..original
            },
        ] {
            live.areas[0] = ineligible;
            assert_eq!(live.el0_fault_window_pages(trigger), None);
        }
        live.areas[0] = Vma {
            len: (trigger + 3 * PAGE_SIZE - MMAP_BASE) as usize,
            ..original
        };
        assert_eq!(live.el0_fault_window_pages(trigger), Some(3));
        live.areas[0].len = (trigger + PAGE_SIZE - MMAP_BASE) as usize;
        assert_eq!(live.el0_fault_window_pages(trigger), None);
        live.areas[0] = original;
        live.file_maps.push(FileLazyMap {
            start: first,
            len: PAGE_SIZE as usize,
            maximum_prot: None,
            snapshot: None,
            file_addr: 4096,
            file_len: 1,
            file_off: 0,
            valid_len: 1,
        });
        assert_eq!(live.el0_fault_window_pages(trigger), None);
        live.file_maps.clear();
        let old = live.page_backings.take(first).unwrap();
        for bad in [
            PageBackingReceipt {
                resource: receipt(first, old.physical).resource,
                ..old
            },
            PageBackingReceipt {
                allocator_identity: None,
                ..old
            },
            PageBackingReceipt {
                physical: old.physical + 128 * PAGE_SIZE,
                ..old
            },
        ] {
            live.page_backings.push(bad);
            assert_eq!(live.el0_fault_window_pages(trigger), None);
            assert_eq!(live.page_backings.take(first), Some(bad));
        }
    }
}
