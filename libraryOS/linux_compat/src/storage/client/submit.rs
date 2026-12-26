use super::wait::{log_kernel_queue_snapshot, log_submit_guard_snapshot};
use super::*;
pub(super) fn log_wait_error(seq: u64, err: &Error) {
    let mut buf = [0u8; 112];
    let mut idx = 0;
    push_bytes(
        &mut buf,
        &mut idx,
        b"storage wait_for_completion err seq=0x",
    );
    push_hex(&mut buf, &mut idx, seq);
    push_bytes(&mut buf, &mut idx, b" err=");
    push_error(&mut buf, &mut idx, err);
    log_fs_line(&buf[..idx]);
}

pub(super) fn log_wait_timeout(seq: u64) {
    let mut buf = [0u8; 96];
    let mut idx = 0;
    push_bytes(
        &mut buf,
        &mut idx,
        b"storage wait_for_completion timeout seq=0x",
    );
    push_hex(&mut buf, &mut idx, seq);
    log_fs_line(&buf[..idx]);
}

const MAX_WIRE_LEN: usize = StorageIpcRequestHeader::wire_size(STORAGE_QUEUE_MAX_IOV)
    + STORAGE_QUEUE_MAX_IOV * core::mem::size_of::<Capability>();

pub(super) static COMPLETION_CACHE: Mutex<VecDeque<StorageCompletion>> =
    Mutex::new(VecDeque::new());

fn poll_completion_raw(entry: &mut StorageCompletion) -> Result<()> {
    if STORAGE_COMPLETION_SIMPLE_MODE {
        storage_completion_poll(entry)
    } else {
        crate::storage::shm_queue::poll_completion(entry)
    }
}

fn poll_completion_raw_for_seq(seq: u64, entry: &mut StorageCompletion) -> Result<()> {
    if STORAGE_COMPLETION_SIMPLE_MODE && seq != 0 {
        crate::storage::shm_queue::poll_completion_for_seq(seq, entry)
    } else {
        poll_completion_raw(entry)
    }
}

fn submit_wire_or_syscall(buf: *const u8, len: usize) -> Result<u64> {
    if STORAGE_COMPLETION_SIMPLE_MODE {
        storage_ipc_submit(buf, len)
    } else {
        crate::storage::shm_queue::submit_wire(buf, len)
    }
}

pub(super) fn completion_cache_push(entry: StorageCompletion, source: &'static str) {
    let seq = entry.seq_no;
    let status = entry.status;
    let token = entry.user_token;
    let (cache_before, cache_after) = {
        let mut cache = COMPLETION_CACHE.lock();
        let before = cache.len();
        cache.push_back(entry);
        (before, cache.len())
    };
    emit_storage_log("completion_cache_push", |log| {
        log.seq(seq);
        log.status(status as u32);
        log.token(token);
        log.note("source", source);
        log.dec("cache_before", cache_before as u64);
        log.dec("cache_after", cache_after as u64);
    });
}

pub struct StorageSubmit<'a> {
    pub namespace: NamespaceId,
    pub opcode: StorageOpcode,
    pub lba: u64,
    pub block_count: u32,
    pub user_token: u64,
    pub iov: &'a [StorageIov],
    pub caps: Option<&'a [Capability]>,
}

pub fn namespace_grant(ns: NamespaceId, device_mask: u32) -> Result<()> {
    log_namespace_grant_start(ns, device_mask);
    let result = storage_namespace_grant(ns.raw(), device_mask);
    log_namespace_grant_result(ns, device_mask, &result);
    result
}

// Async submit-only API: return the sequence number and never transfer CPU
// ownership here. Blocking completion waits own cooperative scheduler handoff.
pub fn submit(req: &StorageSubmit<'_>) -> Result<u64> {
    let opcode = req.opcode;
    log_fs_direct_line(
        format!(
            "[SUBMITDBG] submit enter opcode={:?} ns=0x{:08x} token=0x{:016x}",
            opcode,
            req.namespace.raw(),
            req.user_token
        )
        .as_bytes(),
    );
    let result = submit_internal(req);
    log_fs_direct_line(
        format!(
            "[SUBMITDBG] submit exit opcode={:?} result={:?}",
            opcode,
            result.as_ref().map_err(|e| *e)
        )
        .as_bytes(),
    );
    match &result {
        Ok(seq) => {
            log_fs_direct_line(
                format!(
                    "[SUBMITDBG] submit ok opcode={:?} seq=0x{:016x}",
                    opcode, seq
                )
                .as_bytes(),
            );
            if STORAGE_COMPLETION_SIMPLE_MODE {
                hint_storage_pid_after_submit(opcode, *seq);
            }
        }
        Err(err) => {
            log_fs_direct_line(
                format!("[SUBMITDBG] submit err opcode={:?} err={:?}", opcode, err).as_bytes(),
            );
        }
    }
    result
}

pub(crate) fn submit_with_guard(
    req: &StorageSubmit<'_>,
    guard: &mut StorageWaitGuard,
) -> Result<u64> {
    if STORAGE_COMPLETION_SIMPLE_MODE {
        log_fs_direct_line(b"[FSDBG] submit_with_guard simple_mode fast path");
        return submit_internal(req);
    }
    emit_storage_log("submit_start", |log| {
        log.opcode(opcode_phase(req.opcode));
        log.namespace(req.namespace.raw());
        log.token(req.user_token);
        log.guard_id(guard.debug_id());
    });
    log_fs_line(b"[FSDBG] submit_with_guard start");
    debug_wait_resume_state("submit_with_guard start");
    log_submit_guard_snapshot("start", guard);
    let submit_return_snapshot = STORAGE_IPC_SUBMIT_RETURN_COUNT.load(AtomicOrdering::Relaxed);
    let wait_active_flag = WAIT_RESUME_ACTIVE.load(AtomicOrdering::Acquire);
    if wait_active_flag {
        let active_debug_id = WAIT_GUARD_ACTIVE_DEBUG_ID.load(AtomicOrdering::Acquire);
        let active_msg = format!(
            "[FSDBG] submit_with_guard start wait_active=1 active_debug_id={}",
            active_debug_id
        );
        log_fs_direct_line(active_msg.as_bytes());
    }
    let start_msg = format!(
        "[FSDBG] submit_with_guard start debug_id={} submit_return_count_snapshot={}",
        guard.debug_id(),
        submit_return_snapshot
    );
    log_fs_direct_line(start_msg.as_bytes());
    maybe_force_pop_completion_seq1("submit_with_guard pre_submit");
    let armed = guard.arm_before_submit();
    if armed {
        log_fs_line(b"[FSDBG] submit_with_guard arm result=true");
    } else {
        log_fs_line(b"[FSDBG] submit_with_guard arm result=false");
    }
    log_submit_guard_snapshot("post_arm", guard);
    log_fs_line(b"[FSDBG] submit_with_guard before submit_internal");
    let result = submit_internal(req);
    log_kernel_queue_snapshot("submit_with_guard post_submit_internal", result.ok());
    let wait_seq_after_syscall = WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire);
    emit_storage_log("submit_syscall_done", |log| {
        log.opcode(opcode_phase(req.opcode));
        log.guard_id(guard.debug_id());
        log.wait_seq(wait_seq_after_syscall);
        match &result {
            Ok(seq) => {
                log.seq(*seq);
                log.bool_flag("ok", true);
            }
            Err(err) => {
                let err_msg = format!("{:?}", err);
                log.bool_flag("ok", false);
                log.note("error", err_msg.as_str());
            }
        }
    });
    if STORAGE_TRACE_ENABLED {
        serial_println!(
            "[FSDBG][guard] submit_with_guard submit_internal ret={:?}",
            result.as_ref().map_err(|e| *e)
        );
    }
    match &result {
        Ok(seq) => {
            let wait_seq_snapshot = WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire);
            let wait_active_flag = WAIT_RESUME_ACTIVE.load(AtomicOrdering::Acquire);
            let msg = format!(
                "[FSDBG] submit_with_guard post_submit ok debug_id={} seq=0x{:016x} wait_seq=0x{:016x} wait_active_flag={}",
                guard.debug_id(),
                seq,
                wait_seq_snapshot,
                wait_active_flag as u8
            );
            log_fs_direct_line(msg.as_bytes());
            log_fs_line(b"[FSDBG] submit_with_guard post_submit ok");
            emit_storage_log("submit_post_ok", |log| {
                log.opcode(opcode_phase(req.opcode));
                log.guard_id(guard.debug_id());
                log.seq(*seq);
                log.wait_seq(wait_seq_snapshot);
                log.bool_flag("wait_active", wait_active_flag);
            });
        }
        Err(err) => {
            let wait_seq_snapshot = WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire);
            let wait_active_flag = WAIT_RESUME_ACTIVE.load(AtomicOrdering::Acquire);
            let msg = format!(
                "[FSDBG] submit_with_guard post_submit err={:?} debug_id={} wait_seq=0x{:016x} wait_active_flag={}",
                err,
                guard.debug_id(),
                wait_seq_snapshot,
                wait_active_flag as u8
            );
            log_fs_direct_line(msg.as_bytes());
            log_fs_line(b"[FSDBG] submit_with_guard post_submit err");
            let err_str = format!("{:?}", err);
            emit_storage_log("submit_post_err", |log| {
                log.opcode(opcode_phase(req.opcode));
                log.guard_id(guard.debug_id());
                log.wait_seq(wait_seq_snapshot);
                log.bool_flag("wait_active", wait_active_flag);
                log.note("error", err_str.as_str());
            });
        }
    }
    match result.as_ref() {
        Ok(seq) => {
            let msg = format!(
                "[FSDBG] submit_with_guard submit_internal ok seq=0x{:016x}",
                seq
            );
            log_fs_line(msg.as_bytes());
            let msg_direct = format!(
                "[FSDBG] submit_with_guard submit_internal ok direct seq=0x{:016x}",
                seq
            );
            log_fs_direct_line(msg_direct.as_bytes());
            log_fs_direct_line(
                format!(
                    "[FSDBG] submit_with_guard debug_id={} submit_internal ok seq=0x{:016x}",
                    guard.debug_id(),
                    seq
                )
                .as_bytes(),
            );
        }
        Err(err) => {
            let msg = format!("[FSDBG] submit_with_guard submit_internal err={:?}", err);
            log_fs_line(msg.as_bytes());
            let msg_direct = format!(
                "[FSDBG] submit_with_guard submit_internal err direct={:?}",
                err
            );
            log_fs_direct_line(msg_direct.as_bytes());
        }
    }
    if let Ok(seq) = result.as_ref() {
        let wait_seq_snapshot = WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire);
        let (cache_depth, cache_note) = match COMPLETION_CACHE.try_lock() {
            Some(cache) => (cache.len(), "ok"),
            None => (usize::MAX, "busy"),
        };
        let msg = format!(
            "[SUBMITDBG] submit_with_guard consistency debug_id={} seq=0x{:016x} wait_seq_snapshot=0x{:016x} cache_len={} cache_state={}",
            guard.debug_id(),
            seq,
            wait_seq_snapshot,
            cache_depth,
            cache_note
        );
        log_fs_direct_line(msg.as_bytes());
    }
    if WAIT_GUARD_FORCE_PANIC_POST_SUBMIT {
        panic!(
            "[WAIT_GUARD_DEBUG] submit_with_guard forced panic after submit_internal debug_id={}",
            guard.debug_id()
        );
    }
    match result {
        Ok(seq) => {
            log_fs_line(b"[FSDBG] submit_with_guard before finalize");
            log_fs_direct_line(b"[FSDBG] submit_with_guard before finalize (direct)");
            // force panic hook
            log_fs_direct_line(b"[FSDBG] submit_with_guard finalize guard entry marker");
            wait_guard_force_trace("submit_pre_finalize", seq);
            if WAIT_GUARD_FORCE_FALLBACK_PRE_FINALIZE {
                wait_guard_force_trace("submit_force_ensure_fallback_begin", seq);
                guard.ensure_fallback(seq);
                wait_guard_force_trace("submit_force_ensure_fallback_end", seq);
            }
            if WAIT_GUARD_FORCE_PANIC_AFTER_SUBMIT {
                panic!(
                    "[WAIT_GUARD_DEBUG] submit_with_guard forced panic seq=0x{:016x}",
                    seq
                );
            }
            let wait_snapshot = WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire);
            emit_storage_log("submit_finalize_enter", |log| {
                log.guard_id(guard.debug_id());
                log.seq(seq);
                log.wait_seq(wait_snapshot);
            });
            guard.finalize_after_submit(seq);
            let wait_after = WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire);
            emit_storage_log("submit_finalize_exit", |log| {
                log.guard_id(guard.debug_id());
                log.seq(seq);
                log.wait_seq(wait_after);
            });
            log_fs_line(b"[FSDBG] submit_with_guard after_finalize checkpoint");
            debug_wait_resume_state("submit_with_guard after_finalize");
            log_submit_guard_snapshot("post_finalize", guard);
            let current_seq = WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire);
            if current_seq != seq {
                let fallback_msg = format!(
                    "[FSDBG] submit_with_guard finalize seq mismatch current=0x{:016x} expected=0x{:016x}; forcing fallback",
                    current_seq, seq
                );
                log_fs_direct_line(fallback_msg.as_bytes());
                emit_storage_log("submit_finalize_fallback", |log| {
                    log.guard_id(guard.debug_id());
                    log.seq(seq);
                    log.wait_seq(current_seq);
                });
                guard.ensure_fallback(seq);
            }
            log_fs_line(b"[FSDBG] submit_with_guard after finalize");
            log_fs_direct_line(b"[FSDBG] submit_with_guard after finalize (direct)");
            hint_storage_pid_after_submit(req.opcode, seq);
            Ok(seq)
        }
        Err(err) => {
            log_submit_guard_snapshot("submit_err", guard);
            Err(err)
        }
    }
}

fn hint_storage_pid_after_submit(opcode: StorageOpcode, seq: u64) {
    let pid_live = storage_pid_live();
    let pid = if pid_live != 0 {
        pid_live
    } else {
        storage_pid_cached()
    };
    if pid == 0 {
        log_fs_line(b"[FSDBG] storage submit ready_hint skipped (storage pid missing)");
        return;
    }
    hint_storage_pid(pid);
    let msg = format!(
        "[FSDBG] storage submit ready_hint opcode={:?} pid=0x{:x} seq=0x{:016x}",
        opcode, pid, seq
    );
    log_fs_line(msg.as_bytes());
    if STORAGE_TRACE_ENABLED {
        serial_println!(
            "[FS] storage submit ready_hint opcode={:?} pid=0x{:x} seq=0x{:016x}",
            opcode,
            pid,
            seq
        );
    }
}

fn submit_internal(req: &StorageSubmit<'_>) -> Result<u64> {
    if req.iov.len() > STORAGE_QUEUE_MAX_IOV {
        return Err(Error::InvalidArgument);
    }
    if let Some(caps) = req.caps {
        if caps.len() != req.iov.len() {
            return Err(Error::InvalidArgument);
        }
    }

    log_fs_line(b"[FS] submit_internal pre_resume_dispatch");
    let wait_active_snapshot = WAIT_RESUME_ACTIVE.load(AtomicOrdering::Acquire);
    let wait_seq_snapshot = WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire);
    if wait_active_snapshot && wait_seq_snapshot == 0 {
        log_fs_direct_line(
            b"[FSDBG] submit_internal resume_dispatch skipped (wait_active && wait_seq=0)",
        );
    } else {
        resume_dispatch();
    }
    log_fs_line(b"[FS] submit_internal post_resume_dispatch");
    log_fs_line(b"storage submit call");
    log_fs_direct_line(b"[FSDBG] submit_internal entry");

    let header = StorageIpcRequestHeader {
        opcode: req.opcode as u32,
        namespace_id: req.namespace.raw(),
        lba: req.lba,
        block_count: req.block_count,
        iov_count: req.iov.len() as u16,
        reserved: if req.caps.is_some() {
            STORAGE_IPC_FLAG_HAS_CAPS
        } else {
            0
        },
        user_token: req.user_token,
    };

    let header_len = core::mem::size_of::<StorageIpcRequestHeader>();
    let caps_len = req.caps.map(core::mem::size_of_val).unwrap_or(0);
    let total_len = header_len + core::mem::size_of_val(req.iov) + caps_len;

    let mut buf = [0u8; MAX_WIRE_LEN];
    let header_bytes = unsafe {
        core::slice::from_raw_parts(
            &header as *const StorageIpcRequestHeader as *const u8,
            header_len,
        )
    };
    buf[..header_len].copy_from_slice(header_bytes);

    let mut offset = header_len;
    for (idx, iov) in req.iov.iter().enumerate() {
        let mut entry = *iov;
        if req.caps.and_then(|caps| caps.get(idx)).is_some() {
            entry.flags |= STORAGE_IOV_FLAG_HAS_CAP;
        }
        let bytes = unsafe {
            core::slice::from_raw_parts(
                &entry as *const StorageIov as *const u8,
                core::mem::size_of_val(&entry),
            )
        };
        buf[offset..offset + bytes.len()].copy_from_slice(bytes);
        offset += bytes.len();
    }

    if let Some(caps) = req.caps {
        for cap in caps.iter() {
            let bytes = unsafe {
                core::slice::from_raw_parts(
                    cap as *const Capability as *const u8,
                    core::mem::size_of_val(cap),
                )
            };
            buf[offset..offset + bytes.len()].copy_from_slice(bytes);
            offset += bytes.len();
        }
    }

    log_fs_direct_line(
        format!("[FSDBG] submit_internal issuing syscall len={}", total_len).as_bytes(),
    );
    let inflight_before = SUBMIT_INFLIGHT_COUNT.fetch_add(1, AtomicOrdering::AcqRel) + 1;
    log_submit_inflight(
        req.opcode,
        "enter",
        inflight_before,
        &format!(
            "wait_seq=0x{:016x} wait_active={} submit_ret_snapshot={}",
            WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire),
            WAIT_RESUME_ACTIVE.load(AtomicOrdering::Acquire) as u8,
            STORAGE_IPC_SUBMIT_RETURN_COUNT.load(AtomicOrdering::Relaxed)
        ),
    );
    let submit_result = submit_wire_or_syscall(buf.as_ptr(), total_len);
    let inflight_after = SUBMIT_INFLIGHT_COUNT
        .fetch_sub(1, AtomicOrdering::AcqRel)
        .saturating_sub(1);
    log_submit_inflight(
        req.opcode,
        "exit",
        inflight_after,
        &format!(
            "wait_seq=0x{:016x} wait_active={} raw={:?}",
            WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire),
            WAIT_RESUME_ACTIVE.load(AtomicOrdering::Acquire) as u8,
            submit_result.as_ref().map_err(|e| *e)
        ),
    );
    log_fs_direct_line(b"[SUBMITDBG] submit_internal post syscall return");
    log_fs_line(b"[FS] submit_internal after syscall");
    log_fs_direct_line(b"[FSDBG] submit_internal post_syscall const");
    maybe_force_pop_completion_seq1("submit_internal post_syscall");
    log_fs_line(b"[FS] submit_internal after force_pop");
    log_fs_direct_line(
        format!(
            "[FSDBG] submit_internal syscall returned {:?}",
            submit_result.as_ref().map_err(|e| *e)
        )
        .as_bytes(),
    );
    {
        let msg = format!(
            "[FSDBG] submit_internal post_submit_result raw={:?}",
            submit_result.as_ref().map_err(|e| *e)
        );
        log_fs_direct_line(msg.as_bytes());
    }
    let submit_count = STORAGE_IPC_SUBMIT_RETURN_COUNT.load(AtomicOrdering::Relaxed);
    {
        let msg = format!(
            "[FSDBG] submit_internal post_syscall count_snapshot={}",
            submit_count
        );
        log_fs_direct_line(msg.as_bytes());
    }
    match submit_result.as_ref() {
        Ok(seq) => {
            let msg = format!(
                "[FSDBG] storage submit_internal syscall ret seq=0x{:016x}",
                seq
            );
            log_fs_direct_line(msg.as_bytes());
            log_fs_direct_line(
                format!(
                    "[SUBMITDBG] submit_internal return seq=0x{:016x} handing to caller",
                    seq
                )
                .as_bytes(),
            );
        }
        Err(err) => {
            let msg = format!("[FSDBG] storage submit_internal syscall err={:?}", err);
            log_fs_direct_line(msg.as_bytes());
        }
    }
    log_fs_line(b"[FSDBG] submit_internal after syscall");
    let sample_idx = SUBMIT_SAMPLE_IDX.fetch_add(1, AtomicOrdering::Relaxed);
    if sample_idx < 16 {
        let sample_msg = match submit_result.as_ref() {
            Ok(seq) => format!(
                "[FSDBG] submit_internal sample idx={} opcode=0x{:x} seq=0x{:x}",
                sample_idx, req.opcode as u32, seq
            ),
            Err(err) => format!(
                "[FSDBG] submit_internal sample idx={} opcode=0x{:x} err={:?}",
                sample_idx, req.opcode as u32, err
            ),
        };
        log_fs_direct_line(sample_msg.as_bytes());
    }
    {
        let msg = format!(
            "[FSDBG] submit_internal result {:?}",
            submit_result.as_ref().map_err(|e| *e)
        );
        log_fs_line(msg.as_bytes());
    }
    match submit_result {
        Ok(seq) => {
            let msg = format!(
                "[FSDBG] submit_internal ok seq=0x{:x} opcode=0x{:x}",
                seq, req.opcode as u32
            );
            log_fs_line(msg.as_bytes());
            if SUBMIT_TRACE_COUNT.fetch_add(1, AtomicOrdering::Relaxed) < SUBMIT_TRACE_LIMIT {
                log_fs_line(b"storage submit returned ok");
            }
            let mut msg = [0u8; 64];
            let mut idx = 0;
            push_bytes(&mut msg, &mut idx, b"storage submit seq=0x");
            push_hex(&mut msg, &mut idx, seq);
            log_fs_line(&msg[..idx]);
            let mut direct = [0u8; 80];
            let mut didx = 0;
            push_bytes(&mut direct, &mut didx, b"[FS] storage submit ok seq=0x");
            push_hex(&mut direct, &mut didx, seq);
            log_fs_direct_line(&direct[..didx]);
            if STORAGE_TRACE_ENABLED {
                serial_println!(
                    "[FSDBG] submit_internal serial_return opcode=0x{:x} seq=0x{:016x}",
                    req.opcode as u32,
                    seq
                );
            }
            Ok(seq)
        }
        Err(err) => {
            let msg = format!(
                "[FSDBG] submit_internal err opcode=0x{:x} err={:?}",
                req.opcode as u32, err
            );
            log_fs_line(msg.as_bytes());
            for idx in 0..4u16 {
                let mut kernel_slot = abi::storage::StorageQueueDebugSlot::default();
                match crate::storage_queue_debug_slot(idx, &mut kernel_slot) {
                    Ok(()) => {
                        let snapshot = format!(
                            "[FSDBG] kernel queue slot idx={} head={} tail={} seq={} slot_status=0x{:x} slot_seq={} token=0x{:016x}",
                            idx,
                            kernel_slot.head,
                            kernel_slot.tail,
                            kernel_slot.seq,
                            kernel_slot.slot_status,
                            kernel_slot.slot_seq,
                            kernel_slot.slot_user_token
                        );
                        log_fs_line(snapshot.as_bytes());
                    }
                    Err(kerr) => {
                        let snapshot =
                            format!("[FSDBG] kernel queue slot idx={} debug err={:?}", idx, kerr);
                        log_fs_line(snapshot.as_bytes());
                    }
                }
            }
            let mut msg = [0u8; 112];
            let mut idx = 0;
            push_bytes(&mut msg, &mut idx, b"storage submit err=");
            push_error(&mut msg, &mut idx, &err);
            log_fs_line(&msg[..idx]);
            let mut direct = [0u8; 96];
            let mut didx = 0;
            push_bytes(&mut direct, &mut didx, b"[FS] storage submit err=");
            push_error(&mut direct, &mut didx, &err);
            log_fs_direct_line(&direct[..didx]);
            if STORAGE_TRACE_ENABLED {
                serial_println!(
                    "[FSDBG] submit_internal serial_err opcode=0x{:x} err={:?}",
                    req.opcode as u32,
                    err
                );
            }
            Err(err)
        }
    }
}

pub fn identify(namespace: NamespaceId, user_token: u64) -> Result<StorageCompletion> {
    log_identify_start(namespace, user_token);
    let request = StorageSubmit {
        namespace,
        opcode: StorageOpcode::Identify,
        lba: 0,
        block_count: 0,
        user_token,
        iov: &[],
        caps: None,
    };
    let result = submit(&request);
    log_identify_result(namespace, user_token, &result);
    match result {
        Ok(seq) => {
            log_fs_line(b"storage identify submit ok");
            let mut buf = [0u8; 80];
            let mut idx = 0;
            push_bytes(&mut buf, &mut idx, b"storage identify wait seq=0x");
            push_hex(&mut buf, &mut idx, seq);
            log_fs_line(&buf[..idx]);
            match wait_for_completion(seq) {
                Ok(entry) => {
                    let mut buf = [0u8; 144];
                    let mut idx = 0;
                    push_bytes(&mut buf, &mut idx, b"storage identify completion seq=0x");
                    push_hex(&mut buf, &mut idx, entry.seq_no);
                    push_bytes(&mut buf, &mut idx, b" status=0x");
                    push_hex(&mut buf, &mut idx, entry.status as u64);
                    log_fs_line(&buf[..idx]);
                    Ok(entry)
                }
                Err(err) => {
                    let mut buf = [0u8; 128];
                    let mut idx = 0;
                    push_bytes(&mut buf, &mut idx, b"storage identify wait err=");
                    push_error(&mut buf, &mut idx, &err);
                    log_fs_line(&buf[..idx]);
                    Err(err)
                }
            }
        }
        Err(err) => {
            let mut buf = [0u8; 112];
            let mut idx = 0;
            push_bytes(&mut buf, &mut idx, b"storage identify submit err=");
            push_error(&mut buf, &mut idx, &err);
            log_fs_line(&buf[..idx]);
            Err(err)
        }
    }
}

pub fn identify_start(namespace: NamespaceId, user_token: u64) -> Result<NonZeroU64> {
    let mode_msg = format!(
        "[IDENTDBG] identify_start simple_mode_flag={}",
        STORAGE_COMPLETION_SIMPLE_MODE as u8
    );
    log_fs_line(mode_msg.as_bytes());
    if STORAGE_COMPLETION_SIMPLE_MODE {
        log_fs_line(b"[IDENTDBG] identify_start simple_mode fast path");
        return identify_start_quiet(namespace, user_token);
    }
    if !IDENTIFY_START_DIRECT_TRACE {
        log_fs_line(b"[IDENTDBG] identify_start path=quiet");
        return identify_start_quiet(namespace, user_token);
    }
    log_fs_line(b"[IDENTDBG] identify_start path=guard");
    log_identify_start(namespace, user_token);
    let attempt = IDENTIFY_START_CALL_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
    if should_trace_attempt_u64(attempt) {
        let msg = format!(
            "[IDENTDBG] identify_start call attempt={} ns=0x{:08x} token=0x{:016x}",
            attempt + 1,
            namespace.raw(),
            user_token
        );
        log_identify_trace(&msg);
    }
    reset_wait_resume_state("identify_start");
    let resume_entry = current_resume_entry();
    let resume_stack = current_resume_stack();
    {
        if resume_entry == 0 || resume_stack == 0 {
            if !IDENTIFY_RESUME_WARNED.swap(true, AtomicOrdering::AcqRel) {
                log_fs_direct_line(
                    b"[RESUME][WARN] identify_start resume entry missing; register resume_point before storage bootstrap",
                );
            }
        } else if should_trace_attempt_u64(attempt) {
            let msg = format!(
                "[RESUME][DOS] identify_start resume entry=0x{:016x} stack=0x{:016x}",
                resume_entry as u64, resume_stack as u64
            );
            log_fs_direct_line(msg.as_bytes());
        }
    }
    log_identify_direct(
        attempt,
        namespace,
        user_token,
        "pre_submit",
        &format!(
            "resume_entry=0x{:016x} resume_stack=0x{:016x} wait_seq=0x{:016x}",
            resume_entry as u64,
            resume_stack as u64,
            WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire)
        ),
    );
    log_identify_trace(&format!(
        "[IDENTDBG] identify_start enter ns=0x{:08x} token=0x{:016x}",
        namespace.raw(),
        user_token
    ));
    log_fs_direct_line(
        format!(
            "[IDENTDBG][client] identify_start pre_submit attempt={} ns=0x{:08x} token=0x{:016x}",
            attempt + 1,
            namespace.raw(),
            user_token
        )
        .as_bytes(),
    );
    let trace_allowed =
        IDENTIFY_START_TRACE_COUNT.load(AtomicOrdering::Relaxed) < IDENTIFY_START_TRACE_LIMIT;
    if trace_allowed {
        log_identify_trace_bytes(b"[FSDBG] identify_start before submit");
    }
    let result = submit_identify_request(namespace, user_token);
    if IDENTIFY_START_DIRECT_TRACE {
        log_fs_direct_line(
            format!(
                "[IDENTDBG][client] identify_start post_submit attempt={} result={:?}",
                attempt + 1,
                result.as_ref().map_err(|e| *e)
            )
            .as_bytes(),
        );
        let wait_seq_after = WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire);
        let submit_snapshot = STORAGE_IPC_SUBMIT_RETURN_COUNT.load(AtomicOrdering::Relaxed);
        let result_label = match &result {
            Ok(seq) => format!("ok seq=0x{:016x}", seq),
            Err(err) => format!("err={:?}", err),
        };
        log_identify_direct(
            attempt,
            namespace,
            user_token,
            "post_submit",
            &format!(
                "{} wait_seq=0x{:016x} submit_ret_snapshot={}",
                result_label, wait_seq_after, submit_snapshot
            ),
        );
        log_identify_trace_bytes(b"[FS] identify_start after submit call");
        {
            let msg = match &result {
                Ok(seq) => format!(
                    "[IDENTDBG] identify_start submit result attempt={} seq=0x{:016x}",
                    attempt + 1,
                    seq
                ),
                Err(err) => format!(
                    "[IDENTDBG] identify_start submit result attempt={} err={:?}",
                    attempt + 1,
                    err
                ),
            };
            log_identify_trace(&msg);
            if should_trace_attempt_u64(attempt) {
                match &result {
                    Ok(seq) => {
                        log_identify_trace(&format!(
                            "[FS] identify_start submit ok seq=0x{:016x}",
                            seq
                        ));
                    }
                    Err(err) => {
                        log_identify_trace(&format!("[FS] identify_start submit err={:?}", err));
                    }
                }
            }
        }
        if attempt < 128 || attempt.is_power_of_two() {
            let failures = log_failure_count();
            log_identify_trace_bytes(b"[FSDBG] identify_trace start sentinel");
            match &result {
                Ok(seq) => {
                    log_identify_trace(&format!(
                        "[FSDBG] identify_trace start attempt={} seq=0x{:016x} log_failures={}",
                        attempt + 1,
                        seq,
                        failures
                    ));
                }
                Err(err) => {
                    log_identify_trace(&format!(
                        "[FSDBG] identify_trace start attempt={} err={:?} log_failures={}",
                        attempt + 1,
                        err,
                        failures
                    ));
                }
            }
        }
    }
    if IDENTIFY_START_DIRECT_TRACE && should_trace_attempt_u64(attempt) {
        match &result {
            Ok(seq) => {
                log_identify_trace(&format!(
                    "[IDENTDBG] identify_start return attempt={} seq=0x{:016x}",
                    attempt + 1,
                    seq
                ));
                log_fs_direct_line(
                    format!(
                        "[IDENTDBG][client] identify_start return attempt={} seq=0x{:016x}",
                        attempt + 1,
                        seq
                    )
                    .as_bytes(),
                );
            }
            Err(err) => {
                log_identify_trace(&format!(
                    "[IDENTDBG] identify_start return attempt={} err={:?}",
                    attempt + 1,
                    err
                ));
                log_fs_direct_line(
                    format!(
                        "[IDENTDBG][client] identify_start return attempt={} err={:?}",
                        attempt + 1,
                        err
                    )
                    .as_bytes(),
                );
            }
        }
    }
    log_identify_result(namespace, user_token, &result);
    match result {
        Ok(seq) => {
            log_identify_direct(
                attempt,
                namespace,
                user_token,
                "return_ok",
                &format!("seq=0x{:016x}", seq),
            );
            if trace_allowed {
                log_identify_trace(&format!(
                    "[FSDBG] identify_start submit ok seq=0x{:016x} submit_ret snapshot={}",
                    seq,
                    STORAGE_IPC_SUBMIT_RETURN_COUNT.load(AtomicOrdering::Relaxed)
                ));
                log_identify_trace(&format!("[IDENT] identify_start result=Ok(0x{:016x})", seq));
            }
            let mut count = IDENTIFY_START_TRACE_COUNT.load(AtomicOrdering::Relaxed);
            while count < IDENTIFY_START_TRACE_LIMIT {
                match IDENTIFY_START_TRACE_COUNT.compare_exchange(
                    count,
                    count + 1,
                    AtomicOrdering::AcqRel,
                    AtomicOrdering::Relaxed,
                ) {
                    Ok(_) => {
                        log_identify_trace(&format!(
                            "[FS] identify_start trace seq=0x{:016x}",
                            seq
                        ));
                        break;
                    }
                    Err(actual) => count = actual,
                }
            }
            NonZeroU64::new(seq).ok_or(Error::IOError)
        }
        Err(err) => {
            log_identify_direct(
                attempt,
                namespace,
                user_token,
                "return_err",
                &format!("{:?}", err),
            );
            log_identify_trace(&format!(
                "[FSDBG] identify_start submit err={:?} submit_ret snapshot={}",
                err,
                STORAGE_IPC_SUBMIT_RETURN_COUNT.load(AtomicOrdering::Relaxed)
            ));
            log_identify_trace(&format!("[IDENT] identify_start result=Err({:?})", err));
            log_identify_trace(&format!(
                "[IDENTDBG] identify_start exit err attempt={} err={:?}",
                attempt + 1,
                err
            ));
            let mut count = IDENTIFY_START_TRACE_COUNT.load(AtomicOrdering::Relaxed);
            while count < IDENTIFY_START_TRACE_LIMIT {
                match IDENTIFY_START_TRACE_COUNT.compare_exchange(
                    count,
                    count + 1,
                    AtomicOrdering::AcqRel,
                    AtomicOrdering::Relaxed,
                ) {
                    Ok(_) => {
                        log_identify_trace(&format!("[FS] identify_start trace err={:?}", err));
                        break;
                    }
                    Err(actual) => count = actual,
                }
            }
            Err(err)
        }
    }
}

fn submit_identify_request(namespace: NamespaceId, user_token: u64) -> Result<u64> {
    log_fs_line(b"[IDENTDBG] submit_identify_request enter");
    if !IDENTIFY_START_DIRECT_TRACE {
        let res = submit_identify_quiet(namespace, user_token);
        match res {
            Ok(seq) => {
                let msg = format!(
                    "[IDENTDBG] submit_identify_request quiet ok seq=0x{:016x}",
                    seq
                );
                log_fs_line(msg.as_bytes());
            }
            Err(err) => {
                let msg = format!("[IDENTDBG] submit_identify_request quiet err err={:?}", err);
                log_fs_line(msg.as_bytes());
            }
        }
        return res;
    }
    let request = StorageSubmit {
        namespace,
        opcode: StorageOpcode::Identify,
        lba: 0,
        block_count: 0,
        user_token,
        iov: &[],
        caps: None,
    };
    let mut guard = StorageWaitGuard::new();
    let res = submit_with_guard(&request, &mut guard);
    if let Ok(_seq) = res {
        log_fs_line(b"[IDENTDBG] submit_identify_request guard ok");
    } else {
        log_fs_line(b"[IDENTDBG] submit_identify_request guard err");
    }
    res
}

pub fn identify_start_fast(namespace: NamespaceId, user_token: u64) -> Result<NonZeroU64> {
    log_identify_start(namespace, user_token);
    let attempt = IDENTIFY_START_CALL_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
    if should_trace_attempt_u64(attempt) {
        let msg = format!(
            "[IDENTDBG] identify_start_fast call attempt={} ns=0x{:08x} token=0x{:016x}",
            attempt + 1,
            namespace.raw(),
            user_token
        );
        log_fs_direct_line(msg.as_bytes());
    }
    log_fs_direct_line(
        format!(
            "[IDENTDBG] identify_start_fast enter ns=0x{:08x} token=0x{:016x}",
            namespace.raw(),
            user_token
        )
        .as_bytes(),
    );
    let trace_allowed =
        IDENTIFY_START_TRACE_COUNT.load(AtomicOrdering::Relaxed) < IDENTIFY_START_TRACE_LIMIT;
    if trace_allowed {
        log_fs_direct_line(b"[FSDBG] identify_start_fast before submit");
    }

    let header = StorageIpcRequestHeader {
        opcode: StorageOpcode::Identify as u32,
        namespace_id: namespace.raw(),
        lba: 0,
        block_count: 0,
        iov_count: 0,
        reserved: 0,
        user_token,
    };
    let header_len = core::mem::size_of::<StorageIpcRequestHeader>();
    let mut buf = [0u8; core::mem::size_of::<StorageIpcRequestHeader>()];
    let header_bytes = unsafe {
        core::slice::from_raw_parts(
            &header as *const StorageIpcRequestHeader as *const u8,
            header_len,
        )
    };
    buf[..header_len].copy_from_slice(header_bytes);

    let result = crate::storage_ipc_submit_quiet(buf.as_ptr(), header_len);
    log_fs_line(b"[FS] identify_start_fast after submit call");
    {
        let msg = match &result {
            Ok(seq) => format!(
                "[IDENTDBG] identify_start_fast submit result attempt={} seq=0x{:016x}",
                attempt + 1,
                seq
            ),
            Err(err) => format!(
                "[IDENTDBG] identify_start_fast submit result attempt={} err={:?}",
                attempt + 1,
                err
            ),
        };
        log_fs_direct_line(msg.as_bytes());
    }
    if attempt < 128 || attempt.is_power_of_two() {
        let failures = log_failure_count();
        log_fs_direct_line(b"[FSDBG] identify_trace_fast start sentinel");
        match &result {
            Ok(seq) => {
                let msg = format!(
                    "[FSDBG] identify_trace_fast start attempt={} seq=0x{:016x} log_failures={}",
                    attempt + 1,
                    seq,
                    failures
                );
                log_fs_direct_line(msg.as_bytes());
            }
            Err(err) => {
                let msg = format!(
                    "[FSDBG] identify_trace_fast start attempt={} err={:?} log_failures={}",
                    attempt + 1,
                    err,
                    failures
                );
                log_fs_direct_line(msg.as_bytes());
            }
        }
    }
    if should_trace_attempt_u64(attempt) {
        match &result {
            Ok(seq) => {
                let msg = format!(
                    "[IDENTDBG] identify_start_fast return attempt={} seq=0x{:016x}",
                    attempt + 1,
                    seq
                );
                log_fs_direct_line(msg.as_bytes());
            }
            Err(err) => {
                let msg = format!(
                    "[IDENTDBG] identify_start_fast return attempt={} err={:?}",
                    attempt + 1,
                    err
                );
                log_fs_direct_line(msg.as_bytes());
            }
        }
    }
    log_identify_result(namespace, user_token, &result);
    match result {
        Ok(seq) => {
            if trace_allowed {
                let msg = format!(
                    "[FSDBG] identify_start_fast submit ok seq=0x{:016x} submit_ret snapshot={}",
                    seq,
                    STORAGE_IPC_SUBMIT_RETURN_COUNT.load(AtomicOrdering::Relaxed)
                );
                log_fs_direct_line(msg.as_bytes());
                log_fs_direct_line(
                    format!("[IDENT] identify_start_fast result=Ok(0x{:016x})", seq).as_bytes(),
                );
            }
            let mut count = IDENTIFY_START_TRACE_COUNT.load(AtomicOrdering::Relaxed);
            while count < IDENTIFY_START_TRACE_LIMIT {
                match IDENTIFY_START_TRACE_COUNT.compare_exchange(
                    count,
                    count + 1,
                    AtomicOrdering::AcqRel,
                    AtomicOrdering::Relaxed,
                ) {
                    Ok(_) => {
                        let trace = format!("[FS] identify_start_fast trace seq=0x{:016x}", seq);
                        log_fs_direct_line(trace.as_bytes());
                        break;
                    }
                    Err(actual) => count = actual,
                }
            }
            NonZeroU64::new(seq).ok_or(Error::IOError)
        }
        Err(err) => {
            let msg = format!(
                "[FSDBG] identify_start_fast submit err={:?} submit_ret snapshot={}",
                err,
                STORAGE_IPC_SUBMIT_RETURN_COUNT.load(AtomicOrdering::Relaxed)
            );
            log_fs_direct_line(msg.as_bytes());
            log_fs_direct_line(
                format!("[IDENT] identify_start_fast result=Err({:?})", err).as_bytes(),
            );
            log_fs_direct_line(
                format!(
                    "[IDENTDBG] identify_start_fast exit err attempt={} err={:?}",
                    attempt + 1,
                    err
                )
                .as_bytes(),
            );
            let mut count = IDENTIFY_START_TRACE_COUNT.load(AtomicOrdering::Relaxed);
            while count < IDENTIFY_START_TRACE_LIMIT {
                match IDENTIFY_START_TRACE_COUNT.compare_exchange(
                    count,
                    count + 1,
                    AtomicOrdering::AcqRel,
                    AtomicOrdering::Relaxed,
                ) {
                    Ok(_) => {
                        let trace = format!("[FS] identify_start_fast trace err={:?}", err);
                        log_fs_direct_line(trace.as_bytes());
                        break;
                    }
                    Err(actual) => count = actual,
                }
            }
            Err(err)
        }
    }
}

pub fn identify_start_quiet(namespace: NamespaceId, user_token: u64) -> Result<NonZeroU64> {
    if STORAGE_TRACE_ENABLED {
        log_serial_unchecked(&[b"[IDENTDBG] identify_start_quiet enter v2"]);
        let pre_msg = format!(
            "[IDENTDBG] identify_start_quiet pre_submit token=0x{:016x}",
            user_token
        );
        log_serial_unchecked(&[pre_msg.as_bytes()]);
    }
    IDENTIFY_START_CALL_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
    let prev_seq = WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire);
    let prev_rsp = WAIT_RESUME_RSP.load(AtomicOrdering::Acquire);
    let prev_rip = WAIT_RESUME_RIP.load(AtomicOrdering::Acquire);
    WAIT_RESUME_SEQ.store(0, AtomicOrdering::Release);
    WAIT_RESUME_RSP.store(0, AtomicOrdering::Release);
    WAIT_RESUME_RIP.store(0, AtomicOrdering::Release);
    WAIT_RESUME_ACTIVE.store(false, AtomicOrdering::Release);
    WAIT_GUARD_ACTIVE_DEBUG_ID.store(0, AtomicOrdering::Release);
    emit_wait_active_log_with("identify_reset_wait", false, Some(prev_seq), |log| {
        log.hex("prev_rsp", prev_rsp as u64);
        log.hex("prev_rip", prev_rip as u64);
    });
    if !STORAGE_COMPLETION_SIMPLE_MODE {
        wait_resume_slot_clear();
    }
    let result = submit_identify_quiet(namespace, user_token);
    if STORAGE_TRACE_ENABLED {
        match &result {
            Ok(seq) => {
                let msg = format!(
                    "[IDENTDBG] identify_start_quiet post_submit seq=0x{:016x}",
                    seq
                );
                log_serial_unchecked(&[msg.as_bytes()]);
            }
            Err(err) => {
                let msg = format!("[IDENTDBG] identify_start_quiet post_submit err={:?}", err);
                log_serial_unchecked(&[msg.as_bytes()]);
            }
        }
        log_serial_unchecked(&[b"[IDENTDBG] identify_start_quiet post_submit"]);
    }
    if STORAGE_TRACE_ENABLED {
        match &result {
            Ok(seq) => {
                let msg = format!("[IDENTDBG] identify_start_quiet ret seq=0x{:016x}", seq);
                log_serial_unchecked(&[msg.as_bytes()]);
            }
            Err(err) => {
                let msg = format!("[IDENTDBG] identify_start_quiet err={:?}", err);
                log_serial_unchecked(&[msg.as_bytes()]);
            }
        }
    }
    result.and_then(|seq| NonZeroU64::new(seq).ok_or(Error::IOError))
}

fn submit_identify_quiet(namespace: NamespaceId, user_token: u64) -> Result<u64> {
    let header = StorageIpcRequestHeader {
        opcode: StorageOpcode::Identify as u32,
        namespace_id: namespace.raw(),
        lba: 0,
        block_count: 0,
        iov_count: 0,
        reserved: 0,
        user_token,
    };
    let header_len = core::mem::size_of::<StorageIpcRequestHeader>();
    let mut buf = [0u8; core::mem::size_of::<StorageIpcRequestHeader>()];
    let header_bytes = unsafe {
        core::slice::from_raw_parts(
            &header as *const StorageIpcRequestHeader as *const u8,
            header_len,
        )
    };
    buf[..header_len].copy_from_slice(header_bytes);

    let result = crate::storage_ipc_submit_quiet(buf.as_ptr(), header_len);
    if STORAGE_TRACE_ENABLED {
        match &result {
            Ok(seq) => {
                serial_println!("[FSDBG] identify_start_quiet result_ok seq=0x{:016x}", seq);
            }
            Err(err) => {
                serial_println!("[FSDBG] identify_start_quiet result_err={:?}", err);
            }
        }
        let msg = format!(
            "[IDENTDBG] submit_identify_quiet ret={:?}\n",
            result.as_ref().map_err(|e| *e)
        );
        let _ = log_direct(msg.as_bytes());
    }
    result
}

#[inline]
fn identify_try_finish_log(label: &str, call_idx: u64, seq: u64, detail: &str) {
    let submit_count = STORAGE_IPC_SUBMIT_RETURN_COUNT.load(AtomicOrdering::Relaxed);
    let wait_seq = WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire);
    let cache_len = {
        let cache = COMPLETION_CACHE.lock();
        cache.len()
    };
    let poll_direct = WAIT_COMPLETION_DIRECT_COUNT.load(AtomicOrdering::Relaxed);
    emit_storage_log("identify_try_finish", |log| {
        log.note("label", label);
        log.dec("call", call_idx);
        log.seq(seq);
        log.wait_seq(wait_seq);
        log.dec("submit_ret", submit_count);
        log.dec("wait_direct", poll_direct);
        log.dec("cache_len", cache_len as u64);
        if !detail.is_empty() {
            log.note("detail", detail);
        }
    });
    let sample = IDENTIFY_TRY_FINISH_FSDBG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
    if sample < IDENTIFY_TRY_FINISH_FSDBG_LIMIT {
        let msg = format!(
            "[FSDBG] identify_try_finish {} call={} seq=0x{:016x} wait_seq=0x{:016x} submit_ret={} wait_direct={} cache_len={} {}",
            label, call_idx, seq, wait_seq, submit_count, poll_direct, cache_len, detail
        );
        log_fs_direct_line(msg.as_bytes());
    } else if sample == IDENTIFY_TRY_FINISH_FSDBG_LIMIT {
        log_fs_direct_line(b"[FSDBG] identify_try_finish logs capped");
    }
}

#[inline]
fn identify_try_finish_log_summary(call_idx: u64) {
    let cache_hits = IDENTIFY_TRY_FINISH_CACHE_HIT_COUNT.load(AtomicOrdering::Relaxed);
    let poll_hits = IDENTIFY_TRY_FINISH_POLL_MATCH_COUNT.load(AtomicOrdering::Relaxed);
    let poll_miss = IDENTIFY_TRY_FINISH_POLL_MISS_COUNT.load(AtomicOrdering::Relaxed);
    let notfound = IDENTIFY_TRY_FINISH_NOTFOUND_COUNT.load(AtomicOrdering::Relaxed);
    let errors = IDENTIFY_TRY_FINISH_ERROR_COUNT.load(AtomicOrdering::Relaxed);
    emit_storage_log("identify_try_finish_summary", |log| {
        log.dec("call", call_idx);
        log.dec("cache_hit", cache_hits);
        log.dec("poll_match", poll_hits);
        log.dec("poll_miss", poll_miss);
        log.dec("notfound", notfound);
        log.dec("error", errors);
    });
    let sample = IDENTIFY_TRY_FINISH_FSDBG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
    if sample < IDENTIFY_TRY_FINISH_FSDBG_LIMIT {
        let msg = format!(
            "[FSDBG] identify_try_finish summary call={} cache_hit={} poll_match={} poll_miss={} notfound={} error={}",
            call_idx, cache_hits, poll_hits, poll_miss, notfound, errors
        );
        log_fs_direct_line(msg.as_bytes());
    }
}

pub fn identify_try_finish(seq: u64) -> Result<Option<StorageCompletion>> {
    if seq == 0 {
        return Ok(None);
    }
    let call_idx = IDENTIFY_TRY_FINISH_CALL_COUNT.fetch_add(1, AtomicOrdering::Relaxed) + 1;
    identify_try_finish_log("enter", call_idx, seq, "");
    let result = if let Some(entry) = pop_cached(seq, "identify_try_finish") {
        IDENTIFY_TRY_FINISH_CACHE_HIT_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
        identify_try_finish_log("cache", call_idx, seq, "source=cache");
        log_wait_success(entry);
        Ok(Some(entry))
    } else {
        let polled = poll_completion_for_seq(seq);
        match polled {
            Ok(Some(entry)) => {
                IDENTIFY_TRY_FINISH_POLL_MATCH_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
                identify_try_finish_log("poll_match", call_idx, seq, "source=seq_targeted_poll");
                log_wait_success(entry);
                Ok(Some(entry))
            }
            Ok(None) => {
                IDENTIFY_TRY_FINISH_NOTFOUND_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
                identify_try_finish_log(
                    "poll_notfound",
                    call_idx,
                    seq,
                    "seq-targeted poll empty or non-target cached",
                );
                Ok(None)
            }
            Err(err) => {
                IDENTIFY_TRY_FINISH_ERROR_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
                let detail = format!("err={:?}", err);
                identify_try_finish_log("poll_err", call_idx, seq, &detail);
                log_wait_error(seq, &err);
                Err(err)
            }
        }
    };
    let summary_log = call_idx <= 8 || (call_idx.is_power_of_two() && call_idx <= 128);
    if summary_log {
        identify_try_finish_log_summary(call_idx);
    }
    match &result {
        Ok(Some(entry)) => {
            identify_try_finish_log(
                "return_some",
                call_idx,
                seq,
                &format!(
                    "entry_seq=0x{:016x} status=0x{:04x}",
                    entry.seq_no, entry.status
                ),
            );
        }
        Ok(None) => {
            identify_try_finish_log("return_none", call_idx, seq, "no completion returned");
        }
        Err(err) => {
            identify_try_finish_log("return_err", call_idx, seq, &format!("err={:?}", err));
        }
    }
    if call_idx <= 256 || call_idx.is_power_of_two() {
        let failures = log_failure_count();
        log_fs_direct_line(b"[FSDBG] identify_trace try_finish sentinel");
        match &result {
            Ok(Some(entry)) => {
                let msg = format!(
                    "[FSDBG] identify_trace try_finish call={} seq=0x{:016x} -> some entry_seq=0x{:016x} status=0x{:04x} log_failures={}",
                    call_idx, seq, entry.seq_no, entry.status, failures
                );
                log_fs_direct_line(msg.as_bytes());
            }
            Ok(None) => {
                let msg = format!(
                    "[FSDBG] identify_trace try_finish call={} seq=0x{:016x} -> none log_failures={}",
                    call_idx, seq, failures
                );
                log_fs_direct_line(msg.as_bytes());
            }
            Err(err) => {
                let msg = format!(
                    "[FSDBG] identify_trace try_finish call={} seq=0x{:016x} -> err={:?} log_failures={}",
                    call_idx, seq, err, failures
                );
                log_fs_direct_line(msg.as_bytes());
            }
        }
    }
    result
}

#[inline]
pub fn read(
    namespace: NamespaceId,
    lba: u64,
    block_count: u32,
    user_token: u64,
    iov: &[StorageIov],
    caps: Option<&[Capability]>,
) -> Result<u64> {
    let request = StorageSubmit {
        namespace,
        opcode: StorageOpcode::Read,
        lba,
        block_count,
        user_token,
        iov,
        caps,
    };
    submit(&request)
}

#[inline]
pub fn write(
    namespace: NamespaceId,
    lba: u64,
    block_count: u32,
    user_token: u64,
    iov: &[StorageIov],
    caps: Option<&[Capability]>,
) -> Result<u64> {
    let request = StorageSubmit {
        namespace,
        opcode: StorageOpcode::Write,
        lba,
        block_count,
        user_token,
        iov,
        caps,
    };
    submit(&request)
}

#[inline]
pub fn flush(
    namespace: NamespaceId,
    user_token: u64,
    iov: &[StorageIov],
    caps: Option<&[Capability]>,
) -> Result<u64> {
    let request = StorageSubmit {
        namespace,
        opcode: StorageOpcode::Flush,
        lba: 0,
        block_count: 0,
        user_token,
        iov,
        caps,
    };
    submit(&request)
}

pub(super) fn pop_cached(seq: u64, source: &'static str) -> Option<StorageCompletion> {
    let (result, cache_before, cache_after, targeted) = {
        let mut cache = COMPLETION_CACHE.lock();
        let before = cache.len();
        if seq == 0 {
            let entry = cache.pop_front();
            (entry, before, cache.len(), false)
        } else {
            match cache.iter().position(|entry| entry.seq_no == seq) {
                Some(pos) => {
                    let entry = cache.remove(pos);
                    (entry, before, cache.len(), true)
                }
                None => (None, before, before, true),
            }
        }
    };
    match result {
        Some(entry) => {
            emit_storage_log("completion_cache_pop", |log| {
                log.seq(entry.seq_no);
                log.status(entry.status as u32);
                log.token(entry.user_token);
                log.bool_flag("targeted", targeted);
                log.note("source", source);
                log.dec("cache_before", cache_before as u64);
                log.dec("cache_after", cache_after as u64);
            });
            Some(entry)
        }
        None => {
            if seq == 0 {
                emit_storage_log("completion_cache_empty", |log| {
                    log.note("source", source);
                    log.dec("cache_before", cache_before as u64);
                });
            } else {
                emit_storage_log("completion_cache_miss", |log| {
                    log.seq(seq);
                    log.note("source", source);
                    log.dec("cache_before", cache_before as u64);
                });
            }
            None
        }
    }
}

fn maybe_force_pop_completion_seq1(label: &str) {
    if COMPLETION_FORCE_POP_SEQ1_ONCE
        .compare_exchange(true, false, AtomicOrdering::AcqRel, AtomicOrdering::Acquire)
        .is_err()
    {
        return;
    }
    let popped = pop_cached(0, "force_pop_seq1");
    match popped {
        Some(entry) => {
            if entry.seq_no == 1 {
                let msg = format!(
                    "[FSDBG] completion force_pop label={} seq=0x{:016x} status=0x{:04x}",
                    label, entry.seq_no, entry.status as u64
                );
                log_fs_direct_line(msg.as_bytes());
            } else {
                let msg = format!(
                    "[FSDBG] completion force_pop label={} unexpected_seq=0x{:016x} status=0x{:04x}",
                    label, entry.seq_no, entry.status as u64
                );
                log_fs_direct_line(msg.as_bytes());
                let mut cache = COMPLETION_CACHE.lock();
                cache.push_front(entry);
            }
        }
        None => {
            let msg = format!("[FSDBG] completion force_pop label={} cache_empty", label);
            log_fs_direct_line(msg.as_bytes());
        }
    }
}

pub(super) fn rearm_completion_force_pop(label: &str) {
    let previous = COMPLETION_FORCE_POP_SEQ1_ONCE.swap(true, AtomicOrdering::AcqRel);
    COMPLETION_FORCE_POP_REARM_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
    let msg = format!(
        "[FSDBG] completion force_pop rearm label={} previous_state={}",
        label, previous as u8
    );
    log_fs_direct_line(msg.as_bytes());
}

pub(crate) fn force_drain_completions_to_cache(label: &str) -> (usize, usize) {
    let mut drained = 0usize;
    for idx in 0..FORCE_COMPLETION_DRAIN_LIMIT {
        let mut entry = StorageCompletion::default();
        match poll_completion_raw(&mut entry) {
            Ok(()) => {
                drained += 1;
                let msg = format!(
                    "[FSDBG] completion force_drain label={} idx={} seq=0x{:016x} status=0x{:04x}",
                    label, idx, entry.seq_no, entry.status as u64
                );
                log_fs_direct_line(msg.as_bytes());
                completion_cache_push(entry, "force_drain");
            }
            Err(Error::NotFound) => {
                let msg = format!(
                    "[FSDBG] completion force_drain label={} idx={} empty",
                    label, idx
                );
                log_fs_direct_line(msg.as_bytes());
                break;
            }
            Err(err) => {
                let msg = format!(
                    "[FSDBG] completion force_drain label={} idx={} err={:?}",
                    label, idx, err
                );
                log_fs_direct_line(msg.as_bytes());
                break;
            }
        }
    }
    let cache_len = {
        let cache = COMPLETION_CACHE.lock();
        cache.len()
    };
    let summary = format!(
        "[FSDBG] completion force_drain summary label={} drained={} cache_len={}",
        label, drained, cache_len
    );
    log_fs_direct_line(summary.as_bytes());
    FORCE_COMPLETION_DRAIN_TOTAL.fetch_add(drained as u64, AtomicOrdering::Relaxed);
    (drained, cache_len)
}

pub fn poll_completion() -> Result<StorageCompletion> {
    if let Some(entry) = pop_cached(0, "poll_completion_cache") {
        let cache_len = {
            let cache = COMPLETION_CACHE.lock();
            cache.len()
        };
        let msg = format!(
            "[FSDBG] storage poll_completion cache_hit seq=0x{:016x} status=0x{:04x} token=0x{:016x} cache_len={}",
            entry.seq_no, entry.status as u64, entry.user_token, cache_len
        );
        log_fs_direct_line(msg.as_bytes());
        return Ok(entry);
    }
    let mut entry = StorageCompletion::default();
    match poll_completion_raw(&mut entry) {
        Ok(()) => {
            let mut buf = [0u8; 112];
            let mut idx = 0;
            push_bytes(&mut buf, &mut idx, b"storage poll_completion ok seq=0x");
            push_hex(&mut buf, &mut idx, entry.seq_no);
            push_bytes(&mut buf, &mut idx, b" status=0x");
            push_hex(&mut buf, &mut idx, entry.status as u64);
            log_fs_line(&buf[..idx]);
            Ok(entry)
        }
        Err(Error::NotFound) => Err(Error::NotFound),
        Err(err) => Err(err),
    }
}

pub fn poll_completion_for_seq(seq: u64) -> Result<Option<StorageCompletion>> {
    if let Some(entry) = pop_cached(seq, "poll_completion_for_seq") {
        return Ok(Some(entry));
    }
    let mut entry = StorageCompletion::default();
    match poll_completion_raw_for_seq(seq, &mut entry) {
        Ok(()) => {
            if seq == 0 || entry.seq_no == seq {
                Ok(Some(entry))
            } else {
                completion_cache_push(entry, "poll_completion_for_seq_miss");
                Ok(None)
            }
        }
        Err(Error::NotFound) => Ok(None),
        Err(err) => Err(err),
    }
}

pub(super) fn poll_completion_kernel_only(label: &str) -> Result<StorageCompletion> {
    let mut entry = StorageCompletion::default();
    match storage_completion_poll(&mut entry) {
        Ok(()) => {
            let mut buf = [0u8; 144];
            let mut idx = 0;
            push_bytes(&mut buf, &mut idx, b"storage poll_completion ok label=");
            push_bytes(&mut buf, &mut idx, label.as_bytes());
            push_bytes(&mut buf, &mut idx, b" seq=0x");
            push_hex(&mut buf, &mut idx, entry.seq_no);
            push_bytes(&mut buf, &mut idx, b" status=0x");
            push_hex(&mut buf, &mut idx, entry.status as u64);
            log_fs_line(&buf[..idx]);
            Ok(entry)
        }
        Err(err) => Err(err),
    }
}

pub(super) enum WaitCompletionLogMode {
    Full(u64),
    Summary(u64),
    None,
}

pub(super) fn wait_completion_log_mode() -> WaitCompletionLogMode {
    let previous = WAIT_COMPLETION_DIRECT_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
    let call = previous + 1;
    if call <= WAIT_COMPLETION_DIRECT_LIMIT {
        WaitCompletionLogMode::Full(call)
    } else if call == WAIT_COMPLETION_DIRECT_LIMIT + 1
        || (call - (WAIT_COMPLETION_DIRECT_LIMIT + 1))
            .is_multiple_of(WAIT_COMPLETION_DIRECT_SUMMARY_INTERVAL)
    {
        WaitCompletionLogMode::Summary(call)
    } else {
        WaitCompletionLogMode::None
    }
}
