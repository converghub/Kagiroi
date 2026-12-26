#[derive(Clone, Copy)]
pub(crate) struct ShellSubmitMeta {
    pub(crate) line_seq: u64,
    pub(crate) gate_unlocked: bool,
    pub(crate) bootstrap_phase: StorageBootstrapPhase,
    pub(crate) bootstrap_pending: bool,
    pub(crate) pending_seq: u64,
    pub(crate) deferred_len: usize,
    pub(crate) enter_backlog_len: usize,
    pub(crate) key_backlog: usize,
    pub(crate) line_len: usize,
    pub(crate) tsc_enter: u64,
    pub(crate) ring_read: u32,
    pub(crate) ring_write: u32,
    pub(crate) ring_bound: bool,
}

pub(crate) fn log_line_buffer_state(label: &str, buf: &[char], len: usize, cursor: usize) {
    if !crate::SHELL_TRACE_ENABLED {
        let _ = (label, buf, len, cursor);
        return;
    }
    let sample = LINEBUF_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
    let bounded = &buf[..len.min(buf.len())];
    if let Some(redacted) = crate::shell::commands::shell_command_redaction_text(bounded) {
        crate::serial_println!(
            "[FSDBG] linebuf state label={} sample={} len={} cursor={} text=\"{}\"",
            label,
            sample + 1,
            len,
            cursor,
            redacted
        );
        return;
    }
    let preview: String = bounded.iter().collect();
    crate::serial_println!(
        "[FSDBG] linebuf state label={} sample={} len={} cursor={} text=\"{}\"",
        label,
        sample + 1,
        len,
        cursor,
        preview
    );
    let mut hex = String::new();
    for ch in bounded {
        let _ = core::fmt::Write::write_fmt(&mut hex, format_args!("{:02x} ", *ch as u32));
    }
    crate::serial_println!(
        "[FSDBG] linebuf hex label={} sample={} len={} bytes=\"{}\"",
        label,
        sample + 1,
        len,
        hex.trim_end()
    );
}

pub(crate) fn should_log_loop_sample(sample: usize, limit: usize) -> bool {
    sample < limit || sample.is_power_of_two()
}

#[inline]
pub(crate) fn cpuid(eax_in: u32, ecx_in: u32) -> (u32, u32, u32, u32) {
    #[cfg(target_arch = "x86_64")]
    {
        let eax: u32;
        let ebx: u32;
        let ecx: u32;
        let edx: u32;
        unsafe {
            core::arch::asm!(
                "mov {tmp:r}, rbx",
                "cpuid",
                "xchg {tmp:r}, rbx",
                tmp = out(reg) ebx,
                inout("eax") eax_in => eax,
                inout("ecx") ecx_in => ecx,
                out("edx") edx,
            );
        }
        return (eax, ebx, ecx, edx);
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        (0, 0, 0, 0)
    }
}

pub(crate) fn detect_tsc_mhz() -> Option<u32> {
    #[cfg(target_arch = "aarch64")]
    {
        let mut hz: u64 = 0;
        unsafe {
            core::arch::asm!(
                "mrs {val}, cntfrq_el0",
                val = out(reg) hz,
                options(nomem, nostack)
            );
        }
        if hz == 0 {
            return None;
        }
        let mhz = (hz + 500_000).saturating_div(1_000_000) as u32;
        if mhz == 0 { None } else { Some(mhz) }
    }
    #[cfg(target_arch = "x86_64")]
    {
        let (max_leaf, _, _, _) = cpuid(0, 0);
        if max_leaf >= 0x15 {
            let (denom, numer, crystal_hz, _) = cpuid(0x15, 0);
            if denom != 0 && numer != 0 && crystal_hz != 0 {
                let hz = (crystal_hz as u64)
                    .saturating_mul(numer as u64)
                    .saturating_div(denom as u64);
                let mhz = hz.saturating_div(1_000_000) as u32;
                if mhz >= 100 && mhz <= 10_000 {
                    return Some(mhz);
                }
            }
        }
        if max_leaf >= 0x16 {
            let (base_mhz, _, _, _) = cpuid(0x16, 0);
            if base_mhz >= 100 && base_mhz <= 10_000 {
                return Some(base_mhz);
            }
        }
        None
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        None
    }
}

pub(crate) fn init_hud_tsc_hz_hint() {
    if let Some(mhz) = detect_tsc_mhz() {
        drivers::framebuffer::hud_set_tsc_mhz(mhz);
        #[cfg(target_arch = "aarch64")]
        crate::serial_println!("[HUD] tsc_mhz set via cntfrq mhz={}", mhz);
        #[cfg(target_arch = "x86_64")]
        crate::serial_println!("[HUD] tsc_mhz set via cpuid mhz={}", mhz);
        HUD_TSC_HINT_MHZ.store(mhz, AtomicOrdering::Release);
        HUD_TSC_CPUID_SET.store(true, AtomicOrdering::Release);
    } else {
        crate::serial_println!("[HUD] tsc_mhz keep default (cpuid unavailable)");
    }
}

pub(crate) static HUD_TSC_CPUID_SET: AtomicBool = AtomicBool::new(false);
pub(crate) static HUD_TSC_HINT_MHZ: AtomicU32 = AtomicU32::new(0);
pub(crate) static HUD_TSC_CALIB_DONE: AtomicBool = AtomicBool::new(false);
pub(crate) static HUD_TSC_TELEM_MISSING_LOG: AtomicBool = AtomicBool::new(false);
pub(crate) static HUD_TSC_PACER_FALLBACK_LOG: AtomicBool = AtomicBool::new(false);
pub(crate) static HUD_TSC_FORCE_UNRELIABLE: AtomicBool = AtomicBool::new(false);

#[inline(always)]
pub(crate) fn hud_tsc_reliable() -> bool {
    if HUD_TSC_FORCE_UNRELIABLE.load(AtomicOrdering::Acquire) {
        return false;
    }
    HUD_TSC_CPUID_SET.load(AtomicOrdering::Acquire)
        || HUD_TSC_CALIB_DONE.load(AtomicOrdering::Acquire)
}

pub(crate) fn try_calibrate_tsc_from_sched() {
    if HUD_TSC_CALIB_DONE.load(AtomicOrdering::Acquire) {
        return;
    }
    let Some(tel) = ioos::sched::telemetry_snapshot() else {
        if !HUD_TSC_TELEM_MISSING_LOG.swap(true, AtomicOrdering::Relaxed) {
            crate::serial_println!("[HUD] tsc_mhz calib skipped (telemetry unavailable)");
        }
        return;
    };
    let ticks = tel.scheduler_ticks;
    if ticks == 0 {
        return;
    }
    let cpuid_set = HUD_TSC_CPUID_SET.load(AtomicOrdering::Acquire);
    let min_ticks = if cpuid_set { 16 } else { 32 };
    unsafe {
        let calib = &mut display_state_mut().hud_tsc_calib;
        if !calib.armed {
            calib.armed = true;
            calib.start_ticks = ticks;
            calib.start_tsc = read_tsc();
            return;
        }
        let delta_ticks = ticks.wrapping_sub(calib.start_ticks);
        if delta_ticks < min_ticks {
            return;
        }
        let delta_tsc = read_tsc().wrapping_sub(calib.start_tsc);
        if delta_tsc == 0 {
            return;
        }
        let hz = delta_tsc
            .saturating_mul(100)
            .saturating_div(delta_ticks.max(1));
        let mhz = (hz / 1_000_000).clamp(100, 10_000);
        let hint_mhz = HUD_TSC_HINT_MHZ.load(AtomicOrdering::Acquire) as u64;
        let default_mhz = (drivers::framebuffer::hud_tsc_hz().saturating_div(1_000_000)).max(1);
        let baseline_mhz = if hint_mhz >= 100 {
            hint_mhz
        } else {
            default_mhz
        };
        let diff = mhz.abs_diff(baseline_mhz);
        let diff_pct = diff.saturating_mul(100) / baseline_mhz.max(1);
        let mut override_hint = true;
        let mut accept_calib = true;
        if cpuid_set {
            if hint_mhz >= 100 {
                if diff_pct <= 15 {
                    override_hint = false;
                    accept_calib = false;
                }
            } else if diff_pct > 30 {
                accept_calib = false;
            }
        }
        if accept_calib {
            drivers::framebuffer::hud_set_tsc_mhz(mhz as u32);
            crate::serial_println!(
                "[HUD] tsc_mhz calibrated via sched ticks mhz={} ticks={} hint={} baseline={} diff_pct={} cpuid={} override=1",
                mhz,
                delta_ticks,
                hint_mhz,
                baseline_mhz,
                diff_pct,
                cpuid_set as u8
            );
        } else if override_hint {
            crate::serial_println!(
                "[HUD] tsc_mhz calib ignored mhz={} ticks={} hint={} baseline={} diff_pct={} cpuid={}",
                mhz,
                delta_ticks,
                hint_mhz,
                baseline_mhz,
                diff_pct,
                cpuid_set as u8
            );
        } else {
            crate::serial_println!(
                "[HUD] tsc_mhz cpuid ok mhz={} ticks={} hint={} cpuid=1 override=0",
                mhz,
                delta_ticks,
                hint_mhz
            );
        }
        let now_ms = crate::orchestrator::monotonic_ms();
        MAIN_LOOP_LAST_MS.store(now_ms, AtomicOrdering::Relaxed);
        PROMPT_REFRESH_MS.store(now_ms, AtomicOrdering::Relaxed);
        HUD_TSC_CALIB_DONE.store(true, AtomicOrdering::Release);
    }
}

#[inline(always)]
pub(crate) fn read_tsc() -> u64 {
    #[cfg(target_arch = "x86_64")]
    {
        let mut hi: u32;
        let mut lo: u32;
        unsafe {
            core::arch::asm!(
                "rdtsc",
                out("edx") hi,
                out("eax") lo,
                options(nomem, nostack, preserves_flags)
            );
        }
        ((hi as u64) << 32) | (lo as u64)
    }
    #[cfg(target_arch = "aarch64")]
    {
        ui_runtime::rdtsc()
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        0
    }
}

pub(crate) fn log_shell_loop_snapshot(sample: usize, pending_storage_bootstrap: bool) {
    let ctx_snapshot = {
        if let Some(ctx) = STORAGE_BOOTSTRAP_CTX.try_lock() {
            (ctx.phase, ctx.pending_seq_value())
        } else {
            (StorageBootstrapPhase::Idle, 0)
        }
    };
    record_shell_loop_phase(ctx_snapshot.0);
    if !crate::SHELL_TRACE_ENABLED {
        let _ = (sample, pending_storage_bootstrap);
        return;
    }
    if !should_log_loop_sample(sample, KEY_LOOP_LOG_LIMIT) {
        return;
    }
    let gate_unlocked = gate_is_open();
    let queue_len = DEFERRED_COMMAND_QUEUE.lock().len();
    let rt = ui_runtime::snapshot();
    let ring = drivers::keyboard::ring_backlog_snapshot();
    crate::serial_println!(
        "[FSDBG] shell loop snapshot sample={} pending={} ping_flag={} gate={} queue_len={} phase={:?} seq=0x{:016x} input(enq={} drop={} drain={} len={}) render(len={} pending={}) ring(pend={} read=0x{:08x} write=0x{:08x} bound={})",
        sample + 1,
        pending_storage_bootstrap as u8,
        storage_bootstrap_flag() as u8,
        gate_unlocked as u8,
        queue_len,
        ctx_snapshot.0,
        ctx_snapshot.1,
        rt.input_enq,
        rt.input_drop,
        rt.input_drain,
        rt.input_len,
        rt.render_len,
        rt.render_pending as u8,
        ring.pending,
        ring.read,
        ring.write,
        ring.bound as u8
    );
}

pub(crate) fn record_shell_loop_phase(phase: StorageBootstrapPhase) {
    let phase_u8 = storage_bootstrap::storage_phase_tag(phase);
    let prev = LAST_SHELL_LOOP_PHASE.swap(phase_u8, AtomicOrdering::AcqRel);
    let tsc = read_tsc();
    LAST_SHELL_LOOP_TSC.store(tsc, AtomicOrdering::Release);
    if prev != phase_u8 && crate::SHELL_TRACE_ENABLED {
        let sample = SHELL_LOOP_PHASE_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
        if sample < 64 {
            let prev_phase = if prev == u8::MAX {
                None
            } else {
                Some(StorageBootstrapPhase::from_u8(prev))
            };
            crate::serial_println!(
                "[FSDBG] shell loop phase transition prev={:?} next={:?} tsc=0x{:016x}",
                prev_phase,
                phase,
                tsc
            );
        }
    }
}

pub(crate) const EXPECTED_TELEMETRY_VERSION: u32 = 2;
pub(crate) static LAST_TELEMETRY_VERSION: AtomicU32 = AtomicU32::new(0);

pub(crate) fn ensure_resume_stack_base() -> usize {
    let existing = RESUME_STACK_BASE_USIZE.load(Ordering::Acquire);
    if existing != 0 {
        return existing;
    }

    #[cfg(target_arch = "aarch64")]
    {
        // aarch64/HVF では MAP_FIXED + guard の再マップが不安定なため、
        // 静的スタックを用意して安定化する。
        #[repr(align(16))]
        struct ResumeStack([u8; RESUME_STACK_SIZE]);
        static mut RESUME_STACK: ResumeStack = ResumeStack([0; RESUME_STACK_SIZE]);
        let map_res = unsafe { &RESUME_STACK as *const _ as usize };
        match RESUME_STACK_BASE_USIZE.compare_exchange(
            0,
            map_res,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => map_res,
            Err(existing) => existing,
        }
    }

    #[cfg(not(target_arch = "aarch64"))]
    {
        let prot_none = MmapProt::empty().to_raw();
        let flags_anon = (MmapFlags::PRIVATE | MmapFlags::ANONYMOUS).to_raw();
        let total = RESUME_STACK_TOTAL;
        let map_res = shell_pt_host::sys_mmap(0, total, prot_none, flags_anon, -1, 0)
            .expect("mmap resume stack (guard) failed");

        let guard_base = map_res;
        let usable_base = map_res + RESUME_STACK_GUARD;
        let prot_rw = (MmapProt::READ | MmapProt::WRITE).to_raw();
        let flags_fixed = (MmapFlags::PRIVATE | MmapFlags::ANONYMOUS | MmapFlags::FIXED).to_raw();

        // guard帯＋可用領域を個別マップに分割（MAP_FIXEDが既存領域と競合しないよう、先に全域を解放）
        let _ = shell_pt_host::sys_munmap(guard_base, total);

        shell_pt_host::sys_mmap(
            guard_base,
            RESUME_STACK_GUARD,
            prot_none,
            flags_fixed,
            -1,
            0,
        )
        .expect("mmap resume stack (guard remap) failed");

        let map_fixed =
            shell_pt_host::sys_mmap(usable_base, RESUME_STACK_SIZE, prot_rw, flags_fixed, -1, 0)
                .expect("mmap resume stack (usable) failed");

        // 競合時は先着を優先
        return match RESUME_STACK_BASE_USIZE.compare_exchange(
            0,
            map_fixed,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => map_fixed,
            Err(existing) => {
                let _ = shell_pt_host::sys_munmap(map_res, RESUME_STACK_TOTAL);
                existing
            }
        };
    }
}

pub(crate) fn resume_stack_top() -> usize {
    ensure_resume_stack_base() + RESUME_STACK_SIZE
}

pub(crate) static LAST_SPAWN_FS_NS: AtomicU32 = AtomicU32::new(0);

pub(crate) fn shell_storage_log(
    event: &str,
    build: impl FnOnce(&mut storage_log::StorageLogBuilder),
) {
    if !crate::SHELL_TRACE_ENABLED {
        let _ = event;
        return;
    }
    let msg = storage_log::format_storage_log(storage_log::COMPONENT_DISPLAYOS, event, build);
    crate::serial_println!("{}", msg);
}

mod spec_hash_generated {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../gen/kernel_spec_hash.rs"
    ));
}

pub(crate) fn init_pf_demo_region() {
    crate::serial_println!("[BOOTCHK] init_pf_demo_region enter");
    use pfault::RegisterError;
    match pfault::register_demand_zero_region(PF_DEMO_BASE, PF_DEMO_LEN, PagePerm::R | PagePerm::W)
    {
        Ok(()) => {
            let _ = shell_pt_host::sys_munmap(PF_DEMO_BASE, PF_DEMO_LEN);
            crate::serial_println!(
                "[PF][demo] registered base=0x{:x} len={}KiB",
                PF_DEMO_BASE,
                PF_DEMO_LEN / 1024
            );
        }
        Err(RegisterError::Overlap) => {
            crate::serial_println!("[PF][demo] region overlap detected; keeping existing mapping");
        }
        Err(RegisterError::NoSlot) => {
            crate::serial_println!("[PF][demo] no slot available for demand-zero region");
        }
        Err(RegisterError::InvalidLength) => {
            crate::serial_println!("[PF][demo] invalid region length");
        }
    }
    crate::serial_println!("[BOOTCHK] init_pf_demo_region exit");
}

use kagiroi_compat_rt as shell_pt_host;
