//! A name is resolved under its admitted root. A description outlives
//! that lookup and pins the archive node, the directory cursor or the
//! exact generation of a private input. No filesystem lock spans user I/O.
use super::boot_files::{FsNode, FsNodeKind};
use super::boot_index_view::attributes;
use super::boot_namespace::FS;
use super::name_walk as retained_names;
use super::private_input::linux_compat_ephemeral_private_file_open_v1;
use super::read_only_description::File as PublicFile;
use crate::arch::aarch64::usermode::TrapFrame;
use crate::cap::{credential_custody, credentials};
use crate::memory::{bounded_user_text::read_user_cstr, io_copy};
use crate::proc::resident_descriptors::{self as descriptions, FdEntry};
use crate::proc::resident_task::{TASKS, with_fds, with_state_mut};
use abi::boot_view::{self as wire, O_CLOEXEC, O_CREAT, O_DIRECTORY, O_NOFOLLOW};
use abi::linux_operation::{self, Name, Public};
use alloc::{
    string::{String, ToString},
    vec::Vec,
};

const AT_FDCWD: i64 = -100;
const O_RDONLY: u32 = 0;

pub(crate) fn get_node(path: &str) -> Option<FsNode> {
    super::boot_names::get_node_with_fs(&FS.lock(), path)
}

fn resolve_path_base_from_str(pid: u32, dirfd: i64, path: &str) -> Result<String, isize> {
    if path.is_empty() {
        return Err(-abi::errno::EINVAL);
    }
    if path.starts_with('/') {
        return Ok("/".to_string());
    }
    if dirfd == AT_FDCWD {
        return Ok(with_state_mut(pid, |st| st.cwd()));
    }
    // Stage 5c: a directory of the boot filesystem a process with unchanged
    // credentials opened; never a libOS's own listing, and never for a
    // process with restricted credentials (its names are the public root's).
    if !credential_custody::changed(pid) {
        let dirfd_i32 = dirfd as i32;
        return with_fds(pid, |fds| {
            fds.held_directory(dirfd_i32)
                .filter(|file| !file.content)
                .map(|file| file.path.clone())
                .ok_or(-abi::errno::ENOTDIR)
        });
    }
    Err(-abi::errno::ENOTDIR)
}

fn resolve(base: &str, raw: &str, follow_final: bool) -> Result<(String, FsNode), isize> {
    retained_names::resolve_public(&FS.lock().nodes, base, raw, follow_final)
}

pub(crate) fn pinned_executable(
    path: &str,
) -> Result<(u32, &'static [u8], [u8; 32], String, u32), isize> {
    if !path.starts_with('/')
        || path.trim() != path
        || path
            .split('/')
            .skip(1)
            .any(|p| matches!(p, "" | "." | ".."))
    {
        return Err(-abi::errno::EINVAL);
    }
    let (resolved, node) = resolve("/", path, true)?;
    let file = node.public_executable(&resolved)?;
    Ok((
        node.mode,
        file.bytes,
        *file.content_digest,
        resolved,
        file.slot + 1,
    ))
}

fn lookup(pid: u32, dirfd: i32, raw: &str, follow: bool) -> Result<(String, FsNode), isize> {
    if !raw.starts_with('/') && i64::from(dirfd) != AT_FDCWD {
        if let Some(directory) = held_directory(pid, dirfd) {
            let fs = FS.lock();
            if !fs
                .nodes
                .retains_archive_node(&directory.path, &directory.node)
            {
                return Err(-abi::errno::ESTALE);
            }
            return retained_names::resolve_public(&fs.nodes, &directory.path, raw, follow);
        }
    }
    let base = resolve_path_base_from_str(pid, i64::from(dirfd), raw)?;
    resolve(&base, raw, follow)
}

fn held_directory(pid: u32, fd: i32) -> Option<PublicFile> {
    with_fds(pid, |fds| fds.held_directory(fd).cloned())
}

fn stat(nr: usize, dest: u64, path: &str, node: &FsNode) -> Result<isize, isize> {
    let value = attributes(node).stat_bytes(wire::path_inode(path.as_bytes()));
    io_copy::write_current(nr, dest, &value)?;
    Ok(0)
}

fn pinned(pid: u32, fd: i32) -> Result<PublicFile, isize> {
    with_fds(pid, |fds| {
        let entry = fds.get(fd).ok_or(-abi::errno::EBADF)?;
        if entry.name_only() {
            return Err(-abi::errno::EBADF);
        }
        descriptions::pinned_file(&entry.kind)
            .cloned()
            .ok_or(-abi::errno::EACCES)
    })
}

fn stat_fd(pid: u32, nr: usize, fd: i32, dest: u64) -> Result<isize, isize> {
    let file = with_fds(pid, |fds| fds.pinned_description(fd).cloned())?;
    stat(nr, dest, &file.path, &file.node)
}

fn readlink(node: &FsNode, dest: u64, count: usize) -> Result<isize, isize> {
    if node.kind != FsNodeKind::Symlink {
        return Err(-abi::errno::EINVAL);
    }
    let bytes = node.data.as_slice();
    let take = count.min(bytes.len());
    io_copy::write_current(78, dest, &bytes[..take])?;
    Ok(take as isize)
}

/// The admission is selected by the caller's kernel-owned credentials.
/// Never recover initial access from flags or a libOS-supplied name.
pub(crate) enum Access {
    Public,
    Initial(credentials::Credentials),
}

pub(crate) fn install(
    pid: u32,
    path: String,
    node: FsNode,
    flags: u32,
    access: Access,
) -> Result<isize, isize> {
    let put = |entry| with_fds(pid, |fds| fds.alloc(entry));
    match access {
        Access::Public => descriptions::install_readonly(put, path, node, flags),
        Access::Initial(creds) => descriptions::install_node(
            put,
            path,
            node,
            flags,
            creds.uid.effective,
            creds.gid.effective,
        ),
    }
}

/// A read-only descriptor over bytes the caller's libOS supplied (stage
/// 5d-1): a file of `node`'s bytes, or a directory listing `entries`. The
/// label and the bytes are the caller's own and stay uninterpreted.
pub(crate) fn install_content(
    pid: u32,
    label: String,
    node: FsNode,
    entries: Option<Vec<(String, FsNodeKind)>>,
    flags: u32,
) -> Result<isize, isize> {
    descriptions::install_content(
        |entry| with_fds(pid, |fds| fds.alloc(entry)),
        label,
        node,
        entries,
        O_RDONLY | flags,
    )
}

pub(crate) fn own_image_file_source(pid: u32, fd: i32) -> Result<&'static [u8], isize> {
    let states = TASKS.lock();
    let table = &states.get(&pid).ok_or(-abi::errno::EBADF)?.fds;
    descriptions::own_image_file_source(table, fd)
}

fn reopen_readonly_memfd(pid: u32, raw: &str, flags: u32) -> Option<Result<isize, isize>> {
    let (fd, mark) = linux_operation::memory_link(raw, flags)?;
    Some(with_state_mut(pid, |st| {
        st.fds.lock().reopen_memory(fd, st.creds, mark)
    }))
}

/// Chosen by the caller's admitted route, never a bit in a user argument.
pub(crate) enum NameRoot {
    Initial,
    Public,
}

pub(crate) fn raw_name_call(
    pid: u32,
    nr: usize,
    tf: &TrapFrame,
    root: NameRoot,
    request: Name,
) -> Result<isize, isize> {
    let public = matches!(root, NameRoot::Public);
    if public && !request.valid_public() {
        return Err(-abi::errno::EINVAL);
    }
    let fd = tf.x(0) as i32;
    let mut raw = read_user_cstr(tf.x(1), 4096)?;
    if let Name::Stat { out, flags } = request
        && raw.is_empty()
        && flags & wire::AT_EMPTY_PATH != 0
    {
        if public {
            return stat_fd(pid, nr, fd, out);
        }
        if i64::from(fd) == AT_FDCWD {
            raw.push('.');
        }
    }
    if let Name::Open { flags } = request {
        let flags = flags as u32;
        if let Some(result) = reopen_readonly_memfd(pid, &raw, flags) {
            return result;
        }
        if public && flags & !wire::OPEN_FLAGS_V1 != 0 {
            return Err(-abi::errno::EACCES);
        }
    }
    let follow = request.follow();
    let (path, node) = if public {
        lookup(pid, fd, &raw, follow)?
    } else {
        let base = resolve_path_base_from_str(pid, i64::from(fd), &raw)?;
        let (path, node, private) =
            super::boot_names::initial_lookup(&FS.lock(), &base, &raw, follow)?;
        if private {
            let (generation, consumer_tgid, len) =
                linux_compat_ephemeral_private_file_open_v1(pid, &path).map_err(|errno| -errno)?;
            return match request {
                Name::Open { flags } => {
                    let flags = flags as u32;
                    if flags & !(O_CLOEXEC | O_NOFOLLOW) != O_RDONLY {
                        return Err(-abi::errno::EPERM);
                    }
                    let input = FdEntry::private_input(path, generation, consumer_tgid, len, flags);
                    Ok(with_fds(pid, |fds| fds.alloc(input)) as isize)
                }
                Name::Access { mode, .. } if mode & !4 != 0 => Err(-abi::errno::EACCES),
                Name::Access { .. } => Ok(0),
                Name::Link { .. } => Err(-abi::errno::EINVAL),
                Name::Stat { out, .. } => {
                    let value = abi::linux_stat::Stat::new(0o100600, 1, len as i64, 1);
                    io_copy::write_current(nr, out, &value.to_le_bytes())
                        .map_err(|_| -abi::errno::EFAULT)?;
                    Ok(0)
                }
            };
        }
        let Some(node) = node else {
            if let Name::Open { flags } = request
                && flags as u32 & (O_CREAT | O_DIRECTORY) == O_CREAT
            {
                return Err(-abi::errno::EROFS);
            }
            return Err(-abi::errno::ENOENT);
        };
        (path, node)
    };
    let attributes = attributes(&node);
    match request {
        Name::Access { mode, .. } if public && !attributes.access_allows(mode) => {
            Err(-abi::errno::EACCES)
        }
        Name::Access { .. } => Ok(0),
        Name::Link { size, .. } if public && size as i32 <= 0 => Err(-abi::errno::EINVAL),
        Name::Link { out, size } => {
            let count = if public {
                size as i32 as usize
            } else {
                size as usize
            };
            readlink(&node, out, count)
        }
        Name::Open { flags } => {
            let flags = flags as u32;
            let refusal = if public {
                attributes.open_refusal(flags)
            } else {
                attributes.open_refusal_initial(flags)
            };
            if let Some(errno) = refusal {
                return Err(-(errno as isize));
            }
            let access = if public {
                Access::Public
            } else {
                Access::Initial(credential_custody::ids(pid))
            };
            install(pid, path, node, flags, access)
        }
        Name::Stat { out, .. } => stat(nr, out, &path, &node),
    }
}

pub(crate) fn effect(pid: u32, nr: usize, tf: &TrapFrame) -> Result<isize, isize> {
    let fd = tf.x(0) as i32;
    match Public::decode(nr, tf.x(1), tf.x(2), tf.x(3))? {
        Public::Name(request) => raw_name_call(pid, nr, tf, NameRoot::Public, request),
        Public::Truncate(length) => {
            crate::proc::descriptor_io::truncate_owned_memfd(pid, fd, length)
        }
        Public::Seek { offset, whence } => {
            let file = pinned(pid, fd)?;
            use abi::linux_descriptor::Seek;
            match Seek::decode(offset, whence).ok_or(-abi::errno::EINVAL)? {
                Seek::Set(position) => Ok(file.position.seek(position) as isize),
                Seek::Current(delta) => file.position.shift(delta),
            }
        }
        Public::Read(read) => pinned(pid, fd)?.read(read.address, read.count, read.offset),
        Public::Stat(out) => stat_fd(pid, nr, fd, out),
    }
}
