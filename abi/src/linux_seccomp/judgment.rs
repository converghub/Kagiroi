//! Recognition of the Linux call an already-judged native operation implements.

/// Whether an admission of `nr` is kept: a compatibility ring call, one a
/// channel operation stands for (`crate::channel::judged_v1`, stage U-0),
/// one a network RPC stands for (`crate::compat_connection::
/// NETWORK_LINUX_CALLS_V1`, stage B4-3), a memory call the libOS issues
/// fixed-form calls for (`crate::linux_memory::reissues_v1`, stage B3), or
/// the execve the caller's own image and its swap stand for
/// (`crate::image_replacement::JUDGED_EXEC_CALLS_V1`, DESIGN-EXEC-1210).
pub fn ticketed_linux_call_v1(nr: usize) -> bool {
    use crate::channel::{LAST_OP_V1, OP_CREATE_V1, judged_v1};
    crate::compat_connection::ticket_operation_v1(nr as u64).is_some()
        || matches!(
            nr as u64,
            crate::linux_credentials::NR_CAPGET
                | crate::linux_credentials::NR_CAPSET
                | crate::linux_credentials::NR_UNSHARE
                | crate::linux_credentials::NR_SETRESUID
                | crate::linux_credentials::NR_SETRESGID
                | crate::linux_seccomp::NR_PRCTL
                | crate::linux_seccomp::NR_SECCOMP
                | 25
                | 56
        )
        || crate::proc_self::SELECT_CPUS_LINUX_CALLS_V1
            .iter()
            .chain(&crate::proc_self::RUNNING_CPU_LINUX_CALLS_V1)
            .any(|t| *t as usize == nr)
        || crate::image_replacement::JUDGED_EXEC_CALLS_V1
            .iter()
            .any(|t| *t as usize == nr)
        || (OP_CREATE_V1..=LAST_OP_V1).any(|op| judged_v1(op).iter().any(|t| *t as usize == nr))
        || crate::compat_connection::NETWORK_LINUX_CALLS_V1
            .iter()
            .any(|t| *t as usize == nr)
        || u32::try_from(nr).is_ok_and(|nr| !crate::linux_memory::reissues_v1(nr).is_empty())
}

/// What a native operation asks a ticket to cover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TicketUseV1 {
    /// The caller's original descriptor, command and pointer for record locking.
    FileRange {
        fd: u64,
        command: u64,
        address: u64,
    },
    /// The descriptor of call `nr` only (an adoption, a sync).
    Descriptor {
        nr: u32,
        fd: u64,
    },
    /// `len` bytes at `start` of call `nr`'s transfer on `fd`: within the
    /// buffer its second and third arguments name.
    Part {
        nr: u32,
        fd: u64,
        start: u64,
        len: u64,
    },
    /// A transfer that commits once for the whole judged buffer.
    ExactTransfer {
        nr: u32,
        range: [u64; 3],
    },
    /// Call `nr` with exactly these first two argument registers.
    Pair {
        nr: u32,
        fd: u64,
        second: u64,
    },
    /// Any of the calls `calls` on descriptor `fd` (its first register), or
    /// any of them at all for `None` (a creation): a channel operation
    /// within the redirected call the ticket was taken for (stage U-0).
    Call {
        calls: &'static [u32],
        fd: Option<u64>,
    },
    /// Fixed-form memory call `nr` the libOS issues for the judged call
    /// (stage B3): an mmap, munmap or mremap of the judged mmap, brk or
    /// mremap (`crate::linux_memory::reissues_v1`).
    Memory {
        nr: u32,
    },
    LockAuthority,
    CreateUserDomain,
    /// The UID or GID update selected by the original Linux registers.
    IdentityUpdate {
        user: bool,
        ids: crate::linux_credentials::IdUpdate,
    },
    OpenNamespace {
        directory: u64,
        name: u64,
        flags: u32,
    },
    AppendFilter {
        origin: crate::linux_seccomp::FilterOriginV1,
        descriptor: u64,
    },
}

impl TicketUseV1 {
    /// A namespace read may return a slice. A map update consumes exactly
    /// the original write, including its descriptor, address and byte count.
    pub fn namespace_transfer(writing: bool, range: [u64; 3]) -> Self {
        if writing {
            Self::ExactTransfer { nr: 64, range }
        } else {
            let [fd, start, len] = range;
            Self::Part {
                nr: 63,
                fd,
                start,
                len,
            }
        }
    }

    /// Bind the requested action to the judged header and data registers.
    /// The capset preflight carries no input or output record.
    pub fn capability_access(op: u64, header: u64, data: u64, record: u64) -> Option<Self> {
        use crate::linux_credentials::{NR_CAPGET, NR_CAPSET};
        use crate::proc_self::{
            CAPABILITIES_ATTENUATE_V1, CAPABILITIES_CHECK_V1, CAPABILITIES_READ_V1,
        };
        let nr = match op {
            CAPABILITIES_READ_V1 => NR_CAPGET,
            CAPABILITIES_CHECK_V1 if record == 0 => NR_CAPSET,
            CAPABILITIES_ATTENUATE_V1 => NR_CAPSET,
            _ => return None,
        };
        Some(Self::Pair {
            nr: nr as u32,
            fd: header,
            second: data,
        })
    }

    pub fn matches(self, observed: u32, args: &[u64; 6]) -> bool {
        match self {
            Self::FileRange {
                fd,
                command,
                address,
            } => observed == 25 && matches!(command, 5 | 6) && args[..3] == [fd, command, address],
            Self::Descriptor { nr, fd } => observed == nr && args[0] == fd,
            Self::IdentityUpdate { user, ids } => {
                use crate::linux_credentials::{NR_SETRESGID, NR_SETRESUID, decode_setres};
                let original = if user { NR_SETRESUID } else { NR_SETRESGID };
                u64::from(observed) == original
                    && decode_setres([args[0] as u32, args[1] as u32, args[2] as u32]) == ids
            }
            Self::OpenNamespace {
                directory,
                name,
                flags,
            } => {
                observed == 56 && args[0] == directory && args[1] == name && args[2] as u32 == flags
            }
            Self::CreateUserDomain => {
                u64::from(observed) == crate::linux_credentials::NR_UNSHARE
                    && args[0] == crate::linux_credentials::CLONE_NEWUSER
            }
            Self::LockAuthority => crate::linux_seccomp::locks_authority(u64::from(observed), args),
            Self::AppendFilter { origin, descriptor } => {
                origin.matches(u64::from(observed), args, descriptor)
            }
            Self::Call { calls, fd } => {
                calls.contains(&observed) && fd.is_none_or(|fd| args[0] == fd)
            }
            Self::Memory { nr } => crate::linux_memory::reissues_v1(observed).contains(&nr),
            Self::Pair { nr, fd, second } => observed == nr && args[0] == fd && args[1] == second,
            Self::ExactTransfer { nr, range } => {
                observed == nr && args[..3] == range && range[1].checked_add(range[2]).is_some()
            }
            Self::Part { nr, fd, start, len } => {
                let (base, size) = (args[1], args[2]);
                observed == nr
                    && args[0] == fd
                    && start >= base
                    && start
                        .checked_add(len)
                        .zip(base.checked_add(size))
                        .is_some_and(|(end, limit)| end <= limit)
            }
        }
    }
}
