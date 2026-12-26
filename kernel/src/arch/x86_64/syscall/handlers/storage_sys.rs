use super::copy_bytes_from_user;
use crate::serial_println;
use crate::storage;
use abi::errno::{EINVAL, EPERM};
use abi::namespace::NamespaceId;
use abi::storage::StorageWaitResumeSlot;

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
) -> Result<StorageServiceContextV1, usize> {
    resolve_storage_service_context_v1(
        crate::proc::current_pid(),
        storage::storage_pid(),
        mode,
    )
    .map_err(|_| (-EPERM) as usize)
}

pub(crate) fn sys_storage_namespace_grant(
    namespace_id: usize,
    device_mask: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    use crate::namespace;
    use storage::GrantError;

    let context = match storage_service_context_v1(StorageServiceGateModeV1::Presence) {
        Ok(context) => context,
        Err(error) => return error,
    };
    let caller_pid = context.caller_pid;
    let binding = namespace::binding_or_unbound(caller_pid);
    let target_ns = NamespaceId::new(namespace_id as u32);

    // 呼び出し元が対象 namespace (または root) を所有しているか確認
    if binding.fs.raw() != target_ns.raw() && binding.fs.raw() != NamespaceId::root().raw() {
        serial_println!(
            "[STORAGE] namespace_grant denied pid={} ns=0x{:x} current_fs=0x{:x}",
            caller_pid,
            target_ns.raw(),
            binding.fs.raw()
        );
        return (-EPERM) as usize;
    }

    if binding.fs.raw() == NamespaceId::root().raw()
        && binding.fs.raw() != target_ns.raw()
        && !crate::namespace::allow_fs_cross(caller_pid)
    {
        serial_println!(
            "[STORAGE] namespace_grant denied by ns_acl pid={} ns=0x{:x}",
            caller_pid,
            target_ns.raw()
        );
        return (-EPERM) as usize;
    }

    match storage::grant_namespace_access(target_ns, device_mask as u32) {
        Ok(()) => {
            serial_println!(
                "[STORAGE] namespace grant ns=0x{:x} mask=0x{:x} pid={}",
                target_ns.raw(),
                device_mask,
                caller_pid
            );
            0
        }
        Err(GrantError::InvalidMask { device_count }) => {
            serial_println!(
                "[STORAGE] namespace grant invalid mask ns=0x{:x} mask=0x{:x} devices={}",
                target_ns.raw(),
                device_mask,
                device_count
            );
            (-EINVAL) as usize
        }
    }
}





pub(crate) fn sys_storage_wait_resume_share(
    slot_ptr: usize,
    slot_len: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    use abi::errno::EINVAL;
    if slot_ptr == 0 || slot_len < core::mem::size_of::<StorageWaitResumeSlot>() {
        return (-EINVAL) as usize;
    }
    let context = match storage_service_context_v1(StorageServiceGateModeV1::Presence) {
        Ok(context) => context,
        Err(error) => return error,
    };
    storage::register_wait_resume_slot(context.caller_pid, slot_ptr as u64, slot_len);
    0
}


pub(crate) fn sys_storage_dma_attach(
    device_id: usize,
    cap_ptr: usize,
    region_kind: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    use crate::cap::resid::ResId;
    use crate::cap::{Capability, Rights};
    use crate::iommu::dma;
    use crate::storage::{self, AttachError, StorageDmaRegionKind};
    use abi::errno::{EINVAL, EPERM};

    if cap_ptr == 0 {
        return (-EINVAL) as usize;
    }

    let context = match storage_service_context_v1(StorageServiceGateModeV1::ExactActor) {
        Ok(context) => context,
        Err(error) => return error,
    };
    let current_pid = context.caller_pid;

    let Some(boot_info) = crate::BOOT_INFO.get() else {
        return (-EINVAL) as usize;
    };
    let phys_off = x86_64::VirtAddr::new(boot_info.physical_memory_offset);
    let mut cap_bytes = [0u8; core::mem::size_of::<Capability>()];
    if copy_bytes_from_user(phys_off, cap_ptr, 0, &mut cap_bytes).is_err() {
        return (-EPERM) as usize;
    }
    let cap = unsafe { core::ptr::read_unaligned(cap_bytes.as_ptr().cast::<Capability>()) };
    if !crate::cap::verify(&cap) {
        return (-EPERM) as usize;
    }
    let Some(rights) = Rights::from_bits(cap.rights) else {
        return (-EPERM) as usize;
    };
    if !rights.contains(Rights::R | Rights::W | Rights::M) {
        return (-EPERM) as usize;
    }

    let res = ResId::new(cap.res_id);
    if res.ty() != dma::DMA_RESOURCE_TYPE {
        return (-EINVAL) as usize;
    }

    let info = match dma::lookup_region(res) {
        Some(info) => info,
        None => return (-EINVAL) as usize,
    };

    if info.owner != current_pid
        && info.owner != storage::DISPLAYOS_PID
        && info.owner != storage::ORCHESTRATOROS_PID
    {
        return (-EPERM) as usize;
    }

    let kind = match StorageDmaRegionKind::from_raw(region_kind as u32) {
        Some(kind) => kind,
        None => return (-EINVAL) as usize,
    };

    match storage::attach_dma_region(device_id as u16, info.base_pfn, info.page_count, kind) {
        Ok(()) => 0,
        Err(AttachError::DeviceNotFound) | Err(AttachError::InvalidKind) => (-EINVAL) as usize,
    }
}



pub(crate) fn sys_storage_get_pid(
    _: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    let Some(pid) = storage::storage_pid() else {
        return 0;
    };
    let table = crate::proc::PROC_TABLE.lock();
    let Some(entry) = table.get_opt(pid) else {
        return 0;
    };
    if entry.cr3_phys == 0 {
        return 0;
    }
    pid as usize
}
