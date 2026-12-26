//! Runs the block device's init and rollback on the host. The device, the DMA
//! registration and the mappings are stand-ins that write down what is asked
//! of them, and refuse the one step a test names.
#![allow(
    dead_code,
    unused_imports,
    unused_mut,
    unused_variables,
    static_mut_refs
)]
extern crate alloc;

use std::sync::Mutex;

static ASKED: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
static REFUSED: Mutex<Option<&'static str>> = Mutex::new(None);
/// The driver's state is one set of statics.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn ask(step: &'static str) -> bool {
    ASKED.lock().unwrap().push(step);
    *REFUSED.lock().unwrap() != Some(step)
}

macro_rules! serial_println {
    ($($arg:tt)*) => {};
}
pub(crate) use serial_println;

mod util {
    pub mod sync {
        pub use spin::Mutex;
    }
}

mod syscall {
    pub fn sys_exo_map_caps(_: usize, _: usize, _: usize, _: ::libos_common::cap::Perm) -> isize {
        super::ask("map");
        -1
    }
}

mod virtio {
    mod kagiroi_compat_rt {
        pub fn sys_munmap(_: usize, _: usize) -> Result<(), ()> {
            crate::ask("unmap queue").then_some(()).ok_or(())
        }
    }
    mod libos_common {
        pub use ::libos_common::{bootinfo, cap, event, resid, task, virtio};
        pub mod dma {
            pub use ::libos_common::dma::{DmaCapabilityRoleV1, lease_boot_dma_role};
            use ::libos_common::{cap::Capability, dma::DmaCapabilityLease};
            pub struct DmaManager;
            pub struct DmaRegion(Capability);
            impl DmaRegion {
                pub fn id(&self) -> u32 {
                    1
                }
                pub fn capability(&self) -> &Capability {
                    &self.0
                }
            }
            impl DmaManager {
                pub fn new() -> Self {
                    Self
                }
                pub fn register_region(&mut self, _: DmaCapabilityLease) -> Result<DmaRegion, ()> {
                    unreachable!()
                }
                pub fn unregister_region(&mut self, _: u32) -> Result<(), ()> {
                    crate::ask("unregister DMA").then_some(()).ok_or(())
                }
            }
        }
    }
    mod transport {
        use ::libos_common::{cap::Capability, virtio::mmio::VirtioMmioRegs};
        use abi::virtio::{BootVirtioDevice, BootVirtioPciConfig};
        #[derive(Debug)]
        pub enum TransportError {
            MapFailed,
            Refused,
        }
        pub struct QueueLayout {
            pub size: u16,
            pub desc: u64,
            pub avail: u64,
            pub used: u64,
        }
        pub struct Receipt;
        impl Receipt {
            pub fn closes_queue(&self, queue: u16) -> bool {
                queue == 0
            }
            pub fn device_reset_confirmed(&self) -> bool {
                false
            }
        }
        pub struct ModernMmioTransport;
        impl ModernMmioTransport {
            pub fn try_new_mapped(
                _: *mut VirtioMmioRegs,
                _: Capability,
                _: usize,
                _: usize,
            ) -> Result<Self, TransportError> {
                unreachable!()
            }
        }
        pub struct PciModernTransport;
        impl PciModernTransport {
            pub fn try_new(
                _: &BootVirtioDevice,
                _: &[BootVirtioPciConfig],
                _: &[Capability],
            ) -> Result<Self, TransportError> {
                unreachable!()
            }
            pub fn uses_intx(&self) -> bool {
                true
            }
        }
        pub enum TransportImpl {
            Modern(ModernMmioTransport),
            Pci(PciModernTransport),
        }
        pub trait Transport {}
        type Asked = Result<(), TransportError>;
        fn ask(step: &'static str) -> Asked {
            crate::ask(step)
                .then_some(())
                .ok_or(TransportError::Refused)
        }
        impl TransportImpl {
            pub fn from_modern(inner: ModernMmioTransport) -> Self {
                Self::Modern(inner)
            }
            pub fn from_pci_modern(inner: PciModernTransport) -> Self {
                Self::Pci(inner)
            }
            pub fn supports_modern(&self) -> bool {
                true
            }
            pub fn reset(&mut self) -> Asked {
                ask("reset")
            }
            pub fn initialize_interrupt_configuration(&mut self) -> Asked {
                ask("open interrupts")
            }
            pub fn close_interrupt_configuration(&mut self) -> Asked {
                ask("close interrupts")
            }
            pub fn close_mappings(&mut self) -> Asked {
                ask("close registers")
            }
            pub fn close_queue_exact(&mut self, _: u16) -> Result<Receipt, TransportError> {
                ask("close queue").map(|()| Receipt)
            }
            pub fn status(&self) -> u32 {
                0
            }
            pub fn set_status_bits(&mut self, _: u32) {}
            pub fn read_host_features(&mut self) -> u64 {
                0
            }
            pub fn write_guest_features(&mut self, _: u64) {}
            pub fn queue_num_max(&mut self, _: u16) -> Result<u16, TransportError> {
                Ok(8)
            }
            pub fn configure_modern_queue(&mut self, _: u16, _: &QueueLayout) -> Asked {
                Ok(())
            }
            pub fn enable_queue_exact(&mut self, _: u16) -> Asked {
                Ok(())
            }
            pub fn notify_queue(&mut self, _: u16) -> Asked {
                Ok(())
            }
        }
    }

    fn register_irq_cap(_: Capability) {}
    fn bind_irq_ring() {}

    include!("../src/drivers/virtio/mod_parts/prelude_probe.rs");
    include!("../src/drivers/virtio/mod_parts/transport_init.rs");
    include!("../src/drivers/virtio/mod_parts/runtime_types.rs");

    mod rollback {
        use super::*;

        const EVERY_STEP: [(&str, VirtioBlockRollbackStepV1); 6] = [
            ("close queue", VirtioBlockRollbackStepV1::CloseQueue),
            (
                "close interrupts",
                VirtioBlockRollbackStepV1::CloseInterruptConfiguration,
            ),
            ("reset", VirtioBlockRollbackStepV1::ResetDevice),
            ("unregister DMA", VirtioBlockRollbackStepV1::UnregisterDma),
            ("unmap queue", VirtioBlockRollbackStepV1::UnmapQueue),
            (
                "close registers",
                VirtioBlockRollbackStepV1::CloseTransportMappings,
            ),
        ];

        /// An init that got as far as `stage`: the queue's memory mapped (1),
        /// registered for DMA (2), the queue enabled (3).
        fn stopped_at(stage: u32) -> VirtioBlockInitAttemptV1 {
            let admission = VirtioBlockInitAdmissionV1::try_acquire().expect("one init at a time");
            assert!(VirtioBlockInitAdmissionV1::try_acquire().is_none());
            let mut attempt = VirtioBlockInitAttemptV1::new(
                TransportImpl::from_modern(ModernMmioTransport),
                admission,
            );
            attempt.state.begin_status().unwrap();
            if stage >= 1 {
                let mapping = VirtioQueueMappingV1 { uva: 1, len: 1 };
                attempt.record_mapping(mapping).unwrap();
            }
            if stage >= 2 {
                let manager = DmaManager::new();
                attempt.record_dma_registration(manager, 1).unwrap();
            }
            if stage >= 3 {
                attempt.mark_queue_ready_attempted().unwrap();
            }
            attempt
        }

        fn asked() -> Vec<&'static str> {
            core::mem::take(&mut crate::ASKED.lock().unwrap())
        }

        /// The device can write to the queue's memory until its reset is
        /// confirmed. Memory it may still write to is neither unregistered nor
        /// unmapped, and what could not be given back stays held: no other
        /// init starts beside it.
        #[test]
        fn a_failed_init_gives_memory_back_only_after_the_device_stopped() {
            let _one = crate::ONE_AT_A_TIME.lock().unwrap();
            asked();
            let failure = VirtioBlockInitFailureV1::QueueReadyFailed;

            for (stage, not_taken) in [
                (3, &[][..]),
                (2, &["close queue"]),
                (1, &["close queue", "unregister DMA"]),
                (0, &["close queue", "unregister DMA", "unmap queue"]),
            ] {
                let mut attempt = stopped_at(stage);
                assert_eq!(
                    attempt.abort(failure),
                    VirtioBlockInitErrorV1::Initialization(failure)
                );
                drop(attempt);
                let mut steps = EVERY_STEP.map(|(name, _)| name).to_vec();
                steps.retain(|step| !not_taken.contains(step));
                assert_eq!(asked(), steps, "once, in order");
                assert!(VirtioBlockInitAdmissionV1::try_acquire().is_some());
            }

            for (name, step) in EVERY_STEP {
                *crate::REFUSED.lock().unwrap() = Some(name);
                let mut attempt = stopped_at(3);
                let error = attempt.abort(failure);
                drop(attempt);
                *crate::REFUSED.lock().unwrap() = None;
                let asked = asked();
                let gives_memory_back = |step: &&str| {
                    ["unregister DMA", "unmap queue", "close registers"].contains(step)
                };
                match name {
                    // The reset stops the queue as well.
                    "close queue" => {
                        assert_eq!(error, VirtioBlockInitErrorV1::Initialization(failure));
                        assert!(VirtioBlockInitAdmissionV1::try_acquire().is_some());
                        continue;
                    }
                    "reset" => assert!(!asked.iter().any(gives_memory_back), "{asked:?}"),
                    "unregister DMA" => assert!(!asked.contains(&"unmap queue"), "{asked:?}"),
                    _ => {}
                }
                assert!(name == "close registers" || !asked.contains(&"close registers"));
                assert_eq!(
                    error,
                    VirtioBlockInitErrorV1::RollbackFailed {
                        step,
                        original: failure
                    }
                );
                assert!(
                    VirtioBlockInitAdmissionV1::try_acquire().is_none(),
                    "{name}"
                );
                assert!(!block_device_present());
                // Recovery replaces the process: start the next case clean.
                let held = VIRTIO_INIT_QUARANTINE.lock().take().expect("held");
                assert!(held.admission.is_some());
                drop(held);
                asked_nothing();
            }
        }

        fn asked_nothing() {
            assert_eq!(asked(), [""; 0], "a held init is not rolled back again");
        }

        #[test]
        fn a_block_device_is_present_only_after_a_complete_init() {
            let _one = crate::ONE_AT_A_TIME.lock().unwrap();
            asked();
            let pending = || PendingQueueResources {
                base_pfn: 0,
                queue_len: 8,
                desc_uva: 0,
                avail_uva: 0,
                used_uva: 0,
                desc_phys: 0,
                avail_phys: 0,
                used_phys: 0,
                dma_cap: Capability::default(),
                scratch_uva: 0,
                scratch_phys: 0,
                scratch_len: 0,
            };
            let mut attempt = stopped_at(3);
            assert!(attempt.commit_runtime(pending(), &[]).is_err());
            assert!(!block_device_present());
            attempt.confirm_queue_ready().unwrap();
            attempt.commit_runtime(pending(), &[]).unwrap();
            assert!(block_device_present());
            drop(attempt);
            asked_nothing();

            *VIRTIO_STATE.lock() = None;
            BLOCK_DEVICE_PRESENT.store(false, AtomicOrdering::Release);
            DEVICE_INIT.store(false, AtomicOrdering::Release);
        }

        /// The Kernel hands over the pages a driver may use. A page without
        /// the rights is not asked for, and none is while an earlier window is
        /// still mapped.
        #[test]
        fn registers_are_mapped_only_with_the_rights_and_never_over_a_held_window() {
            let _one = crate::ONE_AT_A_TIME.lock().unwrap();
            asked();
            let page = |rights: Rights| Capability {
                res_id: 0x3 << 28,
                rights: rights.bits(),
                ..Capability::default()
            };
            assert_eq!(ResId(page(Rights::R).res_id).ty(), 0x3);
            for missing in [Rights::R, Rights::W, Rights::M] {
                let rights = (Rights::R | Rights::W | Rights::M) - missing;
                assert!(matches!(
                    find_mmio_block_transport(&[page(rights)]),
                    Ok(None)
                ));
            }
            asked_nothing();
            let full = [page(Rights::R | Rights::W | Rights::M)];
            assert!(matches!(find_mmio_block_transport(&full), Ok(None)));
            assert_eq!(asked(), ["map"]);

            *VIRTIO_MMIO_DISCOVERY_QUARANTINE.lock() =
                Some(VirtioQueueMappingV1 { uva: 1, len: 1 });
            assert!(find_mmio_block_transport(&full).is_err());
            assert!(!scan_mmio_caps_for_device(&full, 1));
            asked_nothing();
            *VIRTIO_MMIO_DISCOVERY_QUARANTINE.lock() = None;
        }
    }
}
