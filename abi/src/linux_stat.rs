//! AArch64 Linux `struct stat` wire layout. Callers supply the inode, type,
//! mode, link count and size; this record neither looks up nor authorizes an object.

/// The Kernel copies this record's native representation on little-endian
/// AArch64. The libOS can emit its wire bytes on any host with `to_le_bytes`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Stat {
    pub st_dev: u64,
    pub st_ino: u64,
    st_mode: u32,
    st_nlink: u32,
    pub st_uid: u32,
    pub st_gid: u32,
    pub st_rdev: u64,
    pad1: u64,
    st_size: i64,
    st_blksize: i32,
    pad2: i32,
    st_blocks: i64,
    times: [i64; 6],
    unused: [i32; 2],
}

pub const BYTES: usize = 128;

// The legacy Kernel fallback copies the whole struct. All 128 bytes must
// remain fields, including padding: never copy an uninitialized Rust gap.
const _: () = {
    use core::mem::{offset_of, size_of};
    assert!(size_of::<Stat>() == BYTES);
    assert!(offset_of!(Stat, st_dev) == 0 && offset_of!(Stat, st_ino) == 8);
    assert!(offset_of!(Stat, st_mode) == 16 && offset_of!(Stat, st_nlink) == 20);
    assert!(offset_of!(Stat, st_uid) == 24 && offset_of!(Stat, st_gid) == 28);
    assert!(offset_of!(Stat, st_rdev) == 32 && offset_of!(Stat, pad1) == 40);
    assert!(offset_of!(Stat, st_size) == 48 && offset_of!(Stat, st_blksize) == 56);
    assert!(offset_of!(Stat, pad2) == 60 && offset_of!(Stat, st_blocks) == 64);
    assert!(offset_of!(Stat, times) == 72 && offset_of!(Stat, unused) == 120);
};

impl Stat {
    /// The common defaults of the boot filesystem and synthetic descriptors.
    /// Keep the signed block calculation identical to both original encoders.
    pub fn new(mode: u32, nlink: u32, size: i64, ino: u64) -> Self {
        Self {
            st_dev: 1,
            st_ino: ino,
            st_mode: mode,
            st_nlink: nlink,
            st_size: size,
            st_blksize: 4096,
            st_blocks: (size + 511) / 512,
            ..Self::default()
        }
    }

    pub fn to_le_bytes(self) -> [u8; BYTES] {
        let mut out = [0; BYTES];
        // Private reserved fields and timestamps are always zero.
        out[0..8].copy_from_slice(&self.st_dev.to_le_bytes());
        out[8..16].copy_from_slice(&self.st_ino.to_le_bytes());
        out[16..20].copy_from_slice(&self.st_mode.to_le_bytes());
        out[20..24].copy_from_slice(&self.st_nlink.to_le_bytes());
        out[24..28].copy_from_slice(&self.st_uid.to_le_bytes());
        out[28..32].copy_from_slice(&self.st_gid.to_le_bytes());
        out[32..40].copy_from_slice(&self.st_rdev.to_le_bytes());
        out[48..56].copy_from_slice(&self.st_size.to_le_bytes());
        out[56..60].copy_from_slice(&self.st_blksize.to_le_bytes());
        out[64..72].copy_from_slice(&self.st_blocks.to_le_bytes());
        out
    }
}
