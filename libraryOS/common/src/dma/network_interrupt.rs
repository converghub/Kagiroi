//! Consume the single outstanding delivery of an owned, one-shot PCI level line.
use super::*;
use core::ptr;
use core::sync::atomic::{AtomicU32, Ordering};

const RING_LEN: u32 = 64;

#[repr(C)]
struct IrqStatePage {
    write: AtomicU32,
    len: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct IrqEvent {
    kind: u32,
    intid: u32,
    data: u64,
}

fn same_delivery(
    observed: pci_irq::LineObservation,
    previous: pci_irq::LineObservation,
    phase: u32,
    delivered: u64,
) -> bool {
    observed.phase == phase
        && observed.resource_incarnation == previous.resource_incarnation
        && observed.address_root == previous.address_root
        && observed.ring_generation == previous.ring_generation
        && observed.delivered == delivered
        && observed.lost == 0
}

fn pending_event(len: u32, read: u32, write: u32, consumed: u64) -> Result<bool> {
    if len != RING_LEN || read != consumed as u32 {
        return Err(Error::IOError);
    }
    match write.wrapping_sub(read) {
        0 => Ok(false),
        1 => Ok(true),
        // The GIC level line is masked until the sole owner rearms it.
        _ => Err(Error::IOError),
    }
}

impl PollingEndpointDma<{ role::PURPOSE_NETWORK }> {
    /// Acknowledge the verified virtio ISR after polling the used queues. A
    /// completed delivery requires another queue poll before the caller sleeps.
    /// Busy is effect-free at the control boundary. A deferred rearm retains
    /// the masked receipt and never reads the clear-on-read ISR twice.
    pub fn acknowledge_network_irq(&mut self) -> Result<bool> {
        let result = self.acknowledge_bound_network_irq();
        if matches!(result, Err(error) if error != Error::WouldBlock) {
            self.irq_state = IrqState::Unknown;
        }
        result
    }

    fn acknowledge_bound_network_irq(&mut self) -> Result<bool> {
        let IrqState::Bound(mut last) = self.irq_state else {
            return Err(Error::PermissionDenied);
        };
        if last.phase == pci_irq::BOUND {
            let state = self.irq_ring[0] as *const IrqStatePage;
            let events = self.irq_ring[1] as *const IrqEvent;
            let door = self.irq_ring[2] as *const AtomicU32;
            // activate pinned and verified these three pages for this owner.
            let (len, write, read) = unsafe {
                (
                    ptr::read_volatile(ptr::addr_of!((*state).len)),
                    (*state).write.load(Ordering::Acquire),
                    (*door).load(Ordering::Acquire),
                )
            };
            if !pending_event(len, read, write, last.delivered)? {
                return Ok(false);
            }
            let event = unsafe { ptr::read_volatile(events.add((read % RING_LEN) as usize)) };
            if event.kind != abi::event::EVENT_TYPE_IRQ
                || event.intid != last.intid
                || event.data != 0
            {
                return Err(Error::IOError);
            }
            let consumed = last.delivered.checked_add(1).ok_or(Error::IOError)?;
            let observed = self.observe_irq(pci_irq::OBSERVE_LINE)?;
            if !same_delivery(observed, last, pci_irq::MASKED, consumed) {
                return Err(Error::IOError);
            }
            let entry = self.endpoint.entry;
            let isr = entry
                .virtual_start
                .checked_add(u64::from(entry.isr_offset))
                .and_then(|addr| usize::try_from(addr).ok())
                .ok_or(Error::InvalidArgument)?;
            // The entry was checked against this endpoint's MMIO descriptor,
            // including the ISR byte. Bit zero is queue, bit one is config.
            let status = unsafe { ptr::read_volatile(isr as *const u8) };
            if status & !3 != 0 {
                return Err(Error::IOError);
            }
            unsafe { (*door).store(write, Ordering::Release) };
            self.irq_state = IrqState::Bound(observed);
            last = observed;
        } else if last.phase == pci_irq::MASKED {
            let observed = self.observe_irq(pci_irq::OBSERVE_LINE)?;
            if !same_delivery(observed, last, pci_irq::MASKED, last.delivered) {
                return Err(Error::IOError);
            }
        } else {
            return Err(Error::IOError);
        }
        let rearmed = self.observe_irq(pci_irq::REARM)?;
        if !same_delivery(rearmed, last, pci_irq::BOUND, last.delivered) {
            return Err(Error::IOError);
        }
        self.irq_state = IrqState::Bound(rearmed);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_shot_delivery_wraps_without_accepting_cursor_drift_or_loss() {
        assert_eq!(pending_event(64, 0, 0, 0), Ok(false));
        assert_eq!(
            pending_event(64, u32::MAX, 0, u64::from(u32::MAX)),
            Ok(true)
        );
        assert_eq!(pending_event(64, 0, 1, 1u64 << 32), Ok(true));
        for (len, read, write, consumed) in
            [(63, 0, 1, 0), (64, 2, 3, 1), (64, 0, 2, 0), (64, 1, 0, 1)]
        {
            assert_eq!(
                pending_event(len, read, write, consumed),
                Err(Error::IOError)
            );
        }
    }

    #[test]
    fn rearm_receipt_retains_the_exact_owner_generation_and_delivered_count() {
        let last = pci_irq::LineObservation {
            resource_incarnation: 7,
            address_root: 0x9000,
            ring_generation: 4,
            phase: pci_irq::BOUND,
            delivered: 10,
            ..Default::default()
        };
        let ok = pci_irq::LineObservation {
            phase: pci_irq::MASKED,
            delivered: 11,
            ..last
        };
        assert!(same_delivery(ok, last, pci_irq::MASKED, 11));
        for bad in [
            pci_irq::LineObservation {
                address_root: 0xa000,
                ..ok
            },
            pci_irq::LineObservation {
                resource_incarnation: 8,
                ..ok
            },
            pci_irq::LineObservation {
                ring_generation: 6,
                ..ok
            },
            pci_irq::LineObservation { lost: 1, ..ok },
            pci_irq::LineObservation {
                delivered: 12,
                ..ok
            },
            last,
        ] {
            assert!(!same_delivery(bad, last, pci_irq::MASKED, 11));
        }
    }
}
