//! The Linux memory calls the Kernel keeps for the Linux personality, each
//! in one fixed form (stage B3). The libOS (`libraryOS/linux_libos`) keeps
//! the process's table of address ranges and chooses every address, keeps
//! the program break, and decides what mremap, madvise and the MAP_* hints
//! mean. The Kernel maps, unmaps and protects exactly the range it is
//! given; it enforces the page ownership, the address windows, the overlap
//! check and the data ceiling, and touches no other address space.
//!
//! - mmap (222): `fixed_map_v1`. A nonzero, page-aligned address, exactly
//!   one of `MAP_FIXED` (replace) and `MAP_FIXED_NOREPLACE` (EEXIST when a
//!   page of the range is taken), and only the flags of `FIXED_FLAGS_V1`.
//! - munmap (215) and mprotect (226) as Linux has them.
//! - mremap (216): only within a range of a shared object (a memfd or a
//!   shared anonymous mapping), shrinking, growing in place, or moving to
//!   the address it names (`MREMAP_MAYMOVE | MREMAP_FIXED`); `remap_v1`.
//! - madvise (233): `MADV_DONTNEED` only (the pages of a private anonymous
//!   range read as zero again).
//! - brk (214): none. The break is a private anonymous range the libOS maps
//!   in the break window.
//!
//! A Linux syscall filter judges the application's call. The calls the
//! libOS issues for it in the fixed form are admitted on the Kernel's
//! ticket of that judgment (F1, `kernel/src/compat/linux/judged_call.rs`):
//! `reissues_v1` names the calls each judged call stands for.

pub const PAGE_BYTES_V1: u64 = 4096;

pub const PROT_READ: u32 = 0x1;
pub const PROT_WRITE: u32 = 0x2;
pub const PROT_EXEC: u32 = 0x4;
pub const PROT_MASK_V1: u32 = PROT_READ | PROT_WRITE | PROT_EXEC;

pub const MAP_SHARED: u32 = 0x01;
pub const MAP_PRIVATE: u32 = 0x02;
pub const MAP_SHARED_VALIDATE: u32 = 0x03;
pub const MAP_TYPE: u32 = 0x0f;
pub const MAP_FIXED: u32 = 0x10;
pub const MAP_ANONYMOUS: u32 = 0x20;
pub const MAP_GROWSDOWN: u32 = 0x0100;
pub const MAP_DENYWRITE: u32 = 0x0800;
pub const MAP_EXECUTABLE: u32 = 0x1000;
pub const MAP_LOCKED: u32 = 0x2000;
pub const MAP_NORESERVE: u32 = 0x4000;
pub const MAP_POPULATE: u32 = 0x8000;
pub const MAP_NONBLOCK: u32 = 0x10000;
pub const MAP_STACK: u32 = 0x20000;
pub const MAP_HUGETLB: u32 = 0x40000;
pub const MAP_SYNC: u32 = 0x80000;
pub const MAP_FIXED_NOREPLACE: u32 = 0x100000;
pub const MAP_UNINITIALIZED: u32 = 0x4000000;

/// The flags a fixed-form mmap may carry.
pub const FIXED_FLAGS_V1: u32 = MAP_SHARED
    | MAP_PRIVATE
    | MAP_FIXED
    | MAP_FIXED_NOREPLACE
    | MAP_ANONYMOUS
    | MAP_POPULATE
    | MAP_LOCKED
    | MAP_HUGETLB;

pub const MREMAP_MAYMOVE: u64 = 1;
pub const MREMAP_FIXED: u64 = 2;
pub const MREMAP_DONTUNMAP: u64 = 4;

pub const MADV_DONTNEED: u64 = 4;

pub const NR_BRK: u32 = 214;
pub const NR_MUNMAP: u32 = 215;
pub const NR_MREMAP: u32 = 216;
pub const NR_MMAP: u32 = 222;
pub const NR_MPROTECT: u32 = 226;
pub const NR_MADVISE: u32 = 233;
pub const NR_PREAD64: u32 = 67;

/// Only these four operations change a held mapping. A caller must still
/// validate the fixed form and any descriptor authority for the operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MappingChangeV1 {
    Map,
    Unmap,
    Remap,
    Protect,
}

pub const fn mapping_change_v1(nr: u64) -> Option<MappingChangeV1> {
    if nr > u32::MAX as u64 {
        return None;
    }
    match nr as u32 {
        NR_MMAP => Some(MappingChangeV1::Map),
        NR_MUNMAP => Some(MappingChangeV1::Unmap),
        NR_MREMAP => Some(MappingChangeV1::Remap),
        NR_MPROTECT => Some(MappingChangeV1::Protect),
        _ => None,
    }
}

pub const fn fixed_move_flags_v1(keep: bool) -> u64 {
    MREMAP_MAYMOVE | MREMAP_FIXED | if keep { MREMAP_DONTUNMAP } else { 0 }
}

/// The break window: private anonymous pages the libOS maps for brk, below
/// the libOS image (`linux_libos::LINUX_LIBOS_BASE_V1`).
pub const BREAK_BASE_V1: u64 = 0x3_3000_0000;
pub const BREAK_END_V1: u64 = 0x3_31F0_0000;
/// The window every mapping may use, in which the libOS places mappings
/// from the bottom up (its libraries stay within branch reach of the libOS
/// image right below it).
pub const MMAP_BASE_V1: u64 = 0x3_3200_0000;
pub const MMAP_PRIMARY_END_V1: u64 = 0x3_7FFF_F000;

/// A fixed-form mmap's facts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FixedMapV1 {
    pub addr: u64,
    pub len: u64,
    pub prot: u32,
    pub flags: u32,
    /// `MAP_FIXED_NOREPLACE`: nothing in the range is replaced.
    pub no_replace: bool,
    pub shared: bool,
    pub anonymous: bool,
}

/// The fixed form of an mmap call (x0..x3), or `None` (EINVAL): the Kernel
/// chooses no address and reads no hint.
pub const fn fixed_map_v1(addr: u64, len: u64, prot: u64, flags: u64) -> Option<FixedMapV1> {
    if prot > PROT_MASK_V1 as u64 || flags > u32::MAX as u64 {
        return None;
    }
    let (prot, flags) = (prot as u32, flags as u32);
    let shared = match flags & MAP_TYPE {
        MAP_SHARED => true,
        MAP_PRIVATE => false,
        _ => return None,
    };
    let no_replace = match flags & (MAP_FIXED | MAP_FIXED_NOREPLACE) {
        MAP_FIXED => false,
        MAP_FIXED_NOREPLACE => true,
        _ => return None,
    };
    if flags & !FIXED_FLAGS_V1 != 0
        || addr == 0
        || len == 0
        || addr & (PAGE_BYTES_V1 - 1) != 0
        || len > u64::MAX - addr
    {
        return None;
    }
    Some(FixedMapV1 {
        addr,
        len,
        prot,
        flags,
        no_replace,
        shared,
        anonymous: flags & MAP_ANONYMOUS != 0,
    })
}

pub fn rounded_len_v1(len: u64) -> Option<usize> {
    usize::try_from(len)
        .ok()
        .filter(|&len| len != 0)?
        .checked_next_multiple_of(PAGE_BYTES_V1 as usize)
}

pub fn unmap_len_v1(addr: u64, len: u64) -> Option<usize> {
    if addr == 0 || addr % PAGE_BYTES_V1 != 0 {
        return None;
    }
    rounded_len_v1(len)
}

/// The fixed form of an mremap of a shared object's range (x3, x4): no
/// flags (shrink or grow in place), or a move to the address x4 names.
pub const fn remap_v1(flags: u64, new_addr: u64) -> bool {
    match flags {
        0 => true,
        f if f == fixed_move_flags_v1(false) || f == fixed_move_flags_v1(true) => {
            new_addr != 0 && new_addr & (PAGE_BYTES_V1 - 1) == 0
        }
        _ => false,
    }
}

/// Decode only the fixed range requested by the libOS. The caller
/// chooses any destination, and the native owner checks every alias.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FixedRemapV1 {
    pub source: u64,
    pub old_len: usize,
    pub new_len: usize,
    pub destination: Option<u64>,
    pub keep_source: bool,
}

pub fn fixed_remap_v1(args: &[u64; 6]) -> Option<FixedRemapV1> {
    let [source, old, new, flags, target, _] = *args;
    if !remap_v1(flags, target) {
        return None;
    }
    Some(FixedRemapV1 {
        source,
        old_len: unmap_len_v1(source, old)?,
        new_len: rounded_len_v1(new)?,
        destination: (flags & MREMAP_FIXED != 0).then_some(target),
        keep_source: flags & MREMAP_DONTUNMAP != 0,
    })
}

/// F1: the fixed-form calls the libOS issues for a judged call `original`
/// (an mmap: the mapping, or for an object the Kernel does not map
/// (`ENODEV`, stage B3 bundle 2) anonymous pages, the object's bytes read
/// into them and their final protection; a brk: growing or shrinking the
/// break; an mremap: the new range, the bytes' final protection, the old
/// one's release, or a shared object's move).
pub const fn reissues_v1(original: u32) -> &'static [u32] {
    match original {
        NR_MMAP => &[NR_MMAP, NR_PREAD64, NR_MPROTECT],
        NR_BRK => &[NR_MMAP, NR_MUNMAP],
        NR_MREMAP => &[NR_MMAP, NR_MPROTECT, NR_MUNMAP, NR_MREMAP],
        _ => &[],
    }
}

/// Whether the registers of re-issued call `nr` are in its fixed form.
pub const fn reissue_in_fixed_form_v1(nr: u32, args: &[u64; 6]) -> bool {
    use MappingChangeV1::*;
    match mapping_change_v1(nr as u64) {
        Some(Map) => fixed_map_v1(args[0], args[1], args[2], args[3]).is_some(),
        Some(Unmap | Protect) => true,
        Some(Remap) => remap_v1(args[3], args[4]),
        None => nr == NR_PREAD64,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_mapping_changes_take_the_memory_gate_and_move_flags_are_exact() {
        use MappingChangeV1::*;
        for nr in (0..=500).chain([u64::MAX, (1u64 << 32) | 222]) {
            let wanted = match nr {
                215 => Some(Unmap),
                216 => Some(Remap),
                222 => Some(Map),
                226 => Some(Protect),
                _ => None,
            };
            assert_eq!(mapping_change_v1(nr), wanted, "{nr}");
        }
        assert_eq!(fixed_move_flags_v1(false), 3);
        assert_eq!(fixed_move_flags_v1(true), 7);
        for flags in 0..=15 {
            assert_eq!(remap_v1(flags, 4096), matches!(flags, 0 | 3 | 7));
            assert_eq!(remap_v1(flags, 1), flags == 0);
            assert_eq!(remap_v1(flags, 0), flags == 0);
        }
    }

    #[test]
    fn fixed_remap_keeps_in_place_and_move_forms_distinct() {
        let args = [4096, 1, 4097, 0, 8193, 0];
        let in_place = fixed_remap_v1(&args).unwrap();
        assert_eq!((in_place.old_len, in_place.new_len), (4096, 8192));
        assert_eq!(in_place.destination, None);
        assert!(!in_place.keep_source);
        for keep in [false, true] {
            let flags = fixed_move_flags_v1(keep);
            let next = fixed_remap_v1(&[4096, 1, 1, flags, 8192, 0]).unwrap();
            assert_eq!(next.source, 4096);
            assert_eq!(next.destination, Some(8192));
            assert_eq!(next.keep_source, keep);
            assert_eq!(fixed_remap_v1(&[4096, 1, 1, flags, 8193, 0]), None);
        }
        for (index, value) in [
            (0, 0),
            (0, 4097),
            (1, 0),
            (1, u64::MAX),
            (2, 0),
            (2, u64::MAX),
        ] {
            let mut invalid = args;
            invalid[index] = value;
            assert_eq!(fixed_remap_v1(&invalid), None);
        }
    }

    #[test]
    fn only_a_fixed_address_with_known_flags_is_the_fixed_form() {
        let anon = (MAP_PRIVATE | MAP_ANONYMOUS) as u64;
        let at = MMAP_BASE_V1;
        let map = fixed_map_v1(at, 4096, 3, anon | MAP_FIXED_NOREPLACE as u64).unwrap();
        assert!(map.no_replace && map.anonymous && !map.shared);
        let map = fixed_map_v1(at, 1, 0, (MAP_SHARED | MAP_FIXED) as u64).unwrap();
        assert!(!map.no_replace && !map.anonymous && map.shared);
        // No address, a hint, an unaligned one, both or neither fixed bit.
        assert_eq!(fixed_map_v1(0, 4096, 3, anon | MAP_FIXED as u64), None);
        assert_eq!(fixed_map_v1(at, 4096, 3, anon), None);
        assert_eq!(fixed_map_v1(at + 1, 4096, 3, anon | MAP_FIXED as u64), None);
        let both = (MAP_FIXED | MAP_FIXED_NOREPLACE) as u64;
        assert_eq!(fixed_map_v1(at, 4096, 3, anon | both), None);
        assert_eq!(fixed_map_v1(at, 0, 3, anon | MAP_FIXED as u64), None);
        // The hints the libOS interprets never reach the Kernel.
        for hint in [
            MAP_STACK,
            MAP_NORESERVE,
            MAP_GROWSDOWN,
            MAP_DENYWRITE,
            MAP_SYNC,
        ] {
            assert_eq!(
                fixed_map_v1(at, 4096, 3, anon | (MAP_FIXED | hint) as u64),
                None
            );
        }
        assert_eq!(fixed_map_v1(at, 4096, 8, anon | MAP_FIXED as u64), None);
        let validate = (MAP_SHARED_VALIDATE | MAP_FIXED) as u64;
        assert_eq!(fixed_map_v1(at, 4096, 3, validate), None);
        assert_eq!(
            fixed_map_v1(u64::MAX & !4095, 8192, 3, anon | MAP_FIXED as u64),
            None
        );
    }

    #[test]
    fn a_ticket_covers_only_the_calls_its_judged_call_stands_for() {
        assert_eq!(reissues_v1(NR_MMAP), &[NR_MMAP, NR_PREAD64, NR_MPROTECT]);
        assert_eq!(reissues_v1(NR_BRK), &[NR_MMAP, NR_MUNMAP]);
        assert_eq!(
            reissues_v1(NR_MREMAP),
            &[NR_MMAP, NR_MPROTECT, NR_MUNMAP, NR_MREMAP]
        );
        for other in [NR_MUNMAP, NR_MPROTECT, NR_PREAD64, NR_MADVISE, 63, 64, 98] {
            assert!(reissues_v1(other).is_empty());
        }
        let fixed = [
            MMAP_BASE_V1,
            4096,
            3,
            (MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED) as u64,
            u64::MAX,
            0,
        ];
        assert!(reissue_in_fixed_form_v1(NR_MMAP, &fixed));
        let hint = [
            MMAP_BASE_V1,
            4096,
            3,
            (MAP_PRIVATE | MAP_ANONYMOUS) as u64,
            u64::MAX,
            0,
        ];
        assert!(!reissue_in_fixed_form_v1(NR_MMAP, &hint));
        assert!(reissue_in_fixed_form_v1(
            NR_MREMAP,
            &[1, 2, 3, MREMAP_MAYMOVE | MREMAP_FIXED, 4096, 0]
        ));
        assert!(!reissue_in_fixed_form_v1(
            NR_MREMAP,
            &[1, 2, 3, MREMAP_MAYMOVE, 0, 0]
        ));
        assert!(reissue_in_fixed_form_v1(NR_MPROTECT, &[0; 6]));
        assert!(reissue_in_fixed_form_v1(NR_PREAD64, &[0; 6]));
        assert!(!reissue_in_fixed_form_v1(NR_MADVISE, &[0; 6]));
        assert!(!reissue_in_fixed_form_v1(63, &[0; 6]));
    }
}
