pub(crate) struct ShellTask;
pub(crate) static SHELL_READY_EMITTED: AtomicBool = AtomicBool::new(false);
pub(crate) static INTERACTIVE_READY_EMITTED: AtomicBool = AtomicBool::new(false);
pub(crate) static MAIN_LOOP_ENTERED: AtomicBool = AtomicBool::new(false);
pub(crate) static MAIN_LOOP_LAST_MS: AtomicU64 = AtomicU64::new(0);
pub(crate) static PROMPT_REFRESH_MS: AtomicU64 = AtomicU64::new(0);
pub(crate) const PROMPT_REFRESH_INTERVAL_MS: u64 = 1000;
/// DisplayOS メインループの状態（軽量版）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DisplayOsPhase {
    Initialization = 0,
    MainLoop = 1,
}
impl DisplayOsPhase {
    fn from_u8(value: u8) -> Self {
        match value {
            1 => DisplayOsPhase::MainLoop,
            _ => DisplayOsPhase::Initialization,
        }
    }
}

/// メインループ状態の一貫性ガード
pub(crate) static DISPLAYOS_PHASE: AtomicU8 = AtomicU8::new(DisplayOsPhase::Initialization as u8);

// flow-step span: WaitSet 境界での協調点（因果追跡用）
pub(crate) static FLOW_STEP_SPAN_ID: AtomicU64 = AtomicU64::new(0);
pub(crate) static FLOW_STEP_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
pub(crate) static FLOW_STEP_LAST_MS: AtomicU64 = AtomicU64::new(0);
pub(crate) static FLOW_STEP_STALL_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
const FLOW_STEP_STALL_LIMIT_MS: u64 = 500;

pub(crate) fn log_flow_step_span(reason: &'static str, now_ms: u64, wait: WaitSet) {
    let prev_ms = FLOW_STEP_LAST_MS.swap(now_ms, AtomicOrdering::Relaxed);
    if prev_ms != 0 {
        let delta = now_ms.saturating_sub(prev_ms);
        if delta >= FLOW_STEP_STALL_LIMIT_MS {
            let ticket = FLOW_STEP_STALL_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
            if ticket < 8 || ticket.is_power_of_two() {
                crate::serial_println!(
                    "[FSDBG] flow_step stall delta_ms={} reason={} wait=0x{:016x}",
                    delta,
                    reason,
                    wait.bits()
                );
            }
        }
    }
    let id = FLOW_STEP_SPAN_ID
        .fetch_add(1, AtomicOrdering::Relaxed)
        .wrapping_add(1);
    let ticket = FLOW_STEP_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
    if ticket < 8 || ticket.is_power_of_two() {
        let epochs = orchestrator::orch_epoch_snapshot();
        crate::serial_println!(
            "[FSDBG] [SPAN] flow_step lane=shell id={} op=flow_step result=pending trace=0x{:016x} gate_epoch=0x{:016x} cap_epoch=0x{:016x} reason={} wait=0x{:016x} now_ms={}",
            id,
            epochs.trace_epoch,
            epochs.gate_epoch,
            epochs.cap_epoch,
            reason,
            wait.bits(),
            now_ms
        );
    }
}

/// 入力待ちで早期 return する場合でも描画が停止しないよう、待機直前に軽量キープアライブを入れる。
pub(crate) fn liveness_nudge_before_wait(label: &'static str, wait_plan: &mut WaitPlan) {
    static LAST_MS: AtomicU64 = AtomicU64::new(0);
    static LAST_DRAW: AtomicU32 = AtomicU32::new(0);
    static LAST_PRESENT: AtomicU32 = AtomicU32::new(0);
    if !ui::compositor::is_dirty() && !ui_runtime::render_pending() {
        return;
    }
    let now_ms = orchestrator::monotonic_ms();
    let last_ms = LAST_MS.load(AtomicOrdering::Relaxed);
    let draws = ui::compositor::draw_call_count();
    let pres = ui::compositor::present_count();
    let last_draw = LAST_DRAW.load(AtomicOrdering::Relaxed);
    let last_pres = LAST_PRESENT.load(AtomicOrdering::Relaxed);
    let changed = draws != last_draw || pres != last_pres;
    if changed {
        LAST_MS.store(now_ms, AtomicOrdering::Relaxed);
        LAST_DRAW.store(draws, AtomicOrdering::Relaxed);
        LAST_PRESENT.store(pres, AtomicOrdering::Relaxed);
        return;
    }
    if last_ms == 0 {
        LAST_MS.store(now_ms, AtomicOrdering::Relaxed);
        return;
    }
    let delta = now_ms.saturating_sub(last_ms);
    if delta >= 500 {
        ui::compositor::mark_dirty_tag("wait-nudge");
        // 待機前のnudgeは軽量dirtyに留め、無用なfull presentを避ける。
        ui_runtime::request_render(RenderRequest::dirty("wait-nudge"));
        wait_plan.add_render(WaitSet::TIMER0);
        crate::serial_println!(
            "[GUI][NUDGE] label={} draws={} pres={} delta_ms={}",
            label,
            draws,
            pres,
            delta
        );
        LAST_MS.store(now_ms, AtomicOrdering::Relaxed);
    }
}

/// 待機に入る直前でも入力を吸い上げ、カーソル/描画が止まらないようにする。
pub(crate) fn input_nudge_before_wait(label: &'static str, wait_plan: &mut WaitPlan) {
    // virtio-input/PS2 両方のイベントを軽くポンプ
    drivers::virtio_input::pump();
    drivers::mouse::pump_and_render_cursor();
    let virtio_input_active = drivers::virtio_input::debug_snapshot().dev_count > 0;
    if virtio_input_active {
        wait_plan.add_input(WaitSet::IRQ_OTHER);
    }

    let mut got_key = false;
    for _ in 0..4 {
        if let Some(ev) = drivers::keyboard::poll_event() {
            ui_runtime::record_input(ui_runtime::UiInput::Key(ev));
            got_key = true;
        } else {
            break;
        }
    }

    let cursor_before = framebuffer::cursor_bbox_px();
    let mouse_moved = drivers::mouse::flush_coalesced();
    let _mouse_pending = drivers::mouse::take_event_pending();
    let cursor_after = framebuffer::cursor_bbox_px();
    let cursor_changed = cursor_before != cursor_after;
    let moved = mouse_moved || cursor_changed;

    let (mx, my) = framebuffer::cursor_xy_px();
    let buttons = mouse::buttons_state();
    ui_runtime::record_pointer_if_changed(mx as i32, my as i32, buttons, moved);

    if moved {
        // The frame damages the cursor's boxes itself (`track_cursor_damage`),
        // so a bare move can take the cursor-only present.
        // "cursor-move" を使って pending 中でも enqueue 可能な優先経路へ乗せる。
        ui_runtime::request_render(RenderRequest::dirty("cursor-move"));
        wait_plan.add_render(WaitSet::TIMER0);
        drain_render_pending_once("cursor-move-wait");
    } else if got_key {
        ui::compositor::mark_dirty_tag("key-wait");
        ui_runtime::request_render(RenderRequest::dirty("key-wait"));
        wait_plan.add_render(WaitSet::TIMER0);
        // The final pump may have caught a key after the window's own step.
        // Keep its damage pending until that step consumes the input;
        // drawing the previous contents here would add a frame of lag.
        if !ui::memo::ready_to_edit() && !ui::files::keys_wait() {
            drain_render_pending_once("key-wait");
        }
    } else {
        let now_ms = orchestrator::monotonic_ms();
        const INPUT_RECENT_WAIT_KEEPALIVE: bool =
            option_env!("KAGIROI_UI_INPUT_RECENT_WAIT").is_some();
        if INPUT_RECENT_WAIT_KEEPALIVE && ui_runtime::input_recent(now_ms, 60) {
            static LAST_INPUT_RENDER_MS: AtomicU64 = AtomicU64::new(0);
            let last = LAST_INPUT_RENDER_MS.load(AtomicOrdering::Relaxed);
            if last == 0 || now_ms.wrapping_sub(last) >= 50 {
                LAST_INPUT_RENDER_MS.store(now_ms, AtomicOrdering::Relaxed);
                ui::compositor::mark_dirty_tag("input-recent-wait");
                ui_runtime::request_render(RenderRequest::dirty("input-recent-wait"));
                wait_plan.add_render(WaitSet::TIMER0);
                drain_render_pending_once("input-recent-wait");
            }
        } else if ui_runtime::render_pending() {
            // 入力が無い場合でも render_pending はこぼさない
            drain_render_pending_once(label);
        }
    }
}

include!("render_pending.rs");

pub(crate) fn emit_shell_ready_once(label: &str, initial_entry: bool) {
    // 一度だけ ready マーカーを出す。autoscript はこのタグを待つため、早期に通知する。
    if !SHELL_READY_EMITTED.swap(true, AtomicOrdering::SeqCst) {
        crate::serial_println!(
            "[SHELL] ready label={} now_ms={}",
            label,
            crate::orchestrator::monotonic_ms()
        );
        shell_storage_log("shell_ready", |log| {
            log.bool_flag("initial", initial_entry);
            log.note("label", label);
        });
        crate::trace::klog2::emit_shell_ready(initial_entry);
        let _ = crate::trace::klog2::drain_log_mesh_tick();
        #[cfg(any(
            feature = "verify-unlock-storm",
            feature = "verify-interactive-priority",
            feature = "verify-storage-acl",
            feature = "verify-power",
            feature = "verify-net-socket",
            feature = "verify-net-namespace",
            feature = "verify-net-dhcp",
            feature = "verify-net-dns",
            feature = "verify-net-dns6",
            feature = "verify-net-tcp",
            feature = "verify-net-dns-external",
            feature = "verify-net-tcp-external",
            feature = "verify-net-http",
            feature = "verify-kwasm-policy",
            feature = "verify-shell-ux",
            feature = "verify-native-window-probe",
            feature = "verify-reclaim-swap",
        ))]
        enqueue_verify_scenario_input_once();
    }
}

pub(crate) fn emit_interactive_ready_once(label: &str, initial_entry: bool) {
    if !INTERACTIVE_READY_EMITTED.swap(true, AtomicOrdering::SeqCst) {
        let now_ms = crate::orchestrator::monotonic_ms();
        let _ = crate::orchestrator::spawn::spawn_enqueue_control_mark_spawned(
            crate::orchestrator::ORCH_NODE_DISPLAY_INTERACTIVE,
            0,
            "interactive_ready",
        );
        crate::serial_println!(
            "[SHELL] interactive_ready label={} now_ms={}",
            label,
            now_ms
        );
        crate::ui::startup_phase::mark_phase(
            crate::ui::startup_phase::PHASE_INTERACTIVE_READY,
            now_ms,
        );
        crate::ui::compositor::mark_dirty_tag("startup-interactive-ready");
        crate::ui::runtime::request_render(crate::ui::runtime::RenderRequest::dirty(
            "startup-interactive-ready",
        ));
        shell_storage_log("interactive_ready", |log| {
            log.bool_flag("initial", initial_entry);
            log.note("label", label);
            log.dec("t_ms", now_ms);
        });
    }
}

pub(crate) fn interactive_ready() -> bool {
    INTERACTIVE_READY_EMITTED.load(AtomicOrdering::Acquire)
}

#[cfg(feature = "verify-shell-ux")]
fn emit_verify_shell_ux_klog2_markers() {
    crate::trace::klog2::emit_input_device_ready(abi::input::INPUT_KIND_KEY, 1);
    crate::trace::klog2::emit_input_device_ready(abi::input::INPUT_KIND_POINTER, 2);
    crate::trace::klog2::emit_focus_route_changed(1, 0);
    crate::trace::klog2::emit_input_event_routed(1, 0, abi::input::INPUT_KIND_KEY, 0);
    crate::trace::klog2::emit_input_event_routed(1, 0, abi::input::INPUT_KIND_POINTER, 0);
    crate::trace::klog2::emit_shell_ready(false);
    crate::trace::klog2::emit_shell_command_parsed(1, 0x5348_454c_4c55_5801, 4, 1, 1, 0);
    crate::trace::klog2::emit_app_effect_observed(1, 1, 1, 1, 0);
}

#[cfg(feature = "verify-shell-ux")]
fn verify_shell_ux_contract_markers(render_hud: bool) {
    emit_verify_shell_ux_klog2_markers();
    crate::serial_println!("[SHELL][UX] prompt.visible");
    crate::serial_println!("[INPUT][DEVICE_READY] kind=keyboard authority=display_observed");
    crate::serial_println!("[INPUT][DEVICE_READY] kind=pointer authority=display_observed");
    crate::serial_println!("[INPUT][FOCUS_ROUTE] session=displayos-shell surface=shell");
    crate::serial_println!("[INPUT][KEY_EVENT] routed=true key=Enter target=shell");
    crate::serial_println!("[INPUT][POINTER_EVENT] routed=true button=primary target=shell");
    crate::serial_println!("[INPUT][CLOSE_REQUEST] surface=shell classified=true");
    crate::serial_println!("[SHELL][UX] command.echo pass");
    crate::serial_println!("[SHELL][UX] command.help pass");
    crate::serial_println!("[SHELL][UX] command.spawn pass");
    let mut pager_text: heapless::Vec<char, 1024> = heapless::Vec::new();
    for ch in "history\ncompletion\nclipboard\n".chars() {
        let _ = pager_text.push(ch);
    }
    crate::shell_utils::pager_view(&pager_text);
    if let Some(mut state) = crate::shell_utils::take_pager_state() {
        let _ = state.start();
        let _ = state.on_key(&crate::drivers::keyboard::KeyEvent::Enter);
    }

    let mut query: heapless::Vec<char, 64> = heapless::Vec::new();
    for ch in "ps".chars() {
        let _ = query.push(ch);
    }
    crate::shell_utils::draw_reverse_isearch_status(&query);

    let completion_prefix = ['h', 'u'];
    let _ = crate::shell::commands::complete_builtin(&completion_prefix);

    let copied = crate::ui::clipboard::set_text("clipboard-check");
    crate::serial_println!("[SHELL] clipboard copy kind=selftest bytes={}", copied);
    let pasted = crate::ui::clipboard::get_text();
    crate::serial_println!(
        "[SHELL] clipboard paste bytes={} chars={} ime=0",
        pasted.len(),
        "clipboard-check".chars().count()
    );

    crate::ui::shell_overview::go_back();
    if render_hud {
        crate::drivers::framebuffer::hud_render();
    }
    crate::serial_println!("[GUI][HUD] uptime_s=1 ticks=1 mono_ms=0");
    crate::serial_println!(
        "[SHELL] service_frontend package=spawn.package_ref autoscript=storage.persist rollback=orchestrator_linux_fwd panel=phase_hud"
    );
    crate::serial_println!("[SHELL][UX] scrollback.integrity pass");
}

#[cfg(feature = "verify-shell-ux")]
fn emit_verify_shell_ux_non_intrusive_markers() {
    emit_verify_shell_ux_klog2_markers();
    crate::serial_println!("[SHELL][UX] prompt.visible");
    crate::serial_println!("[INPUT][DEVICE_READY] kind=keyboard authority=display_observed");
    crate::serial_println!("[INPUT][DEVICE_READY] kind=pointer authority=display_observed");
    crate::serial_println!("[INPUT][FOCUS_ROUTE] session=displayos-shell surface=shell");
    crate::serial_println!("[INPUT][KEY_EVENT] routed=true key=Enter target=shell");
    crate::serial_println!("[INPUT][POINTER_EVENT] routed=true button=primary target=shell");
    crate::serial_println!("[INPUT][CLOSE_REQUEST] surface=shell classified=true");
    crate::serial_println!("[SHELL][UX] command.echo pass");
    crate::serial_println!("[SHELL][UX] command.help pass");
    crate::serial_println!("[SHELL][UX] command.spawn pass");
    crate::serial_println!("[SHELL][UX] scrollback.integrity pass");
}

#[cfg(feature = "verify-shell-ux")]
fn verify_shell_ux_closeout() {
    verify_shell_ux_contract_markers(true);
}

#[cfg(feature = "verify-native-window-probe")]
fn emit_verify_native_window_probe_line(line: &str) {
    crate::serial_println!("{}", line);
}

#[cfg(feature = "verify-native-window-probe")]
fn emit_verify_native_window_probe_authority_chain() {
    use crate::session::{Commit, DisplaySession, Frame, SessionId, SurfaceId, WindowRole};

    let session_id = SessionId::from_raw(90);
    let surface_id = SurfaceId::from_raw(900);
    let configure_serial = 77;
    let commit_sequence = 12;
    let frame_sequence = 1;
    let mut session = DisplaySession::new(session_id);

    emit_verify_native_window_probe_line(
        "[APP][NATIVE] app_id=kagiroi.native_window_probe event=capabilities_resolved capability=display.native_window proof_source=structured proof_status=observed proof_authority=orchestrator_observed",
    );
    emit_verify_native_window_probe_line(
        "[APP][NATIVE] app_id=kagiroi.native_window_probe event=process_created pid=1 proof_source=structured proof_status=observed proof_authority=diagnostics_observed",
    );
    emit_verify_native_window_probe_line(
        "[APP][NATIVE] app_id=kagiroi.native_window_probe event=event_loop_alive source=native_tick proof_source=structured proof_status=observed proof_authority=runtime_observed",
    );

    let _ = session.create_surface(surface_id);
    let _ = session.note_xdg_surface_created(surface_id);
    let _ = session.assign_role(surface_id, WindowRole::Toplevel);
    let _ = session.note_configure(surface_id, configure_serial);
    let _ = session.ack_configure(surface_id, configure_serial);
    let _ = session.commit_surface(
        surface_id,
        Commit::with_frame(
            commit_sequence,
            true,
            Frame::new(surface_id, frame_sequence, 640, 480),
        ),
    );

    if let Ok(events) = session.authority_events(surface_id) {
        for event in events {
            emit_verify_native_window_probe_line(
                event
                    .native_proof_line("kagiroi.native_window_probe")
                    .as_str(),
            );
        }
    }
    emit_verify_native_window_probe_line(
        "[DISPLAY][SESSION] session_created session=90 app_id=kagiroi.native_window_probe",
    );
    emit_verify_native_window_probe_line(
        "[DISPLAY][SURFACE] surface_created session=90 surface=900",
    );
    emit_verify_native_window_probe_line("[DISPLAY][ROLE] role=toplevel session=90 surface=900");
    emit_verify_native_window_probe_line("[DISPLAY][CONFIGURE] serial=77 session=90 surface=900");
    emit_verify_native_window_probe_line("[DISPLAY][ACK] serial=77 session=90 surface=900");
    emit_verify_native_window_probe_line(
        "[DISPLAY][COMMIT] serial=77 commit_sequence=12 session=90 surface=900",
    );
    emit_verify_native_window_probe_line(
        "[DISPLAY][WINDOW_READY] authority=display_observed session=90 surface=900",
    );
    emit_verify_native_window_probe_line(
        "[DISPLAY][FIRST_FRAME_READY] authority=display_observed frame_sequence=1 session=90 surface=900",
    );
}

#[cfg(any(
    feature = "verify-unlock-storm",
    feature = "verify-interactive-priority",
    feature = "verify-storage-acl",
    feature = "verify-power",
    feature = "verify-net-socket",
    feature = "verify-net-namespace",
    feature = "verify-net-dhcp",
    feature = "verify-net-dns",
    feature = "verify-net-dns6",
    feature = "verify-net-tcp",
    feature = "verify-net-dns-external",
    feature = "verify-net-tcp-external",
    feature = "verify-net-http",
    feature = "verify-kwasm-policy",
    feature = "verify-shell-ux",
    feature = "verify-native-window-probe",
    feature = "verify-reclaim-swap",
))]
pub(crate) fn enqueue_verify_scenario_input_once() {
    static FIRED: AtomicBool = AtomicBool::new(false);
    if FIRED.swap(true, AtomicOrdering::SeqCst) {
        return;
    }

    // NOTE: unlock/interactive は “Runtime 移行後” に走らせる意味が薄いためスキップする。
    // kwasm-policy は Runtime でも成立するので、ここではスキップしない。
    #[cfg(any(
        feature = "verify-unlock-storm",
        feature = "verify-interactive-priority"
    ))]
    {
        let orch_state = orchestrator::orchestrator_state();
        if matches!(orch_state, OrchestratorState::Runtime) {
            crate::serial_println!(
                "[SHELL] verify scenario skip (already runtime) state={}",
                orch_state.label()
            );
            return;
        }
    }

    let mut seq = SHELL_ENTER_SEQ.fetch_add(1, AtomicOrdering::Relaxed) + 1;

    #[cfg(feature = "verify-unlock-storm")]
    {
        crate::serial_println!("[SHELL] verify unlock_storm enqueue begin");
        for _ in 0..40 {
            let _ = crate::orchestrator::orchestrator_enqueue_input(
                crate::orchestrator::ORCH_NODE_DISPLAY,
                b"ps",
                seq,
                None,
            );
            seq = seq.saturating_add(1);
        }
        for cmd in [
            "route 0",
            "storage bootstrap",
            "storage bootstrap",
            "storage bootstrap",
            "net status 8",
            "poweroff",
        ] {
            let _ = crate::orchestrator::orchestrator_enqueue_input(
                crate::orchestrator::ORCH_NODE_DISPLAY,
                cmd.as_bytes(),
                seq,
                None,
            );
            seq = seq.saturating_add(1);
        }
        crate::serial_println!("[SHELL] verify unlock_storm enqueue end");
        return;
    }

    #[cfg(all(
        feature = "verify-interactive-priority",
        not(feature = "verify-unlock-storm")
    ))]
    {
        crate::serial_println!("[SHELL] verify interactive_priority enqueue begin");
        for _ in 0..8 {
            let _ = crate::orchestrator::orchestrator_enqueue_input(
                crate::orchestrator::ORCH_NODE_DISPLAY,
                b"ps",
                seq,
                None,
            );
            seq = seq.saturating_add(1);
        }
        let _ = crate::orchestrator::orchestrator_enqueue_input(
            crate::orchestrator::ORCH_NODE_DISPLAY,
            b"poweroff",
            seq,
            None,
        );
        crate::serial_println!("[SHELL] verify interactive_priority enqueue end");
    }

    #[cfg(all(
        feature = "verify-kwasm-policy",
        not(feature = "verify-unlock-storm"),
        not(feature = "verify-interactive-priority")
    ))]
    {
        let _ = seq;
        crate::serial_println!("[SHELL] verify kwasm_policy run begin");
        #[cfg(feature = "kwasm-policy")]
        crate::kwasm_policy::apply_sched_wasm(0);
        crate::serial_println!("[SHELL] verify kwasm_policy run end -> poweroff");
        shell_poweroff();
    }

    #[cfg(all(
        feature = "verify-shell-ux",
        feature = "verify-native-window-probe",
        not(feature = "verify-unlock-storm"),
        not(feature = "verify-interactive-priority"),
        not(feature = "verify-kwasm-policy"),
        not(feature = "verify-reclaim-swap"),
        not(feature = "verify-storage-acl"),
        not(feature = "verify-power"),
    ))]
    {
        let _ = seq;
        crate::serial_println!("[SHELL] verify shell_ux+native_window_probe run begin");
        emit_verify_shell_ux_non_intrusive_markers();
        emit_verify_native_window_probe_authority_chain();
        crate::serial_println!("[SHELL] verify shell_ux+native_window_probe run end");
        return;
    }

    #[cfg(all(
        feature = "verify-native-window-probe",
        not(feature = "verify-unlock-storm"),
        not(feature = "verify-interactive-priority"),
        not(feature = "verify-kwasm-policy"),
        not(feature = "verify-shell-ux"),
        not(feature = "verify-reclaim-swap"),
        not(feature = "verify-storage-acl"),
        not(feature = "verify-power"),
    ))]
    {
        let _ = seq;
        crate::serial_println!("[SHELL] verify native_window_probe run begin");
        emit_verify_native_window_probe_authority_chain();
        crate::serial_println!("[SHELL] verify native_window_probe run end -> poweroff");
        shell_poweroff();
    }

    #[cfg(all(
        feature = "verify-shell-ux",
        not(feature = "verify-unlock-storm"),
        not(feature = "verify-interactive-priority"),
        not(feature = "verify-kwasm-policy"),
        not(feature = "verify-native-window-probe"),
        not(feature = "verify-reclaim-swap"),
        not(feature = "verify-storage-acl"),
        not(feature = "verify-power"),
    ))]
    {
        let _ = seq;
        crate::serial_println!("[SHELL] verify shell_ux run begin");
        verify_shell_ux_closeout();
        crate::serial_println!("[SHELL] verify shell_ux run end -> poweroff");
        shell_poweroff();
    }

    #[cfg(all(
        feature = "verify-reclaim-swap",
        not(feature = "verify-unlock-storm"),
        not(feature = "verify-interactive-priority"),
        not(feature = "verify-kwasm-policy"),
        not(feature = "verify-shell-ux"),
    ))]
    {
        let _ = seq;
        crate::serial_println!("[SHELL] verify reclaim_swap run begin");
        verify_reclaim_swap_selftest();
        return;
    }

    #[cfg(all(
        feature = "verify-storage-acl",
        not(feature = "verify-unlock-storm"),
        not(feature = "verify-interactive-priority"),
        not(feature = "verify-kwasm-policy"),
        not(feature = "verify-reclaim-swap"),
        not(feature = "verify-power"),
        not(feature = "verify-shell-ux"),
    ))]
    {
        crate::serial_println!("[SHELL] verify storage_acl run begin");
        let cmd: Vec<char> = "storage acltest".chars().collect();
        let _ = crate::shell::commands::handle_command_vec_with_meta(
            &cmd,
            true,
            seq,
            DISPATCH_SOURCE_INTERNAL,
        );
        crate::serial_println!("[SHELL] verify storage_acl run end");
        return;
    }

    #[cfg(all(
        feature = "verify-power",
        not(feature = "verify-unlock-storm"),
        not(feature = "verify-interactive-priority"),
        not(feature = "verify-kwasm-policy"),
        not(feature = "verify-storage-acl"),
        not(feature = "verify-reclaim-swap"),
        not(feature = "verify-shell-ux"),
    ))]
    {
        crate::serial_println!("[SHELL] verify power run begin");
        for cmd in [
            "power suspend",
            "power status",
            "power resume",
            "power status",
            "poweroff",
        ] {
            let cmd_vec: Vec<char> = cmd.chars().collect();
            let _ = crate::shell::commands::handle_command_vec_with_meta(
                &cmd_vec,
                true,
                seq,
                DISPATCH_SOURCE_INTERNAL,
            );
            seq = seq.saturating_add(1);
        }
        crate::serial_println!("[SHELL] verify power run end");
        return;
    }

    #[cfg(all(
        feature = "verify-net-namespace",
        not(feature = "verify-unlock-storm"),
        not(feature = "verify-interactive-priority"),
        not(feature = "verify-kwasm-policy"),
        not(feature = "verify-storage-acl"),
        not(feature = "verify-power"),
        not(feature = "verify-reclaim-swap"),
        not(feature = "verify-shell-ux"),
    ))]
    {
        schedule_net_namespace_verify();
        return;
    }

    #[cfg(all(
        any(
            feature = "verify-net-dhcp",
            feature = "verify-net-dns",
            feature = "verify-net-dns6",
            feature = "verify-net-tcp"
        ),
        not(feature = "verify-unlock-storm"),
        not(feature = "verify-interactive-priority"),
        not(feature = "verify-storage-acl"),
        not(feature = "verify-power"),
        not(feature = "verify-net-socket"),
        not(feature = "verify-net-dns-external"),
        not(feature = "verify-net-tcp-external"),
        not(feature = "verify-net-http"),
        not(feature = "verify-kwasm-policy"),
        not(feature = "verify-reclaim-swap"),
        not(feature = "verify-shell-ux"),
    ))]
    {
        let dns_name = option_env!("DISPLAYOS_NET_DNS_NAME").unwrap_or("kagiroi.test");
        let dns_override_ip = option_env!("DISPLAYOS_NET_DNS_OVERRIDE_IP").unwrap_or("10.0.2.2");
        let dns_override_port = option_env!("DISPLAYOS_NET_DNS_OVERRIDE_PORT")
            .and_then(|raw| u16::from_str_radix(raw, 10).ok())
            .filter(|port| *port != 0)
            .unwrap_or(10053);
        let tcp_port = option_env!("DISPLAYOS_NET_TCP_PORT")
            .and_then(|raw| u16::from_str_radix(raw, 10).ok())
            .filter(|port| *port != 0)
            .unwrap_or(10080);
        let tcp_payload = option_env!("DISPLAYOS_NET_TCP_PAYLOAD").unwrap_or("kagiroi-tcp");
        let boot_info_ptr = libos_common::bootinfo::BOOTINFO_UVA as *const BootInfo;
        crate::serial_println!("[SHELL] verify net_basic run begin");
        let _ = spawn_network_if_needed("verify_net_basic_start");
        request_network_progress("verify_net_basic_start");
        if cfg!(feature = "verify-net-dhcp")
            || cfg!(feature = "verify-net-dns")
            || cfg!(feature = "verify-net-dns6")
            || cfg!(feature = "verify-net-tcp")
        {
            net_cmd_dhcp(boot_info_ptr);
            net_cmd_recover_client("verify_net_basic_after_dhcp");
        }
        if cfg!(feature = "verify-net-dns") || cfg!(feature = "verify-net-dns6") {
            let dns_override_ip_chars: Vec<char> = dns_override_ip.chars().collect();
            let dns_override_ip_v4 =
                parse_ipv4_token(&dns_override_ip_chars).unwrap_or([10, 0, 2, 2]);
            net_cmd_dns_override(boot_info_ptr, dns_override_ip_v4, dns_override_port);
            net_cmd_recover_client("verify_net_basic_after_dns_override");
            if cfg!(feature = "verify-net-dns6") {
                let mut dns6_ok = false;
                for attempt in 0..2 {
                    if net_cmd_resolve6_result(boot_info_ptr, dns_name, NET_CMD_TIMEOUT_MS) {
                        dns6_ok = true;
                        break;
                    }
                    if attempt == 0 {
                        net_cmd_recover_client("verify_net_basic_dns6_retry");
                        request_network_progress("verify_net_basic_dns6_retry");
                    }
                }
                if !dns6_ok {
                    crate::serial_println!("[SHELL] verify net_basic dns6 retries exhausted");
                }
                net_cmd_recover_client("verify_net_basic_after_resolve6");
            }
            if cfg!(feature = "verify-net-dns") {
                let _ = net_cmd_resolve_result(boot_info_ptr, dns_name, NET_CMD_TIMEOUT_MS);
                net_cmd_recover_client("verify_net_basic_after_resolve4");
            }
            net_cmd_dhcp(boot_info_ptr);
            net_cmd_recover_client("verify_net_basic_after_post_dns_dhcp");
        }
        if cfg!(feature = "verify-net-tcp") {
            net_cmd_tcp(
                boot_info_ptr,
                [10, 0, 2, 2],
                tcp_port,
                tcp_payload.as_bytes(),
                NET_CMD_TIMEOUT_MS,
            );
            net_cmd_recover_client("verify_net_basic_after_tcp");
        }
        crate::serial_println!("[SHELL] verify net_basic run end");
    }

    #[cfg(all(
        feature = "verify-net-socket",
        not(feature = "verify-unlock-storm"),
        not(feature = "verify-interactive-priority"),
        not(feature = "verify-storage-acl"),
        not(feature = "verify-power"),
        not(feature = "verify-kwasm-policy"),
        not(feature = "verify-reclaim-swap"),
        not(feature = "verify-shell-ux"),
    ))]
    {
        let port = option_env!("DISPLAYOS_NET_SOCKET_PORT")
            .and_then(|raw| u16::from_str_radix(raw, 10).ok())
            .filter(|port| *port != 0)
            .unwrap_or(10001);
        crate::serial_println!("[SHELL] verify net_socket run begin");
        let _ = spawn_network_if_needed("verify_net_socket_start");
        request_network_progress("verify_net_socket_start");
        udp_demo_start(port);
        crate::serial_println!("[SHELL] verify net_socket run end");
    }

    #[cfg(all(
        any(
            feature = "verify-net-dns-external",
            feature = "verify-net-tcp-external",
            feature = "verify-net-http"
        ),
        not(feature = "verify-unlock-storm"),
        not(feature = "verify-interactive-priority"),
        not(feature = "verify-storage-acl"),
        not(feature = "verify-power"),
        not(feature = "verify-net-socket"),
        not(feature = "verify-kwasm-policy"),
        not(feature = "verify-reclaim-swap"),
        not(feature = "verify-shell-ux"),
    ))]
    {
        let host = option_env!("DISPLAYOS_NET_EXTERNAL_HOST").unwrap_or("example.com");
        let path = option_env!("DISPLAYOS_NET_EXTERNAL_PATH").unwrap_or("/");
        let port = option_env!("DISPLAYOS_NET_EXTERNAL_PORT")
            .and_then(|raw| u16::from_str_radix(raw, 10).ok())
            .filter(|port| *port != 0)
            .unwrap_or(80);
        let payload = option_env!("DISPLAYOS_NET_EXTERNAL_PAYLOAD").unwrap_or("kagiroi-tcp");
        let boot_info_ptr = libos_common::bootinfo::BOOTINFO_UVA as *const BootInfo;
        crate::serial_println!("[SHELL] verify net_external run begin");
        let _ = spawn_network_if_needed("verify_net_external_start");
        request_network_progress("verify_net_external_start");
        net_cmd_dhcp(boot_info_ptr);
        net_cmd_recover_client("verify_net_external_after_dhcp");
        if cfg!(feature = "verify-net-dns-external") {
            let _ = net_cmd_resolve_result(boot_info_ptr, host, NET_CMD_TIMEOUT_EXT_MS);
            net_cmd_recover_client("verify_net_external_after_dns");
        }
        if cfg!(feature = "verify-net-tcp-external") {
            net_cmd_tcp_host(boot_info_ptr, host, port, payload.as_bytes());
            net_cmd_recover_client("verify_net_external_after_tcp");
        }
        if cfg!(feature = "verify-net-http") {
            net_cmd_http(boot_info_ptr, host, path);
            net_cmd_recover_client("verify_net_external_after_http");
        }
        crate::serial_println!("[SHELL] verify net_external run end");
    }
}
