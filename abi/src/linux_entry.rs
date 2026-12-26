//! AArch64 low-call shapes shared by the libOS and the trap boundary.
//! Only the running task can supply the subject. No register here carries
//! credential authority, a directory grant or a physical target identity.

pub const NR_GETCWD: u64 = 17;
pub const NR_FACCESSAT: u64 = 48;
pub const NR_CHDIR: u64 = 49;
pub const NR_CHROOT: u64 = 51;
pub const NR_OPENAT: u64 = 56;
pub const NR_READLINKAT: u64 = 78;
pub const NR_NEWFSTATAT: u64 = 79;
pub const NR_STATX: u64 = 291;
pub const NR_FACCESSAT2: u64 = 439;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameForm {
    CurrentDirectory,
    DirectoryEntry,
    ChangeRoot,
    ExtendedStat,
}

/// These are the names the libOS must interpret after a root change.
/// Extended stat has no raw lookup. The libOS lowers it to newfstatat.
pub fn name_form(nr: u64) -> Option<NameForm> {
    Some(match nr {
        NR_GETCWD | NR_CHDIR => NameForm::CurrentDirectory,
        _ if crate::linux_operation::Name::decode(nr, 0, 0).is_some() => NameForm::DirectoryEntry,
        NR_CHROOT => NameForm::ChangeRoot,
        NR_STATX => NameForm::ExtendedStat,
        _ => return None,
    })
}

/// Bind the original trap subject and number once, before any address pin.
pub struct Call {
    pid: u32,
    nr: usize,
}

impl Call {
    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn into_parts(self) -> (u32, usize) {
        (self.pid, self.nr)
    }

    pub fn select(nr: usize, current: Option<u32>) -> Option<Self> {
        let pid = current?;
        (pid != 0 && nr < crate::syscall::SYS_GET_SCANCODE).then_some(Self { pid, nr })
    }

    /// Exit retires the address space itself. Scalar forms pin no address,
    /// but every unrecognized or pointer-bearing fcntl still needs a guard.
    pub fn address_scope<S>(&self, command: u64, enter: impl FnOnce(u32) -> S) -> Option<S> {
        let nr = self.nr;
        let scalar = matches!(nr, 23 | 24 | 62 | 82 | 83 | 129..=131 | 172 | 174..=178)
            || (nr == 25 && matches!(command, 0 | 1 | 1030));
        (!matches!(nr, 93 | 94) && !scalar).then(|| enter(self.pid))
    }
}

/// A changed root is a separate, earlier restriction. None stops the
/// call there, before any name, namespace or workspace handler runs.
/// Refused still permits the credential-bound handlers to answer first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfinedCall {
    Local,
    PrivateMount,
    Refused,
}

pub fn confined_call(
    nr: usize,
    rooted: bool,
    command: u64,
    flags: u64,
    bitset: u64,
) -> Option<ConfinedCall> {
    use crate::linux_descriptor::Fcntl::*;
    use crate::linux_memory::{MAP_ANONYMOUS, MAP_PRIVATE};
    use ConfinedCall::*;

    Some(match nr {
        // Register- and object-local calls, with or without a changed root.
        19..=24
        | 73
        | 93
        | 94
        | 96
        | 132
        | 134
        | 135
        | 139
        | 143..=150
        | 167
        | 172..=178
        | 214
        | 215
        | 220
        | 226
        | 233
        | 277
        | 279
        | 435 => Local,
        // Recognize the command only. The descriptor handler checks the
        // real argument (an invalid copy floor must still produce EINVAL).
        25 if matches!(
            crate::linux_descriptor::fcntl(command as u32, 0),
            Some(Copy { .. } | GetMark | SetMark(_) | GetWord | SetWord(_) | Object)
        ) =>
        {
            Local
        }
        // The local join checks the caller's private VMA and queue.
        98 if command as u32 & crate::linux_futex::PRIVATE != 0
            || crate::linux_futex::is_shared_match_any_wait_bitset(
                command as u32,
                bitset as u32,
            ) =>
        {
            Local
        }
        222 if flags as u32 & MAP_ANONYMOUS != 0 && flags as u32 & 3 == MAP_PRIVATE => Local,
        57 | 61..=64 | 66..=68 | 80 | 82 | 83 | 222 => PrivateMount,
        // These pass the directory restriction only. A later handler
        // (e.g. the PID domain) must independently authorize the effect.
        25
        | 29
        | 59
        | 65
        | 90
        | 91
        | 95
        | 97
        | 98
        | 101
        | 113..=115
        | 129..=131
        | 133
        | 136..=138
        | 166
        | 216 => Refused,
        _ if rooted => return None,
        33..=38 | 45 | 46 | 53 | 276 | 285 => PrivateMount,
        _ => match name_form(nr as u64) {
            Some(NameForm::CurrentDirectory) => Local,
            Some(NameForm::DirectoryEntry) => PrivateMount,
            _ => Refused,
        },
    })
}

/// Decode the few special forms only after the directory check. Losing
/// name lookup does not revoke an already held writable memory object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectoryAction {
    ResizeHeld(i32, u64),
    CreationMask(u32),
    Check(ConfinedCall),
    Reject(isize),
}

pub fn directory_action(nr: usize, rooted: bool, args: [u64; 6]) -> DirectoryAction {
    use DirectoryAction::*;
    let [first, command, _, flags, _, bitset] = args;
    match confined_call(nr, rooted, command, flags, bitset) {
        Some(_) if nr == 166 => CreationMask(first as u32 & 0o777),
        Some(call) => Check(call),
        None if nr == 46 => ResizeHeld(first as i32, command),
        None if nr as u64 == crate::image_replacement::NR_EXECVE_V1 => {
            Reject(-crate::errno::ENOENT)
        }
        None => Reject(-crate::errno::EACCES),
    }
}

/// A transfer on an inherited channel and a sync on a held workspace
/// object each have their own transport. Neither authorizes another file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DescriptorForm {
    Read,
    Write,
    Sync,
    CloseOrMap,
    Other,
}

pub fn descriptor_form(nr: usize) -> DescriptorForm {
    use DescriptorForm::*;
    match nr {
        63 | 65 => Read,
        64 | 66 => Write,
        82 | 83 => Sync,
        57 | 222 => CloseOrMap,
        _ => Other,
    }
}

pub enum RootHandle {
    Open { name: u64, flags: u32 },
    Inspect { fd: i32, output: u64 },
}

pub fn root_handle(nr: usize, a: u64, b: u64, c: u64) -> Option<RootHandle> {
    match nr as u64 {
        NR_OPENAT if c as u32 & crate::boot_view::O_PATH != 0 => Some(RootHandle::Open {
            name: b,
            flags: c as u32,
        }),
        80 => Some(RootHandle::Inspect {
            fd: a as i32,
            output: b,
        }),
        _ => None,
    }
}

/// A path-only descriptor has no directory listing. The owner checks
/// entitlement and the exact name before reporting a flags error.
pub fn path_root_flags(flags: u32) -> bool {
    use crate::boot_view::{O_CLOEXEC, O_DIRECTORY, O_LARGEFILE, O_NOFOLLOW, O_PATH};
    flags & O_PATH != 0
        && flags & !(O_PATH | O_DIRECTORY | O_CLOEXEC | O_NOFOLLOW | O_LARGEFILE) == 0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignalRecipient {
    Group(u32),
    Thread(u32, Option<u32>),
}

/// Preserve the whole signal register. The compatibility call and the
/// private-domain form have distinct range checks and error conventions.
pub fn signal_target(nr: usize, a: u64, b: u64, c: u64) -> Option<(SignalRecipient, u64)> {
    use SignalRecipient::*;
    Some(match nr {
        129 => (Group(a as u32), b),
        130 => (Thread(a as u32, None), b),
        131 => (Thread(b as u32, Some(a as u32)), c),
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DomainCall {
    RetirementWord(u64),
    Group,
    Parent,
    Thread,
    Signal(SignalRecipient, u32),
    Lookup(u32),
    Reject(isize),
}

/// Coordinates are always relative to the caller. Zero in a group request
/// stays a failed lookup. A nonpositive thread selector is a malformed call.
pub fn domain_call(nr: usize, a: u64, b: u64, c: u64) -> Option<DomainCall> {
    use DomainCall::*;
    Some(match nr {
        96 => RetirementWord(a),
        172 => Group,
        173 => Parent,
        178 => Thread,
        424 => Reject(-crate::errno::EPERM),
        434 => Lookup(a as u32),
        _ => {
            let (target, signal) = signal_target(nr, a, b, c)?;
            if signal > 64
                || matches!(target, SignalRecipient::Thread(tid, group)
                    if tid as i32 <= 0 || group.is_some_and(|id| id as i32 <= 0))
            {
                Reject(-crate::errno::EINVAL)
            } else {
                Signal(target, signal as u32)
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::Call;
    use crate::syscall::SYS_GET_SCANCODE as FIRST_NATIVE;
    use core::cell::Cell;

    #[test]
    fn linux_dispatch_register_only_classification_is_closed_and_unknown_is_scoped() {
        struct Guard<'a>(&'a Cell<u32>);
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }
        for nr in 0..FIRST_NATIVE {
            let call = Call::select(nr, Some(0x1007)).unwrap();
            assert_eq!((call.pid, call.nr), (0x1007, nr));
            assert!(Call::select(nr, None).is_none());
            assert!(Call::select(nr, Some(0)).is_none());
            let drops = Cell::new(0);
            let guard = call.address_scope(0, |pid| {
                assert_eq!(pid, 0x1007);
                Guard(&drops)
            });
            let exempt =
                matches!(nr, 23..=25 | 62 | 82 | 83 | 93 | 94 | 129..=131 | 172 | 174..=178);
            assert_eq!(guard.is_none(), exempt, "nr={nr}");
            assert_eq!(drops.get(), 0);
            drop(guard);
            assert_eq!(drops.get(), u32::from(!exempt));
        }
        for nr in [
            FIRST_NATIVE,
            FIRST_NATIVE + 1,
            crate::syscall::SYS_EXO_IMAGE_REPLACEMENT_V1,
            usize::MAX,
        ] {
            assert!(Call::select(nr, Some(1)).is_none());
        }
    }

    #[test]
    fn fcntl_installs_an_address_scope_for_pointer_and_unknown_commands() {
        let call = Call::select(25, Some(0x1007)).unwrap();
        for command in [0, 1, 2, 3, 4, 5, 6, 7, 36, 37, 38, 1030, u64::MAX] {
            let owner = call.address_scope(command, |pid| pid);
            assert_eq!(owner, (!matches!(command, 0 | 1 | 1030)).then_some(0x1007));
        }
    }

    #[test]
    fn the_root_blocks_names_but_a_held_object_keeps_its_own_check() {
        use super::{ConfinedCall::*, DirectoryAction::*, directory_action, name_form};
        for nr in 0..FIRST_NATIVE {
            if name_form(nr as u64).is_some() {
                assert_eq!(
                    directory_action(nr, true, [0; 6]),
                    Reject(-crate::errno::EACCES)
                );
            }
        }
        let args = [u64::MAX, 33, 0, 0, 0, 0];
        assert_eq!(directory_action(46, true, args), ResizeHeld(-1, 33));
        assert_eq!(directory_action(46, false, args), Check(PrivateMount));
        assert_eq!(directory_action(166, true, args), CreationMask(0o777));
        assert_eq!(
            directory_action(221, true, args),
            Reject(-crate::errno::ENOENT)
        );
        assert_eq!(directory_action(221, false, args), Check(Refused));
        assert_eq!(directory_action(25, true, args), Check(Refused));
        assert!(!super::path_root_flags(0));
        assert!(super::path_root_flags(crate::boot_view::O_PATH));
        assert!(!super::path_root_flags(crate::boot_view::O_PATH | 1));
    }

    #[test]
    fn a_private_signal_never_truncates_the_signal_register() {
        use super::{DomainCall::*, SignalRecipient, domain_call, signal_target};
        let large = (1u64 << 32) + 1;
        let invalid = Some(Reject(-crate::errno::EINVAL));
        assert_eq!(
            domain_call(129, 0, 0, 0),
            Some(Signal(SignalRecipient::Group(0), 0))
        );
        assert_eq!(domain_call(129, 1, large, 0), invalid);
        assert_eq!(domain_call(130, 0, 0, 0), invalid);
        assert_eq!(domain_call(131, 1, 0, 0), invalid);
        assert_eq!(domain_call(131, u64::MAX, 1, 0), invalid);
        let recipient = SignalRecipient::Thread(2, Some(1));
        assert_eq!(signal_target(131, 1, 2, large), Some((recipient, large)));
        assert_eq!(domain_call(131, 1, 2, large), invalid);
        assert_eq!(domain_call(131, 1, 2, 64), Some(Signal(recipient, 64)));
        assert_eq!(domain_call(131, 1, 2, 65), invalid);
        assert_eq!(domain_call(138, 1, 2, 3), None);
        assert_eq!(
            domain_call(424, 0, 0, 0),
            Some(Reject(-crate::errno::EPERM))
        );
    }
}
