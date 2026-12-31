//! Fixed AArch64 requests that remain usable by unredirected or filtered
//! programs. Decoding a request conveys no rights. The kernel selects the
//! admitted root and resolves every object in the caller's actual table.
use crate::boot_view as boot;
use crate::errno::{EACCES, EBADF, EINVAL, ELOOP, ESRCH};
use crate::linux_descriptor as fd;
use crate::linux_entry::{SignalRecipient, signal_target};

/// The two varying words of a name request, shared by the mapped boot
/// index, exact device names and the two fallback roots. Keep the full
/// words until the corresponding ABI's validation point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Name {
    Open { flags: u64 },
    Access { mode: u64, flags: u64 },
    Stat { out: u64, flags: u64 },
    Link { out: u64, size: u64 },
}

impl Name {
    pub const fn decode(nr: u64, c: u64, d: u64) -> Option<Self> {
        Some(match nr {
            48 => Self::Access { mode: c, flags: 0 },
            439 => Self::Access { mode: c, flags: d },
            56 => Self::Open { flags: c },
            79 => Self::Stat { out: c, flags: d },
            78 => Self::Link { out: c, size: d },
            _ => return None,
        })
    }

    /// Precedes reading the name on the public root. Open flags wait for
    /// an exact memory descriptor lookup. Link length waits for the node.
    pub fn valid_public(self) -> bool {
        match self {
            Self::Stat { flags, .. } => flags & !boot::STAT_FLAGS == 0,
            Self::Access { mode, flags } => boot::valid_access_request(mode, flags),
            Self::Open { .. } | Self::Link { .. } => true,
        }
    }

    pub const fn follow(self) -> bool {
        match self {
            Self::Open { flags } => flags as u32 & boot::O_NOFOLLOW == 0,
            Self::Access { flags, .. } | Self::Stat { flags, .. } => {
                flags & boot::AT_SYMLINK_NOFOLLOW == 0
            }
            Self::Link { .. } => false,
        }
    }
}

/// The raw spelling accepts decimal leading zeros, never a sign, an alias
/// or an out-of-range number. A missing object takes precedence over flags.
pub fn memory_link(raw: &str, flags: u32) -> Option<(i32, Result<bool, isize>)> {
    let text = raw.strip_prefix("/proc/self/fd/")?;
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let number = text.parse::<i32>().ok()?;
    let mark = if flags & boot::O_NOFOLLOW != 0 {
        Err(-ELOOP)
    } else if flags & !(fd::MARK | boot::O_LARGEFILE) != 0 {
        Err(-EACCES)
    } else {
        Ok(flags & fd::MARK != 0)
    };
    Some((number, mark))
}

/// Interpret memfd_create only after the bounded name was read.
pub fn memory_flags(flags: u32) -> Result<(bool, u32), isize> {
    const CLOSE: u32 = 1;
    const SEALS: u32 = 2;
    if flags & !(CLOSE | SEALS) != 0 {
        return Err(-EINVAL);
    }
    let word = 2 | if flags & CLOSE != 0 { fd::MARK } else { 0 };
    Ok((flags & SEALS != 0, word))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Transfer {
    pub address: u64,
    pub count: usize,
    pub offset: Option<usize>,
    pub writing: bool,
}

impl Transfer {
    fn decode(nr: usize, address: u64, count: u64, d: u64) -> Result<Self, isize> {
        let offset = matches!(nr, 67 | 68)
            .then(|| usize::try_from(d).map_err(|_| -EINVAL))
            .transpose()?;
        Ok(Self {
            address,
            count: count as usize,
            offset,
            writing: matches!(nr, 64 | 68),
        })
    }
}

/// The public root has its own admission surface. In particular, a read
/// there requires a nonnegative signed offset, while the general table
/// accepts an unsigned offset. Seek checks the held description first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Public {
    Name(Name),
    Truncate(u64),
    Seek { offset: u64, whence: u64 },
    Read(Transfer),
    Stat(u64),
}

impl Public {
    pub fn decode(nr: usize, b: u64, c: u64, d: u64) -> Result<Self, isize> {
        if let Some(name) = Name::decode(nr as u64, c, d) {
            return Ok(Self::Name(name));
        }
        Ok(match nr {
            46 => Self::Truncate(b),
            62 => Self::Seek {
                offset: b,
                whence: c,
            },
            67 if (d as i64) < 0 => return Err(-EINVAL),
            63 | 67 => Self::Read(Transfer::decode(nr, b, c, d)?),
            80 => Self::Stat(b),
            _ => return Err(-EACCES),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Descriptor {
    Copy { floor: Option<i32>, mark: bool },
    Replace { number: i32, mark: bool },
    GetMark,
    SetMark(bool),
    GetWord,
    SetWord(u32),
    Seals(Option<u32>),
    Close,
    CloseRange(Option<(i32, i32, bool)>),
    Resize { length: usize, grow_only: bool },
    Seek { offset: u64, whence: u64 },
    Transfer(Transfer),
    CreateMemory { name: u64, flags: u32 },
    HoldProcess(u32),
}

impl Descriptor {
    fn control(cmd: u32, arg: u64) -> Result<Self, isize> {
        use fd::Fcntl;
        Ok(match fd::fcntl(cmd, arg).ok_or(-EINVAL)? {
            Fcntl::Copy { floor, mark } => Self::Copy {
                floor: Some(floor),
                mark,
            },
            Fcntl::Object => Self::Seals((cmd == fd::F_ADD_SEALS).then_some(arg as u32)),
            Fcntl::GetMark => Self::GetMark,
            Fcntl::SetMark(mark) => Self::SetMark(mark),
            Fcntl::GetWord => Self::GetWord,
            Fcntl::SetWord(word) => Self::SetWord(word),
        })
    }
}

fn allocation_end(mode: u32, start: i64, length: i64) -> Result<usize, isize> {
    if mode != 0 || start < 0 || length <= 0 {
        return Err(-EINVAL);
    }
    (start as usize).checked_add(length as usize).ok_or(-EINVAL)
}

pub enum Recipient {
    Number(SignalRecipient),
    Queued { tid: u32, info: u64 },
    Held(i32),
}

pub enum Request {
    File(Descriptor),
    Name(Name),
    Mapping(crate::linux_memory::MappingChangeV1),
    Discard { address: u64, length: usize },
    Clone,
    Directory,
    ChangeDirectory,
    ClearChildTid,
    Leader,
    Parent,
    Thread,
    Exit { group: bool },
    Signal { target: Recipient, signal: u32 },
    Futex((crate::linux_futex::Mechanism, bool)),
}

impl Request {
    /// Unknown numbers are distinct from invalid requests: only the former
    /// can return to a bound native service's own syscall table.
    pub fn decode(nr: usize, [a, b, c, d]: [u64; 4]) -> Result<Option<Self>, isize> {
        use Descriptor as D;
        if let Some(change) = crate::linux_memory::mapping_change_v1(nr as u64) {
            return Ok(Some(Self::Mapping(change)));
        }
        // faccessat2 is a public-root or mapped-index operation only.
        if nr != 439
            && let Some(name) = Name::decode(nr as u64, c, d)
        {
            return Ok(Some(Self::Name(name)));
        }
        let request = match nr {
            17 => Self::Directory,
            49 => Self::ChangeDirectory,
            23 => Self::File(D::Copy {
                floor: None,
                mark: false,
            }),
            24 => {
                let mark = fd::dup3_mark(c)
                    .filter(|_| a as u32 != b as u32)
                    .ok_or(-EINVAL)?;
                let number = i32::try_from(b as u32).map_err(|_| -EBADF)?;
                Self::File(D::Replace { number, mark })
            }
            25 => Self::File(D::control(b as u32, c)?),
            46 => Self::File(D::Resize {
                length: usize::try_from(b as i64).map_err(|_| -EINVAL)?,
                grow_only: false,
            }),
            47 => Self::File(D::Resize {
                length: allocation_end(b as u32, c as i64, d as i64)?,
                grow_only: true,
            }),
            57 => Self::File(D::Close),
            62 => Self::File(D::Seek {
                offset: b,
                whence: c,
            }),
            63 | 64 | 67 | 68 => Self::File(D::Transfer(Transfer::decode(nr, b, c, d)?)),
            436 => {
                let mark = fd::close_range_marks(c).ok_or(-EINVAL)?;
                let range = (a <= b && a <= i32::MAX as u64).then_some((
                    a as i32,
                    b.min(i32::MAX as u64) as i32,
                    mark,
                ));
                Self::File(D::CloseRange(range))
            }
            279 => Self::File(D::CreateMemory {
                name: a,
                flags: b as u32,
            }),
            434 => {
                let target = a as u32;
                if target == 0 || b != 0 {
                    return Err(-EINVAL);
                }
                Self::File(D::HoldProcess(target))
            }
            93 | 94 => Self::Exit { group: nr == 94 },
            96 => Self::ClearChildTid,
            98 => Self::Futex(crate::linux_futex::mechanism(b as u32).ok_or(-EINVAL)?),
            129..=131 | 138 | 424 => {
                let (target, signal) = match nr {
                    138 => (
                        Recipient::Queued {
                            tid: a as u32,
                            info: c,
                        },
                        b,
                    ),
                    424 if c | d != 0 => return Err(-EINVAL),
                    424 => (Recipient::Held(a as i32), b),
                    _ => {
                        let (who, value) = signal_target(nr, a, b, c).ok_or(-EINVAL)?;
                        (Recipient::Number(who), value)
                    }
                };
                // Raw calls take an unsigned int. The PID domain adapter
                // checks the original full word independently.
                let signal = signal as u32;
                if signal > 64 {
                    return Err(-EINVAL);
                }
                match target {
                    Recipient::Number(SignalRecipient::Group(n)) if n as i32 <= 0 => {
                        return Err(-EINVAL);
                    }
                    Recipient::Number(
                        SignalRecipient::Thread(0, Some(_)) | SignalRecipient::Thread(_, Some(0)),
                    ) => return Err(-ESRCH),
                    _ => {}
                }
                Self::Signal { target, signal }
            }
            172 => Self::Leader,
            173 => Self::Parent,
            178 => Self::Thread,
            220 | 435 => Self::Clone,
            233 if c == crate::linux_memory::MADV_DONTNEED => Self::Discard {
                address: a,
                length: b as usize,
            },
            233 => return Err(-EINVAL),
            _ => return Ok(None),
        };
        Ok(Some(request))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_requests_never_count_as_unserved_numbers() {
        const NUMBERS: &[usize] = &[
            17, 23, 24, 25, 46, 47, 48, 49, 56, 57, 62, 63, 64, 67, 68, 78, 79, 93, 94, 96, 98,
            129, 130, 131, 138, 172, 173, 178, 215, 216, 220, 222, 226, 233, 279, 424, 434, 435,
            436,
        ];
        for nr in 0..=700 {
            for words in [[0; 4], [u64::MAX; 4]] {
                assert_eq!(
                    !matches!(Request::decode(nr, words), Ok(None)),
                    NUMBERS.contains(&nr),
                    "{nr}"
                );
            }
        }
        #[cfg(target_pointer_width = "64")]
        for &nr in NUMBERS {
            assert!(matches!(
                Request::decode(nr | (1usize << 32), [0; 4]),
                Ok(None)
            ));
        }
        for (nr, whole_group) in [(93, false), (94, true)] {
            assert!(matches!(
                Request::decode(nr, [0; 4]),
                Ok(Some(Request::Exit { group })) if group == whole_group
            ));
        }
        assert!(matches!(Request::decode(233, [1, 0, 2, 0]), Err(error) if error == -EINVAL));
        assert!(matches!(
            Request::decode(233, [4096, 0, 4, 0]),
            Ok(Some(Request::Discard {
                address: 4096,
                length: 0
            }))
        ));
    }

    #[test]
    fn access_metadata_and_memory_reopens_keep_their_distinct_rules() {
        let old = Name::decode(48, 4, u64::MAX).unwrap();
        assert!(old.valid_public() && old.follow());
        let access = Name::decode(439, 4, boot::AT_SYMLINK_NOFOLLOW).unwrap();
        assert!(access.valid_public() && !access.follow());
        assert!(matches!(Request::decode(439, [0; 4]), Ok(None)));
        assert_eq!(
            Public::decode(439, 0, 4, boot::AT_SYMLINK_NOFOLLOW),
            Ok(Public::Name(access))
        );
        assert!(!Name::decode(439, 8, 0).unwrap().valid_public());
        assert!(!Name::decode(79, 0, 1 << 32).unwrap().valid_public());
        assert!(!Name::decode(78, 0, 8).unwrap().follow());
        assert_eq!(
            memory_link("/proc/self/fd/009", fd::MARK),
            Some((9, Ok(true)))
        );
        assert_eq!(
            memory_link("/proc/self/fd/5", boot::O_NOFOLLOW | 1),
            Some((5, Err(-ELOOP)))
        );
        assert_eq!(memory_link("/proc/self/fd/5", 1), Some((5, Err(-EACCES))));
        for invalid in [
            "/proc/self/fd/+2",
            "/proc/self/fd/2147483648",
            "/proc/self/fd/2/",
            "/proc/self/fd/",
        ] {
            assert_eq!(memory_link(invalid, 0), None);
        }
        assert_eq!(memory_flags(3), Ok((true, 2 | fd::MARK)));
        assert_eq!(memory_flags(4), Err(-EINVAL));
    }

    #[test]
    fn only_fixed_table_forms_reach_held_descriptions() {
        let op = |nr, words| match Request::decode(nr, words) {
            Ok(Some(Request::File(form))) => Ok(form),
            Err(error) => Err(error),
            _ => panic!("expected a descriptor form"),
        };
        assert_eq!(op(24, [1 << 32 | 2, 2, 0, 0]), Err(-EINVAL));
        assert_eq!(op(24, [3, u32::MAX as u64, 0, 0]), Err(-EBADF));
        assert_eq!(op(25, [0, 1033, 7, 0]), Ok(Descriptor::Seals(Some(7))));
        assert_eq!(op(25, [0, 1034, 7, 0]), Ok(Descriptor::Seals(None)));
        assert_eq!(op(436, [8, 7, 8, 0]), Err(-EINVAL));
        assert_eq!(op(436, [8, 7, 0, 0]), Ok(Descriptor::CloseRange(None)));
        assert_eq!(
            op(436, [8, u64::MAX, 4, 0]),
            Ok(Descriptor::CloseRange(Some((8, i32::MAX, true))))
        );
        assert_eq!(op(46, [7, u64::MAX, 0, 0]), Err(-EINVAL));
        assert_eq!(
            op(46, [7, 6, 0, 0]),
            Ok(Descriptor::Resize {
                length: 6,
                grow_only: false
            })
        );
        assert_eq!(op(47, [7, 0, 1, 0]), Err(-EINVAL));
        assert_eq!(
            op(47, [7, 0, 4, 2]),
            Ok(Descriptor::Resize {
                length: 6,
                grow_only: true
            })
        );
        for nr in [63, 64, 67, 68] {
            let io = Transfer {
                address: 8,
                count: 7,
                offset: (nr >= 67).then_some(6),
                writing: nr == 64 || nr == 68,
            };
            assert_eq!(op(nr, [1, 8, 7, 6]), Ok(Descriptor::Transfer(io)));
            assert_eq!(
                Public::decode(nr, 8, 7, 6),
                if io.writing {
                    Err(-EACCES)
                } else {
                    Ok(Public::Read(io))
                }
            );
        }
        assert_eq!(Public::decode(67, 8, 7, u64::MAX), Err(-EINVAL));
        #[cfg(target_pointer_width = "64")]
        assert!(matches!(
            op(67, [1, 8, 7, u64::MAX]),
            Ok(Descriptor::Transfer(Transfer {
                offset: Some(usize::MAX),
                ..
            }))
        ));
    }

    #[test]
    fn raw_signals_distinguish_zero_probe_target_and_held_process() {
        use SignalRecipient::{Group, Thread};
        let signal = Request::decode;
        assert!(matches!(signal(129, [0, 0, 0, 0]), Err(error) if error == -EINVAL));
        assert!(matches!(
            signal(129, [8, 0, 0, 0]),
            Ok(Some(Request::Signal {
                target: Recipient::Number(Group(8)),
                signal: 0
            }))
        ));
        assert!(matches!(
            signal(130, [8, 1 << 32 | 64, 0, 0]),
            Ok(Some(Request::Signal {
                target: Recipient::Number(Thread(8, None)),
                signal: 64
            }))
        ));
        assert!(matches!(signal(131, [4, 0, 65, 0]), Err(error) if error == -EINVAL));
        assert!(matches!(signal(131, [4, 0, 1, 0]), Err(error) if error == -ESRCH));
        assert!(matches!(
            signal(131, [4, 6, 1, 0]),
            Ok(Some(Request::Signal {
                target: Recipient::Number(Thread(6, Some(4))),
                signal: 1
            }))
        ));
        assert!(matches!(
            signal(138, [6, 1, 0x1234, 0]),
            Ok(Some(Request::Signal {
                target: Recipient::Queued {
                    tid: 6,
                    info: 0x1234
                },
                signal: 1
            }))
        ));
        assert!(matches!(
            signal(424, [9, 0, 0, 0]),
            Ok(Some(Request::Signal {
                target: Recipient::Held(9),
                signal: 0
            }))
        ));
        for args in [[9, 0, 1, 0], [9, 0, 0, 1], [9, 65, 0, 0]] {
            assert!(matches!(signal(424, args), Err(error) if error == -EINVAL));
        }
    }
}
