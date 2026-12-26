//! Fixed-range transactions for mappings backed by a retained shared object.
use super::shared_mapping_arguments::{fixed_replacement_len, memfd_mapping_growth};
use super::shared_mapping_install;
use super::shared_mapping_owner::SharedMappingOwnerV1;
use super::shared_object::SharedObject;
use super::{page_backing::PAGE_BYTES, proc_mem};
use crate::sync::Mutex;
use abi::errno::{EBUSY, EFAULT, EINVAL, ENOMEM};
use abi::linux_memory::{
    FixedMapV1, MAP_ANONYMOUS, MAP_FIXED, MAP_LOCKED, MAP_POPULATE, MAP_PRIVATE, MAP_SHARED,
    PROT_WRITE,
};
use abi::shared_page_mapping_failure::Site;
use alloc::{string::String, sync::Arc, vec::Vec};

type Owner<F> = SharedMappingOwnerV1<SharedObject<F>>;
type MapSet<F> = Arc<Mutex<Vec<Owner<F>>>>;

pub(crate) fn retire_fixed_target<F: Clone + Send + 'static>(
    pid: u32,
    addr: u64,
    len: u64,
    flags: u32,
    maps: &MapSet<F>,
) -> Result<(), isize> {
    if let Some(len) = fixed_replacement_len(addr, len, flags)? {
        // Commit ownership retirement before an unrelated reservation can
        // replace the same range.
        shared_mapping_install::withdraw(pid, addr, len, maps)?;
    }
    Ok(())
}

/// Release retained aliases before unmapping the rest of the requested span.
pub(crate) fn unmap<F: Clone + Send + 'static>(
    pid: u32,
    addr: u64,
    len: usize,
    maps: &MapSet<F>,
) -> Result<(), isize> {
    let rest = |at, bytes| proc_mem::munmap(pid, at, bytes).map_err(|errno| -errno);
    match shared_mapping_install::withdraw(pid, addr, len, maps).map_err(|_| -EBUSY)? {
        Some(retired) => retired.for_each_rest(addr, len, rest),
        None => rest(addr, len),
    }
}

/// Apply the reprotection to both page tables and the retained aliases.
/// The caller keeps the same address space's memory-change gate across both.
pub(crate) fn protect<F: Clone + Send + 'static>(
    pid: u32,
    addr: u64,
    len: u64,
    prot: u32,
    maps: &MapSet<F>,
) -> Result<(), isize> {
    if addr == 0 || addr % PAGE_BYTES as u64 != 0 {
        return Err(-EINVAL);
    }
    let len = usize::try_from(len).map_err(|_| -EINVAL)?;
    if len == 0 {
        return Ok(());
    }
    if prot & !7 != 0 {
        return Err(-EINVAL);
    }
    let rounded = len.checked_next_multiple_of(PAGE_BYTES).ok_or(-EINVAL)?;
    let reprotect = |owners: &[Owner<F>]| {
        Owner::try_reprotect(owners, addr, rounded, prot)
            .map_err(shared_mapping_install::owner_errno)
    };
    let (mut next, known) = {
        let owners = maps.lock();
        (reprotect(&owners)?, owners.len())
    };
    proc_mem::mprotect(pid, addr, len, prot).map_err(|errno| -errno)?;
    let mut owners = maps.lock();
    // The gate keeps the program's own changes out, not the window that a
    // sibling thread's first connection adds meanwhile.
    if owners.len() != known {
        next = reprotect(&owners)?;
    }
    let replaced = core::mem::replace(&mut *owners, next);
    drop(owners);
    drop(replaced);
    Ok(())
}

/// Install the exact fixed anonymous mapping. Shared anonymous memory owns
/// a backing object so fork can retain the same pages.
pub(crate) fn map_anonymous<F: Clone + Send + 'static>(
    pid: u32,
    map: FixedMapV1,
    maps: &MapSet<F>,
) -> Result<u64, isize> {
    let FixedMapV1 {
        addr,
        len,
        flags,
        prot,
        no_replace,
        shared,
        ..
    } = map;
    let bytes = usize::try_from(len).map_err(|_| -EINVAL)?;
    if !no_replace {
        retire_fixed_target(pid, addr, len, flags, maps)?;
    }
    if !shared {
        let allocate = if no_replace {
            proc_mem::mmap_zero_filled_no_replace
        } else {
            proc_mem::mmap_zero_filled
        };
        return allocate(pid, Some(addr), bytes, prot, flags).map_err(|errno| -errno);
    }
    let map_len = bytes.checked_next_multiple_of(PAGE_BYTES).ok_or(-EINVAL)?;
    let obj = Arc::new(Mutex::new(SharedObject::new(String::new(), false)));
    map_fixed(
        pid,
        FixedAlias {
            addr,
            len,
            prot,
            flags: flags & !MAP_ANONYMOUS,
            obj,
            off: 0,
            map_len,
            can_write: true,
        },
        maps,
    )
}

/// Install a pinned immutable file's private fault source. The caller already
/// resolved the descriptor to its exact retained extent.
pub(crate) fn map_private_file<F: Clone + Send + 'static>(
    pid: u32,
    map: FixedMapV1,
    backing: &'static [u8],
    offset: usize,
    maps: &MapSet<F>,
) -> Result<(u64, usize), isize> {
    let FixedMapV1 {
        addr,
        len,
        prot,
        flags,
        ..
    } = map;
    let bytes = usize::try_from(len).map_err(|_| -EINVAL)?;
    let rounded = bytes.checked_next_multiple_of(PAGE_BYTES).ok_or(-EINVAL)?;
    retire_fixed_target(pid, addr, len, flags, maps)?;
    let map_addr = proc_mem::mmap_anonymous(
        pid,
        Some(addr),
        bytes,
        prot,
        (flags | MAP_ANONYMOUS) & !MAP_POPULATE,
    )
    .map_err(|errno| -errno)?;
    // Keep the full requested file bytes, including tables outside ELF
    // image segments. A fault beyond this extent never borrows other input.
    let valid = backing.len().saturating_sub(offset).min(bytes);
    if let Err(errno) =
        proc_mem::register_file_lazy_mapping(pid, map_addr, rounded, backing, offset, valid)
    {
        shared_mapping_install::cleanup_failed_mapping(pid, map_addr, rounded);
        return Err(-errno);
    }
    Ok((map_addr, valid))
}

pub(crate) struct FixedAlias<F> {
    pub(crate) addr: u64,
    pub(crate) len: u64,
    pub(crate) prot: u32,
    pub(crate) flags: u32,
    pub(crate) obj: Arc<Mutex<SharedObject<F>>>,
    pub(crate) off: usize,
    pub(crate) map_len: usize,
    pub(crate) can_write: bool,
}

pub(crate) fn map_fixed<F: Clone + Send + 'static>(
    pid: u32,
    request: FixedAlias<F>,
    maps: &MapSet<F>,
) -> Result<u64, isize> {
    let FixedAlias {
        addr,
        len,
        prot,
        flags,
        obj,
        off,
        map_len,
        can_write,
    } = request;
    {
        let mut o = obj.lock();
        if (prot & PROT_WRITE) != 0 && o.write_sealed() {
            shared_mapping_install::note_failure(
                pid,
                addr,
                len,
                prot,
                Site::AdapterBacking,
                abi::errno::EPERM,
                None,
            );
            return Err(-(abi::errno::EPERM));
        }
        let growth = memfd_mapping_growth(o.len(), off, map_len, can_write);
        if let Err(code) = growth.and_then(|end| match end {
            Some(end) => o.ensure_len(end),
            None => Ok(()),
        }) {
            shared_mapping_install::note_failure(
                pid,
                addr,
                len,
                prot,
                Site::AdapterBacking,
                -code,
                None,
            );
            return Err(code);
        }
    }

    let obj_page_off = off / PAGE_BYTES;
    if maps.lock().try_reserve(1).is_err() {
        shared_mapping_install::note_failure(
            pid,
            addr,
            len,
            prot,
            Site::AdapterMapset,
            abi::errno::ENOMEM,
            None,
        );
        return Err(-abi::errno::ENOMEM);
    }
    let mut pending =
        match SharedMappingOwnerV1::try_new_alias(0, map_len, prot, Arc::clone(&obj), obj_page_off)
        {
            Ok(owner) => owner,
            Err(error) => {
                shared_mapping_install::note_failure(
                    pid,
                    addr,
                    len,
                    prot,
                    Site::AdapterAlias,
                    -shared_mapping_install::owner_errno(error),
                    None,
                );
                return Err(shared_mapping_install::owner_errno(error));
            }
        };
    // Reserve VA with anonymous private mapping, then map SHM pages manually.
    if !can_write {
        pending.max_prot &= !PROT_WRITE;
    }
    let reserve_flags = ((flags & !MAP_SHARED) | MAP_ANONYMOUS | MAP_PRIVATE) & !MAP_POPULATE;
    if let Err(code) = retire_fixed_target(pid, addr, map_len as u64, reserve_flags, maps) {
        shared_mapping_install::note_failure(
            pid,
            addr,
            len,
            prot,
            Site::AdapterFixedRetirement,
            -code,
            None,
        );
        return Err(code);
    }
    // Explicit prefault/locking and service/DMA mappings keep
    // their eager leaves. Record the decision on the alias.
    let direct_consumer = crate::proc::is_reserved_pid(pid) || pending.obj.lock().scope().is_some();
    pending.fault_on_touch = flags & (MAP_POPULATE | MAP_LOCKED) == 0 && !direct_consumer;
    shared_mapping_install::publish(pid, addr, reserve_flags, pending, maps).map_err(|error| {
        if let shared_mapping_install::PublishError::Reserve(errno) = error {
            shared_mapping_install::note_failure(
                pid,
                addr,
                len,
                prot,
                Site::AdapterReserveRange,
                -errno,
                None,
            );
        }
        error.errno()
    })
}

fn reserve_relocation<F: Clone + Send + 'static>(
    pid: u32,
    addr: u64,
    len: usize,
    retained: &Owner<F>,
    obj_page_off: usize,
    maps: &MapSet<F>,
) -> Result<u64, isize> {
    let need = obj_page_off
        .checked_mul(PAGE_BYTES)
        .and_then(|base| base.checked_add(len))
        .ok_or(-EINVAL)?;
    retained.obj.lock().ensure_len(need)?;
    maps.lock().try_reserve(1).map_err(|_| -ENOMEM)?;
    let pending = retained.retain_for_relocation(0, len, obj_page_off);
    let flags = MAP_FIXED | MAP_ANONYMOUS | MAP_PRIVATE;
    retire_fixed_target(pid, addr, len as u64, flags, maps)?;
    shared_mapping_install::publish(pid, addr, flags, pending, maps)
        .map_err(shared_mapping_install::PublishError::errno)
}

pub(crate) fn relayout<F: Clone + Send + 'static>(
    pid: u32,
    source: u64,
    old_len: usize,
    new_len: usize,
    destination: Option<u64>,
    keep_source: bool,
    maps: &MapSet<F>,
) -> Result<u64, isize> {
    use super::proc_mem;

    if !proc_mem::range_is_mapped(pid, source, old_len) {
        return Err(-EFAULT);
    }
    let region = proc_mem::mmap_region_info(pid, source).ok_or(-EFAULT)?;
    let old_end = source.checked_add(old_len as u64).ok_or(-EINVAL)?;
    if source < region.start || old_end > region.start.saturating_add(region.len as u64) {
        return Err(-EFAULT);
    }
    let mapping = shared_mapping_install::covering(&maps.lock(), source, old_end).ok_or(-EINVAL)?;
    let page_offset = shared_mapping_install::page_offset(&mapping, source).ok_or(-EINVAL)?;
    if keep_source && new_len != old_len {
        return Err(-EINVAL);
    }
    if let Some(target) = destination {
        let new_end = target.checked_add(new_len as u64).ok_or(-EINVAL)?;
        if new_end > source && old_end > target {
            return Err(-EINVAL);
        }
        let moved = reserve_relocation(pid, target, new_len, &mapping, page_offset, maps)?;
        if !keep_source
            && let Err(errno) = shared_mapping_install::withdraw(pid, source, old_len, maps)
        {
            if !matches!(
                shared_mapping_install::withdraw(pid, moved, new_len, maps),
                Ok(Some(_))
            ) {
                proc_mem::page_table_mutation_invariant_fail_stop();
            }
            return Err(errno);
        }
        return Ok(moved);
    }
    match new_len.cmp(&old_len) {
        core::cmp::Ordering::Equal => {}
        core::cmp::Ordering::Less => {
            let tail = source + new_len as u64;
            let len = old_len - new_len;
            // One owner covers the tail: nothing else is left to unmap.
            shared_mapping_install::withdraw(pid, tail, len, maps)?;
        }
        core::cmp::Ordering::Greater => {
            let len = new_len - old_len;
            // Only a wholly vacant tail can grow in place.
            if !proc_mem::range_is_vacant(pid, old_end, len) {
                return Err(-ENOMEM);
            }
            let tail_page = page_offset
                .checked_add(old_len / PAGE_BYTES)
                .ok_or(-EINVAL)?;
            reserve_relocation(pid, old_end, len, &mapping, tail_page, maps)?;
        }
    }
    Ok(source)
}
