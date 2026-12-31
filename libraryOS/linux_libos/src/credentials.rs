//! Credential changes and the native call scope (`image/mod.rs`): the rules,
//! tested on the host.
//!
//! Changed Linux credentials make the Kernel deny native calls outside a
//! scope (`credential_scope::deny_native`, `native_scope_admits_confined_v1`),
//! including the redirect's own return (665). setresuid and setresgid are the
//! only calls that change them (`credential_scope::change`; the other set*id
//! numbers have no Kernel handler, and a user namespace or capset changes no
//! ID). Before either, the libOS narrows the calling thread's scope to the
//! own-process class, as before a Linux syscall filter.

use abi::native_scope::{NATIVE_CLASS_SELF_V1, NATIVE_SCOPE_SET_V1};

pub use abi::linux_credentials::{NR_SETRESGID, NR_SETRESUID};

pub const NR_SETGID: u64 = 144;
pub const NR_SETUID: u64 = 146;

/// A child launching a helper can explicitly request its own IDs. Accept
/// only a provable no-op in the original credential domain. A restricted
/// view can map distinct IDs to the same visible value, so refuse it too.
pub fn unchanged_id(nr: u64, requested: u32, facts: abi::proc_self::CredentialsRecordV1) -> i64 {
    let current = match nr {
        NR_SETGID => facts.gid,
        NR_SETUID => facts.uid,
        _ => return -(abi::errno::ENOSYS as i64),
    };
    if requested == u32::MAX {
        return -(abi::errno::EINVAL as i64);
    }
    if facts.flags != 0 || current != [requested; 3] {
        return -(abi::errno::EPERM as i64);
    }
    0
}

/// The two arguments of setregid / setreuid are 32-bit IDs. Each -1
/// requests retention. Even a request for one's current effective ID can
/// change a saved ID. Require one unrestricted, uniform triple before
/// acknowledging anything, including two retention requests.
pub fn unchanged_pair(
    nr: u64,
    real: u32,
    effective: u32,
    facts: abi::proc_self::CredentialsRecordV1,
) -> i64 {
    let (single, own) = match nr {
        143 => (NR_SETGID, facts.gid[0]),
        145 => (NR_SETUID, facts.uid[0]),
        _ => return -(abi::errno::ENOSYS as i64),
    };
    if (real != u32::MAX && real != own) || (effective != u32::MAX && effective != own) {
        return -(abi::errno::EPERM as i64);
    }
    unchanged_id(single, own, facts)
}

/// Whether the call may change the caller's credentials.
pub const fn changes_credentials(nr: u64) -> bool {
    nr == NR_SETRESUID || nr == NR_SETRESGID
}

/// Whether a scope query's result (`NATIVE_SCOPE_OP_QUERY_SELF_V1`) still
/// needs narrowing: no scope (0) or a scope with a class outside SELF. A
/// failed query narrows too; narrowing never widens.
pub const fn needs_narrowing(query: i64) -> bool {
    if query < 0 {
        return true;
    }
    let query = query as u64;
    query & NATIVE_SCOPE_SET_V1 as u64 == 0 || query & 0xff & !(NATIVE_CLASS_SELF_V1 as u64) != 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::native_scope::{NATIVE_CLASS_ALL_V1, NATIVE_CLASS_CAP_V1};

    #[test]
    fn single_id_requests_can_only_confirm_the_complete_existing_identity() {
        let facts = abi::proc_self::CredentialsRecordV1 {
            uid: [1000; 3],
            gid: [1001; 3],
            flags: 0,
        };
        let denied = -(abi::errno::EPERM as i64);
        for (nr, value) in [(144, 1001), (146, 1000)] {
            assert!(!changes_credentials(nr));
            assert_eq!(unchanged_id(nr, value, facts), 0);
            assert_eq!(unchanged_id(nr, 0, facts), denied);
            assert_eq!(
                unchanged_id(nr, u32::MAX, facts),
                -(abi::errno::EINVAL as i64)
            );
            let mut restricted = facts;
            restricted.flags = abi::proc_self::CREDENTIALS_RESTRICTED_V1;
            assert_eq!(unchanged_id(nr, value, restricted), denied);
            for slot in 0..3 {
                let mut mixed = facts;
                mixed.uid[slot] = 0;
                mixed.gid[slot] = 0;
                assert_eq!(unchanged_id(nr, value, mixed), denied);
            }
        }
        assert_eq!(unchanged_id(147, 1000, facts), -(abi::errno::ENOSYS as i64));
    }

    #[test]
    fn pair_retention_never_changes_a_saved_or_projected_id() {
        let facts = abi::proc_self::CredentialsRecordV1 {
            uid: [700; 3],
            gid: [800; 3],
            flags: 0,
        };
        let denied = -(abi::errno::EPERM as i64);
        for (nr, own) in [(143, 800), (145, 700)] {
            for real in [0, 700, 800, u32::MAX] {
                for effective in [0, 700, 800, u32::MAX] {
                    let exact = [real, effective].iter().all(|&v| v == own || v == u32::MAX);
                    assert_eq!(
                        unchanged_pair(nr, real, effective, facts),
                        if exact { 0 } else { denied }
                    );
                    let mut changed = facts;
                    changed.flags = 1;
                    assert_eq!(unchanged_pair(nr, real, effective, changed), denied);
                    for slot in 0..3 {
                        let mut mixed = facts;
                        mixed.uid[slot] = 0;
                        mixed.gid[slot] = 0;
                        assert_eq!(unchanged_pair(nr, real, effective, mixed), denied);
                    }
                }
            }
        }
        assert_eq!(
            unchanged_pair(147, 700, 700, facts),
            -(abi::errno::ENOSYS as i64)
        );
    }

    #[test]
    fn only_setresuid_and_setresgid_change_credentials() {
        for nr in 0..512 {
            assert_eq!(changes_credentials(nr), nr == 147 || nr == 149, "nr {nr}");
        }
    }

    #[test]
    fn a_scope_within_self_is_left_and_any_other_is_narrowed() {
        let set = u64::from(NATIVE_SCOPE_SET_V1);
        assert!(needs_narrowing(0), "no scope");
        assert!(needs_narrowing(-1), "failed query");
        assert!(!needs_narrowing(
            (set | u64::from(NATIVE_CLASS_SELF_V1)) as i64
        ));
        assert!(
            !needs_narrowing(set as i64),
            "an empty scope admits nothing to widen"
        );
        assert!(needs_narrowing(
            (set | u64::from(NATIVE_CLASS_ALL_V1)) as i64
        ));
        assert!(needs_narrowing(
            (set | u64::from(NATIVE_CLASS_SELF_V1 | NATIVE_CLASS_CAP_V1)) as i64
        ));
    }
}
