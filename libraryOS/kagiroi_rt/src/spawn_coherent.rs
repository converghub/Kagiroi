//! CPU-only spawn RAM: exact immutable caps, RW mappings and atomic publication.
//! This is a source-bound platform contract, not a runtime PTE/MAIR observation.
//! Kernel mapping still authenticates each cap, holder, rights and mapping lease.

use super::{
    Capability, SPAWN_RING_PAGE_COUNT, SpawnRingCaps, SpawnRingError, spawn_request_base,
    spawn_response_base,
};
use crate::cap::{ResId, Rights};
use sha2::{Digest, Sha256};

const SPAWN_CPU_COHERENT_RIGHTS_V1: u32 =
    Rights::R.bits() | Rights::W.bits() | Rights::S.bits() | Rights::D.bits();
// libos_common::cap::Perm::{R,W}; UC and executable mappings are excluded.
const SPAWN_CPU_COHERENT_MAP_PERM_V1: u32 = 3;

/// Validate the entire dedicated pair before the first mapping effect. Only the
/// canonical BootInfo selector may establish the dedicated-range provenance.
/// The digest binds the mapping lifetime; it does not authenticate a cap MAC.
/// Private: the digest includes cap MACs and is compared only inside this module.
fn validate_cpu_coherent_pair_v1(caps: SpawnRingCaps<'_>) -> Result<[u8; 32], SpawnRingError> {
    validate_pair(caps).map(|(_, digest)| digest)
}

fn validate_pair(
    caps: SpawnRingCaps<'_>,
) -> Result<([u32; 2 * SPAWN_RING_PAGE_COUNT], [u8; 32]), SpawnRingError> {
    if caps.req.len() != SPAWN_RING_PAGE_COUNT || caps.resp.len() != SPAWN_RING_PAGE_COUNT {
        return Err(SpawnRingError::BadLayout);
    }
    let mut pfns = [0u32; 2 * SPAWN_RING_PAGE_COUNT];
    let mut digest = Sha256::new();
    digest.update(b"KAGIROI-SPAWN-CPU-COHERENT-V1\0");
    for (index, cap) in caps.req.iter().chain(caps.resp).enumerate() {
        let resource = cap.res_id;
        let rights = cap.rights;
        let mac = cap.mac;
        if resource == 0
            || ResId(resource).ty() != 0
            || rights != SPAWN_CPU_COHERENT_RIGHTS_V1
            || mac == 0
        {
            return Err(SpawnRingError::BadLayout);
        }
        pfns[index] = ResId(resource).payload();
        digest.update(resource.to_le_bytes());
        digest.update(rights.to_le_bytes());
        digest.update(mac.to_le_bytes());
    }
    pfns.sort_unstable();
    if pfns.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(SpawnRingError::BadLayout);
    }
    Ok((pfns, digest.finalize().into()))
}

#[derive(Clone, Copy)]
pub struct SpawnRingCpuCoherentV1<'a> {
    pub req: &'a [Capability],
    pub resp: &'a [Capability],
    binding: [u8; 32],
}

impl<'a> SpawnRingCpuCoherentV1<'a> {
    /// `start` is the exact dedicated contiguous pair from the validated
    /// BootSpawnRingCapsV1 record. Check physical aliases outside it as well as
    /// inside: an attenuated copy of a DMA cap at another index is not CPU-only.
    pub fn from_inventory(
        inventory: &'a [Capability],
        start: usize,
    ) -> Result<Self, SpawnRingError> {
        let mid = start
            .checked_add(SPAWN_RING_PAGE_COUNT)
            .ok_or(SpawnRingError::BadLayout)?;
        let end = mid
            .checked_add(SPAWN_RING_PAGE_COUNT)
            .ok_or(SpawnRingError::BadLayout)?;
        if end > inventory.len() {
            return Err(SpawnRingError::BadLayout);
        }
        let caps = SpawnRingCaps {
            req: &inventory[start..mid],
            resp: &inventory[mid..end],
        };
        let (pfns, binding) = validate_pair(caps)?;
        for cap in inventory[..start].iter().chain(&inventory[end..]) {
            let resource = ResId(cap.res_id);
            if resource.ty() == 0 && pfns.binary_search(&resource.payload()).is_ok() {
                return Err(SpawnRingError::BadLayout);
            }
        }
        Ok(Self {
            req: caps.req,
            resp: caps.resp,
            binding,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MappingState {
    Unmapped,
    Failed,
    Ready,
}

/// One process lifetime; no reset or cache-maintenance fallback. A failed
/// transaction can retain partial mappings in their existing Kernel owner, so
/// failure is sticky and no later tick retries an ambiguous effect.
pub struct SpawnRingCpuMappingV1 {
    state: MappingState,
    binding: Option<[u8; 32]>,
}

impl SpawnRingCpuMappingV1 {
    pub const fn new() -> Self {
        Self {
            state: MappingState::Unmapped,
            binding: None,
        }
    }

    pub fn is_ready(&self) -> bool {
        self.state == MappingState::Ready
    }

    pub fn failed(&self) -> bool {
        self.state == MappingState::Failed
    }

    pub fn map_once_with<E>(
        &mut self,
        caps: SpawnRingCpuCoherentV1<'_>,
        mut map: impl FnMut(&[Capability], usize, u32) -> Result<(), E>,
    ) -> Result<(), SpawnRingError> {
        if self.failed() {
            return Err(SpawnRingError::BadLayout);
        }
        let was_ready = self.is_ready();
        self.state = MappingState::Failed;
        let binding = validate_cpu_coherent_pair_v1(SpawnRingCaps {
            req: caps.req,
            resp: caps.resp,
        })?;
        if binding != caps.binding {
            return Err(SpawnRingError::BadLayout);
        }
        if was_ready {
            if self.binding != Some(binding) {
                return Err(SpawnRingError::BadLayout);
            }
            self.state = MappingState::Ready;
            return Ok(());
        }
        for (pages, base) in [
            (caps.req, spawn_request_base()),
            (caps.resp, spawn_response_base()),
        ] {
            crate::cap::map_pages_in_chunks_with(pages, base, |batch, address| {
                map(batch, address, SPAWN_CPU_COHERENT_MAP_PERM_V1)
            })
            .map_err(|_| SpawnRingError::BadLayout)?;
        }
        self.binding = Some(binding);
        self.state = MappingState::Ready;
        Ok(())
    }
}

impl Default for SpawnRingCpuMappingV1 {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    fn inventory() -> Vec<Capability> {
        (1..=2 * SPAWN_RING_PAGE_COUNT)
            .map(|pfn| Capability {
                res_id: pfn as u32 + 0x10000,
                rights: SPAWN_CPU_COHERENT_RIGHTS_V1,
                mac: pfn as u64 + 1,
            })
            .collect::<Vec<_>>()
    }

    #[test]
    fn exact_pair_maps_all_pages_rw_before_ready_and_never_repeats_effects() {
        let inventory = inventory();
        let caps = SpawnRingCpuCoherentV1::from_inventory(&inventory, 0).unwrap();
        let (req, resp) = (caps.req, caps.resp);
        let mut state = SpawnRingCpuMappingV1::new();
        let mut seen = 0;
        state
            .map_once_with(caps, |batch, address, perm| {
                let (expected, base, offset) = if seen < req.len() {
                    (req, spawn_request_base(), seen)
                } else {
                    (resp, spawn_response_base(), seen - req.len())
                };
                assert_eq!(address, base + offset * 4096);
                assert_eq!(batch, &expected[offset..offset + batch.len()]);
                assert!(batch.len() <= 64);
                assert_eq!(perm, 3);
                seen += batch.len();
                Ok::<_, ()>(())
            })
            .unwrap();
        assert_eq!(seen, 2 * SPAWN_RING_PAGE_COUNT);
        assert!(state.is_ready());
        state
            .map_once_with(caps, |_, _, _| -> Result<(), ()> {
                panic!("repeat mapping")
            })
            .unwrap();
    }

    #[test]
    fn failed_first_or_last_req_or_resp_chunk_is_sticky_without_retry() {
        let inventory = inventory();
        let caps = SpawnRingCpuCoherentV1::from_inventory(&inventory, 0).unwrap();
        let chunks = SPAWN_RING_PAGE_COUNT.div_ceil(64);
        for failure in [0, chunks - 1, chunks, 2 * chunks - 1] {
            let mut state = SpawnRingCpuMappingV1::new();
            let mut calls = 0;
            assert_eq!(
                state.map_once_with(caps, |_, _, _| {
                    let current = calls;
                    calls += 1;
                    if current == failure { Err(17) } else { Ok(()) }
                }),
                Err(SpawnRingError::BadLayout)
            );
            assert!(state.failed());
            assert!(!state.is_ready());
            assert_eq!(calls, failure + 1);
            assert_eq!(
                state.map_once_with(caps, |_, _, _| -> Result<(), ()> {
                    panic!("retry after partial effect")
                }),
                Err(SpawnRingError::BadLayout)
            );
        }
    }

    #[test]
    fn wrong_rights_resource_mac_or_duplicate_pfn_reject_before_first_effect() {
        for mutation in 0..9 {
            let mut caps = inventory();
            match mutation {
                0 => caps[0].rights |= Rights::M.bits(), // retained RWMSD input
                1 => caps[0].rights &= !Rights::S.bits(), // XChan RWD input
                2 => caps[0].rights &= !Rights::D.bits(),
                3 => caps[0].rights |= 1 << 31,
                4 => caps[0].res_id |= 1 << 28,
                5 => caps[0].res_id = 0,
                6 => caps[0].mac = 0,
                7 => caps[1] = caps[0],
                _ => caps[SPAWN_RING_PAGE_COUNT] = caps[0],
            }
            assert!(SpawnRingCpuCoherentV1::from_inventory(&caps, 0).is_err());
        }
    }

    #[test]
    fn wrong_geometry_and_changed_ready_binding_cannot_reuse_mapping_state() {
        let mut inventory = inventory();
        for (caps, start) in [
            (&inventory[..0], 0),
            (&inventory[..inventory.len() - 1], 0),
            (&inventory[..], usize::MAX),
        ] {
            assert!(SpawnRingCpuCoherentV1::from_inventory(caps, start).is_err());
        }
        let mut state = SpawnRingCpuMappingV1::new();
        state
            .map_once_with(
                SpawnRingCpuCoherentV1::from_inventory(&inventory, 0).unwrap(),
                |_, _, _| Ok::<_, ()>(()),
            )
            .unwrap();
        inventory[SPAWN_RING_PAGE_COUNT].mac += 1;
        assert_eq!(
            state.map_once_with(
                SpawnRingCpuCoherentV1::from_inventory(&inventory, 0).unwrap(),
                |_, _, _| -> Result<(), ()> { panic!("changed binding") }
            ),
            Err(SpawnRingError::BadLayout)
        );
        assert!(state.failed());
    }

    #[test]
    fn attenuated_dma_or_other_arena_alias_at_different_index_rejects() {
        for prefix in [false, true] {
            for rights in [
                Rights::R | Rights::W | Rights::M | Rights::D,
                Rights::R | Rights::W | Rights::D,
                Rights::R | Rights::W | Rights::S | Rights::D,
            ] {
                let mut caps = inventory();
                let mut alias = caps[3];
                alias.rights = rights.bits();
                alias.mac += 77;
                let start = if prefix {
                    caps.insert(0, alias);
                    1
                } else {
                    caps.push(alias);
                    0
                };
                assert!(SpawnRingCpuCoherentV1::from_inventory(&caps, start).is_err());
            }
        }
    }

    #[test]
    fn public_view_mutation_cannot_forge_the_private_validated_binding() {
        let original = inventory();
        let mut altered = original.clone();
        altered[0].mac += 1;
        let mut caps = SpawnRingCpuCoherentV1::from_inventory(&original, 0).unwrap();
        caps.req = &altered[..SPAWN_RING_PAGE_COUNT];
        let mut state = SpawnRingCpuMappingV1::new();
        assert_eq!(
            state.map_once_with(caps, |_, _, _| -> Result<(), ()> { panic!("forged view") }),
            Err(SpawnRingError::BadLayout)
        );
        assert!(state.failed());
    }
}
