use super::*;
use kagiroi_compat_rt as lc;

#[derive(Debug, Clone, Default)]
pub struct PciConfigLayout {
    pub common_cfg: Option<PciCapabilityInfo>,
    pub notify_cfg: Option<PciNotifyInfo>,
    pub device_cfg: Option<PciCapabilityInfo>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PciCapabilityInfo {
    pub cap_index: u16,
    pub bar: u8,
    pub offset: u32,
    pub length: u32,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PciNotifyInfo {
    pub base: PciCapabilityInfo,
    pub notify_off_multiplier: u32,
}

impl PciConfigLayout {
    pub(super) fn from_boot_config(configs: &[abi::virtio::BootVirtioPciConfig]) -> Self {
        let mut layout = PciConfigLayout::default();
        for cfg in configs {
            let info = PciCapabilityInfo {
                cap_index: cfg.cap_index,
                bar: cfg.bar,
                offset: cfg.offset,
                length: cfg.length,
            };
            match cfg.cfg_type {
                abi::virtio::VIRTIO_PCI_CAP_COMMON_CFG => layout.common_cfg = Some(info),
                abi::virtio::VIRTIO_PCI_CAP_NOTIFY_CFG => {
                    layout.notify_cfg = Some(PciNotifyInfo {
                        base: info,
                        notify_off_multiplier: cfg.notify_off_multiplier,
                    });
                }
                abi::virtio::VIRTIO_PCI_CAP_DEVICE_CFG => layout.device_cfg = Some(info),
                _ => {}
            }
        }
        layout
    }
}

#[allow(
    dead_code,
    reason = "exact identities remain retained as close and recovery provenance"
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ExactConfigCapIdentityV1 {
    res_id: u32,
    rights: u32,
    mac: u64,
}

impl ExactConfigCapIdentityV1 {
    fn from_cap(cap: &Capability) -> Self {
        unsafe {
            Self {
                res_id: ptr::read_unaligned(ptr::addr_of!(cap.res_id)),
                rights: ptr::read_unaligned(ptr::addr_of!(cap.rights)),
                mac: ptr::read_unaligned(ptr::addr_of!(cap.mac)),
            }
        }
    }
}

#[allow(
    dead_code,
    reason = "exact capability identities remain attached to the live mapping or rollback quarantine"
)]
struct TransportConfigMappingReceiptV1 {
    base_uva: usize,
    mapped_len: usize,
    page_caps: Vec<ExactConfigCapIdentityV1>,
    active: bool,
}

impl TransportConfigMappingReceiptV1 {
    fn close_exact(&mut self) -> Result<()> {
        if !self.active || self.base_uva == 0 || self.mapped_len == 0 {
            return Err(Error::InvalidArgument);
        }
        lc::sys_munmap(self.base_uva, self.mapped_len)?;
        self.active = false;
        Ok(())
    }
}

pub(super) struct VirtioPciRegs {
    common: *mut VirtioPciCommonCfg,
    notify_base: *mut u8,
    notify_multiplier: u32,
    notify_length: u32,
    // Read only where the home extent is admitted: on the target and in tests.
    #[cfg_attr(
        not(any(test, all(target_arch = "aarch64", target_os = "none"))),
        allow(dead_code)
    )]
    capacity_words: Option<*const u32>,
    config_mapping: Option<TransportConfigMappingReceiptV1>,
}

impl VirtioPciRegs {
    pub(super) fn map(ctx: &VirtioBlkDeviceCtx, caps: &[Capability]) -> Result<Self> {
        if let Some(bound) = ctx.bound {
            let entry = bound.entry();
            if !entry.matches_descriptor(bound.window()) {
                return Err(Error::PermissionDenied);
            }
            let base = usize::try_from(entry.virtual_start).map_err(|_| Error::InvalidArgument)?;
            let pointer = |offset: u32| {
                base.checked_add(offset as usize)
                    .ok_or(Error::InvalidArgument)
            };
            return Ok(Self {
                common: pointer(entry.common_offset)? as *mut VirtioPciCommonCfg,
                notify_base: pointer(entry.notify_offset)? as *mut u8,
                notify_multiplier: entry.notify_multiplier,
                notify_length: entry.notify_len,
                capacity_words: Some(pointer(entry.device_offset)? as *const u32)
                    .filter(|p| p.is_aligned() && entry.device_len >= 8),
                config_mapping: None,
            });
        }
        let layout = &ctx.layout;
        let common_info = layout.common_cfg.ok_or(Error::NotFound)?;
        let notify_info = layout.notify_cfg.ok_or(Error::NotFound)?;
        let common = resolve_config_region(
            caps,
            common_info,
            core::mem::size_of::<VirtioPciCommonCfg>(),
            core::mem::align_of::<VirtioPciCommonCfg>(),
        )?;
        let notify = resolve_config_region(
            caps,
            notify_info.base,
            core::mem::size_of::<u16>(),
            core::mem::align_of::<u16>(),
        )?;
        // Older diagnostic devices may supply no block configuration window.
        // Existing commands can still run, but cannot expose a home extent.
        let device = layout
            .device_cfg
            .and_then(|cfg| resolve_config_region(caps, cfg, 8, 4).ok());
        let mut page_indices: Vec<usize> = Vec::new();
        for page_index in [
            Some(common.cap_page_idx),
            Some(notify.cap_page_idx),
            device.as_ref().map(|cfg| cfg.cap_page_idx),
        ]
        .into_iter()
        .flatten()
        {
            if !page_indices.contains(&page_index) {
                page_indices.push(page_index);
            }
        }
        if page_indices.is_empty() {
            return Err(Error::NotFound);
        }

        let mut map_caps = Vec::new();
        let mut identities = Vec::new();
        map_caps
            .try_reserve_exact(page_indices.len())
            .map_err(|_| Error::IOError)?;
        identities
            .try_reserve_exact(page_indices.len())
            .map_err(|_| Error::IOError)?;
        for page_index in page_indices.iter().copied() {
            let cap = *caps.get(page_index).ok_or(Error::NotFound)?;
            let res = ResId(cap.res_id);
            let rights = Rights::from_bits_truncate(cap.rights);
            if res.ty() != 0x3 || !rights.contains(Rights::R | Rights::W | Rights::M) {
                return Err(Error::PermissionDenied);
            }
            map_caps.push(cap);
            identities.push(ExactConfigCapIdentityV1::from_cap(&cap));
        }

        let common_ptr = config_region_ptr(&page_indices, common)? as *mut VirtioPciCommonCfg;
        let notify_ptr = config_region_ptr(&page_indices, notify)?;
        let capacity_words = device
            .map(|cfg| config_region_ptr(&page_indices, cfg))
            .transpose()?
            .map(|p| p.cast::<u32>() as *const u32);
        let page_remaining = 4096u32 - (notify_info.base.offset & 0x0fff);
        let notify_len = cmp::min(notify_info.base.length, page_remaining);
        let notify_multiplier = notify_info.notify_off_multiplier;
        let mapped_len = map_caps
            .len()
            .checked_mul(4096)
            .ok_or(Error::InvalidArgument)?;
        // One kernel MapLeafTransaction publishes the complete config view or
        // none of it; no partially mapped prefix can escape this call.
        lc::sys_exo_map_caps(
            map_caps.as_ptr() as usize,
            map_caps.len(),
            pci_base()?,
            Perm::R | Perm::W | Perm::UC,
        )?;

        Ok(Self {
            common: common_ptr,
            notify_base: notify_ptr,
            notify_multiplier,
            notify_length: notify_len,
            capacity_words,
            config_mapping: Some(TransportConfigMappingReceiptV1 {
                base_uva: pci_base()?,
                mapped_len,
                page_caps: identities,
                active: true,
            }),
        })
    }

    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    pub(super) fn capacity_sectors(&self) -> Result<u64> {
        let device = self.capacity_words.ok_or(Error::NotFound)?;
        // The device may reconfigure between the two little-endian MMIO reads.
        for _ in 0..8 {
            let generation = self.read_config_generation();
            let lo = u32::from_le(unsafe { core::ptr::read_volatile(device) });
            let hi = u32::from_le(unsafe { core::ptr::read_volatile(device.add(1)) });
            if generation == self.read_config_generation() {
                return Ok(u64::from(lo) | (u64::from(hi) << 32));
            }
        }
        Err(Error::WouldBlock)
    }

    pub(super) fn reset(&mut self) -> Result<()> {
        unsafe {
            ptr::write_volatile(&mut (*self.common).device_status, 0);
        }
        for _ in 0..1024 {
            if self.read_device_status() == 0 {
                self.log_status("reset");
                return Ok(());
            }
            core::hint::spin_loop();
        }
        Err(Error::IOError)
    }

    pub(super) fn accept_driver(&mut self) -> Result<()> {
        self.set_status_bits_exact(VIRTIO_STATUS_ACKNOWLEDGE)?;
        self.set_status_bits_exact(VIRTIO_STATUS_DRIVER)
    }

    pub(super) fn set_status_bits_exact(&mut self, bits: u32) -> Result<()> {
        unsafe {
            let status = ptr::read_volatile(&(*self.common).device_status);
            let expected = status | (bits as u8);
            ptr::write_volatile(&mut (*self.common).device_status, expected);
            if ptr::read_volatile(&(*self.common).device_status) != expected {
                return Err(Error::IOError);
            }
        }
        self.log_status("set_status_bits");
        Ok(())
    }

    pub(super) fn read_device_features(&mut self) -> u64 {
        unsafe {
            ptr::write_volatile(&mut (*self.common).device_feature_select, 0);
            let low = ptr::read_volatile(&(*self.common).device_feature) as u64;
            ptr::write_volatile(&mut (*self.common).device_feature_select, 1);
            let high = ptr::read_volatile(&(*self.common).device_feature) as u64;
            (high << 32) | low
        }
    }

    pub(super) fn write_driver_features(&mut self, features: u64) {
        unsafe {
            ptr::write_volatile(&mut (*self.common).driver_feature_select, 0);
            ptr::write_volatile(&mut (*self.common).driver_feature, features as u32);
            ptr::write_volatile(&mut (*self.common).driver_feature_select, 1);
            ptr::write_volatile(&mut (*self.common).driver_feature, (features >> 32) as u32);
        }
        self.log_status("write_driver_features");
    }

    pub(super) fn prepare_queue_index(&mut self, index: u16) -> Result<u16> {
        unsafe {
            ptr::write_volatile(&mut (*self.common).queue_select, index);
            if ptr::read_volatile(&(*self.common).queue_select) != index {
                return Err(Error::IOError);
            }
            let max = ptr::read_volatile(&(*self.common).queue_size);
            if max == 0 {
                return Err(Error::InvalidArgument);
            }
            let limited = cmp::min(max, MAX_QUEUE_DEPTH as u16);
            ptr::write_volatile(&mut (*self.common).queue_size, limited);
            if ptr::read_volatile(&(*self.common).queue_size) != limited {
                return Err(Error::IOError);
            }
            self.log_status("prepare_queue_index");
            Ok(limited)
        }
    }

    pub(super) fn select_queue(&self, index: u16) -> Result<()> {
        unsafe {
            ptr::write_volatile(&mut (*self.common).queue_select, index);
            if ptr::read_volatile(&(*self.common).queue_select) != index {
                return Err(Error::IOError);
            }
        }
        Ok(())
    }

    pub(super) fn program_queue(&mut self, queue: &VirtioQueue) -> Result<()> {
        unsafe {
            store_split_64(
                &mut (*self.common).queue_desc_lo,
                &mut (*self.common).queue_desc_hi,
                queue.desc_phys,
            );
            store_split_64(
                &mut (*self.common).queue_avail_lo,
                &mut (*self.common).queue_avail_hi,
                queue.avail_phys,
            );
            store_split_64(
                &mut (*self.common).queue_used_lo,
                &mut (*self.common).queue_used_hi,
                queue.used_phys,
            );
        }
        if self.read_queue_desc_phys() != queue.desc_phys
            || self.read_queue_avail_phys() != queue.avail_phys
            || self.read_queue_used_phys() != queue.used_phys
            || self.read_queue_size() != queue.len
        {
            return Err(Error::IOError);
        }
        Ok(())
    }

    /// Virtio PCI queue_enable is one-way for the lifetime of a device
    /// activation. A queue is disabled only by resetting device_status to 0.
    pub(super) fn enable_queue(&mut self) -> Result<()> {
        unsafe {
            ptr::write_volatile(&mut (*self.common).queue_enable, 1);
            let confirm = ptr::read_volatile(&(*self.common).queue_enable);
            if confirm != 1 {
                let mut msg: String<112> = String::new();
                let _ = write!(
                    msg,
                    "[STORAGEOS] queue_enable mismatch wrote={} read={}",
                    1, confirm
                );
                log_str(msg.as_str());
                return Err(Error::IOError);
            }
        }
        Ok(())
    }

    pub(super) fn validate_queue_disabled(&self) -> Result<()> {
        if self.read_queue_enable() != 0 {
            return Err(Error::IOError);
        }
        Ok(())
    }

    pub(super) fn read_queue_enable(&self) -> u16 {
        unsafe { ptr::read_volatile(&(*self.common).queue_enable) }
    }

    pub(super) fn read_queue_size(&self) -> u16 {
        unsafe { ptr::read_volatile(&(*self.common).queue_size) }
    }

    pub(super) fn read_config_generation(&self) -> u8 {
        unsafe { ptr::read_volatile(&(*self.common).config_generation) }
    }

    pub(super) fn read_device_status(&self) -> u8 {
        unsafe { ptr::read_volatile(&(*self.common).device_status) }
    }

    pub(super) fn read_queue_select(&self) -> u16 {
        unsafe { ptr::read_volatile(&(*self.common).queue_select) }
    }

    pub(super) fn read_queue_msix_vector(&self) -> u16 {
        unsafe { ptr::read_volatile(&(*self.common).queue_msix_vector) }
    }

    pub(super) fn read_msix_config(&self) -> u16 {
        unsafe { ptr::read_volatile(&(*self.common).msix_config) }
    }

    pub(super) fn read_queue_desc_phys(&self) -> u64 {
        unsafe {
            load_split_64(
                &(*self.common).queue_desc_lo as *const u32,
                &(*self.common).queue_desc_hi as *const u32,
            )
        }
    }

    pub(super) fn read_queue_avail_phys(&self) -> u64 {
        unsafe {
            load_split_64(
                &(*self.common).queue_avail_lo as *const u32,
                &(*self.common).queue_avail_hi as *const u32,
            )
        }
    }

    pub(super) fn read_queue_used_phys(&self) -> u64 {
        unsafe {
            load_split_64(
                &(*self.common).queue_used_lo as *const u32,
                &(*self.common).queue_used_hi as *const u32,
            )
        }
    }

    pub(super) fn queue_notify_offset(&self) -> u16 {
        unsafe { ptr::read_volatile(&(*self.common).queue_notify_off) }
    }

    pub(super) fn notify_ptr_checked(&self, offset: u16) -> Result<*mut u16> {
        let offset_bytes = (offset as usize)
            .checked_mul(self.notify_multiplier as usize)
            .ok_or(Error::InvalidArgument)?;
        let end = offset_bytes
            .checked_add(core::mem::size_of::<u16>())
            .ok_or(Error::InvalidArgument)?;
        if self.notify_base.is_null() || end > self.notify_length as usize {
            return Err(Error::InvalidArgument);
        }
        let address = (self.notify_base as usize)
            .checked_add(offset_bytes)
            .ok_or(Error::InvalidArgument)?;
        if address % core::mem::align_of::<u16>() != 0 {
            return Err(Error::InvalidArgument);
        }
        Ok(address as *mut u16)
    }

    pub(super) fn validate_unbound_interrupt_state(&self) -> Result<()> {
        if self.read_queue_msix_vector() != 0xFFFF || self.read_msix_config() != 0xFFFF {
            return Err(Error::PermissionDenied);
        }
        Ok(())
    }

    pub(super) fn validate_features_ok(&self) -> Result<()> {
        let status = self.read_device_status();
        let expected =
            (VIRTIO_STATUS_ACKNOWLEDGE | VIRTIO_STATUS_DRIVER | VIRTIO_STATUS_FEATURES_OK) as u8;
        if status != expected {
            return Err(Error::IOError);
        }
        Ok(())
    }

    pub(super) fn validate_driver_ok(&self) -> Result<()> {
        let expected = (VIRTIO_STATUS_ACKNOWLEDGE
            | VIRTIO_STATUS_DRIVER
            | VIRTIO_STATUS_FEATURES_OK
            | VIRTIO_STATUS_DRIVER_OK) as u8;
        if self.read_device_status() != expected {
            return Err(Error::IOError);
        }
        Ok(())
    }

    pub(super) fn close_config_mappings_exact(&mut self) -> Result<()> {
        if let Some(mapping) = &mut self.config_mapping {
            mapping.close_exact()?;
        }
        // The parent owns a projected window. Retire only this local view.
        self.common = ptr::null_mut();
        self.notify_base = ptr::null_mut();
        Ok(())
    }

    pub(super) fn log_queue_registers(&self, device_id: u16, queue: &VirtioQueue, notify_off: u16) {
        if !crate::VERBOSE_LOG_ENABLED {
            return;
        }
        let mut msg: String<160> = String::new();
        let _ = write!(
            msg,
            "[STORAGEOS] queue regs did=0x{:04x} desc=0x{:x} avail=0x{:x} used=0x{:x} notify_off={}",
            device_id, queue.desc_phys, queue.avail_phys, queue.used_phys, notify_off
        );
        log_str(msg.as_str());
    }

    pub(super) fn log_status(&self, label: &str) {
        if !crate::VERBOSE_LOG_ENABLED {
            return;
        }
        let status = self.read_device_status();
        let cfg_gen = self.read_config_generation();
        let mut msg: String<160> = String::new();
        let _ = write!(
            msg,
            "[STORAGEOS] status {} value=0x{:02x} cfg_gen=0x{:02x}",
            label, status, cfg_gen
        );
        log_str(msg.as_str());
    }
}

pub(super) fn log_queue_ready(
    device_id: u16,
    queue_len: u16,
    notify_off: u16,
    dma_caps: &[Capability],
    queue_dma_cap: Option<&Capability>,
) {
    let mut msg: String<160> = String::new();
    let _ = write!(
        msg,
        "[STORAGEOS] virtio queue ready did=0x{:04x} len={} notify_off={}",
        device_id, queue_len, notify_off
    );
    log_str(msg.as_str());

    if let Some(cap) = queue_dma_cap {
        let mut dma_msg: String<128> = String::new();
        let dma_res = cap.res_id;
        let dma_rights = cap.rights;
        let _ = write!(
            dma_msg,
            "[STORAGEOS] vring dma cap res=0x{:08x} rights=0x{:x}",
            dma_res, dma_rights
        );
        log_str(dma_msg.as_str());
    }

    for (idx, cap) in dma_caps.iter().enumerate() {
        let res_raw = cap.res_id;
        let rights = cap.rights;
        let res = ResId(res_raw);
        let mut dma_msg: String<128> = String::new();
        let _ = write!(
            dma_msg,
            "[STORAGEOS] vring dma page{} res=0x{:08x} rights=0x{:x}",
            idx, res.0, rights
        );
        log_str(dma_msg.as_str());
    }
}

#[repr(C)]
struct VirtioPciCommonCfg {
    device_feature_select: u32,
    device_feature: u32,
    driver_feature_select: u32,
    driver_feature: u32,
    msix_config: u16,
    num_queues: u16,
    device_status: u8,
    config_generation: u8,
    queue_select: u16,
    queue_size: u16,
    queue_msix_vector: u16,
    queue_enable: u16,
    queue_notify_off: u16,
    queue_desc_lo: u32,
    queue_desc_hi: u32,
    queue_avail_lo: u32,
    queue_avail_hi: u32,
    queue_used_lo: u32,
    queue_used_hi: u32,
}

#[derive(Clone, Copy)]
struct ResolvedConfigRegionV1 {
    cap_page_idx: usize,
    page_offset: usize,
}

fn resolve_config_region(
    caps: &[Capability],
    info: PciCapabilityInfo,
    required_len: usize,
    required_align: usize,
) -> Result<ResolvedConfigRegionV1> {
    if required_len == 0 || required_align == 0 || info.length < required_len as u32 {
        return Err(Error::InvalidArgument);
    }
    let page_offset = info.offset as usize & 0x0fff;
    if page_offset % required_align != 0 {
        return Err(Error::InvalidArgument);
    }
    if page_offset
        .checked_add(required_len)
        .filter(|end| *end <= 4096)
        .is_none()
    {
        return Err(Error::InvalidArgument);
    }
    Ok(ResolvedConfigRegionV1 {
        cap_page_idx: resolve_cap_page_index(caps, info.cap_index, info.offset)?,
        page_offset,
    })
}

fn config_region_ptr(page_indices: &[usize], region: ResolvedConfigRegionV1) -> Result<*mut u8> {
    let slot = page_indices
        .iter()
        .position(|page_index| *page_index == region.cap_page_idx)
        .ok_or(Error::NotFound)?;
    let slot_offset = slot.checked_mul(4096).ok_or(Error::InvalidArgument)?;
    let address = pci_base()?
        .checked_add(slot_offset)
        .and_then(|base| base.checked_add(region.page_offset))
        .ok_or(Error::InvalidArgument)?;
    Ok(address as *mut u8)
}

fn resolve_cap_page_index(caps: &[Capability], cap_index: u16, offset: u32) -> Result<usize> {
    if cap_index == u16::MAX {
        return Err(Error::InvalidArgument);
    }
    let base_idx = cap_index as usize;
    if base_idx >= caps.len() {
        let mut msg: String<160> = String::new();
        let _ = write!(
            msg,
            "[STORAGEOS] resolve_cap_page_index failed cap_index={} caps_len={} offset=0x{:x} err=out_of_range",
            cap_index,
            caps.len(),
            offset
        );
        log_str(msg.as_str());
        return Err(Error::InvalidArgument);
    }
    let res_id = unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(caps[base_idx].res_id)) };
    let res = ResId(res_id);
    if res.ty() != 0x3 {
        let mut msg: String<176> = String::new();
        let _ = write!(
            msg,
            "[STORAGEOS] resolve_cap_page_index failed cap_index={} res=0x{:08x} ty=0x{:x} offset=0x{:x} err=non_mmio",
            cap_index,
            res.0,
            res.ty(),
            offset
        );
        log_str(msg.as_str());
        return Err(Error::InvalidArgument);
    }
    // BootInfo cap_index is the producer-issued identity of the page that
    // contains this range. Never infer a neighbouring PFN from BAR offset.
    Ok(base_idx)
}

#[cfg(test)]
mod tests {
    use super::*;

    impl VirtioPciRegs {
        /// The registers of a device that is plain memory at `common`.
        pub(in crate::virtio_device) fn over_memory(
            common: *mut u8,
            doorbell: *mut u8,
            doorbell_len: u32,
        ) -> Self {
            let mut regs = notify_regs(doorbell as usize, doorbell_len, 4);
            regs.common = common.cast();
            regs
        }
    }

    fn notify_regs(base: usize, length: u32, multiplier: u32) -> VirtioPciRegs {
        VirtioPciRegs {
            common: core::ptr::null_mut(),
            notify_base: base as *mut u8,
            notify_multiplier: multiplier,
            notify_length: length,
            capacity_words: None,
            config_mapping: Some(TransportConfigMappingReceiptV1 {
                base_uva: 1,
                mapped_len: 4096,
                page_caps: Vec::new(),
                active: true,
            }),
        }
    }

    #[test]
    fn notify_pointer_accepts_exact_declared_span() {
        let regs = notify_regs(0x1000, 10, 4);
        assert_eq!(
            regs.notify_ptr_checked(2).expect("last complete register") as usize,
            0x1008
        );
    }

    #[test]
    fn notify_pointer_rejects_register_past_declared_span() {
        let regs = notify_regs(0x1000, 9, 4);
        assert_eq!(regs.notify_ptr_checked(2), Err(Error::InvalidArgument));
    }

    #[test]
    fn notify_pointer_uses_zero_multiplier_exactly() {
        let regs = notify_regs(0x1000, 2, 0);
        assert_eq!(
            regs.notify_ptr_checked(u16::MAX)
                .expect("zero multiplier points at capability base") as usize,
            0x1000
        );
    }

    #[test]
    fn notify_pointer_rejects_unaligned_register() {
        let regs = notify_regs(0x1001, 2, 0);
        assert_eq!(regs.notify_ptr_checked(0), Err(Error::InvalidArgument));
    }

    #[test]
    fn exact_config_cap_index_never_walks_neighboring_pfns() {
        let mut caps = [Capability::default(); 3];
        caps[1].res_id = ResId::make(0x3, 0x1234).0;
        assert_eq!(resolve_cap_page_index(&caps, 1, 0x3000), Ok(1));
        assert_eq!(
            resolve_cap_page_index(&caps, 0, 0),
            Err(Error::InvalidArgument)
        );
        assert_eq!(
            resolve_cap_page_index(&caps, u16::MAX, 0),
            Err(Error::InvalidArgument)
        );
    }
}
