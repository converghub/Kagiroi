#[path = "../src/drivers/input/virtio_input/bound_input_irq.rs"]
mod irq;
#[path = "../src/drivers/input/virtio_input/bound_input_retirement.rs"]
mod retirement;

// What `poweroff` and `shutdown` do where this stop cannot begin.
#[path = "support/machine_power_tests.rs"]
mod machine_power_tests;

use abi::capability::CapToken;
use core::sync::atomic::{AtomicU32, Ordering};
use libos_common::Error;
use retirement::*;
use std::cell::RefCell;

#[test]
fn configuration_scalar_reads_preserve_u8_and_u32_widths() {
    let words = [0x12345678u32, 0x90abcdefu32];
    let address = words.as_ptr() as usize;
    assert_eq!(irq::read_scalar_u8(address), 0x78);
    assert_eq!(irq::read_scalar_u8(address + 1), 0x56);
    assert_eq!(irq::read_scalar_u32(address), 0x12345678);
    assert_eq!(irq::read_scalar_u32(address + 4), 0x90abcdef);
}

fn irq_entry(endpoint: u32, intid: u32) -> abi::pci_irq::Entry {
    abi::pci_irq::Entry {
        endpoint,
        intid,
        trigger: 4,
        controller: 0x8000000,
        bus: 0,
        device: 2,
        function: 0,
        pin: 1,
        vendor_id: 0x1af4,
        device_id: 0x1052,
        capability: CapToken {
            res_id: 0x10000000 | intid,
            rights: abi::pci_irq::RIGHTS,
            mac: 9,
        },
    }
}
fn irq_observation(
    operation: u32,
    phase: u32,
    intid: u32,
    delivered: u64,
) -> abi::pci_irq::LineObservation {
    abi::pci_irq::LineObservation {
        version: 1,
        size: 64,
        operation,
        phase,
        owner_pid: 3,
        intid,
        trigger: 4,
        resource_incarnation: 7,
        address_root: 0x1000,
        ring_generation: 2,
        delivered,
        lost: 0,
    }
}

#[test]
fn irq_actor_snapshots_retain_only_actual_known_receipts_and_unbound_observe_has_no_effect() {
    let owner = irq::BoundInputIrqV1::new();
    assert!(owner.delivery_snapshot().is_none());
    assert!(owner.observe_current().is_err()); // Fresh rejects before native syscall.
    let mut memory = IrqMemory::new();
    memory.bind(&owner);
    assert_eq!(
        owner.delivery_snapshot(),
        Some(irq_observation(
            abi::pci_irq::OBSERVE_LINE,
            abi::pci_irq::BOUND,
            48,
            0
        ))
    );
    memory.event(abi::event::EVENT_TYPE_IRQ, 48);
    unsafe {
        owner
            .drain_with(|r, out| {
                *out = irq_observation(r.operation, abi::pci_irq::MASKED, 48, 1);
                0
            })
            .unwrap();
    }
    assert_eq!(owner.delivery_snapshot().unwrap().delivered, 1);
    owner
        .retire_with(|r, out| {
            *out = irq_observation(r.operation, abi::pci_irq::RETIRED, 48, 1);
            0
        })
        .unwrap();
    assert_eq!(
        owner.delivery_snapshot().unwrap().operation,
        abi::pci_irq::RETIRE_LINE
    );
    let other = irq::BoundInputIrqV1::new();
    let mut other_memory = IrqMemory::new();
    other_memory.bind(&other);
    other.invalidate();
    assert!(other.delivery_snapshot().is_none());
}
struct IrqMemory {
    state: Box<irq::RingState>,
    events: Box<[irq::RingEvent; 64]>,
    door: Box<irq::Doorbell>,
}
impl IrqMemory {
    fn new() -> Self {
        Self {
            state: Box::new(irq::RingState {
                write: AtomicU32::new(0),
                len: 64,
            }),
            events: Box::new([irq::RingEvent::default(); 64]),
            door: Box::new(irq::Doorbell {
                read: AtomicU32::new(0),
            }),
        }
    }
    fn bind(&mut self, owner: &irq::BoundInputIrqV1) {
        owner
            .bind_with(
                irq_entry(24, 48),
                3,
                |_, out| {
                    *out = [
                        &*self.state as *const _ as u64,
                        self.events.as_ptr() as u64,
                        &*self.door as *const _ as u64,
                    ];
                    0
                },
                |r, out| {
                    *out = irq_observation(r.operation, abi::pci_irq::BOUND, 48, 0);
                    0
                },
            )
            .unwrap();
    }
    fn event(&mut self, kind: u32, intid: u32) {
        self.events[0] = irq::RingEvent {
            kind,
            intid,
            data: 0,
        };
        self.state.write.store(1, Ordering::Release);
    }
}
#[test]
fn actual_split_ring_requires_masked_receipt_then_shared_line_rearm_and_cached_retire() {
    use abi::pci_irq as a;
    let owner = irq::BoundInputIrqV1::new();
    let mut memory = IrqMemory::new();
    memory.bind(&owner);
    assert!(owner.matches_line(&irq_entry(25, 48)));
    assert!(owner.baseline().is_some());
    memory.event(abi::event::EVENT_TYPE_IRQ, 48);
    assert!(
        unsafe {
            owner.drain_with(|r, out| {
                *out = irq_observation(r.operation, a::MASKED, 48, 1);
                0
            })
        }
        .unwrap()
    );
    assert_eq!(memory.door.read.load(Ordering::Acquire), 1);
    // Both endpoint ISRs/used batches belong between these two operations.
    assert_eq!(
        owner.rearm_with(|r, out| {
            *out = irq_observation(r.operation, a::BOUND, 48, 1);
            0
        }),
        Ok(true)
    );
    assert!(
        !unsafe {
            owner.drain_with(|r, out| {
                *out = irq_observation(r.operation, a::BOUND, 48, 1);
                0
            })
        }
        .unwrap()
    );
    owner
        .retire_with(|r, out| {
            *out = irq_observation(r.operation, a::RETIRED, 48, 1);
            0
        })
        .unwrap();
    owner
        .retire_with(|_, _| panic!("shared line must not retire twice"))
        .unwrap();
    assert!(owner.delivery_valid());
    assert!(
        owner
            .rearm_with(|_, _| panic!("retired line must not rearm"))
            .is_err()
    );
}
#[test]
fn empty_snapshot_then_observed_irq_publication_drains_actual_ring_once() {
    use abi::pci_irq as a;
    for count in [1, 2, irq::CAPACITY] {
        let owner = irq::BoundInputIrqV1::new();
        let mut memory = IrqMemory::new();
        memory.bind(&owner);
        let mut controls = 0;
        let result = unsafe {
            owner.drain_with(|request, out| {
                controls += 1;
                assert_eq!(request.operation, a::OBSERVE_LINE);
                assert_eq!(request.capability, irq_entry(24, 48).capability);
                assert_eq!(memory.state.write.load(Ordering::Acquire), 0);
                assert_eq!(memory.door.read.load(Ordering::Acquire), 0);
                // Model complete Kernel publication between empty snapshot
                // and OBSERVE, while running the actual owner/ring consumer.
                for event in &mut memory.events[..count as usize] {
                    *event = irq::RingEvent {
                        kind: abi::event::EVENT_TYPE_IRQ,
                        intid: 48,
                        data: 0,
                    };
                }
                memory.state.write.store(count, Ordering::Release);
                *out = irq_observation(request.operation, a::MASKED, 48, u64::from(count));
                0
            })
        };
        assert_eq!(controls, 1);
        assert_eq!(result, Ok(true));
        assert_eq!(memory.door.read.load(Ordering::Acquire), count);
        assert!(owner.delivery_valid());
        assert_eq!(
            owner.delivery_snapshot().unwrap().delivered,
            u64::from(count)
        );
        assert!(
            unsafe { owner.drain_with(|_, _| panic!("no second drain before rearm")) }.is_err()
        );
        assert_eq!(
            owner.rearm_with(|request, out| {
                *out = irq_observation(request.operation, a::BOUND, 48, u64::from(count));
                0
            }),
            Ok(true)
        );
        // Repeat at a nonzero cursor; count=CAPACITY also wraps the event index.
        assert_eq!(
            unsafe {
                owner.drain_with(|request, out| {
                    controls += 1;
                    memory.events[(count % irq::CAPACITY) as usize] = irq::RingEvent {
                        kind: abi::event::EVENT_TYPE_IRQ,
                        intid: 48,
                        data: 0,
                    };
                    memory.state.write.store(count + 1, Ordering::Release);
                    *out = irq_observation(request.operation, a::MASKED, 48, u64::from(count + 1));
                    0
                })
            },
            Ok(true)
        );
        assert_eq!(controls, 2);
        assert_eq!(memory.door.read.load(Ordering::Acquire), count + 1);
        assert_eq!(
            owner.delivery_snapshot().unwrap().delivered,
            u64::from(count + 1)
        );
    }
}
#[test]
fn publication_after_bound_observation_is_left_for_next_pump_without_fabricated_consumption() {
    use abi::pci_irq as a;
    let owner = irq::BoundInputIrqV1::new();
    let mut memory = IrqMemory::new();
    memory.bind(&owner);
    let mut controls = 0;
    assert_eq!(
        unsafe {
            owner.drain_with(|request, out| {
                controls += 1;
                *out = irq_observation(request.operation, a::BOUND, 48, 0);
                // Publication follows the captured BOUND receipt, before EL0 resumes.
                memory.event(abi::event::EVENT_TYPE_IRQ, 48);
                0
            })
        },
        Ok(false)
    );
    assert_eq!(controls, 1);
    assert_eq!(memory.door.read.load(Ordering::Acquire), 0);
    assert!(owner.delivery_valid());
    assert_eq!(owner.delivery_snapshot().unwrap().delivered, 0);
    assert_eq!(
        unsafe {
            owner.drain_with(|request, out| {
                controls += 1;
                *out = irq_observation(request.operation, a::MASKED, 48, 1);
                0
            })
        },
        Ok(true)
    );
    assert_eq!(controls, 2);
    assert_eq!(memory.door.read.load(Ordering::Acquire), 1);
    assert_eq!(owner.delivery_snapshot().unwrap().delivered, 1);
}
#[test]
fn raced_publication_keeps_ring_receipt_scope_and_control_failures_sticky() {
    use abi::pci_irq as a;
    for mode in 0..17 {
        let owner = irq::BoundInputIrqV1::new();
        let mut memory = IrqMemory::new();
        memory.bind(&owner);
        let mut controls = 0;
        let result = unsafe {
            owner.drain_with(|request, out| {
                controls += 1;
                memory.event(abi::event::EVENT_TYPE_IRQ, 48);
                *out = irq_observation(request.operation, a::MASKED, 48, 1);
                match mode {
                    0 => memory.events[0].kind = abi::event::EVENT_TYPE_ABORT_OVERFLOW,
                    1 => memory.events[0].intid = 49,
                    2 => memory.events[0].data = 1,
                    3 => memory.state.len = irq::CAPACITY - 1,
                    4 => memory
                        .state
                        .write
                        .store(irq::CAPACITY + 1, Ordering::Release),
                    5 => memory.state.write.store(0, Ordering::Release),
                    6 => memory.state.write.store(2, Ordering::Release), // invalid trailing event
                    7 => memory.door.read.store(1, Ordering::Release),
                    8 => out.delivered = 2,
                    9 => out.delivered = 0,
                    10 => out.lost = 1,
                    11 => out.address_root += 4096,
                    12 => out.ring_generation += 2,
                    13 => out.resource_incarnation += 1,
                    14 => out.owner_pid = 4,
                    15 => out.trigger = 1,
                    _ => return -abi::errno::EIO,
                }
                0
            })
        };
        assert!(result.is_err(), "mode {mode}");
        assert_eq!(controls, 1);
        assert_eq!(
            memory.door.read.load(Ordering::Acquire),
            u32::from(mode == 7)
        );
        if mode == 5 {
            assert_eq!(result, Err("bound_irq_delivery_receipt_mismatch"));
        }
        assert!(!owner.delivery_valid());
        assert!(owner.delivery_snapshot().is_none());
        assert!(
            unsafe { owner.drain_with(|_, _| panic!("no retry of unknown ring/control")) }.is_err()
        );
        assert!(
            owner
                .rearm_with(|_, _| panic!("unknown cannot rearm"))
                .is_err()
        );
    }
}
#[test]
fn effect_free_busy_observe_keeps_exact_ready_owner_and_unconsumed_batch() {
    use abi::pci_irq as a;
    let busy = -abi::errno::EBUSY;
    // Empty ring: the Kernel refused before any effect, so nothing is observed.
    let owner = irq::BoundInputIrqV1::new();
    let mut memory = IrqMemory::new();
    memory.bind(&owner);
    assert_eq!(unsafe { owner.drain_with(|_, _| busy) }, Ok(false));
    assert!(owner.delivery_valid());
    assert_eq!(owner.delivery_snapshot().unwrap().delivered, 0);
    assert_eq!(owner.busy_refusals(), 1);
    assert_eq!(
        unsafe {
            owner.drain_with(|r, out| {
                *out = irq_observation(r.operation, a::BOUND, 48, 0);
                0
            })
        },
        Ok(false)
    );
    // Validated batch: cursor/doorbell stay put and the next pump reads it again.
    memory.event(abi::event::EVENT_TYPE_IRQ, 48);
    assert_eq!(unsafe { owner.drain_with(|_, _| busy) }, Ok(false));
    assert_eq!(memory.door.read.load(Ordering::Acquire), 0);
    assert!(owner.delivery_valid());
    assert_eq!(owner.delivery_snapshot().unwrap().delivered, 0);
    assert_eq!(
        unsafe {
            owner.drain_with(|r, out| {
                *out = irq_observation(r.operation, a::MASKED, 48, 1);
                0
            })
        },
        Ok(true)
    );
    assert_eq!(memory.door.read.load(Ordering::Acquire), 1);
    assert_eq!(owner.delivery_snapshot().unwrap().delivered, 1);
    assert_eq!(owner.busy_refusals(), 2);
    // A publication racing the refused OBSERVE is left for the next pump.
    let raced = irq::BoundInputIrqV1::new();
    let mut raced_memory = IrqMemory::new();
    raced_memory.bind(&raced);
    assert_eq!(
        unsafe {
            raced.drain_with(|_, _| {
                raced_memory.event(abi::event::EVENT_TYPE_IRQ, 48);
                busy
            })
        },
        Ok(false)
    );
    assert_eq!(raced_memory.door.read.load(Ordering::Acquire), 0);
    assert_eq!(
        unsafe {
            raced.drain_with(|r, out| {
                *out = irq_observation(r.operation, a::MASKED, 48, 1);
                0
            })
        },
        Ok(true)
    );
    assert_eq!(raced_memory.door.read.load(Ordering::Acquire), 1);
}
#[test]
fn busy_rearm_is_deferred_until_an_exact_masked_receipt_and_never_drains_first() {
    use abi::pci_irq as a;
    let busy = -abi::errno::EBUSY;
    let drained = || {
        let owner = irq::BoundInputIrqV1::new();
        let mut memory = IrqMemory::new();
        memory.bind(&owner);
        memory.event(abi::event::EVENT_TYPE_IRQ, 48);
        assert_eq!(
            unsafe {
                owner.drain_with(|r, out| {
                    *out = irq_observation(r.operation, a::MASKED, 48, 1);
                    0
                })
            },
            Ok(true)
        );
        (owner, memory)
    };
    let (owner, _memory) = drained();
    use libos_common::vinput_diagnostic as vdiag;
    assert_eq!(owner.diag_state_bits(), vdiag::LINE_BOUND);
    assert_eq!(owner.rearm_with(|_, _| busy), Ok(false));
    assert!(owner.delivery_valid());
    assert_eq!(
        owner.diag_state_bits(),
        vdiag::LINE_BOUND | vdiag::LINE_DEFERRED_REARM
    );
    // Deferred: neither a second REARM nor a drain can bypass the resume.
    assert!(
        owner
            .rearm_with(|_, _| panic!("deferred rearm resumes only before drain"))
            .is_err()
    );
    assert!(unsafe { owner.drain_with(|_, _| panic!("no drain while deferred")) }.is_err());
    assert!(owner.delivery_valid());
    // OBSERVE refused again: still deferred, nothing changed.
    assert_eq!(owner.resume_deferred_rearm_with(|_, _| busy), Ok(false));
    // Exact masked receipt, then REARM refused again: still deferred.
    let mut calls = Vec::new();
    assert_eq!(
        owner.resume_deferred_rearm_with(|r, out| {
            calls.push(r.operation);
            if r.operation == a::OBSERVE_LINE {
                *out = irq_observation(r.operation, a::MASKED, 48, 1);
                0
            } else {
                busy
            }
        }),
        Ok(false)
    );
    assert_eq!(calls, [a::OBSERVE_LINE, a::REARM]);
    calls.clear();
    assert_eq!(
        owner.resume_deferred_rearm_with(|r, out| {
            calls.push(r.operation);
            let phase = if r.operation == a::OBSERVE_LINE {
                a::MASKED
            } else {
                a::BOUND
            };
            *out = irq_observation(r.operation, phase, 48, 1);
            0
        }),
        Ok(true)
    );
    assert_eq!(calls, [a::OBSERVE_LINE, a::REARM]);
    assert_eq!(owner.diag_state_bits(), vdiag::LINE_BOUND);
    assert_eq!(
        owner.resume_deferred_rearm_with(|_, _| panic!("nothing deferred")),
        Ok(true)
    );
    assert_eq!(
        unsafe {
            owner.drain_with(|r, out| {
                *out = irq_observation(r.operation, a::BOUND, 48, 1);
                0
            })
        },
        Ok(false)
    );
    assert_eq!(owner.busy_refusals(), 3);
    // A line no longer MASKED at the consumed count, a loss, or a non-busy
    // status is sticky unknown and is never asked to REARM.
    for mode in 0..5 {
        let (owner, _memory) = drained();
        assert_eq!(owner.rearm_with(|_, _| busy), Ok(false));
        let result = owner.resume_deferred_rearm_with(|r, out| {
            assert_eq!(r.operation, a::OBSERVE_LINE, "mode {mode}");
            *out = irq_observation(r.operation, a::MASKED, 48, 1);
            match mode {
                0 => out.phase = a::BOUND,
                1 => out.phase = a::UNKNOWN,
                2 => out.delivered = 2,
                3 => out.lost = 1,
                _ => return -abi::errno::EIO,
            }
            0
        });
        assert!(result.is_err(), "mode {mode}");
        assert!(!owner.delivery_valid());
        assert_ne!(owner.diag_state_bits() & vdiag::LINE_INVALIDATED, 0);
        assert!(
            owner
                .resume_deferred_rearm_with(|_, _| panic!("unknown cannot resume"))
                .is_err()
        );
    }
    // A non-busy REARM failure remains sticky unknown as before.
    let (owner, _memory) = drained();
    assert!(owner.rearm_with(|_, _| -abi::errno::EIO).is_err());
    assert!(!owner.delivery_valid());
}
#[test]
fn only_exact_ebusy_is_effect_free_every_other_control_status_stays_sticky() {
    use abi::pci_irq as a;
    for status in [
        -abi::errno::EIO,
        -abi::errno::EPERM,
        -abi::errno::EINVAL,
        -abi::errno::EAGAIN,
        -1,
        abi::errno::EBUSY,
    ] {
        let owner = irq::BoundInputIrqV1::new();
        let mut memory = IrqMemory::new();
        memory.bind(&owner);
        assert!(
            unsafe { owner.drain_with(|_, _| status) }.is_err(),
            "{status}"
        );
        assert!(!owner.delivery_valid(), "{status}");
        assert_eq!(owner.busy_refusals(), 0);
        let observed = irq::BoundInputIrqV1::new();
        let mut observed_memory = IrqMemory::new();
        observed_memory.bind(&observed);
        assert!(observed.observe_current_with(|_, _| status).is_err());
        assert!(!observed.delivery_valid(), "{status}");
    }
    let owner = irq::BoundInputIrqV1::new();
    let mut memory = IrqMemory::new();
    memory.bind(&owner);
    assert_eq!(
        owner.observe_current_with(|_, _| -abi::errno::EBUSY),
        Err(irq::CONTROL_BUSY)
    );
    assert!(owner.delivery_valid());
    assert_eq!(
        owner
            .observe_current_with(|r, out| {
                *out = irq_observation(r.operation, a::BOUND, 48, 0);
                0
            })
            .unwrap()
            .delivered,
        0
    );
}
#[test]
fn overflow_foreign_and_oversized_backlog_are_sticky_even_with_zero_kernel_lost() {
    for mode in 0..4 {
        let owner = irq::BoundInputIrqV1::new();
        let mut memory = IrqMemory::new();
        memory.bind(&owner);
        memory.event(
            if mode == 0 {
                abi::event::EVENT_TYPE_ABORT_OVERFLOW
            } else {
                abi::event::EVENT_TYPE_IRQ
            },
            if mode == 1 { 49 } else { 48 },
        );
        if mode == 2 {
            memory.state.write.store(65, Ordering::Release);
        }
        if mode == 3 {
            memory.door.read.store(1, Ordering::Release);
        }
        assert!(unsafe { owner.drain_with(|_, _| panic!("reject ring before control")) }.is_err());
        assert!(!owner.delivery_valid());
        assert!(owner.rearm_with(|_, _| panic!("no rearm on loss")).is_err());
        owner
            .retire_with(|r, out| {
                *out = irq_observation(r.operation, abi::pci_irq::RETIRED, 48, 1);
                0
            })
            .unwrap();
        assert!(!owner.delivery_valid());
    }
}
#[test]
fn changed_lifetime_or_delivery_count_never_advances_cursor_or_rearms() {
    for mode in 0..4 {
        let owner = irq::BoundInputIrqV1::new();
        let mut memory = IrqMemory::new();
        memory.bind(&owner);
        memory.event(abi::event::EVENT_TYPE_IRQ, 48);
        assert!(
            unsafe {
                owner.drain_with(|r, out| {
                    *out = irq_observation(r.operation, abi::pci_irq::MASKED, 48, 1);
                    match mode {
                        0 => out.ring_generation += 2,
                        1 => out.resource_incarnation += 1,
                        2 => out.address_root += 4096,
                        _ => out.delivered += 1,
                    };
                    0
                })
            }
            .is_err()
        );
        assert_eq!(memory.door.read.load(Ordering::Acquire), 0);
        assert!(!owner.delivery_valid());
        assert!(
            owner
                .rearm_with(|_, _| panic!("changed scope cannot rearm"))
                .is_err()
        );
    }
}
#[test]
fn failed_rearm_and_retire_keep_unknown_no_retry_and_native_host_cannot_bind() {
    let owner = irq::BoundInputIrqV1::new();
    let mut memory = IrqMemory::new();
    memory.bind(&owner);
    memory.event(abi::event::EVENT_TYPE_IRQ, 48);
    assert!(
        unsafe {
            owner.drain_with(|r, out| {
                *out = irq_observation(r.operation, abi::pci_irq::MASKED, 48, 1);
                0
            })
        }
        .unwrap()
    );
    assert!(owner.rearm_with(|_, _| -1).is_err());
    assert!(!owner.delivery_valid());
    assert!(owner.retire_with(|_, _| -1).is_err());
    assert!(
        owner
            .retire_with(|_, _| panic!("lost retirement output cannot replay"))
            .is_err()
    );
    let native = irq::BoundInputIrqV1::new();
    assert!(native.bind(irq_entry(24, 48), 3).is_err());
    assert!(unsafe { native.drain() }.is_err());
    assert!(native.rearm().is_err());
    // Nothing is deferred, so no control is issued and drain still refuses.
    assert_eq!(native.resume_deferred_rearm(), Ok(true));
    assert!(unsafe { native.drain() }.is_err());
    assert!(native.retire().is_err());
    native.invalidate();
}

#[test]
fn irq_mask_failure_blocks_unmap_and_keeps_successful_stop_prefix() {
    let owner = armed();
    assert_eq!(
        owner.retire_with(
            |_| stopped(),
            || {
                let snapshot = owner.snapshot();
                assert_eq!(snapshot.pending, Some(BoundInputRetirementStepV1::MaskIrqs));
                assert_eq!(snapshot.stops, [Some(stopped()); 2]);
                Err(Error::IOError)
            },
            |_, _| panic!("IRQ unknown forbids DMA retirement")
        ),
        Err(BoundInputRetirementErrorV1::IrqMaskFailed(Error::IOError))
    );
    assert_eq!(owner.snapshot().irq_mask, Some(Err(Error::IOError)));
    assert_eq!(owner.snapshot().unmaps, [None; 2]);
    assert!(
        owner
            .retire_with(
                |_| panic!("no stop replay"),
                || panic!("no IRQ retry"),
                |_, _| panic!("no unmap")
            )
            .is_err()
    );
}

// Models test the actual local coordinator; no device/Kernel proof is issued.
fn owners() -> [BoundInputDmaOwnerV1; 2] {
    core::array::from_fn(|slot| BoundInputDmaOwnerV1 {
        region_id: slot as u32 + 1,
        capability: CapToken {
            res_id: 0x4000_0010 + slot as u32,
            rights: 3,
            mac: 31 + slot as u64,
        },
    })
}
fn stopped() -> BoundInputStopObservationV1 {
    BoundInputStopObservationV1 {
        status_reset: true,
        queue_stopped: true,
        bus_master_off: true,
    }
}
fn armed() -> BoundInputRetirementV1 {
    let owner = BoundInputRetirementV1::new();
    owner.arm(owners()).unwrap();
    owner
}

#[test]
fn exact_stop_then_unmap_order_preserves_pending_and_unlocks_callbacks() {
    let owner = armed();
    let operations = RefCell::new(Vec::new());
    owner
        .retire_with(
            |slot| {
                assert_eq!(
                    owner.snapshot().pending,
                    Some(BoundInputRetirementStepV1::Stop(slot))
                );
                operations.borrow_mut().push((false, slot));
                stopped()
            },
            || Ok(()),
            |slot, operand| {
                let snapshot = owner.snapshot();
                assert_eq!(
                    snapshot.pending,
                    Some(BoundInputRetirementStepV1::Unmap(slot))
                );
                assert_eq!(snapshot.stops, [Some(stopped()); 2]);
                assert_eq!(operand, owners()[slot]);
                operations.borrow_mut().push((true, slot));
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(
        *operations.borrow(),
        [(false, 1), (false, 0), (true, 1), (true, 0)]
    );
    let snapshot = owner.snapshot();
    assert_eq!(
        snapshot.phase,
        BoundInputRetirementPhaseV1::ParentRetirementPending
    );
    assert_eq!(snapshot.pending, None);
    assert_eq!(snapshot.unmaps, [Some(Ok(())); 2]);
    assert_eq!(snapshot.owners, Some(owners()));
    owner
        .retire_with(
            |_| panic!("no stop replay"),
            || Ok(()),
            |_, _| panic!("no UNMAP replay"),
        )
        .unwrap();
}

#[test]
fn every_incomplete_stop_blocks_unmap_and_is_sticky() {
    for observation in [
        BoundInputStopObservationV1::default(),
        BoundInputStopObservationV1 {
            status_reset: true,
            queue_stopped: true,
            bus_master_off: false,
        },
        BoundInputStopObservationV1 {
            status_reset: true,
            queue_stopped: false,
            bus_master_off: true,
        },
        BoundInputStopObservationV1 {
            status_reset: false,
            queue_stopped: true,
            bus_master_off: true,
        },
    ] {
        let owner = armed();
        assert_eq!(
            owner.retire_with(
                |slot| { if slot == 1 { observation } else { stopped() } },
                || Ok(()),
                |_, _| panic!("stop incomplete")
            ),
            Err(BoundInputRetirementErrorV1::StopIncomplete(1))
        );
        let snapshot = owner.snapshot();
        assert_eq!(snapshot.phase, BoundInputRetirementPhaseV1::Quarantined);
        assert_eq!(snapshot.stops, [Some(stopped()), Some(observation)]);
        assert_eq!(snapshot.unmaps, [None; 2]);
        assert_eq!(snapshot.pending, Some(BoundInputRetirementStepV1::Stop(1)));
        assert!(
            owner
                .retire_with(|_| panic!("no retry"), || Ok(()), |_, _| panic!("no retry"))
                .is_err()
        );
    }
}

#[test]
fn second_stop_failure_preserves_first_stop_without_unmap() {
    let owner = armed();
    let partial = BoundInputStopObservationV1 {
        status_reset: true,
        queue_stopped: false,
        bus_master_off: true,
    };
    assert_eq!(
        owner.retire_with(
            |slot| if slot == 1 { stopped() } else { partial },
            || Ok(()),
            |_, _| panic!("both stops required")
        ),
        Err(BoundInputRetirementErrorV1::StopIncomplete(0))
    );
    assert_eq!(owner.snapshot().stops, [Some(partial), Some(stopped())]);
    assert_eq!(owner.snapshot().unmaps, [None; 2]);
}

#[test]
fn failed_unmap_retains_exact_prefix_and_never_accepts_absence_or_replays() {
    for failed_slot in 0..2 {
        for error in [
            Error::PermissionDenied,
            Error::IOError,
            Error::NotFound,
            Error::WouldBlock,
            Error::InvalidArgument,
        ] {
            let owner = armed();
            assert_eq!(
                owner.retire_with(
                    |_| stopped(),
                    || Ok(()),
                    |slot, operand| {
                        assert_eq!(operand, owners()[slot]);
                        if slot == failed_slot {
                            Err(error)
                        } else {
                            Ok(())
                        }
                    }
                ),
                Err(BoundInputRetirementErrorV1::UnmapFailed(failed_slot, error))
            );
            let snapshot = owner.snapshot();
            assert_eq!(snapshot.phase, BoundInputRetirementPhaseV1::Quarantined);
            assert_eq!(
                snapshot.pending,
                Some(BoundInputRetirementStepV1::Unmap(failed_slot))
            );
            assert_eq!(snapshot.unmaps[failed_slot], Some(Err(error)));
            assert_eq!(
                snapshot.unmaps[1],
                if failed_slot == 0 {
                    Some(Ok(()))
                } else {
                    Some(Err(error))
                }
            );
            if failed_slot == 1 {
                assert_eq!(snapshot.unmaps[0], None);
            }
            assert_eq!(snapshot.owners, Some(owners()));
            assert!(
                owner
                    .retire_with(
                        |_| panic!("no reset"),
                        || Ok(()),
                        |_, _| panic!("no UNMAP retry")
                    )
                    .is_err()
            );
        }
    }
}

#[test]
fn stop_unwind_retains_pending_operand_without_cleanup() {
    let owner = armed();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = owner.retire_with(
            |_| panic!("modeled interrupted stop"),
            || Ok(()),
            |_, _| panic!("no UNMAP"),
        );
    }));
    assert!(result.is_err());
    assert_eq!(
        owner.snapshot().phase,
        BoundInputRetirementPhaseV1::Stopping
    );
    assert_eq!(
        owner.snapshot().pending,
        Some(BoundInputRetirementStepV1::Stop(1))
    );
    assert!(
        owner
            .retire_with(
                |_| panic!("no replay"),
                || Ok(()),
                |_, _| panic!("no cleanup")
            )
            .is_err()
    );
}

#[test]
fn unmap_unwind_preserves_successful_sibling_and_pending_owner() {
    let owner = armed();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = owner.retire_with(
            |_| stopped(),
            || Ok(()),
            |slot, _| {
                if slot == 1 {
                    Ok(())
                } else {
                    panic!("modeled interrupted UNMAP")
                }
            },
        );
    }));
    assert!(result.is_err());
    let snapshot = owner.snapshot();
    assert_eq!(snapshot.phase, BoundInputRetirementPhaseV1::Unmapping);
    assert_eq!(snapshot.pending, Some(BoundInputRetirementStepV1::Unmap(0)));
    assert_eq!(snapshot.unmaps, [None, Some(Ok(()))]);
    assert_eq!(snapshot.owners, Some(owners()));
    assert!(
        owner
            .retire_with(
                |_| panic!("no replay"),
                || Ok(()),
                |_, _| panic!("no cleanup")
            )
            .is_err()
    );
}

#[test]
fn arm_rejects_aliases_and_replay_before_callbacks() {
    let mut variants = [owners(); 3];
    variants[0][1].region_id = variants[0][0].region_id;
    variants[1][1].capability.res_id = variants[1][0].capability.res_id;
    variants[2][0].capability = CapToken::default();
    for operands in variants {
        let owner = BoundInputRetirementV1::new();
        assert_eq!(
            owner.arm(operands),
            Err(BoundInputRetirementErrorV1::InvalidOwners)
        );
        assert_eq!(owner.snapshot().phase, BoundInputRetirementPhaseV1::Unarmed);
    }
    let owner = armed();
    assert_eq!(
        owner.arm(owners()),
        Err(BoundInputRetirementErrorV1::Replay)
    );
}

#[test]
fn canonical_shutdown_never_grants_process_exit() {
    assert!(BoundInputShutdownV1::NotApplicable.allows_process_exit());
    for result in [
        BoundInputShutdownV1::PreparationUnresolved,
        BoundInputShutdownV1::ParentRetirementPending,
        BoundInputShutdownV1::Blocked(BoundInputRetirementErrorV1::NotReady),
    ] {
        assert!(!result.allows_process_exit());
    }
}

fn gate_pair() -> (
    [libos_common::dma::EndpointDmaDeviceGate; 2],
    [BoundInputDmaOwnerV1; 2],
    [abi::endpoint_dma::Observation; 2],
) {
    let gates = core::array::from_fn(|_| libos_common::dma::EndpointDmaDeviceGate::new());
    let owners = core::array::from_fn(|i| BoundInputDmaOwnerV1 {
        region_id: i as u32 + 1,
        capability: CapToken {
            res_id: 0x40000001 + i as u32,
            rights: (abi::capability::Rights::R
                | abi::capability::Rights::W
                | abi::capability::Rights::M
                | abi::capability::Rights::D
                | abi::capability::Rights::S)
                .bits(),
            mac: 7 + i as u64,
        },
    });
    let observations = core::array::from_fn(|i| {
        let e = abi::iommu_bootinfo::InputTransportEntryV2 {
            binding: CapToken {
                res_id: 0xf0000002 + i as u32 * 2,
                rights: abi::iommu_control::RIGHTS,
                mac: 4,
            },
            endpoint: 24 + i as u32,
            endpoint_resource: 0xf0000003 + i as u32 * 2,
            endpoint_incarnation: 9 + i as u64,
            virtual_start: 0x334000000 + i as u64 * 0x10000,
            byte_len: 4096,
            common_offset: 0,
            common_len: 56,
            notify_offset: 256,
            notify_len: 128,
            notify_multiplier: 4,
            isr_offset: 512,
            isr_len: 1,
            device_offset: 768,
            device_len: 136,
        };
        let irq = irq_entry(e.endpoint, 48 + i as u32);
        let irq_observed = irq_observation(
            abi::pci_irq::OBSERVE_LINE,
            abi::pci_irq::BOUND,
            irq.intid,
            0,
        );
        assert!(e.canonical());
        let identity = libos_common::dma::EndpointDmaIdentityV1::new(
            e.binding,
            e.endpoint,
            e.endpoint_resource,
            e.endpoint_incarnation,
        )
        .unwrap();
        gates[i]
            .prepare(owners[i].capability, 3, 0, identity, 2, irq, irq_observed)
            .unwrap();
        abi::endpoint_dma::Observation {
            phase: abi::endpoint_dma::ENABLED,
            owner_pid: 3,
            dma_resource: owners[i].capability.res_id,
            mapping_generation: 20 + i as u64,
            binding_resource: e.binding.res_id,
            endpoint_resource: e.endpoint_resource,
            binding_incarnation: 8 + i as u64,
            endpoint_incarnation: e.endpoint_incarnation,
            domain_epoch: 1,
            backend: 1,
            address_root: 0x1000,
            address_incarnation: 2,
            endpoint: e.endpoint,
            namespace: 0,
            irq_resource: irq.capability.res_id,
            irq_incarnation: irq_observed.resource_incarnation,
            irq_ring_generation: irq_observed.ring_generation,
        }
    });
    (gates, owners, observations)
}
#[test]
fn first_enabled_second_failure_cleanup_then_shutdown_reuses_exact_off_receipts() {
    use abi::endpoint_dma as a;
    for second_attempted in [false, true] {
        let (gates, owners, observations) = gate_pair();
        let retirement = BoundInputRetirementV1::new();
        retirement.arm(owners).unwrap();
        gates[0]
            .enable_with(|_, out| {
                *out = observations[0].encode();
                0
            })
            .unwrap();
        if second_attempted {
            assert!(
                gates[1]
                    .enable_with(|_, out| {
                        *out = observations[1].encode();
                        -abi::errno::EIO
                    })
                    .is_err()
            );
        }
        let calls = RefCell::new(Vec::new());
        for i in 0..2 {
            gates[i]
                .stop_after_reset_with(true, |r, out| {
                    calls.borrow_mut().push((i, r.operation));
                    *out = a::Observation {
                        phase: a::DISABLED,
                        ..observations[i]
                    }
                    .encode();
                    0
                })
                .unwrap();
        }
        assert_eq!(
            *calls.borrow(),
            [
                (0, a::DISABLE),
                (
                    1,
                    if second_attempted {
                        a::DISABLE
                    } else {
                        a::OBSERVE
                    }
                )
            ]
        );
        let unmapped = RefCell::new(Vec::new());
        retirement
            .retire_with(
                |i| {
                    let off = gates[i]
                        .stop_after_reset_with(true, |_, _| panic!("cached off must not reissue"))
                        .unwrap();
                    BoundInputStopObservationV1 {
                        status_reset: true,
                        queue_stopped: true,
                        bus_master_off: off.phase == a::DISABLED,
                    }
                },
                || Ok(()),
                |i, o| {
                    assert_eq!(o, owners[i]);
                    unmapped.borrow_mut().push(i);
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(*unmapped.borrow(), [1, 0]);
        assert_eq!(
            retirement.snapshot().phase,
            BoundInputRetirementPhaseV1::ParentRetirementPending
        );
        assert!(BoundInputShutdownV1::ParentRetirementPending.waits_for_parent());
    }
}
#[test]
fn off_observation_is_not_retirement_permission_when_kernel_revoke_is_busy() {
    use abi::endpoint_dma as a;
    let (gates, owners, observations) = gate_pair();
    let retirement = BoundInputRetirementV1::new();
    retirement.arm(owners).unwrap();
    for i in 0..2 {
        gates[i]
            .stop_after_reset_with(true, |r, out| {
                assert_eq!(r.operation, a::OBSERVE);
                *out = a::Observation {
                    phase: a::DISABLED,
                    ..observations[i]
                }
                .encode();
                0
            })
            .unwrap();
    }
    // A racing raw ENABLE may follow the point observation. Its actual RES pin
    // is tested in Kernel; this coordinator must retain the Kernel's failed revoke.
    let result = retirement.retire_with(
        |i| {
            let off = gates[i]
                .stop_after_reset_with(true, |_, _| panic!("no re-observe"))
                .unwrap();
            BoundInputStopObservationV1 {
                status_reset: true,
                queue_stopped: true,
                bus_master_off: off.phase == a::DISABLED,
            }
        },
        || Ok(()),
        |_, _| Err(Error::WouldBlock),
    );
    assert_eq!(
        result,
        Err(BoundInputRetirementErrorV1::UnmapFailed(
            1,
            Error::WouldBlock
        ))
    );
    assert_eq!(
        retirement.snapshot().phase,
        BoundInputRetirementPhaseV1::Quarantined
    );
    assert!(!BoundInputShutdownV1::Blocked(result.unwrap_err()).waits_for_parent());
    assert_eq!(
        retirement.snapshot().pending,
        Some(BoundInputRetirementStepV1::Unmap(1))
    );
}

fn graphics_irq_entry() -> abi::pci_irq::Entry {
    let mut entry = irq_entry(40, 48);
    entry.device_id = 0x1050;
    entry.device = 5;
    entry
}
fn prepare_graphics_borrow(
    borrow: &irq::BoundGraphicsIrqBorrowV1,
    owner: &irq::BoundInputIrqV1,
    shared: bool,
) {
    borrow
        .prepare_with(owner, graphics_irq_entry(), 2, shared, 1, 2, 8, |r, out| {
            *out = irq_observation(r.operation, abi::pci_irq::BOUND, 48, 0);
            0
        })
        .unwrap();
}
#[test]
fn graphics_configuration_binding_is_exact_single_and_read_only() {
    let entry = abi::graphics_bootinfo::GraphicsTransportEntryV1 {
        binding: CapToken {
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
    };
    for exact in [false, true] {
        let owner = irq::BoundInputIrqV1::new();
        let mut memory = IrqMemory::new();
        memory.bind(&owner);
        let borrow = irq::BoundGraphicsIrqBorrowV1::new();
        let isr = if exact {
            entry.virtual_start as usize + entry.isr_offset as usize
        } else {
            1
        };
        borrow
            .prepare_with(
                &owner,
                graphics_irq_entry(),
                2,
                true,
                isr,
                2,
                8,
                |r, out| {
                    *out = irq_observation(r.operation, abi::pci_irq::BOUND, 48, 0);
                    0
                },
            )
            .unwrap();
        let reads = std::cell::Cell::new(0);
        let base = entry.virtual_start as usize + entry.device_offset as usize;
        let result = borrow.configure_display_with(
            entry,
            [1280, 720, 5120],
            |a| {
                assert!(exact);
                assert_eq!(a, entry.virtual_start as usize + 21);
                reads.set(reads.get() + 1);
                4
            },
            |a| {
                assert!(exact);
                reads.set(reads.get() + 1);
                match a - base {
                    0 => 0,
                    8 => 1,
                    12 => 2,
                    _ => panic!("foreign config"),
                }
            },
        );
        assert_eq!(result.is_ok(), exact);
        assert_eq!(reads.get(), if exact { 5 } else { 0 });
        if exact {
            assert!(
                borrow
                    .observe_owner_configuration_with(&owner, false, |r, out| {
                        *out = irq_observation(r.operation, abi::pci_irq::BOUND, 48, 0);
                        0
                    })
                    .unwrap()
                    .1
                    .is_none()
            );
            for samples in [[0x8000, 0x8000], [2, 1]] {
                // Each mode owns a new borrower because Unknown is terminal.
                let probe = irq::BoundGraphicsIrqBorrowV1::new();
                probe
                    .prepare_with(
                        &owner,
                        graphics_irq_entry(),
                        2,
                        true,
                        isr,
                        2,
                        8,
                        |r, out| {
                            *out = irq_observation(r.operation, abi::pci_irq::BOUND, 48, 0);
                            0
                        },
                    )
                    .unwrap();
                probe
                    .configure_display_with(
                        entry,
                        [1280, 720, 5120],
                        |_| 4,
                        |a| match a - base {
                            0 => 0,
                            8 => 1,
                            12 => 2,
                            _ => panic!("foreign config"),
                        },
                    )
                    .unwrap();
                let at = std::cell::Cell::new(0);
                assert!(
                    probe
                        .acknowledge_test_configuration_with(
                            2,
                            &owner,
                            |_| 3,
                            |_| {
                                let n = at.get();
                                at.set(n + 1);
                                samples[n]
                            },
                            || panic!("bad used must reject before clear")
                        )
                        .is_err()
                );
                let first = probe.failure_observation().unwrap();
                assert!(first.valid());
                assert_eq!(first.isr_observed, Some(3));
                assert_eq!(
                    libos_common::mac_graphics_frame::IrqFailureObservationV1::decode(
                        &first.encode()
                    ),
                    Some(first)
                );
                assert!(
                    probe
                        .observe_owner_configuration_with(&owner, false, |_, _| panic!(
                            "unknown owner"
                        ))
                        .is_err()
                );
            }
        }
        assert!(
            borrow
                .configure_display_with(
                    entry,
                    [1280, 720, 5120],
                    |_| panic!("no bind replay"),
                    |_| panic!("no bind replay")
                )
                .is_err()
        );
        assert!(!borrow.retirement_permitted());
    }
}
#[test]
fn graphics_frame_observation_busy_keeps_borrow_and_owner_live() {
    use abi::pci_irq as a;
    let owner = irq::BoundInputIrqV1::new();
    let mut memory = IrqMemory::new();
    memory.bind(&owner);
    let borrow = irq::BoundGraphicsIrqBorrowV1::new();
    prepare_graphics_borrow(&borrow, &owner, true);
    assert_eq!(
        borrow.observe_owner_with(&owner, false, |_, _| -abi::errno::EBUSY),
        Err(irq::CONTROL_BUSY)
    );
    assert!(borrow.failure_observation().is_none());
    assert!(owner.delivery_valid());
    assert_eq!(
        borrow
            .observe_owner_with(&owner, false, |r, out| {
                *out = irq_observation(r.operation, a::BOUND, 48, 0);
                0
            })
            .unwrap()
            .delivered,
        0
    );
    borrow.acknowledge_with(2, &owner, |_| 0, |_| 0).unwrap();
    // Every other status still makes the borrow and its owner unknown.
    assert!(
        borrow
            .observe_owner_with(&owner, false, |_, _| -abi::errno::EIO)
            .is_err()
    );
    assert!(!owner.delivery_valid());
    assert!(borrow.acknowledge_with(2, &owner, |_| 0, |_| 0).is_err());
}
#[test]
fn graphics_shared_borrow_observes_current_owner_accepts_racing_used_and_returns_without_retire() {
    let owner = irq::BoundInputIrqV1::new();
    let mut memory = IrqMemory::new();
    memory.bind(&owner);
    let borrow = irq::BoundGraphicsIrqBorrowV1::new();
    assert!(!borrow.retirement_permitted());
    prepare_graphics_borrow(&borrow, &owner, true);
    assert!(!borrow.retirement_permitted());
    assert!(
        borrow
            .release_after_off_with(
                graphics_irq_entry(),
                false,
                &owner,
                |_, _| panic!("beforeoff"),
                |_, _| panic!("beforeoff")
            )
            .is_err()
    );
    // GPU completes after a shared INPUT-originated ISR=0 read. Both volatile
    // samples are retained and ordinary bounded forward progress is accepted.
    let sample = std::cell::Cell::new(0);
    borrow
        .acknowledge_with(
            2,
            &owner,
            |_| 0,
            |_| {
                let n = sample.get();
                sample.set(n + 1);
                n
            },
        )
        .unwrap();
    borrow.acknowledge_with(2, &owner, |_| 1, |_| 1).unwrap();
    // Repeated ISR accounting supplies no new queue/fence/frame proof.
    borrow.acknowledge_with(2, &owner, |_| 1, |_| 1).unwrap();
    borrow
        .release_after_off_with(
            graphics_irq_entry(),
            true,
            &owner,
            |r, out| {
                *out = irq_observation(r.operation, abi::pci_irq::BOUND, 48, 0);
                0
            },
            |_, _| panic!("shared borrower must not retire the input owner"),
        )
        .unwrap();
    assert!(borrow.retirement_permitted());
    assert!(!owner.is_known_retired());
    owner
        .retire_with(|r, out| {
            *out = irq_observation(r.operation, abi::pci_irq::RETIRED, 48, 0);
            0
        })
        .unwrap();
    assert!(owner.is_known_retired());
}
#[test]
fn graphics_unique_borrow_retires_once_after_known_off_and_only_then_allows_pump_skip() {
    let owner = irq::BoundInputIrqV1::new();
    let mut memory = IrqMemory::new();
    memory.bind(&owner);
    let borrow = irq::BoundGraphicsIrqBorrowV1::new();
    prepare_graphics_borrow(&borrow, &owner, false);
    assert!(!borrow.may_skip_retired_line(2));
    borrow
        .release_after_off_with(
            graphics_irq_entry(),
            true,
            &owner,
            |r, out| {
                *out = irq_observation(r.operation, abi::pci_irq::BOUND, 48, 0);
                0
            },
            |r, out| {
                *out = irq_observation(r.operation, abi::pci_irq::RETIRED, 48, 0);
                0
            },
        )
        .unwrap();
    assert!(borrow.retirement_permitted() && borrow.may_skip_retired_line(2));
    assert!(owner.is_known_retired());
    owner
        .retire_with(|_, _| panic!("retired owner is cached, not replayed"))
        .unwrap();
    assert!(
        borrow
            .release_after_off_with(
                graphics_irq_entry(),
                true,
                &owner,
                |_, _| panic!("replay"),
                |_, _| panic!("replay")
            )
            .is_err()
    );
}
#[test]
fn graphics_reset_keeps_the_shared_owner_and_rebases_only_its_used_cursor() {
    for shared in [false, true] {
        let owner = irq::BoundInputIrqV1::new();
        let mut memory = IrqMemory::new();
        memory.bind(&owner);
        let foreign = irq::BoundInputIrqV1::new();
        let mut other = IrqMemory::new();
        other.bind(&foreign);
        let borrow = irq::BoundGraphicsIrqBorrowV1::new();
        prepare_graphics_borrow(&borrow, &owner, shared);
        let initial = owner.delivery_snapshot().unwrap();
        let mut wrong = graphics_irq_entry();
        wrong.device = 7;
        for (entry, line, used) in [
            (wrong, &owner, 2),
            (graphics_irq_entry(), &foreign, 2),
            (graphics_irq_entry(), &owner, 4),
        ] {
            assert!(
                borrow
                    .reset_used_with(entry, line, used, || panic!("wrong owner"))
                    .is_err()
            );
        }
        for _ in 0..3 {
            borrow.acknowledge_with(2, &owner, |_| 1, |_| 900).unwrap();
            borrow
                .reset_used_with(graphics_irq_entry(), &owner, 2, || true)
                .unwrap();
            // Without a rebase this is an ambiguous backwards jump.
            borrow.acknowledge_with(2, &owner, |_| 1, |_| 1).unwrap();
            assert_eq!(owner.delivery_snapshot(), Some(initial));
            assert!(!borrow.retirement_permitted());
            assert!(borrow.failure_observation().is_none());
        }
    }
}

#[test]
fn graphics_reset_refuses_partial_rebase_or_invalidation_and_never_reopens() {
    for cut in 0..4 {
        let owner = irq::BoundInputIrqV1::new();
        let mut memory = IrqMemory::new();
        memory.bind(&owner);
        let borrow = irq::BoundGraphicsIrqBorrowV1::new();
        prepare_graphics_borrow(&borrow, &owner, true);
        if cut == 0 {
            owner.invalidate();
        }
        let reset = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            borrow.reset_used_with(graphics_irq_entry(), &owner, 2, || {
                assert_ne!(cut, 0, "lost owner");
                if cut == 2 {
                    owner.invalidate();
                }
                if cut == 3 {
                    panic!("callback lost");
                }
                cut != 1
            })
        }));
        if cut == 3 {
            assert!(reset.is_err());
        } else {
            assert!(reset.unwrap().is_err());
        }
        assert!(!borrow.retirement_permitted());
        assert!(
            borrow
                .reset_used_with(graphics_irq_entry(), &owner, 2, || panic!("retry"))
                .is_err()
        );
        assert!(
            borrow
                .acknowledge_with(2, &owner, |_| panic!("isr"), |_| panic!("used"))
                .is_err()
        );
    }
}
#[test]
fn graphics_borrow_rejects_stale_baseline_and_retired_or_unknown_current_owner() {
    for retired in [false, true] {
        let owner = irq::BoundInputIrqV1::new();
        let mut memory = IrqMemory::new();
        memory.bind(&owner);
        if retired {
            owner
                .retire_with(|r, out| {
                    *out = irq_observation(r.operation, abi::pci_irq::RETIRED, 48, 0);
                    0
                })
                .unwrap();
        } else {
            owner.invalidate();
        }
        assert!(owner.baseline().is_some() && owner.matches_line(&graphics_irq_entry()));
        let borrow = irq::BoundGraphicsIrqBorrowV1::new();
        assert!(
            borrow
                .prepare_with(
                    &owner,
                    graphics_irq_entry(),
                    2,
                    true,
                    1,
                    2,
                    8,
                    |_, _| panic!("stale owner must reject before effect")
                )
                .is_err()
        );
        assert!(!borrow.retirement_permitted());
        assert!(
            borrow
                .prepare_with(
                    &owner,
                    graphics_irq_entry(),
                    2,
                    true,
                    1,
                    2,
                    8,
                    |_, _| panic!("no replay")
                )
                .is_err()
        );
    }
}
#[test]
fn graphics_borrow_rejects_same_token_foreign_owner_and_changed_actual_generation() {
    for foreign_object in [false, true] {
        let owner = irq::BoundInputIrqV1::new();
        let mut memory = IrqMemory::new();
        memory.bind(&owner);
        let foreign = irq::BoundInputIrqV1::new();
        let mut foreign_memory = IrqMemory::new();
        foreign_memory.bind(&foreign);
        let borrow = irq::BoundGraphicsIrqBorrowV1::new();
        prepare_graphics_borrow(&borrow, &owner, true);
        let calls = std::cell::Cell::new(0);
        let selected = if foreign_object { &foreign } else { &owner };
        assert!(
            borrow
                .release_after_off_with(
                    graphics_irq_entry(),
                    true,
                    selected,
                    |r, out| {
                        calls.set(calls.get() + 1);
                        *out = irq_observation(r.operation, abi::pci_irq::BOUND, 48, 0);
                        out.ring_generation += 1;
                        0
                    },
                    |_, _| panic!("foreign scope cannot retire")
                )
                .is_err()
        );
        assert_eq!(calls.get(), if foreign_object { 0 } else { 1 });
        assert!(!borrow.retirement_permitted());
        assert!(
            borrow
                .release_after_off_with(
                    graphics_irq_entry(),
                    true,
                    &owner,
                    |_, _| panic!("no replay"),
                    |_, _| panic!("no replay")
                )
                .is_err()
        );
    }
}
#[test]
fn graphics_irq_accounting_rejects_config_change_backward_or_ambiguous_sequence_without_retirement()
{
    use libos_common::mac_graphics_frame::IrqFailureCauseV1 as Cause;
    for (isr, samples, cause) in [
        (4, [0, 0], Cause::UnexpectedIsr),
        (2, [0, 0], Cause::ConfigurationChanged),
        (1, [0x8000, 0x8000], Cause::UsedAmbiguous),
        (1, [2, 1], Cause::UsedRegressed),
    ] {
        let owner = irq::BoundInputIrqV1::new();
        let mut memory = IrqMemory::new();
        memory.bind(&owner);
        let borrow = irq::BoundGraphicsIrqBorrowV1::new();
        prepare_graphics_borrow(&borrow, &owner, true);
        let n = std::cell::Cell::new(0usize);
        assert_eq!(
            borrow.acknowledge_with(
                2,
                &owner,
                |_| isr,
                |_| {
                    let i = n.get();
                    n.set(i + 1);
                    samples[i]
                }
            ),
            Err(cause.error())
        );
        let first = borrow.failure_observation().unwrap();
        assert!(first.valid());
        assert_eq!(first.phase, 2);
        assert_eq!(first.cause, cause);
        assert_eq!(first.isr_observed, Some(isr));
        assert_eq!(first.used_samples, Some([0, samples[0], samples[1]]));
        // A subsequent owner/phase rejection retains the first actual reads,
        // and an unknown operation never reads MMIO or issues control again.
        let foreign = irq::BoundInputIrqV1::new();
        assert_eq!(
            borrow.observe_owner_with(&foreign, false, |_, _| panic!("no replay")),
            Err(cause.error())
        );
        assert_eq!(
            borrow.acknowledge_with(
                2,
                &owner,
                |_| panic!("no ISR replay"),
                |_| panic!("no used replay")
            ),
            Err(cause.error())
        );
        assert_eq!(borrow.failure_observation(), Some(first));
        assert!(!borrow.retirement_permitted());
        assert!(
            borrow
                .release_after_off_with(
                    graphics_irq_entry(),
                    true,
                    &owner,
                    |_, _| panic!("unknown prefix"),
                    |_, _| panic!("unknown prefix")
                )
                .is_err()
        );
    }
}
#[test]
fn graphics_active_borrow_cannot_skip_a_line_retired_by_another_path() {
    let owner = irq::BoundInputIrqV1::new();
    let mut memory = IrqMemory::new();
    memory.bind(&owner);
    let borrow = irq::BoundGraphicsIrqBorrowV1::new();
    prepare_graphics_borrow(&borrow, &owner, true);
    owner
        .retire_with(|r, out| {
            *out = irq_observation(r.operation, abi::pci_irq::RETIRED, 48, 0);
            0
        })
        .unwrap();
    assert!(!borrow.may_skip_retired_line(2));
    assert!(
        borrow
            .acknowledge_with(
                2,
                &owner,
                |_| panic!("retired owner cannot read ISR"),
                |_| panic!("retired owner cannot read used")
            )
            .is_err()
    );
    assert!(!borrow.retirement_permitted());
}
#[test]
fn graphics_unknown_close_and_unwind_preserve_first_prefix_and_never_reissue() {
    for unwind in [false, true] {
        let owner = irq::BoundInputIrqV1::new();
        let mut memory = IrqMemory::new();
        memory.bind(&owner);
        let borrow = irq::BoundGraphicsIrqBorrowV1::new();
        prepare_graphics_borrow(&borrow, &owner, false);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            borrow.release_after_off_with(
                graphics_irq_entry(),
                true,
                &owner,
                |r, out| {
                    *out = irq_observation(r.operation, abi::pci_irq::BOUND, 48, 0);
                    0
                },
                |_, _| {
                    if unwind {
                        panic!("simulated unwind after retirement attempt");
                    }
                    -abi::errno::EIO
                },
            )
        }));
        assert!(result.is_err() || result.unwrap().is_err());
        assert!(!borrow.retirement_permitted());
        assert!(
            borrow
                .release_after_off_with(
                    graphics_irq_entry(),
                    true,
                    &owner,
                    |_, _| panic!("replay"),
                    |_, _| panic!("replay")
                )
                .is_err()
        );
    }
}

#[test]
fn fresh_graphics_native_wrappers_reject_before_syscall_and_have_no_line_to_release() {
    let owner = irq::BoundInputIrqV1::new();
    let borrow = irq::BoundGraphicsIrqBorrowV1::new();
    assert!(borrow.line().is_none());
    assert!(
        borrow
            .prepare(&owner, abi::pci_irq::Entry::default(), 0, false, 0, 0, 0)
            .is_err()
    );
    borrow.acknowledge(0, &owner).unwrap(); // No participant and no pointer read.
    assert!(
        borrow
            .release_after_off(abi::pci_irq::Entry::default(), false, &owner)
            .is_err()
    );
    assert!(!borrow.retirement_permitted());
}

#[test]
fn graphics_irq_coalesced_consumed_commands_may_exceed_queue_capacity_and_wrap() {
    let owner = irq::BoundInputIrqV1::new();
    let mut memory = IrqMemory::new();
    memory.bind(&owner);
    let borrow = irq::BoundGraphicsIrqBorrowV1::new();
    prepare_graphics_borrow(&borrow, &owner, true);
    // The GPU controlq consumer already retired these individual commands;
    // IRQ accounting must not reinterpret cumulative used progress as backlog.
    for used in [10, 32_760, 32_770, 65_530, 3] {
        borrow.acknowledge_with(2, &owner, |_| 1, |_| used).unwrap();
    }
    assert!(!borrow.retirement_permitted());
}

#[test]
fn graphics_frame_observation_uses_exact_live_owner_and_preserves_released_terminal() {
    for shared in [false, true] {
        let owner = irq::BoundInputIrqV1::new();
        let mut memory = IrqMemory::new();
        memory.bind(&owner);
        let borrow = irq::BoundGraphicsIrqBorrowV1::new();
        prepare_graphics_borrow(&borrow, &owner, shared);
        let current = borrow
            .observe_owner_with(&owner, false, |r, out| {
                *out = irq_observation(r.operation, abi::pci_irq::MASKED, 48, 0);
                0
            })
            .unwrap();
        assert_eq!(current.phase, abi::pci_irq::MASKED);
        borrow
            .release_after_off_with(
                graphics_irq_entry(),
                true,
                &owner,
                |r, out| {
                    *out = irq_observation(r.operation, abi::pci_irq::BOUND, 48, 0);
                    0
                },
                |r, out| {
                    *out = irq_observation(r.operation, abi::pci_irq::RETIRED, 48, 0);
                    0
                },
            )
            .unwrap();
        let terminal = borrow
            .observe_owner_with(&owner, true, |_, _| {
                panic!("released terminal must not reissue a control effect")
            })
            .unwrap();
        assert_eq!(
            terminal.phase,
            if shared {
                abi::pci_irq::BOUND
            } else {
                abi::pci_irq::RETIRED
            }
        );
        assert!(borrow.retirement_permitted());
    }
}
#[test]
fn graphics_frame_observation_rejects_other_owner_generation_loss_and_unknown_without_replay() {
    for mode in 0..4 {
        let owner = irq::BoundInputIrqV1::new();
        let foreign = irq::BoundInputIrqV1::new();
        let mut memory = IrqMemory::new();
        memory.bind(&owner);
        let mut other = IrqMemory::new();
        other.bind(&foreign);
        let borrow = irq::BoundGraphicsIrqBorrowV1::new();
        prepare_graphics_borrow(&borrow, &owner, true);
        let calls = std::cell::Cell::new(0);
        assert!(
            borrow
                .observe_owner_with(
                    if mode == 0 { &foreign } else { &owner },
                    false,
                    |r, out| {
                        calls.set(calls.get() + 1);
                        *out = irq_observation(r.operation, abi::pci_irq::BOUND, 48, 0);
                        match mode {
                            1 => out.ring_generation += 1,
                            2 => out.lost = 1,
                            3 => return -abi::errno::EIO,
                            _ => {}
                        };
                        0
                    }
                )
                .is_err()
        );
        assert_eq!(calls.get(), usize::from(mode != 0));
        assert!(!borrow.retirement_permitted());
        assert!(
            borrow
                .observe_owner_with(&owner, false, |_, _| panic!(
                    "unknown observation cannot replay"
                ))
                .is_err()
        );
        assert!(
            borrow
                .release_after_off_with(
                    graphics_irq_entry(),
                    true,
                    &owner,
                    |_, _| panic!("unknown cannot advance"),
                    |_, _| panic!("unknown cannot retire")
                )
                .is_err()
        );
    }
}

#[test]
fn stop_report_restates_each_observation_in_the_host_decoded_bit() {
    let stop = BoundInputStopObservationV1 {
        status_reset: true,
        queue_stopped: true,
        bus_master_off: true,
    };
    let complete = BoundInputRetirementSnapshotV1 {
        phase: BoundInputRetirementPhaseV1::ParentRetirementPending,
        owners: None,
        pending: None,
        stops: [Some(stop); 2],
        irq_mask: Some(Ok(())),
        unmaps: [Some(Ok(())); 2],
    };
    let report = complete.report(Some(1), 2);
    assert_eq!(
        report,
        BoundInputRetirementReportV1 {
            effect: BOUND_INPUT_RETIRED_EFFECT,
            status: 0x3ff,
            parent_pid: 1,
            irq_lines: 2,
        }
    );
    // Without the parent's completion the stop is blocked at bit 9.
    let report = complete.report(None, 2);
    assert_eq!(
        (report.effect, report.status, report.parent_pid),
        (BOUND_INPUT_BLOCKED_EFFECT, 0x1ff, 0)
    );
    // Each missing observation clears exactly its own bit; lines that were
    // not returned are not reported as returned.
    let mut partial = complete;
    partial.stops[1] = Some(BoundInputStopObservationV1 {
        queue_stopped: false,
        ..stop
    });
    partial.irq_mask = Some(Err(Error::WouldBlock));
    partial.unmaps[0] = None;
    let report = partial.report(Some(1), 2);
    assert_eq!(report.effect, BOUND_INPUT_BLOCKED_EFFECT);
    assert_eq!(report.status, 0x3ff & !(1 << 4) & !(1 << 6) & !(1 << 7));
    assert_eq!(report.irq_lines, 0);
}
