use crate::sync::{Mutex, MutexGuard};
use abi::capability::{CapToken, Rights};
use abi::errno::{EACCES, EBUSY, EINVAL, ENOENT};
use abi::log::{
    LOG_SINK_CAPABILITY_FLAG_STRICT, LOG_SINK_CAPABILITY_REQUIRED_RIGHTS, LOG_SINK_GENERATION_MASK,
    LOG_SINK_ID_BITS, LogSinkCapabilityV1, STDOUT_RING_CAPACITY_OFFSET_V2,
    STDOUT_RING_CONS_OFFSET_V2, STDOUT_RING_DROPPED_OFFSET_V2, STDOUT_RING_FLAGS_OFFSET_V2,
    STDOUT_RING_HEADER_ALIGN_V2, STDOUT_RING_HEADER_BYTES_V2, STDOUT_RING_MAGIC_OFFSET_V2,
    STDOUT_RING_MAGIC_V2, STDOUT_RING_PROD_OFFSET_V2, STDOUT_RING_VERSION_OFFSET_V2,
    STDOUT_RING_VERSION_V2, log_sink_resource_id, stdout_ring_capacity_is_valid_v2,
    stdout_ring_producer_admits_wire_len_v2, stdout_ring_record_wire_len_v2,
};
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crate::cap::resid::ResId;
use crate::proc;

const PAGE_SIZE: usize = 4096;
const MAX_LOG_SINKS: usize = 8; // small and simple
const LEGACY_SINK_ID: usize = 1; // reserved for SYS_EXO_BIND_STDOUT
const MAX_LOG_SINK_PAGES: usize = 64; // enough for typical 256KiB rings
const LOG_SINK_RESERVED_UVA: u64 = u64::MAX;

static PROC_STDOUT_ROUTE: [AtomicU32; proc::MAX_ENVS] =
    [const { AtomicU32::new(0) }; proc::MAX_ENVS];
static PROC_STDOUT_SINK: [AtomicU32; proc::MAX_ENVS] =
    [const { AtomicU32::new(0) }; proc::MAX_ENVS];
static PROC_STDOUT_OWNER_PID: [AtomicU32; proc::MAX_ENVS] =
    [const { AtomicU32::new(0) }; proc::MAX_ENVS];

static DEFAULT_SINK_ID: AtomicU32 = AtomicU32::new(0);
static DEFAULT_SINK_LOCK: Mutex<()> = Mutex::new(());
static LOG_SINK_NEXT_HINT: AtomicU32 = AtomicU32::new((LEGACY_SINK_ID + 1) as u32);
static LOG_SINK_LOCKS: [Mutex<()>; MAX_LOG_SINKS] = [const { Mutex::new(()) }; MAX_LOG_SINKS];
static LOG_SINK_HDR_UVA: [AtomicU64; MAX_LOG_SINKS] = [const { AtomicU64::new(0) }; MAX_LOG_SINKS];
static LOG_SINK_BUF_UVA: [AtomicU64; MAX_LOG_SINKS] = [const { AtomicU64::new(0) }; MAX_LOG_SINKS];
static LOG_SINK_BUF_SIZE: [AtomicU32; MAX_LOG_SINKS] = [const { AtomicU32::new(0) }; MAX_LOG_SINKS];
static LOG_SINK_OWNER_L0: [AtomicU64; MAX_LOG_SINKS] = [const { AtomicU64::new(0) }; MAX_LOG_SINKS];
static LOG_SINK_OWNER_INCARNATION: [AtomicU64; MAX_LOG_SINKS] =
    [const { AtomicU64::new(0) }; MAX_LOG_SINKS];
static LOG_SINK_OWNER_PID: [AtomicU32; MAX_LOG_SINKS] =
    [const { AtomicU32::new(0) }; MAX_LOG_SINKS];
static LOG_SINK_GENERATION: [AtomicU32; MAX_LOG_SINKS] =
    [const { AtomicU32::new(0) }; MAX_LOG_SINKS];
const LOG_SINK_FREE: u32 = 0;
const LOG_SINK_RESERVED: u32 = 1;
const LOG_SINK_ACTIVE: u32 = 2;
const LOG_SINK_SEALED: u32 = 3;
const LOG_SINK_EXHAUSTED: u32 = 4;
const LOG_SINK_OPERATION_GATE_CLOSED: u32 = 1 << 31;
const LOG_SINK_OPERATION_COUNT_MASK: u32 = LOG_SINK_OPERATION_GATE_CLOSED - 1;
static LOG_SINK_LIFECYCLE: [AtomicU32; MAX_LOG_SINKS] =
    [const { AtomicU32::new(LOG_SINK_FREE) }; MAX_LOG_SINKS];
static LOG_SINK_ACTIVE_OPERATIONS: [AtomicU32; MAX_LOG_SINKS] =
    [const { AtomicU32::new(0) }; MAX_LOG_SINKS];
static LOG_SINK_FLAGS: [AtomicU32; MAX_LOG_SINKS] = [const { AtomicU32::new(0) }; MAX_LOG_SINKS];

#[inline(always)]
fn hdr_size() -> usize {
    STDOUT_RING_HEADER_BYTES_V2
}

#[inline(always)]
fn is_canonical_low_addr(addr: u64) -> bool {
    (addr & 0xFFFF_8000_0000_0000u64) == 0
}

fn log_sink_page_count(start: u64, len: usize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let page_offset = usize::try_from(start & (PAGE_SIZE as u64 - 1)).ok()?;
    Some(page_offset.checked_add(len)?.div_ceil(PAGE_SIZE))
}

fn log_sink_page_location(start: u64, len: usize, uva: u64) -> Option<(usize, u64)> {
    let offset = uva.checked_sub(start)?;
    if offset >= len as u64 {
        return None;
    }
    let first_page = start & !(PAGE_SIZE as u64 - 1);
    let from_first = uva.checked_sub(first_page)?;
    Some((
        usize::try_from(from_first / PAGE_SIZE as u64).ok()?,
        from_first & (PAGE_SIZE as u64 - 1),
    ))
}

#[inline]
fn next_sink_generation(previous: u32) -> Option<u32> {
    if previous >= LOG_SINK_GENERATION_MASK {
        None
    } else {
        Some(previous + 1)
    }
}

struct LogSinkOperationGuardV1 {
    sink_id: usize,
}

impl Drop for LogSinkOperationGuardV1 {
    fn drop(&mut self) {
        end_sink_operation(self.sink_id);
    }
}

fn end_sink_operation(sink_id: usize) {
    let prior = LOG_SINK_ACTIVE_OPERATIONS[sink_id].fetch_sub(1, Ordering::AcqRel);
    if prior & LOG_SINK_OPERATION_COUNT_MASK == 1
        && prior & LOG_SINK_OPERATION_GATE_CLOSED != 0
        && LOG_SINK_LIFECYCLE[sink_id].load(Ordering::Acquire) == LOG_SINK_SEALED
        && LOG_SINK_OWNER_PID[sink_id].load(Ordering::Acquire) == 0
    {
        LOG_SINK_ACTIVE_OPERATIONS[sink_id].store(0, Ordering::Release);
        let generation = LOG_SINK_GENERATION[sink_id].load(Ordering::Acquire);
        LOG_SINK_LIFECYCLE[sink_id].store(
            if generation >= LOG_SINK_GENERATION_MASK {
                LOG_SINK_EXHAUSTED
            } else {
                LOG_SINK_FREE
            },
            Ordering::Release,
        );
    }
}

fn begin_sink_operation(sink_id: usize, generation: u32) -> Option<LogSinkOperationGuardV1> {
    if sink_id == 0
        || sink_id >= MAX_LOG_SINKS
        || generation == 0
        || LOG_SINK_LIFECYCLE[sink_id].load(Ordering::Acquire) != LOG_SINK_ACTIVE
    {
        return None;
    }
    let operations = &LOG_SINK_ACTIVE_OPERATIONS[sink_id];
    let mut active = operations.load(Ordering::Acquire);
    loop {
        if active & LOG_SINK_OPERATION_GATE_CLOSED != 0
            || active & LOG_SINK_OPERATION_COUNT_MASK == LOG_SINK_OPERATION_COUNT_MASK
        {
            return None;
        }
        match operations.compare_exchange_weak(
            active,
            active + 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => break,
            Err(observed) => active = observed,
        }
    }
    if LOG_SINK_LIFECYCLE[sink_id].load(Ordering::Acquire) != LOG_SINK_ACTIVE
        || LOG_SINK_GENERATION[sink_id].load(Ordering::Acquire) != generation
    {
        end_sink_operation(sink_id);
        return None;
    }
    Some(LogSinkOperationGuardV1 { sink_id })
}

fn claim_or_match_route_owner(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let owner = &PROC_STDOUT_OWNER_PID[proc::pid_index(pid)];
    owner.load(Ordering::Acquire) == pid
        || owner
            .compare_exchange(0, pid, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
}

fn route_owner_is_exact(pid: u32) -> bool {
    pid != 0 && PROC_STDOUT_OWNER_PID[proc::pid_index(pid)].load(Ordering::Acquire) == pid
}

#[inline]
fn pack_sink_route(sink_id: usize, generation: u32) -> u32 {
    ((generation & LOG_SINK_GENERATION_MASK) << LOG_SINK_ID_BITS) | sink_id as u32
}

#[inline]
fn unpack_sink_route(route: u32) -> (usize, u32) {
    (
        (route & ((1 << LOG_SINK_ID_BITS) - 1)) as usize,
        route >> LOG_SINK_ID_BITS,
    )
}

#[inline]
fn log_sink_res_id(sink_id: usize, generation: u32) -> ResId {
    ResId::new(log_sink_resource_id(sink_id as u32, generation))
}

fn clear_sink_storage_locked(sink_id: usize) {
    LOG_SINK_HDR_UVA[sink_id].store(0, Ordering::Release);
    LOG_SINK_BUF_UVA[sink_id].store(0, Ordering::Release);
    LOG_SINK_BUF_SIZE[sink_id].store(0, Ordering::Release);
    LOG_SINK_OWNER_L0[sink_id].store(0, Ordering::Release);
    LOG_SINK_OWNER_INCARNATION[sink_id].store(0, Ordering::Release);
    LOG_SINK_OWNER_PID[sink_id].store(0, Ordering::Release);
    LOG_SINK_FLAGS[sink_id].store(0, Ordering::Release);
}

fn rollback_unpublished_sink_locked(sink_id: usize, generation: u32) {
    clear_sink_storage_locked(sink_id);
    LOG_SINK_ACTIVE_OPERATIONS[sink_id].store(0, Ordering::Release);
    LOG_SINK_LIFECYCLE[sink_id].store(
        if generation >= LOG_SINK_GENERATION_MASK {
            LOG_SINK_EXHAUSTED
        } else {
            LOG_SINK_FREE
        },
        Ordering::Release,
    );
}

pub fn inherit_route(parent_pid: u32, child_pid: u32) {
    let Some(_parent_generation_operation) =
        crate::sched::config::begin_runtime_generation_operation(parent_pid)
    else {
        return;
    };
    let Some(_child_generation_operation) =
        crate::sched::config::begin_runtime_generation_operation(child_pid)
    else {
        return;
    };
    if !route_owner_is_exact(parent_pid) || !claim_or_match_route_owner(child_pid) {
        return;
    }
    let parent_idx = proc::pid_index(parent_pid);
    let child_idx = proc::pid_index(child_pid);
    let route = PROC_STDOUT_ROUTE[parent_idx].load(Ordering::Acquire);
    let sink = PROC_STDOUT_SINK[parent_idx].load(Ordering::Acquire);
    PROC_STDOUT_ROUTE[child_idx].store(route, Ordering::Release);
    PROC_STDOUT_SINK[child_idx].store(sink, Ordering::Release);
}

pub fn sys_route_set_current(route: usize) -> usize {
    let Some(pid) = proc::current_pid() else {
        return (-EACCES) as usize;
    };
    let Some(_generation_operation) = crate::sched::config::begin_runtime_generation_operation(pid)
    else {
        return (-EBUSY) as usize;
    };
    if !claim_or_match_route_owner(pid) {
        return (-EBUSY) as usize;
    }
    let idx = proc::pid_index(pid);
    let r = if route == 1 { 1 } else { 0 };
    PROC_STDOUT_ROUTE[idx].store(r, Ordering::Release);
    0
}

pub fn sys_log_bind_current(sink_id: usize) -> usize {
    let Some(pid) = proc::current_pid() else {
        return (-EACCES) as usize;
    };
    let Some(_generation_operation) = crate::sched::config::begin_runtime_generation_operation(pid)
    else {
        return (-EBUSY) as usize;
    };
    if !claim_or_match_route_owner(pid) {
        return (-EBUSY) as usize;
    }
    let idx = proc::pid_index(pid);
    if sink_id == 0 {
        PROC_STDOUT_SINK[idx].store(0, Ordering::Release);
        PROC_STDOUT_ROUTE[idx].store(0, Ordering::Release);
        return 0;
    }
    if sink_id >= MAX_LOG_SINKS {
        return (-EINVAL) as usize;
    }

    let generation = LOG_SINK_GENERATION[sink_id].load(Ordering::Acquire);
    let Some(_sink_operation) = begin_sink_operation(sink_id, generation) else {
        return (-EBUSY) as usize;
    };
    let _guard = LOG_SINK_LOCKS[sink_id].lock();
    let hdr_uva = LOG_SINK_HDR_UVA[sink_id].load(Ordering::Acquire);
    let buf_uva = LOG_SINK_BUF_UVA[sink_id].load(Ordering::Acquire);
    let size = LOG_SINK_BUF_SIZE[sink_id].load(Ordering::Acquire);
    if hdr_uva == 0 || hdr_uva == LOG_SINK_RESERVED_UVA || buf_uva == 0 || size == 0 {
        return (-ENOENT) as usize;
    }
    if LOG_SINK_FLAGS[sink_id].load(Ordering::Acquire) & LOG_SINK_CAPABILITY_FLAG_STRICT as u32 != 0
    {
        return (-EACCES) as usize;
    }

    if generation == 0 {
        return (-ENOENT) as usize;
    }
    PROC_STDOUT_SINK[idx].store(pack_sink_route(sink_id, generation), Ordering::Release);
    PROC_STDOUT_ROUTE[idx].store(1, Ordering::Release);
    0
}

pub fn sys_log_bind_current_strict(sink_id: usize, capability: &LogSinkCapabilityV1) -> usize {
    let Some(pid) = proc::current_pid() else {
        return (-EACCES) as usize;
    };
    let Some(_generation_operation) = crate::sched::config::begin_runtime_generation_operation(pid)
    else {
        return (-EBUSY) as usize;
    };
    if !claim_or_match_route_owner(pid) {
        return (-EBUSY) as usize;
    }
    if sink_id == 0 || sink_id >= MAX_LOG_SINKS || capability.sink_id as usize != sink_id {
        return (-EINVAL) as usize;
    }
    if !capability.is_structurally_valid_strict() {
        return (-EACCES) as usize;
    }
    let Some(_sink_operation) = begin_sink_operation(sink_id, capability.generation) else {
        return (-EBUSY) as usize;
    };
    let _guard = LOG_SINK_LOCKS[sink_id].lock();
    let hdr_uva = LOG_SINK_HDR_UVA[sink_id].load(Ordering::Acquire);
    if hdr_uva == 0 || hdr_uva == LOG_SINK_RESERVED_UVA {
        return (-ENOENT) as usize;
    }
    let owner_pid = LOG_SINK_OWNER_PID[sink_id].load(Ordering::Acquire);
    let generation = LOG_SINK_GENERATION[sink_id].load(Ordering::Acquire);
    let flags = LOG_SINK_FLAGS[sink_id].load(Ordering::Acquire);
    if flags & LOG_SINK_CAPABILITY_FLAG_STRICT as u32 == 0
        || owner_pid != capability.owner_pid
        || generation != capability.generation
    {
        return (-EACCES) as usize;
    }
    let resource = log_sink_res_id(sink_id, generation);
    if capability.token.res_id != resource.0
        || capability.token.rights != LOG_SINK_CAPABILITY_REQUIRED_RIGHTS
        || crate::RES_TABLE.owner_of(resource) != Some(owner_pid)
        || !crate::cap::verify(&capability.token)
    {
        return (-EACCES) as usize;
    }
    let idx = proc::pid_index(pid);
    PROC_STDOUT_SINK[idx].store(pack_sink_route(sink_id, generation), Ordering::Release);
    PROC_STDOUT_ROUTE[idx].store(1, Ordering::Release);
    0
}

fn validate_registration_range(ring_uva: usize, total_len: usize) -> Option<(u64, u64, usize)> {
    if ring_uva == 0 || ring_uva % STDOUT_RING_HEADER_ALIGN_V2 != 0 || total_len < hdr_size() {
        return None;
    }
    let ring_uva = ring_uva as u64;
    let buf_uva = ring_uva.checked_add(hdr_size() as u64)?;
    let end_uva = ring_uva.checked_add(total_len.checked_sub(1)? as u64)?;
    let buf_size = total_len.checked_sub(hdr_size())?;
    if !stdout_ring_capacity_is_valid_v2(buf_size)
        || log_sink_page_count(ring_uva, total_len)? > MAX_LOG_SINK_PAGES
        || !is_canonical_low_addr(ring_uva)
        || !is_canonical_low_addr(buf_uva)
        || !is_canonical_low_addr(end_uva)
    {
        return None;
    }
    Some((ring_uva, buf_uva, buf_size))
}

/// Exact user-address authority for one bounded log-ring operation.
///
/// The acquisition and field order are intentional: ExecutionUserAccess
/// reader -> MappingLease range guard -> exact Proc pin, then the exact
/// reverse release. No physical address survives this owner or is published
/// into global sink state.
#[must_use = "log sink user access must retain reader, mapping, and Proc custody"]
struct LogSinkUserAccessCustodyV1 {
    pinned_tables: crate::arch::aarch64::usermode::context::PinnedUserPageTablesV1,
    _mapping: crate::memory::mapping_lease::AddressSpaceMutationGuard,
    _user_access: crate::sched::PreparedExecutionUserAccessReaderV1,
    owner_pid: u32,
    root: u64,
    address_space_incarnation: u64,
    address_revision: u64,
    start: u64,
    len: usize,
    page_count: usize,
    page_bases: [u64; MAX_LOG_SINK_PAGES],
}

impl LogSinkUserAccessCustodyV1 {
    fn capture(
        owner_pid: u32,
        expected_root: u64,
        expected_incarnation: Option<u64>,
        start: u64,
        len: usize,
    ) -> Result<Self, ()> {
        let end = start
            .checked_add(u64::try_from(len.checked_sub(1).ok_or(())?).map_err(|_| ())?)
            .ok_or(())?;
        let page_count = log_sink_page_count(start, len).ok_or(())?;
        if owner_pid == 0
            || expected_root == 0
            || page_count == 0
            || page_count > MAX_LOG_SINK_PAGES
            || !is_canonical_low_addr(start)
            || !is_canonical_low_addr(end)
        {
            return Err(());
        }
        let root = crate::arch::aarch64::paging::ttbr_base(expected_root);
        let proc_identity =
            crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(
                owner_pid,
            )
            .ok_or(())?;
        let (mapping_root, address_space_incarnation) =
            crate::memory::mapping_lease::execution_address_identity_for_pid(owner_pid).ok_or(())?;
        if root == 0
            || crate::arch::aarch64::paging::ttbr_base(proc_identity.root) != root
            || crate::arch::aarch64::paging::ttbr_base(mapping_root) != root
            || proc_identity.address_revision == 0
            || address_space_incarnation == 0
            || expected_incarnation.is_some_and(|expected| expected != address_space_incarnation)
        {
            return Err(());
        }
        let user_access = crate::sched::prepare_execution_user_access_reader(
            owner_pid,
            root,
            address_space_incarnation,
            proc_identity.address_revision,
        )?;
        let mapping = crate::memory::mapping_lease::acquire_mutation_guard_for_root(
            root,
            &[(start, u64::try_from(len).map_err(|_| ())?)],
        )
        .map_err(|_| ())?;
        let pinned_tables =
            crate::arch::aarch64::usermode::context::pin_user_page_tables_for_pid(owner_pid)
                .ok_or(())?;
        let mut owner = Self {
            pinned_tables,
            _mapping: mapping,
            _user_access: user_access,
            owner_pid,
            root,
            address_space_incarnation,
            address_revision: proc_identity.address_revision,
            start,
            len,
            page_count,
            page_bases: [0; MAX_LOG_SINK_PAGES],
        };
        if !owner.revalidate() {
            return Err(());
        }
        let required_permissions = abi::mapping_lease::MAPPING_LEASE_PERM_READ
            | abi::mapping_lease::MAPPING_LEASE_PERM_WRITE;
        let first_page = start & !(PAGE_SIZE as u64 - 1);
        for page_index in 0..page_count {
            let page_uva = first_page
                .checked_add((page_index.checked_mul(PAGE_SIZE).ok_or(())?) as u64)
                .ok_or(())?;
            let observed_uva = core::cmp::max(page_uva, start);
            let (physical, permissions) =
                crate::arch::aarch64::paging::observe_user_mapping_for_lease(root, observed_uva)
                    .ok_or(())?;
            if permissions & required_permissions != required_permissions {
                return Err(());
            }
            owner.page_bases[page_index] =
                physical.checked_sub(observed_uva - page_uva).ok_or(())?;
        }
        Ok(owner)
    }

    fn revalidate(&self) -> bool {
        self.owner_pid != 0
            && self.root != 0
            && self.address_space_incarnation != 0
            && self.address_revision != 0
            && self.pinned_tables.pid() == self.owner_pid
            && self.pinned_tables.address_revision() == self.address_revision
            && self.pinned_tables.revalidate()
            && crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(
                self.owner_pid,
            )
            .is_some_and(|identity| {
                identity.pid == self.owner_pid
                    && crate::arch::aarch64::paging::ttbr_base(identity.root) == self.root
                    && identity.address_revision == self.address_revision
            })
            && crate::memory::mapping_lease::execution_address_identity_for_pid(self.owner_pid)
                .is_some_and(|(root, incarnation)| {
                    crate::arch::aarch64::paging::ttbr_base(root) == self.root
                        && incarnation == self.address_space_incarnation
                })
            && self._user_access.matches_exact(
                self.owner_pid,
                self.root,
                self.address_space_incarnation,
                self.address_revision,
            )
    }

    fn matches_exact(
        &self,
        owner_pid: u32,
        root: u64,
        address_space_incarnation: u64,
        start: u64,
        len: usize,
    ) -> bool {
        self.owner_pid == owner_pid
            && self.root == crate::arch::aarch64::paging::ttbr_base(root)
            && self.address_space_incarnation == address_space_incarnation
            && self.start == start
            && self.len == len
            && self.revalidate()
    }

    fn physical_for_byte(&self, uva: u64) -> Option<u64> {
        let (page_index, in_page) = log_sink_page_location(self.start, self.len, uva)?;
        let page_base = *self.page_bases.get(page_index)?;
        if page_index >= self.page_count || page_base == 0 {
            return None;
        }
        page_base.checked_add(in_page)
    }

    fn read_byte(&self, uva: u64) -> Option<u8> {
        let physical = self.physical_for_byte(uva)?;
        let pointer = crate::arch::aarch64::phys_to_virt(physical);
        Some(unsafe { core::ptr::read_volatile(pointer) })
    }

    fn write_byte(&self, uva: u64, value: u8) -> bool {
        let Some(physical) = self.physical_for_byte(uva) else {
            return false;
        };
        let pointer = crate::arch::aarch64::phys_to_virt(physical);
        unsafe { core::ptr::write_volatile(pointer, value) };
        true
    }

    fn read_u16(&self, uva: u64) -> Option<u16> {
        let mut bytes = [0u8; 2];
        for (offset, byte) in bytes.iter_mut().enumerate() {
            *byte = self.read_byte(uva.checked_add(offset as u64)?)?;
        }
        Some(u16::from_le_bytes(bytes))
    }

    fn read_u32(&self, uva: u64) -> Option<u32> {
        let mut bytes = [0u8; 4];
        for (offset, byte) in bytes.iter_mut().enumerate() {
            *byte = self.read_byte(uva.checked_add(offset as u64)?)?;
        }
        Some(u32::from_le_bytes(bytes))
    }

    fn atomic_u32_pointer(&self, uva: u64) -> Option<*mut AtomicU32> {
        if uva & (core::mem::align_of::<AtomicU32>() as u64 - 1) != 0 {
            return None;
        }
        let physical = self.physical_for_byte(uva)?;
        let last_uva = uva.checked_add(core::mem::size_of::<AtomicU32>() as u64 - 1)?;
        let last_physical = self.physical_for_byte(last_uva)?;
        if last_physical != physical.checked_add(core::mem::size_of::<AtomicU32>() as u64 - 1)? {
            return None;
        }
        Some(crate::arch::aarch64::phys_to_virt(physical).cast::<AtomicU32>())
    }

    fn atomic_load_acquire_u32(&self, uva: u64) -> Option<u32> {
        let pointer = self.atomic_u32_pointer(uva)?;
        Some(unsafe { (*pointer).load(Ordering::Acquire) })
    }

    fn atomic_store_release_u32(&self, uva: u64, value: u32) -> bool {
        let Some(pointer) = self.atomic_u32_pointer(uva) else {
            return false;
        };
        unsafe { (*pointer).store(value, Ordering::Release) };
        true
    }

    fn atomic_fetch_add_dropped(&self, uva: u64, value: u32) -> bool {
        let Some(pointer) = self.atomic_u32_pointer(uva) else {
            return false;
        };
        unsafe { (*pointer).fetch_add(value, Ordering::AcqRel) };
        true
    }

    fn ring_header_is_exact(&self, ring_uva: u64, expected_buf_size: usize) -> bool {
        stdout_ring_capacity_is_valid_v2(expected_buf_size)
            && self.read_u32(ring_uva + STDOUT_RING_MAGIC_OFFSET_V2 as u64)
                == Some(STDOUT_RING_MAGIC_V2)
            && self.read_u16(ring_uva + STDOUT_RING_VERSION_OFFSET_V2 as u64)
                == Some(STDOUT_RING_VERSION_V2)
            && self.read_u16(ring_uva + STDOUT_RING_FLAGS_OFFSET_V2 as u64) == Some(0)
            && self.read_u32(ring_uva + STDOUT_RING_CAPACITY_OFFSET_V2 as u64)
                == Some(expected_buf_size as u32)
    }
}

fn reserve_dynamic_sink() -> Option<usize> {
    let dynamic_count = MAX_LOG_SINKS - (LEGACY_SINK_ID + 1);
    let hint = LOG_SINK_NEXT_HINT.load(Ordering::Acquire) as usize;
    let start = if hint > LEGACY_SINK_ID && hint < MAX_LOG_SINKS {
        hint
    } else {
        LEGACY_SINK_ID + 1
    };
    for offset in 0..dynamic_count {
        let id = LEGACY_SINK_ID + 1 + ((start - (LEGACY_SINK_ID + 1) + offset) % dynamic_count);
        let _guard = LOG_SINK_LOCKS[id].lock();
        if LOG_SINK_LIFECYCLE[id]
            .compare_exchange(
                LOG_SINK_FREE,
                LOG_SINK_RESERVED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
        {
            if next_sink_generation(LOG_SINK_GENERATION[id].load(Ordering::Acquire)).is_none() {
                LOG_SINK_LIFECYCLE[id].store(LOG_SINK_EXHAUSTED, Ordering::Release);
                continue;
            }
            LOG_SINK_HDR_UVA[id].store(LOG_SINK_RESERVED_UVA, Ordering::Release);
            LOG_SINK_NEXT_HINT.store(
                if id + 1 < MAX_LOG_SINKS {
                    (id + 1) as u32
                } else {
                    (LEGACY_SINK_ID + 1) as u32
                },
                Ordering::Release,
            );
            return Some(id);
        }
    }
    None
}

fn current_owner() -> Option<(
    u32,
    u64,
    crate::sched::config::RuntimeGenerationOperationGuardV1,
)> {
    let owner_pid = proc::current_pid()?;
    let generation_operation = crate::sched::config::begin_runtime_generation_operation(owner_pid)?;
    let owner_l0 = proc::PROC_TABLE
        .lock()
        .get_opt(owner_pid)
        .map(|e| e.cr3_phys)
        .unwrap_or(0);
    if owner_l0 == 0 {
        None
    } else {
        Some((owner_pid, owner_l0, generation_operation))
    }
}

fn reserve_sink_generation_locked(id: usize) -> Result<u32, ()> {
    if LOG_SINK_LIFECYCLE[id].load(Ordering::Acquire) != LOG_SINK_RESERVED {
        return Err(());
    }
    let Some(generation) = next_sink_generation(LOG_SINK_GENERATION[id].load(Ordering::Acquire))
    else {
        LOG_SINK_LIFECYCLE[id].store(LOG_SINK_EXHAUSTED, Ordering::Release);
        return Err(());
    };
    Ok(generation)
}

fn initialize_reserved_sink(
    id: usize,
    ring_uva: u64,
    buf_uva: u64,
    buf_size: usize,
    total_len: usize,
    owner_pid: u32,
    owner_l0: u64,
    owner_incarnation: u64,
    strict: bool,
    access: &LogSinkUserAccessCustodyV1,
) -> Result<u32, ()> {
    let generation = reserve_sink_generation_locked(id)?;
    LOG_SINK_BUF_UVA[id].store(buf_uva, Ordering::Release);
    LOG_SINK_BUF_SIZE[id].store(buf_size as u32, Ordering::Release);
    LOG_SINK_OWNER_L0[id].store(owner_l0, Ordering::Release);
    LOG_SINK_OWNER_INCARNATION[id].store(owner_incarnation, Ordering::Release);
    LOG_SINK_OWNER_PID[id].store(owner_pid, Ordering::Release);
    LOG_SINK_GENERATION[id].store(generation, Ordering::Release);
    LOG_SINK_FLAGS[id].store(
        if strict {
            LOG_SINK_CAPABILITY_FLAG_STRICT as u32
        } else {
            0
        },
        Ordering::Release,
    );
    if !access.matches_exact(owner_pid, owner_l0, owner_incarnation, ring_uva, total_len)
        || !access.ring_header_is_exact(ring_uva, buf_size)
    {
        rollback_unpublished_sink_locked(id, generation);
        return Err(());
    }
    Ok(generation)
}

fn reserved_sink_matches_exact(
    id: usize,
    owner_pid: u32,
    owner_l0: u64,
    owner_incarnation: u64,
    generation: u32,
) -> bool {
    LOG_SINK_LIFECYCLE[id].load(Ordering::Acquire) == LOG_SINK_RESERVED
        && LOG_SINK_HDR_UVA[id].load(Ordering::Acquire) == LOG_SINK_RESERVED_UVA
        && LOG_SINK_OWNER_PID[id].load(Ordering::Acquire) == owner_pid
        && LOG_SINK_OWNER_L0[id].load(Ordering::Acquire) == owner_l0
        && LOG_SINK_OWNER_INCARNATION[id].load(Ordering::Acquire) == owner_incarnation
        && LOG_SINK_GENERATION[id].load(Ordering::Acquire) == generation
        && LOG_SINK_FLAGS[id].load(Ordering::Acquire) & LOG_SINK_CAPABILITY_FLAG_STRICT as u32 != 0
}

fn rollback_claimed_sink_exact_or_fail_stop(
    id: usize,
    owner_pid: u32,
    owner_l0: u64,
    owner_incarnation: u64,
    generation: u32,
) {
    let _guard = LOG_SINK_LOCKS[id].lock();
    if !reserved_sink_matches_exact(id, owner_pid, owner_l0, owner_incarnation, generation) {
        log_sink_capability_publication_fail_stop();
    }
    rollback_unpublished_sink_locked(id, generation);
}

#[track_caller]
fn log_sink_capability_publication_fail_stop() -> ! {
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::LogStopReason::SinkCapabilityPublication,
        &[],
    );
}

pub fn sys_log_register_sink_current(ring_uva: usize, total_len: usize) -> usize {
    let Some((ring_uva, buf_uva, buf_size)) = validate_registration_range(ring_uva, total_len)
    else {
        return (-EINVAL) as usize;
    };
    let Some((owner_pid, owner_l0, _generation_operation)) = current_owner() else {
        return (-EACCES) as usize;
    };
    let access =
        match LogSinkUserAccessCustodyV1::capture(owner_pid, owner_l0, None, ring_uva, total_len) {
            Ok(access) if access.ring_header_is_exact(ring_uva, buf_size) => access,
            _ => return (-EACCES) as usize,
        };
    let owner_incarnation = access.address_space_incarnation;
    let Some(id) = reserve_dynamic_sink() else {
        return (-EBUSY) as usize;
    };

    let generation = {
        let _g = LOG_SINK_LOCKS[id].lock();
        let generation = match initialize_reserved_sink(
            id,
            ring_uva,
            buf_uva,
            buf_size,
            total_len,
            owner_pid,
            owner_l0,
            owner_incarnation,
            false,
            &access,
        ) {
            Ok(generation) => generation,
            Err(()) => return (-EACCES) as usize,
        };
        LOG_SINK_HDR_UVA[id].store(ring_uva, Ordering::Release);
        LOG_SINK_LIFECYCLE[id].store(LOG_SINK_ACTIVE, Ordering::Release);
        generation
    };
    drop(access);

    let _default = DEFAULT_SINK_LOCK.lock();
    let _sink = LOG_SINK_LOCKS[id].lock();
    if DEFAULT_SINK_ID.load(Ordering::Acquire) == 0
        && LOG_SINK_LIFECYCLE[id].load(Ordering::Acquire) == LOG_SINK_ACTIVE
        && LOG_SINK_OWNER_PID[id].load(Ordering::Acquire) == owner_pid
        && LOG_SINK_GENERATION[id].load(Ordering::Acquire) == generation
    {
        DEFAULT_SINK_ID.store(id as u32, Ordering::Release);
    }
    id
}

pub fn sys_log_register_sink_current_strict<F>(
    ring_uva: usize,
    total_len: usize,
    request: &LogSinkCapabilityV1,
    publish_capability: F,
) -> usize
where
    F: FnOnce(&LogSinkCapabilityV1) -> bool,
{
    if !request.is_strict_request() {
        return (-EINVAL) as usize;
    }
    let Some((ring_uva, buf_uva, buf_size)) = validate_registration_range(ring_uva, total_len)
    else {
        return (-EINVAL) as usize;
    };
    let Some((owner_pid, owner_l0, _generation_operation)) = current_owner() else {
        return (-EACCES) as usize;
    };
    let access =
        match LogSinkUserAccessCustodyV1::capture(owner_pid, owner_l0, None, ring_uva, total_len) {
            Ok(access) if access.ring_header_is_exact(ring_uva, buf_size) => access,
            _ => return (-EACCES) as usize,
        };
    let owner_incarnation = access.address_space_incarnation;
    let Some(id) = reserve_dynamic_sink() else {
        return (-EBUSY) as usize;
    };

    let guard = LOG_SINK_LOCKS[id].lock();
    let generation = match initialize_reserved_sink(
        id,
        ring_uva,
        buf_uva,
        buf_size,
        total_len,
        owner_pid,
        owner_l0,
        owner_incarnation,
        true,
        &access,
    ) {
        Ok(generation) => generation,
        Err(()) => return (-EACCES) as usize,
    };
    let resource = log_sink_res_id(id, generation);
    let resource_claim = match crate::RES_TABLE.claim_with_publication_custody(resource, owner_pid)
    {
        Ok(custody) => custody,
        Err(_) => {
            rollback_unpublished_sink_locked(id, generation);
            return (-EBUSY) as usize;
        }
    };
    if resource_claim
        .newly_acquired_authority_exact(resource, owner_pid)
        .is_none()
    {
        rollback_unpublished_sink_locked(id, generation);
        drop(guard);
        drop(access);
        resource_claim.rollback_capability_publication();
        log_sink_capability_publication_fail_stop();
    }
    let rights = Rights::W | Rights::D;
    debug_assert_eq!(rights.bits(), LOG_SINK_CAPABILITY_REQUIRED_RIGHTS);
    let capability = LogSinkCapabilityV1 {
        version: request.version,
        flags: request.flags,
        sink_id: id as u32,
        owner_pid,
        generation,
        token: CapToken {
            res_id: resource.0,
            rights: rights.bits(),
            mac: crate::cap::make_mac(resource.0, rights.bits()),
        },
    };
    drop(guard);
    drop(access);
    if !publish_capability(&capability) {
        rollback_claimed_sink_exact_or_fail_stop(
            id,
            owner_pid,
            owner_l0,
            owner_incarnation,
            generation,
        );
        resource_claim.rollback_capability_publication();
        return (-EACCES) as usize;
    }
    let activation_access = match LogSinkUserAccessCustodyV1::capture(
        owner_pid,
        owner_l0,
        Some(owner_incarnation),
        ring_uva,
        total_len,
    ) {
        Ok(access) if access.ring_header_is_exact(ring_uva, buf_size) => access,
        _ => {
            rollback_claimed_sink_exact_or_fail_stop(
                id,
                owner_pid,
                owner_l0,
                owner_incarnation,
                generation,
            );
            resource_claim.rollback_capability_publication();
            return (-EACCES) as usize;
        }
    };
    // The callback runs without sink or user-address locks. A fresh exact
    // custody then closes activation after publication; strict sinks are never
    // installed as the implicit default.
    let _guard = LOG_SINK_LOCKS[id].lock();
    let local_exact =
        reserved_sink_matches_exact(id, owner_pid, owner_l0, owner_incarnation, generation);
    if !local_exact
        || !activation_access.matches_exact(
            owner_pid,
            owner_l0,
            owner_incarnation,
            ring_uva,
            total_len,
        )
        || !activation_access.ring_header_is_exact(ring_uva, buf_size)
    {
        if !local_exact {
            drop(_guard);
            drop(activation_access);
            log_sink_capability_publication_fail_stop();
        }
        rollback_unpublished_sink_locked(id, generation);
        drop(_guard);
        drop(activation_access);
        resource_claim.rollback_capability_publication();
        return (-EACCES) as usize;
    }
    LOG_SINK_HDR_UVA[id].store(ring_uva, Ordering::Release);
    LOG_SINK_LIFECYCLE[id].store(LOG_SINK_ACTIVE, Ordering::Release);
    drop(_guard);
    drop(activation_access);
    resource_claim.complete_capability_publication();
    id
}

pub fn sys_exo_bind_stdout_current(ring_uva: usize, total_len: usize) -> usize {
    let Some((ring_uva, buf_uva, buf_size)) = validate_registration_range(ring_uva, total_len)
    else {
        return (-EINVAL) as usize;
    };
    let Some((owner_pid, owner_l0, _generation_operation)) = current_owner() else {
        return (-EACCES) as usize;
    };
    let access =
        match LogSinkUserAccessCustodyV1::capture(owner_pid, owner_l0, None, ring_uva, total_len) {
            Ok(access) if access.ring_header_is_exact(ring_uva, buf_size) => access,
            _ => return (-EACCES) as usize,
        };
    let owner_incarnation = access.address_space_incarnation;

    let generation = {
        let _g = LOG_SINK_LOCKS[LEGACY_SINK_ID].lock();
        if LOG_SINK_LIFECYCLE[LEGACY_SINK_ID]
            .compare_exchange(
                LOG_SINK_FREE,
                LOG_SINK_RESERVED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            return (-EBUSY) as usize;
        }
        LOG_SINK_HDR_UVA[LEGACY_SINK_ID].store(LOG_SINK_RESERVED_UVA, Ordering::Release);
        let generation = match initialize_reserved_sink(
            LEGACY_SINK_ID,
            ring_uva,
            buf_uva,
            buf_size,
            total_len,
            owner_pid,
            owner_l0,
            owner_incarnation,
            false,
            &access,
        ) {
            Ok(generation) => generation,
            Err(()) => return (-EACCES) as usize,
        };
        LOG_SINK_HDR_UVA[LEGACY_SINK_ID].store(ring_uva, Ordering::Release);
        LOG_SINK_LIFECYCLE[LEGACY_SINK_ID].store(LOG_SINK_ACTIVE, Ordering::Release);
        generation
    };
    drop(access);
    let _default = DEFAULT_SINK_LOCK.lock();
    let _sink = LOG_SINK_LOCKS[LEGACY_SINK_ID].lock();
    if LOG_SINK_LIFECYCLE[LEGACY_SINK_ID].load(Ordering::Acquire) == LOG_SINK_ACTIVE
        && LOG_SINK_OWNER_PID[LEGACY_SINK_ID].load(Ordering::Acquire) == owner_pid
        && LOG_SINK_GENERATION[LEGACY_SINK_ID].load(Ordering::Acquire) == generation
    {
        DEFAULT_SINK_ID.store(LEGACY_SINK_ID as u32, Ordering::Release);
    }
    0
}

#[cfg(kagiroi_linux_personality_active)]
/// Compare a nominated process with an explicit, live output binding owned
/// by the launcher. A default route cannot identify which launch it came from.
pub(crate) fn explicit_sink_owned_by(pid: u32, owner: u32) -> bool {
    let Some(_process) = crate::sched::config::begin_runtime_generation_operation(pid) else {
        return false;
    };
    let index = proc::pid_index(pid);
    if !route_owner_is_exact(pid) || PROC_STDOUT_ROUTE[index].load(Ordering::Acquire) != 1 {
        return false;
    }
    let route = PROC_STDOUT_SINK[index].load(Ordering::Acquire);
    let (sink, generation) = unpack_sink_route(route);
    let Some(_sink) = begin_sink_operation(sink, generation) else {
        return false;
    };
    LOG_SINK_OWNER_PID[sink].load(Ordering::Acquire) == owner
        && PROC_STDOUT_SINK[index].load(Ordering::Acquire) == route
        && route_owner_is_exact(pid)
}

/// An explicit terminal binding excludes the UART fallback even when the
/// reader is full or its sink generation has retired.
#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn has_explicit_stdout_sink(pid: u32) -> bool {
    let Some(_generation) = crate::sched::config::begin_runtime_generation_operation(pid) else {
        return false;
    };
    route_owner_is_exact(pid) && PROC_STDOUT_SINK[proc::pid_index(pid)].load(Ordering::Acquire) != 0
}

/// A task-bound writev may finish copying after its terminal is rebound.
#[cfg(kagiroi_linux_personality_active)]
pub(crate) struct ExplicitStdout {
    pid: u32,
    route: u32,
}

#[cfg(kagiroi_linux_personality_active)]
impl ExplicitStdout {
    pub(crate) fn capture(pid: u32) -> Option<Self> {
        let _task = crate::sched::config::begin_runtime_generation_operation(pid)?;
        let idx = proc::pid_index(pid);
        if !route_owner_is_exact(pid) || PROC_STDOUT_ROUTE[idx].load(Ordering::Acquire) != 1 {
            return None;
        }
        let route = PROC_STDOUT_SINK[idx].load(Ordering::Acquire);
        (route != 0).then_some(Self { pid, route })
    }

    pub(crate) fn write(&self, data: &[u8]) -> bool {
        let Some(_task) = crate::sched::config::begin_runtime_generation_operation(self.pid) else {
            return false;
        };
        let idx = proc::pid_index(self.pid);
        if !route_owner_is_exact(self.pid)
            || PROC_STDOUT_ROUTE[idx].load(Ordering::Acquire) != 1
            || PROC_STDOUT_SINK[idx].load(Ordering::Acquire) != self.route
        {
            return false;
        }
        let (sink, generation) = unpack_sink_route(self.route);
        try_push_sink(sink, generation, true, data)
    }
}

pub fn try_push_for_pid(pid: u32, data: &[u8]) -> bool {
    let Some(_generation_operation) = crate::sched::config::begin_runtime_generation_operation(pid)
    else {
        return false;
    };
    if !route_owner_is_exact(pid) {
        return false;
    }
    let idx = proc::pid_index(pid);
    let route = PROC_STDOUT_ROUTE[idx].load(Ordering::Acquire);
    if route != 1 {
        return false;
    }
    let route_word = PROC_STDOUT_SINK[idx].load(Ordering::Acquire);
    let (sink, generation, explicit_binding) = if route_word == 0 {
        let _default = DEFAULT_SINK_LOCK.lock();
        let sink = DEFAULT_SINK_ID.load(Ordering::Acquire) as usize;
        let generation = if sink < MAX_LOG_SINKS {
            LOG_SINK_GENERATION[sink].load(Ordering::Acquire)
        } else {
            0
        };
        (sink, generation, false)
    } else {
        let (sink, generation) = unpack_sink_route(route_word);
        (sink, generation, true)
    };
    if sink == 0 || sink >= MAX_LOG_SINKS || generation == 0 {
        return false;
    }
    try_push_sink(sink, generation, explicit_binding, data)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LogGroupTerminalSealErrorV1 {
    GenerationNotTerminalDrained { pid: u32 },
    WrongRouteOwner { pid: u32, observed_pid: u32 },
    SinkLifecycleUnavailable { sink_id: usize, phase: u32 },
    SinkOwnerChanged { sink_id: usize, owner_pid: u32 },
    SinkOperationsPending { sink_id: usize, count: u32 },
}

#[allow(
    dead_code,
    reason = "TerminalCommitArmed compositor integration follows this ownership slice"
)]
pub(crate) struct LogGroupTerminalSealV1<const CAPACITY: usize> {
    members: crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY>,
    sink_ids: [usize; MAX_LOG_SINKS],
    sink_count: usize,
    sink_guards: [Option<MutexGuard<'static, ()>>; MAX_LOG_SINKS],
    default_guard: Option<MutexGuard<'static, ()>>,
    prior_default: u32,
    default_changed: bool,
    active: bool,
}

#[allow(
    dead_code,
    reason = "TerminalCommitArmed compositor integration follows this ownership slice"
)]
impl<const CAPACITY: usize> LogGroupTerminalSealV1<CAPACITY> {
    pub(crate) fn abort(mut self) {
        self.abort_inner();
    }

    fn abort_inner(&mut self) {
        if !self.active {
            return;
        }
        if self.default_changed {
            DEFAULT_SINK_ID.store(self.prior_default, Ordering::Release);
        }
        let mut cursor = self.sink_count;
        while cursor != 0 {
            cursor -= 1;
            let sink_id = self.sink_ids[cursor];
            LOG_SINK_ACTIVE_OPERATIONS[sink_id].store(0, Ordering::Release);
            LOG_SINK_LIFECYCLE[sink_id].store(LOG_SINK_ACTIVE, Ordering::Release);
        }
        self.active = false;
    }

    pub(crate) fn arm_terminal_commit(
        self,
    ) -> Result<LogGroupTerminalCommitArmedV1<CAPACITY>, (LogGroupTerminalSealErrorV1, Self)> {
        self.arm_terminal_commit_with(|pid| {
            crate::sched::config::runtime_generation_terminal_is_drained(pid)
        })
    }

    fn arm_terminal_commit_with(
        mut self,
        mut generation_is_terminal: impl FnMut(u32) -> bool,
    ) -> Result<LogGroupTerminalCommitArmedV1<CAPACITY>, (LogGroupTerminalSealErrorV1, Self)> {
        if let Err(error) = validate_log_terminal_routes(&self.members, &mut generation_is_terminal)
        {
            return Err((error, self));
        }
        let mut cursor = 0;
        while cursor < self.sink_count {
            let sink_id = self.sink_ids[cursor];
            let owner_pid = LOG_SINK_OWNER_PID[sink_id].load(Ordering::Acquire);
            if !self.members.contains(owner_pid) {
                return Err((
                    LogGroupTerminalSealErrorV1::SinkOwnerChanged { sink_id, owner_pid },
                    self,
                ));
            }
            let phase = LOG_SINK_LIFECYCLE[sink_id].load(Ordering::Acquire);
            let operations = LOG_SINK_ACTIVE_OPERATIONS[sink_id].load(Ordering::Acquire);
            if phase != LOG_SINK_SEALED || operations != LOG_SINK_OPERATION_GATE_CLOSED {
                return Err((
                    LogGroupTerminalSealErrorV1::SinkLifecycleUnavailable { sink_id, phase },
                    self,
                ));
            }
            cursor += 1;
        }
        let sink_guards =
            core::mem::replace(&mut self.sink_guards, [const { None }; MAX_LOG_SINKS]);
        let default_guard = self
            .default_guard
            .take()
            .unwrap_or_else(|| log_terminal_fail_stop());
        self.active = false;
        Ok(LogGroupTerminalCommitArmedV1 {
            members: self.members,
            sink_ids: self.sink_ids,
            sink_count: self.sink_count,
            sink_guards,
            default_guard,
            prior_default: self.prior_default,
            default_changed: self.default_changed,
            active: true,
        })
    }
}

impl<const CAPACITY: usize> Drop for LogGroupTerminalSealV1<CAPACITY> {
    fn drop(&mut self) {
        self.abort_inner();
    }
}

#[allow(
    dead_code,
    reason = "TerminalCommitArmed compositor integration follows this ownership slice"
)]
pub(crate) struct LogGroupTerminalCommitArmedV1<const CAPACITY: usize> {
    members: crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY>,
    sink_ids: [usize; MAX_LOG_SINKS],
    sink_count: usize,
    sink_guards: [Option<MutexGuard<'static, ()>>; MAX_LOG_SINKS],
    default_guard: MutexGuard<'static, ()>,
    prior_default: u32,
    default_changed: bool,
    active: bool,
}

#[allow(
    dead_code,
    reason = "TerminalCommitArmed compositor integration follows this ownership slice"
)]
impl<const CAPACITY: usize> LogGroupTerminalCommitArmedV1<CAPACITY> {
    pub(crate) fn exact_members(
        &self,
    ) -> &crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY> {
        &self.members
    }

    pub(crate) fn res_releases_are_composed<const N: usize>(
        &self,
        reservation: &crate::cap::res_table::ResGroupExitReservation<'_, N>,
    ) -> bool {
        let mut cursor = 0;
        while cursor < self.sink_count {
            let sink_id = self.sink_ids[cursor];
            if LOG_SINK_FLAGS[sink_id].load(Ordering::Acquire)
                & LOG_SINK_CAPABILITY_FLAG_STRICT as u32
                != 0
            {
                let owner_pid = LOG_SINK_OWNER_PID[sink_id].load(Ordering::Acquire);
                let generation = LOG_SINK_GENERATION[sink_id].load(Ordering::Acquire);
                if !self.members.contains(owner_pid)
                    || generation == 0
                    || !reservation
                        .contains_release_for_owner(log_sink_res_id(sink_id, generation), owner_pid)
                {
                    return false;
                }
            }
            cursor += 1;
        }
        true
    }

    pub(crate) fn abort(mut self) {
        self.abort_inner();
    }

    fn abort_inner(&mut self) {
        if !self.active {
            return;
        }
        if self.default_changed {
            DEFAULT_SINK_ID.store(self.prior_default, Ordering::Release);
        }
        let mut cursor = self.sink_count;
        while cursor != 0 {
            cursor -= 1;
            let sink_id = self.sink_ids[cursor];
            LOG_SINK_ACTIVE_OPERATIONS[sink_id].store(0, Ordering::Release);
            LOG_SINK_LIFECYCLE[sink_id].store(LOG_SINK_ACTIVE, Ordering::Release);
        }
        self.active = false;
    }

    fn clear_logical_state_infallible(&mut self) {
        for pid in self.members.as_slice() {
            let index = proc::pid_index(*pid);
            PROC_STDOUT_ROUTE[index].store(0, Ordering::Release);
            PROC_STDOUT_SINK[index].store(0, Ordering::Release);
            PROC_STDOUT_OWNER_PID[index].store(0, Ordering::Release);
        }
        let mut cursor = 0;
        while cursor < self.sink_count {
            let sink_id = self.sink_ids[cursor];
            let generation = LOG_SINK_GENERATION[sink_id].load(Ordering::Acquire);
            clear_sink_storage_locked(sink_id);
            LOG_SINK_ACTIVE_OPERATIONS[sink_id].store(0, Ordering::Release);
            LOG_SINK_LIFECYCLE[sink_id].store(
                if generation >= LOG_SINK_GENERATION_MASK {
                    LOG_SINK_EXHAUSTED
                } else {
                    LOG_SINK_FREE
                },
                Ordering::Release,
            );
            cursor += 1;
        }
        self.active = false;
    }

    pub(crate) fn commit_for_reversible_release(mut self) {
        self.clear_logical_state_infallible();
    }
}

impl<const CAPACITY: usize> Drop for LogGroupTerminalCommitArmedV1<CAPACITY> {
    fn drop(&mut self) {
        self.abort_inner();
    }
}

#[allow(
    dead_code,
    reason = "TerminalCommitArmed compositor integration follows this ownership slice"
)]
pub(crate) fn arm_log_group_terminal_seal<const CAPACITY: usize>(
    members: crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY>,
) -> Result<LogGroupTerminalSealV1<CAPACITY>, LogGroupTerminalSealErrorV1> {
    prepare_log_group_terminal_seal_with(members, |pid| {
        crate::sched::config::runtime_generation_terminal_is_drained(pid)
    })
}

fn prepare_log_group_terminal_seal_with<const CAPACITY: usize>(
    members: crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY>,
    mut generation_is_terminal: impl FnMut(u32) -> bool,
) -> Result<LogGroupTerminalSealV1<CAPACITY>, LogGroupTerminalSealErrorV1> {
    validate_log_terminal_routes(&members, &mut generation_is_terminal)?;
    let default_guard = DEFAULT_SINK_LOCK.lock();
    validate_log_terminal_routes(&members, &mut generation_is_terminal)?;
    let mut sink_ids = [0; MAX_LOG_SINKS];
    let mut sink_guards = [const { None }; MAX_LOG_SINKS];
    let mut sink_count = 0;
    for sink_id in LEGACY_SINK_ID..MAX_LOG_SINKS {
        let owner_pid = LOG_SINK_OWNER_PID[sink_id].load(Ordering::Acquire);
        if !members.contains(owner_pid) {
            continue;
        }
        let guard = LOG_SINK_LOCKS[sink_id].lock();
        let phase = LOG_SINK_LIFECYCLE[sink_id].load(Ordering::Acquire);
        if phase != LOG_SINK_ACTIVE
            || LOG_SINK_OWNER_PID[sink_id].load(Ordering::Acquire) != owner_pid
        {
            rollback_log_terminal_sinks(&sink_ids, sink_count);
            return Err(LogGroupTerminalSealErrorV1::SinkLifecycleUnavailable { sink_id, phase });
        }
        LOG_SINK_LIFECYCLE[sink_id].store(LOG_SINK_SEALED, Ordering::Release);
        let operations = LOG_SINK_ACTIVE_OPERATIONS[sink_id]
            .fetch_or(LOG_SINK_OPERATION_GATE_CLOSED, Ordering::AcqRel);
        if operations != 0 {
            // Reopen admission without discarding the count owned by the
            // operations that raced before the terminal seal.
            LOG_SINK_ACTIVE_OPERATIONS[sink_id]
                .fetch_and(LOG_SINK_OPERATION_COUNT_MASK, Ordering::AcqRel);
            LOG_SINK_LIFECYCLE[sink_id].store(LOG_SINK_ACTIVE, Ordering::Release);
            drop(guard);
            rollback_log_terminal_sinks(&sink_ids, sink_count);
            return Err(LogGroupTerminalSealErrorV1::SinkOperationsPending {
                sink_id,
                count: operations & LOG_SINK_OPERATION_COUNT_MASK,
            });
        }
        sink_ids[sink_count] = sink_id;
        sink_guards[sink_count] = Some(guard);
        sink_count += 1;
    }
    let prior_default = DEFAULT_SINK_ID.load(Ordering::Acquire);
    let default_changed = sink_ids[..sink_count]
        .iter()
        .any(|sink_id| *sink_id as u32 == prior_default);
    if default_changed {
        DEFAULT_SINK_ID.store(0, Ordering::Release);
    }
    Ok(LogGroupTerminalSealV1 {
        members,
        sink_ids,
        sink_count,
        sink_guards,
        default_guard: Some(default_guard),
        prior_default,
        default_changed,
        active: true,
    })
}

fn validate_log_terminal_routes<const CAPACITY: usize>(
    members: &crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY>,
    generation_is_terminal: &mut impl FnMut(u32) -> bool,
) -> Result<(), LogGroupTerminalSealErrorV1> {
    for pid in members.as_slice() {
        if !generation_is_terminal(*pid) {
            return Err(LogGroupTerminalSealErrorV1::GenerationNotTerminalDrained { pid: *pid });
        }
        let observed_pid = PROC_STDOUT_OWNER_PID[proc::pid_index(*pid)].load(Ordering::Acquire);
        if observed_pid != 0 && observed_pid != *pid {
            return Err(LogGroupTerminalSealErrorV1::WrongRouteOwner {
                pid: *pid,
                observed_pid,
            });
        }
    }
    Ok(())
}

fn rollback_log_terminal_sinks(sink_ids: &[usize; MAX_LOG_SINKS], sink_count: usize) {
    let mut cursor = sink_count;
    while cursor != 0 {
        cursor -= 1;
        let sink_id = sink_ids[cursor];
        LOG_SINK_ACTIVE_OPERATIONS[sink_id].store(0, Ordering::Release);
        LOG_SINK_LIFECYCLE[sink_id].store(LOG_SINK_ACTIVE, Ordering::Release);
    }
}

#[track_caller]
fn log_terminal_fail_stop() -> ! {
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::LogStopReason::Terminal,
        &[],
    );
}

fn try_push_sink(
    sink_id: usize,
    expected_generation: u32,
    explicit_binding: bool,
    data: &[u8],
) -> bool {
    let Some(_sink_operation) = begin_sink_operation(sink_id, expected_generation) else {
        return false;
    };
    let hdr_uva = LOG_SINK_HDR_UVA[sink_id].load(Ordering::Acquire);
    let buf_uva = LOG_SINK_BUF_UVA[sink_id].load(Ordering::Acquire);
    let cap_u32 = LOG_SINK_BUF_SIZE[sink_id].load(Ordering::Acquire);
    let owner_l0 = LOG_SINK_OWNER_L0[sink_id].load(Ordering::Acquire);
    let owner_incarnation = LOG_SINK_OWNER_INCARNATION[sink_id].load(Ordering::Acquire);
    let owner_pid = LOG_SINK_OWNER_PID[sink_id].load(Ordering::Acquire);
    if hdr_uva == 0
        || hdr_uva == LOG_SINK_RESERVED_UVA
        || buf_uva == 0
        || cap_u32 == 0
        || owner_pid == 0
        || owner_l0 == 0
        || owner_incarnation == 0
    {
        return false;
    }
    let cap = cap_u32 as usize;
    let Some(total_len) = cap.checked_add(hdr_size()) else {
        return false;
    };
    if buf_uva != hdr_uva.checked_add(hdr_size() as u64).unwrap_or(0) {
        return false;
    }
    let access = match LogSinkUserAccessCustodyV1::capture(
        owner_pid,
        owner_l0,
        Some(owner_incarnation),
        hdr_uva,
        total_len,
    ) {
        Ok(access) => access,
        Err(()) => return false,
    };
    let _guard = LOG_SINK_LOCKS[sink_id].lock();
    if LOG_SINK_HDR_UVA[sink_id].load(Ordering::Acquire) != hdr_uva
        || LOG_SINK_BUF_UVA[sink_id].load(Ordering::Acquire) != buf_uva
        || LOG_SINK_BUF_SIZE[sink_id].load(Ordering::Acquire) != cap_u32
        || LOG_SINK_OWNER_L0[sink_id].load(Ordering::Acquire) != owner_l0
        || LOG_SINK_OWNER_INCARNATION[sink_id].load(Ordering::Acquire) != owner_incarnation
        || LOG_SINK_OWNER_PID[sink_id].load(Ordering::Acquire) != owner_pid
        || LOG_SINK_LIFECYCLE[sink_id].load(Ordering::Acquire) != LOG_SINK_ACTIVE
        || LOG_SINK_GENERATION[sink_id].load(Ordering::Acquire) != expected_generation
        || (!explicit_binding
            && LOG_SINK_FLAGS[sink_id].load(Ordering::Acquire)
                & LOG_SINK_CAPABILITY_FLAG_STRICT as u32
                != 0)
        || !access.matches_exact(owner_pid, owner_l0, owner_incarnation, hdr_uva, total_len)
        || !access.ring_header_is_exact(hdr_uva, cap)
    {
        return false;
    }

    let prod_uva = hdr_uva + STDOUT_RING_PROD_OFFSET_V2 as u64;
    let cons_uva = hdr_uva + STDOUT_RING_CONS_OFFSET_V2 as u64;
    let dropped_uva = hdr_uva + STDOUT_RING_DROPPED_OFFSET_V2 as u64;

    let Some(prod_u32) = access.atomic_load_acquire_u32(prod_uva) else {
        return false;
    };
    let Some(cons_u32) = access.atomic_load_acquire_u32(cons_uva) else {
        return false;
    };
    let prod = prod_u32 as usize;
    let cons = cons_u32 as usize;
    if prod >= cap || cons >= cap {
        return false;
    }

    let Some(need) = stdout_ring_record_wire_len_v2(cap, data.len()) else {
        let _ = access.atomic_fetch_add_dropped(dropped_uva, 1);
        return false;
    };
    if !stdout_ring_producer_admits_wire_len_v2(cap, prod, cons, need) {
        let _ = access.atomic_fetch_add_dropped(dropped_uva, 1);
        return false;
    }

    let mut p = prod % cap;
    let len_le = (data.len() as u32).to_le_bytes();
    for b in &len_le {
        let Some(uva) = buf_uva.checked_add(p as u64) else {
            return false;
        };
        if !access.write_byte(uva, *b) {
            return false;
        }
        p = (p + 1) % cap;
    }
    for b in data {
        let Some(uva) = buf_uva.checked_add(p as u64) else {
            return false;
        };
        if !access.write_byte(uva, *b) {
            return false;
        }
        p = (p + 1) % cap;
    }
    let next_prod = (prod + need) % cap;
    access.atomic_store_release_u32(prod_uva, next_prod as u32)
}
