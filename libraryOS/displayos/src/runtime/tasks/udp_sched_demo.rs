#[inline]
pub(crate) fn gpu_perf_visual_quiet_mode() -> bool {
    option_env!("KAGIROI_GPU_PERF_MODE").is_some()
}

pub(crate) fn stdout_print_bytes(bytes: &[u8]) {
    if gpu_perf_visual_quiet_mode() {
        return;
    }
    if crate::drivers::framebuffer::text_console_enabled() {
        unsafe { display_state_mut().ansi.feed(bytes) }
    } else {
        crate::ui::terminal::surface_print_bytes(bytes)
    }
}

pub(crate) fn stdout_record_looks_text(bytes: &[u8]) -> bool {
    // Allow ASCII, UTF-8 (>=0x80), and ANSI ESC sequences.
    // Reject NUL and most control bytes to avoid rendering garbage for binary records.
    for &b in bytes {
        match b {
            0x00 => return false,
            0x08 => {} // backspace (rare but safe)
            b'\n' | b'\r' | b'\t' => {}
            0x1B => {} // ESC (ANSI)
            0x20..=0x7E => {}
            _ => {
                // accept bytes >= 0x80 (likely UTF-8)
                if b < 0x20 {
                    return false;
                }
            }
        }
    }
    true
}

pub(crate) fn stdout_should_sample(n: u32) -> bool {
    n < 8 || n.is_power_of_two()
}

pub(crate) static STDOUT_SLOG_LAST_SEQ: AtomicU64 = AtomicU64::new(0);
pub(crate) static STDOUT_SLOG_GAP_REPORTS: AtomicU32 = AtomicU32::new(0);
pub(crate) static STDOUT_SLOG_UNHANDLED_REPORTS: AtomicU32 = AtomicU32::new(0);
pub(crate) static STDOUT_SLOG_CORRUPT_REPORTS: AtomicU32 = AtomicU32::new(0);
pub(crate) static STDOUT_BINARY_DROP_REPORTS: AtomicU32 = AtomicU32::new(0);
pub(crate) static STDOUT_RING_DROPPED_LAST: AtomicU32 = AtomicU32::new(0);
pub(crate) static STDOUT_RING_DROPPED_REPORTS: AtomicU32 = AtomicU32::new(0);
pub(crate) const STDOUT_FULL_FLUSH_MAX_RECORDS: usize = 2048;
pub(crate) const STDOUT_MOUSE_FLUSH_INTERVAL: usize = 64;

// AgentWorkspaceOS process-image broker service.
pub(crate) static WAYLAND_PROBE_XDG_TOPLEVEL_BIN: &[u8] =
    include_user_kex!("wayland_probe_xdg_toplevel");
#[cfg(feature = "mac-graphics-workload")]
pub(crate) static WAYLAND_SEAT_KEYMAP_RELAY_BIN: &[u8] =
    include_user_kex!("wayland_seat_keymap_relay");

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct LogStatsSnapshot {
    pub stdout_dropped: u32,
    pub stdout_slog_last_seq: u64,
    pub stdout_slog_gap_reports: u32,
    pub stdout_slog_unhandled: u32,
    pub stdout_slog_corrupt: u32,
    pub stdout_binary_drop: u32,
    pub mesh_pushed: u64,
    pub mesh_dropped: u64,
    pub mesh_oversize: u64,
    pub mesh_ring_drops: u32,
}

pub(crate) fn log_stats_snapshot() -> LogStatsSnapshot {
    let mesh = log_mesh::stats_snapshot();
    LogStatsSnapshot {
        stdout_dropped: stdout_ring::dropped_count(),
        stdout_slog_last_seq: STDOUT_SLOG_LAST_SEQ.load(AtomicOrdering::Acquire),
        stdout_slog_gap_reports: STDOUT_SLOG_GAP_REPORTS.load(AtomicOrdering::Acquire),
        stdout_slog_unhandled: STDOUT_SLOG_UNHANDLED_REPORTS.load(AtomicOrdering::Acquire),
        stdout_slog_corrupt: STDOUT_SLOG_CORRUPT_REPORTS.load(AtomicOrdering::Acquire),
        stdout_binary_drop: STDOUT_BINARY_DROP_REPORTS.load(AtomicOrdering::Acquire),
        mesh_pushed: mesh.pushed,
        mesh_dropped: mesh.dropped,
        mesh_oversize: mesh.oversize,
        mesh_ring_drops: mesh.ring_drops,
    }
}

pub(crate) fn report_stdout_ring_drops() {
    let now = stdout_ring::dropped_count();
    let prev = STDOUT_RING_DROPPED_LAST.swap(now, AtomicOrdering::AcqRel);
    if now > prev {
        let delta = now - prev;
        let c = STDOUT_RING_DROPPED_REPORTS.fetch_add(1, AtomicOrdering::Relaxed) + 1;
        if stdout_should_sample(c) {
            let msg = format!(
                "[LOG] stdout ring dropped_events+={} total={}\n",
                delta, now
            );
            stdout_print_bytes(msg.as_bytes());
        }
    }
}

pub(crate) fn drain_stdout_record_to_fb(bytes: &[u8]) {
    log_mesh::push_record(bytes);
    if let Some(parsed) = crate::logs::parse_slog(bytes) {
        if let Some(seq) = parsed.seq {
            let prev = STDOUT_SLOG_LAST_SEQ.swap(seq, AtomicOrdering::AcqRel);
            if prev != 0 && seq > prev + 1 {
                let gap = seq - (prev + 1);
                let c = STDOUT_SLOG_GAP_REPORTS.fetch_add(1, AtomicOrdering::Relaxed) + 1;
                if stdout_should_sample(c) {
                    let msg = format!(
                        "[LOG] slog dropped seq_gap={} prev={} now={}\n",
                        gap, prev, seq
                    );
                    stdout_print_bytes(msg.as_bytes());
                }
            }
        }
        if crate::logs::handle_slog(parsed.facility, parsed.level, parsed.ts_tsc, parsed.payload) {
            return;
        }
        let c = STDOUT_SLOG_UNHANDLED_REPORTS.fetch_add(1, AtomicOrdering::Relaxed) + 1;
        if stdout_should_sample(c) {
            let msg = format!(
                "[LOG] slog unhandled facility={} level={} seq={:?} flags=0x{:02x} len={}\n",
                parsed.facility,
                parsed.level,
                parsed.seq,
                parsed.flags,
                parsed.payload.len()
            );
            stdout_print_bytes(msg.as_bytes());
        }
        return;
    }
    if crate::logs::has_slog_magic(bytes) {
        let c = STDOUT_SLOG_CORRUPT_REPORTS.fetch_add(1, AtomicOrdering::Relaxed) + 1;
        if stdout_should_sample(c) {
            let msg = format!("[LOG] slog corrupt record_len={}\n", bytes.len());
            stdout_print_bytes(msg.as_bytes());
        }
        return;
    }
    if stdout_record_looks_text(bytes) {
        stdout_print_bytes(bytes);
        return;
    }
    let c = STDOUT_BINARY_DROP_REPORTS.fetch_add(1, AtomicOrdering::Relaxed) + 1;
    if stdout_should_sample(c) {
        let msg = format!("[LOG] stdout binary record dropped len={}\n", bytes.len());
        stdout_print_bytes(msg.as_bytes());
    }
}

pub(crate) fn pump_pointer_during_drain(label: &'static str) {
    crate::drivers::virtio_input::pump();
    drivers::mouse::pump_and_render_cursor();
    let before = framebuffer::cursor_bbox_px();
    let mouse_moved = drivers::mouse::flush_coalesced();
    let mouse_pending = drivers::mouse::take_event_pending();
    let after = framebuffer::cursor_bbox_px();
    let cursor_changed = before != after;
    let moved = mouse_moved || mouse_pending || cursor_changed;
    let (mx, my) = framebuffer::cursor_xy_px();
    let buttons = drivers::mouse::buttons_state();
    ui_runtime::record_pointer_if_changed(mx as i32, my as i32, buttons, moved);
    if moved {
        if let (Some((ax, ay, aw, ah)), Some((bx, by, bw, bh))) = (before, after) {
            let x0 = core::cmp::min(ax, bx);
            let y0 = core::cmp::min(ay, by);
            let x1 = core::cmp::max(ax + aw, bx + bw);
            let y1 = core::cmp::max(ay + ah, by + bh);
            let w = x1 - x0;
            let h = y1 - y0;
            if w > 0 && h > 0 {
                ui::compositor::damage_rect(x0, y0, w, h);
            }
        } else {
            ui::compositor::force_full_next_tag(label);
        }
        ui::compositor::mark_dirty_tag(label);
        ui::compositor::force_present_once();
        ui_runtime::request_render(RenderRequest::dirty(label));
    }
}

pub(crate) fn drain_stdout_to_fb() {
    // リングに溜まっている標準出力をフレームバッファへ反映
    let mut record_count = 0usize;
    let mut hit_limit = false;
    report_stdout_ring_drops();
    if gpu_perf_visual_quiet_mode() {
        while record_count < STDOUT_FULL_FLUSH_MAX_RECORDS {
            if !(stdout_ring::is_ready()
                && stdout_ring::drain_to(|bytes| {
                    drain_stdout_record_to_fb(bytes);
                }))
            {
                break;
            }
            record_count = record_count.wrapping_add(1);
        }
        if record_count >= STDOUT_FULL_FLUSH_MAX_RECORDS {
            stdout_ring::drop_pending();
        }
        return;
    }
    // カーソル残像防止のため、描画バーストをリペイント区間で囲む
    crate::drivers::framebuffer::repaint_begin();
    loop {
        let mut progressed = false;
        while stdout_ring::is_ready() {
            let drained = stdout_ring::drain_to(|bytes| {
                drain_stdout_record_to_fb(bytes);
            });
            if !drained {
                break;
            }
            progressed = true;
            record_count = record_count.wrapping_add(1);
            if record_count.is_multiple_of(STDOUT_MOUSE_FLUSH_INTERVAL) {
                pump_pointer_during_drain("stdout-drain");
            }
            if record_count >= STDOUT_FULL_FLUSH_MAX_RECORDS {
                hit_limit = true;
                break;
            }
        }
        if !progressed || hit_limit {
            break;
        }
    }
    if hit_limit {
        stdout_ring::drop_pending();
    }
    pump_pointer_during_drain("stdout-drain");
    drivers::framebuffer::hud_render();
    crate::drivers::framebuffer::repaint_end();
    drain_render_pending_once("stdout-drain");
}

// 予算付きドレイン: 1フレームで処理するstdoutレコード数を制限し、
// 入力/マウス処理のレイテンシを下げる。
pub(crate) fn drain_stdout_to_fb_budgeted(max_records: usize) -> bool {
    let mut progressed_any = false;
    let mut n = 0usize;
    report_stdout_ring_drops();
    if gpu_perf_visual_quiet_mode() {
        while n < max_records {
            if !(stdout_ring::is_ready()
                && stdout_ring::drain_to(|bytes| {
                    drain_stdout_record_to_fb(bytes);
                }))
            {
                break;
            }
            n += 1;
        }
        return false;
    }
    while n < max_records {
        if !(stdout_ring::is_ready()
            && stdout_ring::drain_to(|bytes| {
                drain_stdout_record_to_fb(bytes);
            }))
        {
            break;
        }
        progressed_any = true;
        n += 1;
        // 各レコード後、必ずマウス反映（repaintは使わずオーバーヘッド削減）
        pump_pointer_during_drain("stdout-budget");
    }
    if progressed_any {
        drain_render_pending_once("stdout-budget");
    }
    progressed_any
}
