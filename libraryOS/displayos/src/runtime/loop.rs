use crate::boot::init::{resume_point, resume_quick};
use crate::runtime::progress;
use crate::shell::commands::{
    ReverseISearchState, ReverseISearchStep, clear_terminal, drive_auto_fence_commands,
    handle_command_vec_with_meta, print_prompt, prompt_after_output, redraw_line,
    redraw_line_overlay_now, submit_shell_command_line,
};
use crate::shell::line_edit::{
    EditKind, KillSide, LineEdits, insert_text, remove_text, word_end_index, word_left_index,
    word_right_index,
};
use crate::shell_utils::take_pager_state;
use crate::ui::runtime as ui_runtime;
use crate::ui::runtime::RenderRequest;
use crate::*;
use kagiroi_compat_rt as runtime_loop_host;

/// 既存のメインループ本体。外部からは displayos_main_loop() 経由で呼び出すこと。
pub(crate) fn run_shell_inner() -> ! {
    // 一意起動ガード: ShellToken を線形に発行し、再入時は即座に軽量復帰に切り替える
    {
        let mut gate_drv = shell_once::GateDriver::new();
        if shell_once::ShellOnce::enter(&mut gate_drv).is_none() {
            static REENTER_LOG_COUNT: core::sync::atomic::AtomicU32 =
                core::sync::atomic::AtomicU32::new(0);
            let n = REENTER_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
            if n < 8 || n.is_power_of_two() {
                crate::serial_println!(
                    "[SHELL][REENTER] main loop already running; continuing without reentry"
                );
            }
        }
    }
    static RUN_SHELL_BEGIN_LOG_COUNT: core::sync::atomic::AtomicU32 =
        core::sync::atomic::AtomicU32::new(0);
    let begin_n = RUN_SHELL_BEGIN_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
    if begin_n < 8 || begin_n.is_power_of_two() {
        crate::serial_println!("[FS] run_shell_inner begin");
    }

    let mut pending_storage_bootstrap = false;
    let run_sample = RUN_SHELL_ENTER_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
    let initial_entry = run_sample == 0;
    if initial_entry {
        storage_auto_bootstrap_set(true, "run_shell_init");
    }
    let sample_log = initial_entry || run_sample < 8 || (run_sample & 0x3f) == 0;
    if sample_log {
        crate::serial_println!(
            "[FSDBG] run_shell prelude run_sample={} initial={} pending_init={}",
            run_sample,
            initial_entry as u8,
            pending_storage_bootstrap as u8
        );
        crate::serial_println!(
            "[SHELL][CFG] task_permit_runner={}",
            cfg!(feature = "task-permit-runner") as u8
        );
    }
    emit_shell_ready_once("prelude", initial_entry);
    {
        if USE_RESUME_TRAMPOLINE {
            let _ = ensure_resume_stack_base();
            let resume_sp = resume_stack_top();
            let ret_addr = resume_point as *const () as usize;
            if USE_RESUME_TRAMPOLINE {
                match exo_set_resume_with_context(ret_addr, resume_sp, ResumeContext::DisplayOs) {
                    Ok(()) => {
                        crate::serial_println!(
                            "[RESUME][DOS] preregister resume_point entry=0x{:x} sp=0x{:x}",
                            ret_addr,
                            resume_sp
                        );
                    }
                    Err(err) => {
                        crate::serial_println!(
                            "[RESUME][DOS] preregister resume_point err={:?}",
                            err
                        );
                    }
                }
            }
        }
    }
    if initial_entry && ENABLE_NETWORK_AUTOSPAWN {
        crate::serial_println!("[NET][auto] enabled (deferred until Mount/Runtime)");
    }
    if initial_entry && !STORAGE_BOOT_EAGER {
        // Pre-loop では起動せず、メインループ起動後の lazy boot に任せる。
        crate::serial_println!("[SHELL][TRACE] storage_lazy_boot deferred to main loop");
    }
    if sample_log {
        crate::serial_println!(
            "[FS] run_shell checkpoint after_spawn spawned={} flag={}",
            namespace_registry::contains_flavor(LibOsFlavor::Storage) as u8,
            storage_bootstrap_flag() as u8
        );
        crate::serial_println!(
            "[FSDBG] run_shell after_autospawn run_sample={} pending_flag={}",
            run_sample,
            storage_bootstrap_flag() as u8
        );
    }
    if run_sample < 16 {
        let ctx_snapshot = {
            if let Some(ctx) = STORAGE_BOOTSTRAP_CTX.try_lock() {
                (ctx.phase, ctx.pending_seq_value())
            } else {
                crate::serial_println!("[FSDBG] run_shell enter ctx lock busy");
                (StorageBootstrapPhase::Idle, 0)
            }
        };
        crate::serial_println!(
            "[FSDBG] run_shell enter iter={} pending={} flag={} ctx_phase={:?} ctx_pending_seq=0x{:016x}",
            run_sample + 1,
            pending_storage_bootstrap as u8,
            storage_bootstrap_flag() as u8,
            ctx_snapshot.0,
            ctx_snapshot.1
        );
        shell_storage_log("run_shell_enter", |log| {
            log.dec("iter", run_sample + 1);
            log.bool_flag("pending", pending_storage_bootstrap);
            log.bool_flag("ping_flag", storage_bootstrap_flag());
            log.phase(storage_bootstrap_phase_label(ctx_snapshot.0));
            log.seq(ctx_snapshot.1);
        });
    }
    if initial_entry {
        crate::serial_println!("[FS] storage boot_kick deferred to post_interactive_bootstrap");
    }
    if initial_entry {
        crate::serial_println!(
            "[SHELL][BOOT] storage failopen override disabled; shell path is UI-only"
        );
    }
    // 編集バッファは再入しても保持できるよう static に保存
    let mut line_state_snapshot = {
        if let Some(mut st) = LINE_STATE.try_lock() {
            if initial_entry {
                LineState::default()
            } else {
                core::mem::take(&mut *st)
            }
        } else {
            crate::serial_println!("[FSDBG] run_shell LINE_STATE lock busy, using default");
            LineState::default()
        }
    };
    let mut line_buf = line_state_snapshot.line_buf;
    ensure_line_storage(&mut line_buf);
    let mut line_len = line_state_snapshot.line_len.min(line_buf.len());
    let mut cursor: usize = line_state_snapshot.cursor.min(line_len);

    if initial_entry {
        framebuffer::draw_status(" Kagiroi DisplayOS | F1:help ");
    }
    if !initial_entry {
        // handoff / yield 復帰時の再入では、前回ループの描画中断点とロック状態を引き継ぐ可能性がある。
        // ここで preprompt 描画を再実行すると draw_all/surface_drain 側で停止しやすいため、
        // 再入時は重い初期描画を完全にスキップし、メインループの安全地点で復帰させる。
        crate::serial_println!("[SHELL][CHK] preprompt skipped (reenter)");
        emit_shell_ready_once("reenter-skip-preprompt", initial_entry);
    } else {
        // 1) まず、起動直後に溜まったRing出力（SURF等）を完全に捌く
        //    → 初回プロンプトより前に表示して、プロンプトが押し出されないようにする
        drain_stdout_to_fb();
        crate::serial_println!("[SHELL][CHK] after drain_stdout_to_fb");
        // 2) TerminalサーフェスのPT出力も取り込み
        for _ in 0..16 {
            if !ui::terminal::surface_drain_and_render() {
                break;
            }
        }
        crate::serial_println!("[SHELL][CHK] after surface_drain");
        emit_shell_ready_once("early-preprompt", initial_entry);
        if proc_stats_auto_log_enabled() {
            log_proc_stats_snapshot();
        }
        // 3) 一度ウィンドウを描画してからプロンプトを出す
        ui::compositor::mark_dirty();
        ui::compositor::draw_all();
        crate::serial_println!("[SHELL][CHK] after draw_all pre-prompt");
        // その後にプロンプトを描画
        print_prompt();
        ui::compositor::mark_dirty();
        ui::compositor::draw_all();
        crate::serial_println!("[SHELL][CHK] after draw_all post-prompt");
        emit_shell_ready_once("post-prompt", initial_entry);
        emit_interactive_ready_once("post-prompt", initial_entry);
    }

    pending_storage_bootstrap |= storage_bootstrap_flag();
    let swap_pending = STORAGE_SWAPTEST_PENDING.load(AtomicOrdering::SeqCst);
    let swap_mode = storage_swaptest_mode_current();
    if sample_log {
        crate::serial_println!(
            "[SHELL] swaptest state pending={} bootstrap_pending={} mode={}",
            swap_pending,
            pending_storage_bootstrap,
            swap_mode.label()
        );
    }
    shell_storage_log("swaptest_state", |log| {
        log.bool_flag("pending", swap_pending);
        log.bool_flag("bootstrap_pending", pending_storage_bootstrap);
        log.note("mode", swap_mode.label());
    });
    let ctx_snapshot = {
        if let Some(ctx) = STORAGE_BOOTSTRAP_CTX.try_lock() {
            (ctx.phase, ctx.pending_seq_value())
        } else {
            crate::serial_println!("[FSDBG] storage bootstrap loop state ctx lock busy");
            (StorageBootstrapPhase::Idle, 0)
        }
    };
    if sample_log {
        crate::serial_println!(
            "[FSDBG] storage ipc submit quiet count={}",
            runtime_loop_host::storage_ipc_submit_quiet_counter()
        );
    }
    let bootstrap_cleared = !pending_storage_bootstrap
        || matches!(
            ctx_snapshot.0,
            StorageBootstrapPhase::Mount | StorageBootstrapPhase::Idle
        );
    if sample_log {
        crate::serial_println!(
            "[FSDBG] storage bootstrap loop state label=init swap_pending={} bootstrap_pending={} pending_flag={} ctx_phase={:?} ctx_pending_seq=0x{:016x}",
            swap_pending as u8,
            pending_storage_bootstrap as u8,
            storage_bootstrap_flag() as u8,
            ctx_snapshot.0,
            ctx_snapshot.1
        );
    }
    if swap_pending && bootstrap_cleared {
        crate::serial_println!("[SHELL] swaptest branch entered mode={}", swap_mode.label());
        shell_storage_log("swaptest_branch", |log| {
            log.note("mode", swap_mode.label());
        });
        let _ = storage_cmd_swap_test(swap_mode);
        pending_storage_bootstrap = storage_bootstrap_flag();
        if !pending_storage_bootstrap {
            redraw_line(&line_buf[..line_len], cursor);
            ui::compositor::mark_dirty();
            ui::compositor::draw_all();
        }
    }
    if !pending_storage_bootstrap && storage_bootstrap_flag() && initial_entry {
        crate::serial_println!("[FSDBG] storage bootstrap init-drive deferred (pre-loop)");
        shell_storage_log("storage_bootstrap_init_deferred", |log| {
            log.bool_flag("initial", true);
        });
    }
    if pending_storage_bootstrap {
        crate::serial_println!("[SHELL] storage_task_drive initial delegated");
        pending_storage_bootstrap = false;
    }
    if storage_bootstrap_flag() && initial_entry {
        crate::serial_println!("[FSDBG] storage bootstrap post-initial deferred (pre-loop)");
        shell_storage_log("storage_bootstrap_postinit_deferred", |log| {
            log.bool_flag("initial", true);
        });
    }
    #[cfg(feature = "auto-route-serial")]
    {
        crate::serial_println!("[SHELL] auto route serial");
        handle_command_vec_with_meta(
            &crate::shell::commands::AUTO_ROUTE_SERIAL_CMD,
            false,
            0,
            DISPATCH_SOURCE_INTERNAL,
        );
        redraw_line(&line_buf[..line_len], cursor);
        ui::compositor::mark_dirty();
        ui::compositor::draw_all();
    }
    if USE_RESUME_TRAMPOLINE && USE_RESUME_QUICK {
        let _ = ensure_resume_stack_base();
        let ret_addr = resume_quick as *const () as usize;
        let resume_sp = resume_stack_top();
        let _ = exo_set_resume_with_context(ret_addr, resume_sp, ResumeContext::DisplayOs);
    }
    if initial_entry {
        crate::serial_println!("[SHELL] debug: ensure keyboard ring bound before main loop");
        drivers::keyboard::ensure_irq_ring_bound();
    }
    ui::terminal::ime_clear_preedit();
    ui::terminal::clear_input_selection();
    if sample_log {
        let key_snap = drivers::keyboard::ring_backlog_snapshot();
        crate::serial_println!(
            "[SHELL] input ready bound={} pending={} read=0x{:08x} write=0x{:08x}",
            key_snap.bound as u8,
            key_snap.pending,
            key_snap.read,
            key_snap.write
        );
    }
    // 直後のフレームでは再前面描画を抑止するためのフラグ
    let mut ctx = ShellCtx {
        pending_storage_bootstrap,
        line_buf,
        line_len,
        cursor,
        edits: LineEdits::new(),
        prompt_drawn_last: true,
        blink_tick: 0,
        hb_count: 0,
        last_idle_ms: 0,
        last_now_ms: 0,
        idle_stall_count: 0,
        last_sched_ticks: 0,
        loop_witness: None,
        input_probe_done: false,
        poweroff_armed: false,
        pager_state: None,
        reverse_isearch: None,
        tools: crate::shell::term_tools::TermTools::new(),
        composer: ui::ime::Composer::new(),
        line_selection_anchor: None,
        mouse_prev_buttons: 0,
        orch_rt: orch_executor::DisplayRuntime::default(),
        orch_task: orch_executor::OrchPeriodicTask::default(),
        input_task: InputPollTask::default(),
        render_task: RenderTask::default(),
        storage_task: storage_bootstrap::StorageBootstrapTask::with_budget(1),
        storage_ctx: storage_bootstrap::StorageBootstrapTaskCtx,
    };
    if !initial_entry {
        // handoff/resume 由来の再入では preloop bootstrap を実行しない。
    } else {
        // DisplayOS での preloop 同期 bootstrap 駆動は無効化し、Storage 側へ委譲する。
        crate::serial_println!("[FS] preloop storage_task_step disabled (delegated)");
    }

    if sample_log {
        crate::serial_println!("[SHELL][TRACE] before main loop dispatch");
    }
    storage_bootstrap::storage_bootstrap_set_blocking(false);
    if sample_log {
        crate::serial_println!("[FSDBG] storage bootstrap blocking=0 (main loop)");
    }

    if cfg!(feature = "task-permit-runner") {
        #[cfg(feature = "task-permit-runner")]
        {
            let mut driver = BasicDriver::with_shared(&SCHED_SHARED_DUMMY);
            crate::permit_driver::run_wait_cancel_probe_once();
            crate::serial_println!("[SHELL] shell ready");
            if sample_log {
                crate::serial_println!("[SHELL][CHK] entering main loop (task-permit-runner=on)");
            }
            #[cfg(all(feature = "resident-images", target_arch = "aarch64"))]
            let task = resident::Driver::new();
            #[cfg(not(all(feature = "resident-images", target_arch = "aarch64")))]
            let task = ShellTask;
            #[cfg(all(
                target_arch = "aarch64",
                target_os = "none",
                not(feature = "resident-images")
            ))]
            {
                let _ = task;
                live::run(ctx, driver);
            }
            #[cfg(not(all(
                target_arch = "aarch64",
                target_os = "none",
                not(feature = "resident-images")
            )))]
            kagiroi_rt::permit::run_forever(task, &mut ctx, &mut driver);
        }
        #[cfg(not(feature = "task-permit-runner"))]
        unreachable!();
    } else {
        crate::serial_println!(
            "[SHELL][FATAL] task-permit-runner feature disabled; shell cannot start"
        );
        runtime_loop_host::sys_exit(1);
    }
}

include!("loop/shell_task_impl.rs");
#[cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    not(feature = "resident-images")
))]
#[path = "loop/live.rs"]
pub(crate) mod live;
#[cfg(all(feature = "resident-images", target_arch = "aarch64"))]
#[path = "loop/resident.rs"]
pub(crate) mod resident;
#[cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    not(feature = "resident-images")
))]
#[path = "loop/watch.rs"]
mod watch;
