//! Same-address-space Linux libOS (FD-table migration, plan A, stage 0b).
//!
//! The image loader (IOOS `prepare_linux_elf_layout`) maps this image at a
//! fixed address in every AArch64 Linux execution it builds, writes a
//! [`LibosConfigV1`] at the start of the data segment and enters the image
//! instead of the dynamic linker. The libOS registers the experimental SVC
//! redirect (`SYS_EXO_SVC_REDIRECT_V1`) for the calls it owns and continues at
//! the original entry with the stack untouched. The entry exits with status
//! 126 if the configuration, final text permissions or redirect is unavailable.
//!
//! This library holds the parts both sides share (the configuration contract)
//! and the pure rules the image applies, so they are tested on the host.
#![cfg_attr(not(test), no_std)]

/// Link address of the image (see `linker.ld`): the top 1 MiB of the Linux
/// break area, which starts at `0x3_3000_0000` (the Kernel's `HEAP_BASE`) and
/// ends at the Linux mmap base (`0x3_3200_0000`). A break that reaches the
/// image fails like any break into a mapped range.
pub const LINUX_LIBOS_BASE_V1: u64 = 0x3_31F0_0000;
/// The image must end before the Linux mmap base.
pub const LINUX_LIBOS_LIMIT_V1: u64 = 0x3_3200_0000;

pub const LIBOS_CONFIG_MAGIC_V1: u64 = u64::from_le_bytes(*b"KGLIBOS1");
pub const LIBOS_CONFIG_VERSION_V1: u32 = 1;
/// Register the redirect and own the selected calls.
pub const LIBOS_FLAG_ACTIVE_V1: u32 = 1 << 0;
/// Rewrite call sites in libc (only until a Linux syscall filter is installed).
pub const LIBOS_FLAG_PATCH_V1: u32 = 1 << 1;
/// The image replaces another one (exec): look for the libOS hand-off note.
pub const LIBOS_FLAG_EXEC_V1: u32 = 1 << 2;
pub const LIBOS_FLAGS_KNOWN_V1: u32 =
    LIBOS_FLAG_ACTIVE_V1 | LIBOS_FLAG_PATCH_V1 | LIBOS_FLAG_EXEC_V1;

/// Written by the loader at the start of the image's data segment before the
/// execution is published. The image reads it once at entry.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LibosConfigV1 {
    pub magic: u64,
    pub version: u32,
    pub flags: u32,
    pub reserved: [u64; 6],
}

impl LibosConfigV1 {
    pub const fn new(flags: u32) -> Self {
        Self {
            magic: LIBOS_CONFIG_MAGIC_V1,
            version: LIBOS_CONFIG_VERSION_V1,
            flags,
            reserved: [0; 6],
        }
    }

    /// Flags the image acts on; a malformed configuration acts on none.
    pub const fn effective_flags(&self) -> u32 {
        if self.magic != LIBOS_CONFIG_MAGIC_V1
            || self.version != LIBOS_CONFIG_VERSION_V1
            || self.flags & !LIBOS_FLAGS_KNOWN_V1 != 0
        {
            return 0;
        }
        let flags = self.flags;
        // Rewriting call sites is only meaningful for an active libOS.
        if flags & LIBOS_FLAG_ACTIVE_V1 == 0 {
            0
        } else {
            flags
        }
    }

    /// Finish the initial loader's temporary write access before dispatch.
    /// The configuration is the first object after the page-aligned text.
    /// An exec image already has final permissions and may inherit a filter.
    pub fn activate_text(
        &self,
        start: u64,
        end: u64,
        protect: impl FnOnce(u64, u64, u32) -> i64,
    ) -> Option<u32> {
        let flags = self.effective_flags();
        if flags == 0
            || start != LINUX_LIBOS_BASE_V1
            || start >= end
            || end & 4095 != 0
            || end >= LINUX_LIBOS_LIMIT_V1
        {
            return None;
        }
        let rx = abi::linux_memory::PROT_READ | abi::linux_memory::PROT_EXEC;
        if flags & LIBOS_FLAG_EXEC_V1 == 0 && protect(start, end - start, rx) != 0 {
            return None;
        }
        Some(flags)
    }

    pub fn to_bytes(&self) -> [u8; core::mem::size_of::<LibosConfigV1>()] {
        let mut out = [0u8; core::mem::size_of::<LibosConfigV1>()];
        out[0..8].copy_from_slice(&self.magic.to_le_bytes());
        out[8..12].copy_from_slice(&self.version.to_le_bytes());
        out[12..16].copy_from_slice(&self.flags.to_le_bytes());
        for (i, word) in self.reserved.iter().enumerate() {
            out[16 + i * 8..24 + i * 8].copy_from_slice(&word.to_le_bytes());
        }
        out
    }
}

pub const AT_NULL: u64 = 0;
pub const AT_PHDR: u64 = 3;
pub const AT_PHNUM: u64 = 5;
pub const AT_BASE: u64 = 7;
pub const AT_ENTRY: u64 = 9;
/// The executable's path name (`own_image`).
pub const AT_EXECFN: u64 = 31;
/// The vDSO's ELF header (its `__kernel_rt_sigreturn` returns from a handler).
pub const AT_SYSINFO_EHDR: u64 = 33;

/// Index (in words from the initial stack pointer) of the first auxv pair:
/// `argc`, `argv[argc]`, NULL, `envp...`, NULL, then the pairs.
/// `words(i)` reads the i-th word of the initial stack; `limit` bounds the scan.
pub fn auxv_start(words: impl Fn(usize) -> u64, limit: usize) -> Option<usize> {
    let argc = usize::try_from(words(0)).ok()?;
    let mut i = argc.checked_add(2)?; // argc, argv..., NULL
    if i >= limit || words(i - 1) != 0 {
        return None;
    }
    while words(i) != 0 {
        i += 1;
        if i >= limit {
            return None;
        }
    }
    let start = i + 1;
    (start < limit).then_some(start)
}

/// Word index of the value of `key` in the auxv starting at `start`.
pub fn auxv_value_index(
    words: impl Fn(usize) -> u64,
    start: usize,
    limit: usize,
    key: u64,
) -> Option<usize> {
    let mut i = start;
    while i + 1 < limit {
        let k = words(i);
        if k == AT_NULL {
            return None;
        }
        if k == key {
            return Some(i + 1);
        }
        i += 2;
    }
    None
}

/// Where the execution continues after the libOS entry: the dynamic linker's
/// entry when there is one (`AT_BASE` plus its ELF `e_entry`), else `AT_ENTRY`.
pub const fn original_entry(at_base: u64, interp_e_entry: u64, at_entry: u64) -> u64 {
    if at_base != 0 {
        at_base.wrapping_add(interp_e_entry)
    } else {
        at_entry
    }
}

/// `b` from `from` to `to`, or `None` when out of the ±128 MiB reach or unaligned.
pub const fn encode_branch(from: u64, to: u64) -> Option<u32> {
    let delta = to.wrapping_sub(from) as i64;
    if delta % 4 != 0 || delta < -(1 << 27) || delta >= (1 << 27) {
        return None;
    }
    Some(0x1400_0000 | (((delta >> 2) as u32) & 0x03ff_ffff))
}

/// The `svc #0` instruction.
pub const SVC0: u32 = 0xd400_0001;

/// Largest eventfd counter value.
pub const EVENTFD_MAX: u64 = u64::MAX - 1;
pub const EAGAIN: i64 = 11;
pub const EINVAL: i64 = 22;

/// Counter after an eventfd `write` of `value`, or the errno: `u64::MAX` is
/// invalid, and a value that would pass `EVENTFD_MAX` cannot be added now.
/// `counter` comes from a page other processes may write: any value is
/// accepted, and one past `EVENTFD_MAX` only refuses the write.
pub const fn eventfd_after_write(counter: u64, value: u64) -> Result<u64, i64> {
    if value == u64::MAX {
        return Err(EINVAL);
    }
    if counter > EVENTFD_MAX || value > EVENTFD_MAX - counter {
        return Err(EAGAIN);
    }
    Ok(counter + value)
}

/// `(value read, counter after)` for an eventfd `read`, or `None` while the
/// counter is zero. A semaphore eventfd hands out one at a time.
pub const fn eventfd_read(counter: u64, semaphore: bool) -> Option<(u64, u64)> {
    if counter == 0 {
        None
    } else if semaphore {
        Some((1, counter - 1))
    } else {
        Some((counter, 0))
    }
}

pub mod child_wait;
pub mod clock;
pub mod credentials;
pub mod demand;
pub mod descriptor;
#[cfg(test)]
#[path = "image/numbers.rs"]
mod descriptor_pages;
pub mod file_sync;
pub mod files_name;
pub mod futex;
pub mod image_batch;
pub mod inet;
pub mod interfaces;
pub mod jail;
pub mod linux_values;
pub mod loader;
pub mod own_image;
pub mod proc_self;
pub mod process_group;
pub mod projection;
pub mod recipe;
pub mod recovery;
pub mod refusal;
pub mod refusal_ledger;
pub mod reopen;
pub mod run_names;
pub mod signal_frame;
pub mod signal_wait;
pub mod standard_terminal;
pub mod statx;
pub mod thread_registry;
pub mod timer_object;
pub mod transfer;
pub mod uevent;
pub mod vma;
pub mod watch;
pub mod watched_memory;

/// Linux control messages (`cmsghdr`, AArch64 layout: 8-byte length, level,
/// type, data aligned to 8).
pub mod cmsg {
    pub const HEADER: usize = 16;

    pub const fn align(len: usize) -> usize {
        (len + 7) & !7
    }

    fn read_u64(bytes: &[u8], at: usize) -> u64 {
        let mut word = [0u8; 8];
        word.copy_from_slice(&bytes[at..at + 8]);
        u64::from_le_bytes(word)
    }

    fn read_i32(bytes: &[u8], at: usize) -> i32 {
        let mut word = [0u8; 4];
        word.copy_from_slice(&bytes[at..at + 4]);
        i32::from_le_bytes(word)
    }

    /// Calls `f(level, type, data)` for each message; stops at a malformed header.
    pub fn each(control: &[u8], mut f: impl FnMut(i32, i32, &[u8])) {
        let mut at = 0;
        while at + HEADER <= control.len() {
            let len = read_u64(control, at) as usize;
            if len < HEADER || len > control.len() - at {
                return;
            }
            f(
                read_i32(control, at + 8),
                read_i32(control, at + 12),
                &control[at + HEADER..at + len],
            );
            at += align(len);
        }
    }

    /// Appends one message at `*used`; false (nothing written) when it does not fit.
    pub fn push(out: &mut [u8], used: &mut usize, level: i32, kind: i32, data: &[u8]) -> bool {
        let len = HEADER + data.len();
        if len > out.len() - (*used).min(out.len()) {
            return false;
        }
        out[*used..*used + 8].copy_from_slice(&(len as u64).to_le_bytes());
        out[*used + 8..*used + 12].copy_from_slice(&level.to_le_bytes());
        out[*used + 12..*used + 16].copy_from_slice(&kind.to_le_bytes());
        out[*used + HEADER..*used + len].copy_from_slice(data);
        let end = (*used + align(len)).min(out.len());
        out[*used + len..end].fill(0);
        *used = end;
        true
    }

    /// The `i`-th file descriptor of SCM_RIGHTS data.
    pub fn fd_at(data: &[u8], i: usize) -> i32 {
        read_i32(data, 4 * i)
    }
}

/// `/dev/random` and `/dev/urandom` (stage 2b): the checks and the
/// metadata of the Kernel's former character device, applied by the image.
pub mod random_device {
    pub const MINOR_NULL: u8 = 3;
    pub const MINOR_ZERO: u8 = 5;
    pub const MINOR_RANDOM: u8 = 8;
    pub const MINOR_URANDOM: u8 = 9;
    pub const ENOTDIR: i64 = 20;
    pub const EEXIST: i64 = 17;
    pub const EINVAL: i64 = 22;
    pub const EACCES: i64 = 13;
    pub const O_ACCMODE: u32 = 3;
    pub const O_RDONLY: u32 = 0;
    pub const O_WRONLY: u32 = 1;
    pub const O_CREAT: u32 = 0x40;
    pub const O_EXCL: u32 = 0x80;
    pub const O_NOCTTY: u32 = 0x100;
    pub const O_TRUNC: u32 = 0x200;
    pub const O_APPEND: u32 = 0x400;
    pub const O_NONBLOCK: u32 = 0x800;
    pub const O_DIRECTORY: u32 = 0x4000;
    pub const O_NOFOLLOW: u32 = 0x8000;
    pub const O_LARGEFILE: u32 = 0x2_0000;
    pub const O_CLOEXEC: u32 = 0x8_0000;
    pub const O_PATH: u32 = 0x20_0000;
    pub const AT_SYMLINK_NOFOLLOW: u64 = 0x100;
    pub const AT_EACCESS: u64 = 0x200;
    pub const AT_NO_AUTOMOUNT: u64 = 0x800;
    pub const AT_EMPTY_PATH: u64 = 0x1000;
    /// Bytes one read or write moves at most (as the Kernel's device did).
    pub const TRANSFER_MAX: usize = 256;

    /// The device an absolute path names exactly (`path` without its NUL).
    pub fn minor(path: &[u8]) -> Option<u8> {
        match path {
            b"/dev/null" => Some(MINOR_NULL),
            b"/dev/zero" => Some(MINOR_ZERO),
            b"/dev/random" => Some(MINOR_RANDOM),
            b"/dev/urandom" => Some(MINOR_URANDOM),
            _ => None,
        }
    }

    /// The status flags an open keeps, or the error the device's open gave.
    pub fn open_flags(flags: u32) -> Result<u32, i64> {
        let known = O_ACCMODE
            | O_PATH
            | O_CLOEXEC
            | O_NONBLOCK
            | O_LARGEFILE
            | O_NOFOLLOW
            | O_TRUNC
            | O_APPEND
            | O_CREAT
            | O_EXCL
            | O_NOCTTY;
        if flags & O_DIRECTORY != 0 {
            return Err(-ENOTDIR);
        }
        if flags & (O_CREAT | O_EXCL) == O_CREAT | O_EXCL {
            return Err(-EEXIST);
        }
        if flags & !known != 0 || flags & O_ACCMODE == O_ACCMODE {
            return Err(-EINVAL);
        }
        Ok(if flags & O_PATH != 0 {
            flags & (O_PATH | O_NOFOLLOW)
        } else {
            flags & !(O_TRUNC | O_CREAT | O_EXCL | O_CLOEXEC)
        })
    }

    pub fn can_read(flags: u32) -> bool {
        flags & O_PATH == 0 && flags & O_ACCMODE != O_WRONLY
    }

    pub fn can_write(flags: u32) -> bool {
        flags & O_PATH == 0 && flags & O_ACCMODE != O_RDONLY
    }

    /// A memory device (`/dev/null`, `/dev/zero`): the libOS's where the
    /// Kernel's boot filesystem refuses to change its empty file (EROFS) or
    /// has none; the random devices where the Kernel has none or keeps `/dev`.
    pub fn is_memory(minor: u8) -> bool {
        matches!(minor, MINOR_NULL | MINOR_ZERO)
    }

    /// Whether the device answers a path call the Kernel answered `ret`.
    /// The boot image's `/dev/null` and `/dev/zero` are empty regular files:
    /// the Kernel's success for them is the image's file, not the device.
    pub fn serves(minor: u8, ret: i64) -> bool {
        const ENOENT: i64 = 2;
        const EROFS: i64 = 30;
        if ret >= 0 {
            return is_memory(minor);
        }
        match -ret {
            ENOENT => true,
            EACCES => !is_memory(minor),
            EROFS => is_memory(minor),
            _ => false,
        }
    }

    /// faccessat (`flags` 0) and faccessat2 on the device.
    pub fn access(mode: u64, flags: u64, faccessat2: bool) -> i64 {
        let known = AT_EMPTY_PATH | AT_SYMLINK_NOFOLLOW | AT_EACCESS;
        if mode & !7 != 0 || (faccessat2 && flags & !known != 0) {
            -EINVAL
        } else if mode & 1 != 0 {
            -EACCES
        } else {
            0
        }
    }

    /// Whether newfstatat accepts `flags` (the device's metadata).
    pub fn stat_flags_ok(flags: u64) -> bool {
        flags & !(AT_EMPTY_PATH | AT_SYMLINK_NOFOLLOW | AT_NO_AUTOMOUNT) == 0
    }

    /// The arm64 `struct stat` of the device.
    pub fn stat(minor: u8) -> [u8; 128] {
        let mut st = [0u8; 128];
        st[8..16].copy_from_slice(&u64::from(minor).to_le_bytes()); // st_ino
        st[16..20].copy_from_slice(&0o020666u32.to_le_bytes()); // st_mode
        st[20..24].copy_from_slice(&1u32.to_le_bytes()); // st_nlink
        st[32..40].copy_from_slice(&(0x100 | u64::from(minor)).to_le_bytes()); // st_rdev 1:minor
        st[56..60].copy_from_slice(&4096u32.to_le_bytes()); // st_blksize
        st
    }
}

/// Readiness of the libOS's objects under epoll, ppoll and pselect6
/// (stage 4a, `image/epoll.rs`): the rules the image applies, tested on the
/// host. Every input may come from a page other processes write; no value
/// panics or leaves its range.
pub mod wait_rules {
    use core::sync::atomic::Ordering;

    use super::EVENTFD_MAX;

    pub const EPOLLIN: u32 = 0x001;
    pub const EPOLLPRI: u32 = 0x002;
    pub const EPOLLOUT: u32 = 0x004;
    pub const EPOLLERR: u32 = 0x008;
    pub const EPOLLHUP: u32 = 0x010;
    pub const EPOLLRDHUP: u32 = 0x2000;
    pub const EPOLLEXCLUSIVE: u32 = 1 << 28;
    pub const EPOLLONESHOT: u32 = 1 << 30;
    pub const EPOLLET: u32 = 1 << 31;
    pub const EPOLL_CTL_ADD: u64 = 1;
    pub const EPOLL_CTL_DEL: u64 = 2;
    pub const EPOLL_CTL_MOD: u64 = 3;
    /// The even key is a public number in the full descriptor namespace.
    /// A temporary reduction of the soft bound does not close old numbers.
    pub fn kernel_number(key: u64) -> Option<u64> {
        (key & 1 == 0 && key >> 1 < super::linux_values::NOFILE_LIMIT).then_some(key >> 1)
    }

    /// A slot is either free, live with a count of users, or retiring with
    /// a count that includes the closer until it has left the number lock.
    /// Only the last retiring user owns the pins, handles and mapping.
    #[derive(Default)]
    pub struct SetLease(core::sync::atomic::AtomicU32);

    impl SetLease {
        const LIVE: u32 = 1 << 31;
        const DYING: u32 = 1 << 30;
        const COUNT: u32 = Self::DYING - 1;

        pub const fn new() -> Self {
            Self(core::sync::atomic::AtomicU32::new(0))
        }

        pub fn free(&self) -> bool {
            self.0.load(Ordering::Acquire) == 0
        }

        pub fn live(&self) -> bool {
            self.0.load(Ordering::Acquire) & Self::LIVE != 0
        }

        /// The publisher owns a free slot under the number lock.
        pub fn publish(&self) {
            self.0.store(Self::LIVE, Ordering::Release);
        }

        pub fn enter(&self) -> bool {
            self.0
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |word| {
                    // Reserve one count for the closer.
                    (word & Self::LIVE != 0 && word & Self::COUNT < Self::COUNT - 1)
                        .then(|| word + 1)
                })
                .is_ok()
        }

        /// After the last number and loan go away under the number lock,
        /// no new user can join. The closer also holds one use.
        pub fn retire(&self) -> bool {
            self.0
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |word| {
                    (word & Self::LIVE != 0).then(|| Self::DYING | ((word & Self::COUNT) + 1))
                })
                .is_ok()
        }

        /// Only a successful entrant or the closer can call this. A
        /// retiring slot stays unavailable throughout final cleanup.
        pub fn leave(&self) -> bool {
            self.0.fetch_sub(1, Ordering::AcqRel) == Self::DYING + 1
        }

        pub fn finish(&self) {
            self.0.store(0, Ordering::Release);
        }

        /// The private copy has no users. A retirement interrupted in
        /// the parent must drain the child's remaining local holds too.
        pub fn after_fork(&self) -> bool {
            self.0.fetch_and(!Self::COUNT, Ordering::AcqRel) & Self::DYING != 0
        }
    }

    /// A shared child can use an unchanged inherited number. Its private
    /// close or replacement cannot invalidate the parent's registration.
    #[derive(Clone, Copy)]
    pub enum NumberView {
        Local,
        Child(Option<u64>),
    }

    impl NumberView {
        pub fn visible(self, n: u64) -> bool {
            match self {
                Self::Local => true,
                Self::Child(original) => original == Some(n),
            }
        }

        pub fn owns_close(self) -> bool {
            matches!(self, Self::Local)
        }
    }

    /// The low generation byte alone wraps after 256 slot reuses.
    /// The page revision also changes on MOD, including data-only MOD.
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub struct Registration {
        pub tag: u32,
        pub key: u64,
    }

    impl Registration {
        pub fn current(self, found: Self, armed: u64, observed: u64) -> bool {
            self.tag & (1 << 31) != 0 && self == found && armed == observed
        }

        /// Only a hint for finding a public alias of a shared object.
        /// The retained reader must also match the full object key.
        pub const fn alias_hint(self) -> u64 {
            ((self.tag & 0x3fff_ff00) >> 8) as u64
        }

        /// A Kernel row in a wait carries its own full descriptor number.
        /// A bell or an eventfd registration cannot stand in for it.
        pub fn kernel_row(self, fd: i32, generation: u8) -> bool {
            fd >= 0
                && self.tag == ((1 << 31) | u32::from(generation))
                && self.key == (fd as u64) << 1
        }
    }

    /// One waiter announces each event object once, independently of the
    /// number of pollfd rows, aliases and epoll registrations naming it.
    /// Each row still gets its own requested mask and its own ready count.
    pub struct Announcements<const N: usize> {
        keys: [u64; N],
        active: [bool; N],
        high: usize,
    }

    impl<const N: usize> Announcements<N> {
        pub const fn new() -> Self {
            Self {
                keys: [0; N],
                active: [false; N],
                high: 0,
            }
        }

        pub fn arm(&mut self, index: u16, enroll: impl FnOnce(u16) -> Option<u64>) {
            let i = index as usize;
            if i < N
                && !self.active[i]
                && let Some(key) = enroll(index)
            {
                self.keys[i] = key;
                self.active[i] = true;
                self.high = self.high.max(i + 1);
            }
        }

        pub fn disarm(&mut self, mut withdraw: impl FnMut(u16, u64)) {
            for i in 0..self.high {
                if self.active[i] {
                    withdraw(i as u16, self.keys[i]);
                    self.active[i] = false;
                }
            }
            self.high = 0;
        }
    }

    impl<const N: usize> Default for Announcements<N> {
        fn default() -> Self {
            Self::new()
        }
    }

    /// The key of a native entry already contains the descriptor.
    /// An event object has an odd key shared by all of its aliases.
    /// Retain the number separately in bits 8..30 of a registration's
    /// tag, leaving the generation and publication state intact.
    pub fn registration_number(key: u64, fd: u64) -> Option<u32> {
        if key & 1 == 0 {
            Some(0)
        } else {
            (fd < 1 << 22).then_some((fd as u32) << 8)
        }
    }

    pub fn same_registration(tag: u32, found: u64, wanted: u64, fd: u64) -> bool {
        found == wanted && registration_number(wanted, fd) == Some(tag & 0x3fff_ff00)
    }
    pub const EINVAL: i64 = 22;
    /// `poll` bits (the same values as the epoll ones they share).
    pub const POLLIN: u32 = 0x001;
    pub const POLLOUT: u32 = 0x004;
    pub const POLLERR: u32 = 0x008;
    pub const POLLHUP: u32 = 0x010;
    pub const POLLNVAL: u32 = 0x020;

    /// The Kernel's check of an epoll_ctl event mask (`validate_epoll_ctl_user_events`):
    /// a libOS object answers the same masks the Kernel's descriptors do.
    pub const fn ctl_events_valid(op: u64, events: u32) -> bool {
        let user = EPOLLIN
            | EPOLLPRI
            | EPOLLOUT
            | EPOLLERR
            | EPOLLHUP
            | EPOLLRDHUP
            | EPOLLEXCLUSIVE
            | EPOLLONESHOT
            | EPOLLET;
        events & !user == 0
            && (events & EPOLLEXCLUSIVE == 0 || op == EPOLL_CTL_ADD)
            && events & (EPOLLEXCLUSIVE | EPOLLONESHOT) != EPOLLEXCLUSIVE | EPOLLONESHOT
    }

    /// An eventfd's readiness for its counter (Linux `eventfd_poll`): readable
    /// while non-zero, writable below the largest value, an error at
    /// `u64::MAX` (only a sharer writing the page reaches it).
    pub const fn eventfd_ready(counter: u64) -> u32 {
        let mut ready = 0;
        if counter != 0 {
            ready |= EPOLLIN;
        }
        if counter < EVENTFD_MAX {
            ready |= EPOLLOUT;
        }
        if counter == u64::MAX {
            ready |= EPOLLERR;
        }
        ready
    }

    /// The write and read generations of an object, as an entry records them.
    pub const fn generations(wseq: u32, rseq: u32) -> u64 {
        ((wseq as u64) << 32) | rseq as u64
    }

    /// What an epoll entry reports now, or `None`. `events` is the
    /// application's registration, `ready` the object's readiness, `fresh`
    /// whether the entry was added or modified since it last reported, `seen`
    /// the generations it last reported and `now` the current ones. Level
    /// triggered entries report while ready; an edge-triggered one reports a
    /// write (readable) or a read (writable) it has not reported, as Linux
    /// queues an entry on each wake-up; errors and hang-ups always report.
    pub const fn report(events: u32, ready: u32, fresh: bool, seen: u64, now: u64) -> Option<u32> {
        let interest =
            (events & (EPOLLIN | EPOLLPRI | EPOLLOUT | EPOLLRDHUP)) | EPOLLERR | EPOLLHUP;
        let bits = ready & interest;
        if bits == 0 {
            return None;
        }
        if events & EPOLLET == 0 || fresh || bits & (EPOLLERR | EPOLLHUP) != 0 {
            return Some(bits);
        }
        let written = (seen >> 32) as u32 != (now >> 32) as u32;
        let read = seen as u32 != now as u32;
        if (written && bits & EPOLLIN != 0) || (read && bits & EPOLLOUT != 0) {
            Some(bits)
        } else {
            None
        }
    }

    /// What an arming wants of a Kernel object for poll or epoll `events`
    /// (`abi::poll_arm::WANT_*`): the epoll and poll bits share their values.
    pub const fn want_of(events: u32) -> u16 {
        use abi::poll_arm::{READY_READ_END_V1, READY_READ_V1, READY_URGENT_V1, READY_WRITE_V1};
        let mut want = 0;
        if events & EPOLLIN != 0 {
            want |= READY_READ_V1;
        }
        if events & EPOLLOUT != 0 {
            want |= READY_WRITE_V1;
        }
        if events & EPOLLRDHUP != 0 {
            want |= READY_READ_END_V1;
        }
        if events & EPOLLPRI != 0 {
            want |= READY_URGENT_V1;
        }
        want
    }

    /// The poll (and epoll) bits of the Kernel's readiness facts.
    pub const fn bits_of(ready: u16) -> u32 {
        use abi::poll_arm::*;
        let pairs = [
            (READY_READ_V1, EPOLLIN),
            (READY_WRITE_V1, EPOLLOUT),
            (READY_HUP_V1, EPOLLHUP),
            (READY_ERR_V1, EPOLLERR),
            (READY_READ_END_V1, EPOLLRDHUP),
            (READY_URGENT_V1, EPOLLPRI),
            (READY_CLOSED_V1, POLLNVAL),
        ];
        let mut bits = 0;
        let mut i = 0;
        while i < pairs.len() {
            if ready & pairs[i].0 != 0 {
                bits |= pairs[i].1;
            }
            i += 1;
        }
        bits
    }

    /// A zero-byte datagram is still readable, as is the end of a stream.
    /// A refused atomic write can still leave room for a shorter write.
    pub const fn channel_not_ready(info: &abi::channel::QueryV1, bit: u32) -> bool {
        use abi::channel::{PEER_RECEIVES_V1, PEER_SENDS_V1, RECV_RECORD_V1};
        match bit {
            EPOLLIN => {
                info.queued == 0
                    && info.next_flags & RECV_RECORD_V1 == 0
                    && info.peer & PEER_SENDS_V1 != 0
            }
            EPOLLOUT => info.room == 0 && info.peer & PEER_RECEIVES_V1 != 0,
            _ => false,
        }
    }

    /// What an epoll entry on a Kernel object remembers of it: the poll bits
    /// it had when last judged (low 16 bits), how many of the unread bytes
    /// the entry knows (24) and how often a send found no room (24).
    const SEEN_BITS: u64 = 0xffff;
    const SEEN_UNREAD: u64 = 0xff_ffff << 16;
    const SEEN_FULL: u64 = 1 << 40;
    const _: () = assert!(abi::channel::MAX_CAPACITY_V1 <= SEEN_UNREAD >> 16);

    pub const fn seen_unread(seen: u64) -> u64 {
        (seen & SEEN_UNREAD) >> 16
    }

    /// `bytes` of what waited were received.
    pub const fn after_receive(seen: u64, bytes: u64) -> u64 {
        seen & !SEEN_UNREAD | seen_unread(seen).saturating_sub(bytes) << 16
    }

    /// Nothing waits, or something came: whatever is readable next is new.
    pub const fn after_drain(seen: u64) -> u64 {
        seen & !(SEEN_UNREAD | EPOLLIN as u64)
    }

    /// A send found no room: room is new. Counted, so that a scan already in
    /// flight cannot put the stale level back.
    pub const fn after_full(seen: u64) -> u64 {
        seen.wrapping_add(SEEN_FULL) & !(EPOLLOUT as u64)
    }

    /// Nothing the entry wants was ready.
    pub const fn nothing_ready(seen: u64) -> u64 {
        seen & !(SEEN_UNREAD | SEEN_BITS)
    }

    /// The word after a judgment of `ready` with `unread` bytes waiting;
    /// `None` when a send found no room since the scan began at `start`.
    pub const fn sampled_level(start: u64, seen: u64, ready: u32, unread: u64) -> Option<u64> {
        if start / SEEN_FULL != seen / SEEN_FULL {
            return None;
        }
        Some(nothing_ready(seen) | (unread << 16) & SEEN_UNREAD | ready as u64 & SEEN_BITS)
    }

    /// An edge-triggered entry on a channel: `ready` as the channel is now,
    /// and what of it the entry has reported. Every transfer is an edge, also
    /// with others unread, as Linux has it: the Kernel tells levels, so the
    /// unread bytes are compared with those the entry knows. `refused`: one
    /// more than the room a message sent whole found too small (0: none was);
    /// an edge comes with more room.
    pub const fn channel_edges(
        info: &abi::channel::QueryV1,
        ready: u32,
        seen: u64,
        refused: u32,
    ) -> (u32, u32) {
        let mut last = seen as u32 & SEEN_BITS as u32;
        if info.queued != seen_unread(seen) {
            last &= !EPOLLIN;
        }
        if refused != 0 && info.room >= refused as u64 {
            last &= !EPOLLOUT;
        }
        if channel_not_ready(info, EPOLLIN) {
            (ready & !EPOLLIN, last)
        } else {
            (ready, last)
        }
    }

    /// What an epoll entry on a Kernel object reports now, or `None`:
    /// `ready` are the object's poll bits, `last` those the entry has
    /// reported. A level-triggered entry reports while ready; an
    /// edge-triggered one all that is ready when one bit is new (a hang-up
    /// and an error too are told once), and once after it was added or
    /// modified.
    pub const fn level_report(events: u32, ready: u32, fresh: bool, last: u32) -> Option<u32> {
        let interest =
            (events & (EPOLLIN | EPOLLPRI | EPOLLOUT | EPOLLRDHUP)) | EPOLLERR | EPOLLHUP;
        let bits = ready & interest;
        if bits != 0 && (events & EPOLLET == 0 || fresh || bits & !last != 0) {
            Some(bits)
        } else {
            None
        }
    }

    /// An outer EPOLLET interest remembers the inner revision it reported.
    /// A MOD can rearm a consumed ONESHOT between two outer scans without
    /// either scan seeing an empty inner set. Only an actual ready entry
    /// can make the changed revision reportable.
    pub const fn nested_report(
        events: u32,
        ready: bool,
        fresh: bool,
        seen: u64,
        revision: u64,
    ) -> Option<u32> {
        let bits = if ready { EPOLLIN } else { 0 };
        level_report(events, bits, fresh || seen != revision, EPOLLIN)
    }

    /// Whether a level-triggered reader of the doorbell may need its byte:
    /// an entry that reports readability while the counter is non-zero.
    pub const fn keeps_doorbell(events: u32, disabled: bool) -> bool {
        events & EPOLLET == 0 && events & EPOLLIN != 0 && !disabled
    }

    /// `poll` revents of an object for the requested `events` (errors and
    /// hang-ups are always reported).
    pub const fn poll_revents(requested: u16, ready: u32) -> u16 {
        (ready & (requested as u32 | POLLERR | POLLHUP)) as u16
    }

    /// `select` sets an object belongs to: (readable, writable, exceptional).
    pub const fn select_ready(ready: u32) -> (bool, bool, bool) {
        (
            ready & (EPOLLIN | EPOLLHUP | EPOLLERR) != 0,
            ready & (EPOLLOUT | EPOLLERR) != 0,
            ready & EPOLLPRI != 0,
        )
    }

    /// Kernel epoll data of a libOS handle: a tag no application pointer or
    /// small token has, the set's identity, the entry's generation and its
    /// slot.
    pub const TOKEN_TAG: u64 = 0x4b47_4550;

    pub const fn token(set: u16, generation: u8, slot: u8) -> u64 {
        (TOKEN_TAG << 32) | ((set as u64) << 16) | ((generation as u64) << 8) | slot as u64
    }

    /// `(generation, slot)` of a token of set `set`; `None` for an
    /// application's data or another set's token. The slot is checked
    /// against `slots` (the Kernel's data of a shared epoll set may come
    /// from another process).
    pub const fn untoken(data: u64, set: u16, slots: usize) -> Option<(u8, u8)> {
        if data >> 32 != TOKEN_TAG || (data >> 16) as u16 != set || (data & 0xff) as usize >= slots
        {
            return None;
        }
        Some(((data >> 8) as u8, data as u8))
    }

    /// Whether `data` is a libOS token at all (of any set).
    pub const fn is_token(data: u64) -> bool {
        data >> 32 == TOKEN_TAG
    }

    /// epoll_pwait2's timespec timeout as epoll_pwait's milliseconds,
    /// rounded up (a wait is never shorter than asked), at most `i32::MAX`.
    /// `None`: an invalid timespec (EINVAL). A null timeout is -1 (no
    /// limit) and is the caller's to pass.
    pub const fn pwait2_timeout_ms(sec: i64, nsec: i64) -> Option<i64> {
        if sec < 0 || nsec < 0 || nsec >= 1_000_000_000 {
            return None;
        }
        let ms = sec
            .saturating_mul(1000)
            .saturating_add((nsec + 999_999) / 1_000_000);
        Some(if ms > i32::MAX as i64 {
            i32::MAX as i64
        } else {
            ms
        })
    }

    /// A deadline `timeout_ms` after `now` on a counter of `freq` ticks a
    /// second; `None` waits without end (a negative timeout).
    pub const fn deadline_ms(now: u64, freq: u64, timeout_ms: i64) -> Option<u64> {
        if timeout_ms < 0 {
            return None;
        }
        Some(now.saturating_add((timeout_ms as u64).saturating_mul(freq) / 1000))
    }

    /// A deadline from a `timespec` of `sec`, `nsec` (`None`: no timeout).
    pub const fn deadline_ts(now: u64, freq: u64, sec: i64, nsec: i64) -> Option<u64> {
        if sec < 0 || nsec < 0 {
            return None;
        }
        let whole = (sec as u64).saturating_mul(freq);
        let part = (nsec as u64 % 1_000_000_000).saturating_mul(freq) / 1_000_000_000;
        Some(now.saturating_add(whole).saturating_add(part))
    }

    /// Milliseconds left until `deadline`, rounded up (0 once it passed).
    pub const fn left_ms(now: u64, deadline: u64, freq: u64) -> i32 {
        if now >= deadline || freq == 0 {
            return 0;
        }
        let ticks = deadline - now;
        let ms = (ticks as u128 * 1000).div_ceil(freq as u128);
        if ms > i32::MAX as u128 {
            i32::MAX
        } else {
            ms as i32
        }
    }

    /// `(sec, nsec)` left until `deadline`.
    pub const fn left_ts(now: u64, deadline: u64, freq: u64) -> (i64, i64) {
        if now >= deadline || freq == 0 {
            return (0, 0);
        }
        let ticks = deadline - now;
        let sec = ticks / freq;
        let nsec = ((ticks % freq) as u128 * 1_000_000_000 / freq as u128) as i64;
        (sec as i64, nsec)
    }

    /// Bit `fd` of an `fd_set` held as 64-bit words.
    pub fn fd_isset(words: &[u64], fd: usize) -> bool {
        words
            .get(fd / 64)
            .is_some_and(|w| (w >> (fd % 64)) & 1 != 0)
    }

    pub fn fd_put(words: &mut [u64], fd: usize, on: bool) {
        if let Some(w) = words.get_mut(fd / 64) {
            if on {
                *w |= 1 << (fd % 64);
            } else {
                *w &= !(1 << (fd % 64));
            }
        }
    }
}

/// clone and clone3 issued by the libOS (stage 3a, `image/clone.rs`).
pub mod clone {
    pub const NR_CLONE: u64 = 220;
    pub const NR_CLONE3: u64 = 435;
    pub const CLONE_VM: u64 = 0x100;
    /// Shares the filesystem context (root, cwd, umask) with the child.
    pub const CLONE_FS: u64 = 0x200;
    pub const CLONE_VFORK: u64 = 0x4000;
    pub const CLONE_THREAD: u64 = 0x1_0000;
    pub const CLONE_SETTLS: u64 = 0x8_0000;
    /// `struct clone_args` bytes up to and including `tls` (CLONE_ARGS_SIZE_VER0).
    pub const CLONE3_ARGS_MIN: u64 = 64;
    /// PSTATE bits a frame the libOS rebuilds carries (the Kernel takes the
    /// others from the current entry).
    pub const NZCV: u64 = 0xf000_0000;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    #[repr(u32)]
    pub enum Kind {
        /// A thread of the same process: same memory, same descriptor table.
        Thread = 1,
        /// A new process that shares this memory until it execs or exits
        /// (CLONE_VM without CLONE_THREAD: vfork, posix_spawn), with a copy
        /// of the descriptor table.
        SharedMemory = 2,
        /// A new process with a copy of this memory and of the descriptor
        /// table (fork, and CLONE_VFORK alone).
        Copy = 3,
    }

    impl Kind {
        pub const fn from_word(word: u32) -> Option<Self> {
            match word {
                1 => Some(Self::Thread),
                2 => Some(Self::SharedMemory),
                3 => Some(Self::Copy),
                _ => None,
            }
        }
    }

    /// Device stand-ins (including the console) are created with memfd.
    /// The class alone never creates a device marker.
    pub fn inherited_device(class: Option<u16>) -> bool {
        class == Some(abi::proc_self::CLASS_MEMFD)
    }

    /// No matching channel means this child must resolve the number anew.
    pub fn inherited_channel(old: u8, current: Option<u8>, option: u8) -> Option<u8> {
        current.map(|kind| if old & !option == kind { old } else { kind })
    }

    /// A shared child may run on a small slice of its parent's live frame
    /// (musl posix_spawn). Use a private work area for the libOS handler.
    /// A nested redirect must not reset a stack that is already in use.
    pub const VFORK_WORK_BYTES: u64 = 128 * 1024;

    pub const fn work_sp(base: u64, sp: u64) -> u64 {
        if base == 0 || sp.wrapping_sub(base) <= VFORK_WORK_BYTES {
            sp
        } else {
            base + VFORK_WORK_BYTES
        }
    }

    /// What a clone with `flags` creates. The Kernel decides whether it
    /// accepts the call; a refused call creates nothing of any kind.
    pub const fn kind(flags: u64) -> Kind {
        if flags & CLONE_THREAD != 0 {
            Kind::Thread
        } else if flags & CLONE_VM != 0 {
            Kind::SharedMemory
        } else {
            Kind::Copy
        }
    }
}

/// A child that shares its parent's memory keeps, per descriptor number, how
/// its own table differs from the parent's (`image/clone.rs`): unchanged, no
/// longer the libOS's, or a copy of another number of the parent's view.
pub mod child_view {
    pub const FREE: u32 = 0;
    pub const BUSY: u32 = 1;
    pub const LIVE: u32 = 2;

    /// Try each entry once. Another child may depend on this caller
    /// returning to its application, so waiting for a free slot can deadlock.
    pub fn claim_entry<'a>(
        mut states: impl Iterator<Item = &'a core::sync::atomic::AtomicU32>,
    ) -> Result<usize, isize> {
        use core::sync::atomic::Ordering;
        states
            .position(|state| {
                state
                    .compare_exchange(FREE, BUSY, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            })
            .ok_or(abi::errno::EAGAIN)
    }

    pub const UNCHANGED: u16 = 0;
    pub const GONE: u16 = 1;

    /// The word for a number that now refers to what `source` refers to in
    /// the parent's view (`None`: to nothing of the libOS's).
    pub fn alias(source: Option<u64>, limit: usize) -> u16 {
        match source {
            Some(m) if (m as usize) < limit && m < u64::from(u16::MAX - 2) => m as u16 + 2,
            _ => GONE,
        }
    }

    /// The parent-view number whose libOS state number `n` has, if any.
    pub const fn resolve(word: u16, n: u64) -> Option<u64> {
        match word {
            UNCHANGED => Some(n),
            GONE => None,
            w => Some((w - 2) as u64),
        }
    }

    // The high bit separates device markers from event indices. The top
    // byte of a device word is its presence bit and seven-bit minor. Its
    // eight status bits fit in the low byte. The all-ones entry remains
    // empty because open_flags rejects access mode 3 for these devices.
    pub const DEVICE_TAG: u16 = 1 << 15;
    const DEVICE_BITS: [u32; 8] = {
        use super::random_device::*;
        [
            1,
            2,
            O_NOCTTY,
            O_APPEND,
            O_NONBLOCK,
            O_NOFOLLOW,
            O_LARGEFILE,
            O_PATH,
        ]
    };

    fn pack_device(word: u32) -> u16 {
        if word >> 31 == 0 || word & 3 == 3 {
            return u16::MAX;
        }
        let mut value = ((word >> 16) & 0xff00) as u16;
        let mut rest = word & 0x00ff_ffff;
        for (i, bit) in DEVICE_BITS.into_iter().enumerate() {
            if rest & bit != 0 {
                rest &= !bit;
                value |= 1 << i;
            }
        }
        if rest == 0 { value } else { u16::MAX }
    }

    fn unpack_device(value: u16) -> Option<u32> {
        if value & DEVICE_TAG == 0 || value & 3 == 3 {
            return None;
        }
        let mut word = u32::from(value & 0xff00) << 16;
        for (i, bit) in DEVICE_BITS.into_iter().enumerate() {
            if value & (1 << i) != 0 {
                word |= bit;
            }
        }
        Some(word)
    }

    /// A child resolves aliases against its own copy of the original
    /// number-to-object map, including holes. Each entry holds either
    /// an event index, a device marker or neither, in the same 16 bits.
    pub struct EventNumbers<const N: usize>([core::sync::atomic::AtomicU16; N]);

    impl<const N: usize> EventNumbers<N> {
        #[cfg(test)]
        pub fn empty() -> Self {
            Self([const { core::sync::atomic::AtomicU16::new(u16::MAX) }; N])
        }

        pub fn capture(&self, source: &[core::sync::atomic::AtomicU16; N]) {
            use core::sync::atomic::Ordering;
            for (dest, src) in self.0.iter().zip(source) {
                dest.store(src.load(Ordering::Acquire), Ordering::Relaxed);
            }
        }

        /// Overlay only holes in a newly captured event map. In particular
        /// a parent that later adopts a device cannot fill a child's hole.
        pub fn capture_devices(&self, source: &[core::sync::atomic::AtomicU32; N]) {
            use core::sync::atomic::Ordering;
            for (dest, src) in self.0.iter().zip(source) {
                let word = src.load(Ordering::Acquire);
                if word != 0 && dest.load(Ordering::Relaxed) == u16::MAX {
                    dest.store(pack_device(word), Ordering::Relaxed);
                }
            }
        }

        /// A descriptor may have changed between the issuer's copy and
        /// clone. Use the actual child's table only to reject stale marks.
        pub fn check_devices(&self, mut class: impl FnMut(u64) -> Option<u16>) {
            use core::sync::atomic::Ordering;
            for (index, slot) in self.0.iter().enumerate() {
                let entry = slot.load(Ordering::Acquire);
                if entry >= DEVICE_TAG
                    && entry != u16::MAX
                    && !super::clone::inherited_device(class(index as u64))
                {
                    slot.store(u16::MAX, Ordering::Release);
                }
            }
        }

        fn entry(&self, original: u64) -> Option<&core::sync::atomic::AtomicU16> {
            self.0.get(usize::try_from(original).ok()?)
        }

        pub fn index(&self, original: u64) -> Option<u16> {
            use core::sync::atomic::Ordering;
            let value = self.entry(original)?.load(Ordering::Acquire);
            (value < DEVICE_TAG).then_some(value)
        }

        pub fn device(&self, original: u64) -> Option<u32> {
            use core::sync::atomic::Ordering;
            unpack_device(self.entry(original)?.load(Ordering::Acquire))
        }
    }

    /// Keep the counter's page and the child's own descriptor numbers
    /// together, independent of later changes to the parent's table.
    /// Page zero cannot be a libOS allocation.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Event {
        pub page: u64,
        pub writer: i32,
        pub memory: i32,
        pub handle: i32,
    }

    pub struct EventSlot {
        page: core::sync::atomic::AtomicU64,
        ends: [core::sync::atomic::AtomicI32; 3],
    }

    impl EventSlot {
        #[cfg(test)]
        pub fn empty() -> Self {
            Self {
                page: core::sync::atomic::AtomicU64::new(0),
                ends: [const { core::sync::atomic::AtomicI32::new(-1) }; 3],
            }
        }

        /// Only at the start of the entry, before publishing its view.
        pub fn set(&self, event: Option<Event>) {
            use core::sync::atomic::Ordering;
            if let Some(event) = event {
                let ends = [event.writer, event.memory, event.handle];
                for (slot, n) in self.ends.iter().zip(ends) {
                    slot.store(n, Ordering::Relaxed);
                }
                self.page.store(event.page, Ordering::Release);
            } else {
                self.page.store(0, Ordering::Release);
            }
        }

        pub fn get(&self) -> Option<Event> {
            use core::sync::atomic::Ordering;
            let page = self.page.load(Ordering::Acquire);
            (page != 0).then(|| Event {
                page,
                writer: self.ends[0].load(Ordering::Acquire),
                memory: self.ends[1].load(Ordering::Acquire),
                handle: self.ends[2].load(Ordering::Acquire),
            })
        }

        pub fn contains(&self, fd: i32) -> bool {
            use core::sync::atomic::Ordering;
            fd >= 0
                && self.page.load(Ordering::Acquire) != 0
                && self
                    .ends
                    .iter()
                    .any(|end| end.load(Ordering::Acquire) == fd)
        }

        /// One child owns the view. A failed dup3 must not get here.
        pub fn relocated(&self, old: i32, new: i32) {
            use core::sync::atomic::Ordering;
            if self.contains(old) && new >= 0 {
                for end in &self.ends {
                    if end.load(Ordering::Acquire) == old {
                        end.store(new, Ordering::Release);
                    }
                }
            }
        }
    }

    /// The same four bytes cover suspended issuers and operations that
    /// still use the page after dropping the table lock. Neither counts as
    /// a public number or an epoll registration.
    #[derive(Clone, Copy, Debug, Default)]
    pub struct EventLoans {
        children: u16,
        users: u16,
    }

    impl EventLoans {
        pub const CHILDREN: usize = u16::BITS as usize;
        pub const EMPTY: Self = Self {
            children: 0,
            users: 0,
        };

        pub fn retain(&mut self, bit: u32) {
            debug_assert!(bit <= u16::MAX as u32);
            self.children |= bit as u16;
        }

        /// A private fork inherits neither sibling views nor operations
        /// on other threads.
        pub fn after_fork(&mut self) -> bool {
            let held = !self.idle(0, 0);
            *self = Self::EMPTY;
            held
        }

        /// Child releases cannot consume an operation on another thread.
        pub fn release(&mut self, mask: u32) -> bool {
            let held = self.children & mask as u16 != 0;
            self.children &= !(mask as u16);
            held
        }

        pub fn begin_use(&mut self) -> bool {
            let Some(next) = self.users.checked_add(1) else {
                return false;
            };
            self.users = next;
            true
        }

        pub fn end_use(&mut self) -> bool {
            let Some(next) = self.users.checked_sub(1) else {
                return false;
            };
            self.users = next;
            true
        }

        pub fn idle(self, numbers: u32, pins: u32) -> bool {
            self.children == 0 && self.users == 0 && numbers == 0 && pins == 0
        }

        /// Detach just the retained reader when public numbers still own
        /// the rest of the object, and no registration or operation needs it.
        pub fn reader_idle(self, numbers: u32, pins: u32) -> bool {
            numbers != 0 && self.idle(0, pins)
        }
    }
}

/// The fd operations of a workspace descriptor over the compatibility
/// connection (stages 5a, 5b-1 and 5b-2, `image/direct.rs`): what the libOS
/// keeps per number, which calls it may ask for, and how it reads the
/// Kernel's ring answer and the server's response.
pub mod direct_read {
    use abi::compat_connection as ring;
    use core::sync::atomic::AtomicU32;

    pub const NR_FCNTL: u64 = 25;
    pub const NR_FSTATFS: u64 = 44;
    pub const NR_FTRUNCATE: u64 = 46;
    pub const NR_FALLOCATE: u64 = 47;
    pub const NR_COPY_FILE_RANGE: u64 = 285;
    pub const NR_GETDENTS64: u64 = abi::linux_descriptor::NR_GETDENTS64 as u64;
    pub const NR_LSEEK: u64 = 62;
    pub const NR_READ: u64 = 63;
    pub const NR_WRITE: u64 = 64;
    pub const NR_READV: u64 = 65;
    pub const NR_WRITEV: u64 = 66;
    pub const NR_PREAD64: u64 = ring::AARCH64_PREAD64_NR_V1 as u64;
    pub const NR_PWRITE64: u64 = 68;
    pub const NR_READLINKAT: u64 = 78;
    pub const NR_NEWFSTATAT: u64 = 79;
    pub const NR_FSTAT: u64 = 80;
    pub const NR_FSYNC: u64 = 82;
    pub const NR_FDATASYNC: u64 = 83;
    pub const NR_STATX: u64 = 291;
    pub const NR_FACCESSAT2: u64 = 439;
    pub const AT_EMPTY_PATH: u64 = 0x1000;
    /// Linux's `IOV_MAX`: a longer vector is EINVAL.
    pub const IOV_MAX: u64 = 1024;
    /// What the Kernel's projection carried of a buffer it could not take
    /// whole (`abi::linux_workspace::IO_CHUNK`): after a fault the same call
    /// is tried once more with this prefix.
    pub const FAULT_PREFIX: usize = abi::linux_workspace::IO_CHUNK;

    const EAGAIN: i64 = 11;
    const EBUSY: i64 = 16;
    const EACCES: i64 = 13;
    const EBADF: i64 = 9;
    const EEXIST: i64 = 17;
    const EFAULT: i64 = 14;
    const EINVAL: i64 = 22;
    const ENOENT: i64 = 2;
    const ENOSPC: i64 = 28;
    const EPERM: i64 = 1;
    const ESTALE: i64 = 116;

    /// The server owns a bound file's bytes. Linux copy_file_range has
    /// descriptors in x0 and x2, whereas fallocate has an offset in x2.
    /// Leave the original call intact when neither file is bound.
    pub fn range_refusal(
        nr: u64,
        first: u64,
        third: u64,
        reference: impl Fn(u64) -> Option<u64>,
    ) -> Option<i64> {
        const EXDEV: i64 = 18;
        match nr {
            NR_COPY_FILE_RANGE if reference(first).is_some() || reference(third).is_some() => {
                Some(-EXDEV)
            }
            NR_FALLOCATE if reference(first).is_some() => Some(-(abi::errno::EOPNOTSUPP as i64)),
            _ => None,
        }
    }

    /// Per number: a candidate for adoption, not bound, or `reference + 1`.
    /// A number the libOS queried right after its open, a duplicate of one,
    /// or an adopted one is bound.
    pub struct Cached;

    impl Cached {
        /// Only low numbers have a durable hint. Higher numbers must be
        /// queried on each call, including after dup3, close and exec. A
        /// caller-owned word lets them use exactly the ordinary adoption
        /// and rebind rules without aliasing any other descriptor's hint.
        pub fn entry<'a>(
            table: &'a [AtomicU32],
            number: u64,
            local: &'a mut AtomicU32,
        ) -> Option<&'a AtomicU32> {
            if number > i32::MAX as u64 {
                return None;
            }
            Some(match table.get(number as usize) {
                Some(entry) => entry,
                None => {
                    *local.get_mut() = Self::CANDIDATE;
                    local
                }
            })
        }

        /// Not asked about in this image: a number it inherited (fork, exec)
        /// or received (SCM_RIGHTS) may be a workspace description its
        /// connection does not bind yet. Its first fd operation adopts it
        /// (stage 5b-2). Every number of a new image starts so.
        pub const CANDIDATE: u32 = 0;
        /// The ordinary call: a number known not to be a description the
        /// server binds (closed and reused, a pipe, a boot file, refused).
        pub const NOT_BOUND: u32 = 1;
        const REFERENCE: u32 = (1 << 29) - 1;

        /// A reference that does not fit the word is treated as not bound.
        pub const fn bound(reference: u64) -> u32 {
            if reference == 0 || reference >= (Self::REFERENCE - 1) as u64 {
                Self::NOT_BOUND
            } else {
                reference as u32 + 1
            }
        }

        pub const fn reference(cached: u32) -> Option<u64> {
            let value = cached & Self::REFERENCE;
            if value > Self::NOT_BOUND {
                Some(value as u64 - 1)
            } else {
                None
            }
        }

        /// A fork child's word for its parent's number: a description bound
        /// on the parent's connection is the child's to adopt on its own.
        pub const fn inherited(cached: u32) -> u32 {
            if cached == Self::CANDIDATE || Self::reference(cached).is_some() {
                Self::CANDIDATE
            } else {
                Self::NOT_BOUND
            }
        }

        /// The word of a duplicate (dup, dup3, F_DUPFD) of a number with
        /// this word: the same description, bound or still a candidate.
        pub const fn duplicated(cached: u32) -> u32 {
            if cached == Self::CANDIDATE || Self::reference(cached).is_some() {
                cached
            } else {
                Self::NOT_BOUND
            }
        }
    }

    /// Bytes of a name `may_be_bound` looks at.
    pub const NAME_PREFIX: usize = 16;

    /// The first components of the mounts whose descriptions LinuxCompat
    /// binds to a connection: the temporary mount, the persistent home and
    /// the FIDO `/sys` view (stage 5b-5).
    pub const BOUND_ROOTS: [&[u8]; 3] = [b"tmp", b"home", b"sys"];

    /// Whether a name an openat succeeded with may be a file of a mount
    /// whose descriptions LinuxCompat binds (`BOUND_ROOTS`): a relative
    /// name, or an absolute one whose first component is one of them
    /// (slashes and `.` or `..` at the root stay at the root). `first` is
    /// the name's first bytes, up to `NAME_PREFIX`, without the NUL; a
    /// component cut off there may still be one of them. Such a number is
    /// adopted by its first fd operation, which also finds that it is none.
    pub fn may_be_bound(first: &[u8]) -> bool {
        let [b'/', ..] = first else {
            return true;
        };
        let mut rest = first;
        loop {
            while let [b'/', tail @ ..] = rest {
                rest = tail;
            }
            match rest {
                [b'.', b'.', b'/', ..] => rest = &rest[2..],
                [b'.', b'/', ..] => rest = &rest[1..],
                [b'.'] | [b'.', b'.'] => return first.len() == NAME_PREFIX,
                _ => break,
            }
        }
        let component = rest.split(|byte| *byte == b'/').next().unwrap_or_default();
        let whole = component.len() < rest.len() || first.len() < NAME_PREFIX;
        BOUND_ROOTS.iter().any(|root| {
            if whole {
                *root == component
            } else {
                root.starts_with(component)
            }
        })
    }

    /// One call as the libOS asks for it: the operation, the buffer and the
    /// length the application gave (a vector's address and count for readv
    /// and writev), the offset and argument words, and the name the Kernel
    /// must find empty (newfstatat, statx).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Call {
        pub op: u64,
        pub buffer: u64,
        pub length: u64,
        pub offset: u64,
        pub arg: u64,
        pub name: u64,
        /// The answer is a statx: the stat is converted.
        pub statx: bool,
        /// readv or writev: `buffer` and `length` are the iovec array and
        /// its count.
        pub vector: bool,
    }

    /// The Kernel's own windows for the workspace (`QueryInfoV1`).
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Windows {
        pub read: u64,
        pub write: u64,
        pub list: u64,
    }

    /// The call for Linux call `nr` on descriptor `a` with arguments
    /// `b..=e`, or `None` when it is no fd operation of a workspace
    /// description: the ordinary call. A stat by name is one only for an
    /// empty name with AT_EMPTY_PATH, and a statx only for a request the
    /// Kernel would take.
    pub fn call(nr: u64, b: u64, c: u64, d: u64, e: u64) -> Option<Call> {
        let plain = |op| Call {
            op,
            buffer: 0,
            length: 0,
            offset: 0,
            arg: 0,
            name: 0,
            statx: false,
            vector: false,
        };
        let stat = |buffer, flags, name, statx| Call {
            buffer,
            length: if statx {
                abi::linux_statx::BYTES as u64
            } else {
                ring::STAT_BYTES_V1 as u64
            },
            arg: flags,
            name,
            statx,
            ..plain(ring::OP_STAT_V1)
        };
        let transfer = |op, offset| Call {
            buffer: b,
            length: c,
            offset,
            ..plain(op)
        };
        Some(match nr {
            NR_READ | NR_WRITE | NR_GETDENTS64 => transfer(ring::ticket_operation_v1(nr)?, 0),
            NR_PREAD64 => transfer(ring::OP_PREAD_V1, d),
            NR_PWRITE64 => transfer(ring::OP_PWRITE_V1, d),
            NR_READV => Call {
                vector: true,
                ..transfer(ring::OP_READ_V1, 0)
            },
            NR_WRITEV => Call {
                vector: true,
                ..transfer(ring::OP_WRITE_V1, 0)
            },
            NR_LSEEK => Call {
                offset: b,
                arg: c,
                ..plain(ring::OP_SEEK_V1)
            },
            // fstat(fd, buf), newfstatat(fd, name, buf, flags),
            // statx(fd, name, flags, mask, buf).
            NR_FSTAT => stat(b, 0, 0, false),
            NR_NEWFSTATAT if d & AT_EMPTY_PATH != 0 => stat(c, d, b, false),
            NR_STATX
                if c & AT_EMPTY_PATH != 0
                    && abi::linux_statx::valid_request(c as u32, d as u32) =>
            {
                // The Kernel asks the basic stat with the sync type cleared.
                stat(e, c & !u64::from(abi::linux_statx::SYNC_TYPE), b, true)
            }
            NR_FTRUNCATE => Call {
                offset: b,
                ..plain(ring::OP_TRUNCATE_V1)
            },
            NR_FSYNC | NR_FDATASYNC => plain(ring::ticket_operation_v1(nr)?),
            // fcntl(fd, F_GETLK or F_SETLK, flock): the server's record
            // locks (stage 5c-4).
            NR_FCNTL if matches!(b, 5 | 6) => Call {
                buffer: c,
                length: ring::LOCK_BYTES_V1 as u64,
                arg: b,
                ..plain(ring::OP_LOCK_V1)
            },
            // fstatfs(fd, buf) (stage 5c-4).
            NR_FSTATFS => Call {
                buffer: b,
                length: abi::linux_workspace::STATFS_BYTES as u64,
                ..plain(ring::OP_STATFS_V1)
            },
            // readlinkat(fd, "", buf, size) and faccessat2(fd, "", mode,
            // AT_EMPTY_PATH): the description's own (stage 5c-4).
            NR_READLINKAT if (d as i64) > 0 => Call {
                buffer: c,
                length: d.min(abi::linux_workspace::PATH_MAX as u64),
                name: b,
                ..plain(ring::OP_READLINK_V1)
            },
            NR_FACCESSAT2 if d & AT_EMPTY_PATH != 0 => Call {
                arg: c,
                offset: d,
                name: b,
                ..plain(ring::OP_ACCESS_V1)
            },
            _ => return None,
        })
    }

    /// The exec loader needs only fstat and positioned reads. A child
    /// must use its binding's read window, not a cached window of the parent.
    pub fn exec_read(nr: u64, buf: u64, len: u64, offset: u64, window: u64) -> Option<Call> {
        match nr {
            NR_FSTAT => call(nr, buf, 0, 0, 0),
            NR_PREAD64 if window != 0 => call(nr, buf, len.min(window), offset, 0),
            _ => None,
        }
    }

    /// What one call carries in all: at most the Kernel's window, as its
    /// projection carried (a longer call is short on both paths). A listing
    /// also fits one slot. Other operations carry no bytes.
    pub const fn carried(op: u64, length: u64, windows: Windows) -> u64 {
        let window = match op {
            ring::OP_READ_V1 | ring::OP_PREAD_V1 => windows.read,
            ring::OP_WRITE_V1 | ring::OP_PWRITE_V1 => windows.write,
            ring::OP_LIST_V1 => {
                if windows.list < ring::SLOT_DATA_BYTES_V1 as u64 {
                    windows.list
                } else {
                    ring::SLOT_DATA_BYTES_V1 as u64
                }
            }
            _ => return 0,
        };
        if length < window { length } else { window }
    }

    /// The length of the next ring of a transfer that has carried `done` of
    /// `total` bytes: one slot's window at most.
    pub const fn chunk(total: u64, done: u64) -> usize {
        let left = total - done;
        if left < ring::SLOT_DATA_BYTES_V1 as u64 {
            left as usize
        } else {
            ring::SLOT_DATA_BYTES_V1
        }
    }

    /// The result of a transfer that carried `done` bytes and then ended
    /// with `last` (a count or an errno): what it carried, or the errno
    /// when it carried nothing.
    pub const fn transferred(done: u64, last: i64) -> i64 {
        if done != 0 && last < 0 {
            done as i64
        } else if last < 0 {
            last
        } else {
            done as i64 + last
        }
    }

    /// Collection budget after admission. An explicit workspace sync can
    /// seal a build image: StorageOS re-reads and hashes up to 1 GiB before
    /// the commit sector is durable. Allow the device's 90 s completion
    /// window in addition to the normal handoff, even on a nonzero slot.
    pub const fn ring_reply_ms(operation: u64, word: u64) -> u64 {
        if operation == ring::SELF_OP_RING_V1
            && let Some((ring::OP_SYNC_V1 | ring::OP_DATASYNC_V1, _)) = ring::ring_parts_v1(word)
        {
            return 90_000 + ring::RING_DEADLINE_MS_V1;
        }
        ring::RING_DEADLINE_MS_V1
    }

    /// What the Kernel's answer to a ring means for the call.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Ring {
        /// Admitted and answered: the slot's response words are final.
        Answered,
        /// Not admitted now (the buffer, the slot, the Kernel's wait): ring
        /// again after a pause.
        Again,
        /// The caller's Linux syscall filter does not prove this operation:
        /// the unchanged Linux call, which the filter judges.
        Unprovable,
        /// The name is not empty: the ordinary stat by name.
        Named,
        /// This descriptor is not bound on the caller's connection: adopt it
        /// again (it may also be no workspace description any more).
        Rebind,
        /// The Kernel refuses this caller's connection (a fatal signal is
        /// pending): the unchanged Linux call.
        Refused,
        /// The call's own answer (EFAULT, EBADF, ESTALE, EINVAL). The slot
        /// was never the server's.
        Errno(i64),
        /// The request may have reached the server without a usable reply:
        /// the slot stays claimed and the call answers EIO.
        Lost,
    }

    /// The Kernel's answer `rc` to a ring of operation `op` (`named`: a stat
    /// whose name the Kernel had to find empty).
    pub const fn ring_outcome(rc: i64, op: u64, named: bool) -> Ring {
        match rc.wrapping_neg() {
            0 => Ring::Answered,
            EAGAIN | EBUSY => Ring::Again,
            EACCES => Ring::Unprovable,
            EINVAL if op == ring::OP_STAT_V1 && named => Ring::Named,
            ENOENT => Ring::Rebind,
            EPERM => Ring::Refused,
            EFAULT | EBADF | EINVAL | ESTALE => Ring::Errno(rc),
            _ => Ring::Lost,
        }
    }

    pub use ring::Response;

    pub const fn response(op: u64, result: i64, asked: usize) -> Response {
        ring::response_v1(op, result, asked)
    }

    /// What a query's refusal `rc` means for a number to adopt.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Query {
        /// Not now (the window being mapped, the connections full): ask
        /// again after a pause.
        Again,
        /// The caller's filter does not prove the operation, or the caller
        /// can neither open nor map a connection: the unchanged Linux call.
        Unavailable,
        /// Not a workspace description of the caller's own table: the
        /// ordinary call from now on.
        NotBound,
    }

    pub const fn query_refusal(rc: i64) -> Query {
        match rc.wrapping_neg() {
            EAGAIN | EBUSY | ENOSPC => Query::Again,
            EACCES | EPERM => Query::Unavailable,
            _ => Query::NotBound,
        }
    }

    /// What an adopting ring's outcome means for the number (stage 5b-2).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Adoption {
        /// Bound, by this ring or meanwhile by another: the query gives the
        /// reference.
        Query,
        /// Not adopted (not a workspace description of the caller, or one
        /// the server does not bind): the ordinary call from now on.
        NotBound,
        /// Not now (the slot, the Kernel's wait): ask again after a pause.
        Later,
        /// The filter does not prove the operation: the unchanged call.
        Unprovable,
        /// The request may have reached the server without a usable reply.
        Lost,
    }

    /// `rc`: the ring's return; `answer`: the server's response to this
    /// request when the ring returned zero (`None`: no response for it).
    pub const fn adoption(rc: i64, answer: Option<Response>) -> Adoption {
        if rc == -EEXIST {
            return Adoption::Query;
        }
        match ring_outcome(rc, ring::OP_ADOPT_V1, false) {
            Ring::Again => Adoption::Later,
            Ring::Unprovable | Ring::Refused => Adoption::Unprovable,
            Ring::Rebind | Ring::Errno(_) | Ring::Named => Adoption::NotBound,
            Ring::Lost => Adoption::Lost,
            Ring::Answered => match answer {
                Some(Response::Value(0)) => Adoption::Query,
                Some(Response::Refused | Response::Errno(_)) => Adoption::NotBound,
                _ => Adoption::Lost,
            },
        }
    }
}

/// Pseudo-terminals owned by the libOS (stage 3a, `image/pty.rs`): the
/// requests and the metadata of the Kernel's former terminal pair.
pub mod pty {
    pub const TCGETS: u64 = 0x5401;
    pub const TCSETS: u64 = 0x5402;
    pub const TCSETSW: u64 = 0x5403;
    pub const TCSETSF: u64 = 0x5404;
    pub const TIOCGWINSZ: u64 = 0x5413;
    pub const TIOCSWINSZ: u64 = 0x5414;
    pub const TIOCGPTPEER: u64 = 0x5441;
    pub const TIOCSPTLCK: u64 = 0x4004_5431;
    /// The arm64 `struct termios` of the ioctl ABI (19 control characters).
    pub const TERMIOS_BYTES: usize = abi::linux_termios_defaults::TERMIOS_BYTES;
    pub const WINSIZE_BYTES: usize = abi::linux_termios_defaults::WINSIZE_BYTES;
    pub const O_ACCMODE: u64 = 3;
    pub const O_RDWR: u64 = 2;
    pub const O_NOCTTY: u64 = 0x100;
    pub const O_NONBLOCK: u64 = 0x800;
    pub const O_CLOEXEC: u64 = 0x8_0000;
    pub const EINVAL: i64 = 22;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Path {
        /// `/dev/ptmx`: a new terminal's master end.
        Master,
        /// `/dev/tty`: the calling process's terminal (standard input's).
        Controlling,
    }

    /// The device an absolute path names exactly (`path` without its NUL).
    pub fn path(path: &[u8]) -> Option<Path> {
        match path {
            b"/dev/ptmx" => Some(Path::Master),
            b"/dev/tty" => Some(Path::Controlling),
            _ => None,
        }
    }

    /// Whether `prefix` can still grow into one of the device paths.
    pub fn path_prefix(prefix: &[u8]) -> bool {
        b"/dev/ptmx".starts_with(prefix) || b"/dev/tty".starts_with(prefix)
    }

    /// The requests a terminal number answers; the others go to the Kernel.
    pub const fn is_terminal_request(req: u64) -> bool {
        matches!(
            req,
            TCGETS
                | TCSETS
                | TCSETSW
                | TCSETSF
                | TIOCGWINSZ
                | TIOCSWINSZ
                | TIOCGPTPEER
                | TIOCSPTLCK
        )
    }

    /// `/dev/ptmx` opens read-write only (as the Kernel's terminal did).
    pub const fn master_open_ok(flags: u64) -> bool {
        flags & O_ACCMODE == O_RDWR
    }

    /// TIOCGPTPEER's flags: read-write, optionally close-on-exec,
    /// non-blocking and no controlling terminal.
    pub const fn peer_flags_ok(flags: u64) -> bool {
        flags & !(O_ACCMODE | O_CLOEXEC | O_NONBLOCK | O_NOCTTY) == 0 && flags & O_ACCMODE == O_RDWR
    }

    /// Canonical mode and control characters, shared with the standard tty.
    pub const fn default_termios() -> [u8; TERMIOS_BYTES] {
        abi::linux_termios_defaults::DEFAULT_TERMIOS.to_le_bytes()
    }

    /// A newly allocated PTY starts at 24 rows and 80 columns. The standard
    /// terminal's existing 25-row setting is separate; only the wire
    /// representation is shared.
    pub const fn default_winsize() -> [u8; WINSIZE_BYTES] {
        crate::standard_terminal::WindowFields {
            rows: 24,
            columns: 80,
            horizontal_pixels: 0,
            vertical_pixels: 0,
        }
        .to_le_bytes()
    }

    /// The `pad` word of an exec hand-off entry for a terminal number: its
    /// end, and the hidden slave end its master still holds (`None` after
    /// TIOCGPTPEER). Numbers from `limit` up are not carried.
    pub fn handoff_pad(master: bool, slave_end: Option<i32>, limit: i32) -> i32 {
        let slave = match slave_end {
            Some(s) if (0..limit).contains(&s) => s + 1,
            _ => 0,
        };
        (slave << 1) | i32::from(master)
    }

    /// Read back a `pad` word another image wrote; any value stays in range.
    pub fn handoff_unpad(pad: i32, limit: i32) -> (bool, Option<i32>) {
        let slave = (pad >> 1) - 1;
        (
            pad & 1 != 0,
            (pad > 1 && (0..limit).contains(&slave)).then_some(slave),
        )
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_high_file_is_queried_again_without_reusing_another_alias_binding() {
        use super::direct_read::Cached;
        use core::sync::atomic::{AtomicU32, Ordering::Relaxed};
        let table = [
            AtomicU32::new(Cached::bound(13)),
            AtomicU32::new(Cached::NOT_BOUND),
        ];
        let mut local = AtomicU32::new(Cached::bound(85));
        assert_eq!(
            Cached::entry(&table, 1, &mut local).unwrap().load(Relaxed),
            Cached::NOT_BOUND
        );
        for fd in [2, 4096, 8191, i32::MAX as u64, 2] {
            let slot = Cached::entry(&table, fd, &mut local).unwrap();
            assert_eq!(slot.load(Relaxed), Cached::CANDIDATE);
            slot.store(Cached::bound(41), Relaxed);
            assert_eq!(Cached::reference(slot.load(Relaxed)), Some(41));
            assert_eq!(table[0].load(Relaxed), Cached::bound(13));
            assert_eq!(table[1].load(Relaxed), Cached::NOT_BOUND);
        }
        for fd in [i32::MAX as u64 + 1, u64::MAX, (-100i64) as u64] {
            assert!(Cached::entry(&table, fd, &mut local).is_none());
        }
    }

    #[test]
    fn direct_read_keeps_references_and_reads_answers_within_bounds() {
        use super::direct_read::*;
        use abi::compat_connection::{OP_READ_V1, RESULT_REFUSED_V1, SLOT_DATA_BYTES_V1};
        assert_eq!(Cached::reference(Cached::CANDIDATE), None);
        assert_eq!(Cached::reference(Cached::NOT_BOUND), None);
        assert_eq!(Cached::reference(Cached::bound(1)), Some(1));
        assert_eq!(Cached::reference(Cached::bound(77)), Some(77));
        assert_eq!(Cached::bound(0), Cached::NOT_BOUND);
        assert_eq!(Cached::bound(u64::from(u32::MAX)), Cached::NOT_BOUND);
        assert_eq!(Cached::bound(1 << 29), Cached::NOT_BOUND);
        // A fork child adopts what its parent had bound or not yet asked
        // about; a duplicate shares the word of its description.
        let bound = Cached::bound(77);
        assert_eq!(Cached::inherited(bound), Cached::CANDIDATE);
        assert_eq!(Cached::inherited(Cached::CANDIDATE), Cached::CANDIDATE);
        assert_eq!(Cached::inherited(Cached::NOT_BOUND), Cached::NOT_BOUND);
        assert_eq!(Cached::duplicated(bound), bound);
        assert_eq!(Cached::duplicated(Cached::CANDIDATE), Cached::CANDIDATE);
        assert_eq!(Cached::duplicated(Cached::NOT_BOUND), Cached::NOT_BOUND);
        assert_eq!(
            response(OP_READ_V1, RESULT_REFUSED_V1, 8),
            Response::Refused
        );
        assert_eq!(response(OP_READ_V1, -21, 8), Response::Errno(-21));
        assert_eq!(response(OP_READ_V1, 8, 8), Response::Bytes(8));
        assert_eq!(response(OP_READ_V1, 0, 0), Response::Bytes(0));
        assert_eq!(response(OP_READ_V1, 9, 8), Response::Malformed);
        assert_eq!(response(OP_READ_V1, i64::MIN, 8), Response::Malformed);
        let _ = SLOT_DATA_BYTES_V1;
    }

    #[test]
    fn only_admitted_workspace_syncs_wait_for_the_device_reply() {
        use super::direct_read::{Ring, ring_outcome, ring_reply_ms};
        use abi::compat_connection::*;
        let ordinary = RING_DEADLINE_MS_V1;
        for op in [OP_SYNC_V1, OP_DATASYNC_V1] {
            for slot in 0..RING_SLOTS_V1 {
                let word = ring_word_v1(op, slot);
                assert_eq!(ring_reply_ms(SELF_OP_RING_V1, word), 90_000 + ordinary);
                assert_eq!(ring_reply_ms(SELF_OP_RING_NETWORK_V1, word), ordinary);
                assert_eq!(ring_reply_ms(SELF_OP_RING_FILES_V1, word), ordinary);
            }
            let invalid = ring_word_v1(op, RING_SLOTS_V1);
            assert_eq!(ring_reply_ms(SELF_OP_RING_V1, invalid), ordinary);
            assert_eq!(ring_outcome(-110, op, false), Ring::Lost);
        }
        for op in [OP_READ_V1, OP_WRITE_V1, OP_ADOPT_V1, OP_CLOSE_V1] {
            let word = ring_word_v1(op, 0);
            assert_eq!(ring_reply_ms(SELF_OP_RING_V1, word), ordinary);
        }
    }

    #[test]
    fn a_ring_is_answered_waited_out_or_issued_unchanged_never_projected() {
        use super::direct_read::*;
        use abi::compat_connection::{OP_READ_V1, OP_STAT_V1};
        assert_eq!(ring_outcome(0, OP_READ_V1, false), Ring::Answered);
        // Refusals that end by themselves: the slot, the buffer's admission.
        for rc in [-11, -16] {
            assert_eq!(ring_outcome(rc, OP_READ_V1, false), Ring::Again, "{rc}");
        }
        // The filter does not prove the operation: the filter judges the
        // unchanged call; a fatal signal pending: the same.
        assert_eq!(ring_outcome(-13, OP_READ_V1, false), Ring::Unprovable);
        assert_eq!(ring_outcome(-1, OP_READ_V1, false), Ring::Refused);
        // A name that is not empty is a stat by name.
        assert_eq!(ring_outcome(-22, OP_STAT_V1, true), Ring::Named);
        assert_eq!(ring_outcome(-22, OP_STAT_V1, false), Ring::Errno(-22));
        assert_eq!(ring_outcome(-22, OP_READ_V1, false), Ring::Errno(-22));
        assert_eq!(ring_outcome(-2, OP_READ_V1, false), Ring::Rebind);
        // The call's own answers: a buffer that faults, a closed number, a
        // stale connection.
        for rc in [-14, -9, -116] {
            assert_eq!(ring_outcome(rc, OP_READ_V1, false), Ring::Errno(rc), "{rc}");
        }
        // No answer in time, an interrupted wait, a result no ring has.
        for rc in [-4, -110, 5, i64::MIN] {
            assert_eq!(ring_outcome(rc, OP_READ_V1, false), Ring::Lost, "{rc}");
        }
        for rc in [-11, -16, -28] {
            assert_eq!(query_refusal(rc), Query::Again, "{rc}");
        }
        for rc in [-13, -1] {
            assert_eq!(query_refusal(rc), Query::Unavailable, "{rc}");
        }
        for rc in [-2, -3, -9, -116] {
            assert_eq!(query_refusal(rc), Query::NotBound, "{rc}");
        }
        // A transfer that carried bytes answers them, else its errno.
        assert_eq!(transferred(0, -14), -14);
        assert_eq!(transferred(4096, -14), 4096);
        assert_eq!(transferred(10, 5), 15);
        assert_eq!(transferred(0, 0), 0);
    }

    #[test]
    fn vfork_exec_uses_only_stat_and_bounded_positioned_reads() {
        use super::direct_read::*;
        use abi::compat_connection as ring;
        let stat = exec_read(NR_FSTAT, 4096, 0, 0, 16).unwrap();
        assert_eq!(stat.op, ring::OP_STAT_V1);
        assert_eq!(stat.length, ring::STAT_BYTES_V1 as u64);
        let read = exec_read(NR_PREAD64, 8192, 4096, 32, 512).unwrap();
        assert_eq!(read.op, ring::OP_PREAD_V1);
        assert_eq!((read.buffer, read.offset, read.length), (8192, 32, 512));
        assert_eq!(exec_read(NR_PREAD64, 8192, 20, 50, 512).unwrap().length, 20);
        assert_eq!(exec_read(NR_PREAD64, 8192, 1, 0, 0), None);
        for nr in [NR_READ, NR_WRITE, NR_PWRITE64, NR_LSEEK, NR_FTRUNCATE] {
            assert_eq!(exec_read(nr, 8192, 64, 0, 16), None);
        }
    }

    #[test]
    fn an_adopting_rings_outcome_binds_retries_or_ends_the_number() {
        use super::direct_read::*;
        use abi::compat_connection::{OP_ADOPT_V1, RESULT_REFUSED_V1};
        let answer = |result| Some(response(OP_ADOPT_V1, result, 0));
        assert_eq!(adoption(0, answer(0)), Adoption::Query);
        // Bound meanwhile through another number of the same description.
        assert_eq!(adoption(-17, None), Adoption::Query);
        assert_eq!(adoption(0, answer(RESULT_REFUSED_V1)), Adoption::NotBound);
        assert_eq!(adoption(0, answer(-9)), Adoption::NotBound);
        // Not a workspace description of the caller's own table, or none.
        for rc in [-2, -9, -116] {
            assert_eq!(adoption(rc, None), Adoption::NotBound, "{rc}");
        }
        assert_eq!(adoption(-11, None), Adoption::Later);
        assert_eq!(adoption(-16, None), Adoption::Later);
        assert_eq!(adoption(-13, None), Adoption::Unprovable);
        assert_eq!(adoption(-1, None), Adoption::Unprovable);
        // No response for this request, a result an adoption cannot have,
        // no answer in time.
        assert_eq!(adoption(0, None), Adoption::Lost);
        assert_eq!(adoption(0, answer(5)), Adoption::Lost);
        for rc in [-110, -4] {
            assert_eq!(adoption(rc, None), Adoption::Lost, "{rc}");
        }
        // Only an fd operation adopts.
        assert!(call(NR_READ, 0x1000, 8, 0, 0).is_some());
        assert!(call(NR_READ, 0x1000, 1 << 20, 0, 0).is_some());
        assert!(call(NR_FSYNC, 0, 0, 0, 0).is_some());
        assert!(call(57, 0, 0, 0, 0).is_none());
    }

    #[test]
    fn names_of_bound_mounts_are_candidates_after_an_open() {
        use super::direct_read::{NAME_PREFIX, may_be_bound};
        for name in [
            &b"/tmp"[..],
            b"/tmp/",
            b"/tmp/d",
            b"//tmp/d",
            b"/./tmp",
            b"/../tmp/x",
            b"/.//..//tmp",
            b"x",
            b"./a",
            b"../t",
            b"",
            // Cut off where `tmp` may still follow.
            b"////////////////",
            b"///////////////t",
            b"/./././././././.",
            // Stage 5b-5: the persistent home.
            b"/home",
            b"/home/dawn/.cfg",
            b"//./home/x",
            b"///////////////h",
            b"/sys/class/hidra",
            b"/sys",
        ] {
            assert!(may_be_bound(name), "{name:?}");
        }
        for name in [
            &b"/usr/"[..],
            b"/tmpx",
            b"/tm",
            b"/",
            b"/proc",
            b"/..",
            b"/homes/x",
            b"/hom",
            b"/system/x",
            b"/..tmp",
            b"/aaaaaaaaaaaaaaa",
        ] {
            assert!(!may_be_bound(name), "{name:?}");
        }
        assert_eq!(b"////////////////".len(), NAME_PREFIX);
    }

    #[test]
    fn direct_calls_follow_the_kernel_projection_of_each_number() {
        use super::direct_read::*;
        use abi::compat_connection::*;
        let windows = Windows {
            read: 256 * 1024,
            write: 256 * 1024,
            list: 32 * 1024,
        };
        // The Kernel's window bounds what a call carries on both paths; a
        // transfer longer than a slot takes one ring per slot's window, and
        // an empty one is still asked (the description checks its access).
        let r = call(NR_READ, 0x1000, 1 << 20, 0, 0).unwrap();
        assert_eq!((r.op, r.buffer, r.length), (OP_READ_V1, 0x1000, 1 << 20));
        assert_eq!(carried(r.op, r.length, windows), 256 * 1024);
        assert_eq!(chunk(256 * 1024, 0), SLOT_DATA_BYTES_V1);
        assert_eq!(chunk(256 * 1024, 200 * 1024), 56 * 1024);
        assert_eq!(chunk(0, 0), 0);
        assert_eq!(carried(OP_READ_V1, 0, windows), 0);
        let p = call(NR_PREAD64, 0x1000, 100, 4096, 0).unwrap();
        assert_eq!((p.op, p.length, p.offset), (OP_PREAD_V1, 100, 4096));
        let l = call(NR_GETDENTS64, 0x2000, 1 << 20, 0, 0).unwrap();
        assert_eq!(l.op, OP_LIST_V1);
        assert_eq!(carried(l.op, l.length, windows), 32 * 1024);
        let wide = Windows {
            list: 1 << 20,
            ..windows
        };
        assert_eq!(
            carried(OP_LIST_V1, 1 << 20, wide),
            SLOT_DATA_BYTES_V1 as u64
        );
        let w = call(NR_PWRITE64, 0x1000, 10, 7, 0).unwrap();
        assert_eq!((w.op, w.length, w.offset), (OP_PWRITE_V1, 10, 7));
        // A workspace whose windows are one page: a longer call carries one
        // page on both paths (a short read or write), whatever its length.
        let small = Windows {
            read: 4096,
            write: 4096,
            list: 4096,
        };
        for op in [
            OP_READ_V1,
            OP_PREAD_V1,
            OP_WRITE_V1,
            OP_PWRITE_V1,
            OP_LIST_V1,
        ] {
            assert_eq!(carried(op, 1 << 20, small), 4096);
        }
        assert_eq!(carried(OP_SEEK_V1, 9, windows), 0);
        // readv and writev carry their vector.
        let v = call(NR_READV, 0x1000, 3, 0, 0).unwrap();
        assert_eq!(
            (v.op, v.buffer, v.length, v.vector),
            (OP_READ_V1, 0x1000, 3, true)
        );
        let v = call(NR_WRITEV, 0x1000, 3, 0, 0).unwrap();
        assert_eq!((v.op, v.vector), (OP_WRITE_V1, true));
        assert!(!call(NR_WRITE, 0x1000, 3, 0, 0).unwrap().vector);
        let s = call(NR_LSEEK, 5, 3, 0, 0).unwrap();
        assert_eq!((s.op, s.offset, s.arg, s.length), (OP_SEEK_V1, 5, 3, 0));
        let f = call(NR_FSTAT, 0x3000, 0, 0, 0).unwrap();
        assert_eq!(
            (f.op, f.buffer, f.length, f.arg, f.name),
            (OP_STAT_V1, 0x3000, 128, 0, 0)
        );
        // newfstatat(fd, "", buf, AT_EMPTY_PATH): the name goes to the Kernel.
        let n = call(NR_NEWFSTATAT, 0x4000, 0x3000, AT_EMPTY_PATH, 0).unwrap();
        assert_eq!(
            (n.buffer, n.arg, n.name, n.statx),
            (0x3000, AT_EMPTY_PATH, 0x4000, false)
        );
        assert_eq!(call(NR_NEWFSTATAT, 0x4000, 0x3000, 0, 0), None);
        let x = call(NR_STATX, 0x4000, AT_EMPTY_PATH | 0x2000, 0x7ff, 0x5000).unwrap();
        assert_eq!(
            (x.buffer, x.length, x.arg, x.name, x.statx),
            (0x5000, 256, AT_EMPTY_PATH, 0x4000, true)
        );
        assert_eq!(
            call(NR_STATX, 0x4000, AT_EMPTY_PATH | 0x6000, 0x7ff, 0x5000),
            None
        );
        assert_eq!(call(NR_STATX, 0x4000, 0, 0x7ff, 0x5000), None);
        assert_eq!(call(NR_FTRUNCATE, 9, 0, 0, 0).unwrap().offset, 9);
        assert_eq!(call(NR_FSYNC, 0, 0, 0, 0).unwrap().op, OP_SYNC_V1);
        assert_eq!(call(NR_FDATASYNC, 0, 0, 0, 0).unwrap().op, OP_DATASYNC_V1);
        assert_eq!(call(57, 0, 0, 0, 0), None);
        for op in 1..OPS_V1 as u64 {
            assert!(buffer_use_v1(op).is_some());
        }
        for nr in 0..abi::syscall::SYS_GET_SCANCODE as u64 {
            let request = match nr {
                NR_NEWFSTATAT => call(nr, 0x4000, 0x3000, AT_EMPTY_PATH, 0),
                NR_STATX => call(nr, 0x4000, AT_EMPTY_PATH, 0x7ff, 0x5000),
                _ => call(nr, 0x1000, 100, 0, 0),
            };
            if let Some(request) = request {
                let alias = match nr {
                    NR_READV => NR_READ,
                    NR_WRITEV => NR_WRITE,
                    _ => nr,
                };
                assert!(filtered_linux_aliases_v1(request.op).contains(&(alias as u32)));
            }
        }
    }

    #[test]
    fn terminal_requests_paths_and_flags_match_the_kernel_terminal() {
        use super::pty::*;
        assert_eq!(path(b"/dev/ptmx"), Some(Path::Master));
        assert_eq!(path(b"/dev/tty"), Some(Path::Controlling));
        assert_eq!(path(b"/dev/tty0"), None);
        assert_eq!(path(b"dev/tty"), None);
        assert!(path_prefix(b"/dev/") && path_prefix(b"/dev/pt") && !path_prefix(b"/dev/null"));
        for req in [
            TCGETS,
            TCSETS,
            TCSETSW,
            TCSETSF,
            TIOCGWINSZ,
            TIOCSWINSZ,
            TIOCGPTPEER,
            TIOCSPTLCK,
        ] {
            assert!(is_terminal_request(req));
        }
        assert!(!is_terminal_request(0x541b)); // FIONREAD stays the Kernel's
        assert!(!is_terminal_request(0x5421)); // FIONBIO
        assert!(!is_terminal_request(0x540f)); // TIOCGPGRP
        assert!(master_open_ok(O_RDWR | O_NOCTTY | O_CLOEXEC) && !master_open_ok(0));
        assert!(!master_open_ok(1) && !master_open_ok(3));
        assert!(peer_flags_ok(O_RDWR | O_NOCTTY) && peer_flags_ok(O_RDWR | O_CLOEXEC | O_NONBLOCK));
        assert!(!peer_flags_ok(0) && !peer_flags_ok(O_RDWR | 0x40));
        let t = default_termios();
        assert_eq!(
            t,
            [
                0, 5, 0, 0, 5, 0, 0, 0, 191, 0, 0, 0, 59, 138, 0, 0, 0, 3, 28, 127, 21, 4, 0, 1, 0,
                17, 19, 26, 0, 18, 15, 23, 22, 0, 0, 0,
            ]
        );
        let w = default_winsize();
        assert_eq!(u16::from_le_bytes([w[0], w[1]]), 24);
        assert_eq!(u16::from_le_bytes([w[2], w[3]]), 80);
    }

    #[test]
    fn terminal_handoff_words_round_trip_and_stay_in_range() {
        use super::pty::*;
        for (master, slave) in [
            (true, Some(800)),
            (true, None),
            (false, None),
            (true, Some(0)),
        ] {
            assert_eq!(
                handoff_unpad(handoff_pad(master, slave, 4096), 4096),
                (master, slave)
            );
        }
        assert_eq!(handoff_pad(true, Some(4096), 4096), 1);
        for pad in [i32::MIN, -1, 0, 1, 2, 3, i32::MAX, 8193, 8194] {
            let (_, slave) = handoff_unpad(pad, 4096);
            assert!(slave.is_none_or(|s| (0..4096).contains(&s)));
        }
    }

    #[test]
    fn vfork_handler_stack_preserves_the_parents_frame_and_nested_calls() {
        use super::clone::{VFORK_WORK_BYTES, work_sp};
        let base = 0x2000_0000;
        let top = base + VFORK_WORK_BYTES;
        let parent = 0x1000_0000;
        let child = abi::svc_redirect::svc_redirect_frame_address_v1(parent + 5728).unwrap() - 528;
        assert_eq!(work_sp(0, child), child);
        assert_eq!(work_sp(base, child), top);
        assert_eq!(top % 16, 0);
        for sp in [base, base + 16, top - 8192, top] {
            assert_eq!(work_sp(base, sp), sp);
        }
        assert_eq!(work_sp(base, top + 16), top);
    }

    #[test]
    fn clone_kinds_follow_the_flags() {
        use super::clone::*;
        // glibc vfork, posix_spawn, the shared-fs helper with its own TLS.
        assert_eq!(kind(0x4111), Kind::SharedMemory);
        assert_eq!(kind(CLONE_VM | CLONE_VFORK | 17), Kind::SharedMemory);
        assert_eq!(
            kind(CLONE_VM | CLONE_VFORK | 0x200 | CLONE_SETTLS),
            Kind::SharedMemory
        );
        // glibc _Fork (CLONE_CHILD_SETTID | CLONE_CHILD_CLEARTID | SIGCHLD).
        assert_eq!(kind(0x0120_0011), Kind::Copy);
        assert_eq!(kind(CLONE_VFORK | 17), Kind::Copy);
        // glibc pthread_create.
        assert_eq!(kind(0x003d_0f00), Kind::Thread);
        for k in [Kind::Thread, Kind::SharedMemory, Kind::Copy] {
            assert_eq!(Kind::from_word(k as u32), Some(k));
        }
        assert_eq!(Kind::from_word(0), None);
        assert_eq!(Kind::from_word(4), None);
    }

    #[test]
    fn private_fork_drops_device_markers_on_files_channels_and_closed_numbers() {
        use super::clone::inherited_device;
        use abi::proc_self::*;
        assert!(inherited_device(Some(CLASS_MEMFD)));
        for class in [
            None,
            Some(CLASS_FILE),
            Some(CLASS_WORKSPACE),
            Some(CLASS_CHANNEL),
        ] {
            assert!(!inherited_device(class));
        }
        let code = include_str!("image/clone.rs");
        let fork = code.split_once("fn after_fork() {").unwrap().1;
        let body = fork.split_once("\n}").unwrap().0;
        assert!(body.contains("super::random::after_fork();"));
    }

    #[test]
    fn private_fork_cannot_carry_pipe_metadata_into_a_reused_file_number() {
        use super::clone::inherited_channel;
        assert_eq!(inherited_channel(1, None, 0x80), None);
        assert_eq!(inherited_channel(1, Some(1), 0x80), Some(1));
        assert_eq!(inherited_channel(0x83, Some(3), 0x80), Some(0x83));
        assert_eq!(inherited_channel(0x83, Some(1), 0x80), Some(1));
        let code = include_str!("image/clone.rs");
        let fork = code.split_once("fn after_fork() {").unwrap().1;
        let body = fork.split_once("\n}").unwrap().0;
        assert!(body.contains("super::pipe::after_fork();"));
    }

    #[test]
    fn a_child_view_resolves_unchanged_gone_and_copied_numbers() {
        use super::child_view::*;
        assert_eq!(resolve(UNCHANGED, 7), Some(7));
        assert_eq!(resolve(GONE, 7), None);
        assert_eq!(resolve(alias(Some(5), 4096), 0), Some(5));
        assert_eq!(resolve(alias(Some(0), 4096), 9), Some(0));
        assert_eq!(alias(None, 4096), GONE);
        assert_eq!(alias(Some(4096), 4096), GONE);
        assert_eq!(alias(Some(u64::MAX), usize::MAX), GONE);
        // Any word reads as nothing or a number below u16::MAX.
        for word in [2u16, 3, 4097, u16::MAX] {
            assert!(resolve(word, 1).is_some_and(|m| m < u64::from(u16::MAX)));
        }
    }

    #[test]
    fn a_fifth_vfork_must_return_to_the_caller_without_waiting_for_a_sibling() {
        use super::child_view::*;
        use core::sync::atomic::{AtomicU32, Ordering};

        let states = [const { AtomicU32::new(FREE) }; 4];
        for i in 0..4 {
            assert_eq!(claim_entry(states.iter()), Ok(i));
            if i % 2 == 0 {
                states[i].store(LIVE, Ordering::Release);
            }
        }
        assert_eq!(claim_entry(states.iter()), Err(abi::errno::EAGAIN));
        assert_eq!(
            states.each_ref().map(|s| s.load(Ordering::Acquire)),
            [LIVE, BUSY, LIVE, BUSY]
        );
        states[2].store(FREE, Ordering::Release);
        assert_eq!(claim_entry(states.iter()), Ok(2));
        assert_eq!(claim_entry(states.iter()), Err(abi::errno::EAGAIN));
    }

    #[test]
    fn a_second_issuer_replacing_an_event_number_cannot_redirect_prior_children() {
        use super::child_view::*;
        use core::sync::atomic::{AtomicU16, Ordering};
        let parent = [const { AtomicU16::new(u16::MAX) }; 8];
        parent[4].store(2, Ordering::Release);
        parent[5].store(2, Ordering::Release); // saved duplicate
        parent[6].store(3, Ordering::Release);
        let first = EventNumbers::empty();
        first.capture(&parent);
        let copy = alias(resolve(UNCHANGED, 4), 8);
        parent[4].store(3, Ordering::Release); // dup3(6, 4, 0)
        parent[5].store(u16::MAX, Ordering::Release); // last parent close
        let second = EventNumbers::empty();
        second.capture(&parent);
        assert_eq!(first.index(4), Some(2));
        assert_eq!(first.index(5), Some(2));
        assert_eq!(resolve(copy, 7).and_then(|n| first.index(n)), Some(2));
        assert_eq!(second.index(4), Some(3));
        assert_eq!(second.index(5), None);
        assert_eq!(second.index(6), Some(3));
        assert_eq!(second.index(8), None);
        assert_eq!(second.index(u64::MAX), None);
        first.capture(&parent);
        assert_eq!(first.index(5), None); // reused view erased the old alias
    }

    #[test]
    fn device_snapshots_keep_the_minor_and_every_admitted_open_flag() {
        use super::{child_view::*, random_device::*};
        use core::sync::atomic::AtomicU32;
        let snapshot = EventNumbers::<1>::empty();
        assert_eq!(core::mem::size_of::<EventNumbers<4096>>(), 8192);
        for minor in [MINOR_NULL, MINOR_ZERO, MINOR_RANDOM, MINOR_URANDOM, 0x7f] {
            for access in [O_RDONLY, O_WRONLY, 2] {
                for mask in 0..64 {
                    let mut flags = access;
                    for (i, bit) in [
                        O_NOCTTY,
                        O_APPEND,
                        O_NONBLOCK,
                        O_NOFOLLOW,
                        O_LARGEFILE,
                        O_PATH,
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        if mask & (1 << i) != 0 {
                            flags |= bit;
                        }
                    }
                    let word = (1u32 << 31) | (u32::from(minor) << 24) | open_flags(flags).unwrap();
                    snapshot.capture(&[core::sync::atomic::AtomicU16::new(u16::MAX)]);
                    snapshot.capture_devices(&[AtomicU32::new(word)]);
                    assert_eq!(snapshot.device(0), Some(word));
                    assert_eq!(snapshot.index(0), None);
                }
            }
        }
    }

    #[test]
    fn device_aliases_use_the_childs_original_table_even_after_parent_replacement() {
        use super::{child_view::*, random_device::*};
        use abi::proc_self::{CLASS_CHANNEL, CLASS_MEMFD};
        use core::sync::atomic::{AtomicU16, AtomicU32, Ordering};
        let events = [const { AtomicU16::new(u16::MAX) }; 8];
        let devices = [const { AtomicU32::new(0) }; 8];
        let null = 0x8300_0000 | O_RDONLY;
        let zero = 0x8500_0000 | O_WRONLY;
        devices[4].store(null, Ordering::Release);
        events[6].store(3, Ordering::Release);
        devices[6].store(zero, Ordering::Release);
        let first = EventNumbers::empty();
        first.capture(&events);
        first.capture_devices(&devices);
        let saved = alias(resolve(UNCHANGED, 4), 8);
        devices[4].store(0, Ordering::Release);
        devices[5].store(zero, Ordering::Release);
        let second = EventNumbers::empty();
        second.capture(&events);
        second.capture_devices(&devices);
        first.check_devices(|fd| {
            assert_eq!(fd, 4);
            Some(CLASS_MEMFD)
        });
        assert_eq!(first.device(4), Some(null));
        assert_eq!(first.device(5), None);
        assert_eq!(second.device(4), None);
        assert_eq!(second.device(5), Some(zero));
        assert_eq!(first.device(6), None);
        assert_eq!(first.index(6), Some(3));
        let original = first.device(resolve(saved, 7).unwrap()).unwrap();
        assert_eq!(original, null);
        let observed = abi::linux_descriptor::set_word(original, O_NONBLOCK | O_WRONLY | O_CLOEXEC);
        assert_eq!(observed, null | O_NONBLOCK);
        assert_eq!(abi::linux_descriptor::set_word(observed, 0), null);
        assert_eq!(first.device(4), Some(null));
        assert_eq!(resolve(GONE, 4).and_then(|fd| first.device(fd)), None);
        assert_eq!(first.device(u64::MAX), None);
        first.capture(&events);
        first.capture_devices(&devices);
        assert_eq!(first.device(4), None);
        assert_eq!(first.device(5), Some(zero));
        first.check_devices(|_| Some(CLASS_CHANNEL));
        assert_eq!(first.device(5), None);
        second.check_devices(|_| None);
        assert_eq!(second.device(5), None);
    }

    #[test]
    fn event_aliases_keep_their_original_page_and_each_child_moves_only_its_own_ends() {
        use super::child_view::*;
        let original = Event {
            page: 0x1000,
            writer: 768,
            memory: 769,
            handle: 770,
        };
        let replacement = Event {
            page: 0x2000,
            writer: 771,
            memory: 772,
            handle: -1,
        };
        let first = EventSlot::empty();
        let second = EventSlot::empty();
        first.set(Some(original));
        second.set(Some(original));
        let source = resolve(UNCHANGED, 4);
        let copy = alias(source, 4096);
        let chained = alias(resolve(copy, 5), 4096);
        assert_eq!(resolve(chained, 6), Some(4));
        assert_eq!(resolve(GONE, 4), None);
        first.relocated(768, 801);
        first.relocated(769, 802);
        first.relocated(770, 803);
        assert_eq!(
            first.get(),
            Some(Event {
                writer: 801,
                memory: 802,
                handle: 803,
                ..original
            })
        );
        assert!(!first.contains(768));
        assert_eq!(second.get(), Some(original));
        // Reusing one entry must not expose a stale number or affect a sibling.
        second.set(None);
        assert_eq!(second.get(), None);
        assert!(!second.contains(768));
        second.set(Some(replacement));
        second.relocated(-1, 901);
        second.relocated(771, -1);
        assert_eq!(second.get(), Some(replacement));
        assert_eq!(first.get().unwrap().page, original.page);
    }

    #[test]
    fn event_loans_do_not_release_a_page_while_any_number_pin_or_sibling_remains() {
        use super::child_view::EventLoans;
        for (a, b) in [(1, 8), (8, 1)] {
            let mut loans = EventLoans::EMPTY;
            loans.retain(a);
            loans.retain(a); // aliased number, still a single view
            loans.retain(b);
            let mut forked = loans;
            assert!(forked.release(u32::MAX));
            assert!(forked.idle(0, 0));
            assert!(!loans.release(2));
            assert!(loans.release(a));
            assert!(!loans.release(a));
            assert!(!loans.idle(0, 0));
            assert!(loans.release(b));
            assert!(!loans.idle(1, 0));
            assert!(!loans.idle(0, 1));
            assert!(loans.idle(0, 0));
            assert!(!loans.release(u32::MAX));
        }
    }

    #[test]
    fn event_operations_outlast_close_del_and_child_exit_in_either_order() {
        use super::child_view::EventLoans;
        assert_eq!(core::mem::size_of::<EventLoans>(), 4);
        for child_first in [false, true] {
            let mut loans = EventLoans::EMPTY;
            loans.retain(1);
            assert!(loans.begin_use());
            assert!(loans.begin_use());
            assert!(!loans.idle(0, 0));
            if child_first {
                assert!(loans.release(1));
            }
            assert!(loans.end_use());
            assert!(!loans.idle(0, 0));
            let mut forked = loans;
            assert_eq!(forked.release(u32::MAX), !child_first);
            assert!(!forked.idle(0, 0));
            assert!(forked.after_fork());
            assert!(forked.idle(0, 0));
            assert!(!forked.end_use());
            assert!(!loans.idle(0, 0));
            assert!(loans.end_use());
            if !child_first {
                assert!(!loans.idle(0, 0));
                assert!(loans.release(1));
            }
            assert!(loans.idle(0, 0));
        }
    }

    #[test]
    fn event_reader_detach_after_del_waits_for_the_last_use() {
        use super::child_view::EventLoans;
        let mut loans = EventLoans::EMPTY;
        assert!(loans.begin_use());
        assert!(!loans.reader_idle(2, 1));
        assert!(!loans.reader_idle(2, 0));
        loans.retain(1);
        assert!(loans.end_use());
        assert!(!loans.reader_idle(1, 0));
        assert!(loans.release(1));
        assert!(!loans.reader_idle(1, 1));
        assert!(loans.reader_idle(1, 0));
        assert!(!loans.idle(1, 0));
        assert!(!loans.reader_idle(0, 0));
        assert!(loans.idle(0, 0));
    }

    #[test]
    fn event_operations_cannot_wrap_onto_an_idle_slot() {
        use super::child_view::EventLoans;
        let mut loans = EventLoans::EMPTY;
        for _ in 0..u16::MAX {
            assert!(loans.begin_use());
        }
        assert!(!loans.begin_use());
        for _ in 0..u16::MAX {
            assert!(!loans.idle(0, 0));
            assert!(loans.end_use());
        }
        assert!(loans.idle(0, 0));
    }

    #[test]
    fn vfork_owns_the_event_view_from_publication_to_return_even_on_a_clone_error() {
        let code = include_str!("image/clone.rs");
        fn body<'a>(source: &'a str, start: &str) -> &'a str {
            source
                .split_once(start)
                .unwrap()
                .1
                .split_once("\n}")
                .unwrap()
                .0
        }
        let claim = body(code, "fn claim_vfork(");
        assert!(claim.find("claim_entry(").unwrap() < claim.find("work::reserve(").unwrap());
        assert!(claim.contains("release_work(work_base);"));
        assert_eq!(claim.matches("return Err(abi::errno::ENOMEM)").count(), 3);
        let failed = claim.split_once(".capture(i)").unwrap().1;
        assert!(
            failed.find("child.sets().capture(").unwrap()
                < failed.find("epoll::release_loans(").unwrap()
        );
        assert!(
            failed.find("epoll::release_loans(").unwrap()
                < failed.find("eventfd::release_loans(").unwrap()
        );
        assert!(failed.find("prepare_aliases(").unwrap() < failed.find("release_loans(").unwrap());
        assert!(
            failed.find("release_loans(").unwrap()
                < failed.find("release_work(work_base)").unwrap()
        );
        assert!(
            failed.find("release_work(work_base)").unwrap() < failed.find(".store(FREE").unwrap()
        );
        assert!(claim.find(".capture(i)").unwrap() < claim.find(".store(LIVE").unwrap());
        let release = body(code, "fn release_vfork(");
        assert!(
            release.find("epoll::release_loans(").unwrap()
                < release.find("eventfd::release_loans(").unwrap()
        );
        assert!(release.find("release_loans(").unwrap() < release.find(".store(FREE").unwrap());
        assert!(code.contains("eventfd::after_fork();"));
        let handler = code.split_once("fn child_call(").unwrap().1;
        assert!(!handler.contains("eventfd::object_at"));
        assert!(handler.contains("view.events().object("));
        let events = include_str!("image/eventfd.rs");
        let exec = body(events, "fn prepare_exec(");
        assert!(exec.contains("Some(v) => v.event(n)"));
        assert!(exec.contains("Some(v) => v.events().slot(index)"));
        let failed = body(events, "fn exec_failed(");
        assert!(failed.contains("view.events().slot(index)"));
    }

    #[test]
    fn eventfd_rules_accept_any_counter_a_sharer_may_write() {
        // The shared page is writable by every process sharing the object:
        // no value may panic, and results stay within the eventfd's range.
        let values = [0, 1, 2, EVENTFD_MAX - 1, EVENTFD_MAX, u64::MAX, 1 << 63];
        for &counter in &values {
            for &value in &values {
                if let Ok(next) = eventfd_after_write(counter, value) {
                    assert!(next <= EVENTFD_MAX && next >= counter);
                }
            }
            for semaphore in [false, true] {
                if let Some((read, next)) = eventfd_read(counter, semaphore) {
                    assert!(read != 0 && next < counter);
                }
            }
        }
        assert_eq!(eventfd_after_write(u64::MAX, 0), Err(EAGAIN));
        assert_eq!(eventfd_after_write(EVENTFD_MAX + 1, 1), Err(EAGAIN));
    }

    #[test]
    fn random_device_paths_flags_and_metadata_match_the_kernel_device() {
        use super::random_device::*;
        assert_eq!(minor(b"/dev/urandom"), Some(9));
        assert_eq!(minor(b"/dev/random"), Some(8));
        assert_eq!(minor(b"/dev/urandom2"), None);
        assert_eq!(minor(b"dev/urandom"), None);
        // The memory devices answer in place of the image's empty files
        // (the Kernel's success, EROFS or ENOENT); the random devices
        // answer where the Kernel has no file or keeps `/dev` (EACCES).
        for ret in [0, 7, -2, -30] {
            assert!(serves(MINOR_NULL, ret) && serves(MINOR_ZERO, ret), "{ret}");
        }
        assert!(!serves(MINOR_ZERO, -13) && !serves(MINOR_NULL, -1));
        assert!(serves(MINOR_URANDOM, -2) && serves(MINOR_RANDOM, -13));
        assert!(!serves(MINOR_URANDOM, 0) && !serves(MINOR_URANDOM, -30));
        assert_eq!(open_flags(O_RDONLY | O_CLOEXEC), Ok(O_RDONLY));
        assert_eq!(open_flags(O_WRONLY | O_TRUNC | O_CREAT), Ok(O_WRONLY));
        assert_eq!(open_flags(O_PATH | O_CLOEXEC | O_NONBLOCK), Ok(O_PATH));
        assert_eq!(open_flags(O_DIRECTORY), Err(-ENOTDIR));
        assert_eq!(open_flags(O_CREAT | O_EXCL), Err(-EEXIST));
        assert_eq!(open_flags(3), Err(-EINVAL));
        assert_eq!(open_flags(0x40_0000), Err(-EINVAL));
        assert!(can_read(O_RDONLY) && !can_read(O_WRONLY) && !can_read(O_PATH));
        assert!(can_write(O_WRONLY) && !can_write(O_RDONLY) && !can_write(O_PATH));
        assert_eq!(access(4, 0, false), 0);
        assert_eq!(access(1, 0, false), -EACCES);
        assert_eq!(access(8, 0, false), -EINVAL);
        assert_eq!(access(0, 0x400, true), -EINVAL);
        assert!(stat_flags_ok(AT_EMPTY_PATH) && !stat_flags_ok(0x2000));
        let st = stat(9);
        assert_eq!(u32::from_le_bytes(st[16..20].try_into().unwrap()), 0o020666);
        assert_eq!(u64::from_le_bytes(st[32..40].try_into().unwrap()), 0x109);
        assert_eq!(u64::from_le_bytes(st[8..16].try_into().unwrap()), 9);
    }

    use super::*;

    #[test]
    fn a_config_acts_only_when_well_formed_and_active() {
        assert_eq!(
            LibosConfigV1::new(LIBOS_FLAG_ACTIVE_V1 | LIBOS_FLAG_PATCH_V1).effective_flags(),
            LIBOS_FLAG_ACTIVE_V1 | LIBOS_FLAG_PATCH_V1
        );
        assert_eq!(LibosConfigV1::new(LIBOS_FLAG_PATCH_V1).effective_flags(), 0);
        assert_eq!(
            LibosConfigV1::new(LIBOS_FLAG_ACTIVE_V1 | LIBOS_FLAG_EXEC_V1).effective_flags(),
            LIBOS_FLAG_ACTIVE_V1 | LIBOS_FLAG_EXEC_V1
        );
        assert_eq!(LibosConfigV1::new(1 << 7).effective_flags(), 0);
        assert_eq!(LibosConfigV1::default().effective_flags(), 0);
        let mut wrong = LibosConfigV1::new(LIBOS_FLAG_ACTIVE_V1);
        wrong.version = 2;
        assert_eq!(wrong.effective_flags(), 0);
    }

    #[test]
    fn config_bytes_are_the_repr_c_layout() {
        let config = LibosConfigV1::new(LIBOS_FLAG_ACTIVE_V1);
        let bytes = config.to_bytes();
        assert_eq!(bytes.len(), 64);
        // SAFETY: repr(C) integers only.
        let raw =
            unsafe { core::slice::from_raw_parts((&raw const config).cast::<u8>(), bytes.len()) };
        assert_eq!(&bytes[..], raw);
    }

    #[test]
    fn initial_and_replacement_text_share_one_final_layout() {
        let lo = LINUX_LIBOS_BASE_V1;
        let hi = lo + 109 * 4096;
        let initial = LibosConfigV1::new(LIBOS_FLAG_ACTIVE_V1 | LIBOS_FLAG_PATCH_V1);
        let mut request = None;
        assert_eq!(
            initial.activate_text(lo, hi, |a, n, prot| {
                request = Some((a, n, prot));
                0
            }),
            Some(initial.flags)
        );
        assert_eq!(request, Some((lo, hi - lo, 5)));
        for failure in [-1, -22, 1] {
            assert_eq!(initial.activate_text(lo, hi, |_, _, _| failure), None);
        }
        let replaced = LibosConfigV1::new(initial.flags | LIBOS_FLAG_EXEC_V1);
        let no_call = |_, _, _| panic!("unexpected protection change");
        assert_eq!(
            replaced.activate_text(lo, hi, no_call),
            Some(replaced.flags)
        );
        assert_eq!(
            LibosConfigV1::default().activate_text(lo, hi, no_call),
            None
        );
        // The equality of the two linker addresses is checked at link
        // time. Rust may assume different extern objects cannot alias.
        assert!(include_str!("../linker.ld").contains("ASSERT(__libos_text_end == LIBOS_CONFIG,"));
        for (a, b) in [
            (lo + 4096, hi),
            (lo, lo),
            (lo, hi - 1),
            (lo, LINUX_LIBOS_LIMIT_V1),
        ] {
            for image in [initial, replaced] {
                assert_eq!(image.activate_text(a, b, no_call), None);
            }
        }
    }

    fn stack(words: &[u64]) -> impl Fn(usize) -> u64 + '_ {
        |i| words.get(i).copied().unwrap_or(u64::MAX)
    }

    #[test]
    fn auxv_is_found_after_argv_and_envp() {
        // argc=2, argv[0], argv[1], NULL, envp[0], NULL, AT_PHDR, AT_BASE, AT_ENTRY, AT_NULL
        let words = [
            2, 10, 11, 0, 20, 0, AT_PHDR, 0x100, AT_BASE, 0x3000, AT_ENTRY, 0x4000, 0, 0,
        ];
        let start = auxv_start(stack(&words), words.len()).unwrap();
        assert_eq!(start, 6);
        let entry = auxv_value_index(stack(&words), start, words.len(), AT_ENTRY).unwrap();
        assert_eq!(words[entry], 0x4000);
        assert_eq!(
            auxv_value_index(stack(&words), start, words.len(), AT_PHNUM),
            None
        );
        // No envp at all.
        let words = [0, 0, 0, AT_ENTRY, 7, 0, 0];
        let start = auxv_start(stack(&words), words.len()).unwrap();
        assert_eq!(
            words[auxv_value_index(stack(&words), start, words.len(), AT_ENTRY).unwrap()],
            7
        );
    }

    #[test]
    fn a_malformed_stack_has_no_auxv() {
        assert_eq!(auxv_start(stack(&[2, 10, 11, 5]), 4), None); // argv not NULL-terminated
        assert_eq!(auxv_start(stack(&[1, 10, 0, 20, 21]), 5), None); // envp runs off the limit
    }

    #[test]
    fn the_original_entry_is_the_interpreter_when_present() {
        assert_eq!(
            original_entry(0x3_0000_0000, 0x1c40, 0x3_1000_0100),
            0x3_0000_1c40
        );
        assert_eq!(original_entry(0, 0x1c40, 0x40_0100), 0x40_0100);
    }

    #[test]
    fn eventfd_counters_follow_linux() {
        assert_eq!(eventfd_after_write(0, 5), Ok(5));
        assert_eq!(eventfd_after_write(5, 0), Ok(5));
        assert_eq!(eventfd_after_write(0, u64::MAX), Err(EINVAL));
        assert_eq!(eventfd_after_write(0, EVENTFD_MAX), Ok(EVENTFD_MAX));
        assert_eq!(eventfd_after_write(1, EVENTFD_MAX), Err(EAGAIN));
        assert_eq!(eventfd_after_write(EVENTFD_MAX, 1), Err(EAGAIN));
        assert_eq!(eventfd_read(0, false), None);
        assert_eq!(eventfd_read(0, true), None);
        assert_eq!(eventfd_read(7, false), Some((7, 0)));
        assert_eq!(eventfd_read(7, true), Some((1, 6)));
    }

    #[test]
    fn control_messages_round_trip_and_stop_at_a_bad_header() {
        let mut buf = [0u8; 64];
        let mut used = 0;
        let rights = [3i32, 4, 5].map(i32::to_le_bytes).concat();
        assert!(cmsg::push(&mut buf, &mut used, 1, 1, &rights));
        assert_eq!(used, 32); // 16 + 12, aligned to 8
        assert!(cmsg::push(&mut buf, &mut used, 1, 2, &[9u8; 12]));
        assert_eq!(used, 64);
        assert!(!cmsg::push(&mut buf, &mut used, 1, 1, &[]));
        let mut seen = Vec::new();
        cmsg::each(&buf, |level, kind, data| {
            seen.push((level, kind, data.to_vec()))
        });
        assert_eq!(seen.len(), 2);
        assert_eq!((seen[0].0, seen[0].1), (1, 1));
        assert_eq!(cmsg::fd_at(&seen[0].2, 2), 5);
        assert_eq!(seen[1].2, vec![9u8; 12]);
        // A length past the end or below the header ends the walk.
        let mut bad = buf;
        bad[32..40].copy_from_slice(&100u64.to_le_bytes());
        let mut count = 0;
        cmsg::each(&bad, |_, _, _| count += 1);
        assert_eq!(count, 1);
        bad[0..8].copy_from_slice(&8u64.to_le_bytes());
        count = 0;
        cmsg::each(&bad, |_, _, _| count += 1);
        assert_eq!(count, 0);
    }

    #[test]
    fn retiring_set_waits_for_the_last_add_even_after_an_earlier_leave_saw_zero() {
        use super::wait_rules::SetLease;

        let set = SetLease::new();
        assert!(set.free());
        set.publish();
        assert!(set.enter());
        assert!(!set.leave());
        // The former zero-user observation must not authorize cleanup
        // after this new entrant starts an ADD and another thread closes.
        assert!(set.enter());
        assert!(set.retire());
        assert!(!set.live());
        assert!(!set.enter());
        assert!(!set.leave()); // closer
        assert!(!set.free());
        let mut late_pin = Some(31);
        assert!(set.leave()); // ADD publishes its pin, then leaves
        assert_eq!(late_pin.take(), Some(31));
        assert!(!set.enter());
        assert!(!set.free());
        set.finish();
        assert!(set.free());
        set.publish();
        assert!(set.retire());
        assert!(set.leave());
    }

    #[test]
    fn two_users_and_last_close_have_exactly_one_cleanup_in_every_order() {
        use super::wait_rules::SetLease;

        // All 6! / (2!)^3 schedules preserving each participant's two
        // steps. An ADD publishes its pin immediately before its leave.
        let mut schedules = 0;
        for mut order in 0..729usize {
            let mut steps = [0; 6];
            let mut counts = [0; 3];
            for step in &mut steps {
                *step = order % 3;
                order /= 3;
                counts[*step] += 1;
            }
            if counts != [2, 2, 2] {
                continue;
            }
            schedules += 1;
            let set = SetLease::new();
            set.publish();
            let mut started = [false; 3];
            let mut held = [false; 3];
            let mut pins = 0;
            let mut releases = 0;
            for who in steps {
                if !started[who] {
                    started[who] = true;
                    if who == 2 {
                        assert!(set.retire());
                        held[who] = true;
                    } else {
                        held[who] = set.enter();
                        assert_eq!(held[who], !started[2]);
                    }
                } else if held[who] {
                    if who == 1 {
                        pins += 1;
                    }
                    held[who] = false;
                    let cleanup = set.leave();
                    assert_eq!(cleanup, started[2] && !held.contains(&true));
                    if cleanup {
                        assert!(!set.enter());
                        assert!(!set.free());
                        pins = 0;
                        releases += 1;
                        set.finish();
                    }
                }
            }
            assert_eq!((pins, releases, set.free()), (0, 1, true));
        }
        assert_eq!(schedules, 90);
    }

    #[test]
    fn private_fork_drops_copied_users_and_drains_interrupted_retirement() {
        use super::wait_rules::SetLease;

        let set = SetLease::new();
        set.publish();
        assert!(set.enter());
        assert!(!set.after_fork());
        assert!(set.retire());
        assert!(set.leave());
        set.finish();
        set.publish();
        assert!(set.enter());
        assert!(set.retire());
        assert!(set.after_fork());
        assert!(!set.enter());
        set.finish();
        assert!(set.free());
    }

    #[test]
    fn a_shared_child_cannot_remove_parent_interests_even_with_a_matching_owner() {
        use super::wait_rules::NumberView::*;

        for fd in [0, 17, 4096, 8193] {
            for view in [Child(None), Child(Some(fd + 1))] {
                assert!(!view.visible(fd)); // close or dup3 onto the watched pipe
                assert!(!view.owns_close());
            }
            assert!(Child(Some(fd)).visible(fd));
            // Even a CLOSED fact on an inherited number is local to that child.
            assert!(!Child(Some(fd)).owns_close());
            assert!(Local.visible(fd));
            assert!(Local.owns_close());
        }
    }

    #[test]
    fn ready_rows_cannot_consume_a_reused_or_rearmed_oneshot() {
        use super::wait_rules::Registration;

        let a = Registration {
            tag: 0x8000_0031,
            key: 7 << 1,
        };
        let b = Registration {
            tag: a.tag + 1,
            key: 9 << 1,
        };
        assert!(a.kernel_row(7, 0x31));
        assert!(!a.kernel_row(7, 0x32));
        assert!(!b.kernel_row(7, 0x32));
        assert!(!a.kernel_row(-1, 0x31));
        let object = Registration { key: 15, ..a };
        assert!(!object.kernel_row(7, 0x31));
        assert!(!a.current(Registration { key: b.key, ..a }, 8, 8));
        assert!(!a.current(Registration { tag: b.tag, ..a }, 8, 8));
        assert!(!a.current(a, 8, 9)); // MOD changed data and rearmed the same key
        assert!(!a.current(a, 8, 8 + 2 * 256)); // generation byte wrapped
        let mut enabled = true;
        let mut take = |armed: Registration, revision| {
            if !enabled || !armed.current(b, revision, 10) {
                return None;
            }
            enabled = false;
            Some(0xbbaa)
        };
        // A was ready, then DEL(A) and ADD(B) reused its slot. Neither
        // the data nor B's one-shot may be touched until a fresh scan.
        assert_eq!(take(a, 8), None);
        assert_eq!(take(b, 10), Some(0xbbaa));
        assert_eq!(take(b, 10), None);
    }

    #[test]
    fn nested_edges_survive_immediate_rearm_without_consuming_the_inner_oneshot() {
        use super::wait_rules::*;

        let edge = EPOLLET | EPOLLIN;
        let first = u64::MAX - 1;
        assert_eq!(nested_report(edge, true, true, 0, first), Some(EPOLLIN));
        assert_eq!(nested_report(edge, true, false, first, first), None);
        assert_eq!(
            nested_report(EPOLLIN, true, false, first, first),
            Some(EPOLLIN)
        );
        // Inner ONESHOT was consumed, then rearmed before the next outer scan.
        for revision in [u64::MAX, 0, first - 256] {
            assert_eq!(nested_report(edge, false, false, first, revision), None);
            assert_eq!(
                nested_report(edge, true, false, first, revision),
                Some(EPOLLIN)
            );
            assert_eq!(nested_report(edge, true, false, revision, revision), None);
            assert_eq!(nested_report(EPOLLOUT, true, true, first, revision), None);
        }
        // Seeing an empty inner set also rearms without a MOD.
        assert_eq!(nested_report(edge, false, true, first, first), None);
        assert_eq!(nested_report(edge, true, true, first, first), Some(EPOLLIN));
    }

    #[test]
    fn epoll_pwait2_timeouts_round_up_to_epoll_pwait_milliseconds() {
        use super::wait_rules::*;
        assert_eq!(pwait2_timeout_ms(0, 0), Some(0));
        assert_eq!(pwait2_timeout_ms(0, 1), Some(1));
        assert_eq!(pwait2_timeout_ms(0, 1_000_000), Some(1));
        assert_eq!(pwait2_timeout_ms(1, 500_000_001), Some(1501));
        assert_eq!(pwait2_timeout_ms(i64::MAX, 0), Some(i32::MAX as i64));
        assert_eq!(pwait2_timeout_ms(-1, 0), None);
        assert_eq!(pwait2_timeout_ms(0, 1_000_000_000), None);
        assert_eq!(pwait2_timeout_ms(0, -1), None);
    }

    #[test]
    fn native_registration_keys_do_not_turn_into_event_keys_above_the_fast_table() {
        use super::linux_values::NOFILE_LIMIT;
        use super::wait_rules::*;
        for n in [0, 4095, 4096, 5000, 8191, NOFILE_LIMIT - 1] {
            let key = n << 1;
            assert_eq!(kernel_number(key), Some(n));
            assert_eq!(kernel_number(key | 1), None);
            assert!(same_registration(0x8000_0033, key, key, n));
            assert!(!same_registration(0x8000_0033, key, key ^ 2, n ^ 1));
        }
        assert_eq!(kernel_number(NOFILE_LIMIT << 1), None);
        assert_eq!(kernel_number(u64::MAX - 1), None);
    }

    #[test]
    fn a_poll_wait_announces_every_counter_once_even_past_a_set_page() {
        use super::wait_rules::*;
        let mut armed = Announcements::<512>::new();
        let mut arrivals = [0; 512];
        armed.arm(511, |_| None);
        armed.arm(512, |_| panic!());
        for pass in 1..=2 {
            for n in (0..512u16).rev() {
                for _ in 0..3 {
                    armed.arm(n, |id| {
                        arrivals[id as usize] += 1;
                        Some(u64::from(id) * 2 + 1)
                    });
                }
            }
            assert_eq!(arrivals, [pass; 512]);
            let mut departures = [0; 512];
            armed.disarm(|id, key| {
                assert_eq!(key, u64::from(id) * 2 + 1);
                departures[id as usize] += 1;
            });
            armed.disarm(|_, _| panic!());
            assert_eq!(departures, [1; 512]);
        }
    }

    #[test]
    fn duplicate_poll_rows_request_independent_masks_under_one_announcement() {
        use super::wait_rules::*;
        for rows in [100, 101, 129, 256, 1024] {
            let mut armed = Announcements::<512>::new();
            let mut arrivals = 0;
            let ready = eventfd_ready(1);
            let mut count = 0;
            for i in 0..rows {
                let mask = [POLLIN, 0, POLLOUT, POLLIN | POLLOUT][i % 4];
                armed.arm(511, |_| {
                    arrivals += 1;
                    Some(19)
                });
                let bits = poll_revents(mask as u16, ready);
                assert_eq!(u32::from(bits), mask);
                count += usize::from(bits != 0);
            }
            assert_eq!(count, rows - (rows + 2) / 4);
            assert_eq!(arrivals, 1);
            let mut released = Vec::new();
            armed.disarm(|id, key| released.push((id, key)));
            assert_eq!(released, [(511, 19)]);
        }
    }

    #[test]
    fn shared_event_keys_still_require_the_registered_descriptor_number() {
        use super::wait_rules::*;
        for fd in [0, 1, 4095, 4096, 8192, (1 << 22) - 1] {
            for object in [1, 7, u64::MAX] {
                let record = registration_number(object, fd).unwrap();
                assert_eq!(record & 0xc000_00ff, 0);
                let tag = record | (1 << 31) | 0xff;
                assert_eq!(Registration { tag, key: object }.alias_hint(), fd);
                assert!(same_registration(tag, object, object, fd));
                assert!(!same_registration(tag, object, object, fd ^ 1));
                assert!(!same_registration(tag, object, object ^ 2, fd));
            }
        }
        assert_eq!(registration_number(7, 1 << 22), None);
        assert_eq!(registration_number(7, u64::MAX), None);
        assert!(same_registration(0x8000_00fe, 8, 8, 4));
        assert!(!same_registration(0x8000_00fe, 8, 6, 3));
    }

    #[test]
    fn epoll_masks_are_checked_as_the_kernel_checks_them() {
        use super::wait_rules::*;
        assert!(ctl_events_valid(EPOLL_CTL_ADD, EPOLLIN | EPOLLET));
        assert!(ctl_events_valid(
            EPOLL_CTL_MOD,
            EPOLLIN | EPOLLOUT | EPOLLONESHOT
        ));
        assert!(ctl_events_valid(EPOLL_CTL_ADD, EPOLLIN | EPOLLEXCLUSIVE));
        assert!(!ctl_events_valid(EPOLL_CTL_MOD, EPOLLIN | EPOLLEXCLUSIVE));
        assert!(!ctl_events_valid(
            EPOLL_CTL_ADD,
            EPOLLEXCLUSIVE | EPOLLONESHOT
        ));
        assert!(!ctl_events_valid(EPOLL_CTL_ADD, 1 << 29)); // EPOLLWAKEUP, as the Kernel
        assert!(!ctl_events_valid(EPOLL_CTL_ADD, 0x40)); // EPOLLRDNORM, as the Kernel
    }

    #[test]
    fn kernel_readiness_converts_to_poll_bits_and_back() {
        use super::wait_rules::*;
        use abi::poll_arm::*;
        assert_eq!(want_of(EPOLLIN | EPOLLOUT), READY_READ_V1 | READY_WRITE_V1);
        assert_eq!(
            want_of(EPOLLRDHUP | EPOLLPRI | EPOLLET | EPOLLONESHOT),
            READY_READ_END_V1 | READY_URGENT_V1
        );
        // Errors and hang-ups are not wanted: the Kernel always tells them.
        assert_eq!(want_of(EPOLLERR | EPOLLHUP), 0);
        assert_eq!(bits_of(READY_READ_V1 | READY_HUP_V1), EPOLLIN | EPOLLHUP);
        assert_eq!(bits_of(READY_ERR_V1 | READY_WRITE_V1), EPOLLERR | EPOLLOUT);
        assert_eq!(
            bits_of(READY_READ_END_V1 | READY_URGENT_V1),
            EPOLLRDHUP | EPOLLPRI
        );
        assert_eq!(bits_of(READY_CLOSED_V1), POLLNVAL);
        assert_eq!(bits_of(0), 0);
    }

    /// An edge-triggered entry's judgment of a channel: its report and what
    /// it remembers.
    fn judged(info: &abi::channel::QueryV1, seen: u64, refused: u32) -> (Option<u32>, u64) {
        use super::wait_rules::*;
        let level = |bit| if channel_not_ready(info, bit) { 0 } else { bit };
        let ready = level(EPOLLIN) | level(EPOLLOUT);
        let (ready, last) = channel_edges(info, ready, seen, refused);
        (
            level_report(EPOLLIN | EPOLLOUT | EPOLLET, ready, false, last),
            sampled_level(seen, seen, ready, info.queued).unwrap(),
        )
    }

    #[test]
    fn an_edge_reader_is_told_of_each_transfer_also_with_others_unread() {
        use super::wait_rules::*;
        use abi::channel::{PEER_RECEIVES_V1, PEER_SENDS_V1, QueryV1, RECV_RECORD_V1};
        let both = Some(EPOLLIN | EPOLLOUT);
        let mut info = QueryV1 {
            peer: PEER_SENDS_V1 | PEER_RECEIVES_V1,
            room: 100,
            ..QueryV1::default()
        };
        let (report, seen) = judged(&info, 0, 0);
        assert_eq!(report, Some(EPOLLOUT));
        info.queued = 5;
        let (report, seen) = judged(&info, seen, 0);
        assert_eq!(report, both);
        // Nothing new, also after a part was read.
        assert_eq!(judged(&info, seen, 0), (None, seen));
        info.queued = 3;
        let part = after_receive(seen, 2);
        assert_eq!(judged(&info, part, 0), (None, part));
        // More came: with the rest unread, and as much as was read.
        info.queued = 5;
        assert_eq!(judged(&info, part, 0).0, both);
        assert_eq!(judged(&info, after_receive(seen, 5), 0).0, both);
        // An empty record is readable, and new once the others are drained.
        info.queued = 0;
        info.next_flags = RECV_RECORD_V1;
        assert_eq!(judged(&info, after_drain(seen), 0).0, both);
        // The largest queue fits what is remembered.
        info.queued = abi::channel::MAX_CAPACITY_V1;
        let full = judged(&info, u64::MAX, 0).1;
        assert_eq!(seen_unread(full), info.queued);
        assert_eq!(seen_unread(after_receive(full, u64::MAX)), 0);
    }

    #[test]
    fn an_edge_writer_is_told_of_room_after_a_send_found_none() {
        use super::wait_rules::*;
        use abi::channel::{PEER_RECEIVES_V1, PEER_SENDS_V1, QueryV1};
        let mut info = QueryV1 {
            peer: PEER_SENDS_V1 | PEER_RECEIVES_V1,
            room: 8,
            ..QueryV1::default()
        };
        let seen = judged(&info, 0, 0).1;
        // Room beside room is no news.
        info.room = 9;
        assert_eq!(judged(&info, seen, 0).0, None);
        let full = after_full(seen);
        assert_eq!(judged(&info, full, 0).0, Some(EPOLLOUT));
        // A scan from before the refusal cannot say that there is room.
        assert_eq!(sampled_level(seen, full, EPOLLOUT, 0), None);
        // A message too long for the room of 9 (ten less one) waits for more.
        assert_eq!(judged(&info, seen, 10).0, None);
        info.room = 10;
        assert_eq!(judged(&info, seen, 10).0, Some(EPOLLOUT));
    }

    #[test]
    fn a_kernel_entry_reports_a_level_while_it_lasts_and_an_edge_once() {
        use super::wait_rules::*;
        // Level-triggered: while ready, only what is wanted (and the ends).
        assert_eq!(
            level_report(EPOLLIN, EPOLLIN | EPOLLOUT | EPOLLRDHUP, false, EPOLLIN),
            Some(EPOLLIN)
        );
        assert_eq!(level_report(EPOLLOUT, EPOLLIN, false, 0), None);
        assert_eq!(
            level_report(0, EPOLLHUP | EPOLLIN, false, EPOLLHUP),
            Some(EPOLLHUP)
        );
        // Edge-triggered: once fresh, then only with a bit it did not have.
        let et = EPOLLIN | EPOLLOUT | EPOLLET;
        assert_eq!(level_report(et, EPOLLOUT, true, EPOLLOUT), Some(EPOLLOUT));
        assert_eq!(level_report(et, EPOLLOUT, false, EPOLLOUT), None);
        assert_eq!(
            level_report(et, EPOLLOUT | EPOLLHUP, false, EPOLLOUT),
            Some(EPOLLOUT | EPOLLHUP)
        );
        assert_eq!(level_report(et, EPOLLHUP, false, EPOLLHUP), None);
    }

    #[test]
    fn an_eventfd_is_ready_as_linux_reports_it_for_any_counter() {
        use super::wait_rules::*;
        assert_eq!(eventfd_ready(0), EPOLLOUT);
        assert_eq!(eventfd_ready(1), EPOLLIN | EPOLLOUT);
        assert_eq!(eventfd_ready(EVENTFD_MAX - 1), EPOLLIN | EPOLLOUT);
        assert_eq!(eventfd_ready(EVENTFD_MAX), EPOLLIN);
        assert_eq!(eventfd_ready(u64::MAX), EPOLLIN | EPOLLERR);
    }

    #[test]
    fn level_entries_report_while_ready_and_edge_entries_once_per_change() {
        use super::wait_rules::*;
        let g = generations;
        // Level: while ready, whatever was seen.
        assert_eq!(
            report(EPOLLIN, EPOLLIN | EPOLLOUT, false, g(1, 0), g(1, 0)),
            Some(EPOLLIN)
        );
        assert_eq!(report(EPOLLIN, EPOLLOUT, false, 0, 0), None);
        assert_eq!(
            report(EPOLLOUT, EPOLLIN | EPOLLOUT, false, 0, 0),
            Some(EPOLLOUT)
        );
        // Edge: a new write reports readability once (the counter may stay
        // non-zero, as with a waker that never reads).
        let et = EPOLLIN | EPOLLET;
        assert_eq!(
            report(et, EPOLLIN | EPOLLOUT, true, 0, g(3, 0)),
            Some(EPOLLIN)
        );
        assert_eq!(
            report(et, EPOLLIN | EPOLLOUT, false, g(3, 0), g(3, 0)),
            None
        );
        assert_eq!(
            report(et, EPOLLIN | EPOLLOUT, false, g(3, 0), g(4, 0)),
            Some(EPOLLIN)
        );
        assert_eq!(
            report(et, EPOLLIN | EPOLLOUT, false, g(3, 0), g(3, 1)),
            None
        );
        assert_eq!(report(et, EPOLLOUT, false, g(3, 0), g(4, 0)), None); // written, then read to zero
        // Writable edges come with reads.
        let etw = EPOLLOUT | EPOLLET;
        assert_eq!(
            report(etw, EPOLLOUT, false, g(1, 1), g(1, 2)),
            Some(EPOLLOUT)
        );
        assert_eq!(report(etw, EPOLLOUT, false, g(1, 1), g(2, 1)), None);
        // An error (a counter a sharer set to u64::MAX) always reports.
        assert_eq!(
            report(et, EPOLLIN | EPOLLERR, false, g(3, 0), g(3, 0)),
            Some(EPOLLIN | EPOLLERR)
        );
        assert!(keeps_doorbell(EPOLLIN, false));
        assert!(!keeps_doorbell(et, false));
        assert!(!keeps_doorbell(EPOLLIN, true));
        assert!(!keeps_doorbell(EPOLLOUT, false));
    }

    #[test]
    fn poll_and_select_bits_follow_the_readiness() {
        use super::wait_rules::*;
        assert_eq!(poll_revents(POLLIN as u16, eventfd_ready(0)), 0);
        assert_eq!(poll_revents(POLLIN as u16, eventfd_ready(2)), POLLIN as u16);
        assert_eq!(poll_revents(0, eventfd_ready(u64::MAX)), POLLERR as u16);
        assert_eq!(
            poll_revents((POLLIN | POLLOUT) as u16, eventfd_ready(2)),
            (POLLIN | POLLOUT) as u16
        );
        assert_eq!(select_ready(eventfd_ready(0)), (false, true, false));
        assert_eq!(select_ready(eventfd_ready(5)), (true, true, false));
        assert_eq!(select_ready(eventfd_ready(u64::MAX)), (true, true, false));
        let mut set = [0u64; 2];
        fd_put(&mut set, 70, true);
        assert!(fd_isset(&set, 70) && !fd_isset(&set, 6) && !fd_isset(&set, 4096));
        fd_put(&mut set, 70, false);
        fd_put(&mut set, 4096, true); // outside the set: ignored
        assert_eq!(set, [0, 0]);
    }

    #[test]
    fn tokens_are_told_from_application_data_and_bounded() {
        use super::wait_rules::*;
        let t = token(0x1234, 7, 5);
        assert_eq!(untoken(t, 0x1234, 64), Some((7, 5)));
        assert!(is_token(t));
        assert_eq!(untoken(t, 0x1235, 64), None); // another set's
        assert_eq!(untoken(t, 0x1234, 5), None);
        assert_eq!(untoken(0x0000_ffff_1234_5678, 0x1234, 64), None); // a user pointer
        assert!(!is_token(0x0000_ffff_1234_5678));
        assert_eq!(untoken(3, 0, 64), None); // a small token
        assert_eq!(untoken(token(1, 0, 0xff), 1, 64), None);
    }

    #[test]
    fn deadlines_and_time_left_saturate() {
        use super::wait_rules::*;
        let f = 24_000_000;
        assert_eq!(deadline_ms(100, f, -1), None);
        assert_eq!(deadline_ms(100, f, 0), Some(100));
        assert_eq!(deadline_ms(100, f, 1000), Some(100 + f));
        assert_eq!(deadline_ms(u64::MAX - 1, f, 5), Some(u64::MAX));
        assert_eq!(left_ms(0, f, f), 1000);
        assert_eq!(left_ms(0, 1, f), 1); // rounded up
        assert_eq!(left_ms(5, 5, f), 0);
        assert_eq!(left_ms(9, 5, f), 0);
        assert_eq!(left_ms(0, u64::MAX, 1), i32::MAX);
        assert_eq!(deadline_ts(0, f, -1, 0), None);
        assert_eq!(deadline_ts(0, f, 1, 500_000_000), Some(f + f / 2));
        assert_eq!(left_ts(0, f + f / 2, f), (1, 500_000_000));
        assert_eq!(left_ts(10, 5, f), (0, 0));
        assert_eq!(deadline_ts(0, f, i64::MAX, 0), Some(u64::MAX));
    }

    #[test]
    fn branches_encode_within_reach_only() {
        assert_eq!(encode_branch(0x1000, 0x1000), Some(0x1400_0000));
        assert_eq!(encode_branch(0x1000, 0x1004), Some(0x1400_0001));
        assert_eq!(encode_branch(0x1004, 0x1000), Some(0x17ff_ffff));
        assert_eq!(
            encode_branch(0, (1 << 27) - 4),
            Some(0x1400_0000 | 0x01ff_ffff)
        );
        assert_eq!(encode_branch(0, 1 << 27), None);
        assert_eq!(encode_branch(1 << 27, 0), Some(0x1600_0000));
        assert_eq!(encode_branch((1 << 27) + 4, 0), None);
        assert_eq!(encode_branch(0, 2), None);
    }
}

/// Interleavings of one writer and two edge-triggered epoll waiters of one
/// eventfd (`image/eventfd.rs`, `image/epoll.rs`), with the readiness and
/// doorbell rules the image applies (`wait_rules`). Every step of the
/// writer and the waiters is interleaved with every other; a state where
/// the writer is done and both waiters sleep must leave neither waiter with
/// a generation it has not reported. The stage 4a wait (the Kernel sleeps
/// on the doorbell's level) has such a state: a waiter that looked at the
/// counter before a write sleeps after the other waiter drained the byte.
/// The stage 4b-1 wait (enrolled before looking again, woken by the write
/// itself, judging again after every wake) has none.
#[cfg(test)]
mod doorbell_model {
    use super::wait_rules::{self as rules, EPOLLET, EPOLLIN};
    use std::collections::HashSet;
    use std::vec::Vec;

    #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
    enum Wait {
        /// Stage 4a: the Kernel's epoll_pwait on the doorbell (level).
        Kernel,
        /// Stage 4b-1: arming, the WaitSet, arming again.
        Armed,
    }

    #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
    struct Waiter {
        pc: u8,
        /// Write generation last reported.
        seen: u8,
        /// Enrolled on the doorbell's read end (stage 4b-1).
        enrolled: bool,
        /// A WaitSet wake not yet consumed.
        woken: bool,
    }

    #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
    struct State {
        /// Writes so far (the counter is never read: it is non-zero once written).
        wseq: u8,
        /// The doorbell's unacknowledged rings (a bell end's count, stage
        /// 4c-1; a pipe's bytes before). It saturates and a ring never
        /// fails for room.
        bytes: u8,
        sleepers: u8,
        writer: u8,
        writes: u8,
        w: [Waiter; 2],
    }

    const WRITES: u8 = 2;
    const EVENTS: u32 = EPOLLIN | EPOLLET;

    /// The waiter's entry reports now (`rules::report`, as `entry_report`).
    fn reports(seen: u8, wseq: u8) -> bool {
        let ready = rules::eventfd_ready(u64::from(wseq));
        rules::report(
            EVENTS,
            ready,
            false,
            rules::generations(u32::from(seen), 0),
            rules::generations(u32::from(wseq), 0),
        )
        .is_some()
    }

    /// The doorbell after this waiter handled its token (`doorbell`): a
    /// waiter that keeps no byte drains it.
    fn after_doorbell(bytes: u8) -> u8 {
        if rules::keeps_doorbell(EVENTS, false) {
            bytes
        } else {
            0
        }
    }

    fn writer_steps(s: &State, out: &mut Vec<State>) {
        let mut n = *s;
        match s.writer {
            0 if s.writes < WRITES => {
                // Counter and write generation first.
                n.wseq += 1;
                n.writer = 1;
            }
            1 => {
                n.writer = if s.sleepers != 0 { 2 } else { 0 };
                if s.sleepers == 0 {
                    n.writes += 1;
                }
            }
            2 => {
                // The ring: it wakes every enrolled reader.
                n.bytes = (s.bytes + 1).min(3);
                for w in n.w.iter_mut() {
                    if w.enrolled {
                        w.woken = true;
                    }
                }
                n.writes += 1;
                n.writer = 0;
            }
            _ => return,
        }
        out.push(n);
    }

    fn waiter_step(s: &State, i: usize, wait: Wait) -> Option<State> {
        let mut n = *s;
        let w = s.w[i];
        let me = &mut n.w[i];
        match (wait, w.pc) {
            // Stage 4a: announce, look again, sleep on the doorbell's level.
            (Wait::Kernel, 0) => {
                n.sleepers += 1;
                me.pc = 1;
            }
            (Wait::Kernel, 1) => {
                if reports(w.seen, s.wseq) {
                    n.sleepers -= 1;
                    me.seen = s.wseq;
                    me.pc = 0;
                } else {
                    me.pc = 2;
                }
            }
            // The Kernel returns only while the doorbell holds a byte (its
            // resumption judges the level again).
            (Wait::Kernel, 2) if s.bytes != 0 => me.pc = 3,
            (Wait::Kernel, 3) => {
                n.sleepers -= 1;
                if reports(w.seen, s.wseq) {
                    me.seen = s.wseq;
                }
                n.bytes = after_doorbell(s.bytes);
                me.pc = 0;
            }
            // Stage 4b-1 (`arm_pwait`).
            (Wait::Armed, 0) => {
                if reports(w.seen, s.wseq) {
                    // A scan: withdraws the enrollment, reports, handles the token.
                    me.enrolled = false;
                    me.seen = s.wseq;
                    if s.bytes != 0 {
                        n.bytes = after_doorbell(s.bytes);
                    }
                } else {
                    n.sleepers += 1;
                    me.pc = 2;
                }
            }
            (Wait::Armed, 2) => {
                // Enrolled first, then the set is judged: a byte is a token.
                me.enrolled = true;
                if s.bytes != 0 {
                    me.enrolled = false;
                    me.pc = 5;
                } else {
                    me.pc = 3;
                }
            }
            (Wait::Armed, 3) => {
                // Looked at again after enrolling.
                if reports(w.seen, s.wseq) {
                    n.sleepers -= 1;
                    me.pc = 0;
                } else {
                    me.pc = 4;
                }
            }
            (Wait::Armed, 4) if w.woken => {
                me.woken = false;
                n.sleepers -= 1;
                me.pc = 0;
            }
            (Wait::Armed, 5) => {
                n.sleepers -= 1;
                if reports(w.seen, s.wseq) {
                    me.seen = s.wseq;
                }
                n.bytes = after_doorbell(s.bytes);
                me.pc = 0;
            }
            _ => return None,
        }
        Some(n)
    }

    /// Final states with a sleeping waiter that missed a write.
    fn missed(waits: [Wait; 2]) -> Vec<State> {
        let mut seen = HashSet::new();
        let mut stack = std::vec![State::default()];
        let mut bad = Vec::new();
        while let Some(s) = stack.pop() {
            if !seen.insert(s) {
                continue;
            }
            let mut next = Vec::new();
            writer_steps(&s, &mut next);
            for (i, wait) in waits.iter().enumerate() {
                next.extend(waiter_step(&s, i, *wait));
            }
            if next.is_empty() && s.w.iter().any(|w| w.seen != s.wseq) {
                bad.push(s);
            }
            stack.extend(next);
        }
        assert!(seen.len() > 50, "the model explores its interleavings");
        bad
    }

    #[test]
    fn kernel_level_waits_can_sleep_past_a_write_another_waiter_drained() {
        let bad = missed([Wait::Kernel, Wait::Kernel]);
        assert!(!bad.is_empty());
        // The record: the writer is done, the byte is gone and a waiter
        // sleeps in the Kernel with the last write unreported.
        assert!(bad.iter().any(|s| s.bytes == 0
            && s.wseq == WRITES
            && s.w.iter().any(|w| w.pc == 2 && w.seen < WRITES)));
    }

    #[test]
    fn armed_waits_see_every_write_whoever_drains_the_doorbell() {
        assert_eq!(missed([Wait::Armed, Wait::Armed]), Vec::new());
    }
}

/// Where a wait goes (stage 4b-2, `image/mod.rs`, `image/clone.rs`,
/// `image/arm.rs`, `image/epoll.rs`): no wait of the application sleeps in
/// the Kernel, and in a process that may have a Linux syscall filter the
/// filter answers the application's wait call before the libOS serves it.
#[cfg(test)]
mod wait_routes {
    const MOD: &str = include_str!("image/mod.rs");
    const CLONE: &str = include_str!("image/clone.rs");
    const ARM: &str = include_str!("image/arm.rs");

    fn between<'a>(source: &'a str, start: &str, end: &str) -> &'a str {
        let (_, rest) = source.split_once(start).expect(start);
        rest.split_once(end).expect(end).0
    }

    fn at(source: &str, needle: &str) -> usize {
        source.find(needle).expect(needle)
    }

    #[test]
    fn a_rejected_dup3_keeps_the_target_metadata_and_epoll_registration() {
        let dispatch = between(MOD, "fn serve(", "\n}\n");
        let route = between(dispatch, "if nr == eventfd::NR_DUP3 {", "\n    }");
        assert!(at(dispatch, "clone::child_call(") < at(dispatch, "return duplicate_onto("));
        assert!(at(route, "patch::judged_call(") < at(route, "return duplicate_onto("));
        assert!(!dispatch.contains("epoll::closed(b)"));
        assert!(!dispatch.contains("pipe::forget(b)"));
        assert!(!dispatch.contains("direct::closing(b)"));
        let replace = between(MOD, "fn duplicate_onto(", "\n}\n");
        let called = at(
            replace,
            "let ret = eventfd::replace_number(old, new, flags);",
        );
        let guard = at(replace, "if ret != new as i64 {\n        return ret;");
        assert!(called < guard);
        assert!(at(replace, "epoll::reserve(new)") < called);
        for update in [
            "epoll::closed(new)",
            "pipe::forget(new)",
            "named::forget(new)",
            "fifo::forget(new)",
            "eventfd::replaced(old, new)",
            "pty::replaced(old, new)",
            "random::forget(new)",
            "uevent::replaced(old, new)",
            "inet::replaced(old, new)",
            "pipe_duplicated(",
            "direct::duplicated(",
        ] {
            assert!(guard < at(replace, update), "{update}");
        }
        assert!(at(replace, "pipe::forget(new)") < at(replace, "pipe_duplicated("));
        let events = include_str!("image/eventfd.rs");
        let native = between(events, "fn replace_number(", "\n}\n");
        assert!(native.contains("replace_hidden(old, new, flags, relocated)"));
        let hidden = between(events, "fn replace_hidden(", "\n}\n");
        assert!(at(hidden, "if is_error(result)") < at(hidden, "commit(new as i32, moved as i32)"));
        let direct = include_str!("image/direct.rs");
        let bound = between(direct, "fn before_replacement(", "\n}\n");
        assert!(at(bound, "!outside_table(new)") < at(bound, "closing(new)"));
        assert!(at(bound, "eventfd::F_GETFD") < at(bound, "closing(new)"));
    }

    /// Another thread's exec ends the rest first: only a process that is not
    /// a vfork child asks, no lock the hand-off note takes is left with a
    /// thread that ended, and past that point nothing returns.
    #[test]
    fn an_exec_of_several_threads_goes_on_alone_or_changes_nothing() {
        let exec = include_str!("image/exec.rs");
        let swap = between(exec, "fn swap(view: Option<ChildView>)", "\n}\n");
        let guard = at(swap, "if ret != -EBUSY || view.is_some() || !alone() {");
        assert!(at(swap, "let ret = swap_once(view);") < guard);
        assert!(guard < at(swap, "NR_EXIT_GROUP"));
        assert_eq!(swap.matches("swap_once(view)").count(), 2);
        let alone = between(exec, "fn alone() -> bool", "\n}\n");
        let asked = at(alone, "SUCCESSION_FORM_V1");
        for (part, file) in [
            ("eventfd", include_str!("image/eventfd.rs")),
            ("epoll", include_str!("image/epoll.rs")),
            ("pty", include_str!("image/pty.rs")),
            ("console", include_str!("image/console.rs")),
        ] {
            assert!(at(alone, &format!("{part}::hold();")) < asked, "{part}");
            assert!(asked < at(alone, &format!("{part}::free();")), "{part}");
            assert!(file.contains("pub(super) fn hold() {"), "{part}");
        }
        // An image a server built for one thread is not another's.
        let server = between(exec, "fn server_built(", "\n}\n");
        assert!(server.contains("swap_once(None)") && server.contains("[ESTALE, EBUSY]"));
    }

    #[test]
    fn a_wait_from_a_rewritten_site_is_judged_before_it_is_served() {
        // `dispatch` raises SIGPIPE around `serve`, which routes the call.
        let dispatch = between(MOD, "fn serve(", "\n}\n");
        // Stage EP: epoll_ctl issues no Kernel call, so it is judged first too.
        let rejudge = at(
            dispatch,
            "epoll::NR_EPOLL_CTL | epoll::NR_EPOLL_PWAIT | epoll::NR_PPOLL\n            if !judged && arm::rejudges() =>\n        {\n            return patch::judged_call(nr, a, b, c, d, e, f);",
        );
        assert!(rejudge < at(dispatch, "epoll::NR_EPOLL_CTL => return epoll::ctl("));
        assert!(rejudge < at(dispatch, "epoll::NR_EPOLL_PWAIT => return epoll::pwait("));
        assert!(rejudge < at(dispatch, "epoll::NR_PPOLL => return epoll::ppoll("));
        // The epoll numbers a rewritten site serves are the re-judged ones;
        // epoll_create1 and pselect6 always take the redirect.
        let fast = between(MOD, "pub(crate) fn fast_mask()", "\n}\n");
        for nr in [
            "epoll::NR_EPOLL_CTL,",
            "epoll::NR_EPOLL_PWAIT,",
            "epoll::NR_PPOLL,",
        ] {
            assert!(fast.contains(nr), "{nr}");
        }
        assert!(!fast.contains("epoll::NR_EPOLL_CREATE1"));
        assert!(!fast.contains("epoll::NR_PSELECT6"));
        // A vfork child does not record its own filter: it always re-judges.
        let child = between(CLONE, "pub(super) fn child_call(", "\n}\n");
        let child_rejudge = at(
            child,
            "super::epoll::NR_EPOLL_PWAIT | super::epoll::NR_PPOLL if !judged => {",
        );
        assert!(
            child_rejudge
                < at(
                    child,
                    "super::epoll::child_wait(view, nr, a, b, c, d, e, f)"
                )
        );
        assert!(
            child_rejudge
                < at(
                    child,
                    "_ => super::descriptor::kernel(nr, a, b, c, d, e, f, judged),"
                )
        );
        // A filter installed here, inherited by fork, or kept across exec.
        let rejudges = between(ARM, "pub(super) fn rejudges() -> bool {", "\n}\n");
        assert!(rejudges.contains("eventfd::filtered()"));
        assert!(rejudges.contains("NARROWED.load(Ordering::Acquire) != 0"));
        let exec = between(ARM, "pub(super) fn exec_entered() {", "\n}\n");
        assert!(exec.contains("NATIVE_SCOPE_OP_QUERY_SELF_V1"));
        assert!(exec.contains("!linux_libos::credentials::needs_narrowing(query)"));
        assert!(MOD.contains("eventfd::import_handoff();\n        arm::exec_entered();"));
    }
}

/// A range transfer (`copy_file_range`, `sendfile`) of a bound descriptor is
/// refused here, before it could reach the Kernel's table.
#[cfg(test)]
mod transfer_routes {
    #[test]
    fn bound_file_ranges_use_the_judged_redirect_and_the_callers_own_descriptors() {
        use super::direct_read::range_refusal;
        let bound = |fd: u64| (fd == 7).then_some(42u64);
        assert_eq!(range_refusal(47, 7, 0, bound), Some(-95));
        assert_eq!(range_refusal(47, 6, 7, bound), None);
        assert_eq!(range_refusal(285, 7, 6, bound), Some(-18));
        assert_eq!(range_refusal(285, 6, 7, bound), Some(-18));
        assert_eq!(range_refusal(285, 5, 6, bound), None);
        assert_eq!(range_refusal(46, 7, 7, |_| unreachable!()), None);
    }
}

/// A panic of the image says where and what on fd 2 before it ends the
/// process with 127 (12-10: a silent 127 could not be told from a shell's
/// "command not found", and a failure in a forked child was unreadable).
#[cfg(test)]
mod panic_report {
    const MOD: &str = include_str!("image/mod.rs");

    #[test]
    fn a_panic_reports_its_place_and_message_once_then_exits_127() {
        let handler = MOD
            .split_once("#[panic_handler]\nfn panic(info: &core::panic::PanicInfo<'_>) -> ! {")
            .expect("panic handler")
            .1
            .split_once("\n}\n")
            .unwrap()
            .0;
        let at = |needle: &str| handler.find(needle).expect(needle);
        // Once: a panic while reporting does not report again.
        let once = at("if !PANICKING.swap(true, core::sync::atomic::Ordering::AcqRel) {");
        let place = at("write!(line, \" at {}:{}:{}\", at.file(), at.line(), at.column())");
        let message = at("write!(line, \": {}\", info.message())");
        // The Kernel's answer itself: a full or blocking fd 2 never waits here.
        let write = at("svc6_raw(\n            NR_WRITE_STDERR,\n            2,");
        let exit = at("exit_group(127)");
        assert!(once < place && place < message && message < write && write < exit);
        assert!(!handler.contains("svc6(") && !handler.contains("alloc"));
        assert!(MOD.contains("const NR_WRITE_STDERR: u64 = 64;"));
        // The line is bounded and keeps one byte for its newline.
        assert!(MOD.contains("bytes: [u8; 256],"));
        assert!(MOD.contains("let n = s.len().min(self.bytes.len() - 1 - self.len);"));
    }
}
