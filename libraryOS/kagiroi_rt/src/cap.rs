pub use abi::capability::{
    CAP_TOKEN_FLAG_ATTENUATED, CAP_TOKEN_FLAG_DELEGATED, CAP_TOKEN_FLAG_TRACE_BOUND,
    CAP_TOKEN_VERSION_V3, CAPABILITY_LIFECYCLE_RECEIPT_VERSION_V1, CAPABILITY_RECEIPT_FLAG_ACTIVE,
    CAPABILITY_RECEIPT_FLAG_BULK, CAPGRAPH_WITNESS_FLAG_SUBTREE_REVOKE,
    CAPGRAPH_WITNESS_VERSION_V1, CapGraphWitnessMetaV1, CapGraphWitnessStepV1, CapToken,
    CapTokenV3, CapabilityLifecycleActionV1, CapabilityLifecycleReceiptV1, ResId, Rights,
};

#[inline(always)]
pub const fn cap_token(res_id: ResId, rights: Rights, mac: u64) -> CapToken {
    CapToken {
        res_id: res_id.0,
        rights: rights.bits(),
        mac,
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum MapChunksError<E> {
    InvalidRange,
    Mapping(E),
}

/// Map an entire supplied capability slice with bounded transactions. A failed
/// chunk stops the operation; already mapped chunks remain owned by the caller.
/// This helper grants no authority and never retries or changes permissions.
pub fn map_pages_in_chunks_with<E>(
    caps: &[CapToken],
    base: usize,
    mut map: impl FnMut(&[CapToken], usize) -> Result<(), E>,
) -> Result<(), MapChunksError<E>> {
    const PAGE: usize = 4096;
    const BATCH_PAGES: usize = 64;
    if caps.is_empty()
        || base == 0
        || base % PAGE != 0
        || caps
            .len()
            .checked_mul(PAGE)
            .and_then(|len| base.checked_add(len))
            .is_none()
    {
        return Err(MapChunksError::InvalidRange);
    }
    for (index, batch) in caps.chunks(BATCH_PAGES).enumerate() {
        map(batch, base + index * BATCH_PAGES * PAGE).map_err(MapChunksError::Mapping)?;
    }
    Ok(())
}

#[cfg(test)]
mod mapping_chunks_tests {
    use super::*;
    use std::vec::Vec;

    fn caps(count: usize) -> Vec<CapToken> {
        (0..count)
            .map(|i| CapToken {
                res_id: i as u32,
                rights: 3,
                mac: i as u64 ^ 0x55aa,
            })
            .collect()
    }

    #[test]
    fn preserves_every_capability_and_exact_target_without_per_page_calls() {
        for count in [1, 63, 64, 65, 900, 4096] {
            let caps = caps(count);
            let mut seen = 0;
            let mut calls = 0;
            assert_eq!(
                map_pages_in_chunks_with(&caps, 0x300000000, |batch, address| {
                    assert_eq!(address, 0x300000000 + seen * 4096);
                    assert!(batch.len() <= 64);
                    assert_eq!(batch, &caps[seen..seen + batch.len()]);
                    seen += batch.len();
                    calls += 1;
                    Ok::<_, ()>(())
                }),
                Ok(())
            );
            assert_eq!(seen, count);
            assert_eq!(calls, count.div_ceil(64));
        }
    }

    #[test]
    fn every_failed_chunk_stops_without_retry_or_later_effect() {
        let caps = caps(4096);
        for failed in 0..64 {
            let mut calls = 0;
            assert_eq!(
                map_pages_in_chunks_with(&caps, 0x300000000, |_, _| {
                    let current = calls;
                    calls += 1;
                    if current == failed { Err(17) } else { Ok(()) }
                }),
                Err(MapChunksError::Mapping(17))
            );
            assert_eq!(calls, failed + 1);
        }
    }

    #[test]
    fn invalid_geometry_never_calls_the_mapper() {
        let caps = caps(2);
        for (caps, base) in [
            (&caps[..0], 0x1000),
            (&caps[..], 0),
            (&caps[..], 0x1001),
            (&caps[..], usize::MAX & !4095),
        ] {
            assert_eq!(
                map_pages_in_chunks_with(caps, base, |_, _| -> Result<(), ()> {
                    panic!("invalid geometry")
                }),
                Err(MapChunksError::InvalidRange)
            );
        }
    }
}
