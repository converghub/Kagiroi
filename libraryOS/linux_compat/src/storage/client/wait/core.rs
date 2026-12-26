use super::submit::{
    completion_cache_push, force_drain_completions_to_cache, log_wait_error, log_wait_timeout,
    poll_completion_for_seq, poll_completion_kernel_only, pop_cached, wait_completion_log_mode,
    WaitCompletionLogMode, COMPLETION_CACHE,
};
use super::*;
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_os = "none")
))]
use core::arch::naked_asm;
use libos_common::task::WaitSet;

static WAIT_PATCH_LOG_COUNT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

#[inline(always)]
fn storage_wait_sched_delay_tolerant() -> bool {
    fn parse(raw: Option<&'static str>) -> Option<bool> {
        let v = raw?.trim();
        if v.is_empty() {
            return None;
        }
        if matches!(v, "0" | "off" | "false" | "OFF" | "FALSE") {
            return Some(false);
        }
        if matches!(v, "1" | "on" | "true" | "ON" | "TRUE") {
            return Some(true);
        }
        Some(true)
    }
    #[cfg(target_arch = "aarch64")]
    let default_enabled = true;
    #[cfg(not(target_arch = "aarch64"))]
    let default_enabled = false;
    parse(option_env!("KAGIROI_STORAGE_WAIT_SCHED_DELAY_TOLERANT"))
        .or_else(|| parse(option_env!("KAGIROI_REMOTEOPS_BOOST_DIAGNOSTICS")))
        .unwrap_or(default_enabled)
}

#[inline(always)]
fn storage_wait_timeout_rescue_rounds() -> usize {
    fn parse(raw: Option<&'static str>) -> Option<usize> {
        let v = raw?.trim();
        if v.is_empty() {
            return None;
        }
        v.parse::<usize>().ok()
    }
    let default_rounds = if storage_wait_sched_delay_tolerant() {
        16usize
    } else {
        4usize
    };
    parse(option_env!("KAGIROI_STORAGE_WAIT_TIMEOUT_RESCUE_ROUNDS"))
        .unwrap_or(default_rounds)
        .clamp(1, 64)
}

fn log_wait_completion_entry(seq: u64, mode: &WaitCompletionLogMode) {
    emit_storage_log("wait_completion_entry", |log| {
        log.seq(seq);
        match mode {
            WaitCompletionLogMode::Full(sample) => {
                log.note("mode", "full");
                log.dec("sample", *sample);
            }
            WaitCompletionLogMode::Summary(total) => {
                log.note("mode", "summary");
                log.dec("total", *total);
            }
            WaitCompletionLogMode::None => {
                log.note("mode", "none");
            }
        }
    });
    match mode {
        WaitCompletionLogMode::Full(sample) => {
            let msg = format!(
                "[FSDBG] wait_for_completion entry seq=0x{:x} sample={}",
                seq, sample
            );
            log_fs_direct_line(msg.as_bytes());
        }
        WaitCompletionLogMode::Summary(total) if *total == WAIT_COMPLETION_DIRECT_LIMIT + 1 => {
            let msg = format!(
                "[FSDBG] wait_for_completion direct trace capped at {} samples (seq=0x{:x})",
                WAIT_COMPLETION_DIRECT_LIMIT, seq
            );
            log_fs_direct_line(msg.as_bytes());
        }
        _ => {}
    }
}

fn log_wait_completion_result(
    seq: u64,
    result: &Result<StorageCompletion>,
    mode: &WaitCompletionLogMode,
) {
    emit_storage_log("wait_completion_result", |log| {
        log.seq(seq);
        match mode {
            WaitCompletionLogMode::Full(sample) => {
                log.note("mode", "full");
                log.dec("sample", *sample);
            }
            WaitCompletionLogMode::Summary(total) => {
                log.note("mode", "summary");
                log.dec("total", *total);
            }
            WaitCompletionLogMode::None => {
                log.note("mode", "none");
            }
        }
        match result {
            Ok(entry) => {
                log.status(entry.status as u32);
                log.token(entry.user_token);
                log.bool_flag("ok", true);
            }
            Err(err) => {
                log.bool_flag("ok", false);
                log.note("error", format!("{:?}", err).as_str());
            }
        }
    });
    match (mode, result) {
        (WaitCompletionLogMode::Full(sample), Ok(entry)) => {
            let msg = format!(
                "[FSDBG] wait_for_completion ok seq=0x{:x} status=0x{:x} sample={}",
                entry.seq_no, entry.status as u64, sample
            );
            log_fs_direct_line(msg.as_bytes());
        }
        (WaitCompletionLogMode::Full(sample), Err(err)) => {
            let msg = format!(
                "[FSDBG] wait_for_completion err seq=0x{:x} err={:?} sample={}",
                seq, err, sample
            );
            log_fs_direct_line(msg.as_bytes());
        }
        (WaitCompletionLogMode::Summary(total), Ok(entry)) => {
            let msg = format!(
                "[FSDBG] wait_for_completion summary total={} seq=0x{:x} status=0x{:x}",
                total, entry.seq_no, entry.status as u64
            );
            log_fs_direct_line(msg.as_bytes());
        }
        (WaitCompletionLogMode::Summary(total), Err(err)) => {
            let msg = format!(
                "[FSDBG] wait_for_completion summary total={} seq=0x{:x} err={:?}",
                total, seq, err
            );
            log_fs_direct_line(msg.as_bytes());
        }
        (WaitCompletionLogMode::None, _) => {}
    }
}

fn log_wait_completion_storagelog(seq: u64, result: &Result<StorageCompletion>) {
    match result {
        Ok(entry) => {
            emit_storage_log("wait_completion_ok", |log| {
                log.seq(entry.seq_no);
                log.status(entry.status as u32);
                log.token(entry.user_token);
                log.bool_flag("cached", seq == 0);
            });
        }
        Err(err) => {
            if seq == 0 && matches!(err, Error::NotFound) {
                // seq=0 は簡易ポーリングでの空ヒット。ノイズ削減のため storagelog には載せない。
                return;
            }
            let err_str = format!("{:?}", err);
            emit_storage_log("wait_completion_err", move |log| {
                log.seq(seq);
                log.note("error", err_str.as_str());
            });
        }
    }
}

fn wait_completion_queue_head_tail_hint() -> (u32, u32) {
    super::queue_state_snapshot(1)
        .map(|snapshot| (snapshot.head, snapshot.tail))
        .unwrap_or((0, 0))
}

fn drain_ready_completions(reason: &str, seq: u64) -> Option<StorageCompletion> {
    let cache_before = { COMPLETION_CACHE.lock().len() };
    let (hdr_head_pre, hdr_tail_pre) = wait_completion_queue_head_tail_hint();
    let pre_msg = format!(
        "[FSDBG] wait_completion_drain {}_pre seq=0x{:x} cache_len={} hdr_head={} hdr_tail={} raw_head={} raw_tail={}",
        reason, seq, cache_before, hdr_head_pre, hdr_tail_pre, hdr_head_pre, hdr_tail_pre
    );
    log_fs_direct_line(pre_msg.as_bytes());

    let label = format!("wait_completion_{}_seq_0x{:016x}", reason, seq);
    let (drained_n, cache_len_after_drain) = force_drain_completions_to_cache(label.as_str());
    let drained_max_seq = {
        let cache = COMPLETION_CACHE.lock();
        cache.iter().map(|entry| entry.seq_no).max().unwrap_or(0)
    };

    let recovered = pop_cached(seq, "wait_completion_drain_recheck");
    let recovered_flag = recovered.is_some();
    let cache_len_post = { COMPLETION_CACHE.lock().len() };
    let (hdr_head_post, hdr_tail_post) = wait_completion_queue_head_tail_hint();
    let post_msg = format!(
        "[FSDBG] wait_completion_drain {}_post seq=0x{:x} drained_n={} drained_max_seq=0x{:016x} found={} cache_len_before={} cache_len_after_drain={} cache_len_post={} hdr_head={} hdr_tail={} raw_head={} raw_tail={}",
        reason,
        seq,
        drained_n,
        drained_max_seq,
        recovered_flag as u8,
        cache_before,
        cache_len_after_drain,
        cache_len_post,
        hdr_head_post,
        hdr_tail_post,
        hdr_head_post,
        hdr_tail_post
    );
    log_fs_direct_line(post_msg.as_bytes());

    emit_storage_log("wait_completion_force_drain", |log| {
        log.seq(seq);
        log.note("reason", reason);
        log.dec("cache_before", cache_before as u64);
        log.dec("cache_after_drain", cache_len_after_drain as u64);
        log.dec("cache_post", cache_len_post as u64);
        log.dec("drained_n", drained_n as u64);
        log.hex("drained_max_seq", drained_max_seq);
        log.bool_flag("found", recovered_flag);
        log.dec("hdr_head_pre", hdr_head_pre as u64);
        log.dec("hdr_tail_pre", hdr_tail_pre as u64);
        log.dec("hdr_head_post", hdr_head_post as u64);
        log.dec("hdr_tail_post", hdr_tail_post as u64);
    });

    recovered
}

#[track_caller]
pub fn wait_for_completion(seq: u64) -> Result<StorageCompletion> {
    let cache_before = { COMPLETION_CACHE.lock().len() };
    emit_storage_log("wait_completion_start", |log| {
        log.seq(seq);
        log.bool_flag("simple_mode", STORAGE_COMPLETION_SIMPLE_MODE);
        log.dec("cache_before", cache_before as u64);
        log.bool_flag(
            "wait_active",
            WAIT_RESUME_ACTIVE.load(AtomicOrdering::Acquire),
        );
        log.wait_seq(WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire));
    });
    if seq == 0
        && WAIT_COMPLETION_CALL_TRACE_COUNT.load(AtomicOrdering::Relaxed)
            < WAIT_COMPLETION_CALL_TRACE_LIMIT
    {
        let caller = core::panic::Location::caller();
        let msg = format!(
            "[FSDBG] wait_for_completion caller={}#{} seq=0",
            caller.file(),
            caller.line()
        );
        log_fs_direct_line(msg.as_bytes());
    }
    if WAIT_COMPLETION_CALL_TRACE_COUNT.fetch_add(1, AtomicOrdering::Relaxed)
        < WAIT_COMPLETION_CALL_TRACE_LIMIT
    {
        let msg = format!(
            "[FSDBG] wait_for_completion call seq=0x{:016x} simple_mode={}",
            seq, STORAGE_COMPLETION_SIMPLE_MODE as u8
        );
        log_fs_direct_line(msg.as_bytes());
    }
    if STORAGE_COMPLETION_SIMPLE_MODE {
        let result = wait_for_completion_simple(seq);
        log_wait_completion_storagelog(seq, &result);
        return result;
    }
    wait_guard_stats_log_throttled("wait_for_completion-entry");
    wait_resume_slot_snapshot_log_throttled("wait_for_completion-entry");
    log_wait_guard_stats("wait_for_completion entry");
    let log_mode = wait_completion_log_mode();
    log_wait_completion_entry(seq, &log_mode);
    let mut wait_active = WAIT_RESUME_ACTIVE.load(AtomicOrdering::Acquire);
    let mut wait_seq_snapshot = WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire);
    if wait_active && wait_seq_snapshot == 0 {
        log_fs_direct_line(
            b"[FSDBG] wait_for_completion guard invalid (active && seq=0); forcing recover",
        );
        wait_guard_force_recover("wait_entry_seq0");
        wait_active = WAIT_RESUME_ACTIVE.load(AtomicOrdering::Acquire);
        wait_seq_snapshot = WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire);
        if wait_active {
            let msg = format!(
                "[FSDBG] wait_for_completion guard recover failed wait_active={} wait_seq=0x{:016x}",
                wait_active as u8, wait_seq_snapshot
            );
            log_fs_direct_line(msg.as_bytes());
        }
    }
    let msg = format!(
        "[FSDBG] wait_for_completion guard_check active={} seq=0x{:x}",
        wait_active as usize, seq
    );
    log_fs_line(msg.as_bytes());
    let mut fallback_guard = None;
    if !wait_active {
        let mut guard = StorageWaitGuard::new();
        guard.ensure_fallback(seq);
        fallback_guard = Some(guard);
    }
    let result = wait_for_completion_inner(seq);
    drop(fallback_guard);
    log_wait_completion_result(seq, &result, &log_mode);
    log_wait_guard_stats("wait_for_completion exit");
    if WAIT_COMPLETION_SAMPLE_IDX.load(AtomicOrdering::Relaxed) < 256 {
        let failures = log_failure_count();
        log_fs_direct_line(b"[FSDBG] wait_trace sentinel");
        match &result {
            Ok(entry) => {
                let msg = format!(
                    "[FSDBG] wait_trace completion seq=0x{:016x} status=0x{:04x} log_failures={}",
                    entry.seq_no, entry.status, failures
                );
                log_fs_direct_line(msg.as_bytes());
            }
            Err(err) => {
                let msg = format!(
                    "[FSDBG] wait_trace completion seq=0x{:016x} err={:?} log_failures={}",
                    seq, err, failures
                );
                log_fs_direct_line(msg.as_bytes());
            }
        }
    }
    log_wait_completion_storagelog(seq, &result);
    result
}

fn wait_for_completion_inner(seq: u64) -> Result<StorageCompletion> {
    const WAIT_LOG_INTERVAL: usize = 256;
    const CACHE_SPIN_LIMIT: usize = 128;
    let tolerant_mode = storage_wait_sched_delay_tolerant();
    let wait_limit = if tolerant_mode {
        65_536usize
    } else {
        32_768usize
    };
    let wait_timeout_grace = if tolerant_mode {
        8_192usize
    } else {
        2_048usize
    };
    let timeout_grace_drain_interval = if tolerant_mode { 128usize } else { 256usize };
    log_wait_start(seq);
    log_fs_line(b"storage wait_for_completion entry");
    log_fs_line(b"[FSDBG] wait_for_completion entered");
    if WAIT_PATCH_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed) < 4 {
        let msg = format!(
            "[FSDBG] wait_for_completion patch_active seq=0x{:x} tolerant={} wait_limit={} grace={}",
            seq, tolerant_mode as u8, wait_limit, wait_timeout_grace
        );
        log_fs_direct_line(msg.as_bytes());
    }
    if tolerant_mode {
        let msg = format!(
            "[FSDBG] wait_for_completion tolerant_mode seq=0x{:x} wait_limit={} grace={}",
            seq, wait_limit, wait_timeout_grace
        );
        log_fs_direct_line(msg.as_bytes());
        emit_storage_log("wait_completion_tolerant_mode", |log| {
            log.seq(seq);
            log.dec("wait_limit", wait_limit as u64);
            log.dec("grace_limit", wait_timeout_grace as u64);
        });
    }
    resume_dispatch();
    let mut cache_spin = 0usize;
    let enter_sample = WAIT_COMPLETION_SAMPLE_IDX.fetch_add(1, AtomicOrdering::Relaxed);
    if enter_sample < 16 {
        let msg = format!(
            "[FSDBG] wait_for_completion enter sample idx={} seq=0x{:x}",
            enter_sample, seq
        );
        log_fs_direct_line(msg.as_bytes());
    }
    {
        let mut direct = [0u8; 96];
        let mut didx = 0;
        push_bytes(
            &mut direct,
            &mut didx,
            b"[FS] wait_for_completion entry seq=0x",
        );
        push_hex(&mut direct, &mut didx, seq);
        log_fs_direct_line(&direct[..didx]);
    }
    if let Some(slot) = wait_resume_slot_ptr() {
        let expected = WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire);
        if expected != 0 {
            let applied = slot.applied_seq.load(AtomicOrdering::Acquire);
            if applied != expected {
                let mut direct = [0u8; 176];
                let mut didx = 0;
                push_bytes(
                    &mut direct,
                    &mut didx,
                    b"[FSDBG] wait_resume slot mismatch expected=0x",
                );
                push_hex(&mut direct, &mut didx, expected);
                push_bytes(&mut direct, &mut didx, b" applied=0x");
                push_hex(&mut direct, &mut didx, applied);
                push_bytes(&mut direct, &mut didx, b" state=");
                push_dec(
                    &mut direct,
                    &mut didx,
                    wait_resume_slot_state(slot) as usize,
                );
                log_fs_direct_line(&direct[..didx]);
                let rearmed = wait_resume_slot_rearm(expected);
                if rearmed {
                    log_wait_resume_slot_event(
                        b"rearm",
                        expected,
                        WAIT_RESUME_RSP.load(AtomicOrdering::Acquire) as u64,
                        WAIT_RESUME_RIP.load(AtomicOrdering::Acquire) as u64,
                        slot,
                    );
                } else {
                    log_wait_resume_slot_event(
                        b"rearm-fail",
                        expected,
                        WAIT_RESUME_RSP.load(AtomicOrdering::Acquire) as u64,
                        WAIT_RESUME_RIP.load(AtomicOrdering::Acquire) as u64,
                        slot,
                    );
                }
            }
        }
    }
    if let Some(entry) = pop_cached(seq, "wait_for_completion") {
        log_wait_success(entry);
        {
            let mut direct = [0u8; 144];
            let mut didx = 0;
            push_bytes(
                &mut direct,
                &mut didx,
                b"[FS] wait_for_completion cached seq=0x",
            );
            push_hex(&mut direct, &mut didx, entry.seq_no);
            push_bytes(&mut direct, &mut didx, b" status=0x");
            push_hex(&mut direct, &mut didx, entry.status as u64);
            log_fs_direct_line(&direct[..didx]);
        }
        return Ok(entry);
    }
    for attempt in 0..wait_limit {
        if attempt == 0 {
            let mut buf = [0u8; 96];
            let mut idx = 0;
            push_bytes(
                &mut buf,
                &mut idx,
                b"storage wait_for_completion loop seq=0x",
            );
            push_hex(&mut buf, &mut idx, seq);
            push_bytes(&mut buf, &mut idx, b" attempt=0");
            log_fs_line(&buf[..idx]);
        }
        match poll_completion() {
            Ok(entry) => {
                let matched = entry.seq_no == seq || seq == 0;
                log_wait_poll_ok(seq, attempt + 1, &entry, matched);
                if attempt < 4 {
                    let msg = format!(
                        "[FSDBG] wait_for_completion poll_ok attempt={} seq=0x{:x} entry_seq=0x{:x} matched={}",
                        attempt + 1,
                        seq,
                        entry.seq_no,
                        matched
                    );
                    log_fs_direct_line(msg.as_bytes());
                }
                if matched {
                    log_wait_success(entry);
                    {
                        let mut direct = [0u8; 160];
                        let mut didx = 0;
                        push_bytes(
                            &mut direct,
                            &mut didx,
                            b"[FS] wait_for_completion ok seq=0x",
                        );
                        push_hex(&mut direct, &mut didx, entry.seq_no);
                        push_bytes(&mut direct, &mut didx, b" status=0x");
                        push_hex(&mut direct, &mut didx, entry.status as u64);
                        push_bytes(&mut direct, &mut didx, b" user=0x");
                        push_hex(&mut direct, &mut didx, entry.user_token);
                        log_fs_direct_line(&direct[..didx]);
                    }
                    return Ok(entry);
                }
                cache_spin = cache_spin.saturating_add(1);
                completion_cache_push(entry, "wait_loop_poll_miss");
                if seq != 0 && cache_spin >= CACHE_SPIN_LIMIT {
                    cache_spin = 0;
                    let direct_entry = match poll_completion_kernel_only("cache_spin") {
                        Ok(entry) => entry,
                        Err(Error::NotFound) => continue,
                        Err(err) => return Err(err),
                    };
                    let matched_direct = direct_entry.seq_no == seq;
                    log_wait_poll_ok(seq, attempt + 1, &direct_entry, matched_direct);
                    if attempt < 4 {
                        let msg = format!(
                            "[FSDBG] wait_for_completion poll_ok fallback attempt={} seq=0x{:x} entry_seq=0x{:x} matched={}",
                            attempt + 1,
                            seq,
                            direct_entry.seq_no,
                            matched_direct
                        );
                        log_fs_direct_line(msg.as_bytes());
                    }
                    if matched_direct {
                        log_wait_success(direct_entry);
                        {
                            let mut direct = [0u8; 160];
                            let mut didx = 0;
                            push_bytes(
                                &mut direct,
                                &mut didx,
                                b"[FS] wait_for_completion ok seq=0x",
                            );
                            push_hex(&mut direct, &mut didx, direct_entry.seq_no);
                            push_bytes(&mut direct, &mut didx, b" status=0x");
                            push_hex(&mut direct, &mut didx, direct_entry.status as u64);
                            push_bytes(&mut direct, &mut didx, b" user=0x");
                            push_hex(&mut direct, &mut didx, direct_entry.user_token);
                            log_fs_direct_line(&direct[..didx]);
                        }
                        return Ok(direct_entry);
                    }
                    completion_cache_push(direct_entry, "wait_loop_direct_fallback");
                }
            }
            Err(Error::NotFound) => {
                cache_spin = 0;
                let attempt_sample =
                    WAIT_COMPLETION_ATTEMPT_SAMPLE.fetch_add(1, AtomicOrdering::Relaxed);
                if attempt_sample < 32 && attempt < 32 {
                    let msg = format!(
                        "[FSDBG] wait_for_completion poll_notfound attempt={} seq=0x{:x}",
                        attempt + 1,
                        seq
                    );
                    log_fs_direct_line(msg.as_bytes());
                }
                let cache_depth = {
                    let cache = COMPLETION_CACHE.lock();
                    cache.len()
                };
                log_wait_poll_miss(seq, attempt + 1, cache_depth);
                let storage_pid = storage_pid_cached();
                if storage_pid == 0 {
                    log_fs_line(b"[FSDBG] wait_for_completion storage_pid missing; skip handoff");
                } else if attempt % WAIT_LOG_INTERVAL == 0 {
                    log_wait_retry(seq, attempt + 1);
                    {
                        let mut direct = [0u8; 120];
                        let mut didx = 0;
                        push_bytes(
                            &mut direct,
                            &mut didx,
                            b"[FS] wait_for_completion retry seq=0x",
                        );
                        push_hex(&mut direct, &mut didx, seq);
                        push_bytes(&mut direct, &mut didx, b" attempt=");
                        push_dec(&mut direct, &mut didx, attempt + 1);
                        log_fs_direct_line(&direct[..didx]);
                    }
                    record_wait_resume(seq, 0);
                    hint_storage_pid(storage_pid);
                    resume_dispatch();
                    let multi_result = poll_completion_multi(seq, 32);
                    match &multi_result {
                        Some(Ok(entry)) => {
                            let mut direct = [0u8; 176];
                            let mut didx = 0;
                            push_bytes(
                                &mut direct,
                                &mut didx,
                                b"[FS] wait_for_completion multi32 ok seq=0x",
                            );
                            push_hex(&mut direct, &mut didx, entry.seq_no);
                            push_bytes(&mut direct, &mut didx, b" status=0x");
                            push_hex(&mut direct, &mut didx, entry.status as u64);
                            push_bytes(&mut direct, &mut didx, b" user=0x");
                            push_hex(&mut direct, &mut didx, entry.user_token);
                            push_bytes(&mut direct, &mut didx, b" attempt=");
                            push_dec(&mut direct, &mut didx, attempt + 1);
                            log_fs_direct_line(&direct[..didx]);
                        }
                        Some(Err(err)) => {
                            let mut direct = [0u8; 176];
                            let mut didx = 0;
                            push_bytes(
                                &mut direct,
                                &mut didx,
                                b"[FS] wait_for_completion multi32 err seq=0x",
                            );
                            push_hex(&mut direct, &mut didx, seq);
                            push_bytes(&mut direct, &mut didx, b" attempt=");
                            push_dec(&mut direct, &mut didx, attempt + 1);
                            push_bytes(&mut direct, &mut didx, b" err=");
                            push_error(&mut direct, &mut didx, err);
                            log_fs_direct_line(&direct[..didx]);
                        }
                        None => {
                            let mut direct = [0u8; 160];
                            let mut didx = 0;
                            push_bytes(
                                &mut direct,
                                &mut didx,
                                b"[FS] wait_for_completion multi32 none seq=0x",
                            );
                            push_hex(&mut direct, &mut didx, seq);
                            push_bytes(&mut direct, &mut didx, b" attempt=");
                            push_dec(&mut direct, &mut didx, attempt + 1);
                            let cache_depth = {
                                let cache = COMPLETION_CACHE.lock();
                                cache.len()
                            };
                            push_bytes(&mut direct, &mut didx, b" cache=");
                            push_dec(&mut direct, &mut didx, cache_depth);
                            log_fs_direct_line(&direct[..didx]);
                        }
                    }
                    if let Some(result) = multi_result {
                        return result;
                    }
                } else if attempt % 8 == 0 {
                    let mut buf = [0u8; 96];
                    let mut idx = 0;
                    push_bytes(
                        &mut buf,
                        &mut idx,
                        b"storage wait_for_completion retry seq=0x",
                    );
                    push_hex(&mut buf, &mut idx, seq);
                    push_bytes(&mut buf, &mut idx, b" attempt=");
                    push_dec(&mut buf, &mut idx, attempt + 1);
                    log_fs_line(&buf[..idx]);
                    record_wait_resume(seq, 0);
                    hint_storage_pid(storage_pid);
                    resume_dispatch();
                    let multi_result = poll_completion_multi(seq, 16);
                    match &multi_result {
                        Some(Ok(entry)) => {
                            let mut direct = [0u8; 176];
                            let mut didx = 0;
                            push_bytes(
                                &mut direct,
                                &mut didx,
                                b"[FS] wait_for_completion multi16 ok seq=0x",
                            );
                            push_hex(&mut direct, &mut didx, entry.seq_no);
                            push_bytes(&mut direct, &mut didx, b" status=0x");
                            push_hex(&mut direct, &mut didx, entry.status as u64);
                            push_bytes(&mut direct, &mut didx, b" user=0x");
                            push_hex(&mut direct, &mut didx, entry.user_token);
                            push_bytes(&mut direct, &mut didx, b" attempt=");
                            push_dec(&mut direct, &mut didx, attempt + 1);
                            log_fs_direct_line(&direct[..didx]);
                        }
                        Some(Err(err)) => {
                            let mut direct = [0u8; 176];
                            let mut didx = 0;
                            push_bytes(
                                &mut direct,
                                &mut didx,
                                b"[FS] wait_for_completion multi16 err seq=0x",
                            );
                            push_hex(&mut direct, &mut didx, seq);
                            push_bytes(&mut direct, &mut didx, b" attempt=");
                            push_dec(&mut direct, &mut didx, attempt + 1);
                            push_bytes(&mut direct, &mut didx, b" err=");
                            push_error(&mut direct, &mut didx, err);
                            log_fs_direct_line(&direct[..didx]);
                        }
                        None => {
                            let mut direct = [0u8; 160];
                            let mut didx = 0;
                            push_bytes(
                                &mut direct,
                                &mut didx,
                                b"[FS] wait_for_completion multi16 none seq=0x",
                            );
                            push_hex(&mut direct, &mut didx, seq);
                            push_bytes(&mut direct, &mut didx, b" attempt=");
                            push_dec(&mut direct, &mut didx, attempt + 1);
                            let cache_depth = {
                                let cache = COMPLETION_CACHE.lock();
                                cache.len()
                            };
                            push_bytes(&mut direct, &mut didx, b" cache=");
                            push_dec(&mut direct, &mut didx, cache_depth);
                            log_fs_direct_line(&direct[..didx]);
                        }
                    }
                    if let Some(result) = multi_result {
                        return result;
                    }
                }
                cooperative_wait_for_storage(storage_pid, attempt);
            }
            Err(err) => {
                log_wait_poll_error(seq, attempt + 1, &err);
                log_wait_error(seq, &err);
                {
                    let mut direct = [0u8; 120];
                    let mut didx = 0;
                    push_bytes(
                        &mut direct,
                        &mut didx,
                        b"[FS] wait_for_completion err seq=0x",
                    );
                    push_hex(&mut direct, &mut didx, seq);
                    push_bytes(&mut direct, &mut didx, b" err=");
                    push_error(&mut direct, &mut didx, &err);
                    log_fs_direct_line(&direct[..didx]);
                }
                return Err(err);
            }
        }
    }
    log_wait_timeout(seq);
    {
        let mut direct = [0u8; 120];
        let mut didx = 0;
        push_bytes(
            &mut direct,
            &mut didx,
            b"[FS] wait_for_completion timeout seq=0x",
        );
        push_hex(&mut direct, &mut didx, seq);
        push_bytes(&mut direct, &mut didx, b" -> grace");
        log_fs_direct_line(&direct[..didx]);
    }
    if seq != 0 {
        if let Some(entry) = drain_ready_completions("timeout", seq) {
            log_wait_success(entry);
            return Ok(entry);
        }
    }
    // timeout 直後に completion が到着するレースを救済する。
    let storage_pid = storage_pid_cached();
    for grace in 0..wait_timeout_grace {
        if let Some(entry) = pop_cached(seq, "wait_for_completion_timeout_grace") {
            log_wait_success(entry);
            return Ok(entry);
        }
        match poll_completion() {
            Ok(entry) => {
                if entry.seq_no == seq {
                    log_wait_success(entry);
                    return Ok(entry);
                }
                completion_cache_push(entry, "wait_for_completion_timeout_grace_miss");
            }
            Err(Error::NotFound) => {}
            Err(err) => return Err(err),
        }
        if seq != 0 && grace > 0 && grace % timeout_grace_drain_interval == 0 {
            if let Some(entry) = drain_ready_completions("timeout_grace", seq) {
                log_wait_success(entry);
                return Ok(entry);
            }
        }
        if storage_pid != 0 && grace % 8 == 0 {
            hint_storage_pid(storage_pid);
            resume_dispatch();
        }
        cooperative_wait_for_storage(storage_pid, wait_limit + grace);
    }
    if seq != 0 {
        if let Some(entry) = drain_ready_completions("timeout_final", seq) {
            log_wait_success(entry);
            return Ok(entry);
        }
        let rescue_rounds = storage_wait_timeout_rescue_rounds();
        if rescue_rounds > 0 {
            let rescue_msg = format!(
                "[FSDBG] wait_for_completion timeout rescue_start seq=0x{:x} rounds={}",
                seq, rescue_rounds
            );
            log_fs_direct_line(rescue_msg.as_bytes());
            for round in 0..rescue_rounds {
                if let Some(entry) = pop_cached(seq, "wait_for_completion_timeout_rescue_cache") {
                    log_wait_success(entry);
                    return Ok(entry);
                }
                match poll_completion_kernel_only("timeout_rescue") {
                    Ok(entry) => {
                        if entry.seq_no == seq {
                            log_wait_success(entry);
                            return Ok(entry);
                        }
                        completion_cache_push(entry, "wait_for_completion_timeout_rescue_miss");
                    }
                    Err(Error::NotFound) => {}
                    Err(err) => return Err(err),
                }
                if round == 0 || (round + 1) % 4 == 0 {
                    if let Some(entry) = drain_ready_completions("timeout_rescue", seq) {
                        log_wait_success(entry);
                        return Ok(entry);
                    }
                }
                if storage_pid != 0 && round % 2 == 0 {
                    hint_storage_pid(storage_pid);
                    resume_dispatch();
                }
                cooperative_wait_for_storage(
                    storage_pid,
                    wait_limit
                        .saturating_add(wait_timeout_grace)
                        .saturating_add(round),
                );
            }
            if let Some(entry) = drain_ready_completions("timeout_rescue_final", seq) {
                log_wait_success(entry);
                return Ok(entry);
            }
            let rescue_end_msg = format!(
                "[FSDBG] wait_for_completion timeout rescue_end seq=0x{:x} rounds={}",
                seq, rescue_rounds
            );
            log_fs_direct_line(rescue_end_msg.as_bytes());
        }
    }
    {
        let mut direct = [0u8; 128];
        let mut didx = 0;
        push_bytes(
            &mut direct,
            &mut didx,
            b"[FS] wait_for_completion timeout giveup seq=0x",
        );
        push_hex(&mut direct, &mut didx, seq);
        log_fs_direct_line(&direct[..didx]);
    }
    Err(Error::NotFound)
}

fn wait_for_completion_simple(seq: u64) -> Result<StorageCompletion> {
    wait_guard_stats_log_throttled("wait_for_completion-entry");
    wait_resume_slot_snapshot_log_throttled("wait_for_completion-entry");
    let entry_msg = format!(
        "[FSDBG] wait_for_completion_simple entry seq=0x{:016x}",
        seq
    );
    log_fs_direct_line(entry_msg.as_bytes());
    let trace_token = if seq != 0 {
        let sample = WAIT_COMPLETION_SIMPLE_TRACE_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
        let focus = seq >= WAIT_COMPLETION_SIMPLE_TRACE_FOCUS_MIN;
        if focus || sample < WAIT_COMPLETION_SIMPLE_TRACE_LIMIT {
            let msg = format!(
                "[FSDBG] wait_for_completion_simple trace entry seq=0x{:016x} sample={}",
                seq,
                sample + 1
            );
            log_fs_direct_line(msg.as_bytes());
            Some(sample)
        } else {
            None
        }
    } else {
        None
    };
    let mut attempts = 0usize;
    const SIMPLE_SEQ0_MAX_ATTEMPTS: usize = 128;
    loop {
        if let Some(entry) = pop_cached(seq, "wait_for_completion_simple") {
            log_wait_success(entry);
            if let Some(sample) = trace_token {
                let msg = format!(
                    "[FSDBG] wait_for_completion_simple trace ok seq=0x{:016x} sample={}",
                    entry.seq_no,
                    sample + 1
                );
                log_fs_direct_line(msg.as_bytes());
            }
            if seq == 0 {
                let msg = format!(
                    "[FSDBG] wait_for_completion_simple ok source=cache seq=0x{:016x} attempts={}",
                    entry.seq_no, attempts
                );
                log_fs_direct_line(msg.as_bytes());
            }
            return Ok(entry);
        }
        if seq == 0 {
            let mut entry = StorageCompletion::default();
            match storage_completion_poll(&mut entry) {
                Ok(()) => {
                    if entry.seq_no == seq || seq == 0 {
                        log_wait_success(entry);
                        if let Some(sample) = trace_token {
                            let msg = format!(
                                "[FSDBG] wait_for_completion_simple trace poll seq=0x{:016x} sample={}",
                                entry.seq_no,
                                sample + 1
                            );
                            log_fs_direct_line(msg.as_bytes());
                        }
                        if seq == 0 {
                            let msg = format!(
                                "[FSDBG] wait_for_completion_simple ok source=poll seq=0x{:016x} attempts={}",
                                entry.seq_no,
                                attempts
                            );
                            log_fs_direct_line(msg.as_bytes());
                        }
                        return Ok(entry);
                    }
                    let cache_msg = format!(
                        "[FSDBG] wait_for_completion_simple cache_push seq=0x{:016x} target=0x{:016x}",
                        entry.seq_no, seq
                    );
                    log_fs_direct_line(cache_msg.as_bytes());
                    completion_cache_push(entry, "wait_simple_poll_miss");
                }
                Err(Error::NotFound) => {
                    attempts = attempts.saturating_add(1);
                    if seq == 0 && attempts >= SIMPLE_SEQ0_MAX_ATTEMPTS {
                        log_fs_direct_line(
                            b"[FSDBG] wait_for_completion_simple seq0 giveup (NotFound)",
                        );
                        return Err(Error::NotFound);
                    }
                    if attempts.is_multiple_of(64) {
                        crate::wait::wait_nohang(WaitSet::IPC_STOR | WaitSet::TIMER0);
                    } else {
                        // busy spin を避け、kernel boundary を踏む。
                        crate::wait::wait_nohang(WaitSet::IPC_STOR | WaitSet::TIMER0);
                    }
                }
                Err(err) => return Err(err),
            }
        } else {
            match poll_completion_for_seq(seq) {
                Ok(Some(entry)) => {
                    if entry.seq_no == seq {
                        log_wait_success(entry);
                        if let Some(sample) = trace_token {
                            let msg = format!(
                                "[FSDBG] wait_for_completion_simple trace poll seq=0x{:016x} sample={}",
                                entry.seq_no,
                                sample + 1
                            );
                            log_fs_direct_line(msg.as_bytes());
                        }
                        if attempts > 0 {
                            let msg = format!(
                                "[FSDBG] wait_for_completion_simple kernel_loop ok seq=0x{:016x} attempts={}",
                                entry.seq_no,
                                attempts
                            );
                            log_fs_direct_line(msg.as_bytes());
                        }
                        return Ok(entry);
                    }
                    let cache_msg = format!(
                        "[FSDBG] wait_for_completion_simple cache_push seq=0x{:016x} target=0x{:016x}",
                        entry.seq_no, seq
                    );
                    log_fs_direct_line(cache_msg.as_bytes());
                    completion_cache_push(entry, "wait_simple_kernel_poll_miss");
                }
                Ok(None) => {
                    attempts = attempts.saturating_add(1);
                    if attempts.is_multiple_of(512) {
                        log_fs_direct_line(
                            b"[FSDBG] wait_for_completion_simple kernel_loop notfound",
                        );
                    }
                    // simple_mode でも StorageOS へ CPU を配分しないと completion が永遠に到達せず、
                    // logfs replay/mount などがハングし得るため、協調的に待つ。
                    cooperative_wait_for_storage(storage_pid_cached(), attempts);
                }
                Err(Error::NotFound) => {
                    attempts = attempts.saturating_add(1);
                    if attempts.is_multiple_of(512) {
                        log_fs_direct_line(
                            b"[FSDBG] wait_for_completion_simple kernel_loop notfound",
                        );
                    }
                    cooperative_wait_for_storage(storage_pid_cached(), attempts);
                }
                Err(err) => return Err(err),
            }
            continue;
        }
    }
}

pub(crate) struct StorageWaitGuard {
    prev_entry: usize,
    prev_stack: usize,
    prev_context: ResumeContext,
    committed: bool,
    seq: u64,
    resume_rsp: usize,
    resume_rip: usize,
    resume_ret: usize,
    slot_armed: bool,
    wait_active: bool,
    debug_id: u64,
}
