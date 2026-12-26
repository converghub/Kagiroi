use crate::sync::Mutex;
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
use x86_64::VirtAddr;

use crate::arch::x86_64::paging::{ExactWritableUserMappingReadCustodyV1, phys_to_virt};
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

// LogSink registry.
static DEFAULT_SINK_ID: AtomicU32 = AtomicU32::new(0);
static DEFAULT_SINK_LOCK: Mutex<()> = Mutex::new(());
static LOG_SINK_NEXT_HINT: AtomicU32 = AtomicU32::new((LEGACY_SINK_ID + 1) as u32);
static LOG_SINK_LOCKS: [Mutex<()>; MAX_LOG_SINKS] = [const { Mutex::new(()) }; MAX_LOG_SINKS];
static LOG_SINK_HDR_UVA: [AtomicU64; MAX_LOG_SINKS] = [const { AtomicU64::new(0) }; MAX_LOG_SINKS];
static LOG_SINK_BUF_UVA: [AtomicU64; MAX_LOG_SINKS] = [const { AtomicU64::new(0) }; MAX_LOG_SINKS];
static LOG_SINK_BUF_SIZE: [AtomicU32; MAX_LOG_SINKS] = [const { AtomicU32::new(0) }; MAX_LOG_SINKS];
static LOG_SINK_OWNER_CR3: [AtomicU64; MAX_LOG_SINKS] =
    [const { AtomicU64::new(0) }; MAX_LOG_SINKS];
static LOG_SINK_OWNER_INCARNATION: [AtomicU64; MAX_LOG_SINKS] =
    [const { AtomicU64::new(0) }; MAX_LOG_SINKS];
static LOG_SINK_OWNER_ROOT_INCARNATION: [AtomicU64; MAX_LOG_SINKS] =
    [const { AtomicU64::new(0) }; MAX_LOG_SINKS];
static LOG_SINK_OWNER_ADDRESS_REVISION: [AtomicU64; MAX_LOG_SINKS] =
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
    (addr & 0xffff_8000_0000_0000) == 0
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
    LOG_SINK_OWNER_CR3[sink_id].store(0, Ordering::Release);
    LOG_SINK_OWNER_INCARNATION[sink_id].store(0, Ordering::Release);
    LOG_SINK_OWNER_ROOT_INCARNATION[sink_id].store(0, Ordering::Release);
    LOG_SINK_OWNER_ADDRESS_REVISION[sink_id].store(0, Ordering::Release);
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

/// Exact, operation-local authority for one writable user stdout ring.
///
/// The paging capsule holds exact Proc/root identity, MappingLease range
/// exclusion, and the x86 page-table writer lane for this owner's full
/// lifetime. Physical addresses remain private to this owner and disappear
/// before any of those authorities are released.
#[must_use = "log sink user access must retain exact mapping custody"]
struct LogSinkUserAccessCustodyV1 {
    paging: ExactWritableUserMappingReadCustodyV1,
    owner_pid: u32,
    root: u64,
    address_space_incarnation: u64,
    root_incarnation: u64,
    address_revision: u64,
    start: u64,
    len: usize,
    page_count: usize,
    physical_memory_offset: VirtAddr,
    page_bases: [u64; MAX_LOG_SINK_PAGES],
}

impl LogSinkUserAccessCustodyV1 {
    fn capture(
        owner_pid: u32,
        expected_root: u64,
        expected_address_space_incarnation: Option<u64>,
        expected_root_incarnation: Option<u64>,
        expected_address_revision: Option<u64>,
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
        let paging = ExactWritableUserMappingReadCustodyV1::capture(
            owner_pid,
            expected_root,
            expected_address_space_incarnation,
            expected_root_incarnation,
            expected_address_revision,
            start,
            len,
        )?;
        let address_space_incarnation = paging.address_space_incarnation();
        let root_incarnation = paging.root_incarnation();
        let address_revision = paging.address_revision();
        let physical_memory_offset =
            VirtAddr::new(crate::BOOT_INFO.get().ok_or(())?.physical_memory_offset);
        let mut custody = Self {
            paging,
            owner_pid,
            root: expected_root,
            address_space_incarnation,
            root_incarnation,
            address_revision,
            start,
            len,
            page_count,
            physical_memory_offset,
            page_bases: [0; MAX_LOG_SINK_PAGES],
        };
        if !custody.revalidate() {
            return Err(());
        }
        let first_page = start & !(PAGE_SIZE as u64 - 1);
        for page_index in 0..page_count {
            let page_uva = first_page
                .checked_add((page_index.checked_mul(PAGE_SIZE).ok_or(())?) as u64)
                .ok_or(())?;
            let observed_uva = core::cmp::max(page_uva, start);
            let physical = custody.paging.observe_writable(observed_uva).ok_or(())?;
            custody.page_bases[page_index] =
                physical.checked_sub(observed_uva - page_uva).ok_or(())?;
        }
        custody.revalidate().then_some(custody).ok_or(())
    }

    fn revalidate(&self) -> bool {
        self.paging.matches_exact(
            self.owner_pid,
            self.root,
            self.address_space_incarnation,
            self.root_incarnation,
            self.address_revision,
            self.start,
            self.len,
        )
    }

    fn matches_exact(
        &self,
        owner_pid: u32,
        root: u64,
        address_space_incarnation: u64,
        root_incarnation: u64,
        address_revision: u64,
        start: u64,
        len: usize,
    ) -> bool {
        self.owner_pid == owner_pid
            && self.root == root
            && self.address_space_incarnation == address_space_incarnation
            && self.root_incarnation == root_incarnation
            && self.address_revision == address_revision
            && self.start == start
            && self.len == len
            && self.revalidate()
    }

    fn physical_for_byte(&self, uva: u64) -> Option<u64> {
        let (page_index, in_page) = log_sink_page_location(self.start, self.len, uva)?;
        if page_index >= self.page_count {
            return None;
        }
        self.page_bases.get(page_index)?.checked_add(in_page)
    }

    fn pointer_for_byte(&self, uva: u64) -> Option<*mut u8> {
        let physical = self.physical_for_byte(uva)?;
        Some(phys_to_virt(self.physical_memory_offset, physical).as_mut_ptr::<u8>())
    }

    fn read_byte(&self, uva: u64) -> Option<u8> {
        let pointer = self.pointer_for_byte(uva)?;
        Some(unsafe { core::ptr::read_volatile(pointer) })
    }

    fn write_byte(&self, uva: u64, value: u8) -> bool {
        let Some(pointer) = self.pointer_for_byte(uva) else {
            return false;
        };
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
        Some(
            phys_to_virt(self.physical_memory_offset, physical)
                .as_mut_ptr::<u8>()
                .cast::<AtomicU32>(),
        )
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
    let (cr3, _) = x86_64::registers::control::Cr3::read();
    let owner_cr3 = cr3.start_address().as_u64();
    if owner_cr3 == 0 || proc::PROC_TABLE.lock().get_opt(owner_pid).is_none() {
        None
    } else {
        Some((owner_pid, owner_cr3, generation_operation))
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
    owner_cr3: u64,
    owner_incarnation: u64,
    owner_root_incarnation: u64,
    owner_address_revision: u64,
    strict: bool,
    access: &LogSinkUserAccessCustodyV1,
) -> Result<u32, ()> {
    let generation = reserve_sink_generation_locked(id)?;
    LOG_SINK_BUF_UVA[id].store(buf_uva, Ordering::Release);
    LOG_SINK_BUF_SIZE[id].store(buf_size as u32, Ordering::Release);
    LOG_SINK_OWNER_CR3[id].store(owner_cr3, Ordering::Release);
    LOG_SINK_OWNER_INCARNATION[id].store(owner_incarnation, Ordering::Release);
    LOG_SINK_OWNER_ROOT_INCARNATION[id].store(owner_root_incarnation, Ordering::Release);
    LOG_SINK_OWNER_ADDRESS_REVISION[id].store(owner_address_revision, Ordering::Release);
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
    if !access.matches_exact(
        owner_pid,
        owner_cr3,
        owner_incarnation,
        owner_root_incarnation,
        owner_address_revision,
        ring_uva,
        total_len,
    ) || !access.ring_header_is_exact(ring_uva, buf_size)
    {
        rollback_unpublished_sink_locked(id, generation);
        return Err(());
    }
    Ok(generation)
}

fn reserved_sink_matches_exact(
    id: usize,
    owner_pid: u32,
    owner_cr3: u64,
    owner_incarnation: u64,
    owner_root_incarnation: u64,
    owner_address_revision: u64,
    generation: u32,
) -> bool {
    LOG_SINK_LIFECYCLE[id].load(Ordering::Acquire) == LOG_SINK_RESERVED
        && LOG_SINK_HDR_UVA[id].load(Ordering::Acquire) == LOG_SINK_RESERVED_UVA
        && LOG_SINK_OWNER_PID[id].load(Ordering::Acquire) == owner_pid
        && LOG_SINK_OWNER_CR3[id].load(Ordering::Acquire) == owner_cr3
        && LOG_SINK_OWNER_INCARNATION[id].load(Ordering::Acquire) == owner_incarnation
        && LOG_SINK_OWNER_ROOT_INCARNATION[id].load(Ordering::Acquire) == owner_root_incarnation
        && LOG_SINK_OWNER_ADDRESS_REVISION[id].load(Ordering::Acquire) == owner_address_revision
        && LOG_SINK_GENERATION[id].load(Ordering::Acquire) == generation
        && LOG_SINK_FLAGS[id].load(Ordering::Acquire) & LOG_SINK_CAPABILITY_FLAG_STRICT as u32 != 0
}

fn rollback_claimed_sink_exact_or_fail_stop(
    id: usize,
    owner_pid: u32,
    owner_cr3: u64,
    owner_incarnation: u64,
    owner_root_incarnation: u64,
    owner_address_revision: u64,
    generation: u32,
) {
    let _guard = LOG_SINK_LOCKS[id].lock();
    if !reserved_sink_matches_exact(
        id,
        owner_pid,
        owner_cr3,
        owner_incarnation,
        owner_root_incarnation,
        owner_address_revision,
        generation,
    ) {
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
    let Some((owner_pid, owner_cr3, _generation_operation)) = current_owner() else {
        return (-EACCES) as usize;
    };
    let access = match LogSinkUserAccessCustodyV1::capture(
        owner_pid, owner_cr3, None, None, None, ring_uva, total_len,
    ) {
        Ok(access) if access.ring_header_is_exact(ring_uva, buf_size) => access,
        _ => return (-EACCES) as usize,
    };
    let owner_incarnation = access.address_space_incarnation;
    let owner_root_incarnation = access.root_incarnation;
    let owner_address_revision = access.address_revision;
    let Some(id) = reserve_dynamic_sink() else {
        return (-EBUSY) as usize;
    };
    let generation = {
        let _guard = LOG_SINK_LOCKS[id].lock();
        let generation = match initialize_reserved_sink(
            id,
            ring_uva,
            buf_uva,
            buf_size,
            total_len,
            owner_pid,
            owner_cr3,
            owner_incarnation,
            owner_root_incarnation,
            owner_address_revision,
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
    let Some((owner_pid, owner_cr3, _generation_operation)) = current_owner() else {
        return (-EACCES) as usize;
    };
    let access = match LogSinkUserAccessCustodyV1::capture(
        owner_pid, owner_cr3, None, None, None, ring_uva, total_len,
    ) {
        Ok(access) if access.ring_header_is_exact(ring_uva, buf_size) => access,
        _ => return (-EACCES) as usize,
    };
    let owner_incarnation = access.address_space_incarnation;
    let owner_root_incarnation = access.root_incarnation;
    let owner_address_revision = access.address_revision;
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
        owner_cr3,
        owner_incarnation,
        owner_root_incarnation,
        owner_address_revision,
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
            owner_cr3,
            owner_incarnation,
            owner_root_incarnation,
            owner_address_revision,
            generation,
        );
        resource_claim.rollback_capability_publication();
        return (-EACCES) as usize;
    }
    let activation_access = match LogSinkUserAccessCustodyV1::capture(
        owner_pid,
        owner_cr3,
        Some(owner_incarnation),
        Some(owner_root_incarnation),
        Some(owner_address_revision),
        ring_uva,
        total_len,
    ) {
        Ok(access) if access.ring_header_is_exact(ring_uva, buf_size) => access,
        _ => {
            rollback_claimed_sink_exact_or_fail_stop(
                id,
                owner_pid,
                owner_cr3,
                owner_incarnation,
                owner_root_incarnation,
                owner_address_revision,
                generation,
            );
            resource_claim.rollback_capability_publication();
            return (-EACCES) as usize;
        }
    };
    // The callback runs without sink or user-address locks. A fresh exact
    // custody closes activation after publication.
    let guard = LOG_SINK_LOCKS[id].lock();
    let local_exact = reserved_sink_matches_exact(
        id,
        owner_pid,
        owner_cr3,
        owner_incarnation,
        owner_root_incarnation,
        owner_address_revision,
        generation,
    );
    if !local_exact
        || !activation_access.matches_exact(
            owner_pid,
            owner_cr3,
            owner_incarnation,
            owner_root_incarnation,
            owner_address_revision,
            ring_uva,
            total_len,
        )
        || !activation_access.ring_header_is_exact(ring_uva, buf_size)
    {
        if !local_exact {
            drop(guard);
            drop(activation_access);
            log_sink_capability_publication_fail_stop();
        }
        rollback_unpublished_sink_locked(id, generation);
        drop(guard);
        drop(activation_access);
        resource_claim.rollback_capability_publication();
        return (-EACCES) as usize;
    }
    LOG_SINK_HDR_UVA[id].store(ring_uva, Ordering::Release);
    LOG_SINK_LIFECYCLE[id].store(LOG_SINK_ACTIVE, Ordering::Release);
    drop(guard);
    drop(activation_access);
    resource_claim.complete_capability_publication();
    id
}

pub fn sys_exo_bind_stdout_current(ring_uva: usize, total_len: usize) -> usize {
    // Treat legacy stdout ring bind as a reserved sink id (1) and make it default.
    let Some((ring_uva, buf_uva, buf_size)) = validate_registration_range(ring_uva, total_len)
    else {
        return (-EINVAL) as usize;
    };
    let Some((owner_pid, owner_cr3, _generation_operation)) = current_owner() else {
        return (-EACCES) as usize;
    };
    let access = match LogSinkUserAccessCustodyV1::capture(
        owner_pid, owner_cr3, None, None, None, ring_uva, total_len,
    ) {
        Ok(access) if access.ring_header_is_exact(ring_uva, buf_size) => access,
        _ => return (-EACCES) as usize,
    };
    let owner_incarnation = access.address_space_incarnation;
    let owner_root_incarnation = access.root_incarnation;
    let owner_address_revision = access.address_revision;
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
            owner_cr3,
            owner_incarnation,
            owner_root_incarnation,
            owner_address_revision,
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
    let owner_cr3 = LOG_SINK_OWNER_CR3[sink_id].load(Ordering::Acquire);
    let owner_incarnation = LOG_SINK_OWNER_INCARNATION[sink_id].load(Ordering::Acquire);
    let owner_root_incarnation = LOG_SINK_OWNER_ROOT_INCARNATION[sink_id].load(Ordering::Acquire);
    let owner_address_revision = LOG_SINK_OWNER_ADDRESS_REVISION[sink_id].load(Ordering::Acquire);
    let owner_pid = LOG_SINK_OWNER_PID[sink_id].load(Ordering::Acquire);
    if hdr_uva == 0
        || hdr_uva == LOG_SINK_RESERVED_UVA
        || buf_uva == 0
        || cap_u32 == 0
        || owner_pid == 0
        || owner_cr3 == 0
        || owner_incarnation == 0
        || owner_root_incarnation == 0
        || owner_address_revision == 0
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
        owner_cr3,
        Some(owner_incarnation),
        Some(owner_root_incarnation),
        Some(owner_address_revision),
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
        || LOG_SINK_OWNER_CR3[sink_id].load(Ordering::Acquire) != owner_cr3
        || LOG_SINK_OWNER_INCARNATION[sink_id].load(Ordering::Acquire) != owner_incarnation
        || LOG_SINK_OWNER_ROOT_INCARNATION[sink_id].load(Ordering::Acquire)
            != owner_root_incarnation
        || LOG_SINK_OWNER_ADDRESS_REVISION[sink_id].load(Ordering::Acquire)
            != owner_address_revision
        || LOG_SINK_OWNER_PID[sink_id].load(Ordering::Acquire) != owner_pid
        || LOG_SINK_LIFECYCLE[sink_id].load(Ordering::Acquire) != LOG_SINK_ACTIVE
        || LOG_SINK_GENERATION[sink_id].load(Ordering::Acquire) != expected_generation
        || (!explicit_binding
            && LOG_SINK_FLAGS[sink_id].load(Ordering::Acquire)
                & LOG_SINK_CAPABILITY_FLAG_STRICT as u32
                != 0)
        || !access.matches_exact(
            owner_pid,
            owner_cr3,
            owner_incarnation,
            owner_root_incarnation,
            owner_address_revision,
            hdr_uva,
            total_len,
        )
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
