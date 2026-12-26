//! Read-only index of the public boot filesystem (FD-table migration stage
//! 5c-2, `SYS_EXO_BOOT_VIEW_V1`).
//!
//! The Kernel builds one index from its boot filesystem when that is first
//! set up and maps the same frames read-only into a process that asks for
//! them (`OP_MAP_V1`): a Linux process with no Linux syscall filter and no
//! changed root. The libOS of that process resolves boot names in it (as the
//! Kernel's public root resolves them for restricted credentials, as the
//! initial root for the initial credentials, stage 5c-3) and opens a found
//! node by its index (`OP_OPEN_NODE_V1`); the Kernel checks the index, the
//! open flags, the caller and that the node is still the one the index
//! names before it installs a read-only descriptor.
//!
//! Layout (little-endian, offsets from the start of the view): a header of
//! `HEADER_BYTES`, `entries` records of `ENTRY_BYTES` in the Kernel's key
//! order (the root first, every parent before its children, the children of
//! a directory in byte order of their names), the child table (for each
//! directory, the indices of its children in name order), the name pool
//! (component names and symbolic link targets) and one mark byte per entry.
//!
//! Only the mark bytes and the header's epoch change after publication, and
//! only the Kernel writes them: a mark sends a lookup through that entry (or
//! a missing name in that directory) back to the Kernel, because the boot
//! filesystem changed there or another route owns those names; the epoch
//! changes when the workspace routes do. Every reader checks every offset,
//! count and index before it uses it, and every loop is bounded: a damaged
//! view gives a wrong or deferred answer for its own process only.

/// `SYS_EXO_BOOT_VIEW_V1` x0: map the view; x1 = `MapInfoV1` output,
/// x2 = its size. Returns 0.
pub const OP_MAP_V1: u64 = 1;
/// x0: open entry x1 with Linux open flags x2 (only `OPEN_FLAGS_V1`).
/// Returns the new descriptor. `ESTALE`: the entry changed since the view
/// was built (issue the ordinary open). `EPERM`: no view for this caller.
pub const OP_OPEN_NODE_V1: u64 = 2;
/// x0: copy a boot lookup reply from x1 to x2, both in the caller's address
/// space. x3 is the number of bytes. Returns 0, EFAULT for an unavailable
/// destination, or EAGAIN when the source cannot be read.
pub const OP_COPY_REPLY_V1: u64 = 3;
pub const MAX_REPLY_BYTES_V1: usize = 1024;
// Operation 4 is retired. Do not reuse its Linux-layout output contract.
/// x0: copy the live archive directory base of held descriptor x1 to x2
/// (room x3, current mapped view epoch x4, x5 zero). Returns the byte
/// length without NUL. No implicit root, descriptor adoption or new map.
/// Confined callers with a workspace, filter or changed root cannot use it.
pub const OP_DIRECTORY_BASE_V1: u64 = 5;

/// Original boot custodian only. x1 selects catalog 0 or the one-based
/// number of an immutable archive member. x2 is the offset, x3 the exact
/// byte count and x4 and x5 must be zero. Returns the base of a read-only,
/// non-executable mapping of the selected bytes. The caller releases it
/// with native unmap. With x2 and x3 zero, return the selection's length.
pub const OP_ARCHIVE_MAP_MEMBER_V3: u64 = 8;
/// x1 selects a held boot description. The first byte at x2 must be
/// zero. Write a HeldNodeV1 to x3, with x4 and x5 zero. A nonempty name
/// or a descriptor without boot custody returns EAGAIN.
pub const OP_HELD_NODE_V1: u64 = 9;
pub const HELD_NODE_BYTES_V1: usize = 32;

/// Display service only. Request one read-only transferable boot file by
/// the archive member and digest of the observed metadata. The member is
/// one-based. A digest alone never grants access.
pub const OP_OPEN_EXPORT_V1: u64 = 10;

pub fn open_export_v1(member: u32, digest: &[u8; 32]) -> [u64; 6] {
    let mut args = [OP_OPEN_EXPORT_V1, u64::from(member), 0, 0, 0, 0];
    for (word, bytes) in args[2..].iter_mut().zip(digest.chunks_exact(8)) {
        *word = u64::from_le_bytes(bytes.try_into().unwrap());
    }
    args
}

pub fn export_identity_v1(args: &[u64; 6]) -> Option<(u32, [u8; 32])> {
    let member = u32::try_from(args[1]).ok()?;
    if args[0] != OP_OPEN_EXPORT_V1 || member == 0 {
        return None;
    }
    let mut digest = [0; 32];
    for (bytes, word) in digest.chunks_exact_mut(8).zip(&args[2..]) {
        bytes.copy_from_slice(&word.to_le_bytes());
    }
    Some((member, digest))
}

pub const ARCHIVE_MEMBER_CATALOG_V2: u64 = 0;
pub const MAX_ARCHIVE_WINDOW_BYTES_V3: usize = 1 << 20;
/// Size of the catalog LinuxCompat will retain in its own memory.
pub const MAX_CUSTODIAN_CATALOG_BYTES_V1: usize = 8 << 20;

pub const MAGIC_V1: u64 = u64::from_le_bytes(*b"KGBOOTV1");
pub const VERSION_V1: u32 = 1;
pub const HEADER_BYTES: usize = 64;
pub const ENTRY_BYTES: usize = 48;
/// The view never exceeds this many bytes (stage 5c-2a's ceiling).
pub const MAX_VIEW_BYTES: usize = 2 << 20;
pub const MAX_ENTRIES: usize = (MAX_VIEW_BYTES - HEADER_BYTES) / ENTRY_BYTES;
pub const MAP_INFO_BYTES_V1: usize = 32;
/// No task sharing the caller's window can use a workspace scope at this
/// epoch. Zero (including replies from older Kernels) makes no such claim.
pub const MAP_FLAG_NO_WORKSPACE_SCOPE_V1: u32 = 1;
/// Every task sharing the caller's window has the initial credentials (the
/// initial root, stage 5c-3): a lookup is never refused for permission and
/// finds the nodes the Kernel made too (`OP_OPEN_NODE_V1` opens one after the
/// Kernel checks the caller's effective ids against its owner).
pub const MAP_FLAG_INITIAL_CREDENTIALS_V1: u32 = 2;

pub const KIND_DIR: u8 = 1;
pub const KIND_FILE: u8 = 2;
pub const KIND_SYMLINK: u8 = 3;
pub const KIND_SOCKET: u8 = 4;

/// Entry bit: the node's bytes are an extent of the boot archive.
pub const BIT_ARCHIVE: u8 = 1;

/// Mark: a lookup reaching this entry goes to the Kernel.
pub const MARK_SELF: u8 = 1;
/// Mark: a name missing in this directory goes to the Kernel.
pub const MARK_MISSING: u8 = 2;

pub const O_NONBLOCK: u32 = 0o4000;
pub const O_DIRECTORY: u32 = 0o40000;
pub const O_NOFOLLOW: u32 = 0o100000;
pub const O_LARGEFILE: u32 = 0o400000;
pub const O_CLOEXEC: u32 = 0o2000000;
/// The only open flags the public root admits (read-only, no creation).
pub const OPEN_FLAGS_V1: u32 = O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK | O_DIRECTORY | O_LARGEFILE;
pub const O_CREAT: u32 = 0o100;
pub const O_EXCL: u32 = 0o200;
pub const O_NOCTTY: u32 = 0o400;
pub const O_TRUNC: u32 = 0o1000;
pub const O_APPEND: u32 = 0o2000;
pub const O_NOATIME: u32 = 0o1000000;
pub const O_PATH: u32 = 0o10000000;
/// The open flags `OP_OPEN_NODE_V1` admits from a caller with the initial
/// credentials: still read-only, no creation.
pub const OPEN_FLAGS_INITIAL_V1: u32 = OPEN_FLAGS_V1 | O_NOCTTY | O_APPEND | O_NOATIME | O_PATH;

const ENOENT: u16 = 2;
const ENXIO: u16 = 6;
const EACCES: u16 = 13;
const EEXIST: u16 = 17;
const ENOTDIR: u16 = 20;
const EISDIR: u16 = 21;
const EROFS: u16 = 30;
const ENAMETOOLONG: u16 = 36;
const ELOOP: u16 = 40;
/// Symbolic links a resolution here follows at most. The Kernel's own
/// lookups use 8 (workspace routing) and 40 (public root): more than 8 goes
/// back to the Kernel, so both agree.
pub const MAX_LINKS: usize = 8;
/// Names longer than this (with link targets spliced in) go to the Kernel,
/// which bounds them at 4096 bytes.
pub const MAX_NAME_BYTES: usize = 3800;
/// The initial credentials' names: up to Linux's PATH_MAX with its NUL
/// (a longer one is ENAMETOOLONG); link targets spliced in are not bounded.
pub const PATH_MAX_V1: usize = 4096;

/// Names accepted by both the mapped view and the retained public fallback.
pub const AT_SYMLINK_NOFOLLOW: u64 = 0x100;
pub const AT_EMPTY_PATH: u64 = 0x1000;
pub const STAT_FLAGS: u64 = AT_SYMLINK_NOFOLLOW | 0x800 | AT_EMPTY_PATH | 0x6000;

pub const fn valid_access_request(mode: u64, flags: u64) -> bool {
    const AT_EACCESS: u64 = 0x200;
    mode & !7 == 0 && flags & !(AT_SYMLINK_NOFOLLOW | AT_EACCESS) == 0
}

const H_MAGIC: usize = 0;
const H_VERSION: usize = 8;
const H_ENTRIES: usize = 12;
const H_ENTRIES_OFF: usize = 16;
const H_CHILDREN_OFF: usize = 20;
const H_CHILDREN: usize = 24;
const H_POOL_OFF: usize = 28;
const H_POOL_LEN: usize = 32;
const H_MARKS_OFF: usize = 36;
const H_TOTAL: usize = 40;
/// Kernel-written: changes when the workspace routes or attachment change.
pub const H_EPOCH: usize = 44;

const E_PARENT: usize = 0;
const E_NAME_OFF: usize = 4;
const E_NAME_LEN: usize = 8;
const E_KIND: usize = 10;
const E_BITS: usize = 11;
const E_MODE: usize = 12;
const E_UID: usize = 16;
const E_GID: usize = 20;
const E_SIZE: usize = 24;
const E_INO: usize = 32;
const E_A: usize = 40;
const E_B: usize = 44;

/// `OP_MAP_V1` output.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MapInfoV1 {
    pub address: u64,
    pub length: u64,
    /// The epoch the Kernel checked the caller against.
    pub epoch: u32,
    pub entries: u32,
    pub flags: u32,
}

impl MapInfoV1 {
    pub fn to_bytes(self) -> [u8; MAP_INFO_BYTES_V1] {
        let mut out = [0u8; MAP_INFO_BYTES_V1];
        out[0..8].copy_from_slice(&self.address.to_le_bytes());
        out[8..16].copy_from_slice(&self.length.to_le_bytes());
        out[16..20].copy_from_slice(&self.epoch.to_le_bytes());
        out[20..24].copy_from_slice(&self.entries.to_le_bytes());
        out[24..28].copy_from_slice(&self.flags.to_le_bytes());
        out
    }

    pub fn from_bytes(raw: &[u8; MAP_INFO_BYTES_V1]) -> Self {
        Self {
            address: u64::from_le_bytes(raw[0..8].try_into().unwrap()),
            length: u64::from_le_bytes(raw[8..16].try_into().unwrap()),
            epoch: u32::from_le_bytes(raw[16..20].try_into().unwrap()),
            entries: u32::from_le_bytes(raw[20..24].try_into().unwrap()),
            flags: u32::from_le_bytes(raw[24..28].try_into().unwrap()),
        }
    }
}

/// The inode number the Kernel reports for an absolute path (FNV-1a).
pub fn path_inode(path: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in path {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    if hash == 0 { 1 } else { hash }
}

/// One node to index. `parent` is the index of its directory (the root is
/// node 0 and its own parent).
#[derive(Clone, Copy, Debug)]
pub struct Node<'a> {
    pub parent: u32,
    pub name: &'a [u8],
    pub kind: u8,
    pub archive: bool,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub size: u64,
    pub ino: u64,
    /// A symbolic link's target; empty otherwise.
    pub link: &'a [u8],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildError {
    /// No root, or the root is no directory.
    Root,
    /// A parent at or after its child, or a parent that is no directory.
    Parent,
    /// Children of a directory not in increasing name order.
    Order,
    /// A name that is empty, `.`, `..`, or contains `/` or NUL.
    Name,
    TooLarge,
}

fn pool_bytes(nodes: &[Node<'_>]) -> Option<usize> {
    nodes.iter().try_fold(0usize, |sum, n| {
        sum.checked_add(n.name.len())?.checked_add(n.link.len())
    })
}

/// Bytes `write` needs for `nodes`, when they fit `MAX_VIEW_BYTES`.
pub fn bytes_needed(nodes: &[Node<'_>]) -> Option<usize> {
    let entries = nodes.len().checked_mul(ENTRY_BYTES)?;
    let children = nodes.len().saturating_sub(1).checked_mul(4)?;
    let total = HEADER_BYTES
        .checked_add(entries)?
        .checked_add(children)?
        .checked_add(pool_bytes(nodes)?)?
        .checked_add(nodes.len())?;
    (total <= MAX_VIEW_BYTES && nodes.len() <= MAX_ENTRIES).then_some(total)
}

fn valid_name(name: &[u8]) -> bool {
    !name.is_empty() && name != b"." && name != b".." && !name.iter().any(|&b| b == b'/' || b == 0)
}

fn put32(out: &mut [u8], at: usize, value: u32) {
    out[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn put64(out: &mut [u8], at: usize, value: u64) {
    out[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

fn get32(out: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(out[at..at + 4].try_into().unwrap())
}

/// Lay `nodes` out in `out` (exactly `bytes_needed` bytes). All marks start
/// clear and the epoch at zero.
pub fn write(nodes: &[Node<'_>], out: &mut [u8]) -> Result<(), BuildError> {
    let total = bytes_needed(nodes).ok_or(BuildError::TooLarge)?;
    if out.len() != total {
        return Err(BuildError::TooLarge);
    }
    let root = nodes.first().ok_or(BuildError::Root)?;
    if root.kind != KIND_DIR || root.parent != 0 || !root.name.is_empty() {
        return Err(BuildError::Root);
    }
    for (i, n) in nodes.iter().enumerate().skip(1) {
        let parent = n.parent as usize;
        if parent >= i || nodes[parent].kind != KIND_DIR {
            return Err(BuildError::Parent);
        }
        if !valid_name(n.name) {
            return Err(BuildError::Name);
        }
    }
    let count = nodes.len();
    let entries_off = HEADER_BYTES;
    let children_off = entries_off + count * ENTRY_BYTES;
    let child_count = count - 1;
    let pool_off = children_off + child_count * 4;
    let pool_len = pool_bytes(nodes).ok_or(BuildError::TooLarge)?;
    let marks_off = pool_off + pool_len;
    out.fill(0);
    put64(out, H_MAGIC, MAGIC_V1);
    put32(out, H_VERSION, VERSION_V1);
    put32(out, H_ENTRIES, count as u32);
    put32(out, H_ENTRIES_OFF, entries_off as u32);
    put32(out, H_CHILDREN_OFF, children_off as u32);
    put32(out, H_CHILDREN, child_count as u32);
    put32(out, H_POOL_OFF, pool_off as u32);
    put32(out, H_POOL_LEN, pool_len as u32);
    put32(out, H_MARKS_OFF, marks_off as u32);
    put32(out, H_TOTAL, total as u32);
    // Children per directory (in E_B), then each directory's first slot.
    let entry = |i: usize| entries_off + i * ENTRY_BYTES;
    for n in &nodes[1..] {
        let at = entry(n.parent as usize) + E_B;
        let c = get32(out, at);
        put32(out, at, c + 1);
    }
    let mut next = 0u32;
    for (i, n) in nodes.iter().enumerate() {
        if n.kind == KIND_DIR {
            put32(out, entry(i) + E_A, next);
            next += get32(out, entry(i) + E_B);
            put32(out, entry(i) + E_B, 0);
        }
    }
    let mut pool = 0usize;
    for (i, n) in nodes.iter().enumerate() {
        let at = entry(i);
        put32(out, at + E_PARENT, n.parent);
        put32(out, at + E_NAME_OFF, pool as u32);
        out[at + E_NAME_LEN..at + E_NAME_LEN + 2]
            .copy_from_slice(&(n.name.len() as u16).to_le_bytes());
        out[at + E_KIND] = n.kind;
        out[at + E_BITS] = if n.archive { BIT_ARCHIVE } else { 0 };
        put32(out, at + E_MODE, n.mode);
        put32(out, at + E_UID, n.uid);
        put32(out, at + E_GID, n.gid);
        put64(out, at + E_SIZE, n.size);
        put64(out, at + E_INO, n.ino);
        out[pool_off + pool..pool_off + pool + n.name.len()].copy_from_slice(n.name);
        pool += n.name.len();
        if n.kind == KIND_SYMLINK {
            put32(out, at + E_A, pool as u32);
            put32(out, at + E_B, n.link.len() as u32);
            out[pool_off + pool..pool_off + pool + n.link.len()].copy_from_slice(n.link);
            pool += n.link.len();
        }
        if i != 0 {
            let dir = entry(n.parent as usize);
            let slot = get32(out, dir + E_A) + get32(out, dir + E_B);
            put32(out, dir + E_B, get32(out, dir + E_B) + 1);
            put32(out, children_off + slot as usize * 4, i as u32);
        }
    }
    // The children of each directory must be in increasing name order.
    let view = View::from_slice(out).ok_or(BuildError::TooLarge)?;
    for i in 0..count as u32 {
        let Some(e) = view.entry(i) else { continue };
        if e.kind != KIND_DIR {
            continue;
        }
        let mut prior: Option<&[u8]> = None;
        for k in 0..e.b {
            let name = view
                .child_at(e, k)
                .and_then(|c| view.name(c))
                .ok_or(BuildError::Order)?;
            if prior.is_some_and(|p| p >= name) {
                return Err(BuildError::Order);
            }
            prior = Some(name);
        }
    }
    Ok(())
}

/// One entry, as read (every field checked against the view by its user).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub parent: u32,
    pub name_off: u32,
    pub name_len: u16,
    pub kind: u8,
    pub bits: u8,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub size: u64,
    pub ino: u64,
    /// Directory: first slot in the child table. Symlink: target offset.
    pub a: u32,
    /// Directory: child count. Symlink: target length.
    pub b: u32,
}

/// A view: a base address and a length. Immutable parts are read with
/// plain loads; marks and the epoch with atomic loads.
#[derive(Clone, Copy, Debug)]
pub struct View {
    base: *const u8,
    len: usize,
    entries: u32,
    entries_off: usize,
    children_off: usize,
    children: u32,
    pool_off: usize,
    pool_len: usize,
    marks_off: usize,
}

// SAFETY: a view only reads (atomically where the Kernel writes).
unsafe impl Send for View {}
unsafe impl Sync for View {}

impl View {
    /// # Safety
    /// `base..base + len` stays mapped and readable while the view is used.
    pub unsafe fn new(base: *const u8, len: usize) -> Option<Self> {
        // The epoch is read as an aligned 32-bit word.
        if base.is_null() || len < HEADER_BYTES || len > MAX_VIEW_BYTES || base as usize % 4 != 0 {
            return None;
        }
        let word = |at: usize| unsafe { (base.add(at) as *const u32).read_volatile() };
        let magic = unsafe { (base.add(H_MAGIC) as *const u64).read_volatile() };
        if magic != MAGIC_V1 || word(H_VERSION) != VERSION_V1 {
            return None;
        }
        let entries = word(H_ENTRIES);
        let entries_off = word(H_ENTRIES_OFF) as usize;
        let children_off = word(H_CHILDREN_OFF) as usize;
        let children = word(H_CHILDREN);
        let pool_off = word(H_POOL_OFF) as usize;
        let pool_len = word(H_POOL_LEN) as usize;
        let marks_off = word(H_MARKS_OFF) as usize;
        let total = word(H_TOTAL) as usize;
        let ok = entries != 0
            && (entries as usize) <= MAX_ENTRIES
            && total <= len
            && entries_off == HEADER_BYTES
            && children_off == entries_off + entries as usize * ENTRY_BYTES
            && children as usize + 1 == entries as usize
            && pool_off == children_off + children as usize * 4
            && marks_off == pool_off + pool_len
            && marks_off + entries as usize == total;
        ok.then_some(Self {
            base,
            len,
            entries,
            entries_off,
            children_off,
            children,
            pool_off,
            pool_len,
            marks_off,
        })
    }

    /// A view of bytes this process owns (host tests, the Kernel's builder).
    pub fn from_slice(bytes: &[u8]) -> Option<Self> {
        // SAFETY: the slice outlives every use the caller makes of the view.
        unsafe { Self::new(bytes.as_ptr(), bytes.len()) }
    }

    pub fn entries(&self) -> u32 {
        self.entries
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.entries == 0
    }

    fn u32_at(&self, at: usize) -> u32 {
        // SAFETY: callers pass offsets inside the checked regions.
        unsafe { (self.base.add(at) as *const u32).read_unaligned() }
    }

    fn u64_at(&self, at: usize) -> u64 {
        // SAFETY: as above.
        unsafe { (self.base.add(at) as *const u64).read_unaligned() }
    }

    pub fn entry(&self, i: u32) -> Option<Entry> {
        if i >= self.entries {
            return None;
        }
        let at = self.entries_off + i as usize * ENTRY_BYTES;
        // SAFETY: inside the entry table.
        let (kind, bits, name_len) = unsafe {
            (
                self.base.add(at + E_KIND).read(),
                self.base.add(at + E_BITS).read(),
                (self.base.add(at + E_NAME_LEN) as *const u16).read_unaligned(),
            )
        };
        Some(Entry {
            parent: self.u32_at(at + E_PARENT),
            name_off: self.u32_at(at + E_NAME_OFF),
            name_len,
            kind,
            bits,
            mode: self.u32_at(at + E_MODE),
            uid: self.u32_at(at + E_UID),
            gid: self.u32_at(at + E_GID),
            size: self.u64_at(at + E_SIZE),
            ino: self.u64_at(at + E_INO),
            a: self.u32_at(at + E_A),
            b: self.u32_at(at + E_B),
        })
    }

    fn pool(&self, off: u32, len: usize) -> Option<&[u8]> {
        let off = off as usize;
        if off.checked_add(len)? > self.pool_len {
            return None;
        }
        // SAFETY: inside the pool.
        Some(unsafe { core::slice::from_raw_parts(self.base.add(self.pool_off + off), len) })
    }

    pub fn name(&self, i: u32) -> Option<&[u8]> {
        let e = self.entry(i)?;
        self.pool(e.name_off, e.name_len as usize)
    }

    /// A symbolic link's target.
    pub fn link(&self, i: u32) -> Option<&[u8]> {
        let e = self.entry(i)?;
        (e.kind == KIND_SYMLINK).then_some(())?;
        self.pool(e.a, e.b as usize)
    }

    fn child_at(&self, dir: Entry, k: u32) -> Option<u32> {
        let slot = dir.a.checked_add(k)?;
        if slot >= self.children {
            return None;
        }
        let child = self.u32_at(self.children_off + slot as usize * 4);
        (child < self.entries).then_some(child)
    }

    /// The `k`th child of directory `dir` in name order (a listing).
    pub fn nth_child(&self, dir: u32, k: u32) -> Option<u32> {
        let e = self.entry(dir)?;
        if e.kind != KIND_DIR || k >= e.b || e.a.checked_add(e.b)? > self.children {
            return None;
        }
        self.child_at(e, k)
    }

    /// The child of directory `dir` named `name`.
    pub fn child(&self, dir: u32, name: &[u8]) -> Option<u32> {
        let e = self.entry(dir)?;
        if e.kind != KIND_DIR || e.a.checked_add(e.b)? > self.children {
            return None;
        }
        let (mut lo, mut hi) = (0u32, e.b);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let child = self.child_at(e, mid)?;
            match self.name(child)?.cmp(name) {
                core::cmp::Ordering::Less => lo = mid + 1,
                core::cmp::Ordering::Greater => hi = mid,
                core::cmp::Ordering::Equal => return Some(child),
            }
        }
        None
    }

    pub fn marks(&self, i: u32) -> u8 {
        if i >= self.entries {
            return MARK_SELF;
        }
        // SAFETY: inside the mark bytes; the Kernel writes them atomically.
        unsafe {
            (*(self.base.add(self.marks_off + i as usize) as *const core::sync::atomic::AtomicU8))
                .load(core::sync::atomic::Ordering::Acquire)
        }
    }

    pub fn epoch(&self) -> u32 {
        // SAFETY: inside the header; the Kernel writes it atomically.
        unsafe {
            (*(self.base.add(H_EPOCH) as *const core::sync::atomic::AtomicU32))
                .load(core::sync::atomic::Ordering::Acquire)
        }
    }

    /// The canonical absolute path of entry `i` into `out`: its length.
    pub fn path_into(&self, i: u32, out: &mut [u8]) -> Option<usize> {
        let mut chain = [0u32; 256];
        let mut depth = 0;
        let mut at = i;
        while at != 0 {
            if depth == chain.len() {
                return None;
            }
            chain[depth] = at;
            depth += 1;
            let e = self.entry(at)?;
            if e.parent >= at {
                return None;
            }
            at = e.parent;
        }
        if depth == 0 {
            *out.first_mut()? = b'/';
            return Some(1);
        }
        let mut len = 0;
        for &node in chain[..depth].iter().rev() {
            let name = self.name(node)?;
            let end = len + 1 + name.len();
            if end > out.len() {
                return None;
            }
            out[len] = b'/';
            out[len + 1..end].copy_from_slice(name);
            len = end;
        }
        Some(len)
    }

    /// Where the canonical path `path` (absolute, no `.`/`..`/empty
    /// components needed) is: its entry, and the deepest entry on the way.
    pub fn locate(&self, path: &[u8]) -> (Option<u32>, u32) {
        let mut cur = 0u32;
        for part in path.split(|&b| b == b'/').filter(|p| !p.is_empty()) {
            match self.child(cur, part) {
                Some(child) => cur = child,
                None => return (None, cur),
            }
        }
        (Some(cur), cur)
    }
}

/// A view the Kernel writes the marks and epoch of.
#[derive(Clone, Copy, Debug)]
pub struct ViewMut {
    view: View,
    base: *mut u8,
}

unsafe impl Send for ViewMut {}
unsafe impl Sync for ViewMut {}

impl ViewMut {
    /// # Safety
    /// `base..base + len` stays mapped and writable while the view is used.
    pub unsafe fn new(base: *mut u8, len: usize) -> Option<Self> {
        let view = unsafe { View::new(base, len)? };
        Some(Self { view, base })
    }

    pub fn view(&self) -> &View {
        &self.view
    }

    /// Set `bits` on entry `i` (no effect outside the view).
    pub fn mark(&self, i: u32, bits: u8) {
        if i < self.view.entries {
            // SAFETY: inside the mark bytes.
            unsafe {
                (*(self.base.add(self.view.marks_off + i as usize)
                    as *const core::sync::atomic::AtomicU8))
                    .fetch_or(bits, core::sync::atomic::Ordering::AcqRel);
            }
        }
    }

    /// The names at or below canonical `path` change (a node is created,
    /// replaced, changed or removed there, or another route owns them).
    pub fn mark_path(&self, path: &[u8]) {
        match self.view.locate(path) {
            (Some(found), _) => self.mark(found, MARK_SELF),
            (None, deepest) => self.mark(deepest, MARK_MISSING),
        }
    }

    pub fn bump_epoch(&self) {
        // SAFETY: inside the header.
        unsafe {
            (*(self.base.add(H_EPOCH) as *const core::sync::atomic::AtomicU32))
                .fetch_add(1, core::sync::atomic::Ordering::AcqRel);
        }
    }
}

/// The outcome of resolving a name here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution {
    /// The entry the public root would find.
    Found(u32),
    /// The public root's error (positive errno): ENOENT, ENOTDIR or EACCES.
    Errno(u16),
    /// Only the Kernel can answer (a marked entry, a route, a permission,
    /// a long or unusual name): issue the ordinary call.
    Defer,
}

struct Segment<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Segment<'_> {
    fn next_part(&mut self) -> Option<&[u8]> {
        while self.pos < self.bytes.len() && self.bytes[self.pos] == b'/' {
            self.pos += 1;
        }
        if self.pos == self.bytes.len() {
            return None;
        }
        let start = self.pos;
        while self.pos < self.bytes.len() && self.bytes[self.pos] != b'/' {
            self.pos += 1;
        }
        // SAFETY-free: indices checked above.
        Some(&self.bytes[start..self.pos])
    }

    fn has_more(&self) -> bool {
        self.bytes[self.pos..].iter().any(|&b| b != b'/')
    }

    fn remaining(&self) -> usize {
        self.bytes.len() - self.pos
    }
}

/// Why a resolution went back to the Kernel (diagnostics only).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeferReason {
    /// Relative, empty, long or non-UTF-8 name.
    Name = 0,
    /// A marked entry (changed, or owned by another route).
    Mark = 1,
    /// A directory others may not search, or a file the archive does not back.
    Permission = 2,
    /// More than `MAX_LINKS` links, or an unusual link target.
    Links = 3,
    /// The view itself (an entry outside it).
    View = 4,
}

/// Resolve the absolute name `raw` as the Kernel's public root resolves it
/// (`public_rootfs::resolve_in`), for a caller whose name reaches that root.
/// `follow_final`: follow a final symbolic link.
pub fn resolve(view: &View, raw: &[u8], follow_final: bool) -> Resolution {
    resolve_explained(view, raw, follow_final).0
}

/// Resolve using the MAP reply's flags, valid only at the reply's epoch.
/// With `MAP_FLAG_INITIAL_CREDENTIALS_V1` (and no unknown bit) the caller
/// is the initial root: no permission refusal, the nodes the Kernel made
/// are found, and more than `MAX_LINKS` links is ELOOP.
pub fn resolve_mapped(view: &View, raw: &[u8], follow_final: bool, flags: u32) -> Resolution {
    resolve_in_route(view, None, raw, follow_final, flags, false).0
}

/// `resolve_mapped` for an open that may create (`O_CREAT`): a last name
/// missing from a directory that exists is `Errno(EROFS)`, since the
/// read-only boot filesystem makes no name.
pub fn resolve_create(view: &View, raw: &[u8], follow_final: bool, flags: u32) -> Resolution {
    resolve_in_route(view, None, raw, follow_final, flags, true).0
}

/// `resolve_mapped` (`create`: `resolve_create`) of a name relative to the
/// directory entry `dir` (the caller's current directory or a directory
/// descriptor, resolved first); an absolute name starts at the root.
pub fn resolve_at(
    view: &View,
    dir: u32,
    raw: &[u8],
    follow_final: bool,
    flags: u32,
    create: bool,
) -> Resolution {
    resolve_in_route(view, Some(dir), raw, follow_final, flags, create).0
}

/// `resolve`, and for `Defer` the reason.
pub fn resolve_explained(
    view: &View,
    raw: &[u8],
    follow_final: bool,
) -> (Resolution, Option<DeferReason>) {
    resolve_in_route(view, None, raw, follow_final, 0, false)
}

fn resolve_in_route(
    view: &View,
    start: Option<u32>,
    raw: &[u8],
    follow_final: bool,
    flags: u32,
    create: bool,
) -> (Resolution, Option<DeferReason>) {
    macro_rules! defer {
        ($reason:ident) => {
            return (Resolution::Defer, Some(DeferReason::$reason))
        };
    }
    let known = MAP_FLAG_NO_WORKSPACE_SCOPE_V1 | MAP_FLAG_INITIAL_CREDENTIALS_V1;
    let root = flags & !known == 0 && flags & MAP_FLAG_INITIAL_CREDENTIALS_V1 != 0;
    let permission_denial = || {
        if flags == MAP_FLAG_NO_WORKSPACE_SCOPE_V1 {
            (Resolution::Errno(EACCES), None)
        } else {
            (Resolution::Defer, Some(DeferReason::Permission))
        }
    };
    let absolute = raw.first() == Some(&b'/');
    let limit = if root {
        PATH_MAX_V1 - 1
    } else {
        MAX_NAME_BYTES
    };
    if raw.is_empty() || !absolute && start.is_none() || core::str::from_utf8(raw).is_err() {
        defer!(Name);
    }
    if raw.len() > limit {
        if root {
            return (Resolution::Errno(ENAMETOOLONG), None);
        }
        defer!(Name);
    }
    let mut stack: [Segment<'_>; MAX_LINKS + 1] =
        core::array::from_fn(|_| Segment { bytes: &[], pos: 0 });
    stack[0] = Segment { bytes: raw, pos: 0 };
    let mut depth = 1usize;
    let mut cur = if absolute { 0 } else { start.unwrap_or(0) };
    let mut links = 0usize;
    // Every component is consumed once and each link adds one segment, so
    // the walk ends within `limit` + MAX_LINKS steps (a longer link target
    // of a damaged view ends it as View).
    let mut budget = limit + MAX_LINKS * (limit + 1) + 8;
    loop {
        if budget == 0 {
            defer!(View);
        }
        budget -= 1;
        let part = loop {
            if depth == 0 {
                break None;
            }
            if let Some(part) = stack[depth - 1].next_part() {
                break Some(part);
            }
            depth -= 1;
        };
        let Some(part) = part else { break };
        let Some(dir) = view.entry(cur) else {
            defer!(View);
        };
        if view.marks(cur) & MARK_SELF != 0 {
            defer!(Mark);
        }
        if dir.kind != KIND_DIR {
            return (Resolution::Errno(ENOTDIR), None);
        }
        if !root && dir.mode & 0o001 == 0 {
            // EACCES from the public root; workspace routing may answer
            // another component first.
            return permission_denial();
        }
        if part == b"." {
            continue;
        }
        if part == b".." {
            if cur != 0 {
                cur = dir.parent;
            }
            continue;
        }
        let Some(child) = view.child(cur, part) else {
            if view.marks(cur) & MARK_MISSING != 0 {
                defer!(Mark);
            }
            if create && !stack[..depth].iter().any(Segment::has_more) {
                return (Resolution::Errno(EROFS), None);
            }
            return (Resolution::Errno(ENOENT), None);
        };
        if view.marks(child) & MARK_SELF != 0 {
            defer!(Mark);
        }
        let Some(node) = view.entry(child) else {
            defer!(View);
        };
        let parent = cur;
        cur = child;
        if node.kind == KIND_SYMLINK
            && (follow_final || stack[..depth].iter().any(Segment::has_more))
        {
            links += 1;
            if links > MAX_LINKS || depth == stack.len() {
                if root {
                    return (Resolution::Errno(ELOOP), None);
                }
                defer!(Links);
            }
            let Some(target) = view.link(child) else {
                defer!(View);
            };
            if target.contains(&0) || core::str::from_utf8(target).is_err() {
                defer!(Links);
            }
            if target.is_empty() {
                return (Resolution::Errno(ENOENT), None);
            }
            let pending: usize = stack[..depth].iter().map(Segment::remaining).sum();
            if !root && pending + target.len() + 1 > MAX_NAME_BYTES {
                defer!(Name);
            }
            cur = if target[0] == b'/' { 0 } else { parent };
            stack[depth] = Segment {
                bytes: target,
                pos: 0,
            };
            depth += 1;
        }
    }
    if view.marks(cur) & MARK_SELF != 0 {
        defer!(Mark);
    }
    let Some(node) = view.entry(cur) else {
        defer!(View);
    };
    if !root && node.kind != KIND_DIR && node.bits & BIT_ARCHIVE == 0 {
        // EACCES: a file the boot archive does not back.
        return permission_denial();
    }
    (Resolution::Found(cur), None)
}

const S_IFMT: u32 = 0o170000;

/// The type bits of an entry kind.
pub fn type_bits(kind: u8) -> u32 {
    match kind {
        KIND_DIR => 0o040000,
        KIND_SYMLINK => 0o120000,
        KIND_SOCKET => 0o140000,
        _ => 0o100000,
    }
}

/// Object facts alone, without an index, a name or authority to open it.
/// The same projection applies to a mapped entry and to a retained node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Attributes {
    pub kind: u8,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub size: u64,
}

/// Immutable facts captured from one held file or directory. The three
/// bytes following kind are reserved. No catalog index grants access.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeldNodeV1 {
    pub attributes: Attributes,
    pub inode: u64,
}

impl HeldNodeV1 {
    pub fn to_bytes(self) -> [u8; HELD_NODE_BYTES_V1] {
        let mut raw = [0u8; HELD_NODE_BYTES_V1];
        let a = self.attributes;
        raw[0] = a.kind;
        raw[4..8].copy_from_slice(&a.mode.to_le_bytes());
        raw[8..12].copy_from_slice(&a.uid.to_le_bytes());
        raw[12..16].copy_from_slice(&a.gid.to_le_bytes());
        raw[16..24].copy_from_slice(&a.size.to_le_bytes());
        raw[24..32].copy_from_slice(&self.inode.to_le_bytes());
        raw
    }

    pub fn from_bytes(raw: &[u8; HELD_NODE_BYTES_V1]) -> Option<Self> {
        if !matches!(raw[0], KIND_FILE | KIND_DIR | KIND_SYMLINK | KIND_SOCKET)
            || raw[1..4] != [0; 3]
        {
            return None;
        }
        Some(Self {
            attributes: Attributes {
                kind: raw[0],
                mode: u32::from_le_bytes(raw[4..8].try_into().ok()?),
                uid: u32::from_le_bytes(raw[8..12].try_into().ok()?),
                gid: u32::from_le_bytes(raw[12..16].try_into().ok()?),
                size: u64::from_le_bytes(raw[16..24].try_into().ok()?),
            },
            inode: u64::from_le_bytes(raw[24..32].try_into().ok()?),
        })
    }
}

impl Entry {
    pub fn attributes(&self) -> Attributes {
        Attributes {
            kind: self.kind,
            mode: self.mode,
            uid: self.uid,
            gid: self.gid,
            size: self.size,
        }
    }
}

impl Attributes {
    /// Missing mode bits have a display default only. Access uses the actual bits.
    pub fn stat_bytes(self, ino: u64) -> [u8; 128] {
        let mode = if self.mode == 0 { 0o755 } else { self.mode };
        let mode = (mode & !S_IFMT) | type_bits(self.kind);
        let links = if self.kind == KIND_DIR { 2 } else { 1 };
        let mut stat = crate::linux_stat::Stat::new(mode, links, self.size as i64, ino);
        stat.st_uid = self.uid;
        stat.st_gid = self.gid;
        stat.to_le_bytes()
    }

    /// faccessat on a retained object (mode already checked to be within 7): the
    /// public root admits no write and needs every requested bit for others.
    pub fn access_allows(self, mode: u64) -> bool {
        mode & 2 == 0 && (u64::from(self.mode) & mode) == mode
    }

    /// The answer the public root gives an open of a retained object before it installs
    /// a descriptor: `Some(errno)` for a refusal.
    pub fn open_refusal(self, flags: u32) -> Option<u16> {
        if self.kind == KIND_SYMLINK {
            return Some(ELOOP);
        }
        if flags & O_DIRECTORY != 0 && self.kind != KIND_DIR {
            return Some(ENOTDIR);
        }
        None
    }

    /// The answer the boot filesystem gives a caller with the initial
    /// credentials for an open of a retained object with any Linux open flags, before a
    /// descriptor (stage 5c-3): it is read-only and makes no name.
    pub fn open_refusal_initial(self, flags: u32) -> Option<u16> {
        if let Some(errno) = self.open_refusal(flags) {
            return Some(errno);
        }
        let write = flags & 3 != 0;
        if flags & (O_CREAT | O_EXCL) == O_CREAT | O_EXCL {
            Some(EEXIST)
        } else if self.kind == KIND_DIR {
            write.then_some(EISDIR)
        } else if write || flags & O_TRUNC != 0 {
            Some(EROFS)
        } else if self.kind == KIND_SOCKET && flags & O_PATH == 0 {
            Some(ENXIO)
        } else {
            None
        }
    }
}

pub fn stat_bytes(e: &Entry) -> [u8; 128] {
    e.attributes().stat_bytes(e.ino)
}

pub fn access_allows(e: &Entry, mode: u64) -> bool {
    e.attributes().access_allows(mode)
}

pub fn open_refusal(e: &Entry, flags: u32) -> Option<u16> {
    e.attributes().open_refusal(flags)
}

pub fn open_refusal_initial(e: &Entry, flags: u32) -> Option<u16> {
    e.attributes().open_refusal_initial(flags)
}

/// Whether an opener with effective ids `euid`/`egid` holds the `need` bits
/// (4 read, 1 search) of a node with permission bits `mode` owned by
/// `owner`/`group` (stage 5c: the Kernel's check when a process with
/// unchanged credentials opens a node of the boot filesystem; a node the
/// Kernel made itself is owned by 0/0). The effective root holds them all.
pub fn owner_allows(mode: u32, owner: u32, group: u32, euid: u32, egid: u32, need: u32) -> bool {
    if euid == 0 {
        return true;
    }
    let bits = if euid == owner {
        mode >> 6
    } else if egid == group {
        mode >> 3
    } else {
        mode
    } & 7;
    bits & need == need
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_boot_file_grants_only_the_access_its_mode_allows() {
        let bytes = sample();
        let file = View::from_slice(&bytes).unwrap().entry(2).unwrap();
        for (wanted, allowed) in [(0, true), (4, true), (2, false), (1, false), (6, false)] {
            assert_eq!(access_allows(&file, wanted), allowed, "{wanted}");
        }
    }

    #[test]
    fn only_the_owner_or_root_opens_a_private_node() {
        // A node the Kernel made (owner 0/0, 0600): another uid cannot open
        // it, its group cannot either; the effective root can.
        assert!(owner_allows(0o600, 0, 0, 0, 0, 4));
        assert!(!owner_allows(0o600, 0, 0, 1000, 1000, 4));
        assert!(!owner_allows(0o600, 0, 0, 1000, 0, 4));
        assert!(owner_allows(0o600, 1000, 1000, 1000, 1000, 4));
        assert!(owner_allows(0o640, 0, 50, 1000, 50, 4));
        assert!(!owner_allows(0o640, 0, 50, 1000, 51, 4));
        assert!(owner_allows(0o644, 0, 0, 1000, 1000, 4));
        // The owner's own bits decide for the owner, even below others'.
        assert!(!owner_allows(0o044, 1000, 1000, 1000, 1000, 4));
        assert!(owner_allows(0o755, 0, 0, 1000, 1000, 5));
        assert!(!owner_allows(0o750, 0, 0, 1000, 1000, 1));
    }
    extern crate std;
    use std::vec::Vec;

    struct Tree {
        nodes: Vec<(u32, &'static str, u8, bool, u32, &'static str)>,
    }

    fn view_of(tree: &Tree) -> Vec<u8> {
        let nodes: Vec<Node<'_>> = tree
            .nodes
            .iter()
            .map(|&(parent, name, kind, archive, mode, link)| Node {
                parent,
                name: name.as_bytes(),
                kind,
                archive,
                mode,
                uid: 7,
                gid: 9,
                size: link.len() as u64,
                ino: 0,
                link: link.as_bytes(),
            })
            .collect();
        let mut out = std::vec![0u8; bytes_needed(&nodes).unwrap()];
        write(&nodes, &mut out).unwrap();
        out
    }

    fn sample() -> Vec<u8> {
        view_of(&Tree {
            nodes: std::vec![
                (0, "", KIND_DIR, true, 0o40755, ""),                    // 0 /
                (0, "etc", KIND_DIR, true, 0o40755, ""),                 // 1 /etc
                (1, "hosts", KIND_FILE, true, 0o100644, ""),             // 2 /etc/hosts
                (1, "mtab", KIND_SYMLINK, false, 0o777, "/proc/mounts"), // 3
                (0, "lib", KIND_SYMLINK, true, 0o120777, "usr/lib"),     // 4 /lib
                (0, "loop", KIND_SYMLINK, true, 0o120777, "loop"),       // 5
                (0, "root", KIND_DIR, true, 0o40700, ""),                // 6
                (0, "usr", KIND_DIR, true, 0o40755, ""),                 // 7
                (7, "lib", KIND_DIR, true, 0o40755, ""),                 // 8 /usr/lib
                (8, "libc.so", KIND_FILE, true, 0o100755, ""),           // 9
                (8, "up", KIND_SYMLINK, true, 0o120777, "../.."),        // 10
            ],
        })
    }

    #[test]
    fn resolution_follows_links_and_reports_the_public_root_errors() {
        let bytes = sample();
        let v = View::from_slice(&bytes).unwrap();
        assert_eq!(resolve(&v, b"/lib/libc.so", true), Resolution::Found(9));
        assert_eq!(resolve(&v, b"//usr/./lib/", true), Resolution::Found(8));
        assert_eq!(resolve(&v, b"/lib", false), Resolution::Found(4));
        assert_eq!(resolve(&v, b"/lib", true), Resolution::Found(8));
        assert_eq!(
            resolve(&v, b"/usr/lib/up/etc/hosts", true),
            Resolution::Found(2)
        );
        assert_eq!(resolve(&v, b"/../../etc", true), Resolution::Found(1));
        assert_eq!(resolve(&v, b"/etc/hosts/x", true), Resolution::Errno(20));
        assert_eq!(resolve(&v, b"/etc/hosts/.", true), Resolution::Errno(20));
        assert_eq!(resolve(&v, b"/etc/none", true), Resolution::Errno(2));
        assert_eq!(resolve(&v, b"/none/x", true), Resolution::Errno(2));
        // More than MAX_LINKS links, a non-searchable directory, a file the
        // archive does not back, relative and non-UTF-8 names: the Kernel.
        assert_eq!(resolve(&v, b"/loop", true), Resolution::Defer);
        assert_eq!(resolve(&v, b"/loop", false), Resolution::Found(5));
        assert_eq!(resolve(&v, b"/root/x", true), Resolution::Defer);
        assert_eq!(resolve(&v, b"/etc/mtab", false), Resolution::Defer);
        assert_eq!(resolve(&v, b"etc", true), Resolution::Defer);
        assert_eq!(resolve(&v, b"/\xff", true), Resolution::Defer);
        let long = std::vec![b'/'; MAX_NAME_BYTES + 1];
        assert_eq!(resolve(&v, &long, true), Resolution::Defer);
        let why = |raw: &[u8], follow| resolve_explained(&v, raw, follow).1;
        assert_eq!(why(b"/loop", true), Some(DeferReason::Links));
        assert_eq!(why(b"/root/x", true), Some(DeferReason::Permission));
        assert_eq!(why(b"/etc/mtab", false), Some(DeferReason::Permission));
        assert_eq!(why(b"etc", true), Some(DeferReason::Name));
        assert_eq!(why(b"/etc/hosts", true), None);
        assert_eq!(why(b"/etc/none", true), None);
    }

    #[test]
    fn marks_send_lookups_back_to_the_kernel() {
        let mut bytes = sample();
        let w = unsafe { ViewMut::new(bytes.as_mut_ptr(), bytes.len()) }.unwrap();
        let v = *w.view();
        w.mark_path(b"/etc/new");
        assert_eq!(v.marks(1), MARK_MISSING);
        assert_eq!(resolve(&v, b"/etc/new", true), Resolution::Defer);
        assert_eq!(
            resolve_explained(&v, b"/etc/new", true).1,
            Some(DeferReason::Mark)
        );
        assert_eq!(resolve(&v, b"/etc/hosts", true), Resolution::Found(2));
        w.mark_path(b"/usr/lib/libc.so");
        assert_eq!(resolve(&v, b"/lib/libc.so", true), Resolution::Defer);
        w.mark_path(b"/usr");
        assert_eq!(resolve(&v, b"/usr/lib/../lib", true), Resolution::Defer);
        assert_eq!(resolve(&v, b"/etc", true), Resolution::Found(1));
        assert_eq!(v.epoch(), 0);
        w.bump_epoch();
        assert_eq!(v.epoch(), 1);
    }

    #[test]
    fn the_initial_root_finds_every_node_and_gets_the_boot_errors_here() {
        let mut bytes = sample();
        let w = unsafe { ViewMut::new(bytes.as_mut_ptr(), bytes.len()) }.unwrap();
        let v = w.view();
        let root = MAP_FLAG_INITIAL_CREDENTIALS_V1;
        for flags in [root, root | MAP_FLAG_NO_WORKSPACE_SCOPE_V1] {
            // A directory others may not search, and a node the Kernel made.
            assert_eq!(
                resolve_mapped(v, b"/root", true, flags),
                Resolution::Found(6)
            );
            assert_eq!(
                resolve_mapped(v, b"/root/x", true, flags),
                Resolution::Errno(ENOENT)
            );
            assert_eq!(
                resolve_mapped(v, b"/etc/mtab", false, flags),
                Resolution::Found(3)
            );
            // More than MAX_LINKS links is ELOOP here.
            assert_eq!(
                resolve_mapped(v, b"/loop", true, flags),
                Resolution::Errno(ELOOP)
            );
            // O_CREAT of a missing last name is EROFS, of a name below a
            // missing directory ENOENT, below a file ENOTDIR.
            assert_eq!(
                resolve_create(v, b"/etc/new", true, flags),
                Resolution::Errno(EROFS)
            );
            assert_eq!(
                resolve_create(v, b"/none/new", true, flags),
                Resolution::Errno(ENOENT)
            );
            assert_eq!(
                resolve_create(v, b"/etc/hosts/new", true, flags),
                Resolution::Errno(ENOTDIR)
            );
            assert_eq!(
                resolve_create(v, b"/etc/hosts", true, flags),
                Resolution::Found(2)
            );
        }
        // Negative: an unknown bit or no flag keeps the public root's
        // deferrals and refusals.
        assert_eq!(
            resolve_mapped(v, b"/root/x", true, root | (1 << 31)),
            Resolution::Defer
        );
        assert_eq!(resolve_mapped(v, b"/etc/mtab", false, 0), Resolution::Defer);
        assert_eq!(
            resolve_mapped(v, b"/etc/mtab", false, MAP_FLAG_NO_WORKSPACE_SCOPE_V1),
            Resolution::Errno(EACCES)
        );
        // O_CREAT makes no name whatever the credentials.
        assert_eq!(
            resolve_create(v, b"/etc/new", true, 0),
            Resolution::Errno(EROFS)
        );
        // A mark still sends the lookup back to the Kernel.
        w.mark_path(b"/etc/new");
        assert_eq!(
            resolve_create(v, b"/etc/new", true, root),
            Resolution::Defer
        );
        assert_eq!(
            resolve_mapped(v, b"/etc/hosts", true, root),
            Resolution::Found(2)
        );
    }

    #[test]
    fn relative_names_start_at_their_directory_and_long_names_reach_path_max() {
        let bytes = sample();
        let v = View::from_slice(&bytes).unwrap();
        let root = MAP_FLAG_INITIAL_CREDENTIALS_V1;
        // From /usr/lib (8): a child, `..`, a link, an absolute name.
        assert_eq!(
            resolve_at(&v, 8, b"libc.so", true, root, false),
            Resolution::Found(9)
        );
        assert_eq!(
            resolve_at(&v, 8, b"../lib/./libc.so", true, root, false),
            Resolution::Found(9)
        );
        assert_eq!(
            resolve_at(&v, 8, b"up/etc/hosts", true, root, false),
            Resolution::Found(2)
        );
        assert_eq!(
            resolve_at(&v, 8, b"/etc/hosts", true, root, false),
            Resolution::Found(2)
        );
        assert_eq!(
            resolve_at(&v, 8, b"new", true, root, true),
            Resolution::Errno(EROFS)
        );
        assert_eq!(
            resolve_at(&v, 2, b"x", true, root, false),
            Resolution::Errno(ENOTDIR)
        );
        // Without a directory a relative name is still the Kernel's.
        assert_eq!(
            resolve_mapped(&v, b"libc.so", true, root),
            Resolution::Defer
        );
        // Up to PATH_MAX for the initial root; past it ENAMETOOLONG. The
        // restricted credentials keep the shorter bound (negative).
        let mut long = std::vec::Vec::from(&b"/usr"[..]);
        while long.len() < 4000 {
            long.extend_from_slice(b"/.");
        }
        long.extend_from_slice(b"/lib/libc.so");
        assert_eq!(resolve_mapped(&v, &long, true, root), Resolution::Found(9));
        assert_eq!(resolve_mapped(&v, &long, true, 0), Resolution::Defer);
        let mut past = long.clone();
        past.resize(PATH_MAX_V1, b'/');
        assert_eq!(
            resolve_mapped(&v, &past, true, root),
            Resolution::Errno(ENAMETOOLONG)
        );
    }

    #[test]
    fn an_initial_open_is_read_only_and_makes_no_name() {
        let bytes = sample();
        let v = View::from_slice(&bytes).unwrap();
        let file = v.entry(2).unwrap();
        let dir = v.entry(1).unwrap();
        assert_eq!(open_refusal_initial(&file, 0), None);
        assert_eq!(open_refusal_initial(&file, O_APPEND | O_CREAT), None);
        assert_eq!(open_refusal_initial(&file, 1), Some(EROFS));
        assert_eq!(open_refusal_initial(&file, 2), Some(EROFS));
        assert_eq!(open_refusal_initial(&file, O_TRUNC), Some(EROFS));
        assert_eq!(open_refusal_initial(&file, O_CREAT | O_EXCL), Some(EEXIST));
        assert_eq!(open_refusal_initial(&file, O_DIRECTORY), Some(ENOTDIR));
        assert_eq!(open_refusal_initial(&dir, O_TRUNC), None);
        assert_eq!(open_refusal_initial(&dir, 2), Some(EISDIR));
        assert_eq!(
            open_refusal_initial(&dir, O_CREAT | O_EXCL | O_DIRECTORY),
            Some(EEXIST)
        );
        assert_eq!(open_refusal_initial(&v.entry(4).unwrap(), 0), Some(ELOOP));
        // What OP_OPEN_NODE admits never writes or creates.
        assert_eq!(OPEN_FLAGS_INITIAL_V1 & (3 | O_CREAT | O_EXCL | O_TRUNC), 0);
    }

    #[test]
    fn damaged_views_are_refused_or_stay_in_range() {
        let bytes = sample();
        let mut damaged = bytes.clone();
        damaged[0] ^= 1;
        assert!(View::from_slice(&damaged).is_none());
        let mut damaged = bytes.clone();
        damaged[H_ENTRIES] = 200;
        assert!(View::from_slice(&damaged).is_none());
        // A child slot pointing outside the entries and a cycle of parents.
        let mut damaged = bytes.clone();
        let children_off = u32::from_le_bytes(damaged[20..24].try_into().unwrap()) as usize;
        damaged[children_off..children_off + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        let v = View::from_slice(&damaged).unwrap();
        for raw in [&b"/etc/hosts"[..], b"/usr/lib/libc.so", b"/lib/up/up/up"] {
            let _ = resolve(&v, raw, true);
        }
        let mut damaged = bytes.clone();
        let entry9 = HEADER_BYTES + 9 * ENTRY_BYTES;
        damaged[entry9..entry9 + 4].copy_from_slice(&9u32.to_le_bytes());
        let v = View::from_slice(&damaged).unwrap();
        assert_eq!(v.path_into(9, &mut [0u8; 64]), None);
    }

    #[test]
    fn export_selects_the_entire_identity_and_never_truncates_a_member() {
        let digest = core::array::from_fn(|i| i as u8);
        let mut request = open_export_v1(7, &digest);
        assert_eq!(request[2], 0x0706050403020100);
        assert_eq!(export_identity_v1(&request), Some((7, digest)));
        request[0] = OP_MAP_V1;
        assert_eq!(export_identity_v1(&request), None);
        request[0] = OP_OPEN_EXPORT_V1;
        for bad in [0, (1u64 << 32) | 7] {
            request[1] = bad;
            assert_eq!(export_identity_v1(&request), None);
        }
    }
}
