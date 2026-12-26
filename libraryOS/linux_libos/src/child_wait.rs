//! The meaning of Linux `wait4` and `waitid` (process migration stage B5-2,
//! `image/wait.rs`). The Kernel keeps the ledger of terminal records, the
//! parents and the PID namespace numbering, and hands one record of the
//! caller's own children over at a time (`abi::child_exit`); which children a
//! call names, its options, the status word, the `siginfo_t` and the
//! `rusage` are decided here.
//!
//! No child stops or continues here (the Kernel has no job control), so the
//! options that select those events (`WUNTRACED`, `WSTOPPED`, `WCONTINUED`)
//! are accepted and never reported, as on Linux for children that never
//! stop. `__WALL` changes nothing: every child reports its end to its
//! parent. `__WCLONE` and `__WNOTHREAD` are refused, as before.
use abi::child_exit::{
    KIND_EXITED_V1, KIND_KILLED_V1, RecordV1, WHICH_ALL_V1, WHICH_PGID_V1, WHICH_PID_V1,
    WHICH_PIDFD_V1,
};

pub const NR_WAITID: u64 = 95;
pub const NR_WAIT4: u64 = 260;

pub const WNOHANG: u64 = 0x1;
/// `WSTOPPED` for waitid.
pub const WUNTRACED: u64 = 0x2;
pub const WEXITED: u64 = 0x4;
pub const WCONTINUED: u64 = 0x8;
pub const WNOWAIT: u64 = 0x0100_0000;
pub const WNOTHREAD: u64 = 0x2000_0000;
pub const WALL: u64 = 0x4000_0000;
pub const WCLONE: u64 = 0x8000_0000;

pub const EINVAL: i64 = 22;
pub const EBADF: i64 = 9;
pub const ESRCH: i64 = 3;

pub const SIGCHLD: i32 = 17;
pub const CLD_EXITED: i32 = 1;
pub const CLD_KILLED: i32 = 2;
pub const SIGINFO_BYTES: usize = 128;
pub const RUSAGE_BYTES: usize = 144;
/// The length of the status word wait4 writes.
pub const STATUS_BYTES: usize = 4;

const WAIT4_OPTIONS: u64 = WNOHANG | WUNTRACED | WCONTINUED | WALL;
const WAITID_OPTIONS: u64 = WNOHANG | WUNTRACED | WEXITED | WCONTINUED | WNOWAIT | WALL;

/// What a call asks for, once its options are accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    /// `abi::child_exit::WHICH_*` and its id (as the caller sees it).
    pub which: u64,
    pub id: u64,
    pub nohang: bool,
    /// Whether terminal records are reported (wait4 always; waitid with
    /// `WEXITED`).
    pub exits: bool,
    /// Leave the record (`WNOWAIT`).
    pub keep: bool,
}

/// wait4(pid, status, options, rusage): which children `pid` names, or the
/// errno of the call (checked in the Kernel's former order: options, then
/// the number).
pub const fn wait4_request(pid: i32, options: u64) -> Result<Request, i64> {
    if options & !WAIT4_OPTIONS != 0 {
        return Err(-EINVAL);
    }
    let (which, id) = if pid == -1 {
        (WHICH_ALL_V1, 0)
    } else if pid == 0 {
        // The caller's own process group.
        (WHICH_PGID_V1, 0)
    } else if pid > 0 {
        (WHICH_PID_V1, pid as u64)
    } else if pid == i32::MIN {
        // Linux: -INT_MIN names no group.
        return Err(-ESRCH);
    } else {
        (WHICH_PGID_V1, -(pid as i64) as u64)
    };
    Ok(Request {
        which,
        id,
        nohang: options & WNOHANG != 0,
        exits: true,
        keep: false,
    })
}

/// waitid(which, id, info, options, rusage): the same for waitid.
pub const fn waitid_request(which: i32, id: i32, options: u64) -> Result<Request, i64> {
    if options & !WAITID_OPTIONS != 0 || options & (WEXITED | WUNTRACED | WCONTINUED) == 0 {
        return Err(-EINVAL);
    }
    let (which, id) = match which {
        0 => (WHICH_ALL_V1, 0),
        1 if id > 0 => (WHICH_PID_V1, id as u64),
        2 if id >= 0 => (WHICH_PGID_V1, id as u64),
        3 if id >= 0 => (WHICH_PIDFD_V1, id as u64),
        3 => return Err(-EBADF),
        _ => return Err(-EINVAL),
    };
    Ok(Request {
        which,
        id,
        nohang: options & WNOHANG != 0,
        exits: options & WEXITED != 0,
        keep: options & WNOWAIT != 0,
    })
}

/// The normal Linux exit result is the low byte of the exit argument.
/// Keep the terminal record itself, and signal numbers, unchanged.
const fn linux_reported_status(kind: u32, status: i32) -> i32 {
    if kind == KIND_EXITED_V1 {
        status & 0xff
    } else {
        status
    }
}

/// waitid, a handler, sigtimedwait and signalfd report the same terminal
/// record. A user-raised SIGCHLD carries no child record.
pub(crate) const fn signal_fields(signo: u32, kind: i32, status: i32) -> (u32, u32) {
    if signo == SIGCHLD as u32 {
        let code = match kind as u32 {
            KIND_EXITED_V1 => CLD_EXITED,
            KIND_KILLED_V1 => CLD_KILLED,
            _ => return (kind as u32, status as u32),
        };
        (
            code as u32,
            linux_reported_status(kind as u32, status) as u32,
        )
    } else {
        (kind as u32, status as u32)
    }
}

/// The wait4 status word of a record (`WIFEXITED`/`WEXITSTATUS`,
/// `WIFSIGNALED`/`WTERMSIG`; never stopped or core-dumped).
pub const fn wait4_status(record: RecordV1) -> u32 {
    if record.kind == KIND_KILLED_V1 {
        record.status as u32
    } else {
        (linux_reported_status(record.kind, record.status) as u32).wrapping_shl(8)
    }
}

/// The waitid `siginfo_t` of a record: `SIGCHLD`, `CLD_EXITED` or
/// `CLD_KILLED`, the child's number and its status; the rest zero.
pub const fn waitid_siginfo(record: RecordV1) -> [u8; SIGINFO_BYTES] {
    let (code, status) = signal_fields(SIGCHLD as u32, record.kind as i32, record.status);
    let mut bytes = [0u8; SIGINFO_BYTES];
    let fields = [
        (0, SIGCHLD.to_le_bytes()),
        (8, code.to_le_bytes()),
        (16, (record.pid as i32).to_le_bytes()),
        (24, status.to_le_bytes()),
    ];
    let mut f = 0;
    while f < fields.len() {
        let (at, word) = fields[f];
        let mut i = 0;
        while i < 4 {
            bytes[at + i] = word[i];
            i += 1;
        }
        f += 1;
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHILD: u32 = 7;

    fn exited(status: i32) -> RecordV1 {
        RecordV1 {
            pid: CHILD,
            kind: KIND_EXITED_V1,
            status,
            reserved: 0,
        }
    }

    fn killed(signal: i32) -> RecordV1 {
        RecordV1 {
            pid: CHILD,
            kind: KIND_KILLED_V1,
            status: signal,
            reserved: 0,
        }
    }

    #[test]
    fn wait4_names_its_children_as_linux_does() {
        let any = wait4_request(-1, 0).unwrap();
        assert_eq!(
            (any.which, any.id, any.nohang, any.exits, any.keep),
            (WHICH_ALL_V1, 0, false, true, false)
        );
        assert_eq!(wait4_request(0, WNOHANG).unwrap().which, WHICH_PGID_V1);
        assert_eq!(wait4_request(0, 0).unwrap().id, 0);
        let one = wait4_request(42, WNOHANG).unwrap();
        assert_eq!((one.which, one.id, one.nohang), (WHICH_PID_V1, 42, true));
        let group = wait4_request(-9, 0).unwrap();
        assert_eq!((group.which, group.id), (WHICH_PGID_V1, 9));
        assert_eq!(wait4_request(i32::MIN, 0), Err(-ESRCH));
        // Stops and continues are never reported; __WALL changes nothing.
        for options in [
            WUNTRACED,
            WCONTINUED,
            WALL,
            WNOHANG | WUNTRACED | WCONTINUED | WALL,
        ] {
            assert!(wait4_request(-1, options).is_ok(), "{options:#x}");
        }
        for options in [WCLONE, WNOTHREAD, WEXITED, WNOWAIT, 0x10, 1 << 40] {
            assert_eq!(wait4_request(-1, options), Err(-EINVAL), "{options:#x}");
        }
    }

    #[test]
    fn waitid_names_its_children_and_events_as_linux_does() {
        let all = waitid_request(0, 99, WEXITED).unwrap();
        assert_eq!(
            (all.which, all.id, all.exits, all.keep),
            (WHICH_ALL_V1, 0, true, false)
        );
        let one = waitid_request(1, 5, WEXITED | WNOHANG | WNOWAIT).unwrap();
        assert_eq!(
            (one.which, one.id, one.nohang, one.keep),
            (WHICH_PID_V1, 5, true, true)
        );
        assert_eq!(waitid_request(2, 0, WEXITED).unwrap().which, WHICH_PGID_V1);
        assert_eq!(waitid_request(3, 4, WEXITED).unwrap().which, WHICH_PIDFD_V1);
        assert!(!waitid_request(1, 5, WUNTRACED).unwrap().exits);
        assert!(!waitid_request(1, 5, WCONTINUED | WALL).unwrap().exits);
        assert_eq!(waitid_request(1, 0, WEXITED), Err(-EINVAL));
        assert_eq!(waitid_request(1, -3, WEXITED), Err(-EINVAL));
        assert_eq!(waitid_request(2, -1, WEXITED), Err(-EINVAL));
        assert_eq!(waitid_request(3, -1, WEXITED), Err(-EBADF));
        assert_eq!(waitid_request(4, 1, WEXITED), Err(-EINVAL));
        assert_eq!(waitid_request(0, 0, WNOHANG), Err(-EINVAL));
        assert_eq!(waitid_request(0, 0, WEXITED | WCLONE), Err(-EINVAL));
        assert_eq!(waitid_request(0, 0, WEXITED | WNOTHREAD), Err(-EINVAL));
    }

    #[test]
    fn ordinary_wide_exit_arguments_report_the_linux_low_byte() {
        for (code, low) in [(-1, 255), (256, 0), (259, 3), (300, 44)] {
            let record = exited(code);
            let info = waitid_siginfo(record);
            let reported = i32::from_le_bytes(info[24..28].try_into().unwrap());
            assert_eq!(
                (wait4_status(record), reported),
                ((low as u32) << 8, low),
                "normal exit argument {code}"
            );
            assert_eq!(info, waitid_siginfo(exited(low)));
        }
    }

    /// The <sys/wait.h> macros on every 8-bit exit code and signal:
    /// the normal status words and siginfo are decoded as in Linux.
    #[test]
    fn status_words_and_siginfo_decode_as_linux_exit_or_kill() {
        let wifexited = |s: u32| s & 0x7f == 0;
        let wexitstatus = |s: u32| (s >> 8) & 0xff;
        let wifsignaled = |s: u32| (((s & 0x7f) + 1) as u8 as i8 >> 1) > 0;
        let wtermsig = |s: u32| s & 0x7f;
        let wcoredump = |s: u32| s & 0x80 != 0;
        let wifstopped = |s: u32| s & 0xff == 0x7f;
        let field = |bytes: &[u8; SIGINFO_BYTES], at: usize| {
            i32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
        };
        for code in 0..=255 {
            let status = wait4_status(exited(code));
            assert!(wifexited(status) && !wifsignaled(status) && !wifstopped(status));
            assert_eq!(wexitstatus(status), code as u32);
            assert!(!wcoredump(status));
            let info = waitid_siginfo(exited(code));
            assert_eq!(
                (
                    field(&info, 0),
                    field(&info, 8),
                    field(&info, 16),
                    field(&info, 24)
                ),
                (17, 1, 7, code)
            );
            assert_eq!(field(&info, 4), 0);
            assert_eq!(field(&info, 20), 0);
            assert!(info[28..].iter().all(|byte| *byte == 0));
        }
        for signal in 1..=64 {
            let status = wait4_status(killed(signal));
            assert!(wifsignaled(status) && !wifexited(status) && !wifstopped(status));
            assert_eq!(wtermsig(status), signal as u32);
            assert!(!wcoredump(status));
            let info = waitid_siginfo(killed(signal));
            assert_eq!((field(&info, 8), field(&info, 24)), (2, signal));
        }
    }
}
