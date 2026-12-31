//! Recovery is an effect contract, independent of ELF names. These rules
//! cover the AArch64 Linux personality. They are not a security boundary:
//! the program and this libOS share an address space. The caller promises
//! an immutable input tree, private memory and no unmediated observations.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Effect {
    /// Private process state or facts of the fixed boot environment.
    Local,
    ProcessId,
    Clock,
    Wall,
    Random,
    SystemInfo,
    ResourceUsage,
    Spawn,
    Write,
    /// Only the private sink can replace a standard stream.
    Discard,
    /// A known operation outside the recovery contract.
    Refuse,
    /// An addition which has not yet received a review.
    Unknown,
}

pub const LIMIT: usize = abi::native_scope::NATIVE_SCOPE_FIRST_NATIVE_V1;
const _: () = assert!(LIMIT == HELLO as usize);
pub const PID: u64 = 172;
pub const TID: u64 = 178;
pub const HELLO: u64 = 500;
pub const REJECT: u64 = 501;
pub const DEVICE: u64 = 502;
pub const MAX_DATA: usize = 256;
pub const MAX_WORKERS: usize = 64;
const _: () = assert!(crate::linux_values::GETRANDOM_MAX_BYTES <= MAX_DATA as u64);
const _: () = assert!(crate::random_device::TRANSFER_MAX <= MAX_DATA);
const _: () = assert!(crate::linux_values::SYSINFO_BYTES <= MAX_DATA);
const _: () = assert!(crate::linux_values::RUSAGE_BYTES <= MAX_DATA);

pub const fn effect(nr: u64) -> Effect {
    use Effect::*;
    match nr {
        PID | TID | 155 | 156 => ProcessId,
        113 => Clock,
        169 => Wall,
        278 => Random,
        179 => SystemInfo,
        165 => ResourceUsage,
        64 => Write,
        24 => Discard,
        220 | 435 => Spawn,
        // Read-only file access, private address space, runtime bootstrap,
        // signal dispositions, thread-local facts and waits. The outcome
        // of a wait must not be an additional input to the program.
        8..=13
        | 17
        | 25
        | 29
        | 43
        | 44
        | 48
        | 56
        | 57
        | 61..=63
        | 65
        | 67
        | 78..=80
        | 90
        | 93
        | 94
        | 96
        | 98..=101
        | 114
        | 115
        | 123
        | 124
        | 132
        | 134..=136
        | 139
        | 148
        | 150
        | 158
        | 160
        | 163
        | 167
        | 173..=177
        | 214..=216
        | 222
        | 226
        | 233
        | 261
        | 291
        | 293
        | 439 => Local,
        // Explicitly excluded even though a handler already exists.
        19..=23
        | 26..=28
        | 32..=38
        | 45..=47
        | 49..=53
        | 59
        | 66
        | 68
        | 72..=74
        | 81..=88
        | 91
        | 95
        | 97
        | 102..=103
        | 107..=111
        | 122
        | 125..=126
        | 133
        | 137
        | 143..=147
        | 149
        | 153..=154
        | 157
        | 164
        | 166
        | 168
        | 190..=212
        | 221
        | 223
        | 227
        | 242
        | 243
        | 260
        | 269
        | 274..=277
        | 281
        | 285..=287
        | 436
        | 441 => Refuse,
        _ => Unknown,
    }
}

/// Restrict the arguments as well as the number. No state-changing open,
/// writable shared mappings, arbitrary descriptor replacement or output to files.
/// Physical TIDs are for runtime bookkeeping only.
pub const fn permits(nr: u64, a: u64, b: u64, c: u64, d: u64) -> bool {
    match effect(nr) {
        Effect::Refuse | Effect::Unknown => false,
        Effect::Discard => a >= 3 && b <= 2 && c == 0,
        Effect::Write => a == 1 || a == 2,
        Effect::Wall => b == 0,
        Effect::SystemInfo | Effect::ResourceUsage => true,
        Effect::ProcessId => matches!(nr, PID | TID) || a == 0,
        Effect::Clock | Effect::Random | Effect::Spawn => true,
        Effect::Local => match nr {
            // Only the child's private standard streams can change blocking
            // mode. Never permit a dup, lock or unreviewed fcntl operation.
            25 => match b {
                1 | 3 => true,
                2 => c <= 1,
                4 => {
                    use abi::linux_descriptor::{ACCESS, F_SETFL, Fcntl, fcntl};
                    let Some(Fcntl::SetWord(flags)) = fcntl(F_SETFL, c) else {
                        return false;
                    };
                    // A private output pipe is append-only by construction.
                    // Require a write end, never append to stdin or a file.
                    let output = matches!(a, 1 | 2) && c as u32 & ACCESS == 1;
                    a <= 2 && (flags & 0x400 == 0 || output)
                }
                _ => false,
            },
            29 => b == 0x5401 || b == 0x5413, // TCGETS, TIOCGWINSZ
            56 => c & (3 | 0x40 | 0x200 | 0x400 | 0x400000) == 0,
            167 => a == 15 || a == 16, // thread name
            // The read-only shared case is mapped privately in intercept.
            222 => d & 3 == 2 || (d & 3 == 1 && c == 1 && d & 0x20 == 0),
            261 => a == 0 && c == 0,
            _ => true,
        },
    }
}

/// Private sink emulation never forwards a writable open to the file system.
pub fn private_sink(flags: u64, name: &[u8]) -> bool {
    flags == 2 && name == b"/dev/null\0"
}

/// A lineage is the sequence of child ordinals starting at a root tag.
/// Reject exhaustion instead of aliasing two logical threads.
pub const fn child(parent: u64, ordinal: u64) -> Option<u64> {
    if parent == 0 || parent >> 56 != 0 || ordinal == 0 || ordinal > 255 {
        return None;
    }
    Some((parent << 8) | ordinal)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn additions_and_effectful_variants_are_closed() {
        for n in 0..=LIMIT as u64 {
            if matches!(effect(n), Effect::Refuse | Effect::Unknown) {
                assert!(!permits(n, 0, 0, 0, 0));
            }
        }
        for n in [
            35, 38, 66, 68, 122, 168, 198, 203, 221, 281, 499, HELLO, REJECT,
        ] {
            assert!(!permits(n, 1, 0, 0, 0));
        }
        assert!(permits(24, 6, 1, 0, 0));
        assert!(!permits(24, 1, 2, 0, 0));
        assert!(!permits(24, 6, 3, 0, 0));
        assert!(!permits(24, 6, 0, 1, 0));
        assert!(private_sink(2, b"/dev/null\0"));
        assert!(!private_sink(2, b"/dev/nullx"));
        assert!(!private_sink(2, b"/tmp/file\0"));
        assert!(!private_sink(66, b"/dev/null\0"));
        assert!(permits(56, 0, 0, 0x80000, 0));
        for flags in [1, 2, 64, 512, 1024, 0x400000] {
            assert!(!permits(56, 0, 0, flags, 0));
        }
        assert!(permits(25, 1, 4, 1, 0));
        assert!(permits(25, 0, 4, 0x8000, 0));
        assert!(permits(25, 2, 4, 0xffff_ffff_0000_0800, 0));
        assert!(!permits(25, 4, 4, 1, 0));
        assert!(!permits(25, 1, 4, 0x400, 0));
        assert!(permits(25, 2, 4, 0x401, 0));
        assert!(!permits(25, 0, 4, 0x401, 0));
        assert!(!permits(25, 3, 4, 0x401, 0));
        assert_eq!(effect(TID), Effect::ProcessId);
        assert!(permits(TID, u64::MAX, 0, 0, 0));
        assert!(permits(155, 0, 0, 0, 0));
        assert!(!permits(155, 234, 0, 0, 0));
        assert!(permits(25, 4, 2, 1, 0));
        assert!(!permits(25, 4, 2, 3, 0));
        assert!(!permits(25, 4, 0, 0, 0));
        assert!(permits(64, 1, 0, 0, 0));
        assert!(!permits(64, 3, 0, 0, 0));
        assert!(permits(222, 0, 0, 1, 1));
        assert!(!permits(222, 0, 0, 1, 0x21));
        assert!(!permits(222, 0, 0, 3, 1));
        assert!(!permits(169, 0, 1, 0, 0));
        assert!(!permits(261, 0, 0, 1, 0));
    }

    #[test]
    fn thread_names_do_not_depend_on_other_parents() {
        let a = child(1, 1).unwrap();
        let b = child(1, 2).unwrap();
        assert_ne!(child(a, 2), child(b, 1));
        assert_eq!(child(a, 2), Some(0x10102));
        assert_eq!(child(1 << 56, 1), None);
        assert_eq!(child(1, 256), None);
    }
}
