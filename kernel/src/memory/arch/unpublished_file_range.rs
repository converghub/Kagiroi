#[cfg(any(test, kagiroi_linux_personality_active))]
/// Admit one immutable ELF run to the private builder. Validation and
/// allocation finish before the journal gains an entry.
fn stage_unpublished_file_range(
    ranges: &mut Vec<(abi::rootfs::InitialImageFileRangeV1, &'static [u8])>,
    range: &abi::rootfs::InitialImageFileRangeV1,
    file: &'static [u8],
    permitted: impl FnOnce(u64, u64) -> bool,
    occupied: impl FnOnce(u64, u64) -> bool,
) -> Result<(), isize> {
    let end = range
        .target
        .checked_add(range.len)
        .ok_or(abi::errno::EINVAL)?;
    if !range.canonical() || file.len() as u64 != range.file_len || !permitted(range.target, end) {
        return Err(abi::errno::EINVAL);
    }
    if ranges.len() >= abi::image_replacement::MAX_OWN_LAZY_SPANS_V1
        || occupied(range.target, end)
        || ranges
            .iter()
            .any(|(old, _)| range.target < old.target + old.len && old.target < end)
    {
        return Err(abi::errno::EBUSY);
    }
    ranges.try_reserve(1).map_err(|_| abi::errno::ENOMEM)?;
    ranges.push((*range, file));
    Ok(())
}
