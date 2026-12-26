use crate::arch::aarch64::paging::{
    PAGE, PageTable, TABLE, observe_user_mapping_for_lease, phys_to_virt, read_ttbr0, ttbr_base,
};

use crate::memory::mapping_lease::{MappingLeaseKernelError, MappingLeasePageObservation};
use crate::proc::current_pid;

mod route;

// Selecting the installed-root path avoids asking a retired ambient process
// for TTBR restore authority. The copy implementation below still validates
// the full explicit target and acquires all real access/mapping/Proc guards.
fn target_uses_installed_root(pid: u32) -> bool {
    crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(pid)
        .is_some_and(|identity| {
            route::target_uses_installed_root(
                pid,
                identity.pid,
                identity.root,
                identity.address_revision,
                ttbr_base(unsafe { read_ttbr0() }),
            )
        })
}

/// Keep the exact target translation installed for an entire copy operation,
/// including any no-fault commit that uses a previously prepared output.
pub(crate) fn with_user_copy_root<R>(pid: u32, operation: impl FnOnce() -> R) -> Result<R, isize> {
    if target_uses_installed_root(pid) {
        Ok(operation())
    } else {
        super::context::with_ttbr0_for_pid(pid, operation)
    }
}

#[inline(always)]
fn untag_user_addr(addr: u64) -> u64 {
    // AArch64 TBI0: bits [63:56] are ignored for user address translation.
    addr & 0x00FF_FFFF_FFFF_FFFFu64
}

fn is_canonical_low_addr(addr: u64) -> bool {
    let addr = untag_user_addr(addr);
    (addr & 0xFFFF_8000_0000_0000u64) == 0
}

#[inline(always)]
pub(crate) fn validate_user_range(addr: u64, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    let addr = untag_user_addr(addr);
    if !is_canonical_low_addr(addr) {
        return false;
    }
    let end = match addr.checked_add(len as u64 - 1) {
        Some(v) => v,
        None => return false,
    };
    is_canonical_low_addr(end)
}

pub(crate) fn copy_bytes_from_user(src_uva: u64, buf: &mut [u8]) -> Result<(), ()> {
    copy_bytes_from_user_impl(src_uva, buf, None)
}

/// `copy_bytes_from_user` that keeps why it failed, so the caller can repeat
/// a copy other cores only made unavailable for a moment.
pub(crate) fn copy_bytes_from_user_classified(
    src_uva: u64,
    buf: &mut [u8],
) -> Result<(), UserCopyFailureV1> {
    copy_bytes_from_user_detailed(src_uva, buf, None)
}

/// `copy_bytes_to_user` that keeps why it failed (see above).
pub(crate) fn copy_bytes_to_user_classified(
    dst_uva: u64,
    bytes: &[u8],
) -> Result<(), UserCopyFailureV1> {
    copy_bytes_to_user_detailed(dst_uva, bytes, None, UserCopyAdmissionV1::Nonwaiting)
}

/// Borrow real exclusive address/mapping/Proc custody already captured before
/// capability locks. The caller prepares any faults before capturing it. Every
/// page must be writable normal RAM before the first output effect; this body
/// never faults, changes TTBR or acquires another MappingLease guard.
pub(crate) fn copy_bytes_to_user_with_mutation(
    authority: &crate::memory::proc_mem::ExactPageTableMutationAuthorityV1,
    start: u64,
    bytes: &[u8],
) -> Result<(), ()> {
    if bytes.is_empty() {
        return Ok(());
    }
    let start = untag_user_addr(start);
    let len = u64::try_from(bytes.len()).map_err(|_| ())?;
    if !validate_user_range(start, bytes.len()) || !authority.permits(authority.pid(), start, len) {
        return Err(());
    }
    let root = authority.root();
    let mut checked = 0usize;
    while checked < bytes.len() {
        let va = start.checked_add(checked as u64).ok_or(())?;
        let (_, permissions) =
            crate::arch::aarch64::paging::observe_user_ram_mapping_for_copy(root, va).ok_or(())?;
        if permissions & abi::mapping_lease::MAPPING_LEASE_PERM_WRITE == 0 {
            return Err(());
        }
        checked = checked
            .checked_add(core::cmp::min(
                bytes.len() - checked,
                4096 - (va & 4095) as usize,
            ))
            .ok_or(())?;
    }
    if !authority.revalidate() {
        return Err(());
    }
    output::copy_bytes_to_pinned_user_root(root, start, bytes)
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Read-only, exact address custody for a bounded caller's input preparation.
/// Acquire before CapTable/resource-local locks and borrow for every read.
/// No TTBR change, page fault, mapping mutation or second MappingLease lock is
/// permitted during these copies. This owns address lifetime, not capability
/// authorization; the caller must separately authenticate before using bytes.
#[must_use]
pub(crate) struct PreparedUserReadAddressSpaceV1 {
    // Reverse release: Proc pin -> Mapping -> ExecutionUserAccess reader.
    pinned_tables: super::context::PinnedUserPageTablesV1,
    // Shared: these copies read user pages and never change a registry row.
    // The ExecutionUserAccess reader below excludes this root's mutators.
    mapping: crate::memory::mapping_lease::AddressSpaceSharedMutationGuard,
    user_access: crate::sched::PreparedExecutionUserAccessReaderV1,
    identity: crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1,
    incarnation: u64,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl PreparedUserReadAddressSpaceV1 {
    pub(crate) fn capture(pid: u32) -> Result<Self, ()> {
        let identity =
            crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(pid)
                .ok_or(())?;
        let (root, incarnation) =
            crate::memory::mapping_lease::execution_address_identity_for_pid(pid).ok_or(())?;
        if pid == 0
            || identity.pid != pid
            || identity.root == 0
            || identity.root != root
            || identity.address_revision == 0
            || incarnation == 0
        {
            return Err(());
        }
        let user_access = crate::sched::prepare_execution_user_access_reader(
            pid,
            root,
            incarnation,
            identity.address_revision,
        )?;
        let mapping = crate::memory::mapping_lease::acquire_shared_mutation_guard_for_root(root)
            .map_err(|_| ())?;
        let pinned_tables = super::context::pin_user_page_tables_for_pid(pid).ok_or(())?;
        let owner = Self {
            pinned_tables,
            mapping,
            user_access,
            identity,
            incarnation,
        };
        if !owner.matches_address(pid, root, identity.address_revision) {
            return Err(());
        }
        Ok(owner)
    }

    pub(crate) fn matches_address(&self, pid: u32, root: u64, revision: u64) -> bool {
        self.identity.pid == pid
            && self.identity.root == root
            && self.identity.address_revision == revision
            && self.pinned_tables.pid() == pid
            && self.pinned_tables.address_revision() == revision
            && ttbr_base(self.pinned_tables.tables().l0_phys) == root
            && self.pinned_tables.revalidate()
            && crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(pid)
                == Some(self.identity)
            && crate::memory::mapping_lease::execution_address_identity_for_pid(pid)
                == Some((root, self.incarnation))
            && self
                .user_access
                .matches_exact(pid, root, self.incarnation, revision)
    }

    pub(crate) fn copy_existing(&self, src: u64, out: &mut [u8]) -> Result<(), ()> {
        if out.is_empty() {
            return Ok(());
        }
        let src = untag_user_addr(src);
        let len = u64::try_from(out.len()).map_err(|_| ())?;
        let root = self.identity.root;
        if !validate_user_range(src, out.len())
            || !self.matches_address(self.identity.pid, root, self.identity.address_revision)
            || !self.mapping.allows_existing_copy(root, src, len)
        {
            return Err(());
        }
        // Validate every page as real normal RAM before any output is touched.
        let mut checked = 0usize;
        while checked < out.len() {
            let va = src.checked_add(checked as u64).ok_or(())?;
            let (_, permissions) =
                crate::arch::aarch64::paging::observe_user_ram_mapping_for_copy(root, va)
                    .ok_or(())?;
            if permissions & abi::mapping_lease::MAPPING_LEASE_PERM_READ == 0 {
                return Err(());
            }
            checked = checked
                .checked_add(core::cmp::min(
                    out.len() - checked,
                    4096 - (va & 4095) as usize,
                ))
                .ok_or(())?;
        }
        let mut copied = 0usize;
        while copied < out.len() {
            let va = src.checked_add(copied as u64).ok_or(())?;
            let (pa, permissions) =
                crate::arch::aarch64::paging::observe_user_mapping_for_lease(root, va).ok_or(())?;
            if permissions & abi::mapping_lease::MAPPING_LEASE_PERM_READ == 0 {
                return Err(());
            }
            let take = core::cmp::min(out.len() - copied, 4096 - (va & 4095) as usize);
            unsafe {
                core::ptr::copy_nonoverlapping(
                    phys_to_virt(pa) as *const u8,
                    out.as_mut_ptr().add(copied),
                    take,
                );
            }
            copied = copied.checked_add(take).ok_or(())?;
        }
        Ok(())
    }
}

/// A value carried by the failing copy, never a per-core last-error slot.
/// Missing target fields stay zero; the reporter does not look them up later.
#[derive(Clone, Copy)]
pub(crate) struct UserCopyFailureV1 {
    #[cfg(any(test, kagiroi_linux_personality_active))]
    reason: u64,
    #[cfg(any(test, kagiroi_linux_personality_active))]
    detail: u64,
    pid: u32,
    root: u64,
    incarnation: u64,
    revision: u64,
    pre_copy_admission_closed: bool,
    pre_copy_scope_unavailable: bool,
    nonwaiting_prefault_access_contended: bool,
}

impl UserCopyFailureV1 {
    fn new(_reason: u64, pid: u32) -> Self {
        Self {
            #[cfg(any(test, kagiroi_linux_personality_active))]
            reason: _reason,
            #[cfg(any(test, kagiroi_linux_personality_active))]
            detail: 0,
            pid,
            root: 0,
            incarnation: 0,
            revision: 0,
            pre_copy_admission_closed: false,
            pre_copy_scope_unavailable: false,
            nonwaiting_prefault_access_contended: false,
        }
    }
    fn target(mut self, root: u64, incarnation: u64, revision: u64) -> Self {
        self.root = root;
        self.incarnation = incarnation;
        self.revision = revision;
        self
    }
    pub(crate) fn is_pre_copy_admission_unavailable(self) -> bool {
        self.pre_copy_admission_closed || self.pre_copy_scope_unavailable
    }
    pub(crate) fn prefault_access_contended_for(self, pid: u32) -> bool {
        self.pid == pid && self.nonwaiting_prefault_access_contended
    }
    #[cfg(any(test, kagiroi_linux_personality_active))]
    /// A page of this copy could not be prepared only because other cores
    /// were using the target's address space. No page was refused and no
    /// byte was copied. The identity is the address space a repeated copy
    /// would use now, in the form `pre_copy_admission_identity` reports.
    pub(crate) fn prefault_access_contended_identity(self) -> Option<(u32, u64, u64, u64)> {
        if !self.nonwaiting_prefault_access_contended {
            return None;
        }
        let proc_identity =
            crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(
                self.pid,
            )?;
        let (root, incarnation) =
            crate::memory::mapping_lease::execution_address_identity_for_pid(self.pid)?;
        (proc_identity.pid == self.pid && ttbr_base(proc_identity.root) == root).then_some((
            self.pid,
            root,
            incarnation,
            proc_identity.address_revision,
        ))
    }
    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(crate) fn is_pre_copy_scope_unavailable(self) -> bool {
        self.pre_copy_scope_unavailable
    }
    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(crate) fn pre_copy_admission_identity(self) -> Option<(u32, u64, u64, u64)> {
        (self.pre_copy_admission_closed
            && self.pid != 0
            && self.root != 0
            && self.incarnation != 0
            && self.revision != 0)
            .then_some((self.pid, self.root, self.incarnation, self.revision))
    }
    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(crate) fn record_external_efault(self, site: abi::execution_rejection::Site) {
        crate::proc::image_replacement_observer::timing::execution_rejection(self.record(site));
    }
    #[cfg(any(test, kagiroi_linux_personality_active))]
    /// Same record with the Linux syscall number as detail1.
    pub(crate) fn record_external_efault_for_syscall(
        self,
        site: abi::execution_rejection::Site,
        nr: usize,
    ) {
        crate::proc::image_replacement_observer::timing::execution_rejection(
            self.record(site).value(13, nr as u64),
        );
    }
    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(crate) fn record(
        self,
        site: abi::execution_rejection::Site,
    ) -> abi::execution_rejection::Record {
        abi::execution_rejection::Record::new(
            site,
            self.reason,
            crate::sched::arch::current_core_id(),
        )
        .identity(self.pid, self.root, self.incarnation, self.revision)
        .value(12, self.detail)
        .value(14, (-abi::errno::EFAULT as i64) as u64)
    }
}

/// A copy only needs the registry to stay as it is, so an immediate copy and
/// a prepared write share the MappingLease locks with copies and faults of
/// other address spaces. An output that binds a lease or moves its guard into
/// a registry owner keeps the exclusive guard.
enum UserCopyMappingHoldV1 {
    Exclusive(crate::memory::mapping_lease::AddressSpaceMutationGuard),
    // Held for its release only.
    Shared {
        _guard: crate::memory::mapping_lease::AddressSpaceSharedMutationGuard,
    },
}

impl UserCopyMappingHoldV1 {
    /// A lease is bound under the exclusive guard only; a shared hold cannot
    /// change a registry row and reports Busy.
    fn bind_and_publish<F, P>(
        &mut self,
        pid: u32,
        request: abi::mapping_lease::MappingLeaseBindRequestV1,
        ranges: &[abi::mapping_lease::MappingLeaseRangeV1],
        span_capacity: usize,
        observe: F,
        publish: P,
    ) -> Result<(), MappingLeaseKernelError>
    where
        F: FnMut(u64, u64) -> Option<MappingLeasePageObservation>,
        P: FnMut(
            &abi::mapping_lease::MappingLeaseReceiptV1,
            &[abi::mapping_lease::MappingLeasePhysicalSpanV1],
        ) -> Result<(), ()>,
    {
        match self {
            Self::Exclusive(guard) => {
                guard.bind_and_publish(pid, request, ranges, span_capacity, observe, publish)
            }
            Self::Shared { .. } => Err(MappingLeaseKernelError::Busy),
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum UserCopyMappingKindV1 {
    Exclusive,
    Shared,
}

#[must_use = "user-copy custody must cover the complete no-fault copy pass"]
struct UserCopyAddressCustodyV1 {
    // Acquisition order is ExecutionUserAccess reader -> MappingLease -> Proc
    // pin. Field order is the exact reverse release order.
    pinned_tables: super::context::PinnedUserPageTablesV1,
    _mapping: UserCopyMappingHoldV1,
    _user_access: crate::sched::PreparedExecutionUserAccessReaderV1,
    pid: u32,
    root: u64,
    address_space_incarnation: u64,
    address_revision: u64,
    start: u64,
    len: usize,
    // Used only by the immediate read. Suspending operations and prepared
    // output users continue to translate at their individual copy boundary.
    contiguous_input: Option<u64>,
    write: bool,
}

#[derive(Clone, Copy)]
enum UserCopyAdmissionV1 {
    Nonwaiting,
    // The caller has audited its prefix: no writer-completion resource is
    // retained. This affects the pre-copy reader acquisition and, for a copy
    // into the calling thread's own address space, its prefault.
    ExactWriter,
}

impl UserCopyAddressCustodyV1 {
    // One acquisition covers the two discontiguous sys605 outputs. Never
    // acquire a second custody while the first holds MappingLease.
    fn capture(pid: u32, ranges: &[(u64, usize)], write: bool) -> Result<Self, ()> {
        Self::capture_detailed(
            pid,
            ranges,
            write,
            UserCopyAdmissionV1::Nonwaiting,
            UserCopyMappingKindV1::Exclusive,
        )
        .map_err(|_| ())
    }

    fn capture_detailed(
        pid: u32,
        ranges: &[(u64, usize)],
        write: bool,
        admission: UserCopyAdmissionV1,
        mapping_kind: UserCopyMappingKindV1,
    ) -> Result<Self, UserCopyFailureV1> {
        if pid == 0
            || ranges.is_empty()
            || ranges.len() > 1026
            || (matches!(mapping_kind, UserCopyMappingKindV1::Exclusive) && ranges.len() > 2)
        {
            return Err(UserCopyFailureV1::new(1, pid));
        }
        for &(start, len) in ranges {
            if len == 0 || start != untag_user_addr(start) || !validate_user_range(start, len) {
                return Err(UserCopyFailureV1::new(1, pid));
            }
        }
        let (start, len) = ranges[0];
        let root = ttbr_base(unsafe { read_ttbr0() });
        let proc_identity =
            crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(pid)
                .ok_or_else(|| UserCopyFailureV1::new(2, pid))?;
        let (mapping_root, address_space_incarnation) =
            crate::memory::mapping_lease::execution_address_identity_for_pid(pid)
                .ok_or_else(|| UserCopyFailureV1::new(2, pid))?;
        let proc_root = ttbr_base(proc_identity.root);
        if root == 0
            || proc_root != root
            || mapping_root != root
            || proc_identity.address_revision == 0
            || address_space_incarnation == 0
        {
            return Err(UserCopyFailureV1::new(3, pid));
        }
        let failure = |reason| {
            UserCopyFailureV1::new(reason, pid).target(
                root,
                address_space_incarnation,
                proc_identity.address_revision,
            )
        };
        let user_access = match admission {
            UserCopyAdmissionV1::Nonwaiting => {
                crate::sched::prepare_execution_user_access_reader_detailed(
                    pid,
                    root,
                    address_space_incarnation,
                    proc_identity.address_revision,
                )
            }
            UserCopyAdmissionV1::ExactWriter => {
                crate::sched::prepare_execution_user_access_quiescent_reader(
                    pid,
                    root,
                    address_space_incarnation,
                    proc_identity.address_revision,
                )
            }
        }
        .map_err(|error| UserCopyFailureV1 {
            #[cfg(any(test, kagiroi_linux_personality_active))]
            detail: error.diagnostic_code(),
            pre_copy_admission_closed: error.is_temporarily_closed(),
            ..failure(4)
        })?;
        let mapping = match mapping_kind {
            UserCopyMappingKindV1::Exclusive => {
                let mut intervals = [(0u64, 0u64); 2];
                for (dst, &(start, len)) in intervals.iter_mut().zip(ranges) {
                    *dst = (start, len as u64);
                }
                UserCopyMappingHoldV1::Exclusive(
                    crate::memory::mapping_lease::acquire_mutation_guard_for_root(
                        root,
                        &intervals[..ranges.len()],
                    )
                    .map_err(|_| failure(5))?,
                )
            }
            UserCopyMappingKindV1::Shared => {
                let shared =
                    crate::memory::mapping_lease::acquire_shared_mutation_guard_for_root(root)
                        .map_err(|_| failure(5))?;
                if ranges
                    .iter()
                    .any(|&(start, len)| !shared.allows_existing_copy(root, start, len as u64))
                {
                    return Err(failure(5));
                }
                UserCopyMappingHoldV1::Shared { _guard: shared }
            }
        };
        let pinned_tables =
            super::context::pin_user_page_tables_for_pid(pid).ok_or_else(|| failure(6))?;
        if ttbr_base(pinned_tables.tables().l0_phys) != root
            || pinned_tables.address_revision() != proc_identity.address_revision
            || !pinned_tables.revalidate()
            || ttbr_base(unsafe { read_ttbr0() }) != root
            || crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(pid)
                != Some(proc_identity)
            || crate::memory::mapping_lease::execution_address_identity_for_pid(pid)
                != Some((root, address_space_incarnation))
            || !user_access.matches_exact(
                pid,
                root,
                address_space_incarnation,
                proc_identity.address_revision,
            )
        {
            return Err(failure(7));
        }
        let mut contiguous_input = None;
        for &(start, len) in ranges {
            let mut offset = 0usize;
            while offset < len {
                let uva = start.checked_add(offset as u64).ok_or_else(|| failure(8))?;
                let (physical, permissions) =
                    crate::arch::aarch64::paging::observe_user_ram_mapping_for_copy(root, uva)
                        .ok_or_else(|| failure(8))?;
                let required = if write {
                    abi::mapping_lease::MAPPING_LEASE_PERM_WRITE
                } else {
                    abi::mapping_lease::MAPPING_LEASE_PERM_READ
                };
                if permissions & required == 0 {
                    return Err(failure(9));
                }
                if !write && ranges.len() == 1 {
                    contiguous_input =
                        route::contiguous_physical_start(contiguous_input, offset, physical);
                }
                let page_offset = (uva & 0xfff) as usize;
                offset = offset
                    .checked_add(core::cmp::min(len - offset, 0x1000usize - page_offset))
                    .ok_or_else(|| failure(8))?;
            }
        }
        Ok(Self {
            pinned_tables,
            _mapping: mapping,
            _user_access: user_access,
            pid,
            root,
            address_space_incarnation,
            address_revision: proc_identity.address_revision,
            start,
            len,
            contiguous_input,
            write,
        })
    }

    fn revalidate(&self) -> bool {
        self.pid != 0
            && self.root != 0
            && self.address_space_incarnation != 0
            && self.address_revision != 0
            && ttbr_base(unsafe { read_ttbr0() }) == self.root
            && self.pinned_tables.pid() == self.pid
            && self.pinned_tables.address_revision() == self.address_revision
            && self.pinned_tables.revalidate()
            && crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(
                self.pid,
            )
            .is_some_and(|identity| {
                identity.pid == self.pid
                    && ttbr_base(identity.root) == self.root
                    && identity.address_revision == self.address_revision
            })
            && crate::memory::mapping_lease::execution_address_identity_for_pid(self.pid)
                == Some((self.root, self.address_space_incarnation))
            && self._user_access.matches_exact(
                self.pid,
                self.root,
                self.address_space_incarnation,
                self.address_revision,
            )
    }

    fn copy_from_user(&self, out: &mut [u8]) -> Result<(), ()> {
        if self.write || out.len() != self.len || !self.revalidate() {
            return Err(());
        }
        let mut copied = 0usize;
        while copied < out.len() {
            let uva = self.start.checked_add(copied as u64).ok_or(())?;
            let pa = if let Some(physical) = self.contiguous_input {
                // All PTEs, including this page, were checked for readable RAM
                // under the same mapping guard and table pin we still own.
                physical.checked_add(copied as u64).ok_or(())?
            } else {
                let (pa, permissions) =
                    crate::arch::aarch64::paging::observe_user_mapping_for_lease(self.root, uva)
                        .ok_or(())?;
                if permissions & abi::mapping_lease::MAPPING_LEASE_PERM_READ == 0 {
                    return Err(());
                }
                pa
            };
            let page_offset = (uva & 0xfff) as usize;
            let chunk = core::cmp::min(out.len() - copied, 0x1000usize - page_offset);
            unsafe {
                core::ptr::copy_nonoverlapping(
                    phys_to_virt(pa) as *const u8,
                    out.as_mut_ptr().add(copied),
                    chunk,
                );
            }
            copied = copied.checked_add(chunk).ok_or(())?;
        }
        Ok(())
    }
}

mod endpoint_mmio_query_output;
mod mapping_lease_output;
mod output;
pub(crate) use endpoint_mmio_query_output::PreparedEndpointMmioQueryOutputV1;
pub(crate) use mapping_lease_output::prepare_mapping_lease_output;
pub(crate) use output::PreparedUserWriteV1;

pub(crate) fn prepare_user_write_range(
    dst_uva: u64,
    len: usize,
) -> Result<PreparedUserWriteV1, ()> {
    if len == 0 || !validate_user_range(dst_uva, len) {
        return Err(());
    }
    let pid = crate::proc::current_pid().ok_or(())?;
    prepare_user_write_range_for_pid(pid, dst_uva, len)
}

/// The target translation base must already be installed. The explicit PID
/// also binds fault resolution and copy custody when the ambient task differs.
pub(crate) fn prepare_user_write_range_for_pid(
    pid: u32,
    dst_uva: u64,
    len: usize,
) -> Result<PreparedUserWriteV1, ()> {
    prepare_user_write_range_for_pid_diagnostic(pid, dst_uva, len).map_err(|_| ())
}

pub(crate) fn prepare_user_write_range_for_pid_diagnostic(
    pid: u32,
    dst_uva: u64,
    len: usize,
) -> Result<PreparedUserWriteV1, UserCopyFailureV1> {
    prepare_user_write_with_admission(Some(pid), dst_uva, len, UserCopyAdmissionV1::Nonwaiting)
}

/// Prepare a known-size syscall result before taking the resource lock.
pub(crate) fn prepare_unlocked_user_write(
    dst_uva: u64,
    len: usize,
) -> Result<PreparedUserWriteV1, UserCopyFailureV1> {
    prepare_user_write_with_admission(None, dst_uva, len, UserCopyAdmissionV1::ExactWriter)
}

fn prepare_user_write_with_admission(
    fault_pid: Option<u32>,
    dst_uva: u64,
    len: usize,
    admission: UserCopyAdmissionV1,
) -> Result<PreparedUserWriteV1, UserCopyFailureV1> {
    let pid = fault_pid
        .or_else(crate::proc::current_pid)
        .ok_or_else(|| UserCopyFailureV1::new(2, 0))?;
    if len == 0 || !validate_user_range(dst_uva, len) || !target_uses_installed_root(pid) {
        return Err(UserCopyFailureV1::new(1, pid));
    }
    prefault_user_write_range_for_pid(
        pid,
        dst_uva,
        len,
        own_copy_prefault_is_quiescent(admission, fault_pid),
    )?;
    UserCopyAddressCustodyV1::capture_detailed(
        pid,
        &[(untag_user_addr(dst_uva), len)],
        true,
        admission,
        UserCopyMappingKindV1::Shared,
    )
    .map(PreparedUserWriteV1)
}

pub(crate) fn prepare_initial_image_output(
    dst_uva: u64,
    len: usize,
) -> Result<crate::memory::mapping_lease::InitialImageOutputMappingOwnerV1, ()> {
    if len != core::mem::size_of::<abi::proc::BootstrapInitialImageDeliveryV1>()
        && len != core::mem::size_of::<abi::proc::EnvCreateResultV3>()
    {
        return Err(());
    }
    prepare_creation_boundary_output(dst_uva, len)
}

pub(crate) fn prepare_spawn_endpoint_output(
    dst_uva: u64,
) -> Result<crate::memory::mapping_lease::InitialImageOutputMappingOwnerV1, ()> {
    prepare_creation_boundary_output(
        dst_uva,
        core::mem::size_of::<abi::proc::SpawnEndpointLeaseV1>(),
    )
}

fn prepare_creation_boundary_output(
    dst_uva: u64,
    len: usize,
) -> Result<crate::memory::mapping_lease::InitialImageOutputMappingOwnerV1, ()> {
    use crate::memory::mapping_lease::{
        InitialImageOutputCaptureV1, InitialImageOutputMappingOwnerV1,
    };
    // This owner takes the guard itself into the registry, so it prepares
    // the same range with the exclusive lock instead of a shared write.
    if len == 0 || !validate_user_range(dst_uva, len) {
        return Err(());
    }
    let pid = crate::proc::current_pid().ok_or(())?;
    if !target_uses_installed_root(pid) {
        return Err(());
    }
    prefault_user_write_range_for_pid(pid, dst_uva, len, false).map_err(|_| ())?;
    let capture = UserCopyAddressCustodyV1::capture(pid, &[(untag_user_addr(dst_uva), len)], true)?;
    let UserCopyMappingHoldV1::Exclusive(mapping) = capture._mapping else {
        return Err(());
    };
    InitialImageOutputMappingOwnerV1::prepare(InitialImageOutputCaptureV1 {
        pinned_tables: capture.pinned_tables,
        mapping,
        user_access: capture._user_access,
        pid: capture.pid,
        root: capture.root,
        address_space_incarnation: capture.address_space_incarnation,
        address_revision: capture.address_revision,
        start: capture.start,
        len: capture.len,
    })
}

pub(crate) fn copy_bytes_from_user_for_pid(
    pid: u32,
    src_uva: u64,
    buf: &mut [u8],
) -> Result<(), ()> {
    with_user_copy_root(pid, || copy_bytes_from_user_impl(src_uva, buf, Some(pid)))
        .map_err(|_| ())?
}

fn copy_bytes_from_user_impl(
    src_uva: u64,
    buf: &mut [u8],
    fault_pid: Option<u32>,
) -> Result<(), ()> {
    copy_bytes_from_user_detailed(src_uva, buf, fault_pid).map_err(|_| ())
}

fn copy_bytes_from_user_detailed(
    src_uva: u64,
    buf: &mut [u8],
    fault_pid: Option<u32>,
) -> Result<(), UserCopyFailureV1> {
    copy_bytes_from_user_with_admission(src_uva, buf, fault_pid, UserCopyAdmissionV1::Nonwaiting)
}

fn copy_bytes_from_user_with_admission(
    src_uva: u64,
    buf: &mut [u8],
    fault_pid: Option<u32>,
    admission: UserCopyAdmissionV1,
) -> Result<(), UserCopyFailureV1> {
    if buf.is_empty() {
        return Ok(());
    }
    let src_uva = untag_user_addr(src_uva);
    if !validate_user_range(src_uva, buf.len()) {
        return Err(UserCopyFailureV1::new(1, fault_pid.unwrap_or(0)));
    }
    let pid = fault_pid
        .or_else(crate::proc::current_pid)
        .ok_or_else(|| UserCopyFailureV1::new(2, 0))?;
    let quiescent_prefault = own_copy_prefault_is_quiescent(admission, fault_pid);
    let mut prefaulted = 0usize;
    while prefaulted < buf.len() {
        let uva = src_uva
            .checked_add(prefaulted as u64)
            .ok_or_else(|| UserCopyFailureV1::new(10, pid))?;
        ensure_user_page_present_detailed(
            uva,
            false,
            buf.len() - prefaulted,
            pid,
            quiescent_prefault,
        )?;
        let page_off = (uva & 0xfff) as usize;
        prefaulted = prefaulted
            .checked_add(core::cmp::min(
                buf.len() - prefaulted,
                0x1000usize - page_off,
            ))
            .ok_or_else(|| UserCopyFailureV1::new(10, pid))?;
    }
    let custody = UserCopyAddressCustodyV1::capture_detailed(
        pid,
        &[(src_uva, buf.len())],
        false,
        admission,
        UserCopyMappingKindV1::Shared,
    )?;
    custody.copy_from_user(buf).map_err(|_| {
        UserCopyFailureV1::new(11, pid).target(
            custody.root,
            custody.address_space_incarnation,
            custody.address_revision,
        )
    })
}

pub(crate) fn copy_bytes_to_user(dst_uva: u64, bytes: &[u8]) -> Result<(), ()> {
    copy_bytes_to_user_impl(dst_uva, bytes, None)
}

pub(crate) fn prefault_user_write_range(dst_uva: u64, len: usize) -> Result<(), ()> {
    if len == 0 {
        return Ok(());
    }
    let pid = crate::proc::current_pid().ok_or(())?;
    prefault_user_write_range_for_pid(pid, dst_uva, len, false).map_err(|_| ())
}

fn prefault_user_write_range_for_pid(
    pid: u32,
    dst_uva: u64,
    len: usize,
    quiescent_prefault: bool,
) -> Result<(), UserCopyFailureV1> {
    let dst_uva = untag_user_addr(dst_uva);
    if !validate_user_range(dst_uva, len) || !target_uses_installed_root(pid) {
        return Err(UserCopyFailureV1::new(1, pid));
    }
    let mut offset = 0usize;
    while offset < len {
        let uva = dst_uva
            .checked_add(offset as u64)
            .ok_or_else(|| UserCopyFailureV1::new(10, pid))?;
        ensure_user_page_present_detailed(uva, true, len - offset, pid, quiescent_prefault)?;
        let root = ttbr_base(unsafe { read_ttbr0() });
        let (_, permissions) =
            crate::arch::aarch64::paging::observe_user_mapping_for_lease(root, uva)
                .ok_or_else(|| UserCopyFailureV1::new(8, pid))?;
        if permissions & abi::mapping_lease::MAPPING_LEASE_PERM_WRITE == 0 {
            return Err(UserCopyFailureV1::new(9, pid));
        }
        let page_offset = (uva & 0xFFF) as usize;
        offset = offset
            .checked_add(core::cmp::min(len - offset, 0x1000usize - page_offset))
            .ok_or_else(|| UserCopyFailureV1::new(10, pid))?;
    }
    Ok(())
}

pub(crate) fn copy_bytes_to_user_for_pid(pid: u32, dst_uva: u64, bytes: &[u8]) -> Result<(), ()> {
    with_user_copy_root(pid, || copy_bytes_to_user_impl(dst_uva, bytes, Some(pid)))
        .map_err(|_| ())?
}

fn copy_bytes_to_user_impl(dst_uva: u64, bytes: &[u8], fault_pid: Option<u32>) -> Result<(), ()> {
    copy_bytes_to_user_detailed(dst_uva, bytes, fault_pid, UserCopyAdmissionV1::Nonwaiting)
        .map_err(|_| ())
}

fn copy_bytes_to_user_detailed(
    dst_uva: u64,
    bytes: &[u8],
    fault_pid: Option<u32>,
    admission: UserCopyAdmissionV1,
) -> Result<(), UserCopyFailureV1> {
    if bytes.is_empty() {
        return Ok(());
    }
    let dst_uva = untag_user_addr(dst_uva);
    if !validate_user_range(dst_uva, bytes.len()) {
        return Err(UserCopyFailureV1::new(1, fault_pid.unwrap_or(0)));
    }
    let pid = fault_pid
        .or_else(crate::proc::current_pid)
        .ok_or_else(|| UserCopyFailureV1::new(2, 0))?;
    let quiescent_prefault = own_copy_prefault_is_quiescent(admission, fault_pid);
    let mut prefaulted = 0usize;
    while prefaulted < bytes.len() {
        let uva = dst_uva
            .checked_add(prefaulted as u64)
            .ok_or_else(|| UserCopyFailureV1::new(10, pid))?;
        ensure_user_page_present_detailed(
            uva,
            true,
            bytes.len() - prefaulted,
            pid,
            quiescent_prefault,
        )?;
        let page_off = (uva & 0xfff) as usize;
        prefaulted = prefaulted
            .checked_add(core::cmp::min(
                bytes.len() - prefaulted,
                0x1000usize - page_off,
            ))
            .ok_or_else(|| UserCopyFailureV1::new(10, pid))?;
    }
    let custody = UserCopyAddressCustodyV1::capture_detailed(
        pid,
        &[(dst_uva, bytes.len())],
        true,
        admission,
        UserCopyMappingKindV1::Shared,
    )?;
    custody.copy_to_user(bytes).map_err(|_| {
        UserCopyFailureV1::new(11, pid).target(
            custody.root,
            custody.address_space_incarnation,
            custody.address_revision,
        )
    })
}

/// Only the calling thread's own `ExactWriter` copy prefaults quiescently; a
/// copy with an explicit target pid (fresh or installed process) stays
/// nonwaiting.
fn own_copy_prefault_is_quiescent(admission: UserCopyAdmissionV1, fault_pid: Option<u32>) -> bool {
    matches!(admission, UserCopyAdmissionV1::ExactWriter) && fault_pid.is_none()
}

/// Stage-10 prefault with its refusal carried as the failure detail: bits
/// 0..8 the refusing fault site (0: the fault returned but the page is still
/// absent), 8..16 its authority site (0: none), 16..24 the prefault admission
/// (1: nonwaiting, 2: quiescent). Only the calling thread's own `ExactWriter`
/// copy is quiescent; foreign and fresh targets keep the nonwaiting fault.
fn ensure_user_page_present_detailed(
    uva: u64,
    write: bool,
    bytes: usize,
    pid: u32,
    quiescent: bool,
) -> Result<(), UserCopyFailureV1> {
    if walk_user_pte(uva).is_some() {
        return Ok(());
    }
    if write
        && bytes > 4096 - (uva as usize & 4095)
        && crate::memory::proc_mem::prefault_private_copy_window(pid, uva, bytes, quiescent).is_ok()
    {
        return Ok(());
    }
    let code = if write { 0b10 } else { 0 };
    let (_admission, faulted) = if quiescent {
        (
            2u64 << 16,
            crate::memory::proc_mem::handle_user_page_fault_for_quiescent_copy(pid, uva, code),
        )
    } else {
        (
            1u64 << 16,
            crate::memory::proc_mem::handle_user_page_fault(pid, uva, code),
        )
    };
    match faulted {
        Ok(()) if walk_user_pte(uva).is_some() => Ok(()),
        Ok(()) => Err(UserCopyFailureV1 {
            #[cfg(any(test, kagiroi_linux_personality_active))]
            detail: _admission,
            ..UserCopyFailureV1::new(10, pid)
        }),
        Err(failure) => Err(UserCopyFailureV1 {
            #[cfg(any(test, kagiroi_linux_personality_active))]
            detail: failure.site as u64
                | failure.authority_site.map_or(0, |site| site as u64) << 8
                | _admission,
            nonwaiting_prefault_access_contended: route::prefault_access_contended(
                quiescent,
                failure.site,
                failure.authority_site,
            ),
            ..UserCopyFailureV1::new(10, pid)
        }),
    }
}

pub(crate) fn walk_user_pte(va: u64) -> Option<(u64, u64)> {
    let va = untag_user_addr(va);
    if !is_canonical_low_addr(va) {
        return None;
    }
    const L1_BLOCK_ADDR_MASK: u64 = 0x0000_FFFF_C000_0000; // [47:30]
    const L2_BLOCK_ADDR_MASK: u64 = 0x0000_FFFF_FFE0_0000; // [47:21]
    const L3_PAGE_ADDR_MASK: u64 = 0x0000_FFFF_FFFF_F000; // [47:12]
    let l0_idx = ((va >> 39) & 0x1ff) as usize;
    let l1_idx = ((va >> 30) & 0x1ff) as usize;
    let l2_idx = ((va >> 21) & 0x1ff) as usize;
    let l3_idx = ((va >> 12) & 0x1ff) as usize;

    let l0_phys = ttbr_base(unsafe { read_ttbr0() });
    // Do not fallback to kernel L0 when TTBR0 is unset.
    // User copy must fail with EFAULT semantics instead of touching unrelated mappings.
    if l0_phys == 0 {
        return None;
    }
    let l0_ptr = phys_to_virt(l0_phys) as *const PageTable;
    let l0 = unsafe { &*l0_ptr };
    let l0e = l0.0[l0_idx];
    if (l0e & 0b11) != TABLE {
        return None;
    }
    let l1 = unsafe { &*(phys_to_virt(l0e & 0x0000_FFFF_FFFF_F000) as *const PageTable) };
    let l1e = l1.0[l1_idx];
    match l1e & 0b11 {
        0 => return None,
        0b01 => {
            let base = l1e & L1_BLOCK_ADDR_MASK;
            let pa = base + (va & ((1u64 << 30) - 1));
            return Some((l1e, pa));
        }
        0b11 => {}
        _ => return None,
    }

    let l2 = unsafe { &*(phys_to_virt(l1e & 0x0000_FFFF_FFFF_F000) as *const PageTable) };
    let l2e = l2.0[l2_idx];
    match l2e & 0b11 {
        0 => return None,
        0b01 => {
            let base = l2e & L2_BLOCK_ADDR_MASK;
            let pa = base + (va & ((1u64 << 21) - 1));
            return Some((l2e, pa));
        }
        0b11 => {}
        _ => return None,
    }

    let l3 = unsafe { &*(phys_to_virt(l2e & 0x0000_FFFF_FFFF_F000) as *const PageTable) };
    let l3e = l3.0[l3_idx];
    if (l3e & 0b11) != PAGE {
        return None;
    }
    let base = l3e & L3_PAGE_ADDR_MASK;
    let pa = base + (va & 0xFFF);
    Some((l3e, pa))
}

/// Only the caller that converts this exact result to EFAULT may publish it.
/// The caller must hold no resource needed by an exact address writer. The
/// permission/page checks and all byte effects remain in the same copy body.
pub(crate) fn copy_bytes_to_user_quiescent_diagnostic(
    dst: u64,
    bytes: &[u8],
) -> Result<(), UserCopyFailureV1> {
    copy_bytes_to_user_detailed(dst, bytes, None, UserCopyAdmissionV1::ExactWriter)
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Output into a still-CREATING generation held by its actual publication
/// owner. This lifetime pin cannot be revoked by a peer identity writer;
/// it is not a counted execution reader or a resource mutex. A shared root's
/// mapping writer does not need this fresh child's pin to finish. The caller
/// must release every other mutation/resource guard before entering here.
pub(crate) fn copy_bytes_to_fresh_process_quiescent_diagnostic(
    owner: &crate::proc::FreshProcAddressSpacePublishedOwnedV1,
    dst: u64,
    bytes: &[u8],
) -> Result<(), UserCopyFailureV1> {
    let pid = owner.pid();
    if !owner.revalidate_building() {
        return Err(UserCopyFailureV1::new(2, pid));
    }
    if target_uses_installed_root(pid) {
        return copy_bytes_to_user_detailed(
            dst,
            bytes,
            Some(pid),
            UserCopyAdmissionV1::ExactWriter,
        );
    }
    super::context::with_ttbr0_for_pid(pid, || {
        copy_bytes_to_user_detailed(dst, bytes, Some(pid), UserCopyAdmissionV1::ExactWriter)
    })
    .map_err(|code| UserCopyFailureV1 {
        detail: code as u64,
        pre_copy_scope_unavailable: true,
        ..UserCopyFailureV1::new(12, pid)
    })?
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// One store into a live process whose translation the caller installed
/// (`with_ttbr0_for_pid`), as the A4.2 clone build stores a TID into its
/// parked parent's memory from the endpoint's syscall. The reader admission
/// waits for an observed exact writer, so a sibling's concurrent mapping
/// change delays the store instead of failing it. Lock-free caller prefix
/// only, with the same exact-writer boundary as the fresh-process adapter.
pub(crate) fn copy_bytes_to_installed_process_quiescent_diagnostic(
    pid: u32,
    dst: u64,
    bytes: &[u8],
) -> Result<(), UserCopyFailureV1> {
    if !target_uses_installed_root(pid) {
        return Err(UserCopyFailureV1::new(1, pid));
    }
    copy_bytes_to_user_detailed(dst, bytes, Some(pid), UserCopyAdmissionV1::ExactWriter)
}

/// Audited lock-free input prefix only; it has the same exact-writer boundary
/// as the quiescent output adapter. No reader survives the completed copy.
pub(crate) fn copy_bytes_from_user_quiescent_diagnostic(
    src: u64,
    bytes: &mut [u8],
) -> Result<(), UserCopyFailureV1> {
    copy_bytes_from_user_with_admission(src, bytes, None, UserCopyAdmissionV1::ExactWriter)
}

#[cfg(any(test, kagiroi_linux_personality_active))]
pub(crate) fn copy_bytes_from_user_for_pid_diagnostic(
    pid: u32,
    src: u64,
    bytes: &mut [u8],
) -> Result<(), UserCopyFailureV1> {
    if target_uses_installed_root(pid) {
        return copy_bytes_from_user_detailed(src, bytes, Some(pid));
    }
    super::context::with_ttbr0_for_pid(pid, || copy_bytes_from_user_detailed(src, bytes, Some(pid)))
        .map_err(|code| UserCopyFailureV1 {
            detail: code as u64,
            pre_copy_scope_unavailable: true,
            ..UserCopyFailureV1::new(12, pid)
        })?
}
