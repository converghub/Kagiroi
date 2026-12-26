//! Runtime side of the CPU use of programs (arithmetic in `cpu_usage_core`).

use super::cpu_usage_core::{CpuUsage, MAX_ROWS};
use crate::util::sync::Mutex;
use abi::proc::ProcStatEntryV1;

const SAMPLE_EVERY_MS: u64 = 1_000;

// Diagnostic readers locate entries in DisplayOS by the resident prefix,
// then cross-check its complete rows, counters and virtual mapping.
#[repr(C)]
struct Sampler {
    entries: [ProcStatEntryV1; MAX_ROWS],
    usage: CpuUsage,
    next_ms: u64,
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    use core::mem::{offset_of, size_of};
    assert!(size_of::<ProcStatEntryV1>() == 48);
    assert!(offset_of!(Sampler, entries) == 0);
    assert!(offset_of!(Sampler, usage) == 256 * 48);
    assert!(offset_of!(Sampler, next_ms) == 256 * (48 + 24) + 24);
};

static SAMPLER: Mutex<Sampler> = Mutex::new(Sampler {
    usage: CpuUsage::new(),
    entries: [ProcStatEntryV1 {
        pid: 0,
        state: abi::proc::ProcStateV1::Unknown,
        current_core: 0,
        reserved0: 0,
        linux_tgid: 0,
        total_ticks: 0,
        last_run_tick: 0,
        cr3_phys: 0,
        entry_point: 0,
    }; MAX_ROWS],
    next_ms: 0,
});

/// Take a sample when one is due: once a second.
pub(crate) fn sample(now_ms: u64) {
    let mut sampler = SAMPLER.lock();
    if now_ms < sampler.next_ms {
        return;
    }
    sampler.next_ms = now_ms.saturating_add(SAMPLE_EVERY_MS);
    let Sampler { usage, entries, .. } = &mut *sampler;
    let Some((header, count)) = ioos::sched::proc_stats(entries) else {
        return;
    };
    usage.sample(
        header.scheduler_ticks,
        entries[..count.min(MAX_ROWS)]
            .iter()
            .map(|entry| (entry.pid, entry.linux_tgid, entry.total_ticks)),
        header.truncated_count != 0
            || header.version != abi::proc::SNAPSHOT_VERSION_V1
            || header.returned_count as usize != count
            || header.active_count != header.returned_count
            || count > MAX_ROWS,
    );
}

/// Share of one core the program of `pid` used in the last second, all its
/// threads together, in permille. None until it is known.
pub(crate) fn cpu_usage(pid: u32) -> Option<u32> {
    SAMPLER.lock().usage.usage(pid)
}

/// Cores' worth of work in the last second, in permille of one core.
pub(crate) fn busy_permille() -> Option<u32> {
    SAMPLER.lock().usage.busy_permille()
}

/// Only this provider supplies executed milliseconds excluding waits.
#[cfg(target_arch = "aarch64")]
pub(crate) fn display_shares(
    header: &abi::proc::ProcStatsSnapshotV1,
    entries: &[ProcStatEntryV1],
) -> Option<[Option<u16>; MAX_ROWS]> {
    if header.version != abi::proc::SNAPSHOT_VERSION_V1
        || header.truncated_count != 0
        || header.returned_count as usize != entries.len()
        || header.active_count != header.returned_count
    {
        return None;
    }
    SAMPLER.lock().usage.display_shares(
        header.scheduler_ticks,
        SAMPLE_EVERY_MS,
        entries
            .iter()
            .map(|row| (row.pid, row.linux_tgid, row.total_ticks)),
    )
}
