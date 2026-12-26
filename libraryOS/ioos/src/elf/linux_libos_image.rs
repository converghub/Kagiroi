//! Same-address-space Linux libOS image (FD-table migration, plan A, stage
//! 0b). With the `linux-libos` feature on AArch64, every Linux image this
//! loader builds also maps `libraryOS/linux_libos` at its link address,
//! writes its configuration and enters it first; the image registers the SVC
//! redirect and continues at the original entry with the stack untouched.
//! Reject an overlapping layout before mapping any part of the execution.
//! Without the feature the loader uses the original entry.
use core::ops::Range;

/// Validate the embedded libOS placement before the loader maps the image.
#[cfg(feature = "linux-libos")]
pub(super) fn plan(
    others: &[&Range<usize>],
    context: super::LinuxElfLoadContextV1,
) -> super::Result<Option<&'static [u8]>> {
    let Some(bytes) = image() else {
        return Ok(None);
    };
    let extent = super::linux_elf_image_extent(bytes, 0)?;
    let reserved =
        linux_libos::LINUX_LIBOS_BASE_V1 as usize..linux_libos::LINUX_LIBOS_LIMIT_V1 as usize;
    check_placement(&extent, &reserved, others).map_err(|reason| {
        context.diag_strln("[ELFLOAD] libos_rejected=", reason);
        super::Error::InvalidArgument
    })?;
    Ok(Some(bytes))
}

#[cfg(not(feature = "linux-libos"))]
pub(super) fn plan(
    _others: &[&Range<usize>],
    _context: super::LinuxElfLoadContextV1,
) -> super::Result<Option<&'static [u8]>> {
    Ok(None)
}

/// Map the libOS from the validated load plan and return its entry.
#[cfg(feature = "linux-libos")]
pub(super) fn install<T: super::LinuxElfImageTargetV1 + ?Sized>(
    target: &mut T,
    image: Option<&'static [u8]>,
    context: super::LinuxElfLoadContextV1,
) -> super::Result<Option<usize>> {
    use linux_libos as contract;
    let Some(bytes) = image else {
        return Ok(None);
    };
    let info = super::load_elf_segments_to_target(target, bytes, 0, false, context)?;
    let config_at = writable_segment(bytes).ok_or(super::Error::InvalidArgument)?;
    let mut flags = contract::LIBOS_FLAG_ACTIVE_V1 | contract::LIBOS_FLAG_PATCH_V1;
    if context.pid().is_none() {
        // Built for an image replacement (exec), not a new execution.
        flags |= contract::LIBOS_FLAG_EXEC_V1;
    }
    target.write(config_at, &contract::LibosConfigV1::new(flags).to_bytes())?;
    context.diag_hex("[ELFLOAD] libos_entry=", info.entry as u64);
    Ok(Some(info.entry))
}

#[cfg(not(feature = "linux-libos"))]
pub(super) fn install<T: super::LinuxElfImageTargetV1 + ?Sized>(
    _target: &mut T,
    _image: Option<&'static [u8]>,
    _context: super::LinuxElfLoadContextV1,
) -> super::Result<Option<usize>> {
    Ok(None)
}

#[cfg(feature = "linux-libos")]
fn image() -> Option<&'static [u8]> {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        // build.rs copies the image (a Cargo artifact dependency) here.
        Some(include_bytes!(concat!(env!("OUT_DIR"), "/linux_libos.bin")))
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        None
    }
}

/// Address of the image's first R+W PT_LOAD (where the configuration goes).
#[cfg(any(test, feature = "linux-libos"))]
fn writable_segment(elf: &[u8]) -> Option<usize> {
    let phoff = usize::try_from(u64::from_le_bytes(elf.get(0x20..0x28)?.try_into().ok()?)).ok()?;
    let phnum = u16::from_le_bytes(elf.get(0x38..0x3a)?.try_into().ok()?) as usize;
    (0..phnum.min(64)).find_map(|i| {
        let ph = elf.get(phoff + i * 56..phoff + i * 56 + 56)?;
        let kind = u32::from_le_bytes(ph[0..4].try_into().ok()?);
        let flags = u32::from_le_bytes(ph[4..8].try_into().ok()?);
        let vaddr = u64::from_le_bytes(ph[16..24].try_into().ok()?);
        if kind == 1 && flags == 6 {
            usize::try_from(vaddr).ok()
        } else {
            None
        }
    })
}

/// The libOS must fit in its reserved range and can only map unused addresses.
#[cfg(any(test, feature = "linux-libos"))]
fn check_placement(
    extent: &Range<usize>,
    reserved: &Range<usize>,
    others: &[&Range<usize>],
) -> core::result::Result<(), &'static str> {
    if extent.is_empty() || extent.start < reserved.start || extent.end > reserved.end {
        return Err("outside_reserved_range");
    }
    if others
        .iter()
        .any(|other| !other.is_empty() && other.start < extent.end && extent.start < other.end)
    {
        return Err("overlapping_segment");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_image_fits_only_its_reserved_range_clear_of_the_others() {
        let reserved = 0x3_3000_0000..0x3_3200_0000;
        let image = 0x3_3000_0000..0x3_3005_0000;
        let main = 0x3_1000_0000..0x3_2000_0000;
        let stack = 0x3_ff00_0000..0x3_ffff_0000;
        let neighbor = image.end..image.end + 4096;
        assert_eq!(
            check_placement(&image, &reserved, &[&main, &stack, &neighbor]),
            Ok(())
        );
        assert_eq!(
            check_placement(&image, &reserved, &[&(0x3_3004_0000..0x3_3006_0000)]),
            Err("overlapping_segment")
        );
        for outside in [
            0x3_2fff_f000..0x3_3000_1000,
            0x3_31ff_f000..0x3_3200_1000,
            0x3_3000_0000..0x3_3000_0000,
        ] {
            assert_eq!(
                check_placement(&outside, &reserved, &[]),
                Err("outside_reserved_range")
            );
        }
    }

    #[test]
    fn the_configuration_goes_to_the_first_writable_segment() {
        let mut elf = [0u8; 0x40 + 3 * 56];
        elf[0x20..0x28].copy_from_slice(&0x40u64.to_le_bytes());
        elf[0x38..0x3a].copy_from_slice(&3u16.to_le_bytes());
        let segments = [
            (1u32, 5u32, 0x3_3000_0000u64),
            (1, 6, 0x3_3001_0000),
            (1, 7, 0x3_3002_0000),
        ];
        for (i, (kind, flags, vaddr)) in segments.into_iter().enumerate() {
            let ph = 0x40 + i * 56;
            elf[ph..ph + 4].copy_from_slice(&kind.to_le_bytes());
            elf[ph + 4..ph + 8].copy_from_slice(&flags.to_le_bytes());
            elf[ph + 16..ph + 24].copy_from_slice(&vaddr.to_le_bytes());
        }
        assert_eq!(writable_segment(&elf), Some(0x3_3001_0000));
        assert_eq!(writable_segment(&elf[..0x40]), None);
    }
}
