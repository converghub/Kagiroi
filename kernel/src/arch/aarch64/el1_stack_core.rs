//! Linked, permanently reserved EL1 stack geometry. These addresses are
//! architecture-owned storage, never a user Frame or a dispatch authority.
pub(crate) const CORES: usize = 4;
pub(crate) const SLOT_BYTES: u64 = 0x20_0000;
pub(crate) const NORMAL_OFFSET: u64 = 0x4_0000;
pub(crate) const NORMAL_BYTES: u64 = SLOT_BYTES - NORMAL_OFFSET;
pub(crate) const EMERGENCY_OFFSET: u64 = 0x2_0000;
pub(crate) const EMERGENCY_BYTES: u64 = 0x1_0000;
pub(crate) const REGION_BYTES: u64 = SLOT_BYTES * CORES as u64;
pub(crate) const PAGE_BYTES: u64 = 4096;
pub(crate) const FATAL_TOKEN_MAGIC: u64 = 0x4b47_0000_0000_0000;
const NX_NORMAL_PAGE: u64 = (1 << 54) | (1 << 53) | (3 << 8) | (1 << 10) | 3;

pub(crate) fn fatal_token(core: usize, mpidr: u64) -> Option<u64> {
    if core >= CORES {
        return None;
    }
    let affinity = (mpidr & 0x00ff_ffff) | (((mpidr >> 32) & 0xff) << 24);
    Some(FATAL_TOKEN_MAGIC | (affinity << 8) | core as u64)
}

pub(crate) fn core_from_fatal_token(token: u64, mpidr: u64, mmu_enabled: bool) -> Option<usize> {
    let core = (token & 0xff) as usize;
    (mmu_enabled && fatal_token(core, mpidr) == Some(token)).then_some(core)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Layout {
    start: u64,
    end: u64,
}

impl Layout {
    pub(crate) fn checked(start: u64, end: u64, boot_start: u64, boot_end: u64) -> Option<Self> {
        if start < 0x4000_0000
            || start % SLOT_BYTES != 0
            || start.checked_add(REGION_BYTES)? != end
            || end > 0x8000_0000
            || boot_start != start.checked_add(3 * SLOT_BYTES + NORMAL_OFFSET)?
            || boot_end != end
        {
            return None;
        }
        Some(Self { start, end })
    }

    pub(crate) const fn start(self) -> u64 {
        self.start
    }

    pub(crate) const fn end(self) -> u64 {
        self.end
    }

    pub(crate) fn slot_for_core(core: usize) -> Option<usize> {
        // The BSP owns the last slot, so __boot_stack_end remains the end of
        // ALL reserved storage for the existing loader/physical allocator.
        if core == 0 {
            Some(CORES - 1)
        } else if core < CORES {
            Some(core - 1)
        } else {
            None
        }
    }

    pub(crate) fn normal_bounds(self, core: usize) -> Option<(u64, u64)> {
        let slot = Self::slot_for_core(core)? as u64;
        let bottom = self.start.checked_add(slot * SLOT_BYTES + NORMAL_OFFSET)?;
        Some((bottom, bottom.checked_add(NORMAL_BYTES)?))
    }

    pub(crate) fn emergency_bounds(self, core: usize) -> Option<(u64, u64)> {
        let slot = Self::slot_for_core(core)? as u64;
        let bottom = self
            .start
            .checked_add(slot * SLOT_BYTES + EMERGENCY_OFFSET)?;
        Some((bottom, bottom.checked_add(EMERGENCY_BYTES)?))
    }

    pub(crate) fn overlaps(self, start: u64, len: u64) -> bool {
        // Overflow is never authority to remap permanent architecture storage.
        start
            .checked_add(len)
            .is_none_or(|end| start < self.end && self.start < end)
    }

    pub(crate) fn slot_for_block(self, physical: u64) -> Option<usize> {
        if physical < self.start || physical >= self.end || physical % SLOT_BYTES != 0 {
            return None;
        }
        Some(((physical - self.start) / SLOT_BYTES) as usize)
    }

    pub(crate) fn page_descriptor(self, slot: usize, page: usize) -> Option<u64> {
        if slot >= CORES || page >= 512 {
            return None;
        }
        let offset = page as u64 * PAGE_BYTES;
        let writable = (EMERGENCY_OFFSET..EMERGENCY_OFFSET + EMERGENCY_BYTES).contains(&offset)
            || (NORMAL_OFFSET..SLOT_BYTES).contains(&offset);
        Some(if writable {
            self.start + slot as u64 * SLOT_BYTES + offset | NX_NORMAL_PAGE
        } else {
            0
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout() -> Layout {
        Layout::checked(0x6000_0000, 0x6080_0000, 0x6064_0000, 0x6080_0000).unwrap()
    }

    #[test]
    fn all_cores_have_bsp_capacity_and_separate_guarded_emergency_storage() {
        let layout = layout();
        assert_eq!((layout.start(), layout.end()), (0x6000_0000, 0x6080_0000));
        for core in 0..CORES {
            let (bottom, top) = layout.normal_bounds(core).unwrap();
            let (emergency_bottom, emergency_top) = layout.emergency_bounds(core).unwrap();
            assert_eq!(top - bottom, 1792 * 1024);
            assert_eq!(emergency_top - emergency_bottom, 64 * 1024);
            assert!(emergency_bottom > layout.start());
            assert!(emergency_top < bottom);
            let slot = Layout::slot_for_core(core).unwrap();
            assert_eq!(layout.slot_for_block(bottom - NORMAL_OFFSET), Some(slot));
            for page in 0..512 {
                let descriptor = layout.page_descriptor(slot, page).unwrap();
                let physical = bottom - NORMAL_OFFSET + page as u64 * PAGE_BYTES;
                let mapped = (bottom..top).contains(&physical)
                    || (emergency_bottom..emergency_top).contains(&physical);
                assert_eq!(descriptor != 0, mapped);
                if mapped {
                    assert_eq!(descriptor & NX_NORMAL_PAGE, NX_NORMAL_PAGE);
                    assert_eq!(descriptor & (3 << 6), 0); // EL1 RW, no EL0.
                    assert_eq!(descriptor & 0x0000_ffff_ffff_f000, physical);
                }
            }
            for guard in [
                emergency_bottom - PAGE_BYTES,
                emergency_top,
                bottom - PAGE_BYTES,
            ] {
                let page = ((guard - (bottom - NORMAL_OFFSET)) / PAGE_BYTES) as usize;
                assert_eq!(layout.page_descriptor(slot, page), Some(0));
            }
        }
    }

    #[test]
    fn malformed_linker_geometry_core_alias_and_reserved_remap_fail_closed() {
        let layout = layout();
        for args in [
            (0, 0x80_0000, 0x70_0000, 0x80_0000),
            (0x6000_1000, 0x6080_1000, 0x6070_1000, 0x6080_1000),
            (0x6000_0000, 0x6070_0000, 0x6060_0000, 0x6070_0000),
            (0x6000_0000, 0x6080_0000, 0x6060_0000, 0x6080_0000),
            (0x6000_0000, 0x6080_0000, 0x6070_0000, 0x6020_0000),
            (0x7fa0_0000, 0x8020_0000, 0x8010_0000, 0x8020_0000),
            (u64::MAX - REGION_BYTES + 1, 0, 0, 0),
        ] {
            assert!(Layout::checked(args.0, args.1, args.2, args.3).is_none());
        }
        assert_eq!(Layout::slot_for_core(CORES), None);
        assert_eq!(layout.normal_bounds(usize::MAX), None);
        assert_eq!(layout.emergency_bounds(CORES), None);
        assert_eq!(layout.page_descriptor(CORES, 0), None);
        assert_eq!(layout.page_descriptor(0, 512), None);
        assert!(!layout.overlaps(0x5fe0_0000, SLOT_BYTES));
        assert!(!layout.overlaps(layout.end(), PAGE_BYTES));
        assert!(layout.overlaps(layout.start() - PAGE_BYTES, 2 * PAGE_BYTES));
        assert!(layout.overlaps(layout.end() - PAGE_BYTES, 2 * PAGE_BYTES));
        assert!(layout.overlaps(u64::MAX, PAGE_BYTES));
        assert_eq!(layout.slot_for_block(layout.start() + PAGE_BYTES), None);
    }

    #[test]
    fn fatal_core_binding_keeps_all_four_affinities_and_never_aliases_unknown_core() {
        for core in 0..CORES {
            let mpidr = 0x7a_8003_0201;
            let token = fatal_token(core, mpidr).unwrap();
            assert_eq!(core_from_fatal_token(token, mpidr, true), Some(core));
            for changed in [
                mpidr ^ 1,
                mpidr ^ (1 << 8),
                mpidr ^ (1 << 16),
                mpidr ^ (1 << 32),
            ] {
                assert_eq!(core_from_fatal_token(token, changed, true), None);
            }
            assert_eq!(core_from_fatal_token(token, mpidr, false), None);
            assert_eq!(core_from_fatal_token(token ^ (1 << 40), mpidr, true), None);
            assert_eq!(core_from_fatal_token(token ^ (1 << 48), mpidr, true), None);
        }
        assert_eq!(fatal_token(CORES, 0), None);
        for token in [0, CORES as u64, FATAL_TOKEN_MAGIC | CORES as u64, u64::MAX] {
            assert_eq!(core_from_fatal_token(token, 0, true), None);
        }
    }

    fn compact(text: &str) -> alloc::string::String {
        text.chars().filter(|ch| !ch.is_whitespace()).collect()
    }

    fn stack_wiring_is_exact(paging: &str, exception: &str, entry: &str) -> bool {
        let paging = compact(paging);
        let exception = compact(exception);
        let entry = compact(entry);
        let Some(install) = paging
            .split("unsafefninstall_el1_stack_guard_tables(")
            .nth(1)
            .and_then(|body| body.split("///Observationproduced").next())
        else {
            return false;
        };
        let Some(fatal) = exception
            .split("\"__kagiroi_el1_fatal_entry_v1:\",")
            .nth(1)
            .and_then(|body| {
                body.split("\"__kagiroi_el1_fatal_unavailable_v1:\",")
                    .next()
            })
        else {
            return false;
        };
        let Some(before_sp) = fatal.split("\"movsp,x10\",").next() else {
            return false;
        };
        let Some(projection) = entry
            .split("fnchecked_el1_stack_layout()")
            .nth(1)
            .and_then(|body| body.split("///Exactlinkedbounds").next())
        else {
            return false;
        };
        install.contains("set_table_kva(low,index,table);set_table_kva(high,index,table);")
            && install.contains(".page_descriptor(slot,page)")
            && paging.contains("super::entry::el1_stack_layout().overlaps(physical_start,byte_len)")
            && paging.contains(
                "ifsuper::entry::el1_stack_layout().overlaps(base,BLOCK_2M){returnfalse;}",
            )
            && entry.contains("assert!(SMP_MAX_CORES==super::el1_stack_core::CORES)")
            && entry.matches("\"ubfxx8,x8,#32,#8\"").count() == 2
            && entry.contains("letend=&__kernel_image_endas*constu8asu64;")
            && projection.contains("\"adrp{start},{region_start}\"")
            && projection.contains("\"add{start},{start},:lo12:{region_start}\"")
            && projection.contains("region_start=sym__el1_stacks_start")
            && projection.contains("region_end=sym__el1_stacks_end")
            && projection.contains("bsp_start=sym__boot_stack_start")
            && projection.contains("bsp_end=sym__boot_stack_end")
            && projection.contains("Layout::checked(start,end,boot_start,boot_end)")
            && !projection.contains("addr_of!")
            && fatal.contains("\"ubfxx11,x11,#32,#8\"")
            && fatal.contains("\"tbzx11,#0,__kagiroi_el1_fatal_unavailable_v1\"")
            && fatal.contains("\"ldaxrx10,[x12]\"")
            && fatal.contains("\"stlxrw11,x10,[x12]\"")
            && fatal.contains("\"movsp,x10\",\"blel1_fatal_stop_v1\"")
            && !before_sp.contains("[sp")
            && !before_sp.contains("\"bl")
            && exception.contains("sync_el1h:movx0,#4;b__kagiroi_el1_fatal_entry_v1")
            && exception.contains("sync_el0_64:bsync_el0_common")
            && exception.contains("\"subsp,sp,#784\"")
            && exception.contains("\"subsp,sp,#816\"")
    }

    #[test]
    fn el1_stack_source_connection_keeps_guards_all_roots_and_pushless_fatal_entry() {
        assert!(stack_wiring_is_exact(
            include_str!("paging.rs"),
            include_str!("exception.rs"),
            include_str!("entry.rs")
        ));
    }
}
