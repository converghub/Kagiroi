use crate::*;
use kagiroi_compat_rt as lc_boot_init;

fn bootchk_ring_fail(
    id: &'static str,
    reason: &'static str,
    meta: abi::bootchk::BootchkRingMeta,
) -> ! {
    crate::serial_println!("{}", abi::bootchk::BootchkRingError { id, reason, meta });
    let _ = crate::syscall::exo_abort();
    loop {
        core::hint::spin_loop();
    }
}

pub(crate) extern "C" fn resume_point() -> ! {
    crate::runtime::progress::clear_reentry_guard("resume_point");
    let sample = RESUME_POINT_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
    if sample < 16 {
        let ctx_snapshot = {
            let ctx = STORAGE_BOOTSTRAP_CTX.lock();
            (ctx.phase, ctx.pending_seq_value())
        };
        crate::serial_println!(
            "[FSDBG] resume_point iter={} flag={} ctx_phase={:?} ctx_pending_seq=0x{:016x}",
            sample + 1,
            storage_bootstrap_flag() as u8,
            ctx_snapshot.0,
            ctx_snapshot.1
        );
    }
    let log_failures = storage_client::log_failure_count();
    crate::serial_println!(
        "[FSDBG] resume_point failures_total={} pending_seq_snapshot=0x{:016x}",
        log_failures,
        {
            let ctx = STORAGE_BOOTSTRAP_CTX.lock();
            ctx.pending_seq_value()
        }
    );
    crate::serial_println!(
        "[RESUME][DOS] tag=resume_point entry=0x{:x} sp=0x{:x}",
        resume_point as *const () as usize,
        resume_stack_top()
    );
    let resume_route_serial = option_env!("KAGIROI_RESUME_ROUTE_SERIAL")
        .map(|v| {
            let v = v.trim();
            v.eq_ignore_ascii_case("1")
                || v.eq_ignore_ascii_case("on")
                || v.eq_ignore_ascii_case("true")
                || v.eq_ignore_ascii_case("yes")
        })
        .unwrap_or(false);
    let resume_prev_ring = drivers::framebuffer::hud_route_is_ring();
    let mut resume_route_reset = false;
    if resume_route_serial && resume_prev_ring {
        let _ = syscall::sys_route_set(0);
        drivers::framebuffer::hud_set_route_ring(false);
        resume_route_reset = true;
    }
    crate::serial_println!("[RESUME][DOS] dispatch storage completions (if any)");
    storage_client::resume_dispatch();

    // DisplayOS では resume 点で bootstrap を保持せず、Orchestrator 側へ委譲する。
    crate::orchestrator::orchestrator_autobootstrap_storage(orchestrator::monotonic_ms());
    if resume_route_reset {
        let _ = syscall::sys_route_set(1);
        drivers::framebuffer::hud_set_route_ring(true);
    }

    let preempted = drain_preempted_events(1);
    stdout_ring::init_and_bind();

    if preempted.is_empty() {
        drivers::framebuffer::draw_status("[FB] child exited");
    } else {
        drivers::framebuffer::draw_status("[SCHED] quantum preempt");
    }
    drivers::framebuffer::draw_pixel(0, 0, [0, 255, 0]);

    crate::serial_println!("[SCHED] resume: return shell");
    displayos_main_loop()
}

// 軽量な復帰点: 入力系やリングの再バインドを行わず、即座にUIループへ復帰する
pub(crate) extern "C" fn resume_quick() -> ! {
    crate::runtime::progress::clear_reentry_guard("resume_quick");
    let sample = RESUME_QUICK_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
    if sample < 16 {
        let ctx_snapshot = {
            if let Some(ctx) = STORAGE_BOOTSTRAP_CTX.try_lock() {
                (ctx.phase, ctx.pending_seq_value())
            } else {
                crate::serial_println!("[FSDBG] resume_quick ctx lock busy (iter log)");
                (StorageBootstrapPhase::Idle, 0)
            }
        };
        crate::serial_println!(
            "[FSDBG] resume_quick iter={} flag={} ctx_phase={:?} ctx_pending_seq=0x{:016x}",
            sample + 1,
            storage_bootstrap_flag() as u8,
            ctx_snapshot.0,
            ctx_snapshot.1
        );
    }
    let log_failures = storage_client::log_failure_count();
    crate::serial_println!(
        "[FSDBG] resume_quick failures_total={} pending_seq_snapshot=0x{:016x}",
        log_failures,
        {
            if let Some(ctx) = STORAGE_BOOTSTRAP_CTX.try_lock() {
                ctx.pending_seq_value()
            } else {
                crate::serial_println!("[FSDBG] resume_quick ctx lock busy (failures snapshot)");
                0
            }
        }
    );
    crate::serial_println!(
        "[RESUME][DOS] tag=resume_quick entry=0x{:x} sp=0x{:x}",
        resume_quick as *const () as usize,
        resume_stack_top()
    );
    // ルートは変更しない（子の出力はリング/シリアルに流れ続ける）
    // 画面側は最低限のHUD更新だけ要求して戻る
    ui::compositor::mark_dirty();
    drivers::framebuffer::hud_render();
    // SURF v2 が動いている場合は、handoff 直後に必ずリングをドレインする
    ui::surfv2::tick();
    if STORAGE_BOOTSTRAP_CTX.try_lock().is_none() {
        crate::serial_println!("[FSDBG] resume_quick ctx lock busy (identify cache skip)");
    }
    // DisplayOS では resume_quick で identify 完了処理を直接進めず、
    // bootstrap 要求だけ立てて Storage 側へ委譲する。
    if storage_client::completion_cache_peek_seq().unwrap_or(0) != 0 {
        crate::orchestrator::orchestrator_autobootstrap_storage(orchestrator::monotonic_ms());
    }
    displayos_main_loop()
}

#[repr(align(16))]
struct PgfaultUpcallStack([u8; 8192]);

static mut PGFAULT_UPCALL_STACK: PgfaultUpcallStack = PgfaultUpcallStack([0; 8192]);
static PGFAULT_UPCALL_ENABLED: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);
const DISPLAY_PENDING: u8 = 0;
const BOOTSTRAP_RUNNING: u8 = 1;
const STORAGE_PENDING: u8 = 2;
const BOOTSTRAP_DONE: u8 = 3;
static POST_INTERACTIVE_BOOTSTRAP: core::sync::atomic::AtomicU8 =
    core::sync::atomic::AtomicU8::new(DISPLAY_PENDING);
#[cfg(not(feature = "gio-proxy-diagnostic"))]
const POST_INTERACTIVE_SKIP_VIRTIO_PROBE: bool =
    option_env!("KAGIROI_BOOT_SKIP_VIRTIO_PROBE").is_some();
#[cfg(not(feature = "gio-proxy-diagnostic"))]
const POST_INTERACTIVE_SKIP_VIRTIO_INPUT: bool =
    option_env!("KAGIROI_BOOT_SKIP_VIRTIO_INPUT").is_some();

/// The handler page faults of this program go to; 0 before there is one.
static PGFAULT_HANDLER: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// Page faults go to this version's handler from now on.
fn take_page_faults() {
    let handler = user_pgfault_handler as *const () as usize;
    let (stack_top, stack_len) = unsafe {
        let base = PGFAULT_UPCALL_STACK.0.as_ptr() as usize;
        let length = PGFAULT_UPCALL_STACK.0.len();
        (base + length, length)
    };
    let cfg = abi::pgfault::ExoPgfaultConfigV1 {
        version: abi::pgfault::PGFAULT_CONFIG_VERSION_V1,
        flags: abi::pgfault::PGFAULT_FLAG_NONE,
        handler: handler as u64,
        stack_top: stack_top as u64,
        reserved: [0; 2],
    };
    ioos::proc::register_fork_pgfault(handler, stack_top, stack_len);
    PGFAULT_HANDLER.store(handler, AtomicOrdering::Release);
    match lc_boot_init::sys_exo_set_pgfault_v1(&cfg) {
        Ok(true) => {
            PGFAULT_UPCALL_ENABLED.store(true, AtomicOrdering::Release);
            crate::serial_println!(
                "[BOOTCHK] sys_exo_set_pgfault_v1 ok handler=0x{:x} stack=0x{:x}",
                cfg.handler,
                cfg.stack_top
            );
        }
        Ok(false) => {
            lc_boot_init::sys_exo_set_pgfault(handler);
            crate::serial_println!("[BOOTCHK] sys_exo_set_pgfault fallback ok");
        }
        Err(err) => {
            crate::serial_println!(
                "[BOOTCHK] sys_exo_set_pgfault_v1 err={:?} (fallback skip)",
                err
            );
        }
    }
}

/// The handler of another version of this code would use its own idea of the
/// statics (`runtime::loop::live`).
#[cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    not(feature = "resident-images")
))]
pub(crate) fn take_over_page_faults() {
    let known = PGFAULT_HANDLER.load(AtomicOrdering::Acquire);
    if known != 0 && known != user_pgfault_handler as *const () as usize {
        take_page_faults();
    }
}

fn drive_post_interactive_system_init() {
    // Shell を先に立ち上げ、重い libOS 初期化は interactive 到達後にまとめて実行する。
    take_page_faults();

    stdout_ring::init_and_bind();
    crate::serial_println!(
        "[BOOTCHK] after stdout_ring::init_and_bind ready={}",
        stdout_ring::is_ready() as u8
    );
    {
        let hdr = unsafe { &stdout_ring::STDOUT_RING.hdr };
        if hdr.magic != stdout_ring::STDOUT_RING_MAGIC
            || hdr.ver != stdout_ring::STDOUT_RING_VER
            || hdr.size == 0
        {
            let (base_uva, _) = stdout_ring::uva_and_total_len();
            let meta = abi::bootchk::BootchkRingMeta {
                base_uva: base_uva as u64,
                base_kva: 0,
                magic: hdr.magic as u64,
                version: hdr.ver as u32,
                entry_count: hdr.size,
                stride: 1,
                head: hdr.cons.load(AtomicOrdering::Acquire),
                tail: hdr.prod.load(AtomicOrdering::Acquire),
                seq: 0,
                latch: 0,
                canary_hdr: 0,
                canary_tail: 0,
                owner_pid: crate::DISPLAYOS_PID,
                expected_magic: stdout_ring::STDOUT_RING_MAGIC as u64,
                expected_version: stdout_ring::STDOUT_RING_VER as u32,
                expected_count: hdr.size,
                expected_stride: 1,
                head_status: 0,
                tail_status: 0,
            };
            bootchk_ring_fail("stdout_ring", "header", meta);
        }
    }

    logsink::register_and_bind();
    crate::serial_println!("[BOOTCHK] after logsink::register_and_bind");

    libos_common::telemetry_ring::diag_flags_mark(
        libos_common::telemetry_ring::DIAG_FLAG_BOOTCHK_LIBOS_EARLY,
    );
    crate::serial_println!(
        "{}",
        abi::bootchk::BootchkOk {
            phase: "libos-early",
            mask: abi::bootchk::BOOTCHK_MASK_RING | abi::bootchk::BOOTCHK_MASK_LIBOS
        }
    );

    let resume_base = ensure_resume_stack_base();
    crate::serial_println!(
        "[BOOTCHK] after ensure_resume_stack_base base=0x{:x}",
        resume_base
    );
    {
        let ret_addr = resume_point as *const () as usize;
        let resume_sp = resume_stack_top();
        match exo_set_resume_with_context(ret_addr, resume_sp, ResumeContext::DisplayOs) {
            Ok(()) => {
                crate::serial_println!(
                    "[BOOTCHK] exo_set_resume(DisplayOS) ok entry=0x{:x} sp=0x{:x}",
                    ret_addr,
                    resume_sp
                );
            }
            Err(err) => {
                crate::serial_println!(
                    "[BOOTCHK] exo_set_resume(DisplayOS) err={:?} entry=0x{:x} sp=0x{:x}",
                    err,
                    ret_addr,
                    resume_sp
                );
            }
        }
    }

    init_pf_demo_region();
    crate::serial_println!("[BOOTCHK] after init_pf_demo_region");
    crate::pager::init_tracker();
    lc_boot_init::ipc_init();
    ioos::proc::register_fork_hook();
    #[cfg(target_arch = "x86_64")]
    {
        influence_selftest();
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        crate::serial_println!("[BOOTCHK] influence selftest skipped (arch unsupported)");
    }
    #[cfg(target_arch = "x86_64")]
    {
        map_protect_selftest();
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        crate::serial_println!("[BOOTCHK] map_protect selftest skipped (arch unsupported)");
    }
    xchan_selftest();
}

fn publish_display_core_spawn_mark() {
    if !crate::orchestrator::spawn::spawn_enqueue_control_mark_spawned(
        crate::orchestrator::ORCH_NODE_DISPLAY_CORE,
        crate::DISPLAYOS_PID,
        "boot_display_core",
    ) {
        crate::serial_println!(
            "[ORCH][SPAWN] control enqueue failed node={} pid={} source=boot_display_core",
            crate::orchestrator::ORCH_NODE_DISPLAY_CORE,
            crate::DISPLAYOS_PID
        );
    }
}

fn draw_startup_splash() {
    if framebuffer::fb_base_uva().is_none() {
        return;
    }
    framebuffer::draw_text_px(16, 16, "Kagiroi DisplayOS BOOT fb", [0x4D, 0xD7, 0xE6]);
    framebuffer::draw_text_px(16, 32, "startup phase: framebuffer", [0xE8, 0xF0, 0xFA]);
    let now_ms = crate::orchestrator::monotonic_ms();
    ui::startup_phase::mark_phase(ui::startup_phase::PHASE_FIRST_PAINT, now_ms);
    crate::serial_println!("[DISPLAYOS] startup splash drawn now_ms={}", now_ms);
}

pub(crate) fn drive_post_interactive_bootstrap_once(_now_ms: u64) {
    // Both loop entry and loop tail can drive bootstrap. Claim each stage
    // before entering a driver so a reentry cannot repeat device setup.
    let stage = POST_INTERACTIVE_BOOTSTRAP.load(AtomicOrdering::Acquire);
    if !matches!(stage, DISPLAY_PENDING | STORAGE_PENDING)
        || !crate::runtime::tasks::interactive_ready()
        || POST_INTERACTIVE_BOOTSTRAP
            .compare_exchange(
                stage,
                BOOTSTRAP_RUNNING,
                AtomicOrdering::AcqRel,
                AtomicOrdering::Acquire,
            )
            .is_err()
    {
        return;
    }

    if stage == DISPLAY_PENDING {
        let now_ms = crate::orchestrator::monotonic_ms();
        crate::serial_println!("[DISPLAYOS] deferred bootstrap begin now_ms={}", now_ms);
        ui::startup_phase::mark_phase(ui::startup_phase::PHASE_SYSTEM_INIT, now_ms);
        drive_post_interactive_system_init();

        #[cfg(not(feature = "gio-proxy-diagnostic"))]
        {
            let boot_info_ptr = unsafe { display_state_ref().boot_info_ptr };
            // Input owns the IRQ that graphics borrows. Both devices obtain
            // their transport from BootInfo independently of the block probe.
            ui::startup_phase::set_bootstrap_step_index(1);
            if POST_INTERACTIVE_SKIP_VIRTIO_INPUT {
                crate::serial_println!(
                    "[BOOTCHK] virtio input init skipped by KAGIROI_BOOT_SKIP_VIRTIO_INPUT"
                );
            } else {
                drivers::virtio_input::init(boot_info_ptr);
                crate::trace::klog2::emit_input_device_ready(abi::input::INPUT_KIND_POINTER, 2);
                crate::serial_println!("[BOOTCHK] virtio input init done");
            }
            ui::startup_phase::mark_phase(
                ui::startup_phase::PHASE_INPUT_READY,
                crate::orchestrator::monotonic_ms(),
            );
            ui::startup_phase::set_bootstrap_step_index(2);
            ui::compositor::init_renderer(boot_info_ptr);
            ui::startup_phase::mark_phase(
                ui::startup_phase::PHASE_GPU_READY,
                crate::orchestrator::monotonic_ms(),
            );
            crate::serial_println!("[BOOTCHK] renderer init done");
            ui::compositor::mark_dirty_tag("startup-gpu-ready");
            ui::runtime::request_render(ui::runtime::RenderRequest::dirty("startup-gpu-ready"));
            // Give the first desktop update the normal one-frame admission
            // budget before Wayland and storage use the rest of this tick.
            #[cfg(not(feature = "mac-graphics-workload"))]
            crate::runtime::tasks::drain_render_pending_once("startup-gpu-ready");
        }

        #[cfg(feature = "gio-proxy-diagnostic")]
        {
            ui::compositor::mark_dirty_tag("startup-system-init");
            ui::runtime::request_render(ui::runtime::RenderRequest::dirty("startup-system-init"));
        }
        POST_INTERACTIVE_BOOTSTRAP.store(STORAGE_PENDING, AtomicOrdering::Release);
        return;
    }

    #[cfg(not(feature = "gio-proxy-diagnostic"))]
    {
        ui::startup_phase::set_bootstrap_step_index(3);
        crate::serial_println!("[BOOTCHK] virtio probe begin");
        if POST_INTERACTIVE_SKIP_VIRTIO_PROBE {
            crate::serial_println!(
                "[BOOTCHK] virtio probe skipped by KAGIROI_BOOT_SKIP_VIRTIO_PROBE"
            );
        } else {
            drivers::virtio::probe(unsafe { display_state_ref().boot_info_ptr });
        }
        crate::serial_println!("[BOOTCHK] virtio probe done");
        ui::startup_phase::set_bootstrap_step_index(4);

        let debug_route_serial = option_env!("KAGIROI_DEBUG_ROUTE_SERIAL")
            .map(|v| {
                let v = v.trim();
                v.eq_ignore_ascii_case("1")
                    || v.eq_ignore_ascii_case("on")
                    || v.eq_ignore_ascii_case("true")
                    || v.eq_ignore_ascii_case("yes")
            })
            .unwrap_or(false);
        if debug_route_serial {
            let _ = lc_boot_init::sys_route_set(0);
            drivers::framebuffer::hud_set_route_ring(false);
            crate::serial_println!("[DISPLAYOS] debug route: serial");
        }

        crate::gsp::init();
        crate::serial_println!("[BOOTCHK] gsp init done");

        if STORAGE_BOOT_EAGER {
            let flavor_present = namespace_registry::contains_flavor(LibOsFlavor::Storage);
            let pending_pre = crate::orchestrator::spawn::spawn_pending_storage();
            crate::serial_println!(
                "[DISPLAYOS] storage boot hook enter present={} pending_pre={}",
                flavor_present as u8,
                pending_pre as u8
            );
            crate::orchestrator::orchestrator_autobootstrap_storage(orchestrator::monotonic_ms());
            crate::serial_println!(
                "[DISPLAYOS] storage boot hook exit spawned={} pending_flag={}",
                crate::orchestrator::spawn::spawn_pending_storage() as u8,
                storage_bootstrap_flag() as u8
            );
            crate::serial_println!("[BOOTCHK] after storage hook");
        } else {
            let kicked = crate::storage_auto_bootstrap_kick("post_interactive_bootstrap");
            ui::startup_phase::mark_phase(
                ui::startup_phase::PHASE_STORAGE_QUEUED,
                crate::orchestrator::monotonic_ms(),
            );
            crate::serial_println!(
                "[DISPLAYOS] storage boot hook deferred kick={} auto={} mounted={}",
                kicked as u8,
                crate::storage_auto_bootstrap_enabled() as u8,
                crate::storage_is_global_logfs_mounted() as u8
            );
        }
    }

    #[cfg(feature = "gio-proxy-diagnostic")]
    {
        crate::serial_println!("[DISPLAYOS] hardware bootstrap outside selected resource policy");
    }

    ui::startup_phase::mark_phase(
        ui::startup_phase::PHASE_READY,
        crate::orchestrator::monotonic_ms(),
    );
    ui::startup_phase::set_bootstrap_step_index(5);
    POST_INTERACTIVE_BOOTSTRAP.store(BOOTSTRAP_DONE, AtomicOrdering::Release);
    ui::compositor::mark_dirty_tag("startup-ready");
    ui::runtime::request_render(ui::runtime::RenderRequest::dirty("startup-ready"));
    crate::serial_println!(
        "[DISPLAYOS] deferred bootstrap end now_ms={}",
        crate::orchestrator::monotonic_ms()
    );
}

fn pgfault_return_or_abort() -> ! {
    if let Err(err) = lc_boot_init::sys_exo_pgfault_return() {
        crate::serial_println!("[PF][upcall] return failed err={:?}", err);
        let _ = lc_boot_init::exo_abort();
    }
    loop {
        core::hint::spin_loop();
    }
}

// ユーザページフォルトハンドラ（extern "C" 関数ポインタ）
extern "C" fn user_pgfault_handler(addr: u64, code: u64) {
    // NOTE: On aarch64 the kernel passes the faulting ELR in x30 when delivering the pgfault upcall.
    // Capture it immediately before any Rust calls clobber the link register.
    #[cfg(target_arch = "aarch64")]
    let fault_elr: u64 = {
        let val: u64;
        unsafe {
            core::arch::asm!(
                "mov {out}, x30",
                out = out(reg) val,
                options(nostack, preserves_flags)
            );
        }
        val
    };
    #[cfg(not(target_arch = "aarch64"))]
    let fault_elr: u64 = 0;

    #[cfg(all(
        target_arch = "aarch64",
        target_os = "none",
        not(any(feature = "mac-graphics-workload", feature = "gio-proxy-diagnostic"))
    ))]
    if drivers::input::virtio_input::root_graphics_observation::recover_observer_read(addr, code) {
        pgfault_return_or_abort();
    }
    // カーソルガードのPFなら処理して継続
    if drivers::framebuffer::cursor_guard_handle_fault(addr) {
        pgfault_return_or_abort();
    }
    let code32 = code as u32;
    if ioos::cow::handle_fault(addr, code32) {
        pgfault_return_or_abort();
    }
    let cfg = crate::pager::PgfConfig::default();
    let result = crate::pager::handle_fault_with(addr, code32, cfg, |addr, code| {
        pfault::handle_user_fault(addr, code)
    });
    if result.action == crate::pager::PageFaultAction::SwappedIn {
        crate::serial_println!(
            "[PF][ring][swap] addr=0x{:x} code=0x{:x} status=recovered",
            addr,
            code32
        );
        drivers::framebuffer::hud_inc_pf();
        drivers::framebuffer::hud_render();
        pgfault_return_or_abort();
    }
    let handled = result.action == crate::pager::PageFaultAction::DemandZero;
    // Before anything is printed: the step that faulted may hold those locks.
    #[cfg(all(
        target_arch = "aarch64",
        target_os = "none",
        not(feature = "resident-images")
    ))]
    if !handled {
        crate::runtime::r#loop::live::abandon_at_fault(&format_args!(
            "読み書きできない場所 0x{addr:x} に触れた（{fault_elr:#x}）"
        ));
    }
    crate::serial_println!(
        "[PF][user] handled={} addr=0x{:x} code=0x{:x}",
        handled,
        addr,
        code32
    );
    if handled {
        if let Some(t) = result.info.telemetry {
            let stats = pfault::demand_zero_stats();
            crate::serial_println!(
                "[PF][ring][user] addr=0x{:x} code=0x{:x} pid_hint={} faults={} last=0x{:x}/0x{:x} status=auto",
                addr,
                code32,
                t.last_pid,
                stats.faults_served,
                t.last_addr,
                t.last_code
            );
        } else {
            crate::serial_println!(
                "[PF][ring] addr=0x{:x} code=0x{:x} telemetry=unavailable status=auto",
                addr,
                code32
            );
        }
        drivers::framebuffer::hud_inc_pf();
        drivers::framebuffer::hud_render();
        pgfault_return_or_abort();
    }
    crate::serial_println!(
        "[PF][ring] auto-handle failed addr=0x{:x} code=0x{:x}",
        addr,
        code32
    );
    // Log the faulting ELR on fatal faults to speed up root-causing.
    #[cfg(target_arch = "aarch64")]
    crate::serial_println!(
        "[PF][ring] fatal elr=0x{:x} addr=0x{:x} code=0x{:x}",
        fault_elr,
        addr,
        code32
    );
    // それ以外は従来通り（診断して終了）
    drivers::framebuffer::hud_inc_pf();
    drivers::framebuffer::hud_render();
    let mut buf = [0u8; 96];
    let msg = b"[DISPLAYOS] user PF: addr=0x";
    let mut n = 0;
    for &b in msg {
        buf[n] = b;
        n += 1;
    }
    for i in (0..16).rev() {
        let d = ((addr >> (i * 4)) & 0xF) as u8;
        buf[n] = b"0123456789ABCDEF"[d as usize];
        n += 1;
    }
    let tail = b" code=0x";
    for &b in tail {
        buf[n] = b;
        n += 1;
    }
    for i in (0..16).rev() {
        let d = ((code >> (i * 4)) & 0xF) as u8;
        buf[n] = b"0123456789ABCDEF"[d as usize];
        n += 1;
    }
    buf[n] = b'\n';
    n += 1;
    let _ = syscall::sys_write(STDOUT_FD, buf.as_ptr(), n);
    let _ = lc_boot_init::exo_abort();
    lc_boot_init::sys_exit(1)
}

#[unsafe(no_mangle)]
pub extern "C" fn _start(boot_info: *const BootInfo) -> ! {
    // 同一プロセス内で _start が再実行された場合は、再初期化せずに
    // 軽量復帰パスへ即座に戻る（画面全消去によるフリッカ防止）。
    if DISPLAYOS_INIT_ONCE.swap(true, AtomicOrdering::AcqRel) {
        crate::serial_println!("[FS] _start reentered; skip init");
        if crate::shell_once::ShellOnce::is_active() {
            crate::serial_println!("[FS] _start reenter shell active -> main_loop");
            displayos_main_loop();
        }
        // Shell がまだ未起動（初回起動前に reenter した）場合のみ通常ルートに戻す
        displayos_main_loop();
    }

    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    if !kagiroi_rt::service_heap::reserve_display_native_window(|base, len| {
        use libos_common::{MmapFlags, MmapProt};
        // A non-replacing, unpopulated native mmap holds the VA only.
        // Do not use MAP_FIXED: an existing owner must survive a conflict.
        lc_boot_init::sys_mmap(
            base,
            len,
            MmapProt::empty().to_raw(),
            (MmapFlags::PRIVATE | MmapFlags::ANONYMOUS).to_raw(),
            -1,
            0,
        )
        .ok()
    }) {
        let msg = b"[DISPLAYOS] cannot reserve the native DMA and heap address range\n";
        let _ = syscall::sys_write(STDOUT_FD, msg.as_ptr(), msg.len());
        lc_boot_init::sys_exit(1);
    }
    crate::trace::klog2::mark_display_entry(crate::ui::runtime::rdtsc());
    set_trace_hook(Some(logfs_trace));
    // Phase2: DisplayOS は Orchestrator を実行しない（gate は開放側へ倒す）
    crate::orchestrator::gate::gate_open();
    // BootInfo ポインタ検証（ユーザ空間アドレスか）
    // Every AArch64 initial service image has its kernel-sealed BootInfo at
    // this ABI address. Caller-saved registers after the first library call
    // are not an alternative source of boot capabilities.
    #[cfg(target_arch = "aarch64")]
    let bi = {
        let _ = boot_info;
        libos_common::bootinfo::BOOTINFO_UVA
    };
    #[cfg(not(target_arch = "aarch64"))]
    let mut bi = boot_info as usize;
    #[cfg(not(target_arch = "aarch64"))]
    {
        if bi != 0 {
            let align = core::mem::align_of::<BootInfo>();
            // A stale syscall return value (e.g. pid=2) may leak into x0.
            // Treat tiny/misaligned values as invalid and fall back to fixed BOOTINFO_UVA.
            if (bi & (align - 1)) != 0 || bi < 0x1_0000 {
                crate::serial_println!(
                    "[DISPLAYOS] ignore suspicious boot_info arg=0x{:x} align={}",
                    bi,
                    align
                );
                bi = 0;
            }
        }
        if bi == 0 {
            // フォールバック: RSI にも boot_info を複製しているので、読み取ってみる
            let mut rsi_val: usize = 0;
            unsafe {
                #[cfg(target_arch = "x86_64")]
                core::arch::asm!("mov {}, rsi", out(reg) rsi_val);
                // aarch64 では第1引数が x0。念のため x1 も確認する（将来の互換用）。
                #[cfg(target_arch = "aarch64")]
                core::arch::asm!("mov {}, x1", out(reg) rsi_val);
                #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
                {
                    rsi_val = 0;
                }
            }
            if rsi_val != 0 {
                let align = core::mem::align_of::<BootInfo>();
                if (rsi_val & (align - 1)) == 0 && rsi_val >= 0x1_0000 {
                    bi = rsi_val;
                } else {
                    crate::serial_println!(
                        "[DISPLAYOS] ignore suspicious boot_info x1/rsi=0x{:x} align={}",
                        rsi_val,
                        align
                    );
                }
            }
            // 追加フォールバック: カーネル固定UVAを最優先で試す（ABI準拠）
            // ここでは deref は後段の初期化まで遅延し、直ちにアクセスしない（PF回避）
            if bi == 0 {
                // カーネル公開の固定UVA（ABI合意）
                let candidate_uva = libos_common::bootinfo::BOOTINFO_UVA;
                // 過去互換: ユーザ実体（旧実装の 0x0200_0000）
                let candidate_user = 0x0200_0000usize;
                // 優先順位: 固定UVA → ユーザ実体
                bi = candidate_uva;
                if (bi & 0xFFFF_8000_0000_0000usize) != 0 {
                    bi = candidate_user;
                }
            }
        }
    }
    if bi == 0 {
        let fb = b"[DISPLAYOS] BootInfo ptr is NULL; running in serial-only mode\n";
        let _ = syscall::sys_write(STDOUT_FD, fb.as_ptr(), fb.len());
    } else if (bi & 0xFFFF_8000_0000_0000usize) != 0 {
        let msg = b"[DISPLAYOS] FATAL: invalid BootInfo ptr (kernel region)\n";
        let _ = syscall::sys_write(STDOUT_FD, msg.as_ptr(), msg.len());
        lc_boot_init::sys_exit(1);
    }
    let validated_boot_info = if bi == 0 {
        None
    } else {
        unsafe { BootInfo::from_ptr(bi as *const u8) }
    };
    if bi != 0 && validated_boot_info.is_none() {
        let msg = b"[DISPLAYOS] FATAL: misaligned BootInfo ptr\n";
        let _ = syscall::sys_write(STDOUT_FD, msg.as_ptr(), msg.len());
        lc_boot_init::sys_exit(1);
    }
    #[cfg(feature = "gio-proxy-diagnostic")]
    if !validated_boot_info.is_some_and(|boot| {
        libos_common::gio_cpu_bootinfo::valid_display(
            boot,
            libos_common::spawn_policy::DISPLAYOS_PID,
        )
    }) {
        // This image has no hardware bootstrap path. A contaminated or missing
        // CPU resource projection is fatal, never a forced Ready fallback.
        lc_boot_init::sys_exit(1);
    }
    // BootInfo が NULL の場合は deref を避け、FB 初期化をスキップして続行
    unsafe {
        let state = display_state_mut();
        state.boot_info_ptr = validated_boot_info
            .map(|boot_info| boot_info as *const BootInfo)
            .unwrap_or(core::ptr::null());
        framebuffer::init(state.boot_info_ptr);
    }
    #[cfg(all(
        feature = "dawn-virgl-city-first",
        target_arch = "aarch64",
        target_os = "none"
    ))]
    if validated_boot_info.is_some() {
        // Leave the workspace in the native service's free list. Enrollment
        // in the paired experiment fixes the set of private pages.
        crate::drivers::virtio_gpu::reserve_first_flight_workspace();
    }
    crate::serial_println!(
        "[DISPLAYOS] marker: after framebuffer init now_ms={}",
        crate::orchestrator::monotonic_ms()
    );
    ui::startup_phase::mark_phase(
        ui::startup_phase::PHASE_FRAMEBUFFER_READY,
        crate::orchestrator::monotonic_ms(),
    );
    framebuffer::set_colors([234, 241, 237], [8, 12, 14]);
    framebuffer::clear_screen();
    draw_startup_splash();
    init_hud_tsc_hz_hint();

    // Native bootstrap can start Diagnostics independently of the shell loop.
    // Publish the supplied ring headers before deferring interactive work.
    let boot_info_ptr = unsafe { display_state_ref().boot_info_ptr };
    if !boot_info_ptr.is_null() {
        if let Err(err) = crate::log_mesh::init_for_display(boot_info_ptr) {
            crate::serial_println!("[LOG][mesh] init failed err={:?}", err);
        }
        if let Err(err) = crate::diagnostics_ring::init_for_display(boot_info_ptr) {
            crate::serial_println!("[DIAG][telemetry] ring init failed err={:?}", err);
        }
    }

    // 初回に必ず予約 PID(3) をキャッシュしておき、SYS_STORAGE_GET_PID が
    // ハングしてもブートが継続できるようにする。
    const STORAGE_PID_FALLBACK: u32 = 3;
    storage_client::preseed_storage_pid_cache(STORAGE_PID_FALLBACK);
    crate::serial_println!(
        "[DISPLAYOS] storage pid preseed pid=0x{:x}",
        STORAGE_PID_FALLBACK
    );
    // ハング対策: SYS_STORAGE_GET_PID が返ってこない環境があるため、起動時の
    // 明示的な refresh はスキップする。実 PID 取得は後段の storage 起動後に
    // 別経路で行う。
    crate::serial_println!(
        "[DISPLAYOS] storage pid refresh skipped (boot) cached=0x{:x}",
        storage_pid_cached()
    );

    // clear_screen requests a full repaint. demo_frame creates the windows
    // and composites them into scanout in that first pass.
    ui::init();
    ui::demo_frame();
    ui::runtime::request_render(ui::runtime::RenderRequest::dirty("startup-first-paint"));
    framebuffer::prepare_shadow_buffer();
    publish_display_core_spawn_mark();
    let boot_info_ptr = unsafe { display_state_ref().boot_info_ptr };
    if !boot_info_ptr.is_null() {
        match lc_boot_init::storage_ipc_shm_init(boot_info_ptr) {
            Ok(()) => {
                crate::serial_println!("[FSDBG] storage shm queue init ok");
            }
            Err(err) => {
                crate::serial_println!("[FSDBG] storage shm queue init err={:?}", err);
            }
        }
        if let Some(bootinfo) = unsafe { BootInfo::from_ptr(boot_info_ptr.cast::<u8>()) } {
            crate::storage::persistence::init(bootinfo);
            if let Err(err) = libos_common::fs::apply_bootinfo_mounts(bootinfo) {
                crate::serial_println!("[FSDBG] bootinfo mounts apply err={:?}", err);
            }
        }
    }
    let default_route_ring = option_env!("KAGIROI_DEFAULT_ROUTE_RING")
        .map(|v| {
            let v = v.trim();
            v.eq_ignore_ascii_case("1")
                || v.eq_ignore_ascii_case("on")
                || v.eq_ignore_ascii_case("true")
                || v.eq_ignore_ascii_case("yes")
        })
        .unwrap_or(true);
    if default_route_ring {
        drivers::framebuffer::hud_set_route_ring(true);
        let _ = syscall::sys_route_set(1);
        crate::serial_println!("[SHELL] default route: Ring");
    }
    if option_env!("KAGIROI_UI_TEXT_CONSOLE").is_some() {
        framebuffer::draw_status(" Kagiroi DisplayOS | booting ");
    } else {
        framebuffer::text_console_set_enabled(false);
        crate::serial_println!("[DISPLAYOS] text console hidden for product surface");
    }
    crate::serial_println!("[DISPLAYOS] initializing devices");
    crate::serial_println!("[DISPLAYOS] preparing VirtIO subsystems");

    // 入力リング（IRQ1/IRQ12）の安定化とKBC再武装を VirtIO 初期化より前に実施し、
    // カーネル側の abort イベント配送経路を確保しておく。
    const ENABLE_KBD_BIND: bool = !cfg!(feature = "gio-proxy-diagnostic");
    if ENABLE_KBD_BIND {
        drivers::keyboard::ensure_irq_ring_bound();
        crate::trace::klog2::emit_input_device_ready(abi::input::INPUT_KIND_KEY, 1);
        crate::serial_println!("[BOOTCHK] after ensure_irq_ring_bound");
    } else {
        crate::serial_println!("[BOOTCHK] IRQ bind outside selected CPU diagnostic resources");
    }
    crate::serial_println!("[DISPLAYOS] deferred bootstrap scheduled (post-interactive)");

    ui::terminal::init();

    // DisplayOS起動確認（FBへ混在させないためSerial固定で出力）
    crate::serial_println!(
        "[DISPLAYOS] Starting... now_ms={}ms",
        crate::orchestrator::monotonic_ms()
    );
    crate::serial_println!(
        "[DISPLAYOS] Init complete now_ms={}ms",
        crate::orchestrator::monotonic_ms()
    );

    // ---- Phase6: ほんのり行編集付きの超簡易シェル ----
    crate::serial_println!("[FSDBG] _start calling displayos_main_loop");
    displayos_main_loop();
}

#[cfg(target_os = "none")]
#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    // First: what goes on instead tells why, and nothing is written over the
    // desktop it goes on with.
    leave_new_code(info);
    framebuffer::write_str("[PANIC]\n");
    crate::serial_println!("[PANIC] {}", info);
    if let Some(location) = info.location() {
        crate::serial_println!("[PANIC] location: {}:{}", location.file(), location.line());
    }
    loop {
        core::hint::spin_loop();
    }
}

/// The version of the desktop before this one goes on, when this one is on
/// trial (`runtime::loop::live`).
#[cfg(target_os = "none")]
fn leave_new_code(why: &dyn core::fmt::Display) {
    #[cfg(all(target_arch = "aarch64", not(feature = "resident-images")))]
    crate::runtime::r#loop::live::abandon(why);
    #[cfg(not(all(target_arch = "aarch64", not(feature = "resident-images"))))]
    let _ = why;
}

#[cfg(target_os = "none")]
#[alloc_error_handler]
fn alloc_error(layout: core::alloc::Layout) -> ! {
    leave_new_code(&format_args!(
        "{} bytes of memory are not there",
        layout.size()
    ));
    framebuffer::write_str("[ALLOC_ERROR] ");
    write_dec_u32(layout.size() as u32);
    framebuffer::write_str(" bytes\n");
    loop {
        core::hint::spin_loop();
    }
}
