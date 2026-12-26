//! Protect a window of an owned file backing. A client keeps the source
//! description and its lender's reference for the life of the mapping.
use super::{
    page_backing::PAGE_BYTES, shared_mapping_install, shared_mapping_owner::SharedMappingOwnerV1,
    shared_object::SharedObject,
};
use crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1;
use crate::storage::service_file::ServiceFile;
use crate::sync::Mutex;
use abi::errno::{EINVAL, ENODEV, ESTALE};
use abi::linux_workspace::{self as wire, WorkspaceIdentity};
use alloc::{sync::Arc, vec::Vec};

pub(crate) struct Span {
    pub(crate) address: u64,
    pub(crate) offset: usize,
    pub(crate) len: usize,
    pub(crate) prot: u32,
    pub(crate) max_prot: u32,
}

pub(crate) struct Loan<F> {
    _description: Arc<F>,
    _reference: Arc<()>,
}

impl<F> Clone for Loan<F> {
    fn clone(&self) -> Self {
        Self {
            _description: self._description.clone(),
            _reference: self._reference.clone(),
        }
    }
}

impl<F> Loan<F> {
    pub(crate) fn new(description: Arc<F>, reference: Arc<()>) -> Self {
        Self {
            _description: description,
            _reference: reference,
        }
    }
}

type Backing<F> = Arc<Mutex<SharedObject<F>>>;
type Maps<F> = Arc<Mutex<Vec<SharedMappingOwnerV1<SharedObject<F>>>>>;

pub(crate) fn map<F: Clone + Send + 'static>(
    origin: ProcExecutionAddressIdentityV1,
    maps: &Maps<F>,
    object: Backing<F>,
    span: Span,
    loan: Option<F>,
) -> Result<u64, isize> {
    let len = span
        .len
        .checked_next_multiple_of(PAGE_BYTES)
        .ok_or(-EINVAL)?;
    if len == 0 || span.offset % PAGE_BYTES != 0 || span.prot & !span.max_prot != 0 {
        return Err(-EINVAL);
    }
    let page = span.offset / PAGE_BYTES;
    let mut pending = SharedMappingOwnerV1::try_new_alias(0, len, span.prot, object, page)
        .map_err(shared_mapping_install::owner_errno)?;
    pending.max_prot = span.max_prot;
    pending.file = loan;
    shared_mapping_install::map_backing_alias(origin, span.address, pending, maps)
}

pub(crate) fn unmap_exact<F: Clone + Send + 'static>(
    pid: u32,
    maps: &Maps<F>,
    object: &Backing<F>,
    address: u64,
    len: usize,
) -> Result<(), isize> {
    let end = address.checked_add(len as u64).ok_or(-ESTALE)?;
    let held = shared_mapping_install::covering(&maps.lock(), address, end).ok_or(-ESTALE)?;
    if held.start != address || held.len != len || !Arc::ptr_eq(&held.obj, object) {
        return Err(-ESTALE);
    }
    unmap(pid, maps, address, len)
}

/// The service's own mappings carry no client description. Client roots
/// retain their loans and are not included in this retirement.
pub(crate) fn reclaim_server_views<F: Clone + Send + 'static>(
    pid: u32,
    maps: &Maps<F>,
    object: &Backing<F>,
) -> Result<(), isize> {
    loop {
        let next = maps
            .lock()
            .iter()
            .find(|mapping| mapping.file.is_none() && Arc::ptr_eq(&mapping.obj, object))
            .map(|mapping| (mapping.start, mapping.len));
        let Some((address, len)) = next else {
            return Ok(());
        };
        unmap(pid, maps, address, len)?;
    }
}

fn unmap<F: Clone + Send + 'static>(
    pid: u32,
    maps: &Maps<F>,
    address: u64,
    len: usize,
) -> Result<(), isize> {
    shared_mapping_install::withdraw(pid, address, len, maps).map(drop)
}

/// A bound server can reserve, map or revoke only its own file backing.
pub(crate) fn control(
    server: u32,
    scope: WorkspaceIdentity,
    object: Backing<Loan<ServiceFile>>,
    op: u64,
    (arg, length): (u64, u64),
    maps_for: impl FnOnce(u32) -> Maps<Loan<ServiceFile>>,
    remove: impl FnOnce() -> Result<(), isize>,
) -> Result<isize, isize> {
    if object.lock().scope() != Some(scope) {
        return Err(-ESTALE);
    }
    match op {
        wire::MAP_SHARED_BACKING => {
            let len = usize::try_from(length).map_err(|_| -EINVAL)?;
            let offset = usize::try_from(arg).map_err(|_| -EINVAL)?;
            const PAGES: usize = wire::DISK_WORKSPACE_BYTES.div_ceil(PAGE_BYTES);
            object.lock().reserve_extent(offset, len, PAGES)?;
            let origin =
                crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(
                    server,
                )
                .ok_or(-ESTALE)?;
            const RW: u32 = abi::linux_memory::PROT_READ | abi::linux_memory::PROT_WRITE;
            let span = Span {
                address: 0,
                offset,
                len,
                prot: RW,
                max_prot: RW,
            };
            map(origin, &maps_for(server), object, span, None).map(|address| address as isize)
        }
        wire::UNMAP_SHARED_BACKING => {
            let len = usize::try_from(length).map_err(|_| -EINVAL)?;
            unmap_exact(server, &maps_for(server), &object, arg, len)?;
            Ok(0)
        }
        wire::DROP_SHARED_BACKING if arg | length == 0 => {
            reclaim_server_views(server, &maps_for(server), &object)?;
            remove().map(|()| 0)
        }
        wire::QUIESCE_SHARED_BACKING | wire::RESUME_SHARED_BACKING if arg | length == 0 => object
            .lock()
            .set_lending(op == wire::RESUME_SHARED_BACKING)
            .map(isize::from),
        _ => Err(-EINVAL),
    }
}

/// Lend pages only for the retained descriptor's exact regular inode and
/// the live server attachment selected by the caller's protection domain.
pub(crate) fn lend(
    origin: ProcExecutionAddressIdentityV1,
    scope: WorkspaceIdentity,
    span: Span,
    file: Arc<ServiceFile>,
    backing: impl FnOnce() -> Result<Backing<Loan<ServiceFile>>, isize>,
    maps_for: impl FnOnce(u32) -> Maps<Loan<ServiceFile>>,
) -> Result<u64, isize> {
    let inode = file
        .regular_inode
        .filter(|inode| *inode != 0)
        .ok_or(-ENODEV)?;
    let object = backing()?;
    if object.lock().scope() != Some(scope) {
        return Err(-ESTALE);
    }
    let alias = object.lock().retain_lending(inode)?;
    let maps = maps_for(origin.pid);
    map(origin, &maps, object, span, Some(Loan::new(file, alias)))
}
