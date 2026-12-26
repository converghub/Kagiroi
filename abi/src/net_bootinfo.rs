//! LibOS-owned shared channel geometry. These words describe resident
//! capabilities; they never grant authority or authorize a physical mapping.
use super::{NET_XCHAN_V1_PAGES_PER_SLOT, NET_XCHAN_V1_SLOT_COUNT};
use crate::{bootinfo::BootCapRangeV1, capability::CapToken, proof::Digest256};
use sha2::{Digest, Sha256};

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BootNetSocketCapsV1 {
    pub version: u16,
    pub size: u16,
    pub first_slot: u16,
    pub slot_count: u16,
    pub range: BootCapRangeV1,
    pub capability_digest: Digest256,
}

impl BootNetSocketCapsV1 {
    pub const BYTES: usize = 48;

    pub fn canonical(&self) -> bool {
        self.version == 1
            && self.size as usize == Self::BYTES
            && self.slot_count > 0
            && usize::from(self.first_slot) + usize::from(self.slot_count)
                <= NET_XCHAN_V1_SLOT_COUNT
            && self.range.count as usize
                == usize::from(self.slot_count) * NET_XCHAN_V1_PAGES_PER_SLOT
            && self.range.offset.checked_add(self.range.count).is_some()
    }

    pub fn new(first_slot: u16, slot_count: u16, offset: u32, caps: &[CapToken]) -> Option<Self> {
        let mut record = Self {
            version: 1,
            size: Self::BYTES as u16,
            first_slot,
            slot_count,
            range: BootCapRangeV1 {
                offset,
                count: u32::from(slot_count) * NET_XCHAN_V1_PAGES_PER_SLOT as u32,
            },
            capability_digest: Digest256::from_bytes([0; 32]),
        };
        if !record.canonical() {
            return None;
        }
        let pages = caps.get(offset as usize..offset.checked_add(record.range.count)? as usize)?;
        let first = pages.first()?.res_id;
        for (index, cap) in pages.iter().enumerate() {
            if cap.res_id >> 28 != 0
                || cap.res_id == 0
                || cap.mac == 0
                || cap.rights != crate::syscall::UnmappedRamModeV1::SharedData.rights()
                || cap.res_id != first.checked_add(index as u32)?
            {
                return None;
            }
        }
        let mut hash = Sha256::new();
        hash.update(b"kagiroi.net-socket.boot-caps.v1\0");
        hash.update(first_slot.to_le_bytes());
        hash.update(slot_count.to_le_bytes());
        hash.update(offset.to_le_bytes());
        hash.update(record.range.count.to_le_bytes());
        for cap in pages {
            hash.update(cap.res_id.to_le_bytes());
            hash.update(cap.rights.to_le_bytes());
            hash.update(cap.mac.to_le_bytes());
        }
        record.capability_digest = Digest256::from_bytes(hash.finalize().into());
        Some(record)
    }

    pub fn caps_match(&self, caps: &[CapToken]) -> bool {
        self.canonical()
            && Self::new(self.first_slot, self.slot_count, self.range.offset, caps) == Some(*self)
    }

    pub fn slot_caps(&self, caps: &[CapToken], slot: usize) -> Option<[CapToken; 4]> {
        if !self.caps_match(caps) {
            return None;
        }
        let index = slot.checked_sub(usize::from(self.first_slot))?;
        if index >= usize::from(self.slot_count) {
            return None;
        }
        let start = self.range.offset as usize + index * NET_XCHAN_V1_PAGES_PER_SLOT;
        caps.get(start..start + NET_XCHAN_V1_PAGES_PER_SLOT)?
            .try_into()
            .ok()
    }

    pub fn encode(&self) -> [u8; Self::BYTES] {
        let mut bytes = [0; Self::BYTES];
        bytes[0..2].copy_from_slice(&self.version.to_le_bytes());
        bytes[2..4].copy_from_slice(&self.size.to_le_bytes());
        bytes[4..6].copy_from_slice(&self.first_slot.to_le_bytes());
        bytes[6..8].copy_from_slice(&self.slot_count.to_le_bytes());
        bytes[8..12].copy_from_slice(&self.range.offset.to_le_bytes());
        bytes[12..16].copy_from_slice(&self.range.count.to_le_bytes());
        bytes[16..48].copy_from_slice(self.capability_digest.as_bytes());
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != Self::BYTES {
            return None;
        }
        let record = Self {
            version: u16::from_le_bytes(bytes[0..2].try_into().ok()?),
            size: u16::from_le_bytes(bytes[2..4].try_into().ok()?),
            first_slot: u16::from_le_bytes(bytes[4..6].try_into().ok()?),
            slot_count: u16::from_le_bytes(bytes[6..8].try_into().ok()?),
            range: BootCapRangeV1 {
                offset: u32::from_le_bytes(bytes[8..12].try_into().ok()?),
                count: u32::from_le_bytes(bytes[12..16].try_into().ok()?),
            },
            capability_digest: Digest256::from_bytes(bytes[16..48].try_into().ok()?),
        };
        record.canonical().then_some(record)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn pool() -> [CapToken; 12] {
        core::array::from_fn(|i| CapToken {
            res_id: 100 + i as u32,
            rights: crate::syscall::UnmappedRamModeV1::SharedData.rights(),
            mac: 1000 + i as u64,
        })
    }
    #[test]
    fn exact_shared_channel_geometry_and_sparse_slot_roundtrip() {
        assert_eq!(
            core::mem::size_of::<BootNetSocketCapsV1>(),
            BootNetSocketCapsV1::BYTES
        );
        let caps = pool();
        let record = BootNetSocketCapsV1::new(0, 3, 0, &caps).unwrap();
        assert_eq!(BootNetSocketCapsV1::decode(&record.encode()), Some(record));
        assert_eq!(record.slot_caps(&caps, 1).unwrap(), caps[4..8]);
        let selected = record.slot_caps(&caps, 2).unwrap();
        let sparse = BootNetSocketCapsV1::new(2, 1, 0, &selected).unwrap();
        assert!(sparse.slot_caps(&selected, 0).is_none());
        assert!(sparse.slot_caps(&selected, 1).is_none());
        assert_eq!(sparse.slot_caps(&selected, 2), Some(selected));
    }
    #[test]
    fn channel_descriptor_rejects_alias_extra_rights_missing_and_changed_words() {
        let caps = pool();
        let record = BootNetSocketCapsV1::new(0, 3, 0, &caps).unwrap();
        assert!(!record.caps_match(&caps[..11]));
        for field in 0..5 {
            let mut wrong = caps;
            match field {
                0 => wrong[4].res_id = wrong[3].res_id,
                1 => wrong[4].rights |= crate::capability::Rights::M.bits(),
                2 => wrong[4].rights |= crate::capability::Rights::T.bits(),
                3 => wrong[4].mac ^= 1,
                _ => wrong[4].mac = 0,
            }
            assert!(!record.caps_match(&wrong), "field {field}");
        }
        let browser = crate::net::NET_XCHAN_V1_SLOT_DAWN_BROWSER as u16;
        assert!(BootNetSocketCapsV1::new(browser, 1, 0, &caps).is_some());
        assert!(BootNetSocketCapsV1::new(NET_XCHAN_V1_SLOT_COUNT as u16, 1, 0, &caps).is_none());
        assert!(BootNetSocketCapsV1::new(0, 0, 0, &caps).is_none());
        assert!(BootNetSocketCapsV1::new(0, 3, u32::MAX, &caps).is_none());
        for (offset, byte) in [(0, 2), (2, 47), (4, 3), (6, 0), (12, 11)] {
            let mut wrong = record.encode();
            wrong[offset] = byte;
            assert!(
                BootNetSocketCapsV1::decode(&wrong).is_none(),
                "offset {offset}"
            );
        }
        let mut wrong = record.encode();
        wrong[16] ^= 1;
        assert!(
            !BootNetSocketCapsV1::decode(&wrong)
                .unwrap()
                .caps_match(&caps)
        );
        assert!(BootNetSocketCapsV1::decode(&record.encode()[..47]).is_none());
    }
}
