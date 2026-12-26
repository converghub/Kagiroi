//! The Linux process group and session calls (stage B5-2r): setpgid,
//! getpgid, getsid and setsid, answered from the caller's own ids
//! (`abi::proc_self::OP_GROUP_V1`). The Kernel keeps the ids as the targets
//! of a group signal and a group wait, and changes only the caller's own,
//! only to its own id. The arguments, the rules and the errors are here.
use abi::proc_self::GroupRecordV1;

pub const NR_SETPGID: u64 = 154;
pub const NR_GETPGID: u64 = 155;
pub const NR_GETSID: u64 = 156;
pub const NR_SETSID: u64 = 157;

const EPERM: i64 = 1;
const ESRCH: i64 = 3;
const EINVAL: i64 = 22;
const ENOSYS: i64 = 38;

pub fn owns(nr: u64) -> bool {
    matches!(nr, NR_SETPGID..=NR_SETSID)
}

/// What a call asks of the Kernel once the caller's record is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// The call's value: nothing changes.
    Answer(i64),
    /// The caller leads a process group of its own id (`GROUP_LEAD_V1`).
    Lead,
    /// The caller leads a new session of its own id (`GROUP_SESSION_V1`).
    Session,
}

/// Call `nr` (x0 `a`, x1 `b`) of a caller whose ids are `own`. Only the
/// caller itself is named (0 or its own id): another process is ESRCH, as
/// the Kernel's own calls answered. A process group other than the
/// caller's own id is EPERM; a group leader cannot start a session (EPERM).
pub fn decide(nr: u64, a: u64, b: u64, own: GroupRecordV1) -> Step {
    let target = a as i32;
    let names_caller = target == 0 || target as u32 == own.id;
    match nr {
        NR_SETPGID => {
            let pgid = b as i32;
            if pgid < 0 {
                return Step::Answer(-EINVAL);
            }
            if !names_caller {
                return Step::Answer(-ESRCH);
            }
            if pgid != 0 && pgid as u32 != own.id {
                return Step::Answer(-EPERM);
            }
            Step::Lead
        }
        NR_GETPGID | NR_GETSID if !names_caller => Step::Answer(-ESRCH),
        NR_GETPGID => Step::Answer(i64::from(own.pgrp)),
        NR_GETSID => Step::Answer(i64::from(own.sid)),
        NR_SETSID if own.pgrp == own.id => Step::Answer(-EPERM),
        NR_SETSID => Step::Session,
        _ => Step::Answer(-ENOSYS),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEADER: GroupRecordV1 = GroupRecordV1 {
        id: 40,
        pgrp: 40,
        sid: 40,
    };
    const MEMBER: GroupRecordV1 = GroupRecordV1 {
        id: 41,
        pgrp: 40,
        sid: 40,
    };

    #[test]
    fn only_the_caller_is_named_and_only_a_group_of_its_own_id_is_led() {
        assert_eq!(decide(NR_SETPGID, 0, 0, MEMBER), Step::Lead);
        assert_eq!(decide(NR_SETPGID, 41, 41, MEMBER), Step::Lead);
        assert_eq!(decide(NR_SETPGID, 0, 41, MEMBER), Step::Lead);
        // Another process, another group, a negative group.
        assert_eq!(decide(NR_SETPGID, 40, 0, MEMBER), Step::Answer(-ESRCH));
        assert_eq!(decide(NR_SETPGID, 0, 40, MEMBER), Step::Answer(-EPERM));
        assert_eq!(
            decide(NR_SETPGID, 0, (-1i64) as u64, MEMBER),
            Step::Answer(-EINVAL)
        );
    }

    #[test]
    fn the_reads_answer_the_callers_own_ids_and_no_one_elses() {
        assert_eq!(decide(NR_GETPGID, 0, 0, MEMBER), Step::Answer(40));
        assert_eq!(decide(NR_GETSID, 41, 0, MEMBER), Step::Answer(40));
        assert_eq!(decide(NR_GETPGID, 40, 0, MEMBER), Step::Answer(-ESRCH));
        assert_eq!(decide(NR_GETSID, 7, 0, MEMBER), Step::Answer(-ESRCH));
    }

    #[test]
    fn a_group_leader_cannot_start_a_session_and_a_member_can() {
        assert_eq!(decide(NR_SETSID, 0, 0, LEADER), Step::Answer(-EPERM));
        assert_eq!(decide(NR_SETSID, 0, 0, MEMBER), Step::Session);
        assert!(owns(154) && owns(157) && !owns(153) && !owns(158));
    }
}
