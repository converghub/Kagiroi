//! Runtime custody of one attached workspace and its resource windows.
use super::{
    file_offers::{FILE_OFFERS, OfferDomain},
    service_file::{ServiceFile, WORKSPACE_DROPPED},
    workspace_binding::WorkspaceBinding,
    workspace_lease::Grant,
};
use crate::{memory::io_copy, sync::Mutex};
use abi::errno::{EAGAIN, EBUSY, EINVAL, ENOENT, EPERM};
use abi::linux_workspace::{self as wire, WorkspaceIdentity};
use alloc::sync::Arc;

use crate::proc::compat_service_binding as endpoint;
use crate::proc::resident_connections as connections;
use crate::proc::resident_task::{ResidentTask, TASKS, linux_proc_image_enrolled};

/// The number this channel's copies are recorded with.
const NR: usize = abi::syscall::SYS_EXO_LINUX_WORKSPACE_CHANNEL_V1;
pub(crate) use crate::storage::workspace_lease::{ever_attached, live_generation};

/// Read under the process state/commit guards without taking a transport lock.
/// A retired grant has view zero and can never compare equal to a valid input.
pub(crate) fn view(scope: Option<WorkspaceIdentity>) -> u64 {
    match scope {
        None => abi::image_replacement::ROOTFS_VIEW_KERNEL_GLOBAL_V1,
        Some(scope) if live_generation() == scope.generation => wire::VIEW_TAG | scope.generation,
        Some(_) => 0,
    }
}

/// The credential-bound scope, never the raw workspace number supplied
/// by a caller. A retired mount stays visible as a stale identity.
pub(crate) fn process_workspace_scope(pid: u32) -> Option<WorkspaceIdentity> {
    TASKS.lock().get(&pid).and_then(ResidentTask::scope)
}

pub(crate) fn scope_is_stale(pid: u32) -> bool {
    ever_attached() && process_workspace_scope(pid).is_some_and(|scope| stale(pid, scope))
}

/// Guard direct calls, including a caller with no libOS redirection.
/// Interpret the call using the same mutation rules as the files client.
pub(crate) fn workspace_refusal(pid: u32, nr: usize, flags: u64) -> Option<isize> {
    let scope = process_workspace_scope(pid)?;
    wire::direct_refusal_v1(nr as u64, flags, stale(pid, scope))
}

type Channel = WorkspaceBinding<ServiceFile>;
static TRANSPORT: Mutex<Channel> = Mutex::new(Channel::new());

pub(crate) fn reset() {
    drop_attachment(&mut TRANSPORT.lock());
}

fn active(pid: u32) -> Result<WorkspaceIdentity, isize> {
    let identity = {
        let st = TRANSPORT.lock();
        st.lease.attached().ok_or(-EPERM)?.identity
    };
    if view(process_workspace_scope(pid)) != (wire::VIEW_TAG | identity.generation)
        || crate::storage::fs_namespace_for(pid).raw() != identity.fs_namespace
    {
        return Err(-abi::errno::ESTALE);
    }
    Ok(identity)
}

pub(crate) fn file_window(scope: WorkspaceIdentity, operation: wire::WorkspaceOperation) -> usize {
    TRANSPORT.lock().file_window(scope, operation)
}

fn drop_attachment(channel: &mut Channel) {
    channel.clear(super::boot_namespace::attachment_changed);
}

fn authorize(
    caller: u32,
    pid: u32,
    server: u32,
    byte_limit: u64,
    lifetime: u64,
) -> Result<isize, isize> {
    if caller != crate::storage::DISPLAYOS_PID || !crate::log::explicit_sink_owned_by(pid, caller) {
        return Err(-EPERM);
    }
    nominate(pid, server, byte_limit, lifetime, false).map(|_| 0)
}

// This entry has already verified the launcher's live generation, target root
// capability and fresh Linux account enrollment. The guest supplies no path,
// server selector or identity of another workspace.
pub(crate) fn attach_initial_user(pid: u32, byte_limit: u64) -> Result<(), isize> {
    let server = endpoint::server();
    if server == 0 {
        return Err(-EAGAIN);
    }
    let scope = nominate(pid, server, byte_limit, 0, true)?;
    if let Err(error) = attach_exact(pid, Some(scope)) {
        let mut st = TRANSPORT.lock();
        if st.lease.identity() == Some(scope) {
            drop_attachment(&mut st);
        }
        return Err(error);
    }
    Ok(())
}

fn nominate(
    pid: u32,
    server: u32,
    byte_limit: u64,
    lifetime: u64,
    fresh_only: bool,
) -> Result<WorkspaceIdentity, isize> {
    let byte_limit = usize::try_from(byte_limit).map_err(|_| -EINVAL)?;
    if !wire::admissible_grant(byte_limit, lifetime) {
        return Err(-EINVAL);
    }
    let ns = crate::storage::fs_namespace_for(pid).raw();
    if !endpoint::alive(pid) || !linux_proc_image_enrolled(pid) || !endpoint::alive(server) {
        return Err(-EPERM);
    }
    let grant = Grant::reserve(
        pid,
        ns,
        byte_limit,
        lifetime,
        crate::sched::arch::tick_count(),
    )?;
    let identity = grant.identity;
    let existing = TRANSPORT.lock().lease.grant;
    if let Some(old) = existing {
        if fresh_only {
            return Err(-EBUSY);
        }
        if old.identity.root_pid == pid && old.identity.fs_namespace == ns {
            return if byte_limit == old.byte_limit && lifetime == old.lifetime_ticks {
                Ok(old.identity)
            } else {
                Err(-EBUSY)
            };
        }
        if endpoint::alive(old.identity.root_pid) {
            return Err(-EBUSY);
        }
    }
    let mut st = TRANSPORT.lock();
    if endpoint::server() != server {
        return Err(-EBUSY);
    }
    st.replace(existing, grant, super::boot_namespace::attachment_changed)?;
    drop(st);
    crate::sched::waitset::signal(pid, abi::waitset::WAITSET_IPC_STOR);
    Ok(identity)
}

fn attach_exact(pid: u32, expected: Option<WorkspaceIdentity>) -> Result<isize, isize> {
    let ns = crate::storage::fs_namespace_for(pid).raw();
    let permitted =
        TRANSPORT
            .lock()
            .lease
            .available(pid, ns, expected, crate::sched::arch::tick_count())?;
    // Install on the exact process. fork inherits this protected field.
    TASKS.install_workspace_scope(pid, permitted)?;
    let mut st = TRANSPORT.lock();
    st.lease.activate(permitted)?;
    super::boot_namespace::attachment_changed();
    Ok(0)
}

pub(crate) fn syscall([op, a, b, c, d, reserved]: [u64; 6]) -> isize {
    let Some(pid) = crate::proc::current_pid() else {
        return -EPERM;
    };
    if reserved != 0 {
        return -EINVAL;
    }
    let server = endpoint::server();
    if server == 0 {
        return if matches!(op, wire::ATTACH_SELF | wire::AUTHORIZE_CHILD) {
            -EAGAIN
        } else {
            -ENOENT
        };
    }
    let result = match op {
        wire::CREATE_SHARED_BACKING
        | wire::MAP_SHARED_BACKING
        | wire::UNMAP_SHARED_BACKING
        | wire::DROP_SHARED_BACKING
        | wire::QUIESCE_SHARED_BACKING
        | wire::RESUME_SHARED_BACKING
            if pid == server =>
        {
            // The files of the attached workspace, or those of the programs
            // that have none.
            let files = a & wire::SHARED_BACKING_FILES != 0;
            let generation = a & !wire::SHARED_BACKING_FILES;
            let live = if files {
                connections::files_scope()
            } else {
                TRANSPORT
                    .lock()
                    .lease
                    .attached()
                    .map(|grant| grant.identity)
            };
            let scope = live
                .filter(|scope| scope.generation == generation)
                .or_else(|| {
                    matches!(op, wire::UNMAP_SHARED_BACKING | wire::DROP_SHARED_BACKING)
                        .then(|| {
                            connections::retired_workspace_backing_scope(server, b, generation)
                        })
                        .flatten()
                        .filter(|scope| connections::is_files_scope(*scope) == files)
                });
            scope.ok_or(-abi::errno::ESTALE).and_then(|scope| {
                connections::workspace_backing_control(server, scope, op, b, c, d)
            })
        }
        wire::TAKE_RETIRED if c | d == 0 && pid == server => {
            // File issuance takes these guards in the same order.
            let mut offers = FILE_OFFERS.lock();
            let mut st = TRANSPORT.lock();
            if !st.lease.attached().is_some_and(|grant| {
                u64::from(grant.identity.root_pid) == a && grant.identity.generation == b
            }) {
                Err(-abi::errno::ESTALE)
            } else {
                let workspace = &mut *st;
                // A description issued on a connection and never bound
                // first (stage 5c-1), then one no descriptor holds any more.
                let token = offers
                    .take_returned(OfferDomain::Workspace, b)
                    .or_else(|| workspace.files.take_retired(&WORKSPACE_DROPPED));
                drop(st);
                drop(offers);
                if let Some(token) = token {
                    // A retired description is bound on no connection.
                    connections::forget_token(b, token);
                }
                Ok(token.unwrap_or(0) as isize)
            }
        }
        wire::AUTHORIZE_CHILD if d == 0 => u32::try_from(a)
            .map_err(|_| -EINVAL)
            .and_then(|child| authorize(pid, child, server, b, c)),
        wire::OFFER_REGION if pid == server && d == wire::REGION_PAYLOAD_BYTES as u64 => {
            let mut payload = [0; wire::REGION_PAYLOAD_BYTES];
            if let Err(errno) = io_copy::read_current(NR, c, &mut payload) {
                return errno;
            }
            let mut st = TRANSPORT.lock();
            if endpoint::server() != server {
                Err(-abi::errno::ESTALE)
            } else {
                st.offer_region(server, a, b, payload).map(|()| 0)
            }
        }
        wire::READ_REGION_OFFER
            if pid == crate::storage::DISPLAYOS_PID
                && c | d == 0
                && b == wire::REGION_OFFER_BYTES as u64 =>
        {
            let offered = TRANSPORT
                .lock()
                .region_offer(endpoint::server(), crate::sched::arch::tick_count());
            match offered {
                Some(offer) => io_copy::write_current(NR, a, &offer.encode()).map(|()| 1),
                None => Ok(0),
            }
        }
        wire::BYTE_LIMIT
            if (d == 0
                || d == wire::FILE_READ_WINDOW as u64
                || d == wire::FILE_AND_DIRECTORY_READ_OFFER as u64
                || d == wire::BULK_FILE_AND_DIRECTORY_READ_OFFER as u64)
                && (c == 0
                    || c == wire::FILE_WRITE_WINDOW as u64
                    || c == wire::BULK_FILE_WRITE_WINDOW as u64)
                && pid == server =>
        {
            let mut st = TRANSPORT.lock();
            if endpoint::server() != server {
                return -abi::errno::ESTALE;
            }
            let read = match d as usize {
                0 => 0,
                wire::BULK_FILE_AND_DIRECTORY_READ_OFFER => wire::BULK_FILE_READ_WINDOW,
                _ => wire::FILE_READ_WINDOW,
            };
            let directory = d == wire::FILE_AND_DIRECTORY_READ_OFFER as u64
                || d == wire::BULK_FILE_AND_DIRECTORY_READ_OFFER as u64;
            st.set_windows(a, b, c as usize, read, directory)
                .map(|limit| limit as isize)
        }
        wire::OWN_GENERATION if a | b | c | d == 0 => {
            active(pid).map(|scope| scope.generation as isize)
        }
        wire::ATTACH_SELF if a | b | c | d == 0 => attach_exact(pid, None),
        wire::COUNT_SUBJECTS if a | b | c | d == 0 => active(pid).and_then(|scope| {
            if scope.root_pid != pid {
                return Err(-EPERM);
            }
            let count = TASKS.workspace_subject_count(scope)?;
            if view(Some(scope)) != (wire::VIEW_TAG | scope.generation) {
                return Err(-abi::errno::ESTALE);
            }
            Ok(count)
        }),
        _ => Err(-EINVAL),
    };
    result.unwrap_or_else(|errno| errno)
}

/// The identity of the attached workspace, if one is attached.
pub(crate) fn live_identity() -> Option<WorkspaceIdentity> {
    let st = TRANSPORT.lock();
    st.lease.attached().map(|grant| grant.identity)
}

/// Stage 5c-1: keep `file`, a description the server issued on a workspace
/// connection and its group bound, for the server's `TAKE_RETIRED` once no
/// descriptor holds it. False when it is not of the attached workspace or
/// cannot be kept (nothing holds it then).
pub(crate) fn record_file(file: &Arc<ServiceFile>) -> bool {
    let mut st = TRANSPORT.lock();
    st.lease
        .attached()
        .is_some_and(|grant| grant.identity == file.scope)
        && st.files.record(file.token, file)
}

/// The active attachment has yet to acknowledge retirement of this token.
pub(crate) fn has_recorded_file(token: u64) -> bool {
    TRANSPORT.lock().files.has_record(token)
}

/// Any operation using an existing mount must check the bound generation
/// and the current filesystem namespace together, without changing the grant.
pub(crate) fn stale(pid: u32, scope: WorkspaceIdentity) -> bool {
    view(Some(scope)) == 0 || crate::storage::fs_namespace_for(pid).raw() != scope.fs_namespace
}

pub(crate) fn retire_subject(pid: u32) {
    connections::retire(pid);
    if live_generation() == 0 {
        return;
    }
    let mut st = TRANSPORT.lock();
    if st.lease.identity().is_some_and(|i| i.root_pid == pid) {
        drop_attachment(&mut st);
    }
    drop(st);
    let server = endpoint::server();
    if server != 0 {
        crate::sched::waitset::signal(server, abi::waitset::WAITSET_IPC_STOR);
    }
}
