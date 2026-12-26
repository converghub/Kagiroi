impl StorageWaitGuard {
    pub fn new() -> Self {
        let prev_seq = WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire);
        let prev_rsp = WAIT_RESUME_RSP.load(AtomicOrdering::Acquire);
        let prev_rip = WAIT_RESUME_RIP.load(AtomicOrdering::Acquire);
        let wait_active = WAIT_RESUME_ACTIVE.load(AtomicOrdering::Acquire);
        let active_debug_id = WAIT_GUARD_ACTIVE_DEBUG_ID.load(AtomicOrdering::Acquire);
        if wait_active {
            emit_wait_active_log_with("wait_guard_new_preserve", true, Some(prev_seq), |log| {
                log.hex("prev_rsp", prev_rsp as u64);
                log.hex("prev_rip", prev_rip as u64);
                log.guard_id(active_debug_id);
            });
        } else {
            wait_resume_slot_clear();
            WAIT_RESUME_SEQ.store(0, AtomicOrdering::Release);
            WAIT_RESUME_RSP.store(0, AtomicOrdering::Release);
            WAIT_RESUME_RIP.store(0, AtomicOrdering::Release);
            WAIT_RESUME_ACTIVE.store(false, AtomicOrdering::Release);
            WAIT_GUARD_ACTIVE_DEBUG_ID.store(0, AtomicOrdering::Release);
            emit_wait_active_log_with("wait_guard_new_reset", false, Some(prev_seq), |log| {
                log.hex("prev_rsp", prev_rsp as u64);
                log.hex("prev_rip", prev_rip as u64);
                log.guard_id(active_debug_id);
            });
        }
        let prev_entry = current_resume_entry();
        let prev_stack = current_resume_stack();
        let prev_context = current_resume_context();
        log_wait_guard_event(b"prepare", 0, prev_entry, prev_stack, 0);
        let debug_id = WAIT_GUARD_DEBUG_ID.fetch_add(1, AtomicOrdering::Relaxed);
        Self {
            prev_entry,
            prev_stack,
            prev_context,
            committed: false,
            seq: 0,
            resume_rsp: 0,
            resume_rip: 0,
            resume_ret: 0,
            slot_armed: false,
            wait_active: false,
            debug_id,
        }
    }

    #[inline(always)]
    pub(crate) fn debug_id(&self) -> u64 {
        self.debug_id
    }

    #[inline(always)]
    fn owns_wait_resume_slot(&self) -> bool {
        WAIT_RESUME_ACTIVE.load(AtomicOrdering::Acquire)
            && WAIT_GUARD_ACTIVE_DEBUG_ID.load(AtomicOrdering::Acquire) == self.debug_id
    }

    #[inline(always)]
    fn release_wait_resume_owner(&mut self, event: &'static str, seq: u64) -> bool {
        if !self.wait_active {
            return false;
        }
        if !self.owns_wait_resume_slot() {
            let active_debug_id = WAIT_GUARD_ACTIVE_DEBUG_ID.load(AtomicOrdering::Acquire);
            let wait_active = WAIT_RESUME_ACTIVE.load(AtomicOrdering::Acquire);
            let msg = format!(
                "[FSDBG] wait_guard release skip debug_id={} active_debug_id={} wait_active={}",
                self.debug_id, active_debug_id, wait_active as u8
            );
            log_fs_direct_line(msg.as_bytes());
            self.wait_active = false;
            return false;
        }
        WAIT_RESUME_ACTIVE.store(false, AtomicOrdering::Release);
        self.wait_active = false;
        WAIT_GUARD_ACTIVE_DEBUG_ID.store(0, AtomicOrdering::Release);
        emit_wait_active_log_with(event, false, Some(seq), |log| {
            log.guard_id(self.debug_id);
        });
        true
    }

    #[inline(always)]
    fn maybe_recover_conflict(&self, label: &'static str, conflicts: u64) {
        if !conflicts.is_multiple_of(WAIT_RESUME_CONFLICT_RECOVERY_INTERVAL) {
            return;
        }
        let active_debug_id = WAIT_GUARD_ACTIVE_DEBUG_ID.load(AtomicOrdering::Acquire);
        if active_debug_id == 0 {
            wait_resume_force_recover(label);
            return;
        }
        let active_seq = WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire);
        emit_storage_log("wait_guard_conflict_preserve", |log| {
            log.guard_id(self.debug_id);
            log.wait_seq(active_seq);
            log.note("label", label);
            log.dec("active_debug_id", active_debug_id);
            log.dec("conflicts", conflicts);
        });
        let msg = format!(
            "[FSDBG] wait_guard conflict preserve label={} debug_id={} active_debug_id={} active_seq=0x{:016x} conflicts={}",
            label, self.debug_id, active_debug_id, active_seq, conflicts
        );
        log_fs_direct_line(msg.as_bytes());
    }

    fn capture_resume_state(&mut self) {
        let resume_rsp: usize;
        let resume_rip: usize;
        #[cfg(target_arch = "x86_64")]
        unsafe {
            asm!(
                "mov {rsp}, rsp",
                "lea {rip}, [rip + 2f]",
                "jmp 3f",
                "2:",
                "ret",
                "3:",
                rsp = out(reg) resume_rsp,
                rip = out(reg) resume_rip,
                options(preserves_flags)
            );
        }
        #[cfg(target_arch = "aarch64")]
        unsafe {
            asm!(
                "mov {rsp}, sp",
                "mov {rip}, x30",
                rsp = out(reg) resume_rsp,
                rip = out(reg) resume_rip,
                options(preserves_flags)
            );
        }
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        {
            resume_rsp = 0;
            resume_rip = 0;
        }
        self.resume_rsp = resume_rsp;
        self.resume_rip = resume_rip;
        #[cfg(target_arch = "x86_64")]
        let ret_addr = unsafe { core::ptr::read(resume_rsp as *const usize) };
        #[cfg(target_arch = "aarch64")]
        let ret_addr = resume_rip;
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        let ret_addr = resume_rip;
        self.resume_ret = ret_addr;
        let msg = format!(
            "[FSDBG] wait_guard capture resume_rsp=0x{:x} resume_rip=0x{:x} resume_ret=0x{:x}",
            self.resume_rsp, self.resume_rip, self.resume_ret
        );
        log_fs_line(msg.as_bytes());
    }

    pub fn arm_before_submit(&mut self) -> bool {
        if wait_resume_entry().is_none() {
            return false;
        }
        let submit_count = STORAGE_IPC_SUBMIT_RETURN_COUNT.load(AtomicOrdering::Relaxed);
        let counter_msg = format!(
            "[FSDBG] wait_guard arm_before_submit submit_return_count={}",
            submit_count
        );
        log_fs_direct_line(counter_msg.as_bytes());
        log_wait_guard_event(
            b"arm attempt",
            self.seq,
            self.prev_entry,
            self.prev_stack,
            WAIT_GUARD_ACTIVATE_COUNT.load(AtomicOrdering::Relaxed),
        );
        if WAIT_RESUME_ACTIVE
            .compare_exchange(false, true, AtomicOrdering::AcqRel, AtomicOrdering::Acquire)
            .is_err()
        {
            let skip = WAIT_GUARD_SKIP_COUNT.fetch_add(1, AtomicOrdering::Relaxed) + 1;
            let conflicts = WAIT_RESUME_CONFLICT_COUNT.fetch_add(1, AtomicOrdering::Relaxed) + 1;
            wait_guard_stats_log("wait_guard_arm_skip");
            log_wait_guard_event(
                b"arm skip",
                self.seq,
                self.prev_entry,
                self.prev_stack,
                skip,
            );
            let active_id = WAIT_GUARD_ACTIVE_DEBUG_ID.load(AtomicOrdering::Acquire);
            let skip_msg = format!(
                "[FSDBG] wait_guard arm skip debug_id={} active_debug_id={} wait_active_flag=1 conflicts={}",
                self.debug_id, active_id, conflicts
            );
            log_fs_direct_line(skip_msg.as_bytes());
            debug_wait_resume_state("wait_guard arm skip");
            self.maybe_recover_conflict("arm_skip_threshold", conflicts);
            self.wait_active = false;
            return false;
        }
        self.wait_active = true;
        WAIT_GUARD_ACTIVE_DEBUG_ID.store(self.debug_id, AtomicOrdering::SeqCst);
        let active_msg = format!(
            "[FSDBG] wait_guard arm set active debug_id={}",
            self.debug_id
        );
        log_fs_direct_line(active_msg.as_bytes());
        self.capture_resume_state();
        emit_wait_active_log_with("wait_guard_arm_active", true, Some(self.seq), |log| {
            log.guard_id(self.debug_id);
            log.hex("resume_rsp", self.resume_rsp as u64);
            log.hex("resume_rip", self.resume_rip as u64);
        });
        let activate_idx = WAIT_GUARD_ACTIVATE_COUNT.fetch_add(1, AtomicOrdering::Relaxed) + 1;
        #[cfg(target_arch = "x86_64")]
        let stack_after_ret = self.resume_rsp.wrapping_add(core::mem::size_of::<usize>());
        #[cfg(target_arch = "aarch64")]
        let stack_after_ret = self.resume_rsp;
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        let stack_after_ret = self.resume_rsp.wrapping_add(core::mem::size_of::<usize>());
        let mut entry_ret = if self.resume_ret != 0 {
            self.resume_ret
        } else {
            self.resume_rip
        };
        let (code_lo, code_hi) = code_bounds_hint();
        if entry_ret < code_lo || entry_ret >= code_hi || !is_canonical(entry_ret) {
            let mut warn = [0u8; 192];
            let mut widx = 0;
            push_bytes(
                &mut warn,
                &mut widx,
                b"[FSDBG] wait_guard finalize entry ret suspicious entry_ret=0x",
            );
            push_hex(&mut warn, &mut widx, entry_ret as u64);
            push_bytes(&mut warn, &mut widx, b" code_lo=0x");
            push_hex(&mut warn, &mut widx, code_lo as u64);
            push_bytes(&mut warn, &mut widx, b" code_hi=0x");
            push_hex(&mut warn, &mut widx, code_hi as u64);
            log_fs_direct_line(&warn[..widx]);
            if self.prev_entry != 0 {
                entry_ret = self.prev_entry;
            } else {
                entry_ret = self.resume_rip;
            }
        }
        WAIT_RESUME_RSP.store(stack_after_ret, AtomicOrdering::SeqCst);
        WAIT_RESUME_RIP.store(entry_ret, AtomicOrdering::SeqCst);
        WAIT_RESUME_SEQ.store(0, AtomicOrdering::SeqCst);
        record_wait_resume(0, stack_after_ret);
        log_wait_guard_event(b"arm set", 0, stack_after_ret, entry_ret, activate_idx);
        log_wait_resume_snapshot(
            b"pre_submit",
            stack_after_ret,
            entry_ret,
            self.prev_entry,
            self.prev_stack,
        );
        if wait_resume_slot_ptr().is_none() {
            log_fs_line(b"[FSDBG] wait_resume slot unavailable (register failed)");
            self.slot_armed = false;
            self.release_wait_resume_owner("wait_guard_slot_unavailable", self.seq);
            emit_wait_active_log_with(
                "wait_guard_slot_unavailable",
                false,
                Some(self.seq),
                |log| {
                    log.guard_id(self.debug_id);
                },
            );
            return false;
        }
        let armed_now = wait_resume_slot_write(0, stack_after_ret, entry_ret);
        self.slot_armed = armed_now;
        let wait_active_flag = WAIT_RESUME_ACTIVE.load(AtomicOrdering::Acquire);
        let seq_snapshot = WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire);
        let success_msg = format!(
            "[FSDBG] wait_guard arm result debug_id={} armed_now={} wait_active_flag={} seq_snapshot=0x{:016x}",
            self.debug_id, self.slot_armed as u8, wait_active_flag as u8, seq_snapshot
        );
        log_fs_direct_line(success_msg.as_bytes());
        if !armed_now {
            log_fs_line(b"[FSDBG] wait_resume slot arm failed (pre-submit)");
        }
        armed_now
    }

    pub fn finalize_after_submit(&mut self, seq: u64) {
        let finalize_idx = WAIT_GUARD_FINALIZE_COUNT.fetch_add(1, AtomicOrdering::Relaxed) + 1;
        let verbose_finalize =
            finalize_idx <= WAIT_GUARD_FINALIZE_LOG_LIMIT || finalize_idx.is_power_of_two();
        let wait_seq_snapshot_initial = WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire);
        emit_storage_log("wait_guard_finalize_enter", |log| {
            log.guard_id(self.debug_id);
            log.seq(seq);
            log.wait_seq(wait_seq_snapshot_initial);
            log.bool_flag("slot_armed", self.slot_armed);
            log.bool_flag("wait_active", self.wait_active);
            log.dec("finalize_idx", finalize_idx);
        });
        log_wait_resume_slot_snapshot("finalize_enter");
        log_wait_resume_slot_state("finalize_enter");
        if verbose_finalize {
            let summary_msg = format!(
                "[FSDBG] wait_guard finalize observed debug_id={} finalize_idx={} seq=0x{:016x} slot_armed={} wait_active={}",
                self.debug_id, finalize_idx, seq, self.slot_armed as u8, self.wait_active as u8
            );
            log_fs_direct_line(summary_msg.as_bytes());
        }
        if verbose_finalize {
            let enter_msg = format!(
                "[IDENTDBG] wait_guard finalize enter idx={} debug_id={} seq=0x{:016x} slot_armed={} wait_active={} wait_seq_snapshot=0x{:016x}",
                finalize_idx,
                self.debug_id,
                seq,
                self.slot_armed as u8,
                self.wait_active as u8,
                WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire)
            );
            log_fs_direct_line(enter_msg.as_bytes());
        }
        let initial_state = format!(
            "[FSDBG] wait_guard finalize enter debug_id={} seq=0x{:016x} slot_armed={} wait_active={} finalize_idx={} wait_seq_snapshot=0x{:016x}",
            self.debug_id,
            seq,
            self.slot_armed as u8,
            self.wait_active as u8,
            finalize_idx,
            WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire)
        );
        log_wait_guard_trace(initial_state.as_str());
        log_wait_guard_trace("[FSDBG] wait_guard finalize enter (direct)");
        wait_guard_force_trace("finalize_enter", seq);
        if WAIT_GUARD_FORCE_PANIC_ON_FINALIZE_ENTRY {
            panic!(
                "[WAIT_GUARD_DEBUG] finalize_after_submit forced panic seq=0x{:016x}",
                seq
            );
        }
        log_wait_guard_trace("[FSDBG] wait_guard finalize_enter marker");
        log_fs_line(b"[FSDBG] wait_guard finalize enter");
        let begin_msg = format!(
            "[FSDBG] wait_guard finalize_after_submit begin seq=0x{:016x} prev_slot_armed={} wait_active={}",
            seq, self.slot_armed as u8, self.wait_active as u8
        );
        log_wait_guard_trace(begin_msg.as_str());
        let summary = format!(
            "[FSDBG] wait_guard finalize_after_submit seq=0x{:016x} slot_armed={} wait_active={}",
            seq, self.slot_armed as u8, self.wait_active as u8
        );
        log_wait_guard_trace(summary.as_str());
        self.seq = seq;
        #[cfg(target_arch = "x86_64")]
        let stack_after_ret = self.resume_rsp.wrapping_add(core::mem::size_of::<usize>());
        #[cfg(target_arch = "aarch64")]
        let stack_after_ret = self.resume_rsp;
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        let stack_after_ret = self.resume_rsp.wrapping_add(core::mem::size_of::<usize>());
        let entry_ret = if self.resume_ret != 0 {
            self.resume_ret
        } else {
            self.resume_rip
        };
        WAIT_RESUME_RSP.store(stack_after_ret, AtomicOrdering::SeqCst);
        WAIT_RESUME_RIP.store(entry_ret, AtomicOrdering::SeqCst);
        {
            let mut entry_msg = [0u8; 192];
            let mut eidx = 0;
            push_bytes(
                &mut entry_msg,
                &mut eidx,
                b"[FSDBG] wait_guard finalize entry slot_armed=",
            );
            push_dec(&mut entry_msg, &mut eidx, self.slot_armed as usize);
            push_bytes(&mut entry_msg, &mut eidx, b" wait_active=");
            push_dec(&mut entry_msg, &mut eidx, self.wait_active as usize);
            push_bytes(&mut entry_msg, &mut eidx, b" seq=0x");
            push_hex(&mut entry_msg, &mut eidx, seq);
            log_fs_line(&entry_msg[..eidx]);
        }
        if !self.slot_armed {
            if wait_resume_slot_ptr().is_none() {
                log_fs_line(b"[FSDBG] wait_resume slot ptr missing on finalize arm");
            } else {
                let armed_now = wait_resume_slot_write(seq, stack_after_ret, entry_ret);
                self.slot_armed = armed_now;
                log_wait_resume_slot_snapshot("finalize_post_slot_arm");
                if armed_now {
                    log_fs_line(b"[FSDBG] wait_resume slot armed post-submit");
                } else {
                    log_fs_line(b"[FSDBG] wait_resume slot arm failed (post-submit)");
                }
            }
        }
        if self.slot_armed {
            if let Some(slot) = wait_resume_slot_ptr() {
                log_wait_resume_slot_snapshot("finalize_slot_armed");
                log_wait_resume_slot_event(
                    b"after_submit_snapshot",
                    seq,
                    stack_after_ret as u64,
                    entry_ret as u64,
                    slot,
                );
                let applied = slot.applied_seq.load(AtomicOrdering::Acquire);
                let request = slot.request_seq.load(AtomicOrdering::Acquire);
                let state = wait_resume_slot_state(slot);
                let slot_msg = format!(
                    "[FSDBG] wait_guard finalize slot_state={} request_seq=0x{:016x} applied_seq=0x{:016x}",
                    state, request, applied
                );
                log_fs_direct_line(slot_msg.as_bytes());
                if state == StorageWaitResumeState::Applied as u32
                    && (applied == seq || applied == 0 || request == seq)
                {
                    WAIT_RESUME_SEQ.store(seq, AtomicOrdering::SeqCst);
                    record_wait_resume(seq, stack_after_ret);
                    log_wait_guard_event(
                        b"finalize applied",
                        seq,
                        stack_after_ret,
                        entry_ret,
                        WAIT_GUARD_ACTIVATE_COUNT.load(AtomicOrdering::Relaxed),
                    );
                    let mut applied_msg = [0u8; 192];
                    let mut aidx = 0;
                    push_bytes(
                        &mut applied_msg,
                        &mut aidx,
                        b"[FSDBG] wait_guard finalize applied seq=0x",
                    );
                    push_hex(&mut applied_msg, &mut aidx, seq);
                    push_bytes(&mut applied_msg, &mut aidx, b" stack_after_ret=0x");
                    push_hex(&mut applied_msg, &mut aidx, stack_after_ret as u64);
                    push_bytes(&mut applied_msg, &mut aidx, b" entry_ret=0x");
                    push_hex(&mut applied_msg, &mut aidx, entry_ret as u64);
                    log_fs_line(&applied_msg[..aidx]);
                    let exit_msg = format!(
                        "[FSDBG] wait_guard finalize exit-applied debug_id={} seq=0x{:016x} wait_seq_now=0x{:016x}",
                        self.debug_id,
                        seq,
                        WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire)
                    );
                    log_wait_guard_trace(exit_msg.as_str());
                    log_wait_resume_slot_snapshot("finalize_exit_applied");
                    log_wait_resume_slot_state("finalize_exit_applied");
                    emit_storage_log("wait_guard_finalize_exit", |log| {
                        log.guard_id(self.debug_id);
                        log.seq(seq);
                        log.wait_seq(WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire));
                        log.bool_flag("slot_armed", self.slot_armed);
                        log.bool_flag("wait_active", self.wait_active);
                        log.note("mode", "applied");
                    });
                    if verbose_finalize {
                        let exit_detail = format!(
                            "[IDENTDBG] wait_guard finalize exit idx={} debug_id={} seq=0x{:016x} mode=applied wait_seq_now=0x{:016x} committed={} wait_active={}",
                            finalize_idx,
                            self.debug_id,
                            seq,
                            WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire),
                            self.committed as u8,
                            self.wait_active as u8
                        );
                        log_fs_direct_line(exit_detail.as_bytes());
                    }
                    return;
                }
                log_wait_resume_slot_event(
                    b"after_submit_not_applied",
                    seq,
                    stack_after_ret as u64,
                    entry_ret as u64,
                    slot,
                );
            } else {
                log_fs_line(b"[FSDBG] wait_resume slot ptr missing on finalize");
            }
        }
        log_wait_resume_slot_state("finalize_post_slot");
        self.slot_armed = false;
        log_wait_resume_slot_snapshot("finalize_fallback_before_commit");
        log_wait_guard_event(
            b"finalize fallback",
            seq,
            self.prev_entry,
            self.prev_stack,
            WAIT_GUARD_ACTIVATE_COUNT.load(AtomicOrdering::Relaxed),
        );
        self.commit_fallback(seq);
        let exit_msg = format!(
            "[FSDBG] wait_guard finalize exit-fallback debug_id={} seq=0x{:016x} wait_seq_now=0x{:016x} wait_active={} slot_armed={}",
            self.debug_id,
            seq,
            WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire),
            self.wait_active as u8,
            self.slot_armed as u8
        );
        log_wait_guard_trace(exit_msg.as_str());
        log_wait_resume_slot_state("finalize_exit_fallback");
        emit_storage_log("wait_guard_finalize_exit", |log| {
            log.guard_id(self.debug_id);
            log.seq(seq);
            log.wait_seq(WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire));
            log.bool_flag("slot_armed", self.slot_armed);
            log.bool_flag("wait_active", self.wait_active);
            log.note("mode", "fallback");
        });
        if verbose_finalize {
            let exit_detail = format!(
                "[IDENTDBG] wait_guard finalize exit idx={} debug_id={} seq=0x{:016x} mode=fallback wait_seq_now=0x{:016x} committed={} wait_active={}",
                finalize_idx,
                self.debug_id,
                seq,
                WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire),
                self.committed as u8,
                self.wait_active as u8
            );
            log_fs_direct_line(exit_detail.as_bytes());
        }
    }

    pub fn ensure_fallback(&mut self, seq: u64) {
        let wait_seq_before = WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire);
        let wait_flag_before = WAIT_RESUME_ACTIVE.load(AtomicOrdering::Acquire);
        emit_storage_log("wait_guard_ensure_fallback_enter", |log| {
            log.guard_id(self.debug_id);
            log.seq(seq);
            log.wait_seq(wait_seq_before);
            log.bool_flag("slot_armed", self.slot_armed);
            log.bool_flag("wait_active", self.wait_active);
        });
        if super::STORAGE_TRACE_ENABLED {
            serial_println!(
                "[FSDBG][guard] ensure_fallback enter seq=0x{:016x} committed={} wait_seq_before=0x{:016x} wait_flag_before={}",
                seq,
                self.committed as u8,
                wait_seq_before,
                wait_flag_before as u8
            );
        }
        let enter_msg = format!(
            "[FSDBG] wait_guard ensure_fallback enter seq=0x{:016x} committed={} wait_active={} slot_armed={} resume_rsp=0x{:016x} resume_rip=0x{:016x} wait_seq=0x{:016x} wait_flag={}",
            seq,
            self.committed as u8,
            self.wait_active as u8,
            self.slot_armed as u8,
            self.resume_rsp,
            self.resume_rip,
            wait_seq_before,
            wait_flag_before as u8
        );
        log_wait_guard_trace(enter_msg.as_str());
        if self.resume_rsp == 0 || self.resume_rip == 0 {
            self.capture_resume_state();
        }
        self.commit_fallback(seq);
        let wait_seq_after = WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire);
        let wait_flag_after = WAIT_RESUME_ACTIVE.load(AtomicOrdering::Acquire);
        if super::STORAGE_TRACE_ENABLED {
            serial_println!(
                "[FSDBG][guard] ensure_fallback exit seq=0x{:016x} committed={} wait_seq_after=0x{:016x} wait_flag_after={}",
                seq,
                self.committed as u8,
                wait_seq_after,
                wait_flag_after as u8
            );
        }
        let exit_msg = format!(
            "[FSDBG] wait_guard ensure_fallback exit seq=0x{:016x} committed={} wait_active={} wait_seq=0x{:016x} wait_flag={}",
            seq,
            self.committed as u8,
            self.wait_active as u8,
            wait_seq_after,
            wait_flag_after as u8
        );
        log_wait_guard_trace(exit_msg.as_str());
        emit_storage_log("wait_guard_ensure_fallback_exit", |log| {
            log.guard_id(self.debug_id);
            log.seq(seq);
            log.wait_seq(wait_seq_after);
            log.bool_flag("slot_armed", self.slot_armed);
            log.bool_flag("wait_active", self.wait_active);
        });
    }

    fn commit_fallback(&mut self, seq: u64) {
        let Some(entry) = wait_resume_entry() else {
            return;
        };
        log_wait_resume_slot_snapshot("commit_fallback_enter");
        let active_flag = WAIT_RESUME_ACTIVE.load(AtomicOrdering::Acquire);
        let enter_msg = format!(
            "[FSDBG] wait_guard commit_fallback enter seq=0x{:016x} committed={} wait_active={} slot_armed={} resume_rsp=0x{:016x} resume_rip=0x{:016x} wait_active_flag={}",
            seq,
            self.committed as u8,
            self.wait_active as u8,
            self.slot_armed as u8,
            self.resume_rsp,
            self.resume_rip,
            active_flag as u8
        );
        log_wait_guard_trace(enter_msg.as_str());
        if self.committed {
            log_wait_guard_event(b"fallback redundant", seq, 0, 0, 0);
            return;
        }
        let mut reacquired_active = false;
        if !self.wait_active {
            if WAIT_RESUME_ACTIVE
                .compare_exchange(false, true, AtomicOrdering::AcqRel, AtomicOrdering::Acquire)
                .is_err()
            {
                let skip = WAIT_GUARD_SKIP_COUNT.fetch_add(1, AtomicOrdering::Relaxed) + 1;
                let conflicts =
                    WAIT_RESUME_CONFLICT_COUNT.fetch_add(1, AtomicOrdering::Relaxed) + 1;
                log_wait_guard_event(
                    b"fallback skip",
                    seq,
                    self.prev_entry,
                    self.prev_stack,
                    skip,
                );
                wait_guard_stats_log("wait_guard_fallback_skip");
                self.maybe_recover_conflict("ensure_fallback_conflict", conflicts);
                return;
            }
            self.wait_active = true;
            WAIT_GUARD_ACTIVE_DEBUG_ID.store(self.debug_id, AtomicOrdering::SeqCst);
            let reacquire_msg = format!(
                "[FSDBG] wait_guard commit_fallback reacquire active debug_id={}",
                self.debug_id
            );
            log_wait_guard_trace(reacquire_msg.as_str());
            reacquired_active = true;
        }
        if self.resume_rsp == 0 || self.resume_rip == 0 {
            self.capture_resume_state();
        }
        if reacquired_active {
            emit_wait_active_log_with("wait_guard_fallback_reacquire", true, Some(seq), |log| {
                log.guard_id(self.debug_id);
                log.hex("resume_rsp", self.resume_rsp as u64);
                log.hex("resume_rip", self.resume_rip as u64);
            });
        }
        #[cfg(target_arch = "x86_64")]
        let stack_after_ret = self.resume_rsp.wrapping_add(core::mem::size_of::<usize>());
        #[cfg(target_arch = "aarch64")]
        let stack_after_ret = self.resume_rsp;
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        let stack_after_ret = self.resume_rsp.wrapping_add(core::mem::size_of::<usize>());
        let entry_ret = if self.resume_ret != 0 {
            self.resume_ret
        } else {
            self.resume_rip
        };
        WAIT_RESUME_RSP.store(stack_after_ret, AtomicOrdering::SeqCst);
        WAIT_RESUME_RIP.store(entry_ret, AtomicOrdering::SeqCst);
        WAIT_RESUME_SEQ.store(seq, AtomicOrdering::SeqCst);
        record_wait_resume(seq, stack_after_ret);
        log_wait_resume_slot_snapshot("commit_fallback_post_store");
        let activate_idx = WAIT_GUARD_ACTIVATE_COUNT.fetch_add(1, AtomicOrdering::Relaxed) + 1;
        if super::STORAGE_TRACE_ENABLED {
            serial_println!(
                "[FSDBG][guard] commit_fallback seq=0x{:016x} stack_after_ret=0x{:016x} entry_ret=0x{:016x} activate_idx={} wait_active={}",
                seq,
                stack_after_ret,
                entry_ret,
                activate_idx,
                self.wait_active as u8
            );
        }
        {
            let mut buf = [0u8; 224];
            let mut idx = 0;
            push_bytes(
                &mut buf,
                &mut idx,
                b"[FSDBG] wait_guard commit_fallback set seq=0x",
            );
            push_hex(&mut buf, &mut idx, seq);
            push_bytes(&mut buf, &mut idx, b" stack_after_ret=0x");
            push_hex(&mut buf, &mut idx, stack_after_ret as u64);
            push_bytes(&mut buf, &mut idx, b" entry_ret=0x");
            push_hex(&mut buf, &mut idx, entry_ret as u64);
            push_bytes(&mut buf, &mut idx, b" activate_idx=");
            push_dec(&mut buf, &mut idx, activate_idx);
            push_bytes(&mut buf, &mut idx, b" wait_active=");
            push_dec(&mut buf, &mut idx, self.wait_active as usize);
            log_fs_direct_line(&buf[..idx]);
        }
        log_wait_guard_event(
            b"fallback set",
            seq,
            stack_after_ret,
            entry_ret,
            activate_idx,
        );
        log_wait_resume_snapshot(
            b"fallback",
            stack_after_ret,
            entry_ret,
            self.prev_entry,
            self.prev_stack,
        );
        match crate::exo_set_resume_with_context(entry, stack_after_ret, ResumeContext::Wait) {
            Ok(()) => {
                self.committed = true;
                let commit_msg = format!(
                    "[FSDBG] wait_guard commit_fallback applied seq=0x{:016x} resume_rsp=0x{:016x} resume_rip=0x{:016x}",
                    seq, stack_after_ret, entry_ret
                );
                log_wait_guard_trace(commit_msg.as_str());
            }
            Err(err) => {
                self.release_wait_resume_owner("wait_guard_fallback_error", seq);
                let err_msg = format!("{:?}", err);
                emit_wait_active_log_with("wait_guard_fallback_error", false, Some(seq), |log| {
                    log.guard_id(self.debug_id);
                    log.note("error", err_msg.as_str());
                });
                let mut msg = [0u8; 160];
                let mut idx = 0;
                push_bytes(&mut msg, &mut idx, b"storage wait_resume fallback err=");
                push_error(&mut msg, &mut idx, &err);
                log_fs_line(&msg[..idx]);
            }
        }
    }
}

impl Drop for StorageWaitGuard {
    #[allow(unreachable_code)]
    fn drop(&mut self) {
        let global_active = WAIT_RESUME_ACTIVE.load(AtomicOrdering::Acquire);
        let owns_slot = self.owns_wait_resume_slot();
        debug_wait_resume_state("wait_guard drop enter");
        let drop_msg = format!(
            "[FSDBG] wait_guard drop enter seq=0x{:016x} committed={} wait_active={} slot_armed={} owns_slot={} wait_active_flag={}",
            self.seq,
            self.committed as u8,
            self.wait_active as u8,
            self.slot_armed as u8,
            owns_slot as u8,
            global_active as u8
        );
        log_fs_direct_line(drop_msg.as_bytes());
        let released_owner = self.release_wait_resume_owner("wait_guard_drop_reset", self.seq);
        if released_owner && owns_slot {
            if let Some(slot) = wait_resume_slot_ptr() {
                slot.state
                    .store(StorageWaitResumeState::Idle as u32, AtomicOrdering::Release);
                log_wait_resume_slot_event(
                    b"drop",
                    self.seq,
                    WAIT_RESUME_RSP.load(AtomicOrdering::Acquire) as u64,
                    WAIT_RESUME_RIP.load(AtomicOrdering::Acquire) as u64,
                    slot,
                );
            }
        }
        if self.committed {
            let drops = WAIT_GUARD_DROP_COUNT.fetch_add(1, AtomicOrdering::Relaxed) + 1;
            log_wait_guard_event(b"drop", self.seq, self.prev_entry, self.prev_stack, drops);
            log_wait_resume_snapshot(
                b"wait_guard drop",
                WAIT_RESUME_RSP.load(AtomicOrdering::SeqCst),
                WAIT_RESUME_RIP.load(AtomicOrdering::SeqCst),
                self.prev_entry,
                self.prev_stack,
            );
            if self.prev_entry != 0 && self.prev_stack != 0 {
                let _ = crate::exo_set_resume_with_context(
                    self.prev_entry,
                    self.prev_stack,
                    self.prev_context,
                );
            }
        }
        let wait_seq_final = WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire);
        let wait_flag_final = WAIT_RESUME_ACTIVE.load(AtomicOrdering::Acquire);
        let drop_exit_msg = format!(
            "[FSDBG] wait_guard drop exit seq=0x{:016x} committed={} wait_active={} slot_armed={} owns_slot={} wait_seq=0x{:016x} wait_flag={}",
            self.seq,
            self.committed as u8,
            self.wait_active as u8,
            self.slot_armed as u8,
            owns_slot as u8,
            wait_seq_final,
            wait_flag_final as u8
        );
        log_fs_direct_line(drop_exit_msg.as_bytes());
        if self.committed && wait_seq_final == 0 {
            log_fs_direct_line(
                b"[FSDBG] wait_guard drop observed committed guard clearing wait_seq to zero",
            );
        }
        debug_wait_resume_state("wait_guard drop exit");
    }
}

/// Native resume slots carry a machine PC and stack. Wasm continuations
/// cannot be published in that format.
pub(super) fn wait_resume_entry() -> Option<usize> {
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    {
        Some(wait_resume_trampoline as *const () as usize)
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    {
        None
    }
}

#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
pub(super) extern "C" fn wait_resume_trampoline() -> ! {
    naked_asm!(
        "mov rax, qword ptr [rip + {rsp_sym}]",
        "mov rsp, rax",
        "call {log_fn}",
        "mov rax, qword ptr [rip + {rip_sym}]",
        "jmp rax",
        rsp_sym = sym WAIT_RESUME_RSP,
        rip_sym = sym WAIT_RESUME_RIP,
        log_fn = sym wait_resume_trampoline_log,
    );
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
#[unsafe(naked)]
pub(super) extern "C" fn wait_resume_trampoline() -> ! {
    naked_asm!(
        "adrp x0, {rsp_sym}",
        "ldr x0, [x0, :lo12:{rsp_sym}]",
        "mov sp, x0",
        "bl {log_fn}",
        "adrp x0, {rip_sym}",
        "ldr x0, [x0, :lo12:{rip_sym}]",
        "br x0",
        rsp_sym = sym WAIT_RESUME_RSP,
        rip_sym = sym WAIT_RESUME_RIP,
        log_fn = sym wait_resume_trampoline_log,
    );
}

#[cfg(all(target_arch = "aarch64", not(target_os = "none")))]
pub(super) extern "C" fn wait_resume_trampoline() -> ! {
    loop {
        core::hint::spin_loop();
    }
}

#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_os = "none")
))]
extern "C" fn wait_resume_trampoline_log() {
    debug_wait_resume_state("trampoline enter");
    let seq = WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire);
    let rsp = WAIT_RESUME_RSP.load(AtomicOrdering::Acquire);
    let rip = WAIT_RESUME_RIP.load(AtomicOrdering::Acquire);
    let mut buf = [0u8; 160];
    let mut idx = 0;
    push_bytes(
        &mut buf,
        &mut idx,
        b"[FSDBG] wait_resume_trampoline enter seq=0x",
    );
    push_hex(&mut buf, &mut idx, seq);
    push_bytes(&mut buf, &mut idx, b" rsp=0x");
    push_hex(&mut buf, &mut idx, rsp as u64);
    push_bytes(&mut buf, &mut idx, b" rip=0x");
    push_hex(&mut buf, &mut idx, rip as u64);
    log_fs_direct_line(&buf[..idx]);

    // 異常な RIP が入っている場合はガードをクリアして復帰先を初期化する
    if rip < 0x1000 {
        log_fs_direct_line(b"[FSDBG] wait_resume_trampoline invalid rip; resetting wait_guard");
        reset_wait_resume_state("wait_resume_invalid_rip");
        resume_dispatch();
        return;
    }

    if seq == 0 {
        if let Some(slot) = wait_resume_slot_ptr() {
            let applied = slot.applied_seq.load(AtomicOrdering::Acquire);
            if applied != 0 {
                WAIT_RESUME_SEQ.store(applied, AtomicOrdering::Release);
                let adopted_msg = format!(
                    "[FSDBG] wait_resume_trampoline adopt applied_seq=0x{:016x}",
                    applied
                );
                log_fs_direct_line(adopted_msg.as_bytes());
            }
        }
    }

    if rsp != 0 {
        let ret_addr = unsafe { core::ptr::read(rsp as *const usize) };
        let mut extra = [0u8; 160];
        let mut eidx = 0;
        push_bytes(
            &mut extra,
            &mut eidx,
            b"[FSDBG] wait_resume_trampoline stack peek ret=0x",
        );
        push_hex(&mut extra, &mut eidx, ret_addr as u64);
        push_bytes(&mut extra, &mut eidx, b" rsp=0x");
        push_hex(&mut extra, &mut eidx, rsp as u64);
        log_fs_direct_line(&extra[..eidx]);
    }

    debug_wait_resume_state("trampoline exit");
    resume_dispatch();
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn reset_wait_resume_test_state() {
        wait_resume_slot_clear();
        WAIT_RESUME_SEQ.store(0, AtomicOrdering::Release);
        WAIT_RESUME_RSP.store(0, AtomicOrdering::Release);
        WAIT_RESUME_RIP.store(0, AtomicOrdering::Release);
        WAIT_RESUME_ACTIVE.store(false, AtomicOrdering::Release);
        WAIT_GUARD_ACTIVE_DEBUG_ID.store(0, AtomicOrdering::Release);
    }

    #[test]
    fn new_guard_does_not_clobber_active_wait_resume_state() {
        let _lock = TEST_LOCK.lock();
        reset_wait_resume_test_state();
        WAIT_RESUME_SEQ.store(0x55, AtomicOrdering::Release);
        WAIT_RESUME_RSP.store(0x1234, AtomicOrdering::Release);
        WAIT_RESUME_RIP.store(0x5678, AtomicOrdering::Release);
        WAIT_RESUME_ACTIVE.store(true, AtomicOrdering::Release);
        WAIT_GUARD_ACTIVE_DEBUG_ID.store(99, AtomicOrdering::Release);

        let guard = StorageWaitGuard::new();
        assert_eq!(WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire), 0x55);
        assert_eq!(WAIT_RESUME_RSP.load(AtomicOrdering::Acquire), 0x1234);
        assert_eq!(WAIT_RESUME_RIP.load(AtomicOrdering::Acquire), 0x5678);
        assert!(WAIT_RESUME_ACTIVE.load(AtomicOrdering::Acquire));
        assert_eq!(WAIT_GUARD_ACTIVE_DEBUG_ID.load(AtomicOrdering::Acquire), 99);

        drop(guard);
        assert!(WAIT_RESUME_ACTIVE.load(AtomicOrdering::Acquire));
        assert_eq!(WAIT_GUARD_ACTIVE_DEBUG_ID.load(AtomicOrdering::Acquire), 99);

        reset_wait_resume_test_state();
    }

    #[test]
    fn arm_conflict_preserves_existing_owner_state() {
        let _lock = TEST_LOCK.lock();
        reset_wait_resume_test_state();
        WAIT_RESUME_SEQ.store(0x77, AtomicOrdering::Release);
        WAIT_RESUME_RSP.store(0x2222, AtomicOrdering::Release);
        WAIT_RESUME_RIP.store(0x3333, AtomicOrdering::Release);
        WAIT_RESUME_ACTIVE.store(true, AtomicOrdering::Release);
        WAIT_GUARD_ACTIVE_DEBUG_ID.store(41, AtomicOrdering::Release);

        let mut guard = StorageWaitGuard::new();
        assert!(!guard.arm_before_submit());
        assert_eq!(WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire), 0x77);
        assert_eq!(WAIT_RESUME_RSP.load(AtomicOrdering::Acquire), 0x2222);
        assert_eq!(WAIT_RESUME_RIP.load(AtomicOrdering::Acquire), 0x3333);
        assert!(WAIT_RESUME_ACTIVE.load(AtomicOrdering::Acquire));
        assert_eq!(WAIT_GUARD_ACTIVE_DEBUG_ID.load(AtomicOrdering::Acquire), 41);

        drop(guard);
        assert!(WAIT_RESUME_ACTIVE.load(AtomicOrdering::Acquire));
        assert_eq!(WAIT_GUARD_ACTIVE_DEBUG_ID.load(AtomicOrdering::Acquire), 41);

        reset_wait_resume_test_state();
    }

    #[test]
    fn drop_skips_release_when_guard_lost_wait_resume_ownership() {
        let _lock = TEST_LOCK.lock();
        reset_wait_resume_test_state();
        WAIT_RESUME_SEQ.store(0x88, AtomicOrdering::Release);
        WAIT_RESUME_RSP.store(0x4321, AtomicOrdering::Release);
        WAIT_RESUME_RIP.store(0x8765, AtomicOrdering::Release);
        WAIT_RESUME_ACTIVE.store(true, AtomicOrdering::Release);

        let mut guard = StorageWaitGuard::new();
        guard.wait_active = true;
        let surviving_owner = guard.debug_id() + 1;
        WAIT_GUARD_ACTIVE_DEBUG_ID.store(surviving_owner, AtomicOrdering::Release);

        drop(guard);
        assert_eq!(WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire), 0x88);
        assert_eq!(WAIT_RESUME_RSP.load(AtomicOrdering::Acquire), 0x4321);
        assert_eq!(WAIT_RESUME_RIP.load(AtomicOrdering::Acquire), 0x8765);
        assert!(WAIT_RESUME_ACTIVE.load(AtomicOrdering::Acquire));
        assert_eq!(
            WAIT_GUARD_ACTIVE_DEBUG_ID.load(AtomicOrdering::Acquire),
            surviving_owner
        );

        reset_wait_resume_test_state();
    }
}
