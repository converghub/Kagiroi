use core::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

use super::{DeviceInfo, QueueLayout, Transport, TransportError, TransportKind};
use kagiroi_compat_rt::sys_munmap;
use libos_common::cap::{Capability, Perm, Rights};

const RESET_READBACK_SPINS: usize = 256;
use libos_common::virtio::mmio::VirtioMmioRegs;

const MMIO_UVA_BASE: usize = 0x0000_0003_1000_0000;

static MMIO_PTR: AtomicUsize = AtomicUsize::new(0);
const MMIO_MAPPING_INITIALIZING: usize = usize::MAX;

#[derive(Clone, Copy)]
struct OwnedMmioMappingV1 {
    base_uva: usize,
    len: usize,
    mapped: bool,
    tracks_global_slot: bool,
}

pub struct ModernMmioTransport {
    regs: *mut VirtioMmioRegs,
    cap: Capability,
    version: u32,
    owned_mapping: Option<OwnedMmioMappingV1>,
}

impl ModernMmioTransport {
    pub fn try_new(cap: Capability) -> Result<Self, TransportError> {
        let mut owned_mapping = map_mmio_exact(cap)?;
        let regs = owned_mapping.base_uva as *mut VirtioMmioRegs;
        unsafe {
            let slice = core::slice::from_raw_parts(regs as *const u32, 8);
            crate::serial_println!(
                "[VIRTIO] MMIO raw header: {:08x} {:08x} {:08x} {:08x}",
                slice[0],
                slice[1],
                slice[2],
                slice[3]
            );
        }
        let magic = unsafe { core::ptr::read_volatile(&(*regs).magic_value) };
        let version = unsafe { core::ptr::read_volatile(&(*regs).version) };
        if magic != 0x7472_6976 || version != 2 {
            crate::serial_println!(
                "[VIRTIO] MMIO transport rejected magic=0x{:08x} version={} (expect magic=0x74726976 version=2)",
                magic,
                version
            );
            if close_owned_mmio_mapping(&mut owned_mapping).is_err() {
                return Err(TransportError::MapFailed);
            }
            return Err(TransportError::Unsupported(
                "virtio-mmio signature mismatch",
            ));
        }
        Ok(Self {
            regs,
            cap,
            version,
            owned_mapping: Some(owned_mapping),
        })
    }

    pub fn try_new_mapped(
        regs: *mut VirtioMmioRegs,
        cap: Capability,
        mapped_base_uva: usize,
        mapped_len: usize,
    ) -> Result<Self, TransportError> {
        let regs_uva = regs as usize;
        let Some(mapped_end) = mapped_base_uva.checked_add(mapped_len) else {
            return Err(TransportError::MapFailed);
        };
        let Some(regs_end) = regs_uva.checked_add(core::mem::size_of::<VirtioMmioRegs>()) else {
            return Err(TransportError::MapFailed);
        };
        if regs.is_null()
            || mapped_len == 0
            || mapped_base_uva % 4096 != 0
            || mapped_len % 4096 != 0
            || regs_uva < mapped_base_uva
            || regs_end > mapped_end
        {
            return Err(TransportError::MapFailed);
        }
        let magic = unsafe { core::ptr::read_volatile(&(*regs).magic_value) };
        let version = unsafe { core::ptr::read_volatile(&(*regs).version) };
        if magic != 0x7472_6976 || version != 2 {
            crate::serial_println!(
                "[VIRTIO] MMIO transport rejected magic=0x{:08x} version={} (expect magic=0x74726976 version=2)",
                magic,
                version
            );
            return Err(TransportError::Unsupported(
                "virtio-mmio signature mismatch",
            ));
        }
        Ok(Self {
            regs,
            cap,
            version,
            owned_mapping: Some(OwnedMmioMappingV1 {
                base_uva: mapped_base_uva,
                len: mapped_len,
                mapped: true,
                tracks_global_slot: false,
            }),
        })
    }

    fn ensure_modern(&self) -> Result<(), TransportError> {
        if self.supports_modern() {
            Ok(())
        } else {
            Err(TransportError::Unsupported(
                "MMIO transport version is not 2",
            ))
        }
    }
}

fn map_mmio_exact(cap: Capability) -> Result<OwnedMmioMappingV1, TransportError> {
    let rights = Rights::from_bits_truncate(cap.rights);
    if !rights.contains(Rights::R) || !rights.contains(Rights::W) {
        return Err(TransportError::InvalidRights);
    }
    if !rights.contains(Rights::M) {
        let cap_ptr = &cap as *const Capability as *const u8;
        let res_id = unsafe { core::ptr::read_unaligned(cap_ptr as *const u32) };
        let rights_bits = unsafe { core::ptr::read_unaligned(cap_ptr.add(4) as *const u32) };
        crate::serial_println!(
            "[VIRTIO] mmio cap res=0x{:08x} missing M right (rights=0x{:x})",
            res_id,
            rights_bits
        );
    }

    MMIO_PTR
        .compare_exchange(
            0,
            MMIO_MAPPING_INITIALIZING,
            AtomicOrdering::AcqRel,
            AtomicOrdering::Acquire,
        )
        .map_err(|_| TransportError::MapFailed)?;

    let perm = Perm::R | Perm::W;
    let single = [cap];
    let rc = crate::syscall::sys_exo_map_caps(single.as_ptr() as usize, 1, MMIO_UVA_BASE, perm);
    if rc != 0 {
        MMIO_PTR.store(0, AtomicOrdering::Release);
        let res_id = cap.res_id;
        crate::serial_println!(
            "[VIRTIO] map_caps(mmio) failed rc={} res=0x{:08x}",
            rc,
            res_id
        );
        return Err(TransportError::MapFailed);
    }

    MMIO_PTR.store(MMIO_UVA_BASE, AtomicOrdering::Release);
    let res_id = cap.res_id;
    crate::serial_println!(
        "[VIRTIO] mmio mapped at uva=0x{:x} (res=0x{:08x})",
        MMIO_UVA_BASE,
        res_id
    );
    Ok(OwnedMmioMappingV1 {
        base_uva: MMIO_UVA_BASE,
        len: 4096,
        mapped: true,
        tracks_global_slot: true,
    })
}

fn close_owned_mmio_mapping(mapping: &mut OwnedMmioMappingV1) -> Result<(), TransportError> {
    if mapping.mapped {
        sys_munmap(mapping.base_uva, mapping.len).map_err(|_| TransportError::MapFailed)?;
        mapping.mapped = false;
    }
    if mapping.tracks_global_slot {
        MMIO_PTR
            .compare_exchange(
                mapping.base_uva,
                0,
                AtomicOrdering::AcqRel,
                AtomicOrdering::Acquire,
            )
            .map_err(|_| TransportError::MapFailed)?;
        mapping.tracks_global_slot = false;
    }
    Ok(())
}

impl Transport for ModernMmioTransport {
    fn kind(&self) -> TransportKind {
        TransportKind::ModernMmio
    }

    fn device_info(&self) -> Option<DeviceInfo> {
        unsafe {
            let regs = &*self.regs;
            Some(DeviceInfo {
                magic: core::ptr::read_volatile(&regs.magic_value),
                version: self.version,
                device_id: core::ptr::read_volatile(&regs.device_id),
                vendor_id: core::ptr::read_volatile(&regs.vendor_id),
            })
        }
    }

    fn supports_modern(&self) -> bool {
        self.version == 2
    }

    fn reset(&mut self) -> Result<(), TransportError> {
        unsafe {
            core::ptr::write_volatile(&mut (*self.regs).status, 0);
        }
        for _ in 0..RESET_READBACK_SPINS {
            if self.status() == 0 {
                return Ok(());
            }
            core::hint::spin_loop();
        }
        Err(TransportError::Unsupported(
            "virtio-mmio reset readback did not reach zero",
        ))
    }

    fn initialize_interrupt_configuration(&mut self) -> Result<(), TransportError> {
        Ok(())
    }

    fn close_interrupt_configuration(&mut self) -> Result<(), TransportError> {
        // Modern MMIO has no PCI config-space interrupt mutation to restore.
        Ok(())
    }

    fn close_mappings(&mut self) -> Result<(), TransportError> {
        let Some(mapping) = self.owned_mapping.as_mut() else {
            return Ok(());
        };
        close_owned_mmio_mapping(mapping)?;
        self.owned_mapping = None;
        self.regs = core::ptr::null_mut();
        Ok(())
    }

    fn status(&self) -> u32 {
        unsafe { core::ptr::read_volatile(&(*self.regs).status) }
    }

    fn set_status_bits(&mut self, bits: u32) {
        unsafe {
            let regs = &mut *self.regs;
            let current = core::ptr::read_volatile(&regs.status);
            core::ptr::write_volatile(&mut regs.status, current | bits);
        }
    }

    fn read_host_features(&mut self) -> u64 {
        unsafe {
            let regs = &mut *self.regs;
            core::ptr::write_volatile(&mut regs.host_features_sel, 0);
            let low = core::ptr::read_volatile(&regs.host_features) as u64;
            core::ptr::write_volatile(&mut regs.host_features_sel, 1);
            let high = core::ptr::read_volatile(&regs.host_features) as u64;
            core::ptr::write_volatile(&mut regs.host_features_sel, 0);
            (high << 32) | low
        }
    }

    fn write_guest_features(&mut self, features: u64) {
        unsafe {
            let regs = &mut *self.regs;
            core::ptr::write_volatile(&mut regs.guest_features_sel, 0);
            core::ptr::write_volatile(&mut regs.guest_features, features as u32);
            core::ptr::write_volatile(&mut regs.guest_features_sel, 1);
            core::ptr::write_volatile(&mut regs.guest_features, (features >> 32) as u32);
            core::ptr::write_volatile(&mut regs.guest_features_sel, 0);
        }
    }

    fn queue_num_max(&mut self, queue_index: u16) -> Result<u16, TransportError> {
        unsafe {
            let regs = &mut *self.regs;
            core::ptr::write_volatile(&mut regs.queue_sel, queue_index as u32);
            let qmax = core::ptr::read_volatile(&regs.queue_num_max) as u16;
            Ok(qmax)
        }
    }

    fn configure_modern_queue(
        &mut self,
        queue_index: u16,
        layout: &QueueLayout,
    ) -> Result<(), TransportError> {
        self.ensure_modern()?;
        unsafe {
            let regs = &mut *self.regs;
            core::ptr::write_volatile(&mut regs.queue_sel, queue_index as u32);
            core::ptr::write_volatile(&mut regs.queue_num, layout.size as u32);
            core::ptr::write_volatile(&mut regs.queue_desc_low, layout.desc as u32);
            core::ptr::write_volatile(&mut regs.queue_desc_high, (layout.desc >> 32) as u32);
            core::ptr::write_volatile(&mut regs.queue_avail_low, layout.avail as u32);
            core::ptr::write_volatile(&mut regs.queue_avail_high, (layout.avail >> 32) as u32);
            core::ptr::write_volatile(&mut regs.queue_used_low, layout.used as u32);
            core::ptr::write_volatile(&mut regs.queue_used_high, (layout.used >> 32) as u32);
            core::ptr::write_volatile(&mut regs.queue_ready, 0);
        }
        Ok(())
    }

    fn enable_queue_exact(&mut self, queue_index: u16) -> Result<(), TransportError> {
        self.ensure_modern()?;
        let ready = unsafe {
            let regs = &mut *self.regs;
            core::ptr::write_volatile(&mut regs.queue_sel, queue_index as u32);
            core::ptr::write_volatile(&mut regs.queue_ready, 1);
            core::ptr::read_volatile(&regs.queue_ready)
        };
        if ready != 1 {
            return Err(TransportError::Unsupported(
                "virtio-mmio QueueReady enable readback mismatch",
            ));
        }
        Ok(())
    }

    fn close_queue_exact(
        &mut self,
        queue_index: u16,
    ) -> Result<super::QueueCloseReceiptV1, TransportError> {
        self.ensure_modern()?;
        let ready = unsafe {
            let regs = &mut *self.regs;
            core::ptr::write_volatile(&mut regs.queue_sel, queue_index as u32);
            core::ptr::write_volatile(&mut regs.queue_ready, 0);
            core::ptr::read_volatile(&regs.queue_ready)
        };
        if ready != 0 {
            return Err(TransportError::Unsupported(
                "virtio-mmio QueueReady close readback mismatch",
            ));
        }
        Ok(super::QueueCloseReceiptV1 {
            queue_index,
            device_reset_confirmed: false,
        })
    }

    fn capability(&self) -> Option<Capability> {
        Some(self.cap)
    }

    fn notify_queue(&mut self, queue_index: u16) -> Result<(), TransportError> {
        unsafe {
            let regs = &mut *self.regs;
            core::ptr::write_volatile(&mut regs.queue_notify, queue_index as u32);
        }
        Ok(())
    }

    fn debug_read_isr_status(&mut self) -> Result<u8, TransportError> {
        Err(TransportError::Unsupported(
            "debug ISR status not available for modern transport",
        ))
    }

    fn ack_interrupt(&mut self) -> Result<(), TransportError> {
        unsafe {
            let regs = &mut *self.regs;
            let status = core::ptr::read_volatile(&regs.interrupt_status);
            if status != 0 {
                core::ptr::write_volatile(&mut regs.interrupt_ack, status);
            }
            crate::serial_println!("[VIRTIO] modern ISR status=0x{:08x}", status);
        }
        Ok(())
    }
}

unsafe impl Send for ModernMmioTransport {}
