//! Native call scope V1 (experimental).
//!
//! A scope is the set of native-call classes one execution may still enter.
//! The class of each native number states what its handler authorizes against:
//! nothing outside the caller (`SELF`), a capability in the caller's own table
//! (`CAP`), process creation or control of a created image (`CREATE`), a fixed
//! service identity (`SERVICE`), or nothing at all while reaching other
//! executions or global state (`AMBIENT`). Unknown numbers are `AMBIENT`.
//!
//! The scope conveys no authority by itself. It only removes classes; every
//! admitted handler still performs its own capability or identity check.
//! An execution without a scope keeps the rules it had before this ABI.

/// Handler acts only on the caller's own PID, address space or WaitSet.
pub const NATIVE_CLASS_SELF_V1: u8 = 1 << 0;
/// Handler requires and acts only through a capability in the caller's table.
pub const NATIVE_CLASS_CAP_V1: u8 = 1 << 1;
/// Handler creates an execution or controls a created image.
pub const NATIVE_CLASS_CREATE_V1: u8 = 1 << 2;
/// Handler admits only a fixed service identity or bound server.
pub const NATIVE_CLASS_SERVICE_V1: u8 = 1 << 3;
/// Handler reaches other executions, devices or global state without a capability.
pub const NATIVE_CLASS_AMBIENT_V1: u8 = 1 << 4;
pub const NATIVE_CLASS_ALL_V1: u8 = NATIVE_CLASS_SELF_V1
    | NATIVE_CLASS_CAP_V1
    | NATIVE_CLASS_CREATE_V1
    | NATIVE_CLASS_SERVICE_V1
    | NATIVE_CLASS_AMBIENT_V1;

/// The scope a confined process keeps for a same-address-space libOS.
pub const NATIVE_SCOPE_CONFINED_LIBOS_V1: u8 = NATIVE_CLASS_SELF_V1 | NATIVE_CLASS_CAP_V1;

/// x0 operation for `SYS_EXO_NATIVE_SCOPE_V1`.
/// Narrow the caller's scope to `current & x1` (`x1` when none is set).
/// Returns the resulting scope. There is no operation that widens a scope.
pub const NATIVE_SCOPE_OP_NARROW_SELF_V1: u64 = 1;
/// Return `NATIVE_SCOPE_SET_V1 | scope`, or zero when no scope is set.
pub const NATIVE_SCOPE_OP_QUERY_SELF_V1: u64 = 2;
/// Set the scope of an image the caller is still creating: x1 = that image's
/// `ENV_ROOT` capability (M), x2 = classes. The result is the classes also in
/// the caller's own scope, narrowed with any scope the image already has.
pub const NATIVE_SCOPE_OP_SET_CREATED_V1: u64 = 3;
/// Marks a returned scope as present (a present scope may hold no class).
pub const NATIVE_SCOPE_SET_V1: u16 = 0x100;

/// Native numbers start here; lower numbers are a personality's ABI.
pub const NATIVE_SCOPE_FIRST_NATIVE_V1: usize = 500;

/// Class of one native number. Numbers whose class depends on an argument
/// take the class of their widest reach.
pub const fn native_class_v1(nr: usize) -> u8 {
    match nr {
        // Own PID, own address space or own WaitSet only.
        505 | 519 | 556 | 562 | 572 | 583 | 591 | 592 | 636 | 661 | 664 | 665 | 667 | 668 | 669
        | 670 | 672 | 673 | 674 | 675 | 676 => NATIVE_CLASS_SELF_V1,
        // Exact capability in the caller's own table.
        501 | 503 | 504 | 514 | 520 | 538 | 573 | 578 | 582 | 586 | 588 | 589 | 609 | 610 | 641
        | 643 | 644 | 648 | 649 => NATIVE_CLASS_CAP_V1,
        // Creation and control of a created image or environment.
        509 | 513 | 603 | 606 | 608 | 617 | 618 | 620 | 621 | 624 | 626 | 629 | 630 | 631 | 632
        | 650 | 651 | 663 => NATIVE_CLASS_CREATE_V1,
        // Fixed service identity or a bound server endpoint.
        512
        | 551
        | 595..=598
        | 600..=602
        | 611..=616
        | 619
        | 622
        | 623
        | 627
        | 628
        | 637..=640
        | 642
        | 645..=647
        | 652
        | 654
        | 655
        | 657..=660
        | 662
        | 666
        | 678 => NATIVE_CLASS_SERVICE_V1,
        // Everything else, including reserved and unassigned numbers.
        _ => NATIVE_CLASS_AMBIENT_V1,
    }
}

/// Whether `scope` admits native number `nr`. Personality numbers below 500
/// are outside this check.
pub const fn native_scope_admits_v1(scope: u8, nr: usize) -> bool {
    nr < NATIVE_SCOPE_FIRST_NATIVE_V1 || scope & native_class_v1(nr) != 0
}

/// Whether `scope` admits native number `nr` for an execution whose Linux
/// credentials deny native calls (a confined identity, or one with a Linux
/// syscall filter). A scope is not an exception to those credentials: it can
/// only re-admit classes that act on the caller itself or through a
/// capability in the caller's own table (`NATIVE_SCOPE_CONFINED_LIBOS_V1`),
/// whatever its creator granted.
pub const fn native_scope_admits_confined_v1(scope: u8, nr: usize) -> bool {
    native_scope_admits_v1(scope & NATIVE_SCOPE_CONFINED_LIBOS_V1, nr)
}

/// The caller's own image composition is a self operation. Boot exports,
/// service archive mappings and received service objects need service scope.
pub const fn native_class_of_call_v1(nr: usize, args: &[u64; 6]) -> u8 {
    if nr == crate::syscall::SYS_EXO_CHANNEL_V1 && crate::channel::service_operation_v1(args[0]) {
        return NATIVE_CLASS_SERVICE_V1;
    }
    if nr == crate::syscall::SYS_EXO_BOOT_VIEW_V1
        && matches!(
            args[0],
            crate::boot_view::OP_ARCHIVE_MAP_MEMBER_V3 | crate::boot_view::OP_OPEN_EXPORT_V1
        )
    {
        return NATIVE_CLASS_SERVICE_V1;
    }
    if nr == crate::syscall::SYS_EXO_IMAGE_REPLACEMENT_V1
        && crate::image_replacement::own_arguments_v1(args)
    {
        return NATIVE_CLASS_SELF_V1;
    }
    native_class_v1(nr)
}

/// `native_scope_admits_v1` for one call with its registers.
pub const fn native_scope_admits_call_v1(scope: u8, nr: usize, args: &[u64; 6]) -> bool {
    nr < NATIVE_SCOPE_FIRST_NATIVE_V1 || scope & native_class_of_call_v1(nr, args) != 0
}

/// `native_scope_admits_confined_v1` for one call with its registers.
pub const fn native_scope_admits_confined_call_v1(scope: u8, nr: usize, args: &[u64; 6]) -> bool {
    native_scope_admits_call_v1(scope & NATIVE_SCOPE_CONFINED_LIBOS_V1, nr, args)
}

/// Result of narrowing `current` (or no scope) by `requested`.
/// Unknown class bits in `requested` are rejected.
pub const fn native_scope_narrow_v1(current: Option<u8>, requested: u64) -> Result<u8, isize> {
    if requested & !(NATIVE_CLASS_ALL_V1 as u64) != 0 {
        return Err(crate::errno::EINVAL);
    }
    let requested = requested as u8;
    Ok(match current {
        Some(current) => current & requested,
        None => requested,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_archive_custodian_form_is_a_service_operation() {
        let nr = crate::syscall::SYS_EXO_BOOT_VIEW_V1;
        let mut args = [0; 6];
        args[0] = crate::boot_view::OP_ARCHIVE_MAP_MEMBER_V3;
        assert_eq!(native_class_of_call_v1(nr, &args), NATIVE_CLASS_SERVICE_V1);
        assert!(!native_scope_admits_confined_call_v1(
            NATIVE_CLASS_ALL_V1,
            nr,
            &args
        ));
        args[0] = crate::boot_view::OP_OPEN_EXPORT_V1;
        assert_eq!(native_class_of_call_v1(nr, &args), NATIVE_CLASS_SERVICE_V1);
        assert!(!native_scope_admits_confined_call_v1(
            NATIVE_CLASS_ALL_V1,
            nr,
            &args
        ));
        args[0] = crate::boot_view::OP_MAP_V1;
        assert_eq!(native_class_of_call_v1(nr, &args), NATIVE_CLASS_SELF_V1);
    }

    #[test]
    fn confined_libos_scope_admits_waiting_signal_and_own_mapping_only() {
        let scope = NATIVE_SCOPE_CONFINED_LIBOS_V1;
        for nr in [
            crate::syscall::SYS_EXO_WAITSET_WAIT,
            crate::syscall::SYS_EXO_EVENT_CREATE,
            crate::syscall::SYS_EXO_EVENT_SIGNAL,
            crate::syscall::SYS_EXO_PT_COMMIT,
            crate::syscall::SYS_EXO_ALLOC_UNMAPPED_RAM_V1,
            crate::syscall::SYS_EXO_RANDOM_BYTES_V1,
            crate::syscall::SYS_EXO_NATIVE_SCOPE_V1,
            crate::syscall::SYS_EXO_COMPAT_CONNECTION_SELF_V1,
            crate::syscall::SYS_EXO_POLL_ARM_V1,
            crate::syscall::SYS_EXO_BOOT_VIEW_V1,
            crate::syscall::SYS_EXO_SIGNAL_V1,
            crate::syscall::SYS_EXO_CHILD_EXIT_V1,
            crate::syscall::SYS_EXO_PROC_SELF_V1,
            crate::syscall::SYS_EXO_SELF_RESOURCE_FACTS_V1,
            crate::syscall::SYS_EXO_FIDO_DEVICE_V1,
        ] {
            assert!(native_scope_admits_v1(scope, nr), "{nr}");
        }
        for nr in [
            crate::syscall::SYS_EXO_KILL,
            crate::syscall::SYS_EXO_LINUX_STDIN_FEED,
            crate::syscall::SYS_EXO_ROOTFS_READ_AT,
            crate::syscall::SYS_EXO_SCHED_CONFIG_SET,
            crate::syscall::SYS_EXO_WAIT,
            crate::syscall::SYS_EXO_CREATE_ENV_V3,
            crate::syscall::SYS_EXO_LINUX_FWD_BIND,
            crate::syscall::SYS_EXO_LINUX_WORKSPACE_CHANNEL_V1,
            crate::syscall::SYS_EXO_WAITSET_CTL,
            crate::syscall::SYS_EXO_COMPAT_CONNECTION_SERVICE_V1,
            crate::syscall::MAX_SYSCALL_NR + 1,
        ] {
            assert!(!native_scope_admits_v1(scope, nr), "{nr}");
        }
        assert!(native_scope_admits_v1(0, 63));
        assert!(!native_scope_admits_v1(
            0,
            crate::syscall::SYS_EXO_WAITSET_WAIT
        ));
    }

    #[test]
    fn every_native_number_has_exactly_one_class() {
        for nr in NATIVE_SCOPE_FIRST_NATIVE_V1..=crate::syscall::MAX_SYSCALL_NR + 8 {
            let class = native_class_v1(nr);
            assert_eq!(class.count_ones(), 1, "{nr}");
            assert_eq!(class & !NATIVE_CLASS_ALL_V1, 0, "{nr}");
        }
    }

    #[test]
    fn a_confined_identity_keeps_only_self_and_capability_classes_whatever_it_was_granted() {
        use crate::syscall::*;
        // Granted everything: still only its own and capability-checked calls.
        for nr in [
            SYS_EXO_SVC_REDIRECT_V1,
            SYS_EXO_WAITSET_WAIT,
            SYS_EXO_EVENT_SIGNAL,
        ] {
            assert!(
                native_scope_admits_confined_v1(NATIVE_CLASS_ALL_V1, nr),
                "{nr}"
            );
        }
        for nr in [
            SYS_EXO_CREATE_ENV_V3,
            SYS_EXO_LINUX_FWD_BIND,
            SYS_EXO_KILL,
            SYS_EXO_COMPAT_CONNECTION_SERVICE_V1,
            999,
        ] {
            assert!(
                !native_scope_admits_confined_v1(NATIVE_CLASS_ALL_V1, nr),
                "{nr}"
            );
        }
        // Granted less: never more than the grant.
        assert!(native_scope_admits_confined_v1(
            NATIVE_CLASS_SELF_V1,
            SYS_EXO_SVC_REDIRECT_V1
        ));
        // The client side of a compatibility connection is the caller's own;
        // the server side admits only the bound server.
        assert!(native_scope_admits_confined_v1(
            NATIVE_CLASS_SELF_V1,
            SYS_EXO_COMPAT_CONNECTION_SELF_V1
        ));
        assert_eq!(
            native_class_v1(SYS_EXO_COMPAT_CONNECTION_SERVICE_V1),
            NATIVE_CLASS_SERVICE_V1
        );
        // Poll arming enrolls the calling thread on its own descriptors
        // (stage 4b); the boot index maps into and opens for the caller only
        // (stage 5c-2a).
        assert_eq!(native_class_v1(SYS_EXO_POLL_ARM_V1), NATIVE_CLASS_SELF_V1);
        assert_eq!(native_class_v1(SYS_EXO_BOOT_VIEW_V1), NATIVE_CLASS_SELF_V1);
        assert_eq!(native_class_v1(671), NATIVE_CLASS_AMBIENT_V1);
        // The signal upcall acts on the calling thread only (stage B2-1).
        assert_eq!(native_class_v1(SYS_EXO_SIGNAL_V1), NATIVE_CLASS_SELF_V1);
        // Own-process facts and own read-only descriptors (stage 5d-1); the
        // number reserved for stage B5-1 stays ambient until assigned (672 is
        // stage B5-2's child exit records, below).
        assert_eq!(native_class_v1(SYS_EXO_PROC_SELF_V1), NATIVE_CLASS_SELF_V1);
        assert_eq!(native_class_v1(671), NATIVE_CLASS_AMBIENT_V1);
        // The FIDO device's changes, on the caller's own descriptor and grant
        // (stage B7-4).
        assert_eq!(
            native_class_v1(SYS_EXO_FIDO_DEVICE_V1),
            NATIVE_CLASS_SELF_V1
        );
        assert!(native_scope_admits_confined_v1(
            NATIVE_CLASS_SELF_V1,
            SYS_EXO_SIGNAL_V1
        ));
        assert!(!native_scope_admits_confined_v1(
            NATIVE_CLASS_SELF_V1,
            SYS_EXO_EVENT_SIGNAL
        ));
        assert!(!native_scope_admits_confined_v1(0, SYS_EXO_SVC_REDIRECT_V1));
        // Child exit records of the caller's own thread group (stage B5-2).
        assert_eq!(native_class_v1(SYS_EXO_CHILD_EXIT_V1), NATIVE_CLASS_SELF_V1);
        assert!(native_scope_admits_confined_v1(
            NATIVE_CLASS_SELF_V1,
            SYS_EXO_CHILD_EXIT_V1
        ));
        // Personality numbers are outside the check.
        assert!(native_scope_admits_confined_v1(0, 63));
    }

    #[test]
    fn only_the_own_form_of_652_is_an_own_process_call() {
        use crate::image_replacement::*;
        use crate::syscall::SYS_EXO_IMAGE_REPLACEMENT_V1 as NR;
        let own = [
            [OP_BEGIN_V1, 0, 0, 0, 0, 0],
            [OP_BEGIN_V1, 0, BEGIN_SERVER_BUILT_V1, 0, 0, 0],
            [
                OP_APPLY_IMAGE_BATCH_V1,
                0,
                0x1000,
                IMAGE_BATCH_PREFIX_BYTES_V1 as u64,
                0,
                0,
            ],
            [OP_FINISH_IMAGE_V1, 0, 0x40_1000, 0x7fff_fff0, 0, 0],
            [OP_ABORT_V1, 0, 0, 0, 0, 0],
        ];
        for args in own {
            assert_eq!(native_class_of_call_v1(NR, &args), NATIVE_CLASS_SELF_V1);
            assert!(native_scope_admits_call_v1(NATIVE_CLASS_SELF_V1, NR, &args));
            assert!(native_scope_admits_confined_call_v1(
                NATIVE_CLASS_SELF_V1,
                NR,
                &args
            ));
            assert!(!native_scope_admits_call_v1(0, NR, &args));
        }
        // The server form (x5 = the owner), the broker form (x1 = a
        // delivery), the server's own operations and a malformed own call
        // stay service calls: a SELF scope never reaches them.
        let pid = 0x1041;
        for args in [
            [
                OP_APPLY_IMAGE_BATCH_V1,
                0,
                0x1000,
                IMAGE_BATCH_PREFIX_BYTES_V1 as u64,
                0,
                pid,
            ],
            [OP_FINISH_IMAGE_V1, 0, 0x40_1000, 0x7fff_fff0, 0, pid],
            [OP_APPLY_IMAGE_BATCH_V1, 0x2000, 0x1000, 64, 0, 0],
            [1, 0, 0, 0, 0, 0],      // retired queued receive
            [2, 0x2000, 0, 0, 0, 0], // retired input snapshot
            [OP_COMMIT_V1, 0x2000, 0, 0, 0, 0],
            [
                OP_ENDORSE_IMAGE_V3,
                pid,
                0x1000,
                IMAGE_ENDORSEMENT_DIGEST_BYTES_V3 as u64,
                7,
                ROLE_NETWORK_SERVICE_V1,
            ],
            [
                OP_TAKE_SWAPPED_V2,
                0,
                0x1000,
                IMAGE_SWAPPED_RECORD_BYTES_V2 as u64,
                0,
                0,
            ],
            [OP_BEGIN_V1, 0, 2, 0, 0, 0],
            [OP_ABORT_V1, 0, 0, 0, 1, 0],
        ] {
            assert_eq!(
                native_class_of_call_v1(NR, &args),
                NATIVE_CLASS_SERVICE_V1,
                "{args:?}"
            );
            assert!(!native_scope_admits_confined_call_v1(
                NATIVE_CLASS_ALL_V1,
                NR,
                &args
            ));
        }
        // Every other number keeps its one class whatever its registers.
        for nr in [
            crate::syscall::SYS_EXO_WAITSET_WAIT,
            crate::syscall::SYS_EXO_KILL,
            653,
        ] {
            assert_eq!(native_class_of_call_v1(nr, &own[0]), native_class_v1(nr));
        }
    }

    #[test]
    fn narrowing_never_widens_and_rejects_unknown_classes() {
        assert_eq!(native_scope_narrow_v1(None, 3), Ok(3));
        assert_eq!(native_scope_narrow_v1(Some(1), 3), Ok(1));
        assert_eq!(native_scope_narrow_v1(Some(3), 0x1f), Ok(3));
        assert_eq!(native_scope_narrow_v1(Some(3), 0), Ok(0));
        assert_eq!(
            native_scope_narrow_v1(Some(3), 0x20),
            Err(crate::errno::EINVAL)
        );
    }
}
