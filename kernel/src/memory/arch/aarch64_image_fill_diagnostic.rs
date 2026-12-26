//! Explicit diagnostic cfg only. The boot PID is a shape key, not a resident.
//! Actual owners protect all physical accesses. Return journals are untouched.
use super::*;
use crate::memory::allocator_provenance_core::{AllocationClassV1, AllocatorDomainV1};
use abi::image_fill_diagnostic as w;
use core::sync::atomic::{AtomicU64, Ordering};

#[repr(C, align(4096))]
pub(crate) struct Mirror {
    words: [AtomicU64; w::WORDS],
}
const _: () = assert!(core::mem::size_of::<Mirror>() == w::BYTES);
impl Mirror {
    const fn new() -> Self {
        let values = w::initial_words();
        let mut words = [const { AtomicU64::new(0) }; w::WORDS];
        let mut i = 0;
        while i < w::WORDS {
            words[i] = AtomicU64::new(values[i]);
            i += 1;
        }
        Self { words }
    }
    fn get(&self, word: usize) -> u64 {
        self.words[word].load(Ordering::Acquire)
    }
    fn set(&self, word: usize, value: u64) {
        self.words[word].store(value, Ordering::Relaxed);
    }
    fn increment(&self, word: usize) {
        let _ = self.words[word]
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1));
    }
    fn publish(&self, update: impl FnOnce(&Self)) {
        let before = self.get(w::REVISION);
        let Some(after) = before.checked_add(2) else {
            self.increment(w::LOSS);
            return;
        };
        if before & 1 != 0
            || self.words[w::REVISION]
                .compare_exchange(before, before + 1, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            self.increment(w::LOSS);
            return;
        }
        update(self);
        self.words[w::REVISION].store(after, Ordering::Release);
    }
    fn identity(&self, word: usize, id: AllocationIdentityV1) {
        let domain = match id.domain() {
            AllocatorDomainV1::UserPage4K => 1,
            AllocatorDomainV1::UserBlock2M => 2,
        };
        let class = match id.class() {
            AllocationClassV1::UserData => 1,
            AllocationClassV1::TranslationTable => 2,
            AllocationClassV1::BootInfoBlock => 3,
            AllocationClassV1::LowUserBlock => 4,
        };
        for (i, value) in [
            id.allocation_id(),
            id.generation(),
            domain,
            class,
            id.physical_start(),
            id.byte_len(),
        ]
        .into_iter()
        .enumerate()
        {
            self.set(word + i, value);
        }
    }
    fn allocations(&self, kind: u64, ids: &[AllocationIdentityV1]) {
        let offset = self.get(w::ALLOCATIONS) as usize;
        if ids.len() > w::ALLOCATION_CAPACITY.saturating_sub(offset) {
            self.increment(w::OVERFLOW);
            return;
        }
        for (index, id) in ids.iter().copied().enumerate() {
            let word = w::ALLOCATIONS_OFFSET / 8 + (offset + index) * 8;
            self.set(word, kind);
            self.identity(word + 1, id);
        }
        self.set(w::ALLOCATIONS, (offset + ids.len()) as u64);
    }
    fn returned(&self, start: usize, ids: &[AllocationIdentityV1]) -> u64 {
        let mut count = 0;
        for (index, id) in ids.iter().copied().enumerate() {
            let absent = paging::observe_user_page_allocation_exact(id).is_none();
            if start + index < w::ALLOCATION_CAPACITY {
                self.set(
                    w::ALLOCATIONS_OFFSET / 8 + (start + index) * 8 + 7,
                    u64::from(absent),
                );
            }
            count += u64::from(absent);
        }
        count
    }
}
#[used]
#[unsafe(no_mangle)]
static KAGIROI_IMAGE_FILL_DIAGNOSTIC_V1: Mirror = Mirror::new();
fn mirror() -> &'static Mirror {
    &KAGIROI_IMAGE_FILL_DIAGNOSTIC_V1
}
static SEED: [u8; 8192] = [0xa5; 8192];
static PAYLOAD: [u8; 8192] = [0x5a; 8192];
const VA: u64 = 0x0000_0003_4000_0000;
const SHAPE_PID: u32 = 0x1ff0;

fn page_equals(id: AllocationIdentityV1, expected: impl Fn(usize) -> u8) -> bool {
    if paging::observe_user_page_allocation_exact(id).is_none() {
        return false;
    }
    // Caller holds the actual unpublished builder journal; no foreign leaf.
    let bytes =
        unsafe { core::slice::from_raw_parts(paging::phys_to_virt(id.physical_start()), 4096) };
    bytes
        .iter()
        .copied()
        .enumerate()
        .all(|(i, byte)| byte == expected(i))
}
fn boot_case(
    identity: UnpublishedGenerationIdentityV1,
    case: usize,
    stale: Option<AllocationIdentityV1>,
) -> Option<AllocationIdentityV1> {
    let pages = if (3..=5).contains(&case) { 2 } else { 1 };
    let expected = [0, 0, EBUSY, EBUSY, EINVAL, EBUSY, 0][case];
    let mut builder = AarchImageReplacementMemoryBuilderV1::new(identity);
    for index in 0..pages {
        if builder
            .stage_page(VA + index as u64 * PAGE_SIZE, 3)
            .is_err()
        {
            drop(builder);
            mirror().publish(|m| m.set(w::FIRST_FAILURE, case as u64 + 1));
            return None;
        }
    }
    let first = builder.allocations[0];
    let second = builder.allocations.get(1).copied();
    if builder.fill(VA, &SEED[..pages * 4096]).is_err() {
        drop(builder);
        mirror().publish(|m| m.set(w::FIRST_FAILURE, case as u64 + 1));
        return None;
    }
    let recycled = case == 1
        && stale.is_some_and(|old| {
            first.allocation_id() == old.allocation_id()
                && first.physical_start() == old.physical_start()
                && first.generation() > old.generation()
                && first.domain() == old.domain()
                && first.class() == old.class()
                && first.byte_len() == old.byte_len()
        });
    let saved_first = builder.pages[0];
    let saved_second = builder.pages.get(1).copied();
    match case {
        2 => builder.pages[0].allocation = stale.unwrap(),
        3 => builder.pages[1].allocation = first,
        4 => {
            builder.pages.pop();
        }
        5 => builder.pages[1].allocation = stale.unwrap(),
        _ => {}
    }
    let (address, bytes) = if case == 6 {
        (VA + 17, &PAYLOAD[..96])
    } else {
        (VA, &PAYLOAD[..pages * 4096])
    };
    let actual = builder.fill(address, bytes).err().unwrap_or(0);
    // Comparison data only: canonical allocation return journal never changed.
    builder.pages[0] = saved_first;
    if let Some(saved) = saved_second {
        if builder.pages.len() == 1 {
            builder.pages.push(saved);
        } else {
            builder.pages[1] = saved;
        }
    }
    let bytes_match = [Some(first), second]
        .into_iter()
        .enumerate()
        .all(|(page, id)| {
            id.is_none_or(|id| {
                page_equals(id, |offset| {
                    if expected != 0 {
                        0xa5
                    } else if case != 6 || (page == 0 && (17..113).contains(&offset)) {
                        0x5a
                    } else {
                        0xa5
                    }
                })
            })
        });
    drop(builder);
    let returned = [Some(first), second]
        .into_iter()
        .flatten()
        .filter(|id| paging::observe_user_page_allocation_exact(*id).is_none())
        .count();
    let passed = actual == expected
        && bytes_match
        && returned == pages
        && (case != 0 || first.generation() == 1)
        && (case != 1 || recycled);
    mirror().publish(|m| {
        let start = w::HEADER_BYTES / 8 + case * w::CASE_BYTES / 8;
        for (word, value) in [
            1,
            case as u64 + 1,
            expected as u64,
            actual as u64,
            pages as u64 * PAGE_SIZE,
            u64::from(bytes_match),
            pages as u64,
            returned as u64,
            u64::from(recycled),
        ]
        .into_iter()
        .enumerate()
        {
            m.set(start + word, value);
        }
        m.identity(start + 9, first);
        if let Some(second) = second {
            m.identity(start + 15, second);
        }
        m.set(w::BOOT_CASES, case as u64 + 1);
        if !passed && m.get(w::FIRST_FAILURE) == 0 {
            m.set(w::FIRST_FAILURE, case as u64 + 1);
        }
    });
    passed.then_some(first)
}
/// A failed diagnostic boot stops through the single primitive; the mirror
/// keeps the case detail and the record names the failing branch.
#[track_caller]
fn diagnostic_stop() -> ! {
    use crate::stop::{held, held_key as k};
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::MemoryStopReason::ImageFillDiagnostic,
        &[
            held(k::CODE, mirror().get(w::FIRST_FAILURE)),
            held(k::PHASE, mirror().get(w::PHASE)),
        ],
    )
}
#[track_caller]
fn retain_failed_tables(owner: paging::UnpublishedUserPageTablesOwnerV1) -> ! {
    core::mem::forget(owner);
    mirror().publish(|m| m.increment(w::UNCERTAIN));
    diagnostic_stop()
}
/// BSP, heap/MMU initialized, IRQs/secondaries/EL0 not yet started.
pub(crate) fn run_boot() {
    let Some(tables) = (unsafe { paging::alloc_user_pagetables() }) else {
        mirror().publish(|m| m.set(w::FIRST_FAILURE, 100));
        diagnostic_stop();
    };
    let Some(table_ids) = tables.diagnostic_table_identities() else {
        retain_failed_tables(tables);
    };
    let Some(generation) = tables.root_generation() else {
        retain_failed_tables(tables);
    };
    let Some(identity) = UnpublishedGenerationIdentityV1::try_new(
        SHAPE_PID,
        tables.tables().l0_phys,
        generation,
        SHAPE_PID as u64,
    ) else {
        retain_failed_tables(tables);
    };
    mirror().publish(|m| {
        for (word, value) in [
            (w::PHASE, w::BOOT_RUNNING),
            (w::SHAPE_PID_ONLY, 1),
            (
                w::BOOT_CORE,
                crate::arch::aarch64::cpu::current_core_id() as u64,
            ),
            (w::BOOT_PID, SHAPE_PID as u64),
            (w::BOOT_ROOT, identity.root()),
            (w::BOOT_GENERATION, generation),
            (w::BOOT_TABLES, table_ids.len() as u64),
        ] {
            m.set(word, value);
        }
        m.allocations(w::BOOT_TABLE, &table_ids);
    });
    if let Some(fresh) = boot_case(identity, 0, None) {
        let mut ok = boot_case(identity, 1, Some(fresh)).is_some();
        for case in 2..w::CASE_COUNT {
            if !ok {
                break;
            }
            ok = boot_case(identity, case, Some(fresh)).is_some();
        }
    }
    // No naked owner Drop, including failed test paths. Failed reclaim retains
    // the returned owner and marks Unknown before stopping this diagnostic.
    if let Err(tables) = tables.reclaim_unpublished() {
        retain_failed_tables(tables);
    }
    mirror().publish(|m| {
        let returned = m.returned(0, &table_ids);
        m.set(w::BOOT_TABLES_RETURNED, returned);
        if returned != table_ids.len() as u64 {
            m.increment(w::UNCERTAIN);
        }
        if m.get(w::FIRST_FAILURE) == 0
            && m.get(w::BOOT_CASES) == w::CASE_COUNT as u64
            && returned == table_ids.len() as u64
        {
            m.set(w::PHASE, w::BOOT_PASSED);
            // Own-image tickets have no request/delivery binding. End the
            // capture without claiming the retired transport's abort proof.
            m.set(w::FIRST_FAILURE, w::REQUEST_TRANSPORT_RETIRED);
        }
    });
    if mirror().get(w::PHASE) != w::BOOT_PASSED {
        diagnostic_stop();
    }
}

const _: () = assert!(paging::GROUP_EXIT_TRANSLATION_TABLE_RETURN_COUNT == w::STRUCTURAL_TABLES);
