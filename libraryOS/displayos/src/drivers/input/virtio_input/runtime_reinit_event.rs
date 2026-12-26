fn schedule_retry(reason: &'static str) {
    let now = crate::orchestrator::monotonic_ms();
    let count = INIT_RETRY_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
    let shift = core::cmp::min(count, 6);
    let backoff_ms = 200u64.saturating_mul(1u64 << shift);
    let next = now.saturating_add(backoff_ms);
    INIT_RETRY_AT_MS.store(next, Ordering::Release);
    crate::serial_println!(
        "[VINPUT] init retry scheduled reason={} count={} next_ms={}",
        reason,
        count,
        next
    );
}

// --- Helpers -----------------------------------------------------------------
fn allow_access_platform(dma_cap: Option<Capability>) -> bool {
    let Some(cap) = dma_cap else {
        return false;
    };
    let rights = unsafe { ptr::read_unaligned(addr_of!(cap.rights)) };
    Rights::from_bits_truncate(rights).contains(Rights::D)
}

fn init_queue_memory(
    base_uva: usize,
    base_phys: u64,
    desc_uva: *mut VirtqDesc,
    avail_uva: *mut VirtqAvail,
    event_uva: *mut VirtioInputEvent,
    qsz: u16,
) {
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
}

fn record_anomaly(rt: &mut InputRuntime) {
    rt.anomaly_count = rt.anomaly_count.saturating_add(1);
}

fn disable_runtime(rt: &mut InputRuntime, reason: &'static str) -> bool {
    if rt.lifecycle != InputDeviceLifecycleV1::Running {
        return false;
    }
    observe_device_disabled(rt, reason);
    rt.lifecycle = InputDeviceLifecycleV1::StopIndeterminate;
    rt.disabled_reason = reason;
    if let Some(irq) = rt.bound_irq {
        crate::serial_println!(
            "[VINPUT] disable_bound dev={} line={} reason={} used_idx={} role=diagnostic_fallback acceptance_eligible=false",
            rt.dev_idx,
            irq.slot,
            reason,
            rt.last_used_idx
        );
        BOUND_IRQS[irq.slot].invalidate();
        INIT_DONE.store(false, Ordering::Release);
        // The exact queue/DMA/IRQ operands remain resident. Only explicit
        // shutdown may reset and stop them; legacy retry never re-arms them.
        return true;
    }
    rt.disabled_ms = crate::orchestrator::monotonic_ms();
    rt.disabled_attempts = 0;
    rt.disabled_until_ms = rt.disabled_ms.saturating_add(REENABLE_INITIAL_DELAY_MS);
    crate::serial_println!(
        "[VINPUT] disable dev={} reason={} anomalies={} qsz={} used_idx={}",
        rt.dev_idx,
        reason,
        rt.anomaly_count,
        rt.queue_size,
        rt.last_used_idx
    );
    let receipt = if rt.use_mmio_notify {
        reset_mmio_device_exact(rt.mmio_regs)
    } else {
        reset_pci_device_exact(rt.common)
    };
    rt.stop_receipt = receipt;
    if receipt.complete() {
        rt.lifecycle = InputDeviceLifecycleV1::Quiesced;
    }
    true
}

fn disable_and_reinit(rt: &mut InputRuntime, reason: &'static str) {
    let now = crate::orchestrator::monotonic_ms();
    if disable_runtime(rt, reason) {
        rt.disabled_until_ms = now;
        try_reenable(rt);
    }
}

fn reenable_backoff_ms(attempt: u32) -> u64 {
    let shift = attempt.min(6);
    let delay = REENABLE_INITIAL_DELAY_MS.saturating_mul(1u64 << shift);
    delay.min(REENABLE_MAX_DELAY_MS)
}

fn reinit_runtime(rt: &mut InputRuntime, reason: &str) -> bool {
    if rt.bound_irq.is_some() {
        return false;
    }
    // Reconfiguration mutates queue addresses and enable state. Until every
    // readback succeeds, the runtime must remain unavailable rather than keep
    // a stale Quiesced receipt from the preceding reset.
    rt.lifecycle = InputDeviceLifecycleV1::StopIndeterminate;
    rt.stop_receipt = InputDeviceStopReceiptV1::default();
    let base_uva = rt.desc_uva as usize;
    let base_phys = rt.base_phys;
    let allow_access_platform = allow_access_platform(rt.dma_cap);
    crate::serial_println!(
        "[VINPUT] reinit dev={} reason={} qsz={}",
        rt.dev_idx,
        reason,
        rt.queue_size
    );
    if rt.use_mmio_notify {
        if rt.mmio_regs.is_null() {
            return false;
        }
        let version = unsafe { ptr::read_volatile(addr_of!((*rt.mmio_regs).version)) };
        if version != VIRTIO_MMIO_VERSION_MODERN {
            return false;
        }
        let qsz = setup_queue_mmio(rt.mmio_regs, base_phys, allow_access_platform);
        if qsz == 0 {
            return false;
        }
        let (desc_uva, avail_uva, used_uva, event_uva) = layout_vring(base_uva, qsz);
        init_queue_memory(base_uva, base_phys, desc_uva, avail_uva, event_uva, qsz);
        device_wmb();
        if !enable_queue_mmio_exact(rt.mmio_regs) {
            return false;
        }
        rt.desc_uva = desc_uva;
        rt.avail_uva = avail_uva;
        rt.used_uva = used_uva;
        rt.event_uva = event_uva;
        rt.queue_size = qsz;
    } else {
        if rt.common.is_null() {
            return false;
        }
        let qsz = setup_queue(rt.common, base_phys, allow_access_platform);
        if qsz == 0 {
            return false;
        }
        let (desc_uva, avail_uva, used_uva, event_uva) = layout_vring(base_uva, qsz);
        init_queue_memory(base_uva, base_phys, desc_uva, avail_uva, event_uva, qsz);
        device_wmb();
        let notify_off = unsafe {
            ptr::write_volatile(addr_of_mut!((*rt.common).queue_select), 0);
            ptr::read_volatile(addr_of!((*rt.common).queue_notify_off))
        };
        rt.notify_off = notify_off;
        if !enable_queue_exact(rt.common) {
            return false;
        }
        rt.desc_uva = desc_uva;
        rt.avail_uva = avail_uva;
        rt.used_uva = used_uva;
        rt.event_uva = event_uva;
        rt.queue_size = qsz;
    }
    let init_used_idx = unsafe { u16::from_le(ptr::read_volatile(addr_of!((*rt.used_uva).idx))) };
    rt.last_used_idx = init_used_idx;
    rt.cfg_reprobe_attempted = rt.cfg_probe_disabled;
    rt.queue_notify().is_ok()
}

fn try_reenable(rt: &mut InputRuntime) {
    if BOUND_INIT_STATE.attempted() {
        // Canonical reconfiguration requires the explicit quiesce/UNMAP and
        // service lifetime contract. Retain current registration/stop state.
        return;
    }
    let now = crate::orchestrator::monotonic_ms();
    if now < rt.disabled_until_ms {
        return;
    }
    let attempt = rt.disabled_attempts.saturating_add(1);
    rt.disabled_attempts = attempt;
    crate::serial_println!(
        "[VINPUT] reenable try dev={} attempt={} reason={} age_ms={}",
        rt.dev_idx,
        attempt,
        rt.disabled_reason,
        now.saturating_sub(rt.disabled_ms)
    );
    if reinit_runtime(rt, "reenable") {
        rt.lifecycle = InputDeviceLifecycleV1::Running;
        rt.stop_receipt = InputDeviceStopReceiptV1::default();
        rt.disabled_reason = "";
        rt.disabled_ms = 0;
        rt.disabled_attempts = 0;
        rt.disabled_until_ms = 0;
        rt.anomaly_count = 0;
        crate::serial_println!("[VINPUT] reenable ok dev={}", rt.dev_idx);
        return;
    }
    let backoff = reenable_backoff_ms(attempt);
    rt.disabled_until_ms = now.saturating_add(backoff);
    crate::serial_println!(
        "[VINPUT] reenable fail dev={} next_delay_ms={}",
        rt.dev_idx,
        backoff
    );
}
fn read_abs_state(device_cfg: Option<*mut u8>, dev_idx: usize) -> AbsState {
    let mut abs = AbsState::default();
    let Some(cfg_ptr) = device_cfg else {
        return abs;
    };
    unsafe {
        if let Some(info) = read_abs_info(cfg_ptr, ABS_X) {
            abs.min_x = info.min;
            abs.max_x = info.max;
            abs.have_x = true;
        }
        if let Some(info) = read_abs_info(cfg_ptr, ABS_Y) {
            abs.min_y = info.min;
            abs.max_y = info.max;
            abs.have_y = true;
        }
    }
    if abs.have_x || abs.have_y {
        crate::serial_println!(
            "[VINPUT] abs_range dev={} x=[{},{}] y=[{},{}]",
            dev_idx,
            abs.min_x,
            abs.max_x,
            abs.min_y,
            abs.max_y
        );
    }
    abs
}

// The projected PCI BAR is device memory. Address writeback on a load can
// leave an AArch64 stage-two MMIO fault without an instruction syndrome.
// Use one fixed-width, non-writeback load per config register.
unsafe fn read_input_config_byte(address: *const u8) -> u8 {
    #[cfg(target_arch = "aarch64")]
    {
        let value: u32;
        unsafe {
            core::arch::asm!("ldrb {value:w}, [{address}]", value = out(reg) value, address = in(reg) address, options(nostack, preserves_flags))
        };
        value as u8
    }
    #[cfg(not(target_arch = "aarch64"))]
    unsafe {
        ptr::read_volatile(address)
    }
}

unsafe fn read_input_config_i32(address: *const i32) -> i32 {
    #[cfg(target_arch = "aarch64")]
    {
        let value: i32;
        unsafe {
            core::arch::asm!("ldr {value:w}, [{address}]", value = out(reg) value, address = in(reg) address, options(nostack, preserves_flags))
        };
        i32::from_le(value)
    }
    #[cfg(not(target_arch = "aarch64"))]
    unsafe {
        i32::from_le(ptr::read_volatile(address))
    }
}

fn read_device_name(cfg_ptr: Option<*mut u8>) -> Option<String> {
    let cfg_ptr = cfg_ptr?;
    unsafe {
        let hdr = cfg_ptr as *mut VirtioInputConfigHdr;
        ptr::write_volatile(addr_of_mut!((*hdr).select), VIRTIO_INPUT_CFG_ID_NAME);
        ptr::write_volatile(addr_of_mut!((*hdr).subsel), 0);
        device_wmb();
        let mut size = 0usize;
        for _ in 0..CFG_SIZE_RETRY {
            size = ptr::read_volatile(addr_of!((*hdr).size)) as usize;
            device_rmb();
            if size != 0 {
                break;
            }
            for _ in 0..32 {
                backoff_wait();
            }
        }
        if size == 0 {
            return None;
        }
        let max = size.min(64);
        let data_ptr = (cfg_ptr as *const u8).add(VIRTIO_INPUT_CFG_DATA_OFFSET);
        let mut raw: Vec<u8> = Vec::with_capacity(max);
        for i in 0..max {
            let b = read_input_config_byte(data_ptr.add(i));
            if b == 0 {
                break;
            }
            raw.push(b);
        }
        if raw.is_empty() {
            return None;
        }
        for b in raw.iter_mut() {
            if !b.is_ascii() || (!b.is_ascii_graphic() && *b != b' ') {
                *b = b'?';
            }
        }
        Some(String::from_utf8_lossy(&raw).into_owned())
    }
}

fn log_ev_bits_summary(cfg_ptr: Option<*mut u8>, dev_idx: usize) {
    let Some(cfg_ptr) = cfg_ptr else {
        return;
    };
    unsafe {
        let key = read_ev_bits(cfg_ptr, EV_KEY, 8);
        let abs = read_ev_bits(cfg_ptr, EV_ABS, 8);
        let rel = read_ev_bits(cfg_ptr, EV_REL, 8);
        let key_any = key
            .as_ref()
            .map(|v| v.iter().any(|b| *b != 0))
            .unwrap_or(false);
        let abs_any = abs
            .as_ref()
            .map(|v| v.iter().any(|b| *b != 0))
            .unwrap_or(false);
        let rel_any = rel
            .as_ref()
            .map(|v| v.iter().any(|b| *b != 0))
            .unwrap_or(false);
        let key_len = key.as_ref().map(|v| v.len()).unwrap_or(0);
        let abs_len = abs.as_ref().map(|v| v.len()).unwrap_or(0);
        let rel_len = rel.as_ref().map(|v| v.len()).unwrap_or(0);
        crate::serial_println!(
            "[VINPUT] dev{} evbits key_len={} key_any={} abs_len={} abs_any={} rel_len={} rel_any={}",
            dev_idx,
            key_len,
            key_any,
            abs_len,
            abs_any,
            rel_len,
            rel_any
        );
    }
}

unsafe fn read_cfg_size(cfg_ptr: *mut u8, select: u8, subsel: u8) -> usize {
    unsafe {
        if cfg_ptr.is_null() {
            return 0;
        }
        let hdr = cfg_ptr as *mut VirtioInputConfigHdr;
        ptr::write_volatile(addr_of_mut!((*hdr).select), select);
        ptr::write_volatile(addr_of_mut!((*hdr).subsel), subsel);
        device_wmb();
        let mut size = 0usize;
        for _ in 0..CFG_SIZE_RETRY {
            size = ptr::read_volatile(addr_of!((*hdr).size)) as usize;
            device_rmb();
            if size != 0 {
                break;
            }
            for _ in 0..32 {
                backoff_wait();
            }
        }
        size
    }
}

fn log_cfg_probe_details(cfg_ptr: Option<*mut u8>, dev_idx: usize, tag: &str) {
    let Some(cfg_ptr) = cfg_ptr else {
        return;
    };
    unsafe {
        let name_sz = read_cfg_size(cfg_ptr, VIRTIO_INPUT_CFG_ID_NAME, 0);
        let key_sz = read_cfg_size(cfg_ptr, VIRTIO_INPUT_CFG_ID_EV_BITS, EV_KEY as u8);
        let rel_sz = read_cfg_size(cfg_ptr, VIRTIO_INPUT_CFG_ID_EV_BITS, EV_REL as u8);
        let abs_sz = read_cfg_size(cfg_ptr, VIRTIO_INPUT_CFG_ID_EV_BITS, EV_ABS as u8);
        let absx_sz = read_cfg_size(cfg_ptr, VIRTIO_INPUT_CFG_ID_ABS_INFO, ABS_X as u8);
        let absy_sz = read_cfg_size(cfg_ptr, VIRTIO_INPUT_CFG_ID_ABS_INFO, ABS_Y as u8);
        crate::serial_println!(
            "[VINPUT] cfg_sizes dev={} tag={} name={} key={} rel={} abs={} absx={} absy={}",
            dev_idx,
            tag,
            name_sz,
            key_sz,
            rel_sz,
            abs_sz,
            absx_sz,
            absy_sz
        );
    }
}

fn log_mmio_regs_snapshot(regs: *mut VirtioMmioRegs, dev_idx: usize, tag: &str) {
    if regs.is_null() {
        return;
    }
    unsafe {
        let status = ptr::read_volatile(addr_of!((*regs).status));
        let version = ptr::read_volatile(addr_of!((*regs).version));
        let device_id = ptr::read_volatile(addr_of!((*regs).device_id));
        let vendor_id = ptr::read_volatile(addr_of!((*regs).vendor_id));
        let qmax = ptr::read_volatile(addr_of!((*regs).queue_num_max));
        let qnum = ptr::read_volatile(addr_of!((*regs).queue_num));
        let qready = ptr::read_volatile(addr_of!((*regs).queue_ready));
        let generation = ptr::read_volatile(addr_of!((*regs).config_generation));
        crate::serial_println!(
            "[VINPUT] mmio regs dev={} tag={} ver={} dev_id={} vendor=0x{:x} status=0x{:x} qmax={} qnum={} qready={} gen={}",
            dev_idx,
            tag,
            version,
            device_id,
            vendor_id,
            status,
            qmax,
            qnum,
            qready,
            generation
        );
    }
}

fn probe_device_cfg(cfg_ptr: Option<*mut u8>) -> InputCfgProbe {
    let Some(cfg_ptr) = cfg_ptr else {
        return InputCfgProbe::default();
    };
    let mut last = InputCfgProbe::default();
    for _ in 0..3 {
        unsafe {
            let key = read_ev_bits(cfg_ptr, EV_KEY, 8);
            let rel = read_ev_bits(cfg_ptr, EV_REL, 8);
            let abs = read_ev_bits(cfg_ptr, EV_ABS, 8);
            let key_any = key
                .as_ref()
                .map(|v| v.iter().any(|b| *b != 0))
                .unwrap_or(false);
            let rel_any = rel
                .as_ref()
                .map(|v| v.iter().any(|b| *b != 0))
                .unwrap_or(false);
            let abs_any = abs
                .as_ref()
                .map(|v| v.iter().any(|b| *b != 0))
                .unwrap_or(false);
            let name_present = read_device_name(Some(cfg_ptr)).is_some();
            let abs_info_present =
                read_abs_info(cfg_ptr, ABS_X).is_some() || read_abs_info(cfg_ptr, ABS_Y).is_some();
            let mut score = 0u8;
            if key_any {
                score = score.saturating_add(1);
            }
            if rel_any {
                score = score.saturating_add(1);
            }
            if abs_any {
                score = score.saturating_add(1);
            }
            if name_present {
                score = score.saturating_add(1);
            }
            if abs_info_present {
                score = score.saturating_add(1);
            }
            last = InputCfgProbe {
                score,
                key_any,
                rel_any,
                abs_any,
                name_present,
                unavailable: false,
            };
            if last.score != 0 {
                break;
            }
        }
        for _ in 0..64 {
            backoff_wait();
        }
    }
    last
}

fn assign_primary_devices(runtimes: &mut [InputRuntime]) {
    for rt in runtimes.iter_mut() {
        rt.pointer_primary = false;
        rt.keyboard_primary = false;
        rt.pointer_mode = None;
    }

    let mut pointer_idx: Option<usize> = None;
    if runtimes.iter().any(|rt| rt.has_abs) {
        let mut best_score: i32 = -1;
        for (idx, rt) in runtimes.iter().enumerate() {
            if !rt.has_abs {
                continue;
            }
            let mut score = 0i32;
            if rt.abs.have_x || rt.abs.have_y {
                score += 2;
            }
            if rt.has_rel {
                score += 1;
            }
            if rt.probe.name_present {
                score += 1;
            }
            if score > best_score {
                best_score = score;
                pointer_idx = Some(idx);
            }
        }
        if let Some(idx) = pointer_idx {
            runtimes[idx].pointer_primary = true;
            runtimes[idx].pointer_mode = Some(PointerMode::Abs);
        }
    } else {
        let mut best_score: i32 = -1;
        for (idx, rt) in runtimes.iter().enumerate() {
            if !rt.has_rel {
                continue;
            }
            let mut score = 0i32;
            if rt.has_key {
                score += 1;
            }
            if rt.probe.name_present {
                score += 1;
            }
            if score > best_score {
                best_score = score;
                pointer_idx = Some(idx);
            }
        }
        if let Some(idx) = pointer_idx {
            runtimes[idx].pointer_primary = true;
            runtimes[idx].pointer_mode = Some(PointerMode::Rel);
        }
    }

    let mut keyboard_idx = None;
    for (idx, rt) in runtimes.iter().enumerate() {
        if rt.has_key && !rt.has_abs && !rt.has_rel {
            keyboard_idx = Some(idx);
            break;
        }
    }
    if keyboard_idx.is_none() {
        keyboard_idx = runtimes.iter().position(|rt| rt.has_key);
    }
    if let Some(idx) = keyboard_idx {
        runtimes[idx].keyboard_primary = true;
        PRIMARY_KEYBOARD_DEV_IDX.store(idx as u32, Ordering::Release);
    }

    if let Some(idx) = pointer_idx {
        PRIMARY_POINTER_DEV_IDX.store(idx as u32, Ordering::Release);
        let mode = runtimes[idx]
            .pointer_mode
            .map(|m| match m {
                PointerMode::Abs => 1u8,
                PointerMode::Rel => 2u8,
            })
            .unwrap_or(0);
        PRIMARY_POINTER_MODE.store(mode, Ordering::Release);
        PRIMARY_POINTER_LAST_ABS_MS.store(0, Ordering::Release);
    }
}

fn map_pointer_button(code: u16) -> Option<u16> {
    match code {
        BTN_LEFT | BTN_RIGHT | BTN_MIDDLE => Some(code),
        BTN_TOUCH | BTN_TOOL_FINGER | BTN_TOOL_PEN | BTN_TOOL_MOUSE => Some(BTN_LEFT),
        _ => None,
    }
}

fn allow_rel_input(rt: &InputRuntime) -> bool {
    if rt.pointer_primary && rt.pointer_mode == Some(PointerMode::Rel) {
        return true;
    }
    if rt.pointer_primary {
        return false;
    }
    let mode = PRIMARY_POINTER_MODE.load(Ordering::Relaxed);
    if mode != 1 {
        return false;
    }
    let last_abs = PRIMARY_POINTER_LAST_ABS_MS.load(Ordering::Relaxed);
    if last_abs == 0 {
        return true;
    }
    let now = crate::orchestrator::monotonic_ms();
    now.saturating_sub(last_abs) >= POINTER_FALLBACK_IDLE_MS
}

unsafe fn read_ev_bits(cfg_ptr: *mut u8, ev_type: u16, max_bytes: usize) -> Option<Vec<u8>> {
    unsafe {
        if cfg_ptr.is_null() {
            return None;
        }
        let hdr = cfg_ptr as *mut VirtioInputConfigHdr;
        ptr::write_volatile(addr_of_mut!((*hdr).select), VIRTIO_INPUT_CFG_ID_EV_BITS);
        ptr::write_volatile(addr_of_mut!((*hdr).subsel), ev_type as u8);
        device_wmb();
        let mut size = 0usize;
        for _ in 0..CFG_SIZE_RETRY {
            size = ptr::read_volatile(addr_of!((*hdr).size)) as usize;
            device_rmb();
            if size != 0 {
                break;
            }
            for _ in 0..32 {
                backoff_wait();
            }
        }
        if size == 0 {
            return None;
        }
        let want = core::cmp::min(size, max_bytes);
        let data_ptr = (cfg_ptr as *const u8).add(VIRTIO_INPUT_CFG_DATA_OFFSET);
        let mut out = Vec::with_capacity(want);
        for idx in 0..want {
            out.push(read_input_config_byte(data_ptr.add(idx)));
        }
        Some(out)
    }
}

unsafe fn read_abs_info(cfg_ptr: *mut u8, axis: u16) -> Option<VirtioInputAbsInfo> {
    unsafe {
        if cfg_ptr.is_null() {
            return None;
        }
        let hdr = cfg_ptr as *mut VirtioInputConfigHdr;
        ptr::write_volatile(addr_of_mut!((*hdr).select), VIRTIO_INPUT_CFG_ID_ABS_INFO);
        ptr::write_volatile(addr_of_mut!((*hdr).subsel), axis as u8);
        device_wmb();
        let mut size = 0usize;
        for _ in 0..CFG_SIZE_RETRY {
            size = ptr::read_volatile(addr_of!((*hdr).size)) as usize;
            device_rmb();
            if size != 0 {
                break;
            }
            for _ in 0..32 {
                backoff_wait();
            }
        }
        if size < core::mem::size_of::<VirtioInputAbsInfo>() {
            return None;
        }
        let data_ptr = (cfg_ptr as *const u8).add(VIRTIO_INPUT_CFG_DATA_OFFSET);
        // MMIO 上の config は device memory 扱いのため、unaligned load を避けて 32-bit 幅で読む。
        let data = data_ptr as *const i32;
        let min = read_input_config_i32(data);
        let max = read_input_config_i32(data.add(1));
        let fuzz = read_input_config_i32(data.add(2));
        let flat = read_input_config_i32(data.add(3));
        let res = read_input_config_i32(data.add(4));
        Some(VirtioInputAbsInfo {
            min,
            max,
            fuzz,
            flat,
            res,
        })
    }
}
