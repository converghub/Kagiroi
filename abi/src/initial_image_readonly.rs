//! Authenticated RAM read-only preview and initial-image publication. Preview
//! bytes are data; only the Kernel's exact source/Creating/seal custody can
//! publish a resident target capability.
use crate::{
    capability::{CapToken, Rights},
    proof::Digest256,
};
pub const VERSION: u16 = 1;
pub const PREVIEW: u32 = 1;
pub const PUBLISH: u32 = 2;
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Preview {
    pub version: u16,
    pub size: u16,
    pub flags: u32,
    pub capability: CapToken,
    pub resource_incarnation: u64,
}
impl Preview {
    pub fn canonical_for(&self, source: CapToken) -> bool {
        self.version == VERSION
            && self.size == 32
            && self.flags == 0
            && self.resource_incarnation != 0
            && self.capability.res_id == source.res_id
            && self.capability.rights == Rights::R.bits()
            && self.capability.mac != 0
            && source.res_id != 0
            && source.res_id >> 28 == 0
    }
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Request {
    pub version: u16,
    pub size: u16,
    pub operation: u32,
    pub source: CapToken,
    pub preview: Preview,
    pub target_root: CapToken,
    pub input_bootinfo_digest: Digest256,
    pub reserved: [u8; 8],
}
impl Request {
    pub fn preview(source: CapToken) -> Self {
        Self {
            version: VERSION,
            size: 112,
            operation: PREVIEW,
            source,
            ..Self::default()
        }
    }
    pub fn publish(
        source: CapToken,
        preview: Preview,
        target_root: CapToken,
        input_bootinfo_digest: Digest256,
    ) -> Self {
        Self {
            version: VERSION,
            size: 112,
            operation: PUBLISH,
            source,
            preview,
            target_root,
            input_bootinfo_digest,
            reserved: [0; 8],
        }
    }
    pub fn canonical(&self) -> bool {
        let needed = (Rights::R | Rights::D).bits();
        if self.version != VERSION
            || self.size != 112
            || self.reserved != [0; 8]
            || self.source.res_id == 0
            || self.source.res_id >> 28 != 0
            || self.source.mac == 0
            || self.source.rights & needed != needed
            || self.source.rights & Rights::T.bits() != 0
            || Rights::from_bits(self.source.rights).is_none()
        {
            return false;
        }
        match self.operation {
            PREVIEW => {
                self.preview == Preview::default()
                    && self.target_root == CapToken::default()
                    && self.input_bootinfo_digest.is_zero()
            }
            PUBLISH => {
                self.preview.canonical_for(self.source)
                    && self.target_root.res_id >> 28
                        == u32::from(crate::proc::ENV_ROOT_RESOURCE_TYPE)
                    && crate::proc::exact_pid_identity_is_valid_v1(
                        self.target_root.res_id & 0x0fff_ffff,
                    )
                    && self.target_root.rights == crate::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1
                    && self.target_root.mac != 0
                    && !self.input_bootinfo_digest.is_zero()
            }
            _ => false,
        }
    }
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reply {
    pub version: u16,
    pub size: u16,
    pub operation: u32,
    pub preview: Preview,
    pub target_pid: u32,
    pub target_namespace: u32,
    pub publication_epoch: u64,
    pub input_bootinfo_digest: Digest256,
    pub sealed_bootinfo_digest: Digest256,
}
impl Reply {
    pub fn encode(&self) -> [u8; 120] {
        let mut b = [0; 120];
        b[..2].copy_from_slice(&self.version.to_le_bytes());
        b[2..4].copy_from_slice(&self.size.to_le_bytes());
        b[4..8].copy_from_slice(&self.operation.to_le_bytes());
        b[8..10].copy_from_slice(&self.preview.version.to_le_bytes());
        b[10..12].copy_from_slice(&self.preview.size.to_le_bytes());
        b[12..16].copy_from_slice(&self.preview.flags.to_le_bytes());
        b[16..20].copy_from_slice(&self.preview.capability.res_id.to_le_bytes());
        b[20..24].copy_from_slice(&self.preview.capability.rights.to_le_bytes());
        b[24..32].copy_from_slice(&self.preview.capability.mac.to_le_bytes());
        b[32..40].copy_from_slice(&self.preview.resource_incarnation.to_le_bytes());
        b[40..44].copy_from_slice(&self.target_pid.to_le_bytes());
        b[44..48].copy_from_slice(&self.target_namespace.to_le_bytes());
        b[48..56].copy_from_slice(&self.publication_epoch.to_le_bytes());
        b[56..88].copy_from_slice(&self.input_bootinfo_digest.0);
        b[88..120].copy_from_slice(&self.sealed_bootinfo_digest.0);
        b
    }
    pub fn canonical_for(&self, r: &Request) -> bool {
        r.canonical()
            && self.version == VERSION
            && self.size == 120
            && self.operation == r.operation
            && self.preview.canonical_for(r.source)
            && match r.operation {
                PREVIEW => {
                    self.target_pid == 0
                        && self.target_namespace == 0
                        && self.publication_epoch == 0
                        && self.input_bootinfo_digest.is_zero()
                        && self.sealed_bootinfo_digest.is_zero()
                }
                PUBLISH => {
                    self.preview == r.preview
                        && self.target_pid == (r.target_root.res_id & 0x0fff_ffff)
                        && self.target_namespace != crate::namespace::NAMESPACE_UNBOUND
                        && self.publication_epoch != 0
                        && self.input_bootinfo_digest == r.input_bootinfo_digest
                        && !self.sealed_bootinfo_digest.is_zero()
                }
                _ => false,
            }
    }
}
const _: () = assert!(core::mem::size_of::<Preview>() == 32);
const _: () = assert!(core::mem::size_of::<Request>() == 112);
const _: () = assert!(core::mem::size_of::<Reply>() == 120);

#[cfg(test)]
mod tests {
    use super::*;
    fn source() -> CapToken {
        CapToken {
            res_id: 0x40001,
            rights: (Rights::R | Rights::W | Rights::D | Rights::S).bits(),
            mac: 9,
        }
    }
    #[test]
    fn readonly_preview_is_data_and_publication_requires_exact_declared_root_wire() {
        let source = source();
        let r = Request::preview(source);
        assert!(r.canonical());
        let preview = Preview {
            version: 1,
            size: 32,
            flags: 0,
            capability: CapToken {
                res_id: source.res_id,
                rights: Rights::R.bits(),
                mac: 11,
            },
            resource_incarnation: 3,
        };
        let reply = Reply {
            version: 1,
            size: 120,
            operation: PREVIEW,
            preview,
            ..Reply::default()
        };
        assert!(reply.canonical_for(&r));
        let root = CapToken {
            res_id: (u32::from(crate::proc::ENV_ROOT_RESOURCE_TYPE) << 28) | 2,
            rights: crate::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1,
            mac: 13,
        };
        let p = Request::publish(source, preview, root, Digest256::from_bytes([1; 32]));
        assert!(p.canonical());
        for mode in 0..7 {
            let mut bad = p;
            match mode {
                0 => bad.preview.capability.rights |= Rights::W.bits(),
                1 => bad.source.rights = Rights::R.bits(),
                2 => bad.source.rights |= Rights::T.bits(),
                3 => bad.preview.resource_incarnation = 0,
                4 => bad.input_bootinfo_digest = Digest256::zero(),
                5 => bad.target_root.rights ^= Rights::W.bits(),
                _ => bad.reserved[0] = 1,
            };
            assert!(!bad.canonical());
        }
        let mut wrong = reply;
        wrong.publication_epoch = 1;
        assert!(!wrong.canonical_for(&r));
    }
}
