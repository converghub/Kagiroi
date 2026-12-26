//! CPU-only input evidence pages, disjoint from product log/telemetry/DMA roles.
use crate::{bootinfo::BootCapRangeV1, capability::CapToken, proof::Digest256};
use sha2::{Digest, Sha256};
pub const CONTROLLER: u32 = 1;
pub const DIAGNOSTICS: u32 = 2;
pub const DISPLAY: u32 = 3;
pub const TOTAL_PAGES: u32 = 6;
pub const TARGET_PAGE_OFFSET: u32 = 4;
pub const TARGET_PAGES: u32 = 2;
/// Reader principals receive real R-only tokens. Root remains the allocator
/// escrow with full Source rights; this does not claim exclusivity over Root.
pub fn expected_rights(purpose: u32, index: usize) -> Option<u32> {
    let full = crate::syscall::UnmappedRamModeV1::SharedData.rights();
    match purpose {
        CONTROLLER if index < TOTAL_PAGES as usize => Some(full),
        DIAGNOSTICS if index < TOTAL_PAGES as usize => Some(if index % 2 == 0 {
            crate::capability::Rights::R.bits()
        } else {
            full
        }),
        DISPLAY if index < TARGET_PAGES as usize => Some(if index == 0 {
            full
        } else {
            crate::capability::Rights::R.bits()
        }),
        _ => None,
    }
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Grant {
    pub version: u16,
    pub size: u16,
    pub purpose: u32,
    pub source_owner: u32,
    pub target_pid: u32,
    pub generation: u64,
    pub range: BootCapRangeV1,
    pub capability_digest: Digest256,
}
const _: () = assert!(core::mem::size_of::<Grant>() == 64);
impl Grant {
    pub fn new(
        purpose: u32,
        source_owner: u32,
        target_pid: u32,
        generation: u64,
        range: BootCapRangeV1,
        caps: &[CapToken],
    ) -> Option<Self> {
        let mut value = Self {
            version: 1,
            size: 64,
            purpose,
            source_owner,
            target_pid,
            generation,
            range,
            capability_digest: Digest256::zero(),
        };
        let selected = value.selected(caps)?;
        value.capability_digest = value.digest(selected);
        value.valid(caps).then_some(value)
    }
    pub fn shape(&self) -> bool {
        self.version == 1
            && self.size == 64
            && crate::proc::exact_pid_identity_is_valid_v1(self.source_owner)
            && crate::proc::exact_pid_identity_is_valid_v1(self.target_pid)
            && self.generation != 0
            && self.range.count
                == match self.purpose {
                    CONTROLLER | DIAGNOSTICS => TOTAL_PAGES,
                    DISPLAY => TARGET_PAGES,
                    _ => return false,
                }
            && self.range.offset.checked_add(self.range.count).is_some()
            && (self.purpose != CONTROLLER || self.source_owner == self.target_pid)
            && !self.capability_digest.is_zero()
    }
    fn selected<'a>(&self, caps: &'a [CapToken]) -> Option<&'a [CapToken]> {
        let start = self.range.offset as usize;
        caps.get(start..start.checked_add(self.range.count as usize)?)
    }
    fn digest(&self, caps: &[CapToken]) -> Digest256 {
        let mut h = Sha256::new();
        h.update(b"kagiroi.input.evidence.cpu-grant.v1\0");
        for n in [
            self.purpose,
            self.source_owner,
            self.target_pid,
            self.range.offset,
            self.range.count,
        ] {
            h.update(n.to_le_bytes());
        }
        h.update(self.generation.to_le_bytes());
        for c in caps {
            h.update(c.res_id.to_le_bytes());
            h.update(c.rights.to_le_bytes());
            h.update(c.mac.to_le_bytes());
        }
        Digest256::from_bytes(h.finalize().into())
    }
    pub fn valid(&self, caps: &[CapToken]) -> bool {
        if !self.shape() {
            return false;
        }
        let Some(selected) = self.selected(caps) else {
            return false;
        };
        selected.iter().enumerate().all(|(i, c)| {
            c.res_id != 0
                && c.res_id >> 28 == 0
                && c.mac != 0
                && Some(c.rights) == expected_rights(self.purpose, i)
                && (i == 0 || selected[i - 1].res_id.checked_add(1) == Some(c.res_id))
        }) && self.digest(selected) == self.capability_digest
    }
    pub fn decode(payload: &[u8]) -> Option<Self> {
        if payload.len() != 64 {
            return None;
        }
        let value = unsafe { core::ptr::read_unaligned(payload.as_ptr().cast::<Self>()) };
        value.shape().then_some(value)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cpu_grant_binds_role_target_exact_caps_and_rejects_dma_or_stale_ranges() {
        let caps = core::array::from_fn::<_, 6, _>(|i| CapToken {
            res_id: 0x200 + i as u32,
            rights: crate::syscall::UnmappedRamModeV1::SharedData.rights(),
            mac: 3 + i as u64,
        });
        let root = Grant::new(
            CONTROLLER,
            1,
            1,
            1,
            BootCapRangeV1 {
                offset: 0,
                count: 6,
            },
            &caps,
        )
        .unwrap();
        assert!(root.valid(&caps));
        let mut display_caps = caps;
        display_caps[5].rights = crate::capability::Rights::R.bits();
        display_caps[5].mac ^= 0x524f;
        assert!(
            Grant::new(
                DISPLAY,
                1,
                3,
                1,
                BootCapRangeV1 {
                    offset: 4,
                    count: 2
                },
                &display_caps
            )
            .unwrap()
            .valid(&display_caps)
        );
        assert!(
            Grant::new(
                DISPLAY,
                1,
                3,
                1,
                BootCapRangeV1 {
                    offset: 4,
                    count: 2
                },
                &caps
            )
            .is_none()
        );
        for mode in 0..8 {
            let mut g = root;
            let mut c = caps;
            match mode {
                0 => g.target_pid = 3,
                1 => g.range.count = 2,
                2 => g.range.offset = u32::MAX,
                3 => g.generation = 2,
                4 => c[0].rights |= crate::capability::Rights::M.bits(),
                5 => c[0].mac ^= 1,
                6 => c[1] = c[0],
                _ => g.purpose = 4,
            }
            assert!(!g.valid(&c), "mode {mode}");
        }
    }
}
