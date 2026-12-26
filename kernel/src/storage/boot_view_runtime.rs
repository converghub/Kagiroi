//! Lend a sealed boot index only to its admitted address space and retain
//! each opened archive member under the exact published generation.
use super::boot_namespace::{BOOT_VIEW_COUNTS_V1, FS, Published, initialized, published};
use super::service_file::MappedDescription;
use super::{boot_open, workspace_runtime};
use crate::cap::credential_custody;
use crate::memory::io_copy;
use crate::proc::resident_task::{TASKS, with_fds};
use crate::proc::task_resources::Registry;
use crate::proc::{call_filter_active, directory_context};
use crate::proc::{compat_connection_active::WindowMap, compat_service_binding as endpoint};
use abi::boot_view as wire;
use alloc::string::ToString;
use alloc::sync::Arc;
use core::sync::atomic::Ordering;

type Maps = WindowMap<MappedDescription>;
const NR: usize = abi::syscall::SYS_EXO_BOOT_VIEW_V1;

impl<R, G> Registry<R, G> {
    /// Observe all sharers once under the same guard as the route epoch.
    pub(crate) fn catalog_route(&self, pid: u32, view: &wire::View) -> Result<(u32, u32), isize> {
        let states = self.lock();
        let caller = states.get(&pid).ok_or(-abi::errno::ESRCH)?;
        let mut flags =
            wire::MAP_FLAG_NO_WORKSPACE_SCOPE_V1 | wire::MAP_FLAG_INITIAL_CREDENTIALS_V1;
        for (&id, state) in states.iter() {
            if !Arc::ptr_eq(&caller.shm_maps, &state.shm_maps) {
                continue;
            }
            if state.scope().is_some() {
                flags &= !wire::MAP_FLAG_NO_WORKSPACE_SCOPE_V1;
            }
            if crate::cap::credential_custody::changed(id) {
                flags &= !wire::MAP_FLAG_INITIAL_CREDENTIALS_V1;
            }
            if flags == 0 {
                break;
            }
        }
        Ok((view.epoch(), flags))
    }
}

/// Never create a task row on an index lookup, including revocation.
fn index_maps(pid: u32) -> Option<Maps> {
    TASKS.lock().get(&pid).map(|state| state.shm_maps.clone())
}

fn admitted(pid: u32) -> Result<(), isize> {
    if call_filter_active::installed(pid) || directory_context::jailed(pid) {
        return Err(-abi::errno::EPERM);
    }
    let scope = {
        let states = TASKS.lock();
        let state = states.get(&pid).ok_or(-abi::errno::ESRCH)?;
        let shared_root = state.fs.lock().cross_group;
        if shared_root || call_filter_active::group_filtered(states.values(), state) {
            return Err(-abi::errno::EPERM);
        }
        state.scope()
    };
    if scope.is_some_and(|scope| workspace_runtime::stale(pid, scope)) {
        return Err(-abi::errno::ESTALE);
    }
    Ok(())
}

const MAPS: usize = 0;
const MAP_REFUSALS: usize = 1;
const OPENS: usize = 2;
const OPEN_REFUSALS: usize = 3;
const OPEN_STALE: usize = 4;
const OPEN_ERRORS: usize = 5;
const REVOKED: usize = 6;

fn count(slot: usize) {
    BOOT_VIEW_COUNTS_V1[slot].fetch_add(1, Ordering::Relaxed);
}

/// The index's range in the address space of `pid`, when mapped there.
fn window(pid: u32, p: &Published) -> Option<(u64, usize)> {
    p.pages.window(&index_maps(pid)?)
}

fn map_window(pid: u32, p: &Published) -> Result<u64, isize> {
    let origin =
        crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(pid)
            .ok_or(-abi::errno::ESTALE)?;
    let maps = index_maps(pid).ok_or(-abi::errno::ESRCH)?;
    p.pages.map(origin, &maps)
}

/// Remove the index from the address space of `pid` after a restriction.
pub(crate) fn revoke_address_space(pid: u32) {
    if let Some(p) = published()
        && let Some(maps) = index_maps(pid)
    {
        let withdrawn = p.pages.withdraw(pid, &maps);
        BOOT_VIEW_COUNTS_V1[REVOKED].fetch_add(withdrawn, Ordering::Relaxed);
    }
}

fn map(pid: u32, out: u64, size: u64) -> Result<isize, isize> {
    if size != wire::MAP_INFO_BYTES_V1 as u64 {
        return Err(-abi::errno::EINVAL);
    }
    admitted(pid)?;
    let p = published().ok_or(-abi::errno::ENOSYS)?;
    let (epoch, flags) = TASKS.catalog_route(pid, p.pages.view())?;
    let address = map_window(pid, p)?;
    // A filter or root change racing this map either removed the window
    // after it was mapped or is seen here.
    if let Err(errno) = admitted(pid) {
        revoke_address_space(pid);
        return Err(errno);
    }
    let info = wire::MapInfoV1 {
        address,
        length: p.pages.rounded_bytes() as u64,
        epoch,
        entries: p.pages.view().entries(),
        flags,
    };
    io_copy::write_current(NR, out, &info.to_bytes())?;
    Ok(0)
}

/// Catalog-derived operations require an admitted mapping in this
/// caller's address space. A public export grants no such mapping.
fn admitted_view(pid: u32) -> Result<&'static Published, isize> {
    admitted(pid)?;
    let p = published().ok_or(-abi::errno::ENOSYS)?;
    if window(pid, p).is_none() {
        return Err(-abi::errno::EPERM);
    }
    Ok(p)
}

fn open_node(pid: u32, index: u64, flags: u64) -> Result<isize, isize> {
    let flags = u32::try_from(flags).map_err(|_| -abi::errno::EINVAL)?;
    // Stage 5c-3: the caller's credentials as of this open. The initial
    // ones open every node of the boot filesystem read-only; changed ones
    // only what the public root shows others.
    let creds = credential_custody::ids(pid);
    let initial = creds == Default::default();
    let allowed = if initial {
        wire::OPEN_FLAGS_INITIAL_V1
    } else {
        wire::OPEN_FLAGS_V1
    };
    if flags & !allowed != 0 {
        return Err(-abi::errno::EINVAL);
    }
    let p = admitted_view(pid)?;
    let index = u32::try_from(index).map_err(|_| -abi::errno::EINVAL)?;
    let (path, node) = p.open(&FS.lock().nodes, index, flags, !initial)?;
    let access = if initial {
        boot_open::Access::Initial(creds)
    } else {
        boot_open::Access::Public
    };
    boot_open::install(pid, path.to_string(), node, flags, access)
}

/// Copy the bytes the libOS already prepared. The Kernel validates both
/// ranges in this address space without interpreting the reply.
fn copy_reply(pid: u32, source: u64, destination: u64, len: u64) -> Result<isize, isize> {
    if !(1..=wire::MAX_REPLY_BYTES_V1 as u64).contains(&len) {
        return Err(-abi::errno::EINVAL);
    }
    admitted_view(pid)?;
    crate::memory::io_copy::copy_local::<{ wire::MAX_REPLY_BYTES_V1 }>(
        NR,
        source,
        destination,
        len,
    )?;
    Ok(0)
}

/// Read attributes from the caller's own retained boot descriptor.
fn held_node(pid: u32, fd: i32, name: u64, out: u64) -> Result<isize, isize> {
    admitted_view(pid)?;
    let mut first = [0u8; 1];
    io_copy::read_current(NR, name, &mut first)?;
    if first[0] != 0 {
        return Err(-abi::errno::EAGAIN);
    }
    // An installed description may carry a large inline payload. Only the
    // immutable attributes and inode leave the table, before the user copy.
    let held = with_fds(pid, |fds| {
        fds.pinned_description(fd).map(|file| wire::HeldNodeV1 {
            attributes: super::boot_index_view::attributes(&file.node),
            inode: wire::path_inode(file.path.as_bytes()),
        })
    })
    .map_err(|_| -abi::errno::EAGAIN)?;
    io_copy::write_current(NR, out, &held.to_bytes())?;
    Ok(0)
}

/// The libOS interprets the relative name. Only its own admitted window
/// and a live retained archive directory provide an eligible base here.
fn directory_base(pid: u32, fd: u64, out: u64, room: u64, epoch: u64) -> Result<isize, isize> {
    let fd = i32::try_from(fd).map_err(|_| -abi::errno::EBADF)?;
    if !(1..=wire::PATH_MAX_V1 as u64).contains(&room) {
        return Err(-abi::errno::EINVAL);
    }
    let p = admitted_view(pid)?;
    let view = p.pages.view();
    let (now, flags) = TASKS.catalog_route(pid, view)?;
    if epoch != u64::from(now) || flags != wire::MAP_FLAG_NO_WORKSPACE_SCOPE_V1 {
        return Err(-abi::errno::ESTALE);
    }
    let directory =
        with_fds(pid, |fds| fds.held_directory(fd).cloned()).ok_or(-abi::errno::ENOTDIR)?;
    if directory.content
        || !FS
            .lock()
            .nodes
            .retains_archive_node(&directory.path, &directory.node)
    {
        return Err(-abi::errno::ESTALE);
    }
    let base = directory.path;
    if base.len() > room as usize {
        return Err(-abi::errno::ERANGE);
    }
    admitted(pid)?;
    if view.epoch() != now || window(pid, p).is_none() {
        return Err(-abi::errno::ESTALE);
    }
    io_copy::write_current(NR, out, base.as_bytes())?;
    Ok(base.len() as isize)
}

fn archive_input(pid: u32, source: u64, offset: u64, count: u64) -> Result<isize, isize> {
    admitted(pid)?;
    if !initialized() {
        return Err(-abi::errno::ENOSYS);
    }
    let (origin, bytes) = {
        let (_binding, server, _) = endpoint::lock()?;
        if pid != server {
            return Err(-abi::errno::EPERM);
        }
        crate::boot_archive_backing::select_member(pid, source)?
    };
    crate::boot_archive_backing::map_member(origin, bytes, offset, count)
}

/// A fixed read-only export never grants access to the catalog or a mapping.
fn open_export(pid: u32, args: &[u64; 6]) -> Result<isize, isize> {
    if pid != crate::storage::DISPLAYOS_PID {
        return Err(-abi::errno::EPERM);
    }
    let (member, digest) = wire::export_identity_v1(args).ok_or(-abi::errno::EINVAL)?;
    let (path, node) = super::name_walk::exported_member(&FS.lock().nodes, member, &digest)?;
    crate::proc::resident_descriptors::install_readonly(
        |entry| with_fds(pid, |fds| fds.alloc(entry)),
        path,
        node,
        abi::linux_descriptor::MARK,
    )
}

/// `SYS_EXO_BOOT_VIEW_V1` of the calling thread `pid`.
pub(crate) fn syscall(pid: Option<u32>, a: [u64; 6]) -> isize {
    if a[0] == wire::OP_OPEN_EXPORT_V1 {
        return open_export(pid.unwrap_or(0), &a).unwrap_or_else(|errno| errno);
    }
    let Some(pid) = pid.filter(|pid| *pid != 0 && !crate::proc::is_reserved_pid(*pid)) else {
        return -abi::errno::EPERM;
    };
    match a[0] {
        wire::OP_MAP_V1 if a[3] | a[4] | a[5] == 0 => {
            let result = map(pid, a[1], a[2]);
            count(if result.is_ok() { MAPS } else { MAP_REFUSALS });
            result.unwrap_or_else(|errno| errno)
        }
        wire::OP_OPEN_NODE_V1 if a[3] | a[4] | a[5] == 0 => {
            let result = open_node(pid, a[1], a[2]);
            count(match result {
                Ok(_) => OPENS,
                Err(e) if e == -abi::errno::EPERM => OPEN_REFUSALS,
                Err(e) if e == -abi::errno::ESTALE => OPEN_STALE,
                Err(_) => OPEN_ERRORS,
            });
            result.unwrap_or_else(|errno| errno)
        }
        wire::OP_COPY_REPLY_V1 if a[4] | a[5] == 0 => {
            copy_reply(pid, a[1], a[2], a[3]).unwrap_or_else(|errno| errno)
        }
        wire::OP_HELD_NODE_V1 if a[4] | a[5] == 0 => {
            held_node(pid, a[1] as i32, a[2], a[3]).unwrap_or_else(|errno| errno)
        }
        wire::OP_DIRECTORY_BASE_V1 if a[5] == 0 => {
            directory_base(pid, a[1], a[2], a[3], a[4]).unwrap_or_else(|errno| errno)
        }
        wire::OP_ARCHIVE_MAP_MEMBER_V3 if a[4] | a[5] == 0 => {
            archive_input(pid, a[1], a[2], a[3]).unwrap_or_else(|errno| errno)
        }
        _ => -abi::errno::EINVAL,
    }
}
