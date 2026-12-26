//! Bounded native metadata guard and one read-only wait-decision query.
//! This function never retries and does not affect scheduling or readiness.
use crate::sys::Syscall6Args;
use abi::dispatch_wait::{BYTES, MIN_ABI_MINOR, PROC_STATS_MODE_DISPATCH_WAIT_V1};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueryOutcomeV1 {
    InvalidTarget,
    UnsupportedAbi,
    AbiQueryUnavailable { raw_result: i64 },
    Attempted { raw_result: i64, reply: [u8; BYTES] },
}

pub fn query_once(target_pid: u32) -> QueryOutcomeV1 {
    query_with(target_pid, |args| unsafe { crate::sys::raw_syscall6(args) })
}

fn supported_header(raw: isize, bytes: &[u8; 32]) -> Option<bool> {
    supported_feature_header(
        raw,
        bytes,
        MIN_ABI_MINOR,
        abi::version::EXO_ABI_FEATURE_DISPATCH_WAIT_OBSERVATION_V1,
    )
}

pub(crate) fn supported_feature_header(
    raw: isize,
    bytes: &[u8; 32],
    minimum_minor: u16,
    required_feature: u64,
) -> Option<bool> {
    use abi::version::*;
    // SYS_EXO_ABI_QUERY returns status 0 after copying its 32-byte metadata.
    // PROC_STATS mode1 separately returns the copied receipt length (80).
    if raw != 0 {
        return None;
    }
    let h = unsafe {
        core::ptr::read_unaligned(bytes.as_ptr().cast::<abi::bootinfo::ExoAbiHeaderV1>())
    };
    if h.magic != EXO_ABI_MAGIC
        || h.header_len as usize != bytes.len()
        || h.feature_bits_len != 1
        || h.reserved0 != 0
        || h.bootinfo_len != 0
        || h.endian != EXO_ABI_ENDIAN_LE
        || h.ptr_width != EXO_ABI_PTR_WIDTH_64
    {
        return None;
    }
    if !matches!(h.arch_id, EXO_ABI_ARCH_AARCH64 | EXO_ABI_ARCH_X86_64) || h.abi_major == 0 {
        return None;
    }
    let convention = if h.arch_id == EXO_ABI_ARCH_AARCH64 {
        EXO_ABI_CALLCONV_AAPCS64
    } else {
        EXO_ABI_CALLCONV_SYSV64
    };
    if h.callconv != convention {
        return None;
    }
    if h.arch_id != EXO_ABI_ARCH_AARCH64 || h.abi_major != EXO_ABI_MAJOR {
        return Some(false);
    }
    let feature_word = u64::from_le_bytes(bytes[24..32].try_into().ok()?);
    Some(h.abi_minor >= minimum_minor && feature_word & required_feature != 0)
}

fn query_with(target_pid: u32, mut call: impl FnMut(Syscall6Args) -> isize) -> QueryOutcomeV1 {
    if !abi::proc::exact_pid_identity_is_valid_v1(target_pid) {
        return QueryOutcomeV1::InvalidTarget;
    }
    let mut header = [0u8; 32];
    let raw = call(Syscall6Args::new(
        abi::syscall::SYS_EXO_ABI_QUERY,
        header.as_mut_ptr() as usize,
        header.len(),
        0,
        0,
        0,
        0,
    ));
    match supported_header(raw, &header) {
        None => {
            return QueryOutcomeV1::AbiQueryUnavailable {
                raw_result: raw as i64,
            };
        }
        Some(false) => return QueryOutcomeV1::UnsupportedAbi,
        Some(true) => {}
    }
    let mut reply = [0u8; BYTES];
    let raw = call(Syscall6Args::new(
        abi::syscall::SYS_EXO_PROC_STATS,
        reply.as_mut_ptr() as usize,
        target_pid as usize,
        reply.len(),
        PROC_STATS_MODE_DISPATCH_WAIT_V1 as usize,
        0,
        0,
    ));
    QueryOutcomeV1::Attempted {
        raw_result: raw as i64,
        reply,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn header(minor: u16) -> [u8; 32] {
        use abi::version::*;
        let mut b = [0; 32];
        b[0..4].copy_from_slice(&EXO_ABI_MAGIC.to_le_bytes());
        b[4..6].copy_from_slice(&EXO_ABI_MAJOR.to_le_bytes());
        b[6..8].copy_from_slice(&minor.to_le_bytes());
        b[8..10].copy_from_slice(&32u16.to_le_bytes());
        b[10] = EXO_ABI_ARCH_AARCH64;
        b[11] = EXO_ABI_ENDIAN_LE;
        b[12] = EXO_ABI_PTR_WIDTH_64;
        b[13] = EXO_ABI_CALLCONV_AAPCS64;
        b[14..16].copy_from_slice(&1u16.to_le_bytes());
        b[24..32].copy_from_slice(&EXO_ABI_FEATURE_DISPATCH_WAIT_OBSERVATION_V1.to_le_bytes());
        b
    }
    #[test]
    fn unavailable_or_old_metadata_never_enters_target_query() {
        for case in 0..6 {
            let mut n = 0;
            let result = query_with(4103, |args| {
                n += 1;
                assert_eq!(n, 1);
                assert_eq!(args.nr, abi::syscall::SYS_EXO_ABI_QUERY);
                let mut b = header(if case == 0 {
                    MIN_ABI_MINOR - 1
                } else {
                    MIN_ABI_MINOR
                });
                if case == 2 {
                    b[0] ^= 1;
                }
                if case == 4 {
                    b[24..32].fill(0);
                }
                unsafe {
                    core::ptr::copy_nonoverlapping(b.as_ptr(), args.a1 as *mut u8, b.len());
                }
                match case {
                    1 => -abi::errno::EAGAIN,
                    3 => 31,
                    5 => 32,
                    _ => 0,
                }
            });
            assert_eq!(n, 1);
            if case == 0 || case == 4 {
                assert_eq!(result, QueryOutcomeV1::UnsupportedAbi);
            } else {
                assert!(matches!(result, QueryOutcomeV1::AbiQueryUnavailable { .. }));
            }
        }
        assert_eq!(
            query_with(0, |_| panic!("invalid target cannot execute")),
            QueryOutcomeV1::InvalidTarget
        );
    }
    #[test]
    fn exact_target_query_is_one_shot_even_on_error_or_partial_result() {
        // Partial and exact lengths follow the ABI reply size, never a copy of it.
        let full = BYTES as isize;
        for returned in [-abi::errno::EAGAIN, -abi::errno::EINTR, 0, full - 1, full] {
            let mut n = 0;
            let result = query_with(4103, |args| {
                n += 1;
                if n == 1 {
                    let b = header(MIN_ABI_MINOR);
                    unsafe {
                        core::ptr::copy_nonoverlapping(b.as_ptr(), args.a1 as *mut u8, b.len());
                    }
                    return 0;
                }
                assert_eq!(n, 2);
                assert_eq!(args.nr, abi::syscall::SYS_EXO_PROC_STATS);
                assert_eq!(
                    (args.a2, args.a3, args.a4, args.a5, args.a6),
                    (4103, BYTES, PROC_STATS_MODE_DISPATCH_WAIT_V1 as usize, 0, 0)
                );
                returned
            });
            assert_eq!(n, 2);
            assert!(
                matches!(result,QueryOutcomeV1::Attempted {raw_result,..} if raw_result==returned as i64)
            );
        }
    }
}
