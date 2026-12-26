//! Exact active DMA capability selects the endpoint. These DTOs grant no authority.
use crate::capability::{CapToken, DMA_REGION_RESOURCE_TYPE_V1, Rights};
pub const VERSION: u16 = 2;
pub const ENABLE: u32 = 1;
pub const DISABLE: u32 = 2;
pub const OBSERVE: u32 = 3;
pub const ENABLED: u32 = 1;
pub const DISABLED: u32 = 2;
pub const INDETERMINATE: u32 = 3;
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Request {
    pub version: u16,
    pub size: u16,
    pub operation: u32,
    pub dma: CapToken,
    pub irq: CapToken,
}
impl Request {
    pub fn enable(dma: CapToken, irq: CapToken) -> Self {
        Self {
            irq,
            ..Self::terminal(ENABLE, dma)
        }
    }
    pub fn terminal(operation: u32, dma: CapToken) -> Self {
        Self {
            version: VERSION,
            size: core::mem::size_of::<Self>() as u16,
            operation,
            dma,
            irq: CapToken::default(),
        }
    }
    pub fn canonical(&self) -> bool {
        self.version == VERSION
            && self.size as usize == core::mem::size_of::<Self>()
            && matches!(self.operation, ENABLE | DISABLE | OBSERVE)
            && self.dma.res_id >> 28 == u32::from(DMA_REGION_RESOURCE_TYPE_V1)
            && self.dma.res_id & 0x0fff_ffff != 0
            && self.dma.mac != 0
            && self.dma.rights == (Rights::R | Rights::W | Rights::M | Rights::D | Rights::S).bits()
            && if self.operation == ENABLE {
                self.irq.res_id >> 28 == 1
                    && (32..256).contains(&(self.irq.res_id & 0x0fff_ffff))
                    && self.irq.rights == crate::pci_irq::RIGHTS
                    && self.irq.mac != 0
            } else {
                self.irq == CapToken::default()
            }
    }
}
const _: () = assert!(core::mem::size_of::<Request>() == 40);
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Observation {
    pub phase: u32,
    pub owner_pid: u32,
    pub dma_resource: u32,
    pub mapping_generation: u64,
    pub binding_resource: u32,
    pub endpoint_resource: u32,
    pub binding_incarnation: u64,
    pub endpoint_incarnation: u64,
    pub domain_epoch: u64,
    pub backend: u64,
    pub address_root: u64,
    pub address_incarnation: u64,
    pub endpoint: u32,
    pub namespace: u32,
    pub irq_resource: u32,
    pub irq_incarnation: u64,
    pub irq_ring_generation: u64,
}
impl Observation {
    pub const WIRE_BYTES: usize = 112;
    pub fn valid(&self) -> bool {
        matches!(self.phase, ENABLED | DISABLED | INDETERMINATE)
            && crate::proc::exact_pid_identity_is_valid_v1(self.owner_pid)
            && self.dma_resource >> 28 == u32::from(DMA_REGION_RESOURCE_TYPE_V1)
            && self.dma_resource & 0x0fff_ffff != 0
            && self.mapping_generation != 0
            && self.binding_resource >> 28 == u32::from(crate::capability::IOMMU_RESOURCE_TYPE_V2)
            && self.endpoint_resource >> 28 == u32::from(crate::capability::IOMMU_RESOURCE_TYPE_V2)
            && self.binding_resource != self.endpoint_resource
            && self.binding_incarnation != 0
            && self.endpoint_incarnation != 0
            && self.domain_epoch != 0
            && self.backend != 0
            && self.address_root != 0
            && self.address_incarnation != 0
            && if self.irq_resource == 0 {
                self.phase == DISABLED && self.irq_incarnation == 0 && self.irq_ring_generation == 0
            } else {
                self.irq_resource >> 28 == 1
                    && (32..256).contains(&(self.irq_resource & 0x0fff_ffff))
                    && self.irq_incarnation != 0
                    && self.irq_ring_generation != 0
                    && self.irq_ring_generation % 2 == 0
            }
    }
    pub fn encode(&self) -> [u8; Self::WIRE_BYTES] {
        let mut b = [0; Self::WIRE_BYTES];
        b[..2].copy_from_slice(&VERSION.to_le_bytes());
        b[2..4].copy_from_slice(&(Self::WIRE_BYTES as u16).to_le_bytes());
        for (o, v) in [
            (4, self.phase),
            (8, self.owner_pid),
            (12, self.dma_resource),
            (24, self.binding_resource),
            (28, self.endpoint_resource),
            (80, self.endpoint),
            (84, self.namespace),
            (88, self.irq_resource),
        ] {
            b[o..o + 4].copy_from_slice(&v.to_le_bytes());
        }
        for (o, v) in [
            (16, self.mapping_generation),
            (32, self.binding_incarnation),
            (40, self.endpoint_incarnation),
            (48, self.domain_epoch),
            (56, self.backend),
            (64, self.address_root),
            (72, self.address_incarnation),
            (96, self.irq_incarnation),
            (104, self.irq_ring_generation),
        ] {
            b[o..o + 8].copy_from_slice(&v.to_le_bytes());
        }
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::WIRE_BYTES
            || b[..2] != VERSION.to_le_bytes()
            || b[2..4] != (Self::WIRE_BYTES as u16).to_le_bytes()
            || b[92..96] != [0; 4]
        {
            return None;
        }
        let u = |o| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        let q = |o| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
        let v = Self {
            phase: u(4),
            owner_pid: u(8),
            dma_resource: u(12),
            mapping_generation: q(16),
            binding_resource: u(24),
            endpoint_resource: u(28),
            binding_incarnation: q(32),
            endpoint_incarnation: q(40),
            domain_epoch: q(48),
            backend: q(56),
            address_root: q(64),
            address_incarnation: q(72),
            endpoint: u(80),
            namespace: u(84),
            irq_resource: u(88),
            irq_incarnation: q(96),
            irq_ring_generation: q(104),
        };
        v.valid().then_some(v)
    }
    pub fn same_scope(&self, other: &Self) -> bool {
        Self {
            phase: ENABLED,
            ..*self
        } == Self {
            phase: ENABLED,
            ..*other
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_dma_request_and_canonical_observation() {
        let r = Request::enable(
            CapToken {
                res_id: 0x40000001,
                rights: (Rights::R | Rights::W | Rights::M | Rights::D | Rights::S).bits(),
                mac: 9,
            },
            CapToken {
                res_id: 0x10000023,
                rights: crate::pci_irq::RIGHTS,
                mac: 12,
            },
        );
        assert!(r.canonical());
        for op in [0, 4, u32::MAX] {
            assert!(!Request { operation: op, ..r }.canonical());
        }
        assert!(
            !Request {
                dma: CapToken {
                    res_id: 0xf0000001,
                    ..r.dma
                },
                ..r
            }
            .canonical()
        );
        let v = Observation {
            phase: ENABLED,
            owner_pid: 3,
            dma_resource: 0x40000001,
            mapping_generation: 7,
            binding_resource: 0xf0000002,
            endpoint_resource: 0xf0000003,
            binding_incarnation: 8,
            endpoint_incarnation: 9,
            domain_epoch: 1,
            backend: 1,
            address_root: 0x1000,
            address_incarnation: 2,
            endpoint: 24,
            namespace: 0,
            irq_resource: r.irq.res_id,
            irq_incarnation: 11,
            irq_ring_generation: 2,
        };
        assert_eq!(Observation::decode(&v.encode()), Some(v));
        assert!(v.same_scope(&Observation {
            phase: DISABLED,
            ..v
        }));
        for offset in [4, 8, 12, 16, 24, 28, 32, 40, 48, 56, 64, 72, 88, 96, 104] {
            let mut b = v.encode();
            b[offset..offset + 4].fill(0);
            assert!(Observation::decode(&b).is_none(), "offset {offset}");
        }
        assert!(Observation::decode(&v.encode()[..111]).is_none());
        assert!(!Request::terminal(ENABLE, r.dma).canonical());
        assert!(Request::terminal(DISABLE, r.dma).canonical());
        assert!(
            !Request {
                version: 1,
                size: 24,
                ..r
            }
            .canonical()
        );
        let mut bytes = v.encode();
        bytes[92] = 1;
        assert!(Observation::decode(&bytes).is_none());
    }
}
