use abi::gpu_parent_state as wire;

pub(super) fn classify(
    progress: abi::gpu_progress::ProgressV1,
    snapshot: Option<(
        abi::proc::ProcStatsSnapshotV1,
        &[abi::proc::ProcStatEntryV1],
    )>,
) -> wire::ObservationV1 {
    let mut value = wire::ObservationV1 {
        target_pid: progress.pid,
        lookup: wire::UNAVAILABLE,
        state: 0,
        current_core: -1,
        trace: progress.trace,
        request_seq: progress.request_seq,
        observed_tick: 0,
        last_run_tick: 0,
        total_ticks: 0,
        image: progress.image,
    };
    let Some((meta, entries)) = snapshot else {
        return value;
    };
    if meta.version != abi::proc::SNAPSHOT_VERSION_V1
        || meta.reserved0 != 0
        || meta.returned_count as usize != entries.len()
        || meta.returned_count > meta.active_count
        || meta.active_count > meta.total_slots
        || meta.running_count > meta.active_count
        || meta.returned_count.checked_add(meta.truncated_count) != Some(meta.active_count)
    {
        value.lookup = wire::MALFORMED;
        return value;
    }
    value.observed_tick = meta.scheduler_ticks;
    if meta.truncated_count != 0 {
        value.lookup = wire::TRUNCATED;
        return value;
    }
    let mut matching = entries.iter().filter(|e| e.pid == 1);
    let Some(entry) = matching.next() else {
        value.lookup = wire::MISSING;
        return value;
    };
    if matching.next().is_some() {
        value.lookup = wire::AMBIGUOUS;
        return value;
    }
    if entry.reserved0 != 0
        || !(-1..8).contains(&entry.current_core)
        || entry.cr3_phys == 0
        || entry.entry_point == 0
    {
        value.lookup = wire::MALFORMED;
        return value;
    }
    value.lookup = wire::FOUND;
    value.state = entry.state as u32;
    value.current_core = i32::from(entry.current_core);
    value.last_run_tick = entry.last_run_tick;
    value.total_ticks = entry.total_ticks;
    value
}

#[cfg(target_os = "none")]
pub(super) fn observe(progress: abi::gpu_progress::ProgressV1) -> bool {
    let mut entries = [abi::proc::ProcStatEntryV1::default(); 32];
    let snapshot = ioos::sched::proc_stats(&mut entries);
    let value = match snapshot {
        Some((meta, count)) if count <= entries.len() => {
            classify(progress, Some((meta, &entries[..count])))
        }
        Some(_) => {
            let mut v = classify(progress, None);
            v.lookup = wire::MALFORMED;
            v
        }
        None => classify(progress, None),
    };
    crate::trace::klog2::emit_gpu_parent_state(&value)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn progress() -> abi::gpu_progress::ProgressV1 {
        abi::gpu_progress::ProgressV1 {
            pid: 0x1007,
            trace: (1 << 63) | 7,
            request_seq: 7,
            image: [3; 32],
            stage: abi::gpu_progress::MAP_RUN,
            transition: 2,
            ordinal: 0,
            completed: 1,
            status: 0,
            monotonic_ms: 80,
            sample_seq: 3,
            loss: 1,
        }
    }
    fn meta(count: u32) -> abi::proc::ProcStatsSnapshotV1 {
        abi::proc::ProcStatsSnapshotV1 {
            version: 1,
            total_slots: 16,
            active_count: count,
            returned_count: count,
            running_count: 0,
            truncated_count: 0,
            scheduler_ticks: 80,
            reserved0: 0,
        }
    }
    fn entry() -> abi::proc::ProcStatEntryV1 {
        abi::proc::ProcStatEntryV1 {
            pid: 1,
            state: abi::proc::ProcStateV1::Runnable,
            current_core: -1,
            cr3_phys: 0x1000,
            entry_point: 0x2000,
            last_run_tick: 70,
            total_ticks: 30,
            ..Default::default()
        }
    }
    #[test]
    fn actual_parent_lookup_preserves_source_values_without_exposing_root_or_minting_status() {
        let e = [entry()];
        let v = classify(progress(), Some((meta(1), &e)));
        assert!(v.canonical());
        assert_eq!(v.lookup, wire::FOUND);
        assert_eq!(v.state, 2);
        assert_eq!(v.last_run_tick, 70);
        assert_eq!(v.total_ticks, 30);
        assert_eq!(
            v.lookup,
            wire::ObservationV1::decode(&v.encode()).unwrap().lookup
        );
        assert_eq!(
            classify(progress(), Some((meta(0), &[]))).lookup,
            wire::MISSING
        );
    }
    #[test]
    fn truncated_duplicate_bad_metadata_and_unavailable_are_never_missing_or_found() {
        assert_eq!(classify(progress(), None).lookup, wire::UNAVAILABLE);
        let e = [entry(), entry()];
        assert_eq!(
            classify(progress(), Some((meta(2), &e))).lookup,
            wire::AMBIGUOUS
        );
        let mut m = meta(0);
        m.truncated_count = 1;
        m.active_count = 1;
        assert_eq!(classify(progress(), Some((m, &[]))).lookup, wire::TRUNCATED);
        let mut m = meta(1);
        m.reserved0 = 1;
        assert_eq!(
            classify(progress(), Some((m, &e[..1]))).lookup,
            wire::MALFORMED
        );
        assert_eq!(
            classify(progress(), Some((meta(2), &e[..1]))).lookup,
            wire::MALFORMED
        );
        let mut partial = meta(1);
        partial.active_count = 2;
        assert_eq!(
            classify(progress(), Some((partial, &e[..1]))).lookup,
            wire::MALFORMED
        );
    }
}
