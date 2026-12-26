use abi::maptx::{MAPTX_OP_MAP, MAPTX_OP_UNMAP, MapTxOpV1, MapTxRejectReasonV1};
use x86_64::VirtAddr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reject {
    pub index: u32,
    pub reason: MapTxRejectReasonV1,
}

pub const MAX_OPS_V1: usize = 4096;

const CANON_LOW_MASK: u64 = 0xFFFF_8000_0000_0000u64;
const PAGE_SIZE: u64 = 4096;
const PERM_MASK_V0: u32 = 0xF; // R|W|X|UC

fn reject(index: usize, reason: MapTxRejectReasonV1) -> Result<(), Reject> {
    Err(Reject {
        index: index as u32,
        reason,
    })
}

fn verify_map_cap(
    pid: u32,
    op: &MapTxOpV1,
    capability_authority: &crate::cap::table::ExactCapabilityMutationAuthorityV1,
) -> Result<(), MapTxRejectReasonV1> {
    use crate::cap::Rights;
    use crate::cap::resid::ResId;
    use crate::exo::Perm;
    use crate::storage::{DISPLAYOS_PID, ORCHESTRATOROS_PID, STORAGEOS_PID};

    let cap = crate::cap::Capability {
        res_id: op.cap_res_id,
        rights: op.cap_rights,
        mac: op.cap_mac,
    };
    let authority = capability_authority
        .authority_for(cap)
        .ok_or(MapTxRejectReasonV1::InvalidCap)?;
    if !crate::cap::verify_with_authority(&cap, authority)
        || !capability_authority.revalidate_capability(cap)
    {
        return Err(MapTxRejectReasonV1::InvalidCap);
    }

    let res = ResId::new(cap.res_id);
    let res_ty = res.ty();
    let is_mmio = res_ty == 0x3;
    if res_ty != 0 && !is_mmio {
        return Err(MapTxRejectReasonV1::Unsupported);
    }

    let owner = authority.meta.owner;
    let owner_allows = match owner {
        owner_pid if owner_pid == pid => true,
        owner_pid if owner_pid == ORCHESTRATOROS_PID => true,
        owner_pid
            if pid == DISPLAYOS_PID
                && (owner_pid == DISPLAYOS_PID || owner_pid == STORAGEOS_PID) =>
        {
            true
        }
        _ => false,
    };
    if !owner_allows {
        return Err(MapTxRejectReasonV1::FrameNotOwned);
    }

    let perm = Perm::from_bits_truncate(op.perm);
    let mut need = Rights::empty();
    if perm.contains(Perm::R) {
        need |= Rights::R;
    }
    if perm.contains(Perm::W) {
        need |= Rights::W;
    }
    if perm.contains(Perm::X) {
        need |= Rights::X;
    }
    if is_mmio {
        need |= Rights::M;
    }

    let have = Rights::from_bits_truncate(cap.rights);
    if !have.contains(need) {
        return Err(MapTxRejectReasonV1::PermEscalation);
    }

    Ok(())
}

pub(crate) fn verify_ops_exact(
    pid: u32,
    ops: &[MapTxOpV1],
    capability_authority: Option<&crate::cap::table::ExactCapabilityMutationAuthorityV1>,
) -> Result<(), Reject> {
    let mut prev_vaddr: Option<u64> = None;

    for (idx, op) in ops.iter().enumerate() {
        let vaddr = op.vaddr;
        if (vaddr & (PAGE_SIZE - 1)) != 0 {
            return reject(idx, MapTxRejectReasonV1::Misaligned);
        }
        if (vaddr & CANON_LOW_MASK) != 0 {
            return reject(idx, MapTxRejectReasonV1::OutOfRange);
        }
        if crate::exo::is_sealed_for_current(vaddr, PAGE_SIZE) {
            return reject(idx, MapTxRejectReasonV1::Sealed);
        }
        if (op.perm & !PERM_MASK_V0) != 0 {
            return reject(idx, MapTxRejectReasonV1::Invalid);
        }

        if let Some(prev) = prev_vaddr {
            if vaddr < prev {
                return reject(idx, MapTxRejectReasonV1::NotSorted);
            }
            if vaddr == prev {
                return reject(idx, MapTxRejectReasonV1::Overlap);
            }
        }
        prev_vaddr = Some(vaddr);

        match op.kind {
            MAPTX_OP_MAP => {
                let Some(capability_authority) = capability_authority else {
                    return reject(idx, MapTxRejectReasonV1::InvalidCap);
                };
                if let Err(reason) = verify_map_cap(pid, op, capability_authority) {
                    return reject(idx, reason);
                }
            }
            MAPTX_OP_UNMAP => {
                // idempotent: unmap absent leaf is allowed; presence check is deferred to apply.
            }
            _ => return reject(idx, MapTxRejectReasonV1::Unsupported),
        }
    }

    Ok(())
}

pub(crate) fn apply_ops_exact(
    pid: u32,
    target_pml4_phys: u64,
    ops: &[MapTxOpV1],
    phys_off: VirtAddr,
    capability_authority: Option<&crate::cap::table::ExactCapabilityMutationAuthorityV1>,
) -> Result<(), Reject> {
    use crate::arch::x86_64::paging::{MapLeafTransactionV1, UnmapLeafOutcome};
    use crate::exo::Perm;
    use x86_64::structures::paging::PageTableFlags;
    use x86_64::{PhysAddr, VirtAddr};

    verify_ops_exact(pid, ops, capability_authority)?;
    if ops.is_empty() {
        return Ok(());
    }

    let mut ranges = alloc::vec::Vec::new();
    ranges.try_reserve_exact(ops.len()).map_err(|_| Reject {
        index: 0,
        reason: MapTxRejectReasonV1::Busy,
    })?;
    ranges.extend(ops.iter().map(|op| (op.vaddr, PAGE_SIZE)));
    let authority =
        crate::arch::x86_64::paging::acquire_live_page_table_mutation_authority_v1(pid, &ranges)
            .map_err(|_| Reject {
                index: 0,
                reason: MapTxRejectReasonV1::Busy,
            })?;
    if authority.root() != target_pml4_phys {
        return reject(0, MapTxRejectReasonV1::Busy);
    }
    let mut allocator = crate::FRAME_ALLOCATOR.lock();
    let frame_allocator = allocator.as_mut().ok_or(Reject {
        index: 0,
        reason: MapTxRejectReasonV1::Busy,
    })?;
    let mut transaction = MapLeafTransactionV1::new(authority, frame_allocator, ops.len())
        .map_err(|_| Reject {
            index: 0,
            reason: MapTxRejectReasonV1::Busy,
        })?;

    for (idx, op) in ops.iter().enumerate() {
        if capability_authority.is_some_and(|authority| !authority.revalidate_all()) {
            return reject(idx, MapTxRejectReasonV1::InvalidCap);
        }
        match op.kind {
            MAPTX_OP_MAP => {
                let Some(capability_authority) = capability_authority else {
                    return reject(idx, MapTxRejectReasonV1::InvalidCap);
                };
                let cap = crate::cap::Capability {
                    res_id: op.cap_res_id,
                    rights: op.cap_rights,
                    mac: op.cap_mac,
                };
                let perm = Perm::from_bits_truncate(op.perm);
                let resource_authority = capability_authority.authority_for(cap).ok_or(Reject {
                    index: idx as u32,
                    reason: MapTxRejectReasonV1::InvalidCap,
                })?;
                let pfn =
                    crate::exo::validate_page_map_cap_exact(&cap, pid, perm, resource_authority)
                        .map_err(|error| Reject {
                            index: idx as u32,
                            reason: match error {
                                crate::exo::ExoErr::Busy => MapTxRejectReasonV1::Busy,
                                crate::exo::ExoErr::Perm => MapTxRejectReasonV1::InvalidCap,
                                crate::exo::ExoErr::Access => MapTxRejectReasonV1::PermEscalation,
                                crate::exo::ExoErr::NotFound => MapTxRejectReasonV1::Invalid,
                            },
                        })?;
                let mut flags = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
                if perm.contains(Perm::W) {
                    flags |= PageTableFlags::WRITABLE;
                }
                if !perm.contains(Perm::X) {
                    flags |= PageTableFlags::NO_EXECUTE;
                }
                if perm.contains(Perm::UC) {
                    flags |= PageTableFlags::NO_CACHE | PageTableFlags::WRITE_THROUGH;
                } else if crate::exo::is_framebuffer_pfn(pfn) {
                    flags |= PageTableFlags::WRITE_THROUGH;
                }
                let mapped = unsafe {
                    transaction.replace_leaf(
                        PhysAddr::new(target_pml4_phys),
                        VirtAddr::new_truncate(op.vaddr),
                        PhysAddr::new(u64::from(pfn) << 12),
                        phys_off,
                        flags,
                    )
                };
                if !mapped {
                    return reject(idx, MapTxRejectReasonV1::Busy);
                }
            }
            MAPTX_OP_UNMAP => unsafe {
                let out = transaction.unmap_leaf(
                    PhysAddr::new(target_pml4_phys),
                    VirtAddr::new_truncate(op.vaddr),
                    phys_off,
                );
                if out == UnmapLeafOutcome::HugePage {
                    return reject(idx, MapTxRejectReasonV1::HugePage);
                }
                if out == UnmapLeafOutcome::Busy {
                    return reject(idx, MapTxRejectReasonV1::Busy);
                }
            },
            _ => return reject(idx, MapTxRejectReasonV1::Unsupported),
        }
    }

    if capability_authority.is_some_and(|authority| !authority.revalidate_all()) {
        return reject(0, MapTxRejectReasonV1::InvalidCap);
    }
    let receipt = transaction.commit();
    if receipt.root() != target_pml4_phys
        || receipt.page_count() > ops.len() as u32
        || (receipt.page_count() != 0 && receipt.first_sequence() == 0)
    {
        panic!("pt_commit exact batch produced an invalid shootdown receipt");
    }
    Ok(())
}
