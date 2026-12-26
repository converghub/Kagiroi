//! Fixed mapping geometry and object extent checks before shared alias admission.
/// The last partial page is already backed by ftruncate. Mapping it must
/// preserve the logical size, including when growth has been sealed.
pub(crate) fn memfd_mapping_growth(
    size: usize,
    offset: usize,
    mapping_len: usize,
    can_grow: bool,
) -> Result<Option<usize>, isize> {
    let end = offset.checked_add(mapping_len).ok_or(-abi::errno::EINVAL)?;
    if end.div_ceil(4096) <= size.div_ceil(4096) {
        Ok(None)
    } else if can_grow {
        Ok(Some(end))
    } else {
        Err(-abi::errno::EINVAL)
    }
}

pub(crate) fn fixed_replacement_len(
    start: u64,
    len: u64,
    flags: u32,
) -> Result<Option<usize>, isize> {
    if flags & abi::linux_memory::MAP_FIXED == 0 {
        return Ok(None);
    }
    // Same fixed-address/type/granule preconditions as anonymous reservation.
    // Other flag bits keep their existing handling in the syscall adapter.
    if start == 0 || start % 4096 != 0 || !(1..=3).contains(&(flags & abi::linux_memory::MAP_TYPE))
    {
        return Err(-abi::errno::EINVAL);
    }
    let len = usize::try_from(len)
        .ok()
        .and_then(|len| len.checked_add(4095))
        .map(|len| len & !4095)
        .filter(|len| *len != 0)
        .ok_or(-abi::errno::EINVAL)?;
    start.checked_add(len as u64).ok_or(-abi::errno::EINVAL)?;
    Ok(Some(len))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memfd_mapping_growth_preserves_the_final_page_and_checks_access() {
        for writable in [true, false] {
            assert_eq!(memfd_mapping_growth(4101, 4096, 4096, writable), Ok(None));
            assert_eq!(memfd_mapping_growth(8192, 0, 4096, writable), Ok(None));
            assert!(memfd_mapping_growth(4096, usize::MAX - 4095, 4096, writable).is_err());
        }
        assert_eq!(
            memfd_mapping_growth(4101, 8192, 4096, true),
            Ok(Some(12288))
        );
        assert!(memfd_mapping_growth(4101, 8192, 4096, false).is_err());
        assert!(memfd_mapping_growth(0, 0, 4096, false).is_err());
    }

    #[test]
    fn fixed_target_shape_is_checked_before_any_retirement() {
        assert_eq!(fixed_replacement_len(0, 0, 2), Ok(None));
        assert_eq!(fixed_replacement_len(0x2000, 4097, 0x12), Ok(Some(8192)));
        for (start, len, flags) in [
            (0, 4096, 0x12),
            (0x2001, 4096, 0x12),
            (0x2000, 0, 0x12),
            (0x2000, u64::MAX, 0x12),
            (u64::MAX - 4095, 8192, 0x12),
            (0x2000, 4096, 0x10),
            (0x2000, 4096, 0x14),
        ] {
            assert_eq!(
                fixed_replacement_len(start, len, flags),
                Err(-abi::errno::EINVAL)
            );
        }
    }
}
