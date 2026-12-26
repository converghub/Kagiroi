//! Publish and enforce changed credential authority by full PID. The ABI
//! describes request shapes. Only held objects and the active task record
//! decide whether a shape can actually reach a resource.
use super::credentials::Credentials;
use crate::arch::aarch64::{fido_device, usermode::TrapFrame};
use crate::memory::{bounded_user_text::read_user_cstr, io_copy};
use crate::proc::resident_descriptors::{self, FdKind};
use crate::proc::resident_task::{TASKS, with_fds, with_state_mut};
use crate::proc::{descriptor_io, pid_domain_active};
use crate::storage::{boot_open, boot_view_runtime, workspace_runtime};
use abi::errno::{EACCES, EINVAL, ENOENT, ENOSYS, EPERM, ESTALE};
use abi::linux_entry::{self as wire, ConfinedCall, DescriptorForm, DirectoryAction, RootHandle};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

static CHANGED_TASKS: [AtomicU32; abi::proc::PID_SLOT_COUNT_V1] =
    [const { AtomicU32::new(0) }; abi::proc::PID_SLOT_COUNT_V1];
static HAS_CHANGED_TASK: AtomicBool = AtomicBool::new(false);

pub(crate) fn changed(pid: u32) -> bool {
    pid != 0 && CHANGED_TASKS[abi::proc::pid_slot_v1(pid)].load(Ordering::Acquire) == pid
}

pub(crate) fn publish(pid: u32, creds: Credentials) {
    let slot = &CHANGED_TASKS[abi::proc::pid_slot_v1(pid)];
    if creds == Credentials::default() {
        let _ = slot.compare_exchange(pid, 0, Ordering::AcqRel, Ordering::Acquire);
    } else {
        slot.store(pid, Ordering::Release);
        HAS_CHANGED_TASK.store(true, Ordering::Release);
    }
}

pub(crate) fn deny_unscoped_native(pid: Option<u32>) -> bool {
    match pid {
        Some(pid) => changed(pid),
        None => HAS_CHANGED_TASK.load(Ordering::Acquire),
    }
}

/// A current workspace is mandatory on the initial credential path.
/// Changed identities use their own restricted subject and directory.
pub(crate) fn check_live_scope(pid: u32) -> Result<(), isize> {
    if !changed(pid) && workspace_runtime::scope_is_stale(pid) {
        Err(-ESTALE)
    } else {
        Ok(())
    }
}

pub(crate) fn ids(pid: u32) -> Credentials {
    TASKS.subject_credentials(pid, false)
}

pub(crate) fn visible_ids(pid: u32) -> Credentials {
    TASKS.subject_credentials(pid, true)
}

// Readiness exposes only resources already available to the confined caller.
// Capture the actual entry under the file-table lock; never fall back to UART.
pub(crate) fn poll_target(pid: u32, fd: i32) -> Option<FdKind> {
    let (kind, creds) = with_state_mut(pid, |st| {
        Some((st.fds.lock().get(fd)?.kind.clone(), st.creds))
    })?;
    let allowed = match &kind {
        FdKind::FidoRaw { handle } => fido_device::owned(pid, handle),
        FdKind::Channel { .. } | FdKind::Bell { .. } | FdKind::PublicFile { .. } => true,
        FdKind::Shm { obj } => obj.lock().accessible_memfd(creds),
        _ => false,
    };
    allowed.then_some(kind)
}

pub(crate) fn change(pid: u32, kind: u64, mask: u64, values: [u64; 3]) -> Result<isize, isize> {
    if kind > 1 {
        return Err(-EINVAL);
    }
    let user = kind == 0;
    let requested = abi::linux_credentials::decode_id_update(mask, values).ok_or(-EINVAL)?;
    check_live_scope(pid)?;
    TASKS.update_credentials(pid, user, requested)
}

pub(crate) enum Route {
    Initial,
    Local,
    PrivateMount,
    Completed(Completed),
}

/// Live rows in the second version of the diagnostic route table.
#[repr(usize)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Completed {
    Device = 0,
    Jail = 1,
    CreationMask = 2,
    Scoped = 3,
    Refused = 4,
    BoundIo = 5,
    PublicRoot = 6,
}

/// Only the exact path-only root and its retained descriptor are visible
/// through the device grant. Recheck the grant on the metadata operation.
fn fido_root(pid: u32, nr: usize, tf: &mut TrapFrame) -> bool {
    let Some(request) = wire::root_handle(nr, tf.x(0), tf.x(1), tf.x(2)) else {
        return false;
    };
    let result = match request {
        RootHandle::Open { name, flags }
            if read_user_cstr(name, abi::boot_view::PATH_MAX_V1).is_ok_and(|raw| raw == "/")
                && fido_device::fido_hid_granted(pid) =>
        {
            if !wire::path_root_flags(flags) {
                Err(-EINVAL)
            } else {
                let Some(root) = boot_open::get_node("/") else {
                    return false;
                };
                resident_descriptors::install_path_root(
                    |entry| with_fds(pid, |fds| fds.alloc(entry)),
                    root,
                    flags,
                )
            }
        }
        RootHandle::Inspect { fd, output }
            if with_fds(pid, |fds| fds.holds_path_root(fd))
                && fido_device::fido_hid_granted(pid) =>
        {
            boot_open::get_node("/").ok_or(-ENOENT).and_then(|node| {
                let root = abi::boot_view::Attributes {
                    uid: 0,
                    gid: 0,
                    ..crate::storage::boot_index_view::attributes(&node)
                };
                let bytes = root.stat_bytes(abi::boot_view::path_inode(b"/"));
                io_copy::write_current(nr, output, &bytes).map(|()| 0)
            })
        }
        _ => return false,
    };
    tf.set_x(0, result.unwrap_or_else(|errno| errno) as u64);
    true
}

pub(crate) fn route(pid: u32, nr: usize, tf: &mut TrapFrame) -> Route {
    if fido_device::route(pid, nr, tf) {
        return Route::Completed(Completed::Device);
    }
    if !changed(pid) {
        return Route::Initial;
    }
    let args = core::array::from_fn(|i| tf.x(i));
    let finish = |tf: &mut TrapFrame, kind, value: isize| {
        tf.set_x(0, value as u64);
        Route::Completed(kind)
    };
    // Only the channel owner moves its bytes. This refusal precedes the
    // changed-root check even when the transfer uses a vector.
    if matches!(
        wire::descriptor_form(nr),
        DescriptorForm::Read | DescriptorForm::Write
    ) && with_fds(pid, |fds| {
        fds.get(args[0] as i32)
            .and_then(resident_descriptors::channel_end)
            .is_some()
    }) {
        return finish(tf, Completed::BoundIo, -EINVAL);
    }
    if nr as u64 == wire::NR_CHROOT {
        let value = TASKS
            .narrow_directory(pid, boot_view_runtime::revoke_address_space)
            .map_or_else(|error| error, |()| 0);
        return finish(tf, Completed::Jail, value);
    }
    let call = match wire::directory_action(nr, TASKS.rooted_directory(pid), args) {
        DirectoryAction::ResizeHeld(fd, size) => {
            let value = descriptor_io::truncate_owned_memfd(pid, fd, size).unwrap_or_else(|e| e);
            return finish(tf, Completed::Jail, value);
        }
        DirectoryAction::Reject(error) => return finish(tf, Completed::Jail, error),
        DirectoryAction::CreationMask(mask) => {
            let old = with_state_mut(pid, |task| task.creation_mask.swap(mask, Ordering::Relaxed));
            return finish(tf, Completed::CreationMask, old as isize);
        }
        DirectoryAction::Check(call) => call,
    };
    if fido_root(pid, nr, tf)
        || wire::domain_call(nr, args[0], args[1], args[2])
            .is_some_and(|request| pid_domain_active::handle(pid, request, tf))
    {
        return Route::Completed(Completed::Scoped);
    }
    match call {
        ConfinedCall::Local => Route::Local,
        ConfinedCall::PrivateMount => Route::PrivateMount,
        ConfinedCall::Refused => finish(tf, Completed::Refused, -EPERM),
    }
}

/// The subject has passed the workspace check. Never emit a write on
/// an unbound stream or sync a workspace object on the public root.
pub(crate) fn unmounted(pid: u32, nr: usize, tf: &mut TrapFrame) -> Option<Completed> {
    let (kind, value) = match wire::descriptor_form(nr) {
        DescriptorForm::Sync
            if with_fds(pid, |fds| {
                matches!(
                    fds.get(tf.x(0) as i32).map(|e| &e.kind),
                    Some(FdKind::Workspace { .. } | FdKind::WorkspaceSync { .. })
                )
            }) =>
        {
            (Completed::Refused, -ENOSYS)
        }
        DescriptorForm::Write => (Completed::BoundIo, -EACCES),
        DescriptorForm::CloseOrMap => return None,
        _ => (
            Completed::PublicRoot,
            boot_open::effect(pid, nr, tf).unwrap_or_else(|errno| errno),
        ),
    };
    tf.set_x(0, value as u64);
    Some(kind)
}
