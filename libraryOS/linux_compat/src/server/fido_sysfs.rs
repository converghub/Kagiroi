//! The read-only `/sys` mount of a subject holding the Kernel's FIDO grant
//! (stage B7-2; formerly the Kernel's `hid_sysfs` view, whose answers this
//! module reproduces).
//!
//! The Kernel selects this route only for such a subject, by an absolute
//! name or below the subject's root descriptor, and answers
//! `SERVICE_OP_RING_FIDO_FACTS_V1` for each delivered request: `EACCES` once the grant
//! is gone, otherwise the attached authenticator or none. Every name, link,
//! attribute, stat and statfs value here is derived from those facts. A
//! description pins the device generation it was opened at; after a replug
//! its device nodes answer `ESTALE` while the class directories stay valid.
mod tree;

use abi::{
    errno::*,
    fido_hid::MAX_DESCRIPTOR,
    linux_fido_sysfs::{self as presentation, NodeKind, SubjectFacts},
    linux_workspace::{
        SYNC_ON_CLOSE, WorkspaceIdentity, WorkspaceOperation as Op, WorkspaceRequest,
    },
    vfs_mount::{DESCRIPTION_MOUNT_SHIFT, mount_of_root_token},
};
use alloc::{string::String, vec::Vec};
use tree::{Data, Device, Lookup, Node, Tree};

/// The mount number and route of this view. Mount 0 is the temporary
/// workspace and 1 the persistent home.
pub(crate) const MOUNT: u16 = 2;
pub(crate) const PREFIX: &str = "/sys";
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
pub(crate) const ROUTE_FLAGS: u16 =
    abi::vfs_mount::ROUTE_READ_ONLY | abi::vfs_mount::ROUTE_FIDO_SUBJECT;

const EROFS: isize = 30;
const O_PATH: u32 = 0x20_0000;
const O_CREAT: u32 = 0o100;
const O_TRUNC: u32 = 0o1000;
const O_NOCTTY: u32 = 0o400;
const O_NONBLOCK: u32 = 0o4000;
const O_DIRECTORY: u32 = 0o40000;
const O_NOFOLLOW: u32 = 0o100000;
const O_LARGEFILE: u32 = 0o400000;
const O_CLOEXEC: u32 = 0o2000000;
const AT_SYMLINK_NOFOLLOW: u32 = 0x100;
const AT_EACCESS: u32 = 0x200;
const AT_NO_AUTOMOUNT: u32 = 0x800;
const AT_EMPTY_PATH: u32 = 0x1000;
/// The largest single read the legacy view answered.
const READ_LIMIT: usize = 65536;
/// Open descriptions this view holds at once.
const MAX_OPEN: usize = 256;
const COUNTER_LIMIT: u64 = 1 << DESCRIPTION_MOUNT_SHIFT;

struct Description {
    token: u64,
    path: String,
    generation: Option<u64>,
    flags: u32,
    /// The byte offset of an attribute or the entry index of a directory.
    position: usize,
}

pub(crate) struct SysfsMount {
    identity: Option<WorkspaceIdentity>,
    descriptions: Vec<Description>,
    next: u64,
}

fn errno(e: Lookup) -> isize {
    match e {
        Lookup::Missing => -ENOENT,
        Lookup::NotDirectory => -ENOTDIR,
        Lookup::Loop => -ELOOP,
    }
}

fn kind(data: &Data) -> NodeKind {
    match data {
        Data::Directory => NodeKind::Directory,
        Data::Link(_) => NodeKind::Link,
        Data::Attribute(_) => NodeKind::Attribute,
    }
}

fn stat(node: &Node) -> [u8; 128] {
    let size = match &node.data {
        Data::Directory => 0,
        Data::Link(target) => target.len(),
        Data::Attribute(bytes) => bytes.len(),
    };
    presentation::stat_bytes(
        kind(&node.data),
        size as u64,
        presentation::inode(&node.path, node.generation),
    )
}

/// The view a subject with these facts sees. `Err` is the Kernel's refusal.
fn tree(facts: Result<SubjectFacts, isize>) -> Result<Tree, isize> {
    let facts = facts?;
    let device = facts.attached().then(|| Device {
        generation: facts.generation,
        port: facts.port,
        interface: facts.interface,
        vendor: facts.vendor,
        product: facts.product,
        descriptor: facts.descriptor(),
    });
    Ok(Tree::new(
        device,
        presentation::HIDRAW_MAJOR,
        presentation::HIDRAW_MINOR,
    ))
}

impl SysfsMount {
    pub(crate) const fn new() -> Self {
        Self {
            identity: None,
            descriptions: Vec::new(),
            next: 1,
        }
    }

    /// Descriptions belong to one workspace generation of the Kernel's
    /// transport; a new one retires them all.
    fn change_workspace(&mut self, identity: WorkspaceIdentity) {
        if self.identity != Some(identity) {
            self.descriptions.clear();
            self.identity = Some(identity);
        }
    }

    fn index(&self, token: u64) -> Result<usize, isize> {
        self.descriptions
            .iter()
            .position(|d| d.token == token)
            .ok_or(-EBADF)
    }

    /// A description `token` as this view holds it (stage 5b-5: the direct
    /// path adopts it): the workspace generation and its access mode.
    fn adoptable(&self, token: u64) -> Result<(WorkspaceIdentity, u32), isize> {
        let identity = self.identity.ok_or(-EBADF)?;
        Ok((identity, self.descriptions[self.index(token)?].flags & 3))
    }

    /// Close a description whose last Kernel descriptor is gone.
    pub(crate) fn release(&mut self, token: u64) -> Result<(), isize> {
        let slot = self.index(token)?;
        self.descriptions.swap_remove(slot);
        Ok(())
    }

    /// The node a description still holds, `ESTALE` after a replug.
    fn held<'a>(&self, tree: &'a Tree, token: u64) -> Result<(&'a Node, usize), isize> {
        let slot = self.index(token)?;
        let d = &self.descriptions[slot];
        let node = tree.retained(&d.path, d.generation).ok_or(-ESTALE)?;
        Ok((node, slot))
    }

    /// The absolute name of `relative` below the mount root or a held
    /// directory, as the legacy view resolved the caller's name.
    fn named(&self, tree: &Tree, directory: u64, relative: &[u8]) -> Result<String, isize> {
        let relative = core::str::from_utf8(relative).map_err(|_| -ENOENT)?;
        let base = if mount_of_root_token(directory) == Some(MOUNT) {
            PREFIX
        } else {
            let (node, _) = self.held(tree, directory)?;
            if !matches!(node.data, Data::Directory) {
                return Err(-ENOTDIR);
            }
            node.path.as_str()
        };
        let mut path = String::new();
        path.try_reserve(base.len() + 1 + relative.len())
            .map_err(|_| -ENOMEM)?;
        path.push_str(base);
        path.push('/');
        path.push_str(relative);
        Ok(path)
    }

    fn lookup<'a>(
        &self,
        tree: &'a Tree,
        directory: u64,
        relative: &[u8],
        follow: bool,
    ) -> Result<&'a Node, isize> {
        let path = self.named(tree, directory, relative)?;
        tree.resolve("/", &path, follow).map_err(errno)
    }

    fn open(
        &mut self,
        tree: &Tree,
        directory: u64,
        relative: &[u8],
        flags: u32,
    ) -> Result<i64, isize> {
        let path = self
            .lookup(tree, directory, relative, flags & O_NOFOLLOW == 0)?
            .path
            .clone();
        if flags & (3 | O_CREAT | O_TRUNC) != 0 {
            return Err(-EROFS);
        }
        if flags
            & !(O_PATH | O_NOFOLLOW | O_DIRECTORY | O_LARGEFILE | O_NONBLOCK | O_NOCTTY | O_CLOEXEC)
            != 0
        {
            return Err(-EINVAL);
        }
        let node = tree.resolve("/", &path, false).map_err(errno)?;
        if flags & O_DIRECTORY != 0 && !matches!(node.data, Data::Directory) {
            return Err(-ENOTDIR);
        }
        if matches!(node.data, Data::Link(_)) && flags & O_PATH == 0 {
            return Err(-ELOOP);
        }
        if self.descriptions.len() >= MAX_OPEN {
            return Err(-EMFILE);
        }
        if self.next >= COUNTER_LIMIT {
            return Err(-ENOSPC);
        }
        self.descriptions.try_reserve(1).map_err(|_| -ENOMEM)?;
        let token = (u64::from(MOUNT) << DESCRIPTION_MOUNT_SHIFT) | self.next;
        self.next += 1;
        self.descriptions.push(Description {
            token,
            path,
            generation: node.generation,
            flags,
            position: 0,
        });
        Ok(token as i64)
    }

    fn access(node: &Node, mode: u32, at_flags: u32) -> Result<i64, isize> {
        if mode & !7 != 0 || at_flags & !(AT_EMPTY_PATH | AT_SYMLINK_NOFOLLOW | AT_EACCESS) != 0 {
            return Err(-EINVAL);
        }
        if mode & 2 != 0 || mode & 1 != 0 && !matches!(node.data, Data::Directory) {
            return Err(-EACCES);
        }
        Ok(0)
    }

    fn readlink(node: &Node, out: &mut [u8]) -> Result<i64, isize> {
        let Data::Link(target) = &node.data else {
            return Err(-EINVAL);
        };
        if out.is_empty() {
            return Err(-EINVAL);
        }
        let len = target.len().min(out.len());
        out[..len].copy_from_slice(&target.as_bytes()[..len]);
        Ok(len as i64)
    }

    fn stat_into(node: &Node, flags: u32, out: &mut [u8]) -> Result<i64, isize> {
        if flags & !(AT_EMPTY_PATH | AT_SYMLINK_NOFOLLOW | AT_NO_AUTOMOUNT) != 0 {
            return Err(-EINVAL);
        }
        let out: &mut [u8; 128] = out.try_into().map_err(|_| -EINVAL)?;
        *out = stat(node);
        Ok(128)
    }

    fn read(
        &mut self,
        tree: &Tree,
        token: u64,
        pread: Option<u64>,
        out: &mut [u8],
    ) -> Result<i64, isize> {
        let (node, slot) = self.held(tree, token)?;
        if self.descriptions[slot].flags & O_PATH != 0 {
            return Err(-EBADF);
        }
        let Data::Attribute(bytes) = &node.data else {
            return Err(if matches!(node.data, Data::Directory) {
                -EISDIR
            } else {
                -EINVAL
            });
        };
        let at = match pread {
            Some(offset) => usize::try_from(offset as i64).map_err(|_| -EINVAL)?,
            None => self.descriptions[slot].position,
        };
        let rest = bytes.get(at..).unwrap_or(&[]);
        let n = out.len().min(READ_LIMIT).min(rest.len());
        out[..n].copy_from_slice(&rest[..n]);
        if pread.is_none() {
            self.descriptions[slot].position = at + n;
        }
        Ok(n as i64)
    }

    fn list(&mut self, tree: &Tree, token: u64, out: &mut [u8]) -> Result<i64, isize> {
        let (node, slot) = self.held(tree, token)?;
        if self.descriptions[slot].flags & O_PATH != 0 {
            return Err(-EBADF);
        }
        if !matches!(node.data, Data::Directory) {
            return Err(-ENOTDIR);
        }
        let mut rows: Vec<(&str, u8)> = Vec::new();
        rows.push((".", NodeKind::Directory.dirent_type()));
        rows.push(("..", NodeKind::Directory.dirent_type()));
        for (name, data) in tree.children(&node.path) {
            rows.try_reserve(1).map_err(|_| -ENOMEM)?;
            rows.push((name, kind(data).dirent_type()));
        }
        let start = self.descriptions[slot].position;
        let cap = out.len().min(READ_LIMIT);
        let (mut used, mut next) = (0, start);
        for (name, file_type) in rows.iter().skip(start) {
            // Every legacy record carried inode 1 and its 1-based index.
            let Some(size) = abi::linux_dirent::write_record(
                &mut out[used..cap],
                name.as_bytes(),
                1,
                *file_type,
                next + 1,
            ) else {
                break;
            };
            used += size;
            next += 1;
        }
        if used == 0 && start < rows.len() {
            return Err(-EINVAL);
        }
        self.descriptions[slot].position = next;
        Ok(used as i64)
    }

    fn seek(&mut self, tree: &Tree, token: u64, offset: u64, whence: u32) -> Result<i64, isize> {
        let (node, slot) = self.held(tree, token)?;
        if self.descriptions[slot].flags & O_PATH != 0 {
            return Err(-EBADF);
        }
        let end = match &node.data {
            Data::Attribute(bytes) => bytes.len(),
            _ => 0,
        };
        let base = match whence {
            0 => 0,
            1 => self.descriptions[slot].position,
            2 => end,
            _ => return Err(-EINVAL),
        };
        let next = i64::try_from(base)
            .ok()
            .and_then(|v| v.checked_add(offset as i64))
            .and_then(|v| usize::try_from(v).ok())
            .ok_or(-EINVAL)?;
        self.descriptions[slot].position = next;
        Ok(next as i64)
    }

    /// Answer one request. `facts` asks the Kernel what its subject may see;
    /// it runs once, and only for a request that shows the tree. Changes
    /// are refused as the Kernel refused them for this name before the
    /// route existed; open descriptions answer as the legacy view did.
    pub(crate) fn dispatch(
        &mut self,
        request: WorkspaceRequest<'_>,
        facts: impl FnOnce() -> Result<SubjectFacts, isize>,
        out: &mut [u8],
    ) -> Result<i64, isize> {
        let h = request.header;
        self.change_workspace(h.workspace);
        if out.len() != h.output_limit as usize {
            return Err(-EINVAL);
        }
        match request.operation {
            // A name below a read-only private route that no mount owned.
            Op::Mkdir
            | Op::Unlink
            | Op::Mkfifo
            | Op::SymlinkAt
            | Op::Link
            | Op::Rename
            | Op::ChmodAt
            | Op::SetTimesAt
            | Op::PunchHole => return Err(-EROFS),
            // The public root's answer for a name it does not serve, and the
            // refusal of fsync, truncation and copies on a descriptor the
            // Kernel does not write.
            Op::Chdir
            | Op::Getcwd
            | Op::BindSocket
            | Op::ConnectSocket
            | Op::Truncate
            | Op::Chmod
            | Op::SetTimes
            | Op::CopyRange => return Err(-EACCES),
            // Every description here is open for reading only: write,
            // writev, pwrite and pwritev answer as Linux and the legacy view
            // did for a descriptor not open for writing.
            Op::Write => return Err(-EBADF),
            Op::Sync if h.flags != SYNC_ON_CLOSE => return Err(-EACCES),
            // Closing never fails; the token is released when the Kernel retires it.
            Op::Sync => return Ok(0),
            Op::Close => return self.release(h.handle).map(|()| 0),
            Op::RecordLockOrigin => return Err(-EOPNOTSUPP),
            // sysfs attributes and directories have no mapping (Linux
            // kernfs: ENODEV); an O_PATH descriptor maps nothing (EBADF).
            Op::MapReadSnapshot | Op::MapShared => {
                let slot = self.index(h.handle)?;
                return Err(if self.descriptions[slot].flags & O_PATH != 0 {
                    -EBADF
                } else {
                    -ENODEV
                });
            }
            Op::SyncMapped | Op::Snapshot => return Err(-ENODEV),
            Op::Statx | Op::StatxAt => return Err(-ENOSYS),
            _ => {}
        }
        let tree = tree(facts())?;
        match request.operation {
            Op::Open => {
                if !out.is_empty() && out.len() != abi::linux_workspace::INODE_BYTES {
                    return Err(-EINVAL);
                }
                let token = self.open(&tree, h.directory, request.first, h.flags)?;
                // No regular inode: this view has no record locks.
                out.fill(0);
                Ok(token)
            }
            Op::StatAt => {
                let follow = h.flags & AT_SYMLINK_NOFOLLOW == 0;
                let node = self.lookup(&tree, h.directory, request.first, follow)?;
                Self::stat_into(node, h.flags, out)
            }
            Op::Stat => {
                let (node, _) = self.held(&tree, h.handle)?;
                Self::stat_into(node, h.flags, out)
            }
            Op::Access => {
                let at_flags = u32::try_from(h.offset).map_err(|_| -EINVAL)?;
                let follow = at_flags & AT_SYMLINK_NOFOLLOW == 0;
                let node = self.lookup(&tree, h.directory, request.first, follow)?;
                Self::access(node, h.flags, at_flags)
            }
            Op::AccessDescription => {
                let at_flags = u32::try_from(h.offset).map_err(|_| -EINVAL)?;
                let (node, _) = self.held(&tree, h.handle)?;
                Self::access(node, h.flags, at_flags)
            }
            Op::ReadlinkAt => {
                let node = self.lookup(&tree, h.directory, request.first, false)?;
                Self::readlink(node, out)
            }
            Op::Readlink => {
                let (node, _) = self.held(&tree, h.handle)?;
                Self::readlink(node, out)
            }
            Op::Statfs => {
                self.held(&tree, h.handle)?;
                out.copy_from_slice(&presentation::statfs_bytes());
                Ok(out.len() as i64)
            }
            Op::Read => {
                let pread = match h.flags {
                    0 => None,
                    1 => Some(h.offset),
                    _ => return Err(-EINVAL),
                };
                self.read(&tree, h.handle, pread, out)
            }
            Op::List => self.list(&tree, h.handle, out),
            Op::Seek => self.seek(&tree, h.handle, h.offset, h.flags),
            Op::Mkdir
            | Op::Unlink
            | Op::Mkfifo
            | Op::SymlinkAt
            | Op::Link
            | Op::Rename
            | Op::ChmodAt
            | Op::SetTimesAt
            | Op::PunchHole
            | Op::Chdir
            | Op::Getcwd
            | Op::BindSocket
            | Op::ConnectSocket
            | Op::Write
            | Op::Truncate
            | Op::Chmod
            | Op::SetTimes
            | Op::CopyRange
            | Op::Sync
            | Op::Close
            | Op::RecordLockOrigin
            | Op::MapReadSnapshot
            | Op::MapShared
            | Op::SyncMapped
            | Op::Snapshot
            | Op::Statx
            | Op::StatxAt => Err(-EIO),
        }
    }
}

const _: () = assert!(presentation::SUBJECT_FACTS_BYTES == 16 + MAX_DESCRIPTOR);

static SYSFS: spin::Mutex<SysfsMount> = spin::Mutex::new(SysfsMount::new());

/// Serve one delivered request of this mount.
/// A direct request on a bound description (stage 5b-5): the same view, for
/// the thread whose ring the request answers (its header's request id names
/// the ring). The Kernel's FIDO grant of that thread decides what it sees
/// (`SERVICE_OP_RING_FIDO_FACTS_V1`); when the Kernel does not answer, the
/// request is answered as for a subject without the grant. Only the live
/// generation's requests are served; one never changes the generation.
pub(crate) fn dispatch_ring(request: WorkspaceRequest<'_>, out: &mut [u8]) -> Result<i64, isize> {
    let ring = super::direct_read::ring_of_request(request.header.request_id);
    let mut view = SYSFS.lock();
    if view.identity != Some(request.header.workspace) {
        return Err(-abi::errno::ESTALE);
    }
    view.dispatch(request, || ring_subject_facts(ring), out)
}

/// A name request of a workspace connection (stage 5c-1): as `dispatch`, for
/// the thread whose ring the request answers, as `dispatch_ring` asks.
pub(crate) fn dispatch_name_ring(
    request: WorkspaceRequest<'_>,
    out: &mut [u8],
) -> Result<i64, isize> {
    let ring = super::direct_read::ring_of_request(request.header.request_id);
    SYSFS
        .lock()
        .dispatch(request, || ring_subject_facts(ring), out)
}

/// Whether the thread of the ring `(connection, slot)` holds the Kernel's
/// FIDO grant: only it reaches the view's route (stage 5c-1).
pub(crate) fn ring_granted(connection: u64, slot: u64) -> bool {
    ring_subject_facts(Some((connection, slot))).is_ok()
}

/// The Kernel's answer for the thread of the ring `(connection, slot)`;
/// anything else is the answer for a subject without the grant (`EACCES`).
fn ring_subject_facts(ring: Option<(u64, u64)>) -> Result<SubjectFacts, isize> {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        if let Some((connection, slot)) = ring {
            let mut bytes = [0u8; presentation::SUBJECT_FACTS_BYTES];
            let rc = unsafe {
                crate::arch::kagiroi_exo_syscall6(
                    abi::syscall::SYS_EXO_COMPAT_CONNECTION_SERVICE_V1,
                    abi::compat_connection::SERVICE_OP_RING_FIDO_FACTS_V1 as usize,
                    connection as usize,
                    slot as usize,
                    bytes.as_mut_ptr() as usize,
                    bytes.len(),
                    0,
                )
            };
            if rc == 0 {
                return SubjectFacts::decode(&bytes).ok_or(-EACCES);
            }
        }
    }
    let _ = ring;
    Err(-EACCES)
}

/// A description of this view as it holds it (stage 5b-5).
pub(crate) fn held(token: u64) -> Result<(WorkspaceIdentity, u32), isize> {
    SYSFS.lock().adoptable(token)
}

/// Close a description whose last Kernel descriptor was closed.
pub(crate) fn release(token: u64) -> Result<(), isize> {
    SYSFS.lock().release(token)
}

/// Publish the `/sys` route once, among this service's own routes (its
/// clients learn them from it; the Kernel keeps none).
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(crate) fn register_route() {
    use core::sync::atomic::Ordering;
    if ATTEMPTS.load(Ordering::Relaxed) == DONE {
        return;
    }
    let rc = crate::workspace_client::register_mount_route_with_flags(
        MOUNT,
        PREFIX.as_bytes(),
        ROUTE_FLAGS,
    );
    REGISTRATION.store(rc as i64, Ordering::Relaxed);
    ATTEMPTS.store(DONE, Ordering::Release);
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
const DONE: u32 = u32::MAX;
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
static ATTEMPTS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
static REGISTRATION: core::sync::atomic::AtomicI64 = core::sync::atomic::AtomicI64::new(0);

/// Report the registration's answer once, with the first custody progress
/// report: lines this service writes while it serves its first rounds and
/// first workspace requests never reached the serial capture (c1d3c80 and
/// the first-request variant), the progress reports do. Diagnostic only:
/// it is the one record that the route exists, since no subject without
/// the grant can see it. Remove it once a granted-subject check (stage
/// B7-3/B7-4 with an authenticator attached) or a structured route witness
/// covers the registration.
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(crate) fn report_registration() {
    use core::sync::atomic::{AtomicBool, Ordering};
    static REPORTED: AtomicBool = AtomicBool::new(false);
    if ATTEMPTS.load(Ordering::Acquire) != DONE || REPORTED.swap(true, Ordering::Relaxed) {
        return;
    }
    serial_println!(
        "[LINUX_COMPAT][FIDO_SYSFS] route={} mount={} flags={} result={} role=diagnostic_fallback acceptance_eligible=false release_proof=false",
        PREFIX,
        MOUNT,
        ROUTE_FLAGS,
        REGISTRATION.load(Ordering::Relaxed)
    );
}

#[cfg(test)]
mod tests;
