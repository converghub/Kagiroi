//! Borrow the immutable extent filled by the LinuxCompat boot packer.

#[cfg(kagiroi_external_boot_archive)]
#[used]
#[unsafe(link_section = ".kagiroi_boot_archive_extent")]
static BOUND_ARCHIVE: [u8; abi::boot_archive::EXTENT_BYTES] =
    *include_bytes!(concat!(env!("OUT_DIR"), "/boot-archive-extent.bin"));

pub(crate) fn archive() -> &'static [u8] {
    unsafe extern "C" {
        static __kagiroi_guest_rootfs: u8;
        static __kagiroi_guest_rootfs_end: u8;
    }
    let start = &raw const __kagiroi_guest_rootfs;
    let end = &raw const __kagiroi_guest_rootfs_end;
    let len = (end as usize)
        .checked_sub(start as usize)
        .filter(|len| *len <= isize::MAX as usize)
        .expect("invalid LinuxCompat boot archive extent");
    // SAFETY: the loader fills exactly this reserved extent in kernel-only
    // boot memory. BSS initialization and the allocator exclude it.
    unsafe { core::slice::from_raw_parts(start, len) }
}

/// The boot packer's compiled projection of the same immutable bytes.
#[cfg(kagiroi_linux_personality_active)]
pub(crate) const CATALOG: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/boot-archive-catalog.bin"));

/// Only the native LinuxCompat member of the original boot pair may receive
/// the archive input. A later forward binding alone cannot confer custody.
#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn select_member(
    pid: u32,
    source: u64,
) -> Result<
    (
        crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1,
        &'static [u8],
    ),
    isize,
> {
    use crate::proc::execution_address_identity::proc_execution_address_identity_for_pid;
    use crate::proc::unpublished_generation::current_execution_generation_record_observation_for_pid_exact;
    use abi::boot_view as wire;
    use abi::errno::{EINVAL, ENOSYS, EPERM};

    let record =
        current_execution_generation_record_observation_for_pid_exact(pid).ok_or(-EPERM)?;
    let [owner, orchestrator] = record.ordered_pair_identities_exact().ok_or(-EPERM)?;
    let origin = proc_execution_address_identity_for_pid(pid).ok_or(-EPERM)?;
    if owner.full_pid() != pid
        || orchestrator.full_pid() != crate::storage::ORCHESTRATOROS_PID
        || owner.root() != origin.root
        || !crate::proc::aarch_initial_generation_pair_execution_gate_allows_exact_v1(pid, record)
    {
        return Err(-EPERM);
    }
    let lifecycle = crate::protected_endpoint::with_production_execution_lifecycle_binding_for_endpoint_exact_v1(
        pid,
        |binding| {
            binding.endpoint_root == origin.root
                && binding.endpoint_address_revision == origin.address_revision
        },
    )
    .map_err(|_| -EPERM)?;
    if !lifecycle {
        return Err(-EPERM);
    }
    if source == wire::ARCHIVE_MEMBER_CATALOG_V2 {
        Ok((origin, CATALOG))
    } else {
        static VERIFIED: spin::Once<abi::boot_archive::Catalog<'static>> = spin::Once::new();
        let bytes = archive();
        let catalog = VERIFIED.try_call_once(|| {
            abi::boot_archive::Catalog::new(CATALOG, bytes.len()).ok_or(-ENOSYS)
        })?;
        let slot = u32::try_from(source - 1).map_err(|_| -EINVAL)?;
        let member = catalog.archived_member(slot, bytes).ok_or(-EINVAL)?;
        Ok((origin, member))
    }
}

#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn map_member(
    origin: crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1,
    bytes: &'static [u8],
    offset: u64,
    count: u64,
) -> Result<isize, isize> {
    use abi::boot_view as wire;
    use abi::errno::EINVAL;

    if offset | count == 0 {
        return isize::try_from(bytes.len()).map_err(|_| -EINVAL);
    }
    let start = usize::try_from(offset).map_err(|_| -EINVAL)?;
    let length = usize::try_from(count)
        .ok()
        .filter(|n| (1..=wire::MAX_ARCHIVE_WINDOW_BYTES_V3).contains(n))
        .ok_or(-EINVAL)?;
    let end = start.checked_add(length).ok_or(-EINVAL)?;
    // Give the mapping only this exact slice. The memory owner zero-fills
    // its final page beyond EOF; adjacent archive members cannot be read.
    let range = bytes.get(start..end).ok_or(-EINVAL)?;
    crate::memory::proc_mem::map_shared_read_only_file(
        origin,
        0,
        length,
        abi::linux_memory::PROT_READ,
        range,
        0,
        false,
    )
    .map(|address| address as isize)
    .map_err(|errno| -errno)
}
