use super::bound_endpoint::StorageEndpointDma;
use super::transport::{VirtioPciRegs, log_queue_ready};
use super::{
    REQUIRED_STORAGE_FEATURES, VIRTIO_STATUS_DRIVER_OK, VIRTIO_STATUS_FEATURES_OK,
    VirtioBlkDeviceCtx, VirtioQueue, log_str,
};
use core::{fmt::Write, ptr};
use heapless::String;
use libos_common::{Error, Result, cap::Capability};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StorageInterruptCustodyV1 {
    UnboundBeforeDeviceMutation,
    RetainedForReactivation(abi::pci_irq::LineObservation),
    Retired(abi::pci_irq::LineObservation),
}

#[allow(
    dead_code,
    reason = "typed stop readback remains attached to the runtime or rollback quarantine"
)]
#[derive(Debug, PartialEq, Eq)]
pub(super) struct StorageDeviceStopReceiptV1 {
    pub queue_index: u16,
    pub queue_enable_before: u16,
    pub queue_enable_after: u16,
    pub queue_select_after: u16,
    pub interrupt: StorageInterruptCustodyV1,
    pub device_status_after: u8,
}

#[allow(dead_code, reason = "retained in queue reincarnation evidence")]
pub(super) struct StorageLiveQueueValidationReceiptV1 {
    pub(super) queue_index: u16,
    pub(super) queue_len: u16,
    pub(super) desc_phys: u64,
    pub(super) avail_phys: u64,
    pub(super) used_phys: u64,
    notify_addr: usize,
}

#[allow(dead_code, reason = "retained in queue reincarnation evidence")]
pub(crate) struct StorageQueueActivationReceiptV1 {
    pub(super) queue_index: u16,
    pub(super) queue_len: u16,
    pub(super) desc_phys: u64,
    pub(super) avail_phys: u64,
    pub(super) used_phys: u64,
}

#[allow(
    dead_code,
    reason = "partial reset/readback evidence remains in rollback quarantine"
)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct StorageDeviceStopProgressV1 {
    pub queue_index: Option<u16>,
    pub queue_enable_before: Option<u16>,
    pub msix_unconfigured: bool,
    pub reset_attempted: bool,
    pub device_status_after: Option<u8>,
    pub queue_select_after: Option<u16>,
    pub queue_enable_after: Option<u16>,
}

#[derive(Clone, Copy, Debug)]
struct QueueContext {
    queue_index: u16,
    notify_addr: usize,
}

/// One move-only modern PCI transport. Config mappings are owned by
/// `VirtioPciRegs` and may leave this value only after an exact close receipt.
pub struct TransportState {
    device_id: u16,
    modern: VirtioPciRegs,
    queue: Option<QueueContext>,
    device_mutation_started: bool,
    reported_queue_setup: bool,
    stop_progress: StorageDeviceStopProgressV1,
    endpoint_dma: Option<StorageEndpointDma>,
}

unsafe impl Send for TransportState {}

impl TransportState {
    pub fn new(ctx: &VirtioBlkDeviceCtx, caps: &[Capability]) -> Result<Self> {
        if ctx.bound.is_none()
            && (ctx.layout.common_cfg.is_none() || ctx.layout.notify_cfg.is_none())
        {
            log_str(
                "[STORAGEOS][BLOCKED] blocking_reason=exact_modern_pci_layout_required acceptance_eligible=false",
            );
            return Err(Error::NotFound);
        }
        let regs = VirtioPciRegs::map(ctx, caps)?;
        let mut msg: String<160> = String::new();
        let _ = write!(
            msg,
            "[STORAGEOS] transport init mode=pci-modern-exact did=0x{:04x}",
            ctx.device_id
        );
        log_str(msg.as_str());
        Ok(Self {
            device_id: ctx.device_id,
            modern: regs,
            queue: None,
            device_mutation_started: false,
            reported_queue_setup: false,
            stop_progress: StorageDeviceStopProgressV1::default(),
            endpoint_dma: ctx.bound.map(StorageEndpointDma::new),
        })
    }

    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    pub(super) fn capacity_sectors(&self) -> Result<u64> {
        self.modern.capacity_sectors()
    }

    pub fn begin_device(&mut self, queue_index: u16, supported_features: u64) -> Result<u16> {
        self.stop_progress = StorageDeviceStopProgressV1::default();
        self.device_mutation_started = true;
        self.modern.reset()?;
        self.modern.accept_driver()?;
        let host_features = self.modern.read_device_features();
        if host_features & REQUIRED_STORAGE_FEATURES != REQUIRED_STORAGE_FEATURES
            || supported_features & REQUIRED_STORAGE_FEATURES != REQUIRED_STORAGE_FEATURES
        {
            return Err(Error::InvalidArgument);
        }
        let negotiated = host_features & supported_features;
        self.modern.write_driver_features(negotiated);
        self.modern
            .set_status_bits_exact(VIRTIO_STATUS_FEATURES_OK)?;
        // A device rejecting negotiated features clears FEATURES_OK. Exact
        // readback is therefore mandatory before any queue address or ready bit.
        self.modern.validate_features_ok()?;
        let queue_len = self.modern.prepare_queue_index(queue_index)?;
        if !self.reported_queue_setup || crate::VERBOSE_LOG_ENABLED {
            let mut msg: String<192> = String::new();
            let _ = write!(
                msg,
                "[STORAGEOS] virtio features (pci-modern-exact) host=0x{:016x} driver=0x{:016x} version_1=required access_platform=required flush=required queue_len={}",
                host_features, negotiated, queue_len
            );
            log_str(msg.as_str());
        }
        Ok(queue_len)
    }

    pub fn configure_queue(
        &mut self,
        queue_index: u16,
        queue: &VirtioQueue,
        dma_caps: &[Capability],
        queue_dma_cap: Option<&Capability>,
    ) -> Result<StorageQueueActivationReceiptV1> {
        self.modern.select_queue(queue_index)?;
        self.modern.validate_queue_disabled()?;
        self.modern.program_queue(queue)?;

        // Validate every fallible local input before queue_enable/DRIVER_OK.
        let notify_off = self.modern.queue_notify_offset();
        let notify_addr = self.modern.notify_ptr_checked(notify_off)?;
        self.modern.validate_unbound_interrupt_state()?;

        self.modern.enable_queue()?;
        self.modern.set_status_bits_exact(VIRTIO_STATUS_DRIVER_OK)?;
        self.modern.validate_driver_ok()?;
        // The driver reactivates a healthy queue before reusing descriptor heads.
        // Every activation keeps its hardware readbacks and receipt. Print the
        // successful setup once per transport, or every time with verbose logs.
        if !self.reported_queue_setup || crate::VERBOSE_LOG_ENABLED {
            log_str("[STORAGEOS] queue_enable set=1 confirm=1");
            self.modern
                .log_queue_registers(self.device_id, queue, notify_off);
            log_queue_ready(
                self.device_id,
                queue.len,
                notify_off,
                dma_caps,
                queue_dma_cap,
            );
            self.reported_queue_setup = true;
        }
        self.queue = Some(QueueContext {
            queue_index,
            notify_addr: notify_addr as usize,
        });
        Ok(StorageQueueActivationReceiptV1 {
            queue_index,
            queue_len: queue.len,
            desc_phys: queue.desc_phys,
            avail_phys: queue.avail_phys,
            used_phys: queue.used_phys,
        })
    }

    /// Shared stop transition for failed initialization and normal teardown.
    /// It owns the only permitted device-side rollback order: capture current
    /// queue state -> confirm MSI-X remains unconfigured -> reset/readback -> prove
    /// reset cleared queue_enable. Modern PCI queue_enable is never written 0.
    pub(super) fn stop_device_exact(
        &mut self,
        queue_index: u16,
        queue_may_be_live: bool,
    ) -> Result<StorageDeviceStopReceiptV1> {
        self.stop_progress = StorageDeviceStopProgressV1 {
            queue_index: Some(queue_index),
            ..StorageDeviceStopProgressV1::default()
        };
        let queue_enable_before = if queue_may_be_live {
            self.modern.select_queue(queue_index)?;
            let before = self.modern.read_queue_enable();
            self.stop_progress.queue_enable_before = Some(before);
            before
        } else {
            self.stop_progress.queue_enable_before = Some(0);
            0
        };

        // The separately bound PCI line is not MSI-X configuration.
        self.modern.validate_unbound_interrupt_state()?;
        self.stop_progress.msix_unconfigured = true;
        if self.device_mutation_started {
            self.stop_progress.reset_attempted = true;
            let reset_result = self.modern.reset();
            let status_after_reset = self.modern.read_device_status();
            self.stop_progress.device_status_after = Some(status_after_reset);
            reset_result?;
        }
        let device_status_after = self.modern.read_device_status();
        self.stop_progress.device_status_after = Some(device_status_after);
        if device_status_after != 0 {
            return Err(Error::IOError);
        }

        let select_result = self.modern.select_queue(queue_index);
        let queue_select_after = self.modern.read_queue_select();
        self.stop_progress.queue_select_after = Some(queue_select_after);
        select_result?;
        let queue_enable_after = self.modern.read_queue_enable();
        self.stop_progress.queue_enable_after = Some(queue_enable_after);
        self.modern.validate_queue_disabled()?;

        self.queue = None;
        self.device_mutation_started = false;
        let irq = match &self.endpoint_dma {
            Some(endpoint) => endpoint.irq_receipt()?,
            None => None,
        };
        Ok(StorageDeviceStopReceiptV1 {
            queue_index,
            queue_enable_before,
            queue_enable_after,
            queue_select_after,
            interrupt: irq
                .map(StorageInterruptCustodyV1::RetainedForReactivation)
                .unwrap_or(StorageInterruptCustodyV1::UnboundBeforeDeviceMutation),
            device_status_after,
        })
    }

    pub(super) fn close_config_mappings_exact(&mut self) -> Result<()> {
        self.modern.close_config_mappings_exact()
    }

    pub(super) fn activate_endpoint_dma(&mut self, dma: Capability) -> Result<()> {
        if let Some(endpoint) = self.endpoint_dma.as_mut() {
            endpoint.activate(dma)?;
        }
        Ok(())
    }

    pub(super) fn retire_endpoint_after_reset(
        &mut self,
        receipt: &mut StorageDeviceStopReceiptV1,
    ) -> Result<()> {
        if let Some(endpoint) = self.endpoint_dma.as_mut()
            && let Some(irq) = endpoint.retire_after_reset()?
        {
            receipt.interrupt = StorageInterruptCustodyV1::Retired(irq);
        }
        Ok(())
    }

    pub fn notify(&mut self, queue_index: u16, queue: &VirtioQueue) -> Result<()> {
        let result = self.notify_checked(queue_index, queue);
        if let Err(err) = result {
            let mut msg: String<160> = String::new();
            let _ = write!(
                msg,
                "[STORAGEOS] transport notify rejected q={} err={:?}",
                queue_index, err
            );
            log_str(msg.as_str());
        }
        result
    }

    pub(super) fn validate_live_queue_exact(
        &mut self,
        queue_index: u16,
        queue: &VirtioQueue,
    ) -> Result<StorageLiveQueueValidationReceiptV1> {
        let ctx = self.queue.ok_or(Error::InvalidArgument)?;
        if ctx.queue_index != queue_index {
            return Err(Error::InvalidArgument);
        }
        self.modern.select_queue(queue_index)?;
        let notify_off = self.modern.queue_notify_offset();
        let notify_addr = self.modern.notify_ptr_checked(notify_off)?;
        if ctx.notify_addr != notify_addr as usize
            || self.modern.read_queue_enable() != 1
            || self.modern.read_queue_size() != queue.len
            || self.modern.read_queue_desc_phys() != queue.desc_phys
            || self.modern.read_queue_avail_phys() != queue.avail_phys
            || self.modern.read_queue_used_phys() != queue.used_phys
        {
            return Err(Error::IOError);
        }
        self.modern.validate_unbound_interrupt_state()?;
        self.modern.validate_driver_ok()?;
        Ok(StorageLiveQueueValidationReceiptV1 {
            queue_index,
            queue_len: queue.len,
            desc_phys: queue.desc_phys,
            avail_phys: queue.avail_phys,
            used_phys: queue.used_phys,
            notify_addr: notify_addr as usize,
        })
    }

    fn notify_checked(&mut self, queue_index: u16, queue: &VirtioQueue) -> Result<()> {
        let live = self.validate_live_queue_exact(queue_index, queue)?;
        unsafe {
            ptr::write_volatile(live.notify_addr as *mut u16, queue_index);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::SUPPORTED_FEATURES;
    use super::*;

    const DEVICE_FEATURE: usize = 4;
    const MSIX_CONFIG: usize = 16;
    const STATUS: usize = 20;
    const QUEUE_SIZE: usize = 24;
    const QUEUE_MSIX_VECTOR: usize = 26;
    const QUEUE_ENABLE: usize = 28;
    const QUEUE_NOTIFY_OFF: usize = 30;
    const RUNNING: u16 = 0x0f;

    /// A device that keeps every value written to it. It answers each half of
    /// the feature word with the same bits.
    struct Device {
        registers: [u16; 32],
        doorbell: [u16; 4],
    }

    impl Device {
        fn new() -> alloc::boxed::Box<Self> {
            let mut device = alloc::boxed::Box::new(Self {
                registers: [0; 32],
                doorbell: [u16::MAX; 4],
            });
            device.set(DEVICE_FEATURE, 0x0203);
            device.set(MSIX_CONFIG, 0xffff);
            device.set(QUEUE_MSIX_VECTOR, 0xffff);
            device.set(QUEUE_SIZE, 8);
            device
        }

        fn at(&mut self, offset: usize) -> *mut u16 {
            self.registers.as_mut_ptr().wrapping_add(offset / 2)
        }

        fn set(&mut self, offset: usize, value: u16) {
            unsafe { self.at(offset).write_volatile(value) }
        }

        fn get(&mut self, offset: usize) -> u16 {
            unsafe { self.at(offset).read_volatile() }
        }

        fn transport(&mut self) -> TransportState {
            let doorbell_len = core::mem::size_of_val(&self.doorbell) as u32;
            TransportState {
                device_id: 0x1042,
                modern: VirtioPciRegs::over_memory(
                    self.registers.as_mut_ptr().cast(),
                    self.doorbell.as_mut_ptr().cast(),
                    doorbell_len,
                ),
                queue: None,
                device_mutation_started: false,
                reported_queue_setup: true,
                stop_progress: StorageDeviceStopProgressV1::default(),
                endpoint_dma: None,
            }
        }
    }

    fn queue() -> VirtioQueue {
        VirtioQueue::for_test_with_backing(8, 0, 0, 0)
    }

    #[test]
    fn a_device_without_a_required_feature_gets_no_queue() {
        for (offered, queue_len) in [(0x0203, Some(8)), (0x0201, None), (0x0202, None), (3, None)] {
            let mut device = Device::new();
            device.set(DEVICE_FEATURE, offered);
            let result = device.transport().begin_device(0, SUPPORTED_FEATURES);
            assert_eq!(result.ok(), queue_len, "{offered:#x}");
            let features_ok = u32::from(device.get(STATUS)) & VIRTIO_STATUS_FEATURES_OK != 0;
            assert_eq!(features_ok, queue_len.is_some(), "{offered:#x}");
        }
    }

    #[test]
    fn a_queue_runs_only_after_its_doorbell_and_interrupts_are_checked() {
        for (register, value) in [
            (QUEUE_NOTIFY_OFF, 2),
            (MSIX_CONFIG, 0),
            (QUEUE_MSIX_VECTOR, 0),
            (QUEUE_ENABLE, 1),
        ] {
            let mut device = Device::new();
            let mut transport = device.transport();
            transport.begin_device(0, SUPPORTED_FEATURES).unwrap();
            device.set(register, value);
            let before = device.get(QUEUE_ENABLE);
            assert!(transport.configure_queue(0, &queue(), &[], None).is_err());
            assert_eq!(device.get(QUEUE_ENABLE), before, "register {register}");
            assert_eq!(device.get(STATUS), 0x0b, "register {register}");
        }

        let mut device = Device::new();
        let mut transport = device.transport();
        transport.begin_device(0, SUPPORTED_FEATURES).unwrap();
        transport.configure_queue(0, &queue(), &[], None).unwrap();
        assert_eq!((device.get(QUEUE_ENABLE), device.get(STATUS)), (1, RUNNING));
        transport.notify(0, &queue()).unwrap();
        assert_eq!(device.doorbell, [0, u16::MAX, u16::MAX, u16::MAX]);
        // A device that changed under the driver is not rung.
        device.doorbell[0] = u16::MAX;
        device.set(QUEUE_SIZE, 4);
        assert!(transport.notify(0, &queue()).is_err());
        assert_eq!(device.doorbell[0], u16::MAX);
    }

    #[test]
    fn a_device_is_stopped_only_when_its_reset_cleared_the_queue() {
        let mut device = Device::new();
        let mut transport = device.transport();
        transport.begin_device(0, SUPPORTED_FEATURES).unwrap();
        transport.configure_queue(0, &queue(), &[], None).unwrap();

        device.set(MSIX_CONFIG, 0);
        assert!(transport.stop_device_exact(0, true).is_err());
        assert!(!transport.stop_progress.reset_attempted);
        assert_eq!(device.get(STATUS), RUNNING);

        // The reset clears the status, and this device keeps its queue.
        device.set(MSIX_CONFIG, 0xffff);
        assert!(transport.stop_device_exact(0, true).is_err());
        assert_eq!(device.get(STATUS), 0);
        assert_eq!(transport.stop_progress.queue_enable_after, Some(1));
        assert!(transport.queue.is_some() && transport.device_mutation_started);

        device.set(QUEUE_ENABLE, 0);
        let receipt = transport.stop_device_exact(0, true).unwrap();
        assert_eq!(
            (receipt.device_status_after, receipt.queue_enable_after),
            (0, 0)
        );
        assert!(transport.queue.is_none() && !transport.device_mutation_started);
    }
}
