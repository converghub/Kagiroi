//! One-shot PCI negotiation/empty-queue preparation. This state never grants
//! DMA activation and has no avail publication or notification entry.
use libos_common::virtio::gpu_probe::{ExecutionDataV3, GpuQueueMemoryLayoutV1};

const QUEUE_SIZE: u16 = 8;
const QUEUE_BYTES: u64 = 8192;
const RESET_BUDGET_MS: u64 = 100;
const RESET_READ_LIMIT: usize = 1_000_000;
pub(crate) use libos_common::virtio::gpu_probe::control::PrepareErrorV1 as Error;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Fresh,
    Preparing,
    Ready,
    Retained,
}
pub(crate) trait Io {
    fn read8(&mut self, offset: u64) -> u8;
    fn read16(&mut self, offset: u64) -> u16;
    fn read32(&mut self, offset: u64) -> u32;
    fn write8(&mut self, offset: u64, value: u8);
    fn write16(&mut self, offset: u64, value: u16);
    fn write32(&mut self, offset: u64, value: u32);
    fn clear_ram(&mut self, offset: u64, len: u64);
    fn barrier(&mut self);
    fn now_ms(&mut self) -> Result<u64, Error>;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Queue {
    pub(crate) id: u16,
    pub(crate) ram_offset: u64,
    pub(crate) notify_offset: u64,
    pub(crate) layout: GpuQueueMemoryLayoutV1,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Prepared {
    pub(crate) offered: u64,
    pub(crate) config_generation: u8,
    pub(crate) ram_mapping_generation: u64,
    pub(crate) queues: [Queue; 2],
}
pub(crate) struct Device<I> {
    io: I,
    phase: Phase,
}
impl<I: Io> Device<I> {
    pub(crate) fn into_ready_io(self) -> Result<I, Error> {
        if self.phase != Phase::Ready {
            return Err(Error::Shape);
        }
        Ok(self.io)
    }
    pub(crate) fn new(io: I) -> Self {
        Self {
            io,
            phase: Phase::Fresh,
        }
    }
    pub(crate) fn prepare(&mut self, data: &ExecutionDataV3) -> Result<Prepared, Error> {
        if self.phase != Phase::Fresh {
            return Err(Error::AlreadyAttempted);
        }
        if !data.canonical()
            || data.notify_multiplier != 0
                && (data.notify_multiplier < 4 || !data.notify_multiplier.is_power_of_two())
        {
            return Err(Error::Shape);
        }
        let layout = GpuQueueMemoryLayoutV1::for_split(QUEUE_SIZE, 4096, 1024, QUEUE_BYTES)
            .ok_or(Error::Shape)?;
        if data.ram_iova.checked_add(2 * QUEUE_BYTES).is_none()
            || 2 * QUEUE_BYTES > u64::from(data.ram_pages) * 4096
        {
            return Err(Error::Shape);
        }
        // Consume the one attempt before reset or any other device effect.
        self.phase = Phase::Preparing;
        let result = self.prepare_inner(data, layout);
        self.phase = if result.is_ok() {
            Phase::Ready
        } else {
            Phase::Retained
        };
        result
    }
    fn checked_status(&mut self, expected: u8) -> Result<(), Error> {
        self.io.barrier();
        if self.io.read8(20) == expected {
            Ok(())
        } else {
            Err(Error::Status)
        }
    }
    fn feature_bank(&mut self, selector: u64, payload: u64, bank: u32) -> Result<u32, Error> {
        self.io.write32(selector, bank);
        self.io.barrier();
        if self.io.read32(selector) != bank {
            return Err(Error::Selector);
        }
        Ok(self.io.read32(payload))
    }
    fn write_address(&mut self, register: u64, value: u64) -> Result<(), Error> {
        self.io.write32(register, value as u32);
        self.io.write32(register + 4, (value >> 32) as u32);
        self.io.barrier();
        let observed =
            u64::from(self.io.read32(register)) | u64::from(self.io.read32(register + 4)) << 32;
        if observed == value {
            Ok(())
        } else {
            Err(Error::QueueReadback)
        }
    }
    fn prepare_inner(
        &mut self,
        data: &ExecutionDataV3,
        layout: GpuQueueMemoryLayoutV1,
    ) -> Result<Prepared, Error> {
        let start = self.io.now_ms()?;
        let deadline = start.checked_add(RESET_BUDGET_MS).ok_or(Error::Clock)?;
        self.io.write8(20, 0);
        self.io.barrier();
        let mut reset = false;
        let mut previous = start;
        for _ in 0..RESET_READ_LIMIT {
            let now = self.io.now_ms()?;
            if now < previous {
                return Err(Error::Clock);
            }
            previous = now;
            if now >= deadline {
                return Err(Error::ResetUnknown);
            }
            if self.io.read8(20) == 0 {
                let after = self.io.now_ms()?;
                if after < previous {
                    return Err(Error::Clock);
                }
                if after >= deadline {
                    return Err(Error::ResetUnknown);
                }
                reset = true;
                break;
            }
        }
        if !reset {
            return Err(Error::ResetUnknown);
        }
        self.io.write8(20, 1);
        self.checked_status(1)?;
        self.io.write8(20, 3);
        self.checked_status(3)?;
        let generation = self.io.read8(21);
        let saved_device = self.io.read32(0);
        let low = self.feature_bank(0, 4, 0)?;
        let high = self.feature_bank(0, 4, 1)?;
        self.io.write32(0, saved_device);
        self.io.barrier();
        if self.io.read32(0) != saved_device {
            return Err(Error::Selector);
        }
        if high & 3 != 3 {
            return Err(Error::Features);
        }
        let saved_driver = self.io.read32(8);
        for (bank, value) in [(0, 0), (1, 3)] {
            self.io.write32(8, bank);
            self.io.barrier();
            if self.io.read32(8) != bank {
                return Err(Error::Selector);
            }
            self.io.write32(12, value);
            self.io.barrier();
            if self.io.read32(12) != value {
                return Err(Error::FeatureReadback);
            }
        }
        self.io.write32(8, saved_driver);
        self.io.barrier();
        if self.io.read32(8) != saved_driver {
            return Err(Error::Selector);
        }
        self.io.write8(20, 11);
        self.checked_status(11)?;
        if self.io.read16(18) < 2 {
            return Err(Error::QueueCount);
        }
        let mut queues = [Queue {
            id: 0,
            ram_offset: 0,
            notify_offset: 0,
            layout,
        }; 2];
        for id in 0..2u16 {
            self.io.write16(22, id);
            self.io.barrier();
            if self.io.read16(22) != id {
                return Err(Error::Selector);
            }
            if self.io.read16(28) != 0 {
                return Err(Error::QueueAlreadyEnabled);
            }
            if self.io.read16(24) < QUEUE_SIZE {
                return Err(Error::QueueSize);
            }
            let notify = u64::from(self.io.read16(30))
                .checked_mul(u64::from(data.notify_multiplier))
                .ok_or(Error::NotifyWindow)?;
            if notify % 2 != 0
                || notify
                    .checked_add(2)
                    .is_none_or(|end| end > u64::from(data.notify_len))
            {
                return Err(Error::NotifyWindow);
            }
            let offset = u64::from(id) * QUEUE_BYTES;
            // Empty rings only: no nonzero avail index or request descriptor.
            self.io.clear_ram(offset, QUEUE_BYTES);
            self.io.barrier();
            self.io.write16(24, QUEUE_SIZE);
            self.io.write16(26, 0xffff);
            self.io.barrier();
            if self.io.read16(24) != QUEUE_SIZE || self.io.read16(26) != 0xffff {
                return Err(Error::QueueReadback);
            }
            let base = data.ram_iova.checked_add(offset).ok_or(Error::Shape)?;
            self.write_address(32, base)?;
            self.write_address(40, base.checked_add(layout.avail).ok_or(Error::Shape)?)?;
            self.write_address(48, base.checked_add(layout.used).ok_or(Error::Shape)?)?;
            self.io.write16(28, 1);
            self.io.barrier();
            if self.io.read16(28) != 1 {
                return Err(Error::QueueReadback);
            }
            queues[id as usize] = Queue {
                id,
                ram_offset: offset,
                notify_offset: notify,
                layout,
            };
            self.checked_status(11)?;
        }
        if self.io.read8(21) != generation {
            return Err(Error::Generation);
        }
        self.io.write8(20, 15);
        self.checked_status(15)?;
        if self.io.read8(21) != generation {
            return Err(Error::Generation);
        }
        Ok(Prepared {
            offered: u64::from(low) | u64::from(high) << 32,
            config_generation: generation,
            ram_mapping_generation: data.ram_mapping_generation,
            queues,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Failure {
        None,
        Reset,
        Clock,
        ClockRollback,
        ResetReadDeadline,
        Features,
        DriverBits,
        FeaturesOk,
        QueueCount,
        QueueActive,
        QueueSmall,
        Notify,
        Address,
        Enable,
        SelectSecond,
        Generation,
    }
    #[derive(Clone, Copy, Default)]
    struct Registers {
        size: u16,
        vector: u16,
        enable: u16,
        addresses: [u32; 6],
    }
    struct Model {
        failure: Failure,
        status: u8,
        generation: u8,
        device_selector: u32,
        driver_selector: u32,
        driver_bits: [u32; 2],
        queue: u16,
        registers: [Registers; 2],
        ram: std::vec::Vec<u8>,
        writes: std::vec::Vec<(u64, u64)>,
        clock: u64,
        cleared: std::vec::Vec<(u64, u64)>,
    }
    impl Model {
        fn new(failure: Failure) -> Self {
            Self {
                failure,
                status: 0,
                generation: 7,
                device_selector: 9,
                driver_selector: 8,
                driver_bits: [0; 2],
                queue: 0,
                registers: [Registers {
                    size: 256,
                    ..Registers::default()
                }; 2],
                ram: std::vec![0xa5;16384],
                writes: std::vec::Vec::new(),
                clock: 0,
                cleared: std::vec::Vec::new(),
            }
        }
    }
    impl Io for Model {
        fn read8(&mut self, o: u64) -> u8 {
            match o {
                20 => self.status,
                21 => self.generation,
                _ => panic!("read8 {o}"),
            }
        }
        fn read16(&mut self, o: u64) -> u16 {
            match o {
                18 => {
                    if self.failure == Failure::QueueCount {
                        1
                    } else {
                        2
                    }
                }
                22 => self.queue,
                24 => {
                    if self.failure == Failure::QueueSmall {
                        7
                    } else {
                        self.registers[self.queue as usize].size
                    }
                }
                26 => self.registers[self.queue as usize].vector,
                28 => {
                    if self.failure == Failure::QueueActive {
                        1
                    } else {
                        self.registers[self.queue as usize].enable
                    }
                }
                30 => {
                    if self.failure == Failure::Notify && self.queue == 1 {
                        1024
                    } else {
                        self.queue
                    }
                }
                _ => panic!("read16 {o}"),
            }
        }
        fn read32(&mut self, o: u64) -> u32 {
            match o {
                0 => self.device_selector,
                4 => {
                    if self.device_selector == 0 {
                        0xf
                    } else if self.failure == Failure::Features {
                        1
                    } else {
                        3
                    }
                }
                8 => self.driver_selector,
                12 => self.driver_bits[self.driver_selector as usize],
                32..=52 => {
                    let value =
                        self.registers[self.queue as usize].addresses[((o - 32) / 4) as usize];
                    if self.failure == Failure::Address && o == 48 {
                        value ^ 4096
                    } else {
                        value
                    }
                }
                _ => panic!("read32 {o}"),
            }
        }
        fn write8(&mut self, o: u64, v: u8) {
            assert_eq!(o, 20);
            self.writes.push((o, u64::from(v)));
            self.status = if (self.failure == Failure::Reset
                || self.failure == Failure::ClockRollback)
                && v == 0
            {
                1
            } else if self.failure == Failure::FeaturesOk && v == 11 {
                3
            } else {
                v
            };
        }
        fn write16(&mut self, o: u64, v: u16) {
            self.writes.push((o, u64::from(v)));
            match o {
                22 => {
                    if self.failure != Failure::SelectSecond || v != 1 {
                        self.queue = v;
                    }
                }
                24 => self.registers[self.queue as usize].size = v,
                26 => self.registers[self.queue as usize].vector = v,
                28 => {
                    if self.failure != Failure::Enable {
                        self.registers[self.queue as usize].enable = v;
                    }
                    if self.failure == Failure::Generation {
                        self.generation += 1;
                    }
                }
                _ => panic!("write16 {o}"),
            }
        }
        fn write32(&mut self, o: u64, v: u32) {
            self.writes.push((o, u64::from(v)));
            match o {
                0 => self.device_selector = v,
                8 => self.driver_selector = v,
                12 => {
                    self.driver_bits[self.driver_selector as usize] =
                        if self.failure == Failure::DriverBits {
                            v ^ 1
                        } else {
                            v
                        }
                }
                32..=52 => {
                    self.registers[self.queue as usize].addresses[((o - 32) / 4) as usize] = v
                }
                _ => panic!("write32 {o}"),
            }
        }
        fn clear_ram(&mut self, o: u64, len: u64) {
            self.cleared.push((o, len));
            self.ram[o as usize..(o + len) as usize].fill(0)
        }
        fn barrier(&mut self) {}
        fn now_ms(&mut self) -> Result<u64, Error> {
            if self.failure == Failure::Clock {
                return Err(Error::Clock);
            }
            self.clock += 1;
            if self.failure == Failure::ClockRollback {
                return Ok(match self.clock {
                    1 => 10,
                    2 => 80,
                    _ => 60,
                });
            }
            if self.failure == Failure::ResetReadDeadline && self.clock == 3 {
                return Ok(101);
            }
            Ok(self.clock)
        }
    }
    fn data() -> ExecutionDataV3 {
        ExecutionDataV3 {
            mode: abi::gpu_arm::Mode::CpuClose,
            pid: 0x1701,
            endpoint: 24,
            endpoint_resource: 0xf0000001,
            endpoint_incarnation: 2,
            mmio_len: 16384,
            ram_iova: 0x40000000,
            ram_pages: 1024,
            common: 0,
            notify: 4096,
            notify_len: 4096,
            notify_multiplier: 4,
            isr: 8192,
            device: 12288,
            device_len: 16,
            spawn_trace: abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 1,
            spawn_seq: 2,
            image_digest: [3; 32],
            ram_mapping_generation: 9,
        }
    }
    #[test]
    fn production_negotiation_binds_two_empty_queues_to_iova_and_exact_feature_subset() {
        let mut device = Device::new(Model::new(Failure::None));
        let prepared = device.prepare(&data()).unwrap();
        assert_eq!(device.phase, Phase::Ready);
        assert_eq!(device.io.driver_bits, [0, 3]);
        assert_eq!(device.io.device_selector, 9);
        assert_eq!(device.io.driver_selector, 8);
        assert_eq!(
            device
                .io
                .writes
                .iter()
                .filter(|(o, _)| *o == 20)
                .copied()
                .collect::<std::vec::Vec<_>>(),
            [(20, 0), (20, 1), (20, 3), (20, 11), (20, 15)]
        );
        assert_eq!(device.io.cleared, [(0, 8192), (8192, 8192)]);
        assert!(device.io.ram.iter().all(|byte| *byte == 0));
        for id in 0..2 {
            let q = prepared.queues[id];
            assert_eq!(q.id, id as u16);
            assert_eq!(q.notify_offset, id as u64 * 4);
            let registers = device.io.registers[id];
            assert_eq!(registers.enable, 1);
            assert_eq!(registers.size, 8);
            assert_eq!(
                registers.addresses,
                [
                    0x40000000 + id as u32 * 8192,
                    0,
                    0x40000080 + id as u32 * 8192,
                    0,
                    0x40001000 + id as u32 * 8192,
                    0
                ]
            );
        }
        assert_eq!(prepared.ram_mapping_generation, 9);
        let before = device.io.writes.clone();
        assert_eq!(device.prepare(&data()), Err(Error::AlreadyAttempted));
        assert_eq!(device.io.writes, before);
        assert_eq!(device.into_ready_io().unwrap().status, 15);
    }
    #[test]
    fn every_device_failure_retains_the_one_attempt_without_retry_or_queue_notification() {
        for (failure, expected) in [
            (Failure::Reset, Error::ResetUnknown),
            (Failure::Clock, Error::Clock),
            (Failure::ClockRollback, Error::Clock),
            (Failure::ResetReadDeadline, Error::ResetUnknown),
            (Failure::Features, Error::Features),
            (Failure::DriverBits, Error::FeatureReadback),
            (Failure::FeaturesOk, Error::Status),
            (Failure::QueueCount, Error::QueueCount),
            (Failure::QueueActive, Error::QueueAlreadyEnabled),
            (Failure::QueueSmall, Error::QueueSize),
            (Failure::Notify, Error::NotifyWindow),
            (Failure::Address, Error::QueueReadback),
            (Failure::Enable, Error::QueueReadback),
            (Failure::SelectSecond, Error::Selector),
            (Failure::Generation, Error::Generation),
        ] {
            let mut device = Device::new(Model::new(failure));
            assert_eq!(device.prepare(&data()), Err(expected), "{failure:?}");
            assert_eq!(device.phase, Phase::Retained);
            assert!(
                device
                    .io
                    .writes
                    .iter()
                    .filter(|entry| **entry == (20, 0))
                    .count()
                    <= 1
            );
            let before = device.io.writes.clone();
            let ram = device.io.ram.clone();
            assert_eq!(device.prepare(&data()), Err(Error::AlreadyAttempted));
            assert_eq!(device.io.writes, before);
            assert_eq!(device.io.ram, ram);
            if failure == Failure::Notify {
                assert_eq!(device.io.registers[0].enable, 1);
                assert_eq!(device.io.registers[1].enable, 0);
                assert!(device.io.ram[8192..].iter().all(|byte| *byte == 0xa5));
            }
        }
    }
}
