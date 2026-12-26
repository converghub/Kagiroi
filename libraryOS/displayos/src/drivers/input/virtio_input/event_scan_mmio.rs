include!("event_handle.rs");

unsafe fn read_event_le(ptr: *const VirtioInputEvent) -> VirtioInputEvent {
    unsafe {
        let type_ = u16::from_le(ptr::read_volatile(addr_of!((*ptr).type_)));
        let code = u16::from_le(ptr::read_volatile(addr_of!((*ptr).code)));
        let value = i32::from_le(ptr::read_volatile(addr_of!((*ptr).value)));
        VirtioInputEvent { type_, code, value }
    }
}

fn inject_scancode_seq(seq: ScancodeSeq, pressed: bool) {
    match seq {
        ScancodeSeq::Single(code) => {
            keyboard::inject_virtio_scancode(code, pressed);
        }
        ScancodeSeq::E0(code) => {
            let sc = if pressed { code } else { code | 0x80 };
            let bytes = [0xE0, sc];
            keyboard::inject_virtio_scancode_bytes(&bytes);
        }
    }
}

fn cfg_probe_unavailable(reason: &'static str, dev_idx: usize) -> InputCfgProbe {
    crate::serial_println!(
        "[VINPUT] mmio dev{} cfg_probe unavailable reason={}; continue dynamic",
        dev_idx,
        reason
    );
    InputCfgProbe {
        unavailable: true,
        ..InputCfgProbe::default()
    }
}

fn map_mmio_ranges(caps: &[Capability]) -> Vec<(*mut u8, usize)> {
    if MMIO_MAPPED.load(Ordering::Acquire) {
        let ptr = MMIO_PTR.load(Ordering::Acquire);
        let pages = MMIO_PAGES.load(Ordering::Acquire);
        if ptr != 0 && pages != 0 {
            return vec![(ptr as *mut u8, pages)];
        }
    }
    let mut mmio_caps: Vec<(u32, Capability)> = caps
        .iter()
        .copied()
        .filter_map(|cap| {
            let res = ResId(cap.res_id);
            if res.ty() == 0x3 {
                Some((res.payload(), cap))
            } else {
                None
            }
        })
        .collect();
    if mmio_caps.is_empty() {
        return Vec::new();
    }
    mmio_caps.sort_by_key(|(pfn, _)| *pfn);
    let mut candidates: Vec<usize> = Vec::new();
    #[cfg(target_arch = "aarch64")]
    {
        if let Some(idx) = mmio_caps
            .iter()
            .position(|(pfn, _)| *pfn == AARCH64_VIRTIO_MMIO_BASE_PFN)
        {
            candidates.push(idx);
        }
    }
    if candidates.is_empty() {
        candidates.extend(0..mmio_caps.len());
    } else {
        for idx in 0..mmio_caps.len() {
            if idx != candidates[0] {
                candidates.push(idx);
            }
        }
    }

    let perm = Perm::R | Perm::W | Perm::UC;
    let mut attempt_idx = 0usize;
    let mut mapped_ranges: Vec<(*mut u8, usize)> = Vec::new();
    let mut visited: Vec<u32> = Vec::new();
    for start_idx in candidates {
        let mut run_len = 1usize;
        for idx in (start_idx + 1)..mmio_caps.len() {
            let prev = mmio_caps[idx - 1].0;
            let cur = mmio_caps[idx].0;
            if cur == prev + 1 {
                run_len += 1;
            } else {
                break;
            }
        }
        if run_len > MAX_MMIO_MAP_PAGES {
            run_len = MAX_MMIO_MAP_PAGES;
        }
        let mut mapped: Vec<Capability> = Vec::with_capacity(run_len);
        let mut expected_pfn = mmio_caps[start_idx].0;
        for (pfn, cap) in mmio_caps.iter().skip(start_idx).take(run_len).copied() {
            if pfn != expected_pfn {
                break;
            }
            expected_pfn = expected_pfn.wrapping_add(1);
            let Some(rights) = Rights::from_bits(cap.rights) else {
                let res_id = unsafe { core::ptr::read_unaligned(addr_of!(cap.res_id)) };
                let rights_bits = unsafe { core::ptr::read_unaligned(addr_of!(cap.rights)) };
                crate::serial_println!(
                    "[VINPUT] mmio cap rights invalid res=0x{:08x} rights=0x{:x}",
                    res_id,
                    rights_bits
                );
                break;
            };
            if !rights.contains(Rights::R | Rights::W | Rights::M) {
                let res_id = unsafe { core::ptr::read_unaligned(addr_of!(cap.res_id)) };
                let rights_bits = unsafe { core::ptr::read_unaligned(addr_of!(cap.rights)) };
                crate::serial_println!(
                    "[VINPUT] mmio cap rights missing R/W/M res=0x{:08x} rights=0x{:x}",
                    res_id,
                    rights_bits
                );
                break;
            }
            mapped.push(cap);
        }
        if mapped.is_empty() {
            continue;
        }
        let base_pfn = mmio_caps[start_idx].0;
        if visited.contains(&base_pfn) {
            continue;
        }
        let base_uva = MMIO_UVA_BASE + attempt_idx.saturating_mul(MMIO_UVA_STRIDE);
        attempt_idx = attempt_idx.saturating_add(1);
        let rc = crate::syscall::sys_exo_map_caps(
            mapped.as_ptr() as usize,
            mapped.len(),
            base_uva,
            perm,
        );
        if rc != 0 {
            continue;
        }
        visited.push(base_pfn);
        mapped_ranges.push((base_uva as *mut u8, mapped.len()));
    }
    if let Some((ptr, pages)) = mapped_ranges.first().copied() {
        MMIO_PTR.store(ptr as usize, Ordering::Release);
        MMIO_PAGES.store(pages, Ordering::Release);
        MMIO_MAPPED.store(true, Ordering::Release);
    }
    mapped_ranges
}

fn scan_mmio_inputs(mmio_base: *mut u8, mmio_pages: usize) -> Vec<(usize, *mut VirtioMmioRegs)> {
    let mut out = Vec::new();
    if mmio_pages == 0 {
        return out;
    }
    let total_slots = mmio_pages.saturating_mul(VIRTIO_MMIO_SLOTS);
    for slot in 0..total_slots {
        let regs = unsafe { mmio_base.add(slot * VIRTIO_MMIO_STRIDE) as *mut VirtioMmioRegs };
        let magic = unsafe { ptr::read_volatile(addr_of!((*regs).magic_value)) };
        if magic != VIRTIO_MMIO_MAGIC {
            continue;
        }
        let version = unsafe { ptr::read_volatile(addr_of!((*regs).version)) };
        if version != VIRTIO_MMIO_VERSION_MODERN {
            continue;
        }
        let device_id = unsafe { ptr::read_volatile(addr_of!((*regs).device_id)) };
        if device_id == VIRTIO_MMIO_DEVICE_ID_INPUT {
            out.push((slot, regs));
        }
    }
    if !out.is_empty() {
        crate::serial_println!("[VINPUT] mmio inputs found={}", out.len());
    }
    out
}

#[derive(Clone, Copy)]
struct MmioDeviceInit {
    regs: *mut VirtioMmioRegs,
    slot: usize,
    dev_idx: usize,
}

struct MmioDmaInputs<'a> {
    prefer_pool: bool,
    caps: &'a [Capability],
    dma_caps: &'a [Capability],
    dma_cap: Capability,
    fb_base_pfn: u32,
    fb_pages: u32,
    used_ranges: &'a mut Vec<(u32, u32)>,
}

fn init_mmio_device(init: MmioDeviceInit, dma: MmioDmaInputs<'_>) -> Option<InputRuntime> {
    let regs = init.regs;
    let slot = init.slot;
    let dev_idx = init.dev_idx;
    let caps = dma.caps;
    let dma_caps = dma.dma_caps;
    let used_ranges = dma.used_ranges;
    let device_cfg = unsafe { Some((regs as *mut u8).add(VIRTIO_MMIO_CFG_OFFSET)) };
    let mut selected: Option<(usize, u32, Capability, bool)> = None;
    let use_pool = dma.prefer_pool;
    loop {
        let (search_caps, fb_base, fb_len) = if use_pool {
            (dma_caps, 0u32, 0u32)
        } else {
            (caps, dma.fb_base_pfn, dma.fb_pages)
        };
        let Some((start_idx, base_pfn)) = find_contiguous_ram_caps_excluding_fb(
            search_caps,
            VRING_PAGES,
            fb_base,
            fb_len,
            used_ranges,
            true,
        ) else {
            crate::serial_println!("[VINPUT] mmio exact input DMA role exhausted");
            break;
        };
        let end_idx = start_idx.checked_add(VRING_PAGES)?;
        let page_caps = search_caps.get(start_idx..end_idx)?;
        let required = Rights::R | Rights::W | Rights::M | Rights::D;
        let exact = page_caps.iter().copied().enumerate().all(|(offset, cap)| {
            let Ok(offset) = u32::try_from(offset) else {
                return false;
            };
            let Some(expected_pfn) = base_pfn.checked_add(offset) else {
                return false;
            };
            let res = ResId(cap.res_id);
            res.ty() == 0
                && res.payload() == expected_pfn
                && Rights::from_bits_truncate(cap.rights).contains(required)
        });
        if !exact {
            used_ranges.push((base_pfn, VRING_PAGES as u32));
            continue;
        }
        selected = Some((start_idx, base_pfn, dma.dma_cap, use_pool));
        break;
    }
    let Some((start_idx, base_pfn, dma_cap_raw, used_pool)) = selected else {
        crate::serial_println!("[VINPUT] mmio init dev{} failed tag=ram_caps", dev_idx);
        return None;
    };
    used_ranges.push((base_pfn, VRING_PAGES as u32));
    let res_id = unsafe { core::ptr::read_unaligned(addr_of!(dma_cap_raw.res_id)) };
    let rights = unsafe { core::ptr::read_unaligned(addr_of!(dma_cap_raw.rights)) };
    let allow_access_platform = Rights::from_bits_truncate(rights).contains(Rights::D);
    crate::serial_println!(
        "[VINPUT] mmio dma_cap ok dev={} res=0x{:08x} rights=0x{:x} pool={} base_pfn=0x{:x}",
        dev_idx,
        res_id,
        rights,
        if used_pool { 1 } else { 0 },
        base_pfn
    );
    let dma_cap = Some(dma_cap_raw);

    let base_uva = dev_idx
        .checked_mul(VRING_UVA_STRIDE)
        .and_then(|offset| VRING_UVA_BASE.checked_add(offset))?;
    let source_caps = if used_pool { dma_caps } else { caps };
    let end_idx = start_idx.checked_add(VRING_PAGES)?;
    let segment = source_caps.get(start_idx..end_idx)?;
    let perm = Perm::R | Perm::W | Perm::UC;
    let rc =
        crate::syscall::sys_exo_map_caps(segment.as_ptr() as usize, VRING_PAGES, base_uva, perm);
    if rc != 0 {
        crate::serial_println!(
            "[VINPUT] mmio init dev{} failed tag=map_caps rc={}",
            dev_idx,
            rc
        );
        return None;
    }
    unsafe {
        core::ptr::write_bytes(base_uva as *mut u8, 0, VRING_PAGES.saturating_mul(4096));
    }

    let base_phys = (base_pfn as u64) << 12;
    let qsz = setup_queue_mmio(regs, base_phys, allow_access_platform);
    if qsz == 0 {
        crate::serial_println!("[VINPUT] mmio init dev{} failed tag=queue_setup", dev_idx);
        return None;
    }
    let (desc_uva, avail_uva, used_uva, event_uva) = layout_vring(base_uva, qsz);

    unsafe {
        for i in 0..qsz {
            let desc = desc_uva.add(i as usize);
            let buf_phys = event_uva as u64 - base_uva as u64
                + base_phys
                + (i as u64) * core::mem::size_of::<VirtioInputEvent>() as u64;
            ptr::write_volatile(
                desc,
                VirtqDesc {
                    addr: buf_phys,
                    len: core::mem::size_of::<VirtioInputEvent>() as u32,
                    flags: VIRTQ_DESC_F_WRITE,
                    next: 0,
                },
            );
        }
        let avail = &mut *avail_uva;
        ptr::write_volatile(addr_of_mut!(avail.flags), 0);
        for i in 0..qsz {
            ptr::write_volatile(addr_of_mut!(avail.ring[i as usize]), i);
        }
        core::sync::atomic::fence(Ordering::SeqCst);
        ptr::write_volatile(addr_of_mut!(avail.idx), qsz);
        core::sync::atomic::fence(Ordering::SeqCst);
    }
    device_wmb();

    if !enable_queue_mmio_exact(regs) {
        let reset_receipt = reset_mmio_device_exact(regs);
        crate::serial_println!(
            "[VINPUT] mmio init dev{} failed tag=queue_enable reset_complete={}",
            dev_idx,
            reset_receipt.complete() as u8
        );
        return None;
    }

    // aarch64/HVF の virtio-mmio input config 読み出しは停滞しやすい。
    // ここでは fail-open で runtime を構築し、最初の実イベントで
    // keyboard / pointer を動的に primary 化する。
    let cfg_probe_disabled = cfg!(target_arch = "aarch64");
    let probe = if cfg_probe_disabled {
        cfg_probe_unavailable("aarch64_mmio_safe_mode", dev_idx)
    } else {
        probe_device_cfg(device_cfg)
    };
    if probe.score == 0 {
        if !probe.unavailable {
            crate::serial_println!(
                "[VINPUT] mmio dev{} cfg_probe empty; continue dynamic (key={} rel={} abs={} name={})",
                dev_idx,
                probe.key_any as u8,
                probe.rel_any as u8,
                probe.abs_any as u8,
                probe.name_present as u8
            );
        }
        if !cfg_probe_disabled {
            log_mmio_regs_snapshot(regs, dev_idx, "cfg_probe0");
            log_cfg_probe_details(device_cfg, dev_idx, "cfg_probe0");
        }
    }
    let abs = if probe.score == 0 {
        AbsState::default()
    } else {
        read_abs_state(device_cfg, dev_idx)
    };
    if probe.score != 0 {
        if let Some(name) = read_device_name(device_cfg) {
            crate::serial_println!("[VINPUT] dev{} name={}", dev_idx, name);
        }
        log_ev_bits_summary(device_cfg, dev_idx);
    }

    if dev_idx == 0 {
        crate::serial_println!(
            "[VINPUT] mmio cfg slot={} ver=2 mode=modern qsz={} base_phys=0x{:x}",
            slot,
            qsz,
            base_phys
        );
    }

    let init_used_idx = unsafe {
        let idx = ptr::read_volatile(addr_of!((*used_uva).idx));
        u16::from_le(idx)
    };
    let runtime = InputRuntime {
        dev_idx,
        common: core::ptr::null_mut(),
        bound_irq: None,
        notify_base: core::ptr::null_mut(),
        notify_mult: 0,
        notify_off: 0,
        notify_len: 0,
        last_msc_scan: None,
        mmio_regs: regs,
        use_mmio_notify: true,
        desc_uva,
        avail_uva,
        used_uva,
        event_uva,
        base_phys,
        queue_size: qsz,
        last_used_idx: init_used_idx,
        dma_cap,
        abs,
        probe,
        cfg_ptr: device_cfg,
        cfg_probe_disabled,
        cfg_reprobe_attempted: cfg_probe_disabled,
        has_key: probe.key_any,
        has_abs: probe.abs_any,
        has_rel: probe.rel_any,
        pointer_primary: false,
        keyboard_primary: false,
        pointer_mode: None,
        anomaly_count: 0,
        lifecycle: InputDeviceLifecycleV1::Running,
        stop_receipt: InputDeviceStopReceiptV1::default(),
        disabled_reason: "",
        disabled_ms: 0,
        disabled_attempts: 0,
        disabled_until_ms: 0,
        dma_page_caps: [segment[0], segment[1], segment[2], segment[3]],
    };
    if init_used_idx > qsz {
        let warn = USED_WARN.fetch_add(1, Ordering::Relaxed);
        if warn < 4 {
            crate::serial_println!(
                "[VINPUT] init used_idx suspicious dev={} used_idx={} qsz={}",
                dev_idx,
                init_used_idx,
                qsz
            );
        }
    }
    flush_initial_queue_state(&runtime);
    if let Err(error) = runtime.queue_notify() {
        let reset_receipt = reset_mmio_device_exact(regs);
        crate::serial_println!(
            "[VINPUT] mmio init dev{} failed tag=notify error={:?} reset_complete={}",
            dev_idx,
            error,
            reset_receipt.complete() as u8
        );
        return None;
    }
    Some(runtime)
}
