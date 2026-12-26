#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct StorageBootstrapPendingUpdateDecision {
    pub(crate) done: bool,
    pub(crate) pending_next: bool,
    pub(crate) suppress_terminal_rearm: bool,
}

#[inline]
pub(crate) fn storage_bootstrap_pending_update_decision_with_snapshot(
    done: bool,
    bootstrap_done: bool,
    bootstrap_force: bool,
    queue_present: bool,
    device_missing: bool,
) -> StorageBootstrapPendingUpdateDecision {
    let suppress_terminal_rearm = !done
        && storage_bootstrap_terminal_guard_active_with_snapshot(
            bootstrap_done,
            bootstrap_force,
            queue_present,
            device_missing,
        );
    let done = done || suppress_terminal_rearm;
    StorageBootstrapPendingUpdateDecision {
        done,
        pending_next: !done,
        suppress_terminal_rearm,
    }
}

#[track_caller]
pub(crate) fn storage_bootstrap_update_pending(done: bool, reason: &'static str) -> bool {
    let decision = storage_bootstrap_pending_update_decision_with_snapshot(
        done,
        storage_bootstrap_done(),
        STORAGE_BOOTSTRAP_FORCE.load(AtomicOrdering::Acquire),
        storage_queue_guard::is_present(),
        STORAGE_DEVICE_MISSING.load(AtomicOrdering::Relaxed),
    );
    if decision.suppress_terminal_rearm {
        let _ = storage_bootstrap_sync_terminal_state("update_pending_terminal_guard");
        crate::serial_println!(
            "[FSDBG] storage bootstrap rearm suppressed reason={} terminal_guard=1",
            reason
        );
    }
    let pending_next = decision.pending_next;
    static DMA_WAIT_TEXT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    let log_retry = reason != "storage_dma_info_retry"
        || libos_common::diagnostic_text::ordinary_sample(&DMA_WAIT_TEXT).is_some();
    let caller = Location::caller();
    if log_retry {
        crate::serial_println!(
            "[FS] storage bootstrap finish done={} pending_next={} reason={} caller={}#{}",
            decision.done as u8,
            pending_next as u8,
            reason,
            caller.file(),
            caller.line()
        );
    }
    if done {
        shell_storage_log("storage_bootstrap_done", |log| {
            log.note("reason", reason);
        });
        STORAGE_BOOTSTRAP_FORCE.store(false, AtomicOrdering::SeqCst);
    }
    let identify_window = matches!(
        reason,
        "idle_spawn" | "identify_wait_pending" | "identify_immediate_pending"
    );
    if (done && reason == "identify_wait_complete") || (!done && identify_window) {
        crate::drivers::keyboard::request_keytrace(reason, 128);
    }
    STORAGE_BOOTSTRAP_PENDING.store(pending_next, AtomicOrdering::SeqCst);

    // Safety net: pending が残ると次のコマンドがハングするため、ここで確実に drain/recover を試みる。
    // swaptest 直後など Identify が完了していないケースで storage bootstrap を即投入した場合の自動復旧。
    if pending_next {
        // 既存の回復経路を利用し、待ち状態を強制的に進める
        storage_client::wait_guard_force_recover("bootstrap_pending");
        resume_dispatch_and_drain("bootstrap_pending");
    }

    if log_retry || crate::SHELL_TRACE_ENABLED {
        log_storage_bootstrap_state(
            "finish",
            crate::STORAGE_SWAPTEST_PENDING.load(AtomicOrdering::SeqCst),
        );
    }
    let (phase_label, wait_attempts, pending_seq) = {
        let ctx = STORAGE_BOOTSTRAP_CTX.lock();
        (
            storage_bootstrap_phase_label(ctx.phase),
            ctx.wait_attempts as u64,
            ctx_pending_seq_u64(&ctx),
        )
    };
    let gate_unlocked = gate_is_open();
    let deferred_len = {
        let queue = DEFERRED_COMMAND_QUEUE.lock();
        queue.len()
    };
    shell_storage_log("storage_bootstrap_finish", |log| {
        log.bool_flag("done", decision.done);
        log.bool_flag("pending_next", pending_next);
        log.bool_flag(
            "terminal_rearm_suppressed",
            decision.suppress_terminal_rearm,
        );
        log.note("reason", reason);
        log.phase(phase_label);
        log.dec("wait_attempts", wait_attempts);
        log.seq(pending_seq);
        log.bool_flag("gate_unlocked", gate_unlocked);
        log.dec("deferred_len", deferred_len as u64);
        log.note("caller", caller.file());
        log.dec("caller_line", caller.line() as u64);
    });
    // Identify 完了で gate が解放された直後に backlog を明示的にドライブし、溜まったコマンドを即座に流す
    drive_enter_backlog_commands("bootstrap_finish_drive");
    decision.done
}

pub(crate) fn ensure_queue_alias_mapped() -> bool {
    if STORAGE_QUEUE_ALIAS_MAPPED.load(AtomicOrdering::Acquire) {
        return true;
    }
    crate::serial_println!("[FSDBG] storage queue alias verify begin");
    let mut info = storage::StorageQueueDmaInfo::default();
    if let Err(err) = linux_storage_queue_dma_info(&mut info) {
        crate::serial_println!("[FSDBG] storage queue alias info err={:?}", err);
        return false;
    }
    if info.page_count == 0 {
        crate::serial_println!("[FSDBG] storage queue alias info empty");
        return false;
    }
    let page_count = info.page_count as usize;
    if page_count > STORAGE_QUEUE_ALIAS_MAX_PAGES {
        crate::serial_println!(
            "[FSDBG] storage queue alias page_count too large count={}",
            page_count
        );
        return false;
    }

    if !alias_mapping_matches(&info, page_count) {
        STORAGE_QUEUE_ALIAS_MAPPED.store(false, AtomicOrdering::Release);
        set_queue_alias_state(&info, page_count);
        crate::serial_println!(
            "[FSDBG] storage queue alias waiting base_pfn=0x{:05x} pages={} kernel_hint=0x{:013x}",
            info.base_pfn,
            page_count,
            info.kernel_vaddr
        );
        return false;
    }

    set_queue_alias_state(&info, page_count);
    STORAGE_QUEUE_ALIAS_MAPPED.store(true, AtomicOrdering::Release);
    crate::serial_println!(
        "[FSDBG] storage queue alias mapped via kernel propagate base_pfn=0x{:05x} pages={} kernel_hint=0x{:013x}",
        info.base_pfn,
        page_count,
        info.kernel_vaddr
    );
    log_queue_alias_pte("alias_kernel_propagate");
    log_queue_alias_header("alias_kernel_propagate");
    true
}

pub(crate) fn log_queue_alias_pte(label: &str) {
    let state = STORAGE_QUEUE_ALIAS_STATE.lock();
    let Some(state) = state.as_ref() else {
        crate::serial_println!(
            "[FSDBG] storage queue alias pte label={} state=unmapped",
            label
        );
        return;
    };
    crate::serial_println!(
        "[FSDBG] storage queue alias state label={} base_pfn=0x{:05x} pages={} kernel_hint=0x{:013x}",
        label,
        state.base_pfn,
        state.page_count,
        state.kernel_hint
    );
    let mut buf = [0u64; STORAGE_QUEUE_ALIAS_MAX_PAGES * 2];
    let pages = state.page_count;
    if pages == 0 || pages > buf.len() / 2 {
        crate::serial_println!(
            "[FSDBG] storage queue alias pte label={} invalid_capacity pages={} pairs={}",
            label,
            pages,
            buf.len() / 2
        );
        return;
    }
    let wrote = match syscall::sys_debug_pte_query(
        STORAGE_QUEUE_ALIAS_BASE,
        pages,
        buf.as_mut_ptr() as usize,
    ) {
        Ok(written) if written <= pages && written <= buf.len() / 2 => written,
        Ok(written) => {
            crate::serial_println!(
                "[FSDBG] storage queue alias pte label={} invalid_count wrote={} requested={}",
                label,
                written,
                pages
            );
            return;
        }
        Err(err) => {
            crate::serial_println!(
                "[FSDBG] storage queue alias pte label={} unavailable err={:?}",
                label,
                err
            );
            return;
        }
    };
    crate::serial_println!(
        "[FSDBG] storage queue alias pte label={} wrote={} base=0x{:013x}",
        label,
        wrote,
        STORAGE_QUEUE_ALIAS_BASE
    );
    for idx in 0..cmp::min(wrote, pages) {
        let flags = buf[idx * 2];
        let phys = buf[idx * 2 + 1];
        crate::serial_println!(
            "[FSDBG] storage queue alias pte idx={} flags=0x{:016x} phys=0x{:016x}",
            idx,
            flags,
            phys
        );
    }
}

pub(crate) fn storage_queue_alias_last_seq() -> Option<u64> {
    if !STORAGE_QUEUE_ALIAS_MAPPED.load(AtomicOrdering::Acquire) {
        return None;
    }
    let header_ptr = STORAGE_QUEUE_ALIAS_BASE as *const storage::StorageQueueHeader;
    unsafe {
        let header = &*header_ptr;
        Some(header.seq.load(AtomicOrdering::Acquire))
    }
}

pub(crate) fn alias_mapping_matches(
    info: &storage::StorageQueueDmaInfo,
    page_count: usize,
) -> bool {
    let mut buf = [0u64; STORAGE_QUEUE_ALIAS_MAX_PAGES * 2];
    if page_count == 0 || page_count > buf.len() / 2 {
        crate::serial_println!(
            "[FSDBG] storage queue alias pte invalid capacity expected={} pairs={}",
            page_count,
            buf.len() / 2
        );
        return false;
    }
    let wrote = match syscall::sys_debug_pte_query(
        STORAGE_QUEUE_ALIAS_BASE,
        page_count,
        buf.as_mut_ptr() as usize,
    ) {
        Ok(written) if written <= page_count && written <= buf.len() / 2 => written,
        Ok(written) => {
            crate::serial_println!(
                "[FSDBG] storage queue alias pte invalid count wrote={} expected={}",
                written,
                page_count
            );
            return false;
        }
        Err(err) => {
            crate::serial_println!("[FSDBG] storage queue alias pte unavailable err={:?}", err);
            return false;
        }
    };
    if wrote != page_count {
        crate::serial_println!(
            "[FSDBG] storage queue alias pte missing wrote={} expected={}",
            wrote,
            page_count
        );
        return false;
    }
    let mut all_match = true;
    for idx in 0..page_count {
        let flags = buf[idx * 2];
        let phys = buf[idx * 2 + 1];
        let expected_phys = ((info.base_pfn as u64) + idx as u64) << 12;
        if phys != expected_phys {
            crate::serial_println!(
                "[FSDBG] storage queue alias phys mismatch idx={} phys=0x{:016x} expected=0x{:016x}",
                idx,
                phys,
                expected_phys
            );
            all_match = false;
        }
        let flags_ok = crate::arch::storage_queue_alias_flags_ok(flags);
        if !flags_ok {
            crate::serial_println!(
                "[FSDBG] storage queue alias flags mismatch idx={} flags=0x{:016x}",
                idx,
                flags
            );
            all_match = false;
        }
    }
    if all_match {
        crate::serial_println!(
            "[FSDBG] storage queue alias pte verified base_pfn=0x{:05x} pages={}",
            info.base_pfn,
            page_count
        );
    }
    all_match
}

pub(crate) fn log_queue_alias_header(label: &str) {
    let header_ptr = STORAGE_QUEUE_ALIAS_BASE as *const storage::StorageQueueHeader;
    unsafe {
        let header = &*header_ptr;
        let magic = core::ptr::read_volatile(&header.magic);
        let version = core::ptr::read_volatile(&header.version);
        let entries = core::ptr::read_volatile(&header.entry_count);
        let head = header.head.load(AtomicOrdering::Acquire);
        let tail = header.tail.load(AtomicOrdering::Acquire);
        let seq = header.seq.load(AtomicOrdering::Acquire);
        crate::serial_println!(
            "[FSDBG] storage queue alias header label={} magic=0x{:08x} version={} entries={} head={} tail={} seq={}",
            label,
            magic,
            version,
            entries,
            head,
            tail,
            seq
        );
        if magic != storage::STORAGE_QUEUE_MAGIC {
            crate::serial_println!(
                "[FSDBG] storage queue alias header magic mismatch observed=0x{:08x} expected=0x{:08x}",
                magic,
                storage::STORAGE_QUEUE_MAGIC
            );
        }
    }
}
