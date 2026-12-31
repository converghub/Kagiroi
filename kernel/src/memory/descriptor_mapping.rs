//! Fixed mapping admits a held file or shared object and retains its exact backing.
use super::{
    shared_mapping_install, shared_mapping_owner::SharedMappingOwnerV1, shared_mapping_transaction,
    shared_object::SharedObject,
};
use crate::cap::credentials::Credentials;
use crate::proc::resident_descriptors::{FdEntry, FdKind};
use crate::storage::service_file::MappedDescription;
use abi::linux_descriptor::{readable, writable};
use abi::linux_memory::{self as wire, MappingChangeV1};
use abi::shared_page_mapping_failure::Site;

use crate::sync::Mutex;
use alloc::{sync::Arc, vec::Vec};

type Maps = Arc<Mutex<Vec<SharedMappingOwnerV1<SharedObject<MappedDescription>>>>>;

fn shared_file(flags: u64) -> bool {
    flags as u32 & wire::MAP_SHARED != 0 && flags as u32 & wire::MAP_ANONYMOUS == 0
}

/// Capture the caller and its VM owner before resolving a retained alias,
/// descriptor or credential. The guard spans publication of the result.
pub(crate) fn change(
    pid: u32,
    op: MappingChangeV1,
    args: [u64; 6],
    maps: impl FnOnce() -> Maps,
    held: impl FnOnce(i32) -> Option<FdEntry>,
    subject: impl FnOnce() -> Option<Credentials>,
    complete: impl FnOnce(Result<u64, isize>),
) {
    use abi::errno::{EBUSY, EINVAL};
    let [addr, len, value, flags, _, _] = args;
    let Some(_guard) = super::memory_change_gate::begin(pid) else {
        if op == MappingChangeV1::Map && shared_file(flags) {
            shared_mapping_install::note_failure(
                pid,
                addr,
                len,
                value as u32,
                Site::AdapterMemoryGate,
                EBUSY,
                None,
            );
        }
        complete(Err(-EBUSY));
        return;
    };
    let result = match op {
        MappingChangeV1::Map => map_fixed(pid, args, maps, held, subject),
        MappingChangeV1::Unmap => wire::unmap_len_v1(addr, len)
            .ok_or(-EINVAL)
            .and_then(|bytes| shared_mapping_transaction::unmap(pid, addr, bytes, &maps()))
            .map(|()| 0),
        MappingChangeV1::Remap => wire::fixed_remap_v1(&args).ok_or(-EINVAL).and_then(|r| {
            shared_mapping_transaction::relayout(
                pid,
                r.source,
                r.old_len,
                r.new_len,
                r.destination,
                r.keep_source,
                &maps(),
            )
        }),
        MappingChangeV1::Protect => {
            shared_mapping_transaction::protect(pid, addr, len, value as u32, &maps()).map(|()| 0)
        }
    };
    complete(result);
}

/// The receiver may map only the retained readable memory at offset zero.
/// Capture table and mapping owners together, after entering the VM gate.
pub(crate) fn map_received(
    pid: u32,
    addr: u64,
    len: u64,
    capture: impl FnOnce() -> Option<(Maps, FdEntry)>,
) -> Result<isize, isize> {
    use abi::errno::{EACCES, EBADF, EBUSY, EINVAL};
    let _guard = super::memory_change_gate::begin(pid).ok_or(-EBUSY)?;
    let (maps, entry) = capture().ok_or(-EBADF)?;
    let FdKind::Shm { obj } = entry.kind else {
        return Err(-EBADF);
    };
    if !readable(entry.flags) {
        return Err(-EACCES);
    }
    let request = shared_mapping_transaction::FixedAlias {
        addr,
        len,
        prot: wire::PROT_READ,
        flags: wire::MAP_FIXED | wire::MAP_SHARED,
        obj,
        off: 0,
        map_len: wire::unmap_len_v1(addr, len).ok_or(-EINVAL)?,
        can_write: false,
    };
    shared_mapping_transaction::map_fixed(pid, request, &maps).map(|at| at as isize)
}

/// Include the final page in the coverage check. No unmap of private pages.
pub(crate) fn unmap_received(
    pid: u32,
    addr: u64,
    len: u64,
    capture: impl FnOnce() -> Option<Maps>,
) -> Result<isize, isize> {
    use abi::errno::{EACCES, EBUSY, EINVAL};
    let _guard = super::memory_change_gate::begin(pid).ok_or(-EBUSY)?;
    let bytes = wire::unmap_len_v1(addr, len).ok_or(-EINVAL)?;
    let maps = capture().ok_or(-EACCES)?;
    if !super::shared_mapping_owner::covers(&maps.lock(), addr, bytes as u64) {
        return Err(-EACCES);
    }
    shared_mapping_transaction::unmap(pid, addr, bytes, &maps).map(|()| 0)
}

fn map_fixed(
    pid: u32,
    args: [u64; 6],
    maps: impl FnOnce() -> Maps,
    held: impl FnOnce(i32) -> Option<FdEntry>,
    confined_subject: impl FnOnce() -> Option<Credentials>,
) -> Result<u64, isize> {
    use abi::errno::{EACCES, EBADF, EINVAL, ENODEV, EPERM};
    let [addr, len, prot, flags, fd, offset] = args;
    let report = |site, errno| {
        shared_mapping_install::note_failure(pid, addr, len, prot as u32, site, errno, None);
        -errno
    };
    let map = abi::linux_memory::fixed_map_v1(addr, len, prot, flags).ok_or_else(|| {
        if shared_file(flags) {
            report(Site::AdapterArguments, EINVAL)
        } else {
            -EINVAL
        }
    })?;
    let maps = maps();
    if map.anonymous {
        return shared_mapping_transaction::map_anonymous(pid, map, &maps);
    }
    let check = |site, errno| {
        if map.shared {
            report(site, errno)
        } else {
            -errno
        }
    };
    if offset % abi::linux_memory::PAGE_BYTES_V1 != 0 {
        return Err(check(Site::AdapterArguments, EINVAL));
    }
    let fd = fd as i32;
    let entry = held(fd).ok_or_else(|| check(Site::AdapterFd, EBADF))?;
    if entry.name_only() {
        return Err(check(Site::AdapterFd, EBADF));
    }
    let subject = confined_subject();
    let confined = subject.is_some();
    if let Some(subject) = subject {
        match &entry.kind {
            FdKind::PublicFile { .. } | FdKind::Workspace { .. } => {}
            FdKind::Shm { obj } if obj.lock().accessible_memfd(subject) => {}
            _ => return Err(-EACCES),
        }
    }
    match entry.kind {
        FdKind::PublicFile { file } => crate::storage::read_only_description::map_boot_file(
            pid,
            &file,
            map,
            fd,
            offset as usize,
            map.shared && (!file.content || confined),
            &maps,
        ),
        FdKind::Shm { obj } => {
            let can_write = writable(entry.flags);
            if !readable(entry.flags)
                || map.shared && map.prot & abi::linux_memory::PROT_WRITE != 0 && !can_write
            {
                return Err(-EACCES);
            }
            if !map.shared {
                return Err(-ENODEV);
            }
            shared_mapping_transaction::map_fixed(
                pid,
                shared_mapping_transaction::FixedAlias {
                    addr,
                    len,
                    prot: map.prot,
                    flags: map.flags,
                    obj,
                    off: offset as usize,
                    map_len: abi::linux_memory::rounded_len_v1(len).ok_or(-EINVAL)?,
                    can_write,
                },
                &maps,
            )
        }
        FdKind::EphemeralPrivateFile { .. } => Err(-EPERM),
        FdKind::Workspace { .. } => Err(-ENODEV),
        _ => Err(-EBADF),
    }
}
