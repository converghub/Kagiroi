#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum StorageServiceGateErrorV1 {
    CallerUnavailable,
    ServiceUnavailable,
    CallerNotService,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum StorageServiceGateModeV1 {
    Presence,
    ExactActor,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct StorageServiceContextV1 {
    caller_pid: u32,
    service_pid: u32,
}

fn resolve_storage_service_context_v1(
    caller_pid: Option<u32>,
    service_pid: Option<u32>,
    mode: StorageServiceGateModeV1,
) -> Result<StorageServiceContextV1, StorageServiceGateErrorV1> {
    let caller_pid = caller_pid.ok_or(StorageServiceGateErrorV1::CallerUnavailable)?;
    let service_pid = service_pid.ok_or(StorageServiceGateErrorV1::ServiceUnavailable)?;
    if mode == StorageServiceGateModeV1::ExactActor && caller_pid != service_pid {
        return Err(StorageServiceGateErrorV1::CallerNotService);
    }
    Ok(StorageServiceContextV1 {
        caller_pid,
        service_pid,
    })
}

#[inline]
fn storage_service_context_v1(
    mode: StorageServiceGateModeV1,
) -> Result<StorageServiceContextV1, isize> {
    resolve_storage_service_context_v1(
        crate::proc::current_pid(),
        crate::storage::storage_pid(),
        mode,
    )
    .map_err(|_| -(abi::errno::EPERM as isize))
}

fn sys_exo_namespace_query(pid: u64, out_ptr: u64, out_len: u64) -> isize {
    use abi::errno::EINVAL;
    use abi::namespace::NamespaceConfig;

    if out_ptr == 0 || (out_len as usize) < core::mem::size_of::<NamespaceConfig>() {
        return -EINVAL;
    }
    match crate::namespace::query_config_to_user_v1(pid, crate::proc::current_pid(), |cfg| {
        let bytes = unsafe {
            core::slice::from_raw_parts(
                (cfg as *const NamespaceConfig).cast::<u8>(),
                core::mem::size_of::<NamespaceConfig>(),
            )
        };
        copy_bytes_to_user(out_ptr, bytes).map_err(|_| ())
    }) {
        Ok(()) => 0,
        Err(error) => error.syscall_status(),
    }
}

fn sys_cap_query(pid: u64, out_ptr: u64, capacity: u64) -> isize {
    use crate::cap::table;
    use abi::capability::CapabilityInfoV1;
    use abi::errno::{EINVAL, ENOMEM, ESRCH};

    if out_ptr == 0 || capacity == 0 {
        return -EINVAL;
    }
    let target_pid = if pid == 0 {
        let Some(current_pid) = crate::proc::current_pid() else {
            return -ESRCH;
        };
        current_pid
    } else {
        let Ok(pid) = u32::try_from(pid) else {
            return -EINVAL;
        };
        pid
    };
    if target_pid == 0 {
        return -ESRCH;
    }
    let Ok(capacity) = usize::try_from(capacity) else {
        return -EINVAL;
    };
    let (snapshot, total) = match table::snapshot_owned_v1(target_pid, capacity) {
        Ok(snapshot) => snapshot,
        Err(_) => return -ENOMEM,
    };
    let info_size = core::mem::size_of::<CapabilityInfoV1>();
    for (idx, slot) in snapshot.iter().copied().enumerate() {
        let info = CapabilityInfoV1 {
            res_id: slot.cap.res_id,
            rights: slot.cap.rights,
            namespace: slot.namespace,
            domain: slot.domain,
            reserved: 0,
        };
        let bytes = unsafe {
            core::slice::from_raw_parts((&info as *const CapabilityInfoV1).cast::<u8>(), info_size)
        };
        let Some(dst) = idx
            .checked_mul(info_size)
            .and_then(|offset| out_ptr.checked_add(offset as u64))
        else {
            return -EINVAL;
        };
        if copy_bytes_to_user(dst, bytes).is_err() {
            return -EINVAL;
        }
    }
    total as isize
}

fn sys_storage_namespace_grant(namespace_id: u64, device_mask: u64) -> isize {
    use crate::storage::GrantError;
    use abi::errno::{EINVAL, EPERM};
    use abi::namespace::NamespaceId;

    let context = match storage_service_context_v1(StorageServiceGateModeV1::Presence) {
        Ok(context) => context,
        Err(error) => return error,
    };
    let caller_pid = context.caller_pid;
    let binding = crate::namespace::binding_or_unbound(caller_pid);
    let target_ns = NamespaceId::new(namespace_id as u32);

    if binding.fs.raw() != target_ns.raw() && binding.fs.raw() != NamespaceId::root().raw() {
        return -EPERM;
    }

    if binding.fs.raw() == NamespaceId::root().raw()
        && binding.fs.raw() != target_ns.raw()
        && !crate::namespace::allow_fs_cross(caller_pid)
    {
        return -EPERM;
    }

    match crate::storage::grant_namespace_access(target_ns, device_mask as u32) {
        Ok(()) => 0,
        Err(GrantError::InvalidMask { .. }) => -EINVAL,
    }
}

fn sys_storage_wait_resume_share(slot_ptr: u64, slot_len: u64) -> isize {
    use abi::errno::EINVAL;
    use abi::storage::StorageWaitResumeSlot;

    if slot_ptr == 0 || (slot_len as usize) < core::mem::size_of::<StorageWaitResumeSlot>() {
        return -EINVAL;
    }
    let context = match storage_service_context_v1(StorageServiceGateModeV1::Presence) {
        Ok(context) => context,
        Err(error) => return error,
    };
    crate::storage::register_wait_resume_slot(context.caller_pid, slot_ptr, slot_len as usize);
    0
}

fn sys_storage_dma_attach(device_id: u64, cap_ptr: u64, region_kind: u64) -> isize {
    use crate::cap::resid::ResId;
    use crate::cap::{Capability, Rights};
    use crate::iommu::dma;
    use crate::storage::{self, AttachError, StorageDmaRegionKind};
    use abi::errno::{EINVAL, EPERM};

    if cap_ptr == 0 {
        return -EINVAL;
    }

    let context = match storage_service_context_v1(StorageServiceGateModeV1::ExactActor) {
        Ok(context) => context,
        Err(error) => return error,
    };
    let current_pid = context.caller_pid;

    let mut cap_bytes = [0u8; core::mem::size_of::<Capability>()];
    if copy_bytes_from_user(cap_ptr, &mut cap_bytes).is_err() {
        return -EPERM;
    }
    let cap = unsafe { core::ptr::read_unaligned(cap_bytes.as_ptr().cast::<Capability>()) };
    if !crate::cap::verify(&cap) {
        return -EPERM;
    }
    let rights = Rights::from_bits_truncate(cap.rights);
    if !rights.contains(Rights::R | Rights::W | Rights::M) {
        return -EPERM;
    }
    let res = ResId::new(cap.res_id);
    if res.ty() != dma::DMA_RESOURCE_TYPE {
        return -EINVAL;
    }

    let info = match dma::lookup_region(res) {
        Some(info) => info,
        None => return -EINVAL,
    };
    if info.owner != current_pid
        && info.owner != storage::DISPLAYOS_PID
        && info.owner != storage::ORCHESTRATOROS_PID
    {
        return -EPERM;
    }

    let kind = match StorageDmaRegionKind::from_raw(region_kind as u32) {
        Some(kind) => kind,
        None => return -EINVAL,
    };

    match storage::attach_dma_region(device_id as u16, info.base_pfn, info.page_count, kind) {
        Ok(()) => 0,
        Err(AttachError::DeviceNotFound) | Err(AttachError::InvalidKind) => -EINVAL,
    }
}

fn sys_getpid() -> isize {
    crate::proc::current_pid().unwrap_or(0) as isize
}

fn sys_storage_get_pid() -> isize {
    let Some(pid) = crate::storage::storage_pid() else {
        return 0;
    };
    pid as isize
}
