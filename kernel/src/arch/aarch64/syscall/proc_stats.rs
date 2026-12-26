fn sys_exo_proc_stats(
    out_uva: u64,
    entries_or_pid: u64,
    capacity_or_bytes: u64,
    mode: u64,
    reserved0: u64,
    reserved1: u64,
) -> isize {
    use abi::dispatch_wait::{PROC_STATS_MODE_DISPATCH_WAIT_V1, PROC_STATS_MODE_V1};
    if reserved0 != 0 || reserved1 != 0 {
        return -errno::EINVAL;
    }
    match mode {
        abi::proc::PROC_STATS_MODE_BOOT_ORIGIN_V1 => {
            if out_uva != 0 || entries_or_pid != 0 || capacity_or_bytes != 0 {
                return -errno::EINVAL;
            }
            crate::arch::aarch64::timer::boot_origin_ms() as isize
        }
        PROC_STATS_MODE_V1 => sys_exo_proc_stats_v1(out_uva, entries_or_pid, capacity_or_bytes),
        PROC_STATS_MODE_DISPATCH_WAIT_V1 => {
            sys_exo_dispatch_wait_observation_v1(out_uva, entries_or_pid, capacity_or_bytes)
        }
        _ => -errno::ENOSYS,
    }
}

fn sys_exo_dispatch_wait_observation_v1(out_uva: u64, target: u64, bytes: u64) -> isize {
    use crate::sched::dispatch_wait_observation_core::DispatchWaitReceiptErrorV1;
    use abi::dispatch_wait::BYTES;
    let Ok(pid) = u32::try_from(target) else {
        return -errno::EINVAL;
    };
    if out_uva == 0
        || out_uva.checked_add(BYTES as u64).is_none()
        || bytes != BYTES as u64
        || !abi::proc::exact_pid_identity_is_valid_v1(pid)
    {
        return -errno::EINVAL;
    }
    // A full-generation target must still be a published, committed process
    // at staging. No ProcEntry/table/cache guard survives into user-copy
    // custody, and the staged row cannot acquire a replacement PID's data.
    let observation = {
        let Some(table) = crate::proc::PROC_TABLE.try_lock() else {
            return -errno::EBUSY;
        };
        let Some(entry) = table.get_opt(pid) else {
            return -errno::ENOENT;
        };
        if entry.creation_phase != abi::proc::ENV_CREATION_PHASE_COMMITTED {
            return -errno::EBUSY;
        }
        crate::sched::arch::dispatch_wait_observation(pid)
    };
    let observation = match observation {
        Ok(row) => row,
        Err(DispatchWaitReceiptErrorV1::Busy) => return -errno::EBUSY,
        Err(DispatchWaitReceiptErrorV1::InvalidPid) => return -errno::EINVAL,
        Err(
            DispatchWaitReceiptErrorV1::ClockRegressed
            | DispatchWaitReceiptErrorV1::LossUnattributed,
        ) => return -errno::ESTALE,
        Err(
            DispatchWaitReceiptErrorV1::Capacity
            | DispatchWaitReceiptErrorV1::InvalidDecision
            | DispatchWaitReceiptErrorV1::SequenceExhausted
            | DispatchWaitReceiptErrorV1::StaleDecision
            | DispatchWaitReceiptErrorV1::StaleTerminal
            | DispatchWaitReceiptErrorV1::ForeignEntry
            | DispatchWaitReceiptErrorV1::DuplicateEntry
            | DispatchWaitReceiptErrorV1::InvalidEntry
            | DispatchWaitReceiptErrorV1::ObserverExhausted,
        ) => return -errno::EIO,
    };
    let Some(staged) = observation.encode() else {
        return -errno::EIO;
    };
    if copy_snapshot_to_user(out_uva, &staged).is_err() {
        return -errno::EFAULT;
    }
    BYTES as isize
}

// The caller owns the Vec until every output copy finishes. A simultaneous
// query can use its own allocation without waiting for the previous query.
static PROC_STATS_STAGING: spin::Mutex<alloc::vec::Vec<abi::proc::ProcStatEntryV1>> =
    spin::Mutex::new(alloc::vec::Vec::new());

fn sys_exo_proc_stats_v1(header_uva: u64, entries_uva: u64, capacity: u64) -> isize {
    use abi::proc::{ProcStatEntryV1, ProcStateV1, ProcStatsSnapshotV1, SNAPSHOT_VERSION_V1};

    if header_uva == 0 {
        return -errno::EINVAL;
    }
    let entry_size = core::mem::size_of::<ProcStatEntryV1>();
    let max_capacity = crate::proc::MAX_ENVS;
    let capped_capacity = core::cmp::min(capacity as usize, max_capacity);

    // User-copy custody pins the caller's page tables through PROC_TABLE.
    // Stage the bounded observation before acquiring any output custody; no
    // table guard or borrowed ProcEntry may survive into the copy phase.
    // Reserve before taking the lock so allocation cannot nest beneath it.
    let include_entries = entries_uva != 0 && capped_capacity != 0;
    let mut records = if include_entries {
        PROC_STATS_STAGING
            .try_lock()
            .map(|mut slot| core::mem::take(&mut *slot))
            .unwrap_or_default()
    } else {
        alloc::vec::Vec::new()
    };
    if include_entries && records.try_reserve_exact(max_capacity).is_err() {
        return -errno::ENOMEM;
    }
    // One observation of every core. A core that waits or idles executes nobody.
    let executing: [u32; crate::arch::aarch64::cpu::MAX_CORE] =
        core::array::from_fn(|core| crate::sched::arch::executing_pid_for_core(core).unwrap_or(0));
    // Linux thread metadata is resolved only after the PROC_TABLE guard is
    // released: image replacement holds that metadata while it waits for the
    // mapping-lease lifecycle, whose holders take PROC_TABLE, so resolving it
    // beneath PROC_TABLE closes a three-lock cycle. The lookup inserts nothing,
    // so a PID that exited after the snapshot is not given metadata again.
    let (mut records, total_slots, active_count, running_count) = crate::sync::observe_then_resolve(
        crate::proc::PROC_TABLE.lock(),
        |table| {
            let mut records = records;
            let mut active_count = 0u32;
            let mut running_count = 0u32;
            table.for_each_active_including_reserved(|pid, entry, _gen, _slot_idx| {
                active_count = active_count.saturating_add(1);
                let running_core = executing
                    .iter()
                    .position(|running| *running == pid)
                    .map_or(-1, |core| core as i16);
                running_count += u32::from(running_core >= 0);
                if !include_entries {
                    return;
                }
                let stats = crate::sched::pid_runtime_stats(pid).unwrap_or_default();
                let wait_blocked = crate::sched::waitset::is_blocked(pid);
                let state = if running_core >= 0 {
                    ProcStateV1::Running
                } else if wait_blocked {
                    ProcStateV1::Dormant
                } else if stats.ticks_total > 0 {
                    ProcStateV1::Runnable
                } else {
                    ProcStateV1::Dormant
                };
                records.push(ProcStatEntryV1 {
                    pid,
                    state,
                    current_core: running_core,
                    reserved0: 0,
                    total_ticks: crate::sched::arch::pid_cpu_millis(pid).unwrap_or(0),
                    last_run_tick: stats.last_run_tick,
                    cr3_phys: entry.cr3_phys,
                    entry_point: entry.entry,
                    ..ProcStatEntryV1::default()
                });
            });
            (
                records,
                table.capacity() as u32,
                active_count,
                running_count,
            )
        },
        |(mut records, total_slots, active_count, running_count)| {
            for record in records.iter_mut() {
                record.linux_tgid = {
                    #[cfg(not(any(
                        kagiroi_linux_personality_active,
                        all(test, not(feature = "kernel-linux-personality-disabled"))
                    )))]
                    {
                        record.pid
                    }
                    #[cfg(any(
                        kagiroi_linux_personality_active,
                        all(test, not(feature = "kernel-linux-personality-disabled"))
                    ))]
                    {
                        crate::proc::thread_membership::leader(record.pid)
                    }
                };
            }
            (records, total_slots, active_count, running_count)
        },
    );

    let mut returned = 0usize;
    let mut remaining = records.as_slice();
    let mut batch = true;
    while !remaining.is_empty() && returned < capped_capacity {
        let Some(out) = entries_uva.checked_add((returned * entry_size) as u64) else {
            break;
        };
        // A page-local batch shares one mapping check. Keep an entry crossing
        // a page boundary on the original single-record path.
        let page_room = 4096 - (out as usize & 4095);
        let count = if batch {
            remaining
                .len()
                .min(capped_capacity - returned)
                .min(page_room / entry_size)
                .max(1)
        } else {
            1
        };
        // ProcStatEntryV1 has a padding-free C wire layout, and all fields of
        // every staged entry are initialized before PROC_TABLE is released.
        let bytes = unsafe {
            core::slice::from_raw_parts(remaining.as_ptr().cast::<u8>(), count * entry_size)
        };
        if copy_snapshot_to_user(out, bytes).is_ok() {
            remaining = &remaining[count..];
            returned += count;
        } else if count > 1 {
            // The failed batch consumed no records. Retry singly so a failed
            // record does not take the output slot from the following one.
            batch = false;
        } else {
            remaining = &remaining[1..];
        }
    }

    if include_entries {
        records.clear();
        if let Some(mut slot) = PROC_STATS_STAGING.try_lock()
            && slot.capacity() < records.capacity()
        {
            core::mem::swap(&mut *slot, &mut records);
        }
    }

    let header = ProcStatsSnapshotV1 {
        version: SNAPSHOT_VERSION_V1,
        total_slots,
        active_count,
        returned_count: returned as u32,
        running_count,
        truncated_count: active_count - returned as u32,
        scheduler_ticks: crate::arch::aarch64::tick_count(),
        reserved0: 0,
    };
    let header_bytes = unsafe {
        core::slice::from_raw_parts(
            &header as *const ProcStatsSnapshotV1 as *const u8,
            core::mem::size_of::<ProcStatsSnapshotV1>(),
        )
    };
    if copy_snapshot_to_user(header_uva, header_bytes).is_err() {
        return -errno::EINVAL;
    }
    returned as isize
}
