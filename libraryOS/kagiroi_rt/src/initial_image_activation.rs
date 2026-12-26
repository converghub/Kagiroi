//! One metadata guard, one capability-bound activation. Only a refusal that
//! came before any claim, because another core held a lock, is asked again;
//! every other answer is final.
use crate::sys::Syscall6Args;
use abi::initial_image_activation::{self as a, ReceiptV1, RequestV1};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutcomeV1 {
    InvalidRequest,
    UnsupportedAbi,
    MetadataUnavailable {
        raw_result: i64,
    },
    Attempted {
        raw_result: i64,
        receipt: Option<ReceiptV1>,
    },
}
pub fn activate_once(request: &RequestV1) -> OutcomeV1 {
    activate_with(request, |args| unsafe { crate::sys::raw_syscall6(args) })
}
fn activate_with(request: &RequestV1, mut call: impl FnMut(Syscall6Args) -> isize) -> OutcomeV1 {
    if !request.valid() {
        return OutcomeV1::InvalidRequest;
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
    match crate::dispatch_wait::supported_feature_header(
        raw,
        &header,
        a::MIN_ABI_MINOR,
        abi::version::EXO_ABI_FEATURE_INITIAL_IMAGE_ACTIVATION_V1,
    ) {
        None => {
            return OutcomeV1::MetadataUnavailable {
                raw_result: raw as i64,
            };
        }
        Some(false) => return OutcomeV1::UnsupportedAbi,
        Some(true) => {}
    }
    let mut tries = crate::ask_again::Tries::default();
    loop {
        let mut reply = [0u8; a::RECEIPT_BYTES];
        let raw = call(Syscall6Args::new(
            abi::syscall::SYS_EXO_INITIAL_IMAGE_ACTIVATE_V1,
            request as *const _ as usize,
            a::REQUEST_BYTES,
            reply.as_mut_ptr() as usize,
            reply.len(),
            0,
            0,
        ));
        let receipt = if raw == a::RECEIPT_BYTES as isize {
            let candidate =
                unsafe { core::ptr::read_unaligned(reply.as_ptr().cast::<ReceiptV1>()) };
            candidate.matches_request(request).then_some(candidate)
        } else {
            None
        };
        // Status 2 is a refusal before the claim: nothing was changed.
        let held = receipt.is_some_and(|receipt| {
            receipt.status == 2 && receipt.error == -abi::errno::EBUSY as i32
        });
        if !held || !tries.again() {
            return OutcomeV1::Attempted {
                raw_result: raw as i64,
                receipt,
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request() -> RequestV1 {
        RequestV1 {
            version: 1,
            bytes: a::REQUEST_BYTES as u16,
            reserved0: 0,
            root: abi::capability::CapToken {
                res_id: abi::capability::ResId::make(abi::proc::ENV_ROOT_RESOURCE_TYPE, 4103).0,
                rights: abi::capability::Rights::S.bits(),
                mac: 1,
            },
            target_pid: 4103,
            reserved1: 0,
            transaction_generation: 2,
            mirror_generation: 3,
            target_root: 0x1000,
            address_space_incarnation: 4,
            address_revision: 5,
        }
    }
    fn header(feature: bool) -> [u8; 32] {
        use abi::version::*;
        let mut b = [0; 32];
        b[..4].copy_from_slice(&EXO_ABI_MAGIC.to_le_bytes());
        b[4..6].copy_from_slice(&EXO_ABI_MAJOR.to_le_bytes());
        b[6..8].copy_from_slice(&a::MIN_ABI_MINOR.to_le_bytes());
        b[8..10].copy_from_slice(&32u16.to_le_bytes());
        b[10] = EXO_ABI_ARCH_AARCH64;
        b[11] = EXO_ABI_ENDIAN_LE;
        b[12] = EXO_ABI_PTR_WIDTH_64;
        b[13] = EXO_ABI_CALLCONV_AAPCS64;
        b[14..16].copy_from_slice(&1u16.to_le_bytes());
        if feature {
            b[24..32].copy_from_slice(&EXO_ABI_FEATURE_INITIAL_IMAGE_ACTIVATION_V1.to_le_bytes());
        }
        b
    }
    #[test]
    fn metadata_refusal_never_invokes_activation() {
        for raw in [0, 31, 32, -abi::errno::EAGAIN] {
            let mut calls = 0;
            let result = activate_with(&request(), |args| {
                calls += 1;
                assert_eq!(calls, 1);
                assert_eq!(args.nr, abi::syscall::SYS_EXO_ABI_QUERY);
                let b = header(false);
                unsafe {
                    core::ptr::copy_nonoverlapping(b.as_ptr(), args.a1 as *mut u8, b.len());
                }
                raw
            });
            assert_eq!(calls, 1);
            assert!(!matches!(result, OutcomeV1::Attempted { .. }));
        }
    }
    #[test]
    fn effect_error_or_postpublication_copyout_error_is_never_retried() {
        for returned in [-abi::errno::EFAULT, -abi::errno::EINTR, 0, 79, 80] {
            let mut calls = 0;
            let result = activate_with(&request(), |args| {
                calls += 1;
                if calls == 1 {
                    let b = header(true);
                    unsafe {
                        core::ptr::copy_nonoverlapping(b.as_ptr(), args.a1 as *mut u8, b.len());
                    }
                    return 0;
                }
                assert_eq!(calls, 2);
                assert_eq!(args.nr, abi::syscall::SYS_EXO_INITIAL_IMAGE_ACTIVATE_V1);
                assert_eq!((args.a2, args.a4, args.a5, args.a6), (72, 80, 0, 0));
                returned
            });
            assert_eq!(calls, 2);
            assert!(
                matches!(result, OutcomeV1::Attempted { raw_result, receipt: None }
                if raw_result == returned as i64)
            );
        }
    }
    #[test]
    fn metadata_status_zero_then_receipt_length_eighty_preserves_real_publication() {
        let r = request();
        let expected = ReceiptV1 {
            version: 1,
            bytes: a::RECEIPT_BYTES as u16,
            status: 1,
            target_pid: r.target_pid,
            error: 0,
            transaction_generation: r.transaction_generation,
            mirror_generation: r.mirror_generation,
            core: 0,
            queue_depth: 1,
            target_root: r.target_root,
            address_space_incarnation: r.address_space_incarnation,
            address_revision: r.address_revision,
            resource_incarnation: 19,
            reserved0: 0,
        };
        let mut calls = 0;
        let observed = activate_with(&r, |args| {
            calls += 1;
            if calls == 1 {
                let b = header(true);
                unsafe {
                    core::ptr::copy_nonoverlapping(b.as_ptr(), args.a1 as *mut u8, b.len());
                }
                return 0; // metadata copy32, success status0
            }
            assert_eq!(calls, 2);
            assert_eq!(args.nr, abi::syscall::SYS_EXO_INITIAL_IMAGE_ACTIVATE_V1);
            unsafe {
                core::ptr::write_unaligned(args.a3 as *mut ReceiptV1, expected);
            }
            a::RECEIPT_BYTES as isize // activation success length80
        });
        assert_eq!(calls, 2);
        assert_eq!(
            observed,
            OutcomeV1::Attempted {
                raw_result: a::RECEIPT_BYTES as i64,
                receipt: Some(expected),
            }
        );
    }

    /// Answers the calls after the metadata with the receipts of `answers`
    /// in turn, the last one for ever, and says how many were asked for.
    fn answered(answers: &[(u32, i32)]) -> (OutcomeV1, usize) {
        let r = request();
        let mut calls = 0;
        let outcome = activate_with(&r, |args| {
            calls += 1;
            if calls == 1 {
                let b = header(true);
                unsafe {
                    core::ptr::copy_nonoverlapping(b.as_ptr(), args.a1 as *mut u8, b.len());
                }
                return 0;
            }
            let (status, error) = answers[(calls - 2).min(answers.len() - 1)];
            let published = status == 1;
            let of = |value| if published { value } else { 0 };
            let receipt = ReceiptV1 {
                version: 1,
                bytes: a::RECEIPT_BYTES as u16,
                status,
                target_pid: r.target_pid,
                error,
                transaction_generation: r.transaction_generation,
                mirror_generation: r.mirror_generation,
                core: 0,
                queue_depth: u32::from(published),
                target_root: of(r.target_root),
                address_space_incarnation: of(r.address_space_incarnation),
                address_revision: of(r.address_revision),
                resource_incarnation: of(19),
                reserved0: 0,
            };
            unsafe {
                core::ptr::write_unaligned(args.a3 as *mut ReceiptV1, receipt);
            }
            a::RECEIPT_BYTES as isize
        });
        (outcome, calls - 1)
    }
    fn status(outcome: OutcomeV1) -> Option<(u32, i32)> {
        match outcome {
            OutcomeV1::Attempted { receipt, .. } => receipt.map(|r| (r.status, r.error)),
            _ => None,
        }
    }
    #[test]
    fn a_held_lock_before_the_claim_is_asked_again_until_the_start_is_published() {
        let busy = -abi::errno::EBUSY as i32;
        let (outcome, asked) = answered(&[(2, busy), (2, busy), (1, 0)]);
        assert_eq!((status(outcome), asked), (Some((1, 0)), 3));
        // It ends, and says what it was refused for.
        let (outcome, asked) = answered(&[(2, busy)]);
        assert_eq!(status(outcome), Some((2, busy)));
        assert_eq!(asked, crate::ask_again::TRIES as usize + 1);
    }
    #[test]
    fn a_claimed_start_and_every_other_refusal_are_final() {
        let busy = -abi::errno::EBUSY as i32;
        let denied = -abi::errno::EPERM as i32;
        for refused in [(3, busy), (3, denied), (2, denied)] {
            let (outcome, asked) = answered(&[refused, (1, 0)]);
            assert_eq!((status(outcome), asked), (Some(refused), 1));
        }
    }
}
