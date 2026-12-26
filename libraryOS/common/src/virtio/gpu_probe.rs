//! Data-only execution parameters for the exact-image GPU diagnostic child.
//! No field authenticates DMA, host admission, or a control capability.
pub mod completion;
pub mod control;
pub mod observation;
pub mod scanout;
pub mod stage;
pub const CONFIG_VA: u64 = 0x0000_0003_3f00_0000;
pub const MMIO_VA: u64 = 0x0000_0003_3400_0000;
pub const RAM_VA: u64 = 0x0000_0003_5000_0000;
pub const BYTE_LEN: usize = 160;
const MAGIC: u32 = 0x3150_474b;
/// Checked split-ring storage geometry, shared with the production DisplayOS
/// control queue. All offsets are data and confer no CPU/DMA mapping authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuQueueMemoryLayoutV1 {
    pub avail: u64,
    pub used: u64,
    pub request: u64,
    pub response: u64,
    pub byte_len: u64,
}
impl GpuQueueMemoryLayoutV1 {
    pub fn for_split(size: u16, alignment: u64, buffer_len: u64, limit: u64) -> Option<Self> {
        if size == 0
            || !size.is_power_of_two()
            || size > 32768
            || alignment < 4
            || !alignment.is_power_of_two()
            || buffer_len == 0
        {
            return None;
        }
        let align = |value: u64, n: u64| value.checked_add(n - 1).map(|v| v & !(n - 1));
        let avail = u64::from(size).checked_mul(16)?;
        let used = align(avail.checked_add(6 + 2 * u64::from(size))?, alignment)?;
        let request = align(used.checked_add(6 + 8 * u64::from(size))?, 16)?;
        let response = align(request.checked_add(buffer_len)?, 16)?;
        let byte_len = response.checked_add(buffer_len)?;
        (byte_len <= limit).then_some(Self {
            avail,
            used,
            request,
            response,
            byte_len,
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExecutionDataV3 {
    pub mode: abi::gpu_arm::Mode,
    pub pid: u32,
    pub endpoint: u32,
    pub endpoint_resource: u32,
    pub endpoint_incarnation: u64,
    pub mmio_len: u64,
    pub ram_iova: u64,
    pub ram_pages: u32,
    pub common: u32,
    pub notify: u32,
    pub notify_len: u32,
    pub notify_multiplier: u32,
    pub isr: u32,
    pub device: u32,
    pub device_len: u32,
    pub spawn_trace: u64,
    pub spawn_seq: u64,
    pub image_digest: [u8; 32],
    pub ram_mapping_generation: u64,
}
impl ExecutionDataV3 {
    pub fn canonical(&self) -> bool {
        abi::proc::is_dynamic_pid_v1(self.pid)
            && self.endpoint_resource >> 28 == u32::from(abi::capability::IOMMU_RESOURCE_TYPE_V2)
            && self.endpoint_resource & 0x0fff_ffff != 0
            && self.endpoint_incarnation != 0
            && (4096..=65536).contains(&self.mmio_len)
            && self.mmio_len % 4096 == 0
            && self.ram_mapping_generation != 0
            && self.ram_pages == 1024
            && self.ram_iova != 0
            && self.ram_iova % 4096 == 0
            && self
                .ram_iova
                .checked_add(u64::from(self.ram_pages) * 4096)
                .is_some()
            && self.common % 8 == 0
            && self.notify % 2 == 0
            && self.device % 4 == 0
            && self.notify_len >= 2
            && self.device_len >= 16
            && [
                (self.common, 56),
                (self.notify, self.notify_len),
                (self.isr, 1),
                (self.device, self.device_len),
            ]
            .into_iter()
            .all(|(offset, len)| {
                offset
                    .checked_add(len)
                    .is_some_and(|end| u64::from(end) <= self.mmio_len)
            })
            && abi::spawn::spawn_trace_requires_stdout_sink_binding(self.spawn_trace)
            && self.spawn_seq != 0
            && self.image_digest != [0; 32]
    }
    pub fn encode(&self) -> [u8; BYTE_LEN] {
        let mut bytes = [0; BYTE_LEN];
        bytes[..4].copy_from_slice(&MAGIC.to_le_bytes());
        bytes[4..6].copy_from_slice(&3u16.to_le_bytes());
        bytes[6..8].copy_from_slice(&(BYTE_LEN as u16).to_le_bytes());
        bytes[8..12].copy_from_slice(&7u32.to_le_bytes()); // diagnostic/not-DMA/not-acceptance
        for (offset, value) in [
            (12, self.pid),
            (16, self.endpoint),
            (20, self.endpoint_resource),
            (48, self.ram_pages),
            (52, self.common),
            (56, self.notify),
            (60, self.notify_len),
            (64, self.notify_multiplier),
            (68, self.isr),
            (72, self.device),
            (76, self.device_len),
        ] {
            bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        for (offset, value) in [
            (24, self.endpoint_incarnation),
            (32, self.mmio_len),
            (40, self.ram_iova),
            (80, self.spawn_trace),
            (88, self.spawn_seq),
        ] {
            bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
        }
        bytes[96..128].copy_from_slice(&self.image_digest);
        bytes[128..136].copy_from_slice(&self.ram_mapping_generation.to_le_bytes());
        bytes[136..140].copy_from_slice(&(self.mode as u32).to_le_bytes());
        bytes
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != BYTE_LEN {
            return None;
        }
        let u32_at = |o| u32::from_le_bytes(bytes[o..o + 4].try_into().unwrap());
        let u64_at = |o| u64::from_le_bytes(bytes[o..o + 8].try_into().unwrap());
        if u32_at(0) != MAGIC
            || bytes[4..8] != [3, 0, BYTE_LEN as u8, 0]
            || u32_at(8) != 7
            || bytes[140..].iter().any(|byte| *byte != 0)
        {
            return None;
        }
        let data = Self {
            mode: abi::gpu_arm::Mode::from_code(u32_at(136))?,
            pid: u32_at(12),
            endpoint: u32_at(16),
            endpoint_resource: u32_at(20),
            endpoint_incarnation: u64_at(24),
            mmio_len: u64_at(32),
            ram_iova: u64_at(40),
            ram_pages: u32_at(48),
            common: u32_at(52),
            notify: u32_at(56),
            notify_len: u32_at(60),
            notify_multiplier: u32_at(64),
            isr: u32_at(68),
            device: u32_at(72),
            device_len: u32_at(76),
            spawn_trace: u64_at(80),
            spawn_seq: u64_at(88),
            image_digest: bytes[96..128].try_into().unwrap(),
            ram_mapping_generation: u64_at(128),
        };
        data.canonical().then_some(data)
    }
    pub fn matches_self(&self, pid: u32, descriptor: &abi::endpoint_mmio::Descriptor) -> bool {
        self.canonical()
            && self.pid == pid
            && descriptor.canonical()
            && descriptor.permissions == 3
            && descriptor.virtual_start == MMIO_VA
            && descriptor.byte_len == self.mmio_len
            && descriptor.endpoint == self.endpoint
            && descriptor.endpoint_resource == self.endpoint_resource
            && descriptor.endpoint_incarnation == self.endpoint_incarnation
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn split_ring_storage_matches_existing_gpu_and_rejects_overflow_or_short_run() {
        let layout = GpuQueueMemoryLayoutV1::for_split(8, 4096, 1024, 8192).unwrap();
        assert_eq!(
            layout,
            GpuQueueMemoryLayoutV1 {
                avail: 128,
                used: 4096,
                request: 4176,
                response: 5200,
                byte_len: 6224
            }
        );
        for args in [
            (0, 4096, 1024, 8192),
            (7, 4096, 1024, 8192),
            (8, 2, 1024, 8192),
            (8, 4095, 1024, 8192),
            (8, 4096, 0, 8192),
            (8, 4096, 1024, 6223),
            (8, 1u64 << 63, u64::MAX, u64::MAX),
        ] {
            assert!(GpuQueueMemoryLayoutV1::for_split(args.0, args.1, args.2, args.3).is_none());
        }
    }
    #[test]
    fn execution_data_rejects_authority_expansion_corruption_and_foreign_self() {
        let data = ExecutionDataV3 {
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
        };
        assert!(data.canonical());
        assert_eq!(ExecutionDataV3::decode(&data.encode()), Some(data));
        for mode in [
            abi::gpu_arm::Mode::CpuClose,
            abi::gpu_arm::Mode::ArmClose,
            abi::gpu_arm::Mode::MappedDmaClose,
            abi::gpu_arm::Mode::ScanoutClose,
            abi::gpu_arm::Mode::NegativeFaultClose,
            abi::gpu_arm::Mode::FrameCycleClose,
        ] {
            let value = ExecutionDataV3 { mode, ..data };
            assert_eq!(ExecutionDataV3::decode(&value.encode()), Some(value));
        }
        let mut legacy = data.encode();
        for version in [1u16, 2] {
            legacy[4..6].copy_from_slice(&version.to_le_bytes());
            assert!(ExecutionDataV3::decode(&legacy).is_none());
        }
        let mut unknown_mode = data.encode();
        unknown_mode[136..140].copy_from_slice(&6u32.to_le_bytes());
        assert!(ExecutionDataV3::decode(&unknown_mode).is_none());
        let mut no_mapping = data.encode();
        no_mapping[128..136].fill(0);
        assert!(ExecutionDataV3::decode(&no_mapping).is_none());
        for offset in [0, 4, 6, 8, 140, 159] {
            let mut bytes = data.encode();
            bytes[offset] ^= 128;
            assert!(ExecutionDataV3::decode(&bytes).is_none());
        }
        for changed in [
            ExecutionDataV3 {
                mode: abi::gpu_arm::Mode::CpuClose,
                ram_pages: 1025,
                ..data
            },
            ExecutionDataV3 {
                mode: abi::gpu_arm::Mode::CpuClose,
                common: 16344,
                ..data
            },
            ExecutionDataV3 {
                mode: abi::gpu_arm::Mode::CpuClose,
                notify_len: u32::MAX,
                ..data
            },
            ExecutionDataV3 {
                mode: abi::gpu_arm::Mode::CpuClose,
                device_len: 15,
                ..data
            },
            ExecutionDataV3 {
                mode: abi::gpu_arm::Mode::CpuClose,
                ram_iova: u64::MAX & !4095,
                ..data
            },
            ExecutionDataV3 { pid: 0x701, ..data },
            ExecutionDataV3 {
                mode: abi::gpu_arm::Mode::CpuClose,
                spawn_trace: 0,
                ..data
            },
        ] {
            assert!(!changed.canonical());
        }
        let descriptor = abi::endpoint_mmio::Descriptor {
            version: 1,
            size: 64,
            flags: 3,
            generation: 1,
            endpoint_resource: data.endpoint_resource,
            endpoint: data.endpoint,
            virtual_start: MMIO_VA,
            byte_len: data.mmio_len,
            permissions: 3,
            page_count: 4,
            endpoint_incarnation: data.endpoint_incarnation,
            address_space_incarnation: 3,
        };
        assert!(data.matches_self(data.pid, &descriptor));
        assert!(!data.matches_self(data.pid + 1, &descriptor));
        assert!(!data.matches_self(
            data.pid,
            &abi::endpoint_mmio::Descriptor {
                endpoint_incarnation: 4,
                ..descriptor
            }
        ));
        assert!(!data.matches_self(
            data.pid,
            &abi::endpoint_mmio::Descriptor {
                permissions: 1,
                ..descriptor
            }
        ));
    }
}
