//! Copy through exact held descriptors. No table or registry lock spans user I/O.
use super::resident_descriptors::{FdEntry, FdKind, FdTable, pinned_file};
use crate::storage::private_input::linux_compat_ephemeral_private_file_read_v1;
use abi::linux_descriptor::{fd_read_policy, readable, writable};
use alloc::sync::Arc;

pub(crate) trait Tables {
    fn with_fds<R>(pid: u32, operation: impl FnOnce(&mut FdTable) -> R) -> R;
}

fn same_io_owner(current: &FdEntry, captured: &FdEntry) -> bool {
    current.resource_id == captured.resource_id
        && match (&current.kind, &captured.kind) {
            (FdKind::Shm { obj: left }, FdKind::Shm { obj: right }) => Arc::ptr_eq(left, right),
            (
                FdKind::EphemeralPrivateFile {
                    path,
                    generation,
                    consumer_tgid,
                    ..
                },
                FdKind::EphemeralPrivateFile {
                    path: captured_path,
                    generation: captured_generation,
                    consumer_tgid: captured_consumer,
                    ..
                },
            ) => {
                (path, generation, consumer_tgid)
                    == (captured_path, captured_generation, captured_consumer)
            }
            _ => false,
        }
}

/// A successful copy changes only the exact descriptor that supplied the
/// source and its cursor. A close or reuse during the copy wins.
fn commit_offset<T: Tables>(pid: u32, fd: i32, captured: &FdEntry, advanced: usize) {
    if advanced == 0 {
        return;
    }
    T::with_fds(pid, |fds| {
        if let Some(entry) = fds
            .get_mut(fd)
            .filter(|entry| same_io_owner(entry, captured))
        {
            entry.offset = captured.offset.saturating_add(advanced);
            fds.mark_changed();
        }
    });
}

fn read_fd_entry_kind(kind: &FdKind) -> fd_read_policy::ReadFdKind {
    use fd_read_policy::ReadFdKind as K;
    match kind {
        FdKind::FidoRaw { .. } => K::File,

        FdKind::PublicDirectory { .. } => K::Dir,

        FdKind::PublicFile { .. } => K::File,

        FdKind::UserMapping { .. } => K::File,
        FdKind::Workspace { .. } | FdKind::WorkspaceSync { .. } => K::Workspace,
        FdKind::EphemeralPrivateFile { .. } => K::EphemeralPrivateFile,
        FdKind::Shm { .. } => K::Shm,
        // A bell end has no bytes: read is EINVAL, as an epoll set's.
        FdKind::Bell { .. } => K::Bell,
        // A channel end's bytes are the libOS's, on any number (stage U-1).
        FdKind::Channel { .. } => K::Channel,
        FdKind::PidFd { .. } => K::PidFd,
    }
}

/// Capture the held object once for either direction. Positioned transfers
/// leave the cursor alone. A pinned file owns its own shared cursor.
pub(crate) fn transfer_captured<T: Tables>(
    pid: u32,
    fd: i32,
    buf: u64,
    count: usize,
    offset: Option<usize>,
    writing: bool,
) -> Result<isize, isize> {
    use crate::memory::shared_object_io;
    let entry = T::with_fds(pid, |fds| fds.get(fd).cloned()).ok_or(-abi::errno::EBADF)?;
    let permitted = if writing {
        writable(entry.flags)
    } else {
        readable(entry.flags)
    };
    if !permitted {
        return Err(-abi::errno::EBADF);
    }
    if !writing {
        if offset.is_none()
            && let fd_read_policy::ReadFdRoute::Error(error) =
                fd_read_policy::read_fd_route(Some(read_fd_entry_kind(&entry.kind)), true)
        {
            return Err(error);
        }
        if let Some(file) = pinned_file(&entry.kind) {
            return file.read(buf, count, offset);
        }
    }
    let start = offset.unwrap_or(entry.offset);
    let copied = match &entry.kind {
        FdKind::Shm { obj } if writing => shared_object_io::write(obj, 64, start, buf, count)?,
        FdKind::Shm { obj } => shared_object_io::read(obj, 63, start, buf, count)?,
        FdKind::EphemeralPrivateFile { .. } if writing => return Err(-abi::errno::EPERM),
        FdKind::EphemeralPrivateFile {
            path,
            generation,
            consumer_tgid,
            ..
        } => linux_compat_ephemeral_private_file_read_v1(
            pid,
            path,
            *generation,
            *consumer_tgid,
            start,
            buf,
            count,
        )
        .map_err(|errno| -errno)?,
        _ if offset.is_some() => return Err(-abi::errno::EINVAL),
        _ if !writing => return Err(-abi::errno::EBADF),
        FdKind::UserMapping { .. } => return Err(-abi::errno::EACCES),
        FdKind::Workspace { .. } => return Err(-abi::errno::ESTALE),
        FdKind::WorkspaceSync { .. } => return Err(-abi::errno::EBADF),
        FdKind::PublicFile { .. } | FdKind::PublicDirectory { .. } | FdKind::FidoRaw { .. } => {
            return Err(-abi::errno::EBADF);
        }
        FdKind::Bell { .. } | FdKind::Channel { .. } | FdKind::PidFd { .. } => {
            return Err(-abi::errno::EINVAL);
        }
    };
    if offset.is_none() {
        commit_offset::<T>(pid, fd, &entry, copied);
    }
    Ok(copied as isize)
}

/// Resize only the held writable object. A concurrent table replacement
/// cannot move another entry's cursor after a successful size change.
pub(crate) fn resize<T: Tables>(
    pid: u32,
    fd: i32,
    length: usize,
    clamp_cursor: bool,
) -> Result<isize, isize> {
    use abi::errno::EBADF;
    let captured = T::with_fds(pid, |fds| fds.get(fd).cloned()).ok_or(-EBADF)?;
    resize_captured::<T>(pid, fd, length, clamp_cursor, captured)
}

fn resize_captured<T: Tables>(
    pid: u32,
    fd: i32,
    length: usize,
    clamp_cursor: bool,
    captured: FdEntry,
) -> Result<isize, isize> {
    use abi::errno::{EBADF, EINVAL, EPERM};
    match &captured.kind {
        FdKind::Shm { obj } => {
            if !writable(captured.flags) {
                return Err(-EBADF);
            }
            obj.lock().ensure_len(length)?;
            if clamp_cursor && captured.offset > length {
                T::with_fds(pid, |fds| {
                    if let Some(entry) = fds
                        .get_mut(fd)
                        .filter(|entry| same_io_owner(entry, &captured))
                    {
                        entry.offset = length;
                        fds.mark_changed();
                    }
                });
            }
            Ok(0)
        }
        FdKind::EphemeralPrivateFile { .. } => Err(-EPERM),
        _ => Err(-EINVAL),
    }
}

use super::resident_descriptors::{self, pipe_signal_waiter};
use super::resident_task::{ResidentFiles, with_fds, with_state_mut};

/// Restricted and jailed subjects can resize only their own writable
/// anonymous object. Their public route never adjusts an entry cursor.
pub(crate) fn truncate_owned_memfd(pid: u32, fd: i32, raw_size: u64) -> Result<isize, isize> {
    let size = usize::try_from(raw_size as i64).map_err(|_| -abi::errno::EINVAL)?;
    let captured = with_state_mut(pid, |st| {
        let fds = st.fds.lock();
        let entry = fds.get(fd).ok_or(-abi::errno::EBADF)?;
        match &entry.kind {
            FdKind::Shm { obj }
                if writable(entry.flags) && obj.lock().accessible_memfd(st.creds) =>
            {
                Ok(entry.clone())
            }
            FdKind::Shm { .. } => Err(-abi::errno::EBADF),
            _ => Err(-abi::errno::EACCES),
        }
    })?;
    resize_captured::<ResidentFiles>(pid, fd, size, false, captured)
}

fn seek_form(pid: u32, fd: i32, offset: u64, whence: u64) -> Result<isize, isize> {
    let position =
        abi::linux_descriptor::seek_position(offset, whence).ok_or(-abi::errno::EINVAL)?;
    with_fds(pid, |fds| fds.seek(fd, position))
}

/// Replacing an occupied slot and closing a slot have one retirement
/// protocol. Never finish the detached owner under either registry lock.
fn detach(pid: u32, fd: i32, replacement: Option<(i32, bool)>) -> Result<isize, isize> {
    let detached = with_state_mut(pid, |st| match replacement {
        Some((number, mark)) => {
            resident_descriptors::replace_with_copy(&st.fds, st.leader(pid), fd, number, mark)
        }
        None => resident_descriptors::close_if(&st.fds, st.leader(pid), fd, |_| true)
            .map(Some)
            .ok_or(-abi::errno::EBADF),
    })?;
    if let Some(detached) = detached {
        detached.finish();
    }
    Ok(replacement.map_or(0, |(number, _)| number as isize))
}

/// The table receives one decoded operation. Callers cannot supply the
/// subject, table, generation or rights of the backing object.
pub(crate) fn apply(
    pid: u32,
    fd: i32,
    operation: abi::linux_operation::Descriptor,
) -> Result<isize, isize> {
    use super::descriptor_table::TableEntry;
    use crate::cap::credential_custody;
    use abi::linux_descriptor as form;
    use abi::linux_operation::Descriptor as D;
    match operation {
        D::Copy { floor, mark } => with_fds(pid, |fds| fds.copy_form(fd, floor, mark)),
        D::Replace { number, mark } => detach(pid, fd, Some((number, mark))),
        D::Close => detach(pid, fd, None),
        D::CloseRange(range) => {
            if let Some((first, last, mark)) = range {
                let batch = with_state_mut(pid, |st| {
                    resident_descriptors::close_range(&st.fds, st.leader(pid), first, last, mark)
                })?;
                batch.finish(pipe_signal_waiter);
            }
            Ok(0)
        }
        D::Seals(add) => with_state_mut(pid, |st| st.fds.lock().memory_seals(fd, st.creds, add)),
        D::GetMark => with_fds(pid, |fds| {
            fds.edit_flags(fd, |entry| isize::from(entry.marked()))
        }),
        D::GetWord => with_fds(pid, |fds| {
            fds.edit_flags(fd, |entry| (entry.flags & !form::MARK) as isize)
        }),
        D::SetMark(mark) => with_fds(pid, |fds| {
            fds.edit_flags(fd, |entry| {
                entry.set_marked(mark);
                0
            })
        }),
        D::SetWord(bits) => with_fds(pid, |fds| {
            fds.edit_flags(fd, |entry| {
                entry.flags = form::set_word(entry.flags, bits);
                0
            })
        }),
        D::Resize { length, clamp } => resize::<ResidentFiles>(pid, fd, length, clamp),
        D::Seek { offset, whence } => seek_form(pid, fd, offset, whence),
        D::Transfer(io) => {
            transfer_captured::<ResidentFiles>(pid, fd, io.address, io.count, io.offset, io.writing)
        }
        D::CreateMemory { name, flags } => {
            let name = crate::memory::bounded_user_text::read_user_cstr(name, 256)?;
            let (seals, word) = abi::linux_operation::memory_flags(flags)?;
            let owner = credential_custody::changed(pid).then(|| credential_custody::ids(pid));
            let entry = FdEntry::memory_file(name, seals, owner, word);
            Ok(with_fds(pid, |fds| fds.alloc(entry)) as isize)
        }
        D::HoldProcess(target) => {
            let entry = FdEntry::process_reference(target)?;
            Ok(with_fds(pid, |fds| fds.alloc(entry)) as isize)
        }
    }
}
