use crate::sync::{Mutex, MutexGuard};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crate::arch::aarch64::paging::{PERM_R, PERM_UC, PERM_W, PERM_X};
use crate::cap::res_table::{
    RES_TABLE_SIZE, ResGroupExitDependencyWitnessV1, ResGroupExitReservation,
    ResGroupExitReservationBegin, ResGroupExitResourceWitness, ResGroupExitTerminalAction,
};
use crate::cap::resid::ResId;
#[cfg(any(test, kagiroi_linux_personality_active))]
use crate::memory::image_copy::page_bytes_are_all_zero;
use crate::memory::mapping_lease::MappingMutationAuthority;
use abi::errno::{EBUSY, EINVAL, ENOMEM, ENOSYS, EPERM};

const PAGE_SIZE: u64 = 4096;
const MMAP_ALIGN: u64 = PAGE_SIZE; // Linux VM mmap granule (4KiB)
const PROC_MEM_TRACE_ENABLED: bool = option_env!("KAGIROI_PROC_MEM_TRACE").is_some();

const MAP_SHARED: u32 = 0x01;
const MAP_SHARED_VALIDATE: u32 = 0x03;
const MAP_FIXED: u32 = 0x10;
const MAP_POPULATE: u32 = 0x8000;
const LOW_USER_LIMIT: u64 = 0x4000_0000;
const LOW_USER_BLOCK_SIZE: u64 = 0x20_0000;

type Errno = isize;

#[cfg(any(test, kagiroi_linux_personality_active))]
#[path = "aarch64_image_replacement.rs"]
mod image_replacement;
#[cfg(any(test, kagiroi_linux_personality_active))]
#[cfg(feature = "image-fill-diagnostic")]
pub(crate) use image_replacement::fill_diagnostic;
#[cfg(any(test, kagiroi_linux_personality_active))]
pub(crate) use image_replacement::{
    AarchImageReplacementMemoryBuilderV1, AarchPreparedImageMemoryReplacementV1,
    AarchRetiredImageMemoryTerminalV1,
};

#[path = "aarch64_physical_fence.rs"]
mod physical_fence;
#[allow(
    unused_imports,
    reason = "one-shot diagnostic probe resource caller is next; no BME caller exists yet"
)]
pub(crate) use physical_fence::{
    ActiveFrameFenceV1, EndpointMmioPairMutationBorrowV1, ExactFrameFencePairAuthorityV1,
    KnownActivationDeviceFenceRetiredV2, KnownProbeFenceRetiredV1, OwnedPhysicalFenceFrameV1,
    retire_activation_device_fence_v2, retire_probe_frame_fence_v1,
};

static PROC_MEM_TRACE_COUNT: AtomicU32 = AtomicU32::new(0);

#[inline]
fn proc_mem_trace_should_log() -> bool {
    if !PROC_MEM_TRACE_ENABLED {
        return false;
    }
    PROC_MEM_TRACE_COUNT.fetch_add(1, Ordering::Relaxed) < proc_mem_trace_limit()
}

#[inline]
fn proc_mem_trace_limit() -> u32 {
    option_env!("KAGIROI_PROC_MEM_TRACE_LIMIT")
        .and_then(parse_u32_env)
        .filter(|limit| *limit > 0)
        .unwrap_or(4096)
}

fn parse_u32_env(raw: &str) -> Option<u32> {
    if raw.is_empty() {
        return None;
    }
    let mut value = 0u32;
    for byte in raw.as_bytes().iter().copied() {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value
            .checked_mul(10)?
            .checked_add(u32::from(byte.saturating_sub(b'0')))?;
    }
    Some(value)
}

pub mod maptx {
    use abi::maptx::{MAPTX_OP_MAP, MAPTX_OP_UNMAP, MapTxOpV1, MapTxRejectReasonV1};

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Reject {
        pub index: u32,
        pub reason: MapTxRejectReasonV1,
    }

    pub const MAX_OPS_V1: usize = 4096;

    const PERM_MASK_V0: u32 = super::PERM_R | super::PERM_W | super::PERM_X | super::PERM_UC;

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
        use crate::storage::{DISPLAYOS_PID, ORCHESTRATOROS_PID};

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

        let rights = Rights::from_bits_truncate(cap.rights);
        let is_shared_rw_d = !is_mmio
            && rights.contains(Rights::R | Rights::W | Rights::D)
            && !crate::iommu::dma::is_registered_dma_pfn(res.payload());
        let owner = authority.meta.owner;
        if !is_shared_rw_d && owner != pid && owner != DISPLAYOS_PID && owner != ORCHESTRATOROS_PID
        {
            return Err(MapTxRejectReasonV1::FrameNotOwned);
        }

        let mut need = Rights::empty();
        if (op.perm & super::PERM_R) != 0 {
            need |= Rights::R;
        }
        if (op.perm & super::PERM_W) != 0 {
            need |= Rights::W;
        }
        if (op.perm & super::PERM_X) != 0 {
            need |= Rights::X;
        }
        if is_mmio {
            need |= Rights::M;
        }
        if !rights.contains(need) {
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
            if (vaddr & (super::PAGE_SIZE - 1)) != 0 {
                return reject(idx, MapTxRejectReasonV1::Misaligned);
            }
            if !crate::arch::aarch64::paging::is_userhi12_uva(vaddr) {
                return reject(idx, MapTxRejectReasonV1::OutOfRange);
            }
            if crate::exo::is_sealed_for_current(vaddr, super::PAGE_SIZE) {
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
                MAPTX_OP_UNMAP => {}
                _ => return reject(idx, MapTxRejectReasonV1::Unsupported),
            }
        }
        Ok(())
    }

    pub(crate) fn apply_ops_exact(
        pid: u32,
        _target_pml4_phys: u64,
        ops: &[MapTxOpV1],
        _phys_off: u64,
        address_authority: &super::ExactPageTableMutationAuthorityV1,
        capability_authority: Option<&crate::cap::table::ExactCapabilityMutationAuthorityV1>,
    ) -> Result<(), Reject> {
        verify_ops_exact(pid, ops, capability_authority)?;
        if ops.is_empty() || ops.len() > MAX_OPS_V1 {
            return reject(0, MapTxRejectReasonV1::Invalid);
        }
        if address_authority.pid() != pid || !address_authority.revalidate() {
            return reject(0, MapTxRejectReasonV1::Busy);
        }
        let root = address_authority.root();
        if _target_pml4_phys != 0
            && crate::arch::aarch64::paging::ttbr_base(_target_pml4_phys) != root
        {
            return reject(0, MapTxRejectReasonV1::Invalid);
        }
        if ops
            .iter()
            .any(|op| !address_authority.permits(pid, op.vaddr, super::PAGE_SIZE))
        {
            return reject(0, MapTxRejectReasonV1::Sealed);
        }
        let context = address_authority.context();
        let mutation = address_authority.mutation();
        verify_ops_exact(pid, ops, capability_authority)?;

        let mapping_pid = super::shared_owner_for_pid(pid);
        let mut dependencies = super::PreparedMappingResourceDependencyMutationV1::prepare();
        let mut proc_mem = super::PROC_MEM.lock();
        let record = proc_mem.ensure(pid).ok_or(Reject {
            index: 0,
            reason: MapTxRejectReasonV1::Invalid,
        })?;
        for (index, op) in ops.iter().enumerate() {
            if super::reject_endpoint_mmio_overlap(record, op.vaddr, super::PAGE_SIZE).is_err() {
                return reject(index, MapTxRejectReasonV1::Sealed);
            }
        }
        let mut next_record = record
            .try_clone_for_mapping_transaction()
            .map_err(|_| Reject {
                index: 0,
                reason: MapTxRejectReasonV1::Busy,
            })?;
        next_record
            .reserve_page_backings(ops.len())
            .map_err(|_| Reject {
                index: 0,
                reason: MapTxRejectReasonV1::Busy,
            })?;

        let mut transaction =
            super::AddressSpaceMappingTransactionV1::prepare(address_authority, ops.len())
                .map_err(|_| Reject {
                    index: 0,
                    reason: MapTxRejectReasonV1::Busy,
                })?;

        // Complete every fallible receipt and descriptor preflight before the
        // first PTE write. `record` remains unchanged until the entire suffix
        // commits, so a preflight rejection is mutation-zero.
        for (idx, op) in ops.iter().enumerate() {
            if !address_authority.revalidate()
                || capability_authority.is_some_and(|authority| !authority.revalidate_all())
            {
                return Err(Reject {
                    index: idx as u32,
                    reason: MapTxRejectReasonV1::InvalidCap,
                });
            }
            let before = unsafe {
                let before = crate::arch::aarch64::paging::read_user_page_desc_4k_in_context(
                    context, op.vaddr, mutation,
                );
                before
            }
            .map_err(|error| Reject {
                index: idx as u32,
                reason: if error == crate::memory::mapping_lease::MappingLeaseKernelError::Busy {
                    MapTxRejectReasonV1::Sealed
                } else {
                    MapTxRejectReasonV1::Invalid
                },
            })?;
            let before_receipt = next_record.page_backing(op.vaddr);
            match (before, before_receipt) {
                (Some(desc), Some(receipt))
                    if receipt.physical == desc & 0x0000_FFFF_FFFF_F000
                        && super::backing_resource_witness_matches(
                            receipt.physical,
                            receipt.resource,
                        ) => {}
                (None, None) => {}
                _ => {
                    return Err(Reject {
                        index: idx as u32,
                        reason: MapTxRejectReasonV1::Busy,
                    });
                }
            }
            match op.kind {
                MAPTX_OP_MAP => {
                    if before_receipt.is_some_and(|receipt| {
                        receipt.backing_ownership
                            != super::MappingBackingOwnership::ExternalBorrowed
                    }) {
                        return Err(Reject {
                            index: idx as u32,
                            reason: MapTxRejectReasonV1::Busy,
                        });
                    }
                    let Some(capability_authority) = capability_authority else {
                        return Err(Reject {
                            index: idx as u32,
                            reason: MapTxRejectReasonV1::InvalidCap,
                        });
                    };
                    let res = crate::cap::resid::ResId::new(op.cap_res_id);
                    let authority =
                        capability_authority
                            .authority_for_resource(res)
                            .ok_or(Reject {
                                index: idx as u32,
                                reason: MapTxRejectReasonV1::InvalidCap,
                            })?;
                    let resource_witness =
                        super::BackingResourceWitness::from_authority(res, authority);
                    if !capability_authority.revalidate_resource(res) {
                        return Err(Reject {
                            index: idx as u32,
                            reason: MapTxRejectReasonV1::InvalidCap,
                        });
                    }
                    dependencies
                        .stage_map(mapping_pid, op.vaddr, resource_witness)
                        .map_err(|_| Reject {
                            index: idx as u32,
                            reason: MapTxRejectReasonV1::Busy,
                        })?;
                    let mut ceiling = capability_authority
                        .mapping_permissions_for_resource(res)
                        .ok_or(Reject {
                            index: idx as u32,
                            reason: MapTxRejectReasonV1::InvalidCap,
                        })?;
                    let requested = if crate::iommu::dma::is_registered_dma_pfn(res.payload()) {
                        ceiling &= !super::PERM_X;
                        op.perm & !super::PERM_X
                    } else {
                        op.perm
                    };
                    if requested & 7 & !ceiling != 0 {
                        return Err(Reject {
                            index: idx as u32,
                            reason: MapTxRejectReasonV1::InvalidCap,
                        });
                    }
                    next_record
                        .replace_external_page_backing_with_ceiling(
                            op.vaddr,
                            (res.payload() as u64) << 12,
                            resource_witness,
                            ceiling,
                        )
                        .map_err(|_| Reject {
                            index: idx as u32,
                            reason: MapTxRejectReasonV1::Busy,
                        })?;
                }
                MAPTX_OP_UNMAP => {
                    if before_receipt.is_some_and(|receipt| {
                        receipt.backing_ownership
                            != super::MappingBackingOwnership::ExternalBorrowed
                    }) {
                        return Err(Reject {
                            index: idx as u32,
                            reason: MapTxRejectReasonV1::Busy,
                        });
                    }
                    if let Some(resource) = before_receipt.and_then(|receipt| receipt.resource) {
                        dependencies
                            .stage_unmap(mapping_pid, op.vaddr, resource)
                            .map_err(|_| Reject {
                                index: idx as u32,
                                reason: MapTxRejectReasonV1::Busy,
                            })?;
                    }
                    let _ = next_record.take_page_backing(op.vaddr);
                }
                _ => {
                    return Err(Reject {
                        index: idx as u32,
                        reason: MapTxRejectReasonV1::Unsupported,
                    });
                }
            }
            let after = match op.kind {
                MAPTX_OP_MAP => {
                    let res = crate::cap::resid::ResId::new(op.cap_res_id);
                    let mut perm = op.perm;
                    if crate::iommu::dma::is_registered_dma_pfn(res.payload()) {
                        perm &= !super::PERM_X;
                    }
                    Some(
                        crate::arch::aarch64::paging::userhi12_page_desc_4k(
                            (res.payload() as u64) << 12,
                            perm,
                            res.ty() == 0x3,
                        )
                        .map_err(|_| Reject {
                            index: idx as u32,
                            reason: MapTxRejectReasonV1::Invalid,
                        })?,
                    )
                }
                MAPTX_OP_UNMAP => None,
                _ => unreachable!(),
            };
            transaction
                .stage_leaf(op.vaddr, before, after)
                .map_err(|_| Reject {
                    index: idx as u32,
                    reason: MapTxRejectReasonV1::Busy,
                })?;
        }
        if !address_authority.revalidate()
            || capability_authority.is_some_and(|authority| !authority.revalidate_all())
        {
            return Err(Reject {
                index: 0,
                reason: MapTxRejectReasonV1::InvalidCap,
            });
        }
        transaction.apply().map_err(|_| Reject {
            index: 0,
            reason: MapTxRejectReasonV1::Busy,
        })?;
        if !address_authority.revalidate()
            || capability_authority.is_some_and(|authority| !authority.revalidate_all())
        {
            super::page_table_mutation_invariant_fail_stop();
        }
        *record = next_record;
        transaction.commit();
        dependencies.commit_after_tlbi_infallible();
        Ok(())
    }
}

pub mod reclaim {
    use crate::storage::DISPLAYOS_PID;
    use crate::sync::Mutex;
    use abi::reclaim::{
        ExoReclaimReleaseV1, ExoReclaimRequestV1, REQUEST_VERSION_V1, STATUS_DEFER, STATUS_PARTIAL,
    };
    use alloc::vec::Vec;
    use core::cmp::max;
    use core::sync::atomic::{AtomicU32, AtomicU64, Ordering as AtomicOrdering};

    #[derive(Debug)]
    pub enum PollError {
        NoRequest,
    }

    #[derive(Debug)]
    pub enum ReleaseError {
        NoSession,
        InvalidSession,
        InvalidResource,
        NotOwner,
        Busy,
    }

    #[derive(Debug)]
    pub enum StatusError {
        NoSession,
        InvalidSession,
        Busy,
    }

    const DEFAULT_TARGET_PAGES: u32 = 16;
    const DEADLINE_SOFT_USEC: u32 = 300_000;
    const DEADLINE_HARD_USEC: u32 = 150_000;
    const MAX_TARGET_PAGES: u32 = 1024;
    const HARD_WATERMARK_PCT: u64 = 2;
    const MIN_FREE_HARD_PAGES: u64 = 64;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Session {
        session_id: u32,
        pressure: u16,
        target_pages: u32,
        deadline_usec: u32,
        released_pages: u32,
        issued: bool,
        release_in_progress: bool,
    }

    impl Session {
        fn to_request(self) -> ExoReclaimRequestV1 {
            ExoReclaimRequestV1 {
                version: REQUEST_VERSION_V1,
                pressure: self.pressure,
                session_id: self.session_id,
                target_pages: self.target_pages,
                deadline_usec: self.deadline_usec,
                reserved: 0,
            }
        }
    }

    struct ReclaimManager {
        session: Option<Session>,
    }

    impl ReclaimManager {
        const fn new() -> Self {
            Self { session: None }
        }

        #[cfg(feature = "force-reclaim")]
        fn ensure_force_session(&mut self) {
            if self.session.is_some() {
                return;
            }
            let session = Session {
                session_id: next_session_id(),
                pressure: abi::reclaim::PRESSURE_HARD,
                target_pages: DEFAULT_TARGET_PAGES,
                deadline_usec: DEADLINE_HARD_USEC,
                released_pages: 0,
                issued: false,
                release_in_progress: false,
            };
            crate::serial_println!(
                "[RECLAIM] force session id={} target={} pressure=hard",
                session.session_id,
                session.target_pages
            );
            notify_reclaim(&session);
            self.session = Some(session);
        }

        #[cfg(not(feature = "force-reclaim"))]
        fn ensure_force_session(&mut self) {}

        fn ensure_session(&mut self, hint: PressureHint, reason: &'static str) {
            match self.session.as_mut() {
                None => {
                    let session = Session {
                        session_id: next_session_id(),
                        pressure: hint.pressure,
                        target_pages: hint.target_pages,
                        deadline_usec: hint.deadline_usec,
                        released_pages: 0,
                        issued: false,
                        release_in_progress: false,
                    };
                    crate::serial_println!(
                        "[RECLAIM] session start id={} target={} pressure={} free={}/{} reason={}",
                        session.session_id,
                        session.target_pages,
                        pressure_label(session.pressure),
                        hint.free_frames,
                        hint.total_frames,
                        reason
                    );
                    notify_reclaim(&session);
                    self.session = Some(session);
                }
                Some(session) => {
                    let mut updated = false;
                    if hint.pressure > session.pressure {
                        session.pressure = hint.pressure;
                        updated = true;
                    }
                    if hint.target_pages > session.target_pages {
                        session.target_pages = hint.target_pages;
                        updated = true;
                    }
                    if hint.deadline_usec < session.deadline_usec {
                        session.deadline_usec = hint.deadline_usec;
                        updated = true;
                    }
                    if updated {
                        session.issued = false;
                        crate::serial_println!(
                            "[RECLAIM] session update id={} target={} pressure={} free={}/{} reason={}",
                            session.session_id,
                            session.target_pages,
                            pressure_label(session.pressure),
                            hint.free_frames,
                            hint.total_frames,
                            reason
                        );
                        notify_reclaim(session);
                    }
                }
            }
        }
    }

    static NEXT_SESSION_ID: AtomicU32 = AtomicU32::new(1);
    static MANAGER: Mutex<ReclaimManager> = Mutex::new(ReclaimManager::new());
    static TOTAL_FRAMES: AtomicU64 = AtomicU64::new(0);

    fn notify_reclaim(session: &Session) {
        crate::event::push_reclaim_event(session.session_id, session.target_pages);
        crate::sched::waitset::signal(DISPLAYOS_PID, abi::waitset::WAITSET_RECLAIM);
        crate::sched::wake_pid(DISPLAYOS_PID);
    }

    #[derive(Debug)]
    struct PressureHint {
        pressure: u16,
        target_pages: u32,
        deadline_usec: u32,
        free_frames: u64,
        total_frames: u64,
    }

    fn next_session_id() -> u32 {
        let raw = NEXT_SESSION_ID
            .fetch_add(1, AtomicOrdering::Relaxed)
            .wrapping_add(0);
        if raw == 0 {
            NEXT_SESSION_ID.store(1, AtomicOrdering::Relaxed);
            1
        } else {
            raw
        }
    }

    fn pressure_label(pressure: u16) -> &'static str {
        if pressure == abi::reclaim::PRESSURE_HARD {
            "hard"
        } else {
            "soft"
        }
    }

    fn target_pages_for(pressure: u16, total_frames: u64) -> u32 {
        let total_u32 = core::cmp::min(total_frames, u32::MAX as u64) as u32;
        let scale = if pressure == abi::reclaim::PRESSURE_HARD {
            total_u32 / 64
        } else {
            total_u32 / 128
        };
        let base = if pressure == abi::reclaim::PRESSURE_HARD {
            DEFAULT_TARGET_PAGES.saturating_mul(4)
        } else {
            DEFAULT_TARGET_PAGES.saturating_mul(2)
        };
        let desired = base.max(scale).max(DEFAULT_TARGET_PAGES);
        desired.min(MAX_TARGET_PAGES)
    }

    fn pressure_hint(free_frames: u64, total_frames: u64) -> Option<PressureHint> {
        if total_frames == 0 {
            return None;
        }
        let soft_mark = super::soft_user_frame_watermark(total_frames);
        let hard_mark = max(
            total_frames.saturating_mul(HARD_WATERMARK_PCT) / 100,
            MIN_FREE_HARD_PAGES,
        );
        if free_frames <= hard_mark {
            Some(PressureHint {
                pressure: abi::reclaim::PRESSURE_HARD,
                target_pages: target_pages_for(abi::reclaim::PRESSURE_HARD, total_frames),
                deadline_usec: DEADLINE_HARD_USEC,
                free_frames,
                total_frames,
            })
        } else if free_frames <= soft_mark {
            Some(PressureHint {
                pressure: abi::reclaim::PRESSURE_SOFT,
                target_pages: target_pages_for(abi::reclaim::PRESSURE_SOFT, total_frames),
                deadline_usec: DEADLINE_SOFT_USEC,
                free_frames,
                total_frames,
            })
        } else {
            None
        }
    }

    pub fn set_total_frames(total_frames: u64) {
        TOTAL_FRAMES.store(total_frames, AtomicOrdering::Relaxed);
    }

    fn total_frames() -> u64 {
        TOTAL_FRAMES.load(AtomicOrdering::Relaxed)
    }

    pub fn notify_allocation_failure() {
        let total = total_frames().max(1);
        let hint = PressureHint {
            pressure: abi::reclaim::PRESSURE_HARD,
            target_pages: target_pages_for(abi::reclaim::PRESSURE_HARD, total),
            deadline_usec: DEADLINE_HARD_USEC,
            free_frames: 0,
            total_frames: total,
        };
        MANAGER.lock().ensure_session(hint, "alloc_failed");
    }

    pub fn notify_low_watermark(free_frames: u64, total_frames: u64) {
        let Some(hint) = pressure_hint(free_frames, total_frames) else {
            return;
        };
        MANAGER.lock().ensure_session(hint, "low_watermark");
    }

    pub fn poll_request() -> Result<ExoReclaimRequestV1, PollError> {
        let mut mgr = MANAGER.lock();
        mgr.ensure_force_session();
        let session = mgr.session.as_mut().ok_or(PollError::NoRequest)?;
        session.issued = true;
        Ok(session.to_request())
    }

    pub fn release_pages(
        session_id: u32,
        entries: &[ExoReclaimReleaseV1],
        caller_pid: u32,
    ) -> Result<u32, ReleaseError> {
        let accepted = u32::try_from(entries.len()).map_err(|_| ReleaseError::InvalidResource)?;
        let committed_total = {
            let mut mgr = MANAGER.lock();
            let session = mgr.session.as_mut().ok_or(ReleaseError::NoSession)?;
            if session.session_id != session_id {
                return Err(ReleaseError::InvalidSession);
            }
            if session.release_in_progress {
                return Err(ReleaseError::Busy);
            }
            let committed_total = session
                .released_pages
                .checked_add(accepted)
                .ok_or(ReleaseError::InvalidResource)?;
            session.release_in_progress = true;
            committed_total
        };

        let result = release_pages_transaction(entries, caller_pid);
        let mut mgr = MANAGER.lock();
        let session = mgr.session.as_mut().ok_or(ReleaseError::NoSession)?;
        if session.session_id != session_id || !session.release_in_progress {
            return Err(ReleaseError::InvalidSession);
        }
        session.release_in_progress = false;
        result?;
        session.released_pages = committed_total;
        Ok(accepted)
    }

    fn release_pages_transaction(
        entries: &[ExoReclaimReleaseV1],
        caller_pid: u32,
    ) -> Result<(), ReleaseError> {
        use crate::cap::resid::ResId;

        let mut plan = Vec::new();
        plan.try_reserve_exact(entries.len())
            .map_err(|_| ReleaseError::InvalidResource)?;
        for entry in entries {
            if entry.res_id == 0 {
                return Err(ReleaseError::InvalidResource);
            }
            let res = ResId::new(entry.res_id);
            if res.ty() != 0 {
                return Err(ReleaseError::InvalidResource);
            }
            let meta = crate::RES_TABLE
                .meta_of(res)
                .filter(|meta| meta.owner == caller_pid && meta.generation != 0)
                .ok_or(ReleaseError::NotOwner)?;
            plan.push((
                entry.res_id,
                u64::from(res.payload()) << 12,
                meta.generation,
            ));
        }
        plan.sort_unstable_by_key(|(raw_res, _, _)| *raw_res);
        if plan.windows(2).any(|pair| pair[0].0 == pair[1].0) {
            return Err(ReleaseError::InvalidResource);
        }
        let mut ranges = Vec::new();
        ranges
            .try_reserve_exact(plan.len())
            .map_err(|_| ReleaseError::InvalidResource)?;
        ranges.extend(plan.iter().map(|(_, physical, _)| (*physical, 4096)));
        let committed =
            crate::memory::mapping_lease::with_physical_reclaim_batch_guard(&ranges, || {
                let mut page_reservations = Vec::new();
                page_reservations
                    .try_reserve_exact(plan.len())
                    .map_err(|_| ReleaseError::InvalidResource)?;
                let mut resource_reservations = Vec::new();
                resource_reservations
                    .try_reserve_exact(plan.len())
                    .map_err(|_| ReleaseError::InvalidResource)?;
                for (_, physical, _) in &plan {
                    let Some(reservation) = crate::arch::aarch64::paging::reserve_user_page_return(
                        *physical,
                        crate::memory::allocator_provenance_core::AllocationClassV1::UserData,
                    ) else {
                        for reservation in page_reservations.drain(..) {
                            crate::arch::aarch64::paging::abort_user_page_return(reservation);
                        }
                        return Err(ReleaseError::InvalidResource);
                    };
                    page_reservations.push(reservation);
                }

                for (raw_res, _, generation) in &plan {
                    match crate::RES_TABLE.reserve_generation(
                        ResId::new(*raw_res),
                        caller_pid,
                        *generation,
                    ) {
                        Ok(reservation) => resource_reservations.push(reservation),
                        Err(_) => {
                            for reservation in page_reservations.drain(..) {
                                crate::arch::aarch64::paging::abort_user_page_return(reservation);
                            }
                            return Err(ReleaseError::NotOwner);
                        }
                    }
                }

                for reservation in resource_reservations {
                    reservation.commit_release();
                }
                for reservation in page_reservations {
                    crate::arch::aarch64::paging::commit_user_page_return_without_reclaim_notification(
                        reservation,
                    );
                }
                Ok(())
            })
            .map_err(|_| ReleaseError::InvalidResource)?;
        committed?;
        Ok(())
    }

    pub fn update_status(
        session_id: u32,
        status_flags: u32,
        released_pages: u32,
    ) -> Result<(), StatusError> {
        let mut mgr = MANAGER.lock();
        let session = mgr.session.as_mut().ok_or(StatusError::NoSession)?;
        if session.session_id != session_id {
            return Err(StatusError::InvalidSession);
        }
        if session.release_in_progress {
            return Err(StatusError::Busy);
        }
        session.released_pages = released_pages;

        if (status_flags & STATUS_DEFER) != 0 {
            session.issued = false;
            if (status_flags & STATUS_PARTIAL) != 0 {
                crate::serial_println!(
                    "[RECLAIM] session id={} partial={} keep active",
                    session.session_id,
                    released_pages
                );
            }
            return Ok(());
        }

        crate::serial_println!(
            "[RECLAIM] session id={} complete released={} flags=0x{:x}",
            session.session_id,
            released_pages,
            status_flags
        );
        mgr.session = None;
        Ok(())
    }
}

include!("aarch64_record.rs");

impl From<MappingBackingOwnership>
    for crate::memory::proc_mem_group_exit_core::BackingOwnershipClassV1
{
    fn from(ownership: MappingBackingOwnership) -> Self {
        match ownership {
            MappingBackingOwnership::UserPagePoolOwned => Self::UserPagePoolOwned,
            MappingBackingOwnership::UserBlockPoolOwned => Self::UserBlockPoolOwned,
            MappingBackingOwnership::ExternalBorrowed => Self::ExternalBorrowed,
        }
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl ForkMetadataSnapshotV1 {
    fn file_fill_for_page(&self, va: u64) -> Option<FilePageFill> {
        file_fill_for_page_from_maps(&self.file_maps, va)
    }
}

struct MappingResourceDependencyV1 {
    pid: u32,
    va: u64,
    resource: BackingResourceWitness,
    pin: crate::cap::res_table::ResDependencyPinV1<'static, RES_TABLE_SIZE>,
}

use crate::memory::endpoint_mmio_core::{
    EndpointMmioIdentityV1, EndpointMmioLeafLedgerV1, EndpointMmioLeafWitnessV1,
    EndpointMmioTargetV1,
};

/// One canonical projection owner. The leaf registry retains this same owner;
/// it never creates an independent lifetime or target-owned PFN resource.
pub(crate) struct EndpointMmioProjectionV1 {
    identity: EndpointMmioIdentityV1,
    ledger: EndpointMmioLeafLedgerV1,
    parent_authority: crate::cap::res_table::ResAuthoritySnapshotV1,
    parent_pin: Option<crate::cap::res_table::ResDependencyPinV1<'static, RES_TABLE_SIZE>>,
    range: Option<crate::arch::aarch64::pci::EndpointBarRangeV1>,
}

impl EndpointMmioProjectionV1 {
    pub(crate) fn identity(&self) -> EndpointMmioIdentityV1 {
        self.identity
    }
    pub(crate) fn known_terminal(&self) -> bool {
        self.ledger.known_terminal()
    }
    pub(crate) fn complete_descriptor_for_target(
        &self,
        target: EndpointMmioTargetV1,
        endpoint_resource: u32,
        endpoint: u32,
        virtual_start: u64,
    ) -> Option<abi::endpoint_mmio::Descriptor> {
        let descriptor = self.ledger.complete_descriptor_for_target(
            target,
            endpoint_resource,
            endpoint,
            virtual_start,
        )?;
        (0..descriptor.page_count as usize)
            .all(|ordinal| {
                self.identity
                    .leaf(ordinal)
                    .is_some_and(|leaf| self.leaf_matches(leaf))
            })
            .then_some(descriptor)
    }
    fn leaf_matches(&self, leaf: EndpointMmioLeafWitnessV1) -> bool {
        self.ledger.leaf_is_live(leaf)
            && self.range.as_ref().is_some_and(|r| {
                r.range() == (self.identity.physical_start, self.identity.byte_len)
                    && r.parent() == (self.identity.endpoint_resource, self.parent_authority)
            })
            && self.parent_pin.as_ref().is_some_and(|p| {
                p.matches_authority_exact(
                    ResId::new(self.identity.endpoint_resource),
                    self.parent_authority,
                )
            })
    }
    fn complete_live_for_target(
        self: &alloc::sync::Arc<Self>,
        target: EndpointMmioTargetV1,
        registry: &[EndpointMmioLeafDependencyV1],
    ) -> bool {
        self.identity.target == target
            && self.ledger.complete_live()
            && crate::memory::endpoint_mmio_core::complete_registry_census(
                self.identity,
                registry
                    .iter()
                    .filter(|d| {
                        d.witness.identity == self.identity
                            || alloc::sync::Arc::ptr_eq(&d.projection, self)
                    })
                    .map(|d| (d.witness, alloc::sync::Arc::ptr_eq(&d.projection, self))),
            )
            && (0..(self.identity.byte_len / PAGE_SIZE) as usize).all(|ordinal| {
                self.identity
                    .leaf(ordinal)
                    .is_some_and(|leaf| self.leaf_matches(leaf))
            })
    }
}

impl Drop for EndpointMmioProjectionV1 {
    fn drop(&mut self) {
        if self.ledger.has_live_effect() {
            // An armed unknown must never release the real BAR or parent RES,
            // including host unwind diagnostics. Production then fail-stops.
            core::mem::forget(self.range.take());
            core::mem::forget(self.parent_pin.take());
            page_table_mutation_invariant_fail_stop();
        }
    }
}

struct EndpointMmioLeafDependencyV1 {
    witness: EndpointMmioLeafWitnessV1,
    projection: alloc::sync::Arc<EndpointMmioProjectionV1>,
}

struct EndpointMmioRegistryV1 {
    leaves: Vec<EndpointMmioLeafDependencyV1>,
    inheritance: Vec<u32>,
}

// Frame RES census remains in MAPPING_RESOURCE_DEPENDENCIES. Foreign BAR
// borrowers have their own typed registry, with the same projection Arc as
// the parent runtime. All mutation is below the global MappingLease lifecycle.
static ENDPOINT_MMIO_DEPENDENCIES: Mutex<EndpointMmioRegistryV1> =
    Mutex::new(EndpointMmioRegistryV1 {
        leaves: Vec::new(),
        inheritance: Vec::new(),
    });
static NEXT_ENDPOINT_MMIO_GENERATION: AtomicU64 = AtomicU64::new(1);

fn endpoint_receipt_matches_in_registry(
    receipt: PageBackingReceipt,
    registry: &[EndpointMmioLeafDependencyV1],
) -> bool {
    let PageBackingProvenanceV1::EndpointBar(leaf) = receipt.provenance else {
        return false;
    };
    receipt.backing_ownership == MappingBackingOwnership::ExternalBorrowed
        && receipt.resource.is_none()
        && receipt.allocator_identity.is_none()
        && receipt.va == leaf.virtual_page()
        && receipt.physical == leaf.physical_page()
        && registry
            .iter()
            .filter(|d| d.witness == leaf && d.projection.leaf_matches(leaf))
            .count()
            == 1
}

fn reject_endpoint_mmio_overlap(record: &ProcMemRecord, start: u64, len: u64) -> Result<(), Errno> {
    let end = start.checked_add(len).ok_or(EINVAL)?;
    if record.page_backings.any_overlapping(start, end, |r| {
        matches!(r.provenance, PageBackingProvenanceV1::EndpointBar(_))
    }) {
        return Err(EPERM);
    }
    Ok(())
}

pub(crate) fn endpoint_mmio_active_for_pid(pid: u32) -> bool {
    ENDPOINT_MMIO_DEPENDENCIES
        .lock()
        .leaves
        .iter()
        .any(|d| d.witness.identity.target.pid == pid)
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Clone admission and projection publication use the same registry. Retain
/// this guard until child root/ownership publication finishes; a preflight
/// snapshot alone would allow PROJECT to race a CLONE_VM publication.
pub(crate) struct EndpointMmioInheritanceGuardV1 {
    pid: u32,
}
#[cfg(any(test, kagiroi_linux_personality_active))]
pub(crate) fn prepare_endpoint_mmio_inheritance_v1(
    pid: u32,
) -> Result<EndpointMmioInheritanceGuardV1, Errno> {
    let mut registry = ENDPOINT_MMIO_DEPENDENCIES.lock();
    if registry.inheritance.contains(&pid)
        || registry
            .leaves
            .iter()
            .any(|d| d.witness.identity.target.pid == pid)
    {
        return Err(EPERM);
    }
    registry
        .inheritance
        .try_reserve_exact(1)
        .map_err(|_| ENOMEM)?;
    registry.inheritance.push(pid);
    Ok(EndpointMmioInheritanceGuardV1 { pid })
}
#[cfg(any(test, kagiroi_linux_personality_active))]
impl Drop for EndpointMmioInheritanceGuardV1 {
    fn drop(&mut self) {
        let mut registry = ENDPOINT_MMIO_DEPENDENCIES.lock();
        let index = registry
            .inheritance
            .iter()
            .position(|pid| *pid == self.pid)
            .unwrap_or_else(|| page_table_mutation_invariant_fail_stop());
        registry.inheritance.swap_remove(index);
    }
}

// Only last-root descriptor detach/TLBI terminal calls this suffix. It takes
// no CAP/IOMMU/PCI lock and never infers retirement from PID disappearance.
fn retire_endpoint_mmio_after_known_root_detach(pid: u32) {
    let mut registry = ENDPOINT_MMIO_DEPENDENCIES.lock();
    let mut index = registry.leaves.len();
    while index != 0 {
        index -= 1;
        if registry.leaves[index].witness.identity.target.pid == pid {
            let entry = registry.leaves.swap_remove(index);
            entry
                .projection
                .ledger
                .consume_known_leaf_removal(entry.witness)
                .unwrap_or_else(|_| page_table_mutation_invariant_fail_stop());
        }
    }
}

use crate::memory::page_resource_publication::{
    AddressedMappingDependencies as MappingDependencyRegistryV1, MAPPING_DEPENDENCY_CHUNK_ENTRIES,
    MappingDependencyAddress,
};

impl MappingDependencyAddress for MappingResourceDependencyV1 {
    fn mapping_address(&self) -> (u32, u64) {
        (self.pid, self.va)
    }
}

// Data chunks, not the entire live registry payload, are contiguous allocations.
const _: () = assert!(
    core::mem::size_of::<MappingResourceDependencyV1>() * MAPPING_DEPENDENCY_CHUNK_ENTRIES
        <= 16 * 1024
);

static MAPPING_RESOURCE_DEPENDENCIES: Mutex<
    MappingDependencyRegistryV1<MappingResourceDependencyV1>,
> = Mutex::new(MappingDependencyRegistryV1::new());

/// Preallocated registry custody for a newly allocated, RES-owned page. The
/// future resource identity comes from its retained claim, not a public read
/// of the deliberately locked RES slot. Drop before commit aborts that claim.
struct PreparedOwnedPageResourcePublicationV1 {
    registry: MutexGuard<'static, MappingDependencyRegistryV1<MappingResourceDependencyV1>>,
    publication: crate::memory::page_resource_publication::PageResourcePublicationV1<
        'static,
        RES_TABLE_SIZE,
    >,
    allocation: crate::memory::allocator_provenance_core::AllocationIdentityV1,
    owner_pid: u32,
    mapping_pid: u32,
    va: u64,
}

impl PreparedOwnedPageResourcePublicationV1 {
    fn prepare(
        pid: u32,
        va: u64,
        allocation: crate::memory::allocator_provenance_core::AllocationIdentityV1,
        claim: crate::cap::res_table::ResClaimPublicationCustodyV1<'static, RES_TABLE_SIZE>,
    ) -> Result<Self, Errno> {
        let publication =
            crate::memory::page_resource_publication::PageResourcePublicationV1::prepare(
                claim,
                allocation.physical_start(),
                pid,
            )
            .map_err(|_| EBUSY)?;
        if va & (PAGE_SIZE - 1) != 0
            || allocation.domain()
                != crate::memory::allocator_provenance_core::AllocatorDomainV1::UserPage4K
            || allocation.class()
                != crate::memory::allocator_provenance_core::AllocationClassV1::UserData
            || crate::arch::aarch64::paging::observe_user_page_allocation_exact(allocation)
                .is_none()
        {
            return Err(EBUSY);
        }
        let mapping_pid = shared_owner_for_pid(pid);
        let mut registry = MAPPING_RESOURCE_DEPENDENCIES.lock();
        if registry.at_address(mapping_pid, va).is_some() {
            return Err(EBUSY);
        }
        registry.reserve_slots(1).map_err(|_| ENOMEM)?;
        Ok(Self {
            registry,
            publication,
            allocation,
            owner_pid: pid,
            mapping_pid,
            va,
        })
    }

    fn matches_exact(&self, pid: u32, mappings: &[(u64, u64)]) -> bool {
        self.owner_pid == pid
            && mappings == [(self.va, self.allocation.physical_start())]
            && shared_owner_for_pid(pid) == self.mapping_pid
            && self
                .publication
                .matches_exact(self.allocation.physical_start(), pid)
            && crate::arch::aarch64::paging::observe_user_page_allocation_exact(self.allocation)
                .is_some()
    }

    fn future_receipt(&self) -> PageBackingReceipt {
        PageBackingReceipt {
            provenance: PageBackingProvenanceV1::Frame,
            permission_ceiling: 7,
            va: self.va,
            physical: self.allocation.physical_start(),
            backing_ownership: MappingBackingOwnership::UserPagePoolOwned,
            resource: Some(BackingResourceWitness::from_authority(
                self.publication.resource(),
                self.publication.authority(),
            )),
            allocator_identity: Some(self.allocation),
        }
    }

    fn commit_infallible(mut self) {
        let resource = self
            .future_receipt()
            .resource
            .unwrap_or_else(|| page_table_mutation_invariant_fail_stop());
        if !self.matches_exact(
            self.owner_pid,
            &[(self.va, self.allocation.physical_start())],
        ) || self.registry.len() == self.registry.capacity()
        {
            page_table_mutation_invariant_fail_stop();
        }
        let pin = self.publication.publish_with_dependency_pin();
        if !pin.matches_authority_exact(resource.res_id, resource.authority()) {
            core::mem::forget(pin);
            page_table_mutation_invariant_fail_stop();
        }
        self.registry.push_reserved(MappingResourceDependencyV1 {
            pid: self.mapping_pid,
            va: self.va,
            resource,
            pin,
        });
    }
}

/// Allocation-complete, move-only registry mutation paired with one page-table
/// descriptor transaction. New dependency pins are acquired before the first
/// descriptor effect. Removed pins remain live until the transaction's typed
/// TLBI completion has succeeded and this owner commits.
struct PreparedMappingResourceDependencyMutationV1<'a> {
    registry: MutexGuard<'a, MappingDependencyRegistryV1<MappingResourceDependencyV1>>,
    additions: Vec<MappingResourceDependencyV1>,
    removals: Vec<(usize, u32, u64, BackingResourceWitness)>,
    committed: bool,
}

impl PreparedMappingResourceDependencyMutationV1<'static> {
    fn prepare() -> Self {
        Self {
            registry: MAPPING_RESOURCE_DEPENDENCIES.lock(),
            additions: Vec::new(),
            removals: Vec::new(),
            committed: false,
        }
    }

    fn stage_map(
        &mut self,
        pid: u32,
        va: u64,
        resource: BackingResourceWitness,
    ) -> Result<(), Errno> {
        if pid == 0 || va & (PAGE_SIZE - 1) != 0 || resource.incarnation == 0 {
            return Err(EINVAL);
        }
        if let Some(existing) = self.registry.at_address(pid, va) {
            return if existing.resource == resource
                && existing
                    .pin
                    .matches_authority_exact(resource.res_id, resource.authority())
            {
                Ok(())
            } else {
                Err(EBUSY)
            };
        }
        if self
            .additions
            .iter()
            .any(|dependency| dependency.pid == pid && dependency.va == va)
        {
            return Err(EBUSY);
        }
        let required_spare = self.additions.len().checked_add(1).ok_or(ENOMEM)?;
        self.registry
            .reserve_slots(required_spare)
            .map_err(|_| ENOMEM)?;
        self.additions.try_reserve_exact(1).map_err(|_| ENOMEM)?;
        let pin = crate::RES_TABLE
            .pin_dependency_authority(resource.res_id, resource.authority())
            .map_err(|_| EBUSY)?;
        if !pin.matches_authority_exact(resource.res_id, resource.authority()) {
            return Err(EBUSY);
        }
        self.additions.push(MappingResourceDependencyV1 {
            pid,
            va,
            resource,
            pin,
        });
        Ok(())
    }

    fn stage_unmap(
        &mut self,
        pid: u32,
        va: u64,
        resource: BackingResourceWitness,
    ) -> Result<(), Errno> {
        let index = self
            .registry
            .iter()
            .position(|dependency| {
                dependency.pid == pid
                    && dependency.va == va
                    && dependency.resource == resource
                    && dependency
                        .pin
                        .matches_authority_exact(resource.res_id, resource.authority())
            })
            .ok_or(EBUSY)?;
        if self
            .removals
            .iter()
            .any(|(existing, ..)| *existing == index)
        {
            return Err(EINVAL);
        }
        self.removals.try_reserve_exact(1).map_err(|_| ENOMEM)?;
        self.removals.push((index, pid, va, resource));
        Ok(())
    }

    fn commit_after_tlbi_infallible(mut self) {
        self.removals
            .sort_unstable_by(|left, right| right.0.cmp(&left.0));
        for (index, pid, va, resource) in self.removals.drain(..) {
            if index >= self.registry.len() {
                page_table_mutation_invariant_fail_stop();
            }
            let removed = self.registry.swap_remove(index);
            if removed.pid != pid
                || removed.va != va
                || removed.resource != resource
                || !removed
                    .pin
                    .matches_authority_exact(resource.res_id, resource.authority())
            {
                core::mem::forget(removed);
                page_table_mutation_invariant_fail_stop();
            }
            drop(removed);
        }
        while let Some(addition) = self.additions.pop() {
            self.registry.push_reserved(addition);
        }
        self.committed = true;
    }
}

impl Drop for PreparedMappingResourceDependencyMutationV1<'_> {
    fn drop(&mut self) {
        // `additions` owns all newly acquired pins and therefore rolls them
        // back exactly. Registry removals are only journaled until commit.
        if self.committed {
            return;
        }
    }
}

fn page_allocator_identity(
    physical: u64,
    backing_ownership: MappingBackingOwnership,
) -> Result<Option<crate::memory::allocator_provenance_core::AllocationIdentityV1>, Errno> {
    if backing_ownership != MappingBackingOwnership::UserPagePoolOwned {
        return Ok(None);
    }
    crate::arch::aarch64::paging::observe_user_page_allocation(physical)
        .filter(|witness| {
            witness.identity().class()
                == crate::memory::allocator_provenance_core::AllocationClassV1::UserData
        })
        .map(|witness| Some(witness.identity()))
        .ok_or(EINVAL)
}

fn low_block_allocator_identity(
    physical: u64,
) -> Result<crate::memory::allocator_provenance_core::AllocationIdentityV1, Errno> {
    crate::arch::aarch64::paging::observe_user_block_allocation(physical)
        .filter(|witness| {
            witness.identity().class()
                == crate::memory::allocator_provenance_core::AllocationClassV1::LowUserBlock
        })
        .map(|witness| witness.identity())
        .ok_or(EINVAL)
}

#[derive(Clone, Copy)]
pub struct MmapRegionInfo {
    pub start: u64,
    pub len: usize,
    pub prot: u32,
    pub flags: u32,
    pub zero_fill_on_discard: bool,
}

struct RangeAlloc {
    start: u64,
    len: usize,
    auto: bool,
    zero_fill_on_discard: bool,
}

struct ProcMemTable {
    slots: Vec<Option<ProcMemRecord>>,
}

fn free_proc_page_receipt_guarded(
    receipt: PageBackingReceipt,
    mutation: &dyn MappingMutationAuthority,
) -> bool {
    receipt.resource.is_none()
        && receipt.allocator_identity.is_some_and(|identity| {
            identity.physical_start() == receipt.physical
                && crate::arch::aarch64::paging::free_userhi12_page_exact_guarded(
                    identity, mutation,
                )
        })
}

fn backing_resource_witness(physical: u64) -> Option<BackingResourceWitness> {
    let res_id = ResId::make(0, (physical >> 12) as u32);
    backing_resource_witness_for_res(res_id)
}

fn backing_resource_witness_for_res(res_id: ResId) -> Option<BackingResourceWitness> {
    crate::RES_TABLE
        .authority_snapshot_of(res_id)
        .map(|authority| BackingResourceWitness::from_authority(res_id, authority))
}

fn backing_resource_witness_matches(
    physical: u64,
    expected: Option<BackingResourceWitness>,
) -> bool {
    match expected {
        Some(expected) => {
            u64::from(expected.res_id.payload()) << 12 == physical
                && backing_resource_witness_for_res(expected.res_id) == Some(expected)
        }
        None => backing_resource_witness(physical).is_none(),
    }
}

fn page_backing_receipt_provenance_matches(receipt: PageBackingReceipt) -> bool {
    if matches!(receipt.provenance, PageBackingProvenanceV1::EndpointBar(_)) {
        return endpoint_receipt_matches_in_registry(
            receipt,
            &ENDPOINT_MMIO_DEPENDENCIES.lock().leaves,
        );
    }
    let observed_resource = match receipt.resource {
        Some(expected) => backing_resource_witness_for_res(expected.res_id),
        None => backing_resource_witness(receipt.physical),
    };
    let observed_allocation = match receipt.allocator_identity {
        Some(expected) => {
            crate::arch::aarch64::paging::observe_user_page_allocation_exact(expected)
        }
        None => crate::arch::aarch64::paging::observe_user_page_allocation(receipt.physical),
    };
    crate::memory::page_resource_publication::page_backing_identity_matches(
        receipt.backing_ownership.into(),
        receipt.physical,
        receipt.allocator_identity,
        receipt
            .resource
            .map(|resource| (resource.res_id, resource.authority())),
        observed_allocation.map(|witness| witness.identity()),
        observed_resource.map(|resource| (resource.res_id, resource.authority())),
    )
}

struct RetainedInitialImagePageV1 {
    virtual_page: u64,
    receipt: PageBackingReceipt,
    descriptor: u64,
    resource_pin: crate::cap::res_table::ResOwnerReadPinV1<'static, RES_TABLE_SIZE>,
}

impl RetainedInitialImagePageV1 {
    fn capture(
        authority: &ExactPageTableMutationAuthorityV1,
        virtual_page: u64,
    ) -> Result<Self, Errno> {
        let pid = authority.pid();
        if !crate::arch::aarch64::paging::is_user_leaf_uva(virtual_page) {
            return Err(EINVAL);
        }
        let descriptor = unsafe {
            crate::arch::aarch64::paging::read_user_page_desc_4k_in_context(
                authority.context(),
                virtual_page,
                authority.mutation(),
            )
        }
        .map_err(|_| EBUSY)?
        .ok_or(EINVAL)?;
        let receipt = {
            let table = PROC_MEM.lock();
            table
                .slots
                .get(crate::proc::pid_index(pid))
                .and_then(Option::as_ref)
                .and_then(|record| record.page_backing(virtual_page))
                .ok_or(EINVAL)?
        };
        let resource = receipt.resource.ok_or(EBUSY)?;
        if receipt.backing_ownership != MappingBackingOwnership::UserPagePoolOwned
            || receipt.physical != descriptor & 0x0000_FFFF_FFFF_F000
            || descriptor & 3 != 3
            || descriptor & (1 << 6) == 0
            || resource.owner != pid
            || !page_backing_receipt_provenance_matches(receipt)
        {
            return Err(EBUSY);
        }
        // Nothing is written yet: an exit elsewhere only means "ask again".
        let resource_pin = crate::RES_TABLE
            .pin_authority_unless_closed(resource.res_id, resource.authority())
            .map_err(|closed| if closed { abi::errno::EAGAIN } else { EBUSY })?;
        if !resource_pin.matches_authority_exact(resource.res_id, resource.authority()) {
            return Err(EBUSY);
        }
        Ok(Self {
            virtual_page,
            receipt,
            descriptor,
            resource_pin,
        })
    }

    fn matches_page(
        &self,
        record: &ProcMemRecord,
        authority: &ExactPageTableMutationAuthorityV1,
    ) -> bool {
        record
            .page_backing(self.virtual_page)
            .is_some_and(|receipt| self.matches_backing_receipt(&receipt, authority))
    }

    fn matches_backing_receipt(
        &self,
        observed: &PageBackingReceipt,
        authority: &ExactPageTableMutationAuthorityV1,
    ) -> bool {
        let receipt = self.receipt;
        let Some(resource) = receipt.resource else {
            return false;
        };
        *observed == receipt
            && self
                .resource_pin
                .matches_authority_exact(resource.res_id, resource.authority())
            && receipt.allocator_identity.is_some_and(|expected| {
                crate::arch::aarch64::paging::observe_user_page_allocation_exact(expected).is_some()
            })
            && unsafe {
                crate::arch::aarch64::paging::read_user_page_desc_4k_in_context(
                    authority.context(),
                    self.virtual_page,
                    authority.mutation(),
                )
            }
            .ok()
            .flatten()
                == Some(self.descriptor)
    }

    fn matches_dependency(&self, dependency: &MappingResourceDependencyV1) -> bool {
        let Some(resource) = self.receipt.resource else {
            return false;
        };
        dependency.va == self.virtual_page
            && dependency.resource == resource
            && dependency
                .pin
                .matches_authority_exact(resource.res_id, resource.authority())
    }

    fn matches_resident(
        &self,
        record: &ProcMemRecord,
        dependencies: &MappingDependencyRegistryV1<MappingResourceDependencyV1>,
        authority: &ExactPageTableMutationAuthorityV1,
    ) -> bool {
        self.matches_page(record, authority)
            && crate::memory::image_copy::unique_image_copy_dependency_matches(
                dependencies.rows_at(authority.pid(), self.virtual_page),
                |dependency| self.matches_dependency(dependency),
            )
    }
}

/// Captured before root CapTable custody. The MappingLease owner outlives this
/// value; each exact RES read pin admits existing mapping dependency pins and
/// prevents metadata change without granting resource retirement authority.
pub(crate) struct PreparedImageCopyDestinationV1<'a> {
    input: &'a crate::memory::image_copy::ImageCopyInputV1,
    authority: &'a ExactPageTableMutationAuthorityV1,
    pages: Vec<RetainedInitialImagePageV1>,
}

impl<'a> PreparedImageCopyDestinationV1<'a> {
    pub(crate) fn prepare(
        input: &'a crate::memory::image_copy::ImageCopyInputV1,
        authority: &'a ExactPageTableMutationAuthorityV1,
    ) -> Result<Self, Errno> {
        let pid = authority.pid();
        if !authority.permits(pid, input.destination(), input.len() as u64)
            || shared_owner_for_pid(pid) != pid
            || has_shared_aliases(pid)
        {
            return Err(EBUSY);
        }
        let mut pages = Vec::new();
        pages
            .try_reserve_exact(input.pages().count())
            .map_err(|_| ENOMEM)?;
        for span in input.pages() {
            pages.push(RetainedInitialImagePageV1::capture(authority, span.page)?);
        }
        Ok(Self {
            input,
            authority,
            pages,
        })
    }

    pub(crate) fn copy_exact(
        &self,
        image: &crate::proc::initial_image::InitialImageMutationCustodyV1,
        mut root_is_exact: impl FnMut(u64) -> bool,
    ) -> Result<usize, Errno> {
        use crate::memory::image_copy::ImageCopyErrorV1;
        let pid = self.authority.pid();
        let root = self.authority.root();
        if !image.matches_target(pid, root) || !image.revalidate() {
            return Err(EBUSY);
        }
        let result = {
            // Canonical order matches mapping publication: dependency registry
            // then ProcMem. No Proc-table/image revalidation while these are held.
            let dependencies = MAPPING_RESOURCE_DEPENDENCIES.lock();
            let table = PROC_MEM.lock();
            let record = table
                .slots
                .get(crate::proc::pid_index(pid))
                .and_then(Option::as_ref)
                .ok_or(EBUSY)?;
            if self.pages.len() != self.input.pages().count() {
                return Err(EBUSY);
            }
            // Selection is pure over immutable rows borrowed from this guard.
            // Keep the guard through every write; recheck all live authority
            // below at each original validation, including every span's end.
            let first_page = self.input.destination() & !4095;
            let end = self.input.destination() + self.input.len() as u64;
            let selected = crate::memory::image_copy::select_image_copy_dependencies(
                first_page,
                self.pages.len(),
                pid,
                self.input
                    .pages()
                    .flat_map(|span| dependencies.rows_at(pid, span.page)),
                |dependency| (dependency.pid, dependency.va),
            )
            .ok_or(EBUSY)?;
            // PROC_MEM remains locked through every span. Borrow exact rows
            // once; their live backing/allocator/descriptor checks still run
            // on each validation. This view carries no cached authority.
            let selected_backings = crate::memory::image_copy::select_image_copy_dependencies(
                first_page,
                self.pages.len(),
                pid,
                record.page_backings.resident_pages_in(first_page, end),
                |receipt| (pid, receipt.va),
            )
            .ok_or(EBUSY)?;
            self.input.copy_with(
                || {
                    root_is_exact(root)
                        && self.authority.revalidate()
                        && shared_owner_for_pid(pid) == pid
                        && !has_shared_aliases(pid)
                        && selected_backings.matches(|index, receipt| {
                            self.pages[index].matches_backing_receipt(receipt, self.authority)
                        })
                        && selected.matches(|index, dependency| {
                            let page = &self.pages[index];
                            page.matches_dependency(dependency)
                        })
                },
                |span, bytes| {
                    let page = self
                        .pages
                        .iter()
                        .find(|page| page.virtual_page == span.page)
                        .unwrap_or_else(|| page_table_mutation_invariant_fail_stop());
                    // All spans and identities were checked before the first
                    // write. Final RX permissions are preserved during staging.
                    unsafe {
                        let destination = crate::arch::aarch64::paging::phys_to_virt(
                            page.receipt.physical + span.offset as u64,
                        );
                        core::ptr::copy_nonoverlapping(bytes.as_ptr(), destination, bytes.len());
                        crate::arch::aarch64::cpu::cache_clean_invalidate_icache_range(
                            destination as *const u8,
                            bytes.len(),
                        );
                    }
                },
            )
        };
        match result {
            Err(ImageCopyErrorV1::RejectedBeforeWrite) => Err(EBUSY),
            Ok(count)
                if image.revalidate() && root_is_exact(root) && self.authority.revalidate() =>
            {
                Ok(count)
            }
            // No ordinary error/retry is possible after any byte was written.
            Ok(_) | Err(_) => page_table_mutation_invariant_fail_stop(),
        }
    }
}

/// The two architectural access windows are retained before root CapTable
/// custody. An empty stack top is allowed; its first 16-byte push must be writable.
pub(crate) struct PreparedInitialImageEntryV1<'a> {
    request: crate::memory::image_entry::ImageEntryRequestV1,
    authority: &'a ExactPageTableMutationAuthorityV1,
    entry: RetainedInitialImagePageV1,
    stack: Option<RetainedInitialImagePageV1>,
}

impl<'a> PreparedInitialImageEntryV1<'a> {
    pub(crate) fn prepare(
        request: crate::memory::image_entry::ImageEntryRequestV1,
        authority: &'a ExactPageTableMutationAuthorityV1,
    ) -> Result<Self, Errno> {
        let pid = authority.pid();
        if shared_owner_for_pid(pid) != pid
            || has_shared_aliases(pid)
            || !request
                .ranges()
                .iter()
                .all(|(start, len)| authority.permits(pid, *start, *len))
        {
            return Err(EBUSY);
        }
        let entry = RetainedInitialImagePageV1::capture(authority, request.entry_page())?;
        let stack = if request.stack_page() == request.entry_page() {
            None
        } else {
            Some(RetainedInitialImagePageV1::capture(
                authority,
                request.stack_page(),
            )?)
        };
        let owner = Self {
            request,
            authority,
            entry,
            stack,
        };
        owner.revalidate().then_some(owner).ok_or(EINVAL)
    }

    pub(crate) fn revalidate(&self) -> bool {
        let pid = self.authority.pid();
        if !self.authority.revalidate()
            || shared_owner_for_pid(pid) != pid
            || has_shared_aliases(pid)
        {
            return false;
        }
        let stack = self.stack.as_ref().unwrap_or(&self.entry);
        let dependencies = MAPPING_RESOURCE_DEPENDENCIES.lock();
        let table = PROC_MEM.lock();
        let Some(record) = table
            .slots
            .get(crate::proc::pid_index(pid))
            .and_then(Option::as_ref)
        else {
            return false;
        };
        self.request
            .descriptors_permit_entry(self.entry.descriptor, stack.descriptor)
            && self
                .entry
                .matches_resident(record, &dependencies, self.authority)
            && stack.matches_resident(record, &dependencies, self.authority)
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
fn acquire_pid_mutation_authority(pid: u32) -> Result<ExactPageTableMutationAuthorityV1, Errno> {
    ExactPageTableMutationAuthorityV1::capture_quiescent_deferred(pid)
}

/// Exact AArch64 address-space custody for one bounded page-table mutation.
///
/// Capture is intentionally completed before capability/RES custody. The
/// MappingLease lifecycle excludes group-exit publication, while the retained
/// execution-address pin keeps the exact Proc table snapshot alive through
/// every descriptor write and rollback. Callers must retain this value until
/// the capability authority has been released after the complete mutation.
#[must_use = "exact page-table authority must cover the complete mutation"]
pub(crate) struct ExactPageTableMutationAuthorityV1 {
    // Canonical order is writer -> MappingLease -> Proc pin/context. Rust
    // drops fields in declaration order, giving the exact inverse release.
    pinned_context: crate::arch::aarch64::usermode::context::PinnedAddressSpaceMutationContextV1,
    // Shared with holders for other address spaces. `user_access` below is
    // this root's exclusive writer and excludes every other mutator of it.
    mutation: crate::memory::mapping_lease::AddressSpaceSharedMutationGuard,
    user_access: crate::sched::PreparedExecutionUserAccessExclusiveV1,
    pid: u32,
    root: u64,
    address_space_incarnation: u64,
    address_revision: u64,
}

/// Only explicitly audited mutation entries may wait before acquiring any
/// Mapping/Cap/ProcMem/queue custody. Ordinary usercopy and UNPROJECT keep
/// their existing nonwaiting contract.
#[derive(Clone, Copy)]
enum MutationAdmissionV1 {
    Nonwaiting,
    Quiescent,
}

impl ExactPageTableMutationAuthorityV1 {
    pub(crate) fn endpoint_mmio_target(&self) -> EndpointMmioTargetV1 {
        EndpointMmioTargetV1 {
            pid: self.pid,
            root: self.root,
            address_revision: self.address_revision,
            address_space_incarnation: self.address_space_incarnation,
        }
    }
    pub(crate) fn capture_quiescent(pid: u32, ranges: &[(u64, u64)]) -> Result<Self, Errno> {
        Self::capture_with_range_detail(pid, ranges).map_err(|(errno, _, _)| errno)
    }

    fn capture_with_range_detail(
        pid: u32,
        ranges: &[(u64, u64)],
    ) -> Result<
        Self,
        (
            Errno,
            abi::shared_page_mapping_failure::AuthoritySite,
            Option<crate::sched::PrepareExecutionUserAccessExclusiveErrorV1>,
        ),
    > {
        use abi::shared_page_mapping_failure::AuthoritySite as Site;
        if pid == 0 || ranges.is_empty() {
            return Err((EINVAL, Site::InvalidPid, None));
        }
        let authority =
            Self::capture_deferred_with_detail_mode(pid, MutationAdmissionV1::Quiescent)?;
        ranges
            .iter()
            .all(|(start, len)| authority.permits(pid, *start, *len))
            .then_some(authority)
            .ok_or((EBUSY, Site::Range, None))
    }

    /// Same retained capture and range decisions; only the caller-local rejection
    /// carries the actual typed cause to the syscall's existing EACCES projection.
    pub(crate) fn capture_for_alloc_and_map(
        pid: u32,
        ranges: &[(u64, u64)],
        failure: &mut abi::alloc_and_map_failure::Record,
    ) -> Result<Self, Errno> {
        use abi::alloc_and_map_failure::AuthoritySite as Out;
        use abi::shared_page_mapping_failure::AuthoritySite as In;
        failure.site = abi::alloc_and_map_failure::Site::Capture;
        let authority =
            Self::capture_with_range_detail(pid, ranges).map_err(|(errno, site, exclusive)| {
                failure.authority_site = Some(match site {
                    In::InvalidPid => Out::InvalidPid,
                    In::ProcIdentity => Out::ProcIdentity,
                    In::Root => Out::Root,
                    In::MappingIdentity => Out::MappingIdentity,
                    In::IdentityMismatch => Out::IdentityMismatch,
                    In::UserAccess => match exclusive {
                        Some(
                            crate::sched::PrepareExecutionUserAccessExclusiveErrorV1::ReadersActive,
                        ) => Out::UserAccessReadersActive,
                        Some(_) => Out::UserAccessBusy,
                        None => Out::UserAccess,
                    },
                    In::MappingGuard => Out::MappingGuard,
                    In::MutationContext => Out::MutationContext,
                    In::Revalidation => Out::Revalidation,
                    In::Range => Out::Range,
                });
                errno
            })?;
        failure.authority_site = None;
        failure.identity = Some(abi::alloc_and_map_failure::Identity {
            root: authority.root(),
            root_allocation_generation: authority.context().root_allocation_generation(),
            incarnation: authority.address_space_incarnation,
            address_revision: authority.address_revision,
        });
        Ok(authority)
    }

    /// Same capture body and owners, with only branch-local diagnostic values.
    pub(crate) fn capture_for_endpoint_unproject(
        pid: u32,
        failure: &mut abi::endpoint_mmio_failure::Record,
    ) -> Result<Self, isize> {
        // Error is an UNPROJECT wire status, including its exact non-errno
        // pre-mapping ReadersActive result; other capture errors remain Busy.
        use abi::endpoint_mmio_failure::{CaptureSite as Out, Identity, Site};
        use abi::shared_page_mapping_failure::AuthoritySite as In;
        failure.site = Site::AddressCapture;
        let authority =
            Self::capture_deferred_with_detail(pid).map_err(|(errno, site, access)| {
                failure.source_errno = Some(errno.unsigned_abs() as i64);
                failure.capture_site = Some(match (site, access) {
                    (
                        In::UserAccess,
                        Some(
                            crate::sched::PrepareExecutionUserAccessExclusiveErrorV1::ReadersActive,
                        ),
                    ) => Out::UserAccessReadersActive,
                    (In::UserAccess, Some(_)) => Out::UserAccessBusy,
                    (In::InvalidPid, _) => Out::InvalidPid,
                    (In::ProcIdentity, _) => Out::ProcIdentity,
                    (In::Root, _) => Out::Root,
                    (In::MappingIdentity, _) => Out::MappingIdentity,
                    (In::IdentityMismatch, _) => Out::IdentityMismatch,
                    (In::UserAccess, _) => Out::UserAccess,
                    (In::MappingGuard, _) => Out::MappingGuard,
                    (In::MutationContext, _) => Out::MutationContext,
                    (In::Revalidation, _) => Out::Revalidation,
                    (In::Range, _) => Out::Range,
                });
                crate::sched::endpoint_unproject_capture_status(access)
            })?;
        failure.identity = Some(Identity {
            pid: authority.pid(),
            root: authority.root(),
            root_allocation_generation: authority.context().root_allocation_generation(),
            incarnation: authority.address_space_incarnation,
            address_revision: authority.address_revision,
        });
        Ok(authority)
    }

    pub(crate) fn capture_deferred(pid: u32) -> Result<Self, Errno> {
        Self::capture_deferred_with_failure(pid).map_err(|(errno, _)| errno)
    }

    pub(crate) fn capture_quiescent_deferred(pid: u32) -> Result<Self, Errno> {
        Self::capture_quiescent_deferred_with_failure(pid).map_err(|(errno, _)| errno)
    }

    fn capture_quiescent_deferred_with_failure(
        pid: u32,
    ) -> Result<Self, (Errno, abi::shared_page_mapping_failure::AuthoritySite)> {
        Self::capture_deferred_with_detail_mode(pid, MutationAdmissionV1::Quiescent)
            .map_err(|(errno, site, _)| (errno, site))
    }

    // Same decisions and release order as the ordinary capture API. The
    // diagnostic caller keeps the actual failing branch, never a later query.
    fn capture_deferred_with_failure(
        pid: u32,
    ) -> Result<Self, (Errno, abi::shared_page_mapping_failure::AuthoritySite)> {
        Self::capture_deferred_with_detail(pid).map_err(|(errno, site, _)| (errno, site))
    }

    fn capture_deferred_with_detail(
        pid: u32,
    ) -> Result<
        Self,
        (
            Errno,
            abi::shared_page_mapping_failure::AuthoritySite,
            Option<crate::sched::PrepareExecutionUserAccessExclusiveErrorV1>,
        ),
    > {
        Self::capture_deferred_with_detail_mode(pid, MutationAdmissionV1::Nonwaiting)
    }

    fn capture_deferred_with_detail_mode(
        pid: u32,
        admission: MutationAdmissionV1,
    ) -> Result<
        Self,
        (
            Errno,
            abi::shared_page_mapping_failure::AuthoritySite,
            Option<crate::sched::PrepareExecutionUserAccessExclusiveErrorV1>,
        ),
    > {
        use abi::shared_page_mapping_failure::AuthoritySite as Site;
        if pid == 0 {
            return Err((EINVAL, Site::InvalidPid, None));
        }
        let identity =
            crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(pid)
                .ok_or((EPERM, Site::ProcIdentity, None))?;
        let root = crate::arch::aarch64::paging::ttbr_base(identity.root);
        if root == 0 {
            return Err((EPERM, Site::Root, None));
        }
        let (mapping_root, address_space_incarnation) =
            crate::memory::mapping_lease::execution_address_identity_for_pid(pid).ok_or((
                EPERM,
                Site::MappingIdentity,
                None,
            ))?;
        if mapping_root != root || address_space_incarnation == 0 || identity.address_revision == 0
        {
            return Err((EBUSY, Site::IdentityMismatch, None));
        }
        let user_access = match admission {
            MutationAdmissionV1::Nonwaiting => {
                crate::sched::prepare_execution_user_access_exclusive(
                    pid,
                    root,
                    address_space_incarnation,
                    identity.address_revision,
                )
            }
            MutationAdmissionV1::Quiescent => {
                crate::sched::prepare_execution_user_access_quiescent_exclusive(
                    pid,
                    root,
                    address_space_incarnation,
                    identity.address_revision,
                )
            }
        }
        .map_err(|error| (EBUSY, Site::UserAccess, Some(error)))?;
        let mutation = crate::memory::mapping_lease::acquire_shared_mutation_guard_for_root(root)
            .map_err(|_| (EBUSY, Site::MappingGuard, None))?;
        let pinned_context = unsafe {
            crate::arch::aarch64::usermode::context::mutation_context_for_pid_matching_root(
                pid, root,
            )
        }
        .ok_or((EBUSY, Site::MutationContext, None))?;
        let authority = Self {
            pinned_context,
            mutation,
            user_access,
            pid,
            root,
            address_space_incarnation,
            address_revision: identity.address_revision,
        };
        authority
            .revalidate()
            .then_some(authority)
            .ok_or((EBUSY, Site::Revalidation, None))
    }

    pub(crate) const fn pid(&self) -> u32 {
        self.pid
    }

    pub(crate) const fn root(&self) -> u64 {
        self.root
    }

    pub(crate) const fn context(
        &self,
    ) -> &crate::arch::aarch64::paging::AddressSpaceMutationContext {
        self.pinned_context.context()
    }

    pub(crate) const fn mutation(
        &self,
    ) -> &crate::memory::mapping_lease::AddressSpaceSharedMutationGuard {
        &self.mutation
    }

    pub(crate) fn permits(&self, pid: u32, start: u64, len: u64) -> bool {
        self.pid == pid
            && self.revalidate()
            && self
                .mutation
                .permits_virtual_mutation(self.root, start, len)
    }

    pub(crate) fn revalidate(&self) -> bool {
        self.pid != 0
            && self.root != 0
            && self.address_space_incarnation != 0
            && self.address_revision != 0
            && self.pinned_context.revalidate()
            && crate::arch::aarch64::paging::ttbr_base(self.pinned_context.root_phys()) == self.root
            && self.pinned_context.pid() == self.pid
            && self.pinned_context.address_revision() == self.address_revision
            && crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(
                self.pid,
            )
            .is_some_and(|identity| {
                identity.pid == self.pid
                    && crate::arch::aarch64::paging::ttbr_base(identity.root) == self.root
                    && identity.address_revision == self.address_revision
            })
            && crate::memory::mapping_lease::execution_address_identity_for_pid(self.pid)
                == Some((self.root, self.address_space_incarnation))
            && self.user_access.matches_exact(
                self.pid,
                self.root,
                self.address_space_incarnation,
                self.address_revision,
            )
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl ForkParentReadAuthorityV1<ExactPageTableMutationAuthorityV1> {
    fn read_parent_page(
        &mut self,
        va: u64,
        contiguous_candidates_remaining: usize,
        candidate_visits_remaining: usize,
        work: &mut abi::image_replacement_timing::ForkWork,
    ) -> Result<Option<u64>, crate::memory::mapping_lease::MappingLeaseKernelError> {
        use crate::memory::mapping_lease::MappingLeaseKernelError;
        let identity = [
            u64::from(self.authority.pid),
            self.authority.root,
            self.authority.context().root_allocation_generation(),
            self.authority.address_space_incarnation,
            self.authority.address_revision,
        ];
        let raw = self.read_raw_with(
            identity,
            va,
            contiguous_candidates_remaining,
            candidate_visits_remaining,
            |authority, raw| unsafe {
                // This compound owner retains the exact pin, lifecycle/registry
                // locks and execution exclusion until its window is discarded.
                crate::arch::aarch64::paging::snapshot_user_leaf_descriptors_in_context_observed(
                    authority.context(), va, raw, work,
                )
            },
        )?.ok_or(MappingLeaseKernelError::Busy)?;
        unsafe {
            crate::arch::aarch64::paging::read_user_page_desc_4k_from_snapshot_in_context(
                self.authority.context(),
                va,
                raw,
                self.authority.mutation(),
            )
        }
    }
}

/// Both variants borrow actual custody; neither has a scalar constructor.
/// The pair variant is issued only by the real N=2 owner in memory.
#[derive(Clone, Copy)]
enum ExactPageTableMutationBorrowV1<'authority> {
    Single(&'authority ExactPageTableMutationAuthorityV1),
    Pair(physical_fence::EndpointMmioPairMutationBorrowV1<'authority>),
}
impl ExactPageTableMutationBorrowV1<'_> {
    fn target(&self) -> EndpointMmioTargetV1 {
        match self {
            Self::Single(a) => a.endpoint_mmio_target(),
            Self::Pair(a) => a.target(),
        }
    }
    fn pid(&self) -> u32 {
        self.target().pid
    }
    fn context(&self) -> &crate::arch::aarch64::paging::AddressSpaceMutationContext {
        match self {
            Self::Single(a) => a.context(),
            Self::Pair(a) => a.context(),
        }
    }
    fn mutation(&self) -> &dyn MappingMutationAuthority {
        match self {
            Self::Single(a) => a.mutation(),
            Self::Pair(a) => a.mutation(),
        }
    }
    fn permits(&self, pid: u32, start: u64, len: u64) -> bool {
        match self {
            Self::Single(a) => a.permits(pid, start, len),
            Self::Pair(a) => a.permits(pid, start, len),
        }
    }
    fn revalidate(&self) -> bool {
        match self {
            Self::Single(a) => a.revalidate(),
            Self::Pair(a) => a.revalidate(),
        }
    }
}

/// Issued only by the canonical descriptor journal's final actual shootdown.
struct KnownAddressSpaceDescriptorCommitV1 {
    root: u64,
    root_generation: u64,
    final_shootdown_sequence: u64,
}

impl<T, const N: usize> MappingJournalEntries<T, N> {
    fn push(&mut self, entry: T) {
        self.try_push(entry)
            .unwrap_or_else(|_| page_table_mutation_invariant_fail_stop());
    }
}

/// Move-only descriptor transaction for one exact pinned AArch64 address
/// space.  All journal and upper-table custody is prepared before the first
/// descriptor effect.  An ordinary error is returned only after the complete
/// leaf and upper-table journal has been restored; an unknown outcome retains
/// every owner and fail-stops.
#[must_use = "address-space mapping transaction must commit or exactly abort"]
struct AddressSpaceMappingTransactionV1<'authority> {
    authority: ExactPageTableMutationBorrowV1<'authority>,
    journal: StagedDescriptors,
    exec_publications:
        MappingJournalEntries<crate::memory::physical_access::ExecPublicationPermit, 2>,
    prepared_l3: MappingJournalEntries<crate::arch::aarch64::paging::PreparedUserL3TableV1, 1>,
    published_l3: MappingJournalEntries<crate::arch::aarch64::paging::PublishedUserL3TableV1, 1>,
    applied: usize,
    last_shootdown_sequence: Option<u64>,
    terminal: bool,
}

impl<'authority> AddressSpaceMappingTransactionV1<'authority> {
    fn prepare(
        authority: &'authority ExactPageTableMutationAuthorityV1,
        capacity: usize,
    ) -> Result<Self, Errno> {
        Self::prepare_borrowed(ExactPageTableMutationBorrowV1::Single(authority), capacity)
    }
    fn prepare_borrowed(
        authority: ExactPageTableMutationBorrowV1<'authority>,
        capacity: usize,
    ) -> Result<Self, Errno> {
        if capacity == 0 || !authority.revalidate() {
            return Err(EBUSY);
        }
        Ok(Self {
            authority,
            journal: StagedDescriptors::reserve(capacity)?,
            exec_publications: MappingJournalEntries::reserve(
                capacity.checked_mul(2).ok_or(ENOMEM)?,
            )?,
            prepared_l3: MappingJournalEntries::reserve(capacity)?,
            published_l3: MappingJournalEntries::reserve(capacity)?,
            applied: 0,
            last_shootdown_sequence: None,
            terminal: false,
        })
    }

    fn stage_leaf(
        &mut self,
        va: u64,
        before: Option<u64>,
        after: Option<u64>,
    ) -> Result<(), Errno> {
        self.stage_leaf_observed(va, before, after)
            .map_err(|_| EBUSY)
    }

    fn stage_leaf_observed(
        &mut self,
        va: u64,
        before: Option<u64>,
        after: Option<u64>,
    ) -> Result<(), abi::fatal_page_fault_failure::Site> {
        use crate::arch::aarch64::paging::UserL3PreparationError as L3;
        use abi::fatal_page_fault_failure::Site;
        if self.terminal || !self.journal.can_stage(va) {
            return Err(Site::StageLeafJournal);
        }
        if !self.authority.permits(self.authority.pid(), va, PAGE_SIZE) {
            return Err(Site::StageLeafAuthority);
        }
        if after.is_some() {
            let l2_region_base = va & !(LOW_USER_BLOCK_SIZE - 1);
            let already_prepared = self
                .prepared_l3
                .iter()
                .any(|owner| owner.l2_region_base() == l2_region_base);
            if !already_prepared
                && let Some(owner) = unsafe {
                    crate::arch::aarch64::paging::prepare_user_l3_table_for_leaf(
                        self.authority.context(),
                        va,
                        self.authority.mutation(),
                    )
                }
                .map_err(|error| match error {
                    L3::Address => Site::StageLeafAddress,
                    L3::RootSeal => Site::StageLeafRootSeal,
                    L3::MutationRange => Site::StageLeafMutationRange,
                    L3::UpperTable => Site::StageLeafUpperTable,
                    L3::ForeignDescriptor => Site::StageLeafForeignDescriptor,
                    L3::RootIdentity => Site::StageLeafRootIdentity,
                    L3::PoolPartition => Site::StageLeafPoolPartition,
                    L3::PoolExhausted => Site::StageLeafPoolExhausted,
                    L3::SlotOwner => Site::StageLeafSlotOwner,
                    L3::SlotGeneration => Site::StageLeafSlotGeneration,
                })?
            {
                self.prepared_l3.push(owner);
            }
        }
        // Reserve both the replacement and the exact rollback descriptor
        // before any L3/leaf store. RX -> NX rollback must not allocate later.
        for descriptor in [before.unwrap_or(0), after.unwrap_or(0)] {
            if let Some(permit) =
                crate::memory::physical_access::ExecPublicationPermit::for_descriptor(
                    crate::memory::physical_access_core::PublicationKey {
                        root: self.authority.context().root_phys(),
                        root_generation: self.authority.context().root_allocation_generation(),
                        va,
                        len: PAGE_SIZE,
                    },
                    descriptor,
                    0x0000_FFFF_FFFF_F000,
                )
                .map_err(|error| {
                    use crate::memory::physical_access_core::ExecReserveError as E;
                    match error {
                        E::Invalid => Site::StageLeafExecInvalid,
                        E::PhysicalFence => Site::StageLeafExecPhysicalFence,
                        E::RetiringRoot => Site::StageLeafExecRetiringRoot,
                        E::StagingLimit => Site::StageLeafExecStagingLimit,
                        E::PublicationLimit => Site::StageLeafExecPublicationLimit,
                        E::StagingStorage => Site::StageLeafExecStagingStorage,
                        E::PublicationStorage => Site::StageLeafExecPublicationStorage,
                        E::NonceExhausted => Site::StageLeafExecNonceExhausted,
                    }
                })?
            {
                self.exec_publications.push(permit);
            }
        }
        self.journal
            .try_push(AddressSpaceDescriptorJournalV1::Leaf4K { va, before, after })
            .unwrap_or_else(|_| page_table_mutation_invariant_fail_stop());
        Ok(())
    }

    fn stage_block(&mut self, va: u64, before: u64, after: u64) -> Result<(), Errno> {
        if self.terminal
            || !self.journal.can_stage(va)
            || !self
                .authority
                .permits(self.authority.pid(), va, LOW_USER_BLOCK_SIZE)
        {
            return Err(EBUSY);
        }
        for descriptor in [before, after] {
            if let Some(permit) =
                crate::memory::physical_access::ExecPublicationPermit::for_descriptor(
                    crate::memory::physical_access_core::PublicationKey {
                        root: self.authority.context().root_phys(),
                        root_generation: self.authority.context().root_allocation_generation(),
                        va,
                        len: LOW_USER_BLOCK_SIZE,
                    },
                    descriptor,
                    0x0000_FFFF_FFE0_0000,
                )
                .map_err(|_| EBUSY)?
            {
                self.exec_publications.push(permit);
            }
        }
        self.journal
            .try_push(AddressSpaceDescriptorJournalV1::Block2M { va, before, after })
            .unwrap_or_else(|_| page_table_mutation_invariant_fail_stop());
        Ok(())
    }

    fn rollback_applied_or_fail_stop(&mut self) {
        for entry in self.journal[..self.applied].iter().copied().rev() {
            let exact = match entry {
                AddressSpaceDescriptorJournalV1::Leaf4K { va, before, after } => unsafe {
                    crate::arch::aarch64::paging::replace_user_page_desc_4k_exact_guarded_in_context(
                        self.authority.context(),
                        va,
                        after,
                        before,
                        self.authority.mutation(),
                    )
                }
                .map(|receipt| (receipt, after.unwrap_or(0), before.unwrap_or(0))),
                AddressSpaceDescriptorJournalV1::Block2M { va, before, after } => unsafe {
                    crate::arch::aarch64::paging::replace_low_user_block_desc_2m_exact_guarded_in_context(
                        self.authority.context(),
                        va,
                        after,
                        before,
                        self.authority.mutation(),
                    )
                }
                .map(|receipt| (receipt, after, before)),
            };
            match exact {
                Ok((receipt, expected, replacement))
                    if receipt.previous_descriptor() == expected
                        && receipt.replacement_descriptor() == replacement
                        && receipt.has_completed_inner_shareable_shootdown() =>
                {
                    if let Some(sequence) = receipt.final_shootdown_sequence() {
                        if self
                            .last_shootdown_sequence
                            .is_some_and(|previous| sequence <= previous)
                        {
                            page_table_mutation_invariant_fail_stop();
                        }
                        self.last_shootdown_sequence = Some(sequence);
                    }
                }
                _ => page_table_mutation_invariant_fail_stop(),
            }
        }
        self.applied = 0;
        while let Some(owner) = self.published_l3.pop() {
            let completion = unsafe {
                owner.rollback_or_fail_stop(self.authority.context(), self.authority.mutation())
            };
            if !completion.is_complete()
                || self
                    .last_shootdown_sequence
                    .is_some_and(|previous| completion.sequence() <= previous)
            {
                page_table_mutation_invariant_fail_stop();
            }
            self.last_shootdown_sequence = Some(completion.sequence());
        }
        let completion =
            unsafe { crate::arch::aarch64::paging::tlb_shootdown_inner_shareable_all_v1() };
        if !completion.is_complete()
            || self
                .last_shootdown_sequence
                .is_some_and(|previous| completion.sequence() <= previous)
        {
            page_table_mutation_invariant_fail_stop();
        }
        self.last_shootdown_sequence = Some(completion.sequence());
    }

    /// Apply the complete descriptor journal.  Any mutation-zero rejection is
    /// converted back to an ordinary error only after exact rollback.  The
    /// unknown-outcome branch fail-stops before this owner or the composed
    /// caller's allocator, receipt-image, or RES custodians can be released.
    fn apply(&mut self) -> Result<(), Errno> {
        self.apply_journal(None)
    }

    /// The range is covered by one retained private VMA and its resident inventory.
    /// Stage the exact observations under one quiescent range authority. The
    /// hardware writer still resolves and compares each descriptor before use.
    fn stage_resident_data_unmap(
        &mut self,
        first: u64,
        len: usize,
        receipts: &PageBackingInventory,
        returns: &mut Vec<PageBackingReceipt>,
    ) -> Result<(), Errno> {
        let end = first.checked_add(len as u64).ok_or(EINVAL)?;
        let page_count = len / PAGE_SIZE as usize;
        if !crate::arch::aarch64::paging::DENSE_DATA_RETIREMENT_PAGES.contains(&page_count)
            || !first.is_multiple_of(PAGE_SIZE)
            || !end.is_multiple_of(PAGE_SIZE)
            || self.terminal
            || !self.journal.is_empty()
            || !returns.is_empty()
            || returns.capacity() < page_count
            || !self
                .authority
                .permits(self.authority.pid(), first, len as u64)
        {
            return Err(EBUSY);
        }
        let context = self.authority.context();
        for va in (first..end).step_by(PAGE_SIZE as usize) {
            let (descriptor, receipt) = checked_unmap_leaf(
                context.root_phys(),
                context,
                va,
                receipts,
                self.authority.mutation(),
            )?
            .ok_or(EINVAL)?;
            if receipt.backing_ownership != MappingBackingOwnership::UserPagePoolOwned {
                return Err(EBUSY);
            }
            // An empty journal and this ascending page range are duplicate-free.
            self.journal
                .try_push(AddressSpaceDescriptorJournalV1::Leaf4K {
                    va,
                    before: Some(descriptor),
                    after: None,
                })
                .map_err(|_| EBUSY)?;
            returns.push(receipt);
        }
        if !self.authority.revalidate() {
            return Err(EBUSY);
        }
        Ok(())
    }

    fn publish_prepared_tables(&mut self) -> Result<(), Errno> {
        while let Some(owner) = self.prepared_l3.pop() {
            match unsafe { owner.publish(self.authority.context(), self.authority.mutation()) } {
                Ok(published) => self.published_l3.push(published),
                Err((_error, owner)) => {
                    drop(owner);
                    self.rollback_applied_or_fail_stop();
                    return Err(EBUSY);
                }
            }
        }
        Ok(())
    }

    /// Eager mmap and demand faults share the same fresh-leaf publication.
    /// Executable pages retain the individual descriptor journal.
    fn apply_fresh_pages(
        &mut self,
        prot: u32,
    ) -> Result<Option<crate::arch::aarch64::paging::CompletedDataLeafRun>, Errno> {
        let install = crate::arch::aarch64::paging::DataLeafRunChange::Install;
        if prot & PROT_EXEC == 0 && install.admits_pages(self.journal.len()) {
            if self.terminal || self.applied != 0 || !self.authority.revalidate() {
                return Err(EBUSY);
            }
            self.publish_prepared_tables()?;
            if let Some(completion) = self.apply_owned_data_run(install)? {
                return Ok(Some(completion));
            }
        }
        self.apply()?;
        Ok(None)
    }

    fn finish_fresh_pages(
        self,
        completion: Option<crate::arch::aarch64::paging::CompletedDataLeafRun>,
    ) {
        if let Some(c) = completion {
            self.finish_owned_data_run(crate::arch::aarch64::paging::DataLeafRunChange::Install, c);
        } else {
            self.commit();
        }
    }

    fn apply_owned_data_run(
        &mut self,
        change: crate::arch::aarch64::paging::DataLeafRunChange,
    ) -> Result<Option<crate::arch::aarch64::paging::CompletedDataLeafRun>, Errno> {
        if self.terminal || self.applied != 0 || !self.authority.revalidate() {
            return Err(EBUSY);
        }
        use crate::arch::aarch64::paging::DataLeafRunChange::{Install, Retire};
        use AddressSpaceDescriptorJournalV1::Leaf4K;
        let data_leaf = |entry: &AddressSpaceDescriptorJournalV1| match (change, *entry) {
            (
                Retire,
                Leaf4K {
                    va,
                    before: Some(descriptor),
                    after: None,
                },
            )
            | (
                Install,
                Leaf4K {
                    va,
                    before: None,
                    after: Some(descriptor),
                },
            ) => Some((va, descriptor)),
            _ => None,
        };
        if !self.prepared_l3.is_empty()
            || (change == Retire && !self.published_l3.is_empty())
            || !self.exec_publications.is_empty()
            || self.journal.iter().any(|entry| data_leaf(entry).is_none())
        {
            return Ok(None);
        }
        let leaves = self
            .journal
            .iter()
            .map(|entry| data_leaf(entry).expect("checked data leaf"));
        let completion = unsafe {
            crate::arch::aarch64::paging::change_owned_data_leaf_run(
                change,
                self.authority.context(),
                self.authority.mutation(),
                leaves,
            )
        }
        .map_err(|_| EBUSY)?;
        if let Some(done) = &completion {
            if !done.covers(
                change,
                self.authority.context(),
                self.journal[0].va(),
                self.journal.len(),
            ) || !self.authority.revalidate()
            {
                page_table_mutation_invariant_fail_stop();
            }
            self.applied = self.journal.len();
            self.last_shootdown_sequence = Some(done.sequence());
        }
        Ok(completion)
    }

    fn finish_owned_data_run(
        mut self,
        change: crate::arch::aarch64::paging::DataLeafRunChange,
        completion: crate::arch::aarch64::paging::CompletedDataLeafRun,
    ) {
        if self.terminal
            || self.applied != self.journal.len()
            || !completion.covers(
                change,
                self.authority.context(),
                self.journal[0].va(),
                self.journal.len(),
            )
            || self.last_shootdown_sequence != Some(completion.sequence())
            || !self.authority.revalidate()
        {
            page_table_mutation_invariant_fail_stop();
        }
        // The run's global broadcast also covers newly installed upper
        // descriptors. Keep their exact ownership until software commit.
        while let Some(owner) = self.published_l3.pop() {
            if !owner.resident_exact(self.authority.context()) {
                page_table_mutation_invariant_fail_stop();
            }
            owner.commit();
        }
        self.applied = 0;
        self.terminal = true;
    }

    fn apply_journal(&mut self, demand_va: Option<u64>) -> Result<(), Errno> {
        if self.terminal || self.applied != 0 || !self.authority.revalidate() {
            return Err(EBUSY);
        }
        self.publish_prepared_tables()?;
        for index in 0..self.journal.len() {
            let entry = self.journal[index];
            let exact = match entry {
                // Only one invalid-to-valid data leaf under a pre-existing L3
                // can use a VA-scoped completion. Table publication and all
                // other journal shapes retain the full hierarchy shootdown.
                AddressSpaceDescriptorJournalV1::Leaf4K { va, before: None, after: Some(after) }
                    if demand_va == Some(va) && self.journal.len() == 1 && self.published_l3.is_empty() =>
                unsafe {
                    crate::arch::aarch64::paging::install_demand_leaf_in_context(
                        self.authority.context(), va, after, self.authority.mutation(),
                    )
                }.map(|receipt| (receipt, 0, after)),
                AddressSpaceDescriptorJournalV1::Leaf4K { va, before, after } => unsafe {
                    crate::arch::aarch64::paging::replace_user_page_desc_4k_exact_guarded_in_context(
                        self.authority.context(),
                        va,
                        before,
                        after,
                        self.authority.mutation(),
                    )
                }
                .map(|receipt| (receipt, before.unwrap_or(0), after.unwrap_or(0))),
                AddressSpaceDescriptorJournalV1::Block2M { va, before, after } => unsafe {
                    crate::arch::aarch64::paging::replace_low_user_block_desc_2m_exact_guarded_in_context(
                        self.authority.context(),
                        va,
                        before,
                        after,
                        self.authority.mutation(),
                    )
                }
                .map(|receipt| (receipt, before, after)),
            };
            match exact {
                Ok((receipt, expected, replacement))
                    if receipt.previous_descriptor() == expected
                        && receipt.replacement_descriptor() == replacement
                        && receipt.has_completed_inner_shareable_shootdown() =>
                {
                    if let Some(sequence) = receipt.final_shootdown_sequence() {
                        if self
                            .last_shootdown_sequence
                            .is_some_and(|previous| sequence <= previous)
                        {
                            page_table_mutation_invariant_fail_stop();
                        }
                        self.last_shootdown_sequence = Some(sequence);
                    }
                    self.applied = self
                        .applied
                        .checked_add(1)
                        .filter(|applied| *applied <= self.journal.len())
                        .unwrap_or_else(|| page_table_mutation_invariant_fail_stop());
                }
                Err(
                    crate::arch::aarch64::paging::ExactDescriptorMutationErrorV1::MutationZero(_),
                ) => {
                    self.rollback_applied_or_fail_stop();
                    return Err(EBUSY);
                }
                _ => page_table_mutation_invariant_fail_stop(),
            }
        }
        if !self.authority.revalidate() {
            page_table_mutation_invariant_fail_stop();
        }
        Ok(())
    }

    /// The leaf CAS has already completed its broadcast. Only software page
    /// receipts were published since that barrier. No root-wide completion
    /// token is created or returned by this single-fault path.
    fn finish_demand_page(mut self, va: u64) {
        if self.terminal
            || self.applied != 1
            || self.last_shootdown_sequence.is_none()
            || !matches!(&self.journal[..],
                [AddressSpaceDescriptorJournalV1::Leaf4K { va: actual, before: None, after: Some(_) }] if *actual == va)
            || !self.authority.revalidate()
        {
            page_table_mutation_invariant_fail_stop();
        }
        while let Some(owner) = self.published_l3.pop() {
            owner.commit();
        }
        self.applied = 0;
        self.terminal = true;
    }

    fn commit(mut self) -> KnownAddressSpaceDescriptorCommitV1 {
        if self.terminal || self.applied != self.journal.len() || !self.authority.revalidate() {
            page_table_mutation_invariant_fail_stop();
        }
        let completion =
            unsafe { crate::arch::aarch64::paging::tlb_shootdown_inner_shareable_all_v1() };
        if !completion.is_complete()
            || self
                .last_shootdown_sequence
                .is_some_and(|previous| completion.sequence() <= previous)
        {
            page_table_mutation_invariant_fail_stop();
        }
        self.last_shootdown_sequence = Some(completion.sequence());
        while let Some(owner) = self.published_l3.pop() {
            owner.commit();
        }
        self.applied = 0;
        self.terminal = true;
        KnownAddressSpaceDescriptorCommitV1 {
            root: self.authority.context().root_phys(),
            root_generation: self.authority.context().root_allocation_generation(),
            final_shootdown_sequence: completion.sequence(),
        }
    }
}

impl Drop for AddressSpaceMappingTransactionV1<'_> {
    fn drop(&mut self) {
        if self.terminal {
            return;
        }
        self.rollback_applied_or_fail_stop();
        self.terminal = true;
    }
}

/// Move-only custody for fresh allocator objects that have not yet acquired a
/// committed descriptor+receipt pair.  Drop returns every exact identity only
/// after the descriptor transaction has rolled back (field/drop order keeps
/// the transaction owner outside this object); return drift is terminal.
#[must_use = "fresh mapping allocations must be committed or exactly returned"]
struct PendingUserPageAllocationsV1<'mutation> {
    identities:
        MappingJournalEntries<crate::memory::allocator_provenance_core::AllocationIdentityV1, 1>,
    mutation: &'mutation dyn MappingMutationAuthority,
    terminal: bool,
}

impl<'mutation> PendingUserPageAllocationsV1<'mutation> {
    fn prepare(
        capacity: usize,
        mutation: &'mutation dyn MappingMutationAuthority,
    ) -> Result<Self, Errno> {
        Ok(Self {
            identities: MappingJournalEntries::reserve(capacity)?,
            mutation,
            terminal: false,
        })
    }

    fn push(&mut self, identity: crate::memory::allocator_provenance_core::AllocationIdentityV1) {
        if self.terminal || self.identities.len() == self.identities.capacity() {
            page_table_mutation_invariant_fail_stop();
        }
        self.identities.push(identity);
    }

    fn commit(mut self) {
        self.terminal = true;
    }

    fn return_all_infallible(&mut self) {
        if self.terminal {
            return;
        }
        while let Some(identity) = self.identities.pop() {
            if !crate::arch::aarch64::paging::free_userhi12_page_exact_guarded(
                identity,
                self.mutation,
            ) {
                page_table_mutation_invariant_fail_stop();
            }
        }
        self.terminal = true;
    }
}

impl Drop for PendingUserPageAllocationsV1<'_> {
    fn drop(&mut self) {
        self.return_all_infallible();
    }
}

#[must_use = "fresh low-block allocation must be committed or exactly returned"]
struct PendingUserBlockAllocationV1<'mutation> {
    identity: Option<crate::memory::allocator_provenance_core::AllocationIdentityV1>,
    mutation: &'mutation dyn MappingMutationAuthority,
}

impl<'mutation> PendingUserBlockAllocationV1<'mutation> {
    fn new(
        identity: crate::memory::allocator_provenance_core::AllocationIdentityV1,
        mutation: &'mutation dyn MappingMutationAuthority,
    ) -> Self {
        Self {
            identity: Some(identity),
            mutation,
        }
    }

    fn commit(mut self) {
        self.identity = None;
    }
}

impl Drop for PendingUserBlockAllocationV1<'_> {
    fn drop(&mut self) {
        let Some(identity) = self.identity.take() else {
            return;
        };
        if !crate::arch::aarch64::paging::free_user_block_2m_exact_guarded(
            identity,
            crate::memory::allocator_provenance_core::AllocationClassV1::LowUserBlock,
            self.mutation,
        ) {
            page_table_mutation_invariant_fail_stop();
        }
    }
}

static PROC_MEM: Mutex<ProcMemTable> = Mutex::new(ProcMemTable { slots: Vec::new() });
// The compatibility layer publishes the caller's ceiling at group-limit
// changes and before first dispatch. Mapping admission holds PROC_MEM and
// never needs to take the caller's credential or thread-group locks.
struct PrivateDataCeiling {
    subject: AtomicU32,
    bytes: AtomicU64,
}
static PRIVATE_DATA_CEILINGS: [PrivateDataCeiling; crate::proc::MAX_ENVS] = [const {
    PrivateDataCeiling {
        subject: AtomicU32::new(0),
        bytes: AtomicU64::new(u64::MAX),
    }
};
    crate::proc::MAX_ENVS];

#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn set_private_data_ceiling(pid: u32, bytes: u64) {
    let slot = &PRIVATE_DATA_CEILINGS[crate::proc::pid_index(pid)];
    slot.bytes.store(bytes, Ordering::Release);
    slot.subject.store(pid, Ordering::Release);
}

fn private_data_ceiling(pid: u32) -> u64 {
    let slot = &PRIVATE_DATA_CEILINGS[crate::proc::pid_index(pid)];
    if slot.subject.load(Ordering::Acquire) == pid {
        slot.bytes.load(Ordering::Acquire)
    } else {
        u64::MAX
    }
}

static PROC_MEM_SHARED_OWNER: [AtomicU32; crate::proc::MAX_ENVS] =
    [const { AtomicU32::new(0) }; crate::proc::MAX_ENVS];
static PROC_MEM_COHORT_ROOT: [AtomicU64; crate::proc::MAX_ENVS] =
    [const { AtomicU64::new(0) }; crate::proc::MAX_ENVS];
static PROC_MEM_COHORT_ROOT_GENERATION: [AtomicU64; crate::proc::MAX_ENVS] =
    [const { AtomicU64::new(0) }; crate::proc::MAX_ENVS];
const PROC_MEM_OWNER_TERMINAL_RESERVED: u32 = u32::MAX;
const PROC_MEM_PID_ENCODED_BITS: u32 = crate::proc::PID_INDEX_BITS + u16::BITS;
const _: () = assert!(PROC_MEM_PID_ENCODED_BITS < u32::BITS);
static LAZY_PF_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
static FILE_PF_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
static FILE_PF_ZEOFILL_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
static FILE_PF_POST_TRACE_COUNT: AtomicU32 = AtomicU32::new(0);

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "AArch protected-endpoint extent errors are Phase 5 substrate staged until Phase 6 production-origin construction"
    )
)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AarchProtectedEndpointExtentAllocationErrorV1 {
    InvalidPageCount,
    Capacity,
    Allocation,
    Fragmented,
}

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "AArch contiguous endpoint geometry is Phase 5 substrate staged until Phase 6 production-origin construction"
    )
)]
fn contiguous_pfn_geometry_v1(
    mut physical_pages: impl ExactSizeIterator<Item = u64>,
) -> Option<(u32, u32)> {
    let page_count = physical_pages.len();
    let first = physical_pages.next()?;
    if first == 0 || first & (PAGE_SIZE - 1) != 0 {
        return None;
    }
    for (index, physical) in physical_pages.enumerate() {
        let offset = u64::try_from(index.checked_add(1)?)
            .ok()?
            .checked_mul(PAGE_SIZE)?;
        if physical != first.checked_add(offset)? {
            return None;
        }
    }
    let base_pfn = u32::try_from(first >> 12).ok()?;
    let page_count = u32::try_from(page_count).ok()?;
    (base_pfn != 0 && page_count != 0).then_some((base_pfn, page_count))
}

fn release_aarch_endpoint_extent_allocations_infallible(
    allocations: &mut Vec<crate::memory::allocator_provenance_core::AllocationIdentityV1>,
) {
    for allocation in allocations.drain(..).rev() {
        if !crate::arch::aarch64::paging::free_userhi12_page_exact(allocation) {
            page_table_mutation_invariant_fail_stop();
        }
    }
}

/// Exact allocator custody for one physically contiguous protected-endpoint
/// extent. Four independently constructed values back the four endpoint
/// regions; no PFN range or borrowed marker can manufacture this authority.
#[must_use = "protected endpoint extent allocation must remain owned until endpoint teardown"]
pub(crate) struct AarchUnpublishedAllocatorResCustodyV1 {
    base_pfn: u32,
    page_count: u32,
    allocations: Vec<crate::memory::allocator_provenance_core::AllocationIdentityV1>,
    initialized_region_role: u16,
    initialized_endpoint_generation: u64,
    terminal: bool,
}

impl AarchUnpublishedAllocatorResCustodyV1 {
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "AArch endpoint allocation entry is Phase 5 substrate staged until Phase 6 production-origin construction"
        )
    )]
    pub(crate) fn try_allocate_contiguous(
        page_count: u32,
    ) -> Result<Self, AarchProtectedEndpointExtentAllocationErrorV1> {
        let count = usize::try_from(page_count)
            .map_err(|_| AarchProtectedEndpointExtentAllocationErrorV1::InvalidPageCount)?;
        if count == 0 {
            return Err(AarchProtectedEndpointExtentAllocationErrorV1::InvalidPageCount);
        }
        let mut allocations = crate::arch::aarch64::paging::alloc_user_pages_contiguous_typed(count)
            .map_err(|error| match error {
                crate::memory::allocator_provenance_core::AllocatorProvenanceError::InvalidRange => {
                    AarchProtectedEndpointExtentAllocationErrorV1::Fragmented
                }
                crate::memory::allocator_provenance_core::AllocatorProvenanceError::CapacityExhausted
                | crate::memory::allocator_provenance_core::AllocatorProvenanceError::RecordStorageExhausted
                | crate::memory::allocator_provenance_core::AllocatorProvenanceError::ReturnCreditStorageExhausted
                | crate::memory::allocator_provenance_core::AllocatorProvenanceError::PhysicalExtentExhausted => {
                    AarchProtectedEndpointExtentAllocationErrorV1::Capacity
                }
                _ => AarchProtectedEndpointExtentAllocationErrorV1::Allocation,
            })?;
        let Some((base_pfn, observed_page_count)) = contiguous_pfn_geometry_v1(
            allocations
                .iter()
                .map(|allocation| allocation.physical_start()),
        ) else {
            release_aarch_endpoint_extent_allocations_infallible(&mut allocations);
            return Err(AarchProtectedEndpointExtentAllocationErrorV1::Fragmented);
        };
        if observed_page_count != page_count {
            release_aarch_endpoint_extent_allocations_infallible(&mut allocations);
            return Err(AarchProtectedEndpointExtentAllocationErrorV1::Fragmented);
        }
        let owner = Self {
            base_pfn,
            page_count,
            allocations,
            initialized_region_role: 0,
            initialized_endpoint_generation: 0,
            terminal: false,
        };
        if !owner.resident_exact_v1() {
            core::mem::forget(owner);
            page_table_mutation_invariant_fail_stop();
        }
        Ok(owner)
    }

    fn resident_exact_v1(&self) -> bool {
        if self.terminal
            || self.base_pfn == 0
            || self.page_count == 0
            || self.allocations.len() != self.page_count as usize
        {
            return false;
        }
        self.allocations
            .iter()
            .enumerate()
            .all(|(index, allocation)| {
                let expected = u64::try_from(index)
                    .ok()
                    .and_then(|index| index.checked_mul(PAGE_SIZE))
                    .and_then(|offset| (u64::from(self.base_pfn) << 12).checked_add(offset));
                expected == Some(allocation.physical_start())
                    && allocation.domain()
                        == crate::memory::allocator_provenance_core::AllocatorDomainV1::UserPage4K
                    && allocation.class()
                        == crate::memory::allocator_provenance_core::AllocationClassV1::UserData
                    && allocation.byte_len() == PAGE_SIZE
                    && crate::arch::aarch64::paging::observe_user_page_allocation(
                        allocation.physical_start(),
                    )
                    .is_some_and(|witness| witness.identity() == *allocation)
            })
    }
}

impl crate::protected_endpoint::ProtectedEndpointContiguousAllocationCustodyV1
    for AarchUnpublishedAllocatorResCustodyV1
{
    fn base_pfn(&self) -> u32 {
        self.base_pfn
    }

    fn page_count(&self) -> u32 {
        self.page_count
    }

    fn resident_exact(&self) -> bool {
        self.resident_exact_v1()
    }

    fn initialize_lifecycle_service_admission_region_exact(
        &mut self,
        region_role: u16,
        endpoint_generation: u64,
    ) -> bool {
        if !self.resident_exact_v1()
            || self.initialized_region_role != 0
            || self.initialized_endpoint_generation != 0
        {
            return false;
        }
        let Some(region_bytes) = usize::try_from(self.page_count)
            .ok()
            .and_then(|pages| pages.checked_mul(PAGE_SIZE as usize))
        else {
            return false;
        };
        let physical = u64::from(self.base_pfn) << 12;
        let initialized = unsafe {
            crate::protected_endpoint::initialize_lifecycle_service_admission_region_exact_v1(
                crate::arch::aarch64::paging::phys_to_virt(physical),
                region_bytes,
                region_role,
                endpoint_generation,
            )
        };
        if initialized {
            self.initialized_region_role = region_role;
            self.initialized_endpoint_generation = endpoint_generation;
        }
        initialized
    }

    fn lifecycle_service_admission_region_initialized_exact(
        &self,
        region_role: u16,
        endpoint_generation: u64,
    ) -> bool {
        self.resident_exact_v1()
            && self.initialized_region_role == region_role
            && self.initialized_endpoint_generation == endpoint_generation
    }
}

impl Drop for AarchUnpublishedAllocatorResCustodyV1 {
    fn drop(&mut self) {
        if self.terminal {
            return;
        }
        if !self.resident_exact_v1() {
            self.terminal = true;
            page_table_mutation_invariant_fail_stop();
        }
        release_aarch_endpoint_extent_allocations_infallible(&mut self.allocations);
        self.terminal = true;
    }
}

#[inline]
fn shared_owner_for_pid(pid: u32) -> u32 {
    let idx = crate::proc::pid_index(pid);
    if idx >= PROC_MEM_SHARED_OWNER.len() {
        return pid;
    }
    let owner = PROC_MEM_SHARED_OWNER[idx].load(Ordering::Acquire);
    if owner == 0 { pid } else { owner }
}

pub fn shared_vm_owner_for_pid(pid: u32) -> u32 {
    shared_owner_for_pid(pid)
}

fn has_shared_aliases(owner_pid: u32) -> bool {
    let owner_idx = crate::proc::pid_index(owner_pid);
    for (idx, slot) in PROC_MEM_SHARED_OWNER.iter().enumerate() {
        if idx == owner_idx {
            continue;
        }
        if slot.load(Ordering::Acquire) == owner_pid {
            return true;
        }
    }
    false
}

#[inline]
fn proc_mem_cohort_is_visible_exact(pid: u32) -> bool {
    let index = crate::proc::pid_index(pid);
    if index >= PROC_MEM_COHORT_ROOT.len() {
        return false;
    }
    let root = PROC_MEM_COHORT_ROOT[index].load(Ordering::Acquire);
    let root_generation = PROC_MEM_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire);
    if root == 0 && root_generation == 0 {
        return true;
    }
    if root == 0 || root_generation == 0 {
        return false;
    }
    crate::proc::unpublished_generation::published_execution_generation_admission_for_pid_root(
        pid, root,
    )
    .is_some_and(|admission| admission.identity().root_generation() == root_generation)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcMemTeardownError {
    InvalidPid,
    WrongRoot,
    SharedRootOwnership,
    BackingResourceTransactionRequired,
    ContextUnavailable,
    LeaseBusy,
    PreflightFailed,
    MutationFailed,
    ReclaimFailed,
    RollbackFailed,
}

fn try_snapshot_proc_mem_record(
    record: &ProcMemRecord,
) -> Result<ProcMemRecord, ProcMemTeardownError> {
    record
        .try_clone_for_mapping_transaction()
        .map_err(|_| ProcMemTeardownError::PreflightFailed)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcMemTeardownReceipt {
    pub pid: u32,
    pub root: u64,
    pub shared_root_remaining: u32,
    pub successor_pid: u32,
    pub prior_shared_owner_pid: u32,
    pub shared_record_transferred: bool,
    pub unmapped_pages: u32,
    pub unmapped_blocks: u32,
    pub expected_high_leaf_count: u32,
    pub cleared_high_leaf_count: u32,
    pub retained_foreign_pages: u32,
    pub proc_mem_removed: bool,
    pub page_tables_reclaimed: bool,
}

/// Registry guard and exact RES dependency inventory retained from preflight
/// through the terminal descriptor/TLBI suffix.
struct MappingResourceGroupExitCustodyV1 {
    registry: MutexGuard<'static, MappingDependencyRegistryV1<MappingResourceDependencyV1>>,
    dependency_witnesses: Vec<ResGroupExitDependencyWitnessV1>,
    source_pid: u32,
    terminal: bool,
}

impl MappingResourceGroupExitCustodyV1 {
    fn dependency_witnesses(&self) -> &[ResGroupExitDependencyWitnessV1] {
        &self.dependency_witnesses
    }

    fn commit_last_root_after_tlbi_infallible(mut self) {
        let source_pid = self.source_pid;
        let mut index = self.registry.len();
        while index != 0 {
            index -= 1;
            if self.registry[index].pid == source_pid {
                let dependency = self.registry.swap_remove(index);
                drop(dependency);
            }
        }
        retire_endpoint_mmio_after_known_root_detach(source_pid);
        self.terminal = true;
    }
}

impl Drop for MappingResourceGroupExitCustodyV1 {
    fn drop(&mut self) {
        // Until a terminal commit, registry entries and pins remain unchanged;
        // dropping the guard is the complete reversible abort.
        if self.terminal {
            return;
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct SharedOwnerWriteJournalV1 {
    index: usize,
    expected_owner_pid: u32,
    replacement_owner_pid: u32,
}

struct ProcMemGroupExitPlanV1 {
    source_mapping_pid: u32,
    source_record_index: usize,
    owner_writes: Vec<SharedOwnerWriteJournalV1>,
    record_snapshot: Option<ProcMemRecord>,
    high_pages: Vec<UserPageTeardownJournal>,
    resource_actions: Vec<crate::memory::proc_mem_group_exit_core::ResourceTerminalActionV1>,
    low_blocks: Vec<LowBlockTeardownJournal>,
    paging_inventory: crate::arch::aarch64::paging::UserPageTableReclaimPlan,
    // Explicit terminal snapshot: the group-exit owner, not a Proc reader pin,
    // excludes identity replacement after terminal preparation begins.
    context: crate::arch::aarch64::paging::AddressSpaceMutationContext,
}

fn prepare_mapping_resource_group_exit_custody(
    plan: &ProcMemGroupExitPlanV1,
) -> Result<MappingResourceGroupExitCustodyV1, ProcMemTeardownError> {
    let registry = MAPPING_RESOURCE_DEPENDENCIES.lock();
    let source_pid = plan.source_mapping_pid;
    let record = plan.record_snapshot.as_ref();
    {
        let foreign = ENDPOINT_MMIO_DEPENDENCIES.lock();
        if foreign.leaves.iter().any(|d| {
            d.witness.identity.target.pid == source_pid
                && record.is_none_or(|r| {
                    r.page_backing(d.witness.virtual_page()).is_none_or(|p| {
                        p.provenance != PageBackingProvenanceV1::EndpointBar(d.witness)
                            || !endpoint_receipt_matches_in_registry(p, &foreign.leaves)
                    })
                })
        }) {
            return Err(ProcMemTeardownError::PreflightFailed);
        }
    }
    let dependency_witnesses = group_exit_dependency_counts(
        record,
        source_pid,
        registry.iter().map(|d| (d.pid, d.va, d.resource, &d.pin)),
        page_backing_receipt_provenance_matches,
        |pin, resource| pin.matches_authority_exact(resource.res_id, resource.authority()),
    )
    .map_err(|_| ProcMemTeardownError::PreflightFailed)?;
    // The plan producer sorts unique actions by resource ID before publication.
    for witness in &dependency_witnesses {
        if witness.armed_count <= witness.terminal_count {
            return Err(ProcMemTeardownError::PreflightFailed);
        }
        let index = plan
            .resource_actions
            .binary_search_by_key(&witness.res.0, |action| action.resource_id)
            .map_err(|_| ProcMemTeardownError::PreflightFailed)?;
        let action = &plan.resource_actions[index];
        if action.owner_pid != witness.authority.meta.owner
            || action.generation != witness.authority.meta.generation
            || (action.disposition
                == crate::memory::proc_mem_group_exit_core::BackingResourceDispositionV1::Release
                && witness.terminal_count != 0)
        {
            return Err(ProcMemTeardownError::PreflightFailed);
        }
    }
    Ok(MappingResourceGroupExitCustodyV1 {
        registry,
        dependency_witnesses,
        source_pid,
        terminal: false,
    })
}

#[allow(
    dead_code,
    reason = "consumed when the composed terminal connects paging, resource and ProcMem commit"
)]
struct ProcMemGroupExitTerminalBodyV1 {
    mapping_dependencies: Option<MappingResourceGroupExitCustodyV1>,
    ram_backings: Option<crate::memory::ram_resource::RamGroupExitPhysicalV1>,
    source_record_index: usize,
    record_snapshot: Option<ProcMemRecord>,
    high_pages: Vec<UserPageTeardownJournal>,
    resource_actions: Vec<crate::memory::proc_mem_group_exit_core::ResourceTerminalActionV1>,
    low_blocks: Vec<LowBlockTeardownJournal>,
    allocator_paging_binding: crate::arch::aarch64::paging::UserPageTableAllocatorPreparedBindingV1,
    context: crate::arch::aarch64::paging::AddressSpaceMutationContext,
}

/// Allocation-complete owner of the ProcMem terminal write journal and the
/// lossless non-owner body of one group-exit plan.
///
/// Ordinary single-root preparation destructures this before the RES fence.
/// The initial pair prepares its final paging inventory after endpoint removal
/// under retained RES custody; that suffix is still fallible and quarantines
/// on failure. No journal-empty raw plan or physical return can escape.
struct ProcMemGroupExitPreparedTerminalPlanV1 {
    owner_writes: Vec<SharedOwnerWriteJournalV1>,
    body: ProcMemGroupExitTerminalBodyV1,
}

impl ProcMemGroupExitPreparedTerminalPlanV1 {
    fn dependency_witnesses(&self) -> &[ResGroupExitDependencyWitnessV1] {
        self.body
            .ram_backings
            .as_ref()
            .unwrap_or_else(|| page_table_mutation_invariant_fail_stop())
            .dependency_witnesses()
    }

    fn matches_ram_reservation(
        &self,
        resources: &ResGroupExitReservation<'static, RES_TABLE_SIZE>,
    ) -> bool {
        self.body
            .ram_backings
            .as_ref()
            .is_some_and(|ram| ram.matches_reservation(resources))
    }

    fn from_plan(
        plan: ProcMemGroupExitPlanV1,
        root: u64,
        address_space_incarnation: u64,
        mapping_reservation_id: Option<u64>,
        root_members: &[u32],
        retiring_members: &[u32],
        required: &[ResGroupExitResourceWitness],
    ) -> Result<Self, ProcMemTeardownError> {
        let mapping_dependencies = prepare_mapping_resource_group_exit_custody(&plan)?;
        let ram_backings = crate::memory::ram_resource::RamGroupExitPhysicalV1::prepare(
            root,
            address_space_incarnation,
            mapping_reservation_id,
            root_members,
            retiring_members,
            required,
            mapping_dependencies.dependency_witnesses(),
        )
        .map_err(|_| ProcMemTeardownError::PreflightFailed)?;
        Self::from_plan_with_resource_owners(
            plan,
            root,
            address_space_incarnation,
            Some(mapping_dependencies),
            Some(ram_backings),
        )
    }

    // The initial pair retains these two registries once in its outer owner.
    // Ordinary single-root callers always pass their exact owned registries.
    fn from_plan_with_resource_owners(
        plan: ProcMemGroupExitPlanV1,
        root: u64,
        address_space_incarnation: u64,
        mapping_dependencies: Option<MappingResourceGroupExitCustodyV1>,
        ram_backings: Option<crate::memory::ram_resource::RamGroupExitPhysicalV1>,
    ) -> Result<Self, ProcMemTeardownError> {
        let ProcMemGroupExitPlanV1 {
            source_mapping_pid: _,
            source_record_index,
            owner_writes,
            context,
            record_snapshot,
            high_pages,
            resource_actions,
            low_blocks,
            paging_inventory,
        } = plan;
        let allocator_paging_binding = prepare_last_root_allocator_paging_binding_before_res(
            root,
            address_space_incarnation,
            &high_pages,
            &low_blocks,
            paging_inventory,
        )?;
        Ok(Self {
            owner_writes,
            body: ProcMemGroupExitTerminalBodyV1 {
                mapping_dependencies,
                ram_backings,
                source_record_index,
                context,
                record_snapshot,
                high_pages,
                resource_actions,
                low_blocks,
                allocator_paging_binding,
            },
        })
    }
}

fn prepare_last_root_allocator_paging_binding_before_res(
    root: u64,
    address_space_incarnation: u64,
    high_pages: &[UserPageTeardownJournal],
    low_blocks: &[LowBlockTeardownJournal],
    paging_inventory: crate::arch::aarch64::paging::UserPageTableReclaimPlan,
) -> Result<
    crate::arch::aarch64::paging::UserPageTableAllocatorPreparedBindingV1,
    ProcMemTeardownError,
> {
    if root == 0 || address_space_incarnation == 0 {
        return Err(ProcMemTeardownError::PreflightFailed);
    }

    let owned_page_count = high_pages
        .iter()
        .filter(|page| page.backing_ownership == MappingBackingOwnership::UserPagePoolOwned)
        .count();
    let owned_block_count = low_blocks
        .iter()
        .filter(|block| block.backing_ownership == MappingBackingOwnership::UserBlockPoolOwned)
        .count();
    let mut exact_user_leaves = Vec::new();
    exact_user_leaves
        .try_reserve_exact(high_pages.len())
        .map_err(|_| ProcMemTeardownError::PreflightFailed)?;
    let mut page_identities = Vec::new();
    page_identities
        .try_reserve_exact(owned_page_count)
        .map_err(|_| ProcMemTeardownError::PreflightFailed)?;
    for page in high_pages {
        exact_user_leaves.push(
            crate::arch::aarch64::paging::UserPageTableLeafIdentityV1::new(
                page.va,
                page.descriptor,
                page.physical,
            )
            .map_err(|_| ProcMemTeardownError::PreflightFailed)?,
        );
        if page.backing_ownership != MappingBackingOwnership::UserPagePoolOwned {
            continue;
        }
        page_identities.push(
            page.allocator_identity
                .ok_or(ProcMemTeardownError::PreflightFailed)?,
        );
    }
    let mut block_identities = Vec::new();
    block_identities
        .try_reserve_exact(owned_block_count)
        .map_err(|_| ProcMemTeardownError::PreflightFailed)?;
    let mut exact_low_user_blocks = Vec::new();
    exact_low_user_blocks
        .try_reserve_exact(low_blocks.len())
        .map_err(|_| ProcMemTeardownError::PreflightFailed)?;
    for block in low_blocks {
        exact_low_user_blocks.push(
            crate::arch::aarch64::paging::LowUserBlockDescriptorIdentityV1::new(
                block.va,
                block.descriptor,
                block.physical,
                block.backing_ownership == MappingBackingOwnership::UserBlockPoolOwned,
            )
            .map_err(|_| ProcMemTeardownError::PreflightFailed)?,
        );
        if block.backing_ownership != MappingBackingOwnership::UserBlockPoolOwned {
            continue;
        }
        block_identities.push(
            block
                .allocator_identity
                .ok_or(ProcMemTeardownError::PreflightFailed)?,
        );
    }
    if page_identities.len() != owned_page_count
        || block_identities.len() != owned_block_count
        || exact_low_user_blocks.len() != low_blocks.len()
    {
        return Err(ProcMemTeardownError::PreflightFailed);
    }

    let paging = crate::arch::aarch64::paging::prepare_reclaim_user_tables_and_bootinfo_terminal(
        paging_inventory,
    );
    if !paging.matches_exact_root(root) || paging.expected_nonzero_leaf_count() != high_pages.len()
    {
        return Err(ProcMemTeardownError::PreflightFailed);
    }
    let paging = crate::arch::aarch64::paging::bind_reclaim_user_tables_and_bootinfo_exact_leaves(
        paging,
        exact_user_leaves,
    )
    .map_err(|_| ProcMemTeardownError::PreflightFailed)?;
    let paging =
        crate::arch::aarch64::paging::bind_reclaim_user_tables_and_bootinfo_exact_low_blocks(
            paging,
            exact_low_user_blocks,
        )
        .map_err(|_| ProcMemTeardownError::PreflightFailed)?;
    let storage =
        crate::arch::aarch64::paging::prepare_user_allocator_return_batch_binding_owned_exact(
            root,
            address_space_incarnation,
            page_identities,
            block_identities,
        )
        .map_err(|_| ProcMemTeardownError::PreflightFailed)?;
    let required_returns =
        crate::arch::aarch64::paging::arm_user_allocator_return_batch_bound_exact(storage)
            .map_err(|_| ProcMemTeardownError::PreflightFailed)?;
    let exact_pages = required_returns
        .exact_page_identities()
        .ok_or(ProcMemTeardownError::PreflightFailed)?;
    let exact_blocks = required_returns
        .exact_block_identities()
        .ok_or(ProcMemTeardownError::PreflightFailed)?;
    let page_journal_matches = high_pages
        .iter()
        .filter(|page| page.backing_ownership == MappingBackingOwnership::UserPagePoolOwned)
        .map(|page| page.allocator_identity)
        .eq(exact_pages.iter().copied().map(Some));
    let block_journal_matches = low_blocks
        .iter()
        .filter(|block| block.backing_ownership == MappingBackingOwnership::UserBlockPoolOwned)
        .map(|block| block.allocator_identity)
        .eq(exact_blocks.iter().copied().map(Some));
    if !required_returns.matches_exact_binding(
        root,
        address_space_incarnation,
        exact_pages,
        exact_blocks,
    ) || exact_pages.len() != owned_page_count
        || exact_blocks.len() != owned_block_count
        || !page_journal_matches
        || !block_journal_matches
    {
        return Err(ProcMemTeardownError::PreflightFailed);
    }

    crate::arch::aarch64::paging::bind_reclaim_user_tables_and_bootinfo_required_returns(
        paging,
        required_returns,
    )
    .map_err(|_| ProcMemTeardownError::PreflightFailed)
}

#[derive(Clone, Copy)]
struct ProcMemRecordTerminalActionV1 {
    source_record_index: usize,
    record_present: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ProcMemOwnerRecordCommittedV1 {
    owner_write_count: usize,
    record_cleared: bool,
}

/// Pre-frontier ownership of the ProcMem record table and every shared-owner
/// slot named by one exact group-exit plan. `PROC_MEM` is acquired before owner
/// sentinel installation, matching existing record-then-owner mutation order.
pub(crate) struct ProcMemOwnerRecordTerminalSealV1<'state> {
    table: MutexGuard<'state, ProcMemTable>,
    owner_slots: &'state [AtomicU32],
    owner_writes: Vec<SharedOwnerWriteJournalV1>,
    record_action: ProcMemRecordTerminalActionV1,
    finalized: bool,
}

fn arm_proc_mem_owner_record_terminal_with_state<'state>(
    table: &'state Mutex<ProcMemTable>,
    owner_slots: &'state [AtomicU32],
    owner_writes: Vec<SharedOwnerWriteJournalV1>,
    source_record_index: usize,
    source_record_snapshot: Option<&ProcMemRecord>,
) -> Result<
    ProcMemOwnerRecordTerminalSealV1<'state>,
    (ProcMemTeardownError, Vec<SharedOwnerWriteJournalV1>),
> {
    for (position, write) in owner_writes.iter().copied().enumerate() {
        if write.index >= owner_slots.len()
            || write.expected_owner_pid >> PROC_MEM_PID_ENCODED_BITS != 0
            || write.replacement_owner_pid >> PROC_MEM_PID_ENCODED_BITS != 0
            || owner_writes[..position]
                .iter()
                .any(|prior| prior.index == write.index)
        {
            return Err((ProcMemTeardownError::PreflightFailed, owner_writes));
        }
    }

    let table = table.lock();
    let live_source = table
        .slots
        .get(source_record_index)
        .and_then(Option::as_ref);
    if live_source != source_record_snapshot
        || (source_record_snapshot.is_some() && source_record_index >= table.slots.len())
    {
        return Err((ProcMemTeardownError::PreflightFailed, owner_writes));
    }
    let record_action = ProcMemRecordTerminalActionV1 {
        source_record_index,
        record_present: source_record_snapshot.is_some(),
    };

    let mut armed_count = 0usize;
    for write in &owner_writes {
        if owner_slots[write.index]
            .compare_exchange(
                write.expected_owner_pid,
                PROC_MEM_OWNER_TERMINAL_RESERVED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            for armed in owner_writes[..armed_count].iter().rev() {
                if owner_slots[armed.index]
                    .compare_exchange(
                        PROC_MEM_OWNER_TERMINAL_RESERVED,
                        armed.expected_owner_pid,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_err()
                {
                    proc_mem_owner_terminal_fail_stop();
                }
            }
            return Err((ProcMemTeardownError::SharedRootOwnership, owner_writes));
        }
        armed_count += 1;
    }

    Ok(ProcMemOwnerRecordTerminalSealV1 {
        table,
        owner_slots,
        owner_writes,
        record_action,
        finalized: false,
    })
}

#[allow(
    dead_code,
    reason = "consumed when the composed group-exit terminal connects ProcMem"
)]
struct ProcMemGroupExitOwnerRecordArmedV1 {
    owner_record: ProcMemOwnerRecordTerminalSealV1<'static>,
    body: ProcMemGroupExitTerminalBodyV1,
}

#[allow(
    dead_code,
    reason = "consumed when the composed group-exit terminal connects ProcMem"
)]
fn arm_proc_mem_owner_record_terminal_for_prepared_plan(
    prepared_plan: ProcMemGroupExitPreparedTerminalPlanV1,
) -> Result<
    ProcMemGroupExitOwnerRecordArmedV1,
    (ProcMemTeardownError, ProcMemGroupExitPreparedTerminalPlanV1),
> {
    let ProcMemGroupExitPreparedTerminalPlanV1 { owner_writes, body } = prepared_plan;
    let armed = arm_proc_mem_owner_record_terminal_with_state(
        &PROC_MEM,
        &PROC_MEM_SHARED_OWNER,
        owner_writes,
        body.source_record_index,
        body.record_snapshot.as_ref(),
    );
    match armed {
        Ok(owner_record) => Ok(ProcMemGroupExitOwnerRecordArmedV1 { owner_record, body }),
        Err((error, owner_writes)) => Err((
            error,
            ProcMemGroupExitPreparedTerminalPlanV1 { owner_writes, body },
        )),
    }
}

#[allow(
    dead_code,
    reason = "consumed when the composed group-exit terminal connects ProcMem"
)]
impl ProcMemOwnerRecordTerminalSealV1<'_> {
    fn commit_infallible(mut self) -> ProcMemOwnerRecordCommittedV1 {
        let ProcMemRecordTerminalActionV1 {
            source_record_index,
            record_present: record_cleared,
        } = self.record_action;
        if record_cleared {
            let _ = self.table.slots[source_record_index].take();
        }
        for write in &self.owner_writes {
            if self.owner_slots[write.index]
                .compare_exchange(
                    PROC_MEM_OWNER_TERMINAL_RESERVED,
                    write.replacement_owner_pid,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
            {
                proc_mem_owner_terminal_fail_stop();
            }
        }
        let committed = ProcMemOwnerRecordCommittedV1 {
            owner_write_count: self.owner_writes.len(),
            record_cleared,
        };
        self.finalized = true;
        committed
    }

    fn restore(&mut self) {
        if self.finalized {
            return;
        }
        for write in self.owner_writes.iter().rev() {
            if self.owner_slots[write.index]
                .compare_exchange(
                    PROC_MEM_OWNER_TERMINAL_RESERVED,
                    write.expected_owner_pid,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
            {
                proc_mem_owner_terminal_fail_stop();
            }
        }
        self.finalized = true;
    }
}

impl Drop for ProcMemOwnerRecordTerminalSealV1<'_> {
    fn drop(&mut self) {
        self.restore();
    }
}

#[cold]
#[track_caller]
pub(crate) fn page_table_mutation_invariant_fail_stop() -> ! {
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::MemoryStopReason::PageTableMutation,
        &[],
    )
}

#[cold]
fn proc_mem_owner_terminal_fail_stop() -> ! {
    page_table_mutation_invariant_fail_stop()
}

fn canonical_group_exit_resource_witnesses(
    plan: &ProcMemGroupExitPlanV1,
) -> Result<
    (
        Vec<ResGroupExitResourceWitness>,
        Vec<ResGroupExitResourceWitness>,
    ),
    ProcMemTeardownError,
> {
    let action_count = plan.resource_actions.len();
    let mut required = Vec::new();
    required
        .try_reserve_exact(action_count)
        .map_err(|_| ProcMemTeardownError::PreflightFailed)?;
    let mut nonrelease = Vec::new();
    nonrelease
        .try_reserve_exact(action_count)
        .map_err(|_| ProcMemTeardownError::PreflightFailed)?;

    for action in &plan.resource_actions {
        let witness = crate::memory::proc_mem_group_exit_core::resource_reservation_witness_from_terminal_action(
            *action,
        )
        .map_err(|_| ProcMemTeardownError::PreflightFailed)?;
        push_group_exit_resource_witness(&mut required, &mut nonrelease, witness);
    }

    required.sort_unstable_by_key(|witness| witness.res.0);
    nonrelease.sort_unstable_by_key(|witness| witness.res.0);
    if required.windows(2).any(|pair| pair[0].res == pair[1].res)
        || nonrelease.windows(2).any(|pair| pair[0].res == pair[1].res)
    {
        return Err(ProcMemTeardownError::PreflightFailed);
    }
    Ok((required, nonrelease))
}

/// The memory half of aborting one closed, last-root image. Actual Proc and
/// execution writers remain in the runtime retirement owner. This value holds
/// the existing exact dependency inventory and all allocator return capacity.
#[must_use]
pub(crate) struct PreparedClosedImageMemoryRetirementV1 {
    pid: u32,
    root: u64,
    incarnation: u64,
    prepared: ProcMemGroupExitPreparedTerminalPlanV1,
    required: Vec<ResGroupExitResourceWitness>,
    nonrelease: Vec<ResGroupExitResourceWitness>,
}

impl PreparedClosedImageMemoryRetirementV1 {
    /// Caller owns the matching Proc release reservation/address writer and
    /// root execution writer through this plan's commit or abort.
    pub(crate) unsafe fn prepare(
        pid: u32,
        incarnation: u64,
        context: crate::arch::aarch64::paging::AddressSpaceMutationContext,
    ) -> Result<Self, ProcMemTeardownError> {
        let root = context.root_phys();
        if pid == 0 || root == 0 || incarnation == 0 {
            return Err(ProcMemTeardownError::WrongRoot);
        }
        let inventory = inventory_last_root_owner_proc_mem(&[pid], &[pid], &context)?;
        Self::from_inventory(pid, incarnation, context, inventory)
    }

    /// Prepare the ordinary remaining root while borrowing the actual export
    /// journal. Its exact leaves must be detached before the existing arm;
    /// export data allocations never enter this root's allocator-return batch.
    pub(crate) unsafe fn prepare_initial_export(
        pid: u32,
        incarnation: u64,
        context: crate::arch::aarch64::paging::AddressSpaceMutationContext,
        exclusion: &crate::protected_endpoint::initial_export::InitialImageExportMemoryExclusionV1<
            '_,
        >,
    ) -> Result<Self, ProcMemTeardownError> {
        if pid == 0 || context.root_phys() == 0 || incarnation == 0 {
            return Err(ProcMemTeardownError::WrongRoot);
        }
        let inventory = inventory_last_root_owner_proc_mem_excluding_export(
            &[pid],
            &[pid],
            &context,
            Some(exclusion),
        )?;
        Self::from_inventory(pid, incarnation, context, inventory)
    }

    fn from_inventory(
        pid: u32,
        incarnation: u64,
        context: crate::arch::aarch64::paging::AddressSpaceMutationContext,
        inventory: LastRootOwnerProcMemInventoryV1,
    ) -> Result<Self, ProcMemTeardownError> {
        let root = context.root_phys();
        let plan = inventory.into_plan(context);
        let (required, nonrelease) = canonical_group_exit_resource_witnesses(&plan)?;
        let prepared = ProcMemGroupExitPreparedTerminalPlanV1::from_plan(
            plan,
            root,
            incarnation,
            None,
            &[pid],
            &[pid],
            &required,
        )?;
        Ok(Self {
            pid,
            root,
            incarnation,
            prepared,
            required,
            nonrelease,
        })
    }

    pub(crate) fn reserve_resources(
        &self,
    ) -> Result<ResGroupExitReservation<'static, RES_TABLE_SIZE>, ProcMemTeardownError> {
        self.reserve_resources_with_dependencies(self.prepared.dependency_witnesses())
    }

    /// The caller retains the actual export pins until the shared RES terminal.
    /// Copied witnesses are checked against those real pin counts by RES.
    pub(crate) fn reserve_resources_with_export_dependencies(
        &self,
        export_dependencies: &[ResGroupExitDependencyWitnessV1],
    ) -> Result<ResGroupExitReservation<'static, RES_TABLE_SIZE>, ProcMemTeardownError> {
        let memory_dependencies = self.prepared.dependency_witnesses();
        let count = memory_dependencies
            .len()
            .checked_add(export_dependencies.len())
            .filter(|count| *count <= RES_TABLE_SIZE)
            .ok_or(ProcMemTeardownError::PreflightFailed)?;
        if export_dependencies.iter().any(|witness| {
            witness.authority.meta.owner != self.pid
                || witness.armed_count != 1
                || witness.terminal_count != 0
        }) {
            return Err(ProcMemTeardownError::BackingResourceTransactionRequired);
        }
        let mut dependencies = Vec::new();
        dependencies
            .try_reserve_exact(count)
            .map_err(|_| ProcMemTeardownError::PreflightFailed)?;
        dependencies.extend_from_slice(memory_dependencies);
        dependencies.extend_from_slice(export_dependencies);
        dependencies.sort_unstable_by_key(|witness| witness.res.0);
        if dependencies
            .windows(2)
            .any(|pair| pair[0].res == pair[1].res)
        {
            return Err(ProcMemTeardownError::BackingResourceTransactionRequired);
        }
        self.reserve_resources_with_dependencies(&dependencies)
    }

    fn reserve_resources_with_dependencies(
        &self,
        dependencies: &[ResGroupExitDependencyWitnessV1],
    ) -> Result<ResGroupExitReservation<'static, RES_TABLE_SIZE>, ProcMemTeardownError> {
        let reservation = match crate::RES_TABLE
            .begin_group_exit_reservation_for_root_members_with_dependencies(
                &[self.pid],
                &[self.pid],
                &self.nonrelease,
                dependencies,
            ) {
            Ok(ResGroupExitReservationBegin::Owner(owner)) => owner,
            Ok(ResGroupExitReservationBegin::Replay(_)) | Err(_) => {
                return Err(ProcMemTeardownError::BackingResourceTransactionRequired);
            }
        };
        if !reservation.contains_required_witnesses(&self.required)
            || !self.prepared.matches_ram_reservation(&reservation)
        {
            return Err(ProcMemTeardownError::BackingResourceTransactionRequired);
        }
        Ok(reservation)
    }

    pub(crate) fn detach(
        self,
        teardown: &crate::memory::mapping_lease::AddressSpaceTeardownGuard<'_>,
        resources: &ResGroupExitReservation<'static, RES_TABLE_SIZE>,
    ) -> Result<
        (
            ProcMemTeardownReceipt,
            crate::arch::aarch64::paging::DetachedClosedImageReclaimV1,
        ),
        ProcMemTeardownError,
    > {
        if !self.prepared.matches_ram_reservation(resources) {
            return Err(ProcMemTeardownError::LeaseBusy);
        }
        let (receipt, detached, mapping_dependencies, ram_backings) =
            self.detach_memory(teardown, resources)?;
        mapping_dependencies
            .unwrap_or_else(|| proc_mem_owner_terminal_fail_stop())
            .commit_last_root_after_tlbi_infallible();
        let ram_backings = ram_backings
            .unwrap_or_else(|| proc_mem_owner_terminal_fail_stop())
            .commit_dependencies_infallible(resources);
        Ok((receipt, detached.bind_ram_backings_infallible(ram_backings)))
    }

    // The pair caller owns both dependency registries outside this per-root
    // detach. Physical return remains in the returned paging owner.
    fn detach_memory(
        self,
        teardown: &crate::memory::mapping_lease::AddressSpaceTeardownGuard<'_>,
        resources: &ResGroupExitReservation<'static, RES_TABLE_SIZE>,
    ) -> Result<
        (
            ProcMemTeardownReceipt,
            crate::arch::aarch64::paging::DetachedClosedImageReclaimV1,
            Option<MappingResourceGroupExitCustodyV1>,
            Option<crate::memory::ram_resource::RamGroupExitPhysicalV1>,
        ),
        ProcMemTeardownError,
    > {
        if teardown.root() != self.root
            || teardown.reclaimable_incarnation() != Some(self.incarnation)
            || !resources.contains_required_witnesses(&self.required)
        {
            return Err(ProcMemTeardownError::LeaseBusy);
        }
        let ProcMemGroupExitOwnerRecordArmedV1 { owner_record, body } =
            arm_proc_mem_owner_record_terminal_for_prepared_plan(self.prepared)
                .map_err(|(error, _plan)| error)?;
        let ProcMemGroupExitTerminalBodyV1 {
            mapping_dependencies,
            ram_backings,
            source_record_index,
            record_snapshot,
            high_pages,
            resource_actions: _,
            low_blocks,
            allocator_paging_binding,
            context,
        } = body;
        if context.root_phys() != self.root {
            return Err(ProcMemTeardownError::WrongRoot);
        }
        let unmapped_pages =
            u32::try_from(high_pages.len()).map_err(|_| ProcMemTeardownError::PreflightFailed)?;
        let unmapped_blocks =
            u32::try_from(low_blocks.len()).map_err(|_| ProcMemTeardownError::PreflightFailed)?;
        let retained_pages = high_pages
            .iter()
            .filter(|p| p.backing_ownership == MappingBackingOwnership::ExternalBorrowed)
            .count();
        let retained_blocks = low_blocks
            .iter()
            .filter(|p| p.backing_ownership == MappingBackingOwnership::ExternalBorrowed)
            .count();
        let retained_foreign_pages = retained_blocks
            .checked_mul((LOW_USER_BLOCK_SIZE / PAGE_SIZE) as usize)
            .and_then(|n| n.checked_add(retained_pages))
            .and_then(|n| u32::try_from(n).ok())
            .ok_or(ProcMemTeardownError::PreflightFailed)?;
        let receipt = ProcMemTeardownReceipt {
            pid: self.pid,
            root: self.root,
            shared_root_remaining: 0,
            successor_pid: 0,
            prior_shared_owner_pid: self.pid,
            shared_record_transferred: false,
            unmapped_pages,
            unmapped_blocks,
            expected_high_leaf_count: unmapped_pages,
            cleared_high_leaf_count: unmapped_pages,
            retained_foreign_pages,
            proc_mem_removed: record_snapshot.is_some(),
            page_tables_reclaimed: true,
        };
        let paging = unsafe {
            crate::arch::aarch64::paging::arm_closed_image_reclaim(
                allocator_paging_binding,
                teardown,
                resources.epoch(),
            )
        }
        .map_err(|_| ProcMemTeardownError::PreflightFailed)?;
        // No fallible operation follows the first descriptor effect. Keep all
        // physical identities reserved until the outer runtime RES terminal.
        let detached = paging.detach_infallible();
        owner_record.commit_infallible();
        PROC_MEM_COHORT_ROOT[source_record_index].store(0, Ordering::Release);
        PROC_MEM_COHORT_ROOT_GENERATION[source_record_index].store(0, Ordering::Release);
        Ok((receipt, detached, mapping_dependencies, ram_backings))
    }
}

fn push_group_exit_resource_witness(
    required: &mut Vec<ResGroupExitResourceWitness>,
    nonrelease: &mut Vec<ResGroupExitResourceWitness>,
    source: crate::memory::proc_mem_group_exit_core::ResourceReservationWitnessV1,
) {
    let action = match source.action {
        crate::memory::proc_mem_group_exit_core::ResourceReservationActionV1::Release => {
            ResGroupExitTerminalAction::Release
        }
        crate::memory::proc_mem_group_exit_core::ResourceReservationActionV1::RetainLocked => {
            ResGroupExitTerminalAction::RetainLocked
        }
    };
    let witness = ResGroupExitResourceWitness {
        res: ResId::new(source.resource_id),
        owner: source.owner_pid,
        generation: source.generation,
        action,
    };
    required.push(witness);
    if action != ResGroupExitTerminalAction::Release {
        nonrelease.push(witness);
    }
}

fn canonical_proc_mem_owner(
    root_members: &[u32],
) -> Result<(u32, Vec<(usize, u32)>), ProcMemTeardownError> {
    use crate::memory::proc_mem_group_exit_core::{
        ProcMemOwnerObservationV1, ProcMemOwnerSlotObservationV1,
        validate_canonical_owner_observation,
    };

    let mut indexed_members = Vec::new();
    indexed_members
        .try_reserve_exact(root_members.len())
        .map_err(|_| ProcMemTeardownError::PreflightFailed)?;
    let mut member_observations = Vec::new();
    member_observations
        .try_reserve_exact(root_members.len())
        .map_err(|_| ProcMemTeardownError::PreflightFailed)?;
    let mut all_slots = Vec::new();
    all_slots
        .try_reserve_exact(PROC_MEM_SHARED_OWNER.len())
        .map_err(|_| ProcMemTeardownError::PreflightFailed)?;
    for (index, owner_pid) in PROC_MEM_SHARED_OWNER.iter().enumerate() {
        let raw_owner_pid = owner_pid.load(Ordering::Acquire);
        all_slots.push(ProcMemOwnerSlotObservationV1 {
            index,
            raw_owner_pid,
            raw_owner_index: (raw_owner_pid != 0).then(|| crate::proc::pid_index(raw_owner_pid)),
        });
    }
    for pid in root_members.iter().copied() {
        let index = crate::proc::pid_index(pid);
        if index >= PROC_MEM_SHARED_OWNER.len() {
            return Err(ProcMemTeardownError::SharedRootOwnership);
        }
        let raw_owner = all_slots[index].raw_owner_pid;
        indexed_members.push((index, raw_owner));
        member_observations.push(ProcMemOwnerObservationV1 {
            pid,
            index,
            raw_owner_pid: raw_owner,
        });
    }

    let owner = validate_canonical_owner_observation(
        root_members,
        &member_observations,
        &all_slots,
        PROC_MEM_SHARED_OWNER.len(),
    )
    .map_err(|_| ProcMemTeardownError::SharedRootOwnership)?;
    Ok((owner, indexed_members))
}

/// Remove one member of a shared address space only when no backing-resource
/// authority transfer is required.
///
/// Resource-backed mappings are intentionally excluded from this narrow
/// compatibility-free path.  Their dependency pin, ProcMem receipt and RES
/// authority must move under the composed group-exit reservation; silently
/// re-keying only the mapping registry would split those three exact owners.
/// The caller must hold the mapping-lease lifecycle guard, which serializes
/// ProcTable root ownership. This function never touches page-table
/// descriptors or backing pages.
pub(crate) fn release_shared_root_member_without_backing_resource_transfer(
    pid: u32,
    root: u64,
) -> Result<ProcMemTeardownReceipt, ProcMemTeardownError> {
    let (owner_count, successor_pid) = {
        let proc_table = crate::proc::PROC_TABLE.lock();
        let entry = proc_table
            .get_opt(pid)
            .ok_or(ProcMemTeardownError::InvalidPid)?;
        if root == 0 || entry.cr3_phys != root {
            return Err(ProcMemTeardownError::WrongRoot);
        }
        (
            proc_table.root_owner_count(root),
            proc_table.other_pid_for_root(pid, root),
        )
    };
    if owner_count < 2 {
        return Err(ProcMemTeardownError::SharedRootOwnership);
    }
    let successor_pid = successor_pid.ok_or(ProcMemTeardownError::SharedRootOwnership)?;
    let owner_pid = shared_owner_for_pid(pid);
    let pid_index = crate::proc::pid_index(pid);
    let mut shared_record_transferred = false;

    let mapping_dependencies = MAPPING_RESOURCE_DEPENDENCIES.lock();
    let mut table = PROC_MEM.lock();
    table.init();
    let owner_index = crate::proc::pid_index(owner_pid);
    if owner_index >= table.slots.len()
        || mapping_dependencies
            .iter()
            .any(|dependency| dependency.resource.owner == pid)
        || table.slots[owner_index].as_ref().is_some_and(|record| {
            record.page_backings.iter().any(|receipt| {
                receipt
                    .resource
                    .is_some_and(|resource| resource.owner == pid)
            })
        })
    {
        return Err(ProcMemTeardownError::BackingResourceTransactionRequired);
    }
    if owner_pid == pid {
        let successor_index = crate::proc::pid_index(successor_pid);
        if owner_index >= table.slots.len() || successor_index >= table.slots.len() {
            return Err(ProcMemTeardownError::SharedRootOwnership);
        }
        if mapping_dependencies
            .iter()
            .any(|dependency| dependency.pid == owner_pid)
            || table.slots[owner_index].as_ref().is_some_and(|record| {
                record
                    .page_backings
                    .iter()
                    .any(|receipt| receipt.resource.is_some())
            })
        {
            return Err(ProcMemTeardownError::BackingResourceTransactionRequired);
        }
        let record = table.slots[owner_index].take();
        if record.is_some()
            && successor_index != owner_index
            && table.slots[successor_index].is_some()
        {
            table.slots[owner_index] = record;
            return Err(ProcMemTeardownError::SharedRootOwnership);
        }
        if record.is_some() {
            table.slots[successor_index] = record;
            shared_record_transferred = true;
        }
        for owner in &PROC_MEM_SHARED_OWNER {
            if owner.load(Ordering::Acquire) == owner_pid {
                owner.store(successor_pid, Ordering::Release);
            }
        }
        PROC_MEM_SHARED_OWNER[successor_index].store(0, Ordering::Release);
    }
    if pid_index < PROC_MEM_SHARED_OWNER.len() {
        PROC_MEM_SHARED_OWNER[pid_index].store(0, Ordering::Release);
    }

    Ok(ProcMemTeardownReceipt {
        pid,
        root,
        shared_root_remaining: u32::try_from(owner_count - 1).unwrap_or(u32::MAX),
        successor_pid,
        prior_shared_owner_pid: owner_pid,
        shared_record_transferred,
        unmapped_pages: 0,
        unmapped_blocks: 0,
        expected_high_leaf_count: 0,
        cleared_high_leaf_count: 0,
        retained_foreign_pages: 0,
        proc_mem_removed: false,
        page_tables_reclaimed: false,
    })
}

pub(crate) fn release_rootless_member(
    pid: u32,
) -> Result<ProcMemTeardownReceipt, ProcMemTeardownError> {
    if shared_owner_for_pid(pid) != pid || has_shared_aliases(pid) {
        return Err(ProcMemTeardownError::SharedRootOwnership);
    }
    let mapping_dependencies = MAPPING_RESOURCE_DEPENDENCIES.lock();
    if mapping_dependencies
        .iter()
        .any(|dependency| dependency.pid == pid)
    {
        return Err(ProcMemTeardownError::BackingResourceTransactionRequired);
    }
    let mut table = PROC_MEM.lock();
    table.init();
    let index = crate::proc::pid_index(pid);
    let Some(slot) = table.slots.get_mut(index) else {
        return Err(ProcMemTeardownError::InvalidPid);
    };
    if slot.as_ref().is_some_and(|record| {
        !record.areas.is_empty()
            || !record.file_maps.is_empty()
            || !record.low_blocks.is_empty()
            || !record.page_backings.is_empty()
    }) {
        return Err(ProcMemTeardownError::PreflightFailed);
    }
    let proc_mem_removed = slot.take().is_some();
    PROC_MEM_SHARED_OWNER[index].store(0, Ordering::Release);
    Ok(ProcMemTeardownReceipt {
        pid,
        root: 0,
        shared_root_remaining: 0,
        successor_pid: 0,
        prior_shared_owner_pid: pid,
        shared_record_transferred: false,
        unmapped_pages: 0,
        unmapped_blocks: 0,
        expected_high_leaf_count: 0,
        cleared_high_leaf_count: 0,
        retained_foreign_pages: 0,
        proc_mem_removed,
        page_tables_reclaimed: false,
    })
}

#[derive(Clone, Copy)]
struct UserPageTeardownJournal {
    va: u64,
    descriptor: u64,
    physical: u64,
    backing_ownership: MappingBackingOwnership,
    allocator_identity: Option<crate::memory::allocator_provenance_core::AllocationIdentityV1>,
}

#[derive(Clone, Copy)]
struct LowBlockTeardownJournal {
    va: u64,
    descriptor: u64,
    physical: u64,
    backing_ownership: MappingBackingOwnership,
    allocator_identity: Option<crate::memory::allocator_provenance_core::AllocationIdentityV1>,
}

fn validate_reclaim_backing_ranges(
    pages: &mut [UserPageTeardownJournal],
    blocks: &mut [LowBlockTeardownJournal],
    spans: &[crate::arch::aarch64::paging::ReclaimPhysicalSpan],
) -> Result<(), ProcMemTeardownError> {
    let valid = crate::memory::proc_mem_group_exit_core::reclaim_backings_are_disjoint(
        pages,
        blocks,
        |p| {
            (
                p.physical,
                p.backing_ownership == MappingBackingOwnership::ExternalBorrowed,
            )
        },
        |b| b.physical,
        spans.iter().map(|s| (s.physical_start, s.byte_len)),
    );
    if !valid {
        return Err(ProcMemTeardownError::PreflightFailed);
    }
    // Terminal descriptor operations consume the journals in virtual order.
    pages.sort_unstable_by_key(|p| p.va);
    blocks.sort_unstable_by_key(|b| b.va);
    if pages.windows(2).any(|p| p[0].va == p[1].va) {
        return Err(ProcMemTeardownError::PreflightFailed);
    }
    Ok(())
}

/// VMA policy does not identify the backing granule. Low native image VMAs
/// need exact page receipts, while existing coarse mappings need block
/// receipts. Reject holes and ambiguous page/block ownership before reclaim.
fn validate_reclaim_area_coverage(record: &ProcMemRecord) -> Result<(), ProcMemTeardownError> {
    for area in &record.areas {
        let end = area
            .start
            .checked_add(area.len as u64)
            .ok_or(ProcMemTeardownError::PreflightFailed)?;
        if area.start >= LOW_USER_LIMIT {
            if !crate::arch::aarch64::paging::is_private_mmap_uva(area.start)
                || !crate::arch::aarch64::paging::is_private_mmap_uva(end.saturating_sub(1))
            {
                return Err(ProcMemTeardownError::PreflightFailed);
            }
            // Existing high VMAs may contain intentionally unpopulated lazy
            // pages. Every present descriptor is inventoried separately.
            continue;
        }
        if end > LOW_USER_LIMIT || end <= area.start {
            return Err(ProcMemTeardownError::PreflightFailed);
        }
        if !crate::memory::proc_mem_group_exit_core::resident_area_backing_coverage_is_complete(
            area.start,
            area.len as u64,
            area.backing_ownership.into(),
            record
                .low_blocks
                .iter()
                .map(|block| (block.start, block.backing_ownership.into())),
            |lo, hi| record.page_backings.has_va_in(lo, hi),
            |lo, hi| {
                record
                    .page_backings
                    .covers_resident_pages(lo, hi, area.backing_ownership)
                    || (lo..hi).step_by(PAGE_SIZE as usize).all(|va| {
                        let end = va + PAGE_SIZE;
                        if record.page_backings.has_va_in(va, end) {
                            record.page_backings.covers_resident_pages(
                                va,
                                end,
                                area.backing_ownership,
                            )
                        } else {
                            record.low_immutable_image_page(*area, va)
                        }
                    })
            },
        ) {
            return Err(ProcMemTeardownError::PreflightFailed);
        }
    }
    Ok(())
}

// Both group exit and abort of another closed image inventory the same
// descriptors, backing receipts, allocator identities and resource actions.
// This inventory owns no execution or Proc identity authority.
struct LastRootOwnerProcMemInventoryV1 {
    source_mapping_pid: u32,
    source_record_index: usize,
    owner_writes: Vec<SharedOwnerWriteJournalV1>,
    record_snapshot: Option<ProcMemRecord>,
    high_pages: Vec<UserPageTeardownJournal>,
    resource_actions: Vec<crate::memory::proc_mem_group_exit_core::ResourceTerminalActionV1>,
    low_blocks: Vec<LowBlockTeardownJournal>,
    paging_inventory: crate::arch::aarch64::paging::UserPageTableReclaimPlan,
}

impl LastRootOwnerProcMemInventoryV1 {
    fn into_plan(
        self,
        context: crate::arch::aarch64::paging::AddressSpaceMutationContext,
    ) -> ProcMemGroupExitPlanV1 {
        let Self {
            source_mapping_pid,
            source_record_index,
            owner_writes,
            record_snapshot,
            high_pages,
            resource_actions,
            low_blocks,
            paging_inventory,
        } = self;
        ProcMemGroupExitPlanV1 {
            source_mapping_pid,
            source_record_index,
            owner_writes,
            record_snapshot,
            high_pages,
            resource_actions,
            low_blocks,
            paging_inventory,
            context,
        }
    }
}

fn inventory_last_root_owner_proc_mem(
    root_members: &[u32],
    exiting_members: &[u32],
    context: &crate::arch::aarch64::paging::AddressSpaceMutationContext,
) -> Result<LastRootOwnerProcMemInventoryV1, ProcMemTeardownError> {
    inventory_last_root_owner_proc_mem_excluding_export(
        root_members,
        exiting_members,
        context,
        None,
    )
}

fn inventory_last_root_owner_proc_mem_excluding_export(
    root_members: &[u32],
    exiting_members: &[u32],
    context: &crate::arch::aarch64::paging::AddressSpaceMutationContext,
    export_exclusion: Option<
        &crate::protected_endpoint::initial_export::InitialImageExportMemoryExclusionV1<'_>,
    >,
) -> Result<LastRootOwnerProcMemInventoryV1, ProcMemTeardownError> {
    if root_members
        .iter()
        .any(|pid| exiting_members.binary_search(pid).is_err())
    {
        return Err(ProcMemTeardownError::SharedRootOwnership);
    }
    let (owner_pid, indexed_members) = canonical_proc_mem_owner(root_members)?;
    let owner_index = crate::proc::pid_index(owner_pid);
    let mut owner_writes = Vec::new();
    owner_writes
        .try_reserve_exact(indexed_members.len())
        .map_err(|_| ProcMemTeardownError::PreflightFailed)?;
    owner_writes.extend(indexed_members.iter().map(|(index, expected_owner_pid)| {
        SharedOwnerWriteJournalV1 {
            index: *index,
            expected_owner_pid: *expected_owner_pid,
            replacement_owner_pid: 0,
        }
    }));
    let mut paging_inventory = unsafe {
        crate::arch::aarch64::paging::inventory_reclaim_user_tables_and_bootinfo_in_context(context)
    }
    .map_err(|_| ProcMemTeardownError::PreflightFailed)?;

    if let Some(exclusion) = export_exclusion {
        paging_inventory
            .exclude_initial_image_export_exact(exclusion)
            .map_err(|_| ProcMemTeardownError::PreflightFailed)?;
    }

    let record_snapshot = {
        let table = PROC_MEM.lock();
        for (index, _) in &indexed_members {
            if *index != owner_index && table.slots.get(*index).is_some_and(Option::is_some) {
                return Err(ProcMemTeardownError::SharedRootOwnership);
            }
        }
        table
            .slots
            .get(owner_index)
            .and_then(Option::as_ref)
            .map(try_snapshot_proc_mem_record)
            .transpose()?
    };

    // The terminal plan retains this exact snapshot until its final comparison
    // with the live record. Iterate its dense receipts directly during inventory.
    let recorded_page_backings = || {
        record_snapshot
            .iter()
            .flat_map(|record| record.page_backings.iter())
    };
    let mut recorded_low_blocks = Vec::new();
    if let Some(record) = record_snapshot.as_ref() {
        recorded_low_blocks
            .try_reserve_exact(record.low_blocks.len())
            .map_err(|_| ProcMemTeardownError::PreflightFailed)?;
        recorded_low_blocks.extend_from_slice(&record.low_blocks);
        validate_reclaim_area_coverage(record)?;
    }
    if let Some(exclusion) = export_exclusion {
        if recorded_page_backings()
            .any(|receipt| exclusion.overlaps_recorded_page(receipt.va, receipt.physical))
        {
            return Err(ProcMemTeardownError::PreflightFailed);
        }
        // A low 2 MiB receipt must not alias any interior exported 4 KiB page.
        for block in &recorded_low_blocks {
            for offset in (0..LOW_USER_BLOCK_SIZE).step_by(PAGE_SIZE as usize) {
                let va = block
                    .start
                    .checked_add(offset)
                    .ok_or(ProcMemTeardownError::PreflightFailed)?;
                let physical = block
                    .phys
                    .checked_add(offset)
                    .ok_or(ProcMemTeardownError::PreflightFailed)?;
                if exclusion.overlaps_recorded_page(va, physical) {
                    return Err(ProcMemTeardownError::PreflightFailed);
                }
            }
        }
    }
    recorded_low_blocks.sort_unstable_by_key(|block| block.start);
    if recorded_low_blocks
        .windows(2)
        .any(|window| window[0].start == window[1].start)
    {
        return Err(ProcMemTeardownError::PreflightFailed);
    }

    let mut high_pages = Vec::new();
    high_pages
        .try_reserve_exact(
            record_snapshot
                .as_ref()
                .map_or(0, |record| record.page_backings.len()),
        )
        .map_err(|_| ProcMemTeardownError::PreflightFailed)?;
    let mut resource_actions = Vec::new();
    resource_actions
        .try_reserve_exact(
            recorded_page_backings()
                .filter(|receipt| receipt.resource.is_some())
                .count(),
        )
        .map_err(|_| ProcMemTeardownError::PreflightFailed)?;
    for receipt in recorded_page_backings() {
        let descriptor = unsafe {
            crate::arch::aarch64::paging::inventory_user_page_desc_4k_in_context(
                context, receipt.va,
            )
        }
        .map_err(|_| ProcMemTeardownError::PreflightFailed)?
        .ok_or(ProcMemTeardownError::PreflightFailed)?;
        let physical = descriptor & 0x0000_FFFF_FFFF_F000;
        if let PageBackingProvenanceV1::EndpointBar(leaf) = receipt.provenance {
            let expected = crate::arch::aarch64::paging::userhi12_page_desc_4k(
                leaf.physical_page(),
                leaf.identity.permissions,
                true,
            )
            .map_err(|_| ProcMemTeardownError::PreflightFailed)?;
            if descriptor != expected || context.root_phys() != leaf.identity.target.root {
                return Err(ProcMemTeardownError::PreflightFailed);
            }
        }
        if physical != receipt.physical || !page_backing_receipt_provenance_matches(*receipt) {
            return Err(ProcMemTeardownError::PreflightFailed);
        }
        let disposition =
            crate::memory::proc_mem_group_exit_core::classify_backing_resource_disposition(
                receipt.backing_ownership.into(),
                receipt.resource.map(|resource| resource.owner),
                root_members,
                exiting_members,
            )
            .map_err(|_| ProcMemTeardownError::PreflightFailed)?;
        let expected_physical_disposition = match receipt.backing_ownership {
            MappingBackingOwnership::ExternalBorrowed => {
                crate::memory::proc_mem_group_exit_core::PhysicalBackingDispositionV1::RetainExternal
            }
            MappingBackingOwnership::UserPagePoolOwned => {
                crate::memory::proc_mem_group_exit_core::PhysicalBackingDispositionV1::ReclaimToPagePool
            }
            MappingBackingOwnership::UserBlockPoolOwned => {
                return Err(ProcMemTeardownError::PreflightFailed);
            }
        };
        if disposition.physical != expected_physical_disposition {
            return Err(ProcMemTeardownError::PreflightFailed);
        }
        match receipt.backing_ownership {
            MappingBackingOwnership::UserPagePoolOwned => {
                let identity = receipt
                    .allocator_identity
                    .ok_or(ProcMemTeardownError::PreflightFailed)?;
                if identity.physical_start() != physical
                    || crate::arch::aarch64::paging::observe_user_page_allocation_exact(identity)
                        .is_none_or(|witness| witness.identity() != identity)
                {
                    return Err(ProcMemTeardownError::PreflightFailed);
                }
            }
            MappingBackingOwnership::ExternalBorrowed => {
                if matches!(receipt.provenance, PageBackingProvenanceV1::Frame)
                    && receipt.resource.is_some() == receipt.allocator_identity.is_some()
                {
                    return Err(ProcMemTeardownError::PreflightFailed);
                }
            }
            MappingBackingOwnership::UserBlockPoolOwned => {
                return Err(ProcMemTeardownError::PreflightFailed);
            }
        }
        let resource_action =
            crate::memory::proc_mem_group_exit_core::resource_terminal_action_from_disposition(
                disposition.resource,
                receipt.resource.map(|resource| {
                    crate::memory::proc_mem_group_exit_core::ResourceIdentityWitnessV1 {
                        resource_id: resource.res_id.0,
                        owner_pid: resource.owner,
                        generation: resource.generation,
                    }
                }),
            )
            .map_err(|_| ProcMemTeardownError::PreflightFailed)?;
        high_pages.push(UserPageTeardownJournal {
            va: receipt.va,
            descriptor,
            physical,
            backing_ownership: receipt.backing_ownership,
            allocator_identity: receipt.allocator_identity,
        });
        if let Some(resource_action) = resource_action {
            match crate::memory::proc_mem_group_exit_core::normalize_resource_terminal_action(
                &resource_actions,
                resource_action,
            )
            .map_err(|_| ProcMemTeardownError::PreflightFailed)?
            {
                crate::memory::proc_mem_group_exit_core::ResourceTerminalActionMergeV1::Insert => {
                    resource_actions.push(resource_action);
                }
                crate::memory::proc_mem_group_exit_core::ResourceTerminalActionMergeV1::ExactDuplicate => {}
            }
        }
    }
    if high_pages.len() != paging_inventory.expected_nonzero_leaf_count() {
        return Err(ProcMemTeardownError::PreflightFailed);
    }
    resource_actions.sort_unstable_by_key(|action| action.resource_id);

    let mut low_blocks = Vec::new();
    low_blocks
        .try_reserve_exact(recorded_low_blocks.len())
        .map_err(|_| ProcMemTeardownError::PreflightFailed)?;
    for block_index in 0..(LOW_USER_LIMIT / LOW_USER_BLOCK_SIZE) {
        let va = block_index * LOW_USER_BLOCK_SIZE;
        let descriptor = unsafe {
            crate::arch::aarch64::paging::inventory_low_user_block_desc_in_context(context, va)
        }
        .map_err(|_| ProcMemTeardownError::PreflightFailed)?;
        if descriptor == 0 {
            continue;
        }
        if unsafe {
            crate::arch::aarch64::paging::low_user_l2_descriptor_is_owned_table(
                context, va, descriptor,
            )
        }
        .map_err(|_| ProcMemTeardownError::PreflightFailed)?
        {
            continue;
        }
        let physical = crate::arch::aarch64::paging::low_user_block_phys_from_desc(descriptor)
            .ok_or(ProcMemTeardownError::PreflightFailed)?;
        let block = recorded_low_blocks
            .iter()
            .find(|block| block.start == va)
            .ok_or(ProcMemTeardownError::PreflightFailed)?;
        if block.phys != physical
            || block.backing_ownership == MappingBackingOwnership::UserPagePoolOwned
            || crate::arch::aarch64::paging::observe_user_block_allocation(physical)
                .is_none_or(|witness| witness.identity() != block.allocator_identity)
        {
            return Err(ProcMemTeardownError::PreflightFailed);
        }
        low_blocks.push(LowBlockTeardownJournal {
            va,
            descriptor,
            physical,
            backing_ownership: block.backing_ownership,
            allocator_identity: Some(block.allocator_identity),
        });
    }
    if low_blocks.len() != recorded_low_blocks.len() {
        return Err(ProcMemTeardownError::PreflightFailed);
    }

    validate_reclaim_backing_ranges(
        &mut high_pages,
        &mut low_blocks,
        paging_inventory.reclaim_physical_spans(),
    )?;

    Ok(LastRootOwnerProcMemInventoryV1 {
        source_mapping_pid: owner_pid,
        source_record_index: owner_index,
        owner_writes,
        record_snapshot,
        high_pages,
        resource_actions,
        low_blocks,
        paging_inventory,
    })
}

/// Execute last-owner ProcMem teardown against an immutable, explicitly
/// validated page-table context. The reclaim plan is consumed into a
/// move-only armed owner before the first descriptor effect; no caller
/// callback or fallible page-table operation exists after `apply()`.
pub(crate) fn teardown_last_root_owner_without_backing_resources(
    pid: u32,
    root: u64,
    context: &crate::arch::aarch64::paging::AddressSpaceMutationContext,
    teardown: &crate::memory::mapping_lease::AddressSpaceTeardownGuard<'_>,
    reclaim_plan: crate::arch::aarch64::paging::UserPageTableReclaimPlan,
) -> Result<ProcMemTeardownReceipt, ProcMemTeardownError> {
    teardown_last_root_owner_without_backing_resources_inner(
        pid,
        root,
        context,
        teardown,
        reclaim_plan,
    )
}

fn teardown_last_root_owner_without_backing_resources_inner(
    pid: u32,
    root: u64,
    context: &crate::arch::aarch64::paging::AddressSpaceMutationContext,
    teardown: &crate::memory::mapping_lease::AddressSpaceTeardownGuard<'_>,
    reclaim_plan: crate::arch::aarch64::paging::UserPageTableReclaimPlan,
) -> Result<ProcMemTeardownReceipt, ProcMemTeardownError> {
    let expected_high_leaf_count = reclaim_plan.expected_nonzero_leaf_count();
    let reclaim_physical_spans = reclaim_plan.reclaim_physical_spans();
    if root == 0 || context.root_phys() != root || teardown.root() != root {
        return Err(ProcMemTeardownError::WrongRoot);
    }
    if !teardown.is_exclusive() {
        return Err(ProcMemTeardownError::LeaseBusy);
    }
    let (entry, root_owner_count) = {
        let proc_table = crate::proc::PROC_TABLE.lock();
        (
            proc_table
                .get_opt(pid)
                .ok_or(ProcMemTeardownError::InvalidPid)?,
            proc_table.root_owner_count(root),
        )
    };
    if entry.cr3_phys != root {
        return Err(ProcMemTeardownError::WrongRoot);
    }
    if root_owner_count != 1 {
        return Err(ProcMemTeardownError::SharedRootOwnership);
    }
    if shared_owner_for_pid(pid) != pid || has_shared_aliases(pid) {
        return Err(ProcMemTeardownError::SharedRootOwnership);
    }

    let mut dependencies = PreparedMappingResourceDependencyMutationV1::prepare();
    let mut table = PROC_MEM.lock();
    table.init();
    let index = crate::proc::pid_index(pid);
    if index >= table.slots.len() {
        return Err(ProcMemTeardownError::InvalidPid);
    }

    // The table guard remains held through descriptor retirement and slot removal.
    // Traverse its actual receipts directly and use the existing VA index at return.
    let record = table.slots[index].as_ref();
    let recorded_pages = || record.into_iter().flat_map(|r| r.page_backings.iter());
    if recorded_pages().any(|receipt| receipt.requires_composed_teardown()) {
        return Err(ProcMemTeardownError::BackingResourceTransactionRequired);
    }
    if let Some(record) = record {
        validate_reclaim_area_coverage(record)?;
    }
    let page_count = record.map_or(0, |r| r.page_backings.len());
    let low_blocks = record.map_or(&[][..], |r| r.low_blocks.as_slice());

    let mut page_journal = Vec::new();
    page_journal
        .try_reserve_exact(page_count)
        .map_err(|_| ProcMemTeardownError::PreflightFailed)?;
    let mut low_journal = Vec::new();
    low_journal
        .try_reserve_exact(low_blocks.len())
        .map_err(|_| ProcMemTeardownError::PreflightFailed)?;

    for index in 0..(LOW_USER_LIMIT / LOW_USER_BLOCK_SIZE) {
        let block_start = index * LOW_USER_BLOCK_SIZE;
        let descriptor = unsafe {
            crate::arch::aarch64::paging::read_low_user_block_desc_in_context(
                context,
                block_start,
                teardown,
            )
        }
        .map_err(|_| ProcMemTeardownError::PreflightFailed)?;
        if descriptor == 0 {
            continue;
        }
        if unsafe {
            crate::arch::aarch64::paging::low_user_l2_descriptor_is_owned_table(
                context,
                block_start,
                descriptor,
            )
        }
        .map_err(|_| ProcMemTeardownError::PreflightFailed)?
        {
            continue;
        }
        let physical = crate::arch::aarch64::paging::low_user_block_phys_from_desc(descriptor)
            .ok_or(ProcMemTeardownError::PreflightFailed)?;
        let block = low_blocks
            .iter()
            .find(|block| block.start == block_start)
            .ok_or(ProcMemTeardownError::PreflightFailed)?;
        if !teardown.permits_virtual_mutation(root, block.start, LOW_USER_BLOCK_SIZE)
            || physical != block.phys
            || !teardown.permits_physical_reclaim(physical, LOW_USER_BLOCK_SIZE)
            || crate::arch::aarch64::paging::observe_user_block_allocation(physical)
                .is_none_or(|witness| witness.identity() != block.allocator_identity)
        {
            return Err(ProcMemTeardownError::LeaseBusy);
        }
        if block.backing_ownership == MappingBackingOwnership::UserPagePoolOwned {
            return Err(ProcMemTeardownError::PreflightFailed);
        }
        low_journal.push(LowBlockTeardownJournal {
            va: block.start,
            descriptor,
            physical,
            backing_ownership: block.backing_ownership,
            allocator_identity: Some(block.allocator_identity),
        });
    }
    if low_journal.len() != low_blocks.len() {
        return Err(ProcMemTeardownError::PreflightFailed);
    }
    for receipt in recorded_pages() {
        let va = receipt.va;
        if !teardown.permits_virtual_mutation(root, va, PAGE_SIZE) {
            return Err(ProcMemTeardownError::LeaseBusy);
        }
        let Some(descriptor) = (unsafe {
            crate::arch::aarch64::paging::read_user_page_desc_4k_in_context(context, va, teardown)
        })
        .map_err(|_| ProcMemTeardownError::PreflightFailed)?
        else {
            return Err(ProcMemTeardownError::PreflightFailed);
        };
        let physical = descriptor & 0x0000_FFFF_FFFF_F000;
        if receipt.physical != physical || !page_backing_receipt_provenance_matches(*receipt) {
            return Err(ProcMemTeardownError::PreflightFailed);
        }
        if let Some(resource) = receipt.resource {
            dependencies
                .stage_unmap(pid, va, resource)
                .map_err(|_| ProcMemTeardownError::PreflightFailed)?;
        }
        if receipt.backing_ownership == MappingBackingOwnership::UserBlockPoolOwned
            || receipt.resource.is_some_and(|resource| {
                receipt.backing_ownership == MappingBackingOwnership::UserPagePoolOwned
                    && resource.owner != 0
                    && resource.owner != pid
            })
        {
            return Err(ProcMemTeardownError::PreflightFailed);
        }
        if !teardown.permits_physical_reclaim(physical, PAGE_SIZE) {
            return Err(ProcMemTeardownError::LeaseBusy);
        }
        page_journal.push(UserPageTeardownJournal {
            va,
            descriptor,
            physical,
            backing_ownership: receipt.backing_ownership,
            allocator_identity: receipt.allocator_identity,
        });
    }
    if page_journal.len() != expected_high_leaf_count || page_journal.len() != page_count {
        return Err(ProcMemTeardownError::PreflightFailed);
    }
    validate_reclaim_backing_ranges(&mut page_journal, &mut low_journal, reclaim_physical_spans)?;

    let mut exact_user_leaves = Vec::new();
    exact_user_leaves
        .try_reserve_exact(page_journal.len())
        .map_err(|_| ProcMemTeardownError::PreflightFailed)?;
    for page in &page_journal {
        exact_user_leaves.push(
            crate::arch::aarch64::paging::UserPageTableLeafIdentityV1::new(
                page.va,
                page.descriptor,
                page.physical,
            )
            .map_err(|_| ProcMemTeardownError::PreflightFailed)?,
        );
    }
    let mut exact_low_user_blocks = Vec::new();
    exact_low_user_blocks
        .try_reserve_exact(low_journal.len())
        .map_err(|_| ProcMemTeardownError::PreflightFailed)?;
    for block in &low_journal {
        exact_low_user_blocks.push(
            crate::arch::aarch64::paging::LowUserBlockDescriptorIdentityV1::new(
                block.va,
                block.descriptor,
                block.physical,
                block.backing_ownership == MappingBackingOwnership::UserBlockPoolOwned,
            )
            .map_err(|_| ProcMemTeardownError::PreflightFailed)?,
        );
    }
    let prepared_page_table_reclaim = unsafe {
        crate::arch::aarch64::paging::prepare_page_table_reclaim_before_descriptor_effects(
            reclaim_plan,
            exact_user_leaves,
            exact_low_user_blocks,
            teardown,
        )
    }
    .map_err(|_| ProcMemTeardownError::ReclaimFailed)?;

    prepared_page_table_reclaim.detach_all_descriptors_and_reclaim_infallible();
    dependencies.commit_after_tlbi_infallible();

    // All fallible checks and descriptor mutations have completed. The
    // backing pages are now unreachable and can be returned deterministically.
    let mut retained_foreign_pages = 0usize;
    for page in &page_journal {
        if page.backing_ownership == MappingBackingOwnership::ExternalBorrowed {
            retained_foreign_pages = retained_foreign_pages.saturating_add(1);
            continue;
        }
        let receipt = record
            .and_then(|r| r.page_backing(page.va))
            .filter(|r| r.physical == page.physical)
            .unwrap_or_else(|| page_table_mutation_invariant_fail_stop());
        if receipt.allocator_identity != page.allocator_identity
            || !page_backing_receipt_provenance_matches(receipt)
        {
            page_table_mutation_invariant_fail_stop();
        }
        if !free_proc_page_receipt_guarded(receipt, teardown) {
            page_table_mutation_invariant_fail_stop();
        }
    }
    for block in &low_journal {
        if block.backing_ownership == MappingBackingOwnership::ExternalBorrowed {
            retained_foreign_pages =
                retained_foreign_pages.saturating_add((LOW_USER_BLOCK_SIZE / PAGE_SIZE) as usize);
        } else if !block.allocator_identity.is_some_and(|identity| {
            identity.physical_start() == block.physical
                && crate::arch::aarch64::paging::free_user_block_2m_exact_guarded(
                    identity,
                    crate::memory::allocator_provenance_core::AllocationClassV1::LowUserBlock,
                    teardown,
                )
        }) {
            page_table_mutation_invariant_fail_stop();
        }
    }
    let proc_mem_removed = table.slots[index].take().is_some();
    PROC_MEM_SHARED_OWNER[index].store(0, Ordering::Release);
    PROC_MEM_COHORT_ROOT[index].store(0, Ordering::Release);
    PROC_MEM_COHORT_ROOT_GENERATION[index].store(0, Ordering::Release);

    Ok(ProcMemTeardownReceipt {
        pid,
        root,
        shared_root_remaining: 0,
        successor_pid: 0,
        prior_shared_owner_pid: pid,
        shared_record_transferred: false,
        unmapped_pages: u32::try_from(page_journal.len()).unwrap_or(u32::MAX),
        unmapped_blocks: u32::try_from(low_journal.len()).unwrap_or(u32::MAX),
        expected_high_leaf_count: u32::try_from(expected_high_leaf_count).unwrap_or(u32::MAX),
        cleared_high_leaf_count: u32::try_from(page_journal.len()).unwrap_or(u32::MAX),
        retained_foreign_pages: u32::try_from(retained_foreign_pages).unwrap_or(u32::MAX),
        proc_mem_removed,
        page_tables_reclaimed: true,
    })
}

impl ProcMemTable {
    fn init(&mut self) {
        if self.slots.is_empty() {
            self.slots = core::iter::repeat_with(|| None)
                .take(crate::proc::MAX_ENVS)
                .collect();
        }
    }

    fn ensure(&mut self, pid: u32) -> Option<&mut ProcMemRecord> {
        self.init();
        let owner_pid = shared_owner_for_pid(pid);
        let idx = crate::proc::pid_index(owner_pid);
        if idx >= self.slots.len() || !proc_mem_cohort_is_visible_exact(owner_pid) {
            return None;
        }
        Some(self.slots[idx].get_or_insert_with(ProcMemRecord::new))
    }
}

impl ProcMemRecord {
    fn new() -> Self {
        Self {
            mmap_cursor: MMAP_BASE,
            areas: Vec::new(),
            file_maps: Vec::new(),
            low_blocks: Vec::new(),
            page_backings: PageBackingInventory::new(),
            lazy_shared: LazySharedSourceSlotV1::default(),
        }
    }

    fn record_page_backing(
        &mut self,
        va: u64,
        physical: u64,
        backing_ownership: MappingBackingOwnership,
    ) -> Result<Option<PageBackingReceipt>, Errno> {
        self.record_exact_page_backing(Self::capture_page_backing_receipt(
            va,
            physical,
            backing_ownership,
        )?)
    }

    fn capture_page_backing_receipt(
        va: u64,
        physical: u64,
        backing_ownership: MappingBackingOwnership,
    ) -> Result<PageBackingReceipt, Errno> {
        if va & (PAGE_SIZE - 1) != 0 || physical & (PAGE_SIZE - 1) != 0 {
            return Err(EINVAL);
        }
        Ok(PageBackingReceipt {
            provenance: PageBackingProvenanceV1::Frame,
            permission_ceiling: if backing_ownership == MappingBackingOwnership::ExternalBorrowed {
                0
            } else {
                7
            },
            va,
            physical,
            backing_ownership,
            resource: backing_resource_witness(physical),
            allocator_identity: page_allocator_identity(physical, backing_ownership)?,
        })
    }

    fn capture_shared_allocator_page_backing(
        va: u64,
        identity: crate::memory::allocator_provenance_core::AllocationIdentityV1,
    ) -> Result<PageBackingReceipt, Errno> {
        let physical = identity.physical_start();
        if va & (PAGE_SIZE - 1) != 0
            || physical & (PAGE_SIZE - 1) != 0
            || identity.class()
                != crate::memory::allocator_provenance_core::AllocationClassV1::UserData
            || crate::arch::aarch64::paging::observe_user_page_allocation(physical)
                .is_none_or(|witness| witness.identity() != identity)
            || backing_resource_witness(physical).is_some()
        {
            return Err(EINVAL);
        }
        Ok(PageBackingReceipt {
            provenance: PageBackingProvenanceV1::Frame,
            permission_ceiling: 7,
            va,
            physical,
            backing_ownership: MappingBackingOwnership::ExternalBorrowed,
            resource: None,
            allocator_identity: Some(identity),
        })
    }

    fn allocate_range(
        &self,
        requested: Option<u64>,
        len: usize,
        flags: u32,
        placement: MmapPlacement,
    ) -> Result<RangeAlloc, Errno> {
        let length = len
            .checked_next_multiple_of(MMAP_ALIGN as usize)
            .ok_or(ENOMEM)?;
        let (start, auto) = self.select_mmap_start(
            requested,
            length as u64,
            flags & MAP_TYPE_MASK == MAP_PRIVATE,
            MMAP_BASE,
            placement,
        )?;
        Ok(RangeAlloc {
            start,
            len: length,
            auto,
            zero_fill_on_discard: false,
        })
    }

    fn commit_range(
        &mut self,
        pid: u32,
        range: &RangeAlloc,
        prot: u32,
        flags: u32,
    ) -> Result<(), Errno> {
        let pre_len = self.areas.len();
        self.commit_range_metadata(
            range.start,
            range.len,
            range.auto,
            prot,
            flags,
            range.zero_fill_on_discard,
        )?;
        self.trace_committed_range(pid, range, prot, flags, pre_len);
        Ok(())
    }

    fn trace_committed_range(
        &self,
        pid: u32,
        range: &RangeAlloc,
        prot: u32,
        flags: u32,
        pre_len: usize,
    ) {
        let pre_cap = self.areas.capacity();
        if !crate::proc::is_reserved_pid(pid) && proc_mem_trace_should_log() {
            crate::serial_println!(
                "[PROC_MEM][VMA_COMMIT] pid={} start=0x{:x} len=0x{:x} prot=0x{:x} flags=0x{:x} areas_len={}=>{} areas_cap={}=>{}",
                pid,
                range.start,
                range.len,
                prot,
                flags,
                pre_len,
                self.areas.len(),
                pre_cap,
                self.areas.capacity()
            );
        }
    }

    fn register_low_block(
        &mut self,
        start: u64,
        phys: u64,
        access: LowBlockAccessV1,
        allow_new: bool,
    ) -> Result<(), Errno> {
        if start >= LOW_USER_LIMIT
            || (start & (LOW_USER_BLOCK_SIZE - 1)) != 0
            || phys == 0
            || (phys & (LOW_USER_BLOCK_SIZE - 1)) != 0
        {
            return Err(EINVAL);
        }
        let allocator_identity = low_block_allocator_identity(phys)?;
        if let Some(block) = self
            .low_blocks
            .iter_mut()
            .find(|block| block.start == start)
        {
            if block.phys != phys || block.allocator_identity != allocator_identity {
                return Err(EINVAL);
            }
            block.access = block.access.extend(access).ok_or(EPERM)?;
            return Ok(());
        }
        if !allow_new {
            return Err(EINVAL);
        }
        self.low_blocks.push(LowUserBlock {
            start,
            phys,
            access,
            backing_ownership: MappingBackingOwnership::UserBlockPoolOwned,
            allocator_identity,
        });
        Ok(())
    }

    fn low_block_matches(&self, start: u64, phys: u64) -> bool {
        self.low_blocks
            .iter()
            .any(|block| block.start == start && block.phys == phys)
    }

    fn register_file_lazy_map(&mut self, mapping: FileLazyMap) -> Result<Vec<(u64, usize)>, Errno> {
        if mapping.len == 0 || mapping.valid_len == 0 {
            return Ok(Vec::new());
        }
        if mapping.file_addr == 0 {
            return Err(EINVAL);
        }
        if mapping.file_off >= mapping.file_len {
            return Ok(Vec::new());
        }
        if !self.range_is_mapped(mapping.start, mapping.len) {
            return Err(EINVAL);
        }
        let overlaps = self.file_overlap_ranges(mapping.start, mapping.len)?;
        self.replace_file_range(
            mapping.start,
            mapping.start.saturating_add(mapping.len as u64),
            Some(mapping),
        )?;
        Ok(overlaps)
    }

    fn file_overlap_ranges(&self, addr: u64, len: usize) -> Result<Vec<(u64, usize)>, Errno> {
        if len == 0 {
            return Ok(Vec::new());
        }
        let end = addr.saturating_add(len as u64);
        let maps = &self.file_maps[self.overlapping_file_maps(addr, end)];
        let mut overlaps = Vec::new();
        overlaps.try_reserve_exact(maps.len()).map_err(|_| ENOMEM)?;
        for map in maps {
            let map_end = map.start.saturating_add(map.len as u64);
            if end <= map.start || addr >= map_end {
                continue;
            }
            let overlap_start = addr.max(map.start);
            let overlap_end = end.min(map_end);
            if overlap_start < overlap_end {
                overlaps.push((overlap_start, (overlap_end - overlap_start) as usize));
            }
        }
        Ok(overlaps)
    }
}

fn perms_from_prot(prot: u32) -> u32 {
    let mut perm = 0u32;
    if (prot & PROT_READ) != 0 {
        perm |= PERM_R;
    }
    if (prot & PROT_WRITE) != 0 {
        perm |= PERM_W;
    }
    if (prot & PROT_EXEC) != 0 {
        perm |= PERM_X;
    }
    perm
}

pub fn mmap_anonymous(
    pid: u32,
    addr: Option<u64>,
    len: usize,
    prot: u32,
    flags: u32,
) -> Result<u64, Errno> {
    mmap_anonymous_with_input(pid, addr, len, prot, flags, MmapContents::Reservation)
}

#[cfg(any(test, kagiroi_linux_personality_active))]
pub(crate) fn mmap_zero_filled(
    pid: u32,
    addr: Option<u64>,
    len: usize,
    prot: u32,
    flags: u32,
) -> Result<u64, Errno> {
    mmap_anonymous_with_input(pid, addr, len, prot, flags, MmapContents::ZeroFilled)
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// The Linux adapter uses this for an atomic, non-replacing fixed mapping.
pub(crate) fn mmap_zero_filled_no_replace(
    pid: u32,
    addr: Option<u64>,
    len: usize,
    prot: u32,
    flags: u32,
) -> Result<u64, Errno> {
    mmap_anonymous_with_input(
        pid,
        addr,
        len,
        prot,
        flags,
        MmapContents::ZeroFilledNoReplace,
    )
}

enum MmapContents {
    Reservation,
    #[cfg_attr(not(kagiroi_linux_personality_active), allow(dead_code))]
    SharedReadOnlyFile(
        crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1,
        &'static [u8],
        usize,
    ),
    #[cfg(any(test, kagiroi_linux_personality_active))]
    ZeroFilled,
    #[cfg(any(test, kagiroi_linux_personality_active))]
    ZeroFilledNoReplace,
}

#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn install_initial_image_file_range(
    image: &crate::proc::initial_image::InitialImageMutationCustodyV1,
    address: &ExactPageTableMutationAuthorityV1,
    req: &abi::rootfs::InitialImageFileRangeV1,
    file: &'static [u8],
) -> Result<(), Errno> {
    use crate::arch::aarch64::paging;
    let end = req.target.checked_add(req.len).ok_or(EINVAL)?;
    let low = abi::rootfs::low_initial_image_span(req.target, end)
        && paging::is_user_leaf_uva(req.target)
        && paging::is_user_leaf_uva(end - 1);
    let high = end > req.target
        && paging::is_userhi12_uva(req.target)
        && paging::is_userhi12_uva(end - 1)
        && paging::is_canonical_private_mmap_uva(req.target)
        && paging::is_canonical_private_mmap_uva(end - 1);
    if !req.canonical()
        || file.len() as u64 != req.file_len
        || !(low || high)
        || req.target < paging::BOOTINFO_UVA + LOW_USER_BLOCK_SIZE && paging::BOOTINFO_UVA < end
    {
        return Err(EINVAL);
    }
    if !image.matches_target(address.pid(), address.root())
        || !image.revalidate()
        || shared_owner_for_pid(address.pid()) != address.pid()
        || has_shared_aliases(address.pid())
        || !address.permits(address.pid(), req.target, req.len)
    {
        return Err(EPERM);
    }
    let mut table = PROC_MEM.lock();
    let record = table.ensure(address.pid()).ok_or(EPERM)?;
    // The record may not describe every hardware mapping (such as BootInfo).
    // Check the real leaves with the same writer held through VMA publication.
    let context = address.context();
    let mutation = address.mutation();
    for va in unmap_pages_to_check(
        context,
        mutation,
        &record.page_backings,
        req.target,
        req.len as usize,
    )? {
        if unsafe { paging::read_user_page_desc_4k_in_context(context, va?, mutation) }
            .map_err(|_| EBUSY)?
            .is_some()
        {
            return Err(EBUSY);
        }
    }
    record.install_immutable_image_range(req, file)
}

/// Publish a shared view of an immutable file and its protection ceiling
/// together under the same exact address-space writer. Only the partial page
/// at EOF can be zero-filled; ranges requiring a SIGBUS page are unsupported.
/// `no_replace`: exactly at `address`, EEXIST when it is taken (a Linux
/// mapping's fixed form, stage B3).
#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn map_shared_read_only_file(
    origin: crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1,
    address: u64,
    len: usize,
    prot: u32,
    file: &'static [u8],
    offset: usize,
    no_replace: bool,
) -> Result<u64, Errno> {
    validate_read_only_file_span(len, prot, file.len(), offset)?;
    let placement = if no_replace {
        abi::linux_memory::MAP_FIXED_NOREPLACE
    } else {
        0
    };
    mmap_anonymous_with_input(
        origin.pid,
        (address != 0).then_some(address),
        len,
        prot,
        MAP_SHARED | placement,
        MmapContents::SharedReadOnlyFile(origin, file, offset),
    )
}

fn mmap_anonymous_with_input(
    pid: u32,
    addr: Option<u64>,
    len: usize,
    prot: u32,
    flags: u32,
    contents: MmapContents,
) -> Result<u64, Errno> {
    mmap_with_source_credit(pid, addr, len, prot, flags, contents, None)
}

/// The owner of a lazily populated shared range and its publication step.
struct LazySharedReservationV1<'a> {
    source: &'a alloc::sync::Arc<dyn LazySharedPageSourceV1>,
    published: &'a mut dyn FnMut(u64),
}

/// Reserve a range whose pages `source` lends on first touch. No page is
/// mapped here and no private page can ever enter the range: its VMA is
/// `ExternalBorrowed`, so a missing page is either supplied by the source or
/// the fault fails. `published` runs with the start address while the
/// exclusive writer of this address space is still held, so no fault can ask
/// the source for this range before its owner has recorded it.
#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn reserve_lazy_shared_range(
    pid: u32,
    addr: Option<u64>,
    len: usize,
    prot: u32,
    flags: u32,
    source: alloc::sync::Arc<dyn LazySharedPageSourceV1>,
    mut published: impl FnMut(u64),
) -> Result<u64, Errno> {
    if flags & MAP_POPULATE != 0 || prot & !(PROT_READ | PROT_WRITE | PROT_EXEC) != 0 {
        return Err(EINVAL);
    }
    mmap_with_source_credit(
        pid,
        addr,
        len,
        prot,
        flags,
        MmapContents::Reservation,
        Some(LazySharedReservationV1 {
            source: &source,
            published: &mut published,
        }),
    )
}

fn mmap_with_source_credit(
    pid: u32,
    addr: Option<u64>,
    len: usize,
    prot: u32,
    flags: u32,
    contents: MmapContents,
    lazy_shared: Option<LazySharedReservationV1<'_>>,
) -> Result<u64, Errno> {
    #[cfg(any(test, kagiroi_linux_personality_active))]
    const MAP_LOCKED: u32 = 0x2000;
    #[cfg(any(test, kagiroi_linux_personality_active))]
    const MAP_HUGETLB: u32 = 0x40000;
    let mut ceiling = private_data_ceiling(pid);
    let placement = match contents {
        #[cfg(any(test, kagiroi_linux_personality_active))]
        MmapContents::ZeroFilledNoReplace => MmapPlacement::NoReplace,
        // A Linux mapping's fixed form that replaces nothing (stage B3).
        _ if flags & abi::linux_memory::MAP_FIXED_NOREPLACE != 0 => MmapPlacement::NoReplace,
        #[cfg(any(test, kagiroi_linux_personality_active))]
        MmapContents::ZeroFilled if flags & MAP_FIXED == 0 => MmapPlacement::Prefer,
        MmapContents::SharedReadOnlyFile(..) if flags & MAP_FIXED == 0 => MmapPlacement::Prefer,
        _ => MmapPlacement::Require,
    };
    #[cfg(not(any(test, kagiroi_linux_personality_active)))]
    let zero_fill_on_discard = false;
    #[cfg(any(test, kagiroi_linux_personality_active))]
    let zero_fill_on_discard = matches!(
        contents,
        MmapContents::ZeroFilled | MmapContents::ZeroFilledNoReplace
    ) && flags & MAP_TYPE_MASK == MAP_PRIVATE
        && flags & (MAP_LOCKED | MAP_HUGETLB) == 0;
    if len == 0 {
        return Err(EINVAL);
    }
    if (flags & MAP_ANONYMOUS) == 0 && !matches!(contents, MmapContents::SharedReadOnlyFile(..)) {
        return Err(ENOSYS);
    }
    if ((flags & MAP_FIXED) != 0 || placement == MmapPlacement::NoReplace) && addr.is_none() {
        return Err(EINVAL);
    }
    match flags & MAP_TYPE_MASK {
        MAP_SHARED | MAP_PRIVATE | MAP_SHARED_VALIDATE => {}
        _ => return Err(EINVAL),
    }
    if (flags & MAP_FIXED) != 0
        && let Some(requested) = addr
    {
        if requested & (PAGE_SIZE - 1) != 0 {
            return Err(EINVAL);
        }
        let len_aligned = len
            .checked_next_multiple_of(MMAP_ALIGN as usize)
            .ok_or(ENOMEM)?;
        if len_aligned == 0
            || !mmap_span_permitted(
                requested,
                len_aligned as u64,
                flags & MAP_TYPE_MASK == MAP_PRIVATE,
            )
        {
            return Err(EINVAL);
        }
        // MAP_FIXED replacement first closes the previous exact mapping
        // transaction.  A failure is mutation-zero/fully rolled back and the
        // new allocation never starts.
        if placement != MmapPlacement::NoReplace {
            if ceiling != u64::MAX && flags & MAP_TYPE_MASK == MAP_PRIVATE && prot & PROT_WRITE != 0
            {
                let mut table = PROC_MEM.lock();
                let record = table.ensure(pid).ok_or(EPERM)?;
                let removed = record.private_writable_within(Some((requested, len_aligned)));
                record.check_private_growth(ceiling, len_aligned as u64, removed)?;
                // Shrinking a limit below existing usage still permits an
                // equal-sized replacement. Carry its pre-unmap ceiling across
                // the synchronous mapping transaction.
                ceiling = ceiling.max(record.private_writable_bytes());
            }
            munmap(pid, requested, len_aligned)?;
        }
    }

    // The placement bits are not the mapping's.
    let exact = flags & MAP_FIXED != 0 || placement == MmapPlacement::NoReplace;
    let flags = flags & !(MAP_FIXED | abi::linux_memory::MAP_FIXED_NOREPLACE);
    let address_authority = ExactPageTableMutationAuthorityV1::capture_quiescent_deferred(pid)?;
    let root = address_authority.root();
    let origin = match contents {
        MmapContents::SharedReadOnlyFile(origin, ..) => Some(origin),
        _ => None,
    };
    if let Some(origin) = origin
        && (root != origin.root
            || crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(
                pid,
            ) != Some(origin))
    {
        return Err(abi::errno::ESTALE);
    }
    let mutation = address_authority.mutation();
    let mut table = PROC_MEM.lock();
    let Some(record) = table.ensure(pid) else {
        return Err(EPERM);
    };
    let requested = addr.filter(|hint| *hint >= MMAP_BASE || exact);
    let mut alloc = record.allocate_range(requested, len, flags, placement)?;
    alloc.zero_fill_on_discard = zero_fill_on_discard;
    if ceiling != u64::MAX && flags & MAP_TYPE_MASK == MAP_PRIVATE && prot & PROT_WRITE != 0 {
        record.check_private_growth(ceiling, alloc.len as u64, 0)?;
    }
    if !mutation.permits_virtual_mutation(root, alloc.start, alloc.len as u64) {
        return Err(EBUSY);
    }
    let pages = alloc.len / PAGE_SIZE as usize;
    if pages == 0 {
        return Err(EINVAL);
    }

    let perm = perms_from_prot(prot);
    let populate = (flags & MAP_POPULATE) != 0;
    if !populate {
        // Existing exact authority and PROC_MEM guard retain the live record.
        // commit_range reserves its only growth before cursor/VMA publication.
        let file = match contents {
            MmapContents::SharedReadOnlyFile(_, bytes, offset) => Some(FileLazyMap {
                start: alloc.start,
                len: alloc.len,
                maximum_prot: Some(PROT_READ),
                snapshot: None,
                file_addr: bytes.as_ptr() as usize,
                file_len: bytes.len(),
                file_off: offset,
                valid_len: alloc.len.min(bytes.len() - offset),
            }),
            _ => None,
        };
        let captured = if let Some(mapping) = file {
            let end = alloc.start.checked_add(alloc.len as u64).ok_or(EINVAL)?;
            let slots = record.overlapping_file_maps(alloc.start, end);
            if !slots.is_empty()
                || record
                    .page_backings
                    .any_overlapping(alloc.start, end, |_| true)
            {
                return Err(EBUSY);
            }
            record.file_maps.try_reserve(1).map_err(|_| ENOMEM)?;
            Some((slots.start, mapping))
        } else {
            None
        };
        if let Some(lazy) = lazy_shared {
            // Only an untouched range can be lent: an old page or file source
            // here would outlive the owner that is about to describe it.
            let end = alloc.start.checked_add(alloc.len as u64).ok_or(EINVAL)?;
            if record
                .lazy_shared
                .0
                .as_ref()
                .is_some_and(|source| !alloc::sync::Arc::ptr_eq(source, lazy.source))
                || captured.is_some()
                || !record.overlapping_file_maps(alloc.start, end).is_empty()
                || record
                    .page_backings
                    .any_overlapping(alloc.start, end, |_| true)
            {
                return Err(EBUSY);
            }
            let area = Vma {
                start: alloc.start,
                len: alloc.len,
                prot,
                flags,
                zero_fill_on_discard: false,
                initial_exec_stack: false,
                backing_ownership: MappingBackingOwnership::ExternalBorrowed,
            };
            record.commit_area_after(area, alloc.auto, |_| Ok(()), || Ok(()))?;
            record.lazy_shared = LazySharedSourceSlotV1(Some(alloc::sync::Arc::clone(lazy.source)));
            drop(table);
            (lazy.published)(alloc.start);
            return Ok(alloc.start);
        }
        record.commit_range(pid, &alloc, prot, flags)?;
        if let Some((index, mapping)) = captured {
            record.file_maps.insert(index, mapping);
        }
        return Ok(alloc.start);
    }
    let mut batch =
        stage_owned_page_range(&address_authority, record, alloc.start, pages, perm, |_| {
            &[][..]
        })?;
    let area = Vma {
        start: alloc.start,
        len: alloc.len,
        prot,
        flags,
        zero_fill_on_discard,
        initial_exec_stack: false,
        backing_ownership: MappingBackingOwnership::UserPagePoolOwned,
    };
    let pre_len = record.areas.len();
    let mut completion = None;
    record.commit_populated_range(area, alloc.auto, &mut batch.added, || {
        completion = batch.transaction.apply_fresh_pages(prot)?;
        Ok(())
    })?;
    batch.transaction.finish_fresh_pages(completion);
    batch.allocations.commit();
    record.trace_committed_range(pid, &alloc, prot, flags, pre_len);
    Ok(alloc.start)
}

/// Drop a failed descriptor transaction before returning any of its frames.
struct StagedOwnedPages<'a> {
    transaction: AddressSpaceMappingTransactionV1<'a>,
    allocations: PendingUserPageAllocationsV1<'a>,
    added: Vec<PageBackingReceipt>,
}

fn stage_owned_page_range<'a, 'data>(
    authority: &'a ExactPageTableMutationAuthorityV1,
    record: &mut ProcMemRecord,
    first: u64,
    pages: usize,
    perm: u32,
    contents: impl Fn(usize) -> &'data [u8],
) -> Result<StagedOwnedPages<'a>, Errno> {
    let context = authority.context();
    let mutation = authority.mutation();
    let mut added = Vec::new();
    added.try_reserve_exact(pages).map_err(|_| ENOMEM)?;
    record.reserve_page_backings(pages)?;
    let mut allocations = PendingUserPageAllocationsV1::prepare(pages, mutation)?;
    // Declared after allocator custody so rollback always restores descriptors
    // before PendingUserPageAllocationsV1 returns frames.
    let mut transaction = AddressSpaceMappingTransactionV1::prepare(authority, pages)?;
    for i in 0..pages {
        let va = first + (i as u64) * PAGE_SIZE;
        let prefix = contents(i);
        let identity = crate::arch::aarch64::paging::alloc_user_page_typed_with_prefix(prefix)
            .map_err(|_| ENOMEM)?;
        let pa = identity.physical_start();
        allocations.push(identity);
        if (perm & PERM_X) != 0 {
            unsafe {
                crate::arch::aarch64::cpu::cache_clean_invalidate_icache_range(
                    crate::arch::aarch64::paging::phys_to_virt(pa),
                    PAGE_SIZE as usize,
                );
            }
        }
        if unsafe {
            crate::arch::aarch64::paging::read_user_page_desc_4k_in_context(context, va, mutation)
        }
        .map_err(|_| EBUSY)?
        .is_some()
        {
            return Err(EBUSY);
        }
        let replacement = crate::arch::aarch64::paging::userhi12_page_desc_4k(pa, perm, false)
            .map_err(|_| EINVAL)?;
        transaction.stage_leaf(va, None, Some(replacement))?;
        let receipt = ProcMemRecord::capture_page_backing_receipt(
            va,
            pa,
            MappingBackingOwnership::UserPagePoolOwned,
        )?;
        if receipt.allocator_identity != Some(identity) {
            return Err(EINVAL);
        }
        added.push(receipt);
    }
    Ok(StagedOwnedPages {
        transaction,
        allocations,
        added,
    })
}

/// Prefault only pages in the actual copyout buffer. A rejected batch returns
/// to the existing single-page path after its exact descriptor/frame rollback.
pub(crate) fn prefault_private_copy_window(
    pid: u32,
    address: u64,
    bytes: usize,
    quiescent: bool,
) -> Result<(), Errno> {
    let first = address & !(PAGE_SIZE - 1);
    let end = address.checked_add(bytes as u64).ok_or(EINVAL)?;
    let pages = (end - first).div_ceil(PAGE_SIZE).min(16) as usize;
    let admission = if quiescent {
        MutationAdmissionV1::Quiescent
    } else {
        MutationAdmissionV1::Nonwaiting
    };
    let authority =
        ExactPageTableMutationAuthorityV1::capture_deferred_with_detail_mode(pid, admission)
            .map_err(|(errno, _, _)| errno)?;
    let mut table = PROC_MEM.lock();
    let record = table.ensure(pid).ok_or(EPERM)?;
    populate_private_zero_fill_range(&authority, record, first, pages)
}

/// The caller retains the exact address-space authority and ProcMem guard until
/// every fresh frame, descriptor and backing receipt has committed together.
fn populate_private_zero_fill_range(
    authority: &ExactPageTableMutationAuthorityV1,
    record: &mut ProcMemRecord,
    first: u64,
    pages: usize,
) -> Result<(), Errno> {
    if pages < 2 || first & (PAGE_SIZE - 1) != 0 {
        return Err(EINVAL);
    }
    let length = (pages as u64).checked_mul(PAGE_SIZE).ok_or(EINVAL)?;
    let end = first.checked_add(length).ok_or(EINVAL)?;
    let area = record.private_zero_fill_area(first, end)?;
    populate_fresh_fault_area(authority, record, area, |_| &[])
}

fn populate_fresh_fault_area<'data>(
    authority: &ExactPageTableMutationAuthorityV1,
    record: &mut ProcMemRecord,
    area: Vma,
    contents: impl Fn(usize) -> &'data [u8],
) -> Result<(), Errno> {
    let pages = area.len / PAGE_SIZE as usize;
    if !authority.permits(authority.pid, area.start, area.len as u64) {
        return Err(EBUSY);
    }
    let mut batch = stage_owned_page_range(
        authority,
        record,
        area.start,
        pages,
        perms_from_prot(area.prot),
        contents,
    )?;
    record.validate_fresh_page_batch(area, &mut batch.added)?;
    let completion = batch.transaction.apply_fresh_pages(area.prot)?;
    for &receipt in &batch.added {
        record.page_backings.push(receipt);
    }
    batch.transaction.finish_fresh_pages(completion);
    batch.allocations.commit();
    LAZY_PF_LOG_COUNT.fetch_add(pages as u32, Ordering::Relaxed);
    Ok(())
}

pub fn register_file_lazy_mapping(
    pid: u32,
    addr: u64,
    len: usize,
    file: &'static [u8],
    file_off: usize,
    valid_len: usize,
) -> Result<(), Errno> {
    let file_len = file.len();
    if len == 0 || (addr & (PAGE_SIZE - 1)) != 0 {
        return Err(EINVAL);
    }
    let len_aligned = align_up_usize(len, PAGE_SIZE as usize);
    if len_aligned == 0 {
        return Err(EINVAL);
    }
    if file_off >= file_len || valid_len == 0 {
        return Ok(());
    }
    let clamped_valid = core::cmp::min(
        valid_len,
        core::cmp::min(len_aligned, file_len.saturating_sub(file_off)),
    );
    if clamped_valid == 0 {
        return Ok(());
    }

    let address_authority =
        ExactPageTableMutationAuthorityV1::capture_quiescent(pid, &[(addr, len_aligned as u64)])?;
    let root = address_authority.root();
    let context = address_authority.context();
    let mutation = address_authority.mutation();
    let mut table = PROC_MEM.lock();
    let Some(record) = table.ensure(pid) else {
        return Err(EPERM);
    };
    let mapping = FileLazyMap {
        start: addr,
        len: len_aligned,
        maximum_prot: None,
        snapshot: None,
        file_addr: file.as_ptr() as usize,
        file_len,
        file_off,
        valid_len: clamped_valid,
    };
    if record.try_register_fresh_file_map(mapping.clone())? {
        return Ok(());
    }
    let mut next_record = record.try_clone_for_mapping_transaction()?;
    let overlaps = next_record.register_file_lazy_map(mapping)?;
    let capacity = preflight_unmap_ranges(
        root,
        context,
        overlaps.as_slice(),
        &record.page_backings,
        mutation,
    )?;
    if capacity == 0 {
        *record = next_record;
        return Ok(());
    }
    let mut transaction = AddressSpaceMappingTransactionV1::prepare(&address_authority, capacity)?;
    let mut returns = Vec::new();
    returns.try_reserve_exact(capacity).map_err(|_| ENOMEM)?;
    for (start, range_len) in &overlaps {
        for va in
            unmap_pages_to_check(context, mutation, &record.page_backings, *start, *range_len)?
        {
            let va = va?;
            let descriptor = unsafe {
                crate::arch::aarch64::paging::read_user_page_desc_4k_in_context(
                    context, va, mutation,
                )
            }
            .map_err(|_| EBUSY)?;
            match (descriptor, record.page_backing(va)) {
                (Some(descriptor), Some(receipt)) => {
                    transaction.stage_leaf(va, Some(descriptor), None)?;
                    if receipt.backing_ownership == MappingBackingOwnership::UserPagePoolOwned {
                        returns.push(receipt);
                    } else if receipt.backing_ownership != MappingBackingOwnership::ExternalBorrowed
                    {
                        return Err(EBUSY);
                    }
                    let _ = next_record.take_page_backing(va);
                }
                (None, None) => {}
                _ => return Err(EBUSY),
            }
        }
    }
    transaction.apply()?;
    *record = next_record;
    transaction.commit();
    for receipt in returns {
        if !free_proc_page_receipt_guarded(receipt, mutation) {
            page_table_mutation_invariant_fail_stop();
        }
    }
    Ok(())
}

/// Ordinary usercopy prefault must never wait for another kernel reader.
/// The refusing site is returned only for the usercopy failure record.
pub fn handle_user_page_fault(
    pid: u32,
    addr: u64,
    code: u32,
) -> Result<(), abi::fatal_page_fault_failure::Record> {
    handle_user_page_fault_with_admission(
        pid,
        addr,
        code,
        MutationAdmissionV1::Nonwaiting,
        false,
        false,
    )
}

/// Actual EL0 fault entry, after releasing the executable reader and before
/// holding ProcMem/Mapping/Cap/queue custody. Only typed writer deferral waits.
/// Only lower-EL aborts arrive here, so one that is not a data abort is an
/// instruction fetch.
pub(crate) fn handle_user_page_fault_from_el0(
    pid: u32,
    addr: u64,
    code: u32,
    lower_el_data_abort: bool,
) -> Result<(), abi::fatal_page_fault_failure::Record> {
    let fault_around = el0_data_translation_fault(lower_el_data_abort, code);
    handle_user_page_fault_with_admission(
        pid,
        addr,
        code,
        MutationAdmissionV1::Quiescent,
        fault_around,
        !lower_el_data_abort,
    )
}

/// Prefault of the calling thread's own page for an `ExactWriter` syscall
/// copy. Exception entry already released the thread's ActiveEL0 claim and
/// the caller holds no ProcMem/Mapping/Cap/queue custody, as at the EL0 fault
/// entry, so the same quiescent exclusion applies: a sibling's EL0 reader or
/// pending writer on the shared root is drained at its real safe points
/// instead of turning a valid buffer into EFAULT. Invalid addresses still fail.
pub(crate) fn handle_user_page_fault_for_quiescent_copy(
    pid: u32,
    addr: u64,
    code: u32,
) -> Result<(), abi::fatal_page_fault_failure::Record> {
    handle_user_page_fault_with_admission(
        pid,
        addr,
        code,
        MutationAdmissionV1::Quiescent,
        false,
        false,
    )
}

#[cfg(any(test, kagiroi_linux_personality_active))]
fn handle_user_page_fault_for_fork(pid: u32, addr: u64, code: u32) -> bool {
    handle_user_page_fault_with_admission(
        pid,
        addr,
        code,
        MutationAdmissionV1::Quiescent,
        false,
        false,
    )
    .is_ok()
}

fn with_checked_fault_area<T>(
    pid: u32,
    va: u64,
    code: u32,
    instruction_fetch: bool,
    failure: &mut abi::fatal_page_fault_failure::Record,
    inspect: impl FnOnce(&ProcMemRecord, Vma) -> T,
) -> Result<T, Errno> {
    use abi::fatal_page_fault_failure::Site;
    failure.site = Site::ProcRecord;
    let mut table = PROC_MEM.lock();
    let record = table.ensure(pid).ok_or(0isize)?;
    failure.site = Site::Vma;
    let vma = record.fault_area(va).ok_or(0isize)?;
    if va < LOW_USER_LIMIT && !record.low_immutable_image_page(vma, va) {
        return Err(0);
    }
    let access = if code & 2 != 0 { PROT_WRITE } else { PROT_READ };
    failure.site = Site::PermissionCeiling;
    record.validate_page_permission_ceiling(va, PAGE_SIZE as usize, access)?;
    failure.site = Site::VmaProtection;
    if vma.prot & (PROT_READ | PROT_WRITE | PROT_EXEC) == 0
        || !vma_permits_instruction_fetch(vma.prot, instruction_fetch)
    {
        return Err(0);
    }
    failure.site = Site::WriteProtection;
    if code & 2 != 0 && vma.prot & PROT_WRITE == 0 {
        return Err(0);
    }
    Ok(inspect(record, vma))
}

fn handle_user_page_fault_with_admission(
    pid: u32,
    addr: u64,
    code: u32,
    admission: MutationAdmissionV1,
    fault_around: bool,
    instruction_fetch: bool,
) -> Result<(), abi::fatal_page_fault_failure::Record> {
    use abi::fatal_page_fault_failure::Site;
    let mut failure = abi::fatal_page_fault_failure::Record {
        pid,
        address: addr,
        code,
        site: Site::InputRange,
        errno: None,
        authority_site: None,
        allocator_error: None,
        identity: None,
        elr: 0,
        esr: 0,
        ttbr0_root: 0,
        spsr: 0,
    };
    let result = (|| -> Result<(), Errno> {
        let va = addr & !(PAGE_SIZE - 1);
        if !crate::arch::aarch64::paging::is_private_mmap_uva(va)
            && !(va < LOW_USER_LIMIT && crate::arch::aarch64::paging::is_user_leaf_uva(va))
        {
            return Err(0);
        }
        // Early rejection has no retained pointer or ProcMem guard. Another
        // writer may replace this VMA before our pending owner promotes.
        with_checked_fault_area(pid, va, code, instruction_fetch, &mut failure, |_, _| ())?;
        failure.site = Site::Authority;
        let address_authority =
            ExactPageTableMutationAuthorityV1::capture_deferred_with_detail_mode(pid, admission)
                .map_err(|(errno, site, exclusive)| {
                    use crate::sched::PrepareExecutionUserAccessExclusiveErrorV1 as Access;
                    use abi::fatal_page_fault_failure::AuthoritySite as Fault;
                    use abi::shared_page_mapping_failure::AuthoritySite as Shared;
                    failure.authority_site = Some(match site {
                        Shared::InvalidPid => Fault::InvalidPid,
                        Shared::ProcIdentity => Fault::ProcIdentity,
                        Shared::Root => Fault::Root,
                        Shared::MappingIdentity => Fault::MappingIdentity,
                        Shared::IdentityMismatch => Fault::IdentityMismatch,
                        Shared::UserAccess => match exclusive {
                            Some(Access::ReadersActive) => Fault::UserAccessReadersActive,
                            Some(Access::CoreSlotBusy) => Fault::UserAccessCoreSlotBusy,
                            Some(Access::GateClosed) => Fault::UserAccessGateClosed,
                            Some(Access::StaleGateGeneration) => {
                                Fault::UserAccessStaleGateGeneration
                            }
                            Some(Access::AdmissionUnavailable) => {
                                Fault::UserAccessAdmissionUnavailable
                            }
                            Some(Access::Busy) => Fault::UserAccessBusy,
                            None => Fault::UserAccess,
                        },
                        Shared::MappingGuard => Fault::MappingGuard,
                        Shared::MutationContext => Fault::MutationContext,
                        Shared::Revalidation => Fault::Revalidation,
                        Shared::Range => Fault::Range,
                    });
                    errno
                })?;
        if !address_authority.permits(pid, va, PAGE_SIZE) {
            failure.authority_site = Some(abi::fatal_page_fault_failure::AuthoritySite::Range);
            return Err(EBUSY);
        }
        failure.identity = Some(abi::fatal_page_fault_failure::Identity {
            root: address_authority.root(),
            root_generation: address_authority.context().root_allocation_generation(),
            incarnation: address_authority.address_space_incarnation,
            address_revision: address_authority.address_revision,
        });
        // Re-read the complete current VMA/file fill only under the real
        // exclusive owner. No pre-wait file pointer becomes copy authority.
        let (prot, file_fill, backing_ownership, source_owner, lazy_shared) =
            with_checked_fault_area(
                pid,
                va,
                code,
                instruction_fetch,
                &mut failure,
                |record, vma| {
                    let file = file_mapping_at(&record.file_maps, va);
                    (
                        vma.prot,
                        file.and_then(|mapping| mapping.page_fill(va)),
                        vma.backing_ownership,
                        file.and_then(|mapping| mapping.snapshot.clone()),
                        (vma.backing_ownership == MappingBackingOwnership::ExternalBorrowed)
                            .then(|| record.lazy_shared.0.clone())
                            .flatten(),
                    )
                },
            )?;
        let context = address_authority.context();
        let mutation = address_authority.mutation();
        let perm = perms_from_prot(prot);
        let map_result: Result<(), Errno> = (|| {
            failure.site = Site::ReadDescriptor;
            if unsafe {
                crate::arch::aarch64::paging::read_user_page_desc_4k_in_context(
                    context, va, mutation,
                )
            }
            .map_err(|_| EBUSY)?
            .is_some()
            {
                return Ok(());
            }
            failure.site = Site::BackingOwnership;
            if backing_ownership != MappingBackingOwnership::UserPagePoolOwned {
                // A borrowed range never receives a private page. Its owner
                // lends the shared page for this address, or the fault fails.
                let Some(source) = lazy_shared.as_deref() else {
                    return Err(EBUSY);
                };
                return map_lazy_shared_fault_pages(&address_authority, pid, va, prot, source);
            }
            if fault_around
                && code == 4
                && prot == PROT_READ
                && let Some(direction) =
                    file_fill.and_then(|fill| FileReadDirection::at_offset(fill.src_off))
            {
                let mut table = PROC_MEM.lock();
                if let Some(record) = table.ensure(pid)
                    && let Some((area, source)) = record.file_read_fault_window(va, direction)
                    && el0_fault_has_headroom(
                        area.len / PAGE_SIZE as usize,
                        crate::arch::aarch64::paging::user_fault_frame_headroom(),
                    )
                {
                    // This writer and ProcMem guard retain the original static
                    // archive and the exact byte range until publication finishes.
                    let bytes = unsafe { core::slice::from_raw_parts(source, area.len) };
                    if populate_fresh_fault_area(&address_authority, record, area, |index| {
                        let start = index * PAGE_SIZE as usize;
                        &bytes[start..start + PAGE_SIZE as usize]
                    })
                    .is_ok()
                    {
                        return Ok(());
                    }
                }
            }
            if fault_around && file_fill.is_none() && el0_fault_window_locality_start(va).is_some()
            {
                let mut table = PROC_MEM.lock();
                if let Some(record) = table.ensure(pid)
                    && let Some(pages) = record.el0_fault_window_pages(va)
                    && el0_fault_has_headroom(
                        pages,
                        crate::arch::aarch64::paging::user_fault_frame_headroom(),
                    )
                    && populate_private_zero_fill_range(&address_authority, record, va, pages)
                        .is_ok()
                {
                    return Ok(());
                }
                // A speculative failure rolls back all its descriptors and frames.
                // The original demanded page keeps its own allocation and fault result.
            }
            failure.site = Site::ReserveAllocationJournal;
            let mut allocations = PendingUserPageAllocationsV1::prepare(1, mutation)?;
            failure.site = Site::UserPageAllocation;
            // The exclusive address owner retains the immutable file source. The
            // revalidated fill ends within both the current mapping and the file.
            let prefix = file_fill.as_ref().map_or(&[][..], |fill| unsafe {
                core::slice::from_raw_parts(fill.src_ptr, fill.copy_len)
            });
            let identity = crate::arch::aarch64::paging::alloc_user_page_typed_with_prefix(prefix).map_err(|error| {
            use crate::memory::allocator_provenance_core::AllocatorProvenanceError as Source;
            use abi::fatal_page_fault_failure::AllocatorError as Observed;
            failure.allocator_error = Some(match error {
                Source::InvalidAlignment => Observed::InvalidAlignment, Source::InvalidRange => Observed::InvalidRange,
                Source::UnknownAllocation => Observed::UnknownAllocation, Source::DomainMismatch => Observed::DomainMismatch,
                Source::GenerationMismatch => Observed::GenerationMismatch, Source::AlreadyReturned => Observed::AlreadyReturned,
                Source::ReturnAlreadyReserved => Observed::ReturnAlreadyReserved, Source::ConflictingAdoption => Observed::ConflictingAdoption,
                Source::DuplicateBatchEntry => Observed::DuplicateBatchEntry, Source::CrossPoolOverlap => Observed::CrossPoolOverlap,
                Source::CapacityExhausted => Observed::CapacityExhausted, Source::GenerationExhausted => Observed::GenerationExhausted,
                Source::RecordStorageExhausted => Observed::RecordStorageExhausted,
                Source::ReturnCreditStorageExhausted => Observed::ReturnCreditStorageExhausted,
                Source::PhysicalExtentExhausted => Observed::PhysicalExtentExhausted,
            });
            ENOMEM
        })?;
            let pa = identity.physical_start();
            allocations.push(identity);
            unsafe {
                let kva = crate::arch::aarch64::paging::phys_to_virt(pa);
                if let Some(fill) = file_fill {
                    let page_len = PAGE_SIZE as usize;
                    if fill.copy_len < page_len {
                        let zero_len = page_len - fill.copy_len;
                        let zf_log_n = FILE_PF_ZEOFILL_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
                        if zf_log_n < 32 {
                            crate::serial_println!(
                                "[PF][FILE][ZEOFILL] pid={} va=0x{:x} copy=0x{:x} zero=0x{:x}",
                                pid,
                                va,
                                fill.copy_len,
                                zero_len
                            );
                        }
                    }
                    if !crate::proc::is_reserved_pid(pid) {
                        let post_n = FILE_PF_POST_TRACE_COUNT.fetch_add(1, Ordering::Relaxed);
                        if post_n < 24 {
                            let q0 = (kva as *const u64).read_unaligned();
                            let q1 = (kva.add(8) as *const u64).read_unaligned();
                            let probe_off = 0xa30usize;
                            let probe = if probe_off + 8 <= page_len {
                                (kva.add(probe_off) as *const u64).read_unaligned()
                            } else {
                                0
                            };
                            crate::serial_println!(
                                "[PF][FILE][POST] pid={} va=0x{:x} src_off=0x{:x} copy=0x{:x} q0=0x{:016x} q1=0x{:016x} q0a30=0x{:016x}",
                                pid,
                                va,
                                fill.src_off,
                                fill.copy_len,
                                q0,
                                q1,
                                probe
                            );
                        }
                    }
                    if (prot & PROT_EXEC) != 0 {
                        crate::arch::aarch64::cpu::cache_clean_invalidate_icache_range(
                            kva as *const u8,
                            PAGE_SIZE as usize,
                        );
                    }
                    let file_log_n = FILE_PF_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
                    if file_log_n < 32 {
                        crate::serial_println!(
                            "[PF][FILE] pid={} va=0x{:x} src_off=0x{:x} copy=0x{:x} prot=0x{:x}",
                            pid,
                            va,
                            fill.src_off,
                            fill.copy_len,
                            prot
                        );
                    }
                }
            }
            failure.site = Site::CurrentRecord;
            let mut table = PROC_MEM.lock();
            let record = table.ensure(pid).ok_or(EPERM)?;
            failure.site = Site::CurrentVma;
            let current_vma = record.fault_area(va).ok_or(EBUSY)?;
            failure.site = Site::CurrentMetadata;
            if current_vma.prot != prot
                || current_vma.backing_ownership != backing_ownership
                || record.page_backing(va).is_some()
            {
                return Err(EBUSY);
            }
            failure.site = Site::BackingReceipt;
            let receipt = ProcMemRecord::capture_page_backing_receipt(va, pa, backing_ownership)?;
            failure.site = Site::PrepareRecord;
            let prepared_record = PreparedProcMemRecord::prepare_existing_backing(record, receipt)?;
            failure.site = Site::EncodeDescriptor;
            let replacement = crate::arch::aarch64::paging::userhi12_page_desc_4k(pa, perm, false)
                .map_err(|_| EINVAL)?;
            // Declared after allocation custody so descriptor rollback precedes
            // exact frame return on every early exit.
            failure.site = Site::PrepareTransaction;
            let mut transaction = AddressSpaceMappingTransactionV1::prepare(&address_authority, 1)?;
            transaction
                .stage_leaf_observed(va, None, Some(replacement))
                .map_err(|site| {
                    failure.site = site;
                    match site {
                        Site::StageLeafPoolExhausted
                        | Site::StageLeafExecStagingLimit
                        | Site::StageLeafExecPublicationLimit
                        | Site::StageLeafExecStagingStorage
                        | Site::StageLeafExecPublicationStorage => ENOMEM,
                        Site::StageLeafUpperTable
                        | Site::StageLeafRootIdentity
                        | Site::StageLeafExecInvalid => EINVAL,
                        _ => EBUSY,
                    }
                })?;
            failure.site = Site::Apply;
            let demand_va = (perm & PERM_X == 0).then_some(va);
            transaction.apply_journal(demand_va)?;
            prepared_record.commit();
            // The new descriptor and its canonical receipt are both visible.
            // Completion still owns the exact address-space writer and frames.
            drop(table);
            if let Some(va) = demand_va {
                transaction.finish_demand_page(va);
            } else {
                transaction.commit();
            }
            allocations.commit();
            let log_n = LAZY_PF_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
            if log_n < 8 {
                crate::serial_println!("[PF][LAZY] pid={} va=0x{:x} prot=0x{:x}", pid, va, prot);
            }
            Ok(())
        })();
        // A captured buffer is also pinned directly across all raw prefix
        // reads after the metadata lock was released.
        drop(source_owner);
        map_result
    })();
    result.map_err(|errno| {
        failure.errno = (errno != 0).then_some(errno as i64);
        failure
    })
}

/// Pages one fault on a lazily populated shared range may bring in: the
/// touched page and the untouched pages that follow it in the same range.
/// A login in the Dawn desktop touches about 5% of its shared pages, mostly
/// as short runs from the start of a buffer: eight pages cut the faults on
/// shared ranges to a fifth while keeping nine tenths of the pages unmapped.
const LAZY_SHARED_FAULT_PAGES: usize = 8;

/// Map the shared page its owner lends for `va`. The caller holds the
/// exclusive writer and has seen an empty leaf in an `ExternalBorrowed` VMA.
/// The pages stay owned by the source object; only exact borrowed receipts
/// are recorded, as for the eager shared mapping.
fn map_lazy_shared_fault_pages(
    authority: &ExactPageTableMutationAuthorityV1,
    pid: u32,
    va: u64,
    prot: u32,
    source: &dyn LazySharedPageSourceV1,
) -> Result<(), Errno> {
    let context = authority.context();
    let mutation = authority.mutation();
    let perm = perms_from_prot(prot);
    // The owner answers from its own leaf locks, before ProcMem is taken.
    let (first, ceiling) = source.page_at(va).ok_or(EBUSY)?;
    if ceiling & !(PROT_READ | PROT_WRITE | PROT_EXEC) != 0 {
        return Err(EINVAL);
    }
    if prot & !ceiling != 0 {
        return Err(abi::errno::EACCES);
    }
    let mut lent = [first; LAZY_SHARED_FAULT_PAGES];
    let mut offered = 1usize;
    while offered < LAZY_SHARED_FAULT_PAGES {
        let Some(next) = va.checked_add(offered as u64 * PAGE_SIZE) else {
            break;
        };
        // A later page joins only if it could be recorded as the first one
        // is: one that cannot (a page of the run already lent at another
        // address of it, such as a second mapping of the same object page,
        // or a page with a resource of its own) ends the run instead of
        // failing the fault on the touched page.
        match source.page_at(next) {
            Some((identity, next_ceiling))
                if next_ceiling == ceiling
                    && !lent[..offered]
                        .iter()
                        .any(|page| page.physical_start() == identity.physical_start())
                    && ProcMemRecord::capture_shared_allocator_page_backing(next, identity)
                        .is_ok() =>
            {
                lent[offered] = identity
            }
            _ => break,
        }
        offered += 1;
    }
    let mut table = PROC_MEM.lock();
    let record = table.ensure(pid).ok_or(EPERM)?;
    // Later pages join only while they are untouched and in the same VMA.
    let count = record.lazy_shared_fault_span(va, prot, offered, |page| {
        unsafe {
            crate::arch::aarch64::paging::read_user_page_desc_4k_in_context(context, page, mutation)
        }
        .map(|descriptor| descriptor.is_some())
        .map_err(|_| EBUSY)
    })?;
    let mut prepared = PreparedProcMemSharedBackingsV1::prepare_with_reservation(
        record,
        va,
        count,
        ceiling,
        |_, _| Ok(()),
    )?;
    let mut transaction = AddressSpaceMappingTransactionV1::prepare(authority, count)?;
    for (index, identity) in lent[..count].iter().copied().enumerate() {
        let page = va + index as u64 * PAGE_SIZE;
        let next = ProcMemRecord::capture_shared_allocator_page_backing(page, identity)?;
        prepared.stage(next)?;
        let replacement = crate::arch::aarch64::paging::userhi12_page_desc_4k(
            identity.physical_start(),
            perm,
            false,
        )
        .map_err(|_| EINVAL)?;
        transaction.stage_leaf(page, None, Some(replacement))?;
    }
    if count == 1 && perm & PERM_X == 0 {
        let (transaction, _) = prepared.commit_with(|| {
            transaction.apply_journal(Some(va))?;
            Ok(transaction)
        })?;
        drop(table);
        transaction.finish_demand_page(va);
    } else {
        let ((transaction, completion), _) = prepared.commit_with(|| {
            let completion = transaction.apply_fresh_pages(prot)?;
            Ok((transaction, completion))
        })?;
        drop(table);
        transaction.finish_fresh_pages(completion);
    }
    Ok(())
}

/// Visit every page that still needs its exact single-leaf preflight.
/// A gap can be omitted only if both hardware and the backing ledger are empty.
fn unmap_pages_to_check<'a>(
    context: &'a crate::arch::aarch64::paging::AddressSpaceMutationContext,
    mutation: &'a dyn MappingMutationAuthority,
    receipts: &'a PageBackingInventory,
    start: u64,
    len: usize,
) -> Result<impl Iterator<Item = Result<u64, Errno>> + 'a, Errno> {
    let aligned = align_up_usize(len, PAGE_SIZE as usize);
    let end = start.checked_add(aligned as u64).ok_or(EINVAL)?;
    let mut va = start;
    let mut probe = crate::arch::aarch64::paging::EmptyUserLeafProbe::default();
    Ok(core::iter::from_fn(move || {
        while va < end {
            let first = va;
            if let Some(next) = unsafe { probe.empty_prefix_end(context, first, end, mutation) } {
                va = next;
                if receipts.has_va_in(first, next) {
                    return Some(Err(EINVAL));
                }
            } else {
                va += PAGE_SIZE;
                return Some(Ok(first));
            }
        }
        None
    }))
}

fn checked_unmap_leaf(
    root: u64,
    context: &crate::arch::aarch64::paging::AddressSpaceMutationContext,
    va: u64,
    receipts: &PageBackingInventory,
    mutation: &dyn MappingMutationAuthority,
) -> Result<Option<(u64, PageBackingReceipt)>, Errno> {
    if !mutation.permits_virtual_mutation(root, va, PAGE_SIZE) {
        return Err(EBUSY);
    }
    let descriptor = unsafe {
        crate::arch::aarch64::paging::read_user_page_desc_4k_in_context(context, va, mutation)
    }
    .map_err(|_| EINVAL)?;
    match (descriptor, receipts.get_va(va)) {
        (Some(desc), Some(receipt)) => {
            let physical = desc & 0x0000_FFFF_FFFF_F000;
            if receipt.physical != physical
                || !page_backing_receipt_provenance_matches(receipt)
                || (receipt.backing_ownership == MappingBackingOwnership::UserPagePoolOwned
                    && receipt.resource.is_some())
                || !mutation.permits_physical_reclaim(physical, PAGE_SIZE)
            {
                return Err(EBUSY);
            }
            Ok(Some((desc, receipt)))
        }
        (None, None) => Ok(None),
        _ => Err(EINVAL),
    }
}

fn preflight_unmap_ranges(
    root: u64,
    context: &crate::arch::aarch64::paging::AddressSpaceMutationContext,
    ranges: &[(u64, usize)],
    receipts: &PageBackingInventory,
    mutation: &dyn MappingMutationAuthority,
) -> Result<usize, Errno> {
    // The mutation guard holds this address space through stage/apply. Only
    // an installed leaf can consume journal space, including for MAP_FIXED
    // over a large, untouched PROT_NONE reservation.
    let mut installed = 0usize;
    for (start, len) in ranges {
        for va in unmap_pages_to_check(context, mutation, receipts, *start, *len)? {
            let va = va?;
            if checked_unmap_leaf(root, context, va, receipts, mutation)?.is_some() {
                installed = installed.checked_add(1).ok_or(ENOMEM)?;
            }
        }
    }
    Ok(installed)
}

fn preflight_low_user_blocks(
    root: u64,
    context: &crate::arch::aarch64::paging::AddressSpaceMutationContext,
    blocks: &[LowUserBlock],
    mutation: &dyn MappingMutationAuthority,
) -> Result<(), Errno> {
    if blocks.is_empty() {
        return Ok(());
    }
    for block in blocks {
        if !mutation.permits_virtual_mutation(root, block.start, LOW_USER_BLOCK_SIZE)
            || !mutation.permits_physical_reclaim(block.phys, LOW_USER_BLOCK_SIZE)
            || crate::arch::aarch64::paging::observe_user_block_allocation(block.phys)
                .is_none_or(|witness| witness.identity() != block.allocator_identity)
        {
            return Err(EBUSY);
        }
    }
    for block in blocks {
        let observed = unsafe {
            crate::arch::aarch64::paging::read_low_user_block_phys_in_context(
                context,
                block.start,
                mutation,
            )
        }
        .map_err(|_| EINVAL)?;
        if observed != Some(block.phys) {
            return Err(EINVAL);
        }
    }
    Ok(())
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Return resident private frames while retaining their zero-fill VMAs and permissions.
pub(crate) fn discard_private_pages(pid: u32, start: u64, len: usize) -> Result<(), Errno> {
    if start % PAGE_SIZE != 0 {
        return Err(EINVAL);
    }
    if len == 0 {
        return Ok(());
    }
    let length = (len as u64).checked_add(PAGE_SIZE - 1).ok_or(EINVAL)? & !(PAGE_SIZE - 1);
    let end = start.checked_add(length).ok_or(EINVAL)?;
    let ranges = [(start, length)];
    let authority = ExactPageTableMutationAuthorityV1::capture_quiescent(pid, &ranges)?;
    let root = authority.root();
    let context = authority.context();
    let mutation = authority.mutation();
    let mut table = PROC_MEM.lock();
    let record = table.ensure(pid).ok_or(EPERM)?;
    let deferred = record.private_discard_sources(start, end)?;
    reject_endpoint_mmio_overlap(record, start, length)?;
    let capacity = preflight_unmap_ranges(
        root,
        context,
        &[(start, length as usize)],
        &record.page_backings,
        mutation,
    )?;
    if capacity == 0 {
        record.file_maps.drain(deferred);
        return Ok(());
    }
    let mut transaction = AddressSpaceMappingTransactionV1::prepare(&authority, capacity)?;
    let mut returns = Vec::new();
    returns.try_reserve_exact(capacity).map_err(|_| ENOMEM)?;
    // Preflight checked the hardware leaves against this inventory under the
    // same exclusive guard. Only these resident pages can enter the journal.
    for &receipt in record.page_backings.resident_pages_in(start, end) {
        let va = receipt.va;
        if receipt.backing_ownership != MappingBackingOwnership::UserPagePoolOwned
            || receipt.resource.is_some()
            || !record
                .page_backings
                .uniquely_maps_physical(receipt.physical)
            || receipt.provenance != PageBackingProvenanceV1::Frame
        {
            return Err(EINVAL);
        }
        let descriptor = unsafe {
            crate::arch::aarch64::paging::read_user_page_desc_4k_in_context(context, va, mutation)
        }
        .map_err(|_| EBUSY)?
        .ok_or(EBUSY)?;
        transaction.stage_leaf(va, Some(descriptor), None)?;
        returns.push(receipt);
    }
    if returns.len() != capacity {
        return Err(EBUSY);
    }
    transaction.apply()?;
    record.file_maps.drain(deferred);
    for receipt in &returns {
        if record.take_page_backing(receipt.va) != Some(*receipt) {
            page_table_mutation_invariant_fail_stop();
        }
    }
    transaction.commit();
    for receipt in returns {
        if !free_proc_page_receipt_guarded(receipt, mutation) {
            page_table_mutation_invariant_fail_stop();
        }
    }
    Ok(())
}

pub fn munmap(pid: u32, addr: u64, len: usize) -> Result<(), Errno> {
    if len == 0 {
        return Err(EINVAL);
    }
    let len = align_up_usize(len, PAGE_SIZE as usize);
    if len == 0 {
        return Err(EINVAL);
    }
    if addr & (PAGE_SIZE - 1) != 0 {
        return Err(EINVAL);
    }
    let address_authority =
        ExactPageTableMutationAuthorityV1::capture_quiescent(pid, &[(addr, len as u64)])?;
    let root = address_authority.root();
    let context = address_authority.context();
    let mutation = address_authority.mutation();
    let mapping_pid = shared_owner_for_pid(pid);
    let mut dependencies = PreparedMappingResourceDependencyMutationV1::prepare();
    let mut table = PROC_MEM.lock();
    let Some(record) = table.ensure(pid) else {
        return Err(EPERM);
    };
    reject_endpoint_mmio_overlap(record, addr, len as u64)?;
    let prepared = PreparedProcMemUnmapV1::prepare(record, addr, len)?;
    let overlaps = prepared.ranges();
    let low_blocks = prepared.low_blocks();
    let pages = len / PAGE_SIZE as usize;
    let end = addr.checked_add(len as u64).ok_or(EINVAL)?;
    let dense_resident = crate::arch::aarch64::paging::DENSE_DATA_RETIREMENT_PAGES.contains(&pages)
        && low_blocks.is_empty()
        && overlaps == [(addr, len)]
        && prepared.view().find_vma(addr).is_some_and(|vma| {
            vma.flags & MAP_TYPE_MASK == MAP_PRIVATE
                && vma.flags & MAP_ANONYMOUS != 0
                && vma.prot & PROT_EXEC == 0
                && vma.backing_ownership == MappingBackingOwnership::UserPagePoolOwned
                && end <= vma.end()
        })
        && prepared.view().page_backings.covers_resident_pages(
            addr,
            end,
            MappingBackingOwnership::UserPagePoolOwned,
        );
    let high_capacity = if dense_resident {
        pages
    } else {
        preflight_unmap_ranges(
            root,
            context,
            overlaps,
            &prepared.view().page_backings,
            mutation,
        )?
    };
    preflight_low_user_blocks(root, context, low_blocks, mutation)?;

    let transaction_capacity = high_capacity.checked_add(low_blocks.len()).ok_or(ENOMEM)?;
    if transaction_capacity == 0 {
        let _ = prepared.commit_with(|| Ok(()))?;
        return Ok(());
    }
    let mut transaction =
        AddressSpaceMappingTransactionV1::prepare(&address_authority, transaction_capacity)?;
    let mut page_returns = Vec::new();
    page_returns
        .try_reserve_exact(high_capacity)
        .map_err(|_| ENOMEM)?;
    if dense_resident {
        transaction.stage_resident_data_unmap(
            addr,
            len,
            &prepared.view().page_backings,
            &mut page_returns,
        )?;
    } else {
        for (start, range_len) in overlaps {
            for va in unmap_pages_to_check(
                context,
                mutation,
                &prepared.view().page_backings,
                *start,
                *range_len,
            )? {
                let va = va?;
                let descriptor = unsafe {
                    crate::arch::aarch64::paging::read_user_page_desc_4k_in_context(
                        context, va, mutation,
                    )
                }
                .map_err(|_| EBUSY)?;
                match (descriptor, prepared.view().page_backing(va)) {
                    (Some(descriptor), Some(receipt)) => {
                        transaction.stage_leaf(va, Some(descriptor), None)?;
                        match receipt.backing_ownership {
                            MappingBackingOwnership::UserPagePoolOwned => {
                                page_returns.push(receipt)
                            }
                            MappingBackingOwnership::ExternalBorrowed => {
                                if let Some(resource) = receipt.resource {
                                    dependencies.stage_unmap(mapping_pid, va, resource)?;
                                }
                            }
                            MappingBackingOwnership::UserBlockPoolOwned => return Err(EBUSY),
                        }
                    }
                    (None, None) => {}
                    _ => return Err(EBUSY),
                }
            }
        }
    }
    for block in low_blocks {
        let descriptor = unsafe {
            crate::arch::aarch64::paging::read_low_user_block_desc_in_context(
                context,
                block.start,
                mutation,
            )
        }
        .map_err(|_| EBUSY)?;
        if crate::arch::aarch64::paging::low_user_block_phys_from_desc(descriptor)
            != Some(block.phys)
        {
            return Err(EBUSY);
        }
        transaction.stage_block(block.start, descriptor, 0)?;
    }
    let dense_owned_data = dense_resident
        && page_returns.iter().all(|receipt| {
            receipt.provenance == PageBackingProvenanceV1::Frame
                && receipt.resource.is_none()
                && receipt.allocator_identity.is_some()
                && prepared
                    .view()
                    .page_backings
                    .uniquely_maps_physical(receipt.physical)
        });
    use crate::arch::aarch64::paging::DataLeafRunChange::Retire;
    let ((transaction, completion), low_blocks) = prepared.commit_with(|| {
        let completion = if dense_owned_data {
            transaction.apply_owned_data_run(Retire)?
        } else {
            None
        };
        if completion.is_none() {
            transaction.apply()?;
        }
        Ok((transaction, completion))
    })?;
    if let Some(completion) = completion {
        transaction.finish_owned_data_run(Retire, completion);
    } else {
        transaction.commit();
    }
    dependencies.commit_after_tlbi_infallible();
    for receipt in page_returns {
        if !free_proc_page_receipt_guarded(receipt, mutation) {
            page_table_mutation_invariant_fail_stop();
        }
    }
    for block in low_blocks {
        if block.backing_ownership == MappingBackingOwnership::ExternalBorrowed {
            continue;
        }
        if block.backing_ownership != MappingBackingOwnership::UserBlockPoolOwned
            || !crate::arch::aarch64::paging::free_user_block_2m_exact_guarded(
                block.allocator_identity,
                crate::memory::allocator_provenance_core::AllocationClassV1::LowUserBlock,
                mutation,
            )
        {
            page_table_mutation_invariant_fail_stop();
        }
    }
    Ok(())
}

pub fn mprotect(pid: u32, addr: u64, len: usize, prot: u32) -> Result<(), Errno> {
    if len == 0 {
        return Ok(());
    }
    if addr & (PAGE_SIZE - 1) != 0 {
        return Err(EINVAL);
    }
    let len = align_up_usize(len, PAGE_SIZE as usize);
    if len == 0 {
        return Err(EINVAL);
    }
    let address_authority =
        ExactPageTableMutationAuthorityV1::capture_quiescent(pid, &[(addr, len as u64)])?;
    let context = address_authority.context();
    let mutation = address_authority.mutation();
    let mut table = PROC_MEM.lock();
    let Some(record) = table.ensure(pid) else {
        return Err(EPERM);
    };
    reject_endpoint_mmio_overlap(record, addr, len as u64)?;
    if !record.range_is_mapped(addr, len) {
        crate::serial_println!(
            "[MPROTECT] range unmapped pid={} addr=0x{:x} len=0x{:x}",
            pid,
            addr,
            len
        );
        return Err(EINVAL);
    }
    record.validate_page_permission_ceiling(addr, len, prot)?;
    let ceiling = private_data_ceiling(pid);
    if ceiling != u64::MAX && prot & PROT_WRITE != 0 {
        let end = addr.checked_add(len as u64).ok_or(ENOMEM)?;
        let growth = record
            .areas
            .iter()
            .filter(|v| v.private_data_with_protection(prot) && !v.private_writable())
            .map(|v| v.bytes_within(addr, end))
            .sum();
        record.check_private_growth(ceiling, growth, 0)?;
    }
    let prepared = match PreparedProcMemProtectionV1::prepare(record, addr, len, prot) {
        Ok(prepared) => prepared,
        Err(err) => {
            crate::serial_println!(
                "[MPROTECT] update_range_prot failed pid={} addr=0x{:x} len=0x{:x} err={}",
                pid,
                addr,
                len,
                err
            );
            return Err(err);
        }
    };
    let perm = perms_from_prot(prot);
    let need_icache_sync = (prot & PROT_EXEC) != 0;
    let start = addr;
    let end = addr.saturating_add(len as u64);
    let mut present_pages: Vec<(u64, u64, u64)> = Vec::new();
    // A loader can protect the gap between lazy ELF segments before any
    // leaves exist. Only the installed leaves require a mutation journal.
    let mut va = start.max(0x4000_0000);
    let mut probe = crate::arch::aarch64::paging::EmptyUserLeafProbe::default();
    while va < end {
        if let Some(next) = unsafe { probe.empty_prefix_end(context, va, end, mutation) } {
            va = next;
            continue;
        }
        let descriptor = unsafe {
            crate::arch::aarch64::paging::read_user_page_desc_4k_in_context(context, va, mutation)
        }
        .map_err(|_| EBUSY)?;
        if let Some(desc) = descriptor {
            let phys = desc & 0x0000_FFFF_FFFF_F000;
            if !mutation.permits_physical_reclaim(phys, PAGE_SIZE) {
                return Err(EBUSY);
            }
            // The exact leaf and its physical authority were checked under the
            // retained writer. An identical data descriptor grants nothing and
            // needs neither a break-before-make cycle nor a TLB shootdown.
            // Executable requests still perform the full publication protocol.
            let same_data_descriptor = !need_icache_sync
                && crate::arch::aarch64::paging::userhi12_page_desc_4k(phys, perm, false)
                    .is_ok_and(|wanted| wanted == desc);
            if !same_data_descriptor {
                present_pages.try_reserve(1).map_err(|_| ENOMEM)?;
                present_pages.push((va, desc, phys));
            }
        }
        va = va.saturating_add(PAGE_SIZE);
    }
    if present_pages.is_empty() {
        return prepared.commit_with(|| address_authority.revalidate().then_some(()).ok_or(EBUSY));
    }
    let mut transaction =
        AddressSpaceMappingTransactionV1::prepare(&address_authority, present_pages.len())?;
    for (va, descriptor, phys) in &present_pages {
        let replacement = crate::arch::aarch64::paging::userhi12_page_desc_4k(*phys, perm, false)
            .map_err(|_| EINVAL)?;
        transaction.stage_leaf(*va, Some(*descriptor), Some(replacement))?;
        if need_icache_sync {
            unsafe {
                let kva = crate::arch::aarch64::paging::phys_to_virt(*phys) as *const u8;
                crate::arch::aarch64::cpu::cache_clean_invalidate_icache_range(
                    kva,
                    PAGE_SIZE as usize,
                );
            }
        }
    }
    let transaction = prepared.commit_with(|| {
        transaction.apply()?;
        Ok(transaction)
    })?;
    transaction.commit();
    Ok(())
}

pub(crate) fn map_user_page_pool_mapping_with_exact_authority<F>(
    pid: u32,
    addr: u64,
    allocation: crate::memory::allocator_provenance_core::AllocationIdentityV1,
    perm: u32,
    prot: u32,
    flags: u32,
    address_authority: &ExactPageTableMutationAuthorityV1,
    page_owner: crate::cap::res_table::ResClaimPublicationCustodyV1<'static, RES_TABLE_SIZE>,
    failure: &mut abi::alloc_and_map_failure::Record,
    validate_authority: F,
) -> Result<(), Errno>
where
    F: FnMut(u64) -> bool,
{
    failure.site = abi::alloc_and_map_failure::Site::Map;
    failure.map_site = Some(abi::alloc_and_map_failure::MapSite::ResourcePublication);
    let publication =
        PreparedOwnedPageResourcePublicationV1::prepare(pid, addr, allocation, page_owner)?;
    map_user_page_pool_mappings_with_exact_authority(
        pid,
        &[(addr, allocation.physical_start())],
        perm,
        prot,
        flags,
        address_authority,
        Some(publication),
        Some(failure),
        validate_authority,
    )
}

/// Batch producer borrowing the same exact authority used for its output and
/// unpublished-page rollback. It must be captured before capability custody.
pub(crate) fn map_user_page_pool_mappings_authorized<F>(
    pid: u32,
    mappings: &[(u64, u64)],
    perm: u32,
    prot: u32,
    flags: u32,
    address_authority: &ExactPageTableMutationAuthorityV1,
    validate_authority: F,
) -> Result<(), Errno>
where
    F: FnMut(u64) -> bool,
{
    map_user_page_pool_mappings_with_exact_authority(
        pid,
        mappings,
        perm,
        prot,
        flags,
        address_authority,
        None,
        None,
        validate_authority,
    )
}

fn map_user_page_pool_mappings_with_exact_authority<F>(
    pid: u32,
    mappings: &[(u64, u64)],
    perm: u32,
    prot: u32,
    flags: u32,
    address_authority: &ExactPageTableMutationAuthorityV1,
    publication: Option<PreparedOwnedPageResourcePublicationV1>,
    mut observation: Option<&mut abi::alloc_and_map_failure::Record>,
    mut validate_authority: F,
) -> Result<(), Errno>
where
    F: FnMut(u64) -> bool,
{
    use abi::alloc_and_map_failure::MapSite;
    fn site(observation: &mut Option<&mut abi::alloc_and_map_failure::Record>, value: MapSite) {
        if let Some(record) = observation.as_deref_mut() {
            record.map_site = Some(value);
        }
    }
    site(&mut observation, MapSite::Input);
    if mappings.is_empty()
        || address_authority.pid() != pid
        || !address_authority.revalidate()
        || publication.as_ref().is_some_and(|owner| !owner.matches_exact(pid, mappings))
        || mappings
            .iter()
            .enumerate()
            .any(|(index, (addr, physical))| {
                !crate::arch::aarch64::paging::is_user_leaf_uva(*addr)
                    || addr & (PAGE_SIZE - 1) != 0
                    || *physical == 0
                    || physical & (PAGE_SIZE - 1) != 0
                    || mappings[..index]
                        .iter()
                        .any(|(_, existing_physical)| existing_physical == physical)
                    || crate::arch::aarch64::paging::observe_user_page_allocation(*physical)
                        .is_none_or(|witness| {
                            witness.identity().class()
                                != crate::memory::allocator_provenance_core::AllocationClassV1::UserData
                        })
            })
    {
        return Err(EBUSY);
    }
    let root = address_authority.root();
    let context = address_authority.context();
    let mutation = address_authority.mutation();
    let mut table = PROC_MEM.lock();
    site(&mut observation, MapSite::ProcRecord);
    let Some(record) = table.ensure(pid) else {
        return Err(EPERM);
    };
    let fresh_page = match (mappings, publication.as_ref()) {
        ([(addr, _)], Some(owner)) => Some((
            Vma {
                start: *addr,
                len: PAGE_SIZE as usize,
                prot,
                flags,
                zero_fill_on_discard: false,
                initial_exec_stack: false,
                backing_ownership: MappingBackingOwnership::UserPagePoolOwned,
            },
            owner.future_receipt(),
        )),
        _ => None,
    };
    site(&mut observation, MapSite::PrepareRecord);
    let mut prepared_record = PreparedProcMemRecord::prepare(record, mappings.len(), fresh_page)?;
    site(&mut observation, MapSite::PrepareTransaction);
    let mut transaction =
        AddressSpaceMappingTransactionV1::prepare(address_authority, mappings.len())?;
    for (index, (addr, physical)) in mappings.iter().copied().enumerate() {
        site(&mut observation, MapSite::Range);
        if mappings[..index]
            .iter()
            .any(|(existing, _)| *existing == addr)
            || !mutation.permits_virtual_mutation(root, addr, PAGE_SIZE)
        {
            return Err(EBUSY);
        }
        site(&mut observation, MapSite::ReadDescriptor);
        let descriptor = unsafe {
            crate::arch::aarch64::paging::read_user_page_desc_4k_in_context(context, addr, mutation)
        }
        .map_err(|_| EBUSY)?;
        let next_record = prepared_record.view();
        site(&mut observation, MapSite::ExistingMapping);
        if descriptor.is_some() || next_record.page_backing(addr).is_some() {
            return Err(EINVAL);
        }
        site(&mut observation, MapSite::PhysicalAlias);
        if next_record.page_backings.contains_physical(physical) {
            return Err(EINVAL);
        }
        if let Some(next_record) = prepared_record.full_record_mut() {
            site(&mut observation, MapSite::RegisterRange);
            next_record.register_range_with_ownership(
                addr,
                PAGE_SIZE as usize,
                prot,
                flags,
                MappingBackingOwnership::UserPagePoolOwned,
            )?;
            site(&mut observation, MapSite::BackingReceipt);
            let previous = if let Some(owner) = publication.as_ref() {
                next_record.record_exact_page_backing(owner.future_receipt())?
            } else {
                next_record.record_page_backing(
                    addr,
                    physical,
                    MappingBackingOwnership::UserPagePoolOwned,
                )?
            };
            if previous.is_some() {
                return Err(EINVAL);
            }
        }
        site(&mut observation, MapSite::EncodeDescriptor);
        let replacement =
            crate::arch::aarch64::paging::userhi12_page_desc_4k(physical, perm, false)
                .map_err(|_| EINVAL)?;
        site(&mut observation, MapSite::StageLeaf);
        transaction.stage_leaf(addr, None, Some(replacement))?;
    }
    site(&mut observation, MapSite::Revalidation);
    if !validate_authority(root)
        || !address_authority.revalidate()
        || publication
            .as_ref()
            .is_some_and(|owner| !owner.matches_exact(pid, mappings))
    {
        return Err(EBUSY);
    }
    site(&mut observation, MapSite::Apply);
    transaction.apply()?;
    if !validate_authority(root) || !address_authority.revalidate() {
        page_table_mutation_invariant_fail_stop();
    }
    prepared_record.commit();
    if let Some(owner) = publication {
        owner.commit_infallible();
    }
    transaction.commit();
    Ok(())
}

/// Install one capability-owned frame using an explicit address-space context
/// and record the exact external backing receipt in the same transaction.
/// Existing mappings are accepted only when the exact external resource
/// receipt matches; allocator-owned or unreceipted mappings are rejected.
pub(crate) fn map_external_page_authorized(
    pid: u32,
    addr: u64,
    physical: u64,
    resource_id: ResId,
    perm: u32,
    is_mmio: bool,
    address_authority: &ExactPageTableMutationAuthorityV1,
    capability_authority: &crate::cap::table::ExactCapabilityMutationAuthorityV1,
) -> Result<(), Errno> {
    map_external_pages_authorized(
        pid,
        &[(addr, physical, resource_id, perm, is_mmio)],
        address_authority,
        capability_authority,
    )
}

pub(crate) fn map_external_pages_authorized(
    pid: u32,
    mappings: &[(u64, u64, ResId, u32, bool)],
    address_authority: &ExactPageTableMutationAuthorityV1,
    capability_authority: &crate::cap::table::ExactCapabilityMutationAuthorityV1,
) -> Result<(), Errno> {
    if mappings.is_empty() {
        return Err(EINVAL);
    }
    if address_authority.pid() != pid || !address_authority.revalidate() {
        return Err(EBUSY);
    }
    let context = address_authority.context();
    let mutation = address_authority.mutation();
    let mapping_pid = shared_owner_for_pid(pid);
    let mut dependencies = PreparedMappingResourceDependencyMutationV1::prepare();
    for (addr, physical, resource_id, _, _) in mappings.iter().copied() {
        let authority = capability_authority
            .authority_for_resource(resource_id)
            .ok_or(EPERM)?;
        let resource = BackingResourceWitness::from_authority(resource_id, authority);
        if !capability_authority.revalidate_resource(resource_id)
            || u64::from(resource_id.payload()) << 12 != physical
        {
            return Err(EINVAL);
        }
        dependencies.stage_map(mapping_pid, addr, resource)?;
    }
    let mut table = PROC_MEM.lock();
    let Some(record) = table.ensure(pid) else {
        return Err(EPERM);
    };
    let mut next_record = record.try_clone_for_mapping_transaction()?;
    next_record.reserve_page_backings(mappings.len())?;
    let mut transaction =
        AddressSpaceMappingTransactionV1::prepare(address_authority, mappings.len())?;
    for (index, (addr, physical, resource_id, perm, is_mmio)) in
        mappings.iter().copied().enumerate()
    {
        if !crate::arch::aarch64::paging::is_userhi12_uva(addr)
            || addr & (PAGE_SIZE - 1) != 0
            || physical == 0
            || physical & (PAGE_SIZE - 1) != 0
            || mappings[..index]
                .iter()
                .any(|(existing, _, _, _, _)| *existing == addr)
            || !address_authority.permits(pid, addr, PAGE_SIZE)
        {
            return Err(EINVAL);
        }
        let before = unsafe {
            crate::arch::aarch64::paging::read_user_page_desc_4k_in_context(context, addr, mutation)
        }
        .map_err(|_| EBUSY)?;
        let authority = capability_authority
            .authority_for_resource(resource_id)
            .ok_or(EPERM)?;
        let resource = BackingResourceWitness::from_authority(resource_id, authority);
        if !capability_authority.revalidate_resource(resource_id)
            || u64::from(resource_id.payload()) << 12 != physical
        {
            return Err(EINVAL);
        }
        match (before, next_record.page_backing(addr)) {
            (None, None) => {}
            (Some(descriptor), Some(receipt))
                if descriptor & 0x0000_FFFF_FFFF_F000 == physical
                    && receipt.physical == physical
                    && receipt.backing_ownership == MappingBackingOwnership::ExternalBorrowed
                    && receipt.resource == Some(resource) => {}
            _ => return Err(EBUSY),
        }
        let mut ceiling = capability_authority
            .mapping_permissions_for_resource(resource_id)
            .ok_or(EPERM)?;
        let perm = if crate::iommu::dma::is_registered_dma_pfn(resource_id.payload()) {
            ceiling &= !PERM_X;
            perm & !PERM_X
        } else {
            perm
        };
        if perm & 7 & !ceiling != 0 {
            return Err(EPERM);
        }
        next_record
            .replace_external_page_backing_with_ceiling(addr, physical, resource, ceiling)?;
        let replacement =
            crate::arch::aarch64::paging::userhi12_page_desc_4k(physical, perm, is_mmio)
                .map_err(|_| EINVAL)?;
        transaction.stage_leaf(addr, before, Some(replacement))?;
    }
    if !address_authority.revalidate() || !capability_authority.revalidate_all() {
        return Err(EPERM);
    }
    transaction.apply()?;
    if !address_authority.revalidate() || !capability_authority.revalidate_all() {
        page_table_mutation_invariant_fail_stop();
    }
    *record = next_record;
    transaction.commit();
    dependencies.commit_after_tlbi_infallible();
    Ok(())
}

/// Foreign endpoint mapping. All physical pages derive from a retained actual
/// assignment; generic PFN authority and Frame provenance are unchanged.
pub(crate) fn project_endpoint_mmio_authorized_v1(
    virtual_start: u64,
    permissions: u32,
    range: crate::arch::aarch64::pci::EndpointBarRangeV1,
    address: &ExactPageTableMutationAuthorityV1,
    caps: &crate::cap::table::ExactCapabilityMutationAuthorityV1,
) -> Result<alloc::sync::Arc<EndpointMmioProjectionV1>, Errno> {
    let (parent_resource, parent_authority) = range.parent();
    let (physical_start, byte_len) = range.range();
    if parent_authority.meta.owner == address.pid()
        || shared_owner_for_pid(address.pid()) != address.pid()
        || has_shared_aliases(address.pid())
        || caps.authority_for_resource(ResId::new(parent_resource)) != Some(parent_authority)
        || !caps.revalidate_all()
        || !address.permits(address.pid(), virtual_start, byte_len)
    {
        return Err(EPERM);
    }
    let generation = NEXT_ENDPOINT_MMIO_GENERATION
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |g| g.checked_add(1))
        .map_err(|_| EBUSY)?;
    let identity = EndpointMmioIdentityV1 {
        generation,
        endpoint_resource: parent_resource,
        endpoint_incarnation: parent_authority.incarnation,
        target: address.endpoint_mmio_target(),
        virtual_start,
        physical_start,
        byte_len,
        permissions,
    };
    let ledger = EndpointMmioLeafLedgerV1::prepare(identity).ok_or(EINVAL)?;
    let page_count = (byte_len / PAGE_SIZE) as usize;
    let parent_pin = crate::RES_TABLE
        .pin_dependency_authority(ResId::new(parent_resource), parent_authority)
        .map_err(|_| EBUSY)?;
    let projection = alloc::sync::Arc::new(EndpointMmioProjectionV1 {
        identity,
        ledger,
        parent_authority,
        parent_pin: Some(parent_pin),
        range: Some(range),
    });
    let mut registry = ENDPOINT_MMIO_DEPENDENCIES.lock();
    if registry.inheritance.contains(&address.pid()) {
        return Err(EPERM);
    }
    // Multiplex only disjoint, complete siblings in this exact address
    // lifetime. Unknown/partial/stale aliases stay fail-closed. Inheritance
    // exclusion above and ordinary VMA/PTE collision checks below remain.
    if !registry.leaves.iter().all(|d| {
        (d.witness.identity.target.pid != address.pid()
            && d.projection.identity.target.pid != address.pid())
            || (d.witness.identity == d.projection.identity
                && crate::memory::endpoint_mmio_core::disjoint_complete_sibling_admits(
                    d.witness.identity,
                    identity,
                    d.projection
                        .complete_live_for_target(address.endpoint_mmio_target(), &registry.leaves),
                ))
    }) {
        return Err(EBUSY);
    }
    registry
        .leaves
        .try_reserve_exact(page_count)
        .map_err(|_| ENOMEM)?;
    let mut additions = Vec::new();
    additions
        .try_reserve_exact(page_count)
        .map_err(|_| ENOMEM)?;
    let mut table = PROC_MEM.lock();
    let record = table.ensure(address.pid()).ok_or(EPERM)?;
    if record
        .areas
        .iter()
        .any(|a| a.start < virtual_start + byte_len && a.end() > virtual_start)
    {
        return Err(EBUSY);
    }
    let mut next = record.try_clone_for_mapping_transaction()?;
    next.reserve_page_backings(page_count)?;
    next.register_range_with_ownership(
        virtual_start,
        byte_len as usize,
        PROT_READ | if permissions & 2 != 0 { PROT_WRITE } else { 0 },
        0,
        MappingBackingOwnership::ExternalBorrowed,
    )?;
    let mut transaction = AddressSpaceMappingTransactionV1::prepare(address, page_count)?;
    for ordinal in 0..page_count {
        let witness = identity.leaf(ordinal).ok_or(EINVAL)?;
        let va = witness.virtual_page();
        let physical = witness.physical_page();
        if !crate::arch::aarch64::paging::is_userhi12_uva(va)
            || record.page_backing(va).is_some()
            || unsafe {
                crate::arch::aarch64::paging::read_user_page_desc_4k_in_context(
                    address.context(),
                    va,
                    address.mutation(),
                )
            }
            .map_err(|_| EBUSY)?
            .is_some()
        {
            return Err(EBUSY);
        }
        let descriptor =
            crate::arch::aarch64::paging::userhi12_page_desc_4k(physical, permissions, true)
                .map_err(|_| EINVAL)?;
        next.record_exact_page_backing(PageBackingReceipt {
            va,
            physical,
            backing_ownership: MappingBackingOwnership::ExternalBorrowed,
            resource: None,
            allocator_identity: None,
            provenance: PageBackingProvenanceV1::EndpointBar(witness),
            permission_ceiling: permissions & 7,
        })?;
        additions.push(EndpointMmioLeafDependencyV1 {
            witness,
            projection: alloc::sync::Arc::clone(&projection),
        });
        transaction.stage_leaf(va, None, Some(descriptor))?;
    }
    projection.ledger.arm().map_err(|_| EBUSY)?;
    if let Err(error) = transaction.apply() {
        // apply returns only after known rollback; Drop completes its upper
        // table/TLBI suffix before the armed range may become releasable.
        drop(transaction);
        projection
            .ledger
            .abort_after_known_rollback()
            .unwrap_or_else(|_| page_table_mutation_invariant_fail_stop());
        return Err(error);
    }
    if !address.revalidate() || !caps.revalidate_all() {
        page_table_mutation_invariant_fail_stop();
    }
    *record = next;
    transaction.commit();
    registry.leaves.extend(additions);
    Ok(projection)
}

pub(crate) fn unproject_endpoint_mmio_authorized_v1(
    projection: &alloc::sync::Arc<EndpointMmioProjectionV1>,
    address: &ExactPageTableMutationAuthorityV1,
    caps: &crate::cap::table::ExactCapabilityMutationAuthorityV1,
    observation: &mut abi::endpoint_mmio_failure::Record,
) -> Result<(), Errno> {
    unproject_endpoint_mmio_borrowed_v1(
        projection,
        ExactPageTableMutationBorrowV1::Single(address),
        caps,
        Some(observation),
    )
    .map(drop)
}

/// Move-only CPU terminal tied to the same real projection owner. This is
/// never a hardware DMA terminal and cannot retire a physical Frame fence.
pub(crate) struct KnownEndpointMmioCpuCutoverV1 {
    projection: alloc::sync::Arc<EndpointMmioProjectionV1>,
    completion: KnownAddressSpaceDescriptorCommitV1,
}
impl KnownEndpointMmioCpuCutoverV1 {
    pub(crate) fn matches_projection(
        &self,
        projection: &alloc::sync::Arc<EndpointMmioProjectionV1>,
    ) -> bool {
        alloc::sync::Arc::ptr_eq(&self.projection, projection)
            && self.projection.known_terminal()
            && self.completion.root == projection.identity.target.root
            && self.completion.root_generation != 0
            && self.completion.final_shootdown_sequence != 0
    }
}

pub(crate) fn unproject_endpoint_mmio_in_pair_v1(
    projection: &alloc::sync::Arc<EndpointMmioProjectionV1>,
    pair: &ExactFrameFencePairAuthorityV1,
    caps: &crate::cap::table::ExactCapabilityMutationAuthorityV1,
) -> Result<KnownEndpointMmioCpuCutoverV1, Errno> {
    let member = pair.borrow_endpoint_mmio_member(projection.identity.target)?;
    unproject_endpoint_mmio_borrowed_v1(
        projection,
        ExactPageTableMutationBorrowV1::Pair(member),
        caps,
        None,
    )
}

fn unproject_endpoint_mmio_borrowed_v1(
    projection: &alloc::sync::Arc<EndpointMmioProjectionV1>,
    address: ExactPageTableMutationBorrowV1<'_>,
    caps: &crate::cap::table::ExactCapabilityMutationAuthorityV1,
    mut observation: Option<&mut abi::endpoint_mmio_failure::Record>,
) -> Result<KnownEndpointMmioCpuCutoverV1, Errno> {
    use abi::endpoint_mmio_failure::{MemorySite, Site};
    fn mark(
        observation: &mut Option<&mut abi::endpoint_mmio_failure::Record>,
        site: MemorySite,
        page: Option<u64>,
    ) {
        if let Some(record) = observation.as_deref_mut() {
            record.site = Site::Memory;
            record.memory_site = Some(site);
            record.page_ordinal = page;
            record.apply_attempted = site == MemorySite::Apply;
        }
    }
    let result = (|| {
        mark(&mut observation, MemorySite::Authorization, None);
        let identity = projection.identity;
        if identity.target != address.target()
            || caps.authority_for_resource(ResId::new(identity.endpoint_resource))
                != Some(projection.parent_authority)
            || !caps.revalidate_all()
            || !address.permits(address.pid(), identity.virtual_start, identity.byte_len)
        {
            return Err(EPERM);
        }
        let mut registry = ENDPOINT_MMIO_DEPENDENCIES.lock();
        let mut table = PROC_MEM.lock();
        mark(&mut observation, MemorySite::ProcRecord, None);
        let record = table.ensure(address.pid()).ok_or(EPERM)?;
        mark(&mut observation, MemorySite::RemoveRange, None);
        let prepared = PreparedProcMemUnmapV1::prepare(
            record,
            identity.virtual_start,
            identity.byte_len as usize,
        )?;
        // This projection owns exactly these 4K leaves, never low allocator
        // blocks. Keep the live record borrowed until descriptor application;
        // preparation retains all receipts and allocates no second inventory.
        if !prepared.low_blocks().is_empty()
            || prepared.ranges() != [(identity.virtual_start, identity.byte_len as usize)]
        {
            return Err(EBUSY);
        }
        let count = (identity.byte_len / PAGE_SIZE) as usize;
        mark(&mut observation, MemorySite::PrepareTransaction, None);
        let mut transaction = AddressSpaceMappingTransactionV1::prepare_borrowed(address, count)?;
        for ordinal in 0..count {
            mark(
                &mut observation,
                MemorySite::LeafGeometry,
                Some(ordinal as u64),
            );
            let witness = identity.leaf(ordinal).ok_or(EINVAL)?;
            let va = witness.virtual_page();
            mark(&mut observation, MemorySite::Receipt, Some(ordinal as u64));
            let receipt = prepared.view().page_backing(va).ok_or(EBUSY)?;
            if !endpoint_receipt_matches_in_registry(receipt, &registry.leaves)
                || receipt.provenance != PageBackingProvenanceV1::EndpointBar(witness)
            {
                return Err(EBUSY);
            }
            mark(
                &mut observation,
                MemorySite::EncodeDescriptor,
                Some(ordinal as u64),
            );
            let expected = crate::arch::aarch64::paging::userhi12_page_desc_4k(
                witness.physical_page(),
                identity.permissions,
                true,
            )
            .map_err(|_| EINVAL)?;
            mark(
                &mut observation,
                MemorySite::ReadDescriptor,
                Some(ordinal as u64),
            );
            let actual = unsafe {
                crate::arch::aarch64::paging::read_user_page_desc_4k_in_context(
                    address.context(),
                    va,
                    address.mutation(),
                )
            }
            .map_err(|_| EBUSY)?;
            mark(
                &mut observation,
                MemorySite::DescriptorMismatch,
                Some(ordinal as u64),
            );
            if actual != Some(expected) {
                return Err(EBUSY);
            }
            mark(
                &mut observation,
                MemorySite::StageLeaf,
                Some(ordinal as u64),
            );
            transaction.stage_leaf(va, actual, None)?;
        }
        // Every exact foreign receipt was checked above. Only a successful
        // descriptor application may publish the canonical in-place metadata
        // removal; Err retains the complete ordered logical record.
        mark(&mut observation, MemorySite::Apply, None);
        let (transaction, low_blocks) = prepared.commit_with(|| {
            transaction.apply()?;
            if !address.revalidate() || !caps.revalidate_all() {
                page_table_mutation_invariant_fail_stop();
            }
            Ok(transaction)
        })?;
        if !low_blocks.is_empty() {
            page_table_mutation_invariant_fail_stop();
        }
        let completion = transaction.commit();
        // Only this completed exact descriptor/TLBI suffix may consume the leaves.
        let mut index = registry.leaves.len();
        while index != 0 {
            index -= 1;
            if registry.leaves[index].witness.identity == identity {
                let entry = registry.leaves.swap_remove(index);
                entry
                    .projection
                    .ledger
                    .consume_known_leaf_removal(entry.witness)
                    .unwrap_or_else(|_| page_table_mutation_invariant_fail_stop());
            }
        }
        if !projection.known_terminal() {
            page_table_mutation_invariant_fail_stop();
        }
        let terminal = KnownEndpointMmioCpuCutoverV1 {
            projection: alloc::sync::Arc::clone(projection),
            completion,
        };
        if !terminal.matches_projection(projection) {
            page_table_mutation_invariant_fail_stop();
        }
        Ok(terminal)
    })();
    if let (Err(errno), Some(record)) = (&result, observation) {
        record.source_errno = Some(errno.unsigned_abs() as i64);
    }
    result
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Install aliases in a fresh range while the destination's exact execution
/// generation is held. A different mapping of the same physical frame is legal.
pub(crate) fn map_shared_alias<Owner>(
    origin: crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1,
    address: u64,
    prot: u32,
    ceiling: u32,
    frames: &[crate::memory::allocator_provenance_core::AllocationIdentityV1],
    reserve_owner: impl FnOnce() -> Result<Owner, Errno>,
    published: impl FnOnce(Owner, u64),
) -> Result<u64, Errno> {
    if frames.is_empty() || prot & !ceiling != 0 || ceiling & !(PROT_READ | PROT_WRITE) != 0 {
        return Err(EINVAL);
    }
    let len = frames.len().checked_mul(PAGE_SIZE as usize).ok_or(ENOMEM)?;
    let pid = origin.pid;
    let authority = ExactPageTableMutationAuthorityV1::capture_quiescent_deferred(pid)?;
    if authority.root() != origin.root
        || crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(pid)
            != Some(origin)
    {
        return Err(abi::errno::ESTALE);
    }
    let owner = reserve_owner()?;
    let mut table = PROC_MEM.lock();
    let record = table.ensure(pid).ok_or(EPERM)?;
    let flags = MAP_SHARED;
    let range = record.allocate_range(
        (address >= MMAP_BASE).then_some(address),
        len,
        flags,
        MmapPlacement::Prefer,
    )?;
    if !authority.permits(pid, range.start, range.len as u64) || range.len != len {
        return Err(EBUSY);
    }
    let mut entries = Vec::new();
    entries
        .try_reserve_exact(frames.len())
        .map_err(|_| ENOMEM)?;
    record.reserve_page_backings(frames.len())?;
    let mut transaction = AddressSpaceMappingTransactionV1::prepare(&authority, frames.len())?;
    for (index, &frame) in frames.iter().enumerate() {
        let va = range.start + index as u64 * PAGE_SIZE;
        if record.page_backing(va).is_some() {
            return Err(EBUSY);
        }
        let mut entry = ProcMemRecord::capture_shared_allocator_page_backing(va, frame)?;
        entry.permission_ceiling = ceiling;
        let desc = crate::arch::aarch64::paging::userhi12_page_desc_4k(
            frame.physical_start(),
            perms_from_prot(prot),
            false,
        )
        .map_err(|_| EINVAL)?;
        transaction.stage_leaf(va, None, Some(desc))?;
        entries.push(entry);
    }
    let area = Vma {
        start: range.start,
        len,
        prot,
        flags,
        zero_fill_on_discard: false,
        initial_exec_stack: false,
        backing_ownership: MappingBackingOwnership::ExternalBorrowed,
    };
    record.commit_area_after(area, range.auto, |_| Ok(()), || transaction.apply())?;
    for entry in entries {
        record.page_backings.push(entry);
    }
    transaction.commit();
    drop(table);
    published(owner, range.start);
    Ok(range.start)
}

/// Atomically map shared pages that remain owned by one exact allocator
/// incarnation. Raw physical addresses are intentionally not accepted.
pub fn replace_with_shared_user_page_pool_pages_exact(
    pid: u32,
    addr: u64,
    page_identities: &[crate::memory::allocator_provenance_core::AllocationIdentityV1],
    prot: u32,
    ceiling: u32,
) -> Result<(), Errno> {
    use abi::shared_page_mapping_failure::{Record, Site};
    let perm = perms_from_prot(prot);
    let mut failure = Record {
        pid,
        address: addr,
        byte_len: (page_identities.len() as u64)
            .checked_mul(PAGE_SIZE)
            .unwrap_or(0),
        page_count: page_identities.len() as u64,
        permissions: perm,
        site: Site::Input,
        errno: 0,
        authority_site: None,
        page_ordinal: None,
        identity: None,
    };
    // Failure metadata follows the exact original branch. All transaction,
    // allocator and address custody has unwound before atomic publication.
    let result = (|| -> Result<(), Errno> {
        if ceiling & !(PROT_READ | PROT_WRITE | PROT_EXEC) != 0 {
            return Err(EINVAL);
        }
        if prot & !ceiling != 0 {
            return Err(abi::errno::EACCES);
        }
        let ordered = page_identities
            .windows(2)
            .all(|pair| pair[0].physical_start() < pair[1].physical_start());
        if page_identities.is_empty()
            || addr & (PAGE_SIZE - 1) != 0
            || page_identities.iter().enumerate().any(|(index, identity)| {
                let physical = identity.physical_start();
                physical == 0
                    || physical & (PAGE_SIZE - 1) != 0
                    || identity.class()
                        != crate::memory::allocator_provenance_core::AllocationClassV1::UserData
                    || crate::arch::aarch64::paging::observe_user_page_allocation(physical)
                        .is_none_or(|witness| witness.identity() != *identity)
                    || backing_resource_witness(physical).is_some()
                    || (!ordered
                        && page_identities[..index]
                            .iter()
                            .any(|existing| existing.physical_start() == physical))
            })
        {
            return Err(EINVAL);
        }
        failure.site = Site::ByteLength;
        let byte_len = (page_identities.len() as u64)
            .checked_mul(PAGE_SIZE)
            .ok_or(EINVAL)?;
        failure.byte_len = byte_len;
        failure.site = Site::Authority;
        let address_authority =
            ExactPageTableMutationAuthorityV1::capture_quiescent_deferred_with_failure(pid)
                .map_err(|(errno, site)| {
                    failure.authority_site = Some(site);
                    errno
                })?;
        if !address_authority.permits(pid, addr, byte_len) {
            failure.authority_site = Some(abi::shared_page_mapping_failure::AuthoritySite::Range);
            return Err(EBUSY);
        }
        failure.identity = Some(abi::shared_page_mapping_failure::Identity {
            root: address_authority.root(),
            root_generation: address_authority.context().root_allocation_generation(),
            incarnation: address_authority.address_space_incarnation,
            address_revision: address_authority.address_revision,
        });
        failure.site = Site::ProcRecord;
        let context = address_authority.context();
        let mutation = address_authority.mutation();
        let mut table = PROC_MEM.lock();
        let Some(record) = table.ensure(pid) else {
            return Err(EPERM);
        };
        reject_endpoint_mmio_overlap(record, addr, byte_len)?;
        failure.site = Site::ReserveJournal;
        let mut prepared = PreparedProcMemSharedBackingsV1::prepare_with_reservation(
            record,
            addr,
            page_identities.len(),
            ceiling,
            |buffer, _bytes| {
                failure.site = if buffer == 0 {
                    Site::ReserveJournal
                } else {
                    Site::ReserveBackings
                };
                Ok(())
            },
        )?;
        failure.site = Site::PrepareTransaction;
        let mut transaction =
            AddressSpaceMappingTransactionV1::prepare(&address_authority, page_identities.len())?;

        for (index, identity) in page_identities.iter().copied().enumerate() {
            let physical = identity.physical_start();
            let va = addr
                .checked_add((index as u64).saturating_mul(PAGE_SIZE))
                .ok_or(EINVAL)?;
            failure.site = Site::ReadDescriptor;
            failure.page_ordinal = Some(index as u64);
            let descriptor = unsafe {
                crate::arch::aarch64::paging::read_user_page_desc_4k_in_context(
                    context, va, mutation,
                )
            }
            .map_err(|_| EBUSY)?;
            let receipt = prepared.view().page_backing(va);
            failure.site = Site::DisplacedReceipt;
            match (descriptor, receipt) {
                (Some(desc), Some(receipt))
                    if receipt.physical == desc & 0x0000_FFFF_FFFF_F000
                        && page_backing_receipt_provenance_matches(receipt)
                        && !(receipt.backing_ownership
                            == MappingBackingOwnership::UserPagePoolOwned
                            && receipt.resource.is_some())
                        && mutation.permits_physical_reclaim(receipt.physical, PAGE_SIZE) => {}
                (None, None) => {}
                _ => return Err(EBUSY),
            }
            failure.site = Site::SharedReceipt;
            let next = ProcMemRecord::capture_shared_allocator_page_backing(va, identity)?;
            prepared.stage(next)?;
            failure.site = Site::EncodeDescriptor;
            let replacement =
                crate::arch::aarch64::paging::userhi12_page_desc_4k(physical, perm, false)
                    .map_err(|_| EINVAL)?;
            failure.site = Site::StageLeaf;
            transaction.stage_leaf(va, descriptor, Some(replacement))?;
        }
        failure.site = Site::Apply;
        failure.page_ordinal = None;
        // A mapping into empty slots is one run of fresh NX leaves: every
        // descriptor is stored before the single broadcast. Any other shape
        // (a displaced page, an executable leaf, a run outside the admitted
        // size) keeps the per-leaf journal.
        let ((transaction, completion), changes) = prepared.commit_with(|| {
            let completion = transaction.apply_fresh_pages(prot)?;
            Ok((transaction, completion))
        })?;

        // The replacement is now authoritative. Reclaim only allocator-owned
        // displaced pages; external frames remain owned by their source object.
        transaction.finish_fresh_pages(completion);
        for change in changes {
            let Some(receipt) = change.displaced else {
                continue;
            };
            if receipt.backing_ownership != MappingBackingOwnership::UserPagePoolOwned {
                continue;
            }
            if !free_proc_page_receipt_guarded(receipt, mutation) {
                page_table_mutation_invariant_fail_stop();
            }
        }
        Ok(())
    })();
    if let Err(errno) = result {
        failure.errno = errno as i64;
        crate::memory::mapping_lease::observe_shared_page_mapping_failure(failure);
    }
    result
}

#[cfg(kagiroi_linux_personality_active)]
/// Hold the address-space writer while `retire` takes shared aliases out:
/// their owners' list is changed and their pages are unmapped (the function
/// it is given) in one turn of that writer, as `map_shared_alias` adds them.
/// What `retire` returns is dropped by the caller, after the writer.
pub(crate) fn retire_shared_aliases<R>(
    pid: u32,
    retire: impl FnOnce(&dyn Fn(&[(u64, usize, bool)]) -> Result<(), Errno>) -> R,
) -> Result<R, Errno> {
    let authority = ExactPageTableMutationAuthorityV1::capture_quiescent_deferred(pid)?;
    Ok(retire(&|ranges| {
        unmap_external_ranges_in(&authority, pid, ranges.iter().copied())
    }))
}

#[cfg(kagiroi_linux_personality_active)]
/// Each alias supplies its reservation mode. Gaps are admissible only in a
/// deferred alias, including when a single unmap spans mixed alias types.
fn unmap_external_ranges_in(
    address_authority: &ExactPageTableMutationAuthorityV1,
    pid: u32,
    ranges: impl ExactSizeIterator<Item = (u64, usize, bool)> + Clone,
) -> Result<(), Errno> {
    if ranges.len() == 0 {
        return Err(EINVAL);
    }
    let mut mutation_ranges = Vec::new();
    mutation_ranges
        .try_reserve_exact(ranges.len())
        .map_err(|_| ENOMEM)?;
    for (addr, len, _) in ranges.clone() {
        let aligned = len
            .checked_next_multiple_of(PAGE_SIZE as usize)
            .ok_or(EINVAL)?;
        if aligned == 0 || addr & (PAGE_SIZE - 1) != 0 {
            return Err(EBUSY);
        }
        mutation_ranges.push((addr, aligned as u64));
    }
    mutation_ranges.sort_unstable_by_key(|&(start, _)| start);
    if !mutation_ranges
        .iter()
        .all(|&(start, len)| address_authority.permits(pid, start, len))
    {
        return Err(EBUSY);
    }
    let context = address_authority.context();
    let mutation = address_authority.mutation();
    let mapping_pid = shared_owner_for_pid(pid);
    let mut dependencies = PreparedMappingResourceDependencyMutationV1::prepare();
    let mut table = PROC_MEM.lock();
    let Some(record) = table.ensure(pid) else {
        return Err(EPERM);
    };
    for (start, len) in &mutation_ranges {
        reject_endpoint_mmio_overlap(record, *start, *len)?;
    }
    record.prepare_external_unmap(&mutation_ranges)?;
    let mut resident = Vec::new();
    for (addr, len, sparse) in ranges {
        let aligned = len.next_multiple_of(PAGE_SIZE as usize);
        if sparse
            && !record.range_has_areas(addr, aligned, |area| {
                area.backing_ownership == MappingBackingOwnership::ExternalBorrowed
            })
        {
            return Err(EBUSY);
        }
        let before = resident.len();
        for va in unmap_pages_to_check(context, mutation, &record.page_backings, addr, aligned)? {
            let va = va?;
            let descriptor = unsafe {
                crate::arch::aarch64::paging::read_user_page_desc_4k_in_context(
                    context, va, mutation,
                )
            }
            .map_err(|_| EBUSY)?;
            let (descriptor, receipt) = match (descriptor, record.page_backing(va)) {
                (Some(descriptor), Some(receipt)) => (descriptor, receipt),
                (None, None) if sparse => continue,
                _ => return Err(EINVAL),
            };
            if receipt.backing_ownership != MappingBackingOwnership::ExternalBorrowed
                || receipt.physical != descriptor & 0x0000_FFFF_FFFF_F000
                || !page_backing_receipt_provenance_matches(receipt)
            {
                return Err(EBUSY);
            }
            if let Some(resource) = receipt.resource {
                dependencies.stage_unmap(mapping_pid, va, resource)?;
            }
            resident.try_reserve(1).map_err(|_| ENOMEM)?;
            resident.push((va, descriptor));
        }
        if !sparse && resident.len() - before != aligned / PAGE_SIZE as usize {
            return Err(EINVAL);
        }
    }
    if resident.is_empty() {
        for &(start, len) in &mutation_ranges {
            record.commit_unmap_metadata_range(start, start + len);
        }
        return Ok(());
    }
    let mut transaction =
        AddressSpaceMappingTransactionV1::prepare(address_authority, resident.len())?;
    for (va, descriptor) in resident {
        transaction.stage_leaf(va, Some(descriptor), None)?;
    }
    // One contiguous run of NX leaves retires as a run: every descriptor is
    // invalid before the single broadcast. Other shapes, including resident
    // pages separated by untouched ones, keep the per-leaf journal.
    let retire = crate::arch::aarch64::paging::DataLeafRunChange::Retire;
    let completion = if mutation_ranges.len() == 1 {
        transaction.apply_owned_data_run(retire)?
    } else {
        None
    };
    if completion.is_none() {
        transaction.apply()?;
    }
    for &(start, len) in &mutation_ranges {
        record.commit_unmap_metadata_range(start, start + len);
    }
    match completion {
        Some(completion) => transaction.finish_owned_data_run(retire, completion),
        None => {
            transaction.commit();
        }
    }
    dependencies.commit_after_tlbi_infallible();
    Ok(())
}

fn prepare_low_user_mapping_record(
    record: &ProcMemRecord,
    addr: u64,
    len: usize,
    prot: u32,
    flags: u32,
    block_start: u64,
    block_phys: u64,
    executable: bool,
    allow_new_block: bool,
) -> Result<ProcMemRecord, Errno> {
    fn clone_with_extra<T: Clone>(source: &[T], extra: usize) -> Result<Vec<T>, Errno> {
        let capacity = source.len().checked_add(extra).ok_or(ENOMEM)?;
        let mut cloned = Vec::new();
        cloned.try_reserve_exact(capacity).map_err(|_| ENOMEM)?;
        cloned.extend_from_slice(source);
        Ok(cloned)
    }

    let mut next = ProcMemRecord {
        mmap_cursor: record.mmap_cursor,
        areas: clone_with_extra(&record.areas, 1)?,
        file_maps: clone_with_extra(&record.file_maps, 0)?,
        low_blocks: clone_with_extra(&record.low_blocks, usize::from(allow_new_block))?,
        page_backings: record.page_backings.try_clone()?,
        lazy_shared: record.lazy_shared.clone(),
    };
    if !allow_new_block && !next.low_block_matches(block_start, block_phys) {
        return Err(EINVAL);
    }
    next.register_low_block(
        block_start,
        block_phys,
        LowBlockAccessV1::General(executable),
        allow_new_block,
    )?;
    let end = addr.checked_add(len as u64).ok_or(EINVAL)?;
    let exact_existing = next.areas.iter().any(|area| {
        area.start <= addr
            && area.end() >= end
            && area.prot == prot
            && area.flags == flags
            && area.backing_ownership == MappingBackingOwnership::UserBlockPoolOwned
    });
    if !exact_existing {
        if next
            .areas
            .iter()
            .any(|area| area.start < end && area.end() > addr)
        {
            return Err(EINVAL);
        }
        next.areas.push(Vma {
            start: addr,
            len,
            prot,
            flags,
            zero_fill_on_discard: false,
            initial_exec_stack: false,
            backing_ownership: MappingBackingOwnership::UserBlockPoolOwned,
        });
        next.areas.sort_unstable_by_key(|area| area.start);
        let mut write = 0usize;
        for read in 0..next.areas.len() {
            let area = next.areas[read];
            if write != 0 && next.areas[write - 1].can_merge_with(&area) {
                next.areas[write - 1].len = next.areas[write - 1].len.saturating_add(area.len);
            } else {
                next.areas[write] = area;
                write = write.saturating_add(1);
            }
        }
        next.areas.truncate(write);
    }
    Ok(next)
}

fn low_user_mapping_bounds(addr: u64, len: usize) -> Option<(u64, usize)> {
    if len == 0 || addr >= LOW_USER_LIMIT || (addr & (PAGE_SIZE - 1)) != 0 {
        return None;
    }
    let aligned_len = len.checked_add(PAGE_SIZE as usize - 1)? & !(PAGE_SIZE as usize - 1);
    let block_start = addr & !(LOW_USER_BLOCK_SIZE - 1);
    let end = addr.checked_add(aligned_len as u64)?;
    (aligned_len != 0
        && end <= LOW_USER_LIMIT
        && end <= block_start.checked_add(LOW_USER_BLOCK_SIZE)?)
    .then_some((block_start, aligned_len))
}

/// Allocate or extend one low-user mapping against an explicit target root.
///
/// Descriptor mutation and ProcMem ownership publication are one transaction:
/// all fallible metadata work finishes before a descriptor is installed, and
/// a newly allocated block is returned to its pool unless the exact descriptor
/// and `UserBlockPoolOwned` receipt are both committed.
pub fn allocate_low_user_mapping(
    pid: u32,
    addr: u64,
    len: usize,
    prot: u32,
    flags: u32,
    executable: bool,
) -> Result<(), Errno> {
    allocate_low_user_mapping_with_authority(pid, addr, len, prot, flags, executable, None, |_| {
        true
    })
}

fn allocate_low_user_mapping_with_authority<F>(
    pid: u32,
    addr: u64,
    len: usize,
    prot: u32,
    flags: u32,
    executable: bool,
    expected_root: Option<u64>,
    mut validate_authority: F,
) -> Result<(), Errno>
where
    F: FnMut(u64) -> bool,
{
    let (block_start, aligned_len) = low_user_mapping_bounds(addr, len).ok_or(EINVAL)?;
    let address_authority = ExactPageTableMutationAuthorityV1::capture_quiescent(
        pid,
        &[(block_start, LOW_USER_BLOCK_SIZE)],
    )?;
    let root = address_authority.root();
    let context = address_authority.context();
    let mutation = address_authority.mutation();
    if expected_root.is_some_and(|expected| expected != root) {
        return Err(EBUSY);
    }
    let descriptor = unsafe {
        crate::arch::aarch64::paging::read_low_user_block_desc_in_context(
            context,
            block_start,
            mutation,
        )
    }
    .map_err(|_| EBUSY)?;
    let mut table = PROC_MEM.lock();
    let Some(record) = table.ensure(pid) else {
        return Err(EPERM);
    };

    if descriptor != 0 {
        let block_phys = crate::arch::aarch64::paging::low_user_block_phys_from_desc(descriptor)
            .ok_or(EINVAL)?;
        let prior = record
            .low_blocks
            .iter()
            .find(|block| block.start == block_start && block.phys == block_phys)
            .copied()
            .ok_or(EINVAL)?;
        let next = prepare_low_user_mapping_record(
            record,
            addr,
            aligned_len,
            prot,
            flags,
            block_start,
            block_phys,
            executable,
            false,
        )?;
        if !validate_authority(root) {
            return Err(EBUSY);
        }
        let replacement = crate::arch::aarch64::paging::low_user_block_desc_2m(
            block_phys,
            executable || prior.access.executable(),
        )
        .map_err(|_| EINVAL)?;
        let mut transaction = AddressSpaceMappingTransactionV1::prepare(&address_authority, 1)?;
        transaction.stage_block(block_start, descriptor, replacement)?;
        transaction.apply()?;
        if !validate_authority(root) || !address_authority.revalidate() {
            page_table_mutation_invariant_fail_stop();
        }
        *record = next;
        transaction.commit();
        return Ok(());
    }

    let block_phys = crate::arch::aarch64::paging::alloc_user_block_2m().ok_or(ENOMEM)?;
    let identity = low_block_allocator_identity(block_phys)
        .unwrap_or_else(|_| page_table_mutation_invariant_fail_stop());
    let pending = PendingUserBlockAllocationV1::new(identity, mutation);
    let next = prepare_low_user_mapping_record(
        record,
        addr,
        aligned_len,
        prot,
        flags,
        block_start,
        block_phys,
        executable,
        true,
    )?;
    if !validate_authority(root) {
        return Err(EBUSY);
    }
    let replacement = crate::arch::aarch64::paging::low_user_block_desc_2m(block_phys, executable)
        .map_err(|_| EINVAL)?;
    let mut transaction = AddressSpaceMappingTransactionV1::prepare(&address_authority, 1)?;
    transaction.stage_block(block_start, 0, replacement)?;
    transaction.apply()?;
    if !validate_authority(root) || !address_authority.revalidate() {
        page_table_mutation_invariant_fail_stop();
    }
    *record = next;
    transaction.commit();
    pending.commit();
    Ok(())
}

/// Settles whole low blocks on one permission for good: read, read and
/// execute, or read and write.
///
/// A process that loads code into its own address space writes it to a block
/// without execute permission and has it settled here, so the code never lies
/// in memory that is writable and executable at once. The instruction caches
/// are brought up to date before the first execution.
pub fn settle_low_blocks(pid: u32, addr: u64, len: usize, prot: u32) -> Result<(), Errno> {
    let access = LowBlockAccessV1::settled(prot).ok_or(EINVAL)?;
    if len == 0
        || (addr | len as u64) & (LOW_USER_BLOCK_SIZE - 1) != 0
        || addr
            .checked_add(len as u64)
            .is_none_or(|end| end > LOW_USER_LIMIT)
    {
        return Err(EINVAL);
    }
    let address_authority =
        ExactPageTableMutationAuthorityV1::capture_quiescent(pid, &[(addr, len as u64)])?;
    let mutation = address_authority.mutation();
    let mut table = PROC_MEM.lock();
    let Some(record) = table.ensure(pid) else {
        return Err(EPERM);
    };
    let next = record.prepare_settled_low_blocks(addr, len, access)?;
    let blocks = len / LOW_USER_BLOCK_SIZE as usize;
    let mut transaction = AddressSpaceMappingTransactionV1::prepare(&address_authority, blocks)?;
    for index in 0..blocks {
        let start = addr + index as u64 * LOW_USER_BLOCK_SIZE;
        let descriptor = unsafe {
            crate::arch::aarch64::paging::read_low_user_block_desc_in_context(
                address_authority.context(),
                start,
                mutation,
            )
        }
        .map_err(|_| EBUSY)?;
        let physical = crate::arch::aarch64::paging::low_user_block_phys_from_desc(descriptor)
            .filter(|physical| record.low_block_matches(start, *physical))
            .ok_or(EINVAL)?;
        let replacement = crate::arch::aarch64::paging::settled_low_user_block_desc_2m(
            physical,
            access.executable(),
            access.writable(),
        )
        .map_err(|_| EINVAL)?;
        transaction.stage_block(start, descriptor, replacement)?;
        if access.executable() {
            // SAFETY: the Kernel alias of a block this process owns, kept by
            // the captured authority. No executable descriptor exists yet.
            unsafe {
                crate::arch::aarch64::cpu::cache_clean_invalidate_icache_range(
                    crate::arch::aarch64::paging::phys_to_virt(physical) as *const u8,
                    LOW_USER_BLOCK_SIZE as usize,
                );
            }
        }
    }
    transaction.apply()?;
    if !address_authority.revalidate() {
        page_table_mutation_invariant_fail_stop();
    }
    *record = next;
    transaction.commit();
    Ok(())
}

pub fn share_with(parent_pid: u32, child_pid: u32) -> Result<(), Errno> {
    let lifecycle = crate::memory::mapping_lease::acquire_lifecycle_guard();
    if endpoint_mmio_active_for_pid(parent_pid) || endpoint_mmio_active_for_pid(child_pid) {
        return Err(EPERM);
    }
    let (parent_root, child_root) = {
        let table = crate::proc::PROC_TABLE.lock();
        let parent = table.get_opt(parent_pid).ok_or(EPERM)?;
        let child = table.get_opt(child_pid).ok_or(EPERM)?;
        (parent.cr3_phys, child.cr3_phys)
    };
    if parent_root == 0 || parent_root != child_root {
        return Err(EBUSY);
    }
    if !crate::memory::mapping_lease::root_install_allowed(&lifecycle, parent_root) {
        return Err(EBUSY);
    }
    let owner_pid = shared_owner_for_pid(parent_pid);
    let child_idx = crate::proc::pid_index(child_pid);
    if child_idx >= PROC_MEM_SHARED_OWNER.len() {
        return Err(EPERM);
    }
    PROC_MEM_SHARED_OWNER[child_idx].store(owner_pid, Ordering::Release);
    let mut table = PROC_MEM.lock();
    table.init();
    let owner_idx = crate::proc::pid_index(owner_pid);
    if owner_idx < table.slots.len() && table.slots[owner_idx].is_none() {
        table.slots[owner_idx] = Some(ProcMemRecord::new());
    }
    if child_idx < table.slots.len() {
        table.slots[child_idx] = None;
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct AarchForkExternalDependencyIdentityV1 {
    pid: u32,
    va: u64,
    resource: BackingResourceWitness,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AarchForkExternalDependencyPhaseV1 {
    Hidden,
    VisibleRetained,
    Terminal,
}

/// Exact pins inserted while the child generation is still selector-hidden.
///
/// The dependency registry is resource custody, not an execution route.  A
/// pre-CAS failure removes the exact entries and drops their pins; after the
/// common selector CAS only this owner's local phase changes.
struct AarchForkExternalDependencyCustodyV1 {
    identities: Vec<AarchForkExternalDependencyIdentityV1>,
    phase: AarchForkExternalDependencyPhaseV1,
}

impl AarchForkExternalDependencyCustodyV1 {
    #[cfg(any(test, kagiroi_linux_personality_active))]
    fn prepare_hidden(
        pid: u32,
        additions: &[(u64, BackingResourceWitness)],
    ) -> Result<Self, Errno> {
        let mut mutation = PreparedMappingResourceDependencyMutationV1::prepare();
        let mut identities = Vec::new();
        identities
            .try_reserve_exact(additions.len())
            .map_err(|_| ENOMEM)?;
        for (va, resource) in additions.iter().copied() {
            mutation.stage_map(pid, va, resource)?;
            identities.push(AarchForkExternalDependencyIdentityV1 { pid, va, resource });
        }
        mutation.commit_after_tlbi_infallible();
        Ok(Self {
            identities,
            phase: AarchForkExternalDependencyPhaseV1::Hidden,
        })
    }

    fn rollback_hidden_infallible(&mut self) {
        if self.phase != AarchForkExternalDependencyPhaseV1::Hidden {
            page_table_mutation_invariant_fail_stop();
        }
        let mut registry = MAPPING_RESOURCE_DEPENDENCIES.lock();
        for identity in self.identities.drain(..).rev() {
            let Some(index) = registry.iter().position(|dependency| {
                dependency.pid == identity.pid
                    && dependency.va == identity.va
                    && dependency.resource == identity.resource
                    && dependency.pin.matches_authority_exact(
                        identity.resource.res_id,
                        identity.resource.authority(),
                    )
            }) else {
                core::mem::forget(registry);
                page_table_mutation_invariant_fail_stop();
            };
            drop(registry.swap_remove(index));
        }
        self.phase = AarchForkExternalDependencyPhaseV1::Terminal;
    }

    fn enter_visible_retained_ownership_infallible(
        &mut self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) {
        if self.phase != AarchForkExternalDependencyPhaseV1::Hidden
            || self
                .identities
                .iter()
                .any(|entry| entry.pid != identity.full_pid())
            || crate::proc::unpublished_generation::
                published_execution_generation_admission_for_pid_root(
                    identity.full_pid(),
                    identity.root(),
                )
                .is_none_or(|admission| admission.identity() != identity)
        {
            page_table_mutation_invariant_fail_stop();
        }
        self.phase = AarchForkExternalDependencyPhaseV1::VisibleRetained;
    }
}

impl Drop for AarchForkExternalDependencyCustodyV1 {
    fn drop(&mut self) {
        match self.phase {
            AarchForkExternalDependencyPhaseV1::Hidden => {
                self.rollback_hidden_infallible();
            }
            AarchForkExternalDependencyPhaseV1::VisibleRetained => {
                // Runtime ProcMem teardown owns the exact registry entries and
                // pins after selector publication.
                self.phase = AarchForkExternalDependencyPhaseV1::Terminal;
            }
            AarchForkExternalDependencyPhaseV1::Terminal => {}
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AarchUnpublishedForkMemoryPhaseV1 {
    Prepared,
    HiddenProcMem,
    VisibleRetained,
    Terminal,
}

/// Complete fork memory owner retained through the common selector CAS.
///
/// ProcMem is installed with an exact cohort marker before the CAS; ordinary
/// ProcMem access rejects that marker until the common admission is current.
/// Descriptor and allocator custody stays here so CAS loss can reverse the
/// complete child without publishing a temporary PID.
#[must_use = "unpublished fork memory must cross the common selector or roll back exactly"]
pub(crate) struct AarchUnpublishedForkMemoryV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    record: Option<ProcMemRecord>,
    mappings: Option<crate::arch::aarch64::paging::PrevalidatedClosedProcUnpublishedMappingsV1>,
    page_allocations:
        PageMetadataRows<crate::memory::allocator_provenance_core::AllocationIdentityV1>,
    block_allocations: Vec<crate::memory::allocator_provenance_core::AllocationIdentityV1>,
    external_dependencies: Option<AarchForkExternalDependencyCustodyV1>,
    phase: AarchUnpublishedForkMemoryPhaseV1,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Rebind one alias to its first private VM record while its per-PID domains
/// are frozen. The surviving owner's record is never removed or released.
pub(crate) struct SharedMemberPrivateMemoryV1 {
    table: crate::sync::MutexGuard<'static, ProcMemTable>,
    memory: Option<AarchUnpublishedForkMemoryV1>,
    owner_pid: u32,
    index: usize,
}
#[cfg(any(test, kagiroi_linux_personality_active))]
impl SharedMemberPrivateMemoryV1 {
    pub(crate) fn prepare(
        memory: AarchUnpublishedForkMemoryV1,
        owner_pid: u32,
    ) -> Result<Self, AarchUnpublishedForkMemoryV1> {
        let pid = memory.identity().full_pid();
        let index = crate::proc::pid_index(pid);
        let Some(table) = PROC_MEM.try_lock() else {
            return Err(memory);
        };
        if owner_pid == pid
            || owner_pid == 0
            || !memory.revalidate_prepared_exact()
            || !table.slots.get(index).is_some_and(Option::is_none)
            || shared_vm_owner_for_pid(pid) != owner_pid
            || PROC_MEM_COHORT_ROOT[index].load(Ordering::Acquire) != 0
            || PROC_MEM_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire) != 0
        {
            return Err(memory);
        }
        Ok(Self {
            table,
            memory: Some(memory),
            owner_pid,
            index,
        })
    }
    pub(crate) fn materialize(&mut self) {
        let m = self.memory.as_mut().unwrap();
        if !m.revalidate_prepared_exact()
            || self.table.slots[self.index].is_some()
            || PROC_MEM_SHARED_OWNER[self.index].load(Ordering::Acquire) != self.owner_pid
        {
            page_table_mutation_invariant_fail_stop();
        }
        PROC_MEM_COHORT_ROOT_GENERATION[self.index]
            .store(m.identity.root_generation(), Ordering::Release);
        PROC_MEM_COHORT_ROOT[self.index].store(m.identity.root(), Ordering::Release);
        self.table.slots[self.index] = m.record.take();
        PROC_MEM_SHARED_OWNER[self.index].store(0, Ordering::Release);
        m.phase = AarchUnpublishedForkMemoryPhaseV1::HiddenProcMem;
    }
    pub(crate) fn rollback(mut self) -> AarchUnpublishedForkMemoryV1 {
        let mut m = self.memory.take().unwrap();
        if m.phase == AarchUnpublishedForkMemoryPhaseV1::HiddenProcMem {
            if PROC_MEM_COHORT_ROOT[self.index].load(Ordering::Acquire) != m.identity.root()
                || PROC_MEM_COHORT_ROOT_GENERATION[self.index].load(Ordering::Acquire)
                    != m.identity.root_generation()
                || PROC_MEM_SHARED_OWNER[self.index].load(Ordering::Acquire) != 0
            {
                page_table_mutation_invariant_fail_stop();
            }
            m.record = self.table.slots[self.index].take();
            PROC_MEM_SHARED_OWNER[self.index].store(self.owner_pid, Ordering::Release);
            PROC_MEM_COHORT_ROOT[self.index].store(0, Ordering::Release);
            PROC_MEM_COHORT_ROOT_GENERATION[self.index].store(0, Ordering::Release);
            m.phase = AarchUnpublishedForkMemoryPhaseV1::Prepared;
        }
        m
    }
    pub(crate) fn finish(
        mut self,
        tables: &crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1,
    ) {
        let mut m = self.memory.take().unwrap();
        drop(self);
        m.enter_visible_retained_ownership_infallible(tables);
        m.finish_runtime_handoff_infallible();
    }
}
impl AarchUnpublishedForkMemoryV1 {
    pub(crate) const fn identity(
        &self,
    ) -> crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1 {
        self.identity
    }

    pub(crate) fn revalidate_prepared_exact(&self) -> bool {
        self.phase == AarchUnpublishedForkMemoryPhaseV1::Prepared
            && self.record.is_some()
            && self.mappings.as_ref().is_none_or(|mappings| {
                mappings.root() == self.identity.root()
                    && mappings.root_generation() == self.identity.root_generation()
                    && mappings.mapping_count() != 0
                    && mappings.final_shootdown_sequence() != 0
            })
    }

    pub(crate) fn materialize_hidden_proc_mem_infallible(&mut self) {
        if !self.revalidate_prepared_exact() {
            page_table_mutation_invariant_fail_stop();
        }
        let index = crate::proc::pid_index(self.identity.full_pid());
        let mut table = PROC_MEM.lock();
        table.init();
        if index >= table.slots.len()
            || table.slots[index].is_some()
            || PROC_MEM_SHARED_OWNER[index].load(Ordering::Acquire) != 0
            || PROC_MEM_COHORT_ROOT[index].load(Ordering::Acquire) != 0
            || PROC_MEM_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire) != 0
        {
            core::mem::forget(table);
            page_table_mutation_invariant_fail_stop();
        }
        PROC_MEM_COHORT_ROOT_GENERATION[index]
            .store(self.identity.root_generation(), Ordering::Release);
        PROC_MEM_COHORT_ROOT[index].store(self.identity.root(), Ordering::Release);
        table.slots[index] = self.record.take();
        self.phase = AarchUnpublishedForkMemoryPhaseV1::HiddenProcMem;
    }

    pub(crate) fn rollback_before_selector_infallible(
        mut self,
        page_tables: &mut crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1,
    ) {
        if self.phase == AarchUnpublishedForkMemoryPhaseV1::HiddenProcMem {
            let index = crate::proc::pid_index(self.identity.full_pid());
            let mut table = PROC_MEM.lock();
            if index >= table.slots.len()
                || PROC_MEM_COHORT_ROOT[index].load(Ordering::Acquire) != self.identity.root()
                || PROC_MEM_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire)
                    != self.identity.root_generation()
            {
                core::mem::forget(table);
                core::mem::forget(self);
                page_table_mutation_invariant_fail_stop();
            }
            self.record = table.slots[index].take();
            PROC_MEM_COHORT_ROOT[index].store(0, Ordering::Release);
            PROC_MEM_COHORT_ROOT_GENERATION[index].store(0, Ordering::Release);
            self.phase = AarchUnpublishedForkMemoryPhaseV1::Prepared;
        }
        if self.phase != AarchUnpublishedForkMemoryPhaseV1::Prepared || self.record.is_none() {
            core::mem::forget(self);
            page_table_mutation_invariant_fail_stop();
        }
        if let Some(mappings) = self.mappings.take() {
            let receipt = mappings.rollback_or_fail_stop(page_tables);
            if receipt.root() != self.identity.root()
                || receipt.root_generation() != self.identity.root_generation()
                || receipt.mapping_count() == 0
                || receipt.final_shootdown_sequence() == 0
            {
                core::mem::forget(self);
                page_table_mutation_invariant_fail_stop();
            }
        }
        // The real hidden Frame census must outlive descriptor rollback and
        // its exact TLBI receipt. A concurrent pair scan must still see this
        // third root while NX leaves remain installed or outcome is unknown.
        if let Some(dependencies) = self.external_dependencies.as_mut() {
            dependencies.rollback_hidden_infallible();
        }
        drop(self.external_dependencies.take());
        for allocation in self.page_allocations.drain_all().rev() {
            if !crate::arch::aarch64::paging::free_userhi12_page_exact(allocation) {
                page_table_mutation_invariant_fail_stop();
            }
        }
        for allocation in self.block_allocations.drain(..).rev() {
            if !crate::arch::aarch64::paging::free_user_block_2m_exact(
                allocation,
                crate::memory::allocator_provenance_core::AllocationClassV1::LowUserBlock,
            ) {
                page_table_mutation_invariant_fail_stop();
            }
        }
        drop(self.record.take());
        self.phase = AarchUnpublishedForkMemoryPhaseV1::Terminal;
    }

    pub(crate) fn enter_visible_retained_ownership_infallible(
        &mut self,
        page_tables: &crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1,
    ) {
        if self.phase != AarchUnpublishedForkMemoryPhaseV1::HiddenProcMem || self.record.is_some() {
            page_table_mutation_invariant_fail_stop();
        }
        if let Some(mappings) = self.mappings.take() {
            let receipt = mappings.enter_visible_retained_ownership_infallible(page_tables);
            if receipt.root() != self.identity.root()
                || receipt.root_generation() != self.identity.root_generation()
                || receipt.mapping_count() == 0
                || receipt.final_shootdown_sequence() == 0
            {
                page_table_mutation_invariant_fail_stop();
            }
        }
        if let Some(dependencies) = self.external_dependencies.as_mut() {
            dependencies.enter_visible_retained_ownership_infallible(self.identity);
        }
        drop(self.page_allocations.drain_all());
        self.block_allocations.clear();
        self.phase = AarchUnpublishedForkMemoryPhaseV1::VisibleRetained;
    }

    pub(crate) fn finish_runtime_handoff_infallible(mut self) {
        if self.phase != AarchUnpublishedForkMemoryPhaseV1::VisibleRetained
            || self.record.is_some()
            || self.mappings.is_some()
        {
            core::mem::forget(self);
            page_table_mutation_invariant_fail_stop();
        }
        drop(self.external_dependencies.take());
        self.phase = AarchUnpublishedForkMemoryPhaseV1::Terminal;
    }
}

/// Production builder for one fresh boot ELF and stack.
///
/// The builder owns every 2 MiB allocation before any descriptor is changed.
/// `commit_exact` installs the complete low-block journal through the
/// unpublished-generation mutation authority, then transfers both allocation
/// and rollback custody into `AarchUnpublishedForkMemoryV1`.  There is no empty
/// production constructor and no already-mapped adoption path.
#[must_use = "fresh initial-image memory must commit into its exact unpublished generation"]
pub(crate) struct AarchFreshInitialImageMemoryBuilderV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    record: Option<ProcMemRecord>,
    mappings: Vec<AarchUnpublishedForkMappingV1>,
    block_allocations: Vec<crate::memory::allocator_provenance_core::AllocationIdentityV1>,
    terminal: bool,
}

impl AarchFreshInitialImageMemoryBuilderV1 {
    pub(crate) fn try_new(
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        mapping_capacity: usize,
    ) -> Result<Self, Errno> {
        if mapping_capacity == 0 {
            return Err(EINVAL);
        }
        let mut mappings = Vec::new();
        mappings
            .try_reserve_exact(mapping_capacity)
            .map_err(|_| ENOMEM)?;
        let mut block_allocations = Vec::new();
        block_allocations
            .try_reserve_exact(mapping_capacity)
            .map_err(|_| ENOMEM)?;
        Ok(Self {
            identity,
            record: Some(ProcMemRecord::new()),
            mappings,
            block_allocations,
            terminal: false,
        })
    }

    pub(crate) fn stage_low_block_exact(
        &mut self,
        va: u64,
        access: LowBlockAccessV1,
    ) -> Result<u64, Errno> {
        if self.terminal
            || self.mappings.len() == self.mappings.capacity()
            || va % LOW_USER_BLOCK_SIZE != 0
            || va.checked_add(LOW_USER_BLOCK_SIZE).is_none()
            || self
                .mappings
                .iter()
                .copied()
                .any(|mapping| mapping.range().0 == va)
        {
            return Err(EINVAL);
        }
        let allocation = crate::arch::aarch64::paging::alloc_user_block_2m_typed().ok_or(ENOMEM)?;
        let physical = allocation.physical_start();
        let staged_record = low_block_allocator_identity(physical).and_then(|observed| {
            if observed != allocation {
                return Err(EBUSY);
            }
            self.record
                .as_ref()
                .ok_or(EBUSY)?
                .prepare_initial_image_low_block(va, allocation, access)
        });
        let staged_record = match staged_record {
            Ok(record) => record,
            Err(error) => {
                if !crate::arch::aarch64::paging::free_user_block_2m_exact(
                    allocation,
                    crate::memory::allocator_provenance_core::AllocationClassV1::LowUserBlock,
                ) {
                    page_table_mutation_invariant_fail_stop();
                }
                return Err(error);
            }
        };
        self.block_allocations.push(allocation);
        self.record = Some(staged_record);
        self.mappings.push(AarchUnpublishedForkMappingV1::LowBlock {
            va,
            identity: allocation,
            access,
        });
        Ok(physical)
    }

    pub(crate) fn commit_exact(
        mut self,
        child_tables: &mut crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1,
    ) -> Result<AarchUnpublishedForkMemoryV1, Errno> {
        if self.terminal
            || self.mappings.is_empty()
            || self.mappings.len() != self.mappings.capacity()
            || self.block_allocations.len() != self.mappings.len()
            || self.record.is_none()
            || child_tables.tables().l0_phys != self.identity.root()
            || child_tables.root_generation() != Some(self.identity.root_generation())
        {
            return Err(EBUSY);
        }
        let mut ranges = Vec::new();
        ranges
            .try_reserve_exact(self.mappings.len())
            .map_err(|_| ENOMEM)?;
        ranges.extend(
            self.mappings
                .iter()
                .copied()
                .map(AarchUnpublishedForkMappingV1::range),
        );
        let mut transaction = child_tables
            .begin_unpublished_initial_image_mapping_transaction(
                self.identity,
                &ranges,
                self.mappings.len(),
            )
            .map_err(|_| EBUSY)?;
        for mapping in self.mappings.iter().copied() {
            let (va, identity, access) = match mapping {
                AarchUnpublishedForkMappingV1::LowBlock {
                    va,
                    identity,
                    access,
                } => (va, identity, access),
                #[cfg(any(test, kagiroi_linux_personality_active))]
                AarchUnpublishedForkMappingV1::UserPage { .. } => return Err(EBUSY),
            };
            transaction
                .stage_low_user_block_exact(va, identity, access.executable(), access.writable())
                .map_err(|_| EBUSY)?;
        }
        transaction.apply().map_err(|_| EBUSY)?;
        let mappings = transaction.commit().map_err(|_| EBUSY)?;
        let mappings = match mappings.handoff_to_closed_proc_exact(child_tables) {
            Ok(mappings) => mappings,
            Err((_, mappings)) => {
                let _ = mappings.rollback_or_fail_stop(child_tables);
                return Err(EBUSY);
            }
        };
        let owner = AarchUnpublishedForkMemoryV1 {
            identity: self.identity,
            record: self.record.take(),
            mappings: Some(mappings),
            page_allocations: PageMetadataRows::new(),
            block_allocations: core::mem::take(&mut self.block_allocations),
            external_dependencies: None,
            phase: AarchUnpublishedForkMemoryPhaseV1::Prepared,
        };
        self.mappings.clear();
        self.terminal = true;
        if !owner.revalidate_prepared_exact() {
            core::mem::forget(owner);
            page_table_mutation_invariant_fail_stop();
        }
        Ok(owner)
    }
}

impl Drop for AarchFreshInitialImageMemoryBuilderV1 {
    fn drop(&mut self) {
        if self.terminal {
            return;
        }
        release_aarch_fork_block_allocations_infallible(&mut self.block_allocations);
        self.mappings.clear();
        drop(self.record.take());
        self.terminal = true;
    }
}

impl Drop for AarchUnpublishedForkMemoryV1 {
    fn drop(&mut self) {
        match self.phase {
            AarchUnpublishedForkMemoryPhaseV1::Prepared if self.mappings.is_none() => {
                drop(self.external_dependencies.take());
                release_aarch_fork_page_allocations_infallible(&mut self.page_allocations);
                release_aarch_fork_block_allocations_infallible(&mut self.block_allocations);
                drop(self.record.take());
                self.phase = AarchUnpublishedForkMemoryPhaseV1::Terminal;
            }
            AarchUnpublishedForkMemoryPhaseV1::Terminal => {}
            AarchUnpublishedForkMemoryPhaseV1::Prepared
            | AarchUnpublishedForkMemoryPhaseV1::HiddenProcMem
            | AarchUnpublishedForkMemoryPhaseV1::VisibleRetained => {
                page_table_mutation_invariant_fail_stop();
            }
        }
    }
}

#[cfg(test)]
pub(crate) fn prepare_empty_aarch_unpublished_memory_for_test(
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
) -> AarchUnpublishedForkMemoryV1 {
    AarchUnpublishedForkMemoryV1 {
        identity,
        record: Some(ProcMemRecord::new()),
        mappings: None,
        page_allocations: PageMetadataRows::new(),
        block_allocations: Vec::new(),
        external_dependencies: None,
        phase: AarchUnpublishedForkMemoryPhaseV1::Prepared,
    }
}

fn release_aarch_fork_page_allocations_infallible(
    allocations: &mut PageMetadataRows<
        crate::memory::allocator_provenance_core::AllocationIdentityV1,
    >,
) {
    for allocation in allocations.drain_all().rev() {
        if !crate::arch::aarch64::paging::free_userhi12_page_exact(allocation) {
            page_table_mutation_invariant_fail_stop();
        }
    }
}

fn release_aarch_fork_block_allocations_infallible(
    allocations: &mut Vec<crate::memory::allocator_provenance_core::AllocationIdentityV1>,
) {
    for allocation in fork_allocations_reverse(allocations) {
        if !crate::arch::aarch64::paging::free_user_block_2m_exact(
            allocation,
            crate::memory::allocator_provenance_core::AllocationClassV1::LowUserBlock,
        ) {
            page_table_mutation_invariant_fail_stop();
        }
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
fn fork_mapping_rejection(
    attempt: &mut fork_rejection::Attempt<'_>,
    site: abi::fork_rejection::Site,
    error: crate::memory::mapping_lease::MappingLeaseKernelError,
    mapped: Errno,
    mut context: abi::fork_rejection::Context,
) -> Errno {
    use crate::memory::mapping_lease::MappingLeaseKernelError;
    let raw = match error {
        MappingLeaseKernelError::Invalid => 1,
        MappingLeaseKernelError::Fault => 2,
        MappingLeaseKernelError::PermissionDenied => 3,
        MappingLeaseKernelError::IncarnationMismatch => 4,
        MappingLeaseKernelError::Busy => 5,
        MappingLeaseKernelError::SpanCapacity(count) => {
            context.detail = Some((u64::from(count), 0));
            6
        }
        MappingLeaseKernelError::NoMemory => 7,
        MappingLeaseKernelError::RangeExhausted => 8,
    };
    attempt.reject(
        site,
        abi::fork_rejection::Domain::Mapping,
        raw,
        mapped,
        context,
    );
    mapped
}

#[cfg(any(test, kagiroi_linux_personality_active))]
fn skip_aarch_unpublished_fork_holes(
    parent_pid: u32,
    chunk: &mut ForkParentAuthorityChunkV1<
        ForkParentReadAuthorityV1<ExactPageTableMutationAuthorityV1>,
    >,
    shared: &ForkSharedAllocatorBindingsV1<'_>,
    va: u64,
    remaining: usize,
    area: Option<Vma>,
    files: &[FileLazyMap],
) -> usize {
    if remaining == 0 {
        return 0;
    }
    let first = va.saturating_add(PAGE_SIZE);
    let extend = |authority: &ExactPageTableMutationAuthorityV1, next: u64, more: usize| {
        // Leaves past the window are read from the live table under the same
        // retained owner. The range admission below still decides the run.
        let limit = fork_hole_run_extension_limit(area, files, first, next, more);
        let span = next & !((1 << 30) - 1);
        fork_absent_leaf_run(next, limit, |l2_index| {
            let slot = span + ((l2_index as u64) << 21);
            match unsafe {
                crate::arch::aarch64::paging::observe_user_leaf_l3_entries_in_context(
                    authority.context(),
                    slot,
                )
            } {
                Ok(None) => ForkHoleL2SlotV1::Absent,
                Ok(Some(leaves)) => ForkHoleL2SlotV1::Leaves(leaves),
                Err(_) => ForkHoleL2SlotV1::Stop,
            }
        })
    };
    chunk.skip_empty_run_after(va, remaining, extend, |authority, start, end| {
        // One immutable L2 observation, no intervening effect, and the same
        // allocation seal and virtual exclusion as the per-leaf reader.
        (abi::rootfs::low_initial_image_span(start, end)
            || (crate::arch::aarch64::paging::is_canonical_private_mmap_uva(start)
                && crate::arch::aarch64::paging::is_canonical_private_mmap_uva(end - PAGE_SIZE)))
            && authority.context().allocation_seal_is_current()
            && authority.permits(parent_pid, start, end - start)
            && !shared.overlaps(start, end)
            && {
                // A speculative lookup must never create a missing parent record.
                let table = PROC_MEM.lock();
                let owner = shared_owner_for_pid(parent_pid);
                proc_mem_cohort_is_visible_exact(owner)
                    && table
                        .slots
                        .get(crate::proc::pid_index(owner))
                        .and_then(Option::as_ref)
                        .is_some_and(|live| live.can_inherit_fork_holes(start, end, area, files))
            }
    })
}

/// Returns true only when the high, absent parent leaf left child buffers unused.
#[cfg(any(test, kagiroi_linux_personality_active))]
impl ForkBackingBuilder {
    fn stage_owned_page_backing_exact(
        &mut self,
        va: u64,
        allocation: crate::memory::allocator_provenance_core::AllocationIdentityV1,
        observe_resource: impl FnOnce(u64) -> Option<BackingResourceWitness>,
        observe_exact: impl FnOnce(
            crate::memory::allocator_provenance_core::AllocationIdentityV1,
        ) -> Option<
            crate::memory::allocator_provenance_core::LiveAllocationWitnessV1,
        >,
    ) -> Result<(), Errno> {
        let receipt = ProcMemRecord::owned_page_receipt_exact(
            va,
            allocation,
            observe_resource,
            observe_exact,
        )?;
        self.0.entries.push_reserved(receipt);
        Ok(())
    }

    fn stage_external_page_backing_exact(
        &mut self,
        va: u64,
        source: PageBackingReceipt,
    ) -> Result<(), Errno> {
        if va & (PAGE_SIZE - 1) != 0
            || source.backing_ownership != MappingBackingOwnership::ExternalBorrowed
            || source.provenance != PageBackingProvenanceV1::Frame
            || !page_backing_receipt_provenance_matches(source)
        {
            return Err(EINVAL);
        }
        let next = PageBackingReceipt {
            provenance: PageBackingProvenanceV1::Frame,
            va,
            ..source
        };
        self.0.entries.push_reserved(next);
        Ok(())
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
fn stage_aarch_unpublished_fork_page(
    parent_pid: u32,
    parent_chunk: &mut ForkParentAuthorityChunkV1<
        ForkParentReadAuthorityV1<ExactPageTableMutationAuthorityV1>,
    >,
    attempt: &mut fork_rejection::Attempt<'_>,
    shared: &ForkSharedAllocatorBindingsV1<'_>,
    va: u64,
    ordinal: usize,
    contiguous_candidates_remaining: usize,
    perm: u32,
    fault_in_parent: bool,
    file_fill: Option<FilePageFill>,
    default_backing_ownership: MappingBackingOwnership,
    mut frozen: Option<&mut ForkPrivateSnapshots>,
    builder: &mut ForkBackingBuilder,
    owner: &mut AarchUnpublishedForkMemoryV1,
    mappings: &mut PageMetadataRows<AarchUnpublishedForkMappingV1>,
    external_dependencies: &mut Vec<(u64, BackingResourceWitness)>,
    work: &mut abi::image_replacement_timing::ForkWork,
) -> Result<bool, Errno> {
    work.increment(abi::image_replacement_timing::ForkCount::PageStageCallsObserved);
    parent_chunk.with_candidate(|parent_chunk| {
        let diagnostic_context = abi::fork_rejection::Context::page(va, ordinal as u64);
        let low_page = va < LOW_USER_LIMIT;
        // Coarse low blocks were copied by the separate block transaction. Low
        // 4 KiB image pages must retain every resident page, including zero pages:
        // the low image region has no demand-fault reconstruction path.
        if low_page && default_backing_ownership == MappingBackingOwnership::UserBlockPoolOwned {
            return Ok(false);
        }
        let eligible = if low_page {
            crate::arch::aarch64::paging::is_user_leaf_uva(va)
        } else {
            crate::arch::aarch64::paging::is_private_mmap_uva(va)
        };
        if !eligible {
            return Err(attempt.predicate(
                abi::fork_rejection::Site::PageAddress,
                EINVAL,
                diagnostic_context,
            ));
        }
        if let Some(snapshots) = frozen.as_deref_mut() {
            let child_record = owner.record.as_mut().ok_or_else(|| {
                attempt.predicate(
                    abi::fork_rejection::Site::ChildRecord,
                    EBUSY,
                    diagnostic_context,
                )
            })?;
            snapshots.prepare(child_record, || parent_chunk.release());
        }
        let prepared = PreparedForkPageBuffersV1::reuse_or_prepare(
            builder,
            &mut owner.page_allocations,
            mappings,
            external_dependencies,
            || parent_chunk.release(),
        )
        .map_err(|(buffer, error)| {
            use ForkPageSpareBufferV1::{
                BackingDense, BackingPa, BackingVa, ExternalDependencies, Mappings, PageAllocations,
            };
            let (site, element_bytes) = match buffer {
                BackingDense | BackingVa | BackingPa => {
                    return attempt.errno(
                        abi::fork_rejection::Site::BackingReserve,
                        error,
                        diagnostic_context,
                    );
                }
                PageAllocations => (
                    abi::fork_rejection::Site::PageAllocationReserve,
                    core::mem::size_of::<
                        crate::memory::allocator_provenance_core::AllocationIdentityV1,
                    >(),
                ),
                Mappings => (
                    abi::fork_rejection::Site::MappingReserve,
                    core::mem::size_of::<AarchUnpublishedForkMappingV1>(),
                ),
                ExternalDependencies => (
                    abi::fork_rejection::Site::ExternalReserve,
                    core::mem::size_of::<(u64, BackingResourceWitness)>(),
                ),
            };
            let mut context = diagnostic_context;
            // Additional element request, not the allocator's geometric growth size.
            context.requested = abi::fork_rejection::Context::request(1, element_bytes).requested;
            attempt.allocation(site, error, context)
        })?;
        prepared.stage_with(
            |record, page_allocations, mappings, external_dependencies| {
                stage_aarch_unpublished_fork_page_reserved(
                    parent_pid,
                    parent_chunk,
                    attempt,
                    shared,
                    va,
                    ordinal,
                    contiguous_candidates_remaining,
                    perm,
                    fault_in_parent,
                    file_fill,
                    default_backing_ownership,
                    frozen,
                    record,
                    page_allocations,
                    mappings,
                    external_dependencies,
                    work,
                )
            },
        )
    })
}

#[cfg(any(test, kagiroi_linux_personality_active))]
fn stage_aarch_unpublished_fork_page_reserved(
    parent_pid: u32,
    parent_chunk: &mut ForkParentAuthorityChunkV1<
        ForkParentReadAuthorityV1<ExactPageTableMutationAuthorityV1>,
    >,
    attempt: &mut fork_rejection::Attempt<'_>,
    shared: &ForkSharedAllocatorBindingsV1<'_>,
    va: u64,
    ordinal: usize,
    contiguous_candidates_remaining: usize,
    perm: u32,
    fault_in_parent: bool,
    file_fill: Option<FilePageFill>,
    default_backing_ownership: MappingBackingOwnership,
    frozen: Option<&mut ForkPrivateSnapshots>,
    record: &mut ForkBackingBuilder,
    page_allocations: &mut PageMetadataRows<
        crate::memory::allocator_provenance_core::AllocationIdentityV1,
    >,
    mappings: &mut PageMetadataRows<AarchUnpublishedForkMappingV1>,
    external_dependencies: &mut Vec<(u64, BackingResourceWitness)>,
    work: &mut abi::image_replacement_timing::ForkWork,
) -> Result<bool, Errno> {
    let diagnostic_context = abi::fork_rejection::Context::page(va, ordinal as u64);
    let low_page = va < LOW_USER_LIMIT;
    if let Some(authority) = parent_chunk.authority.as_ref() {
        // The retained owner still checks this page's dynamic exclusion and
        // exact PID/root/incarnation/revision. No future range is pre-admitted.
        if !authority.authority.permits(parent_pid, va, PAGE_SIZE) {
            return Err(attempt.errno(
                abi::fork_rejection::Site::ParentAuthority,
                EBUSY,
                diagnostic_context,
            ));
        }
    } else {
        let authority =
            ExactPageTableMutationAuthorityV1::capture_quiescent(parent_pid, &[(va, PAGE_SIZE)])
                .map_err(|error| {
                    attempt.errno(
                        abi::fork_rejection::Site::ParentAuthority,
                        error,
                        diagnostic_context,
                    )
                })?;
        parent_chunk.authority = Some(ForkParentReadAuthorityV1::new(authority));
    }
    let remaining_visits = parent_chunk.remaining_for_current_candidate();
    let mut parent_descriptor = parent_chunk
        .authority
        .as_mut()
        .unwrap_or_else(|| page_table_mutation_invariant_fail_stop())
        .read_parent_page(va, contiguous_candidates_remaining, remaining_visits, work)
        .map_err(|error| {
            fork_mapping_rejection(
                attempt,
                abi::fork_rejection::Site::ParentDescriptor,
                error,
                EBUSY,
                diagnostic_context,
            )
        })?;
    if parent_descriptor.is_none() && shared.get(va).is_some() {
        return Err(attempt.predicate(
            abi::fork_rejection::Site::ParentReceipt,
            EBUSY,
            diagnostic_context,
        ));
    }
    if parent_descriptor.is_none() && fault_in_parent {
        // The child already inherited the same immutable initramfs range.
        // Under the parent's exact hardware/mapping custody, an absent
        // private leaf with no retained backing has no modified bytes to copy.
        if !low_page
            && default_backing_ownership == MappingBackingOwnership::UserPagePoolOwned
            && let Some(fill) = file_fill
            && PROC_MEM
                .lock()
                .ensure(parent_pid)
                .is_some_and(|live| live.can_inherit_unfaulted_file_page(va, fill))
        {
            return Ok(true);
        }
        parent_chunk.release();
        if !handle_user_page_fault_for_fork(parent_pid, va, 0) {
            return Ok(false);
        }
        parent_chunk.authority = Some(ForkParentReadAuthorityV1::new(
            ExactPageTableMutationAuthorityV1::capture_quiescent(parent_pid, &[(va, PAGE_SIZE)])
                .map_err(|error| {
                    attempt.errno(
                        abi::fork_rejection::Site::RefaultAuthority,
                        error,
                        diagnostic_context,
                    )
                })?,
        ));
        parent_descriptor = parent_chunk
            .authority
            .as_mut()
            .unwrap_or_else(|| page_table_mutation_invariant_fail_stop())
            .read_parent_page(va, contiguous_candidates_remaining, remaining_visits, work)
            .map_err(|error| {
                fork_mapping_rejection(
                    attempt,
                    abi::fork_rejection::Site::RefaultDescriptor,
                    error,
                    EBUSY,
                    diagnostic_context,
                )
            })?;
    }
    if parent_descriptor.is_none()
        && low_page
        && default_backing_ownership == MappingBackingOwnership::UserPagePoolOwned
        && file_fill.is_some_and(|fill| {
            PROC_MEM
                .lock()
                .ensure(parent_pid)
                .is_some_and(|live| live.can_inherit_low_archive_page(va, fill))
        })
    {
        return Ok(true);
    }
    let Some(parent_descriptor) = parent_descriptor else {
        return if low_page {
            Err(attempt.predicate(
                abi::fork_rejection::Site::LowPageAbsent,
                EBUSY,
                diagnostic_context,
            ))
        } else {
            Ok(true)
        };
    };
    work.increment(abi::image_replacement_timing::ForkCount::Resident4kDescriptorsObserved);
    let parent_pa = parent_descriptor & 0x0000_FFFF_FFFF_F000;
    let parent_receipt = {
        let mut table = PROC_MEM.lock();
        table
            .ensure(parent_pid)
            .and_then(|record| record.page_backing(va))
            .ok_or_else(|| {
                attempt.predicate(
                    abi::fork_rejection::Site::ParentReceipt,
                    EBUSY,
                    diagnostic_context,
                )
            })?
    };
    if parent_receipt.physical != parent_pa {
        return Err(attempt.predicate(
            abi::fork_rejection::Site::ParentPhysical,
            EBUSY,
            diagnostic_context,
        ));
    }
    if !page_backing_receipt_provenance_matches(parent_receipt) {
        return Err(attempt.predicate(
            abi::fork_rejection::Site::ParentProvenance,
            EBUSY,
            diagnostic_context,
        ));
    }
    if !parent_receipt.permits_mapping_permissions(perm) {
        return Err(attempt.predicate(
            abi::fork_rejection::Site::ParentPermission,
            EBUSY,
            diagnostic_context,
        ));
    }
    if parent_receipt.backing_ownership == MappingBackingOwnership::ExternalBorrowed
        && parent_receipt.resource.is_none()
        && crate::arch::aarch64::paging::userhi12_page_desc_4k(parent_pa, perm, false).ok()
            != Some(parent_descriptor)
    {
        return Err(attempt.predicate(
            abi::fork_rejection::Site::ParentPermission,
            EBUSY,
            diagnostic_context,
        ));
    }
    if shared.leaves_to_child_fault(default_backing_ownership, parent_receipt) {
        // The child has the same borrowed VMA and its own source: it brings
        // this shared page in on first touch instead of inheriting the leaf.
        return Ok(false);
    }
    let backing_ownership =
        fork_resident_backing_ownership(default_backing_ownership, parent_receipt, perm, shared)
            .map_err(|error| {
                attempt.errno(
                    abi::fork_rejection::Site::ParentOwnership,
                    error,
                    diagnostic_context,
                )
            })?;
    if !low_page && backing_ownership != MappingBackingOwnership::ExternalBorrowed {
        if let Some(fill) = file_fill {
            if !present_page_differs_from_file(parent_pa, fill) {
                return Ok(false);
            }
        } else if present_page_is_all_zero(parent_pa) {
            return Ok(false);
        }
    }

    let child_allocation = if backing_ownership == MappingBackingOwnership::ExternalBorrowed {
        None
    } else {
        // The page table owner and exact backing receipt above retain this
        // initialized parent frame until the full copy is complete. Initialize
        // the exclusively owned child frame before publishing its identity.
        let parent_bytes = unsafe {
            core::slice::from_raw_parts(
                crate::arch::aarch64::paging::phys_to_virt(parent_pa) as *const u8,
                PAGE_SIZE as usize,
            )
        };
        if parent_receipt.resource.is_none()
            && parent_receipt.provenance == PageBackingProvenanceV1::Frame
            && parent_receipt.allocator_identity.is_some()
            && frozen.is_some_and(|snapshots| snapshots.capture(va, parent_bytes))
        {
            return Ok(false);
        }
        let allocation = crate::arch::aarch64::paging::alloc_user_page_typed_with_prefix(
            parent_bytes,
        )
        .map_err(|_| {
            attempt.allocation(
                abi::fork_rejection::Site::PageAllocation,
                ENOMEM,
                diagnostic_context,
            )
        })?;
        page_allocations.push_reserved(allocation);
        Some(allocation)
    };
    // Keep the parent owner through child-local metadata publication only.
    // These callees do not reacquire the parent writer/MappingLease/Proc pin.

    if let Some(allocation) = child_allocation {
        record
            .stage_owned_page_backing_exact(
                va,
                allocation,
                backing_resource_witness,
                crate::arch::aarch64::paging::observe_user_page_allocation_exact,
            )
            .map_err(|error| {
                attempt.errno(
                    abi::fork_rejection::Site::PrivateReplace,
                    error,
                    diagnostic_context,
                )
            })?
    } else {
        record
            .stage_external_page_backing_exact(va, parent_receipt)
            .map_err(|error| {
                attempt.errno(
                    abi::fork_rejection::Site::ExternalReplace,
                    error,
                    diagnostic_context,
                )
            })?
    };
    if backing_ownership == MappingBackingOwnership::ExternalBorrowed
        && let Some(resource) = parent_receipt.resource
    {
        external_dependencies.push((va, resource));
    }
    let backing = match child_allocation {
        Some(identity) => ForkPageBacking::Copied(identity),
        None => ForkPageBacking::Retained {
            physical: parent_pa,
            identity: parent_receipt.allocator_identity,
        },
    };
    mappings.push_reserved(AarchUnpublishedForkMappingV1::UserPage { va, perm, backing });
    Ok(false)
}

#[cfg(any(test, kagiroi_linux_personality_active))]
fn stage_aarch_unpublished_fork_low_blocks(
    parent_pid: u32,
    attempt: &mut fork_rejection::Attempt<'_>,
    blocks: &[LowUserBlock],
    owner: &mut AarchUnpublishedForkMemoryV1,
    mappings: &mut PageMetadataRows<AarchUnpublishedForkMappingV1>,
) -> Result<(), Errno> {
    for (ordinal, block) in blocks.iter().enumerate() {
        let diagnostic_context = abi::fork_rejection::Context::page(block.start, ordinal as u64);
        let parent_authority = ExactPageTableMutationAuthorityV1::capture_quiescent(
            parent_pid,
            &[(block.start, LOW_USER_BLOCK_SIZE)],
        )
        .map_err(|error| {
            attempt.errno(
                abi::fork_rejection::Site::BlockAuthority,
                error,
                diagnostic_context,
            )
        })?;
        let parent_phys = unsafe {
            crate::arch::aarch64::paging::read_low_user_block_phys_in_context(
                parent_authority.context(),
                block.start,
                parent_authority.mutation(),
            )
        }
        .map_err(|error| {
            fork_mapping_rejection(
                attempt,
                abi::fork_rejection::Site::BlockDescriptor,
                error,
                EBUSY,
                diagnostic_context,
            )
        })?
        .ok_or_else(|| {
            attempt.predicate(
                abi::fork_rejection::Site::BlockAbsent,
                EINVAL,
                diagnostic_context,
            )
        })?;
        if parent_phys != block.phys {
            return Err(attempt.predicate(
                abi::fork_rejection::Site::BlockPhysical,
                EINVAL,
                diagnostic_context,
            ));
        }
        if crate::arch::aarch64::paging::observe_user_block_allocation(parent_phys)
            .is_none_or(|witness| witness.identity() != block.allocator_identity)
        {
            return Err(attempt.predicate(
                abi::fork_rejection::Site::BlockProvenance,
                EINVAL,
                diagnostic_context,
            ));
        }
        let allocation =
            crate::arch::aarch64::paging::alloc_user_block_2m_typed().ok_or_else(|| {
                attempt.allocation(
                    abi::fork_rejection::Site::BlockAllocation,
                    ENOMEM,
                    diagnostic_context,
                )
            })?;
        let child_phys = allocation.physical_start();
        unsafe {
            let src = crate::arch::aarch64::paging::phys_to_virt(parent_phys) as *const u8;
            let dst = crate::arch::aarch64::paging::phys_to_virt(child_phys);
            core::ptr::copy_nonoverlapping(src, dst, LOW_USER_BLOCK_SIZE as usize);
        }
        drop(parent_authority);
        owner.block_allocations.push(allocation);
        owner
            .record
            .as_mut()
            .ok_or_else(|| {
                attempt.predicate(
                    abi::fork_rejection::Site::ChildRecord,
                    EBUSY,
                    diagnostic_context,
                )
            })?
            .register_low_block(block.start, child_phys, block.access, true)
            .map_err(|error| {
                attempt.errno(
                    abi::fork_rejection::Site::BlockRegister,
                    error,
                    diagnostic_context,
                )
            })?;
        mappings.push_reserved(AarchUnpublishedForkMappingV1::LowBlock {
            va: block.start,
            identity: allocation,
            access: block.access,
        });
    }
    Ok(())
}

#[cfg(any(test, kagiroi_linux_personality_active))]
pub(crate) fn prepare_aarch_unpublished_fork_memory(
    parent_pid: u32,
    attempt: &mut fork_rejection::Attempt<'_>,
    shared: &ForkSharedAllocatorBindingsV1<'_>,
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    child_tables: &mut crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1,
    work: &mut abi::image_replacement_timing::ForkWork,
) -> Result<AarchUnpublishedForkMemoryV1, Errno> {
    if identity.root() != child_tables.tables().l0_phys
        || child_tables.root_generation() != Some(identity.root_generation())
    {
        return Err(attempt.predicate(
            abi::fork_rejection::Site::PreparedRoot,
            EBUSY,
            abi::fork_rejection::Context::NONE,
        ));
    }
    let parent_record = {
        let mut table = PROC_MEM.lock();
        table
            .ensure(parent_pid)
            .ok_or_else(|| {
                attempt.predicate(
                    abi::fork_rejection::Site::ParentRecord,
                    EPERM,
                    abi::fork_rejection::Context::NONE,
                )
            })?
            .try_snapshot_for_fork()
            .map_err(|error| {
                attempt.errno(
                    abi::fork_rejection::Site::ParentClone,
                    error,
                    abi::fork_rejection::Context::NONE,
                )
            })?
    };
    let maximum_page_count =
        fork_maximum_page_count(&parent_record.areas, |prot| perms_from_prot(prot) != 0).map_err(
            |error| {
                attempt.errno(
                    abi::fork_rejection::Site::PageCount,
                    error,
                    abi::fork_rejection::Context::NONE,
                )
            },
        )?;
    attempt.maximum_pages(maximum_page_count);
    work.count(
        abi::image_replacement_timing::ForkCount::MaximumLogicalPageBound,
        maximum_page_count as u64,
    );
    let maximum_backing_count =
        shared
            .maximum_backing_count(maximum_page_count)
            .map_err(|error| {
                attempt.errno(
                    abi::fork_rejection::Site::PageCount,
                    error,
                    abi::fork_rejection::Context::NONE,
                )
            })?;
    let maximum_mapping_count = maximum_backing_count
        .checked_add(parent_record.low_blocks.len())
        .ok_or_else(|| {
            attempt.predicate(
                abi::fork_rejection::Site::MappingCount,
                ENOMEM,
                abi::fork_rejection::Context::NONE,
            )
        })?;
    let mut child_record = parent_record.try_child_record().map_err(|error| {
        attempt.errno(
            abi::fork_rejection::Site::ChildClone,
            error,
            abi::fork_rejection::Context::NONE,
        )
    })?;
    // The copied VMAs keep their borrowed ownership. The child resolves their
    // untouched pages through its own source, never through the parent's.
    child_record.lazy_shared = LazySharedSourceSlotV1(shared.lazy_source.clone());
    // N/D remain checked logical bounds. Page storage grows fallibly before
    // each candidate's effects; resident counts are not frozen across faults.
    let page_allocations = PageMetadataRows::new();
    let mut block_allocations = Vec::new();
    block_allocations
        .try_reserve_exact(parent_record.low_blocks.len())
        .map_err(|_| {
            attempt.allocation(
                abi::fork_rejection::Site::BlockAllocationReserve,
                ENOMEM,
                abi::fork_rejection::Context::request(
                    parent_record.low_blocks.len(),
                    core::mem::size_of::<
                        crate::memory::allocator_provenance_core::AllocationIdentityV1,
                    >(),
                ),
            )
        })?;
    // Low blocks retain their full initial reservation. Materialized pages
    // grow in chunks without relocating earlier descriptors.
    let mut mappings = PageMetadataRows::new();
    mappings
        .reserve_slots(parent_record.low_blocks.len())
        .map_err(|_| {
            attempt.allocation(
                abi::fork_rejection::Site::MappingReserve,
                ENOMEM,
                abi::fork_rejection::Context::request(
                    parent_record.low_blocks.len(),
                    core::mem::size_of::<AarchUnpublishedForkMappingV1>(),
                ),
            )
        })?;
    let mut external_dependencies = Vec::new();
    let mut owner = AarchUnpublishedForkMemoryV1 {
        identity,
        record: Some(child_record),
        mappings: None,
        page_allocations,
        block_allocations,
        external_dependencies: None,
        phase: AarchUnpublishedForkMemoryPhaseV1::Prepared,
    };

    work.mark(
        abi::image_replacement_timing::ForkMilestone::PageStageEnter,
        crate::proc::image_replacement_observer::timing::counter(),
    );
    work.count(
        abi::image_replacement_timing::ForkCount::PageStageCallsObserved,
        0,
    );
    work.count(
        abi::image_replacement_timing::ForkCount::Resident4kDescriptorsObserved,
        0,
    );
    work.begin_parent_l3_validation();
    stage_aarch_unpublished_fork_low_blocks(
        parent_pid,
        attempt,
        &parent_record.low_blocks,
        &mut owner,
        &mut mappings,
    )?;
    let mut builder = ForkBackingBuilder::new();
    let mut frozen = ForkPrivateSnapshots::new();
    let page_stage_result = {
        let mut parent_chunk: ForkParentAuthorityChunkV1<
            ForkParentReadAuthorityV1<ExactPageTableMutationAuthorityV1>,
        > = ForkParentAuthorityChunkV1::new();
        let result = (|| {
            for area in &parent_record.areas {
                let perm = perms_from_prot(area.prot);
                if perm == 0 {
                    continue;
                }
                let pages = align_up_usize(area.len, PAGE_SIZE as usize) / PAGE_SIZE as usize;
                // Keep authority/visits, but never share observations across VMA
                // enumeration boundaries, including overlapping/revisited VAs.
                if let Some(parent) = parent_chunk.authority.as_mut() {
                    parent.invalidate_window();
                }
                let mut page_index = 0;
                while page_index < pages {
                    let va = area
                        .start
                        .checked_add((page_index as u64).checked_mul(PAGE_SIZE).ok_or_else(
                            || {
                                attempt.predicate(
                                    abi::fork_rejection::Site::PageAddress,
                                    ENOMEM,
                                    abi::fork_rejection::Context::NONE,
                                )
                            },
                        )?)
                        .ok_or_else(|| {
                            attempt.predicate(
                                abi::fork_rejection::Site::PageAddress,
                                ENOMEM,
                                abi::fork_rejection::Context::NONE,
                            )
                        })?;
                    let file_fill = parent_record.file_fill_for_page(va);
                    let nonresident = stage_aarch_unpublished_fork_page(
                        parent_pid,
                        &mut parent_chunk,
                        attempt,
                        shared,
                        va,
                        page_index,
                        pages - page_index,
                        perm,
                        (perm & PERM_W) != 0 && file_fill.is_some(),
                        file_fill,
                        area.backing_ownership,
                        ForkPrivateSnapshots::eligible(area, va, &parent_record.file_maps)
                            .then_some(&mut frozen),
                        &mut builder,
                        &mut owner,
                        &mut mappings,
                        &mut external_dependencies,
                        work,
                    )?;
                    page_index += 1;
                    if nonresident {
                        page_index += skip_aarch_unpublished_fork_holes(
                            parent_pid,
                            &mut parent_chunk,
                            shared,
                            va,
                            pages - page_index,
                            Some(*area),
                            &parent_record.file_maps,
                        );
                    }
                }
            }
            for (ordinal, page) in shared
                .pages
                .iter()
                .enumerate()
                .filter(|(_, page)| page.permissions == 0)
            {
                let area = parent_record
                    .areas
                    .iter()
                    .find(|area| {
                        area.prot == 0
                            && page.va >= area.start
                            && page.va.checked_add(PAGE_SIZE).is_some_and(|end| {
                                end <= area.start.saturating_add(area.len as u64)
                            })
                    })
                    .ok_or_else(|| {
                        attempt.predicate(
                            abi::fork_rejection::Site::ParentOwnership,
                            EBUSY,
                            abi::fork_rejection::Context::page(page.va, ordinal as u64),
                        )
                    })?;
                if let Some(parent) = parent_chunk.authority.as_mut() {
                    parent.invalidate_window();
                }
                // No anonymous fault-in or zero substitution for dormant aliases.
                // The same resident PA/receipt/descriptor checks as active aliases
                // precede staging the exact retained leaf with the existing perm=0.
                stage_aarch_unpublished_fork_page(
                    parent_pid,
                    &mut parent_chunk,
                    attempt,
                    shared,
                    page.va,
                    ordinal,
                    1,
                    0,
                    false,
                    None,
                    area.backing_ownership,
                    None,
                    &mut builder,
                    &mut owner,
                    &mut mappings,
                    &mut external_dependencies,
                    work,
                )?;
            }
            Ok::<(), Errno>(())
        })();
        // Includes VA arithmetic, shared lookup and every page failure. Release
        // before child rollback, the final shared audit or mapping preparation.
        parent_chunk.release();
        result
    };
    page_stage_result?;
    // Every frame remains owned by the rollback journal. Validate duplicate
    // virtual pages and build both indexes before any child descriptor exists.
    let backings = builder.finish().map_err(|va| {
        attempt.predicate(
            abi::fork_rejection::Site::DuplicateBacking,
            EBUSY,
            abi::fork_rejection::Context {
                va: Some(va),
                ..abi::fork_rejection::Context::NONE
            },
        )
    })?;
    let record = owner.record.as_mut().ok_or_else(|| {
        attempt.predicate(
            abi::fork_rejection::Site::ChildRecord,
            EBUSY,
            abi::fork_rejection::Context::NONE,
        )
    })?;
    record.page_backings = backings;
    let frozen_pages = frozen.install(record).map_err(|error| {
        attempt.errno(
            abi::fork_rejection::Site::PrivateReplace,
            error,
            abi::fork_rejection::Context::NONE,
        )
    })?;
    // Bound the boot diagnostic. Cargo measurements and lifecycle acceptance
    // do not depend on the serial channel or on observing this sample.
    static SNAPSHOT_DIAGNOSTICS: AtomicU32 = AtomicU32::new(0);
    if frozen_pages != 0
        && SNAPSHOT_DIAGNOSTICS.load(Ordering::Relaxed) < 8
        && SNAPSHOT_DIAGNOSTICS.fetch_add(1, Ordering::Relaxed) < 8
    {
        crate::serial_println!(
            "[FORK][PRIVATE_SNAPSHOT] parent={} child={} pages={} role=diagnostic_fallback acceptance_eligible=0 release_proof=0",
            parent_pid,
            identity.full_pid(),
            frozen_pages
        );
    }
    if let Some(va) = shared.first_unstaged(owner.record.as_ref().ok_or_else(|| {
        attempt.predicate(
            abi::fork_rejection::Site::ChildRecord,
            EBUSY,
            abi::fork_rejection::Context::NONE,
        )
    })?) {
        return Err(attempt.predicate(
            abi::fork_rejection::Site::ParentOwnership,
            EBUSY,
            abi::fork_rejection::Context {
                va: Some(va),
                ..abi::fork_rejection::Context::NONE
            },
        ));
    }
    work.count(
        abi::image_replacement_timing::ForkCount::Owned4kAllocationsAfterStage,
        owner.page_allocations.len() as u64,
    );
    work.count(
        abi::image_replacement_timing::ForkCount::Owned2mAllocationsAfterStage,
        owner.block_allocations.len() as u64,
    );
    work.count(
        abi::image_replacement_timing::ForkCount::MappingEntriesAfterStage,
        mappings.len() as u64,
    );
    work.mark(
        abi::image_replacement_timing::ForkMilestone::PageStageComplete,
        crate::proc::image_replacement_observer::timing::counter(),
    );
    if mappings.len() == 0 {
        return Ok(owner);
    }
    if mappings.len() > maximum_mapping_count {
        return Err(attempt.predicate(
            abi::fork_rejection::Site::MappingCount,
            EBUSY,
            abi::fork_rejection::Context::NONE,
        ));
    }
    let mut ranges = Vec::new();
    ranges.try_reserve_exact(mappings.len()).map_err(|_| {
        attempt.allocation(
            abi::fork_rejection::Site::RangeReserve,
            ENOMEM,
            abi::fork_rejection::Context::request(
                mappings.len(),
                core::mem::size_of::<(u64, u64)>(),
            ),
        )
    })?;
    ranges.extend(
        mappings
            .iter()
            .copied()
            .map(AarchUnpublishedForkMappingV1::range),
    );
    // Copied frames are still private to the unpublished child. Every write
    // and ownership check is complete. Retained aliases have no child write.
    unsafe {
        crate::arch::aarch64::cpu::cache_clean_invalidate_icache_ranges(
            mappings.iter().filter_map(|mapping| {
                let identity = mapping.copied_executable()?;
                Some((
                    crate::arch::aarch64::paging::phys_to_virt(identity.physical_start()) as usize,
                    identity.byte_len() as usize,
                ))
            }),
        );
    }
    let mut transaction = child_tables
        .begin_unpublished_mapping_transaction(&ranges, mappings.len())
        .map_err(|error| {
            fork_mapping_rejection(
                attempt,
                abi::fork_rejection::Site::MappingBegin,
                error,
                EBUSY,
                abi::fork_rejection::Context::NONE,
            )
        })?;
    for (ordinal, mapping) in mappings.drain_all().enumerate() {
        match mapping {
            AarchUnpublishedForkMappingV1::UserPage { va, perm, backing } => {
                let (physical, allocator_identity) = backing.descriptor_input();
                transaction
                    .stage_userhi_page_exact(va, physical, perm, allocator_identity)
                    .map_err(|error| {
                        fork_mapping_rejection(
                            attempt,
                            abi::fork_rejection::Site::MappingStagePage,
                            error,
                            EBUSY,
                            abi::fork_rejection::Context::page(va, ordinal as u64),
                        )
                    })?;
            }
            AarchUnpublishedForkMappingV1::LowBlock {
                va,
                identity,
                access,
            } => transaction
                .stage_low_user_block_exact(va, identity, access.executable(), access.writable())
                .map_err(|error| {
                    fork_mapping_rejection(
                        attempt,
                        abi::fork_rejection::Site::MappingStageBlock,
                        error,
                        EBUSY,
                        abi::fork_rejection::Context::page(va, ordinal as u64),
                    )
                })?,
        }
    }
    work.mark(
        abi::image_replacement_timing::ForkMilestone::MappingStageComplete,
        crate::proc::image_replacement_observer::timing::counter(),
    );
    let apply_result = transaction.apply();
    work.mark(
        abi::image_replacement_timing::ForkMilestone::MappingApplyReturned,
        crate::proc::image_replacement_observer::timing::counter(),
    );
    apply_result.map_err(|error| {
        fork_mapping_rejection(
            attempt,
            abi::fork_rejection::Site::MappingApply,
            error,
            EBUSY,
            abi::fork_rejection::Context::NONE,
        )
    })?;
    if !external_dependencies.is_empty() {
        owner.external_dependencies = Some(
            AarchForkExternalDependencyCustodyV1::prepare_hidden(
                identity.full_pid(),
                &external_dependencies,
            )
            .map_err(|error| {
                attempt.errno(
                    abi::fork_rejection::Site::ExternalPrepare,
                    error,
                    abi::fork_rejection::Context::NONE,
                )
            })?,
        );
    }
    let mappings = transaction.commit().map_err(|error| {
        fork_mapping_rejection(
            attempt,
            abi::fork_rejection::Site::MappingCommit,
            error,
            EBUSY,
            abi::fork_rejection::Context::NONE,
        )
    })?;
    owner.mappings = Some(match mappings.handoff_to_closed_proc_exact(child_tables) {
        Ok(mappings) => mappings,
        Err((error, mappings)) => {
            fork_mapping_rejection(
                attempt,
                abi::fork_rejection::Site::MappingHandoff,
                error,
                EBUSY,
                abi::fork_rejection::Context::NONE,
            );
            let _ = mappings.rollback_or_fail_stop(child_tables);
            return Err(attempt.predicate(
                abi::fork_rejection::Site::MappingHandoff,
                EBUSY,
                abi::fork_rejection::Context::NONE,
            ));
        }
    });
    Ok(owner)
}

#[cfg(any(test, kagiroi_linux_personality_active))]
fn fork_bootinfo_rejection(
    attempt: &mut fork_rejection::Attempt<'_>,
    site: abi::fork_rejection::Site,
    error: crate::proc::bootinfo_seal::BootInfoSealRejectV1,
) {
    use crate::proc::bootinfo_seal::BootInfoSealRejectV1;
    let raw = match error {
        BootInfoSealRejectV1::InvalidIdentity => 1,
        BootInfoSealRejectV1::InvalidRange => 2,
        BootInfoSealRejectV1::StructuralInvalid => 3,
        BootInfoSealRejectV1::MappingMismatch => 4,
        BootInfoSealRejectV1::PermissionMismatch => 5,
        BootInfoSealRejectV1::DigestMismatch => 6,
        BootInfoSealRejectV1::ContentChanged => 7,
        BootInfoSealRejectV1::MutationFailed => 8,
        BootInfoSealRejectV1::ReceiptInvalid => 9,
    };
    attempt.reject(
        site,
        abi::fork_rejection::Domain::BootInfoSeal,
        raw,
        EBUSY,
        abi::fork_rejection::Context::NONE,
    );
}

#[cfg(any(test, kagiroi_linux_personality_active))]
struct BootInfoCopyFailureV1 {
    site: abi::fork_rejection::Site,
    errno: Errno,
    seal: Option<crate::proc::bootinfo_seal::BootInfoSealRejectV1>,
}
#[cfg(any(test, kagiroi_linux_personality_active))]
impl BootInfoCopyFailureV1 {
    fn at(site: abi::fork_rejection::Site, errno: Errno) -> Self {
        Self {
            site,
            errno,
            seal: None,
        }
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Generic exact byte-copy/seal mechanism shared by fork and image exchange.
/// The retained source mutation authority protects all source dereferences;
/// failures reclaim only the newly allocated BootInfo storage.
fn copy_bootinfo_to_unpublished_root_exact(
    parent_pid: u32,
    child_pid: u32,
    child_tables: &mut crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1,
) -> Result<u64, BootInfoCopyFailureV1> {
    use abi::fork_rejection::Site;
    let parent_entry = crate::proc::PROC_TABLE
        .lock()
        .get_opt(parent_pid)
        .ok_or_else(|| BootInfoCopyFailureV1::at(Site::BootinfoParent, EPERM))?;
    let parent_authority = acquire_pid_mutation_authority(parent_pid)
        .map_err(|error| BootInfoCopyFailureV1::at(Site::BootinfoAuthority, error))?;
    if parent_authority.root() != parent_entry.cr3_phys {
        return Err(BootInfoCopyFailureV1::at(Site::BootinfoRoot, EBUSY));
    }
    let (_pte, pa) = crate::arch::aarch64::translate_user_va(
        parent_entry.cr3_phys,
        crate::arch::aarch64::paging::BOOTINFO_UVA,
    )
    .ok_or_else(|| BootInfoCopyFailureV1::at(Site::BootinfoTranslation, EINVAL))?;
    let parent_bootinfo_phys = pa & !(LOW_USER_BLOCK_SIZE - 1);
    let header = unsafe {
        &*(crate::arch::aarch64::paging::phys_to_virt(parent_bootinfo_phys)
            as *const abi::bootinfo::ExoAbiHeaderV1)
    };
    let length = header.bootinfo_len as usize;
    if length < core::mem::size_of::<abi::bootinfo::ExoAbiHeaderV1>()
        || length > LOW_USER_BLOCK_SIZE as usize
    {
        return Err(BootInfoCopyFailureV1::at(Site::BootinfoLength, EINVAL));
    }
    let storage = crate::arch::aarch64::paging::alloc_user_bootinfo_block_2m_typed()
        .ok_or_else(|| BootInfoCopyFailureV1::at(Site::BootinfoAllocation, ENOMEM))?;
    let physical = storage.physical_start();
    unsafe {
        core::ptr::copy_nonoverlapping(
            crate::arch::aarch64::paging::phys_to_virt(parent_bootinfo_phys),
            crate::arch::aarch64::paging::phys_to_virt(physical),
            LOW_USER_BLOCK_SIZE as usize,
        );
    }
    drop(parent_authority);
    let digest = match crate::arch::aarch64::paging::unpublished_bootinfo_content_digest_v1(
        &storage, length,
    ) {
        Ok(digest) => digest,
        Err(error) => {
            storage.reclaim_exact();
            return Err(BootInfoCopyFailureV1 {
                site: Site::BootinfoDigest,
                errno: EBUSY,
                seal: Some(error),
            });
        }
    };
    if let Err((error, storage)) =
        child_tables.seal_bootinfo_exact(child_pid, storage, length, digest)
    {
        storage.reclaim_exact();
        return Err(BootInfoCopyFailureV1 {
            site: Site::BootinfoSeal,
            errno: EBUSY,
            seal: Some(error),
        });
    }
    Ok(physical)
}

#[cfg(any(test, kagiroi_linux_personality_active))]
pub(crate) fn copy_bootinfo_for_image_replacement_exact(
    pid: u32,
    tables: &mut crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1,
) -> Result<u64, Errno> {
    copy_bootinfo_to_unpublished_root_exact(pid, pid, tables).map_err(|error| error.errno)
}

#[cfg(any(test, kagiroi_linux_personality_active))]
fn clone_bootinfo_mapping(
    parent_pid: u32,
    attempt: &mut fork_rejection::Attempt<'_>,
    child_pid: u32,
    child_tables: &mut crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1,
) -> Result<u64, Errno> {
    copy_bootinfo_to_unpublished_root_exact(parent_pid, child_pid, child_tables).map_err(|error| {
        if let Some(seal) = error.seal {
            fork_bootinfo_rejection(attempt, error.site, seal);
        } else if error.site == abi::fork_rejection::Site::BootinfoAllocation {
            attempt.allocation(
                error.site,
                error.errno,
                abi::fork_rejection::Context::request(1, LOW_USER_BLOCK_SIZE as usize),
            );
        } else if error.site == abi::fork_rejection::Site::BootinfoAuthority {
            attempt.errno(error.site, error.errno, abi::fork_rejection::Context::NONE);
        } else {
            attempt.predicate(error.site, error.errno, abi::fork_rejection::Context::NONE);
        }
        error.errno
    })
}

#[cfg(any(test, kagiroi_linux_personality_active))]
fn present_page_differs_from_file(parent_pa: u64, fill: FilePageFill) -> bool {
    let page = unsafe {
        core::slice::from_raw_parts(
            crate::arch::aarch64::paging::phys_to_virt(parent_pa) as *const u8,
            PAGE_SIZE as usize,
        )
    };
    page_bytes_differs_from_file(page, fill)
}

#[cfg(any(test, kagiroi_linux_personality_active))]
fn present_page_is_all_zero(parent_pa: u64) -> bool {
    let page = unsafe {
        core::slice::from_raw_parts(
            crate::arch::aarch64::paging::phys_to_virt(parent_pa) as *const u8,
            PAGE_SIZE as usize,
        )
    };
    page_bytes_are_all_zero(page)
}

#[cfg(any(test, kagiroi_linux_personality_active))]
fn page_bytes_differs_from_file(page: &[u8], fill: FilePageFill) -> bool {
    let src = unsafe { core::slice::from_raw_parts(fill.src_ptr, fill.copy_len) };
    crate::memory::image_copy::page_bytes_differs_from_file(page, src)
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Copy-on-write build of an A4.2 clone child into the exact PID captured
/// with the parent.
pub(crate) fn fork_copy_into_clone_child(
    parent_pid: u32,
    clone_child: crate::proc::ProcCloneChildPidReservationV1<'static>,
    attempt: &mut fork_rejection::Attempt<'_>,
    shared: &ForkSharedAllocatorBindingsV1<'_>,
    entry: u64,
    stack: u64,
    work: &mut abi::image_replacement_timing::ForkWork,
) -> Result<crate::proc::FreshProcAddressSpacePublishedOwnedV1, Errno> {
    let _mmio_inheritance = prepare_endpoint_mmio_inheritance_v1(parent_pid).map_err(|error| {
        attempt.errno(
            abi::fork_rejection::Site::EndpointInheritance,
            error,
            abi::fork_rejection::Context::NONE,
        )
    })?;
    let unpublished =
        unsafe { crate::arch::aarch64::alloc_user_pagetables() }.ok_or_else(|| {
            attempt.allocation(
                abi::fork_rejection::Site::PageTables,
                ENOMEM,
                abi::fork_rejection::Context::NONE,
            )
        })?;
    let tables = unpublished.tables();
    let child_entry = crate::proc::ProcEntry {
        cr3_phys: tables.l0_phys,
        entry,
        stack,
        l2_low_phys: tables.l2_low_phys,
        l2_userhi_phys: tables.l2_userhi_phys,
        l2_userhi13_phys: tables.l2_userhi13_phys,
        l2_private_phys: tables.l2_private_phys,
        creation_phase: abi::proc::ENV_CREATION_PHASE_CREATING,
        ..crate::proc::ProcEntry::new()
    };
    let building = crate::proc::reserve_fresh_proc_address_space_build_for_clone_child(
        clone_child,
        child_entry,
        unpublished,
    );
    let mut building = building.map_err(|error| {
        crate::proc::record_fork_publication_rejection(
            Some(attempt),
            abi::fork_rejection::Site::BuildReservation,
            &error,
        );
        EBUSY
    })?;
    let child_pid = building.pid();
    attempt.child(child_pid);
    let child_tables = building.unpublished_user_tables_mut().map_err(|error| {
        crate::proc::record_fork_publication_rejection(
            Some(attempt),
            abi::fork_rejection::Site::BuildTables,
            &error,
        );
        EBUSY
    })?;
    clone_bootinfo_mapping(parent_pid, attempt, child_pid, child_tables)?;
    let identity = building.unpublished_generation_identity().ok_or_else(|| {
        attempt.predicate(
            abi::fork_rejection::Site::BuildIdentity,
            EBUSY,
            abi::fork_rejection::Context::NONE,
        )
    })?;
    attempt.root(identity.root(), identity.root_generation());
    let child_tables = building.unpublished_user_tables_mut().map_err(|error| {
        crate::proc::record_fork_publication_rejection(
            Some(attempt),
            abi::fork_rejection::Site::BuildTables,
            &error,
        );
        EBUSY
    })?;
    work.mark(
        abi::image_replacement_timing::ForkMilestone::MemoryEnter,
        crate::proc::image_replacement_observer::timing::counter(),
    );
    let memory_result = prepare_aarch_unpublished_fork_memory(
        parent_pid,
        attempt,
        shared,
        identity,
        child_tables,
        work,
    );
    work.mark(
        abi::image_replacement_timing::ForkMilestone::MemoryReturned,
        crate::proc::image_replacement_observer::timing::counter(),
    );
    let memory = memory_result?;
    crate::proc::publish_fresh_proc_address_space_generation_exact(building, memory, Some(attempt))
        .map_err(|_| EBUSY)
}

/// Read only the caller's registered userspace mapping metadata.
#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn current_user_regions() -> Result<Vec<UserRegionInfo>, Errno> {
    let pid = crate::proc::current_pid().ok_or(EINVAL)?;
    let table = PROC_MEM.lock();
    let owner = shared_owner_for_pid(pid);
    if !proc_mem_cohort_is_visible_exact(owner) {
        return Err(EPERM);
    }
    let record = table
        .slots
        .get(crate::proc::pid_index(owner))
        .and_then(Option::as_ref)
        .ok_or(EINVAL)?;
    record.user_regions(crate::arch::aarch64::paging::is_user_leaf_uva)
}

/// Check the current task's exact address-space record without creating a VMA.
#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn current_private_futex_word(addr: u64) -> bool {
    let Some(pid) = crate::proc::current_pid() else {
        return false;
    };
    let table = PROC_MEM.lock();
    let owner = shared_owner_for_pid(pid);
    proc_mem_cohort_is_visible_exact(owner)
        && crate::arch::aarch64::paging::is_user_leaf_uva(addr)
        && table
            .slots
            .get(crate::proc::pid_index(owner))
            .and_then(Option::as_ref)
            .is_some_and(|record| record.has_private_futex_word(addr))
}

pub fn mmap_region_info(pid: u32, addr: u64) -> Option<MmapRegionInfo> {
    let mut table = PROC_MEM.lock();
    let record = table.ensure(pid)?;
    let vma = record.find_vma(addr)?;
    Some(MmapRegionInfo {
        start: vma.start,
        len: vma.len,
        prot: vma.prot,
        flags: vma.flags,
        zero_fill_on_discard: vma.zero_fill_on_discard,
    })
}

pub fn range_is_mapped(pid: u32, addr: u64, len: usize) -> bool {
    if len == 0 {
        return false;
    }
    let mut table = PROC_MEM.lock();
    let Some(record) = table.ensure(pid) else {
        return false;
    };
    record.range_is_mapped(addr, len)
}

/// No mapping and no program break page lies in the range.
pub fn range_is_vacant(pid: u32, addr: u64, len: usize) -> bool {
    if len == 0 {
        return false;
    }
    let mut table = PROC_MEM.lock();
    let Some(record) = table.ensure(pid) else {
        return false;
    };
    record.range_is_vacant(addr, len)
}
