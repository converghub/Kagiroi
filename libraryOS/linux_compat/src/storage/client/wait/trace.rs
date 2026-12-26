fn log_wait_resume_snapshot(
    label: &[u8],
    wait_rsp: usize,
    wait_rip: usize,
    prev_entry: usize,
    prev_stack: usize,
) {
    let seq = WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire);
    let mut buf = [0u8; 200];
    let mut idx = 0;
    push_bytes(&mut buf, &mut idx, b"[FSDBG] wait_resume ");
    push_bytes(&mut buf, &mut idx, label);
    push_bytes(&mut buf, &mut idx, b" seq=0x");
    push_hex(&mut buf, &mut idx, seq);
    push_bytes(&mut buf, &mut idx, b" wait_rsp=0x");
    push_hex(&mut buf, &mut idx, wait_rsp as u64);
    push_bytes(&mut buf, &mut idx, b" wait_rip=0x");
    push_hex(&mut buf, &mut idx, wait_rip as u64);
    push_bytes(&mut buf, &mut idx, b" prev_entry=0x");
    push_hex(&mut buf, &mut idx, prev_entry as u64);
    push_bytes(&mut buf, &mut idx, b" prev_stack=0x");
    push_hex(&mut buf, &mut idx, prev_stack as u64);
    if let Some(slot) = wait_resume_slot_ptr() {
        push_bytes(&mut buf, &mut idx, b" slot_applied=0x");
        push_hex(
            &mut buf,
            &mut idx,
            slot.applied_seq.load(AtomicOrdering::Acquire),
        );
        push_bytes(&mut buf, &mut idx, b" slot_state=");
        push_dec(&mut buf, &mut idx, wait_resume_slot_state(slot) as usize);
    }
    log_fs_direct_line(&buf[..idx]);
}

fn log_wait_guard_event(
    label: &[u8],
    seq: u64,
    prev_entry: usize,
    prev_stack: usize,
    counter: usize,
) {
    let mut buf = [0u8; 192];
    let mut idx = 0;
    push_bytes(&mut buf, &mut idx, b"[FSDBG] wait_guard ");
    push_bytes(&mut buf, &mut idx, label);
    push_bytes(&mut buf, &mut idx, b" seq=0x");
    push_hex(&mut buf, &mut idx, seq);
    push_bytes(&mut buf, &mut idx, b" prev_entry=0x");
    push_hex(&mut buf, &mut idx, prev_entry as u64);
    push_bytes(&mut buf, &mut idx, b" prev_stack=0x");
    push_hex(&mut buf, &mut idx, prev_stack as u64);
    push_bytes(&mut buf, &mut idx, b" counter=");
    push_dec(&mut buf, &mut idx, counter);
    log_fs_direct_line(&buf[..idx]);
}

fn log_wait_guard_trace(message: &str) {
    let mut count = WAIT_GUARD_TRACE_COUNT.load(AtomicOrdering::Relaxed);
    loop {
        if count >= WAIT_GUARD_TRACE_LIMIT {
            return;
        }
        match WAIT_GUARD_TRACE_COUNT.compare_exchange(
            count,
            count + 1,
            AtomicOrdering::AcqRel,
            AtomicOrdering::Relaxed,
        ) {
            Ok(_) => {
                log_fs_direct_line(message.as_bytes());
                return;
            }
            Err(actual) => count = actual,
        }
    }
}

pub(super) fn log_wait_guard_stats(label: &str) {
    let stats = wait_guard_stats_snapshot();
    emit_storage_log("wait_guard_stats", |log| {
        log.note("label", label);
        log.dec("activate", stats.activate as u64);
        log.dec("skip", stats.skip as u64);
        log.dec("drop", stats.drop_count as u64);
        log.wait_seq(stats.wait_seq);
        log.bool_flag("wait_active", stats.wait_active);
        log.hex("wait_rsp", stats.wait_rsp as u64);
        log.hex("wait_rip", stats.wait_rip as u64);
        log.guard_id(stats.active_debug_id);
        log.dec("conflicts", stats.conflict_count);
        log.dec("recoveries", stats.recovery_count);
        log.dec("drain_total", stats.drain_total);
        log.dec("force_pop_rearm", stats.force_pop_rearm);
        log.dec("cache_len", stats.cache_len as u64);
    });
    let msg = format!(
        "[FSDBG] wait_guard stats label={} activate={} skip={} drop={} wait_seq=0x{:016x} wait_active={} wait_rsp=0x{:016x} wait_rip=0x{:016x} active_debug_id={} conflicts={} recoveries={} drain_total={} force_pop_rearm={} cache_len={}",
        label,
        stats.activate,
        stats.skip,
        stats.drop_count,
        stats.wait_seq,
        stats.wait_active as u8,
        stats.wait_rsp as u64,
        stats.wait_rip as u64,
        stats.active_debug_id,
        stats.conflict_count,
        stats.recovery_count,
        stats.drain_total,
        stats.force_pop_rearm,
        stats.cache_len
    );
    log_fs_direct_line(msg.as_bytes());
}

pub(super) fn log_kernel_queue_snapshot(label: &str, seq_hint: Option<u64>) {
    if !STORAGE_TRACE_ENABLED {
        let _ = (label, seq_hint);
        return;
    }
    let mut slot0 = StorageQueueDebugSlot::default();
    match crate::storage_queue_debug_slot(0, &mut slot0) {
        Ok(()) => {
            let seq_hint_str = seq_hint
                .map(|seq| format!("0x{:016x}", seq))
                .unwrap_or_else(|| String::from("none"));
            serial_println!(
                "[FSDBG] kernel_queue {} head={} tail={} seq=0x{:016x} slot0_status=0x{:x} slot0_seq={} slot0_token=0x{:016x} seq_hint={}",
                label,
                slot0.head,
                slot0.tail,
                slot0.seq,
                slot0.slot_status,
                slot0.slot_seq,
                slot0.slot_user_token,
                seq_hint_str
            );
        }
        Err(err) => {
            serial_println!("[FSDBG] kernel_queue {} debug_slot_err={:?}", label, err);
        }
    }
}

pub(super) fn log_submit_guard_snapshot(label: &str, guard: &StorageWaitGuard) {
    let sample = SUBMIT_GUARD_SNAPSHOT_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
    if sample >= SUBMIT_GUARD_SNAPSHOT_LIMIT {
        return;
    }
    let wait_seq = WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire);
    let wait_active = WAIT_RESUME_ACTIVE.load(AtomicOrdering::Acquire);
    let wait_rsp = WAIT_RESUME_RSP.load(AtomicOrdering::Acquire);
    let wait_rip = WAIT_RESUME_RIP.load(AtomicOrdering::Acquire);
    let slot_snapshot = if let Some(slot) = wait_resume_slot_ptr() {
        let state = wait_resume_slot_state(slot);
        let request_seq = slot.request_seq.load(AtomicOrdering::Acquire);
        let applied_seq = slot.applied_seq.load(AtomicOrdering::Acquire);
        let request_entry = slot.request_entry.load(AtomicOrdering::Acquire);
        let request_stack = slot.request_stack.load(AtomicOrdering::Acquire);
        emit_storage_log("wait_guard_snapshot", |log| {
            log.note("label", label);
            log.dec("sample", sample as u64 + 1);
            log.guard_id(guard.debug_id);
            log.seq(guard.seq);
            log.bool_flag("slot_armed", guard.slot_armed);
            log.bool_flag("guard_wait_active", guard.wait_active);
            log.wait_seq(wait_seq);
            log.bool_flag("wait_active", wait_active);
            log.hex("wait_rsp", wait_rsp as u64);
            log.hex("wait_rip", wait_rip as u64);
            log.dec("slot_state", state as u64);
            log.seq(request_seq);
            log.hex("slot_applied_seq", applied_seq);
            log.hex("slot_entry", request_entry);
            log.hex("slot_stack", request_stack);
        });
        format!(
            " slot_state={} slot_request=0x{:016x} slot_applied=0x{:016x} slot_entry=0x{:016x} slot_stack=0x{:016x}",
            state, request_seq, applied_seq, request_entry, request_stack
        )
    } else {
        emit_storage_log("wait_guard_snapshot", |log| {
            log.note("label", label);
            log.dec("sample", sample as u64 + 1);
            log.guard_id(guard.debug_id);
            log.seq(guard.seq);
            log.bool_flag("slot_armed", guard.slot_armed);
            log.bool_flag("guard_wait_active", guard.wait_active);
            log.wait_seq(wait_seq);
            log.bool_flag("wait_active", wait_active);
            log.hex("wait_rsp", wait_rsp as u64);
            log.hex("wait_rip", wait_rip as u64);
            log.bool_flag("slot_present", false);
        });
        String::from(" slot=uninit")
    };
    let msg = format!(
        "[FSDBG] wait_guard snapshot label={} sample={} debug_id={} guard_seq=0x{:016x} slot_armed={} guard_wait_active={} wait_seq=0x{:016x} wait_active={} wait_rsp=0x{:016x} wait_rip=0x{:016x}{}",
        label,
        sample + 1,
        guard.debug_id,
        guard.seq,
        guard.slot_armed as u8,
        guard.wait_active as u8,
        wait_seq,
        wait_active as u8,
        wait_rsp,
        wait_rip,
        slot_snapshot
    );
    log_fs_direct_line(msg.as_bytes());
}
