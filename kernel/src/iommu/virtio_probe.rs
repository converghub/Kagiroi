//! Read-only Virtio-IOMMU endpoint discovery. No domain or mapping authority.
use super::backend::{IommuCommandEffectV2, IommuProbeRequestV2};
use super::virtio_protocol::{ClassifiedCompletionV2, classify_completed_request_v2};
use abi::iommu::IommuError;

pub(in crate::iommu) const PROBE_PREFIX_BYTES: usize = 72;

pub(in crate::iommu) fn encode_probe(request: IommuProbeRequestV2) -> [u8; PROBE_PREFIX_BYTES] {
    let mut wire = [0; PROBE_PREFIX_BYTES];
    wire[0] = 5;
    wire[4..8].copy_from_slice(&request.endpoint().to_le_bytes());
    wire
}

pub(in crate::iommu) fn classify_probe_completion(
    expected_head: u16,
    used_id: u32,
    used_len: u32,
    probe_size: u32,
    status: u8,
) -> ClassifiedCompletionV2 {
    if !(8..=2048).contains(&probe_size) || probe_size % 8 != 0 {
        return classify_completed_request_v2(expected_head, used_id, 0, 0xff, [0; 3]);
    }
    // Properties precede the status tail. A short response must not borrow a
    // sentinel/status at another offset, even when its used head looks valid.
    let tail_len = used_len.checked_sub(probe_size).unwrap_or(0);
    let completion =
        classify_completed_request_v2(expected_head, used_id, tail_len, status, [0; 3]);
    if used_id == u32::from(expected_head) && (1..=4).contains(&tail_len) && status == 6 {
        // This typed read-only query may discover that a PCI function is not
        // an IOMMU endpoint. It grants nothing and is not a negative DMA test.
        return ClassifiedCompletionV2::healthy(IommuCommandEffectV2::RejectedNoRequestedEffect(
            IommuError::NoBinding,
        ));
    }
    completion
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::iommu) struct ReservedRegion {
    pub(in crate::iommu) subtype: u8,
    pub(in crate::iommu) first: u64,
    pub(in crate::iommu) last: u64,
}

pub(in crate::iommu) fn parse_reserved_regions(
    bytes: &[u8],
) -> Result<heapless::Vec<ReservedRegion, 64>, IommuError> {
    let mut regions = heapless::Vec::new();
    let mut cursor = 0;
    while cursor < bytes.len() {
        let header = bytes
            .get(cursor..cursor + 4)
            .ok_or(IommuError::TransportInvalidated)?;
        let kind = u16::from_le_bytes([header[0], header[1]]) & 0xfff;
        let length = usize::from(u16::from_le_bytes([header[2], header[3]]));
        if kind == 0 && length == 0 {
            return Ok(regions);
        }
        let next = cursor
            .checked_add(4 + length)
            .filter(|&n| n <= bytes.len() && n % 8 == 0)
            .ok_or(IommuError::TransportInvalidated)?;
        if kind != 1 || length != 20 {
            return Err(IommuError::TransportInvalidated);
        }
        let property = &bytes[cursor..next];
        let first = u64::from_le_bytes(property[8..16].try_into().unwrap());
        let last = u64::from_le_bytes(property[16..24].try_into().unwrap());
        if property[4] > 1 || first > last {
            return Err(IommuError::TransportInvalidated);
        }
        regions
            .push(ReservedRegion {
                subtype: property[4],
                first,
                last,
            })
            .map_err(|_| IommuError::JournalFull)?;
        cursor = next;
    }
    Ok(regions)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::iommu::backend::{IommuActivationHealthV2, IommuQueueRequestV2};
    use core::num::NonZeroU64;

    fn request(endpoint: u32, size: u32) -> IommuProbeRequestV2 {
        IommuProbeRequestV2::new(
            NonZeroU64::new(3).unwrap(),
            NonZeroU64::new(7).unwrap(),
            endpoint,
            size,
        )
        .unwrap()
    }
    #[test]
    fn probe_request_wire_and_digest_bind_endpoint_size_incarnation_and_sequence() {
        let r = request(24, 512);
        let wire = encode_probe(r);
        assert_eq!(wire.len(), 72);
        assert_eq!(wire[0], 5);
        assert_eq!(&wire[4..8], &24u32.to_le_bytes());
        assert!(wire[1..4].iter().chain(&wire[8..]).all(|b| *b == 0));
        assert!(r.validate_command_digest().is_ok());
        for changed in [
            request(25, 512),
            request(24, 1024),
            IommuProbeRequestV2::new(
                NonZeroU64::new(4).unwrap(),
                NonZeroU64::new(7).unwrap(),
                24,
                512,
            )
            .unwrap(),
            IommuProbeRequestV2::new(
                NonZeroU64::new(3).unwrap(),
                NonZeroU64::new(8).unwrap(),
                24,
                512,
            )
            .unwrap(),
        ] {
            assert_ne!(
                r.command_identity().request_digest,
                changed.command_identity().request_digest
            );
        }
        for size in [0, 4, 9, 2049, u32::MAX] {
            assert!(IommuProbeRequestV2::new(NonZeroU64::MIN, NonZeroU64::MIN, 24, size).is_err());
        }
    }
    #[test]
    fn probe_completion_requires_full_properties_then_overwritten_status() {
        for len in 513..=516 {
            let c = classify_probe_completion(2, 2, len, 512, 0);
            assert_eq!(c.effect, IommuCommandEffectV2::Committed);
            assert_eq!(c.activation_health, IommuActivationHealthV2::Healthy);
        }
        for (id, len, size, status) in [
            (4, 516, 512, 0),
            (2, 0, 512, 0),
            (2, 512, 512, 0),
            (2, 517, 512, 0),
            (2, 516, 512, 255),
            (2, 516, 512, 99),
            (2, 5, 0, 0),
        ] {
            assert!(matches!(
                classify_probe_completion(2, id, len, size, status).activation_health,
                IommuActivationHealthV2::Invalidated(_)
            ));
        }
    }
    #[test]
    fn absent_probe_target_cannot_relax_normal_map_rejection() {
        let probe = classify_probe_completion(2, 2, 516, 512, 6);
        assert_eq!(
            probe.effect,
            IommuCommandEffectV2::RejectedNoRequestedEffect(IommuError::NoBinding)
        );
        assert_eq!(probe.activation_health, IommuActivationHealthV2::Healthy);
        let map = classify_completed_request_v2(2, 2, 4, 6, [99; 3]);
        assert!(matches!(
            map.activation_health,
            IommuActivationHealthV2::Invalidated(_)
        ));
    }
    #[test]
    fn reserved_region_properties_preserve_inclusive_bounds_and_ignore_reserved_bytes() {
        let mut bytes = [0; 512];
        bytes[0..2].copy_from_slice(&0xf001u16.to_le_bytes());
        bytes[2..4].copy_from_slice(&20u16.to_le_bytes());
        bytes[4] = 1;
        bytes[5..8].fill(99);
        bytes[8..16].copy_from_slice(&0x800_0000u64.to_le_bytes());
        bytes[16..24].copy_from_slice(&u64::MAX.to_le_bytes());
        assert_eq!(
            parse_reserved_regions(&bytes).unwrap().as_slice(),
            &[ReservedRegion {
                subtype: 1,
                first: 0x800_0000,
                last: u64::MAX
            }]
        );
        for len in 0..24 {
            if len != 0 {
                assert!(parse_reserved_regions(&bytes[..len]).is_err());
            }
        }
        for (index, value) in [(0, 2), (2, 19), (4, 2)] {
            let mut bad = bytes;
            bad[index] = value;
            assert!(parse_reserved_regions(&bad).is_err());
        }
        bytes[16..24].copy_from_slice(&1u64.to_le_bytes());
        assert!(parse_reserved_regions(&bytes).is_err());
    }
}
