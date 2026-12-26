//! A split queue can reuse its pages only after the device acknowledges its reset.
use super::{VirtioNet, VirtioPciCommonCfg, mfence_lfence};
use crate::virtio::queue::QueueContractFailureV1 as Failure;
use core::ptr;

pub(super) const FEATURE: u64 = 1 << 40;
pub(super) const COMMON_BYTES: u32 = 60;

fn reset_hardware(common: *mut VirtioPciCommonCfg, index: u16) -> Result<(), Failure> {
    // queue_reset follows queue_notify_data in the extended PCI common config.
    // Only a negotiated RING_RESET and a verified >=60-byte BAR reach here.
    unsafe {
        let reset = common.cast::<u8>().add(58).cast::<u16>();
        ptr::write_volatile(&raw mut (*common).queue_select, index);
        mfence_lfence();
        if ptr::read_volatile(&raw const (*common).queue_select) != index
            || ptr::read_volatile(&raw const (*common).queue_enable) != 1
            || ptr::read_volatile(reset) != 0
        {
            return Err(Failure::QueueResetUnconfirmed);
        }
        ptr::write_volatile(reset, 1);
        mfence_lfence();
        for _ in 0..65536 {
            if ptr::read_volatile(reset) == 0 {
                if ptr::read_volatile(&raw const (*common).queue_enable) == 0
                    && ptr::read_volatile(&raw const (*common).queue_select) == index
                {
                    return Ok(());
                }
                break;
            }
            core::hint::spin_loop();
        }
    }
    Err(Failure::QueueResetUnconfirmed)
}

impl VirtioNet {
    pub(in crate::virtio) fn renew_exhausted_queue(&mut self, index: u16) -> Result<(), Failure> {
        if !self.can_reset_queue || !self.has_device_lease() {
            return Err(Failure::QueueIncarnationExhausted);
        }
        let common = self.common;
        let queue = match index {
            0 => &mut self.rx,
            1 => &mut self.tx,
            _ => return Err(Failure::WrongQueue),
        };
        queue.renew_retired_with(|selected| reset_hardware(common, selected))?;
        let (desc, avail, used, size) = (
            queue.desc_phys,
            queue.avail_phys,
            queue.used_phys,
            queue.size,
        );
        self.configure_queue(index, desc, avail, used, size)
            .map_err(|_| Failure::QueueResetUnconfirmed)?;
        let publications = if index == 0 {
            self.fill_rx_buffers()
                .map_err(|_| Failure::QueueResetUnconfirmed)?
        } else {
            alloc::vec::Vec::new()
        };
        self.enable_queue(index)
            .map_err(|_| Failure::QueueResetUnconfirmed)?;
        if index == 0 {
            if self.notify_queue(0).is_err() {
                for publication in publications {
                    self.rx.record_notify_indeterminate(publication)?;
                    self.close_receipt
                        .as_mut()
                        .ok_or(Failure::QueueResetUnconfirmed)?
                        .record_indeterminate_rx(publication)
                        .map_err(|_| Failure::QueueResetUnconfirmed)?;
                }
                return Err(Failure::QueueResetUnconfirmed);
            }
            for publication in publications {
                self.rx.record_notify_submitted(publication)?;
            }
        }
        Ok(())
    }
}
