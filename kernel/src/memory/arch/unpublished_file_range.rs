/// File and zero reservations share a single exclusion journal and budget.
enum UnpublishedImageRange {
    File(abi::rootfs::InitialImageFileRangeV1, &'static [u8]),
    Zero { address: u64, len: u64 },
}

impl UnpublishedImageRange {
    fn span(&self) -> (u64, u64) {
        match self {
            Self::File(range, _) => (range.target, range.len),
            Self::Zero { address, len } => (*address, *len),
        }
    }

    fn overlaps(&self, start: u64, end: u64) -> bool {
        // Only admitted ranges, whose ends have been checked, are queried.
        let (address, len) = self.span();
        address < end && start < address + len
    }
}

/// Validation and allocation finish before the journal gains an entry.
fn stage_unpublished_range(
    ranges: &mut Vec<UnpublishedImageRange>,
    range: UnpublishedImageRange,
    permitted: impl FnOnce(u64, u64) -> bool,
    occupied: impl FnOnce(u64, u64) -> bool,
) -> Result<(), isize> {
    let (start, len) = range.span();
    let end = start.checked_add(len).ok_or(abi::errno::EINVAL)?;
    let valid = match &range {
        UnpublishedImageRange::File(source, file) => {
            source.canonical() && file.len() as u64 == source.file_len
        }
        UnpublishedImageRange::Zero { .. } => abi::image_replacement::own_zero_range_v1(start, len),
    };
    if !valid || !permitted(start, end) {
        return Err(abi::errno::EINVAL);
    }
    if ranges.len() >= abi::image_replacement::MAX_OWN_LAZY_SPANS_V1
        || occupied(start, end)
        || ranges.iter().any(|old| old.overlaps(start, end))
    {
        return Err(abi::errno::EBUSY);
    }
    ranges.try_reserve(1).map_err(|_| abi::errno::ENOMEM)?;
    ranges.push(range);
    Ok(())
}
