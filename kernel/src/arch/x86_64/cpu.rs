pub use crate::arch::core_geometry::MAX_CORE;
const AP_STACK_SIZE: usize = 64 * 1024;

#[repr(C)]
#[derive(Default, Debug, Clone, Copy)]
pub struct KernelGsData {
    pub kernel_stack: u64, // GS:[0]
    pub user_stack: u64,   // GS:[8]
    pub user_rip: u64,     // GS:[16]
}

// Per-CPU GS データテーブル
#[unsafe(no_mangle)]
pub static mut GS_DATA: [KernelGsData; MAX_CORE] = [KernelGsData {
    kernel_stack: 0,
    user_stack: 0,
    user_rip: 0,
}; MAX_CORE];

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

const INVALID_APIC_ID: u32 = u32::MAX;
const AP_SLOT_EMPTY: u32 = 0;
const AP_SLOT_PREPARING: u32 = 1;
const AP_SLOT_ONLINE: u32 = 2;
const AP_SLOT_INVALIDATED: u32 = 3;
const AP_BOOT_OWNER_NONE: u32 = 0;
const AP_BOOT_OWNER_BSP: u32 = 1;
const AP_BOOT_OWNER_AP: u32 = 2;
const AP_BOOT_OWNER_INVALIDATED: u32 = 3;

/// Bit `n` identifies an online logical CPU slot. A slot is not an APIC ID;
/// the coherent slot-to-APIC map below is the only IPI destination authority.
static ONLINE_CPU_BITMAP: AtomicU32 = AtomicU32::new(0);
static CPU_SLOT_APIC_IDS: [AtomicU32; MAX_CORE] = {
    const INVALID: AtomicU32 = AtomicU32::new(INVALID_APIC_ID);
    [INVALID; MAX_CORE]
};
static CPU_SLOT_STATES: [AtomicU32; MAX_CORE] = {
    const EMPTY: AtomicU32 = AtomicU32::new(AP_SLOT_EMPTY);
    [EMPTY; MAX_CORE]
};
static CPU_SLOT_NONCES: [AtomicU64; MAX_CORE] = {
    const ZERO: AtomicU64 = AtomicU64::new(0);
    [ZERO; MAX_CORE]
};
static CPU_SLOT_BOOT_OWNERS: [AtomicU32; MAX_CORE] = {
    const NONE: AtomicU32 = AtomicU32::new(AP_BOOT_OWNER_NONE);
    [NONE; MAX_CORE]
};
static BSP_APIC_ID: AtomicU32 = AtomicU32::new(INVALID_APIC_ID);
static NEXT_AP_BOOT_NONCE: AtomicU64 = AtomicU64::new(1);
static ONLINE_TOPOLOGY_READERS: AtomicU32 = AtomicU32::new(0);
// Even values are stable snapshots; odd values serialize one topology writer.
// The externally visible generation starts at one and is never reset.
static ONLINE_CPU_TOPOLOGY_SEQUENCE: AtomicU64 = AtomicU64::new(2);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OnlineTopologyUpdateErrorV1 {
    GenerationExhausted,
    NonceExhausted,
    ApicIdOutOfRange,
    X2ApicUnsupported,
    SlotConflict,
    SlotExhausted,
    InvalidDescriptor,
    StaleNonce,
    TopologyReadersActive,
    CurrentExecutionPublicationRejected,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ApBootDescriptorV1 {
    pub apic_id: u32,
    pub logical_slot: u32,
    pub nonce: u64,
}

impl ApBootDescriptorV1 {
    fn slot(self) -> Result<usize, OnlineTopologyUpdateErrorV1> {
        let slot = usize::try_from(self.logical_slot)
            .map_err(|_| OnlineTopologyUpdateErrorV1::InvalidDescriptor)?;
        (slot < MAX_CORE && slot != 0)
            .then_some(slot)
            .ok_or(OnlineTopologyUpdateErrorV1::InvalidDescriptor)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OnlineCpuTopologySnapshotV1 {
    pub bitmap: u64,
    pub generation: u64,
    apic_ids: [u32; MAX_CORE],
    slot_states: [u32; MAX_CORE],
}

impl OnlineCpuTopologySnapshotV1 {
    pub fn apic_id_for_online_slot(self, slot: usize) -> Option<u8> {
        if slot >= MAX_CORE || self.bitmap & (1u64 << slot) == 0 {
            return None;
        }
        u8::try_from(self.apic_ids[slot]).ok()
    }

    pub fn slot_for_apic_id(self, apic_id: u32) -> Option<usize> {
        self.apic_ids.iter().enumerate().find_map(|(slot, mapped)| {
            (self.bitmap & (1u64 << slot) != 0 && *mapped == apic_id).then_some(slot)
        })
    }
}

/// Pins one coherent online topology generation. Writers never wait for a
/// reader: they fail closed with `TopologyReadersActive` instead.
pub struct OnlineTopologyReadGuardV1 {
    snapshot: OnlineCpuTopologySnapshotV1,
}

impl OnlineTopologyReadGuardV1 {
    pub fn snapshot(&self) -> OnlineCpuTopologySnapshotV1 {
        self.snapshot
    }
}

impl Drop for OnlineTopologyReadGuardV1 {
    fn drop(&mut self) {
        let previous = ONLINE_TOPOLOGY_READERS.fetch_sub(1, Ordering::Release);
        debug_assert!(previous != 0);
    }
}

pub fn online_cpu_topology_read_v1() -> OnlineTopologyReadGuardV1 {
    loop {
        let before = ONLINE_CPU_TOPOLOGY_SEQUENCE.load(Ordering::Acquire);
        if before & 1 != 0 {
            core::hint::spin_loop();
            continue;
        }
        let previous = ONLINE_TOPOLOGY_READERS.fetch_add(1, Ordering::Acquire);
        if previous == u32::MAX {
            ONLINE_TOPOLOGY_READERS.fetch_sub(1, Ordering::Release);
            panic!("online topology reader count exhausted");
        }
        if ONLINE_CPU_TOPOLOGY_SEQUENCE.load(Ordering::Acquire) != before {
            ONLINE_TOPOLOGY_READERS.fetch_sub(1, Ordering::Release);
            continue;
        }
        let bitmap = u64::from(ONLINE_CPU_BITMAP.load(Ordering::Acquire));
        let mut apic_ids = [INVALID_APIC_ID; MAX_CORE];
        let mut slot_states = [AP_SLOT_EMPTY; MAX_CORE];
        for slot in 0..MAX_CORE {
            apic_ids[slot] = CPU_SLOT_APIC_IDS[slot].load(Ordering::Acquire);
            slot_states[slot] = CPU_SLOT_STATES[slot].load(Ordering::Acquire);
        }
        if ONLINE_CPU_TOPOLOGY_SEQUENCE.load(Ordering::Acquire) == before {
            return OnlineTopologyReadGuardV1 {
                snapshot: OnlineCpuTopologySnapshotV1 {
                    bitmap,
                    generation: before / 2,
                    apic_ids,
                    slot_states,
                },
            };
        }
        ONLINE_TOPOLOGY_READERS.fetch_sub(1, Ordering::Release);
    }
}

/// Establish the BSP in logical slot zero independently of its sparse xAPIC
/// identity. x2APIC mode is rejected rather than truncated to eight bits.
pub fn initialize_bsp_topology_v1(apic_id: u32) -> Result<usize, OnlineTopologyUpdateErrorV1> {
    validate_xapic_id(apic_id)?;
    with_topology_writer(|_| {
        let current_bsp = BSP_APIC_ID.load(Ordering::Acquire);
        if current_bsp != INVALID_APIC_ID && current_bsp != apic_id {
            return Err(OnlineTopologyUpdateErrorV1::SlotConflict);
        }
        let mapped = CPU_SLOT_APIC_IDS[0].load(Ordering::Acquire);
        if mapped != INVALID_APIC_ID && mapped != apic_id {
            return Err(OnlineTopologyUpdateErrorV1::SlotConflict);
        }
        let bitmap = ONLINE_CPU_BITMAP.load(Ordering::Acquire);
        if bitmap != 0 && bitmap != 1 {
            return Err(OnlineTopologyUpdateErrorV1::SlotConflict);
        }
        BSP_APIC_ID.store(apic_id, Ordering::Relaxed);
        CPU_SLOT_APIC_IDS[0].store(apic_id, Ordering::Relaxed);
        CPU_SLOT_NONCES[0].store(0, Ordering::Relaxed);
        CPU_SLOT_BOOT_OWNERS[0].store(AP_BOOT_OWNER_NONE, Ordering::Relaxed);
        CPU_SLOT_STATES[0].store(AP_SLOT_ONLINE, Ordering::Relaxed);
        ONLINE_CPU_BITMAP.store(1, Ordering::Release);
        Ok(0)
    })
}

/// Non-copy BSP ownership of one private AP descriptor. Dropping an unfinished
/// reservation attempts the same exact invalidation transition as timeout.
pub struct ApBootReservationV1 {
    descriptor: ApBootDescriptorV1,
    active: bool,
}

impl ApBootReservationV1 {
    pub fn descriptor(&self) -> ApBootDescriptorV1 {
        self.descriptor
    }

    pub fn is_online(&self) -> bool {
        let Ok(slot) = self.descriptor.slot() else {
            return false;
        };
        descriptor_is_online_in_stable_generation(slot, self.descriptor)
    }

    pub fn complete(mut self) -> Result<usize, OnlineTopologyUpdateErrorV1> {
        if !self.is_online() {
            return Err(OnlineTopologyUpdateErrorV1::InvalidDescriptor);
        }
        self.active = false;
        self.descriptor.slot()
    }

    pub fn invalidate_timeout(&mut self) -> Result<bool, OnlineTopologyUpdateErrorV1> {
        if !self.active {
            return Ok(false);
        }
        let invalidated = invalidate_descriptor_from_owner(self.descriptor, AP_BOOT_OWNER_BSP)?;
        if invalidated {
            self.active = false;
        }
        Ok(invalidated)
    }
}

impl Drop for ApBootReservationV1 {
    fn drop(&mut self) {
        if self.active {
            invalidate_descriptor_or_fail_stop(self.descriptor, AP_BOOT_OWNER_BSP);
            self.active = false;
        }
    }
}

pub fn reserve_ap_boot_v1(
    apic_id: u32,
) -> Result<ApBootReservationV1, OnlineTopologyUpdateErrorV1> {
    validate_xapic_id(apic_id)?;
    let nonce = next_ap_boot_nonce()?;
    let descriptor = with_topology_writer(|_| {
        for slot in 0..MAX_CORE {
            let state = CPU_SLOT_STATES[slot].load(Ordering::Acquire);
            if CPU_SLOT_APIC_IDS[slot].load(Ordering::Acquire) == apic_id
                && matches!(state, AP_SLOT_PREPARING | AP_SLOT_ONLINE)
            {
                return Err(OnlineTopologyUpdateErrorV1::SlotConflict);
            }
        }
        let slot = (1..MAX_CORE)
            // INVALIDATED is a tombstone. Reusing it would let a very late
            // SIPI for the same xAPIC identity observe a newer shared nonce.
            .find(|slot| CPU_SLOT_STATES[*slot].load(Ordering::Acquire) == AP_SLOT_EMPTY)
            .ok_or(OnlineTopologyUpdateErrorV1::SlotExhausted)?;
        let descriptor = ApBootDescriptorV1 {
            apic_id,
            logical_slot: slot as u32,
            nonce,
        };
        CPU_SLOT_APIC_IDS[slot].store(apic_id, Ordering::Relaxed);
        CPU_SLOT_NONCES[slot].store(nonce, Ordering::Relaxed);
        CPU_SLOT_BOOT_OWNERS[slot].store(AP_BOOT_OWNER_BSP, Ordering::Relaxed);
        CPU_SLOT_STATES[slot].store(AP_SLOT_PREPARING, Ordering::Release);
        Ok(descriptor)
    })?;
    Ok(ApBootReservationV1 {
        descriptor,
        active: true,
    })
}

/// Non-copy AP ownership of a descriptor. Timeout and AP claim compete on one
/// exact owner CAS, so a late AP cannot touch per-core state after invalidation.
pub struct ApBootClaimV1 {
    descriptor: ApBootDescriptorV1,
    active: bool,
}

impl ApBootClaimV1 {
    pub fn logical_slot(&self) -> usize {
        self.descriptor.logical_slot as usize
    }

    pub fn publish_online(
        &mut self,
        publish_current_empty: impl FnOnce(usize, u64) -> Result<(), OnlineTopologyUpdateErrorV1>,
    ) -> Result<usize, OnlineTopologyUpdateErrorV1> {
        let slot = self.descriptor.slot()?;
        with_topology_writer(|generation| {
            if !descriptor_fields_match(slot, self.descriptor)
                || CPU_SLOT_BOOT_OWNERS[slot].load(Ordering::Acquire) != AP_BOOT_OWNER_AP
                || CPU_SLOT_STATES[slot].load(Ordering::Acquire) != AP_SLOT_PREPARING
            {
                return Err(OnlineTopologyUpdateErrorV1::StaleNonce);
            }
            // Keep the topology sequence odd until the AP's current-execution
            // state is finalized for this exact generation. No stable reader
            // may observe an ONLINE slot whose current state is still absent.
            publish_current_empty(slot, generation)?;
            let bitmap = ONLINE_CPU_BITMAP.load(Ordering::Acquire);
            CPU_SLOT_STATES[slot].store(AP_SLOT_ONLINE, Ordering::Relaxed);
            CPU_SLOT_BOOT_OWNERS[slot].store(AP_BOOT_OWNER_NONE, Ordering::Relaxed);
            ONLINE_CPU_BITMAP.store(bitmap | (1u32 << slot), Ordering::Release);
            Ok(slot)
        })?;
        self.active = false;
        Ok(slot)
    }
}

impl Drop for ApBootClaimV1 {
    fn drop(&mut self) {
        if self.active {
            invalidate_descriptor_or_fail_stop(self.descriptor, AP_BOOT_OWNER_AP);
            self.active = false;
        }
    }
}

pub fn claim_ap_boot_descriptor_v1(
    descriptor: ApBootDescriptorV1,
) -> Result<ApBootClaimV1, OnlineTopologyUpdateErrorV1> {
    let observed_apic_id = current_apic_id_v1()?;
    if observed_apic_id != descriptor.apic_id {
        return Err(OnlineTopologyUpdateErrorV1::InvalidDescriptor);
    }
    let slot = descriptor.slot()?;
    if !descriptor_fields_match(slot, descriptor)
        || CPU_SLOT_STATES[slot].load(Ordering::Acquire) != AP_SLOT_PREPARING
    {
        return Err(OnlineTopologyUpdateErrorV1::StaleNonce);
    }
    CPU_SLOT_BOOT_OWNERS[slot]
        .compare_exchange(
            AP_BOOT_OWNER_BSP,
            AP_BOOT_OWNER_AP,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .map_err(|_| OnlineTopologyUpdateErrorV1::StaleNonce)?;
    if !descriptor_fields_match(slot, descriptor)
        || CPU_SLOT_STATES[slot].load(Ordering::Acquire) != AP_SLOT_PREPARING
    {
        let _ = CPU_SLOT_BOOT_OWNERS[slot].compare_exchange(
            AP_BOOT_OWNER_AP,
            AP_BOOT_OWNER_BSP,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        return Err(OnlineTopologyUpdateErrorV1::StaleNonce);
    }
    Ok(ApBootClaimV1 {
        descriptor,
        active: true,
    })
}

fn invalidate_descriptor_from_owner(
    descriptor: ApBootDescriptorV1,
    expected_owner: u32,
) -> Result<bool, OnlineTopologyUpdateErrorV1> {
    let slot = descriptor.slot()?;
    if !descriptor_fields_match(slot, descriptor) {
        return Ok(false);
    }
    if CPU_SLOT_BOOT_OWNERS[slot]
        .compare_exchange(
            expected_owner,
            AP_BOOT_OWNER_INVALIDATED,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_err()
    {
        return Ok(false);
    }
    let result = with_topology_writer(|_| {
        if !descriptor_fields_match(slot, descriptor)
            || CPU_SLOT_STATES[slot].load(Ordering::Acquire) != AP_SLOT_PREPARING
        {
            return Ok(false);
        }
        CPU_SLOT_STATES[slot].store(AP_SLOT_INVALIDATED, Ordering::Release);
        Ok(true)
    });
    if !matches!(result, Ok(true)) {
        let _ = CPU_SLOT_BOOT_OWNERS[slot].compare_exchange(
            AP_BOOT_OWNER_INVALIDATED,
            expected_owner,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
    result
}

fn invalidate_descriptor_or_fail_stop(descriptor: ApBootDescriptorV1, expected_owner: u32) {
    if !matches!(
        invalidate_descriptor_from_owner(descriptor, expected_owner),
        Ok(true)
    ) {
        topology_lifecycle_fail_stop();
    }
}

#[cold]
#[track_caller]
fn topology_lifecycle_fail_stop() -> ! {
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::PlatformStopReason::X86TopologyLifecycle,
        &[],
    )
}

fn descriptor_fields_match(slot: usize, descriptor: ApBootDescriptorV1) -> bool {
    slot < MAX_CORE
        && CPU_SLOT_APIC_IDS[slot].load(Ordering::Acquire) == descriptor.apic_id
        && CPU_SLOT_NONCES[slot].load(Ordering::Acquire) == descriptor.nonce
}

fn descriptor_is_online_in_stable_generation(slot: usize, descriptor: ApBootDescriptorV1) -> bool {
    let before = ONLINE_CPU_TOPOLOGY_SEQUENCE.load(Ordering::Acquire);
    if before & 1 != 0 {
        return false;
    }
    let online = descriptor_fields_match(slot, descriptor)
        && CPU_SLOT_STATES[slot].load(Ordering::Acquire) == AP_SLOT_ONLINE
        && ONLINE_CPU_BITMAP.load(Ordering::Acquire) & (1u32 << slot) != 0;
    online && ONLINE_CPU_TOPOLOGY_SEQUENCE.load(Ordering::Acquire) == before
}

fn next_ap_boot_nonce() -> Result<u64, OnlineTopologyUpdateErrorV1> {
    loop {
        let nonce = NEXT_AP_BOOT_NONCE.load(Ordering::Acquire);
        if nonce == 0 || nonce == u64::MAX {
            return Err(OnlineTopologyUpdateErrorV1::NonceExhausted);
        }
        if NEXT_AP_BOOT_NONCE
            .compare_exchange(nonce, nonce + 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            return Ok(nonce);
        }
    }
}

pub fn is_apic_id_online_v1(apic_id: u32) -> bool {
    online_cpu_topology_snapshot()
        .slot_for_apic_id(apic_id)
        .is_some()
}

/// Returns one coherent bitmap, generation and logical-slot/APIC-ID mapping.
pub fn online_cpu_topology_snapshot() -> OnlineCpuTopologySnapshotV1 {
    online_cpu_topology_read_v1().snapshot()
}

fn validate_xapic_id(apic_id: u32) -> Result<(), OnlineTopologyUpdateErrorV1> {
    u8::try_from(apic_id)
        .map(|_| ())
        .map_err(|_| OnlineTopologyUpdateErrorV1::ApicIdOutOfRange)
}

fn with_topology_writer<T>(
    update: impl FnOnce(u64) -> Result<T, OnlineTopologyUpdateErrorV1>,
) -> Result<T, OnlineTopologyUpdateErrorV1> {
    if ONLINE_TOPOLOGY_READERS.load(Ordering::Acquire) != 0 {
        return Err(OnlineTopologyUpdateErrorV1::TopologyReadersActive);
    }
    let sequence = ONLINE_CPU_TOPOLOGY_SEQUENCE.load(Ordering::Acquire);
    if sequence & 1 != 0 {
        return Err(OnlineTopologyUpdateErrorV1::SlotConflict);
    }
    if sequence > u64::MAX - 2 {
        return Err(OnlineTopologyUpdateErrorV1::GenerationExhausted);
    }
    ONLINE_CPU_TOPOLOGY_SEQUENCE
        .compare_exchange(sequence, sequence | 1, Ordering::AcqRel, Ordering::Acquire)
        .map_err(|_| OnlineTopologyUpdateErrorV1::SlotConflict)?;
    if ONLINE_TOPOLOGY_READERS.load(Ordering::Acquire) != 0 {
        ONLINE_CPU_TOPOLOGY_SEQUENCE.store(sequence, Ordering::Release);
        return Err(OnlineTopologyUpdateErrorV1::TopologyReadersActive);
    }
    let result = update(sequence / 2 + 1);
    // Writer callbacks must validate before mutation. A rejected callback
    // therefore republishes the exact prior generation; successful callbacks
    // publish the next stable generation. Post-mutation invariant loss is
    // fail-stop at the callback owner and never returns Err here.
    let published_sequence = if result.is_ok() {
        sequence + 2
    } else {
        sequence
    };
    ONLINE_CPU_TOPOLOGY_SEQUENCE.store(published_sequence, Ordering::Release);
    result
}

/// Read the current xAPIC ID without depending on the direct-map/LAPIC MMIO
/// bootstrap. Active x2APIC mode is explicitly unsupported.
#[inline]
pub fn current_apic_id_v1() -> Result<u32, OnlineTopologyUpdateErrorV1> {
    let mut low: u32;
    let mut high: u32;
    unsafe {
        core::arch::asm!(
            "rdmsr",
            in("ecx") 0x1bu32,
            out("eax") low,
            out("edx") high,
            options(nomem, nostack, preserves_flags),
        );
    }
    let apic_base = (u64::from(high) << 32) | u64::from(low);
    if apic_base & (1u64 << 10) != 0 {
        return Err(OnlineTopologyUpdateErrorV1::X2ApicUnsupported);
    }
    let leaf = core::arch::x86_64::__cpuid(1);
    Ok((leaf.ebx >> 24) & 0xff)
}

/// Runtime core identity is the exact assigned logical slot. There is no raw
/// APIC fallback and no bounded-array clamp.
#[inline]
pub fn current_core_id() -> usize {
    current_topology_slot_v1().expect("current xAPIC ID has no assigned logical CPU slot")
}

/// Stop-path variant: a stop may happen inside this core's own topology
/// publication, so it reads the slot owning this APIC ID without waiting for
/// the publication sequence to settle.
pub(crate) fn current_topology_slot_for_stop_v1() -> Option<usize> {
    let apic_id = current_apic_id_v1().ok()?;
    (0..MAX_CORE).find(|slot| CPU_SLOT_APIC_IDS[*slot].load(Ordering::Acquire) == apic_id)
}

#[inline]
pub fn current_topology_slot_v1() -> Option<usize> {
    let apic_id = current_apic_id_v1().ok()?;
    loop {
        let before = ONLINE_CPU_TOPOLOGY_SEQUENCE.load(Ordering::Acquire);
        if before & 1 != 0 {
            core::hint::spin_loop();
            continue;
        }
        let slot = (0..MAX_CORE).find(|slot| {
            CPU_SLOT_APIC_IDS[*slot].load(Ordering::Acquire) == apic_id
                && matches!(
                    CPU_SLOT_STATES[*slot].load(Ordering::Acquire),
                    AP_SLOT_PREPARING | AP_SLOT_ONLINE
                )
        });
        if ONLINE_CPU_TOPOLOGY_SEQUENCE.load(Ordering::Acquire) == before {
            return slot;
        }
    }
}

#[repr(C, align(4096))]
#[derive(Clone, Copy)]
struct ApStack([u8; AP_STACK_SIZE]);

// AP 用スタック (64KiB×MAX_CORE) ― logical slot でのみ索引する。
static mut STACKS: [ApStack; MAX_CORE] = [ApStack([0; AP_STACK_SIZE]); MAX_CORE];

/// 指定 logical slot のスタック頂点アドレス（上位方向）。
pub fn stack_top(logical_slot: usize) -> Option<u64> {
    if logical_slot >= MAX_CORE {
        return None;
    }
    unsafe {
        let base_ptr = STACKS[logical_slot].0.as_ptr();
        Some(base_ptr.add(AP_STACK_SIZE) as u64)
    }
}
