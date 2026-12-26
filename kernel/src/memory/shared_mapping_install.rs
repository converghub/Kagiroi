//! Publish or withdraw a shared alias with its allocator-backed owner.
use super::allocator_provenance_core::AllocationIdentityV1;
use super::page_backing::PAGE_BYTES;
use super::shared_mapping_fork::SharedPageBacking;
use super::shared_mapping_owner::{
    MappingOwnerPrepareErrorV1, RetiredMappingsV1, SharedMappingAccountingV1, SharedMappingOwnerV1,
};
use crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1;
use crate::sync::Mutex;
use alloc::{sync::Arc, vec::Vec};

#[derive(Debug)]
pub(crate) enum PublishError {
    Reserve(isize),
    Backing(isize),
}

impl PublishError {
    pub(crate) fn errno(self) -> isize {
        match self {
            Self::Reserve(errno) | Self::Backing(errno) => errno,
        }
    }
}

pub(crate) fn note_failure(
    pid: u32,
    address: u64,
    len: u64,
    permissions: u32,
    site: abi::shared_page_mapping_failure::Site,
    errno: isize,
    page_ordinal: Option<u64>,
) {
    // No lookup, allocation or resource action. The caller supplies the errno
    // from its existing failure branch; identity is deliberately unobserved.
    let page_count = len.checked_add(4095).map_or(0, |len| len / 4096);
    crate::memory::mapping_lease::observe_shared_page_mapping_failure(
        abi::shared_page_mapping_failure::Record {
            pid,
            address,
            byte_len: page_count.checked_mul(4096).unwrap_or(0),
            page_count,
            permissions,
            site,
            errno: errno as i64,
            authority_site: None,
            page_ordinal,
            identity: None,
        },
    );
}

fn map_pages<T: SharedPageBacking>(
    pid: u32,
    map_addr: u64,
    mapping: &SharedMappingOwnerV1<T>,
) -> Result<(), isize> {
    let pages = mapping.len.div_ceil(PAGE_BYTES);
    let prot = mapping.prot;
    let page_identities = {
        let o = mapping.obj.lock();
        let mut page_identities = Vec::new();
        page_identities.try_reserve_exact(pages).map_err(|_| {
            note_failure(
                pid,
                map_addr,
                mapping.len as u64,
                prot,
                abi::shared_page_mapping_failure::Site::AdapterIdentityBuffer,
                abi::errno::ENOMEM,
                None,
            );
            -(abi::errno::ENOMEM)
        })?;
        for i in 0..pages {
            let Some(identity) = o.page_identity(mapping.obj_page_off.saturating_add(i)) else {
                note_failure(
                    pid,
                    map_addr,
                    mapping.len as u64,
                    prot,
                    abi::shared_page_mapping_failure::Site::AdapterPageMissing,
                    abi::errno::ENOMEM,
                    Some(i as u64),
                );
                return Err(-(abi::errno::ENOMEM));
            };
            if identity.class()
                != crate::memory::allocator_provenance_core::AllocationClassV1::UserData
            {
                note_failure(
                    pid,
                    map_addr,
                    mapping.len as u64,
                    prot,
                    abi::shared_page_mapping_failure::Site::AdapterPageIdentity,
                    abi::errno::EBUSY,
                    Some(i as u64),
                );
                return Err(-(abi::errno::EBUSY));
            }
            // Keep the generation recorded by the owning object. The mapping
            // transaction validates this exact identity against the allocator.
            page_identities.push(identity);
        }
        page_identities
    };
    crate::memory::proc_mem::replace_with_shared_user_page_pool_pages_exact(
        pid,
        map_addr,
        &page_identities,
        prot,
        mapping.max_prot,
    )
    .map_err(|_| -(abi::errno::EBUSY))
}

struct Refused(isize);

impl From<MappingOwnerPrepareErrorV1> for Refused {
    fn from(error: MappingOwnerPrepareErrorV1) -> Self {
        Self(owner_errno(error))
    }
}

/// Take the shared pages of `addr..addr + len`, their VMA and their owners
/// out together, under the address space's writer. The range is vacant as
/// soon as this returns, and another core may lend other pages there at once
/// (a program's connection in its server): never unmap it again. `None`: no
/// shared page was there.
pub(crate) fn withdraw<T: SharedPageBacking>(
    pid: u32,
    addr: u64,
    len: usize,
    maps: &Arc<Mutex<Vec<SharedMappingOwnerV1<T>>>>,
) -> Result<Option<RetiredMappingsV1<T>>, isize> {
    if len != 0 && len % PAGE_BYTES == 0 && !SharedMappingOwnerV1::lends_in(&maps.lock(), addr, len)
    {
        return Ok(None);
    }
    crate::memory::proc_mem::retire_shared_aliases(pid, |unmap| {
        SharedMappingOwnerV1::retire(maps, addr, len, |ranges| {
            unmap(ranges).map_err(|_| Refused(-abi::errno::EBUSY))
        })
    })
    .map_err(|_| -abi::errno::EBUSY)?
    .map_err(|Refused(errno)| errno)
}

fn reserve_on_touch<T: SharedPageBacking>(
    pid: u32,
    addr: u64,
    len: usize,
    reserve_flags: u32,
    pending: SharedMappingOwnerV1<T>,
    maps: &Arc<Mutex<Vec<SharedMappingOwnerV1<T>>>>,
) -> Result<u64, isize>
where
    T::File: Send + 'static,
{
    let prot = pending.prot;
    let mut pending = Some(pending);
    crate::memory::proc_mem::reserve_lazy_shared_range(
        pid,
        (addr != 0).then_some(addr),
        len,
        prot,
        reserve_flags,
        maps.clone(),
        |start| {
            if let Some(mut owner) = pending.take() {
                owner.start = start;
                maps.lock().push(owner);
            }
        },
    )
    .map_err(|errno| -errno)
}

pub(crate) fn owner_errno(error: MappingOwnerPrepareErrorV1) -> isize {
    match error {
        MappingOwnerPrepareErrorV1::Invalid => -abi::errno::EINVAL,
        MappingOwnerPrepareErrorV1::Allocation => -abi::errno::ENOMEM,
        MappingOwnerPrepareErrorV1::PermissionCeiling => -abi::errno::EACCES,
        MappingOwnerPrepareErrorV1::WriteSealed => -abi::errno::EPERM,
    }
}

/// The caller holds the address-space change gate and one reserved mapset
/// slot. A lazy owner is visible before any fault observes the reservation.
pub(crate) fn publish<T: SharedPageBacking>(
    pid: u32,
    addr: u64,
    reserve_flags: u32,
    mut pending: SharedMappingOwnerV1<T>,
    maps: &Arc<Mutex<Vec<SharedMappingOwnerV1<T>>>>,
) -> Result<u64, PublishError>
where
    T::File: Send + 'static,
{
    let len = pending.len;
    if pending.fault_on_touch {
        return reserve_on_touch(pid, addr, len, reserve_flags, pending, maps)
            .map_err(PublishError::Reserve);
    }
    let ret = crate::arch::aarch64::syscall::sys_mmap(
        addr,
        len as u64,
        u64::from(pending.prot),
        u64::from(reserve_flags),
        u64::MAX,
        0,
    );
    if ret < 0 {
        return Err(PublishError::Reserve(ret));
    }
    let start = ret as u64;
    if let Err(errno) = map_pages(pid, start, &pending) {
        cleanup_failed_mapping(pid, start, len);
        return Err(PublishError::Backing(errno));
    }
    pending.start = start;
    maps.lock().push(pending);
    Ok(start)
}

/// Lend the exact allocator identities counted by a shared owner. The
/// address-space writer publishes its page leaves and owner together.
pub(crate) fn map_backing_alias<T: SharedPageBacking>(
    origin: ProcExecutionAddressIdentityV1,
    address: u64,
    owner: SharedMappingOwnerV1<T>,
    maps: &Arc<Mutex<Vec<SharedMappingOwnerV1<T>>>>,
) -> Result<u64, isize> {
    let count = owner.len.div_ceil(PAGE_BYTES);
    let end = owner
        .obj_page_off
        .checked_add(count)
        .ok_or(-abi::errno::EINVAL)?;
    let frames = {
        let backing = owner.obj.lock();
        let mut frames = Vec::new();
        frames
            .try_reserve_exact(count)
            .map_err(|_| -abi::errno::ENOMEM)?;
        for index in owner.obj_page_off..end {
            frames.push(backing.page_identity(index).ok_or(-abi::errno::ESTALE)?);
        }
        frames
    };
    map_pinned_alias(origin, address, owner, &frames, maps)
}

/// Lend an owner's retained frame list (for example a sealed boot index).
pub(crate) fn map_pinned_alias<T: SharedPageBacking>(
    origin: ProcExecutionAddressIdentityV1,
    address: u64,
    mut owner: SharedMappingOwnerV1<T>,
    frames: &[AllocationIdentityV1],
    maps: &Arc<Mutex<Vec<SharedMappingOwnerV1<T>>>>,
) -> Result<u64, isize> {
    if frames.len().checked_mul(PAGE_BYTES) != Some(owner.len) {
        return Err(-abi::errno::EINVAL);
    }
    crate::memory::proc_mem::map_shared_alias(
        origin,
        address,
        owner.prot,
        owner.max_prot,
        frames,
        || {
            // Held under the writer by a retirement, or for a moment by a
            // reader that waits for nothing: wait for it.
            let mut owners = maps.lock();
            owners.try_reserve(1).map_err(|_| abi::errno::ENOMEM)?;
            Ok(owners)
        },
        |mut owners, start| {
            owner.start = start;
            owners.push(owner);
        },
    )
    .map_err(|errno| -errno)
}

pub(crate) fn cleanup_failed_mapping(pid: u32, addr: u64, len: usize) {
    if crate::memory::proc_mem::munmap(pid, addr, len).is_err() {
        crate::memory::proc_mem::page_table_mutation_invariant_fail_stop();
    }
}

pub(crate) fn covering<T: SharedMappingAccountingV1>(
    maps: &[SharedMappingOwnerV1<T>],
    start: u64,
    end: u64,
) -> Option<SharedMappingOwnerV1<T>> {
    maps.iter()
        .find(|mapping| {
            let map_end = mapping.start.saturating_add(mapping.len as u64);
            start >= mapping.start && end <= map_end
        })
        .cloned()
}

pub(crate) fn page_offset<T: SharedMappingAccountingV1>(
    mapping: &SharedMappingOwnerV1<T>,
    start: u64,
) -> Option<usize> {
    let delta = start.checked_sub(mapping.start)? as usize;
    Some(mapping.obj_page_off.saturating_add(delta / PAGE_BYTES))
}
