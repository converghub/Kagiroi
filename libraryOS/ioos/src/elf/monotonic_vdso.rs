use core::ops::Range;

/// The unpublished image loader has checked both ELF extents and
/// the entire stack. Leave a guard page between the helper and the stack.
pub(super) fn placement(
    stack_start: usize,
    main: &Range<usize>,
    interp: Option<&Range<usize>>,
) -> Option<usize> {
    let end = stack_start.checked_sub(4096)?;
    let start = end.checked_sub(4096)?;
    let page = start..end;
    if start < 4096
        || start % 4096 != 0
        || super::image_extents_overlap(&page, main)
        || interp.is_some_and(|other| super::image_extents_overlap(&page, other))
    {
        return None;
    }
    Some(start)
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
core::arch::global_asm!(include_str!("monotonic_vdso.S"), sigret_offset=const abi::linux_forward::AARCH64_VDSO_SIGRETURN_OFFSET);

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(super) fn image() -> Option<&'static [u8]> {
    use abi::version::{
        EXO_ABI_FEATURE_AARCH64_EL0_PHYSICAL_COUNTER as PHYSICAL,
        EXO_ABI_FEATURE_AARCH64_EL0_VIRTUAL_CLOCK as VIRTUAL,
    };
    let features = kagiroi_rt::aarch64_el0_features();
    if features & (PHYSICAL | VIRTUAL) == 0 {
        return None;
    }
    unsafe extern "C" {
        static __kagiroi_linux_vdso_begin: u8;
        static __kagiroi_linux_vdso_end: u8;
        static __kagiroi_linux_vdso_epoch: u8;
        static __kagiroi_linux_vdso_getpid_value: u8;
        static __kagiroi_linux_vdso_getpid_fast: u8;
    }
    let start = core::ptr::addr_of!(__kagiroi_linux_vdso_begin);
    let size =
        (core::ptr::addr_of!(__kagiroi_linux_vdso_end) as usize).checked_sub(start as usize)?;
    if !(64..=4096).contains(&size) {
        return None;
    }
    // SAFETY: the assembly labels bound one immutable, relocation-free image.
    let bytes = unsafe { core::slice::from_raw_parts(start, size) };
    let offset =
        (core::ptr::addr_of!(__kagiroi_linux_vdso_epoch) as usize).checked_sub(start as usize)?;
    if offset.checked_add(24)? > size {
        return None;
    }
    // Build the immutable template once for every replacement staged by this service.
    let pid_value = (core::ptr::addr_of!(__kagiroi_linux_vdso_getpid_value) as usize)
        .checked_sub(start as usize)?;
    let pid_fast = (core::ptr::addr_of!(__kagiroi_linux_vdso_getpid_fast) as usize)
        .checked_sub(start as usize)?;
    if pid_value.checked_add(8)? > size || pid_fast.checked_add(16)? > size {
        return None;
    }
    static TEMPLATE: spin::Once<[u8; 4096]> = spin::Once::new();
    let template = TEMPLATE.call_once(|| {
        let mut image = [0; 4096];
        image[..size].copy_from_slice(bytes);
        if features & abi::version::EXO_ABI_FEATURE_AARCH64_EL0_TASK_IDENTITY != 0 {
            image[pid_value..pid_value + 8].copy_from_slice(&(pid_fast as u64).to_le_bytes());
        }
        // CNTFRQ_EL0 is the system-wide architectural timer frequency. The
        // feature check above also admits this register to the loader at EL0.
        let frequency: u64;
        unsafe {
            core::arch::asm!("mrs {}, cntfrq_el0", out(reg) frequency, options(nomem, nostack, preserves_flags));
        }
        image[offset + 8..offset + 16].copy_from_slice(&frequency.to_le_bytes());
        image[offset + 16..offset + 24].copy_from_slice(&u64::from(features & VIRTUAL != 0).to_le_bytes());
        if let Ok(base) = kagiroi_rt::sys::syscall6(
            abi::syscall::SYS_EXO_BOOT_WALLCLOCK_BASE_V1,
            0,
            0,
            0,
            0,
            0,
            0,
        ) {
            if base <= u32::MAX as usize {
                image[offset..offset + 8].copy_from_slice(&(base as u64).to_le_bytes());
            }
        }
        image
    });
    Some(&template[..size])
}

#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
pub(super) fn image() -> Option<&'static [u8]> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_guard_and_omits_helper_on_overlap_or_underflow() {
        assert_eq!(
            placement(0x9000, &(0x1000..0x7000), Some(&(0x8000..0x9000))),
            Some(0x7000)
        );
        assert_eq!(placement(0x9000, &(0x6000..0x7001), None), None);
        assert_eq!(
            placement(0x9000, &(0x1000..0x3000), Some(&(0x7fff..0x8000))),
            None
        );
        assert_eq!(placement(4096, &(0..0), None), None);
    }
}
