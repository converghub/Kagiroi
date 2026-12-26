//! Immutable libOS control proposal; this record creates no Kernel authority.
use crate::capability::{CapToken, EVENT_TX_RESOURCE_TYPE_V1, Rights};
use crate::proof::Digest256;
use sha2::{Digest, Sha256};

pub const VERSION_V1: u16 = 1;

/// Canonical two-input association only; hash bytes confer no Binding authority.
pub fn binding_set_digest(
    entries: impl IntoIterator<Item = crate::iommu_bootinfo::BindingGrantEntryV2>,
) -> Option<Digest256> {
    let mut hash = Sha256::new();
    hash.update(b"kagiroi.input.lifecycle.binding-set.v1\0");
    let mut count = 0;
    let mut previous = None;
    for entry in entries {
        if entry.purpose != crate::iommu_bootinfo::PURPOSE_INPUT {
            continue;
        }
        if count >= 2 || !entry.canonical() {
            return None;
        }
        if previous.is_some_and(|(resource, endpoint)| {
            resource == entry.binding.res_id || endpoint == entry.endpoint
        }) {
            return None;
        }
        for cap in [entry.binding] {
            hash.update(cap.res_id.to_le_bytes());
            hash.update(cap.rights.to_le_bytes());
            hash.update(cap.mac.to_le_bytes());
        }
        hash.update(entry.endpoint.to_le_bytes());
        hash.update(entry.hardware_domain.to_le_bytes());
        hash.update(entry.binding_generation.to_le_bytes());
        hash.update(entry.purpose.to_le_bytes());
        previous = Some((entry.binding.res_id, entry.endpoint));
        count += 1;
    }
    (count == 2).then(|| Digest256::from_bytes(hash.finalize().into()))
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InputLifecycleGrantV1 {
    pub version: u16,
    pub size: u16,
    pub flags: u32,
    pub grantor_pid: u32,
    pub target_pid: u32,
    pub target_namespace: u32,
    pub reserved0: u32,
    pub request_signal: CapToken,
    pub completion_read: CapToken,
    pub binding_set_digest: Digest256,
}

impl InputLifecycleGrantV1 {
    pub fn canonical(&self) -> bool {
        let event = |cap: CapToken, rights: u32| {
            cap.res_id >> 28 == u32::from(EVENT_TX_RESOURCE_TYPE_V1)
                && cap.res_id & 0x0fff_ffff != 0
                && cap.rights == rights
                && cap.mac != 0
        };
        self.version == VERSION_V1
            && self.size as usize == core::mem::size_of::<Self>()
            && self.flags == 0
            && self.reserved0 == 0
            && self.grantor_pid != 0
            && self.target_pid != 0
            && self.grantor_pid != self.target_pid
            && self.target_namespace != crate::namespace::NAMESPACE_UNBOUND
            && event(self.request_signal, Rights::W.bits())
            && event(self.completion_read, Rights::R.bits())
            && self.request_signal.res_id != self.completion_read.res_id
            && self.binding_set_digest != Digest256::default()
    }

    pub fn matches_target(&self, pid: u32, namespace: u32, binding_digest: Digest256) -> bool {
        self.canonical()
            && self.target_pid == pid
            && self.target_namespace == namespace
            && self.binding_set_digest == binding_digest
    }

    pub fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != core::mem::size_of::<Self>() {
            return None;
        }
        let value = unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast::<Self>()) };
        value.canonical().then_some(value)
    }

    pub fn encode(&self) -> [u8; 88] {
        let mut out = [0u8; 88];
        out[0..2].copy_from_slice(&self.version.to_le_bytes());
        out[2..4].copy_from_slice(&self.size.to_le_bytes());
        for (i, value) in [
            self.flags,
            self.grantor_pid,
            self.target_pid,
            self.target_namespace,
            self.reserved0,
        ]
        .into_iter()
        .enumerate()
        {
            out[4 + i * 4..8 + i * 4].copy_from_slice(&value.to_le_bytes());
        }
        for (i, cap) in [self.request_signal, self.completion_read]
            .into_iter()
            .enumerate()
        {
            let start = 24 + i * 16;
            out[start..start + 4].copy_from_slice(&cap.res_id.to_le_bytes());
            out[start + 4..start + 8].copy_from_slice(&cap.rights.to_le_bytes());
            out[start + 8..start + 16].copy_from_slice(&cap.mac.to_le_bytes());
        }
        out[56..88].copy_from_slice(self.binding_set_digest.as_bytes());
        out
    }
}
const _: () = assert!(core::mem::size_of::<InputLifecycleGrantV1>() == 88);

#[cfg(test)]
mod tests {
    use super::*;
    fn good() -> InputLifecycleGrantV1 {
        InputLifecycleGrantV1 {
            version: 1,
            size: 88,
            grantor_pid: 1,
            target_pid: 2,
            request_signal: CapToken {
                res_id: 0xd0000011,
                rights: 2,
                mac: 3,
            },
            completion_read: CapToken {
                res_id: 0xd0000012,
                rights: 1,
                mac: 4,
            },
            binding_set_digest: Digest256::from_bytes([7; 32]),
            ..Default::default()
        }
    }
    #[test]
    fn record_is_exact_target_binding_proposal_with_separate_direction_rights() {
        let g = good();
        assert_eq!(InputLifecycleGrantV1::parse(&g.encode()), Some(g));
        assert!(g.matches_target(2, 0, g.binding_set_digest));
        assert!(!g.matches_target(3, 0, g.binding_set_digest));
        assert!(!g.matches_target(2, 1, g.binding_set_digest));
        assert!(!g.matches_target(2, 0, Digest256::default()));
        for bad in [
            InputLifecycleGrantV1 { version: 2, ..g },
            InputLifecycleGrantV1 { flags: 1, ..g },
            InputLifecycleGrantV1 { size: 87, ..g },
            InputLifecycleGrantV1 {
                grantor_pid: 2,
                ..g
            },
            InputLifecycleGrantV1 {
                completion_read: g.request_signal,
                ..g
            },
            InputLifecycleGrantV1 {
                request_signal: CapToken {
                    rights: 3,
                    ..g.request_signal
                },
                ..g
            },
            InputLifecycleGrantV1 {
                binding_set_digest: Digest256::default(),
                ..g
            },
        ] {
            assert!(!bad.canonical());
        }
        assert!(InputLifecycleGrantV1::parse(&g.encode()[..87]).is_none());
    }
}
