//! Copy a bounded zero-terminated value without crossing the next page.
use alloc::vec::Vec;

pub(crate) fn read_cstr_with(
    read: &mut impl FnMut(u64, &mut [u8]) -> Result<(), ()>,
    va: u64,
    max_len: usize,
) -> Option<Vec<u8>> {
    read_cstr_prefix_with(va, max_len, |src, buf, _| read(src, buf)).map(|(bytes, _)| bytes)
}

/// The initial image keeps a bounded unterminated prefix. A syscall path
/// requires the terminator. Both use the caller's existing access adapter.
pub(crate) fn read_cstr_prefix_with(
    va: u64,
    max_len: usize,
    mut read: impl FnMut(u64, &mut [u8], bool) -> Result<(), ()>,
) -> Option<(Vec<u8>, bool)> {
    if va == 0 || max_len == 0 {
        return None;
    }
    let mut out = Vec::new();
    let mut offset = 0;
    let mut chunk = [0; 128];
    while offset < max_len {
        let src = va.checked_add(offset as u64)?;
        // Avoid probing the next page when the terminator fits in this one.
        let page_left = 4096 - (src as usize & 4095);
        let take = chunk.len().min(max_len - offset).min(page_left);
        let dst = &mut chunk[..take];
        if read(src, dst, false).is_ok() {
            if let Some(nul) = dst.iter().position(|b| *b == 0) {
                out.extend_from_slice(&dst[..nul]);
                return Some((out, true));
            }
            out.extend_from_slice(dst);
        } else {
            // A reader can still reject a range inside a page. Only a failed
            // individual byte is definitive for the caller's diagnostics.
            for i in 0..take {
                let mut byte = [0];
                read(src.checked_add(i as u64)?, &mut byte, true).ok()?;
                if byte[0] == 0 {
                    return Some((out, true));
                }
                out.push(byte[0]);
            }
        }
        offset += take;
    }
    Some((out, false))
}

/// Capture a complete diagnostic string before the caller acquires any
/// task, descriptor or namespace guards. A speculative block that failed
/// is not the terminal error if the single-byte retry can read the name.
#[cfg(all(kagiroi_linux_personality_active, not(test), target_arch = "aarch64"))]
pub(crate) fn read_user_cstr(ptr: u64, max_len: usize) -> Result<alloc::string::String, isize> {
    use crate::arch::aarch64::usermode::copy::copy_bytes_from_user_quiescent_diagnostic;
    let (bytes, terminated) = read_cstr_prefix_with(ptr, max_len, |src, out, final_byte| {
        copy_bytes_from_user_quiescent_diagnostic(src, out).map_err(|error| {
            if final_byte {
                error.record_external_efault(abi::execution_rejection::Site::PathCopyIn);
            }
        })
    })
    .ok_or(-abi::errno::EFAULT)?;
    if !terminated {
        return Err(-abi::errno::EINVAL);
    }
    alloc::string::String::from_utf8(bytes).map_err(|_| -abi::errno::EINVAL)
}
