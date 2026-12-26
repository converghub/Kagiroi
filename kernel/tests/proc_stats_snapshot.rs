//! Execute the AArch64 syscall body with a real ProcTable mutex and a bounded
//! user-copy adapter. Reentrant acquisition fails immediately in the adapter
//! so the pre-fix deadlock is a failing test instead of a hung test process.

extern crate alloc;

use abi::errno;
use abi::proc::{ProcStatEntryV1, ProcStatsSnapshotV1};
use spin::Mutex;

// Mounted Kernel sources name `crate::sync::Mutex`; its witness has no stop
// mirror on the host.
#[path = "../src/stop/host_witness.rs"]
mod stop;
#[allow(dead_code)]
#[path = "../src/sync.rs"]
mod sync;

#[allow(dead_code)]
#[path = "../src/sched/blocked_wait_dispatch_core.rs"]
pub(crate) mod blocked_wait_dispatch_core;
#[allow(dead_code)]
#[path = "../src/sched/handoff.rs"]
pub(crate) mod handoff_core;
#[path = "../src/sched/dispatch_wait_observation_core.rs"]
pub(crate) mod receipt_core;
#[allow(dead_code)]
#[path = "../src/sched/timed_wait_dispatch_core.rs"]
mod timed_wait_dispatch_core;

mod proc {
    #[cfg(not(feature = "kernel-linux-personality-disabled"))]
    pub mod thread_membership {
        /// Production resolves Linux thread metadata only after PROC_TABLE is
        /// released (evid03 run3 cycle). Taking that metadata beneath the
        /// table guard fails here instead of passing silently.
        pub fn leader(pid: u32) -> u32 {
            assert!(
                crate::proc::PROC_TABLE.try_lock().is_some(),
                "Linux thread metadata is resolved beneath PROC_TABLE"
            );
            pid + 1000
        }
    }
    pub const MAX_ENVS: usize = abi::proc::PID_SLOT_COUNT_V1;

    pub struct ProcEntry {
        pub cr3_phys: u64,
        pub entry: u64,
        pub creation_phase: u8,
    }

    pub struct ProcTable(pub Vec<(u32, ProcEntry)>);

    impl ProcTable {
        pub fn get_opt(&self, target: u32) -> Option<&ProcEntry> {
            self.0
                .iter()
                .find(|(pid, _)| *pid == target)
                .map(|(_, entry)| entry)
        }
        pub fn capacity(&self) -> usize {
            MAX_ENVS
        }

        pub fn for_each_active_including_reserved(
            &self,
            mut visit: impl FnMut(u32, &ProcEntry, u16, usize),
        ) {
            for (index, (pid, entry)) in self.0.iter().enumerate() {
                assert!(abi::proc::exact_pid_identity_is_valid_v1(*pid));
                visit(*pid, entry, 1, index);
            }
        }
    }

    pub static PROC_TABLE: spin::Mutex<ProcTable> = spin::Mutex::new(ProcTable(Vec::new()));
}

mod sched {
    pub(crate) use crate::blocked_wait_dispatch_core;
    pub(crate) use crate::receipt_core as dispatch_wait_observation_core;

    // This harness executes the actual bounded lease/cache/callback bodies.
    // Retirement admission is outside this host test's proof boundary.
    pub mod execution_retirement {
        // Admission remains outside this host proof boundary. This explicit
        // negative adapter exercises the actual arm's rejection/slot custody.
        pub static REJECT_PID: core::sync::atomic::AtomicU32 =
            core::sync::atomic::AtomicU32::new(0);
        pub fn begin_introduction(pid: u32) -> Result<(), ()> {
            if REJECT_PID.load(core::sync::atomic::Ordering::Acquire) == pid {
                Err(())
            } else {
                Ok(())
            }
        }
    }

    pub mod arch {
        pub const MAX_CORE: usize = 32;
        pub fn executing_pid_for_core(core: usize) -> Option<u32> {
            (core == 0).then_some(1)
        }
        pub fn pid_cpu_millis(pid: u32) -> Option<u64> {
            Some(if pid == 0x1011 { 0 } else { 9 })
        }
        use super::dispatch_wait_observation_core::{
            DispatchWaitReceiptCacheV1, DispatchWaitReceiptErrorV1,
        };
        pub(crate) static RECEIPTS: spin::Mutex<DispatchWaitReceiptCacheV1<64>> =
            spin::Mutex::new(DispatchWaitReceiptCacheV1::new());
        pub fn dispatch_wait_observation(
            pid: u32,
        ) -> Result<abi::dispatch_wait::DispatchWaitObservationV1, DispatchWaitReceiptErrorV1>
        {
            RECEIPTS
                .try_lock()
                .ok_or(DispatchWaitReceiptErrorV1::Busy)?
                .read(pid, crate::arch::aarch64::tick_count)
        }
    }
    #[derive(Default)]
    pub struct RuntimeStats {
        pub ticks_total: u64,
        pub last_run_tick: u64,
    }

    pub static RUNTIME_QUERIES: core::sync::atomic::AtomicUsize =
        core::sync::atomic::AtomicUsize::new(0);
    pub fn pid_runtime_stats(pid: u32) -> Option<RuntimeStats> {
        RUNTIME_QUERIES.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        Some(RuntimeStats {
            ticks_total: if pid == 0x1011 { 0 } else { 9 },
            last_run_tick: 123,
        })
    }

    pub mod waitset {
        pub fn is_blocked(pid: u32) -> bool {
            pid == 0x1011
        }
    }
}

mod arch {
    pub mod aarch64 {
        pub mod cpu {
            pub const MAX_CORE: usize = crate::sched::arch::MAX_CORE;
        }
        pub mod timer {
            pub fn boot_origin_ms() -> u64 {
                41
            }
            // Host-only adapter: cache/lease tests do not execute timer MMIO
            // or establish any actual IRQ/rearm result.
            #[cfg(target_arch = "aarch64")]
            pub fn cancel_handoff_timer_entry(_core: usize) {}
        }
        pub fn tick_count() -> u64 {
            456
        }
    }
}

struct CopyProbe {
    writes: Vec<(u64, Vec<u8>)>,
    lock_held: usize,
    fail_entries: usize,
    fail_header: bool,
    clear_table_on_first_copy: bool,
}

static TEST_SERIAL: Mutex<()> = Mutex::new(());
static OUTPUT: Mutex<CopyProbe> = Mutex::new(CopyProbe {
    writes: Vec::new(),
    lock_held: 0,
    fail_entries: 0,
    fail_header: false,
    clear_table_on_first_copy: false,
});
const HEADER: u64 = 0x1000;
const ENTRIES: u64 = 0x2000;

fn copy_snapshot_to_user(address: u64, bytes: &[u8]) -> Result<(), ()> {
    let mut output = OUTPUT.lock();
    let Some(mut table) = proc::PROC_TABLE.try_lock() else {
        output.lock_held += 1;
        return Err(());
    };
    if output.clear_table_on_first_copy {
        table.0.clear();
        output.clear_table_on_first_copy = false;
    }
    drop(table);
    if address.checked_add(bytes.len() as u64).is_none() || address < HEADER {
        return Err(());
    }
    if address == HEADER {
        if output.fail_header {
            return Err(());
        }
    } else if output.fail_entries != 0 {
        if bytes.len() == core::mem::size_of::<ProcStatEntryV1>() {
            output.fail_entries -= 1;
        }
        return Err(());
    }
    output.writes.push((address, bytes.to_vec()));
    Ok(())
}

include!("../src/arch/aarch64/syscall/proc_stats.rs");

fn reset() {
    proc::PROC_TABLE.lock().0 = [1, 0x1011, 0x102a]
        .into_iter()
        .map(|pid| {
            (
                pid,
                proc::ProcEntry {
                    cr3_phys: 0x10000 + u64::from(pid) * 0x1000,
                    entry: 0x8000,
                    creation_phase: abi::proc::ENV_CREATION_PHASE_COMMITTED,
                },
            )
        })
        .collect();
    *sched::arch::RECEIPTS.lock() = receipt_core::DispatchWaitReceiptCacheV1::new();
    *OUTPUT.lock() = CopyProbe {
        writes: Vec::new(),
        lock_held: 0,
        fail_entries: 0,
        fail_header: false,
        clear_table_on_first_copy: false,
    };
}

fn observed() -> (ProcStatsSnapshotV1, Vec<ProcStatEntryV1>) {
    let output = OUTPUT.lock();
    assert_eq!(
        output.lock_held, 0,
        "user copy must not reacquire ProcTable"
    );
    let header = output
        .writes
        .iter()
        .find(|(addr, _)| *addr == HEADER)
        .unwrap();
    assert_eq!(header.1.len(), core::mem::size_of::<ProcStatsSnapshotV1>());
    let header = unsafe {
        header
            .1
            .as_ptr()
            .cast::<ProcStatsSnapshotV1>()
            .read_unaligned()
    };
    let mut records = Vec::new();
    let row_size = core::mem::size_of::<ProcStatEntryV1>();
    for (address, bytes) in output
        .writes
        .iter()
        .filter(|(address, _)| *address != HEADER)
    {
        assert_eq!(*address, ENTRIES + (records.len() * row_size) as u64);
        assert_eq!(bytes.len() % row_size, 0);
        if bytes.len() > row_size {
            assert_eq!(address / 4096, (address + bytes.len() as u64 - 1) / 4096);
        }
        for row in bytes.chunks_exact(row_size) {
            records.push(unsafe { row.as_ptr().cast::<ProcStatEntryV1>().read_unaligned() });
        }
    }
    (header, records)
}

#[test]
fn production_snapshot_releases_proc_table_before_every_user_copy() {
    let _serial = TEST_SERIAL.lock();
    reset();
    assert_eq!(sys_exo_proc_stats_v1(HEADER, ENTRIES, 64), 3);
    let (header, records) = observed();
    assert_eq!((header.version, header.total_slots), (1, 4096));
    assert_eq!((header.active_count, header.running_count), (3, 1));
    assert_eq!((header.returned_count, header.truncated_count), (3, 0));
    assert_eq!((header.scheduler_ticks, header.reserved0), (456, 0));
    assert_eq!(
        records.iter().map(|r| r.pid).collect::<Vec<_>>(),
        [1, 0x1011, 0x102a]
    );
    assert_eq!(records[0].state, abi::proc::ProcStateV1::Running);
    assert_eq!(records[1].state, abi::proc::ProcStateV1::Dormant);
    assert_eq!(records[2].state, abi::proc::ProcStateV1::Runnable);
    assert_eq!(records[2].cr3_phys, 0x103a000);
    assert_eq!(records[2].entry_point, 0x8000);
    #[cfg(feature = "kernel-linux-personality-disabled")]
    assert_eq!(records[2].linux_tgid, 0x102a);
    #[cfg(not(feature = "kernel-linux-personality-disabled"))]
    assert_eq!(records[2].linux_tgid, 0x102a + 1000);
}

#[test]
fn count_only_and_truncated_snapshots_preserve_counts_without_locking_copyout() {
    let _serial = TEST_SERIAL.lock();
    for (address, capacity, expected) in [(ENTRIES, 0, 0), (0, 64, 0), (ENTRIES, 1, 1)] {
        reset();
        let before = sched::RUNTIME_QUERIES.load(core::sync::atomic::Ordering::Relaxed);
        assert_eq!(sys_exo_proc_stats_v1(HEADER, address, capacity), expected);
        let (header, records) = observed();
        assert_eq!(records.len(), expected as usize);
        let after = sched::RUNTIME_QUERIES.load(core::sync::atomic::Ordering::Relaxed);
        assert_eq!(after - before, if expected == 0 { 0 } else { 3 });
        assert_eq!(header.running_count, 1);
        assert_eq!(header.active_count, 3);
        assert_eq!(header.truncated_count, 3 - expected as u32);
    }
}

#[test]
fn copy_faults_keep_the_next_record_at_the_unwritten_offset() {
    let _serial = TEST_SERIAL.lock();
    reset();
    OUTPUT.lock().fail_entries = 1;
    assert_eq!(sys_exo_proc_stats_v1(HEADER, ENTRIES, 1), 1);
    let (header, records) = observed();
    assert_eq!(records[0].pid, 0x1011);
    assert_eq!((header.returned_count, header.truncated_count), (1, 2));
    reset();
    OUTPUT.lock().fail_entries = 3;
    assert_eq!(sys_exo_proc_stats_v1(HEADER, ENTRIES, u64::MAX), 0);
    let (header, records) = observed();
    assert!(records.is_empty());
    assert_eq!(header.truncated_count, 3);
}

#[test]
fn invalid_header_and_wrapping_output_addresses_cannot_report_successful_copy() {
    let _serial = TEST_SERIAL.lock();
    reset();
    assert_eq!(sys_exo_proc_stats_v1(0, ENTRIES, 64), -errno::EINVAL);
    assert!(OUTPUT.lock().writes.is_empty());
    OUTPUT.lock().fail_header = true;
    assert_eq!(sys_exo_proc_stats_v1(HEADER, ENTRIES, 64), -errno::EINVAL);
    assert_eq!(OUTPUT.lock().lock_held, 0);
    reset();
    assert_eq!(sys_exo_proc_stats_v1(HEADER, u64::MAX - 8, u64::MAX), 0);
    let (header, records) = observed();
    assert!(records.is_empty());
    assert_eq!(header.truncated_count, 3);
}

fn query_wait(pid: u64) -> isize {
    sys_exo_proc_stats(HEADER, pid, abi::dispatch_wait::BYTES as u64, 1, 0, 0)
}

#[test]
fn malformed_mode_size_pid_reserved_and_output_are_rejected_before_copy() {
    let bytes = abi::dispatch_wait::BYTES as u64;
    let _serial = TEST_SERIAL.lock();
    for (out, pid, bytes, mode, r0, r1, expected) in [
        (HEADER, 0x1011, bytes, 3, 0, 0, -errno::ENOSYS),
        (
            HEADER,
            0,
            0,
            abi::proc::PROC_STATS_MODE_BOOT_ORIGIN_V1,
            0,
            0,
            -errno::EINVAL,
        ),
        (HEADER, 0x1011, 80, 1, 0, 0, -errno::EINVAL),
        (HEADER, 0x1011, bytes - 1, 1, 0, 0, -errno::EINVAL),
        (HEADER, 0x1011, bytes + 1, 1, 0, 0, -errno::EINVAL),
        (HEADER, 0, bytes, 1, 0, 0, -errno::EINVAL),
        (HEADER, 17, bytes, 1, 0, 0, -errno::EINVAL),
        (HEADER, 0x1001, bytes, 1, 0, 0, -errno::EINVAL),
        (HEADER, 0x1000_1011, bytes, 1, 0, 0, -errno::EINVAL),
        (
            HEADER,
            u64::from(u32::MAX) + 1,
            bytes,
            1,
            0,
            0,
            -errno::EINVAL,
        ),
        (HEADER, 0x1011, bytes, 1, 1, 0, -errno::EINVAL),
        (HEADER, 0x1011, bytes, 1, 0, 1, -errno::EINVAL),
        (HEADER, ENTRIES, 64, 0, 1, 0, -errno::EINVAL),
        (0, 0x1011, bytes, 1, 0, 0, -errno::EINVAL),
        (u64::MAX - 8, 0x1011, bytes, 1, 0, 0, -errno::EINVAL),
    ] {
        reset();
        assert_eq!(sys_exo_proc_stats(out, pid, bytes, mode, r0, r1), expected);
        assert!(OUTPUT.lock().writes.is_empty());
    }
}

#[test]
fn unavailable_target_and_cache_are_typed_busy_and_copy_fault_is_not_success() {
    let _serial = TEST_SERIAL.lock();
    reset();
    let table = proc::PROC_TABLE.lock();
    assert_eq!(query_wait(0x1011), -errno::EBUSY);
    drop(table);
    let receipts = sched::arch::RECEIPTS.lock();
    assert_eq!(query_wait(0x1011), -errno::EBUSY);
    drop(receipts);
    proc::PROC_TABLE
        .lock()
        .0
        .iter_mut()
        .find(|(pid, _)| *pid == 0x1011)
        .unwrap()
        .1
        .creation_phase = abi::proc::ENV_CREATION_PHASE_CREATING;
    assert_eq!(query_wait(0x1011), -errno::EBUSY);
    assert!(OUTPUT.lock().writes.is_empty());
    reset();
    OUTPUT.lock().fail_header = true;
    assert_eq!(query_wait(0x1011), -errno::EFAULT);
    assert!(OUTPUT.lock().writes.is_empty());
    assert_eq!(OUTPUT.lock().lock_held, 0);
}

#[test]
fn return_to_source_retirement_rejection_preserves_all_old_slots() {
    use core::sync::atomic::Ordering;
    use handoff_core::*;
    let _serial = TEST_SERIAL.lock();
    let _handoff = HANDOFF_TEST_SERIAL.lock();
    reset_core_for_test(0);
    let g = arm_handoff(
        0,
        1,
        2,
        HandoffBudget::Syscalls(3),
        HandoffReturnPolicy::ReturnToSource,
    )
    .unwrap();
    assert!(disarm_handoff(0, g, HandoffAbortReason::Manual));
    let before = (lease_snapshot(0), resume_token_snapshot(0));
    for reject in [2, 0x1007] {
        sched::execution_retirement::REJECT_PID.store(reject, Ordering::Release);
        let result = arm_handoff(
            0,
            2,
            0x1007,
            HandoffBudget::Syscalls(4),
            HandoffReturnPolicy::ReturnToSource,
        );
        sched::execution_retirement::REJECT_PID.store(0, Ordering::Release);
        assert_eq!(result, Err(HandoffError::Retiring));
        assert_eq!((lease_snapshot(0), resume_token_snapshot(0)), before);
    }
    reset_core_for_test(0);
}

/// Every Kernel PROC_TABLE scan closure leaves Linux thread metadata out:
/// image replacement holds that metadata while it waits for the mapping-lease
/// lifecycle, whose holders take PROC_TABLE (evid03 run3 cycle).
#[test]
fn proc_table_scans_never_take_linux_thread_metadata() {
    const SCANS: [&str; 2] = [".for_each_active(", ".for_each_active_including_reserved("];
    const METADATA: [&str; 5] = [
        "thread_membership::",
        "linux_tgid(",
        "is_linux_user_pid(",
        "linux_group_members(",
        "THREAD_META",
    ];
    fn files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                files(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                out.push(path);
            }
        }
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut paths = Vec::new();
    files(&root, &mut paths);
    paths.sort();
    let mut scans = 0;
    for path in paths {
        let relative = path
            .strip_prefix(&root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let source = std::fs::read_to_string(&path).unwrap();
        for scan in SCANS {
            for (start, _) in source.match_indices(scan) {
                let open = start + scan.len() - 1;
                let mut depth = 0usize;
                let end = source[open..]
                    .char_indices()
                    .find_map(|(offset, ch)| {
                        match ch {
                            '(' => depth += 1,
                            ')' => {
                                depth -= 1;
                                if depth == 0 {
                                    return Some(open + offset);
                                }
                            }
                            _ => {}
                        }
                        None
                    })
                    .expect("closed scan call");
                let closure = &source[open..end];
                scans += 1;
                let hit = METADATA.iter().find(|name| closure.contains(*name));
                assert!(
                    hit.is_none(),
                    "{relative}: {hit:?} beneath a PROC_TABLE scan"
                );
            }
        }
    }
    // The three production scans: the AArch64 IRQ path, its process statistics
    // and the x86_64 user-copy handler. Scans in test code are not counted on.
    assert!(scans >= 3, "scan sites were not found: {scans}");
}
