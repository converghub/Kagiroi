struct MappedRegion {
    ptr: *mut u8,
    len: u32,
    pages: usize,
}

fn map_region(
    caps: &[Capability],
    cap_index: u16,
    cap_index_includes_offset: bool,
    offset: u32,
    length: u32,
    slot: usize,
    label: &str,
) -> Option<MappedRegion> {
    if cap_index == u16::MAX {
        return None;
    }
    let offset_pages = (offset as usize) >> 12;
    let base_idx = cap_index as usize
        + if cap_index_includes_offset {
            0
        } else {
            offset_pages
        };
    if base_idx >= caps.len() {
        return None;
    }
    let offset_in_page = (offset as usize) & 0xFFF;
    let pages_needed = if length == 0 {
        let mut count = 0usize;
        let mut prev_pfn: Option<u32> = None;
        for i in 0..MAX_PCI_REGION_PAGES {
            let idx = base_idx.saturating_add(i);
            if idx >= caps.len() {
                break;
            }
            let cap = caps[idx];
            let res_id = unsafe { core::ptr::read_unaligned(addr_of!(cap.res_id)) };
            let res = ResId(res_id);
            if res.ty() != 0x3 {
                break;
            }
            let pfn = res.payload();
            if let Some(prev) = prev_pfn {
                if pfn != prev.wrapping_add(1) {
                    break;
                }
            }
            prev_pfn = Some(pfn);
            count += 1;
        }
        if count == 0 {
            crate::serial_println!("[VINPUT] map_region {} empty caps", label);
            return None;
        }
        count
    } else {
        let req_len = length as usize;
        let total_bytes = offset_in_page.saturating_add(req_len);
        let pages = total_bytes.div_ceil(4096);
        if pages == 0 {
            return None;
        }
        if pages > MAX_PCI_REGION_PAGES {
            crate::serial_println!(
                "[VINPUT] map_region {} oversize pages={} limit={}",
                label,
                pages,
                MAX_PCI_REGION_PAGES
            );
            return None;
        }
        pages
    };
    let mut mapped_caps: Vec<Capability> = Vec::with_capacity(pages_needed);
    let mut prev_pfn: Option<u32> = None;
    for i in 0..pages_needed {
        let idx = base_idx.saturating_add(i);
        if idx >= caps.len() {
            crate::serial_println!(
                "[VINPUT] map_region {} insufficient caps idx={} need_pages={}",
                label,
                idx,
                pages_needed
            );
            return None;
        }
        let cap = caps[idx];
        let res_id = unsafe { core::ptr::read_unaligned(addr_of!(cap.res_id)) };
        let res = ResId(res_id);
        if res.ty() != 0x3 {
            crate::serial_println!(
                "[VINPUT] map_region {} cap type mismatch res=0x{:08x}",
                label,
                res_id
            );
            return None;
        }
        let pfn = res.payload();
        if let Some(prev) = prev_pfn {
            if pfn != prev.wrapping_add(1) {
                crate::serial_println!(
                    "[VINPUT] map_region {} non-contiguous pfn=0x{:x} prev=0x{:x}",
                    label,
                    pfn,
                    prev
                );
                return None;
            }
        }
        prev_pfn = Some(pfn);
        let Some(rights) = Rights::from_bits(cap.rights) else {
            let res_id = unsafe { core::ptr::read_unaligned(addr_of!(cap.res_id)) };
            let rights_bits = unsafe { core::ptr::read_unaligned(addr_of!(cap.rights)) };
            crate::serial_println!(
                "[VINPUT] map_region {} rights invalid res=0x{:08x} rights=0x{:x}",
                label,
                res_id,
                rights_bits
            );
            return None;
        };
        if !rights.contains(Rights::R | Rights::W | Rights::M) {
            let res_id = unsafe { core::ptr::read_unaligned(addr_of!(cap.res_id)) };
            let rights_bits = unsafe { core::ptr::read_unaligned(addr_of!(cap.rights)) };
            crate::serial_println!(
                "[VINPUT] map_region {} rights missing R/W/M res=0x{:08x} rights=0x{:x}",
                label,
                res_id,
                rights_bits
            );
            return None;
        }
        mapped_caps.push(cap);
    }
    let target_uva = PCI_MMIO_BASE + slot * PCI_MMIO_STRIDE;
    let perm = Perm::R | Perm::W | Perm::UC;
    let rc = crate::syscall::sys_exo_map_caps(
        mapped_caps.as_ptr() as usize,
        mapped_caps.len(),
        target_uva,
        perm,
    );
    if rc != 0 {
        crate::serial_println!(
            "[VINPUT] map_region {} map_caps failed rc={} pages={}",
            label,
            rc,
            mapped_caps.len()
        );
        return None;
    }
    let mapped_bytes = mapped_caps.len().saturating_mul(4096);
    let effective_len = if length == 0 {
        mapped_bytes.saturating_sub(offset_in_page) as u32
    } else {
        length
    };
    Some(MappedRegion {
        ptr: (target_uva + offset_in_page) as *mut u8,
        len: effective_len,
        pages: mapped_caps.len(),
    })
}

fn effective_cfg_length(cfg: &BootVirtioPciConfig, cfgs: &[BootVirtioPciConfig]) -> u32 {
    if cfg.length != 0 {
        return cfg.length;
    }
    let mut next_offset: Option<u32> = None;
    for other in cfgs {
        if other.bar != cfg.bar {
            continue;
        }
        if other.offset <= cfg.offset {
            continue;
        }
        next_offset = Some(match next_offset {
            Some(prev) => prev.min(other.offset),
            None => other.offset,
        });
    }
    if let Some(next) = next_offset {
        return next.saturating_sub(cfg.offset);
    }
    let offset_in_page = cfg.offset & 0x0fff;
    0x1000u32.saturating_sub(offset_in_page)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CapIndexMode {
    Includes,
    Excludes,
    Ambiguous,
}

fn cap_index_mode(cfgs: &[BootVirtioPciConfig], caps: &[Capability]) -> CapIndexMode {
    let mut bars: Vec<u8> = Vec::new();
    for cfg in cfgs {
        if cfg.cap_index == u16::MAX {
            continue;
        }
        if !bars.contains(&cfg.bar) {
            bars.push(cfg.bar);
        }
    }
    let mut mode: Option<CapIndexMode> = None;
    for bar in bars {
        let bar_mode = cap_index_mode_for_bar(cfgs, caps, bar);
        if bar_mode == CapIndexMode::Ambiguous {
            return CapIndexMode::Ambiguous;
        }
        match mode {
            None => mode = Some(bar_mode),
            Some(prev) if prev != bar_mode => return CapIndexMode::Ambiguous,
            _ => {}
        }
    }
    mode.unwrap_or(CapIndexMode::Includes)
}

fn cap_index_mode_for_bar(
    cfgs: &[BootVirtioPciConfig],
    caps: &[Capability],
    bar: u8,
) -> CapIndexMode {
    let mut base_guess: Option<u32> = None;
    let mut nonzero_samples = 0usize;
    let mut first_sample: Option<(u16, u32, u32)> = None;
    for cfg in cfgs {
        if cfg.bar != bar {
            continue;
        }
        if cfg.cap_index == u16::MAX {
            continue;
        }
        let offset_pages = cfg.offset >> 12;
        if offset_pages == 0 {
            continue;
        }
        nonzero_samples = nonzero_samples.saturating_add(1);
        let idx = cfg.cap_index as usize;
        if idx >= caps.len() {
            continue;
        }
        let res_id = unsafe { core::ptr::read_unaligned(addr_of!(caps[idx].res_id)) };
        let res = ResId(res_id);
        if res.ty() != 0x3 {
            continue;
        }
        let pfn = res.payload();
        let guess = pfn.wrapping_sub(offset_pages);
        match base_guess {
            None => {
                base_guess = Some(guess);
                if first_sample.is_none() {
                    first_sample = Some((cfg.cap_index, pfn, offset_pages));
                }
            }
            Some(prev) if prev != guess => return CapIndexMode::Ambiguous,
            _ => {}
        }
    }
    if nonzero_samples == 0 {
        return CapIndexMode::Includes;
    }
    if nonzero_samples >= 2 {
        return if base_guess.is_some() {
            CapIndexMode::Includes
        } else {
            CapIndexMode::Ambiguous
        };
    }
    // Single non-zero offset: verify whether cap_index already includes offset by checking
    // the surrounding pages in the same cap array.
    if let Some((cap_index, pfn, offset_pages)) = first_sample {
        let offset_pages = offset_pages as usize;
        let base_idx = cap_index as usize;
        let mut backward_ok = false;
        let mut forward_ok = false;
        if base_idx >= offset_pages {
            let idx = base_idx - offset_pages;
            if idx < caps.len() {
                let res_id = unsafe { core::ptr::read_unaligned(addr_of!(caps[idx].res_id)) };
                let res = ResId(res_id);
                if res.ty() == 0x3 {
                    let base_pfn = res.payload();
                    backward_ok = base_pfn == pfn.wrapping_sub(offset_pages as u32);
                }
            }
        }
        let idx = base_idx.saturating_add(offset_pages);
        if idx < caps.len() {
            let res_id = unsafe { core::ptr::read_unaligned(addr_of!(caps[idx].res_id)) };
            let res = ResId(res_id);
            if res.ty() == 0x3 {
                let next_pfn = res.payload();
                forward_ok = next_pfn == pfn.wrapping_add(offset_pages as u32);
            }
        }
        if backward_ok {
            // 直前ページが一致する場合は "offset込み" を優先する。
            return CapIndexMode::Includes;
        }
        if forward_ok {
            return CapIndexMode::Excludes;
        }
        // 判定不能な場合は両方試す。
        return CapIndexMode::Ambiguous;
    }
    CapIndexMode::Ambiguous
}

fn device_configs<'a>(
    dev: &BootVirtioDevice,
    all: &'a [BootVirtioPciConfig],
) -> &'a [BootVirtioPciConfig] {
    let base = dev.config_index_base as usize;
    let count = dev.config_count as usize;
    if base >= all.len() {
        return &[];
    }
    let end = core::cmp::min(all.len(), base + count);
    &all[base..end]
}

fn find_contiguous_ram_caps_excluding_fb(
    caps: &[Capability],
    pages: usize,
    fb_base_pfn: u32,
    fb_pages: u32,
    used_ranges: &[(u32, u32)],
    require_dma: bool,
) -> Option<(usize, u32)> {
    if pages == 0 || caps.len() < pages {
        return None;
    }
    let fb_end = fb_base_pfn.wrapping_add(fb_pages);
    for start in (0..=caps.len() - pages).rev() {
        let mut ok = true;
        let mut expected_pfn = 0u32;
        let mut base_pfn = 0u32;
        for offset in 0..pages {
            let cap = caps[start + offset];
            let res = ResId(cap.res_id);
            if res.ty() != 0x0 {
                ok = false;
                break;
            }
            let pfn = res.payload();
            if pfn >= fb_base_pfn && pfn < fb_end {
                ok = false;
                break;
            }
            if range_overlaps(pfn, 1, used_ranges) {
                ok = false;
                break;
            }
            let rights = Rights::from_bits_truncate(cap.rights);
            if !rights.contains(Rights::R) || !rights.contains(Rights::W) {
                ok = false;
                break;
            }
            // IPC queue pages are tagged X; never reuse them for VRING.
            if rights.contains(Rights::X) {
                ok = false;
                break;
            }
            if require_dma && (!rights.contains(Rights::D) || !rights.contains(Rights::M)) {
                ok = false;
                break;
            }
            // When DMA is not required, avoid DMA-tagged pages too.
            if !require_dma && rights.contains(Rights::D) {
                ok = false;
                break;
            }
            if offset == 0 {
                base_pfn = pfn;
                expected_pfn = pfn.wrapping_add(1);
            } else if pfn != expected_pfn {
                ok = false;
                break;
            } else {
                expected_pfn = expected_pfn.wrapping_add(1);
            }
        }
        if ok && !range_overlaps(base_pfn, pages as u32, used_ranges) {
            return Some((start, base_pfn));
        }
    }
    None
}

fn align_up(value: u64, align: u64) -> u64 {
    if align == 0 {
        value
    } else {
        (value + align - 1) & !(align - 1)
    }
}

fn range_overlaps(base_pfn: u32, pages: u32, used_ranges: &[(u32, u32)]) -> bool {
    if pages == 0 {
        return false;
    }
    let end = base_pfn.wrapping_add(pages);
    for &(used_base, used_pages) in used_ranges {
        if used_pages == 0 {
            continue;
        }
        let used_end = used_base.wrapping_add(used_pages);
        if base_pfn < used_end && used_base < end {
            return true;
        }
    }
    false
}

fn vring_avail_len(qsz: u16) -> u64 {
    core::mem::size_of::<VirtqAvail>() as u64
        - core::mem::size_of::<u16>() as u64 * (INPUT_QUEUE_SIZE as u64 - qsz as u64)
}

fn vring_used_len(qsz: u16) -> u64 {
    core::mem::size_of::<VirtqUsed>() as u64
        - core::mem::size_of::<VirtqUsedElem>() as u64 * (INPUT_QUEUE_SIZE as u64 - qsz as u64)
}

fn store_split_64(lo: *mut u32, hi: *mut u32, value: u64) {
    unsafe {
        ptr::write_volatile(lo, value as u32);
        ptr::write_volatile(hi, (value >> 32) as u32);
    }
}

fn log_once_fail(tag: &str) {
    if INIT_FAIL_LOGGED
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok()
    {
        crate::serial_println!("[VINPUT] init failed tag={}", tag);
    }
}

fn log_once_init(tag: &str) {
    if INIT_LOGGED
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok()
    {
        crate::serial_println!("[VINPUT] init {}", tag);
    }
}

fn log_init_details(runtimes: &[InputRuntime]) {
    if INIT_DETAIL_LOGGED
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }
    for rt in runtimes.iter().take(4) {
        let path = if rt.use_mmio_notify { "mmio" } else { "pci" };
        let required = if rt.use_mmio_notify {
            0
        } else {
            pci_notify_byte_offset_v1(rt.notify_off, rt.notify_mult, rt.notify_len)
                .ok()
                .and_then(|offset| offset.checked_add(core::mem::size_of::<u16>()))
                .and_then(|required| u32::try_from(required).ok())
                .unwrap_or(u32::MAX)
        };
        let (dma_res, dma_rights) = if let Some(cap) = rt.dma_cap {
            (
                unsafe { core::ptr::read_unaligned(addr_of!(cap.res_id)) },
                unsafe { core::ptr::read_unaligned(addr_of!(cap.rights)) },
            )
        } else {
            (0, 0)
        };
        let ptr_mode = rt.pointer_mode.map(|m| m.as_str()).unwrap_or("-");
        crate::serial_println!(
            "[VINPUT] init dev={} path={} qsz={} used_idx={} notify_off={} mult={} len={} need={} dma_res=0x{:08x} rights=0x{:x} abs_xy={}{} ptr={} kbd={} mode={} key={} rel={} abs={}",
            rt.dev_idx,
            path,
            rt.queue_size,
            rt.last_used_idx,
            rt.notify_off,
            rt.notify_mult,
            rt.notify_len,
            required,
            dma_res,
            dma_rights,
            rt.abs.have_x as u8,
            rt.abs.have_y as u8,
            rt.pointer_primary as u8,
            rt.keyboard_primary as u8,
            ptr_mode,
            rt.has_key as u8,
            rt.has_rel as u8,
            rt.has_abs as u8
        );
    }
}

// --- Virtio status bits ------------------------------------------------------
const VIRTIO_STATUS_ACKNOWLEDGE: u8 = 1;
const VIRTIO_STATUS_DRIVER: u8 = 1 << 1;
const VIRTIO_STATUS_DRIVER_OK: u8 = 1 << 2;
const VIRTIO_STATUS_FEATURES_OK: u8 = 1 << 3;
const VIRTIO_STATUS_FAILED: u8 = 128;
