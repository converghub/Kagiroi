//! Linux policy values the libOS answers (stages B1 and C1,
//! `image/values.rs`): the rules, tested on the host. None needs a fact only
//! the Kernel holds.
//!
//! - `uname`: constant names. The node name is the one the image's
//!   `/etc/hosts` maps to the loopback addresses
//!   (`scripts/build_compat_rootfs.py`).
//! - `gettimeofday`: the libOS's `CLOCK_REALTIME` (stage M, `clock.rs`; the
//!   epoch is the Kernel's), converted to microseconds; the timezone is zero.
//! - RLIMIT_NOFILE uses the caller's descriptor allocation bounds. The
//!   initial soft limit fits a select set. The hard ceiling preserves
//!   the wider range available to poll users. A launch profile can only
//!   narrow the inherited limits. RLIMIT_DATA uses the private-memory
//!   ceiling. Other limits report the unbounded pair.
//! - Scheduler calls (stage C1): `sched_yield` is the CPU's yield hint and a
//!   round trip through the Kernel, as the Kernel's call was;
//!   `sched_setattr` and `sched_getattr` change nothing and report one
//!   normal policy. `sched_setaffinity` selects online CPUs from the
//!   caller's own allocation. `getcpu` samples the running CPU.
//!   `sched_getaffinity` reports the effective mask (the own-resource
//!   facts, 675) in one word, and `sysinfo` the uptime and the frame
//!   allocator's pages in `struct sysinfo`; the Kernel keeps the facts and no
//!   Linux layout.
//! - `getrandom` (stage C1): bytes of the Kernel's generator (the own-process
//!   random call), at most `GETRANDOM_MAX_BYTES` a call.
//! - `sync`, `flock` and the thread names of `prctl` (stage C2): no lock
//!   is held and nothing is flushed or named; the Kernel answered the same
//!   checks and kept nothing either.
//! - `getrusage` (claude-c1): the caller's CPU time as `ru_utime` from the
//!   libOS's CPU-time clock of the process (`RUSAGE_SELF`) or the thread
//!   (`RUSAGE_THREAD`), the CPU time the Kernel charged (stage M); zero when
//!   the sample is refused. Children,
//!   system time, memory and the event counters are zero: the personality
//!   keeps none of them. A runtime (Bun's `process.cpuUsage()`) ends the
//!   whole program on ENOSYS here. `times` is the same CPU time in clock
//!   ticks and returns those since the counter's zero.
//! - `rseq`, `set_robust_list` and `get_robust_list` (stage C1): the
//!   registrations are only recorded (`thread_registry`); nothing walks a
//!   robust list or restarts a sequence. The CPU an rseq area reports is
//!   `RSEQ_CURRENT_CPU`, one Linux CPU domain.

pub const RLIMIT_DATA: u64 = 2;
pub const RLIMIT_NOFILE: u64 = 7;
pub const RLIM_INFINITY: u64 = u64::MAX;
/// Unprofiled upper ceiling, retained for applications that raise the soft limit.
pub const NOFILE_LIMIT: u64 = 1 << 20;
/// One Linux fd_set. The initial soft limit fits a single set.
pub const SELECT_MAX: usize = 1024;

pub const fn initial_descriptors() -> [u64; 2] {
    [SELECT_MAX as u64, rlimit(RLIMIT_NOFILE)[1]]
}

/// Applying a launch profile may lower the inherited pair, never increase it.
pub fn narrow_descriptors(old: [u64; 2], profile: [u64; 2]) -> [u64; 2] {
    [old[0].min(profile[0]), old[1].min(profile[1])]
}

/// Reapplying a launch ceiling must preserve a soft limit explicitly
/// raised within that ceiling, including across a change of image.
pub fn descriptor_transition(old: [u64; 2], profile: [u64; 2]) -> Option<[u64; 2]> {
    (old[1] > profile[1]).then(|| narrow_descriptors(old, profile))
}

/// `getrusage` who: the calling process, its waited-for children, the
/// calling thread.
pub const RUSAGE_SELF: i64 = 0;
pub const RUSAGE_CHILDREN: i64 = -1;
pub const RUSAGE_THREAD: i64 = 1;
/// `struct rusage` on AArch64: two timevals, then fourteen longs.
pub const RUSAGE_BYTES: usize = 144;
/// The CPU-time clocks `getrusage` samples.
pub const CLOCK_PROCESS_CPUTIME_ID: u64 = 2;
pub const CLOCK_THREAD_CPUTIME_ID: u64 = 3;

/// What `getrusage` reports for a `who`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RusageWho {
    /// The CPU time of this clock (`clock.rs`).
    Clock(u64),
    /// The waited-for children: zero.
    Children,
    /// An unknown `who` (EINVAL).
    Invalid,
}

pub const fn rusage_who(who: i64) -> RusageWho {
    match who {
        RUSAGE_SELF => RusageWho::Clock(CLOCK_PROCESS_CPUTIME_ID),
        RUSAGE_THREAD => RusageWho::Clock(CLOCK_THREAD_CPUTIME_ID),
        RUSAGE_CHILDREN => RusageWho::Children,
        _ => RusageWho::Invalid,
    }
}

/// The `struct rusage` reported for `cpu_ns` nanoseconds of CPU time (as
/// user time; the personality cannot split user from system time).
pub const fn rusage(cpu_ns: i64) -> [u8; RUSAGE_BYTES] {
    let mut out = [0u8; RUSAGE_BYTES];
    let ns = if cpu_ns < 0 { 0 } else { cpu_ns };
    let seconds = (ns / 1_000_000_000).to_le_bytes();
    let micros = ((ns % 1_000_000_000) / 1_000).to_le_bytes();
    let mut i = 0;
    while i < 8 {
        out[i] = seconds[i];
        out[8 + i] = micros[i];
        i += 1;
    }
    out
}

/// preadv2 and pwritev2 (claude-c1): with no flags they are readv and
/// writev at the current position (`pos` -1) and preadv and pwritev at
/// another one; the personality honours no `RWF_*` flag, so any flag is
/// EOPNOTSUPP, as Linux answers a flag a file does not support (callers then
/// fall back to the plain calls).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VectorIo {
    Current,
    At(u64),
    Unsupported,
}

pub const fn vector_io2(pos: u64, flags: u64) -> VectorIo {
    if flags != 0 {
        VectorIo::Unsupported
    } else if pos == u64::MAX {
        VectorIo::Current
    } else {
        VectorIo::At(pos)
    }
}

/// The extended-attribute reads (loop-fixes 12-09): getxattr, lgetxattr,
/// fgetxattr, listxattr, llistxattr and flistxattr. Kagiroi's file systems
/// keep no extended attributes, so once the file is found (the same lookup a
/// stat makes: `lstat` for the `l` forms, `fstat` for the `f` forms) a name is
/// never there (ENODATA, as Linux answers a missing attribute) and a list is
/// empty (0 bytes). `ls -l` asks for the ACL attributes this way and shows
/// nothing for ENODATA. Setting and removing stay the Kernel's (ENOSYS).
pub const NR_GETXATTR: u64 = 8;
pub const NR_LGETXATTR: u64 = 9;
pub const NR_FGETXATTR: u64 = 10;
pub const NR_LISTXATTR: u64 = 11;
pub const NR_LLISTXATTR: u64 = 12;
pub const NR_FLISTXATTR: u64 = 13;
pub const ENODATA: i64 = 61;

/// How an extended-attribute read finds its file first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XattrLookup {
    /// stat of the path (symbolic links followed).
    Path,
    /// lstat of the path.
    Link,
    /// fstat of the descriptor.
    Fd,
}

/// The lookup of an extended-attribute read, or `None` for another number.
pub const fn xattr_lookup(nr: u64) -> Option<XattrLookup> {
    match nr {
        NR_GETXATTR | NR_LISTXATTR => Some(XattrLookup::Path),
        NR_LGETXATTR | NR_LLISTXATTR => Some(XattrLookup::Link),
        NR_FGETXATTR | NR_FLISTXATTR => Some(XattrLookup::Fd),
        _ => None,
    }
}

/// The answer of extended-attribute read `nr` whose lookup answered
/// `found` (0, or the lookup's negative errno, which is the answer).
pub const fn xattr_answer(nr: u64, found: i64) -> i64 {
    if found < 0 {
        found
    } else {
        match nr {
            NR_GETXATTR | NR_LGETXATTR | NR_FGETXATTR => -ENODATA,
            _ => 0,
        }
    }
}

/// Bytes of one `struct utsname` field, and of the whole structure.
pub const UTS_FIELD_BYTES: usize = 65;
pub const UTSNAME_BYTES: usize = 6 * UTS_FIELD_BYTES;
/// sysname, nodename, release, version, machine, domainname.
pub const UTS_FIELDS: [&[u8]; 6] = [
    b"Linux",
    b"kagiroi",
    b"6.1.0-kagiroi",
    b"#1",
    b"aarch64",
    b"",
];

/// The `struct utsname` the personality reports.
pub const fn utsname() -> [u8; UTSNAME_BYTES] {
    let mut out = [0u8; UTSNAME_BYTES];
    let mut field = 0;
    while field < UTS_FIELDS.len() {
        let name = UTS_FIELDS[field];
        let mut i = 0;
        // Each field keeps its terminating NUL.
        while i < name.len() && i < UTS_FIELD_BYTES - 1 {
            out[field * UTS_FIELD_BYTES + i] = name[i];
            i += 1;
        }
        field += 1;
    }
    out
}

/// The personality's static upper bounds. Live descriptor and data
/// limits are read from their owners.
pub const fn rlimit(resource: u64) -> [u64; 2] {
    if resource == RLIMIT_NOFILE {
        [NOFILE_LIMIT; 2]
    } else {
        [RLIM_INFINITY; 2]
    }
}

/// Whether a new (soft, hard) limit may replace one: Linux's EINVAL for a
/// soft limit above the hard one, whatever the resource.
pub const fn limit_valid(pair: [u64; 2]) -> bool {
    pair[0] <= pair[1]
}

/// The `tv_usec` of a `timeval` for the `tv_nsec` of a `timespec`.
pub const fn microseconds(nanoseconds: i64) -> i64 {
    nanoseconds / 1000
}

/// Whether fsync, fdatasync and sync_file_range of a descriptor of this
/// class (`abi::proc_self`) succeed: a file, a directory or a memory file
/// (nothing is flushed); another kind is EINVAL.
pub const fn flushes_class(class: u16) -> bool {
    use abi::proc_self::{
        CLASS_CONTENT_DIR, CLASS_CONTENT_FILE, CLASS_DIR, CLASS_FILE, CLASS_MEMFD, CLASS_WORKSPACE,
    };
    // A workspace description the libOS could not ring for (a barrier a
    // sandboxed process received): its server keeps the bytes (stage 5c-4).
    matches!(
        class,
        CLASS_FILE
            | CLASS_DIR
            | CLASS_MEMFD
            | CLASS_CONTENT_FILE
            | CLASS_CONTENT_DIR
            | CLASS_WORKSPACE
    )
}

/// Bytes of the AArch64 `struct statfs`.
pub const STATFS_BYTES: usize = 120;

/// The `struct statfs` every filesystem reports (stage M; the Kernel's
/// former fixed answer): the ext2/3/4 magic, 4 KiB blocks, 1 GiB with half
/// free, 65,536 inodes with half free, filesystem id 1, names of up to 255
/// bytes and no mount flags.
pub const STATFS: [u8; STATFS_BYTES] = {
    let words: [u64; STATFS_BYTES / 8] = [
        0xEF53, 4096, 262_144, 131_072, 131_072, 65_536, 32_768, 1, 255, 4096, 0, 0, 0, 0, 0,
    ];
    let mut out = [0u8; STATFS_BYTES];
    let mut w = 0;
    while w < words.len() {
        let bytes = words[w].to_le_bytes();
        let mut i = 0;
        while i < 8 {
            out[w * 8 + i] = bytes[i];
            i += 1;
        }
        w += 1;
    }
    out
};

/// Bytes of the CPU mask `sched_setaffinity` reads at most (one word).
pub const AFFINITY_BYTES: usize = 8;

/// The output buffer must accommodate at least one complete word.
pub const fn affinity_output_size(size: u32) -> bool {
    size >= AFFINITY_BYTES as u32 && size.is_multiple_of(AFFINITY_BYTES as u32)
}

/// `posix_fadvise` of an open description: a FIFO has no pages to advise
/// (ESPIPE), then the length and the advice are checked (EINVAL). Advice
/// changes no byte and no answer, so a valid one is accepted and kept
/// nowhere.
pub const fn file_advice(fifo: bool, len: i64, advice: u32) -> i64 {
    const NOREUSE: u32 = 5;
    const ESPIPE: i64 = 29;
    if fifo {
        -ESPIPE
    } else if len < 0 || advice > NOREUSE {
        -(abi::errno::EINVAL as i64)
    } else {
        0
    }
}

/// Nanoseconds of one `clock_t` (USER_HZ is 100 on every Linux).
const TICK_NS: u64 = 10_000_000;

pub const fn clock_ticks(ns: u64) -> u64 {
    ns / TICK_NS
}

/// Bytes of `struct tms`.
pub const TMS_BYTES: usize = 32;

/// The `struct tms` for `cpu_ns` nanoseconds of CPU time: user time, as in
/// `rusage`, and zero for the system time and the children.
pub const fn tms(cpu_ns: u64) -> [u8; TMS_BYTES] {
    let mut out = [0u8; TMS_BYTES];
    let ticks = clock_ticks(cpu_ns).to_le_bytes();
    let mut i = 0;
    while i < ticks.len() {
        out[i] = ticks[i];
        i += 1;
    }
    out
}

/// Bytes of `struct sysinfo` (AArch64).
pub const SYSINFO_BYTES: usize = 112;

/// Linux sysinfo rounds a normalized fractional second up. The existing
/// counter caller supplies a non-zero frequency; no clock is read here.
pub const fn sysinfo_uptime_seconds(ticks: u64, frequency: u64) -> u64 {
    let whole = ticks / frequency;
    // The truncated timespec remainder is non-zero in nanoseconds exactly
    // when the remaining ticks reach one nanosecond, without multiplication.
    let has_nsec = ticks % frequency >= frequency.div_ceil(1_000_000_000);
    whole + has_nsec as u64
}

/// The `struct sysinfo` for an uptime (whole seconds) and the frame
/// allocator's pages: total and free memory in bytes with `mem_unit` 1; no
/// load averages, shared, buffer, swap or high memory, and no process count
/// (the answers the Kernel gave).
pub const fn sysinfo(uptime_secs: u64, total_pages: u64, free_pages: u64) -> [u8; SYSINFO_BYTES] {
    let mut out = [0u8; SYSINFO_BYTES];
    let words = [
        (0, uptime_secs),
        (32, total_pages.saturating_mul(PAGE_BYTES)),
        (40, free_pages.saturating_mul(PAGE_BYTES)),
        (104, 1),
    ];
    let mut w = 0;
    while w < words.len() {
        let (at, value) = words[w];
        let bytes = value.to_le_bytes();
        let mut i = 0;
        // mem_unit is a 32-bit field followed by padding: its high half is zero.
        while i < 8 {
            out[at + i] = bytes[i];
            i += 1;
        }
        w += 1;
    }
    out
}

const PAGE_BYTES: u64 = 4096;

/// Bytes of `struct sched_attr` (`SCHED_ATTR_SIZE_VER1`), and the fewest a
/// `sched_getattr` output may have.
pub const SCHED_ATTR_BYTES: usize = 56;
pub const SCHED_ATTR_MIN_BYTES: u64 = 16;

/// The `struct sched_attr` `sched_getattr` reports for any task: its size,
/// `SCHED_NORMAL`, nice 0 and every other field zero.
pub const fn sched_attr() -> [u8; SCHED_ATTR_BYTES] {
    let mut out = [0u8; SCHED_ATTR_BYTES];
    out[0] = SCHED_ATTR_BYTES as u8;
    out
}

/// The original Linux sched_attr layout has a 48-byte valid prefix.
const LINUX_SCHED_ATTR_V0_BYTES: usize = 48;

/// Prepare the reply for the caller's existing requested prefix. For a
/// normal Linux-sized request the size field is the bytes returned; keep
/// the personality's existing reply for its shorter compatibility sizes.
pub const fn sched_attr_for_size(size: u64) -> [u8; SCHED_ATTR_BYTES] {
    let mut out = sched_attr();
    let len = sched_attr_len(size);
    if len >= LINUX_SCHED_ATTR_V0_BYTES {
        out[0] = len as u8;
    }
    out
}

/// How many bytes a `sched_getattr` of `size` (at least
/// `SCHED_ATTR_MIN_BYTES`) writes.
pub const fn sched_attr_len(size: u64) -> usize {
    if size < SCHED_ATTR_BYTES as u64 {
        size as usize
    } else {
        SCHED_ATTR_BYTES
    }
}

pub const GRND_NONBLOCK: u32 = 1;
pub const GRND_RANDOM: u32 = 2;
pub const GRND_INSECURE: u32 = 4;
/// The most bytes one `getrandom` returns (a shorter answer is a Linux
/// short read; callers that need more call again).
pub const GETRANDOM_MAX_BYTES: u64 = 256;

/// Whether `getrandom` accepts `flags`: only the three known flags, and not
/// `GRND_RANDOM` with `GRND_INSECURE`.
pub const fn getrandom_flags_ok(flags: u32) -> bool {
    flags & !(GRND_NONBLOCK | GRND_RANDOM | GRND_INSECURE) == 0
        && flags & (GRND_INSECURE | GRND_RANDOM) != GRND_INSECURE | GRND_RANDOM
}

/// The bytes one `getrandom` of `len` returns.
pub const fn getrandom_len(len: u64) -> u64 {
    if len < GETRANDOM_MAX_BYTES {
        len
    } else {
        GETRANDOM_MAX_BYTES
    }
}

pub const LOCK_SH: u32 = 1;
pub const LOCK_EX: u32 = 2;
pub const LOCK_NB: u32 = 4;
pub const LOCK_UN: u32 = 8;

/// Whether `flock` accepts `op`: the four known bits, with exactly one of
/// shared, exclusive or unlock beside `LOCK_NB`. The lock is not held: the
/// Kernel accepted the same operations and recorded none.
pub const fn flock_op_ok(op: u32) -> bool {
    op & !(LOCK_SH | LOCK_EX | LOCK_NB | LOCK_UN) == 0
        && matches!(op & !LOCK_NB, LOCK_SH | LOCK_EX | LOCK_UN)
}

pub const PR_SET_NAME: u64 = 15;
pub const PR_GET_NAME: u64 = 16;
/// Bytes of a thread name (`TASK_COMM_LEN`).
pub const TASK_COMM_BYTES: usize = 16;

/// The name `PR_GET_NAME` reports for every thread: the node name, padded
/// with NULs. `PR_SET_NAME` is accepted and names nothing.
pub const fn task_comm() -> [u8; TASK_COMM_BYTES] {
    let name = UTS_FIELDS[1];
    let mut out = [0u8; TASK_COMM_BYTES];
    let mut i = 0;
    while i < name.len() && i < TASK_COMM_BYTES - 1 {
        out[i] = name[i];
        i += 1;
    }
    out
}

pub const RSEQ_FLAG_UNREGISTER: u32 = 1;
/// The shortest rseq area accepted: `cpu_id_start` and `cpu_id`.
pub const RSEQ_MIN_LEN: u32 = 8;
/// `cpu_id` of a registered area, and of one that is no longer registered.
pub const RSEQ_CURRENT_CPU: i32 = 0;
pub const RSEQ_CPU_ID_UNINITIALIZED: i32 = -1;

/// The writes into an rseq area of `len` bytes reporting `cpu`: its first
/// eight bytes (`cpu_id_start`, `cpu_id`), then zero `node_id` (offset 24)
/// and `mm_cid` (offset 28) as far as the area reaches. Each is
/// (offset, bytes, length).
pub const fn rseq_writes(len: u32, cpu: i32) -> [(u64, [u8; 8], usize); 2] {
    let id = cpu.to_le_bytes();
    let ids = [id[0], id[1], id[2], id[3], id[0], id[1], id[2], id[3]];
    let tail = if len >= 32 {
        8
    } else if len >= 28 {
        4
    } else {
        0
    };
    [(0, ids, 8), (24, [0; 8], tail)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extended_attributes_are_never_there_once_the_file_is_found() {
        for (nr, lookup) in [
            (NR_GETXATTR, XattrLookup::Path),
            (NR_LGETXATTR, XattrLookup::Link),
            (NR_FGETXATTR, XattrLookup::Fd),
            (NR_LISTXATTR, XattrLookup::Path),
            (NR_LLISTXATTR, XattrLookup::Link),
            (NR_FLISTXATTR, XattrLookup::Fd),
        ] {
            assert_eq!(xattr_lookup(nr), Some(lookup));
        }
        // setxattr (5..7) and removexattr (14..16) are not these.
        for nr in [5, 6, 7, 14, 15, 16, 79, 80] {
            assert_eq!(xattr_lookup(nr), None);
        }
        assert_eq!(xattr_answer(NR_LGETXATTR, 0), -ENODATA);
        assert_eq!(xattr_answer(NR_FGETXATTR, 0), -ENODATA);
        assert_eq!(xattr_answer(NR_LLISTXATTR, 0), 0);
        // The lookup's error is the answer: a missing file, a bad descriptor.
        assert_eq!(xattr_answer(NR_GETXATTR, -2), -2);
        assert_eq!(xattr_answer(NR_FLISTXATTR, -9), -9);
    }

    #[test]
    fn utsname_keeps_the_former_kernel_answer() {
        let uts = utsname();
        let field = |i: usize| &uts[i * UTS_FIELD_BYTES..(i + 1) * UTS_FIELD_BYTES];
        let text = |i: usize| {
            let f = field(i);
            &f[..f.iter().position(|&b| b == 0).unwrap()]
        };
        assert_eq!(text(0), b"Linux");
        assert_eq!(text(1), b"kagiroi");
        assert_eq!(text(2), b"6.1.0-kagiroi");
        assert_eq!(text(3), b"#1");
        assert_eq!(text(4), b"aarch64");
        assert_eq!(text(5), b"");
        for i in 0..6 {
            assert!(field(i)[text(i).len()..].iter().all(|&b| b == 0));
        }
        assert_eq!(uts.len(), 390);
    }

    #[test]
    fn descriptor_launch_never_reopens_an_inherited_limit() {
        assert_eq!(initial_descriptors(), [1024, 1 << 20]);
        let launch = [1024, 4096];
        assert_eq!(
            descriptor_transition(initial_descriptors(), launch),
            Some(launch)
        );
        assert_eq!(descriptor_transition([2048, 4096], launch), None);
        assert_eq!(descriptor_transition([77, 101], launch), None);
        assert_eq!(descriptor_transition([0, 0], launch), None);
        for old in [[0, 0], [77, 101], [90, 9000], initial_descriptors()] {
            for profile in [[256, 256], [1024, 4096], [1 << 20, 1 << 20]] {
                let new = narrow_descriptors(old, profile);
                assert!(limit_valid(new));
                for i in 0..2 {
                    assert_eq!(new[i], old[i].min(profile[i]));
                }
                assert_eq!(new, narrow_descriptors(new, profile));
            }
        }
    }

    #[test]
    fn the_static_limits_bound_the_initial_request() {
        assert_eq!(rlimit(RLIMIT_NOFILE), [1_048_576, 1_048_576]);
        for resource in (0..=16).chain([99, u64::MAX]) {
            if resource == RLIMIT_DATA || resource == RLIMIT_NOFILE {
                continue;
            }
            assert_eq!(rlimit(resource), [RLIM_INFINITY; 2], "resource {resource}");
        }
        assert!(limit_valid([1, 1]) && limit_valid([0, RLIM_INFINITY]));
        assert!(!limit_valid([2, 1]) && !limit_valid([RLIM_INFINITY, 0]));
    }

    #[test]
    fn only_files_directories_memory_and_workspace_files_flush() {
        use abi::proc_self::*;
        for class in [
            CLASS_FILE,
            CLASS_DIR,
            CLASS_MEMFD,
            CLASS_CONTENT_FILE,
            CLASS_CONTENT_DIR,
            CLASS_WORKSPACE,
        ] {
            assert!(flushes_class(class), "{class}");
        }
        for class in [
            CLASS_OTHER,
            CLASS_PIPE,
            CLASS_SOCKET,
            CLASS_CHAR,
            CLASS_EPOLL,
            CLASS_PIDFD,
            CLASS_INOTIFY,
            CLASS_BELL,
            99,
        ] {
            assert!(!flushes_class(class), "{class}");
        }
    }

    #[test]
    fn statfs_keeps_the_former_kernel_answer_word_for_word() {
        let word = |w: usize| u64::from_le_bytes(STATFS[w * 8..w * 8 + 8].try_into().unwrap());
        assert_eq!(
            (word(0), word(1), word(2), word(3), word(4)),
            (0xEF53, 4096, 262_144, 131_072, 131_072)
        );
        assert_eq!((word(5), word(6)), (65_536, 32_768));
        // f_fsid is two u32 words, [1, 0].
        assert_eq!(STATFS[56..64], [1, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!((word(8), word(9), word(10)), (255, 4096, 0));
        assert!(STATFS[88..].iter().all(|b| *b == 0));
    }

    #[test]
    fn microseconds_truncate_nanoseconds() {
        assert_eq!(microseconds(0), 0);
        assert_eq!(microseconds(999), 0);
        assert_eq!(microseconds(1_000), 1);
        assert_eq!(microseconds(999_999_999), 999_999);
    }

    #[test]
    fn affinity_output_requires_whole_words() {
        for size in [0, 1, 7, 9, 127, u32::MAX] {
            assert!(!affinity_output_size(size));
        }
        for size in [8, 16, 128, 4096] {
            assert!(affinity_output_size(size));
        }
    }

    #[test]
    fn a_mask_is_accepted_for_any_online_cpu_it_names() {
        let affinity_accepted =
            |mask, online| abi::proc_self::cpu_selection_v1(mask, u64::MAX, online).is_some();
        for cpu in 0..64 {
            let mask = 1u64 << cpu;
            assert_eq!(affinity_accepted(mask, 0b1111), cpu < 4);
            assert!(affinity_accepted(mask | 1, 0b1111));
        }
        assert!(affinity_accepted(u64::MAX, 1) && affinity_accepted(0xe, 0xf));
        assert!(!affinity_accepted(0, u64::MAX) && !affinity_accepted(0xe, 1));
    }

    #[test]
    fn file_advice_is_checked_in_the_order_of_linux() {
        let (espipe, einval) = (-29, -22);
        for advice in 0..=5 {
            assert_eq!(file_advice(false, 0, advice), 0);
            assert_eq!(file_advice(false, i64::MAX, advice), 0);
            assert_eq!(file_advice(false, -1, advice), einval);
            assert_eq!(file_advice(true, -1, advice), espipe);
        }
        assert_eq!(file_advice(false, 0, 6), einval);
        assert_eq!(file_advice(false, 0, u32::MAX), einval);
        assert_eq!(file_advice(true, 0, 6), espipe);
    }

    #[test]
    fn process_times_are_whole_ticks_of_user_time() {
        assert_eq!(tms(0), [0; TMS_BYTES]);
        assert_eq!(tms(9_999_999), [0; TMS_BYTES]);
        let bytes = tms(1_239_999_999);
        assert_eq!(u64::from_le_bytes(bytes[..8].try_into().unwrap()), 123);
        assert!(bytes[8..].iter().all(|&b| b == 0), "system and children");
    }

    #[test]
    fn scheduler_answers_keep_the_former_kernel_ones() {
        let attr = sched_attr();
        assert_eq!(u32::from_le_bytes(attr[..4].try_into().unwrap()), 56);
        assert!(attr[4..].iter().all(|&b| b == 0), "SCHED_NORMAL, nice 0");
        assert_eq!(sched_attr_len(16), 16);
        assert_eq!(sched_attr_len(48), 48);
        assert_eq!(sched_attr_len(56), 56);
        assert_eq!(sched_attr_len(u64::MAX), 56);
    }

    #[test]
    fn normal_sched_getattr_size_matches_the_returned_prefix() {
        let full = sched_attr();
        for size in 48..=64 {
            let bytes = sched_attr_for_size(size);
            let len = sched_attr_len(size);
            assert_eq!(
                u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize,
                len
            );
            assert_eq!(&bytes[4..], &full[4..], "size {size}");
        }
        // Keep the existing legacy-personality compatibility for the old
        // shorter requests, independently of Linux's valid V0 prefix.
        for size in SCHED_ATTR_MIN_BYTES..48 {
            assert_eq!(sched_attr_for_size(size), full);
            assert_eq!(sched_attr_len(size), size as usize);
        }
        assert_eq!(sched_attr_for_size(4096), full);
        assert_eq!(sched_attr_len(4096), SCHED_ATTR_BYTES);
    }

    #[test]
    fn sysinfo_uptime_rounds_the_existing_fractional_sample_up() {
        let frequency = 24_000_000;
        for (ticks, seconds) in [
            (0, 0),
            (1, 1),
            (frequency - 1, 1),
            (frequency, 1),
            (frequency + 1, 2),
            (2 * frequency, 2),
            (2 * frequency + 1, 3),
        ] {
            let uptime = sysinfo_uptime_seconds(ticks, frequency);
            assert_eq!(uptime, seconds, "ticks {ticks}");
            let bytes = sysinfo(uptime, 100, 25);
            assert_eq!(u64::from_le_bytes(bytes[..8].try_into().unwrap()), seconds);
            assert_eq!(&bytes[8..], &sysinfo(0, 100, 25)[8..]);
        }
        // A counter tick smaller than one nanosecond is first normalized,
        // as for Linux's timespec, before the fractional-second rounding.
        assert_eq!(sysinfo_uptime_seconds(1, 4_000_000_000), 0);
        assert_eq!(sysinfo_uptime_seconds(4, 4_000_000_000), 1);
    }

    #[test]
    fn sysinfo_keeps_the_former_kernel_layout() {
        let info = sysinfo(42, 0x1_0000, 0x8000);
        let word = |at: usize| u64::from_le_bytes(info[at..at + 8].try_into().unwrap());
        assert_eq!(word(0), 42);
        assert_eq!(word(32), 0x1_0000 * 4096);
        assert_eq!(word(40), 0x8000 * 4096);
        assert_eq!(u32::from_le_bytes(info[104..108].try_into().unwrap()), 1);
        for at in (8..32)
            .step_by(8)
            .chain((48..104).step_by(8))
            .chain([104 + 4])
        {
            assert!(info[at..at + 4].iter().all(|&b| b == 0), "{at}");
        }
        assert_eq!(info.len(), 112);
    }

    #[test]
    fn getrandom_flags_and_length() {
        for flags in [0, 1, 2, 3, 4, 5] {
            assert!(getrandom_flags_ok(flags), "{flags}");
        }
        for flags in [6, 7, 8, 0x10, 1 << 31] {
            assert!(!getrandom_flags_ok(flags), "{flags}");
        }
        assert_eq!(getrandom_len(0), 0);
        assert_eq!(getrandom_len(16), 16);
        assert_eq!(getrandom_len(256), 256);
        assert_eq!(getrandom_len(300), 256);
        assert_eq!(getrandom_len(u64::MAX), 256);
    }

    #[test]
    fn flock_operations_and_thread_names_keep_the_former_kernel_answers() {
        for op in [1, 2, 8, 5, 6, 12] {
            assert!(flock_op_ok(op), "{op}");
        }
        for op in [0, 3, 4, 7, 9, 10, 0x10, 0x11, u32::MAX] {
            assert!(!flock_op_ok(op), "{op}");
        }
        assert_eq!(&task_comm(), b"kagiroi\0\0\0\0\0\0\0\0\0");
    }

    #[test]
    fn getrusage_reports_cpu_time_as_user_time_and_zero_elsewhere() {
        assert_eq!(
            rusage_who(RUSAGE_SELF),
            RusageWho::Clock(CLOCK_PROCESS_CPUTIME_ID)
        );
        assert_eq!(
            rusage_who(RUSAGE_THREAD),
            RusageWho::Clock(CLOCK_THREAD_CPUTIME_ID)
        );
        assert_eq!(rusage_who(RUSAGE_CHILDREN), RusageWho::Children);
        assert_eq!(rusage_who(2), RusageWho::Invalid);
        assert_eq!(rusage_who(-2), RusageWho::Invalid);
        let usage = rusage(3_250_000_999);
        assert_eq!(u64::from_le_bytes(usage[0..8].try_into().unwrap()), 3);
        assert_eq!(
            u64::from_le_bytes(usage[8..16].try_into().unwrap()),
            250_000
        );
        assert!(usage[16..].iter().all(|b| *b == 0));
        assert!(rusage(-5).iter().all(|b| *b == 0));
        assert_eq!(rusage(0), [0u8; RUSAGE_BYTES]);
    }

    #[test]
    fn preadv2_and_pwritev2_without_flags_are_the_plain_vector_calls() {
        assert_eq!(vector_io2(u64::MAX, 0), VectorIo::Current);
        assert_eq!(vector_io2(0, 0), VectorIo::At(0));
        assert_eq!(vector_io2(4096, 0), VectorIo::At(4096));
        // RWF_HIPRI, RWF_DSYNC, RWF_SYNC, RWF_NOWAIT, RWF_APPEND.
        for flag in [1, 2, 4, 8, 0x10] {
            assert_eq!(vector_io2(u64::MAX, flag), VectorIo::Unsupported);
        }
    }

    #[test]
    fn rseq_writes_reach_as_far_as_the_area() {
        let [(at, ids, n), (tail_at, zero, tail)] = rseq_writes(32, RSEQ_CURRENT_CPU);
        assert_eq!(
            (at, ids, n, tail_at, zero, tail),
            (0, [0; 8], 8, 24, [0; 8], 8)
        );
        assert_eq!(rseq_writes(28, 0)[1].2, 4);
        assert_eq!(rseq_writes(27, 0)[1].2, 0);
        assert_eq!(rseq_writes(8, 0)[1].2, 0);
        assert_eq!(
            rseq_writes(32, RSEQ_CPU_ID_UNINITIALIZED)[0].1,
            [0xff; 8],
            "unregistered: cpu_id_start and cpu_id are -1"
        );
    }
}
