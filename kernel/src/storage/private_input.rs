//! One-use input grants with exact-generation name custody and terminal erasure.
#[cfg(not(test))]
use super::{
    boot_files::{FsNode, FsNodeData, FsNodeKind},
    boot_namespace::{BootNamespace as KernelFs, FS, initialize as fs_init_if_needed},
};
#[cfg(all(target_arch = "aarch64", not(test)))]
use crate::arch::aarch64::usermode::copy::prepare_unlocked_user_write;
use crate::cap::protected_input::{self as input_owner, ProtectedInput, TerminalInputs};
use crate::cap::secret_bytes::zeroize;
#[cfg(all(target_arch = "aarch64", test))]
use crate::prepare_unlocked_user_write;
#[cfg(not(test))]
use crate::proc::thread_membership::leader_or_enroll as group_leader;
use crate::sync::Mutex;
#[cfg(test)]
use crate::{FS, FsNode, FsNodeData, FsNodeKind, KernelFs, fs_init_if_needed, group_leader};
use abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOperationOutcomeV1 as LeaseOutcome;
use alloc::{
    collections::BTreeMap,
    string::{String, ToString},
    vec::Vec,
};
use core::sync::atomic::{AtomicU64, Ordering};

const LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_MAX_BYTES_V1: usize =
    abi::linux_compat_ephemeral::LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_DATA_MAX_V1;
const LINUX_COMPAT_EPHEMERAL_PRIVATE_PARENT_MODE_V1: u32 = 0o700;
const LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_MAX_LIVE_V1: usize = 64;
static LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_GENERATION_V1: AtomicU64 = AtomicU64::new(1);
pub(crate) static LINUX_COMPAT_EPHEMERAL_PRIVATE_FILES_V1: Mutex<BTreeMap<String, ProtectedInput>> =
    Mutex::new(BTreeMap::new());
const LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_TOMBSTONE_MAX_V1: usize = 64;
static LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_TOMBSTONES_V1: Mutex<TerminalInputs> = Mutex::new(
    TerminalInputs::new(LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_TOMBSTONE_MAX_V1),
);
// Operations that need both guards always acquire secret custody before `FS`.
// Namespace mutators acquire only `FS`, so publication/revocation and mutation
// remain atomic without introducing the inverse lock order.

/// IRQ-safe bounded fallback. It never blocks, allocates, or interprets owner
/// policy; it only enforces already-bound absolute protection deadlines.
pub(crate) fn linux_compat_ephemeral_private_file_on_tick_v1(now_tick: u64) {
    input_owner::expire_ready(
        &LINUX_COMPAT_EPHEMERAL_PRIVATE_FILES_V1,
        now_tick,
        LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_MAX_LIVE_V1,
    );
}

/// Ancestors whose reservation protects the private leaf.
pub(crate) fn linux_compat_ephemeral_private_parent_paths_v1(
    name: abi::linux_compat_private_name::PrivateLeafNameV1<'_>,
) -> Vec<String> {
    name.ancestors().map(str::to_string).collect()
}

#[cfg(test)]
use crate::path_reservations::overlaps;
#[cfg(not(test))]
use crate::storage::path_reservations::overlaps;

fn reject(data: &mut [u8], errno: isize) -> Result<u64, isize> {
    zeroize(data);
    Err(errno)
}

/// Policy-free, absent-only publication into the in-memory Linux compatibility
/// filesystem. The kernel owns only isolation and atomic resource publication;
/// the caller owns the path meaning and payload protocol.
pub(crate) fn linux_compat_ephemeral_private_file_publish_v1(
    owner_pid: u32,
    path: &str,
    mut data: Vec<u8>,
    owner_root: abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOwnerRootV1,
) -> Result<u64, isize> {
    if !abi::proc::exact_pid_identity_is_valid_v1(owner_pid)
        || data.is_empty()
        || data.len() > LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_MAX_BYTES_V1
        || !owner_root.is_valid()
    {
        return reject(&mut data, abi::errno::EINVAL);
    }
    let Some(name) = abi::linux_compat_private_name::PrivateLeafNameV1::parse(path) else {
        return reject(&mut data, abi::errno::EINVAL);
    };
    let lease_deadline_tick = owner_root.lease_deadline_tick();
    let now_tick = crate::sched::arch::tick_count();
    if !abi::linux_compat_ephemeral::linux_compat_ephemeral_private_file_deadline_is_bounded_v1(
        now_tick,
        lease_deadline_tick,
    ) {
        return reject(&mut data, abi::errno::EINVAL);
    }
    let parents = linux_compat_ephemeral_private_parent_paths_v1(name);
    fs_init_if_needed();
    let mut custody = LINUX_COMPAT_EPHEMERAL_PRIVATE_FILES_V1.lock();
    let mut fs = FS.lock();
    if custody.len() >= LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_MAX_LIVE_V1 {
        return reject(&mut data, abi::errno::ENOSPC);
    }
    if (fs.nodes.contains_key(path) || fs.nodes.contains_directory(path))
        || custody
            .keys()
            .any(|existing| overlaps(path, existing.as_str()))
    {
        return reject(&mut data, abi::errno::EEXIST);
    }
    for parent in &parents {
        if let Some(node) = fs.nodes.get(parent) {
            if node.kind != FsNodeKind::Dir
                || node.mode != LINUX_COMPAT_EPHEMERAL_PRIVATE_PARENT_MODE_V1
            {
                return reject(&mut data, abi::errno::EPERM);
            }
        }
    }
    let generation = match LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_GENERATION_V1.fetch_update(
        Ordering::AcqRel,
        Ordering::Acquire,
        |current| (current != 0 && current < isize::MAX as u64).then_some(current + 1),
    ) {
        Ok(generation) => generation,
        Err(_) => return reject(&mut data, abi::errno::ENOSPC),
    };
    let authority = match owner_root.bind_generation(generation) {
        Ok(authority) => authority,
        Err(_) => return reject(&mut data, abi::errno::EINVAL),
    };
    if let Err(errno) = fs.private_names.reserve(path, generation, &parents) {
        return reject(&mut data, errno);
    }
    for parent in &parents {
        if !fs.nodes.contains_key(parent) {
            fs.nodes.insert(
                parent.clone(),
                FsNode {
                    kind: FsNodeKind::Dir,
                    data: FsNodeData::Inline(Vec::new()),
                    mode: LINUX_COMPAT_EPHEMERAL_PRIVATE_PARENT_MODE_V1,
                },
            );
        }
    }
    custody.insert(
        path.to_string(),
        ProtectedInput::new(owner_pid, generation, lease_deadline_tick, authority, data),
    );
    Ok(generation)
}

pub(crate) fn linux_compat_ephemeral_private_file_bind_consumer_v1(
    binder_pid: u32,
    permit: &abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1,
    consumer_pid: u32,
    consumer_tgid: u32,
) -> Result<(), isize> {
    input_owner::bind_consumer(
        &LINUX_COMPAT_EPHEMERAL_PRIVATE_FILES_V1,
        binder_pid,
        permit,
        consumer_pid,
        consumer_tgid,
    )
}

pub(crate) fn linux_compat_ephemeral_private_file_unbind_consumer_permit_v1(
    caller_pid: u32,
    permit: &abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1,
    consumer_pid: u32,
    consumer_tgid: u32,
) -> Result<LeaseOutcome, isize> {
    input_owner::unbind_consumer_permit(
        &LINUX_COMPAT_EPHEMERAL_PRIVATE_FILES_V1,
        caller_pid,
        permit,
        consumer_pid,
        consumer_tgid,
    )
}

pub(crate) fn linux_compat_ephemeral_private_file_unbind_consumer_owner_v1(
    caller_pid: u32,
    authority: &abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOwnerAuthorityV1,
    consumer_pid: u32,
    consumer_tgid: u32,
    epoch: u64,
    binding_context: [u8; 32],
) -> Result<LeaseOutcome, isize> {
    input_owner::unbind_consumer_owner(
        &LINUX_COMPAT_EPHEMERAL_PRIVATE_FILES_V1,
        caller_pid,
        authority,
        consumer_pid,
        consumer_tgid,
        epoch,
        binding_context,
    )
}

/// Revocation is exact-owner and exact-generation. Payload bytes are cleared
/// before custody is removed; every existing FD subsequently observes stale
/// generation state.
pub(crate) fn linux_compat_ephemeral_private_file_revoke_v1(
    owner_pid: u32,
    authority: &abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOwnerAuthorityV1,
) -> Result<LeaseOutcome, isize> {
    input_owner::revoke(
        &LINUX_COMPAT_EPHEMERAL_PRIVATE_FILES_V1,
        &LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_TOMBSTONES_V1,
        owner_pid,
        authority,
        crate::sched::arch::tick_count(),
        || FS.lock(),
        |fs, path, generation| release_private_name(fs, path, generation),
    )
}

fn release_private_name(fs: &mut KernelFs, path: &str, generation: u64) -> Result<(), isize> {
    let name =
        abi::linux_compat_private_name::PrivateLeafNameV1::parse(path).ok_or(abi::errno::ESTALE)?;
    let parents = linux_compat_ephemeral_private_parent_paths_v1(name);
    fs.private_names.remove(path, generation, &parents)
}

pub(crate) fn linux_compat_ephemeral_private_file_process_exit_v1(
    exited_pid: u32,
    exited_tgid: u32,
    final_tgid_member: bool,
) {
    input_owner::retire_actor(
        &LINUX_COMPAT_EPHEMERAL_PRIVATE_FILES_V1,
        &LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_TOMBSTONES_V1,
        exited_pid,
        exited_tgid,
        final_tgid_member,
        || FS.lock(),
        |fs, path, generation| release_private_name(fs, path, generation),
    );
}

pub(crate) fn linux_compat_ephemeral_private_file_open_v1(
    caller_pid: u32,
    path: &str,
) -> Result<(u64, u32, usize), isize> {
    input_owner::open(
        &LINUX_COMPAT_EPHEMERAL_PRIVATE_FILES_V1,
        path,
        caller_pid,
        crate::sched::arch::tick_count,
        group_leader,
        |generation| {
            let fs = FS.lock();
            fs.private_names.generation(path) == Some(generation)
        },
    )
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn linux_compat_ephemeral_private_file_read_v1(
    caller_pid: u32,
    path: &str,
    generation: u64,
    consumer_tgid: u32,
    start: usize,
    buf: u64,
    count: usize,
) -> Result<usize, isize> {
    input_owner::read(
        &LINUX_COMPAT_EPHEMERAL_PRIVATE_FILES_V1,
        path,
        input_owner::ReadRequest {
            caller_pid,
            generation,
            consumer_tgid,
            start,
            buf,
            count,
        },
        group_leader,
        |destination, length| {
            let output = prepare_unlocked_user_write(destination, length).map_err(|_| ())?;
            Ok(move |bytes: &[u8]| output.copy_exact_bounded(bytes))
        },
        || {
            let fs = FS.try_lock().ok_or(abi::errno::EAGAIN)?;
            if fs.private_names.generation(path) != Some(generation) {
                return Err(abi::errno::ESTALE);
            }
            Ok(())
        },
    )
}

#[cfg(not(target_arch = "aarch64"))]
pub(crate) fn linux_compat_ephemeral_private_file_read_v1(
    _caller_pid: u32,
    _path: &str,
    _generation: u64,
    _consumer_tgid: u32,
    _start: usize,
    _buf: u64,
    _count: usize,
) -> Result<usize, isize> {
    Err(abi::errno::ENOSYS)
}
