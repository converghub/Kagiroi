use core::ptr::{self, addr_of, addr_of_mut};

use super::{
    DeviceInfo, PciNotifyAddressErrorV1, QueueLayout, Transport, TransportError, TransportKind,
    VirtioPciCommonCfg, validate_pci_notify_address_v1,
};
use abi::virtio::{
    BootVirtioDevice, BootVirtioPciConfig, VIRTIO_DEVICE_FLAG_HAS_MODERN, VIRTIO_PCI_CAP_MSIX_CFG,
    VIRTIO_PCI_CAP_PCI_CFG,
};
use kagiroi_compat_rt::sys_munmap;
use libos_common::cap::{Capability, Perm, Rights};

// Note: choose a UVA range that does not overlap vring buffers (VRING_UVA_BASE = 0x3200_0000_0)
#[cfg(target_arch = "aarch64")]
const PCI_MMIO_BASE: usize = 0x0000_0003_2e00_0000;
#[cfg(not(target_arch = "aarch64"))]
const PCI_MMIO_BASE: usize = 0x0000_0003_4000_0000;
const PCI_MMIO_STRIDE: usize = 0x0000_0000_0000_1000; // 4 KiB per region
const MAX_MAPPED_REGIONS: usize = 6; // common + notify + isr + device + msix_table + pci_cfg
const DEFAULT_MSIX_VECTOR: u16 = 43;
const ENABLE_MSIX: bool = true;
const DEFAULT_APIC_ID: u8 = 0;
const MSIX_DISABLE: u16 = 0xFFFF;
const PCI_STATUS_OFFSET: u16 = 0x06;
const PCI_COMMAND_OFFSET: u16 = 0x04;
const PCI_CAP_PTR_OFFSET: u16 = 0x34;
const PCI_STATUS_CAP_LIST: u16 = 1 << 4;
const PCI_COMMAND_INT_DISABLE: u16 = 1 << 10;
const PCI_CAP_ID_MSI: u8 = 0x05;
const PCI_CAP_ID_MSIX: u8 = 0x11;
const MSIX_CONFIG_BLOCKING_REASON: &str = "pci_msix_verified_config_receipt_required";
const RESET_READBACK_SPINS: usize = 256;

const fn notify_address_error_message_v1(error: PciNotifyAddressErrorV1) -> &'static str {
    match error {
        PciNotifyAddressErrorV1::BaseUnavailable => "PCI notify base is unavailable",
        PciNotifyAddressErrorV1::InvalidMultiplier => "PCI notify multiplier is invalid",
        PciNotifyAddressErrorV1::ArithmeticOverflow => "PCI notify address arithmetic overflow",
        PciNotifyAddressErrorV1::OutsideCapabilityWindow => {
            "PCI notify access exceeds mapped capability window"
        }
        PciNotifyAddressErrorV1::MisalignedU16 => "PCI notify address is not 16-bit aligned",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InterruptMode {
    Msi,
    Msix,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MsixTableEntrySnapshotV1 {
    addr_lo: u32,
    addr_hi: u32,
    data: u32,
    vector_ctrl: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MsixRoutingReceiptV1 {
    queue_entry: u16,
    config_entry: u16,
    addr_lo: u32,
    data: u32,
    queue_before: MsixTableEntrySnapshotV1,
    config_before: Option<MsixTableEntrySnapshotV1>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MsixConfigReceiptV1 {
    routing: MsixRoutingReceiptV1,
    capability_offset: u16,
    control_before: u16,
    control_after: u16,
    command_before: u16,
    command_after: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MsiConfigReceiptV1 {
    capability_offset: u16,
    data_offset: u16,
    is_64: bool,
    control_before: u16,
    control_after: u16,
    command_before: u16,
    command_after: u16,
    addr_lo_before: u32,
    addr_hi_before: u32,
    data_before: u16,
}

#[derive(Clone, Copy)]
struct MappedRegion {
    cap_index: u16,
    base_uva: usize,
}

#[derive(Clone, Copy)]
struct MappedWindowV1 {
    base: *mut u8,
    available: usize,
}

#[repr(C)]
struct MsixTableEntry {
    addr_lo: u32,
    addr_hi: u32,
    data: u32,
    vector_ctrl: u32,
}

#[derive(Clone, Copy)]
struct MsixTable {
    base: *mut MsixTableEntry,
    entries: usize,
}

#[derive(Clone, Copy)]
struct PciConfigSpace {
    base: *mut u8,
    length: usize,
}

impl Default for MappedRegion {
    fn default() -> Self {
        Self {
            cap_index: u16::MAX,
            base_uva: 0,
        }
    }
}

#[derive(Clone, Copy)]
struct PciMappingQuarantineV1 {
    _mapped: [MappedRegion; MAX_MAPPED_REGIONS],
    _mapped_count: usize,
}

static PCI_MAPPING_QUARANTINE: spin::Mutex<Option<PciMappingQuarantineV1>> = spin::Mutex::new(None);

pub struct PciModernTransport {
    common_cfg: *mut VirtioPciCommonCfg,
    notify_base: *mut u8,
    notify_off_multiplier: u32,
    notify_length: usize,
    isr_status: *mut u8,
    device_cfg: *mut u8,
    mapped: [MappedRegion; MAX_MAPPED_REGIONS],
    mapped_count: usize,
    mmio_cap_index: u16,
    mmio_capability: Capability,
    device_info: DeviceInfo,
    status_cache: u8,
    notify_debug_count: u32,
    msix_table: Option<MsixTable>,
    queue_msix_entry: u16,
    config_msix_entry: u16,
    pci_cfg: Option<PciConfigSpace>,
    irq_mode: Option<InterruptMode>,
    pending_msix_routing: Option<MsixRoutingReceiptV1>,
    msix_receipt: Option<MsixConfigReceiptV1>,
    msi_receipt: Option<MsiConfigReceiptV1>,
}

impl PciModernTransport {
    pub fn try_new(
        device: &BootVirtioDevice,
        configs: &[BootVirtioPciConfig],
        cap_array: &[Capability],
    ) -> Result<Self, TransportError> {
        // An unresolved constructor mapping owns address-space authority.
        // Reject before validation or mapping so no later candidate can
        // overlap or obscure that custody.
        if PCI_MAPPING_QUARANTINE.lock().is_some() {
            return Err(TransportError::MapFailed);
        }
        if (device.capability_flags & VIRTIO_DEVICE_FLAG_HAS_MODERN) == 0 {
            return Err(TransportError::Unsupported(
                "virtio PCI modern capability flag not set",
            ));
        }
        if configs.is_empty() {
            return Err(TransportError::Unsupported(
                "virtio PCI modern configs missing",
            ));
        }

        let mut mapped = [MappedRegion::default(); MAX_MAPPED_REGIONS];
        let mut mapped_count = 0usize;
        macro_rules! abort_pci_mapping {
            ($error:expr) => {{
                let mut rollback_failed = false;
                while mapped_count != 0 {
                    let index = mapped_count - 1;
                    let mapping = mapped[index];
                    if mapping.base_uva == 0 || sys_munmap(mapping.base_uva, 4096).is_err() {
                        rollback_failed = true;
                        break;
                    }
                    mapped[index] = MappedRegion::default();
                    mapped_count = index;
                }
                if rollback_failed {
                    let quarantined = PciMappingQuarantineV1 {
                        _mapped: mapped,
                        _mapped_count: mapped_count,
                    };
                    let mut slot = PCI_MAPPING_QUARANTINE.lock();
                    assert!(
                        slot.is_none(),
                        "PCI mapping quarantine admission invariant violated"
                    );
                    *slot = Some(quarantined);
                    return Err(TransportError::MapFailed);
                }
                return Err($error);
            }};
        }
        macro_rules! map_pci_region {
            ($cap:expr, $cap_idx:expr, $offset:expr) => {{
                match map_region($cap, $cap_idx, $offset, &mut mapped, &mut mapped_count) {
                    Ok(base) => base,
                    Err(error) => abort_pci_mapping!(error),
                }
            }};
        }

        let mut common_cfg_ptr: *mut VirtioPciCommonCfg = ptr::null_mut();
        let mut notify_base: *mut u8 = ptr::null_mut();
        let mut notify_off_multiplier = 0u32;
        let mut notify_length = 0usize;
        let mut isr_status_ptr: *mut u8 = ptr::null_mut();
        let mut device_cfg_ptr: *mut u8 = ptr::null_mut();
        let mut mmio_cap_index = u16::MAX;
        let mut mmio_capability = Capability::default();
        let mut msix_table: Option<MsixTable> = None;
        let mut pci_cfg: Option<PciConfigSpace> = None;

        for cfg in configs {
            crate::serial_println!(
                "[VIRTIO] pci cfg type=0x{:02x} cap_idx={} bar={} offset=0x{:x} length=0x{:x}",
                cfg.cfg_type,
                cfg.cap_index,
                cfg.bar,
                cfg.offset,
                cfg.length
            );
            if (cfg.cap_index as usize) >= cap_array.len() && cfg.cap_index != u16::MAX {
                abort_pci_mapping!(TransportError::Unsupported(
                    "virtio PCI config references out-of-range capability index",
                ));
            }
            let cap_idx = cfg.cap_index;
            let cap = if cap_idx == u16::MAX {
                None
            } else {
                Some(cap_array[cap_idx as usize])
            };

            match cfg.cfg_type {
                1 => {
                    let Some(cap) = cap else {
                        abort_pci_mapping!(TransportError::Unsupported(
                            "common_cfg missing capability",
                        ));
                    };
                    let window = map_pci_region!(cap, cap_idx, cfg.offset);
                    let effective_len = (cfg.length as usize).min(window.available);
                    if effective_len < core::mem::size_of::<VirtioPciCommonCfg>() {
                        abort_pci_mapping!(TransportError::Unsupported(
                            "common_cfg exceeds mapped PCI capability window",
                        ));
                    }
                    let ptr = window.base as *mut VirtioPciCommonCfg;
                    common_cfg_ptr = ptr;
                    mmio_cap_index = cap_idx;
                    mmio_capability = cap;
                }
                2 => {
                    if let Some(cap) = cap {
                        let window = map_pci_region!(cap, cap_idx, cfg.offset);
                        let effective_len = (cfg.length as usize).min(window.available);
                        if let Err(error) = validate_pci_notify_address_v1(
                            window.base as usize,
                            effective_len,
                            0,
                            cfg.notify_off_multiplier,
                        ) {
                            abort_pci_mapping!(TransportError::Unsupported(
                                notify_address_error_message_v1(error),
                            ));
                        }
                        notify_base = window.base;
                        notify_off_multiplier = cfg.notify_off_multiplier;
                        notify_length = effective_len;
                    } else {
                        abort_pci_mapping!(TransportError::Unsupported(
                            "notify_cfg missing capability",
                        ));
                    }
                }
                3 => {
                    if let Some(cap) = cap {
                        let window = map_pci_region!(cap, cap_idx, cfg.offset);
                        let effective_len = (cfg.length as usize).min(window.available);
                        if effective_len < core::mem::size_of::<u8>() {
                            abort_pci_mapping!(TransportError::Unsupported(
                                "isr_cfg exceeds mapped PCI capability window",
                            ));
                        }
                        isr_status_ptr = window.base;
                    }
                }
                4 => {
                    if let Some(cap) = cap {
                        let window = map_pci_region!(cap, cap_idx, cfg.offset);
                        let effective_len = (cfg.length as usize).min(window.available);
                        if effective_len < core::mem::size_of::<u8>() {
                            abort_pci_mapping!(TransportError::Unsupported(
                                "device_cfg exceeds mapped PCI capability window",
                            ));
                        }
                        device_cfg_ptr = window.base;
                    }
                }
                VIRTIO_PCI_CAP_MSIX_CFG => {
                    if ENABLE_MSIX {
                        if let Some(cap) = cap {
                            let window = map_pci_region!(cap, cap_idx, cfg.offset);
                            let effective_len = (cfg.length as usize).min(window.available);
                            if effective_len < core::mem::size_of::<MsixTableEntry>() {
                                abort_pci_mapping!(TransportError::Unsupported(
                                    "MSI-X table exceeds mapped PCI capability window",
                                ));
                            }
                            crate::serial_println!(
                                "[VIRTIO] pci msix table mapped at 0x{:x} effective_len=0x{:x}",
                                window.base as usize,
                                effective_len
                            );
                            let entries = effective_len / core::mem::size_of::<MsixTableEntry>();
                            msix_table = Some(MsixTable {
                                base: window.base as *mut MsixTableEntry,
                                entries,
                            });
                        }
                    }
                }
                VIRTIO_PCI_CAP_PCI_CFG => {
                    if let Some(cap) = cap {
                        let window = map_pci_region!(cap, cap_idx, cfg.offset);
                        let effective_len = (cfg.length as usize).min(window.available);
                        if effective_len == 0 {
                            abort_pci_mapping!(TransportError::Unsupported(
                                "PCI config window is empty",
                            ));
                        }
                        pci_cfg = Some(PciConfigSpace {
                            base: window.base,
                            length: effective_len,
                        });
                        crate::serial_println!(
                            "[VIRTIO] pci cfg space mapped effective_len=0x{:x} cap_idx={}",
                            effective_len,
                            cap_idx
                        );
                    }
                }
                _ => {
                    // ignore other virtio PCI capability types for now
                }
            }
        }

        if common_cfg_ptr.is_null() {
            abort_pci_mapping!(TransportError::Unsupported(
                "virtio PCI common_cfg not mapped",
            ));
        }
        if notify_base.is_null() {
            abort_pci_mapping!(TransportError::Unsupported(
                "virtio PCI notify_cfg not mapped",
            ));
        }
        if isr_status_ptr.is_null() {
            abort_pci_mapping!(TransportError::Unsupported("virtio PCI isr_cfg not mapped",));
        }

        let device_info = DeviceInfo {
            magic: 0x7472_6976, // 'virt'
            version: 1,
            device_id: device.device_id as u32,
            vendor_id: device.vendor_id as u32,
        };

        let transport = Self {
            common_cfg: common_cfg_ptr,
            notify_base,
            notify_off_multiplier,
            notify_length,
            isr_status: isr_status_ptr,
            device_cfg: device_cfg_ptr,
            mapped,
            mapped_count,
            mmio_cap_index,
            mmio_capability,
            device_info,
            status_cache: 0,
            notify_debug_count: 0,
            msix_table,
            queue_msix_entry: MSIX_DISABLE,
            config_msix_entry: MSIX_DISABLE,
            pci_cfg,
            irq_mode: None,
            pending_msix_routing: None,
            msix_receipt: None,
            msi_receipt: None,
        };
        Ok(transport)
    }

    fn select_queue(&self, index: u16) {
        unsafe {
            ptr::write_volatile(addr_of_mut!((*self.common_cfg).queue_select), index);
        }
    }

    fn program_msix_entry_exact(table: &MsixTable, index: usize, addr_lo: u32, data: u32) -> bool {
        if index >= table.entries {
            return false;
        }
        unsafe {
            let entry = &mut *table.base.add(index);
            ptr::write_volatile(&mut entry.vector_ctrl, 1);
            if (ptr::read_volatile(&entry.vector_ctrl) & 1) == 0 {
                ptr::write_volatile(&mut entry.vector_ctrl, 1);
                return false;
            }
            ptr::write_volatile(&mut entry.addr_lo, addr_lo);
            ptr::write_volatile(&mut entry.addr_hi, 0);
            ptr::write_volatile(&mut entry.data, data);
            ptr::write_volatile(&mut entry.vector_ctrl, 0);
            let exact = ptr::read_volatile(&entry.addr_lo) == addr_lo
                && ptr::read_volatile(&entry.addr_hi) == 0
                && ptr::read_volatile(&entry.data) == data
                && ptr::read_volatile(&entry.vector_ctrl) == 0;
            if !exact {
                ptr::write_volatile(&mut entry.vector_ctrl, 1);
            }
            exact
        }
    }

    fn read_msix_entry_exact(table: &MsixTable, index: usize) -> Option<MsixTableEntrySnapshotV1> {
        if index >= table.entries {
            return None;
        }
        unsafe {
            let entry = &*table.base.add(index);
            Some(MsixTableEntrySnapshotV1 {
                addr_lo: ptr::read_volatile(&entry.addr_lo),
                addr_hi: ptr::read_volatile(&entry.addr_hi),
                data: ptr::read_volatile(&entry.data),
                vector_ctrl: ptr::read_volatile(&entry.vector_ctrl),
            })
        }
    }

    fn restore_msix_entry_exact(
        table: &MsixTable,
        index: usize,
        before: MsixTableEntrySnapshotV1,
    ) -> bool {
        if index >= table.entries {
            return false;
        }
        unsafe {
            let entry = &mut *table.base.add(index);
            // Mask first so a partially restored message tuple cannot fire.
            ptr::write_volatile(&mut entry.vector_ctrl, before.vector_ctrl | 1);
            ptr::write_volatile(&mut entry.addr_lo, before.addr_lo);
            ptr::write_volatile(&mut entry.addr_hi, before.addr_hi);
            ptr::write_volatile(&mut entry.data, before.data);
            ptr::write_volatile(&mut entry.vector_ctrl, before.vector_ctrl);
            ptr::read_volatile(&entry.addr_lo) == before.addr_lo
                && ptr::read_volatile(&entry.addr_hi) == before.addr_hi
                && ptr::read_volatile(&entry.data) == before.data
                && ptr::read_volatile(&entry.vector_ctrl) == before.vector_ctrl
        }
    }

    fn msix_routing_matches(&self, receipt: MsixRoutingReceiptV1) -> bool {
        let Some(table) = &self.msix_table else {
            return false;
        };
        let entry_matches = |index: u16| {
            if index == MSIX_DISABLE || index as usize >= table.entries {
                return false;
            }
            unsafe {
                let entry = &*table.base.add(index as usize);
                ptr::read_volatile(&entry.addr_lo) == receipt.addr_lo
                    && ptr::read_volatile(&entry.addr_hi) == 0
                    && ptr::read_volatile(&entry.data) == receipt.data
                    && ptr::read_volatile(&entry.vector_ctrl) == 0
            }
        };
        entry_matches(receipt.queue_entry)
            && (receipt.config_entry == MSIX_DISABLE || entry_matches(receipt.config_entry))
    }

    fn snapshot_msix_routing(&self) -> Option<MsixRoutingReceiptV1> {
        let table = self.msix_table.as_ref()?;
        if table.entries == 0 {
            return None;
        }
        let queue_entry = 0u16;
        let config_entry = if table.entries > 1 { 1 } else { MSIX_DISABLE };
        let addr_lo = 0xFEE0_0000 | ((DEFAULT_APIC_ID as u32) << 12);
        let data = DEFAULT_MSIX_VECTOR as u32;
        let queue_before = Self::read_msix_entry_exact(table, queue_entry as usize)?;
        let config_before = if config_entry == MSIX_DISABLE {
            None
        } else {
            Some(Self::read_msix_entry_exact(table, config_entry as usize)?)
        };
        Some(MsixRoutingReceiptV1 {
            queue_entry,
            config_entry,
            addr_lo,
            data,
            queue_before,
            config_before,
        })
    }

    fn configure_msix_routing(&mut self, receipt: MsixRoutingReceiptV1) -> bool {
        if self.pending_msix_routing != Some(receipt) {
            return false;
        }
        let Some(table) = self.msix_table else {
            return false;
        };
        if !Self::program_msix_entry_exact(
            &table,
            receipt.queue_entry as usize,
            receipt.addr_lo,
            receipt.data,
        ) {
            return false;
        }
        if receipt.config_entry != MSIX_DISABLE
            && !Self::program_msix_entry_exact(
                &table,
                receipt.config_entry as usize,
                receipt.addr_lo,
                receipt.data,
            )
        {
            return false;
        }
        if !self.msix_routing_matches(receipt) {
            return false;
        }
        self.queue_msix_entry = receipt.queue_entry;
        self.config_msix_entry = receipt.config_entry;
        true
    }

    fn rollback_msix_routing(&mut self, receipt: MsixRoutingReceiptV1) -> bool {
        let restored = if let Some(table) = &self.msix_table {
            let queue_restored = Self::restore_msix_entry_exact(
                table,
                receipt.queue_entry as usize,
                receipt.queue_before,
            );
            let config_restored = if receipt.config_entry == MSIX_DISABLE {
                true
            } else if let Some(before) = receipt.config_before {
                Self::restore_msix_entry_exact(table, receipt.config_entry as usize, before)
            } else {
                false
            };
            queue_restored && config_restored
        } else {
            false
        };
        if restored {
            if self.pending_msix_routing == Some(receipt) {
                self.pending_msix_routing = None;
            }
            self.queue_msix_entry = MSIX_DISABLE;
            self.config_msix_entry = MSIX_DISABLE;
        }
        restored
    }

    fn select_interrupt_mode(&mut self) -> Result<(), TransportError> {
        let msix_required = ENABLE_MSIX && self.msix_table.is_some();
        if msix_required {
            if self.enable_msix().is_some() {
                crate::serial_println!(
                    "[VIRTIO] pci msix enabled from exact config receipt; INTx disabled"
                );
                return Ok(());
            }
            return self.interrupt_configuration_blocked();
        }
        if self.enable_msi().is_some() {
            crate::serial_println!("[VIRTIO] pci msi enabled with exact readback; INTx disabled");
            return Ok(());
        }
        self.interrupt_configuration_blocked()
    }

    fn interrupt_configuration_blocked(&self) -> Result<(), TransportError> {
        crate::serial_println!(
            "[DISPLAYOS][BLOCKED] blocking_reason={} acceptance_eligible=false kernel_receipt=absent",
            MSIX_CONFIG_BLOCKING_REASON
        );
        Err(TransportError::Unsupported(
            "PCI modern verified interrupt configuration unavailable",
        ))
    }

    fn rollback_partial_interrupt_configuration(&mut self) {
        if !self.rollback_interrupt_configuration() {
            crate::serial_println!(
                "[DISPLAYOS][BLOCKED] blocking_reason=pci_interrupt_partial_setup_rollback_incomplete acceptance_eligible=false"
            );
        }
    }

    fn enable_msix(&mut self) -> Option<MsixConfigReceiptV1> {
        let cfg = self.pci_cfg?;
        let status = cfg.read16(PCI_STATUS_OFFSET)?;
        if (status & PCI_STATUS_CAP_LIST) == 0 {
            return None;
        }
        let capability_offset = cfg.find_cap(PCI_CAP_ID_MSIX)?;
        let control_before = cfg.read16(capability_offset + 2)?;
        let command_before = cfg.read16(PCI_COMMAND_OFFSET)?;
        let routing = self.snapshot_msix_routing()?;
        let control_after = (control_before | (1 << 15)) & !(1 << 14);
        let command_after = command_before | PCI_COMMAND_INT_DISABLE;
        let receipt = MsixConfigReceiptV1 {
            routing,
            capability_offset,
            control_before,
            control_after,
            command_before,
            command_after,
        };

        // Retain both the table snapshot and config-space receipt before the
        // first write. Any partial setup failure therefore remains owned by
        // the attempt and can only be released by exact rollback.
        self.pending_msix_routing = Some(routing);
        self.msix_receipt = Some(receipt);
        self.irq_mode = Some(InterruptMode::Msix);

        let control_disabled = (control_before & !(1 << 15)) | (1 << 14);
        if !cfg.write16_readback_exact(capability_offset + 2, control_disabled) {
            self.rollback_partial_interrupt_configuration();
            return None;
        }
        if !self.configure_msix_routing(routing) {
            self.rollback_partial_interrupt_configuration();
            return None;
        }
        if !cfg.write16_readback_exact(PCI_COMMAND_OFFSET, command_after) {
            self.rollback_partial_interrupt_configuration();
            return None;
        }
        if !cfg.write16_readback_exact(capability_offset + 2, control_after) {
            self.rollback_partial_interrupt_configuration();
            return None;
        }
        if !self.msix_routing_matches(routing)
            || cfg.read16(capability_offset + 2) != Some(control_after)
            || cfg.read16(PCI_COMMAND_OFFSET) != Some(command_after)
        {
            self.rollback_partial_interrupt_configuration();
            return None;
        }
        Some(receipt)
    }

    fn msix_config_receipt_active(&self) -> bool {
        let Some(receipt) = self.msix_receipt else {
            return false;
        };
        let Some(cfg) = self.pci_cfg.as_ref() else {
            return false;
        };
        self.msix_routing_matches(receipt.routing)
            && cfg.read16(receipt.capability_offset + 2) == Some(receipt.control_after)
            && cfg.read16(PCI_COMMAND_OFFSET) == Some(receipt.command_after)
            && (receipt.control_after & (1 << 15)) != 0
            && (receipt.control_after & (1 << 14)) == 0
            && (receipt.command_after & PCI_COMMAND_INT_DISABLE) != 0
    }

    fn enable_msi(&mut self) -> Option<MsiConfigReceiptV1> {
        let Some(cfg) = self.pci_cfg else {
            return None;
        };
        let Some(status) = cfg.read16(PCI_STATUS_OFFSET) else {
            return None;
        };
        if (status & PCI_STATUS_CAP_LIST) == 0 {
            return None;
        }
        let Some(capability_offset) = cfg.find_cap(PCI_CAP_ID_MSI) else {
            return None;
        };
        let Some(control_before) = cfg.read16(capability_offset + 2) else {
            return None;
        };
        let Some(command_before) = cfg.read16(PCI_COMMAND_OFFSET) else {
            return None;
        };
        let is_64 = (control_before & (1 << 7)) != 0;
        let data_offset = if is_64 {
            capability_offset + 12
        } else {
            capability_offset + 8
        };
        let Some(addr_lo_before) = cfg.read32(capability_offset + 4) else {
            return None;
        };
        let addr_hi_before = if is_64 {
            let Some(value) = cfg.read32(capability_offset + 8) else {
                return None;
            };
            value
        } else {
            0
        };
        let Some(data_before) = cfg.read16(data_offset) else {
            return None;
        };
        let control_disabled = control_before & !0x0001;
        let control_after = (control_before | 0x0001) & !(0x7 << 1);
        let command_after = command_before | PCI_COMMAND_INT_DISABLE;
        let receipt = MsiConfigReceiptV1 {
            capability_offset,
            data_offset,
            is_64,
            control_before,
            control_after,
            command_before,
            command_after,
            addr_lo_before,
            addr_hi_before,
            data_before,
        };

        // Publish the exact before-image to attempt custody before touching
        // MSI control or message registers.
        self.msi_receipt = Some(receipt);
        self.irq_mode = Some(InterruptMode::Msi);

        if !cfg.write16_readback_exact(capability_offset + 2, control_disabled) {
            self.rollback_partial_interrupt_configuration();
            return None;
        }
        let msg_addr_lo = 0xFEE0_0000 | ((DEFAULT_APIC_ID as u32) << 12);
        if !cfg.write32_readback_exact(capability_offset + 4, msg_addr_lo) {
            self.rollback_partial_interrupt_configuration();
            return None;
        }
        if is_64 {
            if !cfg.write32_readback_exact(capability_offset + 8, 0) {
                self.rollback_partial_interrupt_configuration();
                return None;
            }
        }
        if !cfg.write16_readback_exact(data_offset, DEFAULT_MSIX_VECTOR) {
            self.rollback_partial_interrupt_configuration();
            return None;
        }
        if !cfg.write16_readback_exact(PCI_COMMAND_OFFSET, command_after) {
            self.rollback_partial_interrupt_configuration();
            return None;
        }
        if !cfg.write16_readback_exact(capability_offset + 2, control_after) {
            self.rollback_partial_interrupt_configuration();
            return None;
        }
        let exact = cfg.read32(capability_offset + 4) == Some(msg_addr_lo)
            && (!is_64 || cfg.read32(capability_offset + 8) == Some(0))
            && cfg.read16(data_offset) == Some(DEFAULT_MSIX_VECTOR)
            && cfg.read16(capability_offset + 2) == Some(control_after)
            && cfg.read16(PCI_COMMAND_OFFSET) == Some(command_after);
        if !exact {
            self.rollback_partial_interrupt_configuration();
            return None;
        }
        Some(receipt)
    }

    fn msi_config_receipt_active(&self) -> bool {
        let Some(receipt) = self.msi_receipt else {
            return false;
        };
        let Some(cfg) = self.pci_cfg.as_ref() else {
            return false;
        };
        let addr_lo = 0xFEE0_0000 | ((DEFAULT_APIC_ID as u32) << 12);
        cfg.read32(receipt.capability_offset + 4) == Some(addr_lo)
            && (!receipt.is_64 || cfg.read32(receipt.capability_offset + 8) == Some(0))
            && cfg.read16(receipt.data_offset) == Some(DEFAULT_MSIX_VECTOR)
            && cfg.read16(receipt.capability_offset + 2) == Some(receipt.control_after)
            && cfg.read16(PCI_COMMAND_OFFSET) == Some(receipt.command_after)
            && (receipt.control_after & 0x0001) != 0
            && (receipt.command_after & PCI_COMMAND_INT_DISABLE) != 0
    }

    fn interrupt_receipt_active(&self) -> bool {
        match self.irq_mode {
            Some(InterruptMode::Msix) => self.msix_config_receipt_active(),
            Some(InterruptMode::Msi) => self.msi_config_receipt_active(),
            None => false,
        }
    }

    fn rollback_interrupt_configuration(&mut self) -> bool {
        let restored = match self.irq_mode {
            Some(InterruptMode::Msix) => {
                let Some(receipt) = self.msix_receipt else {
                    return false;
                };
                let disabled = (receipt.control_before & !(1 << 15)) | (1 << 14);
                let control_disabled = self.pci_cfg.as_ref().is_some_and(|cfg| {
                    cfg.write16_readback_exact(receipt.capability_offset + 2, disabled)
                });
                if !control_disabled {
                    return false;
                }
                if !self.rollback_msix_routing(receipt.routing) {
                    return false;
                }
                let Some(cfg) = self.pci_cfg.as_ref() else {
                    return false;
                };
                if !cfg.write16_readback_exact(PCI_COMMAND_OFFSET, receipt.command_before) {
                    return false;
                }
                if !cfg
                    .write16_readback_exact(receipt.capability_offset + 2, receipt.control_before)
                {
                    return false;
                }
                true
            }
            Some(InterruptMode::Msi) => {
                let Some(receipt) = self.msi_receipt else {
                    return false;
                };
                let Some(cfg) = self.pci_cfg.as_ref() else {
                    return false;
                };
                let disabled = receipt.control_after & !0x0001;
                let control_disabled =
                    cfg.write16_readback_exact(receipt.capability_offset + 2, disabled);
                if !control_disabled {
                    return false;
                }
                let addr_lo_restored = cfg
                    .write32_readback_exact(receipt.capability_offset + 4, receipt.addr_lo_before);
                let addr_hi_restored = !receipt.is_64
                    || cfg.write32_readback_exact(
                        receipt.capability_offset + 8,
                        receipt.addr_hi_before,
                    );
                let data_restored =
                    cfg.write16_readback_exact(receipt.data_offset, receipt.data_before);
                if !(addr_lo_restored && addr_hi_restored && data_restored) {
                    return false;
                }
                if !cfg.write16_readback_exact(PCI_COMMAND_OFFSET, receipt.command_before) {
                    return false;
                }
                if !cfg
                    .write16_readback_exact(receipt.capability_offset + 2, receipt.control_before)
                {
                    return false;
                }
                true
            }
            None => {
                if self.msix_receipt.is_some() || self.msi_receipt.is_some() {
                    false
                } else if let Some(receipt) = self.pending_msix_routing {
                    self.rollback_msix_routing(receipt)
                } else {
                    true
                }
            }
        };
        if restored {
            self.irq_mode = None;
            self.pending_msix_routing = None;
            self.msix_receipt = None;
            self.msi_receipt = None;
        }
        restored
    }

    fn close_mapped_regions(&mut self) -> bool {
        while self.mapped_count != 0 {
            let index = self.mapped_count - 1;
            let mapping = self.mapped[index];
            if mapping.base_uva == 0 || sys_munmap(mapping.base_uva, 4096).is_err() {
                return false;
            }
            self.mapped[index] = MappedRegion::default();
            self.mapped_count = index;
        }
        self.common_cfg = ptr::null_mut();
        self.notify_base = ptr::null_mut();
        self.isr_status = ptr::null_mut();
        self.device_cfg = ptr::null_mut();
        self.msix_table = None;
        self.pci_cfg = None;
        true
    }

    pub fn uses_intx(&self) -> bool {
        false
    }

    fn log_common_cfg(&self, ctx: &str) {
        unsafe {
            let msix_config =
                u16::from_le(ptr::read_volatile(addr_of!((*self.common_cfg).msix_config)));
            let num_queues =
                u16::from_le(ptr::read_volatile(addr_of!((*self.common_cfg).num_queues)));
            let queue_select = u16::from_le(ptr::read_volatile(addr_of!(
                (*self.common_cfg).queue_select
            )));
            let queue_size =
                u16::from_le(ptr::read_volatile(addr_of!((*self.common_cfg).queue_size)));
            let queue_msix = u16::from_le(ptr::read_volatile(addr_of!(
                (*self.common_cfg).queue_msix_vector
            )));
            let queue_enable = u16::from_le(ptr::read_volatile(addr_of!(
                (*self.common_cfg).queue_enable
            )));
            let queue_notify_off = u16::from_le(ptr::read_volatile(addr_of!(
                (*self.common_cfg).queue_notify_off
            )));
            let device_status = ptr::read_volatile(addr_of!((*self.common_cfg).device_status));
            let config_generation =
                ptr::read_volatile(addr_of!((*self.common_cfg).config_generation));
            let desc = load_split_64(
                addr_of!((*self.common_cfg).queue_desc_lo),
                addr_of!((*self.common_cfg).queue_desc_hi),
            );
            let avail = load_split_64(
                addr_of!((*self.common_cfg).queue_avail_lo),
                addr_of!((*self.common_cfg).queue_avail_hi),
            );
            let used = load_split_64(
                addr_of!((*self.common_cfg).queue_used_lo),
                addr_of!((*self.common_cfg).queue_used_hi),
            );

            crate::serial_println!(
                "[VIRTIO] pci common cfg ({}) msix={} num_q={} qsel={} qsize={} qmsix={} qen={} qnotify={} status=0x{:02x} cfg_gen={} desc=0x{:x} avail=0x{:x} used=0x{:x}",
                ctx,
                msix_config,
                num_queues,
                queue_select,
                queue_size,
                queue_msix,
                queue_enable,
                queue_notify_off,
                device_status,
                config_generation,
                desc,
                avail,
                used
            );
        }
    }
}

fn map_region(
    cap: Capability,
    cap_index: u16,
    offset: u32,
    mapped: &mut [MappedRegion; MAX_MAPPED_REGIONS],
    mapped_count: &mut usize,
) -> Result<MappedWindowV1, TransportError> {
    let offset_in_page = (offset as usize) & 0xFFF;

    if let Some(existing) = mapped
        .iter()
        .take(*mapped_count)
        .find(|entry| entry.cap_index == cap_index)
    {
        return Ok(MappedWindowV1 {
            base: unsafe { (existing.base_uva as *mut u8).add(offset_in_page) },
            available: 4096usize.saturating_sub(offset_in_page),
        });
    }
    if *mapped_count >= MAX_MAPPED_REGIONS {
        return Err(TransportError::Unsupported("virtio PCI mapping table full"));
    }

    let required_rights = Rights::R | Rights::W | Rights::M;
    let rights = Rights::from_bits_truncate(cap.rights);
    if !rights.contains(required_rights) {
        return Err(TransportError::InvalidRights);
    }

    let target_uva = PCI_MMIO_BASE + (*mapped_count) * PCI_MMIO_STRIDE;
    let perm = Perm::R | Perm::W | Perm::UC;
    let single = [cap];
    let rc = crate::syscall::sys_exo_map_caps(single.as_ptr() as usize, 1, target_uva, perm);
    if rc != 0 {
        return Err(TransportError::MapFailed);
    }

    mapped[*mapped_count] = MappedRegion {
        cap_index,
        base_uva: target_uva,
    };
    *mapped_count += 1;
    Ok(MappedWindowV1 {
        base: unsafe { (target_uva as *mut u8).add(offset_in_page) },
        available: 4096usize.saturating_sub(offset_in_page),
    })
}

#[inline(always)]
unsafe fn load_split_64(lo: *const u32, hi: *const u32) -> u64 {
    unsafe {
        let lo_val = ptr::read_volatile(lo) as u64;
        let hi_val = ptr::read_volatile(hi) as u64;
        (hi_val << 32) | lo_val
    }
}

#[inline(always)]
fn store_split_64(lo: *mut u32, hi: *mut u32, value: u64) {
    unsafe {
        ptr::write_volatile(lo, value as u32);
        ptr::write_volatile(hi, (value >> 32) as u32);
    }
}

impl PciModernTransport {
    fn log_device_status(&self, ctx: &str) {
        let status = unsafe { ptr::read_volatile(addr_of!((*self.common_cfg).device_status)) };
        crate::serial_println!("[VIRTIO] pci status ({}): 0x{:02x}", ctx, status);
    }

    fn dump_common_cfg(&self, ctx: &str, words: usize) {
        let count = words.min(8);
        unsafe {
            let mut idx = 0usize;
            while idx < count {
                let ptr = (self.common_cfg as *const u32).add(idx);
                let value = ptr::read_volatile(ptr);
                crate::serial_println!(
                    "[VIRTIO] pci common dump ({}) word{}=0x{:08x}",
                    ctx,
                    idx,
                    value
                );
                idx += 1;
            }
        }
    }
}

impl Transport for PciModernTransport {
    fn kind(&self) -> TransportKind {
        TransportKind::PciModern
    }

    fn device_info(&self) -> Option<DeviceInfo> {
        Some(self.device_info)
    }

    fn supports_modern(&self) -> bool {
        true
    }

    fn reset(&mut self) -> Result<(), TransportError> {
        unsafe {
            ptr::write_volatile(addr_of_mut!((*self.common_cfg).device_status), 0);
        }
        for _ in 0..RESET_READBACK_SPINS {
            let status = unsafe { ptr::read_volatile(addr_of!((*self.common_cfg).device_status)) };
            if status == 0 {
                self.status_cache = status;
                self.log_device_status("reset");
                return Ok(());
            }
            core::hint::spin_loop();
        }
        Err(TransportError::Unsupported(
            "PCI modern reset readback did not reach zero",
        ))
    }

    fn initialize_interrupt_configuration(&mut self) -> Result<(), TransportError> {
        self.select_interrupt_mode()
    }

    fn close_interrupt_configuration(&mut self) -> Result<(), TransportError> {
        if self.rollback_interrupt_configuration() {
            Ok(())
        } else {
            crate::serial_println!(
                "[DISPLAYOS][BLOCKED] blocking_reason=pci_interrupt_receipt_rollback_incomplete acceptance_eligible=false"
            );
            Err(TransportError::Unsupported(
                "PCI interrupt receipt rollback incomplete",
            ))
        }
    }

    fn close_mappings(&mut self) -> Result<(), TransportError> {
        if self.close_mapped_regions() {
            Ok(())
        } else {
            Err(TransportError::MapFailed)
        }
    }

    fn status(&self) -> u32 {
        unsafe { ptr::read_volatile(addr_of!((*self.common_cfg).device_status)) as u32 }
    }

    fn set_status_bits(&mut self, bits: u32) {
        self.status_cache |= bits as u8;
        unsafe {
            ptr::write_volatile(
                addr_of_mut!((*self.common_cfg).device_status),
                self.status_cache,
            );
        }
        self.log_device_status("set_status_bits");
    }

    fn read_host_features(&mut self) -> u64 {
        let low;
        let high;
        unsafe {
            ptr::write_volatile(addr_of_mut!((*self.common_cfg).device_feature_select), 0);
            low = ptr::read_volatile(addr_of!((*self.common_cfg).device_feature)) as u64;
            ptr::write_volatile(addr_of_mut!((*self.common_cfg).device_feature_select), 1);
            high = ptr::read_volatile(addr_of!((*self.common_cfg).device_feature)) as u64;
        }
        let features = (high << 32) | low;
        crate::serial_println!(
            "[VIRTIO] pci host_features low=0x{:08x} high=0x{:08x}",
            low as u32,
            high as u32
        );
        features
    }

    fn write_guest_features(&mut self, features: u64) {
        unsafe {
            ptr::write_volatile(addr_of_mut!((*self.common_cfg).driver_feature_select), 0);
            ptr::write_volatile(
                addr_of_mut!((*self.common_cfg).driver_feature),
                features as u32,
            );
            ptr::write_volatile(addr_of_mut!((*self.common_cfg).driver_feature_select), 1);
            ptr::write_volatile(
                addr_of_mut!((*self.common_cfg).driver_feature),
                (features >> 32) as u32,
            );
        }
    }

    fn queue_num_max(&mut self, queue_index: u16) -> Result<u16, TransportError> {
        self.select_queue(queue_index);
        let size =
            unsafe { u16::from_le(ptr::read_volatile(addr_of!((*self.common_cfg).queue_size))) };
        let num_queues =
            unsafe { u16::from_le(ptr::read_volatile(addr_of!((*self.common_cfg).num_queues))) };
        crate::serial_println!(
            "[VIRTIO] pci queue_num_max sel={} num_queues={} size={}",
            queue_index,
            num_queues,
            size
        );
        if size == 0 {
            self.log_common_cfg("queue_num_max=0");
            self.dump_common_cfg("queue_num_max=0", 6);
            return Err(TransportError::QueueUnavailable);
        }
        Ok(size)
    }

    fn configure_modern_queue(
        &mut self,
        queue_index: u16,
        layout: &QueueLayout,
    ) -> Result<(), TransportError> {
        let msix_active = self.irq_mode == Some(InterruptMode::Msix);
        if !self.interrupt_receipt_active() {
            return Err(TransportError::Unsupported(
                "PCI modern interrupt receipt no longer active",
            ));
        }
        self.select_queue(queue_index);
        let queue_msix_read;
        let msix_config_read;
        unsafe {
            ptr::write_volatile(addr_of_mut!((*self.common_cfg).queue_size), layout.size);
            store_split_64(
                addr_of_mut!((*self.common_cfg).queue_desc_lo),
                addr_of_mut!((*self.common_cfg).queue_desc_hi),
                layout.desc,
            );
            store_split_64(
                addr_of_mut!((*self.common_cfg).queue_avail_lo),
                addr_of_mut!((*self.common_cfg).queue_avail_hi),
                layout.avail,
            );
            store_split_64(
                addr_of_mut!((*self.common_cfg).queue_used_lo),
                addr_of_mut!((*self.common_cfg).queue_used_hi),
                layout.used,
            );
            if msix_active {
                let queue_entry = if self.queue_msix_entry == MSIX_DISABLE {
                    0xFFFF
                } else {
                    self.queue_msix_entry
                };
                ptr::write_volatile(
                    addr_of_mut!((*self.common_cfg).queue_msix_vector),
                    queue_entry,
                );
                let cfg_entry = if self.config_msix_entry == MSIX_DISABLE {
                    0xFFFF
                } else {
                    self.config_msix_entry
                };
                ptr::write_volatile(addr_of_mut!((*self.common_cfg).msix_config), cfg_entry);
            } else {
                ptr::write_volatile(addr_of_mut!((*self.common_cfg).queue_msix_vector), 0xFFFF);
            }
            queue_msix_read = u16::from_le(ptr::read_volatile(addr_of!(
                (*self.common_cfg).queue_msix_vector
            )));
            msix_config_read =
                u16::from_le(ptr::read_volatile(addr_of!((*self.common_cfg).msix_config)));
        }
        crate::serial_println!(
            "[VIRTIO] pci queue{} msix_config={} queue_msix={}",
            queue_index,
            msix_config_read,
            queue_msix_read
        );
        if msix_active
            && (!self.msix_config_receipt_active()
                || queue_msix_read != self.queue_msix_entry
                || msix_config_read != self.config_msix_entry)
        {
            return Err(TransportError::Unsupported(
                "PCI modern MSI-X queue vector readback mismatch",
            ));
        }
        let desc = unsafe {
            load_split_64(
                addr_of!((*self.common_cfg).queue_desc_lo),
                addr_of!((*self.common_cfg).queue_desc_hi),
            )
        };
        let avail = unsafe {
            load_split_64(
                addr_of!((*self.common_cfg).queue_avail_lo),
                addr_of!((*self.common_cfg).queue_avail_hi),
            )
        };
        let used = unsafe {
            load_split_64(
                addr_of!((*self.common_cfg).queue_used_lo),
                addr_of!((*self.common_cfg).queue_used_hi),
            )
        };
        crate::serial_println!(
            "[VIRTIO] pci common cfg set: size={} desc=0x{:x} avail=0x{:x} used=0x{:x}",
            layout.size,
            desc,
            avail,
            used
        );
        self.log_common_cfg("configure_modern_queue");
        self.dump_common_cfg("configure_modern_queue", 8);
        Ok(())
    }

    fn enable_queue_exact(&mut self, queue_index: u16) -> Result<(), TransportError> {
        if !self.interrupt_receipt_active() {
            return Err(TransportError::Unsupported(
                "PCI modern interrupt receipt no longer active",
            ));
        }
        self.select_queue(queue_index);
        let confirm = unsafe {
            ptr::write_volatile(addr_of_mut!((*self.common_cfg).queue_enable), 1);
            let confirm = u16::from_le(ptr::read_volatile(addr_of!(
                (*self.common_cfg).queue_enable
            )));
            let qvec = u16::from_le(ptr::read_volatile(addr_of!(
                (*self.common_cfg).queue_msix_vector
            )));
            let cfg = u16::from_le(ptr::read_volatile(addr_of!((*self.common_cfg).msix_config)));
            crate::serial_println!(
                "[VIRTIO] pci queue_enable sel={} wrote={} confirm={} qmsix={} msix_cfg={}",
                queue_index,
                1,
                confirm,
                qvec,
                cfg
            );
            confirm
        };
        if confirm != 1 {
            return Err(TransportError::Unsupported(
                "PCI modern queue enable readback mismatch",
            ));
        }
        if !self.interrupt_receipt_active() {
            return Err(TransportError::Unsupported(
                "PCI modern interrupt receipt changed during queue enable",
            ));
        }
        Ok(())
    }

    fn close_queue_exact(
        &mut self,
        queue_index: u16,
    ) -> Result<super::QueueCloseReceiptV1, TransportError> {
        // Virtio 1.2 §4.1.4.3.2 forbids writing zero to queue_enable. A PCI
        // queue is closed by device reset, followed by read-only observation
        // that the selected queue is no longer enabled.
        self.reset()?;
        self.select_queue(queue_index);
        let queue_enable = unsafe {
            u16::from_le(ptr::read_volatile(addr_of!(
                (*self.common_cfg).queue_enable
            )))
        };
        if queue_enable != 0 {
            return Err(TransportError::Unsupported(
                "PCI modern queue remained enabled after device reset",
            ));
        }
        Ok(super::QueueCloseReceiptV1 {
            queue_index,
            device_reset_confirmed: true,
        })
    }

    fn notify_queue(&mut self, queue_index: u16) -> Result<(), TransportError> {
        if !self.interrupt_receipt_active() {
            return Err(TransportError::Unsupported(
                "PCI modern interrupt receipt no longer active",
            ));
        }
        self.select_queue(queue_index);
        let notify_off = unsafe {
            u16::from_le(ptr::read_volatile(addr_of!(
                (*self.common_cfg).queue_notify_off
            )))
        };
        let notify_address = validate_pci_notify_address_v1(
            self.notify_base as usize,
            self.notify_length,
            notify_off,
            self.notify_off_multiplier,
        )
        .map_err(|error| TransportError::Unsupported(notify_address_error_message_v1(error)))?;
        let offset = notify_address.byte_offset;
        let notify_ptr = notify_address.address as *mut u8;
        self.notify_debug_count = self.notify_debug_count.wrapping_add(1);
        let log_this = self.notify_debug_count <= 16;
        if log_this {
            crate::serial_println!(
                "[VIRTIO] pci notify queue={} notify_off={} mul={} offset=0x{:x} addr=0x{:x} len=0x{:x}",
                queue_index,
                notify_off,
                self.notify_off_multiplier,
                offset,
                notify_ptr as usize,
                self.notify_length
            );
        }
        unsafe {
            ptr::write_volatile(notify_ptr as *mut u16, queue_index);
            if log_this {
                let read16 = ptr::read_volatile(notify_ptr as *const u16);
                crate::serial_println!(
                    "[VIRTIO] pci notify16 queue={} readback=0x{:04x}",
                    queue_index,
                    read16
                );
            }
        }
        Ok(())
    }

    fn debug_read_isr_status(&mut self) -> Result<u8, TransportError> {
        Ok(unsafe { ptr::read_volatile(self.isr_status) })
    }

    fn capability(&self) -> Option<Capability> {
        if self.mmio_cap_index != u16::MAX {
            Some(self.mmio_capability)
        } else {
            None
        }
    }

    fn ack_interrupt(&mut self) -> Result<(), TransportError> {
        if self.irq_mode.is_none() {
            return Err(TransportError::Unsupported(
                "PCI modern interrupt mode lacks a verified receipt",
            ));
        }
        if !self.interrupt_receipt_active() {
            return Err(TransportError::Unsupported(
                "PCI modern interrupt receipt no longer active",
            ));
        }
        Ok(())
    }
}

unsafe impl Send for PciModernTransport {}

impl PciConfigSpace {
    fn in_bounds(&self, offset: u16, width: u16) -> bool {
        (offset as usize)
            .checked_add(width as usize)
            .is_some_and(|end| end <= self.length)
    }

    fn read8(&self, offset: u16) -> Option<u8> {
        if !self.in_bounds(offset, 1) {
            return None;
        }
        unsafe { Some(ptr::read_volatile(self.base.add(offset as usize))) }
    }

    fn read16(&self, offset: u16) -> Option<u16> {
        if !self.in_bounds(offset, 2) {
            return None;
        }
        unsafe {
            Some(ptr::read_volatile(
                self.base.add(offset as usize) as *const u16
            ))
        }
    }

    fn read32(&self, offset: u16) -> Option<u32> {
        if !self.in_bounds(offset, 4) {
            return None;
        }
        unsafe {
            Some(ptr::read_volatile(
                self.base.add(offset as usize) as *const u32
            ))
        }
    }

    fn write16_readback_exact(&self, offset: u16, value: u16) -> bool {
        if !self.in_bounds(offset, 2) {
            return false;
        }
        unsafe {
            ptr::write_volatile(self.base.add(offset as usize) as *mut u16, value);
        }
        self.read16(offset) == Some(value)
    }

    fn write32_readback_exact(&self, offset: u16, value: u32) -> bool {
        if !self.in_bounds(offset, 4) {
            return false;
        }
        unsafe {
            ptr::write_volatile(self.base.add(offset as usize) as *mut u32, value);
        }
        self.read32(offset) == Some(value)
    }

    fn find_cap(&self, cap_id: u8) -> Option<u16> {
        let status = self.read16(PCI_STATUS_OFFSET)?;
        if (status & PCI_STATUS_CAP_LIST) == 0 {
            return None;
        }
        let mut cap_ptr = self.read8(PCI_CAP_PTR_OFFSET)? as u16;
        let mut guard = 0u16;
        while cap_ptr >= 0x40 && guard < 64 {
            let id = self.read8(cap_ptr)?;
            let next = self.read8(cap_ptr + 1)?;
            if id == cap_id {
                return Some(cap_ptr);
            }
            if next == 0 || u16::from(next) == cap_ptr {
                break;
            }
            cap_ptr = u16::from(next);
            guard += 1;
        }
        crate::serial_println!(
            "[VIRTIO] pci find_cap id=0x{:02x} not found status_cap={} last_ptr=0x{:x}",
            cap_id,
            self.read16(PCI_STATUS_OFFSET)
                .is_some_and(|value| (value & PCI_STATUS_CAP_LIST) != 0),
            cap_ptr
        );
        None
    }
}
