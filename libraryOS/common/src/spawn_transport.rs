//! Shared spawn protocol and the canonical CPU-only BootInfo RAM selection.

use crate::bootinfo::BootInfo;
use crate::{Error, Result as LibResult};

pub use kagiroi_rt::spawn::coherent::{SpawnRingCpuCoherentV1, SpawnRingCpuMappingV1};
pub use kagiroi_rt::spawn::*;

pub const fn xchan2_endpoint(
    trace_id: u128,
    doorbell_res_id: u32,
    lease_res_id: u32,
) -> crate::xchan2::XChan2EndpointV1 {
    crate::xchan2::spawn_transport_endpoint(trace_id, doorbell_res_id, lease_res_id)
}

pub fn select_spawn_ring_caps_from_bootinfo(
    boot_info: &BootInfo,
) -> LibResult<SpawnRingCpuCoherentV1<'_>> {
    let (req, resp) = unsafe { boot_info.spawn_ring_cap_slices().ok_or(Error::NotFound)? };
    let range = unsafe { boot_info.spawn_ring_caps().ok_or(Error::NotFound)? };
    let inventory = unsafe { boot_info.cap_array() };
    let caps = SpawnRingCpuCoherentV1::from_inventory(inventory, range.req.offset as usize)
        .map_err(|_| Error::NotFound)?;
    if caps.req.as_ptr() != req.as_ptr() || caps.resp.as_ptr() != resp.as_ptr() {
        return Err(Error::NotFound);
    }
    Ok(caps)
}

#[cfg(test)]
mod tests {
    extern crate alloc;
    use super::*;
    use abi::bootinfo::*;
    use alloc::vec::Vec;
    use core::mem::size_of;

    fn caps() -> Vec<crate::cap::Capability> {
        (1..=2 * SPAWN_RING_PAGE_COUNT + 1)
            .map(|pfn| crate::cap::Capability {
                res_id: pfn as u32,
                rights: 0x63,
                mac: pfn as u64 + 1,
            })
            .collect()
    }
    fn ranges() -> BootSpawnRingCapsV1 {
        BootSpawnRingCapsV1 {
            req: BootCapRangeV1 {
                offset: 0,
                count: SPAWN_RING_PAGE_COUNT as u32,
            },
            resp: BootCapRangeV1 {
                offset: SPAWN_RING_PAGE_COUNT as u32,
                count: SPAWN_RING_PAGE_COUNT as u32,
            },
        }
    }
    // Synthetic aligned TLV storage; no Kernel MAC or live attributes claimed.
    fn blob(
        caps: &[crate::cap::Capability],
        ranges: BootSpawnRingCapsV1,
        forbidden: Option<(u16, BootCapRangeV1)>,
    ) -> Vec<u64> {
        let header_len = size_of::<ExoAbiHeaderV1>() + 8;
        let mut bytes = alloc::vec![0u8; header_len];
        let mut record = |kind: u16, payload: &[u8]| {
            bytes.extend_from_slice(&kind.to_le_bytes());
            bytes.extend_from_slice(&BOOTREC_VERSION_V1.to_le_bytes());
            bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            bytes.extend_from_slice(payload);
            bytes.resize(bytes.len().div_ceil(8) * 8, 0);
        };
        let mut tokens = Vec::new();
        for cap in caps {
            tokens.extend_from_slice(&cap.res_id.to_le_bytes());
            tokens.extend_from_slice(&cap.rights.to_le_bytes());
            tokens.extend_from_slice(&cap.mac.to_le_bytes());
        }
        record(BOOTREC_CAP_ARRAY, &tokens);
        let mut pair = Vec::new();
        for range in [ranges.req, ranges.resp] {
            pair.extend_from_slice(&range.offset.to_le_bytes());
            pair.extend_from_slice(&range.count.to_le_bytes());
        }
        record(BOOTREC_SPAWN_RING_CAPS, &pair);
        if let Some((kind, range)) = forbidden {
            let mut payload = Vec::new();
            payload.extend_from_slice(&range.offset.to_le_bytes());
            payload.extend_from_slice(&range.count.to_le_bytes());
            record(kind, &payload);
        }
        record(BOOTREC_END, &[]);
        let (arch, callconv) = if cfg!(target_arch = "aarch64") {
            (
                abi::version::EXO_ABI_ARCH_AARCH64,
                abi::version::EXO_ABI_CALLCONV_AAPCS64,
            )
        } else {
            (
                abi::version::EXO_ABI_ARCH_X86_64,
                abi::version::EXO_ABI_CALLCONV_SYSV64,
            )
        };
        macro_rules! field {
            ($name:ident, $value:expr) => {{
                let offset = core::mem::offset_of!(ExoAbiHeaderV1, $name);
                let value = ($value).to_le_bytes();
                bytes[offset..offset + value.len()].copy_from_slice(&value);
            }};
        }
        field!(magic, abi::version::EXO_ABI_MAGIC);
        field!(abi_major, abi::version::EXO_ABI_MAJOR);
        field!(abi_minor, abi::version::EXO_ABI_MINOR);
        field!(header_len, header_len as u16);
        field!(arch_id, arch);
        field!(endian, abi::version::EXO_ABI_ENDIAN_LE);
        field!(ptr_width, abi::version::EXO_ABI_PTR_WIDTH_64);
        field!(callconv, callconv);
        field!(feature_bits_len, 1u16);
        let length = bytes.len() as u32;
        field!(bootinfo_len, length);
        bytes[size_of::<ExoAbiHeaderV1>()..header_len]
            .copy_from_slice(&abi::version::exo_abi_feature_word_for_arch(arch).to_le_bytes());
        bytes
            .chunks_exact(8)
            .map(|b| u64::from_ne_bytes(b.try_into().unwrap()))
            .collect()
    }
    fn boot(words: &[u64]) -> &BootInfo {
        unsafe { BootInfo::from_ptr(words.as_ptr().cast()).unwrap() }
    }

    #[test]
    fn canonical_bootinfo_selector_maps_exact_dedicated_pair_only() {
        let words = blob(&caps(), ranges(), None);
        assert!(boot(&words).is_valid_tlv());
        let selected = select_spawn_ring_caps_from_bootinfo(boot(&words)).unwrap();
        let mut mapped = 0;
        SpawnRingCpuMappingV1::new()
            .map_once_with(selected, |batch, _, perm| {
                assert_eq!(perm, 3);
                mapped += batch.len();
                Ok::<_, ()>(())
            })
            .unwrap();
        assert_eq!(mapped, 2 * SPAWN_RING_PAGE_COUNT);
    }

    #[test]
    fn wrong_range_or_forbidden_projection_is_rejected_before_mapping() {
        for kind in [
            BOOTREC_INPUT_CAPS,
            BOOTREC_STORAGE_CAPS,
            BOOTREC_NET_CAPS,
            BOOTREC_TELEMETRY_RING_CAPS,
            BOOTREC_LOG_RING_CAPS,
        ] {
            let words = blob(
                &caps(),
                ranges(),
                Some((
                    kind,
                    BootCapRangeV1 {
                        offset: SPAWN_RING_PAGE_COUNT as u32,
                        count: 1,
                    },
                )),
            );
            assert!(select_spawn_ring_caps_from_bootinfo(boot(&words)).is_err());
        }
        for mutation in 0..4 {
            let mut pair = ranges();
            match mutation {
                0 => pair.req.count -= 1,
                1 => pair.resp.offset += 1,
                2 => pair.req.offset = u32::MAX,
                _ => pair.resp.count += 1,
            }
            let words = blob(&caps(), pair, None);
            assert!(select_spawn_ring_caps_from_bootinfo(boot(&words)).is_err());
        }
    }

    #[test]
    fn dma_alias_outside_dedicated_indices_and_old_rwmsd_input_are_rejected() {
        for rights in [0x4b, 0x43, 0x63] {
            let mut tokens = caps();
            tokens[2 * SPAWN_RING_PAGE_COUNT].res_id = tokens[3].res_id;
            tokens[2 * SPAWN_RING_PAGE_COUNT].rights = rights;
            let words = blob(&tokens, ranges(), None);
            assert!(select_spawn_ring_caps_from_bootinfo(boot(&words)).is_err());
        }
        let mut tokens = caps();
        tokens[0].rights = 0x6b;
        let words = blob(&tokens, ranges(), None);
        assert!(select_spawn_ring_caps_from_bootinfo(boot(&words)).is_err());
    }
}
