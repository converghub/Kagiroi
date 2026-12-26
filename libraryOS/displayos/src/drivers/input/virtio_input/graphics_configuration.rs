//! Fixed DISPLAY notification handling through the already owned MMIO window.
//! No GPU lifecycle lock, controlq, geometry allocation or retry is used here.
use abi::graphics_bootinfo::GraphicsTransportEntryV1;
use libos_common::mac_graphics_frame::{DisplayConfigurationReceiptV1, IrqFailureCauseV1 as Cause};

// HVF's fixed MMIO syndrome consumer handles scalar register accesses and
// advances PC only. Keep complete address calculation outside the instruction;
// LLVM must not fold it into pre/post-indexed writeback or a vector access.
#[inline(never)]
pub(crate) fn read_scalar_u8(address: usize) -> u8 {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        let value: u32;
        core::arch::asm!("ldrb {value:w}, [{address}]",address=in(reg)address,value=lateout(reg)value,
            options(nostack,readonly,preserves_flags));
        value as u8
    }
    #[cfg(not(target_arch = "aarch64"))]
    unsafe {
        core::ptr::read_volatile(address as *const u8)
    }
}
#[inline(never)]
pub(crate) fn read_scalar_u32(address: usize) -> u32 {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        let value: u32;
        core::arch::asm!("ldr {value:w}, [{address}]",address=in(reg)address,value=lateout(reg)value,
            options(nostack,readonly,preserves_flags));
        u32::from_le(value)
    }
    #[cfg(not(target_arch = "aarch64"))]
    unsafe {
        u32::from_le(core::ptr::read_volatile(address as *const u32))
    }
}
#[inline(never)]
pub(super) fn write_scalar_u32(address: usize, value: u32) {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        core::arch::asm!("str {value:w}, [{address}]",address=in(reg)address,value=in(reg)value.to_le(),
            options(nostack,preserves_flags));
    }
    #[cfg(not(target_arch = "aarch64"))]
    unsafe {
        core::ptr::write_volatile(address as *mut u32, value.to_le())
    }
}

/// DISPLAY events taken and cleared since boot. The handler does no GPU work:
/// whoever owns the GPU reads the mode again when this count has moved.
static DISPLAY_EVENTS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
pub(crate) fn display_events() -> u32 {
    DISPLAY_EVENTS.load(core::sync::atomic::Ordering::Acquire)
}

pub(super) struct DisplayConfigurationV1 {
    generation_address: usize,
    device_address: usize,
    endpoint: u32,
    geometry: [u32; 3],
    counts: [u32; 2],
    completed: u32,
    unknown: bool,
    receipt: Option<DisplayConfigurationReceiptV1>,
}
impl DisplayConfigurationV1 {
    pub(super) fn prepare_with(
        entry: GraphicsTransportEntryV1,
        geometry: [u32; 3],
        mut read_u8: impl FnMut(usize) -> u8,
        mut read_u32: impl FnMut(usize) -> u32,
    ) -> Result<Self, Cause> {
        // Canonical common configuration has generation at byte 21. Both
        // addresses remain inside the exact descriptor's existing mapping.
        if !entry.canonical()
            || entry.common_len < 22
            || entry.device_len < 16
            // Any framebuffer the boot information describes: whole 32-bit
            // pixels, and rows at least as long as the width.
            || geometry[0] == 0
            || geometry[1] == 0
            || geometry[0].checked_mul(4).is_none_or(|row| geometry[2] < row)
            || geometry[2] % 4 != 0
        {
            return Err(Cause::ConfigurationBinding);
        }
        let generation_address =
            usize::try_from(entry.virtual_start + u64::from(entry.common_offset) + 21)
                .map_err(|_| Cause::ConfigurationBinding)?;
        let device_address = usize::try_from(entry.virtual_start + u64::from(entry.device_offset))
            .map_err(|_| Cause::ConfigurationBinding)?;
        if device_address % 4 != 0 {
            return Err(Cause::ConfigurationBinding);
        }
        let before = read_u8(generation_address);
        let events = read_u32(device_address);
        let counts = [read_u32(device_address + 8), read_u32(device_address + 12)];
        let after = read_u8(generation_address);
        if before != after {
            return Err(Cause::ConfigurationGeneration);
        }
        if events & !1 != 0 {
            return Err(Cause::ConfigurationEvent);
        }
        if !(1..=16).contains(&counts[0]) || counts[1] > 16 {
            return Err(Cause::ConfigurationCounts);
        }
        Ok(Self {
            generation_address,
            device_address,
            endpoint: entry.endpoint,
            geometry,
            counts,
            completed: 0,
            unknown: false,
            receipt: None,
        })
    }
    pub(super) fn handle_with(
        &mut self,
        irq_delivery: u64,
        mut read_u8: impl FnMut(usize) -> u8,
        mut read_u32: impl FnMut(usize) -> u32,
        mut write_u32: impl FnMut(usize, u32),
    ) -> Result<DisplayConfigurationReceiptV1, Cause> {
        if self.unknown
            || irq_delivery == 0
            || self.receipt.is_some_and(|v| irq_delivery <= v.irq_delivery)
        {
            self.unknown = true;
            return Err(Cause::ConfigurationBinding);
        }
        let Some(next) = self.completed.checked_add(1) else {
            self.unknown = true;
            return Err(Cause::ConfigurationBinding);
        };
        // Mark the operation irreversible before any config/clear effect.
        // A rejected read or indeterminate clear never re-enters this owner.
        self.unknown = true;
        let generation_before = read_u8(self.generation_address);
        let events_before = read_u32(self.device_address);
        let before_counts = [
            read_u32(self.device_address + 8),
            read_u32(self.device_address + 12),
        ];
        if read_u8(self.generation_address) != generation_before {
            return Err(Cause::ConfigurationGeneration);
        }
        if before_counts != self.counts {
            return Err(Cause::ConfigurationCounts);
        }
        if events_before != 1 {
            return Err(Cause::ConfigurationEvent);
        }
        write_u32(self.device_address + 4, 1);
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        let generation_after = read_u8(self.generation_address);
        let events_after = read_u32(self.device_address);
        let after_counts = [
            read_u32(self.device_address + 8),
            read_u32(self.device_address + 12),
        ];
        if generation_after != generation_before
            || read_u8(self.generation_address) != generation_after
        {
            return Err(Cause::ConfigurationGeneration);
        }
        if after_counts != self.counts {
            return Err(Cause::ConfigurationCounts);
        }
        if events_after != 0 {
            return Err(Cause::ConfigurationClear);
        }
        let receipt = DisplayConfigurationReceiptV1 {
            generation_before,
            generation_after,
            event_count: next,
            endpoint: self.endpoint,
            num_scanouts: self.counts[0],
            num_capsets: self.counts[1],
            events_before,
            clear_mask: 1,
            events_after,
            width: self.geometry[0],
            height: self.geometry[1],
            stride_bytes: self.geometry[2],
            irq_delivery,
        };
        if !receipt.valid() {
            return Err(Cause::ConfigurationBinding);
        }
        self.completed = next;
        self.receipt = Some(receipt);
        self.unknown = false;
        DISPLAY_EVENTS.fetch_add(1, core::sync::atomic::Ordering::AcqRel);
        Ok(receipt)
    }
    pub(super) fn handle(
        &mut self,
        irq_delivery: u64,
    ) -> Result<DisplayConfigurationReceiptV1, Cause> {
        let receipt = self.handle_with(
            irq_delivery,
            read_scalar_u8,
            read_scalar_u32,
            write_scalar_u32,
        )?;
        #[cfg(target_os = "none")]
        crate::serial_println!(
            "[GUI][GPU] display configuration accepted event={} generation={}",
            receipt.event_count,
            receipt.generation_after
        );
        Ok(receipt)
    }
    pub(super) fn receipt(&self) -> Option<DisplayConfigurationReceiptV1> {
        self.receipt
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn entry() -> GraphicsTransportEntryV1 {
        GraphicsTransportEntryV1 {
            binding: abi::capability::CapToken {
                res_id: 0xf0000001,
                rights: abi::iommu_control::RIGHTS,
                mac: 9,
            },
            endpoint: 40,
            endpoint_resource: 0xf0000002,
            endpoint_incarnation: 1,
            virtual_start: 0x0000_0003_3800_0000,
            byte_len: 16384,
            common_offset: 0,
            common_len: 4096,
            notify_offset: 4096,
            notify_len: 4096,
            notify_multiplier: 4,
            isr_offset: 8192,
            isr_len: 1,
            device_offset: 12288,
            device_len: 4096,
        }
    }
    #[test]
    fn known_display_is_cleared_once_with_stable_counts_and_generation() {
        let entry = entry();
        assert!(entry.canonical());
        let base = entry.virtual_start as usize + entry.device_offset as usize;
        let events = core::cell::Cell::new(1);
        let read = |address| match address - base {
            0 => events.get(),
            8 => 1,
            12 => 2,
            _ => panic!("unexpected config read"),
        };
        let mut owner =
            DisplayConfigurationV1::prepare_with(entry, [1280, 720, 5120], |_| 4, read).unwrap();
        let writes = core::cell::Cell::new(0);
        let counted = display_events();
        let receipt = owner
            .handle_with(
                7,
                |_| 5,
                read,
                |address, value| {
                    assert_eq!((address, value), (base + 4, 1));
                    writes.set(writes.get() + 1);
                    events.set(0);
                },
            )
            .unwrap();
        // Whoever owns the GPU watches this count: the cleared event moved
        // it (other tests of this file may move it too).
        assert!(display_events().wrapping_sub(counted) >= 1);
        assert_eq!(writes.get(), 1);
        assert_eq!(receipt.event_count, 1);
        assert_eq!(receipt.generation_before, 5);
        assert_eq!(owner.receipt(), Some(receipt));
    }
    #[test]
    fn any_framebuffer_of_whole_pixels_binds_and_a_short_row_does_not() {
        let entry = entry();
        let base = entry.virtual_start as usize + entry.device_offset as usize;
        let read = |address: usize| match address - base {
            0 => 0,
            8 => 1,
            12 => 2,
            _ => panic!("unexpected config read"),
        };
        for geometry in [
            [1280, 720, 5120],
            [1920, 1080, 7680],
            [1600, 900, 6400],
            [1928, 1080, 7712],
            [2560, 1440, 10240],
            // A padded row is as valid as an exact one.
            [1366, 768, 5504],
        ] {
            let owner = DisplayConfigurationV1::prepare_with(entry, geometry, |_| 4, read)
                .unwrap_or_else(|_| panic!("{geometry:?}"));
            assert_eq!(owner.geometry, geometry);
        }
        for geometry in [
            [0, 720, 5120],
            [1280, 0, 5120],
            [1920, 1080, 5120],
            [1280, 720, 5122],
            [u32::MAX, 720, 5120],
        ] {
            assert_eq!(
                DisplayConfigurationV1::prepare_with(entry, geometry, |_| 4, read).err(),
                Some(Cause::ConfigurationBinding),
                "{geometry:?}"
            );
        }
    }
    #[test]
    fn unknown_event_generation_counts_or_clear_never_retries_or_reallocates() {
        for mode in 0..4 {
            let entry = entry();
            let base = entry.virtual_start as usize + entry.device_offset as usize;
            let mut owner = DisplayConfigurationV1::prepare_with(
                entry,
                [1280, 720, 5120],
                |_| 4,
                |a| {
                    if a == base + 8 {
                        1
                    } else if a == base + 12 {
                        2
                    } else {
                        0
                    }
                },
            )
            .unwrap();
            let calls = core::cell::Cell::new(0);
            let writes = core::cell::Cell::new(0);
            let result = owner.handle_with(
                7,
                |_| {
                    let n = calls.get();
                    calls.set(n + 1);
                    if mode == 1 && n != 0 { 5 } else { 4 }
                },
                |a| {
                    if a == base {
                        if mode == 0 { 2 } else { 1 }
                    } else if a == base + 8 {
                        if mode == 2 { 2 } else { 1 }
                    } else {
                        2
                    }
                },
                |_, _| writes.set(writes.get() + 1),
            );
            assert!(result.is_err());
            assert_eq!(writes.get(), u32::from(mode == 3));
            assert!(
                owner
                    .handle_with(
                        7,
                        |_| panic!("no generation replay"),
                        |_| panic!("no config replay"),
                        |_, _| panic!("no clear replay")
                    )
                    .is_err()
            );
            assert!(owner.receipt().is_none());
        }
        // A framebuffer whose rows are shorter than its width is refused
        // before the device is read at all.
        assert!(
            DisplayConfigurationV1::prepare_with(
                entry(),
                [1920, 1080, 5120],
                |_| panic!("wrong geometry"),
                |_| panic!("wrong geometry")
            )
            .is_err()
        );
    }
}
