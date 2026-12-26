type PciRegionMapping = (
    *mut VirtioPciCommonCfg,
    *mut u8,
    u32,
    u32,
    Option<*mut u8>,
    Option<*mut u8>,
);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct InputDeviceStopReceiptV1 {
    status_reset_confirmed: bool,
    queue_quiesced: bool,
}

impl InputDeviceStopReceiptV1 {
    const fn complete(self) -> bool {
        self.status_reset_confirmed && self.queue_quiesced
    }
}

fn layout_vring(
    base: usize,
    qsz: u16,
) -> (
    *mut VirtqDesc,
    *mut VirtqAvail,
    *mut VirtqUsed,
    *mut VirtioInputEvent,
) {
    let desc_uva = base as *mut VirtqDesc;
    let desc_len = core::mem::size_of::<VirtqDesc>() as u64 * qsz as u64;
    let avail_off = align_up(desc_len, 2);
    let avail_uva = (base as u64 + avail_off) as *mut VirtqAvail;
    let avail_len = vring_avail_len(qsz);
    let used_off = align_up(avail_off + avail_len, VRING_ALIGNMENT as u64);
    let used_uva = (base as u64 + used_off) as *mut VirtqUsed;
    let used_len = vring_used_len(qsz);
    let ev_off = align_up(used_off + used_len, 8);
    let event_uva = (base as u64 + ev_off) as *mut VirtioInputEvent;
    (desc_uva, avail_uva, used_uva, event_uva)
}

fn setup_queue(
    common: *mut VirtioPciCommonCfg,
    base_phys: u64,
    allow_access_platform: bool,
) -> u16 {
    unsafe {
        if !reset_pci_device_exact(common).complete() {
            crate::serial_println!("[VINPUT] device_status reset timeout");
            return 0;
        }
        set_status(common, VIRTIO_STATUS_ACKNOWLEDGE | VIRTIO_STATUS_DRIVER);
        // Negotiate required modern features.
        let device_features = read_device_features(common);
        if (device_features & VIRTIO_F_VERSION_1) == 0 {
            set_status(common, VIRTIO_STATUS_FAILED);
            return 0;
        }
        let mut driver_features = VIRTIO_F_VERSION_1;
        if device_features & VIRTIO_F_ACCESS_PLATFORM != 0 {
            if allow_access_platform {
                driver_features |= VIRTIO_F_ACCESS_PLATFORM;
            } else {
                crate::serial_println!("[VINPUT] ACCESS_PLATFORM advertised but DMA unavailable");
                return 0;
            }
        }
        write_driver_features(common, driver_features);
        set_status(common, VIRTIO_STATUS_FEATURES_OK);
        let status = ptr::read_volatile(addr_of!((*common).device_status));
        if (status & VIRTIO_STATUS_FEATURES_OK) == 0 {
            crate::serial_println!(
                "[VINPUT] features_ok rejected dev=0x{:x} drv=0x{:x}",
                device_features,
                driver_features
            );
            return 0;
        }
        ptr::write_volatile(addr_of_mut!((*common).queue_select), 0);
        let qmax = ptr::read_volatile(addr_of!((*common).queue_size));
        if qmax == 0 {
            return 0;
        }
        let qsz = core::cmp::min(qmax, INPUT_QUEUE_SIZE);
        ptr::write_volatile(addr_of_mut!((*common).queue_size), qsz);

        let desc_phys = base_phys;
        let desc_len = core::mem::size_of::<VirtqDesc>() as u64 * qsz as u64;
        let avail_off = align_up(desc_len, 2);
        let avail_len = vring_avail_len(qsz);
        let used_off = align_up(avail_off + avail_len, VRING_ALIGNMENT as u64);
        let avail_phys = base_phys + avail_off;
        let used_phys = base_phys + used_off;

        store_split_64(
            addr_of_mut!((*common).queue_desc_lo),
            addr_of_mut!((*common).queue_desc_hi),
            desc_phys,
        );
        store_split_64(
            addr_of_mut!((*common).queue_avail_lo),
            addr_of_mut!((*common).queue_avail_hi),
            avail_phys,
        );
        store_split_64(
            addr_of_mut!((*common).queue_used_lo),
            addr_of_mut!((*common).queue_used_hi),
            used_phys,
        );

        // Disable MSI-X for this queue (polling path).
        ptr::write_volatile(addr_of_mut!((*common).queue_msix_vector), 0xFFFF);
        qsz
    }
}

fn enable_queue_exact(common: *mut VirtioPciCommonCfg) -> bool {
    unsafe {
        ptr::write_volatile(addr_of_mut!((*common).queue_enable), 1);
        if ptr::read_volatile(addr_of!((*common).queue_enable)) != 1 {
            return false;
        }
        set_status(common, VIRTIO_STATUS_DRIVER_OK);
        (ptr::read_volatile(addr_of!((*common).device_status)) & VIRTIO_STATUS_DRIVER_OK) != 0
    }
}

fn reset_pci_device_exact(common: *mut VirtioPciCommonCfg) -> InputDeviceStopReceiptV1 {
    if common.is_null() {
        return InputDeviceStopReceiptV1::default();
    }
    unsafe {
        // Modern PCI queues may not be disabled by writing queue_enable=0.
        // Reset the device, then observe the selected queue's reset value.
        ptr::write_volatile(addr_of_mut!((*common).device_status), 0);
        let mut status_reset = false;
        for _ in 0..64 {
            if ptr::read_volatile(addr_of!((*common).device_status)) == 0 {
                status_reset = true;
                break;
            }
            backoff_wait();
        }
        if !status_reset {
            return InputDeviceStopReceiptV1::default();
        }
        ptr::write_volatile(addr_of_mut!((*common).queue_select), 0);
        InputDeviceStopReceiptV1 {
            status_reset_confirmed: true,
            queue_quiesced: ptr::read_volatile(addr_of!((*common).queue_enable)) == 0,
        }
    }
}

fn setup_queue_mmio(
    regs: *mut VirtioMmioRegs,
    base_phys: u64,
    allow_access_platform: bool,
) -> u16 {
    unsafe {
        if !reset_mmio_device_exact(regs).complete() {
            crate::serial_println!("[VINPUT] mmio device_status reset timeout");
            return 0;
        }
        set_status_mmio(regs, VIRTIO_STATUS_ACKNOWLEDGE | VIRTIO_STATUS_DRIVER);
        let device_features = read_device_features_mmio(regs);
        if (device_features & VIRTIO_F_VERSION_1) == 0 {
            set_status_mmio(regs, VIRTIO_STATUS_FAILED);
            return 0;
        }
        let mut driver_features = VIRTIO_F_VERSION_1;
        if device_features & VIRTIO_F_ACCESS_PLATFORM != 0 {
            if allow_access_platform {
                driver_features |= VIRTIO_F_ACCESS_PLATFORM;
            } else {
                crate::serial_println!("[VINPUT] ACCESS_PLATFORM advertised but DMA unavailable");
                return 0;
            }
        }
        write_driver_features_mmio(regs, driver_features);
        set_status_mmio(regs, VIRTIO_STATUS_FEATURES_OK);
        let status = ptr::read_volatile(addr_of!((*regs).status));
        if (status & VIRTIO_STATUS_FEATURES_OK as u32) == 0 {
            crate::serial_println!(
                "[VINPUT] mmio features_ok rejected dev=0x{:x} drv=0x{:x}",
                device_features,
                driver_features
            );
            return 0;
        }
        ptr::write_volatile(addr_of_mut!((*regs).queue_sel), 0);
        let qmax = ptr::read_volatile(addr_of!((*regs).queue_num_max)) as u16;
        if qmax == 0 {
            return 0;
        }
        let qsz = core::cmp::min(qmax, INPUT_QUEUE_SIZE);
        ptr::write_volatile(addr_of_mut!((*regs).queue_num), qsz as u32);

        let desc_phys = base_phys;
        let desc_len = core::mem::size_of::<VirtqDesc>() as u64 * qsz as u64;
        let avail_off = align_up(desc_len, 2);
        let avail_len = vring_avail_len(qsz);
        let used_off = align_up(avail_off + avail_len, VRING_ALIGNMENT as u64);
        let avail_phys = base_phys + avail_off;
        let used_phys = base_phys + used_off;

        store_split_64(
            addr_of_mut!((*regs).queue_desc_low),
            addr_of_mut!((*regs).queue_desc_high),
            desc_phys,
        );
        store_split_64(
            addr_of_mut!((*regs).queue_avail_low),
            addr_of_mut!((*regs).queue_avail_high),
            avail_phys,
        );
        store_split_64(
            addr_of_mut!((*regs).queue_used_low),
            addr_of_mut!((*regs).queue_used_high),
            used_phys,
        );
        qsz
    }
}

fn enable_queue_mmio_exact(regs: *mut VirtioMmioRegs) -> bool {
    unsafe {
        ptr::write_volatile(addr_of_mut!((*regs).queue_ready), 1);
        if ptr::read_volatile(addr_of!((*regs).queue_ready)) != 1 {
            return false;
        }
        set_status_mmio(regs, VIRTIO_STATUS_DRIVER_OK);
        (ptr::read_volatile(addr_of!((*regs).status)) & VIRTIO_STATUS_DRIVER_OK as u32) != 0
    }
}

fn reset_mmio_device_exact(regs: *mut VirtioMmioRegs) -> InputDeviceStopReceiptV1 {
    if regs.is_null() {
        return InputDeviceStopReceiptV1::default();
    }
    unsafe {
        ptr::write_volatile(addr_of_mut!((*regs).status), 0);
        let mut status_reset = false;
        for _ in 0..64 {
            if ptr::read_volatile(addr_of!((*regs).status)) == 0 {
                status_reset = true;
                break;
            }
            backoff_wait();
        }
        if !status_reset {
            return InputDeviceStopReceiptV1::default();
        }
        ptr::write_volatile(addr_of_mut!((*regs).queue_sel), 0);
        InputDeviceStopReceiptV1 {
            status_reset_confirmed: true,
            queue_quiesced: ptr::read_volatile(addr_of!((*regs).queue_ready)) == 0,
        }
    }
}

fn read_device_features_mmio(regs: *mut VirtioMmioRegs) -> u64 {
    unsafe {
        ptr::write_volatile(addr_of_mut!((*regs).host_features_sel), 0);
        let lo = ptr::read_volatile(addr_of!((*regs).host_features)) as u64;
        ptr::write_volatile(addr_of_mut!((*regs).host_features_sel), 1);
        let hi = ptr::read_volatile(addr_of!((*regs).host_features)) as u64;
        ptr::write_volatile(addr_of_mut!((*regs).host_features_sel), 0);
        (hi << 32) | lo
    }
}

fn write_driver_features_mmio(regs: *mut VirtioMmioRegs, features: u64) {
    unsafe {
        ptr::write_volatile(addr_of_mut!((*regs).guest_features_sel), 0);
        ptr::write_volatile(addr_of_mut!((*regs).guest_features), features as u32);
        ptr::write_volatile(addr_of_mut!((*regs).guest_features_sel), 1);
        ptr::write_volatile(
            addr_of_mut!((*regs).guest_features),
            (features >> 32) as u32,
        );
        ptr::write_volatile(addr_of_mut!((*regs).guest_features_sel), 0);
    }
}

fn set_status_mmio(regs: *mut VirtioMmioRegs, bits: u8) {
    unsafe {
        let cur = ptr::read_volatile(addr_of!((*regs).status));
        ptr::write_volatile(addr_of_mut!((*regs).status), cur | bits as u32);
    }
}

fn set_status(common: *mut VirtioPciCommonCfg, bits: u8) {
    unsafe {
        let cur = ptr::read_volatile(addr_of!((*common).device_status));
        ptr::write_volatile(addr_of_mut!((*common).device_status), cur | bits);
    }
}

#[inline]
fn read_device_features(common: *mut VirtioPciCommonCfg) -> u64 {
    unsafe {
        ptr::write_volatile(addr_of_mut!((*common).device_feature_select), 0);
        let lo = ptr::read_volatile(addr_of!((*common).device_feature)) as u64;
        ptr::write_volatile(addr_of_mut!((*common).device_feature_select), 1);
        let hi = ptr::read_volatile(addr_of!((*common).device_feature)) as u64;
        (hi << 32) | lo
    }
}

#[inline]
fn write_driver_features(common: *mut VirtioPciCommonCfg, features: u64) {
    unsafe {
        ptr::write_volatile(addr_of_mut!((*common).driver_feature_select), 0);
        ptr::write_volatile(addr_of_mut!((*common).driver_feature), features as u32);
        ptr::write_volatile(addr_of_mut!((*common).driver_feature_select), 1);
        ptr::write_volatile(
            addr_of_mut!((*common).driver_feature),
            (features >> 32) as u32,
        );
    }
}

fn map_pci_regions(
    cfgs: &[BootVirtioPciConfig],
    caps: &[Capability],
    slot_base: usize,
    force_include: Option<bool>,
) -> Option<PciRegionMapping> {
    let mut common_ptr: *mut u8 = core::ptr::null_mut();
    let mut notify_ptr: *mut u8 = core::ptr::null_mut();
    let mut notify_mult = 0u32;
    let mut notify_len = 0u32;
    let mut isr_ptr: Option<*mut u8> = None;
    let mut device_cfg_ptr: Option<*mut u8> = None;
    let mut mapped_count = 0usize;

    for cfg in cfgs {
        let cap_idx = cfg.cap_index as usize;
        if cap_idx >= caps.len() && cfg.cap_index != u16::MAX {
            continue;
        }
        let cap_index = cfg.cap_index;
        let cap_mode = cap_index_mode_for_bar(cfgs, caps, cfg.bar);
        let cap_index_includes_offset = match force_include {
            Some(v) => v,
            None => matches!(cap_mode, CapIndexMode::Includes),
        };
        let effective_len = effective_cfg_length(cfg, cfgs);
        let map_len = if cfg.cfg_type == 2 && cfg.length == 0 {
            0
        } else {
            effective_len
        };
        match cfg.cfg_type {
            1 => {
                let slot = slot_base + mapped_count;
                let region = map_region(
                    caps,
                    cap_index,
                    cap_index_includes_offset,
                    cfg.offset,
                    map_len,
                    slot,
                    "common",
                )?;
                common_ptr = region.ptr;
                mapped_count = mapped_count.saturating_add(region.pages);
                if mapped_count > PCI_MMIO_SLOTS_PER_DEVICE {
                    crate::serial_println!(
                        "[VINPUT] map_region common overflow slots={} used={}",
                        PCI_MMIO_SLOTS_PER_DEVICE,
                        mapped_count
                    );
                    return None;
                }
            }
            2 => {
                let slot = slot_base + mapped_count;
                let region = map_region(
                    caps,
                    cap_index,
                    cap_index_includes_offset,
                    cfg.offset,
                    map_len,
                    slot,
                    "notify",
                )?;
                notify_ptr = region.ptr;
                notify_len = region.len;
                notify_mult = cfg.notify_off_multiplier;
                mapped_count = mapped_count.saturating_add(region.pages);
                if mapped_count > PCI_MMIO_SLOTS_PER_DEVICE {
                    crate::serial_println!(
                        "[VINPUT] map_region notify overflow slots={} used={}",
                        PCI_MMIO_SLOTS_PER_DEVICE,
                        mapped_count
                    );
                    return None;
                }
            }
            3 => {
                if let Some(region) = map_region(
                    caps,
                    cap_index,
                    cap_index_includes_offset,
                    cfg.offset,
                    map_len,
                    slot_base + mapped_count,
                    "isr",
                ) {
                    isr_ptr = Some(region.ptr);
                    mapped_count = mapped_count.saturating_add(region.pages);
                    if mapped_count > PCI_MMIO_SLOTS_PER_DEVICE {
                        crate::serial_println!(
                            "[VINPUT] map_region isr overflow slots={} used={}",
                            PCI_MMIO_SLOTS_PER_DEVICE,
                            mapped_count
                        );
                        return None;
                    }
                }
            }
            4 => {
                if let Some(region) = map_region(
                    caps,
                    cap_index,
                    cap_index_includes_offset,
                    cfg.offset,
                    map_len,
                    slot_base + mapped_count,
                    "device",
                ) {
                    device_cfg_ptr = Some(region.ptr);
                    mapped_count = mapped_count.saturating_add(region.pages);
                    if mapped_count > PCI_MMIO_SLOTS_PER_DEVICE {
                        crate::serial_println!(
                            "[VINPUT] map_region device overflow slots={} used={}",
                            PCI_MMIO_SLOTS_PER_DEVICE,
                            mapped_count
                        );
                        return None;
                    }
                }
            }
            _ => {}
        }
    }
    if common_ptr.is_null() || notify_ptr.is_null() {
        return None;
    }
    Some((
        common_ptr as *mut VirtioPciCommonCfg,
        notify_ptr,
        notify_mult,
        notify_len,
        isr_ptr,
        device_cfg_ptr,
    ))
}
