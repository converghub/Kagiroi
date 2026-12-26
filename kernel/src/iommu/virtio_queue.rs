//! Shared split-ring layout and page custody used by the real PCI adapters.
//! Architecture adapters own allocation, DMA barriers and hardware reset proof.

#[repr(C)]
pub(in crate::iommu) struct VringDesc {
    pub(in crate::iommu) addr: u64,
    pub(in crate::iommu) len: u32,
    pub(in crate::iommu) flags: u16,
    pub(in crate::iommu) next: u16,
}

#[repr(C)]
pub(in crate::iommu) struct VringUsedElem {
    pub(in crate::iommu) id: u32,
    pub(in crate::iommu) len: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::iommu) enum QueuePageQuarantineReasonV2 {
    ResetUnconfirmed,
    AllocatorUnavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::iommu) enum QueuePageCustodyStateV2 {
    HostOwned,
    DeviceMayAccess,
    ResetConfirmed,
    Quarantined(QueuePageQuarantineReasonV2),
    Retired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::iommu) enum QueuePageDropActionV2 {
    ReturnToAllocator,
    Quarantine(QueuePageQuarantineReasonV2),
}

impl QueuePageCustodyStateV2 {
    pub(in crate::iommu) fn mark_device_may_access(&mut self) -> Result<(), ()> {
        if *self != Self::HostOwned {
            return Err(());
        }
        *self = Self::DeviceMayAccess;
        Ok(())
    }

    pub(in crate::iommu) fn confirm_bounded_reset(&mut self) -> Result<(), ()> {
        if *self != Self::DeviceMayAccess {
            return Err(());
        }
        *self = Self::ResetConfirmed;
        Ok(())
    }

    pub(in crate::iommu) fn quarantine(&mut self, reason: QueuePageQuarantineReasonV2) {
        if *self != Self::Retired {
            *self = Self::Quarantined(reason);
        }
    }

    pub(in crate::iommu) fn take_drop_action(&mut self) -> Option<QueuePageDropActionV2> {
        let action = match *self {
            Self::HostOwned | Self::ResetConfirmed => QueuePageDropActionV2::ReturnToAllocator,
            Self::DeviceMayAccess => {
                QueuePageDropActionV2::Quarantine(QueuePageQuarantineReasonV2::ResetUnconfirmed)
            }
            Self::Quarantined(reason) => QueuePageDropActionV2::Quarantine(reason),
            Self::Retired => return None,
        };
        *self = Self::Retired;
        Some(action)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::iommu) struct QueueLayoutV2 {
    pub(in crate::iommu) desc_offset: usize,
    pub(in crate::iommu) avail_offset: usize,
    pub(in crate::iommu) used_offset: usize,
    pub(in crate::iommu) request_offset: usize,
    pub(in crate::iommu) request_stride: usize,
    pub(in crate::iommu) status_offset: usize,
    pub(in crate::iommu) status_stride: usize,
    pub(in crate::iommu) slot_count: u16,
    pub(in crate::iommu) total_bytes: usize,
}
fn align(value: usize, alignment: usize) -> Option<usize> {
    if !alignment.is_power_of_two() {
        return None;
    }
    value
        .checked_add(alignment - 1)
        .map(|v| v & !(alignment - 1))
}
pub(in crate::iommu) fn queue_layout_v2(
    size: u16,
    request_bytes: usize,
    request_align: usize,
    response_bytes: usize,
    response_align: usize,
    limit: usize,
) -> Option<QueueLayoutV2> {
    if size < 2 || !size.is_power_of_two() || request_bytes == 0 || response_bytes == 0 {
        return None;
    }
    let count = usize::from(size);
    let slots = count / 2;
    let desc_offset = 0;
    let avail_offset = align(count.checked_mul(core::mem::size_of::<VringDesc>())?, 2)?;
    let used_offset = align(avail_offset.checked_add(6 + count * 2)?, 4)?;
    let request_offset = align(
        used_offset.checked_add(6 + count * core::mem::size_of::<VringUsedElem>())?,
        request_align,
    )?;
    let request_stride = align(request_bytes, request_align)?;
    let status_offset = align(
        request_offset.checked_add(slots.checked_mul(request_stride)?)?,
        response_align,
    )?;
    let status_stride = align(response_bytes, response_align)?;
    let total_bytes = status_offset.checked_add(slots.checked_mul(status_stride)?)?;
    if total_bytes > limit {
        return None;
    }
    Some(QueueLayoutV2 {
        desc_offset,
        avail_offset,
        used_offset,
        request_offset,
        request_stride,
        status_offset,
        status_stride,
        slot_count: size / 2,
        total_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_layout_keeps_map_offsets_and_bounds_probe_storage() {
        let map = queue_layout_v2(64, 40, 8, 4, 1, 4096).unwrap();
        assert_eq!(
            (map.desc_offset, map.avail_offset, map.used_offset),
            (0, 1024, 1160)
        );
        assert_eq!(
            (map.request_offset, map.status_offset, map.total_bytes),
            (1680, 2960, 3088)
        );
        let probe = queue_layout_v2(256, 72, 8, 516, 8, 128 * 1024).unwrap();
        assert_eq!(probe.slot_count, 128);
        assert_eq!(probe.status_stride, 520);
        assert!(probe.total_bytes < 128 * 1024);
        for size in [0, 1, 3, u16::MAX] {
            assert!(queue_layout_v2(size, 72, 8, 516, 8, 128 * 1024).is_none());
        }
        assert!(queue_layout_v2(64, usize::MAX, 8, 4, 1, usize::MAX).is_none());
        assert!(queue_layout_v2(64, 40, 0, 4, 1, 4096).is_none());
        assert!(queue_layout_v2(64, 40, 8, 4, 1, 3087).is_none());
    }
    #[test]
    fn page_custody_requires_exact_stop_and_cannot_return_twice() {
        let mut state = QueuePageCustodyStateV2::HostOwned;
        assert!(state.confirm_bounded_reset().is_err());
        state.mark_device_may_access().unwrap();
        assert!(state.mark_device_may_access().is_err());
        assert_eq!(
            state.take_drop_action(),
            Some(QueuePageDropActionV2::Quarantine(
                QueuePageQuarantineReasonV2::ResetUnconfirmed
            ))
        );
        assert_eq!(state.take_drop_action(), None);
        let mut state = QueuePageCustodyStateV2::HostOwned;
        state.mark_device_may_access().unwrap();
        state.confirm_bounded_reset().unwrap();
        assert_eq!(
            state.take_drop_action(),
            Some(QueuePageDropActionV2::ReturnToAllocator)
        );
        assert_eq!(state.take_drop_action(), None);
    }
}
