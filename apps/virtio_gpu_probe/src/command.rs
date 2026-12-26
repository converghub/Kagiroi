//! One mapped GET_DISPLAY_INFO. The parent owns actual ARM/Frame authority;
//! this child only submits after the retained RO stage reports that transition.
use super::driver::{Io as DeviceIo, Prepared};
use libos_common::virtio::gpu_probe::{ExecutionDataV3, completion::CompletionV1};
use sha2::{Digest, Sha256};
pub(crate) trait Io: DeviceIo {
    fn ram_read8(&mut self, offset: u64) -> u8;
    fn ram_write8(&mut self, offset: u64, value: u8);
    fn notify16(&mut self, offset: u64, value: u16);
    fn park_ms(&mut self, ms: u64) -> Result<(), ()>;
}
#[cfg(test)]
mod tests {
    use super::*;
    struct Model {
        ram: std::vec::Vec<u8>,
        clock: u64,
        notifies: u32,
        fault: u8,
        layout: libos_common::virtio::gpu_probe::GpuQueueMemoryLayoutV1,
    }
    impl DeviceIo for Model {
        fn read8(&mut self, o: u64) -> u8 {
            if o == 20 {
                15
            } else if o == 21 {
                1
            } else {
                0
            }
        }
        fn read16(&mut self, _: u64) -> u16 {
            0
        }
        fn read32(&mut self, _: u64) -> u32 {
            0
        }
        fn write8(&mut self, _: u64, _: u8) {}
        fn write16(&mut self, _: u64, _: u16) {}
        fn write32(&mut self, _: u64, _: u32) {}
        fn clear_ram(&mut self, o: u64, n: u64) {
            self.ram[o as usize..(o + n) as usize].fill(0);
        }
        fn barrier(&mut self) {}
        fn now_ms(&mut self) -> Result<u64, super::super::driver::Error> {
            Ok(self.clock)
        }
    }
    impl Io for Model {
        fn ram_read8(&mut self, o: u64) -> u8 {
            self.ram[o as usize]
        }
        fn ram_write8(&mut self, o: u64, v: u8) {
            self.ram[o as usize] = v;
        }
        fn notify16(&mut self, o: u64, v: u16) {
            assert_eq!((o, v), (4096, 0));
            self.notifies += 1;
            assert_eq!(
                u64::from_le_bytes(self.ram[..8].try_into().unwrap()),
                0x40000000 + self.layout.request
            );
            assert_eq!(
                u64::from_le_bytes(self.ram[16..24].try_into().unwrap()),
                0x40000000 + self.layout.response
            );
            assert_eq!(self.ram[self.layout.avail as usize + 2], 1);
            if self.fault == 1 {
                return;
            }
            let r = self.layout.response as usize;
            let used = self.layout.used as usize;
            self.ram[r..r + 4].copy_from_slice(&0x1101u32.to_le_bytes());
            self.ram[r + 4..r + 8].copy_from_slice(&1u32.to_le_bytes());
            self.ram[r + 8..r + 16].copy_from_slice(&2u64.to_le_bytes());
            self.ram[used + 2..used + 4].copy_from_slice(&1u16.to_le_bytes());
            self.ram[used + 4..used + 8].copy_from_slice(&u32::from(self.fault == 2).to_le_bytes());
            self.ram[used + 8..used + 12]
                .copy_from_slice(&(if self.fault == 3 { 407u32 } else { 408 }).to_le_bytes());
            if self.fault == 4 {
                self.ram[r] = 0;
            }
            if self.fault == 5 {
                self.ram[r + 8] = 3;
            }
        }
        fn park_ms(&mut self, ms: u64) -> Result<(), ()> {
            self.clock += ms;
            Ok(())
        }
    }
    #[test]
    fn mapped_command_uses_device_iova_and_requires_exact_used_and_fence_without_notify_replay() {
        let layout =
            libos_common::virtio::gpu_probe::GpuQueueMemoryLayoutV1::for_split(8, 4096, 1024, 8192)
                .unwrap();
        let data = ExecutionDataV3 {
            mode: abi::gpu_arm::Mode::MappedDmaClose,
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
            spawn_trace: (1 << 63) | 1,
            spawn_seq: 2,
            image_digest: [3; 32],
            ram_mapping_generation: 9,
        };
        let prepared = Prepared {
            offered: 3 << 32,
            config_generation: 1,
            ram_mapping_generation: 9,
            queues: core::array::from_fn(|id| super::super::driver::Queue {
                id: id as u16,
                ram_offset: id as u64 * 8192,
                notify_offset: id as u64 * 4,
                layout,
            }),
        };
        for fault in 0..=5 {
            let io = Model {
                ram: std::vec![0;8192],
                clock: 0,
                notifies: 0,
                fault,
                layout,
            };
            let mut c = Command::new(io, data, prepared);
            c.prepare_before_fence().unwrap();
            assert_eq!(c.io.notifies, 0);
            assert_eq!(c.prepare_before_fence(), Err(Error::Replay));
            let result = c.after_actual_arm(71, 7, 1000);
            assert_eq!(result.is_ok(), fault == 0);
            if let Ok(v) = result {
                assert!(v.canonical());
            }
            assert_eq!(c.io.notifies, 1);
            assert_eq!(c.after_actual_arm(71, 7, 1000), Err(Error::Replay));
            assert_eq!(c.io.notifies, 1);
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    Shape,
    Replay,
    Clock,
    Deadline,
    Used,
    Response,
    Device,
}
pub(crate) struct Command<I> {
    pub(crate) io: I,
    pub(crate) data: ExecutionDataV3,
    pub(crate) prepared: Prepared,
    prepared_once: bool,
    notified: bool,
    pub(crate) used: u16,
    pub(crate) scanout_attempted: bool,
    pub(crate) cursor_used: u16,
}
impl<I: Io> Command<I> {
    pub(crate) fn new(io: I, data: ExecutionDataV3, prepared: Prepared) -> Self {
        Self {
            io,
            data,
            prepared,
            prepared_once: false,
            notified: false,
            used: 0,
            scanout_attempted: false,
            cursor_used: 0,
        }
    }
    pub(crate) fn write(&mut self, offset: u64, bytes: &[u8]) {
        for (n, b) in bytes.iter().enumerate() {
            self.io.ram_write8(offset + n as u64, *b);
        }
    }
    pub(crate) fn read<const N: usize>(&mut self, offset: u64) -> [u8; N] {
        core::array::from_fn(|n| self.io.ram_read8(offset + n as u64))
    }
    pub(crate) fn prepare_before_fence(&mut self) -> Result<(), Error> {
        if self.prepared_once || self.notified {
            return Err(Error::Replay);
        }
        if !self.data.mode.has_mapped_command()
            || !self.data.canonical()
            || self.prepared.ram_mapping_generation != self.data.ram_mapping_generation
        {
            return Err(Error::Shape);
        }
        let q = self.prepared.queues[0];
        if q.id != 0
            || q.ram_offset != 0
            || q.layout.byte_len > 8192
            || q.layout.response + 408 > q.layout.byte_len
        {
            return Err(Error::Shape);
        }
        if self.read::<2>(q.layout.avail + 2) != [0; 2]
            || self.read::<2>(q.layout.used + 2) != [0; 2]
            || self.io.read8(20) != 15
            || self.io.read8(21) != self.prepared.config_generation
        {
            return Err(Error::Device);
        }
        self.prepared_once = true;
        let request = self
            .data
            .ram_iova
            .checked_add(q.layout.request)
            .ok_or(Error::Shape)?;
        let response = self
            .data
            .ram_iova
            .checked_add(q.layout.response)
            .ok_or(Error::Shape)?;
        self.write(0, &request.to_le_bytes());
        self.write(8, &24u32.to_le_bytes());
        self.write(12, &1u16.to_le_bytes());
        self.write(14, &1u16.to_le_bytes());
        self.write(16, &response.to_le_bytes());
        self.write(24, &408u32.to_le_bytes());
        self.write(28, &2u16.to_le_bytes());
        self.write(30, &0u16.to_le_bytes());
        self.write(q.layout.request, &0x0100u32.to_le_bytes());
        self.write(q.layout.request + 4, &1u32.to_le_bytes());
        self.write(q.layout.request + 8, &self.data.spawn_seq.to_le_bytes());
        self.write(q.layout.request + 16, &[0; 8]);
        self.write(q.layout.avail + 4, &0u16.to_le_bytes());
        self.io.barrier();
        self.write(q.layout.avail + 2, &1u16.to_le_bytes());
        self.io.barrier();
        Ok(())
    }
    pub(crate) fn after_actual_arm(
        &mut self,
        nonce: u64,
        projection: u64,
        outer_deadline: u64,
    ) -> Result<CompletionV1, Error> {
        if !self.prepared_once || self.notified {
            return Err(Error::Replay);
        }
        if nonce == 0 || projection == 0 {
            return Err(Error::Shape);
        }
        let q = self.prepared.queues[0];
        if q.notify_offset
            .checked_add(2)
            .is_none_or(|end| end > u64::from(self.data.notify_len))
        {
            return Err(Error::Shape);
        }
        let start = self.io.now_ms().map_err(|_| Error::Clock)?;
        let deadline = start
            .checked_add(1000)
            .ok_or(Error::Clock)?
            .min(outer_deadline);
        if start >= deadline {
            return Err(Error::Deadline);
        }
        self.notified = true; // Consume before the only device notification.
        self.io.barrier();
        self.io
            .notify16(u64::from(self.data.notify) + q.notify_offset, q.id);
        let mut previous = start;
        for _ in 0..1000 {
            let now = self.io.now_ms().map_err(|_| Error::Clock)?;
            if now < previous {
                return Err(Error::Clock);
            }
            previous = now;
            if now >= deadline {
                return Err(Error::Deadline);
            }
            self.io.barrier();
            let index = u16::from_le_bytes(self.read::<2>(q.layout.used + 2));
            if index == 1 {
                self.io.barrier();
                let id = u32::from_le_bytes(self.read::<4>(q.layout.used + 4));
                let len = u32::from_le_bytes(self.read::<4>(q.layout.used + 8));
                if id != 0 || len != 408 {
                    return Err(Error::Used);
                }
                let response = self.read::<408>(q.layout.response);
                let kind = u32::from_le_bytes(response[..4].try_into().unwrap());
                let flags = u32::from_le_bytes(response[4..8].try_into().unwrap());
                let fence = u64::from_le_bytes(response[8..16].try_into().unwrap());
                if kind != 0x1101
                    || flags != 1
                    || fence != self.data.spawn_seq
                    || response[16..24] != [0; 8]
                {
                    return Err(Error::Response);
                }
                if self.io.read8(20) != 15 || self.io.read8(21) != self.prepared.config_generation {
                    return Err(Error::Device);
                }
                let after = self.io.now_ms().map_err(|_| Error::Clock)?;
                if after < previous {
                    return Err(Error::Clock);
                }
                if after >= deadline {
                    return Err(Error::Deadline);
                }
                self.used = 1;
                return Ok(CompletionV1 {
                    pid: self.data.pid,
                    trace: self.data.spawn_trace,
                    seq: self.data.spawn_seq,
                    image: self.data.image_digest,
                    nonce,
                    projection,
                    mapping_generation: self.data.ram_mapping_generation,
                    fence,
                    used_index: index,
                    used_id: id,
                    used_len: len,
                    response_digest: Sha256::digest(response).into(),
                });
            }
            if index != 0 {
                return Err(Error::Used);
            }
            self.io.park_ms(1).map_err(|_| Error::Clock)?;
        }
        Err(Error::Deadline)
    }
}
