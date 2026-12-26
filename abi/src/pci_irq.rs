//! Firmware-derived PCI INTx topology plus exact IRQ tokens. Bytes do not
//! authenticate ownership; actual CAP/RES transfer and BIND_IRQ2 still do.
use crate::{capability::CapToken, proof::Digest256};
use sha2::{Digest, Sha256};
pub const VERSION: u16 = 1;
pub const MAX_ENTRIES: usize = 128;
pub const REARM: u32 = 1;
pub const RETIRE_LINE: u32 = 2;
pub const OBSERVE_LINE: u32 = 3;
pub const BOUND: u32 = 1;
pub const MASKED: u32 = 2;
pub const REARM_PENDING: u32 = 3;
pub const RETIRE_PENDING: u32 = 4;
pub const RETIRED: u32 = 5;
pub const UNKNOWN: u32 = 6;
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ControlRequest {
    pub version: u16,
    pub size: u16,
    pub operation: u32,
    pub capability: CapToken,
}
impl ControlRequest {
    pub fn canonical(&self) -> bool {
        self.version == VERSION
            && self.size == 24
            && matches!(self.operation, REARM | RETIRE_LINE | OBSERVE_LINE)
            && self.capability.res_id >> 28 == 1
            && (32..256).contains(&(self.capability.res_id & 0x0fff_ffff))
            && self.capability.rights == RIGHTS
            && self.capability.mac != 0
    }
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LineObservation {
    pub version: u16,
    pub size: u16,
    pub operation: u32,
    pub phase: u32,
    pub owner_pid: u32,
    pub intid: u32,
    pub trigger: u32,
    pub resource_incarnation: u64,
    pub address_root: u64,
    pub ring_generation: u64,
    pub delivered: u64,
    pub lost: u64,
}
const _: () = assert!(core::mem::size_of::<ControlRequest>() == 24);
const _: () = assert!(core::mem::size_of::<LineObservation>() == 64);
impl LineObservation {
    pub fn valid(&self) -> bool {
        self.version == VERSION
            && self.size == 64
            && matches!(self.operation, REARM | RETIRE_LINE | OBSERVE_LINE)
            && (BOUND..=UNKNOWN).contains(&self.phase)
            && crate::proc::exact_pid_identity_is_valid_v1(self.owner_pid)
            && (32..256).contains(&self.intid)
            && matches!(self.trigger, 1 | 4)
            && self.resource_incarnation != 0
            && self.address_root != 0
            && self.address_root % 4096 == 0
            && self.ring_generation != 0
            && self.ring_generation % 2 == 0
    }
}
pub const DISCOVERY_READY: u32 = 0;
pub const DISCOVERY_ABSENT: u32 = 1;
pub const DISCOVERY_INVALID: u32 = 2;
pub const DISCOVERY_UNSUPPORTED: u32 = 3;
pub const DISCOVERY_CAPACITY: u32 = 4;
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DiscoveryStatus {
    pub version: u16,
    pub size: u16,
    pub code: u32,
    pub source_owner: u32,
    pub target_pid: u32,
    pub discovered: u32,
    pub routed: u32,
    pub firmware_digest: Digest256,
}
const _: () = assert!(core::mem::size_of::<DiscoveryStatus>() == 56);
impl DiscoveryStatus {
    pub fn valid(&self) -> bool {
        self.version == VERSION
            && self.size == 56
            && self.code <= DISCOVERY_CAPACITY
            && crate::proc::exact_pid_identity_is_valid_v1(self.source_owner)
            && crate::proc::exact_pid_identity_is_valid_v1(self.target_pid)
            && self.discovered as usize <= MAX_ENTRIES
            && self.routed <= self.discovered
            && (self.code == DISCOVERY_ABSENT || !self.firmware_digest.is_zero())
    }
    pub fn decode(payload: &[u8]) -> Option<Self> {
        if payload.len() != 56 {
            return None;
        }
        let value = unsafe { core::ptr::read_unaligned(payload.as_ptr().cast::<Self>()) };
        value.valid().then_some(value)
    }
}
pub const RIGHTS: u32 = crate::capability::Rights::X.bits() | crate::capability::Rights::T.bits();
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    pub endpoint: u32,
    pub intid: u32,
    pub trigger: u32,
    pub controller: u32,
    pub bus: u8,
    pub device: u8,
    pub function: u8,
    pub pin: u8,
    pub vendor_id: u16,
    pub device_id: u16,
    pub capability: CapToken,
}
const _: () = assert!(core::mem::size_of::<Entry>() == 40);
impl Entry {
    pub fn canonical(&self) -> bool {
        (32..256).contains(&self.intid)
            && matches!(self.trigger, 1 | 4)
            && self.controller != 0
            && self.device < 32
            && self.function < 8
            && (1..=4).contains(&self.pin)
            && self.vendor_id != 0xffff
            && self.device_id != 0xffff
            && self.capability.res_id == (0x1000_0000 | self.intid)
            && self.capability.rights == RIGHTS
            && self.capability.mac != 0
    }
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Header {
    pub version: u16,
    pub size: u16,
    pub entry_size: u16,
    pub count: u16,
    pub source_owner: u32,
    pub target_pid: u32,
    pub generation: u64,
    pub firmware_digest: Digest256,
    pub canonical_digest: Digest256,
}
const _: () = assert!(core::mem::size_of::<Header>() == 88);
impl Header {
    pub fn new(
        source_owner: u32,
        target_pid: u32,
        generation: u64,
        firmware_digest: Digest256,
        entries: &[Entry],
    ) -> Option<Self> {
        let mut h = Self {
            version: VERSION,
            size: 88,
            entry_size: 40,
            count: u16::try_from(entries.len()).ok()?,
            source_owner,
            target_pid,
            generation,
            firmware_digest,
            canonical_digest: Digest256::zero(),
        };
        h.canonical_digest = h.digest(entries.iter().copied());
        h.valid(entries.iter().copied()).then_some(h)
    }
    fn digest(&self, entries: impl Iterator<Item = Entry>) -> Digest256 {
        let mut h = Sha256::new();
        h.update(b"kagiroi.pci.intx.exact-grants.v1\0");
        h.update(self.source_owner.to_le_bytes());
        h.update(self.target_pid.to_le_bytes());
        h.update(self.generation.to_le_bytes());
        h.update(self.count.to_le_bytes());
        h.update(self.firmware_digest.as_bytes());
        for e in entries {
            for n in [e.endpoint, e.intid, e.trigger, e.controller] {
                h.update(n.to_le_bytes());
            }
            h.update([e.bus, e.device, e.function, e.pin]);
            h.update(e.vendor_id.to_le_bytes());
            h.update(e.device_id.to_le_bytes());
            h.update(e.capability.res_id.to_le_bytes());
            h.update(e.capability.rights.to_le_bytes());
            h.update(e.capability.mac.to_le_bytes());
        }
        Digest256::from_bytes(h.finalize().into())
    }
    fn shape(&self) -> bool {
        self.version == VERSION
            && self.size == 88
            && self.entry_size == 40
            && self.count != 0
            && usize::from(self.count) <= MAX_ENTRIES
            && crate::proc::exact_pid_identity_is_valid_v1(self.source_owner)
            && crate::proc::exact_pid_identity_is_valid_v1(self.target_pid)
            && self.generation != 0
            && !self.firmware_digest.is_zero()
            && !self.canonical_digest.is_zero()
    }
    fn valid(&self, entries: impl Iterator<Item = Entry> + Clone) -> bool {
        self.shape()
            && entries.clone().count() == usize::from(self.count)
            && entries.clone().enumerate().all(|(i, e)| {
                e.canonical()
                    && entries.clone().take(i).all(|p| {
                        p.endpoint != e.endpoint
                            && (p.bus, p.device, p.function) != (e.bus, e.device, e.function)
                            && (p.intid != e.intid
                                || (p.trigger, p.controller, p.capability)
                                    == (e.trigger, e.controller, e.capability))
                    })
            })
            && self.digest(entries) == self.canonical_digest
    }
}
pub struct View<'a> {
    pub header: Header,
    bytes: &'a [u8],
}
impl<'a> View<'a> {
    pub fn parse(payload: &'a [u8]) -> Option<Self> {
        if payload.len() < 88 {
            return None;
        }
        let header = unsafe { core::ptr::read_unaligned(payload.as_ptr().cast::<Header>()) };
        if !header.shape() || payload.len() != 88 + usize::from(header.count) * 40 {
            return None;
        }
        let view = Self {
            header,
            bytes: &payload[88..],
        };
        view.header.valid(view.iter()).then_some(view)
    }
    pub fn iter(&self) -> impl Iterator<Item = Entry> + Clone + '_ {
        self.bytes
            .chunks_exact(40)
            .map(|b| unsafe { core::ptr::read_unaligned(b.as_ptr().cast::<Entry>()) })
    }
    pub fn caps_match(&self, caps: &[CapToken]) -> bool {
        self.iter().all(|e| caps.contains(&e.capability))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_pci_irq_grant_binds_firmware_target_caps_and_shared_lines() {
        let e = Entry {
            endpoint: 24,
            intid: 35,
            trigger: 4,
            controller: 9,
            bus: 0,
            device: 3,
            function: 0,
            pin: 1,
            vendor_id: 0x1af4,
            device_id: 0x1052,
            capability: CapToken {
                res_id: 0x10000023,
                rights: RIGHTS,
                mac: 9,
            },
        };
        let entries = [
            e,
            Entry {
                endpoint: 32,
                device: 4,
                ..e
            },
        ];
        let h = Header::new(1, 3, 1, Digest256::from_bytes([1; 32]), &entries).unwrap();
        let mut b = [0u8; 168];
        unsafe {
            core::ptr::write_unaligned(b.as_mut_ptr().cast::<Header>(), h);
            core::ptr::copy_nonoverlapping(
                entries.as_ptr().cast::<u8>(),
                b.as_mut_ptr().add(88),
                80,
            );
        }
        let v = View::parse(&b).unwrap();
        assert!(v.caps_match(&[e.capability]));
        assert!(!v.caps_match(&[]));
        for offset in [
            0, 4, 8, 12, 16, 24, 56, 88, 92, 96, 100, 104, 108, 112, 120, 128, 144, 160,
        ] {
            let mut c = b.clone();
            c[offset] ^= 1;
            assert!(View::parse(&c).is_none(), "offset {offset}");
        }
        assert!(Header::new(1, 3, 1, h.firmware_digest, &[e, e]).is_none());
        assert!(
            Header::new(
                1,
                3,
                1,
                h.firmware_digest,
                &[
                    e,
                    Entry {
                        trigger: 1,
                        ..entries[1]
                    }
                ]
            )
            .is_none()
        );
        for len in 0..b.len() {
            assert!(View::parse(&b[..len]).is_none());
        }
    }
}
